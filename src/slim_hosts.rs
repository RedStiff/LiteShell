//! B5 — slim shell hosts via HKCU policies (no process kill, no binary delete).
//! B5.1: Widgets / Feeds / Copilot (policy + AppBkgnd + soft-hide copilot.exe).
//! B5.3: hide taskbar Search UI (SearchHost).
//! B5.4: independence from ShellHost XAML tray — soft-hide surfaces, keep binary; the process
//!       is suspended while LiteShell runs (stock Quick Settings / notification center off).
//! B5.5: optional WSearch indexer slim (opt-in Setting; needs admin for service change).
//! B5.6: Edge — StartupBoost / background mode / prelaunch off via HKCU policies +
//!        soft-stop of background-only msedge (skipped while a visible Edge window exists).
//! Restore: `restore_declutter()` deletes every value B5.1/B5.3/B5.4/B5.6 created
//! (policies return to "not configured"; user prefs return to OS defaults).

use std::path::Path;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, TRUE};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW,
    RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ,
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
    apply_copilot_context_block();
    apply_search_ui_block();
    apply_edge_quiet();
    apply_shellhost_independence();
    set_dword(
        w!("Software\\LiteShell\\SlimHosts"),
        w!("DeclutterApplied"),
        1,
    );
    logutil::info(
        "slim_hosts: declutter applied (Widgets/Feeds/Copilot + Ask Copilot menu + Search UI + Edge quiet + ShellHost soft)",
    );
    log_skipped_policies();
}

