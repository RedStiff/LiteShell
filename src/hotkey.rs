use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, VIRTUAL_KEY, VK_F24,
    VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU, VK_RMENU, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetMessageW, PeekMessageW, PostMessageW, RegisterClassW, SetWindowsHookExW, TranslateMessage,
    ASFW_ANY, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG,
    PM_NOREMOVE, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER, WNDCLASSW,
};

use crate::win_key_state::{HostCmd, ShotKind, TaskMods, TaskNav, WinKeyMachine, WindowKey};

/// Marks SendInput events so the hook never treats them as physical Win.
const INJECT_MAGIC: usize = 0x4C495445;
/// Unassigned VK used by AutoHotkey A_MenuMaskKey (never VK_LWIN).
const VK_START_CANCEL: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);
/// Fallback scan if MapVirtualKeyW(0xE8) returns 0 — zero scan is ignored by win32k.
const SCAN_MENU_MASK: u16 = 0xFF;
const SCAN_LCONTROL: u16 = 0x1D;

const WM_DUMMY: u32 = WM_USER + 1;
const WM_CHORD: u32 = WM_USER + 2;
const WM_CHORD_WIN_UP: u32 = WM_USER + 3;
const WM_ALLOW_FG: u32 = WM_USER + 4;
const WM_LOG: u32 = WM_USER + 5;
const WM_ALT_MASK: u32 = WM_USER + 6;
/// Re-install the keyboard hook (`request_rehook`).
const WM_REHOOK: u32 = WM_USER + 7;
/// Host timer: re-install the hook now and then, so it stays first in the chain.
const REHOOK_TIMER: usize = 1;
/// Alt+Tab opened by the hot key (the hook not called): watch for the Alt release.
const ALT_TAB_TIMER: usize = 2;
const ALT_TAB_POLL_MS: u32 = 25;
/// Hot key ids of Alt+Tab, Alt+Shift+Tab and of Esc while that switcher is open — after
/// the ids of `FALLBACK_HOTKEYS`.
const HOTKEY_ALT_TAB: i32 = 100;
const HOTKEY_ALT_SHIFT_TAB: i32 = 101;
const HOTKEY_ALT_TAB_ESC: i32 = 102;
const REHOOK_MS: u32 = 2_000;
/// Re-install the hook this often while nothing is held (stays first in the chain).
const REHOOK_IDLE_MS: u32 = 30_000;
/// Keys this recent may still be on their way to the hook: no periodic re-hook then.
const REHOOK_QUIET_MS: u32 = 1_000;
/// A chord state with no key event for this long cannot be a real held key: the hook was
/// dropped, or its key-ups were lost — start over.
const STALE_CHORD_MS: u32 = 4_000;
static LAST_KEY_AT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static LAST_REHOOK_AT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

const LOG_WIN_DOWN_SWALLOW: usize = 1;
const LOG_WIN_UP_SOLO: usize = 2;
const LOG_WIN_UP_CHORD: usize = 3;
const LOG_CHORD_KEY: usize = 4;
const LOG_DUMMY: usize = 5;
const LOG_CHORD_INJECT: usize = 6;
/// A key with the probe mark: `vk | flags << 16`.
const LOG_PROBE_KEY: usize = 7;

static TOGGLE: AtomicBool = AtomicBool::new(false);
/// Where the hook callback is (0 = not in it) and since when (`GetTickCount`) — the UI
/// watchdog (`hook_stuck`) reports a callback that never returns.
static HOOK_STAGE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static HOOK_STAGE_AT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Last time the hook thread pumped a message.
static HOOK_PUMP_AT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
static WAKE_UI: OnceLock<Arc<dyn Fn(HotkeyWake) + Send + Sync>> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyWake {
    ToggleMenu,
    OpenSearch,
    OpenRun,
    OpenExplorer,
    ToggleQuickSettings,
    ToggleCalendar,
    ActivateTask { index: u8, mods: TaskMods },
    TaskNavigate(TaskNav),
    DeskDelta { delta: i32 },
    /// `focus`: the switcher takes the foreground (opened by the hot key — the window in
    /// front hides the keyboard state from LiteShell until it is no longer in front).
    AltTabStep { backward: bool, focus: bool },
    AltTabCommit,
    AltTabCancel,
    OpenDesksOverview,
    Screenshot(ShotKind),
    Window(WindowKey),
}

