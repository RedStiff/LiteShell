//! Thin «Оновлення Windows» page (see `docs/windows-update-access.md`).
//! Sole-shell has no Settings host for `ms-settings:windowsupdate`, so LiteShell shows a small
//! card: when Windows Update last searched / installed (wuapi `IAutomaticUpdates2`) and a
//! «Перевірити» button that asks the Update Orchestrator for a scan (`UsoClient StartScan`),
//! then lists pending updates (`IsInstalled=0 and IsHidden=0`) so the user can install a
//! chosen subset (wuapi download + install). No automatic reboot.
//! `wuauserv` / `UsoSvc` stay as they are — this only talks to them.
//! The UI is the floating chrome window in `ui.rs`.
//!
//! «Контроль автооновлень»: the user picks an [`AutoMode`] (saved in `settings.json`); LiteShell
//! writes the documented AU policy values under `HKLM\SOFTWARE\Policies\…\WindowsUpdate\AU`
//! (notify before download / automatic updates off) and re-applies them on every shell start.
//! HKLM needs elevation: a non-elevated write reports [`ApplyOutcome::NeedsAdmin`] and the page
//! offers an explicit UAC run of `liteshell.exe --wu-policy <mode>` ([`run_policy_helper`]).

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{BSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND,
    ERROR_SUCCESS, FILETIME, SYSTEMTIME, VARIANT_FALSE, VARIANT_TRUE, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::Foundation::DECIMAL;
use windows::Win32::System::UpdateAgent::{
    orcSucceeded, orcSucceededWithErrors, AutomaticUpdates, AutomaticUpdatesNotificationLevel,
    IAutomaticUpdates2, IUpdate, IUpdateCollection, IUpdateSession, UpdateCollection,
    UpdateSession, irbAlwaysRequiresReboot, irbCanRequestReboot,
};
use windows::Win32::UI::Shell::{
    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::Win32::System::Variant::{VARIANT, VT_DATE};

use crate::loc;
use crate::logutil;

/// After `UsoClient StartScan`, give the orchestrator this long before counting. On some
/// machines `LastSearchSuccessDate` never moves after StartScan, so the count must not wait
/// for it — the date only lets the settle end early and makes an offline zero trustworthy.
const SCAN_SETTLE: Duration = Duration::from_secs(10);
const SCAN_POLL: Duration = Duration::from_secs(5);
/// The offline search reads the local cache and answers in seconds.
const OFFLINE_TIMEOUT: Duration = Duration::from_secs(15);
/// Whole «Перевірити» run, StartScan included; the online search gets what is left of it.
const SCAN_BUDGET: Duration = Duration::from_secs(90);
/// Same filter as the Settings page: not installed, not hidden by the user.
const PENDING_CRITERIA: &str = "IsInstalled=0 and IsHidden=0";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

type Opener = Box<dyn Fn() + Send + Sync>;

static OPENER: OnceLock<Opener> = OnceLock::new();

/// How `open` reaches the egui loop (an `EventLoopProxy` send).
pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

/// Show the Update window, or bring it to the front. Safe from any thread.
pub fn open() {
    match OPENER.get() {
        Some(opener) => opener(),
        None => logutil::info("windows_update: open ignored — UI not running yet"),
    }
}

/// Last known Windows Update results; dates are local and already formatted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub last_search: Option<String>,
    pub last_install: Option<String>,
    /// wuapi was not reachable at all.
    pub unavailable: bool,
}

/// Read the last search / install dates. Blocking COM call — run off the UI thread.
pub fn read_status() -> Status {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let updates: windows::core::Result<IAutomaticUpdates2> = unsafe {
        CoCreateInstance(&AutomaticUpdates, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER)
    };
    let results = updates.and_then(|updates| unsafe { updates.Results() });
    let results = match results {
        Ok(results) => results,
        Err(err) => {
            logutil::info(&format!("windows_update: wuapi unavailable: {err}"));
            return Status {
                unavailable: true,
                ..Status::default()
            };
        }
    };
    let status = Status {
        last_search: unsafe { results.LastSearchSuccessDate() }
            .ok()
            .and_then(|date| format_ole_date(&date)),
        last_install: unsafe { results.LastInstallationSuccessDate() }
            .ok()
            .and_then(|date| format_ole_date(&date)),
        unavailable: false,
    };
    logutil::info(&format!(
        "windows_update: status search={:?} install={:?}",
        status.last_search, status.last_install
    ));
    status
}

/// One pending update from wuapi (safe to show / select in the UI).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingUpdate {
    /// `IUpdateIdentity::UpdateID` — stable across searches.
    pub id: String,
    pub revision: i32,
    pub title: String,
    /// First KB article id if any (e.g. `5005565`), without a `KB` prefix.
    pub kb: String,
    pub size_bytes: Option<u64>,
    pub downloaded: bool,
    pub may_need_reboot: bool,
}

impl PendingUpdate {
    pub fn size_label(&self) -> String {
        match self.size_bytes {
            Some(bytes) if bytes >= 1_048_576 => {
                format!("{:.1} MB", bytes as f64 / 1_048_576.0)
            }
            Some(bytes) if bytes >= 1024 => format!("{} KB", bytes / 1024),
            Some(bytes) => format!("{bytes} B"),
            None => loc::t("розмір н/д", "size n/a").into(),
        }
    }

