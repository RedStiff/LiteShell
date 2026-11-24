//! When LiteShell is the Winlogon Shell, Explorer never runs autorun entries.
//! Mirror the classic shell: HKLM/HKCU Run (+ RunOnce) and Startup folders.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, MAX_PATH};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
    KEY_SET_VALUE, KEY_WRITE, REG_BINARY, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, HKEY,
    REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Threading::{
    CreateProcessW, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{
    SHGetKnownFolderPath, FOLDERID_CommonStartup, FOLDERID_Startup, IShellLinkW, ShellLink,
    KF_FLAG_DEFAULT, SLGP_RAWPATH,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

use crate::logutil;
use crate::shell_swap;
use crate::taskbar;
use crate::tray;

static KICKED: AtomicBool = AtomicBool::new(false);

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED_BASE: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const APPROVED_RUN: &str = "Run";
const APPROVED_STARTUP_FOLDER: &str = "StartupFolder";

/// Once per process: launch Run/Startup after the tray host exists (sole-shell only).
pub fn kickoff_if_shell() {
    if !shell_swap::is_liteshell_shell_registered() {
        return;
    }
    if KICKED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        // Let Shell_TrayWnd + first TaskbarCreated settle before autorun NIM_ADD.
        std::thread::sleep(Duration::from_millis(800));
        tray::start();
        tray::rebroadcast_taskbar_created("startup_run: pre-launch");
        // SW_HIDE on CreateProcess/ShellExecute only — blanket HWND suppress was
        // hiding Docker / LM Studio / other UI apps the user needs after login.
        let launched = run_all_autorun();
        logutil::info(&format!("startup_run: launched={launched}"));
        let start = Instant::now();
        for (at_ms, label) in [
            (2_000u64, "t+2s"),
            (5_000, "t+5s"),
            (15_000, "t+15s"),
            (45_000, "t+45s"),
        ] {
            let elapsed = start.elapsed().as_millis() as u64;
            if elapsed < at_ms {
                std::thread::sleep(Duration::from_millis(at_ms - elapsed));
            }
            tray::rebroadcast_taskbar_created(&format!("startup_run: {label}"));
        }
    });
}

fn run_all_autorun() -> u32 {
    let mut launched = 0u32;
    let mut seen_exe = running_exe_names();

    launched += run_registry_key(
        HKEY_LOCAL_MACHINE,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
        false,
        &mut seen_exe,
    );
    launched += run_registry_key(
        HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
        false,
        &mut seen_exe,
    );
    launched += run_registry_key(
        HKEY_LOCAL_MACHINE,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce"),
        true,
        &mut seen_exe,
    );
    launched += run_registry_key(
        HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce"),
        true,
        &mut seen_exe,
    );

    if let Some(dir) = known_folder(&FOLDERID_CommonStartup) {
        launched += run_startup_folder(HKEY_LOCAL_MACHINE, &dir, &mut seen_exe);
    }
    if let Some(dir) = known_folder(&FOLDERID_Startup) {
        launched += run_startup_folder(HKEY_CURRENT_USER, &dir, &mut seen_exe);
    }

    let _ = launch_runonce_ex();
    launched
}

