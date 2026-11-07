//! LiteShell's «Годинник і регіон» (`timedate.cpl` / `intl.cpl` / Settings' «Time &
//! language»): the time zone (set without rights — `SeTimeZonePrivilege`), time sync and the
//! date and time (with UAC, `liteshell.exe --clock-admin`), the regional format, date / time
//! formats and first day of week (`HKCU\Control Panel\International`, per user), the location (`SetUserGeoID`),
//! the display / input languages (`Get/Set-WinUserLanguageList`, per user) and the language
//! for non-Unicode programs (UAC, applies after a restart).

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, TRUE};
use windows::Win32::Globalization::{
    EnumSystemGeoID, EnumSystemLocalesEx, GetGeoInfoW, GetLocaleInfoEx, GetUserDefaultLocaleName, GetUserGeoID,
    SetUserGeoID, GEOCLASS_NATION, GEO_FRIENDLYNAME, LOCALE_IFIRSTDAYOFWEEK, LOCALE_SLOCALIZEDDISPLAYNAME, LOCALE_SLONGDATE,
    LOCALE_SSHORTDATE, LOCALE_SSHORTTIME, LOCALE_STIMEFORMAT, LOCALE_WINDOWS,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};
use windows::Win32::System::Time::{EnumDynamicTimeZoneInformation, GetDynamicTimeZoneInformation, SetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION};

use crate::{loc, logutil};

// ---- opening the page ----

type Opener = Box<dyn Fn() + Send + Sync>;
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

pub fn open() -> bool {
    match OPENER.get() {
        Some(open) => {
            open();
            true
        }
        None => false,
    }
}

// ---- helpers ----

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn reg_sz(root: HKEY, key: &str, name: &str) -> String {
    let (k, n) = (wide(key), wide(name));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let got = unsafe { RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) };
    if got == ERROR_SUCCESS { from_wide(&buf) } else { String::new() }
}

fn reg_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (k, n) = (wide(key), wide(name));
    let mut data = 0u32;
    let mut size = 4u32;
    let got = unsafe { RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_DWORD, None, Some((&mut data as *mut u32).cast()), Some(&mut size)) };
    (got == ERROR_SUCCESS).then_some(data)
}

fn indirect(text: &str) -> String {
    if !text.starts_with('@') {
        return text.to_string();
    }
    let w = wide(text);
    let mut buf = [0u16; 512];
    match unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(PCWSTR(w.as_ptr()), &mut buf, None) } {
        Ok(()) => from_wide(&buf),
        Err(_) => String::new(),
    }
}

/// `locale` empty = the user's own (`LOCALE_NAME_USER_DEFAULT`, a null pointer — an empty
/// string would be the invariant locale: US formats, Sunday first).
fn locale_info(locale: &str, kind: u32) -> String {
    let w = wide(locale);
    let name = if locale.is_empty() { PCWSTR::null() } else { PCWSTR(w.as_ptr()) };
    let mut buf = [0u16; 256];
    let n = unsafe { GetLocaleInfoEx(name, kind, Some(&mut buf)) };
    if n > 0 { from_wide(&buf) } else { String::new() }
}

fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}")])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string())
    }
}

// ---- time zones ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimeZone {
    pub key: String,
    /// «(UTC+02:00) Гельсінкі, Київ, …» in the UI language.
    pub display: String,
    pub bias_minutes: i32,
}

const TZ_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Time Zones";

fn tz_display(key: &str) -> String {
    let path = format!(r"{TZ_KEY}\{key}");
    let mui = indirect(&reg_sz(HKEY_LOCAL_MACHINE, &path, "MUI_Display"));
    if mui.is_empty() { reg_sz(HKEY_LOCAL_MACHINE, &path, "Display") } else { mui }
}

pub fn time_zones() -> Vec<TimeZone> {
    let mut out = Vec::new();
    for i in 0..1000 {
        let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
        if unsafe { EnumDynamicTimeZoneInformation(i, &mut tz) } != 0 {
            break;
        }
        let key = from_wide(&tz.TimeZoneKeyName);
        out.push(TimeZone { display: tz_display(&key), bias_minutes: -tz.Bias, key });
    }
    out.sort_by(|a, b| a.bias_minutes.cmp(&b.bias_minutes).then(a.display.cmp(&b.display)));
    out
}

