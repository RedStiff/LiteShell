//! PrtSc region snip — LiteShell's own overlay, not `ms-screenclip:` / Snipping Tool.
//! Like the stock one: the screen freezes (shot taken first, so the overlay never captures
//! itself), dims, the user drags a rectangle with a crosshair; that part shows undimmed.
//! Mouse-up returns the rectangle; Esc / right click cancel. One topmost popup over the
//! whole virtual screen, plain GDI, modal message loop on the calling (worker) thread.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint,
    FrameRect, GetDC, GetStockObject, HBITMAP, HBRUSH, HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT,
    ReleaseDC, SRCCOPY, SelectObject, WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_TOPMOST,
    IDC_CROSS, KillTimer, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, SW_SHOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, TranslateMessage, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

/// Smaller drags are accidental clicks: ignored, the overlay stays (as in Windows).
const MIN_SIDE: i32 = 3;
const TIMER_ID: usize = 1;
/// Esc is polled too — the overlay may not get keyboard focus under the foreground lock.
const TIMER_MS: u32 = 30;
/// Every N ticks re-assert topmost, in case the bar re-raised itself above the overlay.
const TOPMOST_EVERY: u32 = 16;

struct Overlay {
    width: i32,
    height: i32,
    bright: Dc,
    dim: Dc,
    back: Dc,
    anchor: Option<POINT>,
    current: POINT,
    ticks: u32,
    /// `Some(None)` cancelled, `Some(Some(rect))` selected (client coords).
    result: Option<Option<RECT>>,
}

/// Memory DC with one bitmap selected in; `owned` bitmaps are deleted with it.
struct Dc {
    dc: HDC,
    old: HGDIOBJ,
    bitmap: HBITMAP,
    owned: bool,
}

impl Dc {
    unsafe fn new(screen: HDC, bitmap: HBITMAP, owned: bool) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(Some(screen));
            if dc.is_invalid() {
                if owned {
                    let _ = DeleteObject(bitmap.into());
                }
                return None;
            }
            let old = SelectObject(dc, bitmap.into());
            Some(Self {
                dc,
                old,
                bitmap,
                owned,
            })
        }
    }
}

impl Drop for Dc {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            if self.owned {
                let _ = DeleteObject(self.bitmap.into());
            }
        }
    }
}

thread_local! {
    static STATE: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

/// `frozen` — the virtual screen `screen` captured just before (stays owned by the caller,
/// deselected again on return). `Ok(Some(rect))` in virtual-screen pixels, `Ok(None)` if
/// cancelled, `Err` if the overlay could not be created.
pub fn select_region(frozen: HBITMAP, screen: RECT) -> Result<Option<RECT>, String> {
    let (width, height) = (screen.right - screen.left, screen.bottom - screen.top);
    let overlay = unsafe { build(frozen, width, height) }.ok_or("overlay DCs / bitmaps failed")?;
    STATE.with(|s| *s.borrow_mut() = Some(overlay));
    let result = unsafe { run_window(screen) };
    // Drops the DCs: `frozen` is free to be selected elsewhere for the crop.
    let overlay = STATE.with(|s| s.borrow_mut().take());
    result?;
    Ok(overlay.and_then(|o| o.result.flatten()).map(|r| RECT {
        left: r.left + screen.left,
        top: r.top + screen.top,
        right: r.right + screen.left,
        bottom: r.bottom + screen.top,
    }))
}

unsafe fn build(frozen: HBITMAP, width: i32, height: i32) -> Option<Overlay> {
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let built = (|| {
            let bright = Dc::new(screen, frozen, false)?;
            let dim = Dc::new(screen, dimmed_copy(screen, bright.dc, width, height)?, true)?;
            let back_bitmap = CreateCompatibleBitmap(screen, width, height);
            if back_bitmap.is_invalid() {
                return None;
            }
            let back = Dc::new(screen, back_bitmap, true)?;
            let _ = BitBlt(back.dc, 0, 0, width, height, Some(dim.dc), 0, 0, SRCCOPY);
            Some(Overlay {
                width,
                height,
                bright,
                dim,
                back,
                anchor: None,
                current: POINT::default(),
                ticks: 0,
                result: None,
            })
        })();
        ReleaseDC(None, screen);
        built
    }
}

