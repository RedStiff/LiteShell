//! Taskbar attention (flash) badges via shell hooks — partial #18 without ITaskbarList3 overlays.
//! Also wakes flyout dismiss when a foreign window is activated.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    RegisterShellHookWindow, RegisterWindowMessageW, HSHELL_HIGHBIT, HSHELL_REDRAW,
    HSHELL_WINDOWACTIVATED, HSHELL_WINDOWCREATED, HSHELL_WINDOWDESTROYED,
};

/// `HSHELL_FLASH` = `HSHELL_REDRAW | HSHELL_HIGHBIT` (not always named in windows-rs).
const HSHELL_FLASH: u32 = HSHELL_REDRAW | HSHELL_HIGHBIT;
/// Rude / force foreground activation also clears flash.
const HSHELL_RUDEAPPACTIVATED: u32 = HSHELL_WINDOWACTIVATED | HSHELL_HIGHBIT;

static FLASHED: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
static SHELLHOOK_MSG: AtomicU32 = AtomicU32::new(0);
static REDRAW: OnceLock<Arc<dyn Fn() + Send + Sync>> = OnceLock::new();
/// When a non-LiteShell HWND is activated — dismiss Start / TaskMenu / … flyouts.
static FOREIGN_ACTIVATE: OnceLock<Arc<dyn Fn(isize) + Send + Sync>> = OnceLock::new();

fn flashed() -> &'static Mutex<HashSet<isize>> {
    FLASHED.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn set_redraw(wake: Arc<dyn Fn() + Send + Sync>) {
    let _ = REDRAW.set(wake);
}

pub fn set_foreign_activate(wake: Arc<dyn Fn(isize) + Send + Sync>) {
    let _ = FOREIGN_ACTIVATE.set(wake);
}

pub fn register_shell_hook(hwnd: HWND) {
    unsafe {
        let msg = RegisterWindowMessageW(w!("SHELLHOOK"));
        if msg != 0 {
            SHELLHOOK_MSG.store(msg, Ordering::Relaxed);
        }
        if RegisterShellHookWindow(hwnd).as_bool() {
            crate::logutil::info(&format!(
                "attention shell hook hwnd={:?} msg={msg}",
                hwnd.0
            ));
        } else {
            crate::logutil::error("RegisterShellHookWindow failed");
        }
    }
}

pub fn shellhook_msg() -> u32 {
    SHELLHOOK_MSG.load(Ordering::Relaxed)
}

pub fn on_shell_hook(wparam: WPARAM, lparam: LPARAM) {
    let kind = wparam.0 as u32;
    let hwnd = lparam.0 as isize;
    if hwnd == 0 {
        return;
    }
    let mut dirty = false;
    if kind == HSHELL_FLASH {
        if let Ok(mut set) = flashed().lock() {
            dirty = set.insert(hwnd);
        }
    } else if kind == HSHELL_WINDOWACTIVATED || kind == HSHELL_RUDEAPPACTIVATED {
        if let Ok(mut set) = flashed().lock() {
            dirty = set.remove(&hwnd);
        }
        if let Some(wake) = FOREIGN_ACTIVATE.get() {
            wake(hwnd);
        }
        // Apps may reset their border on activation — re-apply (N7).
        crate::window_accent::on_window(hwnd);
    } else if kind == HSHELL_WINDOWCREATED {
        crate::window_accent::on_window(hwnd);
    } else if kind == HSHELL_WINDOWDESTROYED {
        crate::window_accent::forget(hwnd);
    }
    if dirty {
        if let Some(wake) = REDRAW.get() {
            wake();
        }
    }
}

pub fn clear(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    if let Ok(mut set) = flashed().lock() {
        set.remove(&hwnd);
    }
}

pub fn any(hwnds: &[isize]) -> bool {
    let Ok(set) = flashed().lock() else {
        return false;
    };
    hwnds.iter().any(|hwnd| set.contains(hwnd))
}
