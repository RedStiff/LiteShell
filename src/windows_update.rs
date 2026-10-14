//! Thin «Оновлення Windows» page (see `docs/windows-update-access.md`).
//! Sole-shell has no Settings host for `ms-settings:windowsupdate`, so LiteShell shows a small
//! card: when Windows Update last searched / installed (wuapi `IAutomaticUpdates2`) and a
//! «Перевірити» button that asks the Update Orchestrator for a scan (`UsoClient StartScan`).
//! `wuauserv` / `UsoSvc` stay as they are — this only talks to them. No restart / install here.
//! The UI is the floating chrome window in `ui.rs`.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::System::UpdateAgent::{AutomaticUpdates, IAutomaticUpdates2};
use windows::Win32::System::Variant::{VARIANT, VT_DATE};

use crate::loc;
use crate::logutil;

/// After «Перевірити», poll the last-search date this long for the scan to land.
const SCAN_WATCH: Duration = Duration::from_secs(180);
const SCAN_POLL: Duration = Duration::from_secs(5);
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

/// `UsoClient StartScan`, then watch the last-search date for up to [`SCAN_WATCH`].
/// `Err` — UsoClient could not be started. `Ok(status)` — the newest status; the caller
/// compares `last_search` with what it had to tell a finished scan from a slow one.
/// Blocking — run off the UI thread.
pub fn start_scan(before: Option<String>) -> Result<Status, String> {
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
    let started = Instant::now();
    loop {
        std::thread::sleep(SCAN_POLL);
        let status = read_status();
        if status.unavailable || status.last_search != before || started.elapsed() >= SCAN_WATCH {
            return Ok(status);
        }
    }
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
}
