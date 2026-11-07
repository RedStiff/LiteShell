//! LiteShell's «Облікові записи користувачів»: the local accounts (`NetUserEnum`, level 3),
//! their type (in the Administrators group, found by its SID — the name is localized), state,
//! last sign-in, password options, groups and profile folder. One's own password changes here
//! (`NetUserChangePassword`, no rights); everything else runs in `liteshell.exe --users-admin`
//! with UAC — several changes in one run. A password never goes on a command line: the
//! elevated helper asks for it itself.

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::NetworkManagement::NetManagement::{
    NetApiBufferFree, NetLocalGroupAddMembers, NetLocalGroupDelMembers, NetLocalGroupEnum, NetUserAdd, NetUserChangePassword, NetUserDel,
    NetUserEnum, NetUserGetInfo, NetUserGetLocalGroups, NetUserSetInfo, FILTER_NORMAL_ACCOUNT, LOCALGROUP_INFO_1, LOCALGROUP_MEMBERS_INFO_3,
    LOCALGROUP_USERS_INFO_0, UF_ACCOUNTDISABLE, UF_DONT_EXPIRE_PASSWD, UF_PASSWD_CANT_CHANGE, UF_SCRIPT, USER_INFO_0, USER_INFO_1, USER_INFO_1003,
    USER_INFO_1007, USER_INFO_1008, USER_INFO_1011, USER_INFO_3, USER_PRIV_USER,
};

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

// ---- reading ----

#[derive(Clone, Debug, Default)]
pub struct Account {
    pub name: String,
    pub full_name: String,
    pub comment: String,
    pub admin: bool,
    pub disabled: bool,
    /// Unix seconds, 0 = never.
    pub last_logon: u32,
    pub logons: u32,
    pub current: bool,
    pub password_never_expires: bool,
    pub password_cant_change: bool,
    /// «Змінити пароль при наступному вході».
    pub must_change: bool,
    /// Its local groups (localized names).
    pub groups: Vec<String>,
    pub sid: String,
    /// `C:\Users\…`, empty when it never signed in.
    pub profile: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub accounts: Vec<Account>,
    pub admin_group: String,
    pub users_group: String,
    /// Every local group: name and its description.
    pub all_groups: Vec<(String, String)>,
    pub error: Option<String>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn text(p: PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string() }.unwrap_or_default()
    }
}

/// The local name of a built-in group by its SID (`S-1-5-32-544` Administrators,
/// `-545` Users): «Адміністратори» on a Ukrainian Windows.
fn builtin_group(rid: u32) -> String {
    use windows::Win32::Security::{AllocateAndInitializeSid, FreeSid, LookupAccountSidW, PSID, SID_IDENTIFIER_AUTHORITY, SID_NAME_USE};
    const SECURITY_NT_AUTHORITY: SID_IDENTIFIER_AUTHORITY = SID_IDENTIFIER_AUTHORITY { Value: [0, 0, 0, 0, 0, 5] };
    unsafe {
        let mut sid = PSID::default();
        if AllocateAndInitializeSid(&SECURITY_NT_AUTHORITY, 2, 32, rid, 0, 0, 0, 0, 0, 0, &mut sid).is_err() {
            return String::new();
        }
        let mut name = [0u16; 256];
        let mut domain = [0u16; 256];
        let (mut nl, mut dl) = (name.len() as u32, domain.len() as u32);
        let mut kind = SID_NAME_USE::default();
        let ok = LookupAccountSidW(PCWSTR::null(), sid, Some(PWSTR(name.as_mut_ptr())), &mut nl, Some(PWSTR(domain.as_mut_ptr())), &mut dl, &mut kind).is_ok();
        let _ = FreeSid(sid);
        if ok { String::from_utf16_lossy(&name[..nl as usize]) } else { String::new() }
    }
}

