//! Window keys Explorer owns (its hotkeys die with it in sole-shell): Win+←/→ snap to a
//! half of the work area, Win+↑ maximize, Win+↓ restore / minimize, Win+Home minimize the
//! other windows, Win+M / Win+Shift+M minimize all / undo, Win+Shift+←/→ move to the next
//! monitor. Runs on the UI thread; every call on a foreign window is asynchronous
//! (`ShowWindowAsync`, `SWP_ASYNCWINDOWPOS`), so a hung window never stalls LiteShell.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowPlacement,
    GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, SetWindowPos, ShowWindowAsync, GW_OWNER, GWL_EXSTYLE, GWL_STYLE,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
    WINDOWPLACEMENT, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
    WS_THICKFRAME,
};

use crate::logutil;
pub use crate::win_key_state::WindowKey;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// A window LiteShell snapped: its side and the rect to give back on Win+↓.
#[derive(Clone, Copy)]
struct Snapped {
    /// `None` = placed by a drag onto a snap zone (`drag_snap`).
    side: Option<Side>,
    restore: RECT,
}

fn snapped() -> &'static Mutex<HashMap<isize, Snapped>> {
    static SNAPPED: OnceLock<Mutex<HashMap<isize, Snapped>>> = OnceLock::new();
    SNAPPED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Windows minimized by Win+M / Win+Home, and the window Win+Home kept.
fn minimized() -> &'static Mutex<(Vec<isize>, Option<isize>)> {
    static MINIMIZED: OnceLock<Mutex<(Vec<isize>, Option<isize>)>> = OnceLock::new();
    MINIMIZED.get_or_init(|| Mutex::new((Vec::new(), None)))
}

pub fn apply(key: WindowKey) {
    logutil::info(&format!("window_snap: {key:?}"));
    match key {
        WindowKey::MinimizeAll => minimize_all(None),
        WindowKey::MinimizeOthers => minimize_others(),
        WindowKey::RestoreMinimized => restore_minimized(),
        WindowKey::ShowDesktop => show_desktop(),
        _ => {
            let fg = unsafe { GetForegroundWindow() };
            if !is_app_window(fg) {
                return;
            }
            match key {
                WindowKey::SnapLeft => snap(fg, Side::Left),
                WindowKey::SnapRight => snap(fg, Side::Right),
                WindowKey::Maximize => maximize(fg),
                WindowKey::RestoreOrMinimize => restore_or_minimize(fg),
                WindowKey::MonitorLeft => move_to_monitor(fg, Side::Left),
                WindowKey::MonitorRight => move_to_monitor(fg, Side::Right),
                _ => {}
            }
        }
    }
}

fn style(hwnd: HWND) -> u32 {
    unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 }
}

/// A top-level window of another program the user works with: visible, titled, not a tool
/// window, not owned (dialogs move with their owner), not cloaked (other desks, UWP ghosts).
pub(crate) fn is_app_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.0.is_null());
        if owned && ex & WS_EX_APPWINDOW.0 == 0 {
            return false;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        cloaked == 0
    }
}

pub(crate) fn work_area(monitor: HMONITOR) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then_some(info.rcWork)
}

fn all_work_areas() -> Vec<RECT> {
    unsafe extern "system" fn push(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<RECT>) };
        if let Some(work) = work_area(monitor) {
            list.push(work);
        }
        windows::core::BOOL(1)
    }
    let mut list: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(push), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// Invisible resize borders DWM adds around the visible frame (left, top, right, bottom):
/// the window rect is that much larger than what the user sees.
pub(crate) fn frame_margins(hwnd: HWND) -> (i32, i32, i32, i32) {
    let mut outer = RECT::default();
    let mut visible = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut outer).is_err()
            || DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut visible as *mut RECT).cast(),
                std::mem::size_of::<RECT>() as u32,
            )
            .is_err()
        {
            return (0, 0, 0, 0);
        }
    }
    (
        (visible.left - outer.left).max(0),
        (visible.top - outer.top).max(0),
        (outer.right - visible.right).max(0),
        (outer.bottom - visible.bottom).max(0),
    )
}

/// Window rect whose visible frame covers `side`'s half of `work`.
fn half_rect(work: RECT, side: Side, margins: (i32, i32, i32, i32)) -> RECT {
    let mid = work.left + (work.right - work.left) / 2;
    let (left, right) = match side {
        Side::Left => (work.left, mid),
        Side::Right => (mid, work.right),
    };
    RECT {
        left: left - margins.0,
        top: work.top - margins.1,
        right: right + margins.2,
        bottom: work.bottom + margins.3,
    }
}