pub fn current_time_zone() -> String {
    let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
    unsafe { GetDynamicTimeZoneInformation(&mut tz) };
    from_wide(&tz.TimeZoneKeyName)
}

/// Enable a privilege the token holds but has off (`SeTimeZonePrivilege`: every user has it).
fn enable_privilege(name: PCWSTR) -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut luid = LUID::default();
        let ok = LookupPrivilegeValueW(PCWSTR::null(), name, &mut luid).is_ok() && {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None).is_ok()
        };
        let _ = CloseHandle(token);
        ok
    }
}

/// Set the time zone (no administrator).
pub fn set_time_zone(key: &str) -> Result<(), String> {
    let mut chosen = None;
    for i in 0..1000 {
        let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
        if unsafe { EnumDynamicTimeZoneInformation(i, &mut tz) } != 0 {
            break;
        }
        if from_wide(&tz.TimeZoneKeyName) == key {
            chosen = Some(tz);
            break;
        }
    }
    let tz = chosen.ok_or_else(|| loc::t("часовий пояс не знайдено", "time zone not found").to_string())?;
    enable_privilege(windows::Win32::Security::SE_TIME_ZONE_NAME);
    unsafe { SetDynamicTimeZoneInformation(&tz) }.map_err(|e| e.to_string())?;
    logutil::info(&format!("clock: time zone → {key}"));
    Ok(())
}

// ---- region ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Locale {
    pub name: String,
    pub display: String,
}

unsafe extern "system" fn on_locale(name: PCWSTR, _flags: u32, lparam: LPARAM) -> BOOL {
    let out = unsafe { &mut *(lparam.0 as *mut Vec<String>) };
    if let Ok(n) = unsafe { name.to_string() } {
        // Neutral («uk») and the invariant («») are not formats.
        if n.contains('-') {
            out.push(n);
        }
    }
    TRUE
}

pub fn locales() -> Vec<Locale> {
    let mut names: Vec<String> = Vec::new();
    unsafe {
        let _ = EnumSystemLocalesEx(Some(on_locale), LOCALE_WINDOWS, LPARAM(&mut names as *mut _ as isize), None);
    }
    let mut out: Vec<Locale> = names.into_iter().map(|n| Locale { display: locale_info(&n, LOCALE_SLOCALIZEDDISPLAYNAME), name: n }).collect();
    out.sort_by_key(|l| l.display.to_lowercase());
    out
}

pub fn user_locale() -> String {
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if n > 0 { from_wide(&buf) } else { String::new() }
}

/// The regional format (culture) for this user — `Set-Culture`.
pub fn set_user_locale(name: &str) -> Result<(), String> {
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("bad locale".into());
    }
    // What `Set-Culture` does (its `NlsUpdateLocale` with SELECT | CLEAR_USER_DATA), without
    // the PowerShell and its synchronous cloud sync of the language data: that took a minute.
    #[link(name = "kernelbase", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NlsUpdateLocale(name: PCWSTR, flags: i32) -> i32;
    }
    const NLS_LOCALE_SELECT: i32 = 1;
    const NLS_LOCALE_CLEAR_USER_DATA: i32 = 2;
    let w = wide(name);
    let rc = unsafe { NlsUpdateLocale(PCWSTR(w.as_ptr()), NLS_LOCALE_SELECT | NLS_LOCALE_CLEAR_USER_DATA) };
    if rc != 0 {
        return Err(format!("NlsUpdateLocale: {rc}"));
    }
    broadcast_intl();
    logutil::info(&format!("clock: regional format → {name}"));
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    ShortDate,
    LongDate,
    ShortTime,
    LongTime,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::ShortDate, Format::LongDate, Format::ShortTime, Format::LongTime];

    /// Its value under `HKCU\Control Panel\International` (what `intl.cpl` writes).
    fn value_name(self) -> &'static str {
        match self {
            Format::ShortDate => "sShortDate",
            Format::LongDate => "sLongDate",
            Format::ShortTime => "sShortTime",
            Format::LongTime => "sTimeFormat",
        }
    }

    fn lctype(self) -> u32 {
        match self {
            Format::ShortDate => LOCALE_SSHORTDATE,
            Format::LongDate => LOCALE_SLONGDATE,
            Format::ShortTime => LOCALE_SSHORTTIME,
            Format::LongTime => LOCALE_STIMEFORMAT,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::ShortDate => loc::t("Коротка дата", "Short date"),
            Format::LongDate => loc::t("Довга дата", "Long date"),
            Format::ShortTime => loc::t("Короткий час", "Short time"),
            Format::LongTime => loc::t("Довгий час", "Long time"),
        }
    }

    /// The choices Settings offers (the culture's own one is added in front).
    pub fn presets(self) -> &'static [&'static str] {
        match self {
            Format::ShortDate => &["dd.MM.yyyy", "d.M.yyyy", "dd.MM.yy", "yyyy-MM-dd", "dd/MM/yyyy", "MM/dd/yyyy", "d MMM yyyy"],
            Format::LongDate => &["d MMMM yyyy 'р.'", "dddd, d MMMM yyyy 'р.'", "d MMMM yyyy", "dddd, d MMMM yyyy", "MMMM d, yyyy"],
            Format::ShortTime => &["HH:mm", "H:mm", "hh:mm tt", "h:mm tt"],
            Format::LongTime => &["HH:mm:ss", "H:mm:ss", "hh:mm:ss tt", "h:mm:ss tt"],
        }
    }
}


