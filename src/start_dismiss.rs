//! Dismiss the native Win11 Start flyout from the UI thread after a swallowed solo LWin.
//!
//! Never target LiteShell winit HWNDs. Never PostMessage Esc (it can hit our flyout).
//! Never SendInput(VK_LWIN). Do not kill StartMenuExperienceHost.

use std::path::Path;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, TRUE, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{AppVisibility, IAppVisibility};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, FindWindowW, GetClassNameW, GetForegroundWindow,
    GetWindowThreadProcessId, PostMessageW, ShowWindow, SC_CLOSE, SW_HIDE, WM_CLOSE, WM_SYSCOMMAND,
};

use crate::logutil;

const START_HOST_EXES: &[&str] = &[
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "searchui.exe",
];

const CLASS_CORE_WINDOW: &str = "Windows.UI.Core.CoreWindow";
const CLASS_IMMERSIVE_LAUNCHER: &str = "ImmersiveLauncher";

#[derive(Clone)]
struct StartHwnd {
    hwnd: isize,
    class: String,
    exe: String,
}

/// UI-thread only. `skip` is LiteShell bar/flyout HWNDs — never close those.
pub fn dismiss_native_start(skip: &[isize]) {
    let launcher_visible = log_launcher_visibility();
    let mut targets = collect_start_hwnds(skip);
    if targets.is_empty() {
        if launcher_visible {
            logutil::info("native start: IAppVisibility visible but no start hwnd yet");
        }
        return;
    }
    targets.sort_by_key(|t| t.hwnd);
    targets.dedup_by_key(|t| t.hwnd);
    for target in targets {
        if skip.contains(&target.hwnd) {
            logutil::info(&format!(
                "native start skip our hwnd={:?}",
                target.hwnd as *mut std::ffi::c_void
            ));
            continue;
        }
        dismiss_hwnd(&target);
    }
}

fn log_launcher_visibility() -> bool {
    unsafe {
        match CoCreateInstance::<_, IAppVisibility>(&AppVisibility, None, CLSCTX_INPROC_SERVER) {
            Ok(visibility) => match visibility.IsLauncherVisible() {
                Ok(flag) => {
                    let visible = flag.as_bool();
                    if visible {
                        logutil::info("IAppVisibility IsLauncherVisible=true");
                    }
                    visible
                }
                Err(err) => {
                    logutil::info(&format!("IAppVisibility IsLauncherVisible failed: {err}"));
                    false
                }
            },
            Err(err) => {
                logutil::info(&format!("IAppVisibility CoCreateInstance failed: {err}"));
                false
            }
        }
    }
}

fn collect_start_hwnds(skip: &[isize]) -> Vec<StartHwnd> {
    let mut found = Vec::new();
    unsafe {
        let fg = GetForegroundWindow();
        if let Some(info) = classify_start_window(fg, skip) {
            found.push(info);
        }

        if let Ok(launcher) = FindWindowW(w!("ImmersiveLauncher"), PCWSTR::null()) {
            if let Some(info) = classify_start_window(launcher, skip) {
                found.push(info);
            }
        }

        let mut state = EnumSkip {
            skip,
            found: Vec::new(),
        };
        let _ = EnumWindows(
            Some(enum_top_level),
            LPARAM(&mut state as *mut EnumSkip as isize),
        );
        found.append(&mut state.found);

        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            if tray.0 as isize != crate::tray::host_hwnd() {
                let mut children = EnumSkip {
                    skip,
                    found: Vec::new(),
                };
                let _ = EnumChildWindows(
                    Some(tray),
                    Some(enum_top_level),
                    LPARAM(&mut children as *mut EnumSkip as isize),
                );
                found.append(&mut children.found);
            }
        }
    }
    found
}

struct EnumSkip<'a> {
    skip: &'a [isize],
    found: Vec<StartHwnd>,
}

unsafe extern "system" fn enum_top_level(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut EnumSkip) };
    if let Some(info) = classify_start_window(hwnd, state.skip) {
        state.found.push(info);
    }
    TRUE
}

fn classify_start_window(hwnd: HWND, skip: &[isize]) -> Option<StartHwnd> {
    if hwnd.0.is_null() {
        return None;
    }
    let raw = hwnd.0 as isize;
    if skip.contains(&raw) {
        return None;
    }
    let class = window_class(hwnd);
    if class.is_empty() {
        return None;
    }
    let exe = process_image_name(hwnd);
    let exe_base = exe_basename(&exe);
    let class_ok = class.eq_ignore_ascii_case(CLASS_CORE_WINDOW)
        || class.eq_ignore_ascii_case(CLASS_IMMERSIVE_LAUNCHER);
    if !class_ok {
        return None;
    }
    if class.eq_ignore_ascii_case(CLASS_CORE_WINDOW) && !is_start_host_exe(&exe_base) {
        return None;
    }
    Some(StartHwnd {
        hwnd: raw,
        class,
        exe: exe_base,
    })
}

fn dismiss_hwnd(target: &StartHwnd) {
    let hwnd = HWND(target.hwnd as *mut std::ffi::c_void);
    logutil::info(&format!(
        "native start hwnd found hwnd={:?} class={} exe={} — closing",
        hwnd.0, target.class, target.exe
    ));
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(SC_CLOSE as usize),
            LPARAM(0),
        );
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    logutil::info(&format!("native start hwnd closed hwnd={:?}", hwnd.0));
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

fn process_image_name(hwnd: HWND) -> String {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => handle,
            Err(_) => return String::new(),
        };
        let mut buf = [0u16; MAX_PATH as usize];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        if ok.is_err() {
            return String::new();
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(size as usize);
        String::from_utf16_lossy(&buf[..end])
    }
}

fn exe_basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn is_start_host_exe(exe: &str) -> bool {
    START_HOST_EXES
        .iter()
        .any(|host| exe.eq_ignore_ascii_case(host))
}
