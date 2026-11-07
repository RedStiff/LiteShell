//! «Електроживлення» of LiteShell — `powercfg.cpl` is a Control Panel folder page (it needs
//! Explorer's browser). Everything the classic page and its dialogs do, from powrprof
//! directly:
//!
//! * schemes: list, activate, create (a copy of one), rename, delete, restore one / all to
//!   Windows' defaults;
//! * a scheme's display / sleep / hibernate times, power and sleep buttons, the lid, the
//!   password on wake (the classic «Змінити параметри плану» / «Дії кнопок живлення»);
//! * every setting of the scheme («Додаткові параметри» — the whole tree, hidden ones on
//!   request), on battery and plugged in;
//! * the power mode of the Balanced scheme (Settings' «Режим живлення», overlay schemes);
//! * shutdown settings (HKLM, through an elevated helper): fast startup, hibernation, Sleep /
//!   Hibernate / Lock in the power menu — LiteShell's own power menus follow them.
//!
//! Scheme writes need no administrator (powrprof lets the user change plans).

use windows::core::GUID;
use windows::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Power::{
    GetPwrCapabilities, PowerDeleteScheme, PowerDuplicateScheme, PowerEnumerate,
    PowerGetActiveScheme, PowerIsSettingRangeDefined, PowerReadACValueIndex,
    PowerReadDCValueIndex, PowerReadDescription, PowerReadFriendlyName,
    PowerReadPossibleFriendlyName, PowerReadSettingAttributes,
    PowerReadValueIncrement, PowerReadValueMax, PowerReadValueMin, PowerReadValueUnitsSpecifier,
    PowerRestoreDefaultPowerSchemes, PowerRestoreIndividualDefaultPowerScheme,
    PowerSetActiveScheme, PowerWriteACValueIndex, PowerWriteDCValueIndex, PowerWriteFriendlyName,
    ACCESS_INDIVIDUAL_SETTING, ACCESS_SCHEME, ACCESS_SUBGROUP, SYSTEM_POWER_CAPABILITIES,
};

use crate::{loc, logutil};

/// Settings outside any subgroup (the password on wake lives here).
pub const NO_SUBGROUP: GUID = GUID::from_u128(0xfea3413e_7e05_4911_9a71_700331f1c294);
pub const SUB_VIDEO: GUID = GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99);
pub const VIDEO_IDLE: GUID = GUID::from_u128(0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e);
pub const SUB_SLEEP: GUID = GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
pub const STANDBY_IDLE: GUID = GUID::from_u128(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da);
pub const HIBERNATE_IDLE: GUID = GUID::from_u128(0x9d7815a6_7ee4_497e_8888_515a05f02364);
pub const SUB_BUTTONS: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
pub const POWER_BUTTON: GUID = GUID::from_u128(0x7648efa3_dd9c_4e3e_b566_50f929386280);
pub const SLEEP_BUTTON: GUID = GUID::from_u128(0x96996bc0_ad50_47ec_923b_6f41874dd9eb);
pub const LID_ACTION: GUID = GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936);
pub const CONSOLE_LOCK: GUID = GUID::from_u128(0x0e796bdb_100d_47d6_a2d5_f7d2daa51f51);
/// The Balanced scheme: the only one the power mode (overlay) applies to.
pub const BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);

const ATTRIBUTE_HIDE: u32 = 1;

type Opener = Box<dyn Fn() + Send + Sync>;
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

/// The UI's way to show the page (`ui.rs`).
pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

/// Show LiteShell's page; `false` = no UI here (another process, the Files host) — the
/// caller falls back to the classic route.
pub fn open() -> bool {
    match OPENER.get() {
        Some(open) => {
            open();
            true
        }
        None => false,
    }
}

// ---- the power mode (overlay schemes; powrprof exports, not in the SDK headers) ----

/// An export of `powrprof.dll` by name (the overlay calls are not in `powrprof.lib`).
fn powrprof(name: &[u8]) -> Option<unsafe extern "system" fn() -> isize> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let module = LoadLibraryW(windows::core::w!("powrprof.dll")).ok()?;
        GetProcAddress(module, windows::core::PCSTR(name.as_ptr()))
    }
}

