//! LiteShell's «Система» — what Explorer's System page (`ms-settings:about`, «Цей
//! комп'ютер» → Властивості) shows: Windows' edition and build, the device's name, CPU,
//! memory, graphics, IDs; and Windows' own System Properties dialogs, standalone exes
//! (`SystemProperties*.exe`, no Explorer).

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY};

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

// ---- reading ----

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub computer_name: String,
    pub edition: String,
    pub version: String,
    pub build: String,
    pub installed: String,
    pub owner: String,
    pub processor: String,
    pub cores: String,
    pub memory_installed: u64,
    pub memory_usable: u64,
    pub system_type: String,
    pub graphics: Vec<String>,
    pub device_id: String,
    pub product_id: String,
    pub manufacturer: String,
    pub model: String,
    pub uptime_secs: u64,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn reg_sz(root: HKEY, key: &str, value: &str) -> String {
    let (k, v) = (wide(key), wide(value));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let got = unsafe {
        RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()), RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY, None, Some(buf.as_mut_ptr().cast()), Some(&mut size))
    };
    if got != ERROR_SUCCESS {
        return String::new();
    }
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn reg_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(key), wide(value));
    let mut data = 0u32;
    let mut size = 4u32;
    let got = unsafe {
        RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()), RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY, None, Some((&mut data as *mut u32).cast()), Some(&mut size))
    };
    (got == ERROR_SUCCESS).then_some(data)
}

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

/// `ProductName` still says «Windows 10» on Windows 11 (build 22000+).
pub fn edition_name(product: &str, build: u32) -> String {
    if build >= 22000 && product.contains("Windows 10") {
        product.replacen("Windows 10", "Windows 11", 1)
    } else {
        product.to_string()
    }
}

fn computer_name() -> String {
    use windows::Win32::System::SystemInformation::{ComputerNamePhysicalDnsHostname, GetComputerNameExW};
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    match unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, Some(PWSTR(buf.as_mut_ptr())), &mut len) } {
        Ok(()) => String::from_utf16_lossy(&buf[..len as usize]),
        Err(_) => std::env::var("COMPUTERNAME").unwrap_or_default(),
    }
}

