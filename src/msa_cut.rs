//! R13 — opt-in «Без Microsoft-акаунта»: detach the Microsoft-account stack and the
//! services that only exist for it (Xbox identity, Connected Devices, sync).
//!
//! Assumes a **local** Windows account. Store / Xbox / OneDrive sign-in, «Add a Microsoft
//! account» and MSA-backed Windows Hello stop working by design. Windows Update quality
//! updates keep working (wuauserv / UsoSvc are not touched).
//!
//! SCM changes run in an elevated helper (`liteshell.exe --msa-cut apply|restore <json>`).
//! Before any change the prior StartType of every service is written to
//! `%LOCALAPPDATA%\LiteShell\msa-restore.json`; restore replays it and deletes the file.
//! The file is the single source of truth for «applied».
//!
//! Never touched here: WpnService (toasts), ClipSVC / AppXSvc (Store binaries), wuauserv /
//! UsoSvc, Defender, VaultSvc, SamSs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_MORE_DATA, ERROR_SERVICE_DOES_NOT_EXIST,
    WAIT_OBJECT_0,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, EnumServicesStatusExW,
    OpenSCManagerW, OpenServiceW, QueryServiceConfigW, ENUM_SERVICE_STATUS_PROCESSW,
    ENUM_SERVICE_TYPE, QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
    SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DISABLED, SERVICE_ERROR,
    SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_START_TYPE, SERVICE_STATE_ALL,
    SERVICE_STATUS, SERVICE_STOP, SERVICE_WIN32,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::logutil;
use crate::slim_hosts;

pub const RESTORE_FILE: &str = "msa-restore.json";
const HELPER_TIMEOUT_MS: u32 = 120_000;

/// One service of the profile. `per_user` = template of a per-user service
/// (`CDPUserSvc` → running instances `CDPUserSvc_<luid>` are stopped too).
struct Target {
    name: &'static str,
    start: SERVICE_START_TYPE,
    per_user: bool,
}

const TARGETS: &[Target] = &[
    // Microsoft Account Sign-in Assistant.
    Target { name: "wlidsvc", start: SERVICE_DISABLED, per_user: false },
    // Web Account Manager (MSA / AAD SSO for apps).
    Target { name: "TokenBroker", start: SERVICE_DEMAND_START, per_user: false },
    // Microsoft Passport (Windows Hello keys) + its container.
    Target { name: "NgcSvc", start: SERVICE_DEMAND_START, per_user: false },
    Target { name: "NgcCtnrSvc", start: SERVICE_DEMAND_START, per_user: false },
    // Xbox identity / cloud saves / accessories / networking.
    Target { name: "XblAuthManager", start: SERVICE_DEMAND_START, per_user: false },
    Target { name: "XblGameSave", start: SERVICE_DEMAND_START, per_user: false },
    Target { name: "XboxGipSvc", start: SERVICE_DEMAND_START, per_user: false },
    Target { name: "XboxNetApiSvc", start: SERVICE_DEMAND_START, per_user: false },
    // Connected Devices Platform (Phone Link / «Continue on PC»).
    Target { name: "CDPSvc", start: SERVICE_DEMAND_START, per_user: false },
    Target { name: "CDPUserSvc", start: SERVICE_DEMAND_START, per_user: true },
    // Mail / Calendar / People sync.
    Target { name: "OneSyncSvc", start: SERVICE_DEMAND_START, per_user: true },
];

/// Never in this profile — guarded so a future edit of `TARGETS` cannot slip one in.
const PROTECTED: &[&str] = &[
    "WpnService",
    "WpnUserService",
    "ClipSVC",
    "AppXSvc",
    "wuauserv",
    "UsoSvc",
    "WinDefend",
    "VaultSvc",
    "SamSs",
];