    pub fn subtitle(&self) -> String {
        let mut parts = Vec::new();
        if !self.kb.is_empty() {
            parts.push(format!("KB{}", self.kb));
        }
        parts.push(self.size_label());
        if self.downloaded {
            parts.push(loc::t("завантажено", "downloaded").into());
        }
        if self.may_need_reboot {
            parts.push(loc::t("може потребувати перезавантаження", "may need a restart").into());
        }
        parts.join(" · ")
    }
}

/// Pending updates after a scan, from the wuapi search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    /// Listed updates (count = `updates.len()`).
    List(Vec<PendingUpdate>),
    /// The search did not answer in time; it keeps running detached.
    TimedOut,
    Failed(String),
}

impl Pending {
    pub fn count(&self) -> Option<u32> {
        match self {
            Pending::List(list) => Some(list.len() as u32),
            _ => None,
        }
    }
}

/// What «Перевірити» ended with.
#[derive(Clone, Debug)]
pub struct ScanResult {
    pub status: Status,
    /// The last-search date moved during the run — the orchestrator scan finished.
    pub landed: bool,
    pub pending: Pending,
}

/// Result of downloading + installing a user-selected subset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallOutcome {
    /// `installed` updates finished; `reboot` — Windows wants a restart (we never reboot).
    Done { installed: u32, reboot: bool },
    /// No matching pending updates (already installed / stale list).
    NothingToDo,
    NeedsAdmin,
    Failed(String),
}

/// `UsoClient StartScan`, a short settle ([`SCAN_SETTLE`], ends early if the last-search date
/// moves), then an offline pending count; if that is not conclusive — an online count bounded
/// by the rest of [`SCAN_BUDGET`]. `before` is the last-search date the caller showed. `Err` —
/// UsoClient could not be started. Blocking (up to ~`SCAN_BUDGET`) — run off the UI thread.
pub fn start_scan(before: Option<String>) -> Result<ScanResult, String> {
    let started = Instant::now();
    let deadline = started + SCAN_BUDGET;
    let exe = uso_client();
    logutil::info(&format!("windows_update: {} StartScan", exe.display()));
    let code = Command::new(&exe)
        .arg("StartScan")
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|err| {
            logutil::error(&format!("windows_update: UsoClient spawn failed: {err}"));
            loc::owned(
                format!("Не вдалося запустити UsoClient.exe: {err}"),
                format!("Could not start UsoClient.exe: {err}"),
            )
        })?;
    logutil::info(&format!("windows_update: UsoClient StartScan exit={code}"));
    let settle_end = Instant::now() + SCAN_SETTLE;
    let mut status = loop {
        std::thread::sleep(SCAN_POLL.min(settle_end.saturating_duration_since(Instant::now())));
        let status = read_status();
        if status.unavailable || status.last_search != before || Instant::now() >= settle_end {
            break status;
        }
    };
    let mut landed = !status.unavailable && status.last_search != before;
    let pending = if status.unavailable {
        Pending::Failed("wuapi unavailable".into())
    } else {
        let offline = list_pending_bounded(false, OFFLINE_TIMEOUT);
        logutil::info(&format!(
            "windows_update: offline pending={:?} landed={landed} t={:?}",
            offline.count(),
            started.elapsed()
        ));
        if needs_online(landed, &offline) {
            let left = deadline.saturating_duration_since(Instant::now());
            let online = list_pending_bounded(true, left.max(SCAN_POLL));
            // The online search is a scan of its own — pick up the date it may have moved.
            let fresh = read_status();
            if !fresh.unavailable {
                landed |= fresh.last_search != before;
                status = fresh;
            }
            match (&online, &offline) {
                // A cached list beats an online search that gave up.
                (Pending::TimedOut | Pending::Failed(_), Pending::List(_)) => offline,
                _ => online,
            }
        } else {
            offline
        }
    };
    logutil::info(&format!(
        "windows_update: scan landed={landed} pending={pending:?} elapsed={:?}",
        started.elapsed()
    ));
    Ok(ScanResult {
        status,
        landed,
        pending,
    })
}

/// The offline count is final when it found something, or found nothing in a cache that the
/// just-finished scan refreshed. Otherwise (stale zero, failure, timeout) ask the service.
fn needs_online(landed: bool, offline: &Pending) -> bool {
    match offline {
        Pending::List(list) if list.is_empty() => !landed,
        Pending::List(_) => false,
        Pending::TimedOut | Pending::Failed(_) => true,
    }
}

/// wuapi `Search(PENDING_CRITERIA)` on its own thread, bounded by `timeout`.
fn list_pending_bounded(online: bool, timeout: Duration) -> Pending {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = search_pending_list(online);
        if tx.send(result.clone()).is_err() {
            logutil::info(&format!(
                "windows_update: late search (online={online}) result {:?}",
                result.as_ref().map(|v| v.len())
            ));
        }
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(list)) => Pending::List(list),
        Ok(Err(err)) => Pending::Failed(err),
        Err(_) => Pending::TimedOut,
    }
}

fn search_pending_list(online: bool) -> Result<Vec<PendingUpdate>, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let collection = search_collection(online)?;
        let count = collection.Count().map_err(|err| format!("Updates.Count: {err}"))?;
        let mut out = Vec::with_capacity(count.max(0) as usize);
        for index in 0..count {
            let update = collection
                .get_Item(index)
                .map_err(|err| format!("Updates.Item({index}): {err}"))?;
            if let Some(entry) = pending_from_update(&update) {
                out.push(entry);
            }
        }
        Ok(out)
    }
}

