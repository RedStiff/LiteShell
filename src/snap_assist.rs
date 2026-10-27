//! Snap assist — a window just went into a slot of a layout (a drag onto a snap zone or the
//! layout picker, Win+← / →): the next free slot offers the other open windows, a live DWM
//! thumbnail and the title each. A click (or the arrows + Enter) puts that window there and
//! moves on to the next free slot; Esc, a click elsewhere, or no slot left closes it.
//!
//! A plain Win32 window on the UI thread (no egui surface: it lives a few seconds and costs
//! no GL memory); the thumbnails are DWM's, drawn by the compositor, not copied here.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DWM_THUMBNAIL_PROPERTIES, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, SelectObject,
    SetBkMode, SetTextColor, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DrawIconEx, EnumWindows, GetClassLongPtrW, GetClientRect,
    GetWindowLongW, GetWindowTextW, IsIconic, RegisterClassW, SendMessageTimeoutW,
    SetForegroundWindow, SetWindowPos, ShowWindow, DI_NORMAL, GCLP_HICON, GWL_STYLE, HICON,
    HWND_TOPMOST, ICON_BIG, SMTO_ABORTIFHUNG, SWP_SHOWWINDOW, SW_HIDE, WA_INACTIVE, WM_ACTIVATE,
    WM_ERASEBKGND, WM_GETICON, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
};

use crate::{loc, logutil, window_snap};

/// Around the slot, between tiles, DIP.
const PAD_DIP: i32 = 16;
/// The line on top («Виберіть вікно…»), DIP.
const HEADER_DIP: i32 = 36;
/// A tile's wanted width; its title line, DIP.
const TILE_W_DIP: i32 = 240;
const TITLE_DIP: i32 = 32;
/// DWM_TNP_* flags.
const TNP_RECTDESTINATION: u32 = 0x1;
const TNP_OPACITY: u32 = 0x4;
const TNP_VISIBLE: u32 = 0x8;
const TNP_SOURCECLIENTAREAONLY: u32 = 0x10;

struct Tile {
    window: HWND,
    /// Client coordinates: the whole tile, the thumbnail box in it.
    rect: RECT,
    thumb_box: RECT,
    title: Vec<u16>,
    icon: Option<HICON>,
    thumb: Option<isize>,
}

struct Assist {
    /// Free slots (visible-frame rects, screen), the one offered first.
    slots: VecDeque<RECT>,
    /// Windows already in the layout: not offered again.
    placed: Vec<isize>,
    /// DWM's invisible borders of the first window — for a minimised pick, whose own
    /// cannot be read until it is restored.
    margins: (i32, i32, i32, i32),
    tiles: Vec<Tile>,
    hovered: Option<usize>,
    cols: usize,
    dpi: u32,
}

thread_local! {
    static WINDOW: Cell<isize> = const { Cell::new(0) };
    static ASSIST: RefCell<Option<Assist>> = const { RefCell::new(None) };
}

fn scale(dip: i32, dpi: u32) -> i32 {
    dip * dpi.max(96) as i32 / 96
}

fn colorref(c: egui::Color32) -> COLORREF {
    COLORREF(u32::from(c.r()) | u32::from(c.g()) << 8 | u32::from(c.b()) << 16)
}

/// `placed` just went into a slot; `free` are the layout's other slots (visible-frame
/// rects). Offers the first of them, if any other window can fill it.
pub fn offer(placed: HWND, free: Vec<RECT>) {
    close();
    if free.is_empty() {
        return;
    }
    let state = Assist {
        slots: free.into(),
        placed: vec![placed.0 as isize],
        margins: window_snap::frame_margins(placed),
        tiles: Vec::new(),
        hovered: None,
        cols: 1,
        dpi: unsafe { GetDpiForWindow(placed) }.max(96),
    };
    ASSIST.with(|a| *a.borrow_mut() = Some(state));
    if !show_next() {
        close();
    }
}

/// Windows that can go into a slot: app windows LiteShell may move and size (not elevated),
/// not already in the layout; minimised ones too (Windows offers them), in Z order.
fn candidates(placed: &[isize]) -> Vec<HWND> {
    unsafe extern "system" fn push(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        let sizable = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_THICKFRAME.0 != 0;
        // An elevated window (Task Manager): UIPI keeps LiteShell from moving it.
        if sizable && window_snap::is_app_window(hwnd) && !window_snap::elevated(hwnd) {
            list.push(hwnd);
        }
        windows::core::BOOL(1)
    }
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(push), LPARAM(&mut list as *mut _ as isize));
    }
    list.retain(|h| !placed.contains(&(h.0 as isize)));
    list
}

