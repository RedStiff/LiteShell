//! LiteShell-owned Display settings window (F2).
//! Sole-shell has no working launcher for `ms-settings:display` (packaged activation is dead,
//! `desk.cpl` redirects into Settings), so resolution / refresh rate are changed here.
//! The window lives on its own thread with its own message loop — callers never block.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, CreateFontIndirectW, DeleteObject, EnumDisplayDevicesW,
    EnumDisplaySettingsW, GetSysColorBrush, MonitorFromPoint, CDS_TEST, CDS_TYPE,
    CDS_UPDATEREGISTRY, DEFAULT_CHARSET, DEVMODEW, DISPLAY_DEVICEW, DISP_CHANGE,
    DISP_CHANGE_BADMODE, DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL,
    DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    ENUM_DISPLAY_SETTINGS_MODE, HFONT, HGDIOBJ, LOGFONTW, MONITOR_DEFAULTTOPRIMARY,
    UpdateWindow, COLOR_BTNFACE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetDlgItem, GetMessageW,
    GetWindowRect, IsDialogMessageW, IsIconic, IsWindow, KillTimer, LoadCursorW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, SetWindowTextW,
    ShowWindow, SystemParametersInfoW, TranslateMessage, BS_DEFPUSHBUTTON,
    BS_PUSHBUTTON, CBN_SELCHANGE, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    HMENU, IDC_ARROW, LBN_DBLCLK, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, LB_ADDSTRING,
    LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, MSG, SPI_GETWORKAREA, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE,
    WM_SETFONT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE,
    WS_EX_CONTROLPARENT, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

use crate::loc;
use crate::logutil;

const CLASS: PCWSTR = w!("LiteShellDisplaySettings");

// IDOK / IDCANCEL — `IsDialogMessageW` maps Enter / Esc to them.
const ID_OK: i32 = 1;
const ID_CANCEL: i32 = 2;
const ID_APPLY: i32 = 100;
const ID_DEVICES: i32 = 101;
const ID_MODES: i32 = 102;
const ID_SCALE: i32 = 103;
const ID_STATUS: i32 = 104;
const ID_LABEL: i32 = -1;

const CONFIRM_TIMER: usize = 1;
/// A new mode is applied dynamically first; it reverts unless confirmed within this time.
const CONFIRM_SECS: u32 = 15;

// Client layout at 96 DPI.
const CLIENT_W: i32 = 380;
const CLIENT_H: i32 = 420;
const MARGIN: i32 = 12;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static STARTING: AtomicBool = AtomicBool::new(false);

struct Device {
    /// `\\.\DISPLAYn`, NUL-terminated.
    name: [u16; 32],
    label: String,
    primary: bool,
}

struct Pending {
    device: [u16; 32],
    prev: DEVMODEW,
    new: DEVMODEW,
    left: u32,
    close_after: bool,
}

#[derive(Default)]
struct State {
    devices: Vec<Device>,
    modes: Vec<DEVMODEW>,
    pending: Option<Pending>,
    font: HFONT,
}

thread_local! {
    // Never held across a Win32 call: mode changes and focus moves re-enter the wndproc.
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Open the Display window, or bring the existing one to the front. Safe from any thread.
pub fn open() {
    let raw = WINDOW.load(Ordering::Relaxed);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
                return;
            }
        }
    }
    if STARTING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        run_window();
        WINDOW.store(0, Ordering::Relaxed);
        STARTING.store(false, Ordering::Release);
    });
}