/// 32-bit top-down DIB of `source` at ~56 % brightness.
unsafe fn dimmed_copy(screen: HDC, source: HDC, width: i32, height: i32) -> Option<HBITMAP> {
    unsafe {
        let info = BITMAPINFO {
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
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap =
            CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            return None;
        }
        let dc = CreateCompatibleDC(Some(screen));
        let old = SelectObject(dc, bitmap.into());
        let copied = BitBlt(dc, 0, 0, width, height, Some(source), 0, 0, SRCCOPY).is_ok();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        if !copied {
            let _ = DeleteObject(bitmap.into());
            return None;
        }
        let pixels =
            std::slice::from_raw_parts_mut(bits.cast::<u8>(), width as usize * height as usize * 4);
        for px in pixels.chunks_exact_mut(4) {
            for c in &mut px[..3] {
                *c = (u16::from(*c) * 9 / 16) as u8;
            }
        }
        Some(bitmap)
    }
}

/// Returns once the user selected or cancelled (see `Overlay::result`).
unsafe fn run_window(screen: RECT) -> Result<(), String> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let class_name = w!("LiteShellSnipOverlay");
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: class_name,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            ..Default::default()
        };
        // 0 on the second snip too (class already registered) — CreateWindowExW decides.
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("LiteShell snip"),
            WS_POPUP,
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            None,
            None,
            Some(module.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        SetTimer(Some(hwnd), TIMER_ID, TIMER_MS, None);

        let mut msg = MSG::default();
        let mut finished = false;
        loop {
            let status = GetMessageW(&mut msg, None, 0, 0);
            if status.0 == 0 {
                finished = true;
                break;
            }
            if status.0 == -1 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let _ = DestroyWindow(hwnd);
        if finished {
            Ok(())
        } else {
            Err("GetMessageW failed".into())
        }
    }
}

fn finish(result: Option<RECT>) {
    STATE.with(|s| {
        if let Some(o) = s.borrow_mut().as_mut() {
            o.result.get_or_insert(result);
        }
    });
    unsafe {
        let _ = ReleaseCapture();
        PostQuitMessage(0);
    }
}

fn lparam_point(lparam: LPARAM, width: i32, height: i32) -> POINT {
    // Signed: with capture the cursor may be left of / above the client area.
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    POINT {
        x: x.clamp(0, width - 1),
        y: y.clamp(0, height - 1),
    }
}

/// Inclusive drag corners → half-open pixel rect.
fn selection(anchor: POINT, current: POINT) -> RECT {
    RECT {
        left: anchor.x.min(current.x),
        top: anchor.y.min(current.y),
        right: anchor.x.max(current.x) + 1,
        bottom: anchor.y.max(current.y) + 1,
    }
}

