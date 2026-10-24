//! PrtSc snip — LiteShell's own overlay, not `ms-screenclip:` / Snipping Tool.
//! Like the stock one: the screen freezes (shot taken first, so the overlay never captures
//! itself) and dims; a toolbar at the top of the cursor's monitor picks the mode:
//! - «Прямокутник» — drag a rectangle (crosshair guides, live size);
//! - «Довільна форма» — draw an outline; the shot is its bounding box, the outside cut away;
//! - «Вікно» — the window under the cursor lights up, a click takes it;
//! - «Екран» — the monitor under the cursor, a click takes it;
//! - «Усі екрани» — a click (or Enter) takes the whole virtual screen.
//!
//! Tab / Shift+Tab or 1–5 switch modes, Enter takes the lit target, Esc / right click cancel.
//! The mode is remembered for the next snip. One topmost popup over the whole virtual screen,
//! plain GDI into a back buffer clipped to the update region, modal message loop on the
//! calling (worker) thread.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetColorizationColor, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    ALTERNATE, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CombineRgn, CreatePolygonRgn, Polyline, RGN_AND,
    CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, CreatePen,
    CreateRectRgn, CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FW_SEMIBOLD, FillRect,
    GetDC, GetTextExtentPoint32W, GetUpdateRgn, HBITMAP, HDC, HGDIOBJ, InvalidateRect, LOGFONTW,
    MONITOR_DEFAULTTONEAREST, MonitorFromPoint, PAINTSTRUCT, PS_SOLID, ReleaseDC, RoundRect,
    SRCCOPY, SelectClipRgn, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_1, VK_5, VK_ESCAPE,
    VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GWL_EXSTYLE,
    GetClassNameW, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, HTCLIENT,
    HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IsIconic, IsWindowVisible, KillTimer, LoadCursorW, MSG,
    PostQuitMessage, RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TranslateMessage, WM_DPICHANGED,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

/// Smaller drags are accidental clicks: ignored, the overlay stays (as in Windows).
const MIN_SIDE: i32 = 3;
const TIMER_ID: usize = 1;
/// Esc is polled too — the overlay may not get keyboard focus under the foreground lock.
const TIMER_MS: u32 = 30;
/// Every N ticks re-assert topmost, in case the bar re-raised itself above the overlay.
const TOPMOST_EVERY: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Rect,
    Free,
    Window,
    Monitor,
    All,
}

const MODES: [Mode; 5] = [Mode::Rect, Mode::Free, Mode::Window, Mode::Monitor, Mode::All];

/// The mode the last snip ended in (index into `MODES`).
static LAST_MODE: AtomicU8 = AtomicU8::new(0);

pub fn set_mode(mode: Mode) {
    let i = MODES.iter().position(|m| *m == mode).unwrap_or(0);
    LAST_MODE.store(i as u8, Ordering::Relaxed);
}

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Rect => crate::loc::t("Прямокутник", "Rectangle"),
        Mode::Free => crate::loc::t("Довільна форма", "Freeform"),
        Mode::Window => crate::loc::t("Вікно", "Window"),
        Mode::Monitor => crate::loc::t("Екран", "Screen"),
        Mode::All => crate::loc::t("Усі екрани", "All screens"),
    }
}

// Dark toolbar, like the stock snip bar in either theme (it floats over a dimmed shot).
const PANEL: COLORREF = COLORREF(0x002C_2C2C);
const PANEL_BORDER: COLORREF = COLORREF(0x0050_5050);
const BUTTON_HOT: COLORREF = COLORREF(0x0040_4040);
const TEXT: COLORREF = COLORREF(0x00F2_F2F2);
const MUTED: COLORREF = COLORREF(0x00A8_A8A8);
const GUIDE: COLORREF = COLORREF(0x00C8_C8C8);