/// The user's pattern: their override in the registry (fresh — NLS caches per process and
/// would show the old one right after a change), else the locale's.
pub fn format_of(f: Format) -> String {
    let own = reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNATIONAL, f.value_name());
    if own.trim().is_empty() { locale_info("", f.lctype()).trim().to_string() } else { own.trim().to_string() }
}

const INTERNATIONAL: &str = r"Control Panel\International";

/// A user override in `HKCU\Control Panel\International` — what `intl.cpl` writes and NLS
/// reads; the system watches the key, so new processes see the change at once.
/// Note for tests: a process started from a packaged (MSIX) app sees a virtualized HKCU —
/// its writes never reach the real key. Check from outside the package (e.g. via WMI).
fn write_international(name: &str, value: &str) -> Result<(), String> {
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ};
    let (k, n) = (wide(INTERNATIONAL), wide(name));
    let data: Vec<u8> = wide(value).iter().flat_map(|u| u.to_le_bytes()).collect();
    let mut key = HKEY::default();
    unsafe {
        let got = RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), None, KEY_SET_VALUE, &mut key);
        if got != ERROR_SUCCESS {
            return Err(format!("{INTERNATIONAL}: {got:?}"));
        }
        let got = RegSetValueExW(key, PCWSTR(n.as_ptr()), None, REG_SZ, Some(&data));
        let _ = RegCloseKey(key);
        if got != ERROR_SUCCESS {
            return Err(format!("{name}: {got:?}"));
        }
    }
    Ok(())
}

/// Per user; every program (the shell's clock too) re-reads it on `WM_SETTINGCHANGE` «intl».
pub fn set_format(f: Format, pattern: &str) -> Result<(), String> {
    if pattern.trim().is_empty() || pattern.len() > 80 {
        return Err("bad format".into());
    }
    write_international(f.value_name(), pattern)?;
    // No SetLocaleInfoW: from a process with a stale NLS cache it writes the OLD overrides back.
    broadcast_intl();
    Ok(())
}

/// 0 = Monday … 6 = Sunday.
pub fn first_day() -> u32 {
    let own = reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNATIONAL, "iFirstDayOfWeek");
    own.trim().parse().ok().unwrap_or_else(|| locale_info("", LOCALE_IFIRSTDAYOFWEEK).trim().parse().unwrap_or(0))
}

pub fn set_first_day(day: u32) -> Result<(), String> {
    let value = day.min(6).to_string();
    write_international("iFirstDayOfWeek", &value)?;
    broadcast_intl();
    Ok(())
}

fn broadcast_intl() {
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
    let intl = wide("intl");
    unsafe {
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, windows::Win32::Foundation::WPARAM(0), LPARAM(intl.as_ptr() as isize), SMTO_ABORTIFHUNG, 1000, None);
    }
}

// ---- location ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nation {
    pub id: i32,
    pub name: String,
}

static GEO: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

unsafe extern "system" fn on_geo(id: i32) -> BOOL {
    if let Ok(mut v) = GEO.lock() {
        v.push(id);
    }
    TRUE
}

