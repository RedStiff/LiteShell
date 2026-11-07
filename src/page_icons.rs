//! LiteShell's own icons for its settings windows and pages (generated in the shell's style:
//! a dark tile, a light-blue glyph). One strip of 256 px cells in the exe
//! (`assets/page-icons.png`). A page draws an icon from the shared icon atlas (`icon_atlas.rs`
//! — one texture page, not one each) at the pixel size it is shown at, scaled down here
//! (Lanczos): the GPU shrinking a big icon several times over (no mipmaps) aliases it.
//! The window icon (taskbar button, Alt+Tab) is cut from the same strip.

use std::sync::OnceLock;

use crate::icon_atlas::{AtlasIcon, SharedAtlas};

static STRIP: &[u8] = include_bytes!("../assets/page-icons.png");
const CELL: u32 = 256;

/// The icons, in the strip's order: the pages, then the kinds of device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PageIcon {
    Power,
    Network,
    Programs,
    Display,
    Personalize,
    Update,
    ControlPanel,
    Firewall,
    Printers,
    Fonts,
    Computer,
    Keyboard,
    Mouse,
    Headphones,
    Gamepad,
    Phone,
    Camera,
    Storage,
    Device,
    Clock,
    Users,
    DefaultApps,
    Security,
    Sound,
    Input,
    RecycleBin,
    Widgets,
    Services,
}

impl PageIcon {
    fn index(self) -> u32 {
        self as u32
    }
}

fn strip() -> Option<&'static image::RgbaImage> {
    static DECODED: OnceLock<Option<image::RgbaImage>> = OnceLock::new();
    DECODED
        .get_or_init(|| match image::load_from_memory_with_format(STRIP, image::ImageFormat::Png) {
            Ok(img) => Some(img.to_rgba8()),
            Err(err) => {
                crate::logutil::error(&format!("page icons: {err}"));
                None
            }
        })
        .as_ref()
}

/// The icon as RGBA, `px` × `px`.
pub fn rgba(icon: PageIcon, px: u32) -> Option<Vec<u8>> {
    let strip = strip()?;
    let x = icon.index() * CELL;
    if x + CELL > strip.width() || strip.height() < CELL {
        return None;
    }
    let cell = image::imageops::crop_imm(strip, x, 0, CELL, CELL).to_image();
    let cell = if px == CELL { cell } else { image::imageops::resize(&cell, px, px, image::imageops::FilterType::Lanczos3) };
    Some(cell.into_raw())
}

/// The shell's own windows and their page icons: the bar draws these straight from the strip
/// (a Lanczos copy at its exact size) — read back through the `HICON`, `DrawIconEx` scales
/// the 64 px icon down with no filtering and it comes out jagged.
static WINDOWS: std::sync::Mutex<Vec<(isize, PageIcon)>> = std::sync::Mutex::new(Vec::new());

pub fn remember_window(hwnd: isize, icon: PageIcon) {
    if let Ok(mut list) = WINDOWS.lock() {
        list.retain(|(h, _)| *h != hwnd);
        list.push((hwnd, icon));
    }
}

/// The page icon of `hwnd` when it is one of this process's windows.
pub fn icon_of_window(hwnd: isize) -> Option<PageIcon> {
    let icon = WINDOWS.lock().ok()?.iter().find(|(h, _)| *h == hwnd).map(|(_, i)| *i)?;
    // A handle of a closed window can be reused by someone else's.
    let mut pid = 0u32;
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(windows::Win32::Foundation::HWND(hwnd as *mut _), Some(&mut pid));
    }
    (pid == std::process::id()).then_some(icon)
}

/// The window's icon (taskbar button, Alt+Tab).
pub fn set_window_icon(window: &winit::window::Window, icon: PageIcon) -> bool {
    const PX: u32 = 64;
    match rgba(icon, PX).and_then(|rgba| winit::window::Icon::from_rgba(rgba, PX, PX).ok()) {
        Some(i) => {
            window.set_window_icon(Some(i));
            true
        }
        None => false,
    }
}

/// The icon in the context's shared atlas of the settings pages, for drawing at `size_dip`
/// (stored at that many physical pixels).
pub fn atlas_icon(ctx: &egui::Context, icon: PageIcon, size_dip: f32) -> Option<AtlasIcon> {
    let px = ((size_dip * ctx.pixels_per_point()).ceil() as u32).clamp(8, CELL);
    let atlas: SharedAtlas = ctx.data_mut(|d| d.get_temp_mut_or_default::<SharedAtlas>(egui::Id::new("liteshell-sys-icons")).clone());
    let key = format!("page:{icon:?}:{px}");
    let mut atlas = atlas.lock().ok()?;
    if let Some(i) = atlas.get(&key) {
        return Some(i);
    }
    let pixels = rgba(icon, px)?;
    atlas.insert(ctx, key.clone(), &pixels, px as usize, px as usize).then(|| atlas.get(&key)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_in_the_strip() {
        for icon in [
            PageIcon::Power,
            PageIcon::Network,
            PageIcon::Programs,
            PageIcon::Display,
            PageIcon::Personalize,
            PageIcon::Update,
            PageIcon::ControlPanel,
            PageIcon::Firewall,
            PageIcon::Printers,
            PageIcon::Fonts,
            PageIcon::Computer,
            PageIcon::Keyboard,
            PageIcon::Mouse,
            PageIcon::Headphones,
            PageIcon::Gamepad,
            PageIcon::Phone,
            PageIcon::Camera,
            PageIcon::Storage,
            PageIcon::Device,
            PageIcon::Clock,
            PageIcon::Users,
            PageIcon::DefaultApps,
            PageIcon::Security,
            PageIcon::Sound,
            PageIcon::Input,
            PageIcon::RecycleBin,
            PageIcon::Widgets,
            PageIcon::Services,
        ] {
            let px = rgba(icon, 32).unwrap_or_else(|| panic!("{icon:?}"));
            assert_eq!(px.len(), 32 * 32 * 4);
            assert!(crate::icons::pixels_visible(&px), "{icon:?} is empty");
        }
    }
}
