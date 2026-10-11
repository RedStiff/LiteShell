//! Personalization storage and pickers (H2, H4).
//! Sole-shell has no working `ms-settings:personalization`, so the wallpaper, its position
//! and the solid background colour are set by LiteShell. Everything is stored where Windows
//! keeps it (`SPI_SETDESKWALLPAPER`, `HKCU\Control Panel\Desktop`, `COLOR_BACKGROUND`) —
//! Explorer shows the same after a restore.
//! The UI is the chrome-styled «Персоналізація» popout in `ui.rs`; this module only reads,
//! applies and runs the two system pickers (file, colour).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, ERROR_SUCCESS, HWND};
use windows::Win32::Graphics::Gdi::{GetSysColor, SetSysColors, COLOR_BACKGROUND};
use windows::Win32::System::Registry::{
    RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Controls::Dialogs::{
    ChooseColorW, GetOpenFileNameW, CC_ANYCOLOR, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW,
    OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER,
};

use crate::loc;
use crate::logutil;

const DESKTOP_KEY: PCWSTR = w!("Control Panel\\Desktop");
const COLORS_KEY: PCWSTR = w!("Control Panel\\Colors");

/// How the wallpaper is placed on a monitor — `DESKTOP_WALLPAPER_POSITION` in UI order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallpaperFit {
    /// Scale to cover the monitor, cropping the overflow.
    Fill,
    /// Scale to fit inside the monitor, background colour around.
    Fit,
    Stretch,
    Tile,
    Center,
    /// One image covering the whole virtual screen.
    Span,
}

impl WallpaperFit {
    pub const ALL: [WallpaperFit; 6] = [
        WallpaperFit::Fill,
        WallpaperFit::Fit,
        WallpaperFit::Stretch,
        WallpaperFit::Tile,
        WallpaperFit::Center,
        WallpaperFit::Span,
    ];

    /// From `WallpaperStyle` / `TileWallpaper` of `HKCU\Control Panel\Desktop`; anything
    /// unknown is Fill, the Windows default.
    fn from_registry(style: &str, tile: &str) -> Self {
        if tile.trim() == "1" {
            return WallpaperFit::Tile;
        }
        match style.trim() {
            "0" => WallpaperFit::Center,
            "2" => WallpaperFit::Stretch,
            "6" => WallpaperFit::Fit,
            "22" => WallpaperFit::Span,
            _ => WallpaperFit::Fill,
        }
    }

    /// `(WallpaperStyle, TileWallpaper)`.
    fn registry(self) -> (&'static str, &'static str) {
        match self {
            WallpaperFit::Fill => ("10", "0"),
            WallpaperFit::Fit => ("6", "0"),
            WallpaperFit::Stretch => ("2", "0"),
            WallpaperFit::Tile => ("0", "1"),
            WallpaperFit::Center => ("0", "0"),
            WallpaperFit::Span => ("22", "0"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WallpaperFit::Fill => loc::t("Заповнення", "Fill"),
            WallpaperFit::Fit => loc::t("За розміром", "Fit"),
            WallpaperFit::Stretch => loc::t("Розтягнути", "Stretch"),
            WallpaperFit::Tile => loc::t("Плитка", "Tile"),
            WallpaperFit::Center => loc::t("По центру", "Center"),
            WallpaperFit::Span => loc::t("Розширення", "Span"),
        }
    }
}

/// One wallpaper blit: `(x, y, w, h)` of the source image part and of its destination,
/// the latter relative to the target area's top-left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub src: (i32, i32, i32, i32),
    pub dst: (i32, i32, i32, i32),
}