fn geo_name(id: i32) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetGeoInfoW(id, GEO_FRIENDLYNAME, Some(&mut buf), 0) };
    if n > 0 { from_wide(&buf) } else { String::new() }
}

pub fn nations() -> Vec<Nation> {
    if let Ok(mut v) = GEO.lock() {
        v.clear();
    }
    unsafe {
        let _ = EnumSystemGeoID(GEOCLASS_NATION.0 as u32, 0, Some(on_geo));
    }
    let ids = GEO.lock().map(|v| v.clone()).unwrap_or_default();
    let mut out: Vec<Nation> = ids.into_iter().map(|id| Nation { id, name: geo_name(id) }).filter(|n| !n.name.is_empty()).collect();
    out.sort_by_key(|n| n.name.to_lowercase());
    out
}

pub fn user_geo() -> i32 {
    unsafe { GetUserGeoID(GEOCLASS_NATION) }
}

pub fn set_user_geo(id: i32) -> Result<(), String> {
    unsafe { SetUserGeoID(id) }.map_err(|e| e.to_string())
}

// ---- languages ----

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Language {
    pub tag: String,
    pub name: String,
    /// Its keyboard layouts / input methods (`InputMethodTips`, «0422:00000422»).
    pub inputs: Vec<String>,
}

/// The user's languages, in order (the first is the display language when its pack is
/// installed).
pub fn languages() -> Result<Vec<Language>, String> {
    let text = powershell("foreach ($x in (Get-WinUserLanguageList)) { '{0}|{1}|{2}' -f $x.LanguageTag, $x.LocalizedName, ($x.InputMethodTips -join ',') }")?;
    Ok(text
        .lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '|');
            let tag = parts.next()?.trim().to_string();
            let name = parts.next().unwrap_or("").trim().to_string();
            let inputs = parts.next().unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            (!tag.is_empty()).then_some(Language { tag, name, inputs })
        })
        .collect())
}

/// A BCP-47 tag PowerShell may take (`uk-UA`, `en-US`, `de`).
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.len() <= 20 && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !tag.starts_with('-')
}

pub fn add_language(tag: &str) -> Result<(), String> {
    if !valid_tag(tag) {
        return Err(loc::t("неправильний код мови (напр. de-DE)", "invalid language code (e.g. de-DE)").into());
    }
    let want = tag.to_ascii_lowercase();
    set_language_list(&format!("$l = Get-WinUserLanguageList; $l.Add('{tag}'); Set-WinUserLanguageList $l -Force"), move |tags| {
        tags.iter().any(|t| t.to_ascii_lowercase() == want || t.to_ascii_lowercase().starts_with(&format!("{want}-")))
    })
}

/// The user's language tags as Windows keeps them (`International\User Profile\Languages`).
fn profile_languages() -> Vec<String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_MULTI_SZ};
    let (k, n) = (wide(r"Control Panel\International\User Profile"), wide("Languages"));
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    let got = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_MULTI_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) };
    if got != ERROR_SUCCESS {
        return Vec::new();
    }
    buf.truncate(size as usize / 2);
    String::from_utf16_lossy(&buf).split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// `Set-WinUserLanguageList` writes the list at once, then syncs the language data to the
