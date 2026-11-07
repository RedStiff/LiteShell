//! Taskbar attention (flash) badges via shell hooks — partial #18 without ITaskbarList3 overlays.
//! Also wakes flyout dismiss when a foreign window is activated.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, IsWindowVisible, RegisterShellHookWindow, GA_ROOT, RegisterWindowMessageW, HSHELL_HIGHBIT,
    HSHELL_REDRAW, HSHELL_WINDOWACTIVATED, HSHELL_WINDOWCREATED, HSHELL_WINDOWDESTROYED,
};

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_OBJECT_SHOW: u32 = 0x8002;
const EVENT_OBJECT_HIDE: u32 = 0x8003;
const EVENT_OBJECT_CLOAKED: u32 = 0x8017;
const EVENT_OBJECT_UNCLOAKED: u32 = 0x8018;
const OBJID_WINDOW: i32 = 0;
const WINEVENT_OUTOFCONTEXT: u32 = 0;
const WINEVENT_SKIPOWNPROCESS: u32 = 2;

type WinEventProc = unsafe extern "system" fn(isize, u32, HWND, i32, i32, u32, u32);

// SetWinEventHook lives behind the `Win32_UI_Accessibility` feature — declared here instead.
#[link(name = "user32")]
unsafe extern "system" {
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        module: *mut core::ffi::c_void,
        callback: Option<WinEventProc>,
        process: u32,
        thread: u32,
        flags: u32,
    ) -> isize;
}

/// `HSHELL_FLASH` = `HSHELL_REDRAW | HSHELL_HIGHBIT` (not always named in windows-rs).
const HSHELL_FLASH: u32 = HSHELL_REDRAW | HSHELL_HIGHBIT;
/// Rude / force foreground activation also clears flash.
const HSHELL_RUDEAPPACTIVATED: u32 = HSHELL_WINDOWACTIVATED | HSHELL_HIGHBIT;

static FLASHED: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
static SHELLHOOK_MSG: AtomicU32 = AtomicU32::new(0);
static FOREGROUND_HOOK: AtomicIsize = AtomicIsize::new(0);
static SHOW_HOOK: AtomicIsize = AtomicIsize::new(0);
/// Hide / cloak / uncloak of top-level windows: the bar's task list (`bar_events`).
static TASK_STATE_HOOKS: [AtomicIsize; 2] = [AtomicIsize::new(0), AtomicIsize::new(0)];
/// First delivery of each source is logged — proof the hook is live.
static SHELLHOOK_SEEN: AtomicBool = AtomicBool::new(false);
static FOREGROUND_SEEN: AtomicBool = AtomicBool::new(false);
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
    install_foreground_hook();
}