#[allow(non_snake_case)]
unsafe fn PowerGetEffectiveOverlayScheme(overlay: *mut GUID) -> u32 {
    type F = unsafe extern "system" fn(*mut GUID) -> u32;
    match powrprof(b"PowerGetEffectiveOverlayScheme\0") {
        Some(f) => unsafe { std::mem::transmute::<_, F>(f)(overlay) },
        None => 1,
    }
}

#[allow(non_snake_case)]
unsafe fn PowerSetActiveOverlayScheme(overlay: GUID) -> u32 {
    type F = unsafe extern "system" fn(GUID) -> u32;
    match powrprof(b"PowerSetActiveOverlayScheme\0") {
        Some(f) => unsafe { std::mem::transmute::<_, F>(f)(overlay) },
        None => 1,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    Efficiency,
    Balanced,
    Performance,
}

impl PowerMode {
    pub const ALL: [PowerMode; 3] = [PowerMode::Efficiency, PowerMode::Balanced, PowerMode::Performance];

    fn guid(self) -> GUID {
        match self {
            PowerMode::Efficiency => GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a),
            PowerMode::Balanced => GUID::zeroed(),
            PowerMode::Performance => GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238),
        }
    }

    fn of(guid: GUID) -> PowerMode {
        Self::ALL.into_iter().find(|m| m.guid() == guid).unwrap_or(PowerMode::Balanced)
    }

    pub fn label(self) -> &'static str {
        match self {
            PowerMode::Efficiency => loc::t("Енергоефективність", "Best efficiency"),
            PowerMode::Balanced => loc::t("Збалансований", "Balanced"),
            PowerMode::Performance => loc::t("Продуктивність", "Best performance"),
        }
    }
}

pub fn power_mode() -> Option<PowerMode> {
    let mut guid = GUID::zeroed();
    (unsafe { PowerGetEffectiveOverlayScheme(&mut guid) } == 0).then(|| PowerMode::of(guid))
}

pub fn set_power_mode(mode: PowerMode) -> bool {
    let got = unsafe { PowerSetActiveOverlayScheme(mode.guid()) };
    logutil::info(&format!("power: mode {mode:?} → {got}"));
    got == 0
}

// ---- reading ----

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub guid: GUID,
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A number in `units` (`seconds`, `%`, …), `min..=max` by `step`.
    Range { min: u32, max: u32, step: u32, units: String },
    /// One of the named values.
    Choices(Vec<(u32, String)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub group: GUID,
    pub guid: GUID,
    pub name: String,
    pub description: String,
    pub kind: Kind,
    pub ac: u32,
    pub dc: u32,
    pub hidden: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub guid: GUID,
    pub name: String,
    pub settings: Vec<Setting>,
}

/// What the machine has: the page shows battery columns, the lid and the sleep button only
/// where they exist (as the classic page does).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub battery: bool,
    pub lid: bool,
    pub sleep_button: bool,
    pub sleep: bool,
    pub hibernate: bool,
    pub hiberfile: bool,
}

pub fn caps() -> Caps {
    let mut c = SYSTEM_POWER_CAPABILITIES::default();
    if !unsafe { GetPwrCapabilities(&mut c) } {
        return Caps::default();
    }
    Caps {
        battery: c.SystemBatteriesPresent && !c.BatteriesAreShortTerm,
        lid: c.LidPresent,
        sleep_button: c.SleepButtonPresent,
        sleep: c.SystemS1 || c.SystemS2 || c.SystemS3 || c.AoAc,
        hibernate: c.SystemS4,
        hiberfile: c.HiberFilePresent,
    }
}