#[derive(Serialize, Deserialize, Default)]
struct RestoreFile {
    version: u32,
    applied_unix: u64,
    /// Service name → prior StartType (2 auto, 3 manual, 4 disabled).
    services: Vec<SavedService>,
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedService {
    name: String,
    start_type: u32,
}

pub fn restore_path() -> PathBuf {
    logutil::app_dir().join(RESTORE_FILE)
}

/// Applied ⇔ the restore journal exists.
pub fn is_applied() -> bool {
    restore_path().is_file()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Partial(String),
    Cancelled,
    Failed(String),
}

/// UI action (blocking — run off the UI thread): HKCU background block, then UAC helper.
pub fn apply_elevated() -> Outcome {
    let hkcu = slim_hosts::apply_msa_background_block();
    logutil::info(&format!("msa_cut: HKCU background block — {hkcu} value(s)"));
    run_elevated("apply")
}

/// UI action (blocking): UAC helper restores services, then the HKCU half.
pub fn restore_elevated() -> Outcome {
    let outcome = if is_applied() {
        run_elevated("restore")
    } else {
        Outcome::Done
    };
    let hkcu = slim_hosts::restore_msa_background_block();
    logutil::info(&format!("msa_cut: HKCU background restore — {hkcu} value(s)"));
    outcome
}

/// Explorer panic restore: HKCU half synchronously; SCM half via a fire-and-forget UAC
/// helper (the shell is about to exit 42 — never block that path on a prompt).
pub fn restore_for_explorer() {
    let hkcu = slim_hosts::restore_msa_background_block();
    if hkcu > 0 {
        logutil::info(&format!("msa_cut: explorer restore — HKCU {hkcu} value(s)"));
    }
    if !is_applied() {
        return;
    }
    // Already elevated (rare): do it in-process.
    if let Ok(0) = restore_services(&restore_path()) {
        logutil::info("msa_cut: explorer restore — services restored in-process");
        return;
    }
    let _ = launch_helper("restore", false);
    logutil::info("msa_cut: explorer restore — elevated service restore requested (UAC)");
}

fn run_elevated(action: &str) -> Outcome {
    let outcome = launch_helper(action, true);
    logutil::info(&format!("msa_cut: elevated {action} → {outcome:?}"));
    outcome
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn launch_helper(action: &str, wait: bool) -> Outcome {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return Outcome::Failed(format!("current_exe: {err}")),
    };
    // Pass the journal path explicitly: an over-the-shoulder admin has another %LOCALAPPDATA%.
    let params = format!("--msa-cut {action} \"{}\"", restore_path().display());
    let file = wide_z(&exe.to_string_lossy());
    let params = wide_z(&params);
    let verb = wide_z("runas");
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if let Err(err) = ShellExecuteExW(&mut info) {
            return if GetLastError() == ERROR_CANCELLED {
                Outcome::Cancelled
            } else {
                Outcome::Failed(format!("ShellExecuteEx runas: {err}"))
            };
        }
        if info.hProcess.is_invalid() {
            return Outcome::Failed("runas: no process handle".into());
        }
        if !wait {
            let _ = CloseHandle(info.hProcess);
            return Outcome::Done;
        }
        let waited = WaitForSingleObject(info.hProcess, HELPER_TIMEOUT_MS);
        let mut code = 0u32;
        let got = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        if waited != WAIT_OBJECT_0 || got.is_err() {
            Outcome::Failed("elevated helper did not finish".into())
        } else if code == 0 {
            Outcome::Done
        } else if code == 1 {
            Outcome::Partial("some services refused the change — see liteshell.log".into())
        } else {
            Outcome::Failed(format!("elevated helper exit={code}"))
        }
    }
}

/// `liteshell.exe --msa-cut apply|restore <json>` (elevated). 0 ok, 1 partial, 2 error.
pub fn run_helper(action: Option<&str>, path: Option<&str>) -> i32 {
    logutil::init();
    let path = path.map(PathBuf::from).unwrap_or_else(restore_path);
    let result = match action {
        Some("apply") => apply_services(&path),
        Some("restore") => restore_services(&path),
        other => {
            logutil::error(&format!("msa_cut: --msa-cut bad action {other:?}"));
            return 2;
        }
    };
    match result {
        Ok(0) => 0,
        Ok(failed) => {
            logutil::info(&format!("msa_cut: helper finished with {failed} refusal(s)"));
            1
        }
        Err(err) => {
            logutil::error(&format!("msa_cut: helper failed: {err}"));
            2
        }
    }
}

struct Scm(SC_HANDLE);

