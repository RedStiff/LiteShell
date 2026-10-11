//! Display modes behind the LiteShell «Дисплей» window (F2, I2).
//! Sole-shell has no working launcher for `ms-settings:display` (packaged activation is dead,
//! `desk.cpl` redirects into Settings), so resolution / refresh rate / orientation are changed
//! here. The UI is the floating chrome window in `ui.rs`; this module only lists devices and
//! modes and applies them (`CDS_TEST` → dynamic change → registry on confirm).

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplaySettingsW, MonitorFromPoint,
    CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY, DEVMODEW, DEVMODE_DISPLAY_ORIENTATION,
    DISPLAY_DEVICEW, DISP_CHANGE, DISP_CHANGE_BADMODE, DISP_CHANGE_RESTART,
    DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL, DM_DISPLAYFREQUENCY, DM_DISPLAYORIENTATION,
    DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

use crate::loc;
use crate::logutil;

/// A new mode is applied dynamically first; it reverts unless confirmed within this time.
pub const CONFIRM_SECS: u64 = 15;

type Opener = Box<dyn Fn() + Send + Sync>;

static OPENER: OnceLock<Opener> = OnceLock::new();

/// How `open` reaches the egui loop (an `EventLoopProxy` send).
pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

/// Show the Display window, or bring it to the front. Safe from any thread.
pub fn open() {
    match OPENER.get() {
        Some(opener) => opener(),
        None => logutil::info("display_settings: open ignored — UI not running yet"),
    }
}

/// `DMDO_*` in UI order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Landscape,
    Portrait,
    LandscapeFlipped,
    PortraitFlipped,
}

impl Orientation {
    pub const ALL: [Orientation; 4] = [
        Orientation::Landscape,
        Orientation::Portrait,
        Orientation::LandscapeFlipped,
        Orientation::PortraitFlipped,
    ];

    fn from_dmdo(value: u32) -> Self {
        match value {
            1 => Orientation::Portrait,
            2 => Orientation::LandscapeFlipped,
            3 => Orientation::PortraitFlipped,
            _ => Orientation::Landscape,
        }
    }

    fn dmdo(self) -> u32 {
        match self {
            Orientation::Landscape => 0,
            Orientation::Portrait => 1,
            Orientation::LandscapeFlipped => 2,
            Orientation::PortraitFlipped => 3,
        }
    }

    /// 90° / 270° — width and height trade places.
    fn is_portrait(self) -> bool {
        matches!(self, Orientation::Portrait | Orientation::PortraitFlipped)
    }

    pub fn label(self) -> &'static str {
        match self {
            Orientation::Landscape => loc::t("Альбомна", "Landscape"),
            Orientation::Portrait => loc::t("Книжкова", "Portrait"),
            Orientation::LandscapeFlipped => {
                loc::t("Альбомна (перевернута)", "Landscape (flipped)")
            }
            Orientation::PortraitFlipped => loc::t("Книжкова (перевернута)", "Portrait (flipped)"),
        }
    }
}

/// One entry of the mode list, in the orientation the display has right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub bpp: u32,
}

impl Mode {
    fn of(mode: &DEVMODEW) -> Self {
        Mode {
            width: mode.dmPelsWidth,
            height: mode.dmPelsHeight,
            hz: mode.dmDisplayFrequency,
            bpp: mode.dmBitsPerPel,
        }
    }

    /// «1920 × 1080 · 60 Гц · 32 біт».
    pub fn label(&self) -> String {
        format!(
            "{} × {} · {} {} · {} {}",
            self.width,
            self.height,
            self.hz,
            loc::t("Гц", "Hz"),
            self.bpp,
            loc::t("біт", "bit")
        )
    }
}

#[derive(Clone)]
pub struct Device {
    /// `\\.\DISPLAYn`, NUL-terminated.
    name: [u16; 32],
    pub label: String,
    pub primary: bool,
}

/// What the window shows for one display.
pub struct Snapshot {
    pub current: Option<Mode>,
    pub orientation: Orientation,
    pub modes: Vec<Mode>,
    pub scale_note: String,
}

/// A dynamically applied, not yet saved mode.
#[derive(Clone)]
pub struct Pending {
    device: [u16; 32],
    prev: DEVMODEW,
    new: DEVMODEW,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pending({:?} -> {:?})", Mode::of(&self.prev), Mode::of(&self.new))
    }
}

