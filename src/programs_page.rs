//! LiteShell's «Програми й засоби» (`appwiz.cpl` is an Explorer folder page). The list is
//! what that folder reads: the `Uninstall` keys of HKLM (64- and 32-bit views) and HKCU,
//! without system components, updates and child entries. «Видалити» / «Змінити» /
//! «Відновити» run the program's own command (`UninstallString`, `ModifyPath`, msiexec) by
//! ShellExecute — the uninstaller's manifest asks for UAC when it needs it.

use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_DWORD, REG_EXPAND_SZ, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE,
};

use crate::{loc, logutil};

// ---- opening the page ----

type Opener = Box<dyn Fn() + Send + Sync>;
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

/// Show the page; `false` when the UI is not up (a caller falls back to the classic route).
pub fn open() -> bool {
    match OPENER.get() {
        Some(open) => {
            open();
            true
        }
        None => false,
    }
}

// ---- the list ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// HKLM, 64-bit view.
    Machine64,
    /// HKLM, 32-bit view (`WOW6432Node`).
    Machine32,
    User,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    /// `scope` + key name: unique.
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// `yyyymmdd` as written (often missing).
    pub install_date: String,
    /// KB (`EstimatedSize`).
    pub size_kb: u64,
    pub icon: Option<(String, i32)>,
    pub location: String,
    pub uninstall: String,
    pub modify: String,
    pub help_link: String,
    pub about_link: String,
    /// msiexec product code (the key name of a Windows Installer entry).
    pub msi_product: Option<String>,
    pub no_remove: bool,
    pub no_modify: bool,
    pub no_repair: bool,
    pub for_all_users: bool,
}

impl Program {
    pub fn can_uninstall(&self) -> bool {
        !self.no_remove && (!self.uninstall.is_empty() || self.msi_product.is_some())
    }

    pub fn can_modify(&self) -> bool {
        !self.no_modify && (!self.modify.is_empty() || self.msi_product.is_some())
    }

    pub fn can_repair(&self) -> bool {
        !self.no_repair && self.msi_product.is_some()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub programs: Vec<Program>,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn open_key(root: HKEY, path: &str, view: REG_SAM_FLAGS) -> Option<Key> {
    let w = wide(path);
    let mut key = HKEY::default();
    let got = unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, KEY_READ | view, &mut key) };
    (got == ERROR_SUCCESS).then_some(Key(key))
}

fn subkeys(key: &Key) -> Vec<String> {
    let mut out = Vec::new();
    for index in 0.. {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let got = unsafe {
            RegEnumKeyExW(key.0, index, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None)
        };
        if got != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    out
}

enum Value {
    Text(String),
    Dword(u32),
}

fn value(key: &Key, name: &str) -> Option<Value> {
    let w = wide(name);
    let mut kind = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    unsafe {
        if RegQueryValueExW(key.0, PCWSTR(w.as_ptr()), None, Some(&mut kind), None, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; size as usize + 2];
        if RegQueryValueExW(key.0, PCWSTR(w.as_ptr()), None, Some(&mut kind), Some(buf.as_mut_ptr()), Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(size as usize);
        if kind == REG_DWORD && buf.len() >= 4 {
            return Some(Value::Dword(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])));
        }
        if kind == REG_SZ || kind == REG_EXPAND_SZ {
            let units: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            return Some(Value::Text(String::from_utf16_lossy(&units[..end]).trim().to_string()));
        }
        None
    }
}

fn text(key: &Key, name: &str) -> String {
    match value(key, name) {
        Some(Value::Text(t)) => t,
        Some(Value::Dword(d)) => d.to_string(),
        None => String::new(),
    }
}

fn dword(key: &Key, name: &str) -> Option<u32> {
    match value(key, name) {
        Some(Value::Dword(d)) => Some(d),
        Some(Value::Text(t)) => t.parse().ok(),
        None => None,
    }
}

/// `C:\x\app.exe,3` / `"C:\x\app.exe",-101` / `C:\x\app.ico` → (path, index).
pub fn parse_icon(display_icon: &str) -> Option<(String, i32)> {
    let t = display_icon.trim();
    if t.is_empty() {
        return None;
    }
    let (path, index) = match t.rsplit_once(',') {
        Some((p, i)) if i.trim().parse::<i32>().is_ok() => (p, i.trim().parse().unwrap_or(0)),
        _ => (t, 0),
    };
    let path = path.trim().trim_matches('"').to_string();
    (!path.is_empty()).then_some((path, index))
}