/// Revert every registry value B5.1/B5.3/B5.4/B5.6 create (Explorer restore,
/// declutter Setting turned off). Values we did not create are left alone only
/// by virtue of being deleted back to "not configured" — Windows defaults return.
pub fn restore_declutter() {
    let mut reverted = 0usize;
    let pairs: &[(PCWSTR, PCWSTR)] = &[
        // B5.1 Widgets / Feeds / Copilot
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            w!("TaskbarDa"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            w!("ShowCopilotButton"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Feeds"),
            w!("ShellFeedsTaskbarViewMode"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Dsh"),
            w!("AllowNewsAndInterests"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Windows\\WindowsCopilot"),
            w!("TurnOffWindowsCopilot"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\Shell\\Copilot"),
            w!("AppBkgnd"),
        ),
        // Copilot shell extensions (context menu)
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked"),
            w!("{CB3B0003-8088-4EDE-8769-8B354AB2FF8C}"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked"),
            w!("{2DE88605-722D-4A54-A21A-593726210977}"),
        ),
        // B5.3 Search UI
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
            w!("SearchboxTaskbarMode"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
            w!("SearchboxTaskbarModeCache"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
            w!("BingSearchEnabled"),
        ),
        (
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Search"),
            w!("IsDynamicSearchBoxEnabled"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Windows\\Explorer"),
            w!("DisableSearchBoxSuggestions"),
        ),
        // B5.6 Edge quiet
        (
            w!("Software\\Policies\\Microsoft\\Edge"),
            w!("StartupBoostEnabled"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Edge"),
            w!("BackgroundModeEnabled"),
        ),
        // B5.4 markers
        (
            w!("Software\\LiteShell\\SlimHosts"),
            w!("ShellHostIndependent"),
        ),
        (
            w!("Software\\LiteShell\\SlimHosts"),
            w!("DeclutterApplied"),
        ),
    ];
    for (subkey, name) in pairs {
        if delete_value(*subkey, *name) {
            reverted += 1;
        }
    }
    logutil::info(&format!(
        "slim_hosts: declutter restore — reverted {reverted} value(s); SystemApps binaries untouched"
    ));
}

/// B5.1 — Widgets / News and interests / Copilot pin + background + policy.
fn apply_widgets_feeds_copilot() {
    logutil::info("slim_hosts: B5.1 Widgets/Feeds/Copilot");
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
    // Policy (user scope — no admin needed): "Turn off Windows Copilot".
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\WindowsCopilot"),
        w!("TurnOffWindowsCopilot"),
        1,
    );
    // Stop Copilot from running as a background app (AppBkgnd = 0).
    set_dword(
        w!("Software\\Microsoft\\Windows\\Shell\\Copilot"),
        w!("AppBkgnd"),
        0,
    );
}

/// Block Copilot / AI shell extensions that still inject desktop & Files ПКМ verbs.
fn apply_copilot_context_block() {
    logutil::info("slim_hosts: block Copilot / AI context menu extensions");
    // Ask Copilot (File Explorer / desktop).
    set_sz(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked"),
        w!("{CB3B0003-8088-4EDE-8769-8B354AB2FF8C}"),
        "Ask Copilot",
    );
    // Copilot / Microsoft 365 context helpers seen on Win11 24H2+.
    set_sz(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked"),
        w!("{2DE88605-722D-4A54-A21A-593726210977}"),
        "Microsoft Copilot",
    );
    set_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
        w!("ShowCopilotButton"),
        0,
    );
    set_dword(
        w!("Software\\Policies\\Microsoft\\Windows\\WindowsCopilot"),
        w!("TurnOffWindowsCopilot"),
        1,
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

/// B5.6 — quiet Edge: Startup Boost / background mode / prelaunch via HKCU
/// policies (no admin), then soft-stop background-only msedge.
///
/// Policies are documented user-scope Edge policies under
/// `HKCU\Software\Policies\Microsoft\Edge`. Process stop is skipped while a
/// **visible** msedge window exists (user may be browsing) — we never kill the
/// active browser; policies prevent background relaunch afterwards.
fn apply_edge_quiet() {
    logutil::info("slim_hosts: B5.6 Edge quiet");
    // Startup Boost off — no msedge prelaunch at sign-in.
    set_dword(
        w!("Software\\Policies\\Microsoft\\Edge"),
        w!("StartupBoostEnabled"),
        0,
    );
    // "Continue running background apps when Microsoft Edge is closed" off.
    set_dword(
        w!("Software\\Policies\\Microsoft\\Edge"),
        w!("BackgroundModeEnabled"),
        0,
    );
    soft_stop_background_edge();
}

/// Kill msedge only when no visible msedge window exists (background mode /
/// Startup Boost leftovers). Never touches a visible browser window.
fn soft_stop_background_edge() {
    if any_visible_process_window("msedge.exe") {
        logutil::info(
            "slim_hosts: Edge visible window present — background stop skipped (policies still prevent relaunch)",
        );
        return;
    }
    // No visible Edge window was found, so stopping cannot interrupt browsing;
    // background-only processes have no HWND for a graceful close anyway.
    // Off the UI thread, and no `taskkill /T`: building the process tree took ~35 s here,
    // and the bar and the Win keys were dead for all of it at every start.
    std::thread::spawn(|| {
        let stopped = terminate_processes_named("msedge.exe");
        if stopped > 0 {
            logutil::info(&format!(
                "slim_hosts: force-stopped {stopped} background-only msedge process(es) (no visible window; policies prevent relaunch)"
            ));
        } else {
            logutil::info("slim_hosts: no background msedge running (clean)");
        }
    });
}

/// `TerminateProcess` every process with this exe name; how many went.
fn terminate_processes_named(exe: &str) -> usize {
    use windows::Win32::System::Threading::{TerminateProcess, PROCESS_TERMINATE};
    let mut stopped = 0;
    for pid in process_ids_named(exe) {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                if TerminateProcess(handle, 1).is_ok() {
                    stopped += 1;
                }
                let _ = CloseHandle(handle);
            }
        }
    }
    stopped
}

/// Pids of every process with this exe name (Toolhelp snapshot).
fn process_ids_named(exe: &str) -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut pids = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return pids;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        while more {
            let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case(exe) {
                pids.push(entry.th32ProcessID);
            }
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    pids
}

/// True when `exe` owns at least one visible top-level window.
fn any_visible_process_window(exe: &str) -> bool {
    let mut state = VisibleProcEnum {
        target: exe.to_string(),
        found: false,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_visible_proc),
            LPARAM(&mut state as *mut VisibleProcEnum as isize),
        );
    }
    state.found
}

struct VisibleProcEnum {
    target: String,
    found: bool,
}

unsafe extern "system" fn enum_visible_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut VisibleProcEnum) };
    if state.found || hwnd.0.is_null() || !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return TRUE;
    }
    if process_basename(hwnd).eq_ignore_ascii_case(&state.target) {
        state.found = true;
    }
    TRUE
}