/// Where an `iw`×`ih` image goes on a `dw`×`dh` area. Tile yields the first, unscaled tile —
/// the caller repeats it; Span is Fill with the virtual screen as the area.
pub fn placement(fit: WallpaperFit, iw: i32, ih: i32, dw: i32, dh: i32) -> Placement {
    let (iw, ih, dw, dh) = (iw.max(1), ih.max(1), dw.max(1), dh.max(1));
    let scaled = |value: i32, num: i32, den: i32| {
        ((i64::from(value) * i64::from(num) + i64::from(den) / 2) / i64::from(den)).max(1) as i32
    };
    // True when the image is proportionally wider than the area.
    let wider = i64::from(iw) * i64::from(dh) > i64::from(ih) * i64::from(dw);
    match fit {
        WallpaperFit::Stretch => Placement {
            src: (0, 0, iw, ih),
            dst: (0, 0, dw, dh),
        },
        WallpaperFit::Fill | WallpaperFit::Span => {
            let (sw, sh) = if wider {
                (scaled(ih, dw, dh).min(iw), ih)
            } else {
                (iw, scaled(iw, dh, dw).min(ih))
            };
            Placement {
                src: ((iw - sw) / 2, (ih - sh) / 2, sw, sh),
                dst: (0, 0, dw, dh),
            }
        }
        WallpaperFit::Fit => {
            let (w, h) = if wider {
                (dw, scaled(ih, dw, iw).min(dh))
            } else {
                (scaled(iw, dh, ih).min(dw), dh)
            };
            Placement {
                src: (0, 0, iw, ih),
                dst: ((dw - w) / 2, (dh - h) / 2, w, h),
            }
        }
        WallpaperFit::Center => {
            let (w, h) = (iw.min(dw), ih.min(dh));
            Placement {
                src: ((iw - w) / 2, (ih - h) / 2, w, h),
                dst: ((dw - w) / 2, (dh - h) / 2, w, h),
            }
        }
        WallpaperFit::Tile => Placement {
            src: (0, 0, iw, ih),
            dst: (0, 0, iw, ih),
        },
    }
}

/// Wallpaper position the system currently holds.
pub fn current_fit() -> WallpaperFit {
    let style = reg_read(DESKTOP_KEY, w!("WallpaperStyle")).unwrap_or_default();
    let tile = reg_read(DESKTOP_KEY, w!("TileWallpaper")).unwrap_or_default();
    WallpaperFit::from_registry(&style, &tile)
}

/// Desktop colour — shown without a wallpaper and around a Fit / Center image.
pub fn background_color() -> COLORREF {
    COLORREF(unsafe { GetSysColor(COLOR_BACKGROUND) })
}

