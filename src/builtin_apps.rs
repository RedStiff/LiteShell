//! Windows' own Widgets and Copilot: turned off for good from LiteShell's «Віджети й Copilot»
//! page (stage 5.3). LiteShell makes its own widgets; Copilot is not wanted.
//!
//! - Widgets: the `MicrosoftWindows.Client.WebExperience` package (the board and its
//!   WebView) removed for this user (`Remove-AppxPackage`, no administrator; back from the
//!   Store: «Windows Web Experience Pack»), the «News and interests» policy off (HKCU and,
//!   with UAC, HKLM).
//! - Copilot: the «Turn off Windows Copilot» policy (HKCU, HKLM with UAC), no background
//!   run, its process (`copilotapp.exe` — not GitHub Copilot of an editor) ended,
//!   `ms-copilot:` links not opened; and on request the app removed by its own uninstaller.

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_SET_VALUE, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    RRF_SUBKEY_WOW6464KEY,
};

use crate::{loc, logutil};

// ---- opening the page ----

type Opener = Box<dyn Fn() + Send + Sync>;
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}


// ---- registry ----

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn read_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (k, n) = (wide(key), wide(name));
    let mut data = 0u32;
    let mut size = 4u32;
    let got = unsafe {
        RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY, None, Some((&mut data as *mut u32).cast()), Some(&mut size))
    };
    (got == ERROR_SUCCESS).then_some(data)
}

fn read_sz(root: HKEY, key: &str, name: &str) -> String {
    let (k, n) = (wide(key), wide(name));
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let got = unsafe {
        RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(buf.as_mut_ptr().cast()), Some(&mut size))
    };
    if got != ERROR_SUCCESS {
        return String::new();
    }
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn write_dword(root: HKEY, key: &str, name: &str, value: u32) -> Result<(), String> {
    let (k, n) = (wide(key), wide(name));
    let mut hkey = HKEY::default();
    unsafe {
        let got = RegCreateKeyExW(root, PCWSTR(k.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut hkey, None);
        if got != ERROR_SUCCESS {
            return Err(format!("{key}: {got:?}"));
        }
        let got = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), None, REG_DWORD, Some(&value.to_le_bytes()));
        let _ = RegCloseKey(hkey);
        if got == ERROR_SUCCESS { Ok(()) } else { Err(format!("{key}\\{name}: {got:?}")) }
    }
}