/// cloud — synchronously, about a minute. Done here when the list is as wanted; PowerShell
/// finishes the sync on its own.
fn set_language_list(script: &str, done: impl Fn(&[String]) -> bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let mut child = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}")])
        .creation_flags(0x0800_0000)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    loop {
        if done(&profile_languages()) {
            logutil::info(&format!("clock: languages {:?} after {} ms (cloud sync left to PowerShell)", profile_languages(), started.elapsed().as_millis()));
            // Reaped by a thread of its own when the sync ends.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            let mut text = String::new();
            if let Some(mut err) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut err, &mut text);
            }
            return if status.success() && done(&profile_languages()) {
                Ok(())
            } else {
                Err(text.lines().find(|l| !l.trim().is_empty()).unwrap_or("Set-WinUserLanguageList").trim().to_string())
            };
        }
        if started.elapsed() > std::time::Duration::from_secs(120) {
            return Err("timeout".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

pub fn remove_language(tag: &str) -> Result<(), String> {
    if !valid_tag(tag) {
        return Err("bad tag".into());
    }
    let gone = tag.to_ascii_lowercase();
    set_language_list(
        &format!(
            "$l = Get-WinUserLanguageList; if ($l.Count -le 1) {{ throw 'last language' }}; $x = $l | Where-Object LanguageTag -eq '{tag}'; if ($x) {{ [void]$l.Remove($x) }}; Set-WinUserLanguageList $l -Force"
        ),
        move |tags| !tags.is_empty() && !tags.iter().any(|t| t.to_ascii_lowercase() == gone),
    )
}

/// Move a language to the top (display language / default input).
pub fn make_first(tag: &str) -> Result<(), String> {
    if !valid_tag(tag) {
        return Err("bad tag".into());
    }
    let first = tag.to_ascii_lowercase();
    set_language_list(
        &format!(
            "$l = Get-WinUserLanguageList; $x = $l | Where-Object LanguageTag -eq '{tag}'; if ($x) {{ [void]$l.Remove($x); $l.Insert(0, $x) }}; Set-WinUserLanguageList $l -Force"
        ),
        move |tags| tags.first().is_some_and(|t| t.to_ascii_lowercase() == first),
    )
}

pub fn system_locale() -> String {
    powershell("(Get-WinSystemLocale).Name").unwrap_or_default()
}

// ---- time sync / date (administrator) ----

const W32TIME: &str = r"SYSTEM\CurrentControlSet\Services\W32Time\Parameters";

/// Windows syncs the clock from the internet (`Type` NTP / AllSync).
pub fn auto_time() -> bool {
    !reg_sz(HKEY_LOCAL_MACHINE, W32TIME, "Type").eq_ignore_ascii_case("NoSync")
}

pub fn ntp_server() -> String {
    reg_sz(HKEY_LOCAL_MACHINE, W32TIME, "NtpServer").split(',').next().unwrap_or("").to_string()
}

/// The time zone follows the location (`tzautoupdate` service on).
pub fn auto_time_zone() -> bool {
    reg_dword(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services\tzautoupdate", "Start") == Some(3)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClockOp {
    SyncNow,
    AutoTime(bool),
    AutoTimeZone(bool),
    /// Local date and time, `YYYY-MM-DDTHH:MM`.
    SetTime(String),
    /// Language for non-Unicode programs.
    SystemLocale(String),
}

impl ClockOp {
    pub fn token(&self) -> String {
        match self {
            ClockOp::SyncNow => "sync".into(),
            ClockOp::AutoTime(on) => format!("auto-time={}", if *on { "on" } else { "off" }),
            ClockOp::AutoTimeZone(on) => format!("auto-tz={}", if *on { "on" } else { "off" }),
            ClockOp::SetTime(t) => format!("set-time={t}"),
            ClockOp::SystemLocale(l) => format!("system-locale={l}"),
        }
    }

    pub fn parse(token: &str) -> Option<ClockOp> {
        if token == "sync" {
            return Some(ClockOp::SyncNow);
        }
        let (name, value) = token.split_once('=')?;
        let on = || match value {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        };
        Some(match name {
            "auto-time" => ClockOp::AutoTime(on()?),
            "auto-tz" => ClockOp::AutoTimeZone(on()?),
            "set-time" => {
                parse_local_time(value)?;
                ClockOp::SetTime(value.to_string())
            }
            "system-locale" if valid_tag(value) => ClockOp::SystemLocale(value.to_string()),
            _ => return None,
        })
    }
}

/// `2026-11-06T14:30` (or with a space) → (y, m, d, h, min).
pub fn parse_local_time(text: &str) -> Option<(u16, u16, u16, u16, u16)> {
    let text = text.trim().replace(' ', "T");
    let (date, time) = text.split_once('T')?;
    let d: Vec<u16> = date.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let t: Vec<u16> = time.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let ([y, m, day], [h, min]) = (d.as_slice(), t.as_slice()) else { return None };
    ((2000..=2100).contains(y) && (1..=12).contains(m) && (1..=31).contains(day) && *h < 24 && *min < 60).then_some((*y, *m, *day, *h, *min))
}

fn run(exe: &str, args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(exe).args(args).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&out.stdout);
        Err(format!("{exe}: {}", text.lines().last().unwrap_or("").trim()))
    }
}

fn apply_here(op: &ClockOp) -> Result<(), String> {
    match op {
        ClockOp::SyncNow => {
            let _ = run("sc.exe", &["start", "w32time"]);
            std::thread::sleep(std::time::Duration::from_millis(800));
            run("w32tm.exe", &["/resync", "/force"])
        }
        ClockOp::AutoTime(on) => {
            if *on {
                let _ = run("sc.exe", &["config", "w32time", "start=", "demand"]);
                let _ = run("sc.exe", &["start", "w32time"]);
                run("w32tm.exe", &["/config", "/syncfromflags:manual", "/manualpeerlist:time.windows.com,0x9", "/update"])
            } else {
                run("w32tm.exe", &["/config", "/syncfromflags:NO", "/update"])
            }
        }
        ClockOp::AutoTimeZone(on) => run("sc.exe", &["config", "tzautoupdate", "start=", if *on { "demand" } else { "disabled" }]),
        ClockOp::SetTime(text) => {
            let (y, m, d, h, min) = parse_local_time(text).ok_or("bad time")?;
            let st = windows::Win32::Foundation::SYSTEMTIME { wYear: y, wMonth: m, wDay: d, wHour: h, wMinute: min, ..Default::default() };
            unsafe { windows::Win32::System::SystemInformation::SetLocalTime(&st) }.map_err(|e| e.to_string())
        }
        ClockOp::SystemLocale(tag) => powershell(&format!("Set-WinSystemLocale '{tag}'")).map(|_| ()),
    }
}

/// `liteshell.exe --clock-admin <op>…` (elevated). 0 = all applied.
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    let mut code = 0;
    for t in tokens {
        match ClockOp::parse(t) {
            Some(op) => {
                let got = apply_here(&op);
                logutil::info(&format!("clock helper: {op:?} → {got:?}"));
                if got.is_err() {
                    code = 1;
                }
            }
            None => code = 2,
        }
    }
    code
}

