//! LiteShell's «Мережеві підключення» (`ncpa.cpl` is an Explorer folder page: sole-shell has
//! nothing to show it). The connections come from the same connection manager the folder
//! lists (`INetSharingManager::EnumEveryConnection` — disabled adapters included), the
//! details from IP Helper (`GetAdaptersAddresses`, `GetIfEntry2`).
//!
//! Changes need an administrator: enable / disable / rename go through the connection
//! (`INetConnection`), IPv4 and DNS through `netsh`, both in `liteshell.exe --net-admin …`
//! run with UAC (`power_page::run_elevated`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows::core::{GUID, PCWSTR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GetIfEntry2, GAA_FLAG_INCLUDE_GATEWAYS, IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetConnection, INetConnectionManager, NCME_DEFAULT, NETCON_MEDIATYPE, NETCON_STATUS,
};
use windows::Win32::Networking::WinSock::SOCKET_ADDRESS;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED};

use crate::{loc, logutil};

// ---- opening the page ----

type Opener = Box<dyn Fn() + Send + Sync>;
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

/// The UI's way to show the page (`ui.rs` posts its event).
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

// ---- the connections ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Lan,
    Wireless,
    Tunnel,
    Dialup,
    Bridge,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connected,
    /// Enabled, no cable / no network.
    NoMedia,
    Disabled,
    /// A VPN / dial-up entry that is not connected.
    Disconnected,
    Connecting,
    Problem,
}

#[derive(Clone, Debug, Default)]
pub struct Details {
    pub if_index: u32,
    pub mac: String,
    /// Bits per second, the faster direction.
    pub speed: u64,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub gateways: Vec<String>,
    pub dns: Vec<String>,
    pub dhcp: bool,
    pub dhcp_server: Option<String>,
    pub dns_suffix: String,
    pub mtu: u32,
    pub sent: u64,
    pub received: u64,
    /// 802.11 (the connection manager says «LAN» for Wi-Fi).
    pub wireless: bool,
}

#[derive(Clone, Debug)]
pub struct Connection {
    pub guid: GUID,
    pub name: String,
    pub device: String,
    pub media: Media,
    pub state: State,
    /// IP Helper's view — `None` for a disabled adapter (no interface).
    pub details: Option<Details>,
}

impl Connection {
    /// The adapter can be switched on / off (LAN, Wi-Fi, bridge); a VPN connects instead.
    pub fn is_adapter(&self) -> bool {
        matches!(self.media, Media::Lan | Media::Wireless | Media::Bridge | Media::Other)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub connections: Vec<Connection>,
    pub error: Option<String>,
}

fn media_of(m: NETCON_MEDIATYPE) -> Media {
    match m.0 {
        3 => Media::Lan,
        5 => Media::Bridge,
        6 | 7 | 8 => Media::Tunnel, // NCM_SHAREDACCESSHOST_LAN/RAS, NCM_TUNNEL
        1 | 2 | 4 | 9 => Media::Dialup, // NCM_DIRECT, NCM_ISDN, NCM_PHONE, NCM_PPPOE
        _ => Media::Other,
    }
}

fn state_of(s: NETCON_STATUS, adapter: bool) -> State {
    match s.0 {
        2 | 9 => State::Connected,          // NCS_CONNECTED, NCS_AUTHENTICATION_SUCCEEDED
        1 | 8 => State::Connecting,         // NCS_CONNECTING, NCS_AUTHENTICATING
        7 => State::NoMedia,                // NCS_MEDIA_DISCONNECTED
        5 => State::Disabled,               // NCS_HARDWARE_DISABLED
        0 | 3 if adapter => State::Disabled, // a LAN «disconnected» is switched off
        0 | 3 => State::Disconnected,
        _ => State::Problem,
    }
}

pub fn state_label(state: State) -> &'static str {
    match state {
        State::Connected => loc::t("Підключено", "Connected"),
        State::NoMedia => loc::t("Немає підключення до мережі", "Network cable unplugged / not connected"),
        State::Disabled => loc::t("Вимкнено", "Disabled"),
        State::Disconnected => loc::t("Відключено", "Disconnected"),
        State::Connecting => loc::t("Підключення…", "Connecting…"),
        State::Problem => loc::t("Несправність", "Problem"),
    }
}

