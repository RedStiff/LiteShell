//! Tiling (Seelen-style window manager, native): master + stack on every monitor — one
//! window fills the work area; with more, the first takes the left `MASTER_SHARE`, the rest
//! share the right column. In process, on window events (`SetWinEventHook`, hooked only while
//! on); nothing polls.
//! Dragging a tiled window onto another swaps the two. Maximized, full-screen and
//! fixed-size windows float (are left where they are). Off by default (`Settings::tiling`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetCursorPos, GetWindowLongW, GetWindowRect, IsIconic, IsZoomed,
    KillTimer, SetTimer, WindowFromPoint, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY,
    EVENT_OBJECT_HIDE, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, GA_ROOT, GWL_STYLE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WS_CAPTION, WS_THICKFRAME,
};

use crate::logutil;
use crate::window_snap::{frame_margins, is_app_window, place, work_area};

/// The master window's share of the work area width.
const MASTER_SHARE: f32 = 0.55;
/// Gap between tiles and around them, in DIP (scaled by the system DPI).
const GAP_DIP: i32 = 8;
/// Window events come in bursts (a window opening shows, uncloaks, activates…): one
/// retile this long after the last one.
const SETTLE_MS: u32 = 120;

static ENABLED: AtomicBool = AtomicBool::new(false);
static SCHEDULED: AtomicBool = AtomicBool::new(false);
/// Tiling order, master first: windows keep their place; new ones join at the end.
static ORDER: Mutex<Vec<isize>> = Mutex::new(Vec::new());
static TIMER: Mutex<usize> = Mutex::new(0);
/// Where each window was before tiling first moved it — given back when tiling goes off.
static BEFORE: Mutex<Vec<(isize, RECT)>> = Mutex::new(Vec::new());
/// The window event hooks — only while tiling is on: global destroy / show / hide / cloak
/// hooks wake the UI thread on every window of the system.
static HOOKS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Turn tiling on / off (on: tile now; off: the windows go back where they were before).
pub fn set_enabled(on: bool) {
    let was = ENABLED.swap(on, Ordering::Relaxed);
    if on != was {
        hook_events(on);
    }
    if on && !was {
        logutil::info("tiling: on");
        retile();
    } else if !on && was {
        let before = BEFORE.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default();
        let mut restored = 0;
        for (raw, rect) in before {
            let hwnd = HWND(raw as *mut _);
            if tileable(hwnd) {
                logutil::info(&format!(
                    "tiling: restore {raw:#x} → {},{} {}x{}",
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top
                ));
                place(hwnd, rect);
                restored += 1;
            }
        }
        if let Ok(mut order) = ORDER.lock() {
            order.clear();
        }
        logutil::info(&format!("tiling: off, {restored} window(s) back in place"));
    }
}

/// Window event hooks for the setting at start (UI thread — its message loop delivers them).
pub fn install() {
    hook_events(enabled());
}