/// Write wallpaper (`None` = solid colour), position and colour to the system, then
/// repaint the LiteShell desktop. Broadcasts the change — call it off the UI thread.
pub fn apply_settings(
    wallpaper: Option<&Path>,
    fit: WallpaperFit,
    color: COLORREF,
) -> Result<(), String> {
    // Live changes arrive from worker threads — keep their registry / SPI writes apart.
    static APPLYING: Mutex<()> = Mutex::new(());
    let _applying = APPLYING.lock();
    let (style, tile) = fit.registry();
    // Position first: `SPI_SETDESKWALLPAPER` re-reads it.
    reg_write(DESKTOP_KEY, w!("WallpaperStyle"), style);
    reg_write(DESKTOP_KEY, w!("TileWallpaper"), tile);
    if background_color() != color {
        let (r, g, b) = (color.0 & 0xFF, (color.0 >> 8) & 0xFF, (color.0 >> 16) & 0xFF);
        unsafe {
            let index = COLOR_BACKGROUND.0;
            if let Err(err) = SetSysColors(1, &index, &color) {
                logutil::info(&format!("personalization: SetSysColors failed: {err}"));
            }
        }
        // SetSysColors lasts for the session only; the registry carries it over sign-out.
        reg_write(COLORS_KEY, w!("Background"), &format!("{r} {g} {b}"));
    }
    let path = wide(&wallpaper.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    let set = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(path.as_ptr() as *mut core::ffi::c_void),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    // Position / colour may have changed even when the wallpaper call failed.
    crate::desktop::wallpaper_changed();
    logutil::info(&format!(
        "personalization: apply wallpaper={} fit={fit:?} color=#{:06X} ok={}",
        wallpaper.map_or_else(|| "(solid)".into(), |p| p.display().to_string()),
        ((color.0 & 0xFF) << 16) | (color.0 & 0xFF00) | ((color.0 >> 16) & 0xFF),
        set.is_ok()
    ));
    set.map_err(|err| err.to_string())
}

type Opener = Box<dyn Fn() + Send + Sync>;

/// Set by the UI: shows the Personalize popout.
static OPENER: OnceLock<Opener> = OnceLock::new();
/// «Custom colors» row of the colour dialog, kept for the session.
static CUSTOM_COLORS: Mutex<[COLORREF; 16]> = Mutex::new([COLORREF(0x00FF_FFFF); 16]);

/// How `open` reaches the egui loop (an `EventLoopProxy` send).
pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

/// Show the Personalize popout, or bring it to the front. Safe from any thread.
pub fn open() {
    match OPENER.get() {
        Some(opener) => opener(),
        None => logutil::info("personalization: open ignored — UI not running yet"),
    }
}

/// `COLORREF` (`0x00BBGGRR`) ↔ `[r, g, b]`.
pub fn rgb_of(color: COLORREF) -> [u8; 3] {
    [
        (color.0 & 0xFF) as u8,
        ((color.0 >> 8) & 0xFF) as u8,
        ((color.0 >> 16) & 0xFF) as u8,
    ]
}

pub fn colorref_of(rgb: [u8; 3]) -> COLORREF {
    COLORREF(u32::from(rgb[0]) | (u32::from(rgb[1]) << 8) | (u32::from(rgb[2]) << 16))
}

/// Same decoder the desktop paints with — `false` for what it could not show.
pub fn readable_picture(path: &Path) -> bool {
    image::image_dimensions(path).is_ok()
}

/// System «Open» dialog for a wallpaper, starting in the folder of `current`. Modal on the
/// calling thread — run it off the UI thread (COM initialised).
pub fn pick_wallpaper(owner: Option<HWND>, current: Option<&Path>) -> Option<PathBuf> {
    let folder = current
        .and_then(Path::parent)
        .map(|dir| wide(&dir.to_string_lossy()));
    // Pairs of «label NUL pattern NUL», closed by one more NUL.
    let filter = wide(&format!(
        "{} (*.jpg;*.jpeg;*.png;*.bmp)\0*.jpg;*.jpeg;*.png;*.bmp\0{} (*.*)\0*.*\0",
        loc::t("Зображення", "Pictures"),
        loc::t("Усі файли", "All files"),
    ));
    let title = loc::wide("Вибір шпалер", "Choose a wallpaper");
    let mut file = [0u16; 1024];
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrInitialDir: folder.as_ref().map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr())),
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_HIDEREADONLY
            | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        return None;
    }
    Some(PathBuf::from(from_wide(&file)))
}

/// System colour dialog, starting at `color`. Modal on the calling thread.
pub fn pick_color(owner: Option<HWND>, color: COLORREF) -> Option<COLORREF> {
    let mut custom = CUSTOM_COLORS.lock().map(|colors| *colors).unwrap_or([color; 16]);
    let mut dialog = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: owner.unwrap_or_default(),
        rgbResult: color,
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        ..Default::default()
    };
    let picked = unsafe { ChooseColorW(&mut dialog) }.as_bool();
    if let Ok(mut colors) = CUSTOM_COLORS.lock() {
        *colors = custom;
    }
    picked.then_some(dialog.rgbResult)
}

fn reg_read(subkey: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buf = [0u16; 32];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then(|| from_wide(&buf))
}