/// B5.4 — LiteShell owns NotifyIcon UI (B2). Never rename ShellHost.exe; it is suspended
/// while LiteShell runs and terminated (sihost restarts it) on release. Soft-hide visible
/// ShellHost top-level windows; do **not** touch ShellExperienceHost.
fn apply_shellhost_independence() {
    // Marker for our own diagnostics / future rollback tooling.
    set_dword(
        w!("Software\\LiteShell\\SlimHosts"),
        w!("ShellHostIndependent"),
        1,
    );
    let hidden = soft_hide_shellhost_windows();
    let frozen = freeze_shellhost();
    logutil::info(&format!(
        "slim_hosts: ShellHost/Copilot independence (B2 NIM); soft-hid {hidden} window(s), froze {frozen} ShellHost"
    ));
}

/// ShellHost pids LiteShell suspended (released — terminated — on exit).
static FROZEN_SHELLHOST: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: windows::Win32::Foundation::HANDLE) -> i32;
}

/// Suspend every `ShellHost.exe` not yet suspended; how many were. ShellHost hosts the stock
/// Quick Settings (`ControlCenterWindow`) and notification center and opens them on Win+A /
/// Win+N whenever a key gets past LiteShell's hook (it does while a LiteShell window has the
/// keyboard). Killing it is no use — sihost restarts it within a second; suspended, it stays
/// alive and never opens anything. It has no keyboard hook, so typing is not slowed (checked:
/// 20 keys in 3 ms). Its visible windows are hidden first so no frozen ghost is left on screen.
pub fn freeze_shellhost() -> usize {
    let pids = process_ids_named("ShellHost.exe");
    let mut frozen = FROZEN_SHELLHOST.lock().unwrap_or_else(|e| e.into_inner());
    frozen.retain(|pid| pids.contains(pid));
    let mut count = 0;
    for pid in pids {
        if frozen.contains(&pid) {
            continue;
        }
        soft_hide_shellhost_windows();
        // Suspended and its working set trimmed: ~50 MB of RAM back (it runs nothing).
        if suspend_and_trim(pid) {
            frozen.push(pid);
            count += 1;
        }
    }
    count
}

/// Hosts of Explorer's shell UI that nothing should start without Explorer (stage 5): if
/// one runs anyway it is frozen — no CPU, its RAM handed back — and who started it logged.
const STRAY_HOSTS: [&str; 5] = [
    "SearchHost.exe",
    "StartMenuExperienceHost.exe",
    "Widgets.exe",
    "WidgetService.exe",
    "SearchApp.exe",
];
static FROZEN_STRAY: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// `(pid, parent pid, exe)` of every process.
fn process_table() -> Vec<(u32, u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let end = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..end])));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Suspend a process and give its physical memory back (the working set goes to the page
/// file; nothing runs, so nothing pages it back in). `true` when suspended.
fn suspend_and_trim(pid: u32) -> bool {
    use windows::Win32::System::Threading::{SetProcessWorkingSetSize, PROCESS_SET_QUOTA, PROCESS_SUSPEND_RESUME};
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_SUSPEND_RESUME | PROCESS_SET_QUOTA, false, pid)
            .or_else(|_| OpenProcess(PROCESS_SUSPEND_RESUME, false, pid))
        else {
            return false;
        };
        let ok = NtSuspendProcess(handle) >= 0;
        if ok {
            let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
        }
        let _ = CloseHandle(handle);
        ok
    }
}