unsafe fn search_collection(online: bool) -> Result<IUpdateCollection, String> {
    unsafe {
        let session: IUpdateSession =
            CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER)
                .map_err(|err| format!("UpdateSession: {err}"))?;
        let _ = session.SetClientApplicationID(&BSTR::from("LiteShell"));
        let searcher = session
            .CreateUpdateSearcher()
            .map_err(|err| format!("CreateUpdateSearcher: {err}"))?;
        let _ = searcher.SetOnline(if online { VARIANT_TRUE } else { VARIANT_FALSE });
        let result = searcher
            .Search(&BSTR::from(PENDING_CRITERIA))
            .map_err(|err| format!("Search(online={online}): {err}"))?;
        let code = result.ResultCode().map_err(|err| format!("ResultCode: {err}"))?;
        if code != orcSucceeded && code != orcSucceededWithErrors {
            return Err(format!("Search result code {}", code.0));
        }
        result
            .Updates()
            .map_err(|err| format!("Updates: {err}"))
    }
}

unsafe fn pending_from_update(update: &IUpdate) -> Option<PendingUpdate> {
    unsafe {
        let identity = update.Identity().ok()?;
        let id = identity.UpdateID().ok()?.to_string();
        if id.is_empty() {
            return None;
        }
        let revision = identity.RevisionNumber().unwrap_or(0);
        let title = update
            .Title()
            .map(|t| t.to_string())
            .unwrap_or_else(|_| id.clone());
        let kb = update
            .KBArticleIDs()
            .ok()
            .and_then(|kbs| {
                let n = kbs.Count().ok()?;
                (n > 0).then(|| kbs.get_Item(0).ok().map(|b| b.to_string())).flatten()
            })
            .unwrap_or_default();
        let size_bytes = update.MaxDownloadSize().ok().and_then(decimal_to_u64);
        let downloaded = update
            .IsDownloaded()
            .map(|v| v.as_bool())
            .unwrap_or(false);
        let may_need_reboot = update
            .InstallationBehavior()
            .ok()
            .and_then(|b| b.RebootBehavior().ok())
            .is_some_and(|b| b == irbAlwaysRequiresReboot || b == irbCanRequestReboot);
        Some(PendingUpdate {
            id,
            revision,
            title,
            kb,
            size_bytes,
            downloaded,
            may_need_reboot,
        })
    }
}

fn decimal_to_u64(value: DECIMAL) -> Option<u64> {
    unsafe {
        let scale = u32::from(value.Anonymous1.Anonymous.scale);
        let sign = value.Anonymous1.Anonymous.sign;
        if sign & 0x80 != 0 {
            return None;
        }
        let lo = value.Anonymous2.Lo64;
        if scale == 0 {
            return Some(lo);
        }
        let factor = 10u64.checked_pow(scale)?;
        Some(lo / factor)
    }
}

/// Download and install the pending updates whose [`PendingUpdate::id`] is in `ids`.
/// Blocking (can take many minutes) — always run off the UI thread. Never reboots.
pub fn install_by_ids(ids: &[String]) -> InstallOutcome {
    if ids.is_empty() {
        return InstallOutcome::NothingToDo;
    }
    let wanted: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    logutil::info(&format!(
        "windows_update: install_by_ids count={}",
        wanted.len()
    ));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let collection = match search_collection(true).or_else(|err| {
            logutil::info(&format!(
                "windows_update: online search for install failed ({err}); trying offline"
            ));
            search_collection(false)
        }) {
            Ok(c) => c,
            Err(err) => return InstallOutcome::Failed(err),
        };
        let selected: IUpdateCollection = match CoCreateInstance(
            &UpdateCollection,
            None,
            CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
        ) {
            Ok(c) => c,
            Err(err) => return InstallOutcome::Failed(format!("UpdateCollection: {err}")),
        };
        let count = match collection.Count() {
            Ok(n) => n,
            Err(err) => return InstallOutcome::Failed(format!("Count: {err}")),
        };
        for index in 0..count {
            let Ok(update) = collection.get_Item(index) else {
                continue;
            };
            let Ok(identity) = update.Identity() else {
                continue;
            };
            let Ok(id) = identity.UpdateID() else {
                continue;
            };
            let id = id.to_string();
            if !wanted.contains(id.as_str()) {
                continue;
            }
            if let Ok(accepted) = update.EulaAccepted() {
                if !accepted.as_bool() {
                    if let Err(err) = update.AcceptEula() {
                        return classify_install_err(format!("AcceptEula: {err}"));
                    }
                }
            }
            if let Err(err) = selected.Add(&update) {
                return classify_install_err(format!("Add: {err}"));
            }
        }
        let selected_count = selected.Count().unwrap_or(0);
        if selected_count <= 0 {
            return InstallOutcome::NothingToDo;
        }
        let session: IUpdateSession = match CoCreateInstance(
            &UpdateSession,
            None,
            CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
        ) {
            Ok(s) => s,
            Err(err) => return InstallOutcome::Failed(format!("UpdateSession: {err}")),
        };
        let _ = session.SetClientApplicationID(&BSTR::from("LiteShell"));
        let downloader = match session.CreateUpdateDownloader() {
            Ok(d) => d,
            Err(err) => return InstallOutcome::Failed(format!("CreateUpdateDownloader: {err}")),
        };
        if let Err(err) = downloader.SetUpdates(&selected) {
            return classify_install_err(format!("Downloader.SetUpdates: {err}"));
        }
        // Titles, for the per-update reasons of a failure.
        let titles: Vec<String> = (0..selected_count)
            .map(|i| selected.get_Item(i).and_then(|u| u.Title()).map(|t| t.to_string()).unwrap_or_default())
            .collect();
        match downloader.Download() {
            Ok(result) => {
                if let Ok(code) = result.ResultCode() {
                    if code != orcSucceeded && code != orcSucceededWithErrors {
                        let reasons: Vec<(String, i32)> = (0..selected_count)
                            .filter_map(|i| {
                                let r = result.GetUpdateResult(i).ok()?;
                                let hr = r.HResult().unwrap_or(0);
                                (hr != 0).then(|| (titles.get(i as usize).cloned().unwrap_or_default(), hr))
                            })
                            .collect();
                        return failed_with(loc::t("завантаження", "download"), code.0, &reasons);
                    }
                }
            }
            Err(err) => return classify_install_err(format!("Download: {err}")),
        }
        let installer = match session.CreateUpdateInstaller() {
            Ok(i) => i,
            Err(err) => return InstallOutcome::Failed(format!("CreateUpdateInstaller: {err}")),
        };
        if let Err(err) = installer.SetUpdates(&selected) {
            return classify_install_err(format!("Installer.SetUpdates: {err}"));
        }
        match installer.Install() {
            Ok(result) => {
                let code = result.ResultCode().ok();
                let reboot = result.RebootRequired().map(|v| v.as_bool()).unwrap_or(false);
                if let Some(code) = code {
                    if code != orcSucceeded && code != orcSucceededWithErrors {
                        let reasons: Vec<(String, i32)> = (0..selected_count)
                            .filter_map(|i| {
                                let r = result.GetUpdateResult(i).ok()?;
                                let hr = r.HResult().unwrap_or(0);
                                (hr != 0).then(|| (titles.get(i as usize).cloned().unwrap_or_default(), hr))
                            })
                            .collect();
                        return failed_with(loc::t("встановлення", "install"), code.0, &reasons);
                    }
                }
                logutil::info(&format!(
                    "windows_update: install done n={selected_count} reboot={reboot}"
                ));
                InstallOutcome::Done {
                    installed: selected_count as u32,
                    reboot,
                }
            }
            Err(err) => classify_install_err(format!("Install: {err}")),
        }
    }
}

