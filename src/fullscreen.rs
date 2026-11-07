//! A full-screen foreground window (a game, Remote Desktop, a video): the bar on its monitor
//! steps under it, as Explorer's taskbar does, and comes back on top when it leaves.
//!
//! Event-driven, no polling: the foreground WinEvent, and the location changes of the
//! foreground window's own thread (F11 goes full screen without a foreground change) —
//! that hook moves with the foreground, so the cursor and other windows never wake it.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_SYSTEM_FOREGROUND, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONULL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed,
    SetWindowPos, GWL_STYLE, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, WS_CAPTION,
};

/// Classes that cover a monitor without being a full-screen app.
const NOT_APPS: [&str; 5] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Windows.UI.Core.CoreWindow"];

/// UI wake-up: run [`crate::ui`]'s bar check. Sent once per batch of events (`PENDING`).
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static PENDING: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Location hook on the foreground window's thread, and that thread.
    static LOCATION: Cell<(isize, u32)> = const { Cell::new((0, 0)) };
}

/// Hook the foreground changes (UI thread: out-of-context callbacks run in its loop).
pub fn install(wake: impl Fn() + Send + Sync + 'static) {
    if WAKE.set(Box::new(wake)).is_err() {
        return;
    }
    let hook = unsafe {
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT)
    };
    crate::logutil::info(&format!("fullscreen: foreground hook installed={}", !hook.0.is_null()));
    follow(unsafe { GetForegroundWindow() });
    changed();
}

/// Ask for a bar check (the bar was just made topmost again: a display change).
pub fn changed() {
    if !PENDING.swap(true, Ordering::SeqCst) {
        if let Some(wake) = WAKE.get() {
            wake();
        }
    }
}

/// The UI took the pending check.
pub fn take_pending() -> bool {
    PENDING.swap(false, Ordering::SeqCst)
}

/// Watch the location changes of `fg`'s thread only.
fn follow(fg: HWND) {
    let mut pid = 0u32;
    let thread = if fg.0.is_null() { 0 } else { unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) } };
    let (old, old_thread) = LOCATION.get();
    if thread == old_thread && old != 0 {
        return;
    }
    unsafe {
        if old != 0 {
            let _ = UnhookWinEvent(HWINEVENTHOOK(old as *mut core::ffi::c_void));
        }
        let hook = if thread == 0 {
            HWINEVENTHOOK::default()
        } else {
            SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_event), pid, thread, WINEVENT_OUTOFCONTEXT)
        };
        LOCATION.set((hook.0 as isize, thread));
    }
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        follow(hwnd);
        changed();
    } else if object == OBJID_WINDOW.0 && child == 0 && hwnd == unsafe { GetForegroundWindow() } {
        changed();
    }
}

/// `win` covers the whole of `monitor`.
fn covers(win: RECT, monitor: RECT) -> bool {
    win.left <= monitor.left && win.top <= monitor.top && win.right >= monitor.right && win.bottom >= monitor.bottom
}

/// The monitor `fg` fills, when it is a full-screen app window (not LiteShell's own — `ours`).
pub fn covered_monitor(fg: HWND, ours: &[isize]) -> Option<HMONITOR> {
    if fg.0.is_null() || ours.contains(&(fg.0 as isize)) {
        return None;
    }
    unsafe {
        if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(fg, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        if cloaked != 0 {
            return None;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut buf).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..len]);
        if NOT_APPS.contains(&class.as_str()) {
            return None;
        }
        // A maximized window with a title bar is not full screen, even where the bar
        // leaves it the whole monitor.
        let style = GetWindowLongW(fg, GWL_STYLE) as u32;
        if IsZoomed(fg).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return None;
        }
        let monitor = MonitorFromWindow(fg, MONITOR_DEFAULTTONULL);
        if monitor.0.is_null() {
            return None;
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut rect = RECT::default();
        if !GetMonitorInfoW(monitor, &mut info).as_bool() || GetWindowRect(fg, &mut rect).is_err() {
            return None;
        }
        covers(rect, info.rcMonitor).then_some(monitor)
    }
}

/// The monitor `hwnd` is on.
pub fn monitor_of(hwnd: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }
}

/// The bar `bar` under the full-screen `fg` (`Some`), or back on top (`None`).
pub fn place_bar(bar: HWND, under: Option<HWND>) {
    unsafe {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        match under {
            Some(fg) => {
                // Out of the topmost band first; then right below the app (a topmost game
                // is above it already).
                let _ = SetWindowPos(bar, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                let _ = SetWindowPos(bar, Some(fg), 0, 0, 0, 0, flags);
            }
            None => {
                let _ = SetWindowPos(bar, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_window_over_the_whole_monitor_is_full_screen() {
        let monitor = RECT { left: 0, top: 0, right: 2560, bottom: 1600 };
        assert!(covers(monitor, monitor));
        // Borderless with the frame hanging off the edges (a maximized-like game window).
        assert!(covers(RECT { left: -8, top: -8, right: 2568, bottom: 1608 }, monitor));
        // Maximized: the work area leaves the bar's strip.
        assert!(!covers(RECT { left: 0, top: 72, right: 2560, bottom: 1600 }, monitor));
        assert!(!covers(RECT { left: 0, top: 0, right: 1280, bottom: 1600 }, monitor));
    }
}