fn run_window() {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(display_wndproc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let dpi = GetDpiForSystem().max(96) as i32;
        let s = |v: i32| v * dpi / 96;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: s(CLIENT_W),
            bottom: s(CLIENT_H),
        };
        let _ = AdjustWindowRectExForDpi(&mut frame, style, false, WS_EX_CONTROLPARENT, dpi as u32);
        let title = loc::wide("Параметри дисплея", "Display settings");
        let created = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            CLASS,
            PCWSTR(title.as_ptr()),
            style,
            0,
            0,
            frame.right - frame.left,
            frame.bottom - frame.top,
            None,
            None,
            Some(instance.into()),
            None,
        );
        let hwnd = match created {
            Ok(hwnd) if !hwnd.0.is_null() => hwnd,
            _ => {
                logutil::info("display_settings: CreateWindowExW failed");
                return;
            }
        };

        let font = CreateFontIndirectW(&message_font(s(15)));
        let devices = list_devices();
        let primary = devices.iter().position(|d| d.primary).unwrap_or(0);
        let width = CLIENT_W - 2 * MARGIN;
        let child = |class: PCWSTR, text: &[u16], style: u32, ex: WINDOW_EX_STYLE, id: i32, rect: (i32, i32, i32, i32)| {
            let ctl = CreateWindowExW(
                ex,
                class,
                PCWSTR(text.as_ptr()),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                s(rect.0),
                s(rect.1),
                s(rect.2),
                s(rect.3),
                Some(hwnd),
                Some(HMENU(id as isize as *mut core::ffi::c_void)),
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();
            SendMessageW(ctl, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            ctl
        };
        let none = WINDOW_EX_STYLE(0);
        let tab = WS_TABSTOP.0;
        child(w!("STATIC"), &loc::wide("Дисплей:", "Display:"), 0, none, ID_LABEL, (MARGIN, 12, width, 18));
        let combo = child(
            w!("COMBOBOX"),
            &[0],
            tab | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
            none,
            ID_DEVICES,
            (MARGIN, 32, width, 200),
        );
        child(
            w!("STATIC"),
            &loc::wide("Роздільна здатність і частота оновлення:", "Resolution and refresh rate:"),
            0,
            none,
            ID_LABEL,
            (MARGIN, 66, width, 18),
        );
        let list = child(
            w!("LISTBOX"),
            &[0],
            tab | WS_VSCROLL.0 | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
            WS_EX_CLIENTEDGE,
            ID_MODES,
            (MARGIN, 86, width, 218),
        );
        child(w!("STATIC"), &[0], 0, none, ID_SCALE, (MARGIN, 312, width, 18));
        child(w!("STATIC"), &[0], 0, none, ID_STATUS, (MARGIN, 334, width, 36));
        let button_y = CLIENT_H - MARGIN - 28;
        let button_x = |slot: i32| CLIENT_W - MARGIN - 100 - (2 - slot) * 108;
        child(
            w!("BUTTON"),
            &loc::wide("OK", "OK"),
            tab | BS_DEFPUSHBUTTON as u32,
            none,
            ID_OK,
            (button_x(0), button_y, 100, 28),
        );
        child(w!("BUTTON"), &[0], tab | BS_PUSHBUTTON as u32, none, ID_CANCEL, (button_x(1), button_y, 100, 28));
        child(w!("BUTTON"), &[0], tab | BS_PUSHBUTTON as u32, none, ID_APPLY, (button_x(2), button_y, 100, 28));

        for device in &devices {
            let label = wide(&device.label);
            SendMessageW(combo, CB_ADDSTRING, None, Some(LPARAM(label.as_ptr() as isize)));
        }
        SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(primary)), None);
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.devices = devices;
            state.font = font;
        });
        set_confirm_ui(hwnd, false);
        refill_modes(hwnd);
        center(hwnd);

        WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
        STARTING.store(false, Ordering::Release);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(list));
        logutil::info("display_settings: window opened");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DeleteObject(HGDIOBJ(font.0));
    }
}