/// Windows Update codes that mean «not with these rights».
fn needs_admin_hr(hr: i32) -> bool {
    matches!(hr as u32, 0x8024_0044 | 0x8007_0005 | 0x8024_002E | 0x8024_0020)
}

/// A Windows Update `HRESULT` in words (the frequent ones).
pub fn hresult_text(hr: i32) -> String {
    let words = match hr as u32 {
        0x8024_0044 => loc::t("потрібні права адміністратора", "administrator rights needed"),
        0x8007_0005 => loc::t("доступ заборонено", "access denied"),
        0x8024_0020 => loc::t("потрібна взаємодія з користувачем", "user interaction needed"),
        0x8024_002E => loc::t("доступ до служби оновлень заблоковано", "access to the update service is blocked"),
        0x8024_200B => loc::t("не вдалося встановити пакет", "the package failed to install"),
        0x8024_0022 => loc::t("усі оновлення завершились помилкою", "every update failed"),
        0x8024_000E => loc::t("помилка в метаданих оновлення", "bad update metadata"),
        0x8024_0017 => loc::t("оновлення не підходить цьому ПК", "the update does not apply to this PC"),
        0x8024_A10A => loc::t("служба оновлень зупиняється", "the update service is shutting down"),
        0x8024_00BB => loc::t("недостатньо місця на диску", "not enough disk space"),
        0x8007_0070 => loc::t("недостатньо місця на диску", "not enough disk space"),
        0x8024_402C | 0x8024_401C | 0x8024_4022 => loc::t("немає зв'язку з сервером оновлень", "no connection to the update server"),
        0x800F_0922 => loc::t("Windows не змогла застосувати оновлення", "Windows could not apply the update"),
        _ => "",
    };
    if words.is_empty() {
        format!("0x{:08X}", hr as u32)
    } else {
        format!("{words} (0x{:08X})", hr as u32)
    }
}

/// A failed download / install: `NeedsAdmin` when that is the reason, else every update's own.
fn failed_with(stage: &str, code: i32, reasons: &[(String, i32)]) -> InstallOutcome {
    for (title, hr) in reasons {
        // «Needs administrator» is not a failure: the elevated helper takes over.
        let line = format!("windows_update: {stage} failed «{title}» {}", hresult_text(*hr));
        if needs_admin_hr(*hr) { logutil::info(&format!("{line} → elevated helper")) } else { logutil::error(&line) }
    }
    // Any one of them: the helper installs the lot (already installed ones are no longer pending).
    if reasons.iter().any(|(_, hr)| needs_admin_hr(*hr)) {
        return InstallOutcome::NeedsAdmin;
    }
    if reasons.is_empty() {
        logutil::error(&format!("windows_update: {stage} result code {code}"));
        return InstallOutcome::Failed(loc::owned(format!("{stage}: код {code}"), format!("{stage}: code {code}")));
    }
    InstallOutcome::Failed(
        reasons.iter().map(|(t, hr)| format!("«{t}»: {}", hresult_text(*hr))).collect::<Vec<_>>().join("; "),
    )
}

