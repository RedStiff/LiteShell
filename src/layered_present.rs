//! The bar's frames to the screen without OpenGL presenting into the window.
//!
//! A GL window shows whatever its redirection surface last held; on some events that
//! surface is dropped and the window stays empty until the next present (WSLg's `msrdc`
//! starting every ~100 s blanked the bar for a frame or more; on a legacy Intel driver any
//! z-order change did). GDI windows lived through the same moments, because the system
//! keeps their bitmap. So the bar renders into a framebuffer object, reads it back into a
//! DIB and hands that to the window with `UpdateLayeredWindow` (per-pixel alpha, the
//! system keeps the copy). No `SwapBuffers` on the window: the legacy driver's frame
//! offset and its hangs on style changes do not apply either.

use glow::HasContext as _;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, UpdateLayeredWindow, GWL_EXSTYLE, ULW_ALPHA, WS_EX_LAYERED,
};

/// Where the pixels must still take clicks: everything but the click-through band
/// (`overflow_px` wide on the inner side of the bar, per edge) — a bar at 0 % opacity is
/// fully transparent, and a layered window lets clicks through alpha 0.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Band {
    /// The band is on top (a bar at the bottom edge).
    Top(i32),
    Bottom(i32),
    Left(i32),
    Right(i32),
}

pub(crate) struct LayeredTarget {
    fbo: glow::Framebuffer,
    rbo: glow::Renderbuffer,
    width: i32,
    height: i32,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

/// Windows presented this way: their WS_EX_LAYERED is kept through winit's style rewrites
/// (`ui::taskbar_created_guard`).
static LAYERED: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn is_layered(hwnd: HWND) -> bool {
    LAYERED.lock().map(|l| l.contains(&(hwnd.0 as isize))).unwrap_or(false)
}

pub(crate) fn forget(hwnd: HWND) {
    if let Ok(mut l) = LAYERED.lock() {
        l.retain(|h| *h != hwnd.0 as isize);
    }
}

/// Turns `hwnd` into a layered window (before its first `present`).
pub(crate) fn make_layered(hwnd: HWND) {
    if let Ok(mut l) = LAYERED.lock() {
        if !l.contains(&(hwnd.0 as isize)) {
            l.push(hwnd.0 as isize);
        }
    }
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if ex & WS_EX_LAYERED.0 as i32 == 0 {
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED.0 as i32);
        }
    }
}

impl LayeredTarget {
    /// A target of `width` × `height` pixels, or `None` (the caller keeps presenting by GL).
    pub(crate) fn new(gl: &glow::Context, width: i32, height: i32) -> Option<Self> {
        let (width, height) = (width.max(1), height.max(1));
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Bottom-up: the rows come in GL's order (row 0 at the bottom).
                    biHeight: height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap.into());
            let (Ok(fbo), Ok(rbo)) = (gl.create_framebuffer(), gl.create_renderbuffer()) else {
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            };
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rbo));
            gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, width, height);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(rbo));
            let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            let target = Self { fbo, rbo, width, height, dc, bitmap, old, bits: bits as *mut u8 };
            if !complete {
                target.destroy(gl);
                return None;
            }
            Some(target)
        }
    }

    pub(crate) fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    /// Draw calls from here on go into the target.
    pub(crate) fn bind(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.viewport(0, 0, self.width, self.height);
        }
    }

    /// The finished frame to `hwnd` (premultiplied alpha, as egui draws it).
    pub(crate) fn present(&self, gl: &glow::Context, hwnd: HWND, band: Option<Band>) -> Result<(), String> {
        let len = (self.width * self.height * 4) as usize;
        let pixels = unsafe { std::slice::from_raw_parts_mut(self.bits, len) };
        unsafe {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.read_pixels(
                0,
                0,
                self.width,
                self.height,
                glow::BGRA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(pixels)),
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        floor_alpha(pixels, self.width, self.height, band);
        let size = SIZE { cx: self.width, cy: self.height };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&size),
                Some(self.dc),
                Some(&origin),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .map_err(|err| format!("UpdateLayeredWindow failed: {err}"))
    }

    pub(crate) fn destroy(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_renderbuffer(self.rbo);
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Alpha 0 → 1 outside the click-through band (invisible: premultiplied black at 1/255),
/// so the bar keeps taking the clicks it took as a GL window. `pixels` are bottom-up BGRA.
fn floor_alpha(pixels: &mut [u8], width: i32, height: i32, band: Option<Band>) {
    let (w, h) = (width.max(0) as usize, height.max(0) as usize);
    // Top-down client rows / columns that take clicks.
    let (mut x0, mut x1, mut y0, mut y1) = (0usize, w, 0usize, h);
    match band {
        Some(Band::Top(px)) => y0 = (px.max(0) as usize).min(h),
        Some(Band::Bottom(px)) => y1 = h.saturating_sub(px.max(0) as usize),
        Some(Band::Left(px)) => x0 = (px.max(0) as usize).min(w),
        Some(Band::Right(px)) => x1 = w.saturating_sub(px.max(0) as usize),
        None => {}
    }
    for top_down in y0..y1 {
        let row = h - 1 - top_down;
        let start = (row * w + x0) * 4;
        let end = (row * w + x1) * 4;
        for px in pixels[start..end].chunks_exact_mut(4) {
            if px[3] == 0 {
                px[3] = 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2 × 3 image, bottom-up: rows 0 (bottom) .. 2 (top), all transparent.
    fn image() -> Vec<u8> {
        vec![0u8; 2 * 3 * 4]
    }

    fn alpha(pixels: &[u8], x: usize, top_down_y: usize) -> u8 {
        let row = 3 - 1 - top_down_y;
        pixels[(row * 2 + x) * 4 + 3]
    }

    #[test]
    fn band_on_top_stays_click_through() {
        let mut px = image();
        floor_alpha(&mut px, 2, 3, Some(Band::Top(1)));
        assert_eq!(alpha(&px, 0, 0), 0);
        assert_eq!(alpha(&px, 1, 0), 0);
        assert_eq!(alpha(&px, 0, 1), 1);
        assert_eq!(alpha(&px, 1, 2), 1);
    }

    #[test]
    fn band_at_bottom_and_sides() {
        let mut px = image();
        floor_alpha(&mut px, 2, 3, Some(Band::Bottom(2)));
        assert_eq!(alpha(&px, 0, 0), 1);
        assert_eq!(alpha(&px, 0, 1), 0);
        assert_eq!(alpha(&px, 1, 2), 0);
        let mut px = image();
        floor_alpha(&mut px, 2, 3, Some(Band::Right(1)));
        assert_eq!(alpha(&px, 0, 1), 1);
        assert_eq!(alpha(&px, 1, 1), 0);
    }

    #[test]
    fn drawn_pixels_keep_their_alpha() {
        let mut px = image();
        px[3] = 200;
        floor_alpha(&mut px, 2, 3, None);
        assert_eq!(px[3], 200);
        assert!(px.chunks_exact(4).all(|p| p[3] >= 1));
    }
}
