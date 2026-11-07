//! LiteShell's «Пристрої та принтери» (`control printers` / `shell:::{A8A91A66-…}` is an
//! Explorer folder page). Devices: the device containers the folder shows
//! (`DevObjectTypeDeviceContainerDisplay` — one row per physical device, the computer
//! included), their functions from the devices that share the container. Printers: the
//! spooler (`EnumPrintersW`), the default one (`Get/SetDefaultPrinterW`, per user), and
//! Windows' own printer dialogs from `printui.dll` (no Explorer).

use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Devices::DeviceQuery::{
    DevFreeObjects, DevGetObjects, DevObjectTypeDevice, DevObjectTypeDeviceContainerDisplay, DevQueryFlagNone, DEV_OBJECT,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_DeviceContainer_Category, DEVPKEY_DeviceContainer_FriendlyName, DEVPKEY_DeviceContainer_IsConnected,
    DEVPKEY_DeviceContainer_IsLocalMachine, DEVPKEY_DeviceContainer_Manufacturer, DEVPKEY_DeviceContainer_ModelName,
    DEVPKEY_Device_Class, DEVPKEY_Device_ContainerId, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName,
    DEVPKEY_Device_IsPresent, DEVPROPCOMPKEY, DEVPROPERTY, DEVPROP_STORE_SYSTEM, DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_GUID,
    DEVPROP_TYPE_STRING, DEVPROP_TYPE_STRING_LIST,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::Win32::Graphics::Printing::{
    EnumPrintersW, GetDefaultPrinterW, SetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_2W,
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

// ---- devices ----

#[derive(Clone, Debug, Default)]
pub struct Function {
    pub instance_id: String,
    pub name: String,
    pub class: String,
}

#[derive(Clone, Debug, Default)]
pub struct Device {
    pub container: GUID,
    pub name: String,
    pub manufacturer: String,
    pub model: String,
    /// `Input.Keyboard`, `Multimedia.Speaker`, … (the first one).
    pub category: String,
    pub connected: bool,
    pub this_computer: bool,
    /// Its devices (functions) present now.
    pub functions: Vec<Function>,
}

impl Device {
    /// A short kind for the list.
    pub fn kind(&self) -> &'static str {
        if self.this_computer {
            return loc::t("Цей комп'ютер", "This computer");
        }
        let c = self.category.to_lowercase();
        let has = |s: &str| c.contains(s);
        if has("keyboard") {
            loc::t("Клавіатура", "Keyboard")
        } else if has("mouse") || has("pointing") {
            loc::t("Миша", "Mouse")
        } else if has("speaker") || has("headphone") || has("headset") || has("audio") {
            loc::t("Аудіо", "Audio")
        } else if has("display") || has("monitor") {
            loc::t("Монітор", "Monitor")
        } else if has("camera") || has("webcam") {
            loc::t("Камера", "Camera")
        } else if has("print") {
            loc::t("Принтер", "Printer")
        } else if has("phone") {
            loc::t("Телефон", "Phone")
        } else if has("storage") || has("drive") {
            loc::t("Накопичувач", "Storage")
        } else if has("gaming") || has("gamepad") {
            loc::t("Ігровий контролер", "Game controller")
        } else if has("network") {
            loc::t("Мережа", "Network")
        } else if has("input") {
            loc::t("Пристрій введення", "Input device")
        } else {
            loc::t("Пристрій", "Device")
        }
    }

    /// Its icon (`page_icons.rs`), by kind.
    pub fn icon(&self) -> crate::page_icons::PageIcon {
        use crate::page_icons::PageIcon;
        if self.this_computer {
            return PageIcon::Computer;
        }
        let c = self.category.to_lowercase();
        let has = |s: &str| c.contains(s);
        if has("keyboard") {
            PageIcon::Keyboard
        } else if has("mouse") || has("pointing") {
            PageIcon::Mouse
        } else if has("speaker") || has("headphone") || has("headset") || has("audio") {
            PageIcon::Headphones
        } else if has("display") || has("monitor") {
            PageIcon::Display
        } else if has("camera") || has("webcam") {
            PageIcon::Camera
        } else if has("print") {
            PageIcon::Printers
        } else if has("phone") {
            PageIcon::Phone
        } else if has("storage") || has("drive") {
            PageIcon::Storage
        } else if has("gaming") || has("gamepad") {
            PageIcon::Gamepad
        } else if has("network") {
            PageIcon::Network
        } else {
            PageIcon::Device
        }
    }

    /// The function to open properties of: a named one that is not a bare bus / HID node.
    pub fn main_function(&self) -> Option<&Function> {
        let plain = |f: &&Function| !matches!(f.class.to_lowercase().as_str(), "hidclass" | "usb" | "system" | "softwaredevice");
        self.functions.iter().find(plain).or_else(|| self.functions.first())
    }
}

fn key(k: DEVPROPKEY) -> DEVPROPCOMPKEY {
    DEVPROPCOMPKEY { Key: k, Store: DEVPROP_STORE_SYSTEM, LocaleName: PCWSTR::null() }
}

fn props(o: &DEV_OBJECT) -> &[DEVPROPERTY] {
    if o.pProperties.is_null() {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(o.pProperties, o.cPropertyCount as usize) }
}

fn find<'a>(o: &'a DEV_OBJECT, k: &DEVPROPKEY) -> Option<&'a DEVPROPERTY> {
    props(o).iter().find(|p| p.CompKey.Key.fmtid == k.fmtid && p.CompKey.Key.pid == k.pid)
}

