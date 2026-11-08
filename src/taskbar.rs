//! Taskbar: overlay at `rcMonitor.bottom`. No Winlogon Shell, no `SPI_SETWORKAREA` yet.
//!
//! Overflow (chevron) lists titled tool/owned/hidden windows. Explorer NotifyIcon
//! buttons are read separately in `tray.rs` (ToolbarWindow32, 64-bit).

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, HWND, LPARAM, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
};
use windows::Win32::Globalization::{GetLocaleInfoW, LOCALE_SISO639LANGNAME};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ActivateKeyboardLayout, GetKeyboardLayout, GetKeyboardLayoutList, HKL, KLF_ACTIVATE,
    ACTIVATE_KEYBOARD_LAYOUT_FLAGS,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindow, GetWindowLongPtrW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
    SetForegroundWindow, ShowWindow, GW_OWNER, GUITHREADINFO, GWL_EXSTYLE, SW_HIDE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, WM_INPUTLANGCHANGEREQUEST, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;

use crate::icons;
use crate::logutil;
use crate::settings::BarEdge;

const SKIP_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    "LiteShellHookHost",
    "NotifyIconOverflowWindow",
    "tooltips_class32",
    "IME",
    "MSCTFIME UI",
];

const OVERFLOW_LIMIT: usize = 24;

#[derive(Clone, Debug)]
pub struct TaskEntry {
    pub hwnd: isize,
    pub title: String,
    pub exe_path: String,
    #[allow(dead_code)]
    pub iconic: bool,
}

pub fn is_implemented() -> bool {
    true
}

#[derive(Clone, Debug)]
pub struct ClockFace {
    pub time: String,
    pub date: Option<String>,
}

#[allow(dead_code)]
pub fn clock_text() -> String {
    clock_face(true, false, false).time
}

#[allow(dead_code)]
pub fn clock_text_fmt(h24: bool, seconds: bool) -> String {
    clock_face(h24, seconds, false).time
}

pub fn local_ymd() -> (i32, u32, u32) {
    let time = unsafe { GetLocalTime() };
    (i32::from(time.wYear), u32::from(time.wMonth), u32::from(time.wDay))
}

pub fn clock_face(h24: bool, seconds: bool, show_date: bool) -> ClockFace {
    let time = unsafe { GetLocalTime() };
    ClockFace {
        time: format_clock_time(time.wHour, time.wMinute, time.wSecond, h24, seconds),
        date: if show_date {
            Some(format_clock_date(time.wDay, time.wMonth, time.wYear))
        } else {
            None
        },
    }
}

pub fn format_clock_time(hour: u16, minute: u16, second: u16, h24: bool, seconds: bool) -> String {
    let (hour, suffix) = if h24 {
        (hour, "")
    } else {
        let h = hour % 12;
        let h = if h == 0 { 12 } else { h };
        let suf = if hour >= 12 { " PM" } else { " AM" };
        (h, suf)
    };
    if seconds {
        format!("{hour:02}:{minute:02}:{second:02}{suffix}")
    } else {
        format!("{hour:02}:{minute:02}{suffix}")
    }
}

pub fn format_clock_date(day: u16, month: u16, year: u16) -> String {
    format!("{day:02}.{month:02}.{year:04}")
}

pub fn keyboard_label_for(app_hwnd: Option<isize>) -> String {
    unsafe {
        let layout = layout_for_hwnd(app_hwnd);
        let langid = crate::bar_logic::hkl_langid(layout.0 as isize);
        let mut buf = [0u16; 8];
        let n = GetLocaleInfoW(langid, LOCALE_SISO639LANGNAME, Some(&mut buf));
        if n > 1 {
            let text = String::from_utf16_lossy(&buf[..n as usize - 1]);
            let tag = crate::bar_logic::language_tag_from_iso(&text);
            if !tag.is_empty() {
                return tag;
            }
        }
        format!("{langid:04X}")
    }
}

fn layout_for_hwnd(app_hwnd: Option<isize>) -> HKL {
    unsafe {
        if let Some(raw) = app_hwnd.filter(|h| *h != 0) {
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            // The thread is what it returns; its out-parameter is the process — a process
            // id taken for the thread asked about no thread, and Windows answered with the
            // default language (UK whatever the window typed in).
            let tid = GetWindowThreadProcessId(hwnd, None);
            if tid != 0 {
                return GetKeyboardLayout(tid);
            }
        }
        GetKeyboardLayout(0)
    }
}