fn run_registry_key(
    root: HKEY,
    subkey: PCWSTR,
    once: bool,
    seen_exe: &mut HashSet<String>,
) -> u32 {
    let mut launched = 0u32;
    unsafe {
        let access = if once {
            KEY_READ | KEY_SET_VALUE
        } else {
            KEY_READ
        };
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, subkey, Some(0), access, &mut key).is_err() {
            return 0;
        }
        let mut index = 0u32;
        let mut to_delete: Vec<Vec<u16>> = Vec::new();
        loop {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data = [0u8; 4096];
            let mut data_len = data.len() as u32;
            if RegEnumValueW(
                key,
                index,
                Some(windows::core::PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind as *mut u32),
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            )
            .is_err()
            {
                break;
            }
            index += 1;
            let kind = REG_VALUE_TYPE(kind);
            if (kind != REG_SZ && kind != REG_EXPAND_SZ) || data_len < 2 {
                continue;
            }
            let value_name = String::from_utf16_lossy(&name[..name_len as usize]);
            // Task Manager «Disabled». RunOnce has no StartupApproved — Explorer ignores it too.
            if !once && is_disabled(root, APPROVED_RUN, &value_name) {
                logutil::info(&format!(
                    "startup_run: skip disabled (StartupApproved) name={value_name}"
                ));
                continue;
            }
            let u16s: Vec<u16> = data[..data_len as usize]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&c| c != 0)
                .collect();
            let cmdline = String::from_utf16_lossy(&u16s);
            let cmdline = taskbar::expand_env_path(cmdline.trim());
            let cmdline = cmdline.trim();
            if cmdline.is_empty() {
                continue;
            }
            if let Some(exe) = first_exe_token(cmdline) {
                let key_name = exe_file_key(&exe);
                if !key_name.is_empty() && !seen_exe.insert(key_name.clone()) {
                    logutil::info(&format!(
                        "startup_run: skip already running name={value_name} exe={key_name}"
                    ));
                    if once {
                        to_delete.push(name[..name_len as usize].to_vec());
                    }
                    continue;
                }
            }
            if let Some(pid) = launch_command_line(cmdline) {
                launched += 1;
                logutil::info(&format!(
                    "startup_run: launched name={value_name} once={once} pid={pid}"
                ));
                if once {
                    to_delete.push(name[..name_len as usize].to_vec());
                }
            } else {
                logutil::info(&format!(
                    "startup_run: failed name={value_name} cmd={}",
                    cmdline.chars().take(120).collect::<String>()
                ));
            }
        }
        for name in to_delete {
            let mut z = name;
            z.push(0);
            let _ = RegDeleteValueW(key, PCWSTR(z.as_ptr()));
        }
        let _ = RegCloseKey(key);
    }
    launched
}

fn run_startup_folder(root: HKEY, dir: &Path, seen_exe: &mut HashSet<String>) -> u32 {
    let mut launched = 0u32;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            continue;
        }
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
            continue;
        }
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        if is_disabled(root, APPROVED_STARTUP_FOLDER, &name) {
            logutil::info(&format!(
                "startup_run: skip disabled (StartupApproved) startup item={name}"
            ));
            continue;
        }
        let mut target_key = String::new();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
        {
            if let Some(target) = resolve_lnk_target(&path) {
                target_key = exe_file_key(&target);
                if !target_key.is_empty() && !seen_exe.insert(target_key.clone()) {
                    logutil::info(&format!(
                        "startup_run: skip startup lnk already running name={name} exe={target_key}"
                    ));
                    continue;
                }
            }
        }
        // .lnk / scripts need the shell association — CreateProcess is not enough.
        let _ = taskbar::shell_execute_open_background(&path.to_string_lossy());
        let _ = target_key;
        launched += 1;
        logutil::info(&format!("startup_run: launched startup item={name}"));
    }
    launched
}

fn launch_runonce_ex() -> Option<u32> {
    let system = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let dll = system.join("system32").join("iernonce.dll");
    if !dll.is_file() {
        return None;
    }
    let params = format!("\"{}\",RunOnceExProcess", dll.display());
    let pid = taskbar::open_cmd_background("rundll32.exe", &params);
    logutil::info("startup_run: RunOnceEx via iernonce.dll");
    pid
}

/// CreateProcess with SW_HIDE. Returns PID on success (0 if unknown).
fn launch_command_line(cmdline: &str) -> Option<u32> {
    let mut wide: Vec<u16> = OsStr::new(cmdline)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE.0 as u16,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        // Not LiteShell's own folder: programs drop files into their working folder
        // (Logi Download Assistant wrote `sentry_db_…` into the LiteShell repo).
        let dir: Option<Vec<u16>> = launch_dir(cmdline).map(|dir| {
            dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
        });
        let ok = CreateProcessW(
            None,
            Some(PWSTR(wide.as_mut_ptr())),
            None,
            None,
            false,
            Default::default(),
            None,
            dir.as_ref().map(|d| windows::core::PCWSTR(d.as_ptr())).unwrap_or(windows::core::PCWSTR::null()),
            &mut si,
            &mut pi,
        )
        .is_ok();
        if !ok {
            return None;
        }
        let pid = pi.dwProcessId;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Some(pid)
    }
}

