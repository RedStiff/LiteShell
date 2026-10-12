//! B0/B1: HKCU Winlogon Shell read/write, panic restore, opt-in LiteShell shell + host relaunch.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_READ,
    KEY_SET_VALUE, REG_SZ,
};

use crate::logutil;
use crate::taskbar;

const WINLOGON_SUBKEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const SHELL_VALUE: &str = "Shell";
const EXPLORER_SHELL: &str = "explorer.exe";
const HOST_FILE_NAME: &str = "liteshell-shell-host.cmd";

/// Host loop stops and restores Explorer when LiteShell exits with this code.
pub const EXIT_RESTORE_EXPLORER: i32 = 42;

static PENDING_EXIT: AtomicI32 = AtomicI32::new(0);
/// Throttle for taskkill while LiteShell is registered Shell but Progman lingered.
static LAST_EXPLORER_DISMISS_MS: AtomicU64 = AtomicU64::new(0);
const EXPLORER_DISMISS_INTERVAL_MS: u64 = 2_500;

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn host_path() -> PathBuf {
    logutil::app_dir().join(HOST_FILE_NAME)
}

pub fn liteshell_exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// Current `HKCU\...\Winlogon\Shell` (empty if missing / default explorer).
pub fn read_shell() -> Option<String> {
    let subkey = wide_z(WINLOGON_SUBKEY);
    let name = wide_z(SHELL_VALUE);
    unsafe {
        let mut key = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let mut kind = REG_SZ;
        let mut bytes = 0u32;
        let _ = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            None,
            Some(&mut bytes),
        );
        if bytes == 0 {
            let _ = RegCloseKey(key);
            return None;
        }
        let mut buf = vec![0u8; bytes as usize];
        let status = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr()),
            Some(&mut bytes),
        );
        let _ = RegCloseKey(key);
        if status != ERROR_SUCCESS || kind != REG_SZ {
            return None;
        }
        let u16s: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        let value = String::from_utf16_lossy(&u16s);
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

fn write_shell(value: &str) -> Result<(), String> {
    let subkey = wide_z(WINLOGON_SUBKEY);
    let name = wide_z(SHELL_VALUE);
    let data = wide_z(value);
    let bytes = (data.len() * 2) as u32;
    unsafe {
        let mut key = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return Err("RegOpenKeyExW Winlogon failed".into());
        }
        let status = RegSetValueExW(
            key,
            PCWSTR(name.as_ptr()),
            Some(0),
            REG_SZ,
            Some(std::slice::from_raw_parts(
                data.as_ptr() as *const u8,
                bytes as usize,
            )),
        );
        let _ = RegCloseKey(key);
        if status != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW Shell failed ({status:?})"));
        }
    }
    Ok(())
}

fn shell_leaf(value: &str) -> &str {
    Path::new(value)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(value)
}

fn looks_like_liteshell_shell(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("liteshell") || lower.contains("liteshell-shell-host")
}

/// True when HKCU Shell points at something other than explorer.exe (or empty default).
pub fn is_custom_shell() -> bool {
    match read_shell() {
        None => false,
        Some(value) => !shell_leaf(&value).eq_ignore_ascii_case(EXPLORER_SHELL),
    }
}

