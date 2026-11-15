//! The shell side of `SHAppBarMessage` (sole-shell: Explorer's taskbar used to answer).
//!
//! Programs ask the taskbar where it is (`ABM_GETTASKBARPOS` — toasts and popups of
//! browsers / messengers keep clear of it), whether it hides (`ABM_GETSTATE`,
//! `ABM_GETAUTOHIDEBAR(EX)` — full-screen windows leave it a pixel) and where their own
//! appbar may go (`ABM_QUERYPOS` / `ABM_SETPOS`). The request reaches our `Shell_TrayWnd`
//! as `WM_COPYDATA` with `dwData = 0`; results go back through the shared memory block
//! the caller made (`SHLockShared` on its handle), as ReactOS' and Explorer's taskbar do.

use std::collections::HashMap;
use std::sync::Mutex;

use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::UI::Shell::{
    SHLockShared, SHUnlockShared, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_ACTIVATE,
    ABM_GETAUTOHIDEBAR, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE, ABM_GETTASKBARPOS, ABM_NEW,
    ABM_QUERYPOS, ABM_REMOVE, ABM_SETAUTOHIDEBAR, ABM_SETAUTOHIDEBAREX, ABM_SETPOS,
    ABM_SETSTATE, ABM_WINDOWPOSCHANGED, ABS_ALWAYSONTOP, ABS_AUTOHIDE,
};

use crate::logutil;
use crate::settings::BarEdge;
use crate::work_area::{bar_placement, BarPlacement};

/// `APPBARDATA` as it travels between 32- and 64-bit processes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct AppBarData3264 {
    cb_size: u32,
    hwnd32: u32,
    callback: u32,
    edge: u32,
    rc: RECT,
    lparam64: i64,
}

/// The `WM_COPYDATA` payload of `SHAppBarMessage` (64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct AppBarCommand {
    abd: AppBarData3264,
    message: u32,
    _pad1: u32,
    /// Shared memory with an `AppBarData3264` for the answer (`SHAllocShared` by the caller).
    output: u64,
    process_id: u32,
    _pad3: u32,
}

/// Registered appbars of other programs: hwnd → (edge, rect).
static APPBARS: Mutex<Option<HashMap<u32, (u32, RECT)>>> = Mutex::new(None);

fn abe(edge: BarEdge) -> u32 {
    match edge {
        BarEdge::Bottom => ABE_BOTTOM,
        BarEdge::Top => ABE_TOP,
        BarEdge::Left => ABE_LEFT,
        BarEdge::Right => ABE_RIGHT,
    }
}

fn intersects(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

/// Where an appbar wanting `rc` on `edge` may go: clear of the LiteShell bar. On the bar's
/// own edge it stacks inward of it, keeping its thickness; on another edge it is cut short
/// so the two do not cross.
fn query_pos(rc: RECT, edge: u32, bar: &BarPlacement) -> RECT {
    let b = bar.rect;
    if !intersects(&rc, &b) {
        return rc;
    }
    let mut out = rc;
    let bar_edge = abe(bar.edge);
    if edge == bar_edge {
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        match edge {
            ABE_TOP => {
                out.top = b.bottom;
                out.bottom = b.bottom + h;
            }
            ABE_BOTTOM => {
                out.bottom = b.top;
                out.top = b.top - h;
            }
            ABE_LEFT => {
                out.left = b.right;
                out.right = b.right + w;
            }
            _ => {
                out.right = b.left;
                out.left = b.left - w;
            }
        }
    } else {
        match bar_edge {
            ABE_TOP => out.top = out.top.max(b.bottom),
            ABE_BOTTOM => out.bottom = out.bottom.min(b.top),
            ABE_LEFT => out.left = out.left.max(b.right),
            _ => out.right = out.right.min(b.left),
        }
    }
    out
}

/// The caller's shared block — `ABM_QUERYPOS` / `ABM_SETPOS` pass the proposed rect there,
/// not in the command itself.
fn read_shared(cmd: &AppBarCommand) -> Option<AppBarData3264> {
    if cmd.output == 0 {
        return None;
    }
    unsafe {
        let ptr = SHLockShared(HANDLE(cmd.output as *mut _), cmd.process_id) as *const AppBarData3264;
        if ptr.is_null() {
            return None;
        }
        let abd = ptr.read_unaligned();
        let _ = SHUnlockShared(ptr as *const _);
        Some(abd)
    }
}

/// Write the answer into the caller's shared block.
fn write_back(cmd: &AppBarCommand, abd: AppBarData3264) -> bool {
    if cmd.output == 0 {
        return false;
    }
    unsafe {
        let ptr = SHLockShared(HANDLE(cmd.output as *mut _), cmd.process_id) as *mut AppBarData3264;
        if ptr.is_null() {
            return false;
        }
        ptr.write_unaligned(abd);
        let _ = SHUnlockShared(ptr as *const _);
    }
    true
}

/// Diagnostics: who talks to the taskbar, with its window as it is right now (the caller
/// waits in `SendMessage`, so a short-lived window still exists here).
fn log_sender(cmd: &AppBarCommand) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetWindowLongW, GetWindowRect, IsWindowVisible, GWL_EXSTYLE, GWL_STYLE,
    };
    let hwnd = HWND(cmd.abd.hwnd32 as usize as *mut core::ffi::c_void);
    let mut class = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    let mut wr = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut wr) };
    let exe = crate::icons::exe_path_for_window(hwnd);
    logutil::info(&format!(
        "appbar_host: ABM_NEW msg={} hwnd={:#x} exe={} class={} vis={} style={:#x} ex={:#x} win=({},{},{},{}) edge={} rc=({},{},{},{})",
        cmd.message,
        cmd.abd.hwnd32,
        exe.rsplit('\\').next().unwrap_or(&exe),
        String::from_utf16_lossy(&class[..n]),
        unsafe { IsWindowVisible(hwnd).as_bool() },
        unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32,
        unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32,
        wr.left, wr.top, wr.right, wr.bottom,
        cmd.abd.edge,
        cmd.abd.rc.left, cmd.abd.rc.top, cmd.abd.rc.right, cmd.abd.rc.bottom,
    ));
}

