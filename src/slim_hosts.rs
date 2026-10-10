//! B5 — slim shell hosts via HKCU policies (no process kill, no binary delete).
//! B5.1: Widgets / Feeds / Copilot.
//! B5.3: hide taskbar Search UI (SearchHost).
//! B5.4: independence from ShellHost XAML tray — soft-hide surfaces, keep binary.
//! B5.5: optional WSearch indexer slim (opt-in Setting; needs admin for service change).

use std::path::Path;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, TRUE};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
    StartServiceW, ENUM_SERVICE_TYPE, SC_MANAGER_CONNECT, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
    SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS,
    SERVICE_START, SERVICE_STATUS, SERVICE_STOP,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, ShowWindow, SW_HIDE,
};

use crate::logutil;

/// Apply B5 declutter policies. Safe to call repeatedly.
pub fn apply_taskbar_declutter() {
    apply_widgets_feeds_copilot();
    apply_search_ui_block();
    apply_shellhost_independence();
    logutil::info(
        "slim_hosts: declutter applied (Widgets/Feeds/Copilot + Search UI + ShellHost soft)",
    );
}

/// B5.1 — Widgets / News and interests / Copilot pin.
fn apply_widgets_feeds_copilot() {
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
        w!("TaskbarDa"),
        0,
    );
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
        w!("ShowCopilotButton"),
        0,
    );
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Feeds"),
        w!("ShellFeedsTaskbarViewMode"),
        2,
    );
    set_dword(
        w!("Software\\Policies\\Microsoft\\Dsh"),
        w!("AllowNewsAndInterests"),
        0,
    );
}

/// B5.3 — block shell Search UI surface (SearchHost), not the WSearch indexer.
/// Does not delete `SearchHost.exe`. Win+S stays on LiteShell when Search is enabled.
fn apply_search_ui_block() {
    // 0 = hidden search box on Explorer taskbar (Cairo overlay already hides the bar).
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
        w!("SearchboxTaskbarMode"),
        0,
    );
    // Prevent Taskbar.dll from "migrating" the mode back to box/icon.
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
        w!("SearchboxTaskbarModeCache"),
        1,
    );
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
        w!("BingSearchEnabled"),
        0,
    );
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
        w!("IsDynamicSearchBoxEnabled"),
        0,
    );
    // Policy: no search-box suggestions / web pull that keeps SearchHost warm.
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\Explorer"),
        w!("DisableSearchBoxSuggestions"),
        1,
    );
}

/// B5.4 — LiteShell owns NotifyIcon UI (B2). Never TerminateProcess / rename ShellHost.exe
/// (Quick Settings / XAML islands may still need the binary). Soft-hide visible
/// ShellHost top-level windows; do **not** touch ShellExperienceHost.
fn apply_shellhost_independence() {
    // Marker for our own diagnostics / future rollback tooling.
    set_dword(
        w!("Software\\LiteShell\\SlimHosts"),
        w!("ShellHostIndependent"),
        1,
    );
    let hidden = soft_hide_shellhost_windows();
    logutil::info(&format!(
        "slim_hosts: ShellHost independence (B2 NIM); soft-hid {hidden} window(s); binary kept"
    ));
}

/// Re-hide ShellHost surfaces that reappeared (safe on the UI reconcile tick).
pub fn rehide_shellhost_surfaces() -> usize {
    soft_hide_shellhost_windows()
}

fn soft_hide_shellhost_windows() -> usize {
    let mut state = ShellHostEnum { hidden: 0 };
    unsafe {
        let _ = EnumWindows(
            Some(enum_shellhost),
            LPARAM(&mut state as *mut ShellHostEnum as isize),
        );
    }
    state.hidden
}

struct ShellHostEnum {
    hidden: usize,
}

unsafe extern "system" fn enum_shellhost(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut ShellHostEnum) };
    if hwnd.0.is_null() || !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return TRUE;
    }
    let exe = process_basename(hwnd);
    if !exe.eq_ignore_ascii_case("shellhost.exe") {
        return TRUE;
    }
    // Hide only — never WM_CLOSE/TerminateProcess (binary stays; can reappear).
    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    state.hidden += 1;
    TRUE
}