/// A powrprof text read with its two-call size dance; text is UTF-16 with a terminator.
fn read_text(read: impl Fn(Option<*mut u8>, *mut u32) -> u32) -> String {
    let mut size = 0u32;
    if read(None, &mut size) != ERROR_SUCCESS.0 || size < 2 {
        return String::new();
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    if read(Some(buf.as_mut_ptr().cast()), &mut size) != ERROR_SUCCESS.0 {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn enumerate(scheme: Option<&GUID>, group: Option<&GUID>, what: windows::Win32::System::Power::POWER_DATA_ACCESSOR) -> Vec<GUID> {
    let mut out = Vec::new();
    for index in 0..512u32 {
        let mut guid = GUID::zeroed();
        let mut size = std::mem::size_of::<GUID>() as u32;
        let got = unsafe {
            PowerEnumerate(
                None,
                scheme.map(|g| g as *const GUID),
                group.map(|g| g as *const GUID),
                what,
                index,
                Some((&mut guid as *mut GUID).cast()),
                &mut size,
            )
        };
        if got != ERROR_SUCCESS {
            break;
        }
        out.push(guid);
    }
    out
}

pub fn active() -> Option<GUID> {
    let mut ptr: *mut GUID = std::ptr::null_mut();
    unsafe {
        if PowerGetActiveScheme(None, &mut ptr) != ERROR_SUCCESS || ptr.is_null() {
            return None;
        }
        let guid = *ptr;
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(ptr.cast())));
        Some(guid)
    }
}

fn name_of(scheme: Option<&GUID>, group: Option<&GUID>, setting: Option<&GUID>) -> String {
    read_text(|buf, size| unsafe {
        PowerReadFriendlyName(
            None,
            scheme.map(|g| g as *const GUID),
            group.map(|g| g as *const GUID),
            setting.map(|g| g as *const GUID),
            buf,
            size,
        )
        .0
    })
}

fn description_of(scheme: Option<&GUID>, group: Option<&GUID>, setting: Option<&GUID>) -> String {
    read_text(|buf, size| unsafe {
        PowerReadDescription(
            None,
            scheme.map(|g| g as *const GUID),
            group.map(|g| g as *const GUID),
            setting.map(|g| g as *const GUID),
            buf,
            size,
        )
        .0
    })
}

pub fn schemes() -> Vec<Scheme> {
    enumerate(None, None, ACCESS_SCHEME)
        .into_iter()
        .map(|guid| Scheme {
            name: name_of(Some(&guid), None, None),
            description: description_of(Some(&guid), None, None),
            guid,
        })
        .collect()
}

fn kind_of(group: &GUID, setting: &GUID) -> Kind {
    let (g, s) = (Some(group as *const GUID), Some(setting as *const GUID));
    if unsafe { PowerIsSettingRangeDefined(g, s) } {
        let (mut min, mut max, mut step) = (0u32, 0u32, 1u32);
        unsafe {
            let _ = PowerReadValueMin(None, g, s, &mut min);
            let _ = PowerReadValueMax(None, g, s, &mut max);
            let _ = PowerReadValueIncrement(None, g, s, &mut step);
        }
        let units = read_text(|buf, size| unsafe { PowerReadValueUnitsSpecifier(None, g, s, buf, size).0 });
        return Kind::Range { min, max, step: step.max(1), units };
    }
    // A choice setting's value is the index of the possible setting (`powercfg /q`
    // «Possible Setting Index»), not its `PowerReadPossibleValue` — that is an internal code
    // (the power button's «Shut down» is index 3, value 6).
    let mut choices = Vec::new();
    for index in 0..64u32 {
        let mut size = 0u32;
        let exists = unsafe { PowerReadPossibleFriendlyName(None, g, s, index, None, &mut size) } == ERROR_SUCCESS;
        if !exists {
            break;
        }
        let name = read_text(|buf, size| unsafe { PowerReadPossibleFriendlyName(None, g, s, index, buf, size).0 });
        choices.push((index, if name.is_empty() { index.to_string() } else { name }));
    }
    Kind::Choices(choices)
}

/// Every setting of `scheme`, by subgroup (the «Додаткові параметри» tree); hidden ones too
/// (`Setting::hidden`), the page shows them on request.
pub fn settings(scheme: &GUID) -> Vec<Group> {
    let mut groups: Vec<GUID> = vec![NO_SUBGROUP];
    groups.extend(enumerate(Some(scheme), None, ACCESS_SUBGROUP).into_iter().filter(|g| *g != NO_SUBGROUP));
    let mut out = Vec::new();
    for group in groups {
        let mut list = Vec::new();
        for setting in enumerate(Some(scheme), Some(&group), ACCESS_INDIVIDUAL_SETTING) {
            let (g, s) = (Some(&group as *const GUID), Some(&setting as *const GUID));
            let (mut ac, mut dc) = (0u32, 0u32);
            unsafe {
                if PowerReadACValueIndex(None, Some(scheme), g, s, &mut ac) != ERROR_SUCCESS {
                    continue;
                }
                let _ = PowerReadDCValueIndex(None, Some(scheme), g, s, &mut dc);
            }
            let hidden = unsafe { PowerReadSettingAttributes(g, s) } & ATTRIBUTE_HIDE != 0;
            list.push(Setting {
                group,
                guid: setting,
                name: name_of(None, Some(&group), Some(&setting)),
                description: description_of(None, Some(&group), Some(&setting)),
                kind: kind_of(&group, &setting),
                ac,
                dc,
                hidden,
            });
        }
        if list.is_empty() {
            continue;
        }
        let name = if group == NO_SUBGROUP {
            loc::t("Загальні", "General").to_string()
        } else {
            name_of(None, Some(&group), None)
        };
        out.push(Group { guid: group, name, settings: list });
    }
    out
}

/// Everything the page shows, read off the UI thread.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub schemes: Vec<Scheme>,
    pub active: Option<GUID>,
    /// The scheme the settings are of (the active one unless another was picked to edit).
    pub editing: Option<GUID>,
    pub groups: Vec<Group>,
    pub caps: Caps,
    pub mode: Option<PowerMode>,
    pub shutdown: Shutdown,
}

