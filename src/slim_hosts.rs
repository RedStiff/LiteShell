//! B5 — slim shell hosts via HKCU policies (no process kill, no binary delete).
//! B5.1: Widgets / Feeds / Copilot.
//! B5.3: hide taskbar Search UI (SearchHost).
//! B5.4: independence from ShellHost XAML tray — soft-hide surfaces, keep binary.

use std::path::Path;

use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, TRUE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    REG_DWORD, REG_OPTION_NON_VOLATILE,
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
/// ShellHost top-level windows once; do **not** touch ShellExperienceHost.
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

fn set_dword(subkey: windows::core::PCWSTR, value_name: windows::core::PCWSTR, data: u32) {
    unsafe {
        let mut key = HKEY::default();
        let mut disposition = 0u32;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey,
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            Some(std::ptr::addr_of_mut!(disposition).cast()),
        )
        .is_err()
        {
            logutil::info("slim_hosts: RegCreateKeyEx failed");
            return;
        }
        let ok = RegSetValueExW(
            key,
            value_name,
            Some(0),
            REG_DWORD,
            Some(std::slice::from_raw_parts(
                (&data as *const u32).cast::<u8>(),
                4,
            )),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        if !ok {
            logutil::info("slim_hosts: RegSetValueEx failed");
        }
    }
}