thread_local! {
    static MACHINE: RefCell<WinKeyMachine> = RefCell::new(WinKeyMachine::new());
    /// The installed `WH_KEYBOARD_LL` hook (the hook thread's).
    static HOOK: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// Left Win alone toggles LiteShell. Hook callback never calls SendInput.
/// `wake` is an EventLoopProxy send (winit UserEvent) — not PostMessage to a hidden GPU window.
pub fn start(wake: Arc<dyn Fn(HotkeyWake) + Send + Sync>) {
    if WAKE_UI.set(wake).is_err() {
        crate::logutil::error("hotkey wake callback already set");
    }
    if let Err(err) = thread::Builder::new()
        .name("liteshell-hotkey".into())
        .spawn(hook_thread)
    {
        crate::logutil::error(&format!("hotkey thread spawn failed: {err}"));
    }
}

fn hook_thread() {
    unsafe {
        let mut probe = MSG::default();
        let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);

        let host = match create_message_host() {
            Some(hwnd) => hwnd,
            None => {
                crate::logutil::error("hook host window failed");
                return;
            }
        };
        HOST_HWND.store(host.0 as isize, Ordering::SeqCst);

        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0) {
            Ok(hook) => HOOK.with(|h| h.set(hook.0 as isize)),
            Err(_) => {
                crate::logutil::error("SetWindowsHookEx WH_KEYBOARD_LL failed");
                return;
            }
        };
        let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(host), REHOOK_TIMER, REHOOK_MS, None);
        register_fallback_hotkeys(host);
        crate::logutil::info("WH_KEYBOARD_LL installed; host message loop running");

        let mut msg = MSG::default();
        loop {
            let status = GetMessageW(&mut msg, None, 0, 0);
            if status.0 == 0 {
                crate::logutil::error("hook GetMessage WM_QUIT ignored; loop continues");
                continue;
            }
            if status.0 == -1 {
                crate::logutil::error(&format!(
                    "hook GetMessage failed err={:?}",
                    GetLastError()
                ));
                continue;
            }
            HOOK_PUMP_AT.store(tick(), Ordering::Relaxed);
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Win chords that also work while the hook is not called. Windows does not call a
/// medium-integrity `WH_KEYBOARD_LL` hook while an elevated window (Task Manager, an admin
/// console) is in front — UIPI — so every key goes past LiteShell. A registered hot key is
/// still delivered then (Explorer's own Win+D / Win+E work the same way). When the hook does
/// run it swallows the chord first, so these never fire twice. `(shift, vk, command)`.
const FALLBACK_HOTKEYS: &[(bool, u32, fn() -> HostCmd)] = &[
    (false, 0x44, || HostCmd::Window(WindowKey::ShowDesktop)),
    (false, 0x45, || HostCmd::OpenExplorer),
    (false, 0x52, || HostCmd::OpenRun),
    (false, 0x53, || HostCmd::OpenSearch),
    (false, 0x41, || HostCmd::ToggleQuickSettings),
    (false, 0x4D, || HostCmd::Window(WindowKey::MinimizeAll)),
    (true, 0x4D, || HostCmd::Window(WindowKey::RestoreMinimized)),
    (false, 0x09, || HostCmd::OpenDesksOverview),
    (false, 0x49, || HostCmd::Window(WindowKey::OpenSettings)),
    (false, 0x50, || HostCmd::Window(WindowKey::Project)),
    (false, 0x56, || HostCmd::Window(WindowKey::ClipboardHistory)),
];

fn register_fallback_hotkeys(host: HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    };
    let mut taken = Vec::new();
    for (i, &(shift, vk, _)) in FALLBACK_HOTKEYS.iter().enumerate() {
        let mods = if shift { MOD_WIN | MOD_SHIFT | MOD_NOREPEAT } else { MOD_WIN | MOD_NOREPEAT };
        if unsafe { RegisterHotKey(Some(host), i as i32 + 1, mods, vk) }.is_err() {
            taken.push(format!("{vk:#x}{}", if shift { "+shift" } else { "" }));
        }
    }
    // Alt+Tab too: with an elevated / UIAccess window in front (Task Manager, Steps
    // Recorder) the hook never sees it and nothing switched. Held Tab repeats.
    use windows::Win32::UI::Input::KeyboardAndMouse::MOD_ALT;
    for (id, mods) in [(HOTKEY_ALT_TAB, MOD_ALT), (HOTKEY_ALT_SHIFT_TAB, MOD_ALT | MOD_SHIFT)] {
        if unsafe { RegisterHotKey(Some(host), id, mods, u32::from(VK_TAB.0)) }.is_err() {
            taken.push(format!("alt{}+tab", if id == HOTKEY_ALT_SHIFT_TAB { "+shift" } else { "" }));
        }
    }
    crate::logutil::info(&format!(
        "hotkey: {} fallback hot key(s) registered (Win chords, Alt+Tab); taken by another program: [{}]",
        FALLBACK_HOTKEYS.len() + 2 - taken.len(),
        taken.join(", ")
    ));
}

