//! LiteShell's «Брандмауер Windows» (`firewall.cpl` is an Explorer folder page). Reads with
//! `INetFwPolicy2` (no rights needed): the three profiles and every rule. Changes need an
//! administrator: `liteshell.exe --fw-admin <op>…` with UAC (`power_page::run_elevated`).
//! «Розширені параметри» — `wf.msc` (MMC, not Explorer).

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, NetFwPolicy2, NetFwRule, NET_FW_ACTION, NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK,
    NET_FW_PROFILE_TYPE2, NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::{VariantClear, VARIANT, VT_DISPATCH, VT_UNKNOWN};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Profile {
    Domain,
    Private,
    Public,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::Domain, Profile::Private, Profile::Public];

    pub fn bit(self) -> i32 {
        match self {
            Profile::Domain => 1,
            Profile::Private => 2,
            Profile::Public => 4,
        }
    }

    fn of_bit(bit: i32) -> Option<Profile> {
        Profile::ALL.into_iter().find(|p| p.bit() == bit)
    }

    pub fn label(self) -> &'static str {
        match self {
            Profile::Domain => loc::t("Мережа домену", "Domain network"),
            Profile::Private => loc::t("Приватна мережа", "Private network"),
            Profile::Public => loc::t("Загальнодоступна мережа", "Public network"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProfileState {
    pub enabled: bool,
    pub block_all_inbound: bool,
    pub notify: bool,
    pub inbound_allowed: bool,
    pub outbound_allowed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Rule {
    pub name: String,
    pub description: String,
    pub group: String,
    pub app: String,
    pub service: String,
    pub inbound: bool,
    pub allow: bool,
    pub enabled: bool,
    /// `Profile::bit`s (all three = «усі»).
    pub profiles: i32,
    pub protocol: i32,
    pub local_ports: String,
    pub remote_ports: String,
}

impl Rule {
    pub fn matches(&self, name: &str, inbound: bool, app: &str, protocol: i32) -> bool {
        self.name == name && self.inbound == inbound && self.app.eq_ignore_ascii_case(app) && self.protocol == protocol
    }

    /// Its switch, as the helper takes it.
    pub fn switch(&self, on: bool) -> FwOp {
        FwOp::RuleEnabled { name: self.name.clone(), inbound: self.inbound, app: self.app.clone(), protocol: self.protocol, on }
    }

    /// A group worth showing (some are only a `{GUID}`).
    pub fn group_label(&self) -> &str {
        if self.group.starts_with('{') && self.group.ends_with('}') {
            ""
        } else {
            &self.group
        }
    }

    pub fn profiles_label(&self) -> String {
        if self.profiles & 7 == 7 {
            return loc::t("усі", "all").into();
        }
        Profile::ALL
            .into_iter()
            .filter(|p| self.profiles & p.bit() != 0)
            .map(|p| match p {
                Profile::Domain => loc::t("домен", "domain"),
                Profile::Private => loc::t("приватна", "private"),
                Profile::Public => loc::t("загальна", "public"),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn protocol_label(&self) -> String {
        match self.protocol {
            6 => "TCP".into(),
            17 => "UDP".into(),
            1 => "ICMPv4".into(),
            58 => "ICMPv6".into(),
            256 => loc::t("будь-який", "any").into(),
            n => n.to_string(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub profiles: Vec<(Profile, ProfileState)>,
    /// The profiles of the networks connected now.
    pub current: i32,
    pub rules: Vec<Rule>,
    pub error: Option<String>,
}

fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn policy() -> windows::core::Result<INetFwPolicy2> {
    unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL) }
}

fn bstr(get: windows::core::Result<BSTR>) -> String {
    let text = get.map(|b| b.to_string()).unwrap_or_default();
    resolve_indirect(&text)
}

/// `@FirewallAPI.dll,-28502` → its text (groups are often written so).
fn resolve_indirect(text: &str) -> String {
    if !text.starts_with('@') {
        return text.to_string();
    }
    use windows::Win32::UI::Shell::SHLoadIndirectString;
    let w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let mut buf = [0u16; 512];
    match unsafe { SHLoadIndirectString(windows::core::PCWSTR(w.as_ptr()), &mut buf, None) } {
        Ok(()) => {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..end])
        }
        Err(_) => text.to_string(),
    }
}

fn every_rule(policy: &INetFwPolicy2) -> windows::core::Result<Vec<INetFwRule>> {
    let rules = unsafe { policy.Rules()? };
    let walker: IEnumVARIANT = unsafe { rules._NewEnum()? }.cast()?;
    let mut out = Vec::new();
    loop {
        let mut item = [VARIANT::default()];
        let mut fetched = 0u32;
        let hr = unsafe { walker.Next(&mut item, &mut fetched) };
        if hr.is_err() || fetched == 0 {
            break;
        }
        let v = &item[0];
        let rule = unsafe {
            let vt = v.Anonymous.Anonymous.vt;
            if vt == VT_DISPATCH {
                v.Anonymous.Anonymous.Anonymous.pdispVal.as_ref().and_then(|d| d.cast::<INetFwRule>().ok())
            } else if vt == VT_UNKNOWN {
                v.Anonymous.Anonymous.Anonymous.punkVal.as_ref().and_then(|u| u.cast::<INetFwRule>().ok())
            } else {
                None
            }
        };
        unsafe {
            let _ = VariantClear(&mut item[0]);
        }
        out.extend(rule);
    }
    Ok(out)
}

fn read_rule(r: &INetFwRule) -> Rule {
    unsafe {
        Rule {
            name: bstr(r.Name()),
            description: bstr(r.Description()),
            group: bstr(r.Grouping()),
            app: bstr(r.ApplicationName()),
            service: bstr(r.ServiceName()),
            inbound: r.Direction().map(|d| d == NET_FW_RULE_DIR_IN).unwrap_or(true),
            allow: r.Action().map(|a| a == NET_FW_ACTION_ALLOW).unwrap_or(true),
            enabled: r.Enabled().map(|e| e.as_bool()).unwrap_or(false),
            profiles: r.Profiles().unwrap_or(7),
            protocol: r.Protocol().unwrap_or(256),
            local_ports: bstr(r.LocalPorts()),
            remote_ports: bstr(r.RemotePorts()),
        }
    }
}

fn profile_type(p: Profile) -> NET_FW_PROFILE_TYPE2 {
    NET_FW_PROFILE_TYPE2(p.bit())
}

/// Profiles on / all, without the rules (the security page's summary). Blocking.
pub fn profiles_enabled() -> Option<(usize, usize)> {
    com_init();
    let policy = policy().ok()?;
    let on = Profile::ALL.iter().filter(|p| unsafe { policy.get_FirewallEnabled(profile_type(**p)) }.is_ok_and(|b| b.as_bool())).count();
    Some((on, Profile::ALL.len()))
}

/// Everything the page shows (blocking — off the UI thread).
pub fn snapshot() -> Snapshot {
    com_init();
    let policy = match policy() {
        Ok(p) => p,
        Err(err) => return Snapshot { error: Some(err.to_string()), ..Default::default() },
    };
    let mut profiles = Vec::new();
    for p in Profile::ALL {
        let t = profile_type(p);
        let state = unsafe {
            ProfileState {
                enabled: policy.get_FirewallEnabled(t).map(|b| b.as_bool()).unwrap_or(false),
                block_all_inbound: policy.get_BlockAllInboundTraffic(t).map(|b| b.as_bool()).unwrap_or(false),
                notify: !policy.get_NotificationsDisabled(t).map(|b| b.as_bool()).unwrap_or(false),
                inbound_allowed: policy.get_DefaultInboundAction(t).map(|a| a == NET_FW_ACTION_ALLOW).unwrap_or(false),
                outbound_allowed: policy.get_DefaultOutboundAction(t).map(|a| a == NET_FW_ACTION_ALLOW).unwrap_or(true),
            }
        };
        profiles.push((p, state));
    }
    let current = unsafe { policy.CurrentProfileTypes() }.unwrap_or(0);
    let mut rules: Vec<Rule> = match every_rule(&policy) {
        Ok(all) => all.iter().map(read_rule).collect(),
        Err(err) => {
            logutil::error(&format!("firewall: rules {err}"));
            Vec::new()
        }
    };
    rules.sort_by_key(|r| (!r.inbound, r.name.to_lowercase()));
    logutil::info(&format!("firewall: {} rules, current profiles {current:#x}", rules.len()));
    Snapshot { profiles, current, rules, error: None }
}

// ---- changes (administrator) ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FwOp {
    Enabled(Profile, bool),
    BlockAllInbound(Profile, bool),
    Notify(Profile, bool),
    /// Default action for inbound connections that match no rule.
    InboundAllowed(Profile, bool),
    OutboundAllowed(Profile, bool),
    /// Switch every rule with this name, direction, program and protocol (names are not
    /// unique; a TCP / UDP pair shares one).
    RuleEnabled { name: String, inbound: bool, app: String, protocol: i32, on: bool },
    /// A new inbound «allow» rule for a program, on these profiles (`Profile::bit`s).
    AllowApp { path: String, profiles: i32 },
    RestoreDefaults,
}

fn hex(text: &str) -> String {
    text.encode_utf16().map(|u| format!("{u:04x}")).collect()
}

fn unhex(hex: &str) -> Option<String> {
    if hex.len() % 4 != 0 {
        return None;
    }
    let units: Option<Vec<u16>> = (0..hex.len()).step_by(4).map(|i| u16::from_str_radix(hex.get(i..i + 4)?, 16).ok()).collect();
    String::from_utf16(&units?).ok()
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

fn parse_on(text: &str) -> Option<bool> {
    match text {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

impl FwOp {
    /// One command-line token: no spaces or quotes (text goes as hex UTF-16).
    pub fn token(&self) -> String {
        match self {
            FwOp::Enabled(p, on) => format!("enabled={}:{}", p.bit(), on_off(*on)),
            FwOp::BlockAllInbound(p, on) => format!("blockall={}:{}", p.bit(), on_off(*on)),
            FwOp::Notify(p, on) => format!("notify={}:{}", p.bit(), on_off(*on)),
            FwOp::InboundAllowed(p, on) => format!("inbound={}:{}", p.bit(), on_off(*on)),
            FwOp::OutboundAllowed(p, on) => format!("outbound={}:{}", p.bit(), on_off(*on)),
            FwOp::RuleEnabled { name, inbound, app, protocol, on } => {
                format!("rule={}:{}:{}:{}:{}", hex(name), if *inbound { "in" } else { "out" }, hex(app), protocol, on_off(*on))
            }
            FwOp::AllowApp { path, profiles } => format!("allow-app={}:{}", profiles, hex(path)),
            FwOp::RestoreDefaults => "restore-defaults".into(),
        }
    }

    pub fn parse(token: &str) -> Option<FwOp> {
        if token == "restore-defaults" {
            return Some(FwOp::RestoreDefaults);
        }
        let (name, value) = token.split_once('=')?;
        let profile_op = |make: fn(Profile, bool) -> FwOp| -> Option<FwOp> {
            let (bit, on) = value.split_once(':')?;
            Some(make(Profile::of_bit(bit.parse().ok()?)?, parse_on(on)?))
        };
        match name {
            "enabled" => profile_op(FwOp::Enabled),
            "blockall" => profile_op(FwOp::BlockAllInbound),
            "notify" => profile_op(FwOp::Notify),
            "inbound" => profile_op(FwOp::InboundAllowed),
            "outbound" => profile_op(FwOp::OutboundAllowed),
            "rule" => {
                let parts: Vec<&str> = value.split(':').collect();
                let [n, dir, app, protocol, on] = parts.as_slice() else { return None };
                let inbound = match *dir {
                    "in" => true,
                    "out" => false,
                    _ => return None,
                };
                Some(FwOp::RuleEnabled { name: unhex(n)?, inbound, app: unhex(app)?, protocol: protocol.parse().ok()?, on: parse_on(on)? })
            }
            "allow-app" => {
                let (profiles, path) = value.split_once(':')?;
                let profiles: i32 = profiles.parse().ok()?;
                (1..=7).contains(&profiles).then_some(())?;
                Some(FwOp::AllowApp { path: unhex(path)?, profiles })
            }
            _ => None,
        }
    }
}

fn vbool(on: bool) -> windows::Win32::Foundation::VARIANT_BOOL {
    if on {
        VARIANT_TRUE
    } else {
        VARIANT_FALSE
    }
}

fn action(allow: bool) -> NET_FW_ACTION {
    if allow {
        NET_FW_ACTION_ALLOW
    } else {
        NET_FW_ACTION_BLOCK
    }
}

/// Apply one op in this process (needs an elevated one).
fn apply_here(op: &FwOp) -> Result<(), String> {
    com_init();
    let policy = policy().map_err(|e| e.to_string())?;
    let e = |r: windows::core::Result<()>| r.map_err(|e| e.to_string());
    unsafe {
        match op {
            FwOp::Enabled(p, on) => e(policy.put_FirewallEnabled(profile_type(*p), vbool(*on))),
            FwOp::BlockAllInbound(p, on) => e(policy.put_BlockAllInboundTraffic(profile_type(*p), vbool(*on))),
            FwOp::Notify(p, on) => e(policy.put_NotificationsDisabled(profile_type(*p), vbool(!*on))),
            FwOp::InboundAllowed(p, on) => e(policy.put_DefaultInboundAction(profile_type(*p), action(*on))),
            FwOp::OutboundAllowed(p, on) => e(policy.put_DefaultOutboundAction(profile_type(*p), action(*on))),
            FwOp::RuleEnabled { name, inbound, app, protocol, on } => {
                let mut hits = 0;
                for r in every_rule(&policy).map_err(|e| e.to_string())? {
                    let rule = read_rule(&r);
                    if rule.matches(name, *inbound, app, *protocol) {
                        e(r.SetEnabled(vbool(*on)))?;
                        hits += 1;
                    }
                }
                if hits == 0 {
                    Err(loc::t("правило не знайдено", "rule not found").into())
                } else {
                    Ok(())
                }
            }
            FwOp::AllowApp { path, profiles } => {
                let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
                let file = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                e(rule.SetName(&BSTR::from(format!("{file} (LiteShell)"))))?;
                e(rule.SetDescription(&BSTR::from(loc::t("Дозволено на сторінці «Брандмауер» LiteShell", "Allowed on LiteShell's «Firewall» page"))))?;
                e(rule.SetApplicationName(&BSTR::from(path.as_str())))?;
                e(rule.SetDirection(NET_FW_RULE_DIR_IN))?;
                e(rule.SetAction(NET_FW_ACTION_ALLOW))?;
                e(rule.SetProfiles(*profiles))?;
                e(rule.SetEnabled(VARIANT_TRUE))?;
                e(policy.Rules().and_then(|rules| rules.Add(&rule)))
            }
            FwOp::RestoreDefaults => e(policy.RestoreLocalFirewallDefaults()),
        }
    }
}

/// `liteshell.exe --fw-admin <op>…` (elevated): apply and exit. 0 = all applied.
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    let mut code = 0;
    for token in tokens {
        match FwOp::parse(token) {
            Some(op) => {
                let got = apply_here(&op);
                logutil::info(&format!("firewall helper: {op:?} → {got:?}"));
                if got.is_err() {
                    code = 1;
                }
            }
            None => {
                logutil::error(&format!("firewall helper: bad op {token}"));
                code = 2;
            }
        }
    }
    code
}

/// Apply ops in one UAC run of the helper (here, if LiteShell already runs elevated).
/// Blocking — off the UI thread.
pub fn apply_admin(ops: &[FwOp]) -> Result<(), String> {
    if ops.iter().all(|op| apply_here(op).is_ok()) {
        return Ok(());
    }
    let params = std::iter::once("--fw-admin".to_string()).chain(ops.iter().map(FwOp::token)).collect::<Vec<_>>().join(" ");
    crate::power_page::run_elevated(&params)
}

/// «Розширені параметри» — the MMC snap-in (no Explorer).
pub fn open_advanced() {
    crate::taskbar::open_uri("wf.msc");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_round_trip() {
        let ops = [
            FwOp::Enabled(Profile::Public, false),
            FwOp::BlockAllInbound(Profile::Private, true),
            FwOp::Notify(Profile::Domain, true),
            FwOp::InboundAllowed(Profile::Public, false),
            FwOp::OutboundAllowed(Profile::Private, true),
            FwOp::RuleEnabled { name: "Віддалений \"робочий\" стіл: TCP".into(), inbound: true, app: r"C:\Program Files\A b\a.exe".into(), protocol: 6, on: false },
            FwOp::RuleEnabled { name: "x".into(), inbound: false, app: String::new(), protocol: 256, on: true },
            FwOp::AllowApp { path: r"D:\Apps\My App\app.exe".into(), profiles: 6 },
            FwOp::RestoreDefaults,
        ];
        for op in ops {
            let token = op.token();
            assert!(!token.contains(' ') && !token.contains('"'), "{token}");
            assert_eq!(FwOp::parse(&token), Some(op), "{token}");
        }
        assert_eq!(FwOp::parse("enabled=8:on"), None);
        assert_eq!(FwOp::parse("allow-app=9:00"), None);
    }

    #[test]
    fn labels() {
        let r = Rule { profiles: 7, protocol: 6, ..Default::default() };
        assert_eq!(r.protocol_label(), "TCP");
        assert!(!r.profiles_label().is_empty());
    }

    #[test]
    #[ignore = "reads this machine's firewall"]
    fn live_snapshot() {
        let s = snapshot();
        assert!(s.error.is_none(), "{:?}", s.error);
        println!("current {:#x}", s.current);
        for (p, st) in &s.profiles {
            println!("{p:?} {st:?}");
        }
        println!("{} rules", s.rules.len());
        for r in s.rules.iter().take(15) {
            println!("{} | {} | in={} allow={} on={} | {} | {}", r.name, r.group, r.inbound, r.allow, r.enabled, r.app, r.profiles_label());
        }
        assert!(!s.rules.is_empty());
    }
}
