//! Default render endpoint via Core Audio `IAudioEndpointVolume`.
//! No password / device picker — master scalar 0–100 and mute only.

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::logutil;

#[derive(Clone, Debug)]
pub struct VolumeState {
    pub percent: u8,
    pub muted: bool,
    pub error: Option<String>,
}

impl Default for VolumeState {
    fn default() -> Self {
        Self {
            percent: 0,
            muted: false,
            error: Some("no audio endpoint".into()),
        }
    }
}

/// The last probe failure, so a lasting one is logged once.
static LAST_PROBE_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn probe() -> VolumeState {
    match with_endpoint(|volume| unsafe {
        let scalar = volume.GetMasterVolumeLevelScalar().unwrap_or(0.0);
        let muted = volume.GetMute().map(|flag| flag.as_bool()).unwrap_or(false);
        Ok(VolumeState {
            percent: scalar_to_percent(scalar),
            muted,
            error: None,
        })
    }) {
        Ok(state) => {
            if let Ok(mut last) = LAST_PROBE_ERROR.lock() {
                if last.take().is_some() {
                    logutil::info("audio probe: endpoint back");
                }
            }
            state
        }
        Err(err) => {
            // Logged when it changes: with no output device the probe fails on every
            // status refresh (~20 thousand log lines).
            if let Ok(mut last) = LAST_PROBE_ERROR.lock() {
                if last.as_deref() != Some(err.as_str()) {
                    logutil::info(&format!("audio probe: {err}"));
                    *last = Some(err.clone());
                }
            }
            VolumeState {
                percent: 0,
                muted: false,
                error: Some(err),
            }
        }
    }
}

pub fn set_percent(percent: u8) -> VolumeState {
    let clamped = percent.min(100);
    if let Err(err) = with_endpoint(|volume| unsafe {
        volume.SetMasterVolumeLevelScalar(percent_to_scalar(clamped), std::ptr::null())
    }) {
        logutil::info(&format!("audio set volume: {err}"));
    }
    probe()
}

pub fn set_mute(muted: bool) -> VolumeState {
    if let Err(err) = with_endpoint(|volume| unsafe {
        volume.SetMute(muted, std::ptr::null())
    }) {
        logutil::info(&format!("audio set mute: {err}"));
    }
    probe()
}

pub fn scalar_to_percent(scalar: f32) -> u8 {
    (scalar.clamp(0.0, 1.0) * 100.0).round() as u8
}

pub fn percent_to_scalar(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

/// Volume / mute / default-device changes mark `bar_events::AUDIO` — the bar re-reads the
/// level on them instead of polling. A thread of its own (MTA: the callbacks come on Core
/// Audio's threads) that sleeps until the default output device changes and re-binds then.
pub fn watch() {
    use std::sync::mpsc;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback;
    use windows::Win32::Media::Audio::IMMNotificationClient;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    let spawned = std::thread::Builder::new().name("liteshell-audio-watch".into()).spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator = match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            Ok(enumerator) => enumerator,
            Err(err) => {
                logutil::info(&format!("audio watch: IMMDeviceEnumerator: {err}"));
                return;
            }
        };
        let (tx, rx) = mpsc::channel::<()>();
        let client: IMMNotificationClient = DeviceSink { rebind: std::sync::Mutex::new(tx) }.into();
        if let Err(err) = enumerator.RegisterEndpointNotificationCallback(&client) {
            logutil::info(&format!("audio watch: device notifications: {err}"));
        }
        let callback: IAudioEndpointVolumeCallback = VolumeSink.into();
        let mut bound: Option<IAudioEndpointVolume> = None;
        loop {
            if let Some(volume) = bound.take() {
                let _ = volume.UnregisterControlChangeNotify(&callback);
            }
            bound = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .and_then(|device| device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
                .ok();
            if let Some(volume) = &bound {
                if let Err(err) = volume.RegisterControlChangeNotify(&callback) {
                    logutil::info(&format!("audio watch: volume notifications: {err}"));
                }
            }
            crate::bar_events::mark(crate::bar_events::AUDIO);
            if rx.recv().is_err() {
                break;
            }
            // A device change comes as a burst (state, added, default): one re-bind.
            std::thread::sleep(std::time::Duration::from_millis(100));
            while rx.try_recv().is_ok() {}
        }
    });
    if let Err(err) = spawned {
        logutil::info(&format!("audio watch: thread: {err}"));
    }
}

/// Device added / removed / enabled / the default output changed: re-bind the volume sink.
#[windows_core::implement(windows::Win32::Media::Audio::IMMNotificationClient)]
struct DeviceSink {
    rebind: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
}

impl DeviceSink {
    fn rebind(&self) {
        if let Ok(tx) = self.rebind.lock() {
            let _ = tx.send(());
        }
    }
}

impl windows::Win32::Media::Audio::IMMNotificationClient_Impl for DeviceSink_Impl {
    fn OnDeviceStateChanged(
        &self,
        _id: &windows::core::PCWSTR,
        _state: windows::Win32::Media::Audio::DEVICE_STATE,
    ) -> windows::core::Result<()> {
        self.rebind();
        Ok(())
    }

    fn OnDeviceAdded(&self, _id: &windows::core::PCWSTR) -> windows::core::Result<()> {
        self.rebind();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _id: &windows::core::PCWSTR) -> windows::core::Result<()> {
        self.rebind();
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: windows::Win32::Media::Audio::EDataFlow,
        _role: windows::Win32::Media::Audio::ERole,
        _id: &windows::core::PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender {
            self.rebind();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _id: &windows::core::PCWSTR,
        _key: &windows::Win32::Foundation::PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

/// The level or mute of the default output changed.
#[windows_core::implement(windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback)]
struct VolumeSink;

impl windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolumeCallback_Impl for VolumeSink_Impl {
    fn OnNotify(
        &self,
        _data: *mut windows::Win32::Media::Audio::AUDIO_VOLUME_NOTIFICATION_DATA,
    ) -> windows::core::Result<()> {
        crate::bar_events::mark(crate::bar_events::AUDIO);
        Ok(())
    }
}

fn with_endpoint<T>(f: impl FnOnce(&IAudioEndpointVolume) -> windows::core::Result<T>) -> Result<T, String>
{
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|err| {
                format!("IMMDeviceEnumerator: {err}")
            })?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|err| format!("GetDefaultAudioEndpoint: {err}"))?;
        let volume: IAudioEndpointVolume = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|err| format!("IAudioEndpointVolume Activate: {err}"))?;
        f(&volume).map_err(|err| format!("IAudioEndpointVolume: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_roundtrip_edges() {
        assert_eq!(scalar_to_percent(0.0), 0);
        assert_eq!(scalar_to_percent(1.0), 100);
        assert_eq!(scalar_to_percent(0.42), 42);
        assert_eq!(percent_to_scalar(0), 0.0);
        assert_eq!(percent_to_scalar(100), 1.0);
        assert!((percent_to_scalar(50) - 0.5).abs() < f32::EPSILON);
    }
}