/// Working folder for a startup command: its program's folder, else the user profile.
fn launch_dir(cmdline: &str) -> Option<std::path::PathBuf> {
    let exe = first_exe_token(cmdline).map(|t| crate::taskbar::expand_env_path(&t));
    let program_dir = exe
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .and_then(Path::parent)
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf);
    program_dir.or_else(|| std::env::var_os("USERPROFILE").map(std::path::PathBuf::from))
}

fn first_exe_token(cmdline: &str) -> Option<String> {
    let t = cmdline.trim();
    if t.is_empty() {
        return None;
    }
    if t.starts_with('"') {
        let end = t[1..].find('"')?;
        return Some(t[1..1 + end].to_string());
    }
    Some(t.split_whitespace().next()?.to_string())
}

fn exe_file_key(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn running_exe_names() -> HashSet<String> {
    let mut set = HashSet::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return set;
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
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
                if !name.is_empty() {
                    set.insert(name);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    set
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let pwstr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, Some(HANDLE::default())).ok()?;
        if pwstr.0.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *pwstr.0.add(len) != 0 {
            len += 1;
            if len > MAX_PATH as usize {
                break;
            }
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr.0, len));
        CoTaskMemFree(Some(pwstr.0 as *const _));
        Some(PathBuf::from(s))
    }
}

fn resolve_lnk_target(path: &Path) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let _ = link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

// --- R1 / R2: Explorer\StartupApproved (Task Manager «Startup apps» format) ---------------
//
// REG_BINARY, 12 bytes: dword flags + FILETIME of the change. Explorer treats an odd
// first byte (03 / 07) as disabled; 02 / 06 (or no value at all) is enabled.

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn approved_subkey(kind: &str) -> Vec<u16> {
    wide_z(&format!("{APPROVED_BASE}\\{kind}"))
}

/// First byte of the StartupApproved value for `name`, if any.
fn approved_flag(root: HKEY, kind: &str, name: &str) -> Option<u8> {
    let subkey = approved_subkey(kind);
    let value = wide_z(name);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(subkey.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
            return None;
        }
        let mut data = [0u8; 16];
        let mut len = data.len() as u32;
        let mut kind = REG_VALUE_TYPE(0);
        let ok = RegQueryValueExW(
            key,
            PCWSTR(value.as_ptr()),
            None,
            Some(&mut kind),
            Some(data.as_mut_ptr()),
            Some(&mut len),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        (ok && kind == REG_BINARY && len >= 1).then_some(data[0])
    }
}

fn is_disabled(root: HKEY, kind: &str, name: &str) -> bool {
    approved_flag(root, kind, name).is_some_and(flag_is_disabled)
}

fn flag_is_disabled(first_byte: u8) -> bool {
    first_byte & 1 == 1
}

/// Where an autorun entry comes from — also picks the StartupApproved hive / subkey.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupSource {
    UserRun,
    MachineRun,
    UserFolder,
    CommonFolder,
}

impl StartupSource {
    fn root(self) -> HKEY {
        match self {
            StartupSource::UserRun | StartupSource::UserFolder => HKEY_CURRENT_USER,
            StartupSource::MachineRun | StartupSource::CommonFolder => HKEY_LOCAL_MACHINE,
        }
    }

    fn approved_kind(self) -> &'static str {
        match self {
            StartupSource::UserRun | StartupSource::MachineRun => APPROVED_RUN,
            StartupSource::UserFolder | StartupSource::CommonFolder => APPROVED_STARTUP_FOLDER,
        }
    }

    /// Machine-wide entries need admin to toggle (same as Task Manager).
    pub fn machine_wide(self) -> bool {
        matches!(self, StartupSource::MachineRun | StartupSource::CommonFolder)
    }

    pub fn label(self) -> &'static str {
        match self {
            StartupSource::UserRun => "HKCU Run",
            StartupSource::MachineRun => "HKLM Run",
            StartupSource::UserFolder => "Startup",
            StartupSource::CommonFolder => "Startup (all users)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct StartupEntry {
    pub source: StartupSource,
    /// Registry value name or Startup-folder file name (the StartupApproved value name).
    pub name: String,
    pub command: String,
    pub enabled: bool,
}