pub struct InputLayout {
    pub langid: u32,
    pub tag: String,
    pub name: String,
}

pub fn input_layouts(app_hwnd: Option<isize>) -> (Vec<InputLayout>, u32) {
    unsafe {
        let current = crate::bar_logic::hkl_langid(layout_for_hwnd(app_hwnd).0 as isize);
        let n = GetKeyboardLayoutList(None);
        if n <= 0 {
            return (Vec::new(), current);
        }
        let mut list = vec![HKL::default(); n as usize];
        let _ = GetKeyboardLayoutList(Some(&mut list));
        let mut layouts = Vec::new();
        for hkl in list {
            let langid = crate::bar_logic::hkl_langid(hkl.0 as isize);
            if layouts.iter().any(|item: &InputLayout| item.langid == langid) {
                continue;
            }
            layouts.push(InputLayout {
                langid,
                tag: layout_tag(langid),
                name: layout_name(langid),
            });
        }
        (layouts, current)
    }
}

pub fn activate_input_layout(app_hwnd: Option<isize>, langid: u32) {
    unsafe {
        let n = GetKeyboardLayoutList(None);
        if n <= 0 {
            return;
        }
        let mut list = vec![HKL::default(); n as usize];
        let _ = GetKeyboardLayoutList(Some(&mut list));
        let Some(next) = list
            .into_iter()
            .find(|hkl| crate::bar_logic::hkl_langid(hkl.0 as isize) == langid)
        else {
            return;
        };
        let target = app_hwnd
            .filter(|h| *h != 0)
            .map(|h| HWND(h as *mut std::ffi::c_void))
            .unwrap_or_else(focused_app_hwnd);
        let flags = ACTIVATE_KEYBOARD_LAYOUT_FLAGS(KLF_ACTIVATE.0);
        let _ = ActivateKeyboardLayout(next, flags);
        let _ = PostMessageW(
            Some(target),
            WM_INPUTLANGCHANGEREQUEST,
            WPARAM(0),
            LPARAM(next.0 as isize),
        );
        logutil::info(&format!(
            "keyboard layout langid={langid:04X} hwnd={}",
            target.0 as isize
        ));
    }
}

fn layout_tag(langid: u32) -> String {
    unsafe {
        let mut buf = [0u16; 8];
        let n = GetLocaleInfoW(langid, LOCALE_SISO639LANGNAME, Some(&mut buf));
        if n > 1 {
            let text = String::from_utf16_lossy(&buf[..n as usize - 1]);
            let tag = crate::bar_logic::language_tag_from_iso(&text);
            if !tag.is_empty() {
                return tag;
            }
        }
    }
    format!("{langid:04X}")
}

fn layout_name(langid: u32) -> String {
    unsafe {
        let mut buf = [0u16; 64];
        let n = GetLocaleInfoW(langid, windows::Win32::Globalization::LOCALE_SNATIVELANGNAME, Some(&mut buf));
        if n > 1 {
            return String::from_utf16_lossy(&buf[..n as usize - 1]);
        }
    }
    layout_tag(langid)
}

#[allow(dead_code)]
pub fn cycle_keyboard_layout_for(app_hwnd: Option<isize>) {
    unsafe {
        let n = GetKeyboardLayoutList(None);
        if n <= 1 {
            open_uri("ms-settings:regionlanguage");
            return;
        }
        let mut list = vec![HKL::default(); n as usize];
        let _ = GetKeyboardLayoutList(Some(&mut list));
        let langids: Vec<u32> = list
            .iter()
            .map(|h| crate::bar_logic::hkl_langid(h.0 as isize))
            .collect();
        let current = layout_for_hwnd(app_hwnd);
        let current_id = crate::bar_logic::hkl_langid(current.0 as isize);
        let Some(next_i) = crate::bar_logic::next_layout_by_langid(current_id, &langids) else {
            open_uri("ms-settings:regionlanguage");
            return;
        };
        let next = list[next_i];
        let target = app_hwnd
            .filter(|h| *h != 0)
            .map(|h| HWND(h as *mut std::ffi::c_void))
            .unwrap_or_else(focused_app_hwnd);
        let flags = ACTIVATE_KEYBOARD_LAYOUT_FLAGS(KLF_ACTIVATE.0);
        let _ = ActivateKeyboardLayout(next, flags);
        let _ = PostMessageW(
            Some(target),
            WM_INPUTLANGCHANGEREQUEST,
            WPARAM(0),
            LPARAM(next.0 as isize),
        );
        logutil::info(&format!(
            "keyboard layout cycled langid={current_id:04X} -> index {next_i} hwnd={}",
            target.0 as isize
        ));
    }
}

