//! Wi-Fi / Bluetooth status. Flyouts list SSIDs / radio; missing APIs must not panic.
//! New WPA2-PSK networks: password prompt → `WlanSetProfile` → connect.

use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothAuthenticateDeviceEx, BluetoothEnableIncomingConnections, BluetoothEnumerateInstalledServices,
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindFirstRadio,
    BluetoothFindNextDevice, BluetoothFindRadioClose, BluetoothGetDeviceInfo, BluetoothGetRadioInfo,
    BluetoothIsConnectable, BluetoothSetServiceState, BLUETOOTH_ADDRESS, BLUETOOTH_ADDRESS_0,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
    BLUETOOTH_RADIO_INFO, BLUETOOTH_SERVICE_DISABLE, BLUETOOTH_SERVICE_ENABLE,
    MITMProtectionNotRequiredBonding,
};
use windows::Win32::Foundation::{CloseHandle, FALSE, HANDLE, TRUE};
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, dot11_radio_state_off, dot11_radio_state_on, wlan_connection_mode_profile,
    wlan_intf_opcode_current_connection, wlan_intf_opcode_radio_state, wlan_interface_state_connected,
    WlanCloseHandle, WlanConnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList,
    WlanOpenHandle, WlanQueryInterface, WlanScan, WlanSetInterface, WlanSetProfile, DOT11_SSID,
    WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
    WLAN_AVAILABLE_NETWORK_LIST, WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS,
    WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_PHY_RADIO_STATE, WLAN_RADIO_STATE,
};

use crate::logutil;

#[derive(Clone, Debug)]
pub struct StatusChips {
    pub wifi_connected: bool,
    pub wifi_ssid: Option<String>,
    pub wifi_radio_on: bool,
    pub bluetooth_present: bool,
    pub bluetooth_connectable: bool,
    pub battery: BatteryState,
}

impl Default for StatusChips {
    fn default() -> Self {
        Self {
            wifi_connected: false,
            wifi_ssid: None,
            wifi_radio_on: false,
            bluetooth_present: false,
            bluetooth_connectable: false,
            battery: BatteryState::default(),
        }
    }
}

/// `GetSystemPowerStatus`. `present` is false when Windows reports no system battery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryState {
    pub present: bool,
    pub percent: Option<u8>,
    pub charging: bool,
    pub on_ac: bool,
    pub seconds_remaining: Option<u32>,
}

impl Default for BatteryState {
    fn default() -> Self {
        Self {
            present: false,
            percent: None,
            charging: false,
            on_ac: false,
            seconds_remaining: None,
        }
    }
}

const BATTERY_FLAG_CHARGING: u8 = 8;
const BATTERY_FLAG_NO_SYSTEM_BATTERY: u8 = 128;
const BATTERY_FLAG_UNKNOWN: u8 = 255;
const BATTERY_PERCENT_UNKNOWN: u8 = 255;
const BATTERY_LIFE_UNKNOWN: u32 = u32::MAX;
const AC_LINE_ONLINE: u8 = 1;

#[derive(Clone, Debug)]
pub struct WifiNetwork {
    pub ssid: String,
    pub profile: String,
    pub signal: u32,
    pub connected: bool,
    pub can_connect: bool,
    pub guid: GUID,
}

pub fn probe() -> StatusChips {
    let mut chips = StatusChips::default();
    let radio = probe_wifi_radio();
    chips.wifi_radio_on = radio.software_on && radio.hardware_on;
    if let Some(ssid) = probe_wifi_ssid() {
        chips.wifi_connected = true;
        chips.wifi_ssid = Some(ssid);
    }
    let (present, connectable, _name) = probe_bluetooth();
    chips.bluetooth_present = present;
    chips.bluetooth_connectable = connectable;
    chips.battery = read_battery();
    chips
}