pub fn list_devices() -> Vec<Device> {
    // DISPLAY_DEVICE_ATTACHED_TO_DESKTOP / DISPLAY_DEVICE_PRIMARY_DEVICE
    const ATTACHED: u32 = 0x1;
    const PRIMARY: u32 = 0x4;
    let mut devices = Vec::new();
    for index in 0.. {
        let mut info = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut info, 0) }.as_bool() {
            break;
        }
        let flags = info.StateFlags.0;
        if flags & ATTACHED == 0 {
            continue;
        }
        let primary = flags & PRIMARY != 0;
        let number = devices.len() + 1;
        let adapter = from_wide(&info.DeviceString);
        let mut label = loc::owned(
            format!("Дисплей {number} — {adapter}"),
            format!("Display {number} — {adapter}"),
        );
        if primary {
            label.push_str(loc::t(" (основний)", " (primary)"));
        }
        devices.push(Device {
            name: info.DeviceName,
            label,
            primary,
        });
    }
    devices
}

/// Current mode, orientation, mode list and scale note of `device`.
pub fn snapshot(device: &Device) -> Snapshot {
    let current = current_mode(&device.name);
    Snapshot {
        current: current.as_ref().map(Mode::of),
        orientation: current.as_ref().map_or(Orientation::Landscape, orientation_of),
        modes: list_modes(&device.name, current.as_ref()),
        scale_note: scale_note(current.as_ref()),
    }
}

/// Apply `mode` (a `snapshot` entry) in `orientation` dynamically, without saving it.
/// `Ok(None)` — the display already runs exactly that.
pub fn apply(
    device: &Device,
    mode: Mode,
    orientation: Orientation,
) -> Result<Option<Pending>, String> {
    let Some(prev) = current_mode(&device.name) else {
        return Err(loc::t(
            "Не вдалося прочитати поточний режим.",
            "Could not read the current mode.",
        )
        .to_string());
    };
    let from = orientation_of(&prev);
    let (width, height) = oriented_size(mode.width, mode.height, from, orientation);
    let wanted = Mode {
        width,
        height,
        ..mode
    };
    if Mode::of(&prev) == wanted && from == orientation {
        return Ok(None);
    }
    let mut new = prev;
    new.dmPelsWidth = width;
    new.dmPelsHeight = height;
    new.dmDisplayFrequency = mode.hz;
    new.dmBitsPerPel = mode.bpp;
    new.Anonymous1.Anonymous2.dmDisplayOrientation =
        DEVMODE_DISPLAY_ORIENTATION(orientation.dmdo());
    new.dmFields = DM_PELSWIDTH
        | DM_PELSHEIGHT
        | DM_DISPLAYFREQUENCY
        | DM_BITSPERPEL
        | DM_DISPLAYORIENTATION;
    let mut result = change(&device.name, Some(&new), CDS_TEST);
    if result == DISP_CHANGE_SUCCESSFUL {
        result = change(&device.name, Some(&new), CDS_TYPE(0));
    }
    logutil::info(&format!(
        "display_settings: apply {} {:?} result={}",
        wanted.label(),
        orientation,
        result.0
    ));
    if result != DISP_CHANGE_SUCCESSFUL {
        return Err(change_error(result));
    }
    Ok(Some(Pending {
        device: device.name,
        prev,
        new,
    }))
}

/// Confirmed: persist the already active mode to the registry.
pub fn keep(pending: Pending) -> Result<(), String> {
    let result = change(&pending.device, Some(&pending.new), CDS_UPDATEREGISTRY);
    logutil::info(&format!(
        "display_settings: keep {} result={}",
        Mode::of(&pending.new).label(),
        result.0
    ));
    if result == DISP_CHANGE_SUCCESSFUL {
        Ok(())
    } else {
        Err(change_error(result))
    }
}

/// Declined or timed out: back to the previous mode (the new one was never saved).
pub fn revert(pending: Pending) {
    let mut result = change(&pending.device, Some(&pending.prev), CDS_TYPE(0));
    if result != DISP_CHANGE_SUCCESSFUL {
        // Registry still holds the old mode.
        result = change(&pending.device, None, CDS_TYPE(0));
    }
    logutil::info(&format!(
        "display_settings: revert to {} result={}",
        Mode::of(&pending.prev).label(),
        result.0
    ));
}

