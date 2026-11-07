//! What changed for the bar since its last frame, from events instead of a polling tick:
//! the shell hook and window events (tasks), the tray host (icons), audio / network / power
//! notifications (status), the wallpaper. Each source sets its bit; the first bit of a batch
//! wakes the UI once (`UserEvent::BarChanged`), which takes them all and repaints.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

/// Windows came, went, were retitled or activated, the keyboard layout changed.
pub const TASKS: u32 = 1;
/// A tray icon was added, changed or removed.
pub const TRAY: u32 = 1 << 1;
/// Network, Bluetooth or power state.
pub const STATUS: u32 = 1 << 2;
/// Volume, mute or the default audio device.
pub const AUDIO: u32 = 1 << 3;
/// The wallpaper (its accent colour).
pub const WALLPAPER: u32 = 1 << 4;
/// A ShellHost / Copilot surface may have come back.
pub const HOSTS: u32 = 1 << 5;
/// A file appeared in LiteShell's app folder: maybe the tray agent's panic.flag.
pub const PANIC: u32 = 1 << 6;

static DIRTY: AtomicU32 = AtomicU32::new(0);
static WAKE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// How the UI is woken (`EventLoopProxy` send); set once at start.
pub fn set_wake(wake: impl Fn() + Send + Sync + 'static) {
    let _ = WAKE.set(Box::new(wake));
}

/// `bits` changed. Any thread; one wake per batch.
pub fn mark(bits: u32) {
    for (bit, n) in MARKED.iter().enumerate() {
        if bits & (1 << bit) != 0 {
            n.fetch_add(1, Ordering::Relaxed);
        }
    }
    if bits != 0 && DIRTY.fetch_or(bits, Ordering::SeqCst) == 0 {
        if let Some(wake) = WAKE.get() {
            wake();
        }
    }
}

/// Everything changed since the last call (the UI's).
pub fn take() -> u32 {
    DIRTY.swap(0, Ordering::SeqCst)
}

/// Milliseconds until the clock face changes: the next minute (`seconds`: the next second),
/// from the local time's seconds and milliseconds; a few ms late, never early.
pub fn ms_to_next_clock_tick(second: u16, millis: u16, seconds: bool) -> u64 {
    const LATE: u64 = 15;
    let into_second = u64::from(millis.min(999));
    if seconds {
        return 1000 - into_second + LATE;
    }
    let into_minute = u64::from(second.min(59)) * 1000 + into_second;
    60_000 - into_minute + LATE
}

/// The local time's (hour, minute, second) — what the clock face shows; `GetLocalTime`.
pub fn local_clock() -> (u16, u16, u16, u16) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// What woke the shell, counted for `wake-stats.flag` (in LiteShell's app folder): logged
/// once a minute by housekeeping while that file exists.
#[derive(Clone, Copy)]
pub enum Stat {
    /// The event loop woke (`about_to_wait`).
    Wake,
    /// Its timer was due (`new_events`).
    Due,
    BarFrame,
    PopoutFrame,
    ShellHook,
    WinEvent,
    RequestRedraw,
    BarChanged,
}

const STAT_NAMES: [&str; 8] = ["wake", "due", "bar_frame", "popout_frame", "shell_hook", "win_event", "request_redraw", "bar_changed"];
static STATS: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];
static MARKED: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

/// Time spent in the parts of a frame (µs), same report.
#[derive(Clone, Copy)]
pub enum Span {
    BarPrep,
    MakeCurrent,
    EguiRun,
    GlPaint,
    Swap,
}

const SPAN_NAMES: [&str; 5] = ["bar_prep_ms", "make_current_ms", "egui_run_ms", "gl_paint_ms", "swap_ms"];
static SPANS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

pub fn add_time(span: Span, since: std::time::Instant) {
    SPANS[span as usize].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
}

pub fn bump(stat: Stat) {
    STATS[stat as usize].fetch_add(1, Ordering::Relaxed);
}

/// The counts since the last report, when `wake-stats.flag` exists (and reset them).
pub fn report() -> Option<String> {
    let mut text = String::new();
    for (name, n) in STAT_NAMES.iter().zip(&STATS) {
        text.push_str(&format!("{name}={} ", n.swap(0, Ordering::Relaxed)));
    }
    for (bit, n) in MARKED.iter().enumerate() {
        let n = n.swap(0, Ordering::Relaxed);
        if n > 0 {
            text.push_str(&format!("bit{bit}={n} "));
        }
    }
    for (name, us) in SPAN_NAMES.iter().zip(&SPANS) {
        text.push_str(&format!("{name}={} ", us.swap(0, Ordering::Relaxed) / 1000));
    }
    crate::logutil::app_dir().join("wake-stats.flag").is_file().then_some(text)
}

/// The bits an `HSHELL_*` shell hook message dirties.
pub fn shell_hook_bits(kind: u32) -> u32 {
    const HSHELL_WINDOWCREATED: u32 = 1;
    const HSHELL_WINDOWDESTROYED: u32 = 2;
    const HSHELL_WINDOWACTIVATED: u32 = 4;
    const HSHELL_REDRAW: u32 = 6;
    const HSHELL_LANGUAGE: u32 = 8;
    const HSHELL_WINDOWREPLACED: u32 = 13;
    const HSHELL_MONITORCHANGED: u32 = 16;
    const HSHELL_HIGHBIT: u32 = 0x8000;
    match kind & !HSHELL_HIGHBIT {
        // A dead window may have left tray icons without NIM_DELETE.
        HSHELL_WINDOWDESTROYED => TASKS | TRAY,
        HSHELL_WINDOWCREATED | HSHELL_WINDOWACTIVATED | HSHELL_REDRAW | HSHELL_LANGUAGE
        | HSHELL_WINDOWREPLACED | HSHELL_MONITORCHANGED => TASKS,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_hook_kinds_map_to_bar_bits() {
        assert_eq!(shell_hook_bits(1), TASKS);
        assert_eq!(shell_hook_bits(2), TASKS | TRAY);
        assert_eq!(shell_hook_bits(6), TASKS);
        // Rude activation (full screen) is activation with the high bit.
        assert_eq!(shell_hook_bits(4 | 0x8000), TASKS);
        // HSHELL_FLASH is handled by `attention` itself; GETMINRECT etc. are nothing.
        assert_eq!(shell_hook_bits(5), 0);
        assert_eq!(shell_hook_bits(0x8006 & !0x8000), TASKS);
    }

    #[test]
    fn clock_wakes_on_the_minute() {
        assert_eq!(ms_to_next_clock_tick(0, 0, false), 60_015);
        assert_eq!(ms_to_next_clock_tick(59, 990, false), 25);
        assert_eq!(ms_to_next_clock_tick(30, 500, false), 29_515);
        assert_eq!(ms_to_next_clock_tick(30, 500, true), 515);
        // A leap second / odd value never makes the wait negative.
        assert_eq!(ms_to_next_clock_tick(60, 999, false), 16);
    }

    #[test]
    fn one_wake_per_batch() {
        // No wake set here: `mark` only accumulates.
        take();
        mark(TASKS);
        mark(TRAY);
        assert_eq!(take(), TASKS | TRAY);
        assert_eq!(take(), 0);
    }
}