fn window_handle() -> Option<HWND> {
    let existing = WINDOW.with(Cell::get);
    if existing != 0 {
        return Some(HWND(existing as *mut _));
    }
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class = w!("LiteShellSnapAssist");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(assist_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            class,
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        WINDOW.with(|c| c.set(hwnd.0 as isize));
        Some(hwnd)
    }
}

/// Lay the next free slot out and show it; `false` when there is no slot or no window
/// left to offer.
fn show_next() -> bool {
    let Some(hwnd) = window_handle() else {
        return false;
    };
    let laid = ASSIST.with(|a| {
        let mut guard = a.borrow_mut();
        let state = guard.as_mut()?;
        unregister(&mut state.tiles);
        let slot = *state.slots.front()?;
        let windows = candidates(&state.placed);
        if windows.is_empty() {
            return None;
        }
        let dpi = state.dpi;
        let inset = scale(8, dpi);
        let frame = RECT {
            left: slot.left + inset,
            top: slot.top + inset,
            right: slot.right - inset,
            bottom: slot.bottom - inset,
        };
        let (w, h) = (frame.right - frame.left, frame.bottom - frame.top);
        let pad = scale(PAD_DIP, dpi);
        let cols = ((w - pad) / (scale(TILE_W_DIP, dpi) + pad)).max(1);
        let tile_w = (w - pad * (cols + 1)) / cols;
        let thumb_h = tile_w * 9 / 16;
        let tile_h = thumb_h + scale(TITLE_DIP, dpi) + pad / 2;
        let top = scale(HEADER_DIP, dpi) + pad / 2;
        let rows = ((h - top - pad / 2) / (tile_h + pad)).max(1);
        state.tiles = windows
            .into_iter()
            .take((cols * rows) as usize)
            .enumerate()
            .map(|(i, window)| {
                let (c, r) = (i as i32 % cols, i as i32 / cols);
                let left = pad + c * (tile_w + pad);
                let y = top + r * (tile_h + pad);
                let rect = RECT { left, top: y, right: left + tile_w, bottom: y + tile_h };
                let thumb_box = RECT {
                    left: left + pad / 4,
                    top: y + pad / 4,
                    right: left + tile_w - pad / 4,
                    bottom: y + pad / 4 + thumb_h - pad / 2,
                };
                let mut title = [0u16; 256];
                let len = unsafe { GetWindowTextW(window, &mut title) }.max(0) as usize;
                Tile {
                    window,
                    rect,
                    thumb_box,
                    title: title[..len].to_vec(),
                    icon: window_icon(window),
                    thumb: None,
                }
            })
            .collect();
        state.cols = cols as usize;
        state.hovered = Some(0);
        for tile in &mut state.tiles {
            tile.thumb = register(hwnd, tile);
        }
        Some(frame)
    });
    let Some(frame) = laid else {
        return false;
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            frame.left,
            frame.top,
            frame.right - frame.left,
            frame.bottom - frame.top,
            SWP_SHOWWINDOW,
        );
        let _ = InvalidateRect(Some(hwnd), None, false);
        // Esc and the arrows come here; a click elsewhere takes the focus — and closes it.
        crate::hotkey::unlock_foreground();
        let _ = SetForegroundWindow(hwnd);
    }
    true
}

/// The window's big icon (its own, else its class's); a hung window gives none.
fn window_icon(window: HWND) -> Option<HICON> {
    let mut result = 0usize;
    unsafe {
        let _ = SendMessageTimeoutW(
            window,
            WM_GETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            60,
            Some(&mut result),
        );
        if result == 0 {
            result = GetClassLongPtrW(window, GCLP_HICON);
        }
    }
    (result != 0).then(|| HICON(result as *mut _))
}

/// A DWM thumbnail of the tile's window, fitted into its box (aspect kept).
fn register(dest: HWND, tile: &Tile) -> Option<isize> {
    unsafe {
        if IsIconic(tile.window).as_bool() {
            return None;
        }
        let thumb = DwmRegisterThumbnail(dest, tile.window).ok()?;
        let source = DwmQueryThumbnailSourceSize(thumb).unwrap_or_default();
        let b = tile.thumb_box;
        let (bw, bh) = ((b.right - b.left) as f32, (b.bottom - b.top) as f32);
        let (sw, sh) = (source.cx.max(1) as f32, source.cy.max(1) as f32);
        let fit = (bw / sw).min(bh / sh).min(1.0);
        let (w, h) = ((sw * fit) as i32, (sh * fit) as i32);
        let left = b.left + (b.right - b.left - w) / 2;
        let top = b.top + (b.bottom - b.top - h) / 2;
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: TNP_RECTDESTINATION | TNP_VISIBLE | TNP_OPACITY | TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left, top, right: left + w, bottom: top + h },
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        let _ = DwmUpdateThumbnailProperties(thumb, &props);
        Some(thumb)
    }
}