/// Alt+Tab from the hot key: step the switcher; the first step starts watching Alt (its
/// release commits) and takes Esc (cancels) until then.
fn alt_tab_hotkey(host: HWND, backward: bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, HOT_KEY_MODIFIERS};
    if !ALT_TAB_BY_HOTKEY.swap(true, Ordering::SeqCst) {
        unsafe {
            let _ = RegisterHotKey(Some(host), HOTKEY_ALT_TAB_ESC, HOT_KEY_MODIFIERS(0), 0x1B);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(Some(host), ALT_TAB_TIMER, ALT_TAB_POLL_MS, None);
        }
        crate::logutil::info_async("hotkey fallback Alt+Tab (hook not called: elevated window in front?)".into());
    }
    grant_foreground();
    wake_ui(HotkeyWake::AltTabStep { backward, focus: true });
}

/// End of a hot-key Alt+Tab: commit (Alt released) or cancel (Esc).
fn alt_tab_hotkey_end(host: HWND, cmd: HostCmd) {
    use windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
    if !ALT_TAB_BY_HOTKEY.swap(false, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(host), ALT_TAB_TIMER);
        let _ = UnregisterHotKey(Some(host), HOTKEY_ALT_TAB_ESC);
    }
    apply_host_cmd(&cmd);
}

static ALT_TAB_BY_HOTKEY: AtomicBool = AtomicBool::new(false);