pub fn read_battery() -> BatteryState {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    unsafe {
        let mut raw = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut raw).is_err() {
            return BatteryState::default();
        }
        let flag = raw.BatteryFlag;
        let present = flag != BATTERY_FLAG_NO_SYSTEM_BATTERY && flag != BATTERY_FLAG_UNKNOWN;
        let percent = if raw.BatteryLifePercent <= 100 {
            Some(raw.BatteryLifePercent)
        } else if raw.BatteryLifePercent == BATTERY_PERCENT_UNKNOWN {
            None
        } else {
            None
        };
        let seconds_remaining = if raw.BatteryLifeTime == BATTERY_LIFE_UNKNOWN {
            None
        } else {
            Some(raw.BatteryLifeTime)
        };
        BatteryState {
            present,
            percent,
            charging: flag & BATTERY_FLAG_CHARGING != 0,
            on_ac: raw.ACLineStatus == AC_LINE_ONLINE,
            seconds_remaining,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorBrightness {
    pub min: u32,
    pub max: u32,
    pub current: u32,
}

impl MonitorBrightness {
    pub fn percent(self) -> u8 {
        crate::bar_logic::brightness_percent(self.current, self.min, self.max)
    }
}

pub fn read_brightness() -> Option<MonitorBrightness> {
    with_physical_monitor(|handle| unsafe {
        let mut min = 0u32;
        let mut current = 0u32;
        let mut max = 0u32;
        let ok = windows::Win32::Devices::Display::GetMonitorBrightness(
            handle, &mut min, &mut current, &mut max,
        );
        if ok == 0 || max < min {
            None
        } else {
            Some(MonitorBrightness { min, max, current })
        }
    })
}

pub fn set_brightness_percent(percent: u8) -> Option<MonitorBrightness> {
    let known = read_brightness()?;
    let raw = crate::bar_logic::brightness_raw(percent, known.min, known.max);
    with_physical_monitor(|handle| unsafe {
        let ok = windows::Win32::Devices::Display::SetMonitorBrightness(handle, raw);
        (ok != 0).then_some(())
    })?;
    read_brightness()
}

fn with_physical_monitor<T>(f: impl FnOnce(windows::Win32::Foundation::HANDLE) -> Option<T>) -> Option<T> {
    use windows::Win32::Devices::Display::{
        DestroyPhysicalMonitors, GetNumberOfPhysicalMonitorsFromHMONITOR,
        GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR,
    };
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut count = 0u32;
        GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count).ok()?;
        if count == 0 {
            return None;
        }
        let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
        if GetPhysicalMonitorsFromHMONITOR(monitor, &mut monitors).is_err() {
            return None;
        }
        let result = f(monitors[0].hPhysicalMonitor);
        let _ = DestroyPhysicalMonitors(&monitors);
        result
    }
}

