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
        Ok(state) => state,
        Err(err) => {
            logutil::info(&format!("audio probe: {err}"));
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