unsafe extern "system" fn display_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let pending = has_pending();
            match id {
                // Confirming needs an explicit «Зберегти» click — a blind Enter must not keep
                // a mode the user may not be able to see.
                ID_OK if !pending => apply(hwnd, true),
                ID_APPLY if pending => keep(hwnd),
                ID_APPLY => apply(hwnd, false),
                ID_CANCEL if pending => revert(hwnd),
                ID_CANCEL => unsafe {
                    let _ = DestroyWindow(hwnd);
                },
                ID_DEVICES if code == CBN_SELCHANGE && !pending => refill_modes(hwnd),
                ID_MODES if code == LBN_DBLCLK && !pending => apply(hwnd, false),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == CONFIRM_TIMER => {
            let left = STATE.with(|state| {
                state.borrow_mut().pending.as_mut().map(|pending| {
                    pending.left = pending.left.saturating_sub(1);
                    pending.left
                })
            });
            match left {
                Some(0) => revert(hwnd),
                Some(left) => set_text(hwnd, ID_STATUS, &confirm_text(left)),
                None => unsafe {
                    let _ = KillTimer(Some(hwnd), CONFIRM_TIMER);
                },
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            // The window may have ended up outside the new desktop bounds.
            center(hwnd);
            if !has_pending() {
                refill_modes(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if has_pending() {
                revert(hwnd);
            }
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            WINDOW.store(0, Ordering::Relaxed);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn has_pending() -> bool {
    STATE.with(|state| state.borrow().pending.is_some())
}

/// Apply the selected mode dynamically (not saved) and start the confirm countdown.
fn apply(hwnd: HWND, close_after: bool) {
    let selected = unsafe { SendMessageW(control(hwnd, ID_MODES), LB_GETCURSEL, None, None).0 };
    let picked = STATE.with(|state| {
        let state = state.borrow();
        let device = state.devices.get(selected_device(hwnd))?.name;
        let mode = *state.modes.get(usize::try_from(selected).ok()?)?;
        Some((device, mode))
    });
    let Some((device, mut mode)) = picked else {
        if close_after {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        return;
    };
    let Some(prev) = current_mode(&device) else {
        set_text(hwnd, ID_STATUS, loc::t("Не вдалося прочитати поточний режим.", "Could not read the current mode."));
        return;
    };
    if same_mode(&prev, &mode) {
        if close_after {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        return;
    }
    mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY | DM_BITSPERPEL;
    let mut result = change(&device, Some(&mode), CDS_TEST);
    if result == DISP_CHANGE_SUCCESSFUL {
        result = change(&device, Some(&mode), CDS_TYPE(0));
    }
    logutil::info(&format!(
        "display_settings: apply {} result={}",
        mode_label(&mode),
        result.0
    ));
    if result != DISP_CHANGE_SUCCESSFUL {
        set_text(hwnd, ID_STATUS, &change_error(result));
        return;
    }
    STATE.with(|state| {
        state.borrow_mut().pending = Some(Pending {
            device,
            prev,
            new: mode,
            left: CONFIRM_SECS,
            close_after,
        });
    });
    set_confirm_ui(hwnd, true);
    set_text(hwnd, ID_STATUS, &confirm_text(CONFIRM_SECS));
    unsafe {
        SetTimer(Some(hwnd), CONFIRM_TIMER, 1000, None);
        let _ = SetForegroundWindow(hwnd);
    }
    center(hwnd);
}

/// Confirmed: persist the already active mode to the registry.
fn keep(hwnd: HWND) {
    let Some(pending) = STATE.with(|state| state.borrow_mut().pending.take()) else {
        return;
    };
    unsafe {
        let _ = KillTimer(Some(hwnd), CONFIRM_TIMER);
    }
    let result = change(&pending.device, Some(&pending.new), CDS_UPDATEREGISTRY);
    logutil::info(&format!(
        "display_settings: keep {} result={}",
        mode_label(&pending.new),
        result.0
    ));
    set_confirm_ui(hwnd, false);
    refill_modes(hwnd);
    if result != DISP_CHANGE_SUCCESSFUL {
        set_text(hwnd, ID_STATUS, &change_error(result));
        return;
    }
    if pending.close_after {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    } else {
        set_text(hwnd, ID_STATUS, loc::t("Параметри збережено.", "Settings saved."));
    }
}

/// Declined or timed out: back to the previous mode (the new one was never saved).
fn revert(hwnd: HWND) {
    let Some(pending) = STATE.with(|state| state.borrow_mut().pending.take()) else {
        return;
    };
    unsafe {
        let _ = KillTimer(Some(hwnd), CONFIRM_TIMER);
    }
    let mut result = change(&pending.device, Some(&pending.prev), CDS_TYPE(0));
    if result != DISP_CHANGE_SUCCESSFUL {
        // Registry still holds the old mode.
        result = change(&pending.device, None, CDS_TYPE(0));
    }
    logutil::info(&format!(
        "display_settings: revert to {} result={}",
        mode_label(&pending.prev),
        result.0
    ));
    set_confirm_ui(hwnd, false);
    refill_modes(hwnd);
    set_text(
        hwnd,
        ID_STATUS,
        loc::t("Повернуто попередні параметри.", "Previous settings restored."),
    );
}

fn change(device: &[u16; 32], mode: Option<&DEVMODEW>, flags: CDS_TYPE) -> DISP_CHANGE {
    unsafe {
        ChangeDisplaySettingsExW(
            PCWSTR(device.as_ptr()),
            mode.map(|mode| mode as *const DEVMODEW),
            None,
            flags,
            None,
        )
    }
}

fn change_error(result: DISP_CHANGE) -> String {
    if result == DISP_CHANGE_RESTART {
        loc::t(
            "Режим набуде чинності після перезавантаження.",
            "The mode takes effect after a restart.",
        )
        .to_string()
    } else if result == DISP_CHANGE_BADMODE {
        loc::t("Дисплей не підтримує цей режим.", "The display does not support this mode.")
            .to_string()
    } else {
        let code = result.0;
        loc::owned(
            format!("Не вдалося змінити режим (код {code})."),
            format!("Could not change the mode (code {code})."),
        )
    }
}

fn confirm_text(left: u32) -> String {
    loc::owned(
        format!("Зберегти ці параметри дисплея? Повернення до попередніх через {left} с."),
        format!("Keep these display settings? Reverting in {left} s."),
    )
}

/// Confirm mode: Apply becomes «Зберегти», Cancel becomes «Повернути», the rest is locked.
fn set_confirm_ui(hwnd: HWND, confirm: bool) {
    let (apply, cancel) = if confirm {
        (loc::t("Зберегти", "Keep"), loc::t("Повернути", "Revert"))
    } else {
        (loc::t("Застосувати", "Apply"), loc::t("Скасувати", "Cancel"))
    };
    set_text(hwnd, ID_APPLY, apply);
    set_text(hwnd, ID_CANCEL, cancel);
    unsafe {
        if confirm {
            // Move focus off the controls about to be disabled.
            let _ = SetFocus(Some(control(hwnd, ID_CANCEL)));
        }
        for id in [ID_OK, ID_DEVICES, ID_MODES] {
            let _ = EnableWindow(control(hwnd, id), !confirm);
        }
    }
}

/// Reload the mode list and scale note for the selected display; selects the current mode.
fn refill_modes(hwnd: HWND) {
    let index = selected_device(hwnd);
    let Some(device) = STATE.with(|state| state.borrow().devices.get(index).map(|d| d.name)) else {
        return;
    };
    let current = current_mode(&device);
    let modes = list_modes(&device, current.as_ref());
    let list = control(hwnd, ID_MODES);
    unsafe {
        SendMessageW(list, LB_RESETCONTENT, None, None);
        for mode in &modes {
            let label = wide(&mode_label(mode));
            SendMessageW(list, LB_ADDSTRING, None, Some(LPARAM(label.as_ptr() as isize)));
        }
        if let Some(current) = &current {
            if let Some(at) = modes.iter().position(|mode| same_mode(mode, current)) {
                SendMessageW(list, LB_SETCURSEL, Some(WPARAM(at)), None);
            }
        }
    }
    set_text(hwnd, ID_SCALE, &scale_note(current.as_ref()));
    STATE.with(|state| state.borrow_mut().modes = modes);
}

fn selected_device(hwnd: HWND) -> usize {
    let index = unsafe { SendMessageW(control(hwnd, ID_DEVICES), CB_GETCURSEL, None, None).0 };
    usize::try_from(index).unwrap_or(0)
}

/// Scale is read-only here: per-monitor DPI has no documented setter.
fn scale_note(current: Option<&DEVMODEW>) -> String {
    let Some(current) = current else {
        return String::new();
    };
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    unsafe {
        let origin = current.Anonymous1.Anonymous2.dmPosition;
        let monitor = MonitorFromPoint(
            POINT {
                x: origin.x,
                y: origin.y,
            },
            MONITOR_DEFAULTTOPRIMARY,
        );
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
    }
    let percent = (dpi_x * 100 + 48) / 96;
    loc::owned(
        format!("Масштаб: {percent} % ({dpi_x} DPI) — лише перегляд"),
        format!("Scale: {percent}% ({dpi_x} DPI) — read-only"),
    )
}

fn list_devices() -> Vec<Device> {
    // DISPLAY_DEVICE_ATTACHED_TO_DESKTOP / DISPLAY_DEVICE_PRIMARY_DEVICE
    const ATTACHED: u32 = 0x1;
    const PRIMARY: u32 = 0x4;
    let mut devices = Vec::new();
    for index in 0.. {
        let mut info = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut info, 0) }.as_bool() {
            break;
        }
        let flags = info.StateFlags.0;
        if flags & ATTACHED == 0 {
            continue;
        }
        let primary = flags & PRIMARY != 0;
        let number = devices.len() + 1;
        let adapter = from_wide(&info.DeviceString);
        let mut label = loc::owned(
            format!("Дисплей {number} — {adapter}"),
            format!("Display {number} — {adapter}"),
        );
        if primary {
            label.push_str(loc::t(" (основний)", " (primary)"));
        }
        devices.push(Device {
            name: info.DeviceName,
            label,
            primary,
        });
    }
    devices
}

fn empty_mode() -> DEVMODEW {
    DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    }
}

fn current_mode(device: &[u16; 32]) -> Option<DEVMODEW> {
    let mut mode = empty_mode();
    unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }
        .as_bool()
        .then_some(mode)
}

/// Modes of the current orientation and colour depth, one per size + refresh, largest first.
fn list_modes(device: &[u16; 32], current: Option<&DEVMODEW>) -> Vec<DEVMODEW> {
    let depth = current.map_or(32, |mode| mode.dmBitsPerPel);
    let mut modes: Vec<DEVMODEW> = Vec::new();
    for index in 0.. {
        let mut mode = empty_mode();
        let more = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(device.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(index),
                &mut mode,
            )
        };
        if !more.as_bool() {
            break;
        }
        if mode.dmBitsPerPel == depth && !modes.iter().any(|seen| same_mode(seen, &mode)) {
            modes.push(mode);
        }
    }
    modes.sort_by_key(|mode| {
        std::cmp::Reverse((mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency))
    });
    modes
}

fn same_mode(a: &DEVMODEW, b: &DEVMODEW) -> bool {
    a.dmPelsWidth == b.dmPelsWidth
        && a.dmPelsHeight == b.dmPelsHeight
        && a.dmDisplayFrequency == b.dmDisplayFrequency
}

fn mode_label(mode: &DEVMODEW) -> String {
    format!(
        "{} × {} @ {} {}",
        mode.dmPelsWidth,
        mode.dmPelsHeight,
        mode.dmDisplayFrequency,
        loc::t("Гц", "Hz")
    )
}

fn message_font(height: i32) -> LOGFONTW {
    let mut font = LOGFONTW {
        lfHeight: -height,
        lfWeight: 400,
        lfCharSet: DEFAULT_CHARSET,
        ..Default::default()
    };
    for (slot, unit) in font.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
        *slot = unit;
    }
    font
}

/// Centre on the primary work area.
fn center(hwnd: HWND) {
    unsafe {
        let mut work = RECT::default();
        let mut window = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_err()
            || GetWindowRect(hwnd, &mut window).is_err()
        {
            return;
        }
        let x = work.left + ((work.right - work.left) - (window.right - window.left)) / 2;
        let y = work.top + ((work.bottom - work.top) - (window.bottom - window.top)) / 2;
        let _ = SetWindowPos(
            hwnd,
            None,
            x.max(work.left),
            y.max(work.top),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn control(hwnd: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id).unwrap_or_default() }
}

fn set_text(hwnd: HWND, id: i32, text: &str) {
    let text = wide(text);
    unsafe {
        let _ = SetWindowTextW(control(hwnd, id), PCWSTR(text.as_ptr()));
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(text: &[u16]) -> String {
    let len = text.iter().position(|&unit| unit == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}