fn process_basename(hwnd: HWND) -> String {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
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
        let path = String::from_utf16_lossy(&buf[..end]);
        Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(path)
    }
}

/// B5.5 — narrow the Windows Search **indexer** (not SearchHost UI).
/// Opt-in only. Stops `WSearch` and sets start type to demand-start when elevated;
/// always applies light HKCU policies that cut cloud/web search load.
pub fn apply_indexer_slim() {
    apply_indexer_hkcu_policies();
    match configure_wsearch(WsearchMode::Slim) {
        Ok(msg) => logutil::info(&format!("slim_hosts: indexer slim — {msg}")),
        Err(err) => logutil::info(&format!(
            "slim_hosts: indexer slim — service change skipped ({err}); HKCU policies applied"
        )),
    }
}

/// Restore automatic WSearch start (best-effort) when the Setting is turned off.
pub fn restore_indexer() {
    match configure_wsearch(WsearchMode::Restore) {
        Ok(msg) => logutil::info(&format!("slim_hosts: indexer restore — {msg}")),
        Err(err) => logutil::info(&format!("slim_hosts: indexer restore failed: {err}")),
    }
}

fn apply_indexer_hkcu_policies() {
    // Reduce indexer / cloud search work without disabling the service binary.
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
        w!("AllowCloudSearch"),
        0,
    );
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
        w!("DisableWebSearch"),
        1,
    );
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
        w!("ConnectedSearchUseWeb"),
        0,
    );
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
        w!("AllowCortana"),
        0,
    );
    set_dword(
        w!("Software\\LiteShell\\SlimHosts"),
        w!("IndexerSlim"),
        1,
    );
}

enum WsearchMode {
    Slim,
    Restore,
}

fn configure_wsearch(mode: WsearchMode) -> Result<&'static str, String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| format!("OpenSCManager: {e}"))?;
        let access = SERVICE_QUERY_STATUS | SERVICE_STOP | SERVICE_START | SERVICE_CHANGE_CONFIG;
        let svc = match OpenServiceW(scm, w!("WSearch"), access) {
            Ok(h) => h,
            Err(err) => {
                let _ = CloseServiceHandle(scm);
                return Err(format!("OpenService WSearch: {err}"));
            }
        };

        let result = match mode {
            WsearchMode::Slim => {
                let mut status = SERVICE_STATUS::default();
                let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
                ChangeServiceConfigW(
                    svc,
                    ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                    SERVICE_DEMAND_START,
                    SERVICE_ERROR(SERVICE_NO_CHANGE),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                )
                .map_err(|e| format!("ChangeServiceConfig DEMAND_START: {e}"))?;
                Ok("WSearch stopped + DEMAND_START")
            }
            WsearchMode::Restore => {
                ChangeServiceConfigW(
                    svc,
                    ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                    SERVICE_AUTO_START,
                    SERVICE_ERROR(SERVICE_NO_CHANGE),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                )
                .map_err(|e| format!("ChangeServiceConfig AUTO_START: {e}"))?;
                let _ = StartServiceW(svc, None);
                Ok("WSearch AUTO_START + StartService attempted")
            }
        };

        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        result
    }
}

fn set_dword(subkey: windows::core::PCWSTR, value_name: windows::core::PCWSTR, data: u32) {
    // KEY_WRITE (not KEY_SET_VALUE alone) is required so RegCreateKeyEx can create
    // missing intermediate keys under HKCU\Software\Policies\….
    unsafe {
        let mut key = HKEY::default();
        let mut disposition = 0u32;
        let create = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey,
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            Some(std::ptr::addr_of_mut!(disposition).cast()),
        );
        if create != ERROR_SUCCESS {
            logutil::info(&format!(
                "slim_hosts: RegCreateKeyEx failed status={} (need KEY_WRITE / policy path)",
                create.0
            ));
            return;
        }
        let set = RegSetValueExW(
            key,
            value_name,
            Some(0),
            REG_DWORD,
            Some(std::slice::from_raw_parts(
                (&data as *const u32).cast::<u8>(),
                4,
            )),
        );
        let _ = RegCloseKey(key);
        if set != ERROR_SUCCESS {
            logutil::info(&format!(
                "slim_hosts: RegSetValueEx failed status={}",
                set.0
            ));
        }
    }
}