fn reg_write(subkey: PCWSTR, name: PCWSTR, value: &str) {
    let data = wide(value);
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey,
            name,
            REG_SZ.0,
            Some(data.as_ptr() as *const core::ffi::c_void),
            (data.len() * 2) as u32,
        )
    };
    if status != ERROR_SUCCESS {
        logutil::info(&format!(
            "personalization: RegSetKeyValue {value:?} failed status={}",
            status.0
        ));
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(text: &[u16]) -> String {
    let len = text.iter().position(|&unit| unit == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_round_trip() {
        // COLORREF is 0x00BBGGRR.
        assert_eq!(rgb_of(COLORREF(0x00F8_B48A)), [0x8a, 0xb4, 0xf8]);
        assert_eq!(colorref_of([0x8a, 0xb4, 0xf8]), COLORREF(0x00F8_B48A));
    }

    #[test]
    fn registry_round_trip() {
        for fit in WallpaperFit::ALL {
            let (style, tile) = fit.registry();
            assert_eq!(WallpaperFit::from_registry(style, tile), fit);
        }
    }

    #[test]
    fn registry_defaults() {
        assert_eq!(WallpaperFit::from_registry("", ""), WallpaperFit::Fill);
        assert_eq!(WallpaperFit::from_registry("99", "0"), WallpaperFit::Fill);
        // TileWallpaper wins over the style.
        assert_eq!(WallpaperFit::from_registry("10", "1"), WallpaperFit::Tile);
        assert_eq!(WallpaperFit::from_registry(" 2 ", "0"), WallpaperFit::Stretch);
    }

    #[test]
    fn stretch_uses_everything() {
        let p = placement(WallpaperFit::Stretch, 800, 600, 1920, 1080);
        assert_eq!(p.src, (0, 0, 800, 600));
        assert_eq!(p.dst, (0, 0, 1920, 1080));
    }

    #[test]
    fn fill_crops_the_longer_side() {
        // 4:3 image on 16:9 — full width, top and bottom cropped.
        let p = placement(WallpaperFit::Fill, 1600, 1200, 1920, 1080);
        assert_eq!(p.src, (0, 150, 1600, 900));
        assert_eq!(p.dst, (0, 0, 1920, 1080));
        // 21:9 image on 16:9 — full height, sides cropped.
        let p = placement(WallpaperFit::Fill, 2100, 900, 1600, 900);
        assert_eq!(p.src, (250, 0, 1600, 900));
        assert_eq!(p.dst, (0, 0, 1600, 900));
    }

    #[test]
    fn fit_letterboxes() {
        // 4:3 image on 16:9 — bars left and right.
        let p = placement(WallpaperFit::Fit, 1600, 1200, 1920, 1080);
        assert_eq!(p.src, (0, 0, 1600, 1200));
        assert_eq!(p.dst, (240, 0, 1440, 1080));
        // Wide image — bars above and below.
        let p = placement(WallpaperFit::Fit, 2000, 500, 1000, 1000);
        assert_eq!(p.dst, (0, 375, 1000, 250));
    }

    #[test]
    fn center_keeps_pixels() {
        // Smaller image: whole image, centred.
        let p = placement(WallpaperFit::Center, 800, 600, 1920, 1080);
        assert_eq!(p.src, (0, 0, 800, 600));
        assert_eq!(p.dst, (560, 240, 800, 600));
        // Larger image: its middle, unscaled.
        let p = placement(WallpaperFit::Center, 3840, 2160, 1920, 1080);
        assert_eq!(p.src, (960, 540, 1920, 1080));
        assert_eq!(p.dst, (0, 0, 1920, 1080));
    }

    #[test]
    fn degenerate_sizes_do_not_panic() {
        for fit in WallpaperFit::ALL {
            let p = placement(fit, 0, 0, 0, 0);
            assert!(p.src.2 >= 1 && p.src.3 >= 1 && p.dst.2 >= 1 && p.dst.3 >= 1);
            let p = placement(fit, 1, 10_000, 10_000, 1);
            assert!(p.src.2 >= 1 && p.src.3 >= 1 && p.dst.2 >= 1 && p.dst.3 >= 1);
        }
    }
}