fn unregister(tiles: &mut Vec<Tile>) {
    for tile in tiles.drain(..) {
        if let Some(thumb) = tile.thumb {
            unsafe {
                let _ = DwmUnregisterThumbnail(thumb);
            }
        }
    }
}

/// Hide it and forget the layout (the state goes first: hiding sends `WM_ACTIVATE`).
pub fn close() {
    let state = ASSIST.with(|a| a.borrow_mut().take());
    if let Some(mut state) = state {
        unregister(&mut state.tiles);
    }
    let hwnd = WINDOW.with(Cell::get);
    if hwnd != 0 {
        unsafe {
            let _ = ShowWindow(HWND(hwnd as *mut _), SW_HIDE);
        }
    }
}

/// Tile `index` goes into the slot on offer; then the next slot, or done.
fn pick(index: usize) {
    let chosen = ASSIST.with(|a| {
        let mut guard = a.borrow_mut();
        let state = guard.as_mut()?;
        let window = state.tiles.get(index)?.window;
        let slot = state.slots.pop_front()?;
        state.placed.push(window.0 as isize);
        Some((window, slot, state.margins))
    });
    let Some((window, slot, hint)) = chosen else {
        return;
    };
    let restore = window_snap::take_snapped(window).unwrap_or_else(|| window_snap::normal_rect(window));
    let minimized = unsafe { IsIconic(window) }.as_bool();
    let m = if minimized { hint } else { window_snap::frame_margins(window) };
    window_snap::place(
        window,
        RECT { left: slot.left - m.0, top: slot.top - m.1, right: slot.right + m.2, bottom: slot.bottom + m.3 },
    );
    window_snap::remember_zone(window, restore);
    logutil::info(&format!(
        "snap_assist: {:#x} → {},{} {}x{}",
        window.0 as isize,
        slot.left,
        slot.top,
        slot.right - slot.left,
        slot.bottom - slot.top
    ));
    if !show_next() {
        close();
        unsafe {
            crate::hotkey::unlock_foreground();
            let _ = SetForegroundWindow(window);
        }
    }
}

fn tile_at(x: i32, y: i32) -> Option<usize> {
    ASSIST.with(|a| {
        let guard = a.borrow();
        let state = guard.as_ref()?;
        state
            .tiles
            .iter()
            .position(|t| x >= t.rect.left && x < t.rect.right && y >= t.rect.top && y < t.rect.bottom)
    })
}