struct Overlay {
    width: i32,
    height: i32,
    bright: Dc,
    dim: Dc,
    back: Dc,
    mode: Mode,
    anchor: Option<POINT>,
    /// «Довільна форма»: the outline drawn so far (client coords) while the button is down.
    outline: Vec<POINT>,
    drawing: bool,
    /// The cursor (client coords).
    current: POINT,
    /// Visible top-level windows, front to back (client coords).
    windows: Vec<RECT>,
    monitors: Vec<RECT>,
    /// Toolbar: the panel, its mode buttons then ✕, and the hint line under it.
    toolbar: RECT,
    buttons: [RECT; MODES.len() + 1],
    hint: RECT,
    hot: Option<usize>,
    /// A click in Window / Monitor / All mode went down outside the toolbar.
    armed: bool,
    font: Gdi,
    bold: Gdi,
    small: Gdi,
    scale: f32,
    accent: COLORREF,
    ticks: u32,
    /// Keys seen down at the last poll (Tab, 1–4, Enter) — edges only, when not focused.
    polled: u16,
    /// `Some(None)` cancelled, `Some(Some(rect))` selected (client coords).
    result: Option<Option<Selection>>,
}

/// A GDI object deleted on drop.
struct Gdi(HGDIOBJ);

impl Drop for Gdi {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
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

/// What the user took: `rect`, and for «Довільна форма» the `outline` inside it (both in
/// virtual-screen pixels; empty = the whole rectangle).
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub rect: RECT,
    pub outline: Vec<POINT>,
}

impl Selection {
    fn whole(rect: RECT) -> Self {
        Self { rect, outline: Vec::new() }
    }
}

/// `frozen` — the virtual screen `screen` captured just before (stays owned by the caller,
/// deselected again on return). `Ok(Some(selection))` in virtual-screen pixels, `Ok(None)`
/// if cancelled, `Err` if the overlay could not be created.
pub fn select_region(frozen: HBITMAP, screen: RECT) -> Result<Option<Selection>, String> {
    // Before the overlay exists: it must not be among the windows to pick.
    let windows = visible_windows(screen);
    let monitors: Vec<RECT> = crate::work_area::list_monitor_rects()
        .into_iter()
        .map(|r| offset(r, -screen.left, -screen.top))
        .collect();
    let overlay = unsafe { build(frozen, screen, windows, monitors) }
        .ok_or("overlay DCs / bitmaps failed")?;
    STATE.with(|s| *s.borrow_mut() = Some(overlay));
    let result = unsafe { run_window(screen) };
    // Drops the DCs: `frozen` is free to be selected elsewhere for the crop.
    let overlay = STATE.with(|s| s.borrow_mut().take());
    result?;
    if let Some(o) = overlay.as_ref() {
        set_mode(o.mode);
    }
    Ok(overlay.and_then(|o| o.result.flatten()).map(|sel| Selection {
        rect: offset(sel.rect, screen.left, screen.top),
        outline: sel
            .outline
            .iter()
            .map(|p| POINT { x: p.x + screen.left, y: p.y + screen.top })
            .collect(),
    }))
}

fn offset(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Windows a «Вікно» click may take: visible, not minimized or cloaked (other desks, hidden
/// UWP frames), not click-through (accent borders, overlays), DWM frame bounds clipped to the
/// screen; the desktop and its wallpaper windows are left to the monitor fallback.
fn visible_windows(screen: RECT) -> Vec<RECT> {
    struct Walk {
        screen: RECT,
        out: Vec<RECT>,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        unsafe {
            let walk = &mut *(data.0 as *mut Walk);
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return BOOL(1);
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TRANSPARENT.0 != 0 {
                return BOOL(1);
            }
            let mut cloaked: u32 = 0;
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return BOOL(1);
            }
            let mut class = [0u16; 64];
            let n = GetClassNameW(hwnd, &mut class) as usize;
            let class = String::from_utf16_lossy(&class[..n.min(class.len())]);
            if matches!(class.as_str(), "Progman" | "WorkerW" | "LiteShellDesktop")
                || crate::desktop::hwnd() == Some(hwnd)
            {
                return BOOL(1);
            }
            let mut rect = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut rect as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
            .is_err()
            {
                return BOOL(1);
            }
            if let Some(r) = intersect(rect, walk.screen) {
                if r.right - r.left >= 8 && r.bottom - r.top >= 8 {
                    walk.out
                        .push(offset(r, -walk.screen.left, -walk.screen.top));
                }
            }
            BOOL(1)
        }
    }
    let mut walk = Walk {
        screen,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut walk as *mut Walk as isize));
    }
    walk.out
}