fn focused_app_hwnd() -> HWND {
    unsafe {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(0, &mut info).is_ok() {
            if !info.hwndFocus.0.is_null() {
                return info.hwndFocus;
            }
            if !info.hwndActive.0.is_null() {
                return info.hwndActive;
            }
        }
        GetForegroundWindow()
    }
}

pub fn list_tasks(skip: &[isize]) -> Vec<TaskEntry> {
    collect(skip, Slot::Task)
}

/// Like `list_tasks`, plus windows LiteShell SW_HIDE'd because they live on another desk
/// (Win+Tab overview). Bar / Alt+Tab keep using `list_tasks`.
pub fn list_tasks_all_desks(skip: &[isize]) -> Vec<TaskEntry> {
    collect(skip, Slot::TaskAllDesks)
}

pub fn window_monitor_rect(hwnd_raw: isize) -> Option<RECT> {
    if hwnd_raw == 0 {
        return None;
    }
    unsafe {
        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if monitor.0.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        Some(info.rcMonitor)
    }
}

pub fn list_overflow(skip: &[isize]) -> Vec<TaskEntry> {
    let mut items = collect(skip, Slot::Overflow);
    items.truncate(OVERFLOW_LIMIT);
    items
}

// `SwitchToThisWindow` / `EndTask` (user32; not in the windows-rs features used here).
#[link(name = "user32")]
unsafe extern "system" {
    fn SwitchToThisWindow(hwnd: HWND, alt_tab: windows::core::BOOL);
    fn EndTask(hwnd: HWND, shutdown: windows::core::BOOL, force: windows::core::BOOL) -> windows::core::BOOL;
}

/// Restore a minimized window. A window of higher integrity (an admin program, Steps
/// Recorder with uiAccess) refuses `ShowWindow` to LiteShell — UIPI, access denied; the
/// system's own switch (what Alt+Tab does) still restores it.
/// `WM_SYSCOMMAND` (SC_MINIMIZE / SC_RESTORE) reaches an elevated app's window where
/// `ShowWindow` / `ShowWindowAsync` from LiteShell (medium integrity) do nothing — UIPI.
/// Tested on Task Manager: only the posted command minimized and restored it.
fn post_syscommand(hwnd: HWND, command: u32) -> bool {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND,
            WPARAM(command as usize),
            LPARAM(0),
        )
        .is_ok()
    }
}

fn restore(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        if IsIconic(hwnd).as_bool() {
            let posted = post_syscommand(hwnd, windows::Win32::UI::WindowsAndMessaging::SC_RESTORE);
            if !posted {
                SwitchToThisWindow(hwnd, true.into());
            }
            logutil::info(&format!(
                "task restore hwnd={} via {} (UIPI)",
                hwnd.0 as isize,
                if posted { "SC_RESTORE" } else { "SwitchToThisWindow" }
            ));
        }
    }
}

fn minimize(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_MINIMIZE);
        if !IsIconic(hwnd).as_bool() {
            let posted = post_syscommand(hwnd, windows::Win32::UI::WindowsAndMessaging::SC_MINIMIZE);
            logutil::info(&format!("task minimize hwnd={} via SC_MINIMIZE (UIPI) posted={posted}", hwnd.0 as isize));
        }
    }
}

/// Alt+Tab's pick: in front, restored if minimized — never minimized, unlike a bar click
/// (the switcher hiding hands the foreground back to the window it was opened over).
pub fn switch_to(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            restore(hwnd);
        }
        let ok = SetForegroundWindow(hwnd).as_bool();
        logutil::info(&format!("task switch hwnd={hwnd_raw} SetForegroundWindow={ok}"));
    }
}