/// The safety net: freeze any of `STRAY_HOSTS` that runs; how many were frozen now.
pub fn freeze_stray_hosts() -> usize {
    let table = process_table();
    let mut frozen = FROZEN_STRAY.lock().unwrap_or_else(|e| e.into_inner());
    frozen.retain(|pid| table.iter().any(|(p, _, _)| p == pid));
    let mut count = 0;
    for (pid, parent, exe) in &table {
        if !STRAY_HOSTS.iter().any(|h| h.eq_ignore_ascii_case(exe)) || frozen.contains(pid) {
            continue;
        }
        let parent_exe = table.iter().find(|(p, _, _)| p == parent).map_or("?", |(_, _, e)| e.as_str());
        if suspend_and_trim(*pid) {
            frozen.push(*pid);
            count += 1;
            logutil::info(&format!("slim_hosts: froze stray {exe} pid={pid} — started by {parent_exe} pid={parent}"));
        } else {
            logutil::error(&format!("slim_hosts: could not freeze {exe} pid={pid} (started by {parent_exe} pid={parent})"));
        }
    }
    count
}

/// Explorer restore / LiteShell exit: the frozen hosts are ended (Windows starts fresh ones
/// on demand; resuming would replay what they queued).
pub fn release_stray_hosts() {
    use windows::Win32::System::Threading::{TerminateProcess, PROCESS_TERMINATE};
    let pids = std::mem::take(&mut *FROZEN_STRAY.lock().unwrap_or_else(|e| e.into_inner()));
    for pid in &pids {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, *pid) {
                let _ = TerminateProcess(handle, 1);
                let _ = CloseHandle(handle);
            }
        }
    }
    if !pids.is_empty() {
        logutil::info(&format!("slim_hosts: released {} frozen stray host(s)", pids.len()));
    }
}

/// Give the stock surfaces back: terminate the suspended ShellHost (resuming it would replay
/// the Win+A / Win+N it queued while frozen); sihost starts a fresh one. LiteShell exit and
/// Explorer restore.
pub fn release_shellhost() {
    let pids = std::mem::take(&mut *FROZEN_SHELLHOST.lock().unwrap_or_else(|e| e.into_inner()));
    if pids.is_empty() {
        return;
    }
    use windows::Win32::System::Threading::{TerminateProcess, PROCESS_TERMINATE};
    for pid in &pids {
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, *pid) {
                let _ = TerminateProcess(handle, 1);
                let _ = CloseHandle(handle);
            }
        }
    }
    logutil::info(&format!("slim_hosts: released {} frozen ShellHost (sihost restarts it)", pids.len()));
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
    // Hard guard (P1): never a LiteShell bar / desktop / popout, whatever the basename.
    if crate::taskbar::is_liteshell_window(hwnd.0 as isize) {
        return TRUE;
    }
    let exe = process_basename(hwnd);
    if !exe.eq_ignore_ascii_case("shellhost.exe") && !exe.eq_ignore_ascii_case("copilot.exe") {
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
            "slim_hosts: indexer slim — service change skipped ({err})"
        )),
    }
    log_skipped_policies();
}