pub fn media_label(media: Media) -> &'static str {
    match media {
        Media::Lan => "Ethernet",
        Media::Wireless => "Wi-Fi",
        Media::Tunnel => "VPN",
        Media::Dialup => loc::t("Віддалений доступ", "Dial-up"),
        Media::Bridge => loc::t("Міст", "Bridge"),
        Media::Other => loc::t("Інше", "Other"),
    }
}

/// `100 Мбіт/с`, `1 Гбіт/с`.
pub fn speed_label(bps: u64) -> String {
    let (value, uk, en) = if bps >= 1_000_000_000 {
        (bps as f64 / 1e9, "Гбіт/с", "Gbps")
    } else if bps >= 1_000_000 {
        (bps as f64 / 1e6, "Мбіт/с", "Mbps")
    } else {
        (bps as f64 / 1e3, "Кбіт/с", "Kbps")
    };
    let n = if value.fract().abs() < 0.05 { format!("{value:.0}") } else { format!("{value:.1}") };
    loc::owned(format!("{n} {uk}"), format!("{n} {en}"))
}

/// `1,2 ГБ` — bytes.
pub fn bytes_label(bytes: u64) -> String {
    const UNITS: [(&str, &str); 5] = [("Б", "B"), ("КБ", "KB"), ("МБ", "MB"), ("ГБ", "GB"), ("ТБ", "TB")];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    let n = if unit == 0 { format!("{value:.0}") } else { format!("{value:.1}") };
    loc::owned(format!("{n} {}", UNITS[unit].0), format!("{n} {}", UNITS[unit].1))
}

fn guid_text(guid: &GUID) -> String {
    format!("{{{guid:?}}}")
}

fn parse_guid(text: &str) -> Option<GUID> {
    let t = text.trim().trim_start_matches('{').trim_end_matches('}');
    (t.len() == 36).then(|| GUID::try_from(t).ok()).flatten()
}

fn sockaddr_ip(addr: &SOCKET_ADDRESS) -> Option<IpAddr> {
    let len = usize::try_from(addr.iSockaddrLength).ok()?;
    if addr.lpSockaddr.is_null() || len < 8 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(addr.lpSockaddr as *const u8, len) };
    match u16::from_le_bytes([bytes[0], bytes[1]]) {
        2 => Some(IpAddr::V4(Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]))),
        23 if len >= 24 => {
            let mut v6 = [0u8; 16];
            v6.copy_from_slice(&bytes[8..24]);
            Some(IpAddr::V6(Ipv6Addr::from(v6)))
        }
        _ => None,
    }
}

/// IPv4 mask from a prefix length.
pub fn prefix_mask(prefix: u8) -> Ipv4Addr {
    let p = u32::from(prefix.min(32));
    Ipv4Addr::from(if p == 0 { 0 } else { u32::MAX << (32 - p) })
}