pub fn activate(hwnd_raw: isize, was_foreground_before_click: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    unsafe {
        let iconic = IsIconic(hwnd).as_bool();
        // Clicking the LiteShell bar steals FG, so GetForegroundWindow() is never the
        // target. Native taskbar toggles minimize when the app was FG *before* the click.
        let foreground_now = GetForegroundWindow().0 as isize == hwnd_raw;
        let foreground = foreground_now || was_foreground_before_click;
        match crate::bar_logic::task_click_action(iconic, foreground) {
            crate::bar_logic::TaskClickAction::Restore => {
                restore(hwnd);
                let _ = SetForegroundWindow(hwnd);
                logutil::info(&format!("task restore hwnd={hwnd_raw}"));
            }
            crate::bar_logic::TaskClickAction::Minimize => {
                minimize(hwnd);
                // F4.1: sole-shell has nobody to hide the iconic caption — park it off-screen.
                crate::desktop::park_or_queue(hwnd, "bar minimize");
                logutil::info(&format!("task minimize hwnd={hwnd_raw}"));
            }
            crate::bar_logic::TaskClickAction::Activate => {
                let _ = ShowWindow(hwnd, SW_SHOW);
                if SetForegroundWindow(hwnd).as_bool() {
                    logutil::info(&format!("task activate hwnd={hwnd_raw}"));
                } else {
                    logutil::info(&format!(
                        "task activate hwnd={hwnd_raw} SetForegroundWindow=false"
                    ));
                }
            }
        }
    }
}

pub fn close_window(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    let posted = unsafe {
        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        )
        .is_ok()
    };
    if posted {
        logutil::info(&format!("task close hwnd={hwnd_raw}"));
        return;
    }
    // UIPI (a window of higher integrity) refuses LiteShell's WM_CLOSE; the system's own
    // close request — not forced, the program still asks to save — goes through.
    let ended = unsafe { EndTask(hwnd, false.into(), false.into()) }.as_bool();
    logutil::info(&format!("task close hwnd={hwnd_raw} via EndTask (UIPI) ok={ended}"));
}

pub fn open_uri(uri: &str) {
    let expanded = expand_env(uri);
    // Sole-shell: `ms-settings:` has no association and packaged apps need AUMID activation.
    if crate::shell_ops::open_special_uri(&expanded) {
        return;
    }
    let _ = shell_execute("open", &expanded, None, "open uri", SW_SHOWNORMAL.0, false);
}

/// Plain `ShellExecuteEx` open without the `shell_ops` routing; `true` only when it succeeded.
pub fn open_uri_raw(uri: &str) -> bool {
    shell_execute_raw("open", uri, None, "open uri", SW_SHOWNORMAL.0, false).is_ok()
}

/// `open_cmd` that reports whether `ShellExecuteEx` itself succeeded.
pub fn open_cmd_checked(file: &str, params: Option<&str>) -> bool {
    if params.is_some_and(|params| crate::browser::open_edge_command_redirected(file, params)) {
        return true;
    }
    shell_execute_raw("open", file, params, "open cmd", SW_SHOWNORMAL.0, false).is_ok()
}

/// Visible launch that reports the child PID (`None` = failed or no process handle).
pub fn open_cmd_pid(file: &str, params: Option<&str>) -> Option<u32> {
    let expanded = expand_env(file);
    shell_execute("open", &expanded, params, "open cmd", SW_SHOWNORMAL.0, true)
}

/// Reveal `path` (its folder, the item selected) — in LiteShell Files, not Explorer's
/// `/select`. For `.lnk`, the shortcut itself.
pub fn open_file_location(path: &str) {
    let reveal = expand_env(path);
    if reveal.is_empty() {
        return;
    }
    crate::files_host::open(Some(std::path::Path::new(&reveal)));
}

/// «Цей ПК» — Files' roots (stage 5: no Explorer window for it).
pub fn open_explorer_home() {
    crate::files_host::open(None);
}