/// `WM_COPYDATA` `dwData = 0` on our `Shell_TrayWnd`; the result is the message's LRESULT.
pub fn handle(data: *const u8, len: usize) -> isize {
    if data.is_null() || len < std::mem::size_of::<AppBarCommand>() {
        return 0;
    }
    let cmd = unsafe { (data as *const AppBarCommand).read_unaligned() };
    let bar = bar_placement();
    let hwnd = cmd.abd.hwnd32;
    let own = bar.is_some_and(|b| b.hwnd as u32 == hwnd);
    if !own && cmd.message == ABM_NEW {
        // `bar-trace`: the bar's messages right after (WSLg's msrdc registers on every
        // restart, and the bar blinked with it).
        crate::ui::ring_dump("foreign ABM_NEW");
        crate::ui::trace_for(600);
    }
    let result: isize = match cmd.message {
        ABM_NEW => {
            if !own {
                let mut guard = APPBARS.lock().unwrap_or_else(|e| e.into_inner());
                let map = guard.get_or_insert_with(HashMap::new);
                if map.contains_key(&hwnd) {
                    return 0;
                }
                map.insert(hwnd, (cmd.abd.edge, cmd.abd.rc));
                log_sender(&cmd);
            }
            1
        }
        ABM_REMOVE => {
            if let Ok(mut guard) = APPBARS.lock() {
                if let Some(map) = guard.as_mut() {
                    map.remove(&hwnd);
                }
            }
            1
        }
        ABM_QUERYPOS | ABM_SETPOS => {
            let mut abd = read_shared(&cmd).unwrap_or(cmd.abd);
            if let (Some(bar), false) = (bar, own) {
                abd.rc = query_pos(abd.rc, abd.edge, &bar);
            }
            if cmd.message == ABM_SETPOS && !own {
                if let Ok(mut guard) = APPBARS.lock() {
                    guard
                        .get_or_insert_with(HashMap::new)
                        .insert(hwnd, (abd.edge, abd.rc));
                }
            }
            write_back(&cmd, abd) as isize
        }
        ABM_GETSTATE => {
            let hides = bar.is_some_and(|b| b.auto_hide);
            (ABS_ALWAYSONTOP | if hides { ABS_AUTOHIDE } else { 0 }) as isize
        }
        ABM_GETTASKBARPOS => match bar {
            Some(bar) => {
                let abd = AppBarData3264 {
                    cb_size: cmd.abd.cb_size,
                    hwnd32: bar.hwnd as u32,
                    callback: 0,
                    edge: abe(bar.edge),
                    rc: bar.rect,
                    lparam64: 0,
                };
                write_back(&cmd, abd) as isize
            }
            None => 0,
        },
        // The auto-hide bar of an edge: ours when it hides there.
        ABM_GETAUTOHIDEBAR | ABM_GETAUTOHIDEBAREX => match bar {
            Some(bar) if bar.auto_hide && abe(bar.edge) == cmd.abd.edge => bar.hwnd,
            _ => 0,
        },
        // Only the LiteShell bar hides on an edge; other programs' requests are refused.
        ABM_SETAUTOHIDEBAR | ABM_SETAUTOHIDEBAREX => own as isize,
        ABM_ACTIVATE | ABM_WINDOWPOSCHANGED | ABM_SETSTATE => 1,
        _ => 0,
    };
    result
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

    fn top_bar() -> BarPlacement {
        BarPlacement {
            hwnd: 0x1234,
            rect: rect(0, 0, 2560, 72),
            edge: BarEdge::Top,
            auto_hide: false,
        }
    }

    #[test]
    fn command_is_the_64_bytes_shappbarmessage_sends() {
        assert_eq!(std::mem::size_of::<AppBarData3264>(), 40);
        assert_eq!(std::mem::size_of::<AppBarCommand>(), 64);
    }

    #[test]
    fn same_edge_appbar_stacks_below_the_bar() {
        let out = query_pos(rect(0, 0, 2560, 40), ABE_TOP, &top_bar());
        assert_eq!((out.top, out.bottom), (72, 112));
    }

    #[test]
    fn side_appbar_starts_under_the_bar() {
        let out = query_pos(rect(0, 0, 200, 1600), ABE_LEFT, &top_bar());
        assert_eq!((out.left, out.top, out.right, out.bottom), (0, 72, 200, 1600));
    }

    #[test]
    fn appbar_on_another_monitor_is_untouched() {
        let rc = rect(-1920, 0, -1880, 1080);
        let out = query_pos(rc, ABE_LEFT, &top_bar());
        assert_eq!((out.left, out.right), (rc.left, rc.right));
    }
}