#[derive(Clone, Debug, Default)]
pub struct WifiSnapshot {
    pub networks: Vec<WifiNetwork>,
    pub error: Option<String>,
    pub radio_on: bool,
    pub hardware_on: bool,
    pub connected_ssid: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct WifiRadio {
    pub software_on: bool,
    pub hardware_on: bool,
}

pub fn list_wifi() -> WifiSnapshot {
    list_wifi_ex(true)
}

pub fn poll_wifi() -> WifiSnapshot {
    list_wifi_ex(false)
}

fn list_wifi_ex(scan: bool) -> WifiSnapshot {
    unsafe {
        match open_wlan_interfaces() {
            Err(err) => {
                logutil::info(&format!("wifi list aborted: {err}"));
                return WifiSnapshot {
                    networks: Vec::new(),
                    error: Some(err),
                    ..Default::default()
                };
            }
            Ok((handle, infos)) => {
                if infos.is_empty() {
                    let _ = WlanCloseHandle(handle, None);
                    logutil::info("wifi: WlanEnumInterfaces returned 0 adapters");
                    return WifiSnapshot {
                        networks: Vec::new(),
                        error: Some("no Wi-Fi interface".into()),
                        ..Default::default()
                    };
                }
                let radio = query_radio(handle, &infos[0].InterfaceGuid);
                let connected_ssid = current_ssid(handle, &infos);
                if scan && radio.software_on && radio.hardware_on {
                    for info in &infos {
                        let scan = WlanScan(handle, &info.InterfaceGuid, None, None, None);
                        if scan != 0 {
                            logutil::info(&wlan_status_text(scan, "WlanScan"));
                        }
                    }
                }
                let mut networks: Vec<WifiNetwork> = Vec::new();
                let mut last_list_err: Option<String> = None;
                for info in infos {
                    let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
                    let status = WlanGetAvailableNetworkList(
                        handle,
                        &info.InterfaceGuid,
                        0x2,
                        None,
                        &mut list,
                    );
                    if status != 0 || list.is_null() {
                        let msg = wlan_status_text(status, "WlanGetAvailableNetworkList");
                        logutil::info(&msg);
                        last_list_err = Some(msg);
                        continue;
                    }
                    let count = (*list).dwNumberOfItems;
                    let first = (*list).Network.as_ptr();
                    for index in 0..count {
                        let net: WLAN_AVAILABLE_NETWORK = *first.add(index as usize);
                        let ssid = crate_ssid(&net.dot11Ssid).unwrap_or_default();
                        if ssid.is_empty() {
                            continue;
                        }
                        let profile = utf16z(&net.strProfileName).unwrap_or_default();
                        let connected = net.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
                        let has_profile = net.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0
                            || !profile.is_empty();
                        if let Some(existing) = networks.iter_mut().find(|item| item.ssid == ssid)
                        {
                            existing.signal = existing.signal.max(net.wlanSignalQuality);
                            existing.connected |= connected;
                            existing.can_connect |= has_profile;
                            if existing.profile.is_empty() {
                                existing.profile = profile;
                            }
                            continue;
                        }
                        networks.push(WifiNetwork {
                            ssid,
                            profile,
                            signal: net.wlanSignalQuality,
                            connected,
                            can_connect: has_profile,
                            guid: info.InterfaceGuid,
                        });
                    }
                    WlanFreeMemory(list as *const core::ffi::c_void);
                }
                let _ = WlanCloseHandle(handle, None);
                networks.sort_by(|a, b| b.signal.cmp(&a.signal));
                let error = if networks.is_empty() {
                    Some(if !radio.hardware_on {
                        "hardware radio off (airplane mode?)".into()
                    } else if !radio.software_on {
                        "Wi-Fi radio off".into()
                    } else {
                        last_list_err
                            .unwrap_or_else(|| "no networks (empty scan)".into())
                    })
                } else {
                    None
                };
                WifiSnapshot {
                    networks,
                    error,
                    radio_on: radio.software_on,
                    hardware_on: radio.hardware_on,
                    connected_ssid,
                }
            }
        }
    }
}

pub fn set_wifi_radio(on: bool) -> Result<(), String> {
    unsafe {
        let (handle, infos) = open_wlan_interfaces()?;
        if infos.is_empty() {
            let _ = WlanCloseHandle(handle, None);
            return Err("no Wi-Fi interface".into());
        }
        let desired = if on {
            dot11_radio_state_on
        } else {
            dot11_radio_state_off
        };
        let mut last_err: Option<String> = None;
        let mut any_ok = false;
        for info in &infos {
            let phys = radio_phys(handle, &info.InterfaceGuid);
            let targets = if phys.is_empty() {
                vec![WLAN_PHY_RADIO_STATE {
                    dwPhyIndex: 0,
                    dot11SoftwareRadioState: desired,
                    dot11HardwareRadioState: desired,
                }]
            } else {
                phys.into_iter()
                    .map(|mut phy| {
                        phy.dot11SoftwareRadioState = desired;
                        phy
                    })
                    .collect()
            };
            for phy in targets {
                let status = WlanSetInterface(
                    handle,
                    &info.InterfaceGuid,
                    wlan_intf_opcode_radio_state,
                    std::mem::size_of::<WLAN_PHY_RADIO_STATE>() as u32,
                    &phy as *const WLAN_PHY_RADIO_STATE as *const core::ffi::c_void,
                    None,
                );
                if status == 0 {
                    any_ok = true;
                } else {
                    let msg = wlan_status_text(status, "WlanSetInterface radio_state");
                    logutil::info(&msg);
                    last_err = Some(msg);
                }
            }
            if on {
                let scan = WlanScan(handle, &info.InterfaceGuid, None, None, None);
                if scan != 0 {
                    logutil::info(&wlan_status_text(scan, "WlanScan"));
                }
            }
        }
        let _ = WlanCloseHandle(handle, None);
        if any_ok {
            Ok(())
        } else {
            Err(last_err.unwrap_or_else(|| "WlanSetInterface failed".into()))
        }
    }
}

pub fn refresh_wifi() -> WifiSnapshot {
    list_wifi_ex(true)
}

pub fn connect_profile(guid: GUID, profile: &str) -> bool {
    if profile.is_empty() {
        return false;
    }
    let mut wide: Vec<u16> = profile.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut handle) != 0 {
            return false;
        }
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(wide.as_mut_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        };
        let status = WlanConnect(handle, &guid, &params, None);
        let _ = WlanCloseHandle(handle, None);
        status == 0
    }
}