fn expand_env(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let wide = wide_null(raw);
    unsafe {
        let need = ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), None);
        if need == 0 {
            return raw.to_string();
        }
        let mut buf = vec![0u16; need as usize];
        let written = ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), Some(&mut buf));
        if written == 0 {
            return raw.to_string();
        }
        let end = (written as usize).saturating_sub(1).min(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

pub fn expand_env_path(raw: &str) -> String {
    expand_env(raw)
}

/// `open_cmd_checked` without the browser redirect — what the redirect itself launches with.
pub fn open_cmd_raw(file: &str, params: &str) -> bool {
    shell_execute_raw("open", file, Some(params), "open cmd", SW_SHOWNORMAL.0, false).is_ok()
}

pub fn open_cmd(file: &str, params: &str) {
    if crate::browser::open_edge_command_redirected(file, params) {
        return;
    }
    let _ = shell_execute("open", file, Some(params), "open cmd", SW_SHOWNORMAL.0, false);
}

/// Like `open_cmd`, but do not flash a window (sole-shell autorun / tray helpers).
pub fn open_cmd_background(file: &str, params: &str) -> Option<u32> {
    shell_execute(
        "open",
        file,
        Some(params),
        "open cmd bg",
        SW_HIDE.0,
        true,
    )
}

pub fn runas(file: &str) {
    let _ = shell_execute("runas", file, None, "runas", SW_SHOWNORMAL.0, false);
}

/// Open a file / folder / URI. With `Settings::own_folder_windows`, a real folder opens in
/// LiteShell's Files, not in an `explorer.exe` folder window: that window keeps the Explorer
/// COM factory alive (150–250 MB, 60+ threads — docs/recycle-bin-own-estimate.md).
pub fn shell_execute_open(file: &str) {
    let path = std::path::Path::new(file);
    if crate::files::own_folder_windows()
        && !file.starts_with("shell:")
        && !file.starts_with("::")
        && path.is_dir()
    {
        crate::files::open_at(path.to_path_buf());
        return;
    }
    let _ = shell_execute("open", file, None, "open", SW_SHOWNORMAL.0, false);
}

/// Open a path hidden (Startup folder / tray apps). Returns child PID when available.
pub fn shell_execute_open_background(file: &str) -> Option<u32> {
    shell_execute("open", file, None, "open bg", SW_HIDE.0, true)
}

/// Shell verb (e.g. `"properties"`) on a filesystem path.
pub fn shell_execute_verb(verb: &str, file: &str) {
    let _ = shell_execute(verb, file, None, verb, SW_SHOWNORMAL.0, false);
}

fn shell_execute(
    verb: &str,
    file: &str,
    params: Option<&str>,
    label: &str,
    n_show: i32,
    want_pid: bool,
) -> Option<u32> {
    shell_execute_raw(verb, file, params, label, n_show, want_pid)
        .ok()
        .flatten()
}

/// `Err` = `ShellExecuteExW` failed; `Ok(None)` = launched without a PID to report.
fn shell_execute_raw(
    verb: &str,
    file: &str,
    params: Option<&str>,
    label: &str,
    n_show: i32,
    want_pid: bool,
) -> Result<Option<u32>, ()> {
    let file_wide = wide_null(file);
    let verb_wide = wide_null(verb);
    let params_wide = params.map(wide_null);
    unsafe {
        let mut f_mask = SEE_MASK_FLAG_NO_UI;
        if want_pid {
            f_mask |= SEE_MASK_NOCLOSEPROCESS;
        }
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: f_mask,
            lpVerb: PCWSTR(verb_wide.as_ptr()),
            lpFile: PCWSTR(file_wide.as_ptr()),
            lpParameters: match &params_wide {
                Some(wide) => PCWSTR(wide.as_ptr()),
                None => PCWSTR::null(),
            },
            nShow: n_show,
            ..Default::default()
        };
        match ShellExecuteExW(&mut info) {
            Ok(()) => {
                if params.is_some() {
                    logutil::info(&format!("{label} {file} {}", params.unwrap_or("")));
                } else {
                    logutil::info(&format!("{label} {file}"));
                }
                if want_pid && !info.hProcess.is_invalid() {
                    let pid = windows::Win32::System::Threading::GetProcessId(info.hProcess);
                    let _ = CloseHandle(info.hProcess);
                    if pid != 0 {
                        return Ok(Some(pid));
                    }
                }
                Ok(None)
            }
            Err(err) => {
                let code = GetLastError();
                let hinst = info.hInstApp.0 as isize;
                logutil::error(&format!(
                    "{label} failed file={file} params={} err={err} last={code:?} hinst={} ({})",
                    params.unwrap_or(""),
                    hinst,
                    shell_execute_hinst_reason(hinst)
                ));
                Err(())
            }
        }
    }
}

/// `ShellExecuteExW` encodes failure reasons in `hInstApp` when the value is ≤ 32.
fn shell_execute_hinst_reason(hinst: isize) -> &'static str {
    match hinst {
        0 => "out of memory / resources",
        2 => "file not found",
        3 => "path not found",
        5 => "access denied",
        8 => "out of memory",
        26 => "sharing violation",
        27 => "incomplete association",
        28 => "DDE timeout",
        29 => "DDE failed",
        30 => "DDE busy",
        31 => "no association",
        32 => "DLL not found",
        _ if (0..=32).contains(&hinst) => "shell execute error",
        _ => "unknown",
    }
}

