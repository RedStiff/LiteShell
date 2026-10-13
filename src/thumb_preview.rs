//! Live window preview beside the task tile via `DwmRegisterThumbnail`.

use windows::core::w;
use windows::Win32::Foundation::{HWND, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmQueryThumbnailSourceSize, DwmRegisterThumbnail,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMWA_CLOAKED,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetStockObject, BLACK_BRUSH,
    HBRUSH, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetAncestor, IsIconic, IsWindow,
    RegisterClassW, SetWindowPos, ShowWindow, CW_USEDEFAULT, GA_ROOT, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_ERASEBKGND, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, HMENU,
};

use crate::logutil;
use crate::settings::BarEdge;

const PREVIEW_CLASS: windows::core::PCWSTR = w!("LiteShellThumbPreview");
const PREVIEW_MAX_W: i32 = 240;
const PREVIEW_MAX_H: i32 = 150;
const PREVIEW_PAD: i32 = 8;
const PREVIEW_GAP: i32 = 8;
const PREVIEW_MAX_WINDOWS: usize = 3;

pub struct ThumbPreview {
    host: HWND,
    /// (source hwnd, DWM thumbnail id)
    thumbs: Vec<(isize, isize)>,
}

impl ThumbPreview {
    pub fn new() -> Option<Self> {
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(preview_wndproc),
                hInstance: instance.into(),
                lpszClassName: PREVIEW_CLASS,
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                PREVIEW_CLASS,
                w!(""),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                PREVIEW_MAX_W,
                PREVIEW_MAX_H,
                None,
                Some(HMENU::default()),
                Some(instance.into()),
                None,
            )
            .ok()?;
            if hwnd.0.is_null() {
                return None;
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
            logutil::info(&format!("thumb preview host hwnd={:?}", hwnd.0));
            Some(Self {
                host: hwnd,
                thumbs: Vec::new(),
            })
        }
    }

    pub fn hide(&mut self) {
        self.clear_thumbs();
        unsafe {
            let _ = SetWindowPos(
                self.host,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_HIDEWINDOW,
            );
            let _ = ShowWindow(self.host, SW_HIDE);
        }
    }

    pub fn show_group(
        &mut self,
        sources: &[isize],
        anchor_screen: (i32, i32, i32, i32),
        edge: BarEdge,
    ) {
        let sources: Vec<isize> = sources
            .iter()
            .copied()
            .filter_map(|hwnd| resolve_preview_source(hwnd))
            .take(PREVIEW_MAX_WINDOWS)
            .collect();
        if sources.is_empty() {
            self.hide();
            return;
        }
        let same = self.thumbs.len() == sources.len()
            && self
                .thumbs
                .iter()
                .zip(sources.iter())
                .all(|((src, _), want)| src == want);

        // Host must be visible/composed before DWM will blit live pixels.
        let provisional_w = PREVIEW_MAX_W + PREVIEW_PAD * 2;
        let provisional_h = PREVIEW_MAX_H + PREVIEW_PAD * 2;
        let (px, py) = place_host(anchor_screen, provisional_w, provisional_h, edge);
        unsafe {
            let _ = SetWindowPos(
                self.host,
                Some(HWND_TOPMOST),
                px,
                py,
                provisional_w,
                provisional_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.host, SW_SHOWNOACTIVATE);
        }

        if !same {
            self.clear_thumbs();
            for &source in &sources {
                let src = HWND(source as *mut core::ffi::c_void);
                match unsafe { DwmRegisterThumbnail(self.host, src) } {
                    Ok(thumb) => self.thumbs.push((source, thumb)),
                    Err(err) => {
                        logutil::error(&format!(
                            "DwmRegisterThumbnail failed hwnd={source}: {err}"
                        ));
                    }
                }
            }
            if self.thumbs.is_empty() {
                self.hide();
                return;
            }
        }

        let mut cells = Vec::new();
        for &(_, thumb) in &self.thumbs {
            let Ok(src_size) = (unsafe { DwmQueryThumbnailSourceSize(thumb) }) else {
                continue;
            };
            let (sw, sh) = if src_size.cx > 0 && src_size.cy > 0 {
                (src_size.cx, src_size.cy)
            } else {
                // Minimized / empty source size — still reserve a cell; DWM may stream later.
                (PREVIEW_MAX_W, PREVIEW_MAX_H)
            };
            cells.push((thumb, fit_preview(sw, sh)));
        }
        if cells.is_empty() {
            self.hide();
            return;
        }

        let horizontal = matches!(edge, BarEdge::Top | BarEdge::Bottom);
        let (content_w, content_h) = if horizontal {
            let w = cells.iter().map(|(_, (w, _))| *w).sum::<i32>()
                + PREVIEW_GAP * (cells.len().saturating_sub(1) as i32);
            let h = cells
                .iter()
                .map(|(_, (_, h))| *h)
                .max()
                .unwrap_or(PREVIEW_MAX_H);
            (w, h)
        } else {
            let w = cells
                .iter()
                .map(|(_, (w, _))| *w)
                .max()
                .unwrap_or(PREVIEW_MAX_W);
            let h = cells.iter().map(|(_, (_, h))| *h).sum::<i32>()
                + PREVIEW_GAP * (cells.len().saturating_sub(1) as i32);
            (w, h)
        };
        let host_w = content_w + PREVIEW_PAD * 2;
        let host_h = content_h + PREVIEW_PAD * 2;
        let (x, y) = place_host(anchor_screen, host_w, host_h, edge);

        unsafe {
            let _ = SetWindowPos(
                self.host,
                Some(HWND_TOPMOST),
                x,
                y,
                host_w,
                host_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let mut cursor = PREVIEW_PAD;
            for (thumb, (dest_w, dest_h)) in cells {
                let (left, top) = if horizontal {
                    let top = PREVIEW_PAD + (content_h - dest_h) / 2;
                    let left = cursor;
                    cursor += dest_w + PREVIEW_GAP;
                    (left, top)
                } else {
                    let left = PREVIEW_PAD + (content_w - dest_w) / 2;
                    let top = cursor;
                    cursor += dest_h + PREVIEW_GAP;
                    (left, top)
                };
                // Full window (not client-only) — client-only often yields a blank/icon
                // frame on Win11 when the app uses DirectComposition / cloaked children.
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION
                        | DWM_TNP_VISIBLE
                        | DWM_TNP_OPACITY
                        | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: RECT {
                        left,
                        top,
                        right: left + dest_w,
                        bottom: top + dest_h,
                    },
                    rcSource: RECT::default(),
                    opacity: 255,
                    fVisible: TRUE,
                    fSourceClientAreaOnly: false.into(),
                };
                if let Err(err) = DwmUpdateThumbnailProperties(thumb, &props) {
                    logutil::info(&format!("DwmUpdateThumbnailProperties: {err}"));
                }
            }
            let _ = ShowWindow(self.host, SW_SHOWNOACTIVATE);
        }
    }

    fn clear_thumbs(&mut self) {
        for (_, thumb) in self.thumbs.drain(..) {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumb);
            }
        }
    }
}