fn accent_color() -> COLORREF {
    let (mut argb, mut opaque) = (0u32, BOOL(0));
    if unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) }.is_ok() && argb != 0 {
        let (r, g, b) = ((argb >> 16) & 0xFF, (argb >> 8) & 0xFF, argb & 0xFF);
        return COLORREF(r | (g << 8) | (b << 16));
    }
    COLORREF(0x00D4_7800)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe fn make_font(px: i32, weight: i32) -> Gdi {
    let mut lf = LOGFONTW {
        lfHeight: -px,
        lfWeight: weight,
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    for (i, c) in "Segoe UI".encode_utf16().enumerate() {
        lf.lfFaceName[i] = c;
    }
    Gdi(unsafe { CreateFontIndirectW(&lf) }.into())
}

unsafe fn text_width(dc: HDC, font: &Gdi, text: &str) -> i32 {
    unsafe {
        let old = SelectObject(dc, font.0);
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide(text), &mut size);
        SelectObject(dc, old);
        size.cx
    }
}

unsafe fn build(
    frozen: HBITMAP,
    screen: RECT,
    windows: Vec<RECT>,
    monitors: Vec<RECT>,
) -> Option<Overlay> {
    let (width, height) = (screen.right - screen.left, screen.bottom - screen.top);
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }
        let built = (|| {
            let bright = Dc::new(screen_dc, frozen, false)?;
            let dim = Dc::new(
                screen_dc,
                dimmed_copy(screen_dc, bright.dc, width, height)?,
                true,
            )?;
            let back_bitmap = CreateCompatibleBitmap(screen_dc, width, height);
            if back_bitmap.is_invalid() {
                return None;
            }
            let back = Dc::new(screen_dc, back_bitmap, true)?;
            let _ = BitBlt(back.dc, 0, 0, width, height, Some(dim.dc), 0, 0, SRCCOPY);

            // The toolbar sits on the cursor's monitor, at its DPI.
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let scale = dpi_x.max(96) as f32 / 96.0;
            let px = |v: f32| (v * scale).round() as i32;
            let current = POINT {
                x: (cursor.x - screen.left).clamp(0, width - 1),
                y: (cursor.y - screen.top).clamp(0, height - 1),
            };
            let home = monitors
                .iter()
                .copied()
                .find(|m| contains(m, current))
                .unwrap_or(RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                });

            let font = make_font(px(14.0), FW_NORMAL.0 as i32);
            let bold = make_font(px(14.0), FW_SEMIBOLD.0 as i32);
            let small = make_font(px(12.0), FW_NORMAL.0 as i32);
            let pad = px(6.0);
            let button_h = px(32.0);
            let mut widths: Vec<i32> = MODES
                .iter()
                .map(|m| text_width(back.dc, &bold, mode_label(*m)) + px(28.0))
                .collect();
            widths.push(button_h);
            let total: i32 = widths.iter().sum::<i32>() + pad * (widths.len() as i32 + 1);
            let left = (home.left + home.right) / 2 - total / 2;
            let top = home.top + px(16.0);
            let toolbar = RECT {
                left,
                top,
                right: left + total,
                bottom: top + button_h + pad * 2,
            };
            let mut buttons = [RECT::default(); MODES.len() + 1];
            let mut x = left + pad;
            for (i, w) in widths.iter().enumerate() {
                buttons[i] = RECT {
                    left: x,
                    top: top + pad,
                    right: x + w,
                    bottom: top + pad + button_h,
                };
                x += w + pad;
            }
            let hint = RECT {
                left: toolbar.left - px(80.0),
                top: toolbar.bottom + px(4.0),
                right: toolbar.right + px(80.0),
                bottom: toolbar.bottom + px(24.0),
            };
            let mode = MODES[usize::from(LAST_MODE.load(Ordering::Relaxed)).min(MODES.len() - 1)];
            Some(Overlay {
                width,
                height,
                bright,
                dim,
                back,
                mode,
                anchor: None,
                outline: Vec::new(),
                drawing: false,
                current,
                windows,
                monitors,
                toolbar,
                buttons,
                hint,
                hot: None,
                armed: false,
                font,
                bold,
                small,
                scale,
                accent: accent_color(),
                ticks: 0,
                polled: 0,
                result: None,
            })
        })();
        ReleaseDC(None, screen_dc);
        built
    }
}