// ---- installing with administrator rights ----

fn install_result_path() -> PathBuf {
    logutil::app_dir().join("wu-install-result.json")
}

/// `liteshell.exe --wu-install <UpdateID>…` (elevated): install and leave the outcome in
/// `wu-install-result.json` (same user profile) for the shell to read. 0 = done.
pub fn run_install_helper(ids: &[String]) -> i32 {
    logutil::init();
    let ids: Vec<String> = ids.iter().filter(|id| id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).cloned().collect();
    let outcome = install_by_ids(&ids);
    logutil::info(&format!("windows_update: elevated install {outcome:?}"));
    let code = if matches!(outcome, InstallOutcome::Done { .. } | InstallOutcome::NothingToDo) { 0 } else { 1 };
    let _ = std::fs::write(install_result_path(), serde_json::to_string(&outcome).unwrap_or_default());
    code
}

/// Install with UAC (the helper above), waiting for it — hours at most. Blocking.
pub fn install_elevated(ids: &[String]) -> InstallOutcome {
    let _ = std::fs::remove_file(install_result_path());
    let params = std::iter::once("--wu-install".to_string()).chain(ids.iter().cloned()).collect::<Vec<_>>().join(" ");
    let run = crate::power_page::run_elevated_wait(&params, 4 * 3600 * 1000);
    let read = std::fs::read_to_string(install_result_path()).ok().and_then(|t| serde_json::from_str::<InstallOutcome>(&t).ok());
    match (run, read) {
        (_, Some(outcome)) => outcome,
        (Err(err), None) => InstallOutcome::Failed(err),
        (Ok(()), None) => InstallOutcome::Failed(loc::t("помічник не залишив результату", "the helper left no result").into()),
    }
}

fn classify_install_err(err: String) -> InstallOutcome {
    let lower = err.to_ascii_lowercase();
    if lower.contains("access is denied")
        || lower.contains("0x80070005")
        || lower.contains("e_accessdenied")
        || lower.contains("0x80240044") // WU_E_NOT_AUTHORIZED
    {
        logutil::info(&format!("windows_update: install needs admin ({err})"));
        InstallOutcome::NeedsAdmin
    } else {
        logutil::error(&format!("windows_update: install failed: {err}"));
        InstallOutcome::Failed(err)
    }
}

/// «Знайдено N оновлень» with the Ukrainian plural.
pub fn found_text(count: u32) -> String {
    let uk_noun = uk_updates_noun(count);
    let en_noun = if count == 1 { "update" } else { "updates" };
    loc::owned(
        format!("Знайдено {count} {uk_noun}."),
        format!("Found {count} {en_noun}."),
    )
}

/// LiteShell's automatic-update preference (`settings.json` → `windows_update_mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoMode {
    /// LiteShell does not manage the AU policy; choosing it clears the values LiteShell wrote.
    Windows,
    /// `AUOptions=2`: Windows only notifies; download and install are manual.
    #[default]
    NotifyDownload,
    /// `NoAutoUpdate=1`: automatic updates off; «Перевірити» still works.
    Disabled,
}

impl AutoMode {
    pub const ALL: [AutoMode; 3] = [AutoMode::NotifyDownload, AutoMode::Disabled, AutoMode::Windows];

    /// CLI token for `--wu-policy`.
    pub fn token(self) -> &'static str {
        match self {
            AutoMode::Windows => "windows",
            AutoMode::NotifyDownload => "notify",
            AutoMode::Disabled => "disabled",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            AutoMode::Windows => loc::t("Як у Windows", "Windows default"),
            AutoMode::NotifyDownload => loc::t("Лише сповіщати", "Notify only"),
            AutoMode::Disabled => loc::t("Вимкнути", "Turn off"),
        }
    }

    /// AU policy values for this mode; `None` = delete the value.
    fn wanted(self) -> [(&'static str, Option<u32>); 3] {
        match self {
            AutoMode::Windows => [(NO_AUTO_UPDATE, None), (AU_OPTIONS, None), (NO_AUTO_REBOOT, None)],
            AutoMode::NotifyDownload => [
                (NO_AUTO_UPDATE, Some(0)),
                (AU_OPTIONS, Some(AU_NOTIFY_DOWNLOAD)),
                (NO_AUTO_REBOOT, Some(1)),
            ],
            // `AUOptions=2` stays under «off» so flipping `NoAutoUpdate` back never lands on auto.
            AutoMode::Disabled => [
                (NO_AUTO_UPDATE, Some(1)),
                (AU_OPTIONS, Some(AU_NOTIFY_DOWNLOAD)),
                (NO_AUTO_REBOOT, Some(1)),
            ],
        }
    }
}

const AU_POLICY_KEY: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU";
const NO_AUTO_UPDATE: &str = "NoAutoUpdate";
const AU_OPTIONS: &str = "AUOptions";
const NO_AUTO_REBOOT: &str = "NoAutoRebootWithLoggedOnUsers";
/// `AUOptions` 2 = «Notify for download and auto install» (nothing downloads by itself).
const AU_NOTIFY_DOWNLOAD: u32 = 2;
/// The UAC prompt waits on the user; give up on the helper after this.
const HELPER_TIMEOUT: Duration = Duration::from_secs(180);