fn prop_text(o: &DEV_OBJECT, k: &DEVPROPKEY) -> String {
    let Some(p) = find(o, k) else { return String::new() };
    if (p.Type != DEVPROP_TYPE_STRING && p.Type != DEVPROP_TYPE_STRING_LIST) || p.Buffer.is_null() {
        return String::new();
    }
    let units = unsafe { std::slice::from_raw_parts(p.Buffer as *const u16, p.BufferSize as usize / 2) };
    // A string list: the first entry.
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end]).trim().to_string()
}

fn prop_bool(o: &DEV_OBJECT, k: &DEVPROPKEY) -> bool {
    find(o, k).is_some_and(|p| p.Type == DEVPROP_TYPE_BOOLEAN && !p.Buffer.is_null() && unsafe { *(p.Buffer as *const u8) } != 0)
}

fn prop_guid(o: &DEV_OBJECT, k: &DEVPROPKEY) -> Option<GUID> {
    let p = find(o, k)?;
    (p.Type == DEVPROP_TYPE_GUID && !p.Buffer.is_null()).then(|| unsafe { *(p.Buffer as *const GUID) })
}

fn object_id(o: &DEV_OBJECT) -> String {
    unsafe { o.pszObjectId.to_string() }.unwrap_or_default()
}

fn parse_guid(text: &str) -> Option<GUID> {
    let t = text.trim().trim_start_matches('{').trim_end_matches('}');
    (t.len() == 36).then(|| GUID::try_from(t).ok()).flatten()
}

/// Run a device query and hand each object to `each` (freed after).
fn query(kind: windows::Win32::Devices::DeviceQuery::DEV_OBJECT_TYPE, keys: &[DEVPROPCOMPKEY], mut each: impl FnMut(&DEV_OBJECT)) -> Result<(), String> {
    let mut count = 0u32;
    let mut objects: *mut DEV_OBJECT = std::ptr::null_mut();
    unsafe { DevGetObjects(kind, DevQueryFlagNone.0 as u32, Some(keys), None, &mut count, &mut objects) }.map_err(|e| e.to_string())?;
    if objects.is_null() {
        return Ok(());
    }
    let list = unsafe { std::slice::from_raw_parts(objects, count as usize) };
    for o in list {
        each(o);
    }
    unsafe { DevFreeObjects(list) };
    Ok(())
}

pub fn devices() -> Result<Vec<Device>, String> {
    let mut out: Vec<Device> = Vec::new();
    let keys = [
        key(DEVPKEY_DeviceContainer_FriendlyName),
        key(DEVPKEY_DeviceContainer_Manufacturer),
        key(DEVPKEY_DeviceContainer_ModelName),
        key(DEVPKEY_DeviceContainer_Category),
        key(DEVPKEY_DeviceContainer_IsConnected),
        key(DEVPKEY_DeviceContainer_IsLocalMachine),
    ];
    query(DevObjectTypeDeviceContainerDisplay, &keys, |o| {
        let Some(container) = parse_guid(&object_id(o)) else { return };
        out.push(Device {
            container,
            name: prop_text(o, &DEVPKEY_DeviceContainer_FriendlyName),
            manufacturer: prop_text(o, &DEVPKEY_DeviceContainer_Manufacturer),
            model: prop_text(o, &DEVPKEY_DeviceContainer_ModelName),
            category: prop_text(o, &DEVPKEY_DeviceContainer_Category),
            connected: prop_bool(o, &DEVPKEY_DeviceContainer_IsConnected),
            this_computer: prop_bool(o, &DEVPKEY_DeviceContainer_IsLocalMachine),
            functions: Vec::new(),
        });
    })?;
    // The functions: present devices by container.
    let keys = [key(DEVPKEY_Device_ContainerId), key(DEVPKEY_Device_FriendlyName), key(DEVPKEY_Device_DeviceDesc), key(DEVPKEY_Device_Class), key(DEVPKEY_Device_IsPresent)];
    let _ = query(DevObjectTypeDevice, &keys, |o| {
        if !prop_bool(o, &DEVPKEY_Device_IsPresent) {
            return;
        }
        let Some(container) = prop_guid(o, &DEVPKEY_Device_ContainerId) else { return };
        let Some(d) = out.iter_mut().find(|d| d.container == container) else { return };
        if d.this_computer {
            return; // the computer holds every internal device: not listed under it
        }
        let mut name = prop_text(o, &DEVPKEY_Device_FriendlyName);
        if name.is_empty() {
            name = prop_text(o, &DEVPKEY_Device_DeviceDesc);
        }
        d.functions.push(Function { instance_id: object_id(o), name, class: prop_text(o, &DEVPKEY_Device_Class) });
    });
    out.retain(|d| !d.name.is_empty());
    out.sort_by_key(|d| (!d.this_computer, !d.connected, d.name.to_lowercase()));
    Ok(out)
}