/// IP Helper's details, keyed by the adapter's `{GUID}`.
fn adapter_details() -> Vec<(GUID, Details)> {
    let mut out = Vec::new();
    let mut size = 32 * 1024u32;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..4 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        let got = unsafe {
            GetAdaptersAddresses(0, GAA_FLAG_INCLUDE_GATEWAYS, None, Some(buf.as_mut_ptr().cast()), &mut size)
        };
        match got {
            0 => break,
            111 => continue, // ERROR_BUFFER_OVERFLOW: `size` grew
            err => {
                logutil::error(&format!("net: GetAdaptersAddresses {err}"));
                return out;
            }
        }
    }
    let mut at = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while let Some(a) = unsafe { at.as_ref() } {
        at = a.Next;
        let Some(guid) = (unsafe { a.AdapterName.to_string() }).ok().and_then(|n| parse_guid(&n)) else {
            continue;
        };
        let mut d = Details {
            if_index: unsafe { a.Anonymous1.Anonymous.IfIndex },
            speed: a.TransmitLinkSpeed.max(a.ReceiveLinkSpeed),
            dhcp: unsafe { a.Anonymous2.Flags } & 0x4 != 0, // IP_ADAPTER_DHCP_ENABLED
            dns_suffix: unsafe { a.DnsSuffix.to_string() }.unwrap_or_default(),
            mtu: a.Mtu,
            ..Default::default()
        };
        if d.speed == u64::MAX {
            d.speed = 0;
        }
        let mac_len = (a.PhysicalAddressLength as usize).min(8);
        d.mac = a.PhysicalAddress[..mac_len].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-");
        let mut u = a.FirstUnicastAddress;
        while let Some(x) = unsafe { u.as_ref() } {
            u = x.Next;
            match sockaddr_ip(&x.Address) {
                Some(IpAddr::V4(ip)) => d.ipv4.push(format!("{ip}/{}", x.OnLinkPrefixLength)),
                Some(IpAddr::V6(ip)) => d.ipv6.push(format!("{ip}/{}", x.OnLinkPrefixLength)),
                None => {}
            }
        }
        let mut g = a.FirstGatewayAddress;
        while let Some(x) = unsafe { g.as_ref() } {
            g = x.Next;
            if let Some(ip) = sockaddr_ip(&x.Address) {
                d.gateways.push(ip.to_string());
            }
        }
        let mut s = a.FirstDnsServerAddress;
        while let Some(x) = unsafe { s.as_ref() } {
            s = x.Next;
            if let Some(ip) = sockaddr_ip(&x.Address) {
                d.dns.push(ip.to_string());
            }
        }
        for list in [&mut d.dns, &mut d.gateways] {
            let mut seen = std::collections::HashSet::new();
            list.retain(|x| seen.insert(x.clone()));
        }
        if d.dhcp {
            d.dhcp_server = sockaddr_ip(&a.Dhcpv4Server).map(|ip| ip.to_string());
        }
        let mut row = MIB_IF_ROW2 { InterfaceLuid: a.Luid, ..Default::default() };
        if unsafe { GetIfEntry2(&mut row) }.is_ok() {
            d.sent = row.OutOctets;
            d.received = row.InOctets;
        }
        d.wireless = a.IfType == 71; // IF_TYPE_IEEE80211
        out.push((guid, d));
    }
    out
}

fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// `CLSID_ConnectionManager` (netshell): the manager the folder itself lists from — open to
/// standard users, unlike `INetSharingManager` (access denied without elevation).
const CONNECTION_MANAGER: GUID = GUID::from_u128(0xba126ad1_2166_11d1_b1d0_00805fc1270e);

/// One connection's `NETCON_PROPERTIES`, copied (and freed as `NcFreeNetconProperties` does).
struct Props {
    guid: GUID,
    name: String,
    device: String,
    status: NETCON_STATUS,
    media: NETCON_MEDIATYPE,
}

fn props_of(c: &INetConnection) -> Option<Props> {
    use windows::Win32::System::Com::CoTaskMemFree;
    let p = unsafe { c.GetProperties() }.ok()?;
    let r = unsafe { p.as_ref() }?;
    let props = Props {
        guid: r.guidId,
        name: unsafe { r.pszwName.to_string() }.unwrap_or_default(),
        device: unsafe { r.pszwDeviceName.to_string() }.unwrap_or_default(),
        status: r.Status,
        media: r.MediaType,
    };
    unsafe {
        CoTaskMemFree(Some(r.pszwName.0 as _));
        CoTaskMemFree(Some(r.pszwDeviceName.0 as _));
        CoTaskMemFree(Some(p as _));
    }
    Some(props)
}

/// Every connection the folder lists (the caller's thread has COM).
fn every_connection() -> windows::core::Result<Vec<(INetConnection, Props)>> {
    let manager: INetConnectionManager = unsafe { CoCreateInstance(&CONNECTION_MANAGER, None, CLSCTX_ALL)? };
    let walker = unsafe { manager.EnumConnections(NCME_DEFAULT)? };
    let mut out = Vec::new();
    loop {
        let mut item = [None];
        let mut fetched = 0u32;
        let got = unsafe { walker.Next(&mut item, &mut fetched) };
        if fetched == 0 {
            break;
        }
        if let Some(c) = item[0].take() {
            if let Some(p) = props_of(&c) {
                out.push((c, p));
            }
        }
        if got.is_err() {
            break;
        }
    }
    Ok(out)
}

fn connection_name(guid: &GUID) -> Result<String, String> {
    let all = every_connection().map_err(|e| format!("connections: {e}"))?;
    all.into_iter()
        .find(|(_, p)| p.guid == *guid)
        .map(|(_, p)| p.name)
        .ok_or_else(|| loc::t("підключення не знайдено", "connection not found").into())
}

