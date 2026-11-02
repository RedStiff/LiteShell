//! Drag snapping — sole-shell has no Aero Snap (Explorer's), a dragged window just slides
//! off the screen. LiteShell's own, with a picture of where the window goes:
//!
//! * the cursor at the left / right screen edge → that half, in a corner → the quarter,
//!   at the top edge → maximized; a translucent accent preview shows the place;
//! * the cursor at the top edge, middle half → a layout picker (halves, ⅔ + ⅓, thirds,
//!   ½ + two quarters, quarters); hovering a cell previews it, dropping there places it;
//! * dropped elsewhere, a window LiteShell had snapped gets its own size back.
//!
//! WinEvent hooks on the UI thread (`EVENT_SYSTEM_MOVESIZESTART/END`; location changes of
//! the dragged window's process only while a drag runs); the dragged window is moved with
//! `window_snap::place` (asynchronous — a hung window never stalls LiteShell).

use std::cell::{Cell, RefCell};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetMonitorInfoW,
    InvalidateRect, MonitorFromPoint, HBRUSH, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, IsZoomed, RegisterClassW, SetLayeredWindowAttributes, SetWindowPos,
    ShowWindow, ShowWindowAsync, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MOVESIZESTART, GWL_STYLE, HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_MAXIMIZE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
    WM_PAINT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME,
};

use crate::logutil;
use crate::window_snap;

/// A place in a work area, as fractions of it: left, top, right, bottom.
type Frac = (f32, f32, f32, f32);

const MAXIMIZED: Frac = (0.0, 0.0, 1.0, 1.0);

/// The picker's layouts: each a list of cells.
const LAYOUTS: [&[Frac]; 5] = [
    &[(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 1.0, 1.0)],
    &[(0.0, 0.0, 2.0 / 3.0, 1.0), (2.0 / 3.0, 0.0, 1.0, 1.0)],
    &[
        (0.0, 0.0, 1.0 / 3.0, 1.0),
        (1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0),
        (2.0 / 3.0, 0.0, 1.0, 1.0),
    ],
    &[(0.0, 0.0, 0.5, 1.0), (0.5, 0.0, 1.0, 0.5), (0.5, 0.5, 1.0, 1.0)],
    &[
        (0.0, 0.0, 0.5, 0.5),
        (0.5, 0.0, 1.0, 0.5),
        (0.0, 0.5, 0.5, 1.0),
        (0.5, 0.5, 1.0, 1.0),
    ],
];

/// Edge band that snaps, DIP.
const EDGE_DIP: i32 = 8;
/// Distance from a corner, along the edge, that makes it a quarter, DIP.
const CORNER_DIP: i32 = 96;
/// Picker tile and spacing, DIP.
const TILE_W_DIP: i32 = 104;
const TILE_H_DIP: i32 = 64;
const GAP_DIP: i32 = 12;
const CELL_GAP_DIP: i32 = 3;
/// Below the picker this far, it goes away.
const PICKER_KEEP_DIP: i32 = 72;

/// What the cursor at the screen edge means.
#[derive(Clone, Copy, Debug, PartialEq)]
enum EdgeZone {
    Place(Frac),
    /// Top edge, middle half: show the layout picker.
    Picker,
}

fn scale(dip: i32, dpi: u32) -> i32 {
    dip * dpi.max(96) as i32 / 96
}

/// The zone of a cursor at `pt` on the monitor `mon` (with work area `work`), if any.
fn edge_zone(pt: POINT, mon: RECT, work: RECT, dpi: u32) -> Option<EdgeZone> {
    let edge = scale(EDGE_DIP, dpi);
    let corner = scale(CORNER_DIP, dpi);
    let left = pt.x <= mon.left + edge;
    let right = pt.x >= mon.right - 1 - edge;
    let top = pt.y <= work.top.max(mon.top) + edge;
    let bottom = pt.y >= mon.bottom - 1 - edge;
    let near_top = pt.y <= work.top + corner;
    let near_bottom = pt.y >= work.bottom - corner;
    Some(match (left, right) {
        (true, _) if near_top => EdgeZone::Place((0.0, 0.0, 0.5, 0.5)),
        (true, _) if near_bottom => EdgeZone::Place((0.0, 0.5, 0.5, 1.0)),
        (true, _) => EdgeZone::Place((0.0, 0.0, 0.5, 1.0)),
        (_, true) if near_top => EdgeZone::Place((0.5, 0.0, 1.0, 0.5)),
        (_, true) if near_bottom => EdgeZone::Place((0.5, 0.5, 1.0, 1.0)),
        (_, true) => EdgeZone::Place((0.5, 0.0, 1.0, 1.0)),
        _ if top => {
            let quarter = (work.right - work.left) / 4;
            if pt.x >= work.left + quarter && pt.x <= work.right - quarter {
                EdgeZone::Picker
            } else {
                EdgeZone::Place(MAXIMIZED)
            }
        }
        _ if bottom => return None,
        _ => return None,
    })
}

