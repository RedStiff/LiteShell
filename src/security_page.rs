//! «Безпека й обслуговування» (`wscui.cpl`): what protects the computer — Microsoft Defender
//! (or the antivirus Windows Security Center knows), the firewall, User Account Control,
//! SmartScreen — the last threats found, a quick scan and a signature update, and the
//! maintenance tools (reliability history, disk cleanup, drive optimisation, restore
//! points…), all without Explorer or the Windows Security app (UWP, dead in sole-shell).

use std::path::PathBuf;

use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::{loc, logutil, sysutil};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Defender {
    /// «Normal», «Passive mode», «EDR Block Mode»…
    pub mode: String,
    pub antivirus: bool,
    pub realtime: bool,
    pub tamper: bool,
    pub signatures_updated: String,
    pub signatures_version: String,
    pub quick_scan_age_days: Option<u32>,
    pub full_scan_age_days: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Antivirus {
    pub name: String,
    /// Security Center's `productState`: on and up to date.
    pub enabled: bool,
    pub up_to_date: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Threat {
    pub when: String,
    pub name: String,
    pub resolved: bool,
    pub resources: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub defender: Option<Defender>,
    pub antivirus: Vec<Antivirus>,
    pub threats: Vec<Threat>,
    /// Firewall profiles on / all.
    pub firewall: Option<(usize, usize)>,
    pub uac: UacLevel,
    pub smartscreen: String,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UacLevel {
    Always,
    #[default]
    Default,
    NoDim,
    Never,
    Off,
}

impl UacLevel {
    pub fn label(self) -> &'static str {
        match self {
            UacLevel::Always => loc::t("Завжди повідомляти", "Always notify"),
            UacLevel::Default => loc::t("Повідомляти, коли програми вносять зміни (типово)", "Notify when apps make changes (default)"),
            UacLevel::NoDim => loc::t("Повідомляти без затемнення робочого столу", "Notify without dimming the desktop"),
            UacLevel::Never => loc::t("Ніколи не повідомляти", "Never notify"),
            UacLevel::Off => loc::t("Вимкнено", "Off"),
        }
    }

    pub fn safe(self) -> bool {
        matches!(self, UacLevel::Always | UacLevel::Default)
    }
}

const UAC_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";

/// UAC as `UserAccountControlSettings` shows it.
pub fn uac_level(enable_lua: Option<u32>, consent: Option<u32>, secure: Option<u32>) -> UacLevel {
    if enable_lua == Some(0) {
        return UacLevel::Off;
    }
    match (consent.unwrap_or(5), secure.unwrap_or(1)) {
        (2, _) => UacLevel::Always,
        (0, _) => UacLevel::Never,
        (_, 0) => UacLevel::NoDim,
        _ => UacLevel::Default,
    }
}

/// Security Center's `productState`: byte 2 `0x10` = on, byte 1 `0x00` = signatures up to date.
pub fn product_state(state: u32) -> (bool, bool) {
    let enabled = (state >> 8) & 0x10 != 0;
    let up_to_date = state & 0xFF == 0;
    (enabled, up_to_date)
}

const STATUS_SCRIPT: &str = r#"
$s = Get-MpComputerStatus -ErrorAction SilentlyContinue
$names = @{}
Get-MpThreat -ErrorAction SilentlyContinue | ForEach-Object { $names[[string]$_.ThreatID] = $_.ThreatName }
$t = @(Get-MpThreatDetection -ErrorAction SilentlyContinue | Sort-Object InitialDetectionTime -Descending | Select-Object -First 10 | ForEach-Object {
  @{ when = $_.InitialDetectionTime.ToString('yyyy-MM-dd HH:mm'); name = [string]$names[[string]$_.ThreatID]; ok = [bool]$_.ActionSuccess; res = (@($_.Resources) -join '; ') } })
$av = @(Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntiVirusProduct -ErrorAction SilentlyContinue | ForEach-Object { @{ name = $_.displayName; state = [int64]$_.productState } })
$mp = $null
if ($s) {
  $mp = @{ mode = [string]$s.AMRunningMode; av = [bool]$s.AntivirusEnabled; rtp = [bool]$s.RealTimeProtectionEnabled; tamper = [bool]$s.IsTamperProtected;
    sig = $(if ($s.AntivirusSignatureLastUpdated) { $s.AntivirusSignatureLastUpdated.ToString('yyyy-MM-dd HH:mm') } else { '' });
    sigver = [string]$s.AntivirusSignatureVersion; quick = [int64]$s.QuickScanAge; full = [int64]$s.FullScanAge }
}
@{ mp = $mp; av = $av; threats = $t } | ConvertTo-Json -Depth 4 -Compress
"#;

/// Defender's «days since» is `UInt32.MaxValue` for «never».
fn age(v: &serde_json::Value) -> Option<u32> {
    v.as_u64().filter(|d| *d < 10_000).map(|d| d as u32)
}

/// Parse the status script's JSON.
pub fn parse_status(json: &str) -> (Option<Defender>, Vec<Antivirus>, Vec<Threat>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return (None, Vec::new(), Vec::new()) };
    let text = |x: &serde_json::Value, k: &str| x.get(k).and_then(|s| s.as_str()).unwrap_or("").to_string();
    let flag = |x: &serde_json::Value, k: &str| x.get(k).and_then(|b| b.as_bool()).unwrap_or(false);
    let defender = v.get("mp").filter(|m| m.is_object()).map(|m| Defender {
        mode: text(m, "mode"),
        antivirus: flag(m, "av"),
        realtime: flag(m, "rtp"),
        tamper: flag(m, "tamper"),
        signatures_updated: text(m, "sig"),
        signatures_version: text(m, "sigver"),
        quick_scan_age_days: m.get("quick").and_then(age),
        full_scan_age_days: m.get("full").and_then(age),
    });
    // One element comes as an object, not an array (ConvertTo-Json).
    let items = |k: &str| -> Vec<serde_json::Value> {
        match v.get(k) {
            Some(serde_json::Value::Array(a)) => a.clone(),
            Some(o @ serde_json::Value::Object(_)) => vec![o.clone()],
            _ => Vec::new(),
        }
    };
    let antivirus = items("av")
        .iter()
        .map(|a| {
            let (enabled, up_to_date) = product_state(a.get("state").and_then(|s| s.as_u64()).unwrap_or(0) as u32);
            Antivirus { name: text(a, "name"), enabled, up_to_date }
        })
        .collect();
    let threats = items("threats")
        .iter()
        .map(|t| Threat { when: text(t, "when"), name: text(t, "name"), resolved: flag(t, "ok"), resources: text(t, "res") })
        .collect();
    (defender, antivirus, threats)
}

/// Everything the page shows (blocking: PowerShell — off the UI thread).
pub fn snapshot() -> Snapshot {
    let (defender, antivirus, threats, error) = match sysutil::powershell(STATUS_SCRIPT) {
        Ok(json) => {
            let (d, a, t) = parse_status(&json);
            (d, a, t, None)
        }
        Err(err) => {
            logutil::error(&format!("security: status {err}"));
            (None, Vec::new(), Vec::new(), Some(err))
        }
    };
    let uac = uac_level(
        sysutil::read_dword(HKEY_LOCAL_MACHINE, UAC_KEY, "EnableLUA"),
        sysutil::read_dword(HKEY_LOCAL_MACHINE, UAC_KEY, "ConsentPromptBehaviorAdmin"),
        sysutil::read_dword(HKEY_LOCAL_MACHINE, UAC_KEY, "PromptOnSecureDesktop"),
    );
    let smartscreen = sysutil::read_sz(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer", "SmartScreenEnabled").unwrap_or_default();
    let snap = Snapshot { defender, antivirus, threats, firewall: crate::firewall_page::profiles_enabled(), uac, smartscreen, error };
    logutil::info(&format!(
        "security: defender={:?} av={} threats={} firewall={:?} uac={:?}",
        snap.defender.as_ref().map(|d| (&d.mode, d.realtime)),
        snap.antivirus.len(),
        snap.threats.len(),
        snap.firewall,
        snap.uac
    ));
    snap
}

fn mpcmdrun() -> PathBuf {
    let base = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(base).join(r"Windows Defender\MpCmdRun.exe")
}

/// Run `MpCmdRun` and wait (a quick scan takes minutes). Blocking.
fn run_mpcmdrun(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    logutil::info(&format!("security: MpCmdRun {}", args.join(" ")));
    let out = std::process::Command::new(mpcmdrun()).args(args).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
    logutil::info(&format!("security: MpCmdRun exit {:?}: {line}", out.status.code()));
    Err(if line.is_empty() { format!("код {:?}", out.status.code()) } else { line })
}

pub fn quick_scan() -> Result<(), String> {
    run_mpcmdrun(&["-Scan", "-ScanType", "1"])
}

pub fn update_signatures() -> Result<(), String> {
    run_mpcmdrun(&["-SignatureUpdate"])
}

/// The maintenance and protection tools (all standalone programs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Reliability,
    DiskCleanup,
    Optimize,
    RestorePoint,
    SystemRestore,
    RecoveryDrive,
    EventViewer,
    MemoryTest,
    UacSettings,
    Services,
}

pub fn open_tool(tool: Tool) {
    match tool {
        Tool::Reliability => sysutil::system_cmd("perfmon.exe", "/rel"),
        Tool::DiskCleanup => sysutil::system_cmd("cleanmgr.exe", ""),
        Tool::Optimize => sysutil::system_cmd("dfrgui.exe", ""),
        Tool::RestorePoint => sysutil::system_cmd("SystemPropertiesProtection.exe", ""),
        Tool::SystemRestore => sysutil::system_cmd("rstrui.exe", ""),
        Tool::RecoveryDrive => sysutil::system_cmd("RecoveryDrive.exe", ""),
        Tool::EventViewer => sysutil::system_cmd("mmc.exe", "eventvwr.msc"),
        Tool::MemoryTest => sysutil::system_cmd("MdSched.exe", ""),
        Tool::UacSettings => sysutil::system_cmd("UserAccountControlSettings.exe", ""),
        Tool::Services => sysutil::system_cmd("mmc.exe", "services.msc"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uac_levels() {
        assert_eq!(uac_level(Some(1), Some(5), Some(1)), UacLevel::Default);
        assert_eq!(uac_level(Some(1), Some(2), Some(1)), UacLevel::Always);
        assert_eq!(uac_level(Some(1), Some(5), Some(0)), UacLevel::NoDim);
        assert_eq!(uac_level(Some(1), Some(0), Some(0)), UacLevel::Never);
        assert_eq!(uac_level(Some(0), Some(5), Some(1)), UacLevel::Off);
    }

    #[test]
    fn product_states() {
        // Defender on and current: 0x061100; a disabled, outdated one: 0x060010.
        assert_eq!(product_state(0x061100), (true, true));
        assert_eq!(product_state(0x060010), (false, false));
    }

    #[test]
    fn status_json() {
        let json = r#"{"mp":{"mode":"Normal","av":true,"rtp":true,"tamper":true,"sig":"2026-11-07 08:00","sigver":"1.421.1","quick":0,"full":4294967295},"av":{"name":"Windows Defender","state":397568},"threats":[]}"#;
        let (d, a, t) = parse_status(json);
        let d = d.unwrap();
        assert!(d.realtime && d.tamper);
        assert_eq!(d.quick_scan_age_days, Some(0));
        assert_eq!(d.full_scan_age_days, None);
        assert_eq!(a.len(), 1);
        assert!(a[0].enabled && a[0].up_to_date);
        assert!(t.is_empty());
    }

    /// Live: the real status (no change).
    #[test]
    #[ignore]
    fn live_snapshot() {
        let s = snapshot();
        eprintln!("{s:#?}");
        assert!(s.error.is_none());
    }
}