pub fn snapshot(editing: Option<GUID>) -> Snapshot {
    let schemes = schemes();
    let active = active();
    let editing = editing.filter(|g| schemes.iter().any(|s| s.guid == *g)).or(active);
    Snapshot {
        groups: editing.map(|g| settings(&g)).unwrap_or_default(),
        schemes,
        active,
        editing,
        caps: caps(),
        mode: power_mode(),
        shutdown: read_shutdown(),
    }
}

// ---- writing ----

fn check(what: &str, got: WIN32_ERROR) -> Result<(), String> {
    if got == ERROR_SUCCESS {
        Ok(())
    } else {
        logutil::info(&format!("power: {what} → {got:?}"));
        Err(format!("{what}: {}", got.0))
    }
}

pub fn set_active(scheme: &GUID) -> Result<(), String> {
    check("activate", unsafe { PowerSetActiveScheme(None, Some(scheme)) })
}

/// One value of a scheme; `ac` / `dc` = which power source. An active scheme is re-applied
/// so the change holds at once (powrprof writes only the store).
pub fn write(scheme: &GUID, group: &GUID, setting: &GUID, value: u32, ac: bool, dc: bool) -> Result<(), String> {
    let (g, s) = (Some(group as *const GUID), Some(setting as *const GUID));
    if ac {
        check("write AC", unsafe { PowerWriteACValueIndex(None, scheme, g, s, value) })?;
    }
    if dc {
        check("write DC", WIN32_ERROR(unsafe { PowerWriteDCValueIndex(None, scheme, g, s, value) }))?;
    }
    if active() == Some(*scheme) {
        set_active(scheme)?;
    }
    logutil::info(&format!("power: {scheme:?} {setting:?} = {value} (ac={ac} dc={dc})"));
    Ok(())
}

fn wide_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect()
}

pub fn rename(scheme: &GUID, name: &str) -> Result<(), String> {
    check("rename", unsafe { PowerWriteFriendlyName(None, scheme, None, None, &wide_bytes(name)) })
}

/// A new scheme: a copy of `base` named `name`. Its GUID.
pub fn create(base: &GUID, name: &str) -> Result<GUID, String> {
    let mut ptr: *mut GUID = std::ptr::null_mut();
    check("duplicate", unsafe { PowerDuplicateScheme(None, base, &mut ptr) })?;
    if ptr.is_null() {
        return Err("duplicate: no GUID".into());
    }
    let guid = unsafe { *ptr };
    unsafe {
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(ptr.cast())));
    }
    rename(&guid, name)?;
    // The copy carries the base's description: a user's own scheme has none.
    let _ = unsafe { windows::Win32::System::Power::PowerWriteDescription(None, &guid, None, None, &wide_bytes("")) };
    logutil::info(&format!("power: created {guid:?} «{name}» from {base:?}"));
    Ok(guid)
}

/// Windows' own schemes cannot go (powrprof refuses them); the active one neither.
pub fn delete(scheme: &GUID) -> Result<(), String> {
    if active() == Some(*scheme) {
        return Err(loc::t("Активну схему не можна видалити.", "The active scheme cannot be deleted.").into());
    }
    check("delete", unsafe { PowerDeleteScheme(None, scheme) })
}

pub fn restore(scheme: &GUID) -> Result<(), String> {
    check("restore", unsafe { PowerRestoreIndividualDefaultPowerScheme(scheme) })?;
    if active() == Some(*scheme) {
        set_active(scheme)?;
    }
    Ok(())
}