fn frac_rect(work: RECT, f: Frac) -> RECT {
    let (w, h) = ((work.right - work.left) as f32, (work.bottom - work.top) as f32);
    RECT {
        left: work.left + (w * f.0).round() as i32,
        top: work.top + (h * f.1).round() as i32,
        right: work.left + (w * f.2).round() as i32,
        bottom: work.top + (h * f.3).round() as i32,
    }
}

/// The picker's size and its cells (client coordinates), per layout.
fn picker_geometry(dpi: u32) -> ((i32, i32), Vec<Vec<RECT>>) {
    let (tw, th, gap, cg) = (
        scale(TILE_W_DIP, dpi),
        scale(TILE_H_DIP, dpi),
        scale(GAP_DIP, dpi),
        scale(CELL_GAP_DIP, dpi),
    );
    let n = LAYOUTS.len() as i32;
    let size = (n * tw + (n + 1) * gap, th + 2 * gap);
    let cells = LAYOUTS
        .iter()
        .enumerate()
        .map(|(i, layout)| {
            let tile = RECT {
                left: gap + i as i32 * (tw + gap),
                top: gap,
                right: gap + i as i32 * (tw + gap) + tw,
                bottom: gap + th,
            };
            layout
                .iter()
                .map(|f| {
                    let r = frac_rect(tile, *f);
                    RECT {
                        left: r.left + cg,
                        top: r.top + cg,
                        right: r.right - cg,
                        bottom: r.bottom - cg,
                    }
                })
                .collect()
        })
        .collect();
    (size, cells)
}

fn hit_cell(cells: &[Vec<RECT>], pt: POINT) -> Option<(usize, usize)> {
    cells.iter().enumerate().find_map(|(l, layout)| {
        layout
            .iter()
            .position(|r| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom)
            .map(|c| (l, c))
    })
}

struct Drag {
    hwnd: HWND,
    start: RECT,
    /// The window's own size before the drag (a snapped window's from `window_snap`).
    restore: RECT,
    /// `Some(true)` = a move, `Some(false)` = a resize, `None` = not told yet.
    moving: Option<bool>,
    /// Where it goes on drop.
    target: Option<(RECT, bool)>,
    /// The rest of the target's layout (visible-frame rects): snap assist offers them.
    others: Vec<RECT>,
    dpi: u32,
    location_hook: Option<HWINEVENTHOOK>,
}

struct Overlay {
    preview: HWND,
    picker: HWND,
    /// Picker shown at (x, y), its monitor work area.
    picker_at: Option<(i32, i32, RECT)>,
    hovered: Option<(usize, usize)>,
    dpi: u32,
}

thread_local! {
    static DRAG: RefCell<Option<Drag>> = const { RefCell::new(None) };
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
    static ACCENT: Cell<u32> = const { Cell::new(0) };
}

/// `a` moved `t` of the way to `b`.
fn blend(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    egui::Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

pub(crate) fn colorref(c: egui::Color32) -> COLORREF {
    COLORREF(u32::from(c.r()) | u32::from(c.g()) << 8 | u32::from(c.b()) << 16)
}

/// Start watching window drags. On the UI thread (it pumps the hook's messages).
pub fn install() {
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MOVESIZESTART,
            EVENT_SYSTEM_MOVESIZEEND,
            None,
            Some(on_move_size),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    logutil::info(&format!("drag_snap: installed={}", !hook.is_invalid()));
}

pub(crate) unsafe extern "system" fn preview_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn picker_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        paint_picker(hwnd);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub(crate) fn make_overlay_window(class: windows::core::PCWSTR, proc_: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT, brush: HBRUSH, alpha: u8) -> Option<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance.into(),
            lpszClassName: class,
            hbrBackground: brush,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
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
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const windows::Win32::Graphics::Dwm::DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        Some(hwnd)
    }
}

