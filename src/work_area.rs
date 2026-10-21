//! Shrink the desktop work area around the LiteShell bar; restore on exit.
//! Explorer ignores a one-shot SPI_SETWORKAREA, so the bar is also an AppBar —
//! but only when Explorer's own taskbar is gone. Dual AppBars cause work-area thrash.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETWORKAREA, SPI_SETWORKAREA, SPIF_SENDCHANGE, WM_APP,
};

use crate::logutil;
use crate::settings::BarEdge;

const APPBAR_CALLBACK: u32 = WM_APP + 32;

static SAVED: Mutex<Option<RECT>> = Mutex::new(None);
static APPBAR_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
static LAST_APPBARS: Mutex<Vec<(isize, RECT, BarEdge)>> = Mutex::new(Vec::new());
static LAST_SPI: Mutex<Option<(RECT, Instant)>> = Mutex::new(None);

/// Minimum gap between SPI_SETWORKAREA calls (Explorer reclaim / dual-shell thrash).
const SPI_MIN_INTERVAL: Duration = Duration::from_millis(1500);

pub fn save_current() {
    let Ok(mut guard) = SAVED.lock() else {
        return;
    };
    if guard.is_some() {
        return;
    }
    let mut rect = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut core::ffi::c_void),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_ok() {
        logutil::info(&format!(
            "work area saved l={} t={} r={} b={}",
            rect.left, rect.top, rect.right, rect.bottom
        ));
        *guard = Some(rect);
    }
}

pub fn work_rect_for_bar(monitor: RECT, bar: RECT, edge: BarEdge) -> RECT {
    let mut work = monitor;
    match edge {
        BarEdge::Bottom => work.bottom = bar.top,
        BarEdge::Top => work.top = bar.bottom,
        BarEdge::Left => work.left = bar.right,
        BarEdge::Right => work.right = bar.left,
    }
    work
}

pub fn list_monitor_rects() -> Vec<RECT> {
    let mut monitors = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_callback),
            LPARAM(&mut monitors as *mut Vec<RECT> as isize),
        );
    }
    monitors
}

unsafe extern "system" fn enum_monitor_callback(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> windows::core::BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<RECT>) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        list.push(info.rcMonitor);
    }
    TRUE
}