fn create_message_host() -> Option<HWND> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let instance = HINSTANCE(module.0);
        let class_name = w!("LiteShellHookHost");
        let class = WNDCLASSW {
            lpfnWndProc: Some(host_wndproc),
            hInstance: instance,
            lpszClassName: class_name,
            ..std::mem::zeroed()
        };
        let atom = RegisterClassW(&class);
        if atom == 0 {
            crate::logutil::error("RegisterClassW LiteShellHookHost failed");
            return None;
        }
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("LiteShellHookHost"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
        .ok()
    }
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY
                if matches!(wparam.0 as i32, HOTKEY_ALT_TAB | HOTKEY_ALT_SHIFT_TAB) =>
            {
                alt_tab_hotkey(hwnd, wparam.0 as i32 == HOTKEY_ALT_SHIFT_TAB);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY if wparam.0 as i32 == HOTKEY_ALT_TAB_ESC => {
                alt_tab_hotkey_end(hwnd, HostCmd::AltTabCancel);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == ALT_TAB_TIMER => {
                if !os_alt_down() {
                    alt_tab_hotkey_end(hwnd, HostCmd::AltTabCommit);
                }
            }
            windows::Win32::UI::WindowsAndMessaging::WM_HOTKEY => {
                if let Some(&(_, vk, cmd)) = FALLBACK_HOTKEYS.get(wparam.0.wrapping_sub(1)) {
                    crate::logutil::info_async(format!(
                        "hotkey fallback vk={vk:#x} -> {:?} (hook not called: elevated window in front?)",
                        cmd()
                    ));
                    apply_host_cmd(&cmd());
                }
            }
            WM_DUMMY => {
                inject_start_cancel_mask();
                crate::logutil::info_async("inject dummy vkE8+F24+CtrlUp (no VK_LWIN)".into());
            }
            WM_CHORD => {
                let vk = VIRTUAL_KEY(wparam.0 as u16);
                inject_vk(VK_LWIN, false);
                inject_vk(vk, false);
                MACHINE.with(|m| m.borrow_mut().mark_chord_replayed());
                crate::logutil::info_async(format!("inject chord LWin+ vk={}", vk.0));
            }
            WM_CHORD_WIN_UP => {
                inject_vk(VK_LWIN, true);
                crate::logutil::info_async("inject chord LWin up".into());
            }
            WM_ALLOW_FG => {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            WM_ALT_MASK => inject_alt_menu_mask(),
            WM_REHOOK => rehook("asked"),
            windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == REHOOK_TIMER => {
                rehook_tick()
            }
            WM_LOG => write_hook_log(wparam.0, lparam.0 as u32),
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        LRESULT(0)
    }
}

/// Ask the hook thread to re-install the keyboard hook (another program's hook got ahead of
/// it — ShellHost's opening the stock Quick Settings on Win+A).
pub fn request_rehook() {
    post_host(WM_REHOOK, 1, 0);
}

/// Re-install `WH_KEYBOARD_LL` so it is first in the chain again: Windows calls the hook
/// installed last first, and a program that hooks after LiteShell (ShellHost) sees Win
/// chords before LiteShell can swallow them — the stock panels open and its slow hook holds
/// the keys back. Safe at any moment: the new hook goes in before the old one goes out,
/// both on this thread, so no callback runs in between and none is lost or doubled.
/// Every `REHOOK_MS`: a chord state stuck with no key events (the hook was dropped and the
/// key-ups went past it) is reset — a replayed Win given back to the system — and the
/// hook re-installed; otherwise the hook is re-installed now and then while idle.
fn rehook_tick() {
    let now = tick();
    let quiet = now.wrapping_sub(LAST_KEY_AT.load(Ordering::Relaxed));
    let (idle, owes) = MACHINE.with(|m| {
        let m = m.borrow();
        (m.idle(), m.owes_win_up())
    });
    if !idle && quiet > STALE_CHORD_MS {
        MACHINE.with(|m| *m.borrow_mut() = WinKeyMachine::new());
        if owes {
            inject_vk(VK_LWIN, true);
        }
        crate::logutil::info_async(format!(
            "hotkey: chord state stuck {quiet} ms without keys — reset (gave back Win: {owes}), hook re-installed"
        ));
        rehook("stale");
        return;
    }
    if idle
        && quiet > REHOOK_QUIET_MS
        && now.wrapping_sub(LAST_REHOOK_AT.load(Ordering::Relaxed)) > REHOOK_IDLE_MS
    {
        rehook("timer");
    }
}
fn rehook(why: &str) {
    unsafe {
        let Ok(new) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), None, 0)
        else {
            crate::logutil::info_async("rehook: SetWindowsHookEx failed — old hook kept".into());
            return;
        };
        let old = HOOK.with(|h| h.replace(new.0 as isize));
        LAST_REHOOK_AT.store(tick(), Ordering::Relaxed);
        if old != 0 {
            let _ = windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(
                windows::Win32::UI::WindowsAndMessaging::HHOOK(old as *mut core::ffi::c_void),
            );
        }
    }
    if why != "timer" {
        crate::logutil::info_async(format!("rehook: keyboard hook re-installed ({why})"));
    }
}