/// Back to «not configured» (Windows' default).
fn delete_value(root: HKEY, key: &str, name: &str) {
    let (k, n) = (wide(key), wide(name));
    let mut hkey = HKEY::default();
    unsafe {
        if RegOpenKeyExW(root, PCWSTR(k.as_ptr()), None, KEY_SET_VALUE, &mut hkey) == ERROR_SUCCESS {
            let _ = RegDeleteValueW(hkey, PCWSTR(n.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

const COPILOT_POLICY: &str = r"Software\Policies\Microsoft\Windows\WindowsCopilot";
const COPILOT_POLICY_NAME: &str = "TurnOffWindowsCopilot";
const COPILOT_SHELL: &str = r"Software\Microsoft\Windows\Shell\Copilot";
const FEEDS_POLICY: &str = r"Software\Policies\Microsoft\Dsh";
const FEEDS_POLICY_NAME: &str = "AllowNewsAndInterests";
const WIDGETS_PACKAGE: &str = "MicrosoftWindows.Client.WebExperience";
const COPILOT_UNINSTALL: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Microsoft Copilot";
/// The Windows Copilot app's processes (an editor's GitHub Copilot is `copilot-runtime` —
/// never matched).
const COPILOT_EXES: [&str; 2] = ["copilotapp.exe", "copilotapp_proxy.exe"];

// ---- state ----

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// The Widgets package's full name, if installed for this user.
    pub widgets_package: Option<String>,
    pub widgets_policy_user: bool,
    pub widgets_policy_machine: bool,
    /// The Copilot app's version, if installed.
    pub copilot_version: Option<String>,
    pub copilot_uninstall: String,
    pub copilot_running: usize,
    pub copilot_policy_user: bool,
    pub copilot_policy_machine: bool,
    /// The «Phone Link off» switch is on (`slim_hosts::GROUP_PHONE`).
    pub phone_off: bool,
    pub phone_running: usize,
    /// Of `slim_hosts::QUIET_POLICIES` (Edge in the background, web search): not in place.
    pub quiet_pending: usize,
}

impl Snapshot {
    pub fn copilot_off(&self) -> bool {
        self.copilot_policy_user && self.copilot_policy_machine && self.copilot_running == 0
    }
}

fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("").trim().to_string())
    }
}

fn widgets_package() -> Option<String> {
    let name = powershell(&format!("(Get-AppxPackage -Name {WIDGETS_PACKAGE}).PackageFullName")).ok()?;
    let name = name.lines().next().unwrap_or("").trim().to_string();
    (!name.is_empty()).then_some(name)
}

fn running(exes: &[&str]) -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let end = e.szExeFile.iter().position(|&u| u == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..end]);
            if exes.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                out.push(e.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

/// Everything the page shows (blocking: PowerShell for the package — off the UI thread).
pub fn snapshot() -> Snapshot {
    let version = read_sz(HKEY_LOCAL_MACHINE, COPILOT_UNINSTALL, "DisplayVersion");
    let snap = Snapshot {
        widgets_package: widgets_package(),
        widgets_policy_user: read_dword(HKEY_CURRENT_USER, FEEDS_POLICY, FEEDS_POLICY_NAME) == Some(0),
        widgets_policy_machine: read_dword(HKEY_LOCAL_MACHINE, FEEDS_POLICY, FEEDS_POLICY_NAME) == Some(0),
        copilot_version: (!version.is_empty()).then_some(version),
        copilot_uninstall: read_sz(HKEY_LOCAL_MACHINE, COPILOT_UNINSTALL, "UninstallString"),
        copilot_running: running(&COPILOT_EXES).len(),
        copilot_policy_user: read_dword(HKEY_CURRENT_USER, COPILOT_POLICY, COPILOT_POLICY_NAME) == Some(1),
        copilot_policy_machine: read_dword(HKEY_LOCAL_MACHINE, COPILOT_POLICY, COPILOT_POLICY_NAME) == Some(1),
        phone_off: crate::slim_hosts::phone_link_off(),
        phone_running: crate::slim_hosts::phone_link_running(),
        quiet_pending: crate::slim_hosts::quiet_policies_pending(),
    };
    logutil::info(&format!("builtin: {snap:?}"));
    snap
}

/// `ms-copilot:` and friends are not opened while Copilot is off (no app should come up).
pub fn copilot_link_blocked(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    let copilot = lower.starts_with("ms-copilot:") || lower.starts_with("microsoft-edge-holographic:") && lower.contains("copilot");
    copilot && read_dword(HKEY_CURRENT_USER, COPILOT_POLICY, COPILOT_POLICY_NAME) == Some(1)
}

// ---- changes ----

/// Remove the Widgets package for this user and turn the feeds policy off (HKCU).
pub fn remove_widgets() -> Result<(), String> {
    let _ = write_dword(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "TaskbarDa", 0);
    // Its board and WebView first, so the package is not in use.
    for exe in ["Widgets.exe", "WidgetService.exe"] {
        crate::taskbar::open_cmd("taskkill.exe", &format!("/F /IM {exe}"));
    }
    let Some(full) = widgets_package() else { return Ok(()) };
    logutil::info(&format!("builtin: Remove-AppxPackage {full}"));
    powershell(&format!("Remove-AppxPackage -Package '{}'", full.replace('\'', ""))).map(|_| ())
}

/// Turn Copilot off for this user (no rights needed) and end its app.
pub fn disable_copilot_user() {
    let _ = write_dword(HKEY_CURRENT_USER, COPILOT_SHELL, "AppBkgnd", 0);
    let _ = write_dword(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "ShowCopilotButton", 0);
    end_copilot();
}

pub fn enable_copilot_user() {
    delete_value(HKEY_CURRENT_USER, COPILOT_SHELL, "AppBkgnd");
}

/// End the running Copilot app (only its own processes).
pub fn end_copilot() -> usize {
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    let pids = running(&COPILOT_EXES);
    for pid in &pids {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, *pid) {
                let _ = TerminateProcess(h, 0);
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
        }
    }
    if !pids.is_empty() {
        logutil::info(&format!("builtin: ended Copilot {pids:?}"));
    }
    pids.len()
}

/// Remove the Copilot app with its own uninstaller (it asks for rights itself).
pub fn uninstall_copilot(uninstall: &str) -> Result<(), String> {
    let (file, args) = crate::programs_page::split_command(uninstall).ok_or_else(|| loc::t("немає деінсталятора", "no uninstaller").to_string())?;
    end_copilot();
    logutil::info(&format!("builtin: uninstall Copilot {file} {args}"));
    if crate::taskbar::open_cmd_checked(&file, Some(&args)) { Ok(()) } else { Err(loc::t("деінсталятор не запустився", "the uninstaller did not start").into()) }
}

// ---- machine policies (administrator) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineOp {
    /// «Turn off Windows Copilot» for every user.
    CopilotOff(bool),
    /// «News and interests» (Widgets) off for every user.
    WidgetsOff(bool),
    /// This user's «quiet» policies (`slim_hosts::QUIET_POLICIES`): no Edge in the background,
    /// no web in search — `HKCU\Software\Policies`, read-only without rights.
    QuietPolicies(bool),
}

impl MachineOp {
    pub fn token(self) -> String {
        let (name, on) = match self {
            MachineOp::CopilotOff(on) => ("copilot-off", on),
            MachineOp::WidgetsOff(on) => ("widgets-off", on),
            MachineOp::QuietPolicies(on) => ("quiet-policies", on),
        };
        format!("{name}={}", if on { "on" } else { "off" })
    }