/// An account's SID as text (`S-1-5-21-…`).
fn sid_of(user: &str) -> String {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{LookupAccountNameW, PSID, SID_NAME_USE};
    let w = wide(user);
    let mut sid = vec![0u8; 256];
    let mut domain = [0u16; 256];
    let (mut sl, mut dl) = (sid.len() as u32, domain.len() as u32);
    let mut kind = SID_NAME_USE::default();
    unsafe {
        if LookupAccountNameW(PCWSTR::null(), PCWSTR(w.as_ptr()), Some(PSID(sid.as_mut_ptr().cast())), &mut sl, Some(PWSTR(domain.as_mut_ptr())), &mut dl, &mut kind).is_err() {
            return String::new();
        }
        let mut out = PWSTR::null();
        if ConvertSidToStringSidW(PSID(sid.as_mut_ptr().cast()), &mut out).is_err() {
            return String::new();
        }
        let s = text(out);
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out.0.cast())));
        s
    }
}

fn profile_of(sid: &str) -> String {
    if sid.is_empty() {
        return String::new();
    }
    crate::sysutil::read_sz(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"),
        "ProfileImagePath",
    )
    .map(|p| crate::taskbar::expand_env_path(&p))
    .unwrap_or_default()
}

fn local_groups(user: &str) -> Vec<String> {
    let w = wide(user);
    let mut buf: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    let got = unsafe { NetUserGetLocalGroups(PCWSTR::null(), PCWSTR(w.as_ptr()), 0, 0, &mut buf, u32::MAX, &mut read, &mut total) };
    let mut out = Vec::new();
    if got == 0 && !buf.is_null() {
        let list = unsafe { std::slice::from_raw_parts(buf as *const LOCALGROUP_USERS_INFO_0, read as usize) };
        out.extend(list.iter().map(|g| text(g.lgrui0_name)));
    }
    if !buf.is_null() {
        unsafe { NetApiBufferFree(Some(buf as _)) };
    }
    out
}

fn every_group() -> Vec<(String, String)> {
    let mut buf: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    let got = unsafe { NetLocalGroupEnum(PCWSTR::null(), 1, &mut buf, u32::MAX, &mut read, &mut total, None) };
    let mut out = Vec::new();
    if got == 0 && !buf.is_null() {
        let list = unsafe { std::slice::from_raw_parts(buf as *const LOCALGROUP_INFO_1, read as usize) };
        out.extend(list.iter().map(|g| (text(g.lgrpi1_name), text(g.lgrpi1_comment))));
    }
    if !buf.is_null() {
        unsafe { NetApiBufferFree(Some(buf as _)) };
    }
    out.sort_by_key(|(n, _)| n.to_lowercase());
    out
}

fn current_user() -> String {
    std::env::var("USERNAME").unwrap_or_default()
}

/// Every local account (blocking — off the UI thread).
pub fn snapshot() -> Snapshot {
    let admin_group = builtin_group(544);
    let users_group = builtin_group(545);
    let me = current_user();
    let mut buf: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    let got = unsafe { NetUserEnum(PCWSTR::null(), 3, FILTER_NORMAL_ACCOUNT, &mut buf, u32::MAX, &mut read, &mut total, None) };
    if got != 0 {
        return Snapshot { error: Some(format!("NetUserEnum: {got}")), admin_group, users_group, ..Default::default() };
    }
    let mut accounts = Vec::new();
    if !buf.is_null() {
        let list = unsafe { std::slice::from_raw_parts(buf as *const USER_INFO_3, read as usize) };
        for u in list {
            let name = text(u.usri3_name);
            let groups = local_groups(&name);
            let sid = sid_of(&name);
            accounts.push(Account {
                admin: groups.iter().any(|g| g.eq_ignore_ascii_case(&admin_group)),
                disabled: u.usri3_flags.0 & UF_ACCOUNTDISABLE.0 != 0,
                password_never_expires: u.usri3_flags.0 & UF_DONT_EXPIRE_PASSWD.0 != 0,
                password_cant_change: u.usri3_flags.0 & UF_PASSWD_CANT_CHANGE.0 != 0,
                must_change: u.usri3_password_expired != 0,
                full_name: text(u.usri3_full_name),
                comment: text(u.usri3_comment),
                last_logon: u.usri3_last_logon,
                logons: u.usri3_num_logons,
                current: name.eq_ignore_ascii_case(&me),
                profile: profile_of(&sid),
                groups,
                sid,
                name,
            });
        }
        unsafe { NetApiBufferFree(Some(buf as _)) };
    }
    // Yours first, then the ones in use, then the built-in disabled ones.
    accounts.sort_by_key(|a| (!a.current, a.disabled, a.name.to_lowercase()));
    logutil::info(&format!("users: {} account(s)", accounts.len()));
    Snapshot { accounts, admin_group, users_group, all_groups: every_group(), error: None }
}