/// All schemes back to Windows' own (user schemes go).
pub fn restore_all() -> Result<(), String> {
    check("restore all", unsafe { PowerRestoreDefaultPowerSchemes() })
}

/// The classic «Додаткові параметри живлення» dialog (a plain dialog, works in sole-shell).
pub fn open_classic_advanced() -> bool {
    crate::shell_ops::open_classic("powercfg.cpl", Some(",3"), false)
}

// ---- seconds ↔ the classic choices ----

/// The classic page's choices for display / sleep / hibernate times (seconds, 0 = never).
pub const TIMEOUTS: [u32; 16] = [
    60, 120, 180, 300, 600, 900, 1200, 1500, 1800, 2700, 3600, 7200, 10800, 14400, 18000, 0,
];

pub fn timeout_label(seconds: u32) -> String {
    if seconds == 0 {
        return loc::t("Ніколи", "Never").into();
    }
    let minutes = seconds / 60;
    if seconds % 3600 == 0 {
        let hours = seconds / 3600;
        return loc::owned(format!("{hours} год"), format!("{hours} h"));
    }
    if seconds % 60 == 0 {
        return loc::owned(format!("{minutes} хв"), format!("{minutes} min"));
    }
    loc::owned(format!("{seconds} с"), format!("{seconds} s"))
}

/// The choices for a value: the classic ones, plus the current one when it is not among them.
pub fn timeout_choices(current: u32) -> Vec<u32> {
    let mut list: Vec<u32> = TIMEOUTS.to_vec();
    if !list.contains(&current) {
        list.push(current);
        list.sort_by_key(|&s| if s == 0 { u32::MAX } else { s });
    }
    list
}

// ---- shutdown settings (HKLM) ----

const POWER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Power";
const FLYOUT_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\FlyoutMenuSettings";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shutdown {
    pub fast_startup: bool,
    pub show_sleep: bool,
    pub show_hibernate: bool,
    pub show_lock: bool,
}

impl Default for Shutdown {
    /// Windows' own when nothing is set.
    fn default() -> Self {
        Shutdown { fast_startup: true, show_sleep: true, show_hibernate: false, show_lock: true }
    }
}

fn read_dword(path: &str, name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    let path_w: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let name_w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut value = 0u32;
    let mut size = 4u32;
    let got = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR(path_w.as_ptr()),
            windows::core::PCWSTR(name_w.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (got == ERROR_SUCCESS).then_some(value)
}

pub fn read_shutdown() -> Shutdown {
    let d = Shutdown::default();
    let flag = |path: &str, name: &str, default: bool| read_dword(path, name).map_or(default, |v| v != 0);
    Shutdown {
        fast_startup: flag(POWER_KEY, "HiberbootEnabled", d.fast_startup),
        show_sleep: flag(FLYOUT_KEY, "ShowSleepOption", d.show_sleep),
        show_hibernate: flag(FLYOUT_KEY, "ShowHibernateOption", d.show_hibernate),
        show_lock: flag(FLYOUT_KEY, "ShowLockOption", d.show_lock),
    }
}

/// A change of the shutdown settings, as the elevated helper takes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminOp {
    Hibernation(bool),
    FastStartup(bool),
    ShowSleep(bool),
    ShowHibernate(bool),
    ShowLock(bool),
}

impl AdminOp {
    pub fn token(self) -> String {
        let (name, on) = match self {
            AdminOp::Hibernation(on) => ("hibernation", on),
            AdminOp::FastStartup(on) => ("fast-startup", on),
            AdminOp::ShowSleep(on) => ("show-sleep", on),
            AdminOp::ShowHibernate(on) => ("show-hibernate", on),
            AdminOp::ShowLock(on) => ("show-lock", on),
        };
        format!("{name}={}", if on { "on" } else { "off" })
    }

    pub fn parse(token: &str) -> Option<AdminOp> {
        let (name, value) = token.split_once('=')?;
        let on = match value {
            "on" => true,
            "off" => false,
            _ => return None,
        };
        Some(match name {
            "hibernation" => AdminOp::Hibernation(on),
            "fast-startup" => AdminOp::FastStartup(on),
            "show-sleep" => AdminOp::ShowSleep(on),
            "show-hibernate" => AdminOp::ShowHibernate(on),
            "show-lock" => AdminOp::ShowLock(on),
            _ => return None,
        })
    }
}

