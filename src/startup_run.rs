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
    RegCloseKey, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, HKEY, REG_VALUE_TYPE,
};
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
        launched += run_startup_folder(&dir, &mut seen_exe);
    }
    if let Some(dir) = known_folder(&FOLDERID_Startup) {
        launched += run_startup_folder(&dir, &mut seen_exe);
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

fn run_startup_folder(dir: &Path, seen_exe: &mut HashSet<String>) -> u32 {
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
        let ok = CreateProcessW(
            None,
            Some(PWSTR(wide.as_mut_ptr())),
            None,
            None,
            false,
            Default::default(),
            None,
            None,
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