pub fn last_logon_label(secs: u32) -> String {
    if secs == 0 {
        return loc::t("ніколи", "never").into();
    }
    crate::files::time_label(std::time::UNIX_EPOCH + std::time::Duration::from_secs(u64::from(secs)))
}

fn net_err(what: &str, code: u32) -> Result<(), String> {
    if code == 0 {
        return Ok(());
    }
    let words = match code {
        5 => loc::t("доступ заборонено", "access denied"),
        86 => loc::t("неправильний пароль", "the password is wrong"),
        2224 => loc::t("такий обліковий запис уже є", "the account already exists"),
        2221 => loc::t("обліковий запис не знайдено", "the account was not found"),
        2245 => loc::t("пароль не відповідає вимогам (довжина, складність, історія)", "the password does not meet the rules (length, complexity, history)"),
        1378 => loc::t("уже в групі", "already in the group"),
        1377 => loc::t("не в групі", "not in the group"),
        2220 => loc::t("групу не знайдено", "the group was not found"),
        _ => "",
    };
    Err(if words.is_empty() { format!("{what}: {code}") } else { format!("{what}: {words}") })
}

/// Change one's own password (no administrator: it needs the old one).
pub fn change_own_password(old: &str, new: &str) -> Result<(), String> {
    let (u, o, n) = (wide(&current_user()), wide(old), wide(new));
    let code = unsafe { NetUserChangePassword(PCWSTR::null(), PCWSTR(u.as_ptr()), PCWSTR(o.as_ptr()), PCWSTR(n.as_ptr())) };
    net_err(loc::t("Зміна пароля", "Password change"), code)
}

// ---- changes (administrator) ----

/// A password option of an account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PwFlag {
    NeverExpires,
    CantChange,
    MustChange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserOp {
    /// A new account; the helper asks for its password.
    Create { name: String, full_name: String, admin: bool, must_change: bool },
    /// `keep_files` = the profile folder stays on the disk.
    Delete { name: String, keep_files: bool },
    /// Administrator (`true`) or standard user.
    SetAdmin(String, bool),
    /// A new password, asked by the helper.
    ResetPassword(String),
    SetEnabled(String, bool),
    Rename(String, String),
    SetFullName(String, String),
    SetComment(String, String),
    SetPwFlag(String, PwFlag, bool),
    /// Into / out of a local group.
    Group(String, String, bool),
}

impl UserOp {
    /// The account it changes (as named before the change).
    pub fn account(&self) -> &str {
        match self {
            UserOp::Create { name, .. } | UserOp::Delete { name, .. } => name,
            UserOp::SetAdmin(n, _)
            | UserOp::ResetPassword(n)
            | UserOp::SetEnabled(n, _)
            | UserOp::Rename(n, _)
            | UserOp::SetFullName(n, _)
            | UserOp::SetComment(n, _)
            | UserOp::SetPwFlag(n, _, _)
            | UserOp::Group(n, _, _) => n,
        }
    }

    /// Asks for a password in the helper.
    pub fn asks_password(&self) -> bool {
        matches!(self, UserOp::Create { .. } | UserOp::ResetPassword(_))
    }
}

/// Text as UTF-16 hex (`-` for empty): no quote or space reaches the helper's command line.
fn hex(text: &str) -> String {
    if text.is_empty() {
        return "-".into();
    }
    text.encode_utf16().map(|u| format!("{u:04x}")).collect()
}

fn unhex(hex: &str) -> Option<String> {
    if hex == "-" {
        return Some(String::new());
    }
    if hex.len() % 4 != 0 || hex.is_empty() {
        return None;
    }
    let units: Option<Vec<u16>> = (0..hex.len()).step_by(4).map(|i| u16::from_str_radix(hex.get(i..i + 4)?, 16).ok()).collect();
    String::from_utf16(&units?).ok()
}