/// Restore automatic WSearch start (best-effort) when the Setting is turned off.
/// Also reverts the B5.5 HKCU Windows Search policies.
pub fn restore_indexer() {
    for (subkey, name) in [
        (
            w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
            w!("AllowCloudSearch"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
            w!("DisableWebSearch"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
            w!("ConnectedSearchUseWeb"),
        ),
        (
            w!("Software\\Policies\\Microsoft\\Windows\\Windows Search"),
            w!("AllowCortana"),
        ),
        (w!("Software\\LiteShell\\SlimHosts"), w!("IndexerSlim")),
    ] {
        let _ = delete_value(subkey, name);
    }
    match configure_wsearch(WsearchMode::Restore) {
        Ok(msg) => logutil::info(&format!("slim_hosts: indexer restore — {msg}")),
        Err(err) => logutil::info(&format!("slim_hosts: indexer restore failed: {err}")),
    }
}

/// One-shot revert for Explorer shell restore: declutter policies + indexer
/// (only when the opt-in marker was set). Never deletes binaries.
pub fn restore_all_for_explorer() {
    crate::desks::show_all_hidden();
    release_shellhost();
    release_stray_hosts();
    // Folders open in Explorer again (stage 5 keeps the Files verb on while LiteShell runs).
    crate::files_host::register_folder_handler(false);
    restore_declutter();
    if read_dword(w!("Software\\LiteShell\\SlimHosts"), w!("IndexerSlim")).is_some() {
        restore_indexer();
    }
    // Opt-in R6 / R13 roll back with Explorer too (R13 SCM part needs UAC — see msa_cut).
    if background_leftovers_applied() {
        restore_background_leftovers();
    }
    crate::msa_cut::restore_for_explorer();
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

/// The user-scope «quiet» policies (Edge in the background, web search). `HKCU\Software\Policies`
/// is read-only to a standard process: the elevated helper writes them
/// (`builtin_apps::MachineOp::QuietPolicies`, the «Віджети й Copilot» page).
pub const QUIET_POLICIES: &[(&str, &str, u32)] = &[
    (r"Software\Policies\Microsoft\Edge", "StartupBoostEnabled", 0),
    (r"Software\Policies\Microsoft\Edge", "BackgroundModeEnabled", 0),
    (r"Software\Policies\Microsoft\Windows\Explorer", "DisableSearchBoxSuggestions", 1),
    (r"Software\Policies\Microsoft\Windows\Windows Search", "AllowCloudSearch", 0),
    (r"Software\Policies\Microsoft\Windows\Windows Search", "DisableWebSearch", 1),
    (r"Software\Policies\Microsoft\Windows\Windows Search", "ConnectedSearchUseWeb", 0),
    (r"Software\Policies\Microsoft\Windows\Windows Search", "AllowCortana", 0),
];

/// How many of [QUIET_POLICIES] are not in place.
pub fn quiet_policies_pending() -> usize {
    QUIET_POLICIES
        .iter()
        .filter(|(key, name, want)| {
            let (k, n) = (wz(key), wz(name));
            read_dword(PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr())) != Some(*want)
        })
        .count()
}

/// One line for the policy writes just skipped for want of rights.
fn log_skipped_policies() {
    let skipped = POLICY_SKIPPED.swap(0, std::sync::atomic::Ordering::Relaxed);
    if skipped > 0 {
        logutil::info(&format!("slim_hosts: {skipped} user policies not written — they need administrator rights («Віджети й Copilot» page)"));
    }
}

/// Policy writes this process skipped for want of rights (see `log_skipped_policies`).
static POLICY_SKIPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn set_dword(subkey: windows::core::PCWSTR, value_name: windows::core::PCWSTR, data: u32) {
    // `Software\Policies` refuses a standard process (access denied each start): skip it then.
    let is_policy = unsafe { subkey.to_string() }.is_ok_and(|s| s.to_ascii_lowercase().starts_with(r"software\policies\"));
    if is_policy && !crate::network_page::process_elevated() {
        if read_dword(subkey, value_name) != Some(data) {
            POLICY_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        return;
    }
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
                "slim_hosts: RegCreateKeyEx {}\\{} failed status={}",
                subkey.to_string().unwrap_or_default(),
                value_name.to_string().unwrap_or_default(),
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
                "slim_hosts: RegSetValueEx {}\\{} failed status={} (5 here: UCPD-protected value)",
                subkey.to_string().unwrap_or_default(),
                value_name.to_string().unwrap_or_default(),
                set.0
            ));
        }
    }
}

fn set_sz(subkey: windows::core::PCWSTR, value_name: windows::core::PCWSTR, data: &str) {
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
                "slim_hosts: RegCreateKeyEx (SZ) failed status={}",
                create.0
            ));
            return;
        }
        let wide: Vec<u16> = data.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = std::slice::from_raw_parts(
            wide.as_ptr().cast::<u8>(),
            wide.len() * std::mem::size_of::<u16>(),
        );
        let set = RegSetValueExW(key, value_name, Some(0), REG_SZ, Some(bytes));
        let _ = RegCloseKey(key);
        if set != ERROR_SUCCESS {
            logutil::info(&format!(
                "slim_hosts: RegSetValueEx (SZ) failed status={}",
                set.0
            ));
        }
    }
}

