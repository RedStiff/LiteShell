//! «Звук» — the playback and recording devices (Core Audio): each one's name, state, level and
//! mute, which is the default (and the default for calls), and making one the default —
//! `IPolicyConfig`, the interface Windows' own Sound dialog uses (not in the SDK). The sound
//! scheme and a device's advanced tabs stay in Windows' dialog (`mmsys.cpl`, no Explorer).

#![allow(non_snake_case)]

use windows::core::{IUnknown, IUnknown_Vtbl, Interface, GUID, PCWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATE_UNPLUGGED,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;

use crate::{loc, logutil, sysutil};

/// `PKEY_Device_FriendlyName` («Динаміки (Realtek(R) Audio)»).
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
/// `PKEY_DeviceInterface_FriendlyName` (the adapter: «Realtek(R) Audio»).
const PKEY_INTERFACE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x026e516e_b814_414b_83cd_856d6fef4822), pid: 2 };

/// `CPolicyConfigClient` and its `IPolicyConfig` (Windows 7 … 11): only `SetDefaultEndpoint`
/// is called; the methods before it are there for the vtable order.
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn GetMixFormat(&self, id: PCWSTR, format: *mut *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn GetDeviceFormat(&self, id: PCWSTR, default: i32, format: *mut *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn ResetDeviceFormat(&self, id: PCWSTR) -> windows::core::HRESULT;
    fn SetDeviceFormat(&self, id: PCWSTR, endpoint: *mut core::ffi::c_void, mix: *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn GetProcessingPeriod(&self, id: PCWSTR, default: i32, def: *mut i64, min: *mut i64) -> windows::core::HRESULT;
    fn SetProcessingPeriod(&self, id: PCWSTR, period: *mut i64) -> windows::core::HRESULT;
    fn GetShareMode(&self, id: PCWSTR, mode: *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn SetShareMode(&self, id: PCWSTR, mode: *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn GetPropertyValue(&self, id: PCWSTR, store: i32, key: *const PROPERTYKEY, value: *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn SetPropertyValue(&self, id: PCWSTR, store: i32, key: *const PROPERTYKEY, value: *mut core::ffi::c_void) -> windows::core::HRESULT;
    fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> windows::core::HRESULT;
    fn SetEndpointVisibility(&self, id: PCWSTR, visible: i32) -> windows::core::HRESULT;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Active,
    Disabled,
    Unplugged,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub adapter: String,
    pub state: State,
    pub default: bool,
    pub default_comms: bool,
    /// 0 … 100 (active devices).
    pub level: Option<u8>,
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub playback: Vec<Device>,
    pub recording: Vec<Device>,
    pub error: Option<String>,
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
}

fn device_id(d: &IMMDevice) -> String {
    unsafe {
        match d.GetId() {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }
            Err(_) => String::new(),
        }
    }
}

fn prop_string(d: &IMMDevice, key: &PROPERTYKEY) -> String {
    unsafe {
        let Ok(store) = d.OpenPropertyStore(STGM_READ) else { return String::new() };
        let Ok(value) = store.GetValue(key) else { return String::new() };
        match PropVariantToStringAlloc(&value) {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }
            Err(_) => String::new(),
        }
    }
}

fn list(e: &IMMDeviceEnumerator, flow: EDataFlow) -> windows::core::Result<Vec<Device>> {
    let default_of = |role: ERole| unsafe { e.GetDefaultAudioEndpoint(flow, role).ok().map(|d| device_id(&d)) };
    let (main, comms) = (default_of(eConsole), default_of(eCommunications));
    let all = unsafe { e.EnumAudioEndpoints(flow, windows::Win32::Media::Audio::DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_DISABLED.0 | DEVICE_STATE_UNPLUGGED.0))? };
    let mut out = Vec::new();
    for i in 0..unsafe { all.GetCount()? } {
        let Ok(d) = (unsafe { all.Item(i) }) else { continue };
        let id = device_id(&d);
        let raw = unsafe { d.GetState().unwrap_or(DEVICE_STATE_ACTIVE) };
        let state = if raw == DEVICE_STATE_DISABLED {
            State::Disabled
        } else if raw == DEVICE_STATE_UNPLUGGED {
            State::Unplugged
        } else {
            State::Active
        };
        let (mut level, mut muted) = (None, false);
        if state == State::Active {
            if let Ok(v) = unsafe { d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) } {
                level = unsafe { v.GetMasterVolumeLevelScalar() }.ok().map(crate::audio::scalar_to_percent);
                muted = unsafe { v.GetMute() }.map(|b| b.as_bool()).unwrap_or(false);
            }
        }
        out.push(Device {
            default: main.as_deref() == Some(id.as_str()),
            default_comms: comms.as_deref() == Some(id.as_str()),
            name: prop_string(&d, &PKEY_DEVICE_FRIENDLY_NAME),
            adapter: prop_string(&d, &PKEY_INTERFACE_FRIENDLY_NAME),
            id,
            state,
            level,
            muted,
        });
    }
    // The working ones first, the default on top.
    out.sort_by_key(|d| (d.state != State::Active, !d.default, d.name.to_lowercase()));
    Ok(out)
}

/// Everything the page shows (blocking — off the UI thread).
pub fn snapshot() -> Snapshot {
    let got = enumerator().and_then(|e| Ok((list(&e, eRender)?, list(&e, eCapture)?)));
    match got {
        Ok((playback, recording)) => Snapshot { playback, recording, error: None },
        Err(err) => {
            logutil::error(&format!("sound: devices {err}"));
            Snapshot { error: Some(err.to_string()), ..Default::default() }
        }
    }
}

fn device(id: &str) -> windows::core::Result<IMMDevice> {
    let w = sysutil::wide(id);
    unsafe { enumerator()?.GetDevice(PCWSTR(w.as_ptr())) }
}

/// The default device for `comms` = calls only, else for everything (console + multimedia
/// + calls, as the Sound dialog's «За замовчуванням» does).
pub fn set_default(id: &str, comms: bool) -> Result<(), String> {
    let policy: IPolicyConfig = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let unknown: IUnknown = CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        unknown.cast().map_err(|e| e.to_string())?
    };
    let w = sysutil::wide(id);
    let roles: &[ERole] = if comms { &[eCommunications] } else { &[eConsole, eMultimedia, eCommunications] };
    for role in roles {
        unsafe { policy.SetDefaultEndpoint(PCWSTR(w.as_ptr()), *role) }.ok().map_err(|e| e.to_string())?;
    }
    logutil::info(&format!("sound: default ({}) → {id}", if comms { "calls" } else { "all" }));
    Ok(())
}