/// A local account name Windows takes (no `"/\[]:;|=,+*?<>@`, not only dots / spaces, ≤ 20).
pub fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty()
        && n.chars().count() <= 20
        && !n.chars().any(|c| "\"/\\[]:;|=,+*?<>@".contains(c) || c.is_control())
        && !n.chars().all(|c| c == '.' || c == ' ')
}

/// A full name / description / group name: printable, not too long.
pub fn valid_text(text: &str) -> bool {
    text.chars().count() <= 256 && !text.chars().any(char::is_control)
}

fn flag_word(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

fn pw_word(f: PwFlag) -> &'static str {
    match f {
        PwFlag::NeverExpires => "never",
        PwFlag::CantChange => "cantchange",
        PwFlag::MustChange => "mustchange",
    }
}

impl UserOp {
    pub fn token(&self) -> String {
        match self {
            UserOp::Create { name, full_name, admin, must_change } => {
                format!("create={}:{}:{}:{}", hex(name), hex(full_name), flag_word(*admin), flag_word(*must_change))
            }
            UserOp::Delete { name, keep_files } => format!("delete={}:{}", hex(name), if *keep_files { "keep" } else { "all" }),
            UserOp::SetAdmin(n, on) => format!("admin={}:{}", hex(n), flag_word(*on)),
            UserOp::ResetPassword(n) => format!("password={}", hex(n)),
            UserOp::SetEnabled(n, on) => format!("enabled={}:{}", hex(n), flag_word(*on)),
            UserOp::Rename(n, to) => format!("rename={}:{}", hex(n), hex(to)),
            UserOp::SetFullName(n, v) => format!("fullname={}:{}", hex(n), hex(v)),
            UserOp::SetComment(n, v) => format!("comment={}:{}", hex(n), hex(v)),
            UserOp::SetPwFlag(n, f, on) => format!("pwflag={}:{}:{}", hex(n), pw_word(*f), flag_word(*on)),
            UserOp::Group(n, g, on) => format!("group={}:{}:{}", hex(n), hex(g), flag_word(*on)),
        }
    }

    pub fn parse(token: &str) -> Option<UserOp> {
        let (op, value) = token.split_once('=')?;
        let parts: Vec<&str> = value.split(':').collect();
        let on = |v: &str| match v {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        };
        let name = unhex(parts.first()?)?;
        let op = match (op, parts.as_slice()) {
            ("create", [_, full, admin, must]) => UserOp::Create { name, full_name: unhex(full)?, admin: on(admin)?, must_change: on(must)? },
            ("delete", [_, keep]) => UserOp::Delete {
                name,
                keep_files: match *keep {
                    "keep" => true,
                    "all" => false,
                    _ => return None,
                },
            },
            ("admin", [_, v]) => UserOp::SetAdmin(name, on(v)?),
            ("password", [_]) => UserOp::ResetPassword(name),
            ("enabled", [_, v]) => UserOp::SetEnabled(name, on(v)?),
            ("rename", [_, to]) => {
                let to = unhex(to)?;
                if !valid_name(&to) {
                    return None;
                }
                UserOp::Rename(name, to)
            }
            ("fullname", [_, v]) => UserOp::SetFullName(name, unhex(v)?),
            ("comment", [_, v]) => UserOp::SetComment(name, unhex(v)?),
            ("pwflag", [_, f, v]) => UserOp::SetPwFlag(
                name,
                match *f {
                    "never" => PwFlag::NeverExpires,
                    "cantchange" => PwFlag::CantChange,
                    "mustchange" => PwFlag::MustChange,
                    _ => return None,
                },
                on(v)?,
            ),
            ("group", [_, g, v]) => UserOp::Group(name, unhex(g)?, on(v)?),
            _ => return None,
        };
        let texts_ok = match &op {
            UserOp::Create { full_name, .. } => valid_text(full_name),
            UserOp::SetFullName(_, v) | UserOp::SetComment(_, v) | UserOp::Group(_, v, _) => valid_text(v),
            _ => true,
        };
        (valid_name(op.account()) && texts_ok).then_some(op)
    }
}

