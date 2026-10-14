//! Dismiss the native Win11 Start flyout from the UI thread after a swallowed solo LWin.
//!
//! B5.2: hot path is a **single** dismiss (optionally one delayed retry when
//! `IAppVisibility` says Start is up but no HWND yet). No 10× EnumWindows poll.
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

#[derive(Clone, Copy, Debug, Default)]
pub struct DismissOutcome {
    /// How many native Start/Search HWNDs we tried to close/hide.
    pub dismissed: usize,
    /// Launcher reported visible but no HWND yet — caller may schedule one retry.
    pub needs_retry: bool,
}

/// `IAppVisibility::IsLauncherVisible` without enumerating windows.
pub fn launcher_visible() -> bool {
    unsafe {
        match CoCreateInstance::<_, IAppVisibility>(&AppVisibility, None, CLSCTX_INPROC_SERVER) {
            Ok(visibility) => match visibility.IsLauncherVisible() {
                Ok(flag) => flag.as_bool(),
                Err(_) => false,
            },
            Err(_) => false,
        }
    }
}

/// UI-thread only. `skip` is LiteShell bar/flyout HWNDs — never close those.
pub fn dismiss_native_start(skip: &[isize]) -> DismissOutcome {
    let visible = launcher_visible();
    if visible {
        logutil::info("native start: IAppVisibility IsLauncherVisible=true");
    }

    // Fast path (B5.2): when Start is not reported visible, only peek FG + ImmersiveLauncher.
    // Full desktop EnumWindows stays for the visible/async case.
    let mut targets = if visible {
        collect_start_hwnds(skip, true)
    } else {
        collect_start_hwnds(skip, false)
    };

    if targets.is_empty() {
        return DismissOutcome {
            dismissed: 0,
            needs_retry: visible,
        };
    }

    targets.sort_by_key(|t| t.hwnd);
    targets.dedup_by_key(|t| t.hwnd);
    let mut dismissed = 0usize;
    for target in &targets {
        if skip.contains(&target.hwnd) {
            continue;
        }
        dismiss_hwnd(target);
        dismissed += 1;
    }
    DismissOutcome {
        dismissed,
        needs_retry: false,
    }
}

fn collect_start_hwnds(skip: &[isize], full_enum: bool) -> Vec<StartHwnd> {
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

        if !full_enum {
            return found;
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
    // Hard guard (P1): never close / hide a LiteShell surface.
    if crate::taskbar::is_liteshell_window(target.hwnd as isize) {
        return;
    }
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