pub fn set_level(id: &str, percent: u8) -> Result<(), String> {
    let d = device(id).map_err(|e| e.to_string())?;
    unsafe {
        let v: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        v.SetMasterVolumeLevelScalar(crate::audio::percent_to_scalar(percent), std::ptr::null()).map_err(|e| e.to_string())
    }
}

pub fn set_mute(id: &str, muted: bool) -> Result<(), String> {
    let d = device(id).map_err(|e| e.to_string())?;
    unsafe {
        let v: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        v.SetMute(muted, std::ptr::null()).map_err(|e| e.to_string())
    }
}

/// Windows' own Sound dialog: 0 playback, 1 recording, 2 sounds (scheme), 3 communications.
pub fn open_dialog(tab: u32) {
    sysutil::system_cmd("rundll32.exe", &format!("shell32.dll,Control_RunDLL mmsys.cpl,,{tab}"));
}

pub fn state_label(s: State) -> &'static str {
    match s {
        State::Active => loc::t("працює", "working"),
        State::Disabled => loc::t("вимкнено", "disabled"),
        State::Unplugged => loc::t("не під'єднано", "unplugged"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: read the devices (no change).
    #[test]
    #[ignore]
    fn live_snapshot() {
        let s = snapshot();
        assert!(s.error.is_none(), "{:?}", s.error);
        for d in s.playback.iter().chain(&s.recording) {
            eprintln!("{:?} {} [{}] default={} comms={} level={:?}", d.state, d.name, d.adapter, d.default, d.default_comms, d.level);
        }
    }
}