fn write_hook_log(code: usize, detail: u32) {
    let text = match code {
        LOG_WIN_DOWN_SWALLOW => format!("swallow LWin down (repeat={detail})"),
        LOG_WIN_UP_SOLO => "swallow LWin up solo -> toggle".to_string(),
        LOG_WIN_UP_CHORD => "swallow LWin up chord (no menu toggle)".to_string(),
        LOG_CHORD_KEY => format!("chord key vk={detail} swallowed pending inject"),
        LOG_DUMMY => "queued Start-cancel dummy".to_string(),
        LOG_CHORD_INJECT => format!("queued chord vk={detail}"),
        LOG_PROBE_KEY => format!(
            "probe key vk={:#x} flags={:#x} late={}ms",
            detail & 0xff,
            (detail >> 8) & 0xff,
            detail >> 16
        ),
        _ => format!("hook log {code} {detail}"),
    };
    crate::logutil::info_async(text);
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    stage(1);
    LAST_KEY_AT.store(tick(), Ordering::Relaxed);
    let result = unsafe { keyboard_proc_body(code, wparam, lparam) };
    stage(0);
    result
}

fn tick() -> u32 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

fn stage(n: u32) {
    HOOK_STAGE.store(n, Ordering::Relaxed);
    HOOK_STAGE_AT.store(tick(), Ordering::Relaxed);
}

/// The hook callback has been at one stage longer than `ms`, or the hook thread has not
/// pumped a message for that long: `(stage, ms)`. Stage 0 = the pump.
pub fn hook_stuck(ms: u32) -> Option<(u32, u32)> {
    let now = tick();
    let at = HOOK_STAGE.load(Ordering::Relaxed);
    if at != 0 {
        let since = now.wrapping_sub(HOOK_STAGE_AT.load(Ordering::Relaxed));
        return (since > ms).then_some((at, since));
    }
    // The host timer (`REHOOK_MS`) makes the thread pump at least every 2 s: a longer
    // silence is a hook thread stuck outside the callback (stage 99).
    let pumped = HOOK_PUMP_AT.load(Ordering::Relaxed);
    let silent = now.wrapping_sub(pumped);
    (pumped != 0 && silent > ms.max(5000)).then_some((99, silent))
}