/// Run a System32 program (`open_cmd` takes a path as is: `%SystemRoot%` is not expanded).
fn system_cmd(exe: &str, args: &str) {
    let path = crate::taskbar::expand_env_path(&format!(r"%SystemRoot%\System32\{exe}"));
    crate::taskbar::open_cmd(&path, args);
}

/// Windows' device properties dialog (Device Manager's; no Explorer).
pub fn open_properties(instance_id: &str) {
    if instance_id.contains('"') {
        return;
    }
    system_cmd("rundll32.exe", &format!("devmgr.dll,DeviceProperties_RunDLL /DeviceID \"{instance_id}\""));
}

pub fn open_device_manager() {
    crate::taskbar::open_uri("devmgmt.msc");
}

// ---- printers ----

#[derive(Clone, Debug, Default)]
pub struct Printer {
    pub name: String,
    pub port: String,
    pub driver: String,
    pub location: String,
    pub comment: String,
    pub status: u32,
    pub jobs: u32,
    pub shared: bool,
    pub network: bool,
    pub default: bool,
}

/// `PRINTER_STATUS_*` as words (empty = ready).
pub fn status_label(status: u32) -> String {
    const FLAGS: [(u32, &str, &str); 12] = [
        (0x1, "призупинено", "paused"),
        (0x2, "помилка", "error"),
        (0x8, "застрягання паперу", "paper jam"),
        (0x10, "немає паперу", "out of paper"),
        (0x40, "проблема з папером", "paper problem"),
        (0x80, "не в мережі", "offline"),
        (0x200, "зайнятий", "busy"),
        (0x400, "друкує", "printing"),
        (0x40000, "мало тонера", "toner low"),
        (0x80000, "немає тонера", "no toner"),
        (0x400000, "потрібне втручання", "needs attention"),
        (0x1000, "недоступний", "not available"),
    ];
    let words: Vec<&str> = FLAGS.iter().filter(|(bit, _, _)| status & bit != 0).map(|(_, uk, en)| loc::t(uk, en)).collect();
    if words.is_empty() {
        loc::t("готовий", "ready").into()
    } else {
        words.join(", ")
    }
}

fn wide_text(p: PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string() }.unwrap_or_default()
    }
}

pub fn default_printer() -> Option<String> {
    let mut len = 0u32;
    unsafe {
        let _ = GetDefaultPrinterW(None, &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if !GetDefaultPrinterW(Some(PWSTR(buf.as_mut_ptr())), &mut len).as_bool() {
            return None;
        }
        let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

pub fn printers() -> Result<Vec<Printer>, String> {
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut need = 0u32;
    let mut count = 0u32;
    unsafe {
        let _ = EnumPrintersW(flags, PCWSTR::null(), 2, None, &mut need, &mut count);
    }
    if need == 0 {
        return Ok(Vec::new());
    }
    let mut buf = vec![0u64; (need as usize).div_ceil(8)];
    let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8) };
    unsafe { EnumPrintersW(flags, PCWSTR::null(), 2, Some(bytes), &mut need, &mut count) }.map_err(|e| e.to_string())?;
    let default = default_printer();
    let list = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const PRINTER_INFO_2W, count as usize) };
    let mut out: Vec<Printer> = list
        .iter()
        .map(|p| {
            let name = wide_text(p.pPrinterName);
            Printer {
                default: default.as_deref() == Some(name.as_str()),
                port: wide_text(p.pPortName),
                driver: wide_text(p.pDriverName),
                location: wide_text(p.pLocation),
                comment: wide_text(p.pComment),
                status: p.Status,
                jobs: p.cJobs,
                shared: p.Attributes & 0x8 != 0,   // PRINTER_ATTRIBUTE_SHARED
                network: p.Attributes & 0x10 != 0, // PRINTER_ATTRIBUTE_NETWORK
                name,
            }
        })
        .collect();
    out.sort_by_key(|p| (!p.default, p.name.to_lowercase()));
    Ok(out)
}