impl Drop for Scm {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open_scm() -> Result<Scm, String> {
    unsafe {
        OpenSCManagerW(
            PCWSTR::null(),
            PCWSTR::null(),
            SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
        )
        .map(Scm)
        .map_err(|e| format!("OpenSCManager: {e}"))
    }
}

fn open_service(scm: &Scm, name: &str, access: u32) -> Option<Scm> {
    let name = wide_z(name);
    unsafe { OpenServiceW(scm.0, PCWSTR(name.as_ptr()), access).ok().map(Scm) }
}

/// Right after a failed `open_service`: the service is simply not installed.
fn service_missing() -> bool {
    unsafe { GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST }
}

fn query_start_type(svc: &Scm) -> Option<u32> {
    unsafe {
        let mut needed = 0u32;
        let _ = QueryServiceConfigW(svc.0, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        // u64 backing keeps QUERY_SERVICE_CONFIGW pointer-aligned.
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
        QueryServiceConfigW(svc.0, Some(cfg), needed, &mut needed).ok()?;
        Some((*cfg).dwStartType.0)
    }
}

fn change_start_type(svc: &Scm, start: SERVICE_START_TYPE) -> Result<(), String> {
    unsafe {
        ChangeServiceConfigW(
            svc.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            start,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
        .map_err(|e| e.to_string())
    }
}

fn stop_service(scm: &Scm, name: &str) {
    if let Some(svc) = open_service(scm, name, SERVICE_STOP) {
        let mut status = SERVICE_STATUS::default();
        match unsafe { ControlService(svc.0, SERVICE_CONTROL_STOP, &mut status) } {
            Ok(()) => logutil::info(&format!("msa_cut: stop {name} requested")),
            Err(err) => logutil::info(&format!("msa_cut: stop {name} skipped ({err})")),
        }
    }
}

/// Names of running per-user instances `<template>_<luid>`.
fn per_user_instances(scm: &Scm, template: &str) -> Vec<String> {
    let prefix = format!("{}_", template.to_ascii_lowercase());
    let mut out = Vec::new();
    unsafe {
        let mut needed = 0u32;
        let mut count = 0u32;
        let mut resume = 0u32;
        let _ = EnumServicesStatusExW(
            scm.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            None,
            &mut needed,
            &mut count,
            Some(&mut resume),
            PCWSTR::null(),
        );
        if GetLastError() != ERROR_MORE_DATA || needed == 0 {
            return out;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8);
        resume = 0;
        if EnumServicesStatusExW(
            scm.0,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            Some(bytes),
            &mut needed,
            &mut count,
            Some(&mut resume),
            PCWSTR::null(),
        )
        .is_err()
        {
            return out;
        }
        let items = std::slice::from_raw_parts(
            buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW,
            count as usize,
        );
        for item in items {
            if let Ok(name) = item.lpServiceName.to_string() {
                if name.to_ascii_lowercase().starts_with(&prefix) {
                    out.push(name);
                }
            }
        }
    }
    out
}

fn load_journal(path: &Path) -> Option<RestoreFile> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn save_journal(path: &Path, journal: &RestoreFile) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::to_string_pretty(journal).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Elevated: journal prior StartTypes (first apply wins — a re-apply never overwrites the
/// original state), then switch + stop. Returns the number of refusals.
fn apply_services(path: &Path) -> Result<usize, String> {
    let scm = open_scm()?;
    let mut journal = load_journal(path).unwrap_or(RestoreFile {
        version: 1,
        ..Default::default()
    });
    journal.applied_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for t in TARGETS {
        if PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(t.name)) {
            continue;
        }
        if journal.services.iter().any(|s| s.name.eq_ignore_ascii_case(t.name)) {
            continue;
        }
        let Some(svc) = open_service(&scm, t.name, SERVICE_QUERY_CONFIG) else {
            continue; // not installed on this edition
        };
        if let Some(start_type) = query_start_type(&svc) {
            journal.services.push(SavedService {
                name: t.name.to_string(),
                start_type,
            });
        }
    }
    // Journal hits the disk before the first SCM change.
    save_journal(path, &journal)?;

    let mut refused = 0usize;
    for t in TARGETS {
        if PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(t.name)) {
            continue;
        }
        let Some(svc) = open_service(&scm, t.name, SERVICE_CHANGE_CONFIG) else {
            if !service_missing() {
                refused += 1;
                logutil::info(&format!("msa_cut: {} open refused (not elevated?)", t.name));
            }
            continue;
        };
        match change_start_type(&svc, t.start) {
            Ok(()) => logutil::info(&format!("msa_cut: {} → start={}", t.name, t.start.0)),
            Err(err) => {
                refused += 1;
                logutil::info(&format!("msa_cut: {} change refused ({err})", t.name));
            }
        }
        stop_service(&scm, t.name);
        if t.per_user {
            for instance in per_user_instances(&scm, t.name) {
                stop_service(&scm, &instance);
            }
        }
    }
    Ok(refused)
}

/// Elevated: replay the journal and delete it when every service went back.
fn restore_services(path: &Path) -> Result<usize, String> {
    let Some(journal) = load_journal(path) else {
        return Ok(0);
    };
    let scm = open_scm()?;
    let mut refused = 0usize;
    for saved in &journal.services {
        let Some(svc) = open_service(&scm, &saved.name, SERVICE_CHANGE_CONFIG) else {
            if !service_missing() {
                refused += 1; // access denied — keep the journal
            }
            continue;
        };
        match change_start_type(&svc, SERVICE_START_TYPE(saved.start_type)) {
            Ok(()) => logutil::info(&format!(
                "msa_cut: restore {} → start={}",
                saved.name, saved.start_type
            )),
            Err(err) => {
                refused += 1;
                logutil::info(&format!("msa_cut: restore {} refused ({err})", saved.name));
            }
        }
    }
    if refused == 0 {
        let _ = std::fs::remove_file(path);
        logutil::info("msa_cut: services restored; journal removed");
        Ok(0)
    } else if refused == journal.services.len() {
        // Nothing changed at all — not elevated. Keep the journal.
        Err("no service could be changed (not elevated?)".into())
    } else {
        Ok(refused)
    }
}

/// Status line for Settings: `(name, current start type)` of each profile service.
pub fn current_states() -> Vec<(&'static str, Option<u32>)> {
    let Ok(scm) = open_scm() else {
        return TARGETS.iter().map(|t| (t.name, None)).collect();
    };
    TARGETS
        .iter()
        .map(|t| {
            let state = open_service(&scm, t.name, SERVICE_QUERY_CONFIG)
                .and_then(|svc| query_start_type(&svc));
            (t.name, state)
        })
        .collect()
}

static JOB_BUSY: AtomicBool = AtomicBool::new(false);
static JOB_STATUS: Mutex<Option<String>> = Mutex::new(None);
static STATES: Mutex<Option<(Instant, Vec<(&'static str, Option<u32>)>)>> = Mutex::new(None);

/// Settings button: run apply / restore off the UI thread; repaint `ctx` when done.
pub fn spawn_job(apply: bool, ctx: egui::Context) {
    if JOB_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let outcome = if apply {
            apply_elevated()
        } else {
            restore_elevated()
        };
        let text = match outcome {
            Outcome::Done if apply => "Застосовано. Перезайдіть у сесію.".to_string(),
            Outcome::Done => "Служби повернуто.".to_string(),
            Outcome::Partial(why) => format!("Частково: {why}"),
            Outcome::Cancelled => "UAC скасовано — нічого не змінено.".to_string(),
            Outcome::Failed(err) => format!("Помилка: {err}"),
        };
        *JOB_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
        *STATES.lock().unwrap_or_else(|e| e.into_inner()) = None;
        JOB_BUSY.store(false, Ordering::SeqCst);
        ctx.request_repaint();
    });
}

pub fn job_busy() -> bool {
    JOB_BUSY.load(Ordering::SeqCst)
}

pub fn job_status() -> Option<String> {
    JOB_STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `current_states` cached for a few seconds — Settings paints every frame.
pub fn states_cached() -> Vec<(&'static str, Option<u32>)> {
    let mut guard = STATES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, states)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return states.clone();
        }
    }
    let states = current_states();
    *guard = Some((Instant::now(), states.clone()));
    states
}

pub fn start_type_label(start: u32) -> &'static str {
    match SERVICE_START_TYPE(start) {
        SERVICE_AUTO_START => "Auto",
        SERVICE_DEMAND_START => "Manual",
        SERVICE_DISABLED => "Disabled",
        _ => "Boot/System",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_never_lists_protected_services() {
        for t in TARGETS {
            assert!(
                !PROTECTED.iter().any(|p| p.eq_ignore_ascii_case(t.name)),
                "{} must not be in the MSA profile",
                t.name
            );
        }
    }

    #[test]
    fn journal_roundtrip() {
        let j = RestoreFile {
            version: 1,
            applied_unix: 1,
            services: vec![SavedService {
                name: "wlidsvc".into(),
                start_type: 3,
            }],
        };
        let text = serde_json::to_string(&j).unwrap();
        let back: RestoreFile = serde_json::from_str(&text).unwrap();
        assert_eq!(back.services[0].name, "wlidsvc");
        assert_eq!(back.services[0].start_type, 3);
    }
}