/// The work area beside `current` on `side` (nearest, overlapping it vertically).
fn neighbour(areas: &[RECT], current: RECT, side: Side) -> Option<RECT> {
    areas
        .iter()
        .copied()
        .filter(|a| a.top < current.bottom && a.bottom > current.top)
        .filter(|a| match side {
            Side::Left => a.right <= current.left,
            Side::Right => a.left >= current.right,
        })
        .min_by_key(|a| match side {
            Side::Left => current.left - a.right,
            Side::Right => a.left - current.right,
        })
}

/// The window's normal (restored) rect in screen coordinates, maximized, minimized or not
/// (a minimized window's own rect is the -32000 parking spot).
pub(crate) fn normal_rect(hwnd: HWND) -> RECT {
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut placement).is_ok() {
                // Workspace coordinates: relative to the primary monitor's work area.
                let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
                let offset = work_area(primary).unwrap_or_default();
                let r = placement.rcNormalPosition;
                return RECT {
                    left: r.left + offset.left,
                    top: r.top + offset.top,
                    right: r.right + offset.left,
                    bottom: r.bottom + offset.top,
                };
            }
        }
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        rect
    }
}

pub(crate) fn place(hwnd: HWND, rect: RECT) {
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = SetWindowPos(
            hwnd,
            None,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

fn monitor_work(hwnd: HWND) -> Option<RECT> {
    work_area(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

/// Win+←/→: snap to the half; again the same way goes on to the facing half of the next
/// monitor, or back to the window's own size when there is none (as Windows does).
fn snap(hwnd: HWND, side: Side) {
    if style(hwnd) & WS_THICKFRAME.0 == 0 {
        return;
    }
    let Some(work) = monitor_work(hwnd) else {
        return;
    };
    let key = hwnd.0 as isize;
    let prior = snapped().lock().ok().and_then(|map| map.get(&key).copied());
    let margins = frame_margins(hwnd);
    let (target, side_now, restore) = match prior {
        Some(s) if s.side == Some(side) => {
            match neighbour(&all_work_areas(), work, side) {
                Some(next) => {
                    let facing = if side == Side::Left { Side::Right } else { Side::Left };
                    (half_rect(next, facing, margins), Some(facing), s.restore)
                }
                None => (s.restore, None, s.restore),
            }
        }
        // Placed in a drag zone: the half, keeping the size it had before the zone.
        Some(s) if s.side.is_none() => (half_rect(work, side, margins), Some(side), s.restore),
        // Snapped the other way: back to the window's own size, like Windows.
        Some(s) => (s.restore, None, s.restore),
        None => (half_rect(work, side, margins), Some(side), normal_rect(hwnd)),
    };
    place(hwnd, target);
    // A half of this monitor (not a move on to the next one, not back to its own size):
    // snap assist offers the other half.
    let first_half = side_now == Some(side) && !matches!(prior, Some(s) if s.side == Some(side));
    if first_half {
        let other = if side == Side::Left { Side::Right } else { Side::Left };
        crate::snap_assist::offer(hwnd, vec![half_rect(work, other, (0, 0, 0, 0))]);
    }
    if let Ok(mut map) = snapped().lock() {
        match side_now {
            Some(side) => {
                map.insert(key, Snapped { side: Some(side), restore });
            }
            None => {
                map.remove(&key);
            }
        }
        map.retain(|h, _| unsafe { IsWindow(Some(HWND(*h as *mut _))).as_bool() });
    }
    logutil::info(&format!("window_snap: {side:?} hwnd={key:#x} → {side_now:?}"));
}

/// A drag dropped the window into a snap zone: Win+↓ / a drag away gives `restore` back.
pub(crate) fn remember_zone(hwnd: HWND, restore: RECT) {
    if let Ok(mut map) = snapped().lock() {
        let restore = map.get(&(hwnd.0 as isize)).map_or(restore, |s| s.restore);
        map.insert(hwnd.0 as isize, Snapped { side: None, restore });
    }
}

/// The size a snapped window had before; `None` when LiteShell did not snap it.
pub(crate) fn take_snapped(hwnd: HWND) -> Option<RECT> {
    snapped().lock().ok()?.remove(&(hwnd.0 as isize)).map(|s| s.restore)
}

fn maximize(hwnd: HWND) {
    if style(hwnd) & (WS_MAXIMIZEBOX.0 | WS_THICKFRAME.0) == 0 {
        return;
    }
    if let Ok(mut map) = snapped().lock() {
        map.remove(&(hwnd.0 as isize));
    }
    unsafe {
        let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
    }
}

/// Win+↓: a maximized window is restored, a snapped one gets its own size back, any other
/// is minimized.
fn restore_or_minimize(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let prior = snapped().lock().ok().and_then(|mut map| map.remove(&key));
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        } else if let Some(s) = prior {
            place(hwnd, s.restore);
        } else if style(hwnd) & WS_MINIMIZEBOX.0 != 0 {
            let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
        }
    }
}

/// Win+Shift+←/→: the same place on the next monitor that way, maximized stays maximized.
fn move_to_monitor(hwnd: HWND, side: Side) {
    let Some(work) = monitor_work(hwnd) else {
        return;
    };
    let Some(next) = neighbour(&all_work_areas(), work, side) else {
        return;
    };
    let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
    let rect = normal_rect(hwnd);
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    let (nw, nh) = (next.right - next.left, next.bottom - next.top);
    let x = next.left + (rect.left - work.left).clamp(0, (nw - w).max(0));
    let y = next.top + (rect.top - work.top).clamp(0, (nh - h).max(0));
    if let Ok(mut map) = snapped().lock() {
        map.remove(&(hwnd.0 as isize));
    }
    place(
        hwnd,
        RECT {
            left: x,
            top: y,
            right: x + w.min(nw),
            bottom: y + h.min(nh),
        },
    );
    if zoomed {
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
        }
    }
}

fn app_windows() -> Vec<HWND> {
    unsafe extern "system" fn push(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        if is_app_window(hwnd) && !unsafe { IsIconic(hwnd) }.as_bool() {
            list.push(hwnd);
        }
        windows::core::BOOL(1)
    }
    let mut list: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(push), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// An elevated process's window (Task Manager, an admin console): UIPI keeps LiteShell from
/// minimizing it, so Win+D / Win+M neither try nor count it as still open.
pub(crate) fn elevated(hwnd: HWND) -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut token = HANDLE::default();
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok()
            && GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elevation as *mut TOKEN_ELEVATION as *mut _),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            )
            .is_ok();
        if !token.is_invalid() {
            let _ = CloseHandle(token);
        }
        let _ = CloseHandle(process);
        ok && elevation.TokenIsElevated != 0
    }
}