fn set_hovered(hwnd: HWND, next: Option<usize>) {
    let changed = ASSIST.with(|a| {
        a.borrow_mut().as_mut().is_some_and(|state| {
            let changed = state.hovered != next;
            state.hovered = next;
            changed
        })
    });
    if changed {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

unsafe extern "system" fn assist_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let point = || ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    match msg {
        WM_PAINT => {
            paint(hwnd);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            let (x, y) = point();
            if let Some(i) = tile_at(x, y) {
                set_hovered(hwnd, Some(i));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = point();
            match tile_at(x, y) {
                Some(i) => pick(i),
                None => close(),
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let key = wp.0 as u16;
            let (hovered, count, cols) = ASSIST.with(|a| {
                a.borrow().as_ref().map_or((None, 0, 1), |s| (s.hovered, s.tiles.len(), s.cols))
            });
            let at = hovered.unwrap_or(0);
            let next = match key {
                k if k == VK_ESCAPE.0 => {
                    close();
                    return LRESULT(0);
                }
                k if k == VK_RETURN.0 => {
                    if count > 0 {
                        pick(at);
                    }
                    return LRESULT(0);
                }
                k if k == VK_LEFT.0 => at.saturating_sub(1),
                k if k == VK_RIGHT.0 => (at + 1).min(count.saturating_sub(1)),
                k if k == VK_UP.0 => at.saturating_sub(cols),
                k if k == VK_DOWN.0 => (at + cols).min(count.saturating_sub(1)),
                _ => return LRESULT(0),
            };
            set_hovered(hwnd, Some(next));
            return LRESULT(0);
        }
        // A click elsewhere, Alt+Tab, Win: the user went on without it.
        WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => {
            close();
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn paint(hwnd: HWND) {
    let (dpi, hovered, tiles): (u32, Option<usize>, Vec<(RECT, RECT, Vec<u16>, Option<HICON>, bool)>) =
        ASSIST.with(|a| {
            a.borrow().as_ref().map_or((96, None, Vec::new()), |s| {
                (
                    s.dpi,
                    s.hovered,
                    s.tiles.iter().map(|t| (t.rect, t.thumb_box, t.title.clone(), t.icon, t.thumb.is_some())).collect(),
                )
            })
        });
    let panel = crate::chrome::panel();
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        // Painted off screen, then copied: no flicker under the hover.
        let mem = CreateCompatibleDC(Some(hdc));
        let bitmap = CreateCompatibleBitmap(hdc, client.right, client.bottom);
        let old_bitmap = SelectObject(mem, bitmap.into());
        let back = CreateSolidBrush(colorref(panel));
        FillRect(mem, &client, back);
        let font = CreateFontW(
            -scale(14, dpi),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(mem, font.into());
        SetBkMode(mem, TRANSPARENT);
        let pad = scale(PAD_DIP, dpi);
        let mut header = RECT { left: pad, top: pad / 2, right: client.right - pad, bottom: pad / 2 + scale(HEADER_DIP, dpi) };
        SetTextColor(mem, colorref(crate::chrome::muted()));
        let mut text: Vec<u16> = loc::t(
            "Виберіть вікно для цього місця · Esc — закрити",
            "Choose a window for this place · Esc to close",
        )
        .encode_utf16()
        .collect();
        DrawTextW(mem, &mut text, &mut header, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        let tile_brush = CreateSolidBrush(colorref(crate::chrome::elevated()));
        let lit_brush = CreateSolidBrush(colorref(crate::chrome::accent()));
        let well = CreateSolidBrush(colorref(crate::chrome::panel()));
        SetTextColor(mem, colorref(crate::chrome::text()));
        for (i, (rect, thumb_box, title, icon, has_thumb)) in tiles.iter().enumerate() {
            let lit = hovered == Some(i);
            if lit {
                // The accent ring around the tile.
                let ring = scale(2, dpi);
                let outer = RECT { left: rect.left - ring, top: rect.top - ring, right: rect.right + ring, bottom: rect.bottom + ring };
                FillRect(mem, &outer, lit_brush);
            }
            FillRect(mem, rect, tile_brush);
            FillRect(mem, thumb_box, well);
            let icon_px = scale(20, dpi);
            if let Some(icon) = icon {
                if !has_thumb {
                    // Minimised (no live picture): the big icon in the box.
                    let big = scale(48, dpi);
                    let cx = (thumb_box.left + thumb_box.right) / 2 - big / 2;
                    let cy = (thumb_box.top + thumb_box.bottom) / 2 - big / 2;
                    let _ = DrawIconEx(mem, cx, cy, *icon, big, big, 0, None, DI_NORMAL);
                }
                let iy = thumb_box.bottom + (rect.bottom - thumb_box.bottom - icon_px) / 2;
                let _ = DrawIconEx(mem, rect.left + pad / 2, iy, *icon, icon_px, icon_px, 0, None, DI_NORMAL);
            }
            let mut title_rect = RECT {
                left: rect.left + pad / 2 + icon_px + pad / 2,
                top: thumb_box.bottom,
                right: rect.right - pad / 2,
                bottom: rect.bottom,
            };
            let mut title = title.clone();
            if !title.is_empty() {
                DrawTextW(mem, &mut title, &mut title_rect, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
            }
        }
        let _ = BitBlt(hdc, 0, 0, client.right, client.bottom, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old_font);
        SelectObject(mem, old_bitmap);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteObject(back.into());
        let _ = DeleteObject(tile_brush.into());
        let _ = DeleteObject(lit_brush.into());
        let _ = DeleteObject(well.into());
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

/// The other cells of the layout `cell` belongs to (halves, quarters, or a picker layout),
/// as fractions of the work area.
pub fn others_in(layout: &[(f32, f32, f32, f32)], cell: (f32, f32, f32, f32)) -> Vec<(f32, f32, f32, f32)> {
    layout.iter().copied().filter(|c| *c != cell).collect()
}