fn find_connection(guid: &GUID) -> Result<INetConnection, String> {
    let all = every_connection().map_err(|e| format!("connections: {e}"))?;
    all.into_iter()
        .find(|(_, p)| p.guid == *guid)
        .map(|(c, _)| c)
        .ok_or_else(|| loc::t("підключення не знайдено", "connection not found").into())
}

/// Everything the page shows (blocking: COM + IP Helper — off the UI thread).
pub fn snapshot() -> Snapshot {
    com_init();
    let details = adapter_details();
    let all = match every_connection() {
        Ok(x) => x,
        Err(err) => {
            logutil::error(&format!("net: connections {err}"));
            return Snapshot { connections: Vec::new(), error: Some(err.to_string()) };
        }
    };
    let mut connections = Vec::new();
    for (_, p) in all {
        let detail = details.iter().find(|(g, _)| *g == p.guid).map(|(_, d)| d.clone());
        let mut media = media_of(p.media);
        if detail.as_ref().is_some_and(|d| d.wireless) {
            media = Media::Wireless;
        }
        let adapter = matches!(media, Media::Lan | Media::Wireless | Media::Bridge | Media::Other);
        connections.push(Connection {
            guid: p.guid,
            name: p.name,
            device: p.device,
            media,
            state: state_of(p.status, adapter),
            details: detail,
        });
    }
    // Working ones first, then by name (the folder sorts by name).
    connections.sort_by_key(|c| (c.state != State::Connected, c.name.to_lowercase()));
    Snapshot { connections, error: None }
}

// ---- live refresh ----

static WATCH: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

/// Call `changed` on any IP interface change (added, removed, connected, addresses). Once
/// per process; the subscription lives as long as it.
pub fn watch(changed: impl Fn() + Send + Sync + 'static) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::NetworkManagement::IpHelper::{NotifyIpInterfaceChange, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE};
    use windows::Win32::Networking::WinSock::AF_UNSPEC;
    if WATCH.set(Box::new(changed)).is_err() {
        return;
    }
    unsafe extern "system" fn on_change(_: *const core::ffi::c_void, _: *const MIB_IPINTERFACE_ROW, _: MIB_NOTIFICATION_TYPE) {
        if let Some(changed) = WATCH.get() {
            changed();
        }
    }
    let mut handle = HANDLE::default();
    let got = unsafe { NotifyIpInterfaceChange(AF_UNSPEC, Some(on_change), None, false, &mut handle) };
    logutil::info(&format!("net: interface watch {got:?}"));
}