fn with_overlay<R>(f: impl FnOnce(&mut Overlay) -> R) -> Option<R> {
    OVERLAY.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let accent = colorref(crate::chrome::accent());
            ACCENT.with(|a| a.set(accent.0));
            let preview_brush = unsafe { CreateSolidBrush(accent) };
            let panel_brush = unsafe { CreateSolidBrush(colorref(crate::chrome::panel())) };
            let preview = make_overlay_window(w!("LiteShellSnapPreview"), preview_proc, preview_brush, 96)?;
            let picker = make_overlay_window(w!("LiteShellSnapPicker"), picker_proc, panel_brush, 240)?;
            *slot = Some(Overlay {
                preview,
                picker,
                picker_at: None,
                hovered: None,
                dpi: 96,
            });
        }
        slot.as_mut().map(f)
    })
}

pub(crate) fn show_at(hwnd: HWND, r: RECT) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

fn hide_all() {
    with_overlay(|o| unsafe {
        let _ = ShowWindow(o.preview, SW_HIDE);
        let _ = ShowWindow(o.picker, SW_HIDE);
        o.picker_at = None;
        o.hovered = None;
    });
}

fn paint_picker(hwnd: HWND) {
    let (dpi, hovered) = OVERLAY
        .with(|cell| cell.borrow().as_ref().map(|o| (o.dpi, o.hovered)))
        .unwrap_or((96, None));
    let (_, cells) = picker_geometry(dpi);
    let cg = scale(CELL_GAP_DIP, dpi);
    let panel = crate::chrome::panel();
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        // Each layout a little screen: a frame, its cells a light tint of the text colour,
        // the hovered one the accent.
        let frame = CreateSolidBrush(colorref(crate::chrome::elevated()));
        let idle = CreateSolidBrush(colorref(blend(panel, crate::chrome::text(), 0.32)));
        let lit = CreateSolidBrush(COLORREF(ACCENT.with(Cell::get)));
        for (l, layout) in cells.iter().enumerate() {
            let tile = layout.iter().fold(layout[0], |a, r| RECT {
                left: a.left.min(r.left),
                top: a.top.min(r.top),
                right: a.right.max(r.right),
                bottom: a.bottom.max(r.bottom),
            });
            let tile = RECT {
                left: tile.left - cg,
                top: tile.top - cg,
                right: tile.right + cg,
                bottom: tile.bottom + cg,
            };
            FillRect(hdc, &tile, frame);
            for (c, cell) in layout.iter().enumerate() {
                let brush = if hovered == Some((l, c)) { lit } else { idle };
                FillRect(hdc, cell, brush);
            }
        }
        let _ = DeleteObject(frame.into());
        let _ = DeleteObject(idle.into());
        let _ = DeleteObject(lit.into());
        let _ = EndPaint(hwnd, &ps);
    }
}

fn monitor_at(pt: POINT) -> Option<(RECT, RECT)> {
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then_some((info.rcMonitor, info.rcWork))
}

/// Visible-frame target → window rect (DWM's invisible borders added back).
fn with_margins(hwnd: HWND, r: RECT) -> RECT {
    let m = window_snap::frame_margins(hwnd);
    RECT {
        left: r.left - m.0,
        top: r.top - m.1,
        right: r.right + m.2,
        bottom: r.bottom + m.3,
    }
}

