//! Small helpers the settings pages share: PowerShell with UTF-8 output, registry values,
//! `SystemParametersInfo`, a System32 program started without Explorer.

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW, HKEY, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `powershell.exe -Command` with UTF-8 output; `Err` is its first error line.
pub fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; $ProgressPreference = 'SilentlyContinue'; {script}"),
        ])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string())
    }
}

pub fn read_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (k, n) = (wide(key), wide(name));
    let mut data = 0u32;
    let mut size = 4u32;
    let got = unsafe {
        RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_DWORD, None, Some(std::ptr::addr_of_mut!(data).cast()), Some(&mut size))
    };
    (got == ERROR_SUCCESS).then_some(data)
}

pub fn read_sz(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (k, n) = (wide(key), wide(name));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let got = unsafe {
        RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size))
    };
    if got != ERROR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn write_value(root: HKEY, key: &str, name: &str, kind: windows::Win32::System::Registry::REG_VALUE_TYPE, data: &[u8]) -> Result<(), String> {
    let (k, n) = (wide(key), wide(name));
    let mut hkey = HKEY::default();
    unsafe {
        let got = RegCreateKeyExW(root, PCWSTR(k.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut hkey, None);
        if got != ERROR_SUCCESS {
            return Err(format!("{key}: {got:?}"));
        }
        let got = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), None, kind, Some(data));
        let _ = RegCloseKey(hkey);
        if got != ERROR_SUCCESS {
            return Err(format!("{key}\\{name}: {got:?}"));
        }
    }
    Ok(())
}

pub fn write_dword(root: HKEY, key: &str, name: &str, value: u32) -> Result<(), String> {
    write_value(root, key, name, REG_DWORD, &value.to_le_bytes())
}

pub fn write_sz(root: HKEY, key: &str, name: &str, value: &str) -> Result<(), String> {
    let data: Vec<u8> = wide(value).iter().flat_map(|u| u.to_le_bytes()).collect();
    write_value(root, key, name, REG_SZ, &data)
}

/// `SystemParametersInfoW` reading a `u32` (`pvParam` = `&mut u32`).
pub fn spi_get_u32(action: u32) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut v = 0u32;
    unsafe { SystemParametersInfoW(SYSTEM_PARAMETERS_INFO_ACTION(action), 0, Some(std::ptr::addr_of_mut!(v).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }
        .ok()
        .map(|_| v)
}

/// `SystemParametersInfoW` with the value in `uiParam` (most `SPI_SET…`), saved to the
/// profile and announced.
pub fn spi_set_ui(action: u32, value: u32) -> Result<(), String> {
    spi_set(action, value, None)
}

/// `SystemParametersInfoW` with the value in `pvParam` (the `SPI_SET…` that take a pointer
/// value, like `SPI_SETMOUSESPEED`), saved and announced.
pub fn spi_set_pv(action: u32, value: u32) -> Result<(), String> {
    spi_set(action, 0, Some(value as usize as *mut core::ffi::c_void))
}

fn spi_set(action: u32, ui: u32, pv: Option<*mut core::ffi::c_void>) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_ACTION};
    unsafe { SystemParametersInfoW(SYSTEM_PARAMETERS_INFO_ACTION(action), ui, pv, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) }.map_err(|e| format!("SPI {action:#x}: {e}"))
}

/// A System32 program (`%SystemRoot%` expanded — `open_cmd` takes the path as is).
pub fn system_cmd(exe: &str, args: &str) {
    let path = crate::taskbar::expand_env_path(&format!(r"%SystemRoot%\System32\{exe}"));
    crate::taskbar::open_cmd(&path, args);
}

// ---- opening LiteShell's own pages by name (from modules without the UI) ----

type PageOpener = Box<dyn Fn(&'static str) + Send + Sync>;
static PAGE_OPENER: std::sync::OnceLock<PageOpener> = std::sync::OnceLock::new();

/// `ui.rs` maps the names (`"sound"`, `"input"`, `"security"`, `"defaults"`, `"bin"`) to its pages.
pub fn set_page_opener(opener: impl Fn(&'static str) + Send + Sync + 'static) {
    let _ = PAGE_OPENER.set(Box::new(opener));
}

/// `WM_COPYDATA` kind to the shell's tray window: «open this page» (UTF-8 name).
pub const COPYDATA_PAGE: usize = 0x4C53;

const PAGES: [&str; 6] = ["defaults", "security", "sound", "input", "bin", "services"];

/// Open a LiteShell page: here when this process has the pages (the shell), else asked of the
/// running shell (the Files process has no pages). `false` = nobody to open it.
pub fn open_page(name: &'static str) -> bool {
    match PAGE_OPENER.get() {
        Some(open) => {
            open(name);
            true
        }
        None => ask_shell(name),
    }
}

/// A name that came from another process (`COPYDATA_PAGE`).
pub fn open_page_named(name: &str) -> bool {
    match (PAGES.iter().find(|p| **p == name), PAGE_OPENER.get()) {
        (Some(page), Some(open)) => {
            open(page);
            true
        }
        _ => false,
    }
}

fn ask_shell(name: &str) -> bool {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COPYDATA};
    let Ok(tray) = (unsafe { FindWindowW(windows::core::w!("Shell_TrayWnd"), PCWSTR::null()) }) else { return false };
    // Only LiteShell's own tray window (not Explorer's).
    let ours = crate::icons::exe_path_for_window(tray).to_ascii_lowercase().ends_with("liteshell.exe");
    if !ours {
        return false;
    }
    let bytes = name.as_bytes();
    let cds = COPYDATASTRUCT { dwData: COPYDATA_PAGE, cbData: bytes.len() as u32, lpData: bytes.as_ptr() as *mut _ };
    let mut answer = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(tray, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG, 2000, Some(&mut answer))
    };
    sent.0 != 0 && answer != 0
}