impl Overlay {
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn toolbar_visible(&self) -> bool {
        self.anchor.is_none() && !self.drawing
    }

    /// Bounding box of the outline (half-open), `None` while it is empty.
    fn outline_bounds(&self) -> Option<RECT> {
        let first = self.outline.first()?;
        let mut r = RECT { left: first.x, top: first.y, right: first.x + 1, bottom: first.y + 1 };
        for p in &self.outline {
            r.left = r.left.min(p.x);
            r.top = r.top.min(p.y);
            r.right = r.right.max(p.x + 1);
            r.bottom = r.bottom.max(p.y + 1);
        }
        Some(r)
    }

    fn button_at(&self, p: POINT) -> Option<usize> {
        if !self.toolbar_visible() {
            return None;
        }
        self.buttons.iter().position(|b| contains(b, p))
    }

    fn over_toolbar(&self, p: POINT) -> bool {
        self.toolbar_visible() && contains(&self.toolbar, p)
    }

    fn monitor_at(&self, p: POINT) -> RECT {
        self.monitors
            .iter()
            .copied()
            .find(|m| contains(m, p))
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: self.width,
                bottom: self.height,
            })
    }

    /// What a click (or Enter) takes now, lit undimmed.
    fn target(&self) -> Option<RECT> {
        match self.mode {
            Mode::Rect => self.anchor.map(|a| selection(a, self.current)),
            // Drawn as a polygon of its own, not a lit rectangle.
            Mode::Free => None,
            Mode::Window => {
                if self.over_toolbar(self.current) {
                    return None;
                }
                Some(
                    self.windows
                        .iter()
                        .copied()
                        .find(|w| contains(w, self.current))
                        .unwrap_or_else(|| self.monitor_at(self.current)),
                )
            }
            Mode::Monitor => Some(self.monitor_at(self.current)),
            Mode::All => Some(RECT {
                left: 0,
                top: 0,
                right: self.width,
                bottom: self.height,
            }),
        }
    }

    /// Where the «W × H» badge goes for `sel`: under its bottom-right corner, inside when
    /// there is no room below.
    fn size_badge(&self, sel: RECT) -> RECT {
        let (w, h) = (self.px(96.0), self.px(24.0));
        let gap = self.px(6.0);
        let right = sel.right.min(self.width).max(sel.left + w).min(self.width);
        let top = if sel.bottom + gap + h <= self.height {
            sel.bottom + gap
        } else {
            (sel.bottom - gap - h).max(0)
        };
        RECT {
            left: right - w,
            top,
            right,
            bottom: top + h,
        }
    }

    /// Everything the cursor position draws: target + frame, size badge, guides, toolbar hover.
    fn dirty(&self) -> Vec<RECT> {
        let mut out = Vec::new();
        let f = self.px(3.0);
        if let Some(t) = self.target() {
            out.push(RECT {
                left: t.left - f,
                top: t.top - f,
                right: t.right + f,
                bottom: t.bottom + f,
            });
            if self.mode == Mode::Rect || self.mode == Mode::Window {
                out.push(self.size_badge(t));
            }
        }
        if let Some(b) = self.outline_bounds().filter(|_| self.drawing) {
            let f = self.px(4.0);
            out.push(RECT { left: b.left - f, top: b.top - f, right: b.right + f, bottom: b.bottom + f });
        }
        if self.mode == Mode::Rect && self.anchor.is_none() {
            let c = self.current;
            out.push(RECT {
                left: c.x - 1,
                top: 0,
                right: c.x + 2,
                bottom: self.height,
            });
            out.push(RECT {
                left: 0,
                top: c.y - 1,
                right: self.width,
                bottom: c.y + 2,
            });
        }
        out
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
            // WM_SETCURSOR picks: crosshair over the shot, arrow over the toolbar.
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
        // Only the process with the last input may take the foreground: an empty mouse input
        // makes that LiteShell (the PrtSc came through the hook, not to us).
        crate::hotkey::unlock_foreground();
        if !SetForegroundWindow(hwnd).as_bool() {
            crate::logutil::info("snip: SetForegroundWindow refused — keys polled");
        }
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

fn finish(result: Option<Selection>) {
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

fn invalidate(hwnd: HWND, rects: &[RECT]) {
    for r in rects {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), Some(r), false);
        }
    }
}