/// R2 audit: every Run / Startup-folder entry LiteShell would launch, with its state.
pub fn list_entries() -> Vec<StartupEntry> {
    let mut out = Vec::new();
    for source in [StartupSource::UserRun, StartupSource::MachineRun] {
        for (name, command) in read_run_values(source.root()) {
            let enabled = !is_disabled(source.root(), source.approved_kind(), &name);
            out.push(StartupEntry {
                source,
                name,
                command,
                enabled,
            });
        }
    }
    for (source, folder) in [
        (StartupSource::UserFolder, &FOLDERID_Startup),
        (StartupSource::CommonFolder, &FOLDERID_CommonStartup),
    ] {
        let Some(dir) = known_folder(folder) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let command = resolve_lnk_target(&path).unwrap_or_else(|| path.display().to_string());
            let enabled = !is_disabled(source.root(), source.approved_kind(), &name);
            out.push(StartupEntry {
                source,
                name,
                command,
                enabled,
            });
        }
    }
    out
}

static AUDIT_CACHE: std::sync::Mutex<Option<(Instant, Vec<StartupEntry>)>> =
    std::sync::Mutex::new(None);

/// `list_entries` cached for a few seconds (Settings paints every frame).
pub fn entries_cached() -> Vec<StartupEntry> {
    let mut guard = AUDIT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, entries)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return entries.clone();
        }
    }
    let entries = list_entries();
    *guard = Some((Instant::now(), entries.clone()));
    entries
}

fn invalidate_audit_cache() {
    *AUDIT_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn read_run_values(root: HKEY) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let subkey = wide_z(RUN_KEY);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(subkey.as_ptr()), Some(0), KEY_READ, &mut key).is_err() {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut kind = 0u32;
            let mut data = [0u8; 4096];
            let mut data_len = data.len() as u32;
            if RegEnumValueW(
                key,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind as *mut u32),
                Some(data.as_mut_ptr()),
                Some(&mut data_len),
            )
            .is_err()
            {
                break;
            }
            index += 1;
            let kind = REG_VALUE_TYPE(kind);
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                continue;
            }
            let u16s: Vec<u16> = data[..data_len as usize]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&c| c != 0)
                .collect();
            out.push((
                String::from_utf16_lossy(&name[..name_len as usize]),
                String::from_utf16_lossy(&u16s),
            ));
        }
        let _ = RegCloseKey(key);
    }
    out
}

/// Write the Task Manager StartupApproved value for `entry` (fully reversible: the
/// same toggle in Task Manager or here flips it back). HKLM entries need admin.
pub fn set_enabled(entry: &StartupEntry, enabled: bool) -> Result<(), String> {
    let subkey = approved_subkey(entry.source.approved_kind());
    let value = wide_z(&entry.name);
    let mut data = [0u8; 12];
    if enabled {
        data[0] = 0x02;
    } else {
        data[0] = 0x03;
        let ft = unsafe { GetSystemTimeAsFileTime() };
        data[4..8].copy_from_slice(&ft.dwLowDateTime.to_le_bytes());
        data[8..12].copy_from_slice(&ft.dwHighDateTime.to_le_bytes());
    }
    unsafe {
        let mut key = HKEY::default();
        let created = RegCreateKeyExW(
            entry.source.root(),
            PCWSTR(subkey.as_ptr()),
            Some(0),
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        );
        if created.is_err() {
            let hint = if entry.source.machine_wide() {
                " — HKLM needs admin"
            } else {
                ""
            };
            return Err(format!("StartupApproved open failed ({}){hint}", created.0));
        }
        let set = RegSetValueExW(key, PCWSTR(value.as_ptr()), Some(0), REG_BINARY, Some(&data));
        let _ = RegCloseKey(key);
        invalidate_audit_cache();
        if set.is_err() {
            return Err(format!("StartupApproved write failed ({})", set.0));
        }
    }
    logutil::info(&format!(
        "startup_run: StartupApproved {} name={} enabled={enabled}",
        entry.source.label(),
        entry.name
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_first_byte_means_disabled() {
        for (b, disabled) in [(0x02u8, false), (0x06, false), (0x03, true), (0x07, true)] {
            assert_eq!(flag_is_disabled(b), disabled, "flag {b:#04x}");
        }
    }

    #[test]
    fn approved_subkey_path() {
        let s = String::from_utf16_lossy(&approved_subkey(APPROVED_STARTUP_FOLDER));
        assert!(s.ends_with("Explorer\\StartupApproved\\StartupFolder\0"));
    }
}