/// A new password typed twice in the helper's own window; `None` = cancelled.
fn ask_password(name: &str) -> Option<String> {
    let title = loc::t("Пароль облікового запису", "Account password");
    let first = crate::shell_ops::prompt_password_owned(None, &loc::owned(format!("Новий пароль для «{name}»:"), format!("New password for «{name}»:")), title)?;
    let again = crate::shell_ops::prompt_password_owned(None, loc::t("Ще раз той самий пароль:", "The same password again:"), title)?;
    if first != again {
        crate::shell_ops::info_owned(None, loc::t("Паролі не збігаються.", "The passwords do not match."), title);
        return None;
    }
    Some(first)
}

fn group_member(group: &str, user: &str, add: bool) -> Result<(), String> {
    let (g, u) = (wide(group), wide(user));
    let member = LOCALGROUP_MEMBERS_INFO_3 { lgrmi3_domainandname: PWSTR(u.as_ptr() as *mut u16) };
    let code = unsafe {
        if add {
            NetLocalGroupAddMembers(PCWSTR::null(), PCWSTR(g.as_ptr()), 3, &member as *const _ as *const u8, 1)
        } else {
            NetLocalGroupDelMembers(PCWSTR::null(), PCWSTR(g.as_ptr()), 3, &member as *const _ as *const u8, 1)
        }
    };
    match code {
        1378 if add => Ok(()),
        1377 if !add => Ok(()),
        c => net_err(group, c),
    }
}

fn flags_of(user: &str) -> Option<u32> {
    let w = wide(user);
    let mut buf: *mut u8 = std::ptr::null_mut();
    let got = unsafe { NetUserGetInfo(PCWSTR::null(), PCWSTR(w.as_ptr()), 1008, &mut buf) };
    if got != 0 || buf.is_null() {
        return None;
    }
    let flags = unsafe { (*(buf as *const USER_INFO_1008)).usri1008_flags.0 };
    unsafe { NetApiBufferFree(Some(buf as _)) };
    Some(flags)
}

fn set_flag(name: &str, bit: u32, on: bool, what: &str) -> Result<(), String> {
    let flags = flags_of(name).ok_or_else(|| loc::t("обліковий запис не знайдено", "the account was not found").to_string())?;
    let flags = if on { flags | bit } else { flags & !bit };
    let n = wide(name);
    let info = USER_INFO_1008 { usri1008_flags: windows::Win32::NetworkManagement::NetManagement::USER_ACCOUNT_FLAGS(flags) };
    net_err(what, unsafe { NetUserSetInfo(PCWSTR::null(), PCWSTR(n.as_ptr()), 1008, &info as *const _ as *const u8, None) })
}