fn is_product_code(name: &str) -> bool {
    name.len() == 38 && name.starts_with('{') && name.ends_with('}')
}

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

fn read_scope(scope: Scope, out: &mut Vec<Program>) {
    let (root, view) = match scope {
        Scope::Machine64 => (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        Scope::Machine32 => (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        Scope::User => (HKEY_CURRENT_USER, REG_SAM_FLAGS(0)),
    };
    let Some(list) = open_key(root, UNINSTALL, view) else { return };
    for name in subkeys(&list) {
        let Some(k) = open_key(root, &format!(r"{UNINSTALL}\{name}"), view) else { continue };
        let display = text(&k, "DisplayName");
        // What the folder hides: no name, system components, updates, children of another.
        if display.is_empty()
            || dword(&k, "SystemComponent") == Some(1)
            || !text(&k, "ParentKeyName").is_empty()
            || matches!(text(&k, "ReleaseType").to_lowercase().as_str(), "update" | "hotfix" | "security update" | "service pack")
        {
            continue;
        }
        let msi = dword(&k, "WindowsInstaller") == Some(1) && is_product_code(&name);
        let uninstall = text(&k, "UninstallString");
        if uninstall.is_empty() && !msi {
            continue;
        }
        out.push(Program {
            id: format!("{scope:?}:{name}"),
            name: display,
            publisher: text(&k, "Publisher"),
            version: text(&k, "DisplayVersion"),
            install_date: text(&k, "InstallDate"),
            size_kb: dword(&k, "EstimatedSize").map(u64::from).unwrap_or(0),
            icon: parse_icon(&text(&k, "DisplayIcon")),
            location: text(&k, "InstallLocation").trim_matches('"').to_string(),
            uninstall,
            modify: text(&k, "ModifyPath"),
            help_link: text(&k, "HelpLink"),
            about_link: text(&k, "URLInfoAbout"),
            msi_product: msi.then(|| name.clone()),
            no_remove: dword(&k, "NoRemove") == Some(1),
            no_modify: dword(&k, "NoModify") == Some(1),
            no_repair: dword(&k, "NoRepair") == Some(1),
            for_all_users: scope != Scope::User,
        });
    }
}

/// Every installed program the folder lists (blocking — off the UI thread).
pub fn snapshot() -> Snapshot {
    let mut programs = Vec::new();
    for scope in [Scope::Machine64, Scope::Machine32, Scope::User] {
        read_scope(scope, &mut programs);
    }
    // One entry per program: the same one is often written to both views or twice.
    programs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.version.cmp(&b.version)));
    programs.dedup_by(|b, a| a.name == b.name && a.version == b.version && a.publisher == b.publisher);
    logutil::info(&format!("programs: {} listed", programs.len()));
    Snapshot { programs }
}

// ---- labels ----

/// `20251031` → `31.10.2025`.
pub fn date_label(yyyymmdd: &str) -> String {
    let d = yyyymmdd.trim();
    if d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}.{}.{}", &d[6..8], &d[4..6], &d[..4])
    } else {
        d.to_string()
    }
}

pub fn size_label(kb: u64) -> String {
    if kb == 0 {
        return String::new();
    }
    crate::network_page::bytes_label(kb * 1024)
}

// ---- running the program's own commands ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Uninstall,
    Modify,
    Repair,
}

/// A registry command line as (file, parameters) for ShellExecute: a quoted file, or the
/// text up to the first `.exe` (unquoted paths with spaces are common here).
pub fn split_command(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((rest[..end].to_string(), rest[end + 1..].trim().to_string()));
    }
    let lower = line.to_lowercase();
    if let Some(at) = lower.find(".exe") {
        let end = at + 4;
        if end == line.len() || line[end..].starts_with(' ') {
            return Some((line[..end].to_string(), line[end..].trim().to_string()));
        }
    }
    match line.split_once(' ') {
        Some((file, args)) => Some((file.to_string(), args.trim().to_string())),
        None => Some((line.to_string(), String::new())),
    }
}