/// Delete one HKCU value (restore path). Returns true when the value existed
/// and was removed; missing values are a clean no-op.
fn delete_value(subkey: PCWSTR, value_name: PCWSTR) -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_SET_VALUE, &mut key)
            != ERROR_SUCCESS
        {
            return false;
        }
        let status = RegDeleteValueW(key, value_name);
        let _ = RegCloseKey(key);
        status == ERROR_SUCCESS
    }
}

/// Read one HKCU REG_DWORD; `None` when missing / wrong type.
fn read_dword(subkey: PCWSTR, value_name: PCWSTR) -> Option<u32> {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let mut kind = REG_DWORD;
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = windows::Win32::System::Registry::RegQueryValueExW(
            key,
            value_name,
            None,
            Some(&mut kind),
            Some((&mut data as *mut u32).cast::<u8>()),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        if status != ERROR_SUCCESS || kind != REG_DWORD {
            return None;
        }
        Some(data)
    }
}

// --- R6 (opt-in): GameDVR / background-app leftovers, HKCU only -----------------------------
//
// Every DWORD we touch is journaled under `Software\LiteShell\SlimHosts\Journal\<group>` as
// `<subkey>|<value>` = "" (did not exist → delete on restore) or "<old dword>" (put back).
// So restore deletes exactly what we created and leaves the user's own prior choices intact.

const JOURNAL_BASE: &str = "Software\\LiteShell\\SlimHosts\\Journal";
const BG_ACCESS_BASE: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\BackgroundAccessApplications";

/// Journal group for R6 «quiet background apps».
pub const GROUP_R6: &str = "R6";
/// Journal group for the HKCU half of R13 (MSA cut).
pub const GROUP_MSA: &str = "MSA";

/// Phone Link / Xbox / Game Bar / consumer chat packages (only touched when installed).
const R6_PACKAGES: &[&str] = &[
    "Microsoft.YourPhone_8wekyb3d8bbwe",
    "MicrosoftWindows.CrossDevice_cw5n1h2txyewy",
    "Microsoft.XboxGamingOverlay_8wekyb3d8bbwe",
    "Microsoft.XboxGameOverlay_8wekyb3d8bbwe",
    "Microsoft.XboxSpeechToTextOverlay_8wekyb3d8bbwe",
    "Microsoft.GamingApp_8wekyb3d8bbwe",
    "Microsoft.XboxApp_8wekyb3d8bbwe",
    "Microsoft.Xbox.TCUI_8wekyb3d8bbwe",
    "Microsoft.SkypeApp_kzf8qxf38zg5c",
    "MicrosoftTeams_8wekyb3d8bbwe",
    "MSTeams_8wekyb3d8bbwe",
];

/// Microsoft-account glue packages blocked from background work by R13.
const MSA_PACKAGES: &[&str] = &[
    "Microsoft.AccountsControl_cw5n1h2txyewy",
    "Microsoft.XboxIdentityProvider_8wekyb3d8bbwe",
];

/// R6 apply: Game DVR / app capture off + background access off for known packages.
pub fn apply_background_leftovers() {
    let mut n = 0usize;
    n += journal_set_dword(GROUP_R6, "System\\GameConfigStore", "GameDVR_Enabled", 0) as usize;
    n += journal_set_dword(
        GROUP_R6,
        "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR",
        "AppCaptureEnabled",
        0,
    ) as usize;
    // Settings → Bluetooth & devices → Mobile devices: «Allow this PC to access your mobile
    // devices» and «Resume» (CrossDeviceService / CrossDeviceResume).
    n += journal_set_dword(GROUP_R6, "Software\\Microsoft\\Mobility", "CrossDeviceEnabled", 0)
        as usize;
    n += journal_set_dword(
        GROUP_R6,
        "Software\\Microsoft\\Windows\\CurrentVersion\\CrossDeviceResume\\Configuration",
        "IsResumeAllowed",
        0,
    ) as usize;
    n += block_background_packages(GROUP_R6, R6_PACKAGES);
    set_dword(w!("Software\\LiteShell\\SlimHosts"), w!("BackgroundLeftovers"), 1);
    logutil::info(&format!("slim_hosts: R6 background leftovers applied — {n} value(s) changed"));
}