pub fn apply_admin(op: &ClockOp) -> Result<(), String> {
    crate::power_page::run_elevated(&format!("--clock-admin {}", op.token()))
}

/// Windows' own dialog (`timedate.cpl` / `intl.cpl`) — straight through `rundll32`: the
/// shell's `open_classic` brings these applets to this very page.
pub fn open_classic(applet: &str) {
    let rundll = crate::taskbar::expand_env_path(r"%SystemRoot%\System32\rundll32.exe");
    crate::taskbar::open_cmd(&rundll, &format!("shell32.dll,Control_RunDLL {applet}"));
}

// ---- the page ----

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub zones: Vec<TimeZone>,
    pub zone: String,
    pub auto_time: bool,
    pub auto_zone: bool,
    pub ntp: String,
    pub locales: Vec<Locale>,
    pub locale: String,
    pub formats: Vec<(Format, String)>,
    pub first_day: u32,
    pub nations: Vec<Nation>,
    pub geo: i32,
    pub languages: Vec<Language>,
    pub system_locale: String,
    pub error: Option<String>,
}

/// Everything (blocking: PowerShell for the languages — off the UI thread).
pub fn snapshot() -> Snapshot {
    let languages = languages();
    let snap = Snapshot {
        zones: time_zones(),
        zone: current_time_zone(),
        auto_time: auto_time(),
        auto_zone: auto_time_zone(),
        ntp: ntp_server(),
        locales: locales(),
        locale: user_locale(),
        formats: Format::ALL.iter().map(|f| (*f, format_of(*f))).collect(),
        first_day: first_day(),
        nations: nations(),
        geo: user_geo(),
        error: languages.as_ref().err().cloned(),
        languages: languages.unwrap_or_default(),
        system_locale: system_locale(),
    };
    logutil::info(&format!("clock: zone={} locale={} {} languages", snap.zone, snap.locale, snap.languages.len()));
    snap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_and_time() {
        for op in [
            ClockOp::SyncNow,
            ClockOp::AutoTime(true),
            ClockOp::AutoTimeZone(false),
            ClockOp::SetTime("2026-11-06T14:30".into()),
            ClockOp::SystemLocale("uk-UA".into()),
        ] {
            assert_eq!(ClockOp::parse(&op.token()), Some(op));
        }
        assert_eq!(parse_local_time("2026-11-06 14:30"), Some((2026, 11, 6, 14, 30)));
        assert_eq!(parse_local_time("2026-13-06 14:30"), None);
        assert_eq!(ClockOp::parse("set-time=yesterday"), None);
        assert_eq!(ClockOp::parse("system-locale=uk'; calc"), None);
        assert!(valid_tag("de-DE") && !valid_tag("de DE") && !valid_tag("x'y"));
    }

    #[test]
    #[ignore = "reads this machine"]
    fn live_snapshot() {
        let s = snapshot();
        println!("zone={} ({} zones) auto={} autotz={} ntp={}", s.zone, s.zones.len(), s.auto_time, s.auto_zone, s.ntp);
        println!("locale={} ({} locales) formats={:?} first={}", s.locale, s.locales.len(), s.formats, s.first_day);
        println!("geo={} ({} nations) system={} langs={:?} err={:?}", s.geo, s.nations.len(), s.system_locale, s.languages, s.error);
        println!("zone display: {:?}", s.zones.iter().find(|z| z.key == s.zone).map(|z| &z.display));
    }
}