fn rects_eq(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

pub fn same_monitor_rect(a: RECT, b: RECT) -> bool {
    rects_eq(a, b)
}

/// Keep Explorer's taskbar inset so SPI_SETWORKAREA does not steal it back.
pub fn inset_occupied_edge(mut work: RECT, monitor: RECT, occupied: RECT) -> RECT {
    if occupied.right - occupied.left < 8 || occupied.bottom - occupied.top < 8 {
        return work;
    }
    let flush_left = occupied.left <= monitor.left + 4;
    let flush_right = occupied.right >= monitor.right - 4;
    let flush_top = occupied.top <= monitor.top + 4;
    let flush_bottom = occupied.bottom >= monitor.bottom - 4;
    if flush_left && flush_right && flush_bottom && occupied.top < occupied.bottom {
        work.bottom = work.bottom.min(occupied.top);
    } else if flush_left && flush_right && flush_top && occupied.bottom > occupied.top {
        work.top = work.top.max(occupied.bottom);
    } else if flush_top && flush_bottom && flush_left && occupied.right > occupied.left {
        work.left = work.left.max(occupied.right);
    } else if flush_top && flush_bottom && flush_right && occupied.left < occupied.right {
        work.right = work.right.min(occupied.left);
    }
    work
}

/// Shrink our bar so it does not paint over the native taskbar.
pub fn clip_bar_away_from_native(bar: RECT, native: RECT) -> RECT {
    if native.right - native.left < 8 || native.bottom - native.top < 8 {
        return bar;
    }
    let overlap_left = bar.left.max(native.left);
    let overlap_right = bar.right.min(native.right);
    let overlap_top = bar.top.max(native.top);
    let overlap_bottom = bar.bottom.min(native.bottom);
    if overlap_left >= overlap_right || overlap_top >= overlap_bottom {
        return bar;
    }
    let mut clipped = bar;
    let overlap_w = overlap_right - overlap_left;
    let overlap_h = overlap_bottom - overlap_top;
    if overlap_h <= overlap_w {
        if native.top >= (bar.top + bar.bottom) / 2 {
            clipped.bottom = clipped.bottom.min(native.top);
        } else {
            clipped.top = clipped.top.max(native.bottom);
        }
    } else if native.left >= (bar.left + bar.right) / 2 {
        clipped.right = clipped.right.min(native.left);
    } else {
        clipped.left = clipped.left.max(native.right);
    }
    if clipped.right - clipped.left < 24 || clipped.bottom - clipped.top < 24 {
        return bar;
    }
    clipped
}

pub fn native_taskbar_rect() -> RECT {
    native_taskbar_pos().1
}

/// True when Explorer's taskbar is still a visible competitor for the edge.
/// Hidden-by-us (Cairo overlay) or absent → false, so LiteShell can own AppBar/SPI.
pub fn explorer_taskbar_present() -> bool {
    if crate::explorer_bar::we_are_hiding_native() {
        return false;
    }
    if !crate::explorer_bar::native_taskbar_visible() {
        return false;
    }
    let (hwnd, rc) = native_taskbar_pos();
    if hwnd == 0 {
        return false;
    }
    (rc.right - rc.left) >= 8 && (rc.bottom - rc.top) >= 8
}

/// The LiteShell bar as other programs ask the shell for it (`appbar_host`).
#[derive(Clone, Copy, Debug)]
pub struct BarPlacement {
    pub hwnd: isize,
    pub rect: RECT,
    pub edge: BarEdge,
    pub auto_hide: bool,
}

static BAR_PLACEMENT: Mutex<Option<BarPlacement>> = Mutex::new(None);

/// Where the bar is now — `None` until the first layout.
pub fn bar_placement() -> Option<BarPlacement> {
    BAR_PLACEMENT.lock().ok().and_then(|guard| *guard)
}

pub fn apply_for_bar_mode(
    hwnd: Option<HWND>,
    monitor: RECT,
    bar: RECT,
    edge: BarEdge,
    auto_hide: bool,
) {
    if let (Some(hwnd), Ok(mut guard)) = (hwnd, BAR_PLACEMENT.lock()) {
        *guard = Some(BarPlacement {
            hwnd: hwnd.0 as isize,
            rect: bar,
            edge,
            auto_hide,
        });
    }
    save_current();
    let explorer_bar = explorer_taskbar_present();
    let native = if explorer_bar {
        native_taskbar_rect()
    } else {
        // Sole shell: no Explorer AppBar — LiteShell owns the edge.
        RECT::default()
    };
    let work = if auto_hide {
        // Full monitor (minus Explorer tray) — the LiteShell bar is not reserved.
        inset_occupied_edge(monitor, monitor, native)
    } else {
        let work = work_rect_for_bar(monitor, bar, edge);
        inset_occupied_edge(work, monitor, native)
    };
    if work.right - work.left < 200 || work.bottom - work.top < 200 {
        logutil::info("work area skip: rect too small");
        return;
    }
    let before = get_work_area().unwrap_or_default();
    if let Some(hwnd) = hwnd {
        if auto_hide || explorer_bar {
            // Coexistence with Explorer: never dual-AppBar — overlay TOPMOST only.
            // Dual ABM_SETPOS + SPI fights cause desktop jump/lag (B1 transition).
            remove_appbar_hwnd(hwnd.0 as isize);
        } else {
            set_appbar(hwnd, bar, edge);
        }
    }
    if rects_eq(before, work) {
        return;
    }
    // Explorer (even with a hidden bar) often reclaims work area; don't SPI-fight every tick.
    if let Ok(guard) = LAST_SPI.lock() {
        if let Some((last, at)) = *guard {
            if rects_eq(last, work) {
                // Already applied this rect — ignore churn from Explorer reclaim.
                return;
            }
            if at.elapsed() < SPI_MIN_INTERVAL {
                return;
            }
        }
    }
    set_work_area(work);
    if let Ok(mut guard) = LAST_SPI.lock() {
        *guard = Some((work, Instant::now()));
    }
}

pub fn restore() {
    remove_appbar();
    let Ok(mut guard) = SAVED.lock() else {
        return;
    };
    if let Some(rect) = guard.take() {
        set_work_area(rect);
        logutil::info("work area restored");
    }
}

fn abe_for_edge(edge: BarEdge) -> u32 {
    match edge {
        BarEdge::Bottom => ABE_BOTTOM,
        BarEdge::Top => ABE_TOP,
        BarEdge::Left => ABE_LEFT,
        BarEdge::Right => ABE_RIGHT,
    }
}

fn set_appbar(hwnd: HWND, bar: RECT, edge: BarEdge) {
    let raw = hwnd.0 as isize;
    let unchanged = {
        let Ok(guard) = LAST_APPBARS.lock() else {
            return;
        };
        guard
            .iter()
            .any(|(h, rc, e)| *h == raw && rects_eq(*rc, bar) && *e == edge)
    };
    if unchanged {
        return;
    }
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: APPBAR_CALLBACK,
        uEdge: abe_for_edge(edge),
        rc: bar,
        lParam: LPARAM(0),
    };
    let registered = {
        let Ok(guard) = APPBAR_HWNDS.lock() else {
            return;
        };
        guard.contains(&raw)
    };
    unsafe {
        if !registered {
            let _ = SHAppBarMessage(ABM_NEW, &mut data);
            if let Ok(mut guard) = APPBAR_HWNDS.lock() {
                if !guard.contains(&raw) {
                    guard.push(raw);
                }
            }
        }
        let _ = SHAppBarMessage(ABM_QUERYPOS, &mut data);
        data.rc = bar;
        data.uEdge = abe_for_edge(edge);
        let _ = SHAppBarMessage(ABM_SETPOS, &mut data);
    }
    if let Ok(mut guard) = LAST_APPBARS.lock() {
        if let Some(entry) = guard.iter_mut().find(|(h, _, _)| *h == raw) {
            *entry = (raw, bar, edge);
        } else {
            guard.push((raw, bar, edge));
        }
    }
}