/// R6 restore: put back exactly what `apply_background_leftovers` changed.
pub fn restore_background_leftovers() {
    let n = journal_restore(GROUP_R6);
    let _ = delete_value(w!("Software\\LiteShell\\SlimHosts"), w!("BackgroundLeftovers"));
    logutil::info(&format!("slim_hosts: R6 background leftovers restored — {n} value(s)"));
}

/// Phone Link (Зв'язок із телефоном) and Windows' «resume from the phone», off on their own
/// switch («Віджети й Copilot»): no background run, cross-device off — journaled, undone
/// exactly. HKCU, no administrator.
pub const GROUP_PHONE: &str = "PHONE";
const PHONE_PACKAGES: &[&str] = &["Microsoft.YourPhone_8wekyb3d8bbwe", "MicrosoftWindows.CrossDevice_cw5n1h2txyewy"];
/// Its processes, ended when switched off.
pub const PHONE_EXES: [&str; 4] = ["PhoneExperienceHost.exe", "CrossDeviceService.exe", "CrossDeviceResume.exe", "YourPhone.exe"];

pub fn phone_link_off() -> bool {
    let key = wz(&format!("{JOURNAL_BASE}\\{GROUP_PHONE}"));
    read_sz_exists(PCWSTR(key.as_ptr()), w!("Applied"))
}

pub fn apply_phone_link_off() -> usize {
    let mut n = block_background_packages(GROUP_PHONE, PHONE_PACKAGES);
    n += journal_set_dword(GROUP_PHONE, "Software\\Microsoft\\Mobility", "CrossDeviceEnabled", 0) as usize;
    n += journal_set_dword(
        GROUP_PHONE,
        "Software\\Microsoft\\Windows\\CurrentVersion\\CrossDeviceResume\\Configuration",
        "IsResumeAllowed",
        0,
    ) as usize;
    let key = wz(&format!("{JOURNAL_BASE}\\{GROUP_PHONE}"));
    set_sz(PCWSTR(key.as_ptr()), w!("Applied"), "1");
    let mut ended = 0;
    for exe in PHONE_EXES {
        ended += terminate_processes_named(exe);
    }
    logutil::info(&format!("slim_hosts: Phone Link off — {n} value(s), {ended} process(es) ended"));
    n
}

pub fn restore_phone_link() -> usize {
    let n = journal_restore(GROUP_PHONE);
    logutil::info(&format!("slim_hosts: Phone Link restored — {n} value(s)"));
    n
}

/// Phone Link's processes running now.
pub fn phone_link_running() -> usize {
    PHONE_EXES.iter().map(|exe| process_ids_named(exe).len()).sum()
}

/// HKCU half of R13: background access off for MSA / Xbox identity packages.
pub fn apply_msa_background_block() -> usize {
    block_background_packages(GROUP_MSA, MSA_PACKAGES)
}

pub fn restore_msa_background_block() -> usize {
    journal_restore(GROUP_MSA)
}

fn block_background_packages(group: &str, packages: &[&str]) -> usize {
    let installed_root = crate::known_folders::local_app_data().map(|p| p.join("Packages"));
    let mut n = 0usize;
    for pfn in packages {
        if !installed_root.as_ref().is_some_and(|root| root.join(pfn).is_dir()) {
            continue;
        }
        let subkey = format!("{BG_ACCESS_BASE}\\{pfn}");
        n += journal_set_dword(group, &subkey, "Disabled", 1) as usize;
        n += journal_set_dword(group, &subkey, "DisabledByUser", 1) as usize;
    }
    n
}

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Set an HKCU DWORD, journaling the prior state once per group. Returns true if it changed.
fn journal_set_dword(group: &str, subkey: &str, name: &str, data: u32) -> bool {
    let subkey_w = wz(subkey);
    let name_w = wz(name);
    let prior = read_dword(PCWSTR(subkey_w.as_ptr()), PCWSTR(name_w.as_ptr()));
    if prior == Some(data) {
        return false;
    }
    let journal_key = wz(&format!("{JOURNAL_BASE}\\{group}"));
    let journal_name = wz(&format!("{subkey}|{name}"));
    let already = read_sz_exists(PCWSTR(journal_key.as_ptr()), PCWSTR(journal_name.as_ptr()));
    if !already {
        let prior_text = prior.map(|v| v.to_string()).unwrap_or_default();
        set_sz(
            PCWSTR(journal_key.as_ptr()),
            PCWSTR(journal_name.as_ptr()),
            &prior_text,
        );
    }
    set_dword(PCWSTR(subkey_w.as_ptr()), PCWSTR(name_w.as_ptr()), data);
    true
}