fn minimize_all(keep: Option<HWND>) {
    let windows: Vec<HWND> = app_windows()
        .into_iter()
        .filter(|h| Some(*h) != keep && style(*h) & WS_MINIMIZEBOX.0 != 0 && !elevated(*h))
        .collect();
    for hwnd in &windows {
        unsafe {
            let _ = ShowWindowAsync(*hwnd, SW_MINIMIZE);
        }
    }
    logutil::info(&format!("window_snap: minimized {} window(s)", windows.len()));
    if let Ok(mut record) = minimized().lock() {
        *record = (
            windows.iter().map(|h| h.0 as isize).collect(),
            keep.map(|h| h.0 as isize),
        );
    }
}

/// Win+Home: minimize the others; pressed again on the same window, bring them back.
fn minimize_others() {
    let fg = unsafe { GetForegroundWindow() };
    if !is_app_window(fg) {
        return;
    }
    let again = minimized()
        .lock()
        .is_ok_and(|record| record.1 == Some(fg.0 as isize) && !record.0.is_empty());
    if again {
        restore_minimized();
    } else {
        minimize_all(Some(fg));
    }
}

/// Win+D: minimize every open window; with none left open (the desktop is showing), bring
/// back the ones Win+D / Win+M minimized — Explorer's show-desktop toggle.
fn show_desktop() {
    let open = app_windows()
        .into_iter()
        .any(|h| style(h) & WS_MINIMIZEBOX.0 != 0 && !elevated(h));
    if open {
        minimize_all(None);
    } else {
        restore_minimized();
    }
}

fn restore_minimized() {
    let list = minimized()
        .lock()
        .map(|mut record| std::mem::take(&mut *record).0)
        .unwrap_or_default();
    for raw in list.iter().rev() {
        let hwnd = HWND(*raw as *mut _);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() && IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            }
        }
    }
    logutil::info(&format!("window_snap: restored {} window(s)", list.len()));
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

    #[test]
    fn halves_cover_the_work_area_plus_the_invisible_borders() {
        let work = rect(0, 48, 2560, 1600);
        let left = half_rect(work, Side::Left, (7, 0, 7, 7));
        assert_eq!((left.left, left.top, left.right, left.bottom), (-7, 48, 1287, 1607));
        let right = half_rect(work, Side::Right, (0, 0, 0, 0));
        assert_eq!((right.left, right.right), (1280, 2560));
    }

    #[test]
    fn neighbour_is_the_nearest_monitor_that_way() {
        let main = rect(0, 0, 2560, 1600);
        let left = rect(-1920, 200, 0, 1280);
        let far_left = rect(-3840, 200, -1920, 1280);
        let above = rect(0, -1080, 1920, 0);
        let areas = [main, left, far_left, above];
        assert_eq!(neighbour(&areas, main, Side::Left).map(|r| r.left), Some(-1920));
        assert!(neighbour(&areas, main, Side::Right).is_none());
        assert_eq!(neighbour(&areas, left, Side::Right).map(|r| r.left), Some(0));
    }
}