/// Win+D / show-desktop strip: own surface when B3 active, else Explorer ToggleDesktop.
pub fn toggle_desktop() {
    crate::desktop::show_desktop();
}

/// Explorer `IShellDispatch4::ToggleDesktop` (Cairo / Progman present).
pub fn toggle_desktop_shell() {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellDispatch4, Shell};
    unsafe {
        match CoCreateInstance::<_, IShellDispatch4>(&Shell, None, CLSCTX_INPROC_SERVER) {
            Ok(shell) => {
                if let Err(err) = shell.ToggleDesktop() {
                    logutil::info(&format!("ToggleDesktop: {err}"));
                }
            }
            Err(err) => logutil::info(&format!("Shell.Application: {err}")),
        }
    }
}

/// Physical bar rectangle on `rcMonitor` for the chosen edge.
#[allow(dead_code)]
pub fn bar_rect_on(monitor: RECT, scale: f32, extra_top_dip: f32) -> RECT {
    bar_rect_edge(monitor, scale, extra_top_dip, BarEdge::Bottom)
}

pub fn bar_rect_edge(monitor: RECT, scale: f32, extra_top_dip: f32, edge: BarEdge) -> RECT {
    let thick = (crate::chrome::bar_height() * scale).round().max(1.0) as i32;
    let extra = (extra_top_dip * scale).round().max(0.0) as i32;
    // «Плаваючий острів»: in from the screen edge it docks to and from both ends.
    let m = (crate::chrome::bar_island_margin() * scale).round() as i32;
    let monitor = RECT {
        left: monitor.left + m,
        top: monitor.top + m,
        right: monitor.right - m,
        bottom: monitor.bottom - m,
    };
    // Dock: only as long as what it holds, centred on the edge.
    let dock = (crate::chrome::dock_len() * scale).round() as i32;
    let monitor = if dock <= 0 {
        monitor
    } else if edge.is_vertical() {
        let len = dock.min(monitor.bottom - monitor.top);
        let top = (monitor.top + monitor.bottom - len) / 2;
        RECT { top, bottom: top + len, ..monitor }
    } else {
        let len = dock.min(monitor.right - monitor.left);
        let left = (monitor.left + monitor.right - len) / 2;
        RECT { left, right: left + len, ..monitor }
    };
    match edge {
        BarEdge::Bottom => RECT {
            left: monitor.left,
            top: monitor.bottom - thick - extra,
            right: monitor.right,
            bottom: monitor.bottom,
        },
        BarEdge::Top => RECT {
            left: monitor.left,
            top: monitor.top,
            right: monitor.right,
            bottom: monitor.top + thick + extra,
        },
        BarEdge::Left => RECT {
            left: monitor.left,
            top: monitor.top,
            right: monitor.left + thick + extra,
            bottom: monitor.bottom,
        },
        BarEdge::Right => RECT {
            left: monitor.right - thick - extra,
            top: monitor.top,
            right: monitor.right,
            bottom: monitor.bottom,
        },
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Task,
    /// `Task` + desk-hidden windows (`desks::is_desk_hidden`).
    TaskAllDesks,
    Overflow,
}

struct EnumState<'a> {
    skip: &'a [isize],
    slot: Slot,
    tasks: &'a mut Vec<TaskEntry>,
}

fn collect(skip: &[isize], slot: Slot) -> Vec<TaskEntry> {
    let mut tasks = Vec::new();
    let mut state = EnumState {
        skip,
        slot,
        tasks: &mut tasks,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_task_windows),
            LPARAM(&mut state as *mut EnumState as isize),
        );
    }
    tasks
}

unsafe extern "system" fn enum_task_windows(
    hwnd: HWND,
    lparam: LPARAM,
) -> windows::core::BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut EnumState) };
    if let Some(entry) = classify_window(hwnd, state.skip, state.slot) {
        state.tasks.push(entry);
    }
    TRUE
}