unsafe fn keyboard_proc_body(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 && lparam.0 != 0 {
            let info = *(lparam.0 as *const KBDLLHOOKSTRUCT);
            if info.dwExtraInfo == PROBE_MAGIC {
                // How late the hook runs for the key: ms since its event time (capped).
                let late = windows::Win32::System::SystemInformation::GetTickCount()
                    .wrapping_sub(info.time)
                    .min(0xff);
                post_host(
                    WM_LOG,
                    LOG_PROBE_KEY,
                    (info.vkCode & 0xff) | ((info.flags.0 & 0xff) << 8) | (late << 16),
                );
            }
            if is_injected(&info) {
                return CallNextHookEx(None, code, wparam, lparam);
            }
            if handle_physical_key(&info, wparam.0 as u32) {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// `dwExtraInfo` of keys `scripts/ui-probe.ps1 chord` sends: handled as physical keys, so a
/// smoke test reaches the Win chords. Never from a lower-integrity process.
const PROBE_MAGIC: usize = 0x4C53_5052;

fn is_injected(info: &KBDLLHOOKSTRUCT) -> bool {
    if info.dwExtraInfo == PROBE_MAGIC && !info.flags.contains(LLKHF_LOWER_IL_INJECTED) {
        return false;
    }
    info.flags.contains(LLKHF_INJECTED)
        || info.flags.contains(LLKHF_LOWER_IL_INJECTED)
        || info.dwExtraInfo == INJECT_MAGIC
}

fn handle_physical_key(info: &KBDLLHOOKSTRUCT, msg: u32) -> bool {
    let vk = info.vkCode as u16;
    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    let is_alt = vk == VK_MENU.0 || vk == VK_LMENU.0 || vk == VK_RMENU.0;
    stage(2);
    let (lost, outcome) = MACHINE.with(|m| {
        let mut m = m.borrow_mut();
        // Alt is never swallowed, so the OS state is the truth: a key-up the hook missed
        // (secure desktop, lock screen) must not leave every Tab an Alt+Tab.
        let mut lost = if !is_alt && m.alt_held() && !os_alt_down() {
            m.alt_lost()
        } else {
            Vec::new()
        };
        // Shift / Ctrl the same way (`sync_modifiers`), except the key being handled.
        let is_shift = matches!(vk, 0x10 | 0xA0 | 0xA1);
        let is_ctrl = matches!(vk, 0x11 | 0xA2 | 0xA3);
        m.sync_modifiers(
            is_shift || os_key_down(0x10),
            is_ctrl || os_key_down(0x11),
        );
        // A replayed Win the system still holds although LiteShell owes it nothing: its
        // key-up got lost — the OS is left with Win down and every key a Win chord
        // («keyboard stuck»). Release it.
        if !m.win_held() && !m.owes_win_up() && vk != VK_LWIN.0 && os_key_down(VK_LWIN.0) {
            lost.push(HostCmd::ReplayChordWinUp);
        }
        (lost, m.on_key(vk, is_down, is_up, false))
    });
    stage(3);
    for cmd in lost.iter().chain(&outcome.cmds) {
        apply_host_cmd(cmd);
    }
    stage(4);
    if vk == VK_LWIN.0 {
        if is_down {
            post_host(WM_LOG, LOG_WIN_DOWN_SWALLOW, 0);
        } else if is_up {
            let solo = outcome.cmds.iter().any(|c| matches!(c, HostCmd::ToggleMenu));
            post_host(
                WM_LOG,
                if solo {
                    LOG_WIN_UP_SOLO
                } else {
                    LOG_WIN_UP_CHORD
                },
                0,
            );
        }
    }
    outcome.swallow
}

fn apply_host_cmd(cmd: &HostCmd) {
    match cmd {
        HostCmd::DummyCancelStart => {
            post_host(WM_DUMMY, 0, 0);
            post_host(WM_LOG, LOG_DUMMY, 0);
        }
        HostCmd::ReplayChord { vk } => {
            post_host(WM_CHORD, usize::from(*vk), 0);
            post_host(WM_LOG, LOG_CHORD_KEY, u32::from(*vk));
            post_host(WM_LOG, LOG_CHORD_INJECT, u32::from(*vk));
        }
        HostCmd::ReplayChordWinUp => post_host(WM_CHORD_WIN_UP, 0, 0),
        HostCmd::AllowForeground => grant_foreground(),
        HostCmd::ToggleMenu => {
            TOGGLE.store(true, Ordering::SeqCst);
            wake_ui(HotkeyWake::ToggleMenu);
        }
        HostCmd::OpenSearch => {
            // Same FG unlock as solo-Win — otherwise SetForegroundWindow on Start fails
            // and TextEdit never gets a caret / keyboard.
            grant_foreground();
            wake_ui(HotkeyWake::OpenSearch);
        }
        HostCmd::OpenRun => {
            grant_foreground();
            wake_ui(HotkeyWake::OpenRun);
        }
        HostCmd::OpenExplorer => {
            grant_foreground();
            wake_ui(HotkeyWake::OpenExplorer);
        }
        HostCmd::ToggleQuickSettings => {
            grant_foreground();
            wake_ui(HotkeyWake::ToggleQuickSettings);
        }
        HostCmd::ToggleCalendar => {
            grant_foreground();
            wake_ui(HotkeyWake::ToggleCalendar);
        }
        HostCmd::ActivateTask { index, mods } => {
            wake_ui(HotkeyWake::ActivateTask {
                index: *index,
                mods: *mods,
            });
        }
        HostCmd::TaskNavigate(nav) => wake_ui(HotkeyWake::TaskNavigate(*nav)),
        HostCmd::DeskDelta { delta } => wake_ui(HotkeyWake::DeskDelta { delta: *delta }),
        HostCmd::AltTabStep { backward } => {
            grant_foreground();
            wake_ui(HotkeyWake::AltTabStep {
                backward: *backward,
                focus: false,
            });
        }
        HostCmd::AltMenuMask => post_host(WM_ALT_MASK, 0, 0),
        HostCmd::AltTabCommit => wake_ui(HotkeyWake::AltTabCommit),
        HostCmd::AltTabCancel => wake_ui(HotkeyWake::AltTabCancel),
        HostCmd::OpenDesksOverview => {
            grant_foreground();
            wake_ui(HotkeyWake::OpenDesksOverview);
        }
        // Capture runs off the hook thread (UI hides flyouts, a worker does GDI/clipboard).
        HostCmd::Screenshot(kind) => {
            if *kind == ShotKind::Snip {
                grant_foreground();
            }
            wake_ui(HotkeyWake::Screenshot(*kind));
        }
        HostCmd::Window(key) => {
            // These open a window (LiteShell's, or System Properties) that takes the front.
            if matches!(
                key,
                WindowKey::OpenSettings
                    | WindowKey::Project
                    | WindowKey::SystemProperties
                    | WindowKey::ClipboardHistory
            ) {
                grant_foreground();
            }
            wake_ui(HotkeyWake::Window(*key));
        }
    }
}

/// Let LiteShell's coming popout take the foreground — right here, before the UI wakes.
/// Posted to the host window instead, the grant could land after the UI's
/// `SetForegroundWindow`, which then failed; the old way around it joined LiteShell's input
/// queue to the foreground app's (`AttachThreadInput`), and that held the chord's key-ups
/// back for seconds (stock Quick Settings on Win+A, a «stuck» keyboard). No message is
/// sent: safe inside the hook callback.
fn grant_foreground() {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}
fn post_host(msg: u32, wparam: usize, lparam: u32) {
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut std::ffi::c_void)),
            msg,
            WPARAM(wparam),
            LPARAM(lparam as isize),
        );
    }
}

