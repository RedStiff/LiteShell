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
/// Windowless relaunch host (wscript). The old `.cmd` host made Winlogon show an empty console.
const HOST_FILE_NAME: &str = "liteshell-shell-host.vbs";

/// Host loop stops and restores Explorer when LiteShell exits with this code.
pub const EXIT_RESTORE_EXPLORER: i32 = 42;
/// Another LiteShell owns the session: a duplicate host quits instead of looping.
pub const EXIT_ALREADY_RUNNING: i32 = 43;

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

/// HKCU Shell is our host script or liteshell.exe (may still coexist until logoff).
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

/// VBScript string literal body: `"` doubles.
fn vbs_quote(value: &str) -> String {
    value.replace('"', "\"\"")
}

fn host_script_body(exe: &Path) -> String {
    // LiteShell is a GUI-subsystem exe, so there is no console to hide: it runs with
    // SW_SHOWNORMAL (a hidden STARTUPINFO could swallow its first ShowWindow). Only the
    // console child (powershell) gets style 0.
    format!(
        r#"' LiteShell B1 host: relaunch on crash; exit code {exit_code} restores Explorer.
Option Explicit
Dim sh, fso, exe, restore, ec
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
exe = "{exe}"
restore = sh.ExpandEnvironmentStrings("%LOCALAPPDATA%") & "\LiteShell\restore-explorer-shell.ps1"
Do
  If Not fso.FileExists(exe) Then Exit Do
  ec = sh.Run("""" & exe & """", 1, True)
  If ec = {exit_code} Then Exit Do
  If ec = {exit_duplicate} Then WScript.Quit
  WScript.Sleep 2000
Loop
If fso.FileExists(restore) Then
  sh.Run "powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File """ & restore & """", 0, True
Else
  sh.RegWrite "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell", "explorer.exe", "REG_SZ"
  WScript.Sleep 1000
  sh.Run """" & sh.ExpandEnvironmentStrings("%WINDIR%") & "\explorer.exe""", 1, False
End If
"#,
        exe = vbs_quote(&exe.to_string_lossy()),
        exit_code = EXIT_RESTORE_EXPLORER,
        exit_duplicate = EXIT_ALREADY_RUNNING
    )
}

/// Winlogon runs Shell through CreateProcess, which cannot start a `.vbs` by itself.
fn host_shell_command(host: &Path) -> String {
    format!("wscript.exe //B //nologo \"{}\"", host.display())
}

fn write_host_script(exe: &Path) -> Result<PathBuf, String> {
    let path = host_path();
    // Copy restore script next to the host so exit-42 path works offline.
    let restore_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/restore-explorer-shell.ps1");
    let restore_dst = logutil::app_dir().join("restore-explorer-shell.ps1");
    if restore_src.is_file() {
        let _ = std::fs::copy(&restore_src, &restore_dst);
    }
    // UTF-16LE + BOM: wscript reads anything else as ANSI (non-ASCII profile paths).
    let bytes: Vec<u8> = std::iter::once(0xFEFFu16)
        .chain(host_script_body(exe).replace('\n', "\r\n").encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(&path, bytes).map_err(|err| format!("write host script: {err}"))?;
    Ok(path)
}

/// B1 opt-in: write the silent host under LocalAppData and set HKCU Shell to it.
/// Takes effect after sign-out / sign-in. Does not log off automatically.
pub fn set_liteshell_shell() -> Result<PathBuf, String> {
    let exe = liteshell_exe_path().ok_or_else(|| "current_exe failed".to_string())?;
    let host = write_host_script(&exe)?;
    let shell = host_shell_command(&host);
    write_shell(&shell)?;
    logutil::info(&format!(
        "shell_swap: HKCU Winlogon Shell -> {shell} (exe={})",
        exe.display()
    ));
    Ok(host)
}

/// B0/B1 panic: tear down LiteShell surfaces, Shell → explorer.exe, exit 42.
/// Explorer is started **after** this process exits (host script and/or restore watchdog).
/// Starting Explorer while LiteShell still holds SetShellWindow often needs logoff.
pub fn restore_explorer_shell() {
    let was_custom = is_custom_shell();

    crate::desktop::shutdown_for_explorer_restore();
    crate::work_area::restore();
    crate::explorer_bar::show_native_taskbars();
    // B5 revert: declutter policies (+ opt-in indexer) go back when Explorer does.
    crate::slim_hosts::restore_all_for_explorer();
    crate::window_accent::reset_all();
    crate::classic_chrome::reset_all();

    match write_shell(EXPLORER_SHELL) {
        Ok(()) => logutil::info("shell_swap: HKCU Winlogon Shell -> explorer.exe"),
        Err(err) => {
            logutil::error(&format!("shell_swap restore: {err}"));
            return;
        }
    }

    // Tray recover icon must outlive this process so the user can switch back to LiteShell.
    crate::tray_agent::spawn_recover_agent();

    if was_custom {
        // Watchdog covers Start-Process / non-host launches; the host also runs restore on 42.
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

/// The running shell polls this file in `desktop::sync` and restores Explorer itself.
pub const RESTORE_FLAG_FILE: &str = "panic.flag";

/// Tray agent «Повернути Explorer». A running LiteShell is asked to do it (it has the
/// desktop / work area / accent teardown and the exit-42 host handoff); with none running
/// the agent writes Shell → explorer.exe and starts Explorer as the shell by itself.
pub fn restore_explorer_from_agent() -> Result<(), String> {
    if crate::shell_instance_running() {
        let flag = logutil::app_dir().join(RESTORE_FLAG_FILE);
        std::fs::write(&flag, b"tray-agent")
            .map_err(|err| format!("write {}: {err}", flag.display()))?;
        logutil::info("shell_swap: agent restore — signalled the running LiteShell");
        // A hung shell never picks the flag up: do it from here then.
        std::thread::spawn(move || {
            for _ in 0..12 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if !flag.is_file() {
                    return;
                }
            }
            let _ = std::fs::remove_file(&flag);
            logutil::error("shell_swap: agent restore — LiteShell did not answer, restoring here");
            if let Err(err) = restore_explorer_without_shell() {
                logutil::error(&format!("shell_swap: agent restore: {err}"));
            }
        });
        return Ok(());
    }
    restore_explorer_without_shell()
}

fn restore_explorer_without_shell() -> Result<(), String> {
    crate::slim_hosts::restore_all_for_explorer();
    write_shell(EXPLORER_SHELL)?;
    logutil::info("shell_swap: agent restore — HKCU Winlogon Shell -> explorer.exe");
    if crate::desktop::progman_present() {
        logutil::info("shell_swap: agent restore — Explorer already owns the desktop");
        return Ok(());
    }
    // Off the agent's message loop: the Progman wait takes seconds.
    std::thread::spawn(start_explorer_as_shell);
    Ok(())
}

/// `restore-explorer-shell.ps1` without the script: folder-only explorer windows would
/// keep a new `explorer.exe` from becoming the shell, so they go first.
fn start_explorer_as_shell() {
    let kill = || {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/IM", "explorer.exe"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    let start = || {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
        if let Err(err) = std::process::Command::new(Path::new(&windir).join("explorer.exe"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            logutil::error(&format!("shell_swap: agent restore — start explorer: {err}"));
        }
    };
    kill();
    std::thread::sleep(std::time::Duration::from_millis(800));
    start();
    for attempt in 1..=15 {
        std::thread::sleep(std::time::Duration::from_millis(400));
        if crate::desktop::progman_present() {
            logutil::info(&format!(
                "shell_swap: agent restore — Progman present (attempt {attempt})"
            ));
            return;
        }
        if attempt == 5 || attempt == 10 {
            logutil::info("shell_swap: agent restore — no Progman yet, restarting explorer.exe");
            kill();
            std::thread::sleep(std::time::Duration::from_millis(700));
            start();
        }
    }
    logutil::error("shell_swap: agent restore — Progman still missing (sign out may be required)");
}

/// After LiteShell exits, run restore-explorer-shell.ps1 (Progman without logoff).
/// Idempotent with the host exit-42 path.
fn spawn_restore_watchdog() {
    let pid = std::process::id();
    let script = logutil::app_dir().join("restore-explorer-shell.ps1");
    let script_src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/restore-explorer-shell.ps1");
    // Refresh, not only create: an older copy also stopped the tray agent.
    if script_src.is_file() || !script.is_file() {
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
        assert!(looks_like_liteshell_shell(&host_shell_command(Path::new(
            r"C:\Users\x\AppData\Local\LiteShell\liteshell-shell-host.vbs"
        ))));
        assert!(looks_like_liteshell_shell(
            r"D:\Projects\LiteShell\target\release\liteshell.exe"
        ));
    }

    #[test]
    fn host_is_silent_vbs() {
        let host = Path::new(r"C:\Users\x\AppData\Local\LiteShell").join(HOST_FILE_NAME);
        let shell = host_shell_command(&host);
        assert_eq!(
            shell,
            r#"wscript.exe //B //nologo "C:\Users\x\AppData\Local\LiteShell\liteshell-shell-host.vbs""#
        );
        assert!(!shell_leaf(&shell).eq_ignore_ascii_case(EXPLORER_SHELL));
    }

    #[test]
    fn host_script_keeps_exit_42_restore() {
        let body = host_script_body(Path::new(r"C:\LiteShell\bin\liteshell.exe"));
        assert!(body.contains(r#"exe = "C:\LiteShell\bin\liteshell.exe""#));
        assert!(body.contains("If ec = 42 Then Exit Do"));
        assert!(body.contains("If ec = 43 Then WScript.Quit"));
        assert!(body.contains("restore-explorer-shell.ps1"));
        assert!(body.contains(r#""explorer.exe", "REG_SZ""#));
        assert!(!body.contains("@echo"));
    }

    #[test]
    fn read_shell_does_not_panic() {
        let _ = read_shell();
        let _ = is_custom_shell();
        let _ = is_liteshell_shell_registered();
    }
}