impl Drop for ThumbPreview {
    fn drop(&mut self) {
        self.clear_thumbs();
        unsafe {
            if IsWindow(Some(self.host)).as_bool() {
                let _ = DestroyWindow(self.host);
            }
        }
    }
}

/// Live previews inside a window of ours (the Alt+Tab tiles): DWM draws each thumbnail
/// over the destination window's own content, at a rect in its client px.
#[derive(Default)]
pub struct ThumbGrid {
    dest: isize,
    /// (source hwnd, DWM thumbnail id, destination rect it was last given)
    thumbs: Vec<(isize, isize, (i32, i32, i32, i32))>,
}

impl ThumbGrid {
    /// `cells`: `(source hwnd, cell)` with the cell as `left, top, right, bottom` client px
    /// of `dest`. A preview keeps its source's aspect, centred in the cell; thumbnails of
    /// sources no longer listed are dropped.
    pub fn sync(&mut self, dest: HWND, cells: &[(isize, (i32, i32, i32, i32))]) {
        if self.dest != dest.0 as isize {
            self.clear();
            self.dest = dest.0 as isize;
        }
        let mut old = std::mem::take(&mut self.thumbs);
        for &(hwnd, cell) in cells {
            let Some(source) = resolve_preview_source(hwnd) else {
                continue;
            };
            let (thumb, last) = match old.iter().position(|(src, ..)| *src == source) {
                Some(at) => {
                    let (_, thumb, rect) = old.swap_remove(at);
                    (thumb, Some(rect))
                }
                None => {
                    let src = HWND(source as *mut core::ffi::c_void);
                    // A window DWM refuses keeps the tile's painted placeholder.
                    let Ok(thumb) = (unsafe { DwmRegisterThumbnail(dest, src) }) else {
                        continue;
                    };
                    (thumb, None)
                }
            };
            let rect = fit_in_cell(unsafe { DwmQueryThumbnailSourceSize(thumb) }.ok(), cell);
            if last != Some(rect) {
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION
                        | DWM_TNP_VISIBLE
                        | DWM_TNP_OPACITY
                        | DWM_TNP_SOURCECLIENTAREAONLY,
                    rcDestination: RECT {
                        left: rect.0,
                        top: rect.1,
                        right: rect.2,
                        bottom: rect.3,
                    },
                    rcSource: RECT::default(),
                    opacity: 255,
                    fVisible: TRUE,
                    fSourceClientAreaOnly: false.into(),
                };
                if let Err(err) = unsafe { DwmUpdateThumbnailProperties(thumb, &props) } {
                    logutil::info(&format!("DwmUpdateThumbnailProperties: {err}"));
                }
            }
            self.thumbs.push((source, thumb, rect));
        }
        for (_, thumb, _) in old {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumb);
            }
        }
    }

    pub fn clear(&mut self) {
        for (_, thumb, _) in self.thumbs.drain(..) {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumb);
            }
        }
    }
}