/// `(width, height)` of a mode listed in orientation `from` once the display is in `to`.
fn oriented_size(width: u32, height: u32, from: Orientation, to: Orientation) -> (u32, u32) {
    if from.is_portrait() == to.is_portrait() {
        (width, height)
    } else {
        (height, width)
    }
}

fn orientation_of(mode: &DEVMODEW) -> Orientation {
    Orientation::from_dmdo(unsafe { mode.Anonymous1.Anonymous2.dmDisplayOrientation.0 })
}

fn change(device: &[u16; 32], mode: Option<&DEVMODEW>, flags: CDS_TYPE) -> DISP_CHANGE {
    unsafe {
        ChangeDisplaySettingsExW(
            PCWSTR(device.as_ptr()),
            mode.map(|mode| mode as *const DEVMODEW),
            None,
            flags,
            None,
        )
    }
}

fn change_error(result: DISP_CHANGE) -> String {
    if result == DISP_CHANGE_RESTART {
        loc::t(
            "Режим набуде чинності після перезавантаження.",
            "The mode takes effect after a restart.",
        )
        .to_string()
    } else if result == DISP_CHANGE_BADMODE {
        loc::t("Дисплей не підтримує цей режим.", "The display does not support this mode.")
            .to_string()
    } else {
        let code = result.0;
        loc::owned(
            format!("Не вдалося змінити режим (код {code})."),
            format!("Could not change the mode (code {code})."),
        )
    }
}

/// Scale is read-only here: per-monitor DPI has no documented setter.
fn scale_note(current: Option<&DEVMODEW>) -> String {
    let Some(current) = current else {
        return String::new();
    };
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    unsafe {
        let origin = current.Anonymous1.Anonymous2.dmPosition;
        let monitor = MonitorFromPoint(
            POINT {
                x: origin.x,
                y: origin.y,
            },
            MONITOR_DEFAULTTOPRIMARY,
        );
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
    }
    let percent = (dpi_x * 100 + 48) / 96;
    loc::owned(
        format!("Масштаб: {percent} % ({dpi_x} DPI) — лише перегляд"),
        format!("Scale: {percent}% ({dpi_x} DPI) — read-only"),
    )
}

fn empty_mode() -> DEVMODEW {
    DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    }
}

fn current_mode(device: &[u16; 32]) -> Option<DEVMODEW> {
    let mut mode = empty_mode();
    unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }
        .as_bool()
        .then_some(mode)
}

/// Modes of the current orientation and colour depth, one per size + refresh, largest first.
fn list_modes(device: &[u16; 32], current: Option<&DEVMODEW>) -> Vec<Mode> {
    let depth = current.map_or(32, |mode| mode.dmBitsPerPel);
    let mut modes: Vec<Mode> = Vec::new();
    for index in 0.. {
        let mut mode = empty_mode();
        let more = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(device.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(index),
                &mut mode,
            )
        };
        if !more.as_bool() {
            break;
        }
        let mode = Mode::of(&mode);
        if mode.bpp == depth && !modes.contains(&mode) {
            modes.push(mode);
        }
    }
    modes.sort_by_key(|mode| std::cmp::Reverse((mode.width, mode.height, mode.hz)));
    modes
}

fn from_wide(text: &[u16]) -> String {
    let len = text.iter().position(|&unit| unit == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_round_trips_dmdo() {
        for orientation in Orientation::ALL {
            assert_eq!(Orientation::from_dmdo(orientation.dmdo()), orientation);
        }
        assert_eq!(Orientation::from_dmdo(99), Orientation::Landscape);
    }

    #[test]
    fn oriented_size_swaps_only_across_portrait() {
        use Orientation::*;
        assert_eq!(oriented_size(1920, 1080, Landscape, LandscapeFlipped), (1920, 1080));
        assert_eq!(oriented_size(1920, 1080, Landscape, Portrait), (1080, 1920));
        assert_eq!(oriented_size(1080, 1920, Portrait, PortraitFlipped), (1080, 1920));
        assert_eq!(oriented_size(1080, 1920, PortraitFlipped, Landscape), (1920, 1080));
    }
}