fn write_dword(path: &str, name: &str, value: u32) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        RegCreateKeyExW, RegSetValueExW, RegCloseKey, HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE,
        REG_DWORD, REG_OPTION_NON_VOLATILE,
    };
    let path_w: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let name_w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let mut key = HKEY::default();
    unsafe {
        check(
            "open HKLM",
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                windows::core::PCWSTR(path_w.as_ptr()),
                None,
                windows::core::PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            ),
        )?;
        let got = RegSetValueExW(key, windows::core::PCWSTR(name_w.as_ptr()), None, REG_DWORD, Some(&value.to_le_bytes()));
        let _ = RegCloseKey(key);
        check("write HKLM", got)
    }
}

/// Apply one op in this process (needs an elevated one).
fn apply_here(op: AdminOp) -> Result<(), String> {
    match op {
        AdminOp::Hibernation(on) => {
            let status = std::process::Command::new("powercfg.exe")
                .args(["/hibernate", if on { "on" } else { "off" }])
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() { Ok(()) } else { Err(format!("powercfg /hibernate: {status}")) }
        }
        AdminOp::FastStartup(on) => write_dword(POWER_KEY, "HiberbootEnabled", on as u32),
        AdminOp::ShowSleep(on) => write_dword(FLYOUT_KEY, "ShowSleepOption", on as u32),
        AdminOp::ShowHibernate(on) => write_dword(FLYOUT_KEY, "ShowHibernateOption", on as u32),
        AdminOp::ShowLock(on) => write_dword(FLYOUT_KEY, "ShowLockOption", on as u32),
    }
}

/// `liteshell.exe --power-admin <op>…` (elevated): apply and exit. 0 = all applied.
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    let mut code = 0;
    for token in tokens {
        match AdminOp::parse(token) {
            Some(op) => {
                let got = apply_here(op);
                logutil::info(&format!("power helper: {token} → {got:?}"));
                if got.is_err() {
                    code = 1;
                }
            }
            None => {
                logutil::error(&format!("power helper: bad op {token}"));
                code = 2;
            }
        }
    }
    code
}

/// Apply an op: here when LiteShell already runs elevated, else a UAC run of the helper.
/// Blocking (the UAC prompt) — off the UI thread.
pub fn apply_admin(op: AdminOp) -> Result<(), String> {
    if apply_here(op).is_ok() && op_holds(op) {
        return Ok(());
    }
    run_elevated(&format!("--power-admin {}", op.token()))?;
    if op_holds(op) { Ok(()) } else { Err(loc::t("Зміну не застосовано.", "The change did not apply.").into()) }
}

fn op_holds(op: AdminOp) -> bool {
    let s = read_shutdown();
    match op {
        AdminOp::Hibernation(on) => caps().hiberfile == on,
        AdminOp::FastStartup(on) => s.fast_startup == on,
        AdminOp::ShowSleep(on) => s.show_sleep == on,
        AdminOp::ShowHibernate(on) => s.show_hibernate == on,
        AdminOp::ShowLock(on) => s.show_lock == on,
    }
}

pub(crate) fn run_elevated(params: &str) -> Result<(), String> {
    run_elevated_wait(params, 120_000)
}

/// `run_elevated`, waiting up to `timeout_ms` for the helper (an update install takes long).
pub(crate) fn run_elevated_wait(params: &str, timeout_ms: u32) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(Some(0)).collect();
    let params_w: Vec<u16> = params.encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: windows::core::PCWSTR(verb.as_ptr()),
            lpFile: windows::core::PCWSTR(file.as_ptr()),
            lpParameters: windows::core::PCWSTR(params_w.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if let Err(err) = ShellExecuteExW(&mut info) {
            return Err(if GetLastError() == ERROR_CANCELLED {
                loc::t("Скасовано.", "Cancelled.").into()
            } else {
                format!("runas: {err}")
            });
        }
        if info.hProcess.is_invalid() {
            return Err("runas: no process".into());
        }
        let waited = WaitForSingleObject(info.hProcess, timeout_ms);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        if waited != WAIT_OBJECT_0 {
            return Err("helper did not finish".into());
        }
        if code != 0 {
            return Err(format!("helper exit {code}"));
        }
    }
    Ok(())
}

// ---- LiteShell's power menus ----