fn classify_window(hwnd: HWND, skip: &[isize], slot: Slot) -> Option<TaskEntry> {
    let raw = hwnd.0 as isize;
    if raw == 0 || skip.contains(&raw) {
        return None;
    }
    unsafe {
        let class = window_class(hwnd);
        if SKIP_CLASSES
            .iter()
            .any(|skip_class| class.eq_ignore_ascii_case(skip_class))
        {
            return None;
        }
        let title = window_title(hwnd);
        if title.is_empty() {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let tool = ex & WS_EX_TOOLWINDOW.0 != 0;
        let app = ex & WS_EX_APPWINDOW.0 != 0;
        let owned = GetWindow(hwnd, GW_OWNER)
            .ok()
            .filter(|owner| !owner.0.is_null())
            .is_some();
        let visible = IsWindowVisible(hwnd).as_bool();
        let iconic = IsIconic(hwnd).as_bool();
        let cloaked = is_cloaked(hwnd);

        let shaped_task = !cloaked && !(tool && !app) && !(owned && !app);
        let is_task = visible && shaped_task;

        match slot {
            Slot::Task => {
                if !is_task {
                    return None;
                }
            }
            Slot::TaskAllDesks => {
                let desk_hidden = !visible && crate::desks::is_desk_hidden(raw);
                if !(shaped_task && (visible || desk_hidden)) {
                    return None;
                }
            }
            Slot::Overflow => {
                if is_task {
                    return None;
                }
                let background = (tool && !app)
                    || (owned && !app)
                    || iconic
                    || !visible;
                if !background {
                    return None;
                }
            }
        }

        Some(TaskEntry {
            hwnd: raw,
            title,
            exe_path: icons::exe_path_for_window(hwnd),
            iconic,
        })
    }
}

/// LiteShell's own surfaces (bar, desktop, popouts, hook / tray hosts) by title or class.
pub fn is_liteshell_name(title: &str, class: &str) -> bool {
    title.starts_with("LiteShell") || class.starts_with("LiteShell")
}

/// Hard guard for every `SW_HIDE` / park / desk-hide path: never touch a window of this
/// process or one named like a LiteShell surface (bar flicker / vanish, P1).
pub fn is_liteshell_window(hwnd_raw: isize) -> bool {
    if hwnd_raw == 0 {
        return false;
    }
    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid != 0 && pid == std::process::id() {
        return true;
    }
    is_liteshell_name(&window_title(hwnd), &window_class(hwnd))
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    result.is_ok() && cloaked != 0
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn wide_null(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// First-seen HWND order so Z-order / activation does not reshuffle the bar.
pub fn remember_hwnd(map: &mut HashMap<isize, u64>, seq: &mut u64, hwnd: isize) -> u64 {
    *map.entry(hwnd).or_insert_with(|| {
        let next = *seq;
        *seq += 1;
        next
    })
}

pub fn prune_hwnd_order(map: &mut HashMap<isize, u64>, live: &[isize]) {
    map.retain(|hwnd, _| live.contains(hwnd));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liteshell_surfaces_are_recognised_by_name() {
        assert!(is_liteshell_name("LiteShellBar", ""));
        assert!(is_liteshell_name("LiteShellBar 2", "Window Class"));
        assert!(is_liteshell_name("", "LiteShellDesktop"));
        assert!(is_liteshell_name("LiteShellDesksOverview", ""));
        assert!(!is_liteshell_name("Copilot", "Windows.UI.Core.CoreWindow"));
        assert!(!is_liteshell_name("", "Shell_TrayWnd"));
    }

    #[test]
    fn sticky_order_survives_zorder_shuffle() {
        let mut map = HashMap::new();
        let mut seq = 0u64;
        for hwnd in [10_isize, 20, 30] {
            remember_hwnd(&mut map, &mut seq, hwnd);
        }
        let shuffled = [30_isize, 10, 20];
        let mut keyed: Vec<(u64, isize)> = shuffled
            .iter()
            .map(|hwnd| (remember_hwnd(&mut map, &mut seq, *hwnd), *hwnd))
            .collect();
        keyed.sort_by_key(|(order, _)| *order);
        let hwnds: Vec<isize> = keyed.into_iter().map(|(_, hwnd)| hwnd).collect();
        assert_eq!(hwnds, vec![10, 20, 30]);
    }

    #[test]
    fn clock_date_matches_win11_style() {
        assert_eq!(format_clock_date(15, 9, 2026), "15.09.2026");
        assert_eq!(format_clock_time(17, 59, 0, true, false), "17:59");
        assert_eq!(format_clock_time(5, 9, 3, true, true), "05:09:03");
        let (h, m, d) = crate::bar_logic::vertical_clock_lines("17:59", Some("15.09.2026"));
        assert_eq!((h.as_str(), m.as_str(), d.as_deref()), ("17", "59", Some("15.09")));
    }
}