/// Track the cursor of a running move: preview / picker, and the drop target.
fn on_drag_moved() {
    let Some((dpi, hwnd)) = DRAG.with(|d| d.borrow().as_ref().map(|d| (d.dpi, d.hwnd))) else {
        return;
    };
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return;
    }
    let Some((mon, work)) = monitor_at(pt) else {
        return;
    };
    let mut target: Option<(RECT, bool)> = None;
    let mut others: Vec<RECT> = Vec::new();
    with_overlay(|o| {
        o.dpi = dpi;
        let (size, cells) = picker_geometry(dpi);
        // Over the open picker: its cells.
        if let Some((px, py, pwork)) = o.picker_at {
            let local = POINT {
                x: pt.x - px,
                y: pt.y - py,
            };
            let inside = local.x >= 0 && local.x < size.0 && local.y >= 0 && local.y < size.1;
            let hit = if inside { hit_cell(&cells, local) } else { None };
            if hit != o.hovered {
                o.hovered = hit;
                unsafe {
                    let _ = InvalidateRect(Some(o.picker), None, true);
                }
            }
            if let Some((l, c)) = hit {
                let zone = frac_rect(pwork, LAYOUTS[l][c]);
                target = Some((zone, false));
                others = crate::snap_assist::others_in(LAYOUTS[l], LAYOUTS[l][c])
                    .into_iter()
                    .map(|f| frac_rect(pwork, f))
                    .collect();
            } else if local.y > size.1 + scale(PICKER_KEEP_DIP, dpi)
                || local.x < -scale(PICKER_KEEP_DIP, dpi)
                || local.x > size.0 + scale(PICKER_KEEP_DIP, dpi)
            {
                unsafe {
                    let _ = ShowWindow(o.picker, SW_HIDE);
                }
                o.picker_at = None;
                o.hovered = None;
            }
        }
        if target.is_none() && o.hovered.is_none() {
            match edge_zone(pt, mon, work, dpi) {
                Some(EdgeZone::Place(f)) => {
                    target = Some((frac_rect(work, f), f == MAXIMIZED));
                    // A half: the other half; a quarter: the other three.
                    others = LAYOUTS
                        .iter()
                        .find(|layout| layout.contains(&f) && (layout.len() == 2 || layout.len() == 4))
                        .map(|layout| {
                            crate::snap_assist::others_in(layout, f).into_iter().map(|g| frac_rect(work, g)).collect()
                        })
                        .unwrap_or_default();
                }
                Some(EdgeZone::Picker) if o.picker_at.is_none() => {
                    let x = work.left + (work.right - work.left - size.0) / 2;
                    let y = work.top + scale(GAP_DIP, dpi);
                    o.picker_at = Some((x, y, work));
                    show_at(
                        o.picker,
                        RECT {
                            left: x,
                            top: y,
                            right: x + size.0,
                            bottom: y + size.1,
                        },
                    );
                }
                _ => {}
            }
        }
        match target {
            Some((zone, _)) => {
                let inset = scale(6, dpi);
                show_at(
                    o.preview,
                    RECT {
                        left: zone.left + inset,
                        top: zone.top + inset,
                        right: zone.right - inset,
                        bottom: zone.bottom - inset,
                    },
                );
                // Keep the picker above the preview.
                if let Some((px, py, _)) = o.picker_at {
                    show_at(
                        o.picker,
                        RECT {
                            left: px,
                            top: py,
                            right: px + size.0,
                            bottom: py + size.1,
                        },
                    );
                }
            }
            None => unsafe {
                let _ = ShowWindow(o.preview, SW_HIDE);
            },
        }
    });
    DRAG.with(|d| {
        if let Some(drag) = d.borrow_mut().as_mut() {
            if drag.hwnd == hwnd {
                drag.target = target;
                drag.others = others;
            }
        }
    });
}

unsafe extern "system" fn on_location(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if id_object != 0 || id_child != 0 {
        return;
    }
    let decide = DRAG.with(|d| {
        let mut slot = d.borrow_mut();
        let drag = slot.as_mut()?;
        if drag.hwnd != hwnd {
            return None;
        }
        if drag.moving.is_none() {
            let mut r = RECT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut r);
            }
            let same_size = r.right - r.left == drag.start.right - drag.start.left
                && r.bottom - r.top == drag.start.bottom - drag.start.top;
            let moved = r.left != drag.start.left || r.top != drag.start.top;
            if !same_size {
                drag.moving = Some(false);
            } else if moved {
                drag.moving = Some(true);
            }
        }
        drag.moving
    });
    if decide == Some(true) {
        on_drag_moved();
    }
}

unsafe extern "system" fn on_move_size(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Tiling owns the drag then (a drop swaps tiles); no snap zones on top of it.
    if id_object != 0 || crate::tiling::enabled() {
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZESTART {
        start_drag(hwnd);
    } else if event == EVENT_SYSTEM_MOVESIZEEND {
        end_drag(hwnd);
    }
}

fn start_drag(hwnd: HWND) {
    end_hook();
    let resizable = unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 } & WS_THICKFRAME.0 != 0;
    if !resizable || !window_snap::is_app_window(hwnd) {
        return;
    }
    let mut start = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut start);
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    // Location changes of this process only, while the drag runs.
    let location_hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(on_location),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    DRAG.with(|d| {
        *d.borrow_mut() = Some(Drag {
            hwnd,
            start,
            restore: window_snap::normal_rect(hwnd),
            moving: None,
            target: None,
            others: Vec::new(),
            dpi,
            location_hook: (!location_hook.is_invalid()).then_some(location_hook),
        });
    });
}