/// Shell hook messages only cover «taskbar» windows and can be missed altogether; the
/// foreground WinEvent reports every activation. Out-of-context: the callback runs on
/// this (UI) thread from its message loop.
fn install_foreground_hook() {
    if FOREGROUND_HOOK.load(Ordering::SeqCst) != 0 {
        return;
    }
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            std::ptr::null_mut(),
            Some(foreground_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    FOREGROUND_HOOK.store(hook, Ordering::SeqCst);
    // N7: `HSHELL_WINDOWCREATED` can come before the window is visible (then it is no
    // «app window» yet) and a window opened in the background is never activated.
    let show = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            std::ptr::null_mut(),
            Some(show_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    SHOW_HOOK.store(show, Ordering::SeqCst);
    // A window hidden, or a packaged app's window cloaked / uncloaked (it never shows or
    // hides): the task list changes without a shell hook message.
    for (slot, (min, max)) in TASK_STATE_HOOKS
        .iter()
        .zip([(EVENT_OBJECT_HIDE, EVENT_OBJECT_HIDE), (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED)])
    {
        let hook = unsafe {
            SetWinEventHook(min, max, std::ptr::null_mut(), Some(task_state_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        };
        slot.store(hook, Ordering::SeqCst);
    }
    crate::logutil::info(&format!(
        "attention foreground hook installed={} show hook installed={}",
        hook != 0,
        show != 0
    ));
}

/// A top-level window the bar could list as a task: not a tool window, unowned or forced
/// onto the taskbar. Tooltips and menus (top-level too) show and hide all the time.
fn task_like(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GetWindowLongW, GWL_EXSTYLE, GW_OWNER, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW};
    unsafe {
        if GetAncestor(hwnd, GA_ROOT) != hwnd {
            return false;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        ex & WS_EX_APPWINDOW.0 != 0 || GetWindow(hwnd, GW_OWNER).map_or(true, |o| o.0.is_null())
    }
}

unsafe extern "system" fn task_state_event(
    _hook: isize,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    crate::bar_events::bump(crate::bar_events::Stat::WinEvent);
    if id_object == OBJID_WINDOW && id_child == 0 && !hwnd.0.is_null() && task_like(hwnd) {
        crate::bar_events::mark(crate::bar_events::TASKS);
    }
}

unsafe extern "system" fn show_event(
    _hook: isize,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    crate::bar_events::bump(crate::bar_events::Stat::WinEvent);
    // Fires for every control, caret and cursor — only whole top-level windows matter.
    if id_object != OBJID_WINDOW || id_child != 0 || hwnd.0.is_null() {
        return;
    }
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return;
    }
    crate::window_accent::on_window(hwnd.0 as isize);
    crate::classic_chrome::on_window(hwnd.0 as isize);
    if task_like(hwnd) {
        crate::bar_events::mark(crate::bar_events::TASKS);
    }
    let mut class = [0u16; 64];
    let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, &mut class) };
    if n > 0 {
        let class = String::from_utf16_lossy(&class[..n as usize]);
        crate::explorer_takeover::on_window_shown(hwnd, &class);
        // A UWP core window (Search, Start, Widgets hosts show one): check the hosts.
        if class == "Windows.UI.Core.CoreWindow" {
            crate::bar_events::mark(crate::bar_events::HOSTS);
        }
    }
}

unsafe extern "system" fn foreground_event(
    _hook: isize,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // A hidden helper window taking the foreground is not the user leaving a flyout.
    if hwnd.0.is_null() || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return;
    }
    let raw = hwnd.0 as isize;
    if !FOREGROUND_SEEN.swap(true, Ordering::Relaxed) {
        crate::logutil::info(&format!("attention: first foreground event hwnd={raw:#x}"));
    }
    on_foreign_activated(raw);
}

/// A window of another process became active: flyouts go, its border takes the accent.
fn on_foreign_activated(hwnd: isize) {
    if let Some(wake) = FOREIGN_ACTIVATE.get() {
        wake(hwnd);
    }
    // Apps may reset their border on activation — re-apply (N7).
    crate::window_accent::on_window(hwnd);
    crate::classic_chrome::on_window(hwnd);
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
    if !SHELLHOOK_SEEN.swap(true, Ordering::Relaxed) {
        crate::logutil::info(&format!(
            "attention: first shell hook message kind={kind} hwnd={hwnd:#x}"
        ));
    }
    crate::bar_events::bump(crate::bar_events::Stat::ShellHook);
    crate::bar_events::mark(crate::bar_events::shell_hook_bits(kind));
    let mut dirty = false;
    if kind == HSHELL_FLASH {
        if let Ok(mut set) = flashed().lock() {
            dirty = set.insert(hwnd);
        }
    } else if kind == HSHELL_WINDOWACTIVATED || kind == HSHELL_RUDEAPPACTIVATED {
        if let Ok(mut set) = flashed().lock() {
            dirty = set.remove(&hwnd);
        }
        on_foreign_activated(hwnd);
    } else if kind == HSHELL_WINDOWCREATED {
        crate::window_accent::on_window(hwnd);
        crate::classic_chrome::on_window(hwnd);
    } else if kind == HSHELL_WINDOWDESTROYED {
        crate::window_accent::forget(hwnd);
        crate::classic_chrome::forget(hwnd);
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