    pub fn parse(token: &str) -> Option<MachineOp> {
        let (name, value) = token.split_once('=')?;
        let on = match value {
            "on" => true,
            "off" => false,
            _ => return None,
        };
        Some(match name {
            "copilot-off" => MachineOp::CopilotOff(on),
            "widgets-off" => MachineOp::WidgetsOff(on),
            "quiet-policies" => MachineOp::QuietPolicies(on),
            _ => return None,
        })
    }
}

/// The policy for every user (HKLM) and this user (HKCU): `Software\Policies` is read-only to
/// a standard process in both — written here, by the elevated helper (same user profile).
fn apply_machine(op: MachineOp) -> Result<(), String> {
    if let MachineOp::QuietPolicies(on) = op {
        for (key, name, value) in crate::slim_hosts::QUIET_POLICIES {
            if on {
                write_dword(HKEY_CURRENT_USER, key, name, *value)?;
            } else {
                delete_value(HKEY_CURRENT_USER, key, name);
            }
        }
        return Ok(());
    }
    let (key, name, off_value, on) = match op {
        MachineOp::CopilotOff(on) => (COPILOT_POLICY, COPILOT_POLICY_NAME, 1, on),
        MachineOp::WidgetsOff(on) => (FEEDS_POLICY, FEEDS_POLICY_NAME, 0, on),
        MachineOp::QuietPolicies(_) => unreachable!("handled above"),
    };
    if on {
        write_dword(HKEY_LOCAL_MACHINE, key, name, off_value)?;
        write_dword(HKEY_CURRENT_USER, key, name, off_value)
    } else {
        delete_value(HKEY_LOCAL_MACHINE, key, name);
        delete_value(HKEY_CURRENT_USER, key, name);
        Ok(())
    }
}

/// `liteshell.exe --builtin-admin <op>…` (elevated). 0 = all applied.
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    logutil::info(&format!("builtin helper: elevated={}", crate::network_page::process_elevated()));
    let mut code = 0;
    for t in tokens {
        match MachineOp::parse(t) {
            Some(op) => {
                let got = apply_machine(op);
                logutil::info(&format!("builtin helper: {t} → {got:?}"));
                if got.is_err() {
                    code = 1;
                }
            }
            None => code = 2,
        }
    }
    code
}

/// Windows' UCPD driver refuses the Widgets policy to every program, an administrator's too
/// (only Group Policy's own service may set it): the package gone is what turns Widgets off.
pub const WIDGETS_POLICY_PROTECTED: &str = "UCPD";

/// The policies: here if LiteShell is elevated, else one UAC run — then read back, so a
/// helper that ran without rights is a failure, not a silent «done». Blocking.
pub fn apply_machine_admin(ops: &[MachineOp]) -> Result<(), String> {
    if !(crate::network_page::process_elevated() && ops.iter().all(|op| apply_machine(*op).is_ok())) {
        let params = std::iter::once("--builtin-admin".to_string()).chain(ops.iter().map(|o| o.token())).collect::<Vec<_>>().join(" ");
        crate::power_page::run_elevated(&params)?;
    }
    for op in ops {
        if let MachineOp::QuietPolicies(on) = *op {
            let pending = crate::slim_hosts::quiet_policies_pending();
            let done = if on { pending == 0 } else { pending == crate::slim_hosts::QUIET_POLICIES.len() };
            if !done {
                return Err(loc::t("політики не записано (див. журнал)", "the policies were not written (see the log)").into());
            }
            continue;
        }
        let (key, name, want) = match *op {
            MachineOp::CopilotOff(on) => (COPILOT_POLICY, COPILOT_POLICY_NAME, on.then_some(1)),
            MachineOp::WidgetsOff(on) => (FEEDS_POLICY, FEEDS_POLICY_NAME, on.then_some(0)),
            MachineOp::QuietPolicies(_) => unreachable!("handled above"),
        };
        if read_dword(HKEY_LOCAL_MACHINE, key, name) != want || read_dword(HKEY_CURRENT_USER, key, name) != want {
            if matches!(op, MachineOp::WidgetsOff(_)) {
                return Err(WIDGETS_POLICY_PROTECTED.into());
            }
            return Err(loc::t("політику не записано (див. журнал)", "the policy was not written (see the log)").into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_round_trip_and_links() {
        for op in [MachineOp::CopilotOff(true), MachineOp::CopilotOff(false), MachineOp::WidgetsOff(true), MachineOp::WidgetsOff(false)] {
            assert_eq!(MachineOp::parse(&op.token()), Some(op));
        }
        assert_eq!(MachineOp::parse("copilot-off=maybe"), None);
        // An editor's GitHub Copilot is not the Windows app.
        assert!(!COPILOT_EXES.iter().any(|x| x.eq_ignore_ascii_case("copilot-runtime.exe")));
    }

    #[test]
    #[ignore = "reads this machine"]
    fn live_snapshot() {
        let s = snapshot();
        println!("{s:?}");
    }
}