/// «Змінити пароль при наступному вході»: `net user` (level 3's `password_expired` would
/// rewrite every field of the account).
fn set_must_change(name: &str, on: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let net = crate::taskbar::expand_env_path(r"%SystemRoot%\System32\net.exe");
    let out = std::process::Command::new(net)
        .args(["user", name, &format!("/logonpasswordchg:{}", if on { "yes" } else { "no" })])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("net user: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Apply one op in this (elevated) process.
fn apply_here(op: &UserOp) -> Result<(), String> {
    let admins = builtin_group(544);
    let users = builtin_group(545);
    match op {
        UserOp::Create { name, full_name, admin, must_change } => {
            let Some(password) = ask_password(name) else { return Err(loc::t("Скасовано.", "Cancelled.").into()) };
            let (n, p) = (wide(name), wide(&password));
            let info = USER_INFO_1 {
                usri1_name: PWSTR(n.as_ptr() as *mut u16),
                usri1_password: PWSTR(p.as_ptr() as *mut u16),
                usri1_priv: USER_PRIV_USER,
                usri1_flags: UF_SCRIPT,
                ..Default::default()
            };
            net_err(loc::t("Створення", "Create"), unsafe { NetUserAdd(PCWSTR::null(), 1, &info as *const _ as *const u8, None) })?;
            group_member(&users, name, true)?;
            if *admin {
                group_member(&admins, name, true)?;
            }
            if !full_name.is_empty() {
                apply_here(&UserOp::SetFullName(name.clone(), full_name.clone()))?;
            }
            if *must_change {
                set_must_change(name, true)?;
            }
            Ok(())
        }
        UserOp::Delete { name, keep_files } => {
            // The SID first: the profile is found by it, and it is gone with the account.
            let sid = sid_of(name);
            let w = wide(name);
            net_err(loc::t("Видалення", "Delete"), unsafe { NetUserDel(PCWSTR::null(), PCWSTR(w.as_ptr())) })?;
            if !keep_files && !sid.is_empty() {
                let s = wide(&sid);
                if let Err(err) = unsafe { windows::Win32::UI::Shell::DeleteProfileW(PCWSTR(s.as_ptr()), PCWSTR::null(), PCWSTR::null()) } {
                    // No profile (never signed in) is not an error.
                    if err.code() != windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult() {
                        return Err(loc::owned(format!("Обліковий запис видалено, профіль — ні: {err}"), format!("The account is deleted, its profile is not: {err}")));
                    }
                }
            }
            Ok(())
        }
        UserOp::SetAdmin(name, on) => {
            group_member(&admins, name, *on)?;
            // A standard user is in Users (an account made as an administrator may not be).
            group_member(&users, name, true)
        }
        UserOp::ResetPassword(name) => {
            let Some(password) = ask_password(name) else { return Err(loc::t("Скасовано.", "Cancelled.").into()) };
            let (n, p) = (wide(name), wide(&password));
            let info = USER_INFO_1003 { usri1003_password: PWSTR(p.as_ptr() as *mut u16) };
            net_err(loc::t("Пароль", "Password"), unsafe { NetUserSetInfo(PCWSTR::null(), PCWSTR(n.as_ptr()), 1003, &info as *const _ as *const u8, None) })
        }
        UserOp::SetEnabled(name, on) => set_flag(name, UF_ACCOUNTDISABLE.0, !*on, loc::t("Стан", "State")),
        UserOp::Rename(name, to) => {
            let (n, t) = (wide(name), wide(to));
            let info = USER_INFO_0 { usri0_name: PWSTR(t.as_ptr() as *mut u16) };
            net_err(loc::t("Перейменування", "Rename"), unsafe { NetUserSetInfo(PCWSTR::null(), PCWSTR(n.as_ptr()), 0, &info as *const _ as *const u8, None) })
        }
        UserOp::SetFullName(name, value) => {
            let (n, v) = (wide(name), wide(value));
            let info = USER_INFO_1011 { usri1011_full_name: PWSTR(v.as_ptr() as *mut u16) };
            net_err(loc::t("Повне ім'я", "Full name"), unsafe { NetUserSetInfo(PCWSTR::null(), PCWSTR(n.as_ptr()), 1011, &info as *const _ as *const u8, None) })
        }
        UserOp::SetComment(name, value) => {
            let (n, v) = (wide(name), wide(value));
            let info = USER_INFO_1007 { usri1007_comment: PWSTR(v.as_ptr() as *mut u16) };
            net_err(loc::t("Опис", "Description"), unsafe { NetUserSetInfo(PCWSTR::null(), PCWSTR(n.as_ptr()), 1007, &info as *const _ as *const u8, None) })
        }
        UserOp::SetPwFlag(name, PwFlag::NeverExpires, on) => set_flag(name, UF_DONT_EXPIRE_PASSWD.0, *on, loc::t("Пароль", "Password")),
        UserOp::SetPwFlag(name, PwFlag::CantChange, on) => set_flag(name, UF_PASSWD_CANT_CHANGE.0, *on, loc::t("Пароль", "Password")),
        UserOp::SetPwFlag(name, PwFlag::MustChange, on) => set_must_change(name, *on),
        UserOp::Group(name, group, on) => group_member(group, name, *on),
    }
}

fn result_path() -> std::path::PathBuf {
    logutil::app_dir().join("users-admin-result.txt")
}

/// `liteshell.exe --users-admin <op>…` (elevated): apply in order, leave the outcome for the
/// shell. A rename comes last (the other ops name the account as it was).
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    let mut errors = Vec::new();
    for t in tokens {
        match UserOp::parse(t) {
            Some(op) => {
                let got = apply_here(&op);
                logutil::info(&format!("users helper: {} → {got:?}", op.token().split('=').next().unwrap_or("")));
                if let Err(e) = got {
                    errors.push(e);
                }
            }
            None => errors.push(format!("bad op {t}")),
        }
    }
    let _ = std::fs::write(result_path(), errors.join("; "));
    i32::from(!errors.is_empty())
}

/// Several changes in one UAC run (the helper asks for any password itself). Renames go last.
/// Blocking.
pub fn apply_admin_all(ops: &[UserOp]) -> Result<(), String> {
    let mut ordered: Vec<&UserOp> = ops.iter().filter(|o| !matches!(o, UserOp::Rename(..))).collect();
    ordered.extend(ops.iter().filter(|o| matches!(o, UserOp::Rename(..))));
    let params = std::iter::once("--users-admin".to_string()).chain(ordered.iter().map(|o| o.token())).collect::<Vec<_>>().join(" ");
    let _ = std::fs::remove_file(result_path());
    let run = crate::power_page::run_elevated_wait(&params, 10 * 60 * 1000);
    let errors = std::fs::read_to_string(result_path()).unwrap_or_default();
    if !errors.is_empty() {
        return Err(errors);
    }
    run
}

pub fn apply_admin(op: &UserOp) -> Result<(), String> {
    apply_admin_all(std::slice::from_ref(op))
}

/// «Розширене керування» — Windows' own User Accounts dialog (no Explorer).
pub fn open_netplwiz() {
    let path = crate::taskbar::expand_env_path(r"%SystemRoot%\System32\netplwiz.exe");
    crate::taskbar::open_cmd(&path, "");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_round_trip_and_names() {
        for op in [
            UserOp::Create { name: "Гість ПК".into(), full_name: "Гість".into(), admin: false, must_change: true },
            UserOp::Create { name: "bob".into(), full_name: String::new(), admin: true, must_change: false },
            UserOp::Delete { name: "test".into(), keep_files: true },
            UserOp::Delete { name: "test".into(), keep_files: false },
            UserOp::SetAdmin("Анна".into(), true),
            UserOp::SetAdmin("Анна".into(), false),
            UserOp::ResetPassword("bob".into()),
            UserOp::SetEnabled("bob".into(), false),
            UserOp::Rename("bob".into(), "Боб".into()),
            UserOp::SetFullName("bob".into(), String::new()),
            UserOp::SetComment("bob".into(), "Робочий: 2 поверх, кабінет 5".into()),
            UserOp::SetPwFlag("bob".into(), PwFlag::NeverExpires, true),
            UserOp::SetPwFlag("bob".into(), PwFlag::MustChange, false),
            UserOp::Group("bob".into(), "Користувачі віддаленого робочого стола".into(), true),
        ] {
            let t = op.token();
            assert!(!t.contains(' ') && !t.contains('"'), "{t}");
            assert_eq!(UserOp::parse(&t), Some(op), "{t}");
        }
        assert!(!valid_name("a/b") && !valid_name("...") && !valid_name("") && !valid_name("x".repeat(21).as_str()));
        assert!(valid_name("Анна") && valid_name("user.1"));
        assert_eq!(UserOp::parse(&format!("password={}", hex("bad:name"))), None);
        assert_eq!(UserOp::parse(&format!("rename={}:{}", hex("bob"), hex("a/b"))), None);
        assert_eq!(UserOp::parse(&format!("comment={}:{}", hex("bob"), hex("a\nb"))), None);
    }

    #[test]
    #[ignore = "reads this machine's accounts"]
    fn live_snapshot() {
        let s = snapshot();
        println!("admins={} users={} groups={} err={:?}", s.admin_group, s.users_group, s.all_groups.len(), s.error);
        for a in &s.accounts {
            println!(
                "{} | {} | admin={} disabled={} current={} never={} must={} | {} | {:?} | {}",
                a.name,
                a.full_name,
                a.admin,
                a.disabled,
                a.current,
                a.password_never_expires,
                a.must_change,
                last_logon_label(a.last_logon),
                a.groups,
                a.profile
            );
        }
        assert!(s.accounts.iter().any(|a| a.current));
    }
}