/// The AU policy values as they are in the registry (readable without admin).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuPolicy {
    pub no_auto_update: Option<u32>,
    pub au_options: Option<u32>,
    pub no_auto_reboot: Option<u32>,
}

impl AuPolicy {
    fn get(&self, name: &str) -> Option<u32> {
        match name {
            NO_AUTO_UPDATE => self.no_auto_update,
            AU_OPTIONS => self.au_options,
            _ => self.no_auto_reboot,
        }
    }

    /// Which LiteShell mode the policy amounts to; `None` — someone else's setup (e.g. AUOptions 4).
    pub fn mode(&self) -> Option<AutoMode> {
        match (self.no_auto_update, self.au_options) {
            (Some(1), _) => Some(AutoMode::Disabled),
            (_, Some(AU_NOTIFY_DOWNLOAD)) => Some(AutoMode::NotifyDownload),
            (None | Some(0), None) => Some(AutoMode::Windows),
            _ => None,
        }
    }

    /// Value writes / deletes needed to reach `mode`.
    fn changes(&self, mode: AutoMode) -> Vec<(&'static str, Option<u32>)> {
        mode.wanted()
            .into_iter()
            .filter(|(name, value)| self.get(name) != *value)
            .collect()
    }

    pub fn describe(&self) -> String {
        match self.mode() {
            Some(AutoMode::Windows) => loc::t(
                "не задано — Windows сама завантажує й встановлює",
                "not set — Windows downloads and installs on its own",
            )
            .into(),
            Some(AutoMode::NotifyDownload) => {
                loc::t("лише сповіщати перед завантаженням", "notify before download").into()
            }
            Some(AutoMode::Disabled) => {
                loc::t("автооновлення вимкнено", "automatic updates off").into()
            }
            None => {
                let raw = format!(
                    "AUOptions={:?}, NoAutoUpdate={:?}",
                    self.au_options, self.no_auto_update
                );
                loc::owned(format!("інша ({raw})"), format!("other ({raw})"))
            }
        }
    }
}

/// Current automatic-update posture for the page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Posture {
    pub policy: AuPolicy,
    /// wuapi `IAutomaticUpdatesSettings.NotificationLevel` (what the agent actually uses).
    pub level: Option<i32>,
}

/// Read the AU policy and the wuapi notification level. Blocking COM — off the UI thread.
pub fn read_posture() -> Posture {
    let policy = read_policy(HKEY_LOCAL_MACHINE, AU_POLICY_KEY);
    let level = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance::<_, IAutomaticUpdates2>(
            &AutomaticUpdates,
            None,
            CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
        )
        .and_then(|updates| updates.Settings())
        .and_then(|settings| {
            let _ = settings.Refresh();
            settings.NotificationLevel()
        })
    };
    let level = match level {
        Ok(AutomaticUpdatesNotificationLevel(level)) => Some(level),
        Err(err) => {
            logutil::info(&format!("windows_update: NotificationLevel unavailable: {err}"));
            None
        }
    };
    let posture = Posture { policy, level };
    logutil::info(&format!("windows_update: posture {posture:?}"));
    posture
}

/// `IAutomaticUpdatesSettings.NotificationLevel` in words.
pub fn level_text(level: i32) -> &'static str {
    match level {
        1 => loc::t("вимкнено", "off"),
        2 => loc::t("сповіщати перед завантаженням", "notify before download"),
        3 => loc::t(
            "завантажує сама, сповіщає перед встановленням",
            "downloads itself, notifies before install",
        ),
        4 => loc::t(
            "завантажує й встановлює за розкладом",
            "downloads and installs on a schedule",
        ),
        _ => loc::t("не налаштовано", "not configured"),
    }
}

/// What writing the AU policy ended with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The registry already matched.
    AlreadySet,
    Applied,
    /// HKLM refused the write — needs the elevated helper.
    NeedsAdmin,
    /// The user dismissed the UAC prompt.
    Cancelled,
    Failed(String),
}

/// Write the AU policy for `mode` without elevation (works when LiteShell already runs as admin).
pub fn apply_policy(mode: AutoMode) -> ApplyOutcome {
    let outcome = apply_policy_at(HKEY_LOCAL_MACHINE, AU_POLICY_KEY, mode);
    logutil::info(&format!(
        "windows_update: apply policy {} → {outcome:?}",
        mode.token()
    ));
    outcome
}

/// Shell start: keep the saved preference in force. `Windows` is left alone (nothing to enforce).
pub fn enforce_on_start(mode: AutoMode) {
    if mode == AutoMode::Windows {
        logutil::info("windows_update: auto-update mode=windows (unmanaged), nothing to apply");
        return;
    }
    match apply_policy(mode) {
        ApplyOutcome::NeedsAdmin => logutil::info(&format!(
            "windows_update: start enforce {} not in force — HKLM policy needs administrator \
             (Оновлення → «Застосувати як адміністратор»)",
            mode.token()
        )),
        outcome => logutil::info(&format!(
            "windows_update: start enforce {} → {outcome:?}",
            mode.token()
        )),
    }
}