fn end_hook() {
    if let Some(drag) = DRAG.with(|d| d.borrow_mut().take()) {
        if let Some(hook) = drag.location_hook {
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

fn end_drag(hwnd: HWND) {
    let drag = DRAG.with(|d| d.borrow_mut().take());
    hide_all();
    let Some(drag) = drag else {
        return;
    };
    if let Some(hook) = drag.location_hook {
        unsafe {
            let _ = UnhookWinEvent(hook);
        }
    }
    if drag.hwnd != hwnd || drag.moving != Some(true) {
        return;
    }
    match drag.target {
        Some((_, true)) => unsafe {
            let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
            logutil::info(&format!("drag_snap: {:#x} → maximized", hwnd.0 as isize));
        },
        Some((zone, false)) => {
            let restore = window_snap::take_snapped(hwnd).unwrap_or(drag.restore);
            window_snap::place(hwnd, with_margins(hwnd, zone));
            window_snap::remember_zone(hwnd, restore);
            crate::snap_assist::offer(hwnd, drag.others.clone());
            logutil::info(&format!(
                "drag_snap: {:#x} → {},{} {}x{}",
                hwnd.0 as isize,
                zone.left,
                zone.top,
                zone.right - zone.left,
                zone.bottom - zone.top
            ));
        }
        None => {
            // Dragged out of a snap: its own size back, under the cursor.
            if unsafe { IsZoomed(hwnd) }.as_bool() {
                return;
            }
            let Some(restore) = window_snap::take_snapped(hwnd) else {
                return;
            };
            let mut now = RECT::default();
            let mut pt = POINT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut now);
                let _ = GetCursorPos(&mut pt);
            }
            let (w, h) = (restore.right - restore.left, restore.bottom - restore.top);
            let ratio = (pt.x - now.left) as f32 / (now.right - now.left).max(1) as f32;
            let left = pt.x - (w as f32 * ratio) as i32;
            window_snap::place(
                hwnd,
                RECT {
                    left,
                    top: now.top,
                    right: left + w,
                    bottom: now.top + h,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    const MON: RECT = RECT {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1600,
    };
    const WORK: RECT = RECT {
        left: 0,
        top: 72,
        right: 2560,
        bottom: 1600,
    };

    #[test]
    fn edges_and_corners_pick_halves_and_quarters() {
        let at = |x, y| edge_zone(POINT { x, y }, MON, WORK, 96);
        assert_eq!(at(0, 800), Some(EdgeZone::Place((0.0, 0.0, 0.5, 1.0))));
        assert_eq!(at(2559, 800), Some(EdgeZone::Place((0.5, 0.0, 1.0, 1.0))));
        assert_eq!(at(0, 100), Some(EdgeZone::Place((0.0, 0.0, 0.5, 0.5))));
        assert_eq!(at(2559, 1590), Some(EdgeZone::Place((0.5, 0.5, 1.0, 1.0))));
        assert_eq!(at(1280, 75), Some(EdgeZone::Picker));
        assert_eq!(at(200, 75), Some(EdgeZone::Place(MAXIMIZED)));
        assert_eq!(at(1280, 800), None);
    }

    #[test]
    fn fractions_map_onto_the_work_area() {
        let r = frac_rect(WORK, (0.5, 0.0, 1.0, 0.5));
        assert_eq!((r.left, r.top, r.right, r.bottom), (1280, 72, 2560, 836));
    }

    #[test]
    fn picker_cells_are_hit_by_the_cursor() {
        let ((w, h), cells) = picker_geometry(96);
        assert_eq!(cells.len(), LAYOUTS.len());
        assert!(w > 0 && h > 0);
        let first = cells[0][0];
        let inside = POINT {
            x: (first.left + first.right) / 2,
            y: (first.top + first.bottom) / 2,
        };
        assert_eq!(hit_cell(&cells, inside), Some((0, 0)));
        assert_eq!(hit_cell(&cells, POINT { x: 0, y: 0 }), None);
        let quarters = &cells[4];
        let br = quarters[3];
        assert_eq!(
            hit_cell(&cells, POINT { x: br.right - 2, y: br.bottom - 2 }),
            Some((4, 3))
        );
        let _ = rect(0, 0, 0, 0);
    }
}
