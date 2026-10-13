//! Cairo-style overlay: hide Explorer's taskbar HWND(s) while LiteShell runs.
//! Explorer stays as shell (desktop + tray message pump). Full Winlogon swap is B1+.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClassNameW, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOWNA,
};

use crate::logutil;

static WE_HID_NATIVE: AtomicBool = AtomicBool::new(false);
/// Previous ABM_GETSTATE so we can restore (u32::MAX = not captured yet).
static SAVED_ABS_STATE: AtomicU32 = AtomicU32::new(u32::MAX);

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..len.min(buf.len())])
}

fn is_tray_class(class: &str) -> bool {
    class == "Shell_TrayWnd" || class == "Shell_SecondaryTrayWnd"
}

unsafe extern "system" fn enum_tray_callback(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    let class = class_name(hwnd);
    if is_tray_class(&class) {
        list.push(hwnd);
    }
    TRUE
}

fn list_tray_hwnds() -> Vec<HWND> {
    let mut list = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(enum_tray_callback),
            LPARAM(&mut list as *mut Vec<HWND> as isize),
        );
    }
    if let Ok(primary) = unsafe { FindWindowW(w!("Shell_TrayWnd"), windows::core::PCWSTR::null()) }
    {
        if !list.iter().any(|h: &HWND| h.0 == primary.0) {
            list.insert(0, primary);
        }
    }
    list
}

fn primary_tray() -> Option<HWND> {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), windows::core::PCWSTR::null()) }.ok()
}

/// Win11 often ignores SW_HIDE alone; ABM_SETSTATE ABS_AUTOHIDE is the Cairo-style nudge.
fn nudge_explorer_autohide() {
    let Some(hwnd) = primary_tray() else {
        return;
    };
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    unsafe {
        let state = SHAppBarMessage(ABM_GETSTATE, &mut data) as u32;
        let _ = SAVED_ABS_STATE.compare_exchange(
            u32::MAX,
            state,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        data.lParam = windows::Win32::Foundation::LPARAM((ABS_AUTOHIDE | ABS_ALWAYSONTOP) as isize);
        let _ = SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
}

fn restore_explorer_abs_state() {
    let saved = SAVED_ABS_STATE.swap(u32::MAX, Ordering::SeqCst);
    if saved == u32::MAX {
        return;
    }
    let Some(hwnd) = primary_tray() else {
        return;
    };
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        lParam: windows::Win32::Foundation::LPARAM(saved as isize),
        ..Default::default()
    };
    unsafe {
        let _ = SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
    logutil::info(&format!("explorer_bar: restored ABS state={saved:#x}"));
}

/// True if any Explorer taskbar window is visible (not merely present).
pub fn native_taskbar_visible() -> bool {
    list_tray_hwnds()
        .into_iter()
        .any(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
}

/// Hide Explorer primary + secondary taskbars. Safe to call repeatedly.
pub fn hide_native_taskbars() {
    let first = !WE_HID_NATIVE.load(Ordering::SeqCst);
    let hwnds = list_tray_hwnds();
    let any_visible = hwnds
        .iter()
        .any(|hwnd| unsafe { IsWindowVisible(*hwnd).as_bool() });
    // Already suppressed — do not ABM_SETSTATE again (that flashed the desktop/bar).
    if !first && !any_visible {
        WE_HID_NATIVE.store(true, Ordering::SeqCst);
        return;
    }
    nudge_explorer_autohide();
    if hwnds.is_empty() {
        WE_HID_NATIVE.store(true, Ordering::SeqCst);
        if first {
            crate::tray::on_cairo_overlay(true);
        }
        return;
    }
    let mut hid = 0usize;
    for hwnd in hwnds {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
                hid += 1;
            }
        }
    }
    WE_HID_NATIVE.store(true, Ordering::SeqCst);
    if hid > 0 {
        logutil::info(&format!("explorer_bar: hid {hid} native taskbar HWND(s)"));
    }
    if first || hid > 0 {
        crate::tray::on_cairo_overlay(true);
    }
}

/// Restore Explorer taskbars we may have hidden.
pub fn show_native_taskbars() {
    restore_explorer_abs_state();
    let hwnds = list_tray_hwnds();
    let mut shown = 0usize;
    for hwnd in hwnds {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
                shown += 1;
            }
        }
    }
    let was = WE_HID_NATIVE.swap(false, Ordering::SeqCst);
    if shown > 0 {
        logutil::info(&format!("explorer_bar: restored {shown} native taskbar HWND(s)"));
    }
    if was {
        crate::tray::on_cairo_overlay(false);
    }
}

/// Whether LiteShell is currently suppressing the native bar (Cairo overlay).
pub fn we_are_hiding_native() -> bool {
    WE_HID_NATIVE.load(Ordering::SeqCst)
}

/// Apply setting: hide or show Explorer taskbar.
pub fn sync_with_setting(hide: bool) {
    if hide {
        hide_native_taskbars();
    } else if we_are_hiding_native() {
        show_native_taskbars();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_class_names() {
        assert!(is_tray_class("Shell_TrayWnd"));
        assert!(is_tray_class("Shell_SecondaryTrayWnd"));
        assert!(!is_tray_class("Shell_TrayWndExtra"));
    }
}