/// Hook the window events (`on`) or drop the hooks.
fn hook_events(on: bool) {
    let Ok(mut hooks) = HOOKS.lock() else {
        return;
    };
    if !on {
        for hook in hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(HWINEVENTHOOK(hook as *mut core::ffi::c_void));
            }
        }
        return;
    }
    if !hooks.is_empty() {
        return;
    }
    let hook = |from: u32, to: u32| unsafe {
        SetWinEventHook(
            from,
            to,
            None,
            Some(on_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    let installed = [
        hook(EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        hook(EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        hook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        hook(EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
    ];
    let ok = installed.iter().all(|h: &HWINEVENTHOOK| !h.is_invalid());
    hooks.extend(installed.iter().filter(|h| !h.is_invalid()).map(|h| h.0 as isize));
    logutil::info(&format!("tiling: hooks installed={ok}"));
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if !enabled() || id_object != 0 || id_child != 0 {
        return;
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        swap_with_target(hwnd);
    }
    schedule();
}

fn schedule() {
    if SCHEDULED.swap(true, Ordering::SeqCst) {
        return;
    }
    let id = unsafe { SetTimer(None, 0, SETTLE_MS, Some(on_timer)) };
    if id == 0 {
        SCHEDULED.store(false, Ordering::SeqCst);
        retile();
    } else if let Ok(mut slot) = TIMER.lock() {
        *slot = id;
    }
}

unsafe extern "system" fn on_timer(_: HWND, _: u32, _: usize, _: u32) {
    if let Ok(mut slot) = TIMER.lock() {
        if *slot != 0 {
            let _ = unsafe { KillTimer(None, *slot) };
            *slot = 0;
        }
    }
    SCHEDULED.store(false, Ordering::SeqCst);
    if enabled() {
        retile();
    }
}

fn style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 }
}

/// A window that tiles: an app window, resizable, not minimized / maximized / full screen.
fn tileable(hwnd: HWND) -> bool {
    if !is_app_window(hwnd) {
        return false;
    }
    let s = style(hwnd);
    if s & WS_THICKFRAME.0 == 0 || s & WS_CAPTION.0 != WS_CAPTION.0 {
        return false;
    }
    unsafe { !IsIconic(hwnd).as_bool() && !IsZoomed(hwnd).as_bool() }
}

fn tiled_windows() -> Vec<HWND> {
    unsafe extern "system" fn push(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        if tileable(hwnd) {
            list.push(hwnd);
        }
        windows::core::BOOL(1)
    }
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(push), LPARAM(&mut list as *mut _ as isize));
    }
    // Keep the known order; windows not seen before join at the end (z-order among them).
    let Ok(mut order) = ORDER.lock() else {
        return list;
    };
    order.retain(|raw| list.iter().any(|h| h.0 as isize == *raw));
    for hwnd in &list {
        let raw = hwnd.0 as isize;
        if !order.contains(&raw) {
            order.push(raw);
        }
    }
    order.iter().map(|raw| HWND(*raw as *mut _)).collect()
}

/// Master + stack rects inside `work` for `count` windows (visible frames, gaps applied).
pub fn layout(work: RECT, count: usize, gap: i32) -> Vec<RECT> {
    let inner = RECT {
        left: work.left + gap,
        top: work.top + gap,
        right: work.right - gap,
        bottom: work.bottom - gap,
    };
    match count {
        0 => Vec::new(),
        1 => vec![inner],
        _ => {
            let width = inner.right - inner.left;
            let split = inner.left + (width as f32 * MASTER_SHARE) as i32;
            let mut rects = vec![RECT { right: split - gap / 2, ..inner }];
            let stack = (count - 1) as i32;
            let height = inner.bottom - inner.top;
            let cell = (height - gap * (stack - 1)) / stack;
            for i in 0..stack {
                let top = inner.top + i * (cell + gap);
                let bottom = if i == stack - 1 { inner.bottom } else { top + cell };
                rects.push(RECT {
                    left: split + gap - gap / 2,
                    top,
                    right: inner.right,
                    bottom,
                });
            }
            rects
        }
    }
}

fn retile() {
    let windows = tiled_windows();
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96);
    let gap = GAP_DIP * dpi as i32 / 96;
    // Per monitor, in tiling order.
    let mut monitors: Vec<(HMONITOR, Vec<HWND>)> = Vec::new();
    for hwnd in windows {
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        match monitors.iter_mut().find(|(m, _)| *m == monitor) {
            Some((_, list)) => list.push(hwnd),
            None => monitors.push((monitor, vec![hwnd])),
        }
    }
    let mut moved = 0;
    for (monitor, list) in monitors {
        let Some(work) = work_area(monitor) else {
            continue;
        };
        for (hwnd, frame) in list.iter().zip(layout(work, list.len(), gap)) {
            let (l, t, r, b) = frame_margins(*hwnd);
            let target = RECT {
                left: frame.left - l,
                top: frame.top - t,
                right: frame.right + r,
                bottom: frame.bottom + b,
            };
            let mut now = RECT::default();
            let _ = unsafe { GetWindowRect(*hwnd, &mut now) };
            if now != target {
                if let Ok(mut before) = BEFORE.lock() {
                    let raw = hwnd.0 as isize;
                    if !before.iter().any(|(h, _)| *h == raw) {
                        before.push((raw, now));
                    }
                }
                place(*hwnd, target);
                moved += 1;
            }
        }
    }
    if moved > 0 {
        logutil::info(&format!("tiling: placed {moved} window(s)"));
    }
}

/// A tiled window was dragged: dropped on another tiled one, the two swap places; anywhere
/// else it goes back to its tile (the retile that follows).
fn swap_with_target(dragged: HWND) {
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return;
    }
    let under = unsafe { GetAncestor(WindowFromPoint(cursor), GA_ROOT) };
    if under.0.is_null() || under == dragged {
        return;
    }
    if let Ok(mut order) = ORDER.lock() {
        let a = order.iter().position(|h| *h == dragged.0 as isize);
        let b = order.iter().position(|h| *h == under.0 as isize);
        if let (Some(a), Some(b)) = (a, b) {
            order.swap(a, b);
            logutil::info("tiling: swapped two windows");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn one_window_fills_the_work_area_inside_the_gap() {
        assert_eq!(layout(r(0, 0, 1000, 800), 1, 10), vec![r(10, 10, 990, 790)]);
    }

    #[test]
    fn master_and_stack_cover_the_area_without_overlap() {
        let rects = layout(r(0, 0, 1000, 800), 3, 10);
        assert_eq!(rects.len(), 3);
        let master = rects[0];
        assert_eq!((master.left, master.top, master.bottom), (10, 10, 790));
        // Stack: right of the master, one under the other, gap between, to the bottom edge.
        assert!(rects[1].left > master.right && rects[2].left == rects[1].left);
        assert_eq!(rects[1].top, 10);
        assert_eq!(rects[2].bottom, 790);
        assert!(rects[2].top - rects[1].bottom == 10);
        assert_eq!(rects[1].right, 990);
    }
}