/// Shut down as Windows' own menu does: with fast startup on, a hybrid shutdown.
pub fn shutdown() {
    let hybrid = read_shutdown().fast_startup && caps().hiberfile;
    let args = if hybrid { "/s /hybrid /t 0" } else { "/s /t 0" };
    logutil::info(&format!("power: shutdown {args}"));
    crate::taskbar::open_cmd("shutdown.exe", args);
}

pub fn sleep() {
    unsafe {
        let _ = windows::Win32::System::Power::SetSuspendState(false, false, false);
    }
}

pub fn hibernate() {
    unsafe {
        let _ = windows::Win32::System::Power::SetSuspendState(true, false, false);
    }
}

/// Which of Sleep / Hibernate / Lock the power menus show (the shutdown settings + what the
/// machine can do).
pub fn menu_items() -> (bool, bool, bool) {
    let s = read_shutdown();
    let c = caps();
    (s.show_sleep && c.sleep, s.show_hibernate && c.hibernate && c.hiberfile, s.show_lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_ops_round_trip() {
        for op in [
            AdminOp::Hibernation(true),
            AdminOp::FastStartup(false),
            AdminOp::ShowSleep(true),
            AdminOp::ShowHibernate(false),
            AdminOp::ShowLock(true),
        ] {
            assert_eq!(AdminOp::parse(&op.token()), Some(op));
        }
        assert_eq!(AdminOp::parse("fast-startup=maybe"), None);
        assert_eq!(AdminOp::parse("nope=on"), None);
    }

    #[test]
    fn timeouts_keep_a_custom_value_in_order() {
        let list = timeout_choices(240);
        assert!(list.contains(&240));
        assert_eq!(list.last(), Some(&0));
        let pos = list.iter().position(|&s| s == 240).unwrap();
        assert_eq!(list[pos - 1], 180);
        assert_eq!(timeout_choices(900).len(), TIMEOUTS.len());
    }

    #[test]
    fn timeout_labels() {
        assert!(timeout_label(0).len() > 1);
        assert!(timeout_label(7200).contains('2'));
        assert!(timeout_label(300).contains('5'));
    }

    /// Live: create a copy of the active scheme, write / rename / restore / delete it only —
    /// the user's own schemes stay as they are.
    #[test]
    #[ignore]
    fn live_write_on_a_copy() {
        let base = active().expect("active");
        let copy = create(&base, "LiteShell test plan").expect("create");
        assert!(schemes().iter().any(|s| s.guid == copy && s.name == "LiteShell test plan"));
        write(&copy, &SUB_VIDEO, &VIDEO_IDLE, 1234, true, false).expect("write");
        let read = settings(&copy);
        let video = read.iter().flat_map(|g| g.settings.iter()).find(|s| s.guid == VIDEO_IDLE).unwrap();
        assert_eq!(video.ac, 1234);
        write(&copy, &SUB_BUTTONS, &POWER_BUTTON, 0, true, true).expect("write choice");
        rename(&copy, "LiteShell test plan 2").expect("rename");
        assert!(schemes().iter().any(|s| s.guid == copy && s.name == "LiteShell test plan 2"));
        assert_eq!(active(), Some(base), "active scheme untouched");
        delete(&copy).expect("delete");
        assert!(!schemes().iter().any(|s| s.guid == copy));
    }

    /// Live read of this machine's schemes and settings.
    #[test]
    #[ignore]
    fn live_snapshot() {
        let snap = snapshot(None);
        println!("caps {:?} mode {:?} shutdown {:?}", snap.caps, snap.mode, snap.shutdown);
        for s in &snap.schemes {
            println!("scheme {:?} {} active={}", s.guid, s.name, snap.active == Some(s.guid));
        }
        let mut n = 0;
        for g in &snap.groups {
            let ga = unsafe { PowerReadSettingAttributes(Some(&g.guid), None) };
            println!("== {} ({}) group-attr={ga}", g.name, g.settings.len());
            for s in &g.settings {
                let a = unsafe { PowerReadSettingAttributes(Some(&g.guid), Some(&s.guid)) };
                println!("   attr={a} {}", s.name);
            }
            for s in &g.settings {
                n += 1;
                println!("   {} hidden={} ac={} dc={} {:?}", s.name, s.hidden, s.ac, s.dc, s.kind);
            }
        }
        assert!(!snap.schemes.is_empty());
        assert!(n > 10);
    }
}