/// Create a per-user WPA2-PSK profile for `ssid` and connect.
pub fn connect_with_passphrase(guid: GUID, ssid: &str, passphrase: &str) -> Result<(), String> {
    let ssid = ssid.trim();
    let passphrase = passphrase.trim();
    if ssid.is_empty() {
        return Err("empty SSID".into());
    }
    if passphrase.len() < 8 || passphrase.len() > 63 {
        return Err("passphrase must be 8–63 characters".into());
    }
    let xml = wpa2_psk_profile_xml(ssid, passphrase);
    let xml_wide: Vec<u16> = xml.encode_utf16().chain(std::iter::once(0)).collect();
    let mut name_wide: Vec<u16> = ssid.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut handle) != 0 {
            return Err("WlanOpenHandle failed".into());
        }
        let mut reason = 0u32;
        let set = WlanSetProfile(
            handle,
            &guid,
            0,
            PCWSTR(xml_wide.as_ptr()),
            PCWSTR::null(),
            true,
            None,
            &mut reason,
        );
        if set != 0 {
            let _ = WlanCloseHandle(handle, None);
            return Err(format!("WlanSetProfile failed status={set} reason={reason}"));
        }
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(name_wide.as_mut_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        };
        let status = WlanConnect(handle, &guid, &params, None);
        let _ = WlanCloseHandle(handle, None);
        if status == 0 {
            logutil::info(&format!("wifi: connected new profile ssid={ssid}"));
            Ok(())
        } else {
            Err(format!("WlanConnect failed status={status}"))
        }
    }
}