// ---- changes (administrator) ----

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ipv4Config {
    Dhcp,
    Static { address: Ipv4Addr, mask: Ipv4Addr, gateway: Option<Ipv4Addr> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DnsConfig {
    Dhcp,
    Static(Vec<IpAddr>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetOp {
    Enable(GUID),
    Disable(GUID),
    Rename(GUID, String),
    /// By interface index (netsh takes it as the name).
    Ipv4(u32, Ipv4Config),
    Dns(u32, DnsConfig),
}

fn hex_utf16(text: &str) -> String {
    text.encode_utf16().map(|u| format!("{u:04x}")).collect()
}

fn unhex_utf16(hex: &str) -> Option<String> {
    if hex.len() % 4 != 0 {
        return None;
    }
    let units: Option<Vec<u16>> = (0..hex.len()).step_by(4).map(|i| u16::from_str_radix(hex.get(i..i + 4)?, 16).ok()).collect();
    String::from_utf16(&units?).ok()
}

impl NetOp {
    /// One command-line token (no spaces or quotes: a name goes as hex UTF-16).
    pub fn token(&self) -> String {
        match self {
            NetOp::Enable(g) => format!("enable={}", guid_text(g)),
            NetOp::Disable(g) => format!("disable={}", guid_text(g)),
            NetOp::Rename(g, name) => format!("rename={}:{}", guid_text(g), hex_utf16(name)),
            NetOp::Ipv4(i, Ipv4Config::Dhcp) => format!("ipv4={i}:dhcp"),
            NetOp::Ipv4(i, Ipv4Config::Static { address, mask, gateway }) => match gateway {
                Some(gw) => format!("ipv4={i}:{address}:{mask}:{gw}"),
                None => format!("ipv4={i}:{address}:{mask}"),
            },
            NetOp::Dns(i, DnsConfig::Dhcp) => format!("dns={i}:dhcp"),
            NetOp::Dns(i, DnsConfig::Static(list)) => {
                format!("dns={i}:{}", list.iter().map(|ip| ip.to_string()).collect::<Vec<_>>().join(","))
            }
        }
    }

    pub fn parse(token: &str) -> Option<NetOp> {
        let (name, value) = token.split_once('=')?;
        Some(match name {
            "enable" => NetOp::Enable(parse_guid(value)?),
            "disable" => NetOp::Disable(parse_guid(value)?),
            "rename" => {
                let (g, hex) = value.split_once("}:")?;
                NetOp::Rename(parse_guid(g)?, unhex_utf16(hex)?)
            }
            "ipv4" => {
                let mut parts = value.split(':');
                let index = parts.next()?.parse().ok()?;
                let rest: Vec<&str> = parts.collect();
                let config = match rest.as_slice() {
                    ["dhcp"] => Ipv4Config::Dhcp,
                    [a, m] => Ipv4Config::Static { address: a.parse().ok()?, mask: m.parse().ok()?, gateway: None },
                    [a, m, g] => Ipv4Config::Static { address: a.parse().ok()?, mask: m.parse().ok()?, gateway: Some(g.parse().ok()?) },
                    _ => return None,
                };
                NetOp::Ipv4(index, config)
            }
            "dns" => {
                let (index, list) = value.split_once(':')?;
                let index = index.parse().ok()?;
                if list == "dhcp" {
                    NetOp::Dns(index, DnsConfig::Dhcp)
                } else {
                    let ips: Option<Vec<IpAddr>> = list.split(',').map(|ip| ip.parse().ok()).collect();
                    NetOp::Dns(index, DnsConfig::Static(ips?))
                }
            }
            _ => return None,
        })
    }
}

fn netsh(args: &[String]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // As typed (`name="Ethernet 2"`): netsh splits its own command line, and Rust's quoting
    // of a whole `name=…` argument is not what it reads.
    let line = args.join(" ");
    let out = std::process::Command::new("netsh.exe")
        .raw_arg(&line)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let text = oem_text(&out.stdout).trim().to_string();
        Err(format!("netsh {}: {}", args.first().map(String::as_str).unwrap_or(""), text))
    }
}

/// Console output in the OEM code page (netsh's Ukrainian is cp866, not UTF-8).
fn oem_text(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    if bytes.is_empty() {
        return String::new();
    }
    let mut wide = vec![0u16; bytes.len()];
    let n = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide)) };
    String::from_utf16_lossy(&wide[..n.max(0) as usize])
}

/// A connection name for netsh: in quotes, so none inside (Windows refuses them in names).
fn quoted_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name.contains('"') || name.chars().any(char::is_control) {
        return Err(loc::t("Неприпустима назва підключення.", "Invalid connection name.").into());
    }
    Ok(format!("\"{name}\""))
}

/// netsh's line for enable / disable / rename of the connection named `current`.
pub fn netsh_interface_args(op: &NetOp, current: &str) -> Result<Vec<String>, String> {
    let name = format!("name={}", quoted_name(current)?);
    let mut args = vec!["interface".to_string(), "set".into(), "interface".into(), name];
    match op {
        NetOp::Enable(_) => args.push("admin=enabled".into()),
        NetOp::Disable(_) => args.push("admin=disabled".into()),
        NetOp::Rename(_, new) => args.push(format!("newname={}", quoted_name(new)?)),
        _ => return Err("not an interface op".into()),
    }
    Ok(args)
}