/// What runs for an action: (file, parameters).
pub fn command_for(p: &Program, action: Action) -> Option<(String, String)> {
    let msi = |flag: &str| p.msi_product.as_ref().map(|code| ("msiexec.exe".to_string(), format!("{flag}{code}")));
    match action {
        // msiexec's own `/X` asks before removing (the registry line is often `/I` = change).
        Action::Uninstall => msi("/X").or_else(|| split_command(&p.uninstall)),
        Action::Modify => split_command(&p.modify).or_else(|| msi("/I")),
        Action::Repair => msi("/FA"),
    }
}

/// Run an action and wait for it to end (blocking — off the UI thread). `Ok` once the
/// program's process exits (an uninstaller that hands off to a copy of itself ends early).
pub fn run(p: &Program, action: Action) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let Some((file, params)) = command_for(p, action) else {
        return Err(loc::t("Немає команди для цієї дії.", "No command for this action.").into());
    };
    logutil::info(&format!("programs: {action:?} «{}» → {file} {params}", p.name));
    let file_w = wide(&crate::taskbar::expand_env_path(&file));
    let params_w = wide(&params);
    let verb = wide("open");
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if let Err(err) = ShellExecuteExW(&mut info) {
            return Err(if GetLastError() == ERROR_CANCELLED { loc::t("Скасовано.", "Cancelled.").into() } else { err.to_string() });
        }
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// The install folder, if it is one.
pub fn location(p: &Program) -> Option<PathBuf> {
    let path = PathBuf::from(crate::taskbar::expand_env_path(&p.location));
    (!p.location.is_empty() && path.is_dir()).then_some(path)
}

/// «Компоненти Windows» — its own exe, not an Explorer page.
pub fn open_optional_features() {
    crate::taskbar::open_cmd("optionalfeatures.exe", "");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_split() {
        assert_eq!(
            split_command(r#""C:\Program Files\App\unins000.exe" /SILENT"#),
            Some((r"C:\Program Files\App\unins000.exe".into(), "/SILENT".into()))
        );
        assert_eq!(
            split_command(r"C:\Program Files\App\uninstall.exe --remove"),
            Some((r"C:\Program Files\App\uninstall.exe".into(), "--remove".into()))
        );
        assert_eq!(split_command("MsiExec.exe /I{1234}"), Some(("MsiExec.exe".into(), "/I{1234}".into())));
        assert_eq!(split_command(r"C:\x\setup.exe"), Some((r"C:\x\setup.exe".into(), String::new())));
        assert_eq!(split_command("  "), None);
    }

    #[test]
    fn msi_actions() {
        let code = "{12345678-1234-1234-1234-123456789ABC}".to_string();
        assert!(is_product_code(&code));
        let p = Program { msi_product: Some(code.clone()), uninstall: format!("MsiExec.exe /I{code}"), ..Default::default() };
        assert_eq!(command_for(&p, Action::Uninstall), Some(("msiexec.exe".into(), format!("/X{code}"))));
        assert_eq!(command_for(&p, Action::Repair), Some(("msiexec.exe".into(), format!("/FA{code}"))));
        assert!(p.can_uninstall() && p.can_modify() && p.can_repair());
        let plain = Program { uninstall: r#""C:\a\u.exe""#.into(), no_modify: true, ..Default::default() };
        assert!(plain.can_uninstall() && !plain.can_modify() && !plain.can_repair());
    }

    #[test]
    fn icons_and_labels() {
        assert_eq!(parse_icon(r#""C:\a\app.exe",-101"#), Some((r"C:\a\app.exe".into(), -101)));
        assert_eq!(parse_icon(r"C:\a\app.exe,3"), Some((r"C:\a\app.exe".into(), 3)));
        assert_eq!(parse_icon(r"C:\a,b\app.ico"), Some((r"C:\a,b\app.ico".into(), 0)));
        assert_eq!(parse_icon(""), None);
        assert_eq!(date_label("20251031"), "31.10.2025");
        assert_eq!(date_label("31.10.2025"), "31.10.2025");
    }

    #[test]
    #[ignore = "reads this machine's programs"]
    fn live_snapshot() {
        let s = snapshot();
        for p in s.programs.iter().take(400) {
            println!("{} | {} | {} | {} | {}KB | msi={} | {:?}", p.name, p.publisher, p.version, p.install_date, p.size_kb, p.msi_product.is_some(), command_for(p, Action::Uninstall));
        }
        assert!(!s.programs.is_empty());
    }
}