fn wpa2_psk_profile_xml(ssid: &str, passphrase: &str) -> String {
    let ssid_x = xml_escape(ssid);
    let key_x = xml_escape(passphrase);
    format!(
        r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{ssid_x}</name>
  <SSIDConfig><SSID><name>{ssid_x}</name></SSID></SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>auto</connectionMode>
  <MSM><security>
    <authEncryption>
      <authentication>WPA2PSK</authentication>
      <encryption>AES</encryption>
      <useOneX>false</useOneX>
    </authEncryption>
    <sharedKey>
      <keyType>passPhrase</keyType>
      <protected>false</protected>
      <keyMaterial>{key_x}</keyMaterial>
    </sharedKey>
  </security></MSM>
</WLANProfile>"#
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[derive(Clone, Debug)]
pub struct BtDevice {
    pub name: String,
    pub address: String,
    pub connected: bool,
    pub remembered: bool,
}

pub fn list_bluetooth_devices(inquiry: bool) -> Vec<BtDevice> {
    unsafe {
        with_bluetooth_radio(|radio| {
            let mut devices = Vec::new();
            let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
                dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
                fReturnAuthenticated: TRUE,
                fReturnRemembered: TRUE,
                fReturnUnknown: TRUE,
                fReturnConnected: TRUE,
                fIssueInquiry: if inquiry { TRUE } else { FALSE },
                cTimeoutMultiplier: 2,
                hRadio: radio,
            };
            let mut info = BLUETOOTH_DEVICE_INFO {
                dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                ..Default::default()
            };
            let Ok(find) = BluetoothFindFirstDevice(&params, &mut info) else {
                logutil::info("bluetooth: BluetoothFindFirstDevice failed");
                return devices;
            };
            loop {
                let name = utf16z(&info.szName).unwrap_or_else(|| "Bluetooth device".into());
                let addr = format!("{:012X}", info.Address.Anonymous.ullLong);
                devices.push(BtDevice {
                    name,
                    address: addr,
                    connected: info.fConnected.as_bool(),
                    remembered: info.fRemembered.as_bool() || info.fAuthenticated.as_bool(),
                });
                info = BLUETOOTH_DEVICE_INFO {
                    dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                    ..Default::default()
                };
                if BluetoothFindNextDevice(find, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(find);
            devices.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
            devices.dedup_by(|a, b| a.address == b.address);
            devices
        })
        .unwrap_or_default()
    }
}

/// The radio cache (`list_bluetooth_devices(false)`) plus the unpaired devices the last
/// inquiry found: a cache read must not drop what a scan has just shown.
pub fn merge_bt_devices(cached: Vec<BtDevice>, found: &[BtDevice]) -> Vec<BtDevice> {
    let mut devices = cached;
    for device in found {
        if !devices.iter().any(|d| d.address == device.address) {
            devices.push(device.clone());
        }
    }
    devices.sort_by(|a, b| b.connected.cmp(&a.connected).then(a.name.cmp(&b.name)));
    devices
}

pub fn set_bluetooth_connectable(on: bool) -> bool {
    with_bluetooth_radio(|radio| unsafe {
        BluetoothEnableIncomingConnections(Some(radio), on).as_bool()
    })
    .unwrap_or(false)
}

/// Enable installed services (and common profiles) for a remembered device.
pub fn connect_bluetooth_device(address: &str) -> Result<(), String> {
    with_bluetooth_radio(|radio| {
        let mut info = device_info_for_address(radio, address)?;
        set_device_services(radio, &info, true)?;
        unsafe {
            let _ = BluetoothGetDeviceInfo(Some(radio), &mut info);
        }
        if info.fConnected.as_bool() {
            logutil::info(&format!("bluetooth: connected {}", info_name(&info)));
            Ok(())
        } else {
            // Soft success — some profiles connect asynchronously.
            logutil::info(&format!(
                "bluetooth: connect requested {}",
                info_name(&info)
            ));
            Ok(())
        }
    })
    .unwrap_or_else(|| Err("Bluetooth radio not found".into()))
}

pub fn disconnect_bluetooth_device(address: &str) -> Result<(), String> {
    with_bluetooth_radio(|radio| {
        let info = device_info_for_address(radio, address)?;
        set_device_services(radio, &info, false)?;
        logutil::info(&format!("bluetooth: disconnect {}", info_name(&info)));
        Ok(())
    })
    .unwrap_or_else(|| Err("Bluetooth radio not found".into()))
}

/// Pair (authenticate) an available device; shows system UI when needed.
pub fn pair_bluetooth_device(address: &str) -> Result<(), String> {
    with_bluetooth_radio(|radio| {
        let mut info = device_info_for_address(radio, address)?;
        let code = unsafe {
            BluetoothAuthenticateDeviceEx(
                None,
                Some(radio),
                &mut info,
                None,
                MITMProtectionNotRequiredBonding,
            )
        };
        if code == 0 {
            let _ = set_device_services(radio, &info, true);
            logutil::info(&format!("bluetooth: paired {}", info_name(&info)));
            Ok(())
        } else {
            Err(format!("pair failed code={code}"))
        }
    })
    .unwrap_or_else(|| Err("Bluetooth radio not found".into()))
}

fn parse_bt_address(address: &str) -> Result<u64, String> {
    let cleaned: String = address.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if cleaned.is_empty() {
        return Err("empty Bluetooth address".into());
    }
    u64::from_str_radix(&cleaned, 16).map_err(|_| format!("bad Bluetooth address {address}"))
}

fn device_info_for_address(radio: HANDLE, address: &str) -> Result<BLUETOOTH_DEVICE_INFO, String> {
    let ull = parse_bt_address(address)?;
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        Address: BLUETOOTH_ADDRESS {
            Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: ull },
        },
        ..Default::default()
    };
    unsafe {
        let code = BluetoothGetDeviceInfo(Some(radio), &mut info);
        if code != 0 {
            // Inquiry result may not be in the radio cache yet — still usable for Authenticate.
            info.Address = BLUETOOTH_ADDRESS {
                Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: ull },
            };
        }
    }
    Ok(info)
}