/// Explicit UAC run of `liteshell.exe --wu-policy <mode>`; waits for it. Blocking — off the
/// UI thread.
pub fn apply_policy_elevated(mode: AutoMode) -> ApplyOutcome {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return ApplyOutcome::Failed(format!("current_exe: {err}")),
    };
    let file = wide_z(&exe.to_string_lossy());
    let params = wide_z(&format!("--wu-policy {}", mode.token()));
    let verb = wide_z("runas");
    let outcome = unsafe {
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
            if GetLastError() == ERROR_CANCELLED {
                ApplyOutcome::Cancelled
            } else {
                ApplyOutcome::Failed(format!("ShellExecuteEx runas: {err}"))
            }
        } else if info.hProcess.is_invalid() {
            ApplyOutcome::Failed("runas: no process handle".into())
        } else {
            let waited = WaitForSingleObject(info.hProcess, HELPER_TIMEOUT.as_millis() as u32);
            let mut code = 0u32;
            let got = GetExitCodeProcess(info.hProcess, &mut code);
            let _ = CloseHandle(info.hProcess);
            if waited != WAIT_OBJECT_0 || got.is_err() {
                ApplyOutcome::Failed("elevated helper did not finish".into())
            } else if code == 0 {
                ApplyOutcome::Applied
            } else {
                ApplyOutcome::Failed(format!("elevated helper exit={code}"))
            }
        }
    };
    logutil::info(&format!(
        "windows_update: elevated apply {} → {outcome:?}",
        mode.token()
    ));
    outcome
}

/// `liteshell.exe --wu-policy <mode>` (elevated): write the policy and exit. 0 = in force.
pub fn run_policy_helper(token: Option<&str>) -> i32 {
    logutil::init();
    let Some(mode) = token.and_then(AutoMode::from_token) else {
        logutil::error(&format!("windows_update: --wu-policy bad mode {token:?}"));
        return 2;
    };
    match apply_policy(mode) {
        ApplyOutcome::Applied | ApplyOutcome::AlreadySet => 0,
        _ => 1,
    }
}

fn read_policy(root: HKEY, subkey: &str) -> AuPolicy {
    let subkey = wide_z(subkey);
    let read = |name: &str| -> Option<u32> {
        let name = wide_z(name);
        let mut data = 0u32;
        let mut size = 4u32;
        let status = unsafe {
            RegGetValueW(
                root,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some(std::ptr::addr_of_mut!(data).cast()),
                Some(&mut size),
            )
        };
        (status == ERROR_SUCCESS).then_some(data)
    };
    AuPolicy {
        no_auto_update: read(NO_AUTO_UPDATE),
        au_options: read(AU_OPTIONS),
        no_auto_reboot: read(NO_AUTO_REBOOT),
    }
}

/// Write only the values that differ; `ERROR_ACCESS_DENIED` → [`ApplyOutcome::NeedsAdmin`].
fn apply_policy_at(root: HKEY, subkey: &str, mode: AutoMode) -> ApplyOutcome {
    let changes = read_policy(root, subkey).changes(mode);
    if changes.is_empty() {
        return ApplyOutcome::AlreadySet;
    }
    let refused = |status: WIN32_ERROR, what: &str| {
        if status == ERROR_ACCESS_DENIED {
            ApplyOutcome::NeedsAdmin
        } else {
            ApplyOutcome::Failed(format!("{what} status={}", status.0))
        }
    };
    let subkey_w = wide_z(subkey);
    let mut key = HKEY::default();
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return refused(status, "RegCreateKeyEx");
    }
    let mut outcome = ApplyOutcome::Applied;
    for (name, value) in changes {
        let name_w = wide_z(name);
        let status = unsafe {
            match value {
                Some(data) => RegSetValueExW(
                    key,
                    PCWSTR(name_w.as_ptr()),
                    Some(0),
                    REG_DWORD,
                    Some(&data.to_le_bytes()),
                ),
                None => match RegDeleteValueW(key, PCWSTR(name_w.as_ptr())) {
                    ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                    other => other,
                },
            }
        };
        logutil::info(&format!(
            "windows_update: AU {name} := {value:?} status={}",
            status.0
        ));
        if status != ERROR_SUCCESS {
            outcome = refused(status, name);
            break;
        }
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
    outcome
}

fn wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn uso_client() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join("UsoClient.exe")
}

/// wuapi dates are `VT_DATE` in UTC; `VT_EMPTY` when it never happened.
fn format_ole_date(date: &VARIANT) -> Option<String> {
    // `VariantToDouble` refuses `VT_DATE`; the value is the OLE date itself.
    let inner = unsafe { &date.Anonymous.Anonymous };
    if inner.vt != VT_DATE {
        return None;
    }
    let days = unsafe { inner.Anonymous.date };
    let ticks = ole_date_to_filetime(days)?;
    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    unsafe {
        let mut utc = SYSTEMTIME::default();
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        let mut local = SYSTEMTIME::default();
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            local = utc;
        }
        Some(format!(
            "{:02}.{:02}.{} {:02}:{:02}",
            local.wDay, local.wMonth, local.wYear, local.wHour, local.wMinute
        ))
    }
}

/// 1 / 2–4 → «оновлення», 0 / 5+ / 11–14 → «оновлень».
fn uk_updates_noun(count: u32) -> &'static str {
    if (11..=14).contains(&(count % 100)) || !(1..=4).contains(&(count % 10)) {
        "оновлень"
    } else {
        "оновлення"
    }
}

