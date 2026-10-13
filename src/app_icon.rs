//! LiteShell's own icon — the bar launcher mark (`chrome::paint_start_mark`) as
//! `assets/liteshell.ico`, embedded into `liteshell.exe` by `build.rs`.

use windows::core::PCWSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, LoadIconW, LoadImageW, HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR,
    LR_SHARED, SM_CXSMICON, SM_CYSMICON,
};

/// Icon group id in `assets/liteshell.rc`.
const ICON_RESOURCE_ID: u16 = 1;

#[cfg_attr(not(test), allow(dead_code))]
const ICO_BYTES: &[u8] = include_bytes!("../assets/liteshell.ico");

/// Notification-area size icon. Shared — the caller must not destroy it.
/// Falls back to the stock application icon when the resource is missing.
pub fn small_hicon() -> HICON {
    unsafe {
        let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        let module = GetModuleHandleW(None).unwrap_or_default();
        // MAKEINTRESOURCE
        let id = PCWSTR(ICON_RESOURCE_ID as usize as *const u16);
        match LoadImageW(
            Some(module.into()),
            id,
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) {
            Ok(handle) if !handle.is_invalid() => HICON(handle.0),
            _ => {
                crate::logutil::error("app_icon: embedded icon missing — stock icon");
                LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
            }
        }
    }
}

/// `(width, height, RGBA)` at `px` — for egui / winit, which take pixels, not an `HICON`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn rgba(px: u32) -> Option<(u32, u32, Vec<u8>)> {
    // The decoder yields the largest entry (256); scale it to the asked size.
    let decoder = image::codecs::ico::IcoDecoder::new(std::io::Cursor::new(ICO_BYTES)).ok()?;
    let image = image::DynamicImage::from_decoder(decoder).ok()?.to_rgba8();
    let image = if image.width() == px {
        image
    } else {
        image::imageops::resize(&image, px, px, image::imageops::FilterType::Lanczos3)
    };
    Some((image.width(), image.height(), image.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(width, height)` of every entry of the ICONDIR.
    fn entry_sizes() -> Vec<u32> {
        let count = u16::from_le_bytes([ICO_BYTES[4], ICO_BYTES[5]]) as usize;
        (0..count)
            .map(|index| match ICO_BYTES[6 + index * 16] {
                0 => 256,
                size => u32::from(size),
            })
            .collect()
    }

    #[test]
    fn ico_holds_the_four_sizes() {
        assert_eq!(entry_sizes(), vec![16, 32, 48, 256]);
    }

    #[test]
    fn rgba_is_the_dark_tile_with_a_light_mark() {
        let (width, height, pixels) = rgba(32).expect("decode liteshell.ico");
        assert_eq!((width, height), (32, 32));
        assert_eq!(pixels.len(), 32 * 32 * 4);
        let at = |x: usize, y: usize| &pixels[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4];
        // Centre: panel fill. Corner: outside the rounded tile. Left edge of the mark: light.
        assert!(at(16, 16)[0] < 0x40 && at(16, 16)[3] > 0xf0);
        assert!(at(0, 0)[3] < 0x40);
        assert!((4..9).any(|x| at(x, 16)[0] > 0xb0));
    }
}