/// Apply `change` to the overlay, repainting what it moved (before and after).
fn update(hwnd: HWND, change: impl FnOnce(&mut Overlay)) {
    STATE.with(|s| {
        if let Some(o) = s.borrow_mut().as_mut() {
            let (before, toolbar_before, hot_before, mode_before) =
                (o.dirty(), o.toolbar_visible(), o.hot, o.mode);
            change(o);
            if o.mode != mode_before || o.toolbar_visible() != toolbar_before {
                // Mode / toolbar change: the hint and every lit area move — repaint it all.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return;
            }
            invalidate(hwnd, &before);
            invalidate(hwnd, &o.dirty());
            if o.hot != hot_before {
                invalidate(hwnd, &[o.toolbar]);
            }
        }
    });
}

fn cycle_mode(o: &mut Overlay, back: bool) {
    let i = MODES.iter().position(|m| *m == o.mode).unwrap_or(0);
    let n = MODES.len();
    o.mode = MODES[if back { (i + n - 1) % n } else { (i + 1) % n }];
    o.anchor = None;
    o.drawing = false;
    o.outline.clear();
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
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                let arrow = STATE.with(|s| {
                    s.borrow()
                        .as_ref()
                        .is_some_and(|o| o.over_toolbar(o.current))
                });
                let cursor = LoadCursorW(None, if arrow { IDC_ARROW } else { IDC_CROSS });
                if let Ok(cursor) = cursor {
                    SetCursor(Some(cursor));
                }
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                let mut close = false;
                update(hwnd, |o| {
                    let pt = lparam_point(lparam, o.width, o.height);
                    o.current = pt;
                    if let Some(i) = o.button_at(pt) {
                        if i < MODES.len() {
                            o.mode = MODES[i];
                        } else {
                            close = true;
                        }
                    } else if o.over_toolbar(pt) {
                    } else if o.mode == Mode::Free {
                        o.drawing = true;
                        o.outline = vec![pt];
                    } else if o.mode == Mode::Rect {
                        o.anchor = Some(pt);
                    } else {
                        o.armed = true;
                    }
                });
                if close {
                    finish(None);
                } else {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                update(hwnd, |o| {
                    o.current = lparam_point(lparam, o.width, o.height);
                    o.hot = o.button_at(o.current);
                    if o.drawing {
                        let last = o.outline.last().copied().unwrap_or(o.current);
                        if (last.x - o.current.x).abs() + (last.y - o.current.y).abs() >= 2 {
                            o.outline.push(o.current);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let mut picked: Option<Selection> = None;
                update(hwnd, |o| {
                    o.current = lparam_point(lparam, o.width, o.height);
                    if std::mem::take(&mut o.drawing) {
                        o.outline.push(o.current);
                        let bounds = o.outline_bounds();
                        let outline = std::mem::take(&mut o.outline);
                        if let Some(r) = bounds {
                            if outline.len() >= 3
                                && r.right - r.left >= MIN_SIDE
                                && r.bottom - r.top >= MIN_SIDE
                            {
                                picked = Some(Selection { rect: r, outline });
                            }
                        }
                    } else if let Some(anchor) = o.anchor.take() {
                        let r = selection(anchor, o.current);
                        if r.right - r.left >= MIN_SIDE && r.bottom - r.top >= MIN_SIDE {
                            picked = Some(Selection::whole(r));
                        }
                    } else if std::mem::take(&mut o.armed) {
                        picked = o.target().map(Selection::whole);
                    }
                });
                match picked {
                    Some(r) => finish(Some(r)),
                    None => {
                        let _ = ReleaseCapture();
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN | WM_RBUTTONUP => {
                finish(None);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let key = wparam.0 as u16;
                if key == VK_ESCAPE.0 {
                    finish(None);
                } else if key == VK_TAB.0 {
                    let back = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
                    update(hwnd, |o| cycle_mode(o, back));
                } else if (VK_1.0..=VK_5.0).contains(&key) {
                    update(hwnd, |o| {
                        o.mode = MODES[usize::from(key - VK_1.0)];
                        o.anchor = None;
                        o.drawing = false;
                        o.outline.clear();
                    });
                } else if key == VK_RETURN.0 {
                    let target = STATE.with(|s| {
                        s.borrow()
                            .as_ref()
                            .filter(|o| o.mode != Mode::Rect)
                            .and_then(Overlay::target)
                    });
                    if let Some(r) = target {
                        finish(Some(Selection::whole(r)));
                    }
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_ID => {
                if GetAsyncKeyState(i32::from(VK_ESCAPE.0)) as u16 & 0x8000 != 0 {
                    finish(None);
                } else {
                    if GetForegroundWindow() != hwnd {
                        // No keyboard focus (foreground lock): the mode keys by polling, on the
                        // press edge, as WM_KEYDOWN would deliver them.
                        let keys = [
                            VK_TAB.0,
                            VK_1.0,
                            VK_1.0 + 1,
                            VK_1.0 + 2,
                            VK_1.0 + 3,
                            VK_5.0,
                            VK_RETURN.0,
                        ];
                        let mut down = 0u16;
                        for (i, k) in keys.iter().enumerate() {
                            if GetAsyncKeyState(i32::from(*k)) as u16 & 0x8000 != 0 {
                                down |= 1 << i;
                            }
                        }
                        let before = STATE.with(|s| {
                            s.borrow_mut()
                                .as_mut()
                                .map_or(0, |o| std::mem::replace(&mut o.polled, down))
                        });
                        for (i, k) in keys.iter().enumerate() {
                            if down & (1 << i) != 0 && before & (1 << i) == 0 {
                                let _ =
                                    wndproc(hwnd, WM_KEYDOWN, WPARAM(usize::from(*k)), LPARAM(0));
                            }
                        }
                    }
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

unsafe fn fill(dc: HDC, r: RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        let _ = FillRect(dc, &r, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// A `t`-px frame just outside `r`.
unsafe fn frame(dc: HDC, r: RECT, t: i32, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        for side in [
            RECT {
                left: r.left - t,
                top: r.top - t,
                right: r.right + t,
                bottom: r.top,
            },
            RECT {
                left: r.left - t,
                top: r.bottom,
                right: r.right + t,
                bottom: r.bottom + t,
            },
            RECT {
                left: r.left - t,
                top: r.top,
                right: r.left,
                bottom: r.bottom,
            },
            RECT {
                left: r.right,
                top: r.top,
                right: r.right + t,
                bottom: r.bottom,
            },
        ] {
            let _ = FillRect(dc, &side, brush);
        }
        let _ = DeleteObject(brush.into());
    }
}

unsafe fn round_rect(dc: HDC, r: RECT, radius: i32, fill: COLORREF, border: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.into());
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(pen.into());
        let _ = DeleteObject(brush.into());
    }
}

unsafe fn text(dc: HDC, font: &Gdi, s: &str, mut r: RECT, color: COLORREF) {
    unsafe {
        let old = SelectObject(dc, font.0);
        let _ = SetTextColor(dc, color);
        let mut w = wide(s);
        let _ = DrawTextW(
            dc,
            &mut w,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
}

/// Compose into the back buffer (clipped to the update region), then one blit.
unsafe fn paint(hwnd: HWND) {
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        let have_region = !region.is_invalid() && GetUpdateRgn(hwnd, region, false).0 > 1;
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        STATE.with(|s| {
            let s = s.borrow();
            let Some(o) = s.as_ref() else {
                return;
            };
            let back = o.back.dc;
            if have_region {
                SelectClipRgn(back, Some(region));
            }
            let _ = SetBkMode(back, TRANSPARENT);
            let rc = ps.rcPaint;
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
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
            if o.mode == Mode::Rect && o.anchor.is_none() {
                let c = o.current;
                fill(
                    back,
                    RECT {
                        left: c.x,
                        top: 0,
                        right: c.x + 1,
                        bottom: o.height,
                    },
                    GUIDE,
                );
                fill(
                    back,
                    RECT {
                        left: 0,
                        top: c.y,
                        right: o.width,
                        bottom: c.y + 1,
                    },
                    GUIDE,
                );
            }
            if o.drawing && o.outline.len() >= 2 {
                // Inside the outline undimmed (clipped to it and to the update region), then
                // the outline itself.
                if o.outline.len() >= 3 {
                    if let Some(b) = o.outline_bounds() {
                        let shape = CreatePolygonRgn(&o.outline, ALTERNATE);
                        if !shape.is_invalid() {
                            if have_region {
                                let _ = CombineRgn(Some(shape), Some(shape), Some(region), RGN_AND);
                            }
                            SelectClipRgn(back, Some(shape));
                            let _ = BitBlt(
                                back,
                                b.left,
                                b.top,
                                b.right - b.left,
                                b.bottom - b.top,
                                Some(o.bright.dc),
                                b.left,
                                b.top,
                                SRCCOPY,
                            );
                            SelectClipRgn(back, if have_region { Some(region) } else { None });
                            let _ = DeleteObject(shape.into());
                        }
                    }
                }
                let pen = CreatePen(PS_SOLID, o.px(2.0).max(1), COLORREF(0x00FF_FFFF));
                let old = SelectObject(back, pen.into());
                let _ = Polyline(back, &o.outline);
                SelectObject(back, old);
                let _ = DeleteObject(pen.into());
            }
            if let Some(t) = o.target() {
                let _ = BitBlt(
                    back,
                    t.left,
                    t.top,
                    t.right - t.left,
                    t.bottom - t.top,
                    Some(o.bright.dc),
                    t.left,
                    t.top,
                    SRCCOPY,
                );
                let thick = if o.mode == Mode::Rect { 1 } else { o.px(2.0) };
                let color = if o.mode == Mode::Rect {
                    COLORREF(0x00FF_FFFF)
                } else {
                    o.accent
                };
                frame(back, t, thick, color);
                if o.mode == Mode::Rect || o.mode == Mode::Window {
                    let badge = o.size_badge(t);
                    round_rect(back, badge, o.px(8.0), PANEL, PANEL_BORDER);
                    let label = format!("{} × {}", t.right - t.left, t.bottom - t.top);
                    text(back, &o.small, &label, badge, TEXT);
                }
            }
            if o.toolbar_visible() {
                round_rect(back, o.toolbar, o.px(16.0), PANEL, PANEL_BORDER);
                for (i, b) in o.buttons.iter().enumerate() {
                    let selected = i < MODES.len() && MODES[i] == o.mode;
                    if selected {
                        round_rect(back, *b, o.px(10.0), o.accent, o.accent);
                    } else if o.hot == Some(i) {
                        round_rect(back, *b, o.px(10.0), BUTTON_HOT, BUTTON_HOT);
                    }
                    let (label, font) = if i < MODES.len() {
                        (
                            mode_label(MODES[i]),
                            if selected { &o.bold } else { &o.font },
                        )
                    } else {
                        ("✕", &o.font)
                    };
                    let color = if selected {
                        COLORREF(0x00FF_FFFF)
                    } else {
                        TEXT
                    };
                    text(back, font, label, *b, color);
                }
                let hint = match o.mode {
                    Mode::Rect => crate::loc::t(
                        "Потягніть, щоб виділити · Tab — режим · Esc — скасувати",
                        "Drag to select · Tab — mode · Esc — cancel",
                    ),
                    Mode::Free => crate::loc::t(
                        "Обведіть фрагмент · Tab — режим · Esc — скасувати",
                        "Draw around it · Tab — mode · Esc — cancel",
                    ),
                    Mode::Window => crate::loc::t(
                        "Клацніть вікно · Tab — режим · Esc — скасувати",
                        "Click a window · Tab — mode · Esc — cancel",
                    ),
                    Mode::Monitor => crate::loc::t(
                        "Клацніть екран · Tab — режим · Esc — скасувати",
                        "Click a screen · Tab — mode · Esc — cancel",
                    ),
                    Mode::All => crate::loc::t(
                        "Клацніть або Enter — усі екрани · Esc — скасувати",
                        "Click or Enter — all screens · Esc — cancel",
                    ),
                };
                text(back, &o.small, hint, o.hint, MUTED);
            }
            if have_region {
                SelectClipRgn(back, None);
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
        if !region.is_invalid() {
            let _ = DeleteObject(region.into());
        }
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

    #[test]
    fn intersect_clips_and_rejects_empty() {
        let a = RECT {
            left: -10,
            top: -10,
            right: 50,
            bottom: 40,
        };
        let b = RECT {
            left: 0,
            top: 0,
            right: 100,
            bottom: 100,
        };
        let r = intersect(a, b).expect("overlap");
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 50, 40));
        assert!(
            intersect(
                a,
                RECT {
                    left: 60,
                    top: 0,
                    right: 90,
                    bottom: 10
                }
            )
            .is_none()
        );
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
        set_mode(Mode::Rect);
        let screen = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let frozen = unsafe {
            let dc = GetDC(None);
            let b = CreateCompatibleBitmap(dc, 400, 300);
            ReleaseDC(None, dc);
            b
        };
        // Below the toolbar (top of the cursor's monitor).
        drive(&[
            (WM_LBUTTONDOWN, (220 << 16) | 10),
            (WM_MOUSEMOVE, (260 << 16) | 90),
            (WM_LBUTTONUP, (260 << 16) | 90),
        ]);
        let r = select_region(frozen, screen)
            .expect("overlay")
            .expect("selection")
            .rect;
        assert_eq!((r.left, r.top, r.right, r.bottom), (10, 220, 91, 261));
        drive(&[
            (WM_LBUTTONDOWN, 250 << 16),
            (WM_LBUTTONUP, 250 << 16),
            (WM_RBUTTONUP, 0),
        ]);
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