fn set_device_services(
    radio: HANDLE,
    info: &BLUETOOTH_DEVICE_INFO,
    enable: bool,
) -> Result<(), String> {
    let flag = if enable {
        BLUETOOTH_SERVICE_ENABLE
    } else {
        BLUETOOTH_SERVICE_DISABLE
    };
    unsafe {
        let mut count = 0u32;
        let _ = BluetoothEnumerateInstalledServices(Some(radio), info, &mut count, None);
        let mut guids = if count > 0 {
            let mut buf = vec![GUID::default(); count as usize];
            let enum_code = BluetoothEnumerateInstalledServices(
                Some(radio),
                info,
                &mut count,
                Some(buf.as_mut_ptr()),
            );
            if enum_code == 0 {
                buf.truncate(count as usize);
                buf
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if guids.is_empty() {
            guids.extend_from_slice(&COMMON_BT_SERVICES);
        }
        let mut any_ok = false;
        for guid in &guids {
            let code = BluetoothSetServiceState(Some(radio), info, guid, flag);
            if code == 0 {
                any_ok = true;
            }
        }
        if any_ok || enable {
            Ok(())
        } else {
            Err("BluetoothSetServiceState failed".into())
        }
    }
}

fn info_name(info: &BLUETOOTH_DEVICE_INFO) -> String {
    utf16z(&info.szName).unwrap_or_else(|| "device".into())
}

/// Common Classic Bluetooth profiles used when EnumerateInstalledServices is empty.
const COMMON_BT_SERVICES: [GUID; 4] = [
    GUID::from_u128(0x0000110b_0000_1000_8000_00805f9b34fb), // Audio Sink
    GUID::from_u128(0x0000111e_0000_1000_8000_00805f9b34fb), // Handsfree
    GUID::from_u128(0x00001108_0000_1000_8000_00805f9b34fb), // Headset
    GUID::from_u128(0x00001124_0000_1000_8000_00805f9b34fb), // HID
];

fn probe_wifi_ssid() -> Option<String> {
    unsafe {
        let Ok((handle, infos)) = open_wlan_interfaces() else {
            return None;
        };
        let found = current_ssid(handle, &infos);
        let _ = WlanCloseHandle(handle, None);
        found
    }
}

fn probe_wifi_radio() -> WifiRadio {
    unsafe {
        let Ok((handle, infos)) = open_wlan_interfaces() else {
            return WifiRadio::default();
        };
        let radio = infos
            .first()
            .map(|info| query_radio(handle, &info.InterfaceGuid))
            .unwrap_or_default();
        let _ = WlanCloseHandle(handle, None);
        radio
    }
}

fn current_ssid(handle: HANDLE, infos: &[WLAN_INTERFACE_INFO]) -> Option<String> {
    unsafe {
        for info in infos {
            if info.isState != wlan_interface_state_connected {
                continue;
            }
            let mut data_size = 0u32;
            let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
            let status = WlanQueryInterface(
                handle,
                &info.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                None,
                &mut data_size,
                &mut data,
                None,
            );
            if status != 0 || data.is_null() {
                continue;
            }
            let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            let ssid = crate_ssid(&attrs.wlanAssociationAttributes.dot11Ssid)
                .or_else(|| utf16z(&attrs.strProfileName));
            WlanFreeMemory(data);
            if let Some(ssid) = ssid.filter(|s| !s.is_empty()) {
                return Some(ssid);
            }
        }
        None
    }
}

fn query_radio(handle: HANDLE, guid: &GUID) -> WifiRadio {
    let phys = radio_phys(handle, guid);
    if phys.is_empty() {
        return WifiRadio {
            software_on: true,
            hardware_on: true,
        };
    }
    WifiRadio {
        software_on: phys
            .iter()
            .any(|phy| phy.dot11SoftwareRadioState == dot11_radio_state_on),
        hardware_on: phys
            .iter()
            .any(|phy| phy.dot11HardwareRadioState == dot11_radio_state_on),
    }
}

fn radio_phys(handle: HANDLE, guid: &GUID) -> Vec<WLAN_PHY_RADIO_STATE> {
    unsafe {
        let mut data_size = 0u32;
        let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
        let status = WlanQueryInterface(
            handle,
            guid,
            wlan_intf_opcode_radio_state,
            None,
            &mut data_size,
            &mut data,
            None,
        );
        if status != 0 || data.is_null() {
            if status != 0 {
                logutil::info(&wlan_status_text(status, "WlanQueryInterface radio_state"));
            }
            return Vec::new();
        }
        let radio = &*(data as *const WLAN_RADIO_STATE);
        let count = radio.dwNumberOfPhys.min(64) as usize;
        let phys = radio.PhyRadioState[..count].to_vec();
        WlanFreeMemory(data);
        phys
    }
}

/// Wi-Fi connect / disconnect / radio / adapter changes mark `bar_events::STATUS` — the
/// bar re-reads the Wi-Fi chip on them instead of polling WLAN every few seconds. The
/// handle stays open for the process (the callback runs on a WLAN service thread).
pub fn watch_wifi() {
    use windows::Win32::NetworkManagement::WiFi::{
        WlanRegisterNotification, WLAN_NOTIFICATION_SOURCE_ACM, WLAN_NOTIFICATION_SOURCE_MSM,
    };
    unsafe {
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        if WlanOpenHandle(2, None, &mut version, &mut handle) != 0 {
            // No WLAN service (no Wi-Fi adapter): nothing to watch.
            return;
        }
        let sources = WLAN_NOTIFICATION_SOURCE_ACM | WLAN_NOTIFICATION_SOURCE_MSM;
        let code = WlanRegisterNotification(handle, sources, true, Some(wlan_changed), None, None, None);
        if code != 0 {
            logutil::info(&wlan_status_text(code, "WlanRegisterNotification"));
            let _ = WlanCloseHandle(handle, None);
        }
    }
}

unsafe extern "system" fn wlan_changed(
    data: *mut windows::Win32::NetworkManagement::WiFi::L2_NOTIFICATION_DATA,
    _context: *mut core::ffi::c_void,
) {
    use windows::Win32::NetworkManagement::WiFi::{wlan_notification_msm_signal_quality_change, WLAN_NOTIFICATION_SOURCE_MSM};
    let Some(data) = (unsafe { data.as_ref() }) else {
        return;
    };
    // Signal quality moves every few seconds; the bar shows no strength.
    if data.NotificationSource == WLAN_NOTIFICATION_SOURCE_MSM
        && data.NotificationCode == wlan_notification_msm_signal_quality_change.0 as u32
    {
        return;
    }
    crate::bar_events::mark(crate::bar_events::STATUS);
}

fn open_wlan_interfaces() -> Result<(HANDLE, Vec<WLAN_INTERFACE_INFO>), String> {
    unsafe {
        let mut version = 0u32;
        let mut handle = HANDLE::default();
        let open = WlanOpenHandle(2, None, &mut version, &mut handle);
        if open != 0 {
            let msg = wlan_status_text(open, "WlanOpenHandle");
            logutil::info(&msg);
            return Err(msg);
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let enumerated = WlanEnumInterfaces(handle, None, &mut list);
        if enumerated != 0 || list.is_null() {
            let msg = wlan_status_text(enumerated, "WlanEnumInterfaces");
            logutil::info(&msg);
            let _ = WlanCloseHandle(handle, None);
            return Err(msg);
        }
        let count = (*list).dwNumberOfItems;
        let first = (*list).InterfaceInfo.as_ptr();
        let mut infos = Vec::new();
        for index in 0..count {
            infos.push(*first.add(index as usize));
        }
        WlanFreeMemory(list as *const core::ffi::c_void);
        Ok((handle, infos))
    }
}

fn wlan_status_text(status: u32, api: &str) -> String {
    let hint = match status {
        5 => "access denied",
        50 => "not supported",
        87 => "invalid parameter",
        1062 => "WLAN service not active",
        0 => "ok",
        _ => "error",
    };
    format!("{api} status={status} ({hint})")
}

fn probe_bluetooth() -> (bool, bool, String) {
    with_bluetooth_radio(|radio| unsafe {
        let connectable = BluetoothIsConnectable(Some(radio)).as_bool();
        let mut info = BLUETOOTH_RADIO_INFO {
            dwSize: std::mem::size_of::<BLUETOOTH_RADIO_INFO>() as u32,
            ..Default::default()
        };
        let name = if BluetoothGetRadioInfo(radio, &mut info) == 0 {
            utf16z(&info.szName).unwrap_or_default()
        } else {
            String::new()
        };
        (true, connectable, name)
    })
    .unwrap_or((false, false, String::new()))
}

fn with_bluetooth_radio<T>(f: impl FnOnce(HANDLE) -> T) -> Option<T> {
    unsafe {
        let params = BLUETOOTH_FIND_RADIO_PARAMS {
            dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
        };
        let mut radio = HANDLE::default();
        let find = BluetoothFindFirstRadio(&params, &mut radio).ok()?;
        let result = f(radio);
        if !radio.is_invalid() {
            let _ = CloseHandle(radio);
        }
        let _ = BluetoothFindRadioClose(find);
        Some(result)
    }
}

fn crate_ssid(ssid: &DOT11_SSID) -> Option<String> {
    let len = ssid.uSSIDLength.min(32) as usize;
    if len == 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&ssid.ucSSID[..len]).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn utf16z(buf: &[u16]) -> Option<String> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}