/// HKCU Shell is our host.cmd or liteshell.exe (may still coexist until logoff).
pub fn is_liteshell_shell_registered() -> bool {
    read_shell().is_some_and(|v| looks_like_liteshell_shell(&v))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// When LiteShell is the registered Winlogon Shell but Explorer still hosts Progman
/// (leftover from panic restore / pre-logoff), stop explorer so B3 can own the desk.
/// No-op in Cairo overlay mode (Shell still explorer.exe).
pub fn dismiss_explorer_shell_if_needed() {
    if !is_liteshell_shell_registered() {
        return;
    }
    if !crate::desktop::progman_present() {
        return;
    }
    let now = now_ms();
    let last = LAST_EXPLORER_DISMISS_MS.load(Ordering::Relaxed);
    if now.saturating_sub(last) < EXPLORER_DISMISS_INTERVAL_MS {
        return;
    }
    LAST_EXPLORER_DISMISS_MS.store(now, Ordering::Relaxed);
    logutil::info(
        "shell_swap: LiteShell is Shell but Progman present — stopping explorer.exe for B3 desktop",
    );
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/IM", "explorer.exe"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn write_host_script(exe: &Path) -> Result<PathBuf, String> {
    let path = host_path();
    let exe_str = exe.to_string_lossy();
    // Copy restore script next to host.cmd so exit-42 path works offline.
    let restore_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/restore-explorer-shell.ps1");
    let restore_dst = logutil::app_dir().join("restore-explorer-shell.ps1");
    if restore_src.is_file() {
        let _ = std::fs::copy(&restore_src, &restore_dst);
    }
    let body = format!(
        r#"@echo off
setlocal
rem LiteShell B1 host: relaunch on crash; exit code {exit_code} restores Explorer.
set "LITESHELL={exe}"
set "RESTORE=%LOCALAPPDATA%\LiteShell\restore-explorer-shell.ps1"
:loop
if not exist "%LITESHELL%" (
  echo LiteShell binary missing: %LITESHELL%
  goto restore
)
"%LITESHELL%"
set "EC=%ERRORLEVEL%"
if "%EC%"=="{exit_code}" goto restore
timeout /t 2 /nobreak >nul
goto loop
:restore
if exist "%RESTORE%" (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%RESTORE%"
) else (
  reg add "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /t REG_SZ /d explorer.exe /f >nul
  timeout /t 1 /nobreak >nul
  start "" "%WINDIR%\explorer.exe"
)
exit /b 0
"#,
        exe = exe_str,
        exit_code = EXIT_RESTORE_EXPLORER
    );
    std::fs::write(&path, body).map_err(|err| format!("write host script: {err}"))?;
    Ok(path)
}

/// B1 opt-in: write host.cmd under LocalAppData and set HKCU Shell to it.
/// Takes effect after sign-out / sign-in. Does not log off automatically.
pub fn set_liteshell_shell() -> Result<PathBuf, String> {
    let exe = liteshell_exe_path().ok_or_else(|| "current_exe failed".to_string())?;
    let host = write_host_script(&exe)?;
    write_shell(&host.to_string_lossy())?;
    logutil::info(&format!(
        "shell_swap: HKCU Winlogon Shell -> {} (exe={})",
        host.display(),
        exe.display()
    ));
    Ok(host)
}

/// B0/B1 panic: tear down LiteShell surfaces, Shell → explorer.exe, exit 42.
/// Explorer is started **after** this process exits (host.cmd and/or restore watchdog).
/// Starting Explorer while LiteShell still holds SetShellWindow often needs logoff.
pub fn restore_explorer_shell() {
    let was_custom = is_custom_shell();

    crate::desktop::shutdown_for_explorer_restore();
    crate::work_area::restore();
    crate::explorer_bar::show_native_taskbars();
    // B5 revert: declutter policies (+ opt-in indexer) go back when Explorer does.
    crate::slim_hosts::restore_all_for_explorer();

    match write_shell(EXPLORER_SHELL) {
        Ok(()) => logutil::info("shell_swap: HKCU Winlogon Shell -> explorer.exe"),
        Err(err) => {
            logutil::error(&format!("shell_swap restore: {err}"));
            return;
        }
    }

    if was_custom {
        // Watchdog covers Start-Process / non-host launches; host.cmd also runs restore on 42.
        spawn_restore_watchdog();
        PENDING_EXIT.store(EXIT_RESTORE_EXPLORER, Ordering::SeqCst);
        logutil::info(&format!(
            "shell_swap: pending exit {EXIT_RESTORE_EXPLORER} — host/watchdog starts Explorer/Progman"
        ));
    } else {
        taskbar::open_uri("explorer.exe");
        logutil::info("shell_swap: launched explorer.exe (no host handoff)");
    }
}

/// After LiteShell exits, run restore-explorer-shell.ps1 (Progman without logoff).
/// Idempotent with host.cmd exit-42 path.
fn spawn_restore_watchdog() {
    let pid = std::process::id();
    let script = logutil::app_dir().join("restore-explorer-shell.ps1");
    let script_src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/restore-explorer-shell.ps1");
    if !script.is_file() {
        let _ = std::fs::copy(&script_src, &script);
    }
    if !script.is_file() {
        logutil::error("shell_swap: restore watchdog — script missing");
        return;
    }
    let script_str = script.to_string_lossy().replace('\'', "''");
    let cmd = format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
         Start-Sleep -Milliseconds 400; \
         powershell -NoProfile -ExecutionPolicy Bypass -File '{script_str}'"
    );
    match std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => logutil::info(&format!(
            "shell_swap: restore watchdog armed for pid={pid}"
        )),
        Err(err) => logutil::error(&format!("shell_swap: restore watchdog spawn: {err}")),
    }
}

pub fn pending_exit_code() -> Option<i32> {
    let code = PENDING_EXIT.load(Ordering::SeqCst);
    if code == 0 {
        None
    } else {
        Some(code)
    }
}

pub fn take_pending_exit_code() -> Option<i32> {
    let code = PENDING_EXIT.swap(0, Ordering::SeqCst);
    if code == 0 {
        None
    } else {
        Some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_leaf_detection() {
        assert!(!looks_like_liteshell_shell("explorer.exe"));
        assert!(looks_like_liteshell_shell(
            r"C:\Users\x\AppData\Local\LiteShell\liteshell-shell-host.cmd"
        ));
        assert!(looks_like_liteshell_shell(
            r"D:\Projects\LiteShell\target\release\liteshell.exe"
        ));
    }

    #[test]
    fn read_shell_does_not_panic() {
        let _ = read_shell();
        let _ = is_custom_shell();
        let _ = is_liteshell_shell_registered();
    }
}