fn union_inflated(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left) - 2,
        top: a.top.min(b.top) - 2,
        right: a.right.max(b.right) + 2,
        bottom: a.bottom.max(b.bottom) + 2,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            // Spans monitors of different DPI: keep the virtual-screen rect as created.
            WM_DPICHANGED => LRESULT(0),
            WM_PAINT => {
                paint(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                STATE.with(|s| {
                    if let Some(o) = s.borrow_mut().as_mut() {
                        let pt = lparam_point(lparam, o.width, o.height);
                        o.anchor = Some(pt);
                        o.current = pt;
                        let r = selection(pt, pt);
                        let _ = InvalidateRect(Some(hwnd), Some(&union_inflated(r, r)), false);
                    }
                });
                SetCapture(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                STATE.with(|s| {
                    if let Some(o) = s.borrow_mut().as_mut() {
                        if let Some(anchor) = o.anchor {
                            let before = selection(anchor, o.current);
                            o.current = lparam_point(lparam, o.width, o.height);
                            let after = selection(anchor, o.current);
                            let _ = InvalidateRect(
                                Some(hwnd),
                                Some(&union_inflated(before, after)),
                                false,
                            );
                        }
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let picked = STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let o = s.as_mut()?;
                    let anchor = o.anchor.take()?;
                    o.current = lparam_point(lparam, o.width, o.height);
                    let rect = selection(anchor, o.current);
                    let _ = InvalidateRect(Some(hwnd), Some(&union_inflated(rect, rect)), false);
                    Some(rect)
                });
                match picked {
                    Some(r) if r.right - r.left >= MIN_SIDE && r.bottom - r.top >= MIN_SIDE => {
                        finish(Some(r))
                    }
                    _ => {
                        let _ = ReleaseCapture();
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN | WM_RBUTTONUP => {
                finish(None);
                LRESULT(0)
            }
            WM_KEYDOWN if wparam.0 == usize::from(VK_ESCAPE.0) => {
                finish(None);
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_ID => {
                if GetAsyncKeyState(i32::from(VK_ESCAPE.0)) as u16 & 0x8000 != 0 {
                    finish(None);
                } else {
                    let raise = STATE.with(|s| {
                        s.borrow_mut().as_mut().is_some_and(|o| {
                            o.ticks = o.ticks.wrapping_add(1);
                            o.ticks % TOPMOST_EVERY == 0
                        })
                    });
                    if raise {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Dim shot everywhere, the selection undimmed with a white frame. Composed in the back
/// buffer for the dirty rect only, then one blit — no flicker while dragging.
unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        STATE.with(|s| {
            let s = s.borrow();
            let Some(o) = s.as_ref() else {
                return;
            };
            let rc = ps.rcPaint;
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            let back = o.back.dc;
            let _ = BitBlt(
                back,
                rc.left,
                rc.top,
                w,
                h,
                Some(o.dim.dc),
                rc.left,
                rc.top,
                SRCCOPY,
            );
            if let Some(anchor) = o.anchor {
                let sel = selection(anchor, o.current);
                let _ = BitBlt(
                    back,
                    sel.left,
                    sel.top,
                    sel.right - sel.left,
                    sel.bottom - sel.top,
                    Some(o.bright.dc),
                    sel.left,
                    sel.top,
                    SRCCOPY,
                );
                let frame = RECT {
                    left: sel.left - 1,
                    top: sel.top - 1,
                    right: sel.right + 1,
                    bottom: sel.bottom + 1,
                };
                FrameRect(back, &frame, HBRUSH(GetStockObject(WHITE_BRUSH).0));
            }
            let _ = BitBlt(
                dc,
                rc.left,
                rc.top,
                w,
                h,
                Some(back),
                rc.left,
                rc.top,
                SRCCOPY,
            );
        });
        let _ = EndPaint(hwnd, &ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_is_normalized_half_open() {
        let r = selection(POINT { x: 10, y: 20 }, POINT { x: 4, y: 25 });
        assert_eq!((r.left, r.top, r.right, r.bottom), (4, 20, 11, 26));
        let click = selection(POINT { x: 3, y: 3 }, POINT { x: 3, y: 3 });
        assert!(click.right - click.left < MIN_SIDE);
    }

    /// Live desktop only: `cargo test --bin liteshell snip_overlay -- --ignored`.
    /// Real overlay window, driven by posted mouse messages: a drag selects, right click cancels.
    #[test]
    #[ignore]
    fn overlay_drag_selects_and_right_click_cancels() {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

        fn drive(messages: &'static [(u32, isize)]) {
            std::thread::spawn(move || unsafe {
                let hwnd = (0..100)
                    .find_map(|_| {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        FindWindowW(w!("LiteShellSnipOverlay"), None).ok()
                    })
                    .expect("overlay window");
                for &(msg, lp) in messages {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(lp));
                }
            });
        }
        let screen = RECT { left: 0, top: 0, right: 400, bottom: 300 };
        let frozen = unsafe {
            let dc = GetDC(None);
            let b = CreateCompatibleBitmap(dc, 400, 300);
            ReleaseDC(None, dc);
            b
        };
        drive(&[
            (WM_LBUTTONDOWN, (20 << 16) | 10),
            (WM_MOUSEMOVE, (60 << 16) | 90),
            (WM_LBUTTONUP, (60 << 16) | 90),
        ]);
        let r = select_region(frozen, screen).expect("overlay").expect("selection");
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 20, 91, 61));
        drive(&[(WM_LBUTTONDOWN, 0), (WM_LBUTTONUP, 0), (WM_RBUTTONUP, 0)]);
        assert!(select_region(frozen, screen).expect("overlay").is_none());
        unsafe {
            let _ = DeleteObject(frozen.into());
        }
    }

    #[test]
    fn lparam_point_is_signed_and_clamped() {
        let lp = LPARAM((((-5i16 as u16) as isize) << 16) | (-7i16 as u16) as isize);
        let pt = lparam_point(lp, 100, 50);
        assert_eq!((pt.x, pt.y), (0, 0));
        let pt = lparam_point(LPARAM((60 << 16) | 120), 100, 50);
        assert_eq!((pt.x, pt.y), (99, 49));
    }
}