/// netsh's argument list for an IPv4 / DNS op.
pub fn netsh_args(op: &NetOp) -> Vec<Vec<String>> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match op {
        NetOp::Ipv4(i, Ipv4Config::Dhcp) => {
            vec![s(&["interface", "ipv4", "set", "address", &format!("name={i}"), "source=dhcp"])]
        }
        NetOp::Ipv4(i, Ipv4Config::Static { address, mask, gateway }) => {
            let mut a = s(&["interface", "ipv4", "set", "address", &format!("name={i}"), "source=static"]);
            a.push(format!("address={address}"));
            a.push(format!("mask={mask}"));
            a.push(match gateway {
                Some(gw) => format!("gateway={gw}"),
                None => "gateway=none".into(),
            });
            vec![a]
        }
        NetOp::Dns(i, DnsConfig::Dhcp) => vec![
            s(&["interface", "ipv4", "set", "dnsservers", &format!("name={i}"), "source=dhcp"]),
            s(&["interface", "ipv6", "set", "dnsservers", &format!("name={i}"), "source=dhcp"]),
        ],
        NetOp::Dns(i, DnsConfig::Static(list)) => {
            let mut cmds = Vec::new();
            for (family, v6) in [("ipv4", false), ("ipv6", true)] {
                let ips: Vec<&IpAddr> = list.iter().filter(|ip| ip.is_ipv6() == v6).collect();
                if ips.is_empty() {
                    continue;
                }
                for (n, ip) in ips.iter().enumerate() {
                    if n == 0 {
                        cmds.push(s(&["interface", family, "set", "dnsservers", &format!("name={i}"), "source=static", &format!("address={ip}"), "register=primary", "validate=no"]));
                    } else {
                        cmds.push(s(&["interface", family, "add", "dnsservers", &format!("name={i}"), &format!("address={ip}"), &format!("index={}", n + 1), "validate=no"]));
                    }
                }
            }
            cmds
        }
        _ => Vec::new(),
    }
}

/// Apply one op in this process (an elevated one for most).
fn apply_here(op: &NetOp) -> Result<(), String> {
    com_init();
    match op {
        // `INetConnection::Connect / Disconnect / Rename` answer «requires elevation»
        // (0x800702E4) even in an elevated process (checked on 26200): netsh does it.
        NetOp::Enable(g) | NetOp::Disable(g) | NetOp::Rename(g, _) => {
            let current = connection_name(g)?;
            let args = netsh_interface_args(op, &current)?;
            netsh(&args).or_else(|err| {
                // The connection manager as the fallback (a VPN entry netsh does not know).
                let c = find_connection(g)?;
                let got = unsafe {
                    match op {
                        NetOp::Enable(_) => c.Connect(),
                        NetOp::Disable(_) => c.Disconnect(),
                        NetOp::Rename(_, name) => {
                            let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
                            c.Rename(PCWSTR(w.as_ptr()))
                        }
                        _ => Ok(()),
                    }
                };
                got.map_err(|e| format!("{err}; {e}"))
            })
        }
        NetOp::Ipv4(..) | NetOp::Dns(..) => {
            for args in netsh_args(op) {
                netsh(&args)?;
            }
            Ok(())
        }
    }
}

/// `liteshell.exe --net-admin <op>…` (elevated): apply and exit. 0 = all applied.
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    logutil::info(&format!("net helper: elevated={}", process_elevated()));
    let mut code = 0;
    for token in tokens {
        match NetOp::parse(token) {
            Some(op) => {
                let got = apply_here(&op);
                logutil::info(&format!("net helper: {token} → {got:?}"));
                if got.is_err() {
                    code = 1;
                }
            }
            None => {
                logutil::error(&format!("net helper: bad op {token}"));
                code = 2;
            }
        }
    }
    code
}

pub(crate) fn process_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Apply ops: a rename is tried here first (allowed to Network Configuration Operators),
/// the rest in one UAC run of the helper. Blocking — off the UI thread.
pub fn apply_admin(ops: &[NetOp]) -> Result<(), String> {
    if let [op @ NetOp::Rename(..)] = ops {
        if apply_here(op).is_ok() {
            return Ok(());
        }
    }
    let params = std::iter::once("--net-admin".to_string()).chain(ops.iter().map(NetOp::token)).collect::<Vec<_>>().join(" ");
    crate::power_page::run_elevated(&params)
}

// ---- the IP settings form ----

/// A mask as `255.255.255.0` or a prefix length (`24`); contiguous only.
pub fn parse_mask(text: &str) -> Option<Ipv4Addr> {
    let text = text.trim().trim_start_matches('/');
    if let Ok(prefix) = text.parse::<u8>() {
        return (prefix <= 32).then(|| prefix_mask(prefix));
    }
    let mask: Ipv4Addr = text.parse().ok()?;
    let bits = u32::from(mask);
    (bits.leading_ones() + bits.trailing_zeros() == 32).then_some(mask)
}

