use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_F24,
    VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU, VK_RMENU, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetMessageW, PeekMessageW, PostMessageW, RegisterClassW, SetWindowsHookExW, TranslateMessage,
    ASFW_ANY, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG,
    PM_NOREMOVE, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER, WNDCLASSW,
};

use crate::win_key_state::{HostCmd, ShotKind, TaskMods, TaskNav, WinKeyMachine, WindowKey};

/// Marks SendInput events so the hook never treats them as physical Win.
const INJECT_MAGIC: usize = 0x4C495445;
/// Unassigned VK used by AutoHotkey A_MenuMaskKey (never VK_LWIN).
const VK_START_CANCEL: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
/// Fallback scan if MapVirtualKeyW(0xE8) returns 0 — zero scan is ignored by win32k.
const SCAN_MENU_MASK: u16 = 0xFF;
const SCAN_LCONTROL: u16 = 0x1D;

const WM_DUMMY: u32 = WM_USER + 1;
const WM_CHORD: u32 = WM_USER + 2;
const WM_CHORD_WIN_UP: u32 = WM_USER + 3;
const WM_ALLOW_FG: u32 = WM_USER + 4;
const WM_LOG: u32 = WM_USER + 5;
const WM_ALT_MASK: u32 = WM_USER + 6;

const LOG_WIN_DOWN_SWALLOW: usize = 1;
const LOG_WIN_UP_SOLO: usize = 2;
const LOG_WIN_UP_CHORD: usize = 3;
const LOG_CHORD_KEY: usize = 4;
const LOG_DUMMY: usize = 5;
const LOG_CHORD_INJECT: usize = 6;

static TOGGLE: AtomicBool = AtomicBool::new(false);
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
static WAKE_UI: OnceLock<Arc<dyn Fn(HotkeyWake) + Send + Sync>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyWake {
    ToggleMenu,
    OpenSearch,
    OpenRun,
    OpenExplorer,
    ToggleQuickSettings,
    ToggleCalendar,
    ActivateTask { index: u8, mods: TaskMods },
    TaskNavigate(TaskNav),
    DeskDelta { delta: i32 },
    AltTabStep { backward: bool },
    AltTabCommit,
    AltTabCancel,
    OpenDesksOverview,
    Screenshot(ShotKind),
    Window(WindowKey),
}

thread_local! {
    static MACHINE: RefCell<WinKeyMachine> = RefCell::new(WinKeyMachine::new());
}

/// Left Win alone toggles LiteShell. Hook callback never calls SendInput.
/// `wake` is an EventLoopProxy send (winit UserEvent) — not PostMessage to a hidden GPU window.
pub fn start(wake: Arc<dyn Fn(HotkeyWake) + Send + Sync>) {
    if WAKE_UI.set(wake).is_err() {
        crate::logutil::error("hotkey wake callback already set");
    }
    if let Err(err) = thread::Builder::new()
        .name("liteshell-hotkey".into())
        .spawn(hook_thread)
    {
        crate::logutil::error(&format!("hotkey thread spawn failed: {err}"));
    }
}