/// Make `name` the user's default printer (no administrator needed).
pub fn set_default(name: &str) -> Result<(), String> {
    let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    if unsafe { SetDefaultPrinterW(PCWSTR(w.as_ptr())) }.as_bool() {
        Ok(())
    } else {
        Err(windows::core::Error::from_win32().to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrinterDialog {
    /// The print queue (`/o`).
    Queue,
    /// Printer properties (`/p`).
    Properties,
    /// Printing preferences (`/e`).
    Preferences,
    /// Print a test page (`/k`).
    TestPage,
    /// Remove the printer (`/dl` local, `/dn` connection) — Windows asks for rights if needed.
    Remove,
}

/// `printui.dll,PrintUIEntry` arguments for a dialog (`None`: a name it cannot take).
pub fn printui_args(dialog: PrinterDialog, name: &str, network: bool) -> Option<String> {
    if name.is_empty() || name.contains('"') {
        return None;
    }
    let flag = match dialog {
        PrinterDialog::Queue => "/o",
        PrinterDialog::Properties => "/p",
        PrinterDialog::Preferences => "/e",
        PrinterDialog::TestPage => "/k",
        PrinterDialog::Remove if network => "/dn",
        PrinterDialog::Remove => "/dl",
    };
    Some(format!("printui.dll,PrintUIEntry {flag} /n \"{name}\""))
}

pub fn open_printer_dialog(dialog: PrinterDialog, p: &Printer) {
    if let Some(args) = printui_args(dialog, &p.name, p.network) {
        logutil::info(&format!("devices: printui {args}"));
        system_cmd("rundll32.exe", &args);
    }
}

/// «Додати пристрій» — Windows' own pairing wizard (Bluetooth / network devices).
pub fn add_device() {
    system_cmd("DevicePairingWizard.exe", "");
}

/// «Додати принтер» — Windows' add-printer wizard from `printui.dll`.
pub fn add_printer() {
    system_cmd("rundll32.exe", "printui.dll,PrintUIEntry /il");
}

// ---- the page ----

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub devices: Vec<Device>,
    pub printers: Vec<Printer>,
    pub error: Option<String>,
}

/// Everything the page shows (blocking — off the UI thread).
pub fn snapshot() -> Snapshot {
    let mut errors = Vec::new();
    let devices = devices().unwrap_or_else(|e| {
        errors.push(format!("devices: {e}"));
        Vec::new()
    });
    let mut printers = printers().unwrap_or_else(|e| {
        errors.push(format!("printers: {e}"));
        Vec::new()
    });
    // The folder lists printers once: in their own section, not again as devices.
    let printer_names: Vec<String> = printers.iter().map(|p| p.name.to_lowercase()).collect();
    let devices: Vec<Device> = devices.into_iter().filter(|d| !printer_names.contains(&d.name.to_lowercase())).collect();
    printers.dedup_by(|a, b| a.name == b.name);
    logutil::info(&format!("devices: {} devices, {} printers", devices.len(), printers.len()));
    Snapshot { devices, printers, error: (!errors.is_empty()).then(|| errors.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printui_lines() {
        assert_eq!(printui_args(PrinterDialog::Queue, "HP LaserJet", false).as_deref(), Some("printui.dll,PrintUIEntry /o /n \"HP LaserJet\""));
        assert_eq!(printui_args(PrinterDialog::Remove, r"\\srv\hp", true).as_deref(), Some("printui.dll,PrintUIEntry /dn /n \"\\\\srv\\hp\""));
        assert_eq!(printui_args(PrinterDialog::Remove, "Local", false).as_deref(), Some("printui.dll,PrintUIEntry /dl /n \"Local\""));
        assert_eq!(printui_args(PrinterDialog::TestPage, "a\" /x", false), None);
        assert_eq!(printui_args(PrinterDialog::Properties, "", false), None);
    }

    #[test]
    fn status_words() {
        assert!(!status_label(0).is_empty());
        assert!(status_label(0x80 | 0x10).contains(','));
    }

    #[test]
    #[ignore = "reads this machine's devices and printers"]
    fn live_snapshot() {
        let s = snapshot();
        println!("error: {:?}", s.error);
        for d in &s.devices {
            println!("{} | {} | {} | conn={} | {} fn | main={:?}", d.name, d.kind(), d.category, d.connected, d.functions.len(), d.main_function().map(|f| (&f.name, &f.class)));
        }
        for p in &s.printers {
            println!("P {} | {} | {} | default={} | {}", p.name, p.port, p.driver, p.default, status_label(p.status));
        }
        assert!(!s.devices.is_empty());
    }
}