fn remove_appbar_hwnd(raw: isize) {
    if let Ok(mut guard) = APPBAR_HWNDS.lock() {
        guard.retain(|h| *h != raw);
    }
    if let Ok(mut last) = LAST_APPBARS.lock() {
        last.retain(|(h, _, _)| *h != raw);
    }
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: HWND(raw as *mut std::ffi::c_void),
        uCallbackMessage: APPBAR_CALLBACK,
        uEdge: ABE_BOTTOM,
        rc: RECT::default(),
        lParam: LPARAM(0),
    };
    unsafe {
        let _ = SHAppBarMessage(ABM_REMOVE, &mut data);
    }
}

fn remove_appbar() {
    let hwnds = {
        let Ok(mut guard) = APPBAR_HWNDS.lock() else {
            return;
        };
        std::mem::take(&mut *guard)
    };
    if let Ok(mut last) = LAST_APPBARS.lock() {
        last.clear();
    }
    for raw in hwnds {
        let mut data = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: HWND(raw as *mut std::ffi::c_void),
            uCallbackMessage: APPBAR_CALLBACK,
            uEdge: ABE_BOTTOM,
            rc: RECT::default(),
            lParam: LPARAM(0),
        };
        unsafe {
            let _ = SHAppBarMessage(ABM_REMOVE, &mut data);
        }
    }
}

pub fn unregister_appbar(hwnd: HWND) {
    remove_appbar_hwnd(hwnd.0 as isize);
}

fn get_work_area() -> Option<RECT> {
    let mut rect = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut core::ffi::c_void),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok().then_some(rect)
}

fn native_taskbar_pos() -> (isize, RECT) {
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: HWND::default(),
        uCallbackMessage: 0,
        uEdge: 0,
        rc: RECT::default(),
        lParam: LPARAM(0),
    };
    unsafe {
        let _ = SHAppBarMessage(ABM_GETTASKBARPOS, &mut data);
    }
    // Sole-shell: our own `Shell_TrayWnd` answers (`appbar_host`) with the LiteShell bar —
    // that is no native taskbar.
    if !data.hWnd.0.is_null() {
        let mut pid = 0u32;
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                data.hWnd,
                Some(&mut pid),
            );
        }
        if pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() } {
            return (0, RECT::default());
        }
    }
    (data.hWnd.0 as isize, data.rc)
}

fn set_work_area(rect: RECT) {
    let mut copy = rect;
    let flags = SPIF_SENDCHANGE.0;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&mut copy as *mut RECT as *mut core::ffi::c_void),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(flags),
        )
    };
    if ok.is_err() {
        logutil::info("SPI_SETWORKAREA failed");
    } else {
        logutil::info(&format!(
            "SPI_SETWORKAREA l={} t={} r={} b={}",
            rect.left, rect.top, rect.right, rect.bottom
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn work_rect_insets_the_docked_edge() {
        let monitor = rect(0, 0, 1920, 1080);
        let bottom = work_rect_for_bar(monitor, rect(0, 1032, 1920, 1080), BarEdge::Bottom);
        assert_eq!(bottom.bottom, 1032);
        assert_eq!(bottom.top, 0);
        let left = work_rect_for_bar(monitor, rect(0, 0, 48, 1080), BarEdge::Left);
        assert_eq!(left.left, 48);
        assert_eq!(left.right, 1920);
        let right = work_rect_for_bar(monitor, rect(1872, 0, 1920, 1080), BarEdge::Right);
        assert_eq!(right.right, 1872);
        let top = work_rect_for_bar(monitor, rect(0, 0, 1920, 48), BarEdge::Top);
        assert_eq!(top.top, 48);
    }

    #[test]
    fn work_rect_keeps_native_bottom_taskbar() {
        let monitor = rect(0, 0, 2560, 1600);
        let ours = work_rect_for_bar(monitor, rect(0, 0, 2560, 72), BarEdge::Top);
        let work = inset_occupied_edge(ours, monitor, rect(0, 1528, 2560, 1600));
        assert_eq!(work.top, 72);
        assert_eq!(work.bottom, 1528);
    }

    #[test]
    fn clip_left_bar_stops_at_native_bottom() {
        let bar = clip_bar_away_from_native(rect(0, 0, 72, 1600), rect(0, 1528, 2560, 1600));
        assert_eq!(bar.bottom, 1528);
        assert_eq!(bar.right, 72);
    }
}
