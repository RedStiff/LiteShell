//! R3 — idle thin-Explorer COM factory (`explorer.exe /factory,{…} -Embedding`).
//!
//! In sole-shell mode «У Explorer» / folder windows start Explorer as a COM factory that
//! keeps ~150–230 MB after its last window closes. When such a process owns no visible
//! top-level window for [`IDLE_LIMIT`], its windows get `WM_CLOSE`; if it is still alive and
//! still windowless after [`CLOSE_GRACE`], that one PID is terminated. The next «У Explorer»
//! simply starts a fresh factory.
//!
//! Never acts when Explorer is the Winlogon shell, on an explorer.exe that owns the shell
//! windows (Progman / Shell_TrayWnd / GetShellWindow), on a non-factory explorer.exe, or
//! while the process shows any visible window.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{s, w, BOOL, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, TRUE, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetShellWindow, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, WM_CLOSE,
};

use crate::logutil;
use crate::shell_swap;

/// Windowless time before the factory is asked to close.
pub const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// After `WM_CLOSE`, how long to wait before ending the PID.
const CLOSE_GRACE: Duration = Duration::from_secs(60);

struct Track {
    idle_since: Instant,
    close_sent: Option<Instant>,
}

static TRACKS: Mutex<Option<HashMap<u32, Track>>> = Mutex::new(None);

/// Reconcile tick (call about once a minute). Cheap: one process snapshot + EnumWindows.
pub fn tick() {
    let mut guard = TRACKS.lock().unwrap_or_else(|e| e.into_inner());
    let tracks = guard.get_or_insert_with(HashMap::new);
    if !shell_swap::is_liteshell_shell_registered() {
        tracks.clear();
        return;
    }
    let shell_pids = shell_owner_pids();
    let now = Instant::now();
    let mut alive = Vec::new();
    for pid in explorer_pids() {
        if shell_pids.contains(&pid) {
            continue;
        }
        let Some(cmdline) = process_command_line(pid) else {
            continue;
        };
        if !is_factory_cmdline(&cmdline) {
            continue;
        }
        alive.push(pid);
        let windows = top_level_windows(pid);
        let track = tracks.entry(pid).or_insert(Track {
            idle_since: now,
            close_sent: None,
        });
        if windows.iter().any(|w| w.visible) {
            track.idle_since = now;
            track.close_sent = None;
            continue;
        }
        if now.duration_since(track.idle_since) < IDLE_LIMIT {
            continue;
        }
        match track.close_sent {
            None => {
                for w in &windows {
                    unsafe {
                        let _ = PostMessageW(Some(w.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
                track.close_sent = Some(now);
                logutil::info(&format!(
                    "explorer_factory: pid={pid} idle {} min, no visible windows — WM_CLOSE to {} hidden window(s)",
                    IDLE_LIMIT.as_secs() / 60,
                    windows.len()
                ));
            }
            Some(sent) if now.duration_since(sent) >= CLOSE_GRACE => {
                let ended = terminate(pid);
                logutil::info(&format!(
                    "explorer_factory: pid={pid} still idle after WM_CLOSE — end ok={ended}"
                ));
            }
            Some(_) => {}
        }
    }
    tracks.retain(|pid, _| alive.contains(pid));
}

/// `explorer.exe /factory,{CLSID} -Embedding` (COM-activated thin Explorer).
fn is_factory_cmdline(cmdline: &str) -> bool {
    let lower = cmdline.to_ascii_lowercase();
    lower.contains("/factory,") && lower.contains("-embedding")
}

/// PIDs owning the shell windows — an Explorer that owns any of them is the shell.
fn shell_owner_pids() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let mut hwnds = vec![GetShellWindow()];
        for class in [w!("Progman"), w!("Shell_TrayWnd")] {
            if let Ok(h) = FindWindowW(class, PCWSTR::null()) {
                hwnds.push(h);
            }
        }
        for hwnd in hwnds {
            if hwnd.0.is_null() {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                out.push(pid);
            }
        }
    }
    out
}

/// Some `explorer.exe` runs (as a shell or a leftover folder process).
pub(crate) fn explorer_running() -> bool {
    !explorer_pids().is_empty()
}

fn explorer_pids() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                if name.eq_ignore_ascii_case("explorer.exe") {
                    out.push(entry.th32ProcessID);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

struct OwnedWindow {
    hwnd: HWND,
    visible: bool,
}

struct WindowEnum {
    pid: u32,
    found: Vec<OwnedWindow>,
}

fn top_level_windows(pid: u32) -> Vec<OwnedWindow> {
    let mut state = WindowEnum {
        pid,
        found: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_owned),
            LPARAM(&mut state as *mut WindowEnum as isize),
        );
    }
    state.found
}

unsafe extern "system" fn enum_owned(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut WindowEnum) };
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == state.pid {
        state.found.push(OwnedWindow {
            hwnd,
            visible: unsafe { IsWindowVisible(hwnd).as_bool() },
        });
    }
    TRUE
}

fn terminate(pid: u32) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
            return false;
        };
        let ok = TerminateProcess(handle, 0).is_ok();
        let _ = CloseHandle(handle);
        ok
    }
}

/// `NtQueryInformationProcess(ProcessCommandLineInformation)` — works with
/// PROCESS_QUERY_LIMITED_INFORMATION (Win 8.1+); no PEB reads.
fn process_command_line(pid: u32) -> Option<String> {
    type NtQip = unsafe extern "system" fn(
        windows::Win32::Foundation::HANDLE,
        u32,
        *mut core::ffi::c_void,
        u32,
        *mut u32,
    ) -> i32;
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let proc_addr = GetProcAddress(ntdll, s!("NtQueryInformationProcess"))?;
        let query: NtQip = std::mem::transmute(proc_addr);
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        // u64 backing keeps the UNICODE_STRING header pointer-aligned.
        let mut buf = vec![0u64; 1024];
        let mut needed = 0u32;
        let mut status = query(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut needed,
        );
        if status < 0 && needed as usize > buf.len() * 8 {
            buf = vec![0u64; (needed as usize).div_ceil(8)];
            status = query(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut needed,
            );
        }
        let _ = CloseHandle(handle);
        if status < 0 {
            return None;
        }
        let us = &*(buf.as_ptr() as *const UnicodeString);
        if us.buffer.is_null() || us.length == 0 {
            return None;
        }
        let chars = std::slice::from_raw_parts(us.buffer, us.length as usize / 2);
        Some(String::from_utf16_lossy(chars))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_cmdline_detection() {
        assert!(is_factory_cmdline(
            r"C:\WINDOWS\explorer.exe /factory,{682159d9-c321-47ca-b3f1-30e36b2ec8b9} -Embedding"
        ));
        assert!(!is_factory_cmdline(r"C:\WINDOWS\Explorer.EXE"));
        assert!(!is_factory_cmdline(r"explorer.exe /e,C:\Users"));
    }
}