/// Undo every journaled value of `group`, then drop the journal. Returns values restored.
fn journal_restore(group: &str) -> usize {
    let journal_key = wz(&format!("{JOURNAL_BASE}\\{group}"));
    let mut entries: Vec<(String, String)> = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(journal_key.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return 0;
        }
        let mut index = 0u32;
        loop {
            let mut name = [0u16; 1024];
            let mut name_len = name.len() as u32;
            let mut data = [0u8; 128];
            let mut data_len = data.len() as u32;
            if RegEnumValueW(
                key,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            ) != ERROR_SUCCESS
            {
                break;
            }
            index += 1;
            let text: Vec<u16> = data[..data_len as usize]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&c| c != 0)
                .collect();
            entries.push((
                String::from_utf16_lossy(&name[..name_len as usize]),
                String::from_utf16_lossy(&text),
            ));
        }
        let _ = RegCloseKey(key);
    }
    let mut restored = 0usize;
    for (entry, prior) in &entries {
        let Some((subkey, name)) = entry.rsplit_once('|') else {
            continue;
        };
        let subkey_w = wz(subkey);
        let name_w = wz(name);
        match prior.parse::<u32>() {
            Ok(old) => set_dword(PCWSTR(subkey_w.as_ptr()), PCWSTR(name_w.as_ptr()), old),
            Err(_) => {
                let _ = delete_value(PCWSTR(subkey_w.as_ptr()), PCWSTR(name_w.as_ptr()));
            }
        }
        restored += 1;
    }
    unsafe {
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(journal_key.as_ptr()));
    }
    restored
}

fn read_sz_exists(subkey: PCWSTR, value_name: PCWSTR) -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let status = windows::Win32::System::Registry::RegQueryValueExW(
            key, value_name, None, None, None, None,
        );
        let _ = RegCloseKey(key);
        status == ERROR_SUCCESS
    }
}

/// True when R6 is currently applied (marker written by `apply_background_leftovers`).
pub fn background_leftovers_applied() -> bool {
    read_dword(w!("Software\\LiteShell\\SlimHosts"), w!("BackgroundLeftovers")).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Journal round-trip on LiteShell's own HKCU key only: absent → deleted, prior → restored.
    #[test]
    fn journal_restores_exact_prior_state() {
        let subkey = "Software\\LiteShell\\TestJournalScratch";
        let group = "UnitTest";
        let sk = wz(subkey);
        let (absent, prior) = (wz("WasAbsent"), wz("HadValue"));
        set_dword(PCWSTR(sk.as_ptr()), PCWSTR(prior.as_ptr()), 7);
        let _ = delete_value(PCWSTR(sk.as_ptr()), PCWSTR(absent.as_ptr()));

        assert!(journal_set_dword(group, subkey, "WasAbsent", 0));
        assert!(journal_set_dword(group, subkey, "HadValue", 0));
        // Second apply must not overwrite the journaled original.
        assert!(!journal_set_dword(group, subkey, "HadValue", 0));
        assert_eq!(journal_restore(group), 2);

        assert_eq!(read_dword(PCWSTR(sk.as_ptr()), PCWSTR(absent.as_ptr())), None);
        assert_eq!(read_dword(PCWSTR(sk.as_ptr()), PCWSTR(prior.as_ptr())), Some(7));
        assert_eq!(journal_restore(group), 0);
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(sk.as_ptr()));
        }
    }
}