/// The manual IPv4 fields → a config (`Err` = what to tell the user).
pub fn parse_ipv4_form(address: &str, mask: &str, gateway: &str) -> Result<Ipv4Config, String> {
    let address: Ipv4Addr = address.trim().parse().map_err(|_| loc::t("Неправильна IP-адреса.", "Invalid IP address.").to_string())?;
    if address.is_unspecified() || address.is_broadcast() || address.is_multicast() {
        return Err(loc::t("Неправильна IP-адреса.", "Invalid IP address.").into());
    }
    let mask = parse_mask(mask).filter(|m| !m.is_unspecified()).ok_or_else(|| loc::t("Неправильна маска підмережі.", "Invalid subnet mask.").to_string())?;
    let gateway = match gateway.trim() {
        "" => None,
        g => {
            let g: Ipv4Addr = g.parse().map_err(|_| loc::t("Неправильний шлюз.", "Invalid gateway.").to_string())?;
            let m = u32::from(mask);
            if u32::from(g) & m != u32::from(address) & m {
                return Err(loc::t("Шлюз не в підмережі цієї адреси.", "The gateway is not in this address's subnet.").into());
            }
            Some(g)
        }
    };
    Ok(Ipv4Config::Static { address, mask, gateway })
}

/// The manual DNS fields (empty ones skipped; at least one).
pub fn parse_dns_form(servers: &[&str]) -> Result<DnsConfig, String> {
    let mut list = Vec::new();
    for s in servers.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        list.push(s.parse::<IpAddr>().map_err(|_| loc::owned(format!("Неправильна адреса DNS: {s}"), format!("Invalid DNS address: {s}")))?);
    }
    if list.is_empty() {
        return Err(loc::t("Вкажіть хоча б один DNS-сервер.", "Enter at least one DNS server.").into());
    }
    Ok(DnsConfig::Static(list))
}

// ---- VPN / dial-up (no administrator) ----

/// Connect a VPN / dial-up entry with Windows' own dialog (`rasphone`, no Explorer).
pub fn dial(name: &str) {
    crate::taskbar::open_cmd("rasphone.exe", &format!("-d \"{}\"", name.replace('"', "")));
}

pub fn hang_up(name: &str) {
    crate::taskbar::open_cmd("rasdial.exe", &format!("\"{}\" /disconnect", name.replace('"', "")));
}