impl Drop for ThumbGrid {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Rect of a `source`-sized picture in `cell` (`left, top, right, bottom`): aspect kept,
/// never enlarged, centred. The whole cell when the source size is unknown.
fn fit_in_cell(
    source: Option<windows::Win32::Foundation::SIZE>,
    cell: (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let (cell_w, cell_h) = (cell.2 - cell.0, cell.3 - cell.1);
    let Some(source) = source.filter(|s| s.cx > 0 && s.cy > 0 && cell_w > 0 && cell_h > 0) else {
        return cell;
    };
    let scale = (cell_w as f32 / source.cx as f32)
        .min(cell_h as f32 / source.cy as f32)
        .min(1.0);
    let width = ((source.cx as f32 * scale).round() as i32).clamp(1, cell_w);
    let height = ((source.cy as f32 * scale).round() as i32).clamp(1, cell_h);
    let left = cell.0 + (cell_w - width) / 2;
    let top = cell.1 + (cell_h - height) / 2;
    (left, top, left + width, top + height)
}

fn resolve_preview_source(hwnd: isize) -> Option<isize> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let mut h = HWND(hwnd as *mut core::ffi::c_void);
        if !IsWindow(Some(h)).as_bool() {
            return None;
        }
        let root = GetAncestor(h, GA_ROOT);
        if !root.0.is_null() {
            h = root;
        }
        if is_cloaked(h) {
            return None;
        }
        // Iconic windows still have a DWM thumbnail (live last frame / iconic).
        let _ = IsIconic(h);
        Some(h.0 as isize)
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    ok.is_ok() && cloaked != 0
}

fn place_host(
    anchor: (i32, i32, i32, i32),
    host_w: i32,
    host_h: i32,
    edge: BarEdge,
) -> (i32, i32) {
    let (ax0, ay0, ax1, ay1) = anchor;
    let mid_x = (ax0 + ax1) / 2;
    let mid_y = (ay0 + ay1) / 2;
    match edge {
        BarEdge::Top => (mid_x - host_w / 2, ay1 + 6),
        BarEdge::Bottom => (mid_x - host_w / 2, ay0 - host_h - 6),
        BarEdge::Left => (ax1 + 6, mid_y - host_h / 2),
        BarEdge::Right => (ax0 - host_w - 6, mid_y - host_h / 2),
    }
}

fn fit_preview(src_w: i32, src_h: i32) -> (i32, i32) {
    if src_w <= 0 || src_h <= 0 {
        return (PREVIEW_MAX_W, PREVIEW_MAX_H);
    }
    let scale_w = PREVIEW_MAX_W as f32 / src_w as f32;
    let scale_h = PREVIEW_MAX_H as f32 / src_h as f32;
    let scale = scale_w.min(scale_h).min(1.0);
    (
        (src_w as f32 * scale).round().max(48.0) as i32,
        (src_h as f32 * scale).round().max(36.0) as i32,
    )
}

unsafe extern "system" fn preview_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => {
                return windows::Win32::Foundation::LRESULT(1);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_invalid() {
                    let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x0018_1818));
                    let _ = FillRect(hdc, &ps.rcPaint, brush);
                    let _ = DeleteObject(brush.into());
                }
                let _ = EndPaint(hwnd, &ps);
                return windows::Win32::Foundation::LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_preview_keeps_aspect_inside_cap() {
        let (w, h) = fit_preview(1920, 1080);
        assert!(w <= PREVIEW_MAX_W);
        assert!(h <= PREVIEW_MAX_H);
        assert!((w as f32 / h as f32 - 1920.0 / 1080.0).abs() < 0.05);
    }

    #[test]
    fn fit_in_cell_centres_and_keeps_aspect() {
        use windows::Win32::Foundation::SIZE;
        let cell = (100, 50, 400, 250);
        assert_eq!(
            fit_in_cell(Some(SIZE { cx: 1920, cy: 1080 }), cell),
            (100, 65, 400, 234)
        );
        // Smaller than the cell: native size, centred.
        assert_eq!(
            fit_in_cell(Some(SIZE { cx: 100, cy: 100 }), cell),
            (200, 100, 300, 200)
        );
        assert_eq!(fit_in_cell(None, cell), cell);
        assert_eq!(fit_in_cell(Some(SIZE { cx: 0, cy: 0 }), cell), cell);
    }

    #[test]
    fn place_host_puts_preview_inward_of_bar() {
        let anchor = (100, 0, 140, 40);
        let (x, y) = place_host(anchor, 200, 120, BarEdge::Top);
        assert_eq!(y, 46);
        assert_eq!(x, 20);
        let (x, y) = place_host(anchor, 200, 120, BarEdge::Bottom);
        assert_eq!(y, 0 - 120 - 6);
        let _ = x;
    }
}