fn wake_ui(event: HotkeyWake) {
    if let Some(wake) = WAKE_UI.get() {
        let back = HOOK_STAGE.load(Ordering::Relaxed);
        if back != 0 {
            stage(5);
        }
        wake(event);
        if back != 0 {
            stage(back);
        }
    }
}

/// Open the LiteShell Run popout (Win+X «Запуск») — same path as Win+R.
pub fn open_run() {
    post_host(WM_ALLOW_FG, 0, 0);
    wake_ui(HotkeyWake::OpenRun);
}

/// Open Windows Task View (same as Win+Tab). Uses injected keys so the hook ignores them.
pub fn open_task_view() {
    let tab_scan = scan_or(VK_TAB, 0x0F);
    let win_scan = scan_or(VK_LWIN, 0x5B);
    let events = [
        key_input(VK_LWIN, win_scan, false),
        key_input(VK_TAB, tab_scan, false),
        key_input(VK_TAB, tab_scan, true),
        key_input(VK_LWIN, win_scan, true),
    ];
    send_inputs(events.to_vec());
    crate::logutil::info("open Task View (inject Win+Tab)");
}

/// Open Windows Notification Center (same as Win+N). No Explorer tray dependency.
pub fn open_notification_center() {
    let n_vk = VIRTUAL_KEY(0x4E);
    let n_scan = scan_or(n_vk, 0x31);
    let win_scan = scan_or(VK_LWIN, 0x5B);
    let events = [
        key_input(VK_LWIN, win_scan, false),
        key_input(n_vk, n_scan, false),
        key_input(n_vk, n_scan, true),
        key_input(VK_LWIN, win_scan, true),
    ];
    send_inputs(events.to_vec());
    crate::logutil::info("open Notification Center (inject Win+N)");
}