/// The display adapters installed (the Display device class), not only the active outputs
/// (a remote session shows only its own virtual one).
fn graphics() -> Vec<String> {
    const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut out: Vec<String> = Vec::new();
    for i in 0..32 {
        let name = reg_sz(HKEY_LOCAL_MACHINE, &format!(r"{CLASS}\{i:04}"), "DriverDesc");
        if name.is_empty() {
            if i > 0 && reg_sz(HKEY_LOCAL_MACHINE, &format!(r"{CLASS}\{:04}", i + 1), "DriverDesc").is_empty() {
                break;
            }
            continue;
        }
        let lower = name.to_lowercase();
        if !lower.contains("remote display") && !lower.contains("basic display") && !lower.contains("indirect") && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Everything the page shows (quick; still off the UI thread).
pub fn snapshot() -> Snapshot {
    use windows::Win32::System::SystemInformation::{GetNativeSystemInfo, GetPhysicallyInstalledSystemMemory, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX, PROCESSOR_ARCHITECTURE_AMD64, PROCESSOR_ARCHITECTURE_ARM64, SYSTEM_INFO};
    let hklm = HKEY_LOCAL_MACHINE;
    let build: u32 = reg_sz(hklm, CURRENT_VERSION, "CurrentBuildNumber").parse().unwrap_or(0);
    let ubr = reg_dword(hklm, CURRENT_VERSION, "UBR").unwrap_or(0);
    let installed = reg_dword(hklm, CURRENT_VERSION, "InstallDate")
        .map(|secs| crate::files::time_label(std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::from(secs))))
        .unwrap_or_default();
    let mut status = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    let _ = unsafe { GlobalMemoryStatusEx(&mut status) };
    let mut installed_kb = 0u64;
    let _ = unsafe { GetPhysicallyInstalledSystemMemory(&mut installed_kb) };
    let mut info = SYSTEM_INFO::default();
    unsafe { GetNativeSystemInfo(&mut info) };
    let arch = unsafe { info.Anonymous.Anonymous.wProcessorArchitecture };
    let system_type = if arch == PROCESSOR_ARCHITECTURE_AMD64 {
        loc::t("64-розрядна операційна система, процесор x64", "64-bit operating system, x64-based processor")
    } else if arch == PROCESSOR_ARCHITECTURE_ARM64 {
        loc::t("64-розрядна операційна система, процесор ARM64", "64-bit operating system, ARM-based processor")
    } else {
        loc::t("32-розрядна операційна система", "32-bit operating system")
    };
    let cpu_key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    let bios = r"HARDWARE\DESCRIPTION\System\BIOS";
    let snap = Snapshot {
        computer_name: computer_name(),
        edition: edition_name(&reg_sz(hklm, CURRENT_VERSION, "ProductName"), build),
        version: reg_sz(hklm, CURRENT_VERSION, "DisplayVersion"),
        build: if build > 0 { format!("{build}.{ubr}") } else { String::new() },
        installed,
        owner: reg_sz(hklm, CURRENT_VERSION, "RegisteredOwner"),
        processor: reg_sz(hklm, cpu_key, "ProcessorNameString"),
        cores: loc::owned(format!("логічних процесорів: {}", info.dwNumberOfProcessors), format!("{} logical processors", info.dwNumberOfProcessors)),
        memory_installed: installed_kb * 1024,
        memory_usable: status.ullTotalPhys,
        system_type: system_type.into(),
        graphics: graphics(),
        device_id: reg_sz(hklm, r"SOFTWARE\Microsoft\SQMClient", "MachineId").trim_matches(['{', '}']).to_string(),
        product_id: reg_sz(hklm, CURRENT_VERSION, "ProductId"),
        manufacturer: reg_sz(hklm, bios, "SystemManufacturer"),
        model: reg_sz(hklm, bios, "SystemProductName"),
        uptime_secs: unsafe { GetTickCount64() } / 1000,
    };
    logutil::info(&format!("system: {} {} {}", snap.edition, snap.version, snap.build));
    snap
}

/// «3 д 4 год 12 хв».
pub fn uptime_label(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if d > 0 {
        loc::owned(format!("{d} д {h} год {m} хв"), format!("{d} d {h} h {m} min"))
    } else {
        loc::owned(format!("{h} год {m} хв"), format!("{h} h {m} min"))
    }
}

pub fn details_text(s: &Snapshot) -> String {
    let mut lines = vec![
        format!("{}: {}", loc::t("Ім'я пристрою", "Device name"), s.computer_name),
        format!("{}: {}", loc::t("Процесор", "Processor"), s.processor),
        format!(
            "{}: {} ({} {})",
            loc::t("Встановлена пам'ять", "Installed RAM"),
            crate::network_page::bytes_label(s.memory_installed),
            crate::network_page::bytes_label(s.memory_usable),
            loc::t("доступно", "usable")
        ),
        format!("{}: {}", loc::t("Тип системи", "System type"), s.system_type),
        format!("{}: {}", loc::t("Код пристрою", "Device ID"), s.device_id),
        format!("{}: {}", loc::t("Код продукту", "Product ID"), s.product_id),
        String::new(),
        format!("{}: {}", loc::t("Випуск", "Edition"), s.edition),
        format!("{}: {}", loc::t("Версія", "Version"), s.version),
        format!("{}: {}", loc::t("Збірка ОС", "OS build"), s.build),
        format!("{}: {}", loc::t("Дата встановлення", "Installed on"), s.installed),
    ];
    lines.retain(|l| l.is_empty() || !l.ends_with(": "));
    lines.join("\r\n")
}

// ---- Windows' System Properties dialogs (standalone exes) ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialog {
    ComputerName,
    Advanced,
    Protection,
    Remote,
    Performance,
}

pub fn open_dialog(dialog: Dialog) {
    let exe = match dialog {
        Dialog::ComputerName => "SystemPropertiesComputerName.exe",
        Dialog::Advanced => "SystemPropertiesAdvanced.exe",
        Dialog::Protection => "SystemPropertiesProtection.exe",
        Dialog::Remote => "SystemPropertiesRemote.exe",
        Dialog::Performance => "SystemPropertiesPerformance.exe",
    };
    let path = crate::taskbar::expand_env_path(&format!(r"%SystemRoot%\System32\{exe}"));
    crate::taskbar::open_cmd(&path, "");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edition_and_uptime() {
        assert_eq!(edition_name("Windows 10 Pro", 26200), "Windows 11 Pro");
        assert_eq!(edition_name("Windows 10 Pro", 19045), "Windows 10 Pro");
        assert!(uptime_label(90_061).starts_with("1 "));
    }

    #[test]
    #[ignore = "reads this machine"]
    fn live_snapshot() {
        let s = snapshot();
        println!("{}", details_text(&s));
        println!("graphics {:?} uptime {}", s.graphics, uptime_label(s.uptime_secs));
        assert!(!s.edition.is_empty() && !s.processor.is_empty());
    }
}