fn hook_thread() {
    unsafe {
        let mut probe = MSG::default();
        let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);

        let host = match create_message_host() {
            Some(hwnd) => hwnd,
            None => {
                crate::logutil::error("hook host window failed");
                return;
            }
        };
        HOST_HWND.store(host.0 as isize, Ordering::SeqCst);

        let _hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0) {
            Ok(hook) => hook,
            Err(_) => {
                crate::logutil::error("SetWindowsHookEx WH_KEYBOARD_LL failed");
                return;
            }
        };
        crate::logutil::info("WH_KEYBOARD_LL installed; host message loop running");

        let mut msg = MSG::default();
        loop {
            let status = GetMessageW(&mut msg, None, 0, 0);
            if status.0 == 0 {
                crate::logutil::error("hook GetMessage WM_QUIT ignored; loop continues");
                continue;
            }
            if status.0 == -1 {
                crate::logutil::error(&format!(
                    "hook GetMessage failed err={:?}",
                    GetLastError()
                ));
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn create_message_host() -> Option<HWND> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let instance = HINSTANCE(module.0);
        let class_name = w!("LiteShellHookHost");
        let class = WNDCLASSW {
            lpfnWndProc: Some(host_wndproc),
            hInstance: instance,
            lpszClassName: class_name,
            ..std::mem::zeroed()
        };
        let atom = RegisterClassW(&class);
        if atom == 0 {
            crate::logutil::error("RegisterClassW LiteShellHookHost failed");
            return None;
        }
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("LiteShellHookHost"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
        .ok()
    }
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_DUMMY => {
                inject_start_cancel_mask();
                crate::logutil::info("inject dummy vkE8+F24+CtrlUp (no VK_LWIN)");
            }
            WM_CHORD => {
                let vk = VIRTUAL_KEY(wparam.0 as u16);
                inject_vk(VK_LWIN, false);
                inject_vk(vk, false);
                MACHINE.with(|m| m.borrow_mut().mark_chord_replayed());
                crate::logutil::info(&format!("inject chord LWin+ vk={}", vk.0));
            }
            WM_CHORD_WIN_UP => {
                inject_vk(VK_LWIN, true);
                crate::logutil::info("inject chord LWin up");
            }
            WM_ALLOW_FG => {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            WM_ALT_MASK => inject_alt_menu_mask(),
            WM_LOG => write_hook_log(wparam.0, lparam.0 as u32),
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

fn write_hook_log(code: usize, detail: u32) {
    let text = match code {
        LOG_WIN_DOWN_SWALLOW => format!("swallow LWin down (repeat={detail})"),
        LOG_WIN_UP_SOLO => "swallow LWin up solo -> toggle".to_string(),
        LOG_WIN_UP_CHORD => "swallow LWin up chord (no menu toggle)".to_string(),
        LOG_CHORD_KEY => format!("chord key vk={detail} swallowed pending inject"),
        LOG_DUMMY => "queued Start-cancel dummy".to_string(),
        LOG_CHORD_INJECT => format!("queued chord vk={detail}"),
        _ => format!("hook log {code} {detail}"),
    };
    crate::logutil::info(&text);
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        if code >= 0 && lparam.0 != 0 {
            let info = *(lparam.0 as *const KBDLLHOOKSTRUCT);
            if is_injected(&info) {
                return CallNextHookEx(None, code, wparam, lparam);
            }
            if handle_physical_key(&info, wparam.0 as u32) {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// `dwExtraInfo` of keys `scripts/ui-probe.ps1 chord` sends: handled as physical keys, so a
/// smoke test reaches the Win chords. Never from a lower-integrity process.
const PROBE_MAGIC: usize = 0x4C53_5052;

fn is_injected(info: &KBDLLHOOKSTRUCT) -> bool {
    if info.dwExtraInfo == PROBE_MAGIC && !info.flags.contains(LLKHF_LOWER_IL_INJECTED) {
        return false;
    }
    info.flags.contains(LLKHF_INJECTED)
        || info.flags.contains(LLKHF_LOWER_IL_INJECTED)
        || info.dwExtraInfo == INJECT_MAGIC
}

fn handle_physical_key(info: &KBDLLHOOKSTRUCT, msg: u32) -> bool {
    let vk = info.vkCode as u16;
    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    let is_alt = vk == VK_MENU.0 || vk == VK_LMENU.0 || vk == VK_RMENU.0;
    let (lost, outcome) = MACHINE.with(|m| {
        let mut m = m.borrow_mut();
        // Alt is never swallowed, so the OS state is the truth: a key-up the hook missed
        // (secure desktop, lock screen) must not leave every Tab an Alt+Tab.
        let lost = if !is_alt && m.alt_held() && !os_alt_down() {
            m.alt_lost()
        } else {
            Vec::new()
        };
        (lost, m.on_key(vk, is_down, is_up, false))
    });
    for cmd in lost.iter().chain(&outcome.cmds) {
        apply_host_cmd(cmd);
    }
    if vk == VK_LWIN.0 {
        if is_down {
            post_host(WM_LOG, LOG_WIN_DOWN_SWALLOW, 0);
        } else if is_up {
            let solo = outcome.cmds.iter().any(|c| matches!(c, HostCmd::ToggleMenu));
            post_host(
                WM_LOG,
                if solo {
                    LOG_WIN_UP_SOLO
                } else {
                    LOG_WIN_UP_CHORD
                },
                0,
            );
        }
    }
    outcome.swallow
}

fn apply_host_cmd(cmd: &HostCmd) {
    match cmd {
        HostCmd::DummyCancelStart => {
            post_host(WM_DUMMY, 0, 0);
            post_host(WM_LOG, LOG_DUMMY, 0);
        }
        HostCmd::ReplayChord { vk } => {
            post_host(WM_CHORD, usize::from(*vk), 0);
            post_host(WM_LOG, LOG_CHORD_KEY, u32::from(*vk));
            post_host(WM_LOG, LOG_CHORD_INJECT, u32::from(*vk));
        }
        HostCmd::ReplayChordWinUp => post_host(WM_CHORD_WIN_UP, 0, 0),
        HostCmd::AllowForeground => post_host(WM_ALLOW_FG, 0, 0),
        HostCmd::ToggleMenu => {
            TOGGLE.store(true, Ordering::SeqCst);
            wake_ui(HotkeyWake::ToggleMenu);
        }
        HostCmd::OpenSearch => {
            // Same FG unlock as solo-Win — otherwise SetForegroundWindow on Start fails
            // and TextEdit never gets a caret / keyboard.
            post_host(WM_ALLOW_FG, 0, 0);
            wake_ui(HotkeyWake::OpenSearch);
        }
        HostCmd::OpenRun => {
            post_host(WM_ALLOW_FG, 0, 0);
            wake_ui(HotkeyWake::OpenRun);
        }
        HostCmd::OpenExplorer => wake_ui(HotkeyWake::OpenExplorer),
        HostCmd::ToggleQuickSettings => wake_ui(HotkeyWake::ToggleQuickSettings),
        HostCmd::ToggleCalendar => wake_ui(HotkeyWake::ToggleCalendar),
        HostCmd::ActivateTask { index, mods } => {
            wake_ui(HotkeyWake::ActivateTask {
                index: *index,
                mods: *mods,
            });
        }
        HostCmd::TaskNavigate(nav) => wake_ui(HotkeyWake::TaskNavigate(*nav)),
        HostCmd::DeskDelta { delta } => wake_ui(HotkeyWake::DeskDelta { delta: *delta }),
        HostCmd::AltTabStep { backward } => {
            post_host(WM_ALLOW_FG, 0, 0);
            wake_ui(HotkeyWake::AltTabStep {
                backward: *backward,
            });
        }
        HostCmd::AltMenuMask => post_host(WM_ALT_MASK, 0, 0),
        HostCmd::AltTabCommit => wake_ui(HotkeyWake::AltTabCommit),
        HostCmd::AltTabCancel => wake_ui(HotkeyWake::AltTabCancel),
        HostCmd::OpenDesksOverview => {
            post_host(WM_ALLOW_FG, 0, 0);
            wake_ui(HotkeyWake::OpenDesksOverview);
        }
        // Capture runs off the hook thread (UI hides flyouts, a worker does GDI/clipboard).
        HostCmd::Screenshot(kind) => {
            if *kind == ShotKind::Snip {
                post_host(WM_ALLOW_FG, 0, 0);
            }
            wake_ui(HotkeyWake::Screenshot(*kind));
        }
        HostCmd::Window(key) => wake_ui(HotkeyWake::Window(*key)),
    }
}

fn post_host(msg: u32, wparam: usize, lparam: u32) {
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut std::ffi::c_void)),
            msg,
            WPARAM(wparam),
            LPARAM(lparam as isize),
        );
    }
}

fn wake_ui(event: HotkeyWake) {
    if let Some(wake) = WAKE_UI.get() {
        wake(event);
    }
}

/// Open the LiteShell Run popout (Win+X «Запуск») — same path as Win+R.
pub fn open_run() {
    post_host(WM_ALLOW_FG, 0, 0);
    wake_ui(HotkeyWake::OpenRun);
}

/// Open Windows Task View (same as Win+Tab). Uses injected keys so the hook ignores them.
pub fn open_task_view() {
    let tab_scan = scan_or(VK_TAB, 0x0F);
    let win_scan = scan_or(VK_LWIN, 0x5B);
    let events = [
        key_input(VK_LWIN, win_scan, false),
        key_input(VK_TAB, tab_scan, false),
        key_input(VK_TAB, tab_scan, true),
        key_input(VK_LWIN, win_scan, true),
    ];
    unsafe {
        SendInput(&events, size_of::<INPUT>() as i32);
    }
    crate::logutil::info("open Task View (inject Win+Tab)");
}

/// Open Windows Notification Center (same as Win+N). No Explorer tray dependency.
pub fn open_notification_center() {
    let n_vk = VIRTUAL_KEY(0x4E);
    let n_scan = scan_or(n_vk, 0x31);
    let win_scan = scan_or(VK_LWIN, 0x5B);
    let events = [
        key_input(VK_LWIN, win_scan, false),
        key_input(n_vk, n_scan, false),
        key_input(n_vk, n_scan, true),
        key_input(VK_LWIN, win_scan, true),
    ];
    unsafe {
        SendInput(&events, size_of::<INPUT>() as i32);
    }
    crate::logutil::info("open Notification Center (inject Win+N)");
}

fn inject_start_cancel_mask() {
    let e8_scan = scan_or(VK_START_CANCEL, SCAN_MENU_MASK);
    let f24_scan = scan_or(VK_F24, 0x76);
    let ctrl_scan = scan_or(VK_LCONTROL, SCAN_LCONTROL);
    let events = [
        key_input(VK_START_CANCEL, e8_scan, false),
        key_input(VK_START_CANCEL, e8_scan, true),
        key_input(VK_F24, f24_scan, false),
        key_input(VK_F24, f24_scan, true),
        key_input(VK_LCONTROL, ctrl_scan, true),
    ];
    unsafe {
        SendInput(&events, size_of::<INPUT>() as i32);
    }
}

/// One tap of the menu-mask key, Alt held: the app no longer takes the coming Alt-up for
/// a lone Alt press (which opens its menu bar). No modifier is touched.
fn inject_alt_menu_mask() {
    let e8_scan = scan_or(VK_START_CANCEL, SCAN_MENU_MASK);
    let events = [
        key_input(VK_START_CANCEL, e8_scan, false),
        key_input(VK_START_CANCEL, e8_scan, true),
    ];
    unsafe {
        SendInput(&events, size_of::<INPUT>() as i32);
    }
}

fn os_alt_down() -> bool {
    unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) < 0 }
}

/// Call right before `SetForegroundWindow` on another app's window: the Alt-up that commits
/// Alt+Tab goes to the foreground app, so this process is not the one with the last input.
/// An empty mouse input makes it so again; it moves nothing and presses nothing.
pub fn unlock_foreground() {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        ..Default::default()
    };
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn scan_or(vk: VIRTUAL_KEY, fallback: u16) -> u16 {
    let mapped = unsafe { MapVirtualKeyW(u32::from(vk.0), MAPVK_VK_TO_VSC) } as u16;
    if mapped == 0 {
        fallback
    } else {
        mapped
    }
}

fn key_input(vk: VIRTUAL_KEY, scan: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: INJECT_MAGIC,
            },
        },
    }
}

fn inject_vk(vk: VIRTUAL_KEY, key_up: bool) {
    let scan = scan_or(vk, 0);
    let input = key_input(vk, scan, key_up);
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}