/// Inject keys from a thread of their own — never the hook thread. Injected keys pass the
/// low-level hooks too, this one included; `SendInput` on the hook thread waited for the
/// hook it was keeping from running, up to `LowLevelHooksTimeout`, and after a few such
/// timeouts Windows dropped the hook silently: every key then went past LiteShell (stock
/// Quick Settings on Win+A, a Win the system never saw released). One thread keeps the
/// order of the injections.
fn send_inputs(inputs: Vec<INPUT>) {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::Mutex;
    static INJECTOR: OnceLock<Mutex<Sender<Vec<INPUT>>>> = OnceLock::new();
    let injector = INJECTOR.get_or_init(|| {
        let (tx, rx) = channel::<Vec<INPUT>>();
        let _ = thread::Builder::new()
            .name("liteshell-inject".into())
            .spawn(move || {
                for batch in rx {
                    let started = std::time::Instant::now();
                    unsafe {
                        SendInput(&batch, size_of::<INPUT>() as i32);
                    }
                    let took = started.elapsed().as_millis();
                    if took > 30 {
                        crate::logutil::info_async(format!("inject: SendInput took {took} ms"));
                    }
                }
            });
        Mutex::new(tx)
    });
    if let Ok(tx) = injector.lock() {
        let _ = tx.send(inputs);
    }
}
fn inject_start_cancel_mask() {
    let e8_scan = scan_or(VK_START_CANCEL, SCAN_MENU_MASK);
    let f24_scan = scan_or(VK_F24, 0x76);
    let ctrl_scan = scan_or(VK_LCONTROL, SCAN_LCONTROL);
    let events = [
        key_input(VK_START_CANCEL, e8_scan, false),
        key_input(VK_START_CANCEL, e8_scan, true),
        key_input(VK_F24, f24_scan, false),
        key_input(VK_F24, f24_scan, true),
        key_input(VK_LCONTROL, ctrl_scan, true),
    ];
    send_inputs(events.to_vec());
}

/// One tap of the menu-mask key, Alt held: the app no longer takes the coming Alt-up for
/// a lone Alt press (which opens its menu bar). No modifier is touched.
fn inject_alt_menu_mask() {
    let e8_scan = scan_or(VK_START_CANCEL, SCAN_MENU_MASK);
    let events = [
        key_input(VK_START_CANCEL, e8_scan, false),
        key_input(VK_START_CANCEL, e8_scan, true),
    ];
    send_inputs(events.to_vec());
}

fn os_alt_down() -> bool {
    os_key_down(VK_MENU.0)
}

/// The OS key state (for keys LiteShell never swallows, the truth about them).
fn os_key_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

/// Call right before `SetForegroundWindow` on another app's window: the Alt-up that commits
/// Alt+Tab goes to the foreground app, so this process is not the one with the last input.
/// An empty mouse input makes it so again; it moves nothing and presses nothing.
pub fn unlock_foreground() {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        ..Default::default()
    };
    // Synchronous, on the caller's (UI) thread: it has to land before the
    // `SetForegroundWindow` that follows. A mouse input meets no hook of LiteShell's.
    unsafe {
        SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

fn scan_or(vk: VIRTUAL_KEY, fallback: u16) -> u16 {
    let mapped = unsafe { MapVirtualKeyW(u32::from(vk.0), MAPVK_VK_TO_VSC) } as u16;
    if mapped == 0 {
        fallback
    } else {
        mapped
    }
}

fn key_input(vk: VIRTUAL_KEY, scan: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: INJECT_MAGIC,
            },
        },
    }
}

fn inject_vk(vk: VIRTUAL_KEY, key_up: bool) {
    let scan = scan_or(vk, 0);
    let input = key_input(vk, scan, key_up);
    send_inputs(vec![input]);
}
