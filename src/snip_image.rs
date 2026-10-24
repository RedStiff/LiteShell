//! Screenshot pixels as plain RGBA: out of a GDI bitmap, cut to a freeform outline, into the
//! clipboard (`CF_DIB`, over white — the outside of a freeform snip, as the Snipping Tool
//! fills it) and into PNG (the outside stays transparent). Shared by the snip
//! (`screenshot.rs`) and the editor (`snip_editor.rs`).

use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, POINT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, HBITMAP, ReleaseDC,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_DIB;

/// Top-left origin, 4 bytes a pixel.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub px: Vec<u8>,
}

/// A screen bitmap's pixels, opaque.
pub fn from_bitmap(bitmap: HBITMAP, width: i32, height: i32) -> Option<Rgba> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; width as usize * height as usize * 4];
    let lines = unsafe {
        let screen = GetDC(None);
        let lines = GetDIBits(
            screen,
            bitmap,
            0,
            height as u32,
            Some(px.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        lines
    };
    if lines != height {
        return None;
    }
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
    Some(Rgba { width: width as u32, height: height as u32, px })
}

/// Clear (alpha 0) every pixel outside `outline` (image coords, closed implicitly; even-odd),
/// scanline by scanline at pixel centres.
pub fn mask_outline(img: &mut Rgba, outline: &[POINT]) {
    if outline.len() < 3 {
        return;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let mut xs: Vec<f32> = Vec::new();
    for y in 0..h {
        let cy = y as f32 + 0.5;
        xs.clear();
        for i in 0..outline.len() {
            let a = outline[i];
            let b = outline[(i + 1) % outline.len()];
            let (ay, by) = (a.y as f32, b.y as f32);
            if (ay <= cy && by > cy) || (by <= cy && ay > cy) {
                let t = (cy - ay) / (by - ay);
                xs.push(a.x as f32 + t * (b.x - a.x) as f32);
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        let row = &mut img.px[y * w * 4..(y + 1) * w * 4];
        let mut inside_from: Vec<(usize, usize)> = Vec::new();
        for pair in xs.chunks_exact(2) {
            let from = (pair[0] - 0.5).ceil().max(0.0) as usize;
            let to = ((pair[1] - 0.5).floor() + 1.0).clamp(0.0, w as f32) as usize;
            if from < to {
                inside_from.push((from, to));
            }
        }
        let mut x = 0;
        for (from, to) in inside_from.into_iter().chain(std::iter::once((w, w))) {
            for px in x..from.min(w) {
                row[px * 4 + 3] = 0;
            }
            x = x.max(to);
        }
    }
}

/// `img` over white → `CF_DIB` (the clipboard owns the memory on success).
pub fn to_clipboard(img: &Rgba) -> bool {
    let (w, h) = (img.width as usize, img.height as usize);
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w as i32,
        biHeight: h as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: (w * h * 4) as u32,
        ..Default::default()
    };
    let bytes = size_of::<BITMAPINFOHEADER>() + w * h * 4;
    unsafe {
        let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            return false;
        };
        let ptr = GlobalLock(global) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return false;
        }
        std::ptr::copy_nonoverlapping(
            (&header as *const BITMAPINFOHEADER).cast::<u8>(),
            ptr,
            size_of::<BITMAPINFOHEADER>(),
        );
        let out = std::slice::from_raw_parts_mut(ptr.add(size_of::<BITMAPINFOHEADER>()), w * h * 4);
        // Bottom-up BGRA, composited over white.
        for y in 0..h {
            let src = &img.px[(h - 1 - y) * w * 4..(h - y) * w * 4];
            let dst = &mut out[y * w * 4..(y + 1) * w * 4];
            for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                let a = u16::from(s[3]);
                let over = |c: u8| ((u16::from(c) * a + 255 * (255 - a)) / 255) as u8;
                d[0] = over(s[2]);
                d[1] = over(s[1]);
                d[2] = over(s[0]);
                d[3] = 255;
            }
        }
        let _ = GlobalUnlock(global);
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        if !opened {
            let _ = GlobalFree(Some(global));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(u32::from(CF_DIB.0), Some(HANDLE(global.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(global));
        }
        ok
    }
}

/// RGBA PNG; opaque images are written as RGB (smaller).
pub fn save_png(img: &Rgba, path: &Path) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let opaque = img.px.chunks_exact(4).all(|p| p[3] == 255);
    let result = if opaque {
        let rgb: Vec<u8> = img.px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        image::save_buffer_with_format(path, &rgb, img.width, img.height, image::ColorType::Rgb8, image::ImageFormat::Png)
    } else {
        image::save_buffer_with_format(path, &img.px, img.width, img.height, image::ColorType::Rgba8, image::ImageFormat::Png)
    };
    result.map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load_png(path: &Path) -> Result<Rgba, String> {
    let img = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.into_rgba8();
    Ok(Rgba { width: img.width(), height: img.height(), px: img.into_raw() })
}

/// Where a shot not kept in «Знімки екрана» waits for the editor; older ones (a day) go.
pub fn temp_edit_path() -> PathBuf {
    let dir = std::env::temp_dir().join("LiteShell").join("snips");
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(24 * 3600));
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    dir.join(format!("snip-{stamp}.png"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_mask_keeps_the_inside_only() {
        let mut img = Rgba { width: 10, height: 10, px: vec![255; 400] };
        // A triangle: (0,0) (10,0) (0,10).
        mask_outline(&mut img, &[POINT { x: 0, y: 0 }, POINT { x: 10, y: 0 }, POINT { x: 0, y: 10 }]);
        let alpha = |x: usize, y: usize| img.px[(y * 10 + x) * 4 + 3];
        assert_eq!(alpha(1, 1), 255);
        assert_eq!(alpha(8, 8), 0);
        assert_eq!(alpha(9, 0), 255);
        assert_eq!(alpha(9, 9), 0);
    }
}