/// Text for «Копіювати відомості».
pub fn details_text(c: &Connection) -> String {
    let mut lines = vec![
        format!("{}: {}", c.name, state_label(c.state)),
        format!("{}: {}", loc::t("Пристрій", "Device"), c.device),
    ];
    if let Some(d) = &c.details {
        let mut push = |label: &str, value: String| {
            if !value.is_empty() {
                lines.push(format!("{label}: {value}"));
            }
        };
        push(loc::t("Фізична адреса", "Physical address"), d.mac.clone());
        if d.speed > 0 {
            push(loc::t("Швидкість", "Speed"), speed_label(d.speed));
        }
        push("IPv4", d.ipv4.join(", "));
        push("IPv6", d.ipv6.join(", "));
        push(loc::t("Шлюз", "Gateway"), d.gateways.join(", "));
        push("DNS", d.dns.join(", "));
        push("DHCP", if d.dhcp { d.dhcp_server.clone().unwrap_or_else(|| loc::t("так", "yes").into()) } else { loc::t("ні", "no").into() });
        push(loc::t("DNS-суфікс", "DNS suffix"), d.dns_suffix.clone());
    }
    lines.join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_round_trip() {
        let g = GUID::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0);
        let ops = [
            NetOp::Enable(g),
            NetOp::Disable(g),
            NetOp::Rename(g, "Мій \"Ethernet\" 2".into()),
            NetOp::Ipv4(12, Ipv4Config::Dhcp),
            NetOp::Ipv4(12, Ipv4Config::Static { address: "192.168.1.5".parse().unwrap(), mask: "255.255.255.0".parse().unwrap(), gateway: Some("192.168.1.1".parse().unwrap()) }),
            NetOp::Ipv4(3, Ipv4Config::Static { address: "10.0.0.2".parse().unwrap(), mask: "255.0.0.0".parse().unwrap(), gateway: None }),
            NetOp::Dns(12, DnsConfig::Dhcp),
            NetOp::Dns(12, DnsConfig::Static(vec!["1.1.1.1".parse().unwrap(), "2606:4700:4700::1111".parse().unwrap()])),
        ];
        for op in ops {
            let token = op.token();
            assert!(!token.contains(' ') && !token.contains('"'), "{token}");
            assert_eq!(NetOp::parse(&token), Some(op), "{token}");
        }
        assert_eq!(NetOp::parse("ipv4=1:1.2.3.4; calc"), None);
        assert_eq!(NetOp::parse("dns=1:8.8.8.8,&calc"), None);
    }

    #[test]
    fn netsh_interface_lines() {
        let g = GUID::zeroed();
        assert_eq!(
            netsh_interface_args(&NetOp::Disable(g), "Підключення через мережу Bluetooth").unwrap().join(" "),
            "interface set interface name=\"Підключення через мережу Bluetooth\" admin=disabled"
        );
        assert_eq!(
            netsh_interface_args(&NetOp::Rename(g, "BT".into()), "Ethernet 2").unwrap().join(" "),
            "interface set interface name=\"Ethernet 2\" newname=\"BT\""
        );
        assert!(netsh_interface_args(&NetOp::Rename(g, "a\" admin=disabled".into()), "Ethernet").is_err());
    }

    #[test]
    fn netsh_dns_lines() {
        let cmds = netsh_args(&NetOp::Dns(7, DnsConfig::Static(vec!["8.8.8.8".parse().unwrap(), "1.1.1.1".parse().unwrap()])));
        assert_eq!(cmds.len(), 2);
        assert!(cmds[0].contains(&"address=8.8.8.8".to_string()) && cmds[0].contains(&"set".to_string()));
        assert!(cmds[1].contains(&"index=2".to_string()) && cmds[1].contains(&"add".to_string()));
    }

    #[test]
    fn labels() {
        assert_eq!(prefix_mask(24), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(prefix_mask(0), Ipv4Addr::new(0, 0, 0, 0));
        assert_eq!(prefix_mask(32), Ipv4Addr::new(255, 255, 255, 255));
        assert!(speed_label(1_000_000_000).starts_with("1 "));
        assert!(speed_label(866_700_000).starts_with("866.7 "));
        assert!(bytes_label(1536).starts_with("1.5 "));
    }

    #[test]
    fn ip_form() {
        assert_eq!(parse_mask("24"), Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(parse_mask("255.255.0.0"), Some(Ipv4Addr::new(255, 255, 0, 0)));
        assert_eq!(parse_mask("255.0.255.0"), None);
        assert_eq!(parse_mask("33"), None);
        assert!(matches!(parse_ipv4_form("192.168.1.5", "24", "192.168.1.1"), Ok(Ipv4Config::Static { gateway: Some(_), .. })));
        assert!(matches!(parse_ipv4_form("192.168.1.5", "255.255.255.0", ""), Ok(Ipv4Config::Static { gateway: None, .. })));
        assert!(parse_ipv4_form("192.168.1.5", "24", "10.0.0.1").is_err());
        assert!(parse_ipv4_form("192.168.1", "24", "").is_err());
        assert!(parse_ipv4_form("0.0.0.0", "24", "").is_err());
        assert_eq!(parse_dns_form(&["1.1.1.1", " "]), Ok(DnsConfig::Static(vec!["1.1.1.1".parse().unwrap()])));
        assert!(parse_dns_form(&["", ""]).is_err());
        assert!(parse_dns_form(&["8.8.8"]).is_err());
    }

    #[test]
    #[ignore = "reads this machine's connections"]
    fn live_snapshot() {
        let snap = snapshot();
        assert!(snap.error.is_none(), "{:?}", snap.error);
        for c in &snap.connections {
            println!("{:?} {:?} {} | {} | {:?}", c.media, c.state, c.name, c.device, c.details.as_ref().map(|d| (&d.ipv4, &d.dns, d.if_index, d.speed)));
        }
        assert!(!snap.connections.is_empty());
    }
}