/// OLE automation date (days since 1899-12-30) → `FILETIME` ticks (100 ns since 1601-01-01).
fn ole_date_to_filetime(days: f64) -> Option<u64> {
    /// 1601-01-01 → 1899-12-30.
    const EPOCH_DAYS: f64 = 109_205.0;
    const TICKS_PER_DAY: f64 = 864_000_000_000.0;
    (days > 0.0).then(|| ((days + EPOCH_DAYS) * TICKS_PER_DAY) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ole_epoch_maps_to_filetime() {
        // 2000-01-01 00:00 UTC = OLE 36526 = FILETIME 125911584000000000.
        assert_eq!(ole_date_to_filetime(36_526.0), Some(125_911_584_000_000_000));
        assert_eq!(ole_date_to_filetime(0.0), None);
    }

    #[test]
    fn ukrainian_plural() {
        assert_eq!(uk_updates_noun(1), "оновлення");
        assert_eq!(uk_updates_noun(3), "оновлення");
        assert_eq!(uk_updates_noun(5), "оновлень");
        assert_eq!(uk_updates_noun(12), "оновлень");
        assert_eq!(uk_updates_noun(21), "оновлення");
    }

    #[test]
    fn offline_count_decides_online_fallback() {
        // The date never moved (this machine): a cached zero may be stale.
        assert!(needs_online(false, &Pending::List(vec![])));
        assert!(!needs_online(true, &Pending::List(vec![])));
        assert!(!needs_online(
            false,
            &Pending::List(vec![PendingUpdate {
                id: "x".into(),
                revision: 1,
                title: "t".into(),
                kb: String::new(),
                size_bytes: None,
                downloaded: false,
                may_need_reboot: false,
            }])
        ));
        assert!(needs_online(true, &Pending::TimedOut));
        assert!(needs_online(false, &Pending::Failed("x".into())));
    }

    /// Live: the «Перевірити» path against this machine's Windows Update.
    /// `cargo test --release windows_update::tests::live_scan -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_scan_counts_within_budget() {
        let before = read_status().last_search;
        let started = Instant::now();
        let scan = start_scan(before).expect("UsoClient");
        let elapsed = started.elapsed();
        println!("landed={} pending={:?} elapsed={elapsed:?}", scan.landed, scan.pending);
        assert!(elapsed <= SCAN_BUDGET + Duration::from_secs(15));
    }

    #[test]
    fn policy_maps_to_modes() {
        let policy = |no_auto_update, au_options| AuPolicy {
            no_auto_update,
            au_options,
            no_auto_reboot: None,
        };
        assert_eq!(policy(None, None).mode(), Some(AutoMode::Windows));
        assert_eq!(policy(Some(0), Some(2)).mode(), Some(AutoMode::NotifyDownload));
        assert_eq!(policy(Some(1), Some(2)).mode(), Some(AutoMode::Disabled));
        // An admin's own «auto download + schedule» is nobody's LiteShell mode.
        assert_eq!(policy(None, Some(4)).mode(), None);
    }

    #[test]
    fn policy_changes_only_what_differs() {
        let notify = AuPolicy {
            no_auto_update: Some(0),
            au_options: Some(2),
            no_auto_reboot: Some(1),
        };
        assert!(notify.changes(AutoMode::NotifyDownload).is_empty());
        assert_eq!(notify.changes(AutoMode::Disabled), vec![(NO_AUTO_UPDATE, Some(1))]);
        assert_eq!(notify.changes(AutoMode::Windows).len(), 3);
        assert!(AuPolicy::default().changes(AutoMode::Windows).is_empty());
        for mode in AutoMode::ALL {
            assert_eq!(AutoMode::from_token(mode.token()), Some(mode));
        }
    }

    /// Same writer as for HKLM, against a scratch HKCU key (no admin needed).
    #[test]
    fn policy_round_trip_in_hkcu() {
        use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
        let root = HKEY_CURRENT_USER;
        let subkey = r"Software\LiteShell\TestWuPolicy\AU";
        let parent = wide_z(r"Software\LiteShell\TestWuPolicy");
        let cleanup = || unsafe {
            let _ = RegDeleteTreeW(root, PCWSTR(parent.as_ptr()));
        };
        cleanup();
        let apply = |mode| apply_policy_at(root, subkey, mode);
        assert_eq!(apply(AutoMode::NotifyDownload), ApplyOutcome::Applied);
        assert_eq!(read_policy(root, subkey).mode(), Some(AutoMode::NotifyDownload));
        assert_eq!(apply(AutoMode::NotifyDownload), ApplyOutcome::AlreadySet);
        assert_eq!(apply(AutoMode::Disabled), ApplyOutcome::Applied);
        assert_eq!(read_policy(root, subkey).mode(), Some(AutoMode::Disabled));
        assert_eq!(apply(AutoMode::Windows), ApplyOutcome::Applied);
        assert_eq!(read_policy(root, subkey), AuPolicy::default());
        cleanup();
    }

    /// Live: without elevation HKLM refuses — the page must say so, not fail silently.
    /// `cargo test windows_update::tests::live_hklm -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_hklm_apply_reports_outcome() {
        let outcome = apply_policy(AutoMode::NotifyDownload);
        println!("{outcome:?} posture={:?}", read_posture());
        assert!(!matches!(outcome, ApplyOutcome::Failed(_)));
    }

    #[test]
    fn scan_budget_leaves_room_for_online_search() {
        // StartScan itself takes a few seconds; the online search still gets most of a minute.
        assert!(SCAN_SETTLE + OFFLINE_TIMEOUT + Duration::from_secs(45) <= SCAN_BUDGET);
        assert!(SCAN_BUDGET <= Duration::from_secs(90));
    }
}