/// Now (or `pattern` applied to now) as Windows formats it for this user: a date pattern
/// (`dd.MM.yyyy`) or, with `time`, a time one (`HH:mm`). Empty `pattern` = the user's own.
pub fn sample(pattern: &str, time: bool) -> String {
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, ENUM_DATE_FORMATS_FLAGS, TIME_FORMAT_FLAGS};
    let p = wide(pattern);
    let fmt = if pattern.is_empty() { PCWSTR::null() } else { PCWSTR(p.as_ptr()) };
    let mut buf = [0u16; 256];
    let n = unsafe {
        if time {
            GetTimeFormatEx(PCWSTR::null(), TIME_FORMAT_FLAGS(0), None, fmt, Some(&mut buf))
        } else {
            GetDateFormatEx(PCWSTR::null(), ENUM_DATE_FORMATS_FLAGS(0), None, fmt, Some(&mut buf), PCWSTR::null())
        }
    };
    if n > 0 { from_wide(&buf) } else { String::new() }
}

/// The weekday names for «first day of week» (0 = Monday), in the UI language.
pub fn weekday_name(day: u32) -> &'static str {
    const UK: [&str; 7] = ["понеділок", "вівторок", "середа", "четвер", "п'ятниця", "субота", "неділя"];
    const EN: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    let i = (day as usize).min(6);
    loc::t(UK[i], EN[i])
}

/// Runs against the real HKCU only from an unpackaged process (see `write_international`).
#[cfg(test)]
mod live_write {
    use super::*;

    #[test]
    #[ignore = "changes this user's date format and first day for a moment, then puts them back"]
    fn format_and_first_day_round_trip() {
        let (date0, day0) = (format_of(Format::ShortDate), first_day());
        println!("before: {date0} / {day0}");
        set_format(Format::ShortDate, "d.M.yyyy").unwrap();
        set_first_day(if day0 == 0 { 1 } else { 0 }).unwrap();
        let reg = reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, INTERNATIONAL, "sShortDate");
        println!("registry now: {reg}");
        let (date1, day1) = (format_of(Format::ShortDate), first_day());
        println!("changed: {date1} / {day1} sample {}", sample("", false));
        set_format(Format::ShortDate, &date0).unwrap();
        set_first_day(day0).unwrap();
        let (date2, day2) = (format_of(Format::ShortDate), first_day());
        println!("restored: {date2} / {day2}");
        assert_eq!(date1, "d.M.yyyy");
        assert_ne!(day1, day0);
        assert_eq!((date2, day2), (date0, day0));
    }
}

#[cfg(test)]
mod live_geo {
    use super::*;

    #[test]
    #[ignore = "changes this user's country for a moment, then puts it back"]
    fn geo_round_trip() {
        let g0 = user_geo();
        let other = if g0 == 191 { 244 } else { 191 };
        set_user_geo(other).unwrap();
        let g1 = user_geo();
        set_user_geo(g0).unwrap();
        let g2 = user_geo();
        println!("geo {g0} → {g1} → {g2}");
        assert_eq!((g1, g2), (other, g0));
    }
}
