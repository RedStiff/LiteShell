//! Four Linux-like virtual desks owned by LiteShell (not Windows Task View COM).
//!
//! - HWND → desk map; switching hides other desks' windows and shows the current.
//! - Per-desk pin lists and desktop icon layouts (wired by ui/desktop callers).
//! - Taskbar / Alt+Tab consumers filter to `current()`.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindow, IsWindowVisible, ShowWindow, SW_HIDE, SW_SHOWNA,
};

use crate::logutil;
use crate::pins::Pin;

pub const DESK_COUNT: usize = 4;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DeskFile {
    /// 0..DESK_COUNT-1
    current: usize,
    /// Pins for each desk (length DESK_COUNT after normalize).
    pins: Vec<Vec<Pin>>,
    /// Windows a desk switch keeps hidden: shown again at the next start (the HWND → desk
    /// map lives in memory only — after a restart on another desk they were lost hidden).
    #[serde(default)]
    hidden: Vec<isize>,
}

#[derive(Default)]
struct State {
    current: usize,
    /// Top-level HWND (isize) → desk index.
    hwnd_desk: HashMap<isize, usize>,
    /// Windows we hid while on another desk (to restore with SW_SHOWNA).
    hidden: HashMap<isize, bool>,
    pins: [Vec<Pin>; DESK_COUNT],
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn state_path() -> PathBuf {
    logutil::app_dir().join("desks.json")
}

fn normalize_pins(mut pins: Vec<Vec<Pin>>) -> [Vec<Pin>; DESK_COUNT] {
    pins.resize(DESK_COUNT, Vec::new());
    let mut out: [Vec<Pin>; DESK_COUNT] = Default::default();
    for (i, list) in pins.into_iter().take(DESK_COUNT).enumerate() {
        out[i] = list;
    }
    out
}

/// Load desks.json; migrate global `pinned.json` into desk 0 when desks pins are empty.
pub fn load() {
    let path = state_path();
    let mut file = if path.is_file() {
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<DeskFile>(&raw).ok())
            .unwrap_or_default()
    } else {
        DeskFile::default()
    };
    if file.pins.iter().all(|p| p.is_empty()) {
        let legacy = crate::pins::load_user_pins();
        if !legacy.is_empty() {
            file.pins = vec![legacy];
            logutil::info("desks: migrated pinned.json → desk 0");
        }
    }
    // Whatever a switch hid before the restart comes back; the desks start over on the first.
    let mut shown = 0;
    for hwnd in &file.hidden {
        let h = HWND(*hwnd as *mut core::ffi::c_void);
        unsafe {
            if IsWindow(Some(h)).as_bool() && !IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNA);
                shown += 1;
            }
        }
    }
    let current = if file.hidden.is_empty() { file.current.min(DESK_COUNT - 1) } else { 0 };
    if !file.hidden.is_empty() {
        logutil::info(&format!("desks: start — {shown} window(s) hidden by a desk switch shown again, desk 0"));
    }
    let pins = normalize_pins(file.pins);
    if let Ok(mut guard) = state().lock() {
        guard.current = current;
        guard.pins = pins;
    }
    save();
}

pub fn save() {
    let Ok(guard) = state().lock() else {
        return;
    };
    let file = DeskFile {
        current: guard.current,
        pins: guard.pins.iter().cloned().collect(),
        hidden: guard.hidden.keys().copied().collect(),
    };
    drop(guard);
    let path = state_path();
    if let Ok(raw) = serde_json::to_string_pretty(&file) {
        let _ = fs::write(path, raw);
    }
}

pub fn current() -> usize {
    state()
        .lock()
        .map(|g| g.current.min(DESK_COUNT - 1))
        .unwrap_or(0)
}

pub fn pins_for_current() -> Vec<Pin> {
    let i = current();
    state()
        .lock()
        .map(|g| g.pins[i].clone())
        .unwrap_or_default()
}

pub fn set_pins_for_current(pins: Vec<Pin>) {
    let i = current();
    if let Ok(mut guard) = state().lock() {
        guard.pins[i] = pins;
    }
    save();
}

pub fn with_current_pins_mut(f: impl FnOnce(&mut Vec<Pin>)) {
    let i = current();
    if let Ok(mut guard) = state().lock() {
        f(&mut guard.pins[i]);
    }
    save();
}

/// Assign a newly seen window to the current desk (idempotent if already mapped).
pub fn note_window(hwnd: isize) {
    // Never tag LiteShell's own bar / desktop / popouts — `switch_to` would SW_HIDE them.
    if hwnd == 0 || crate::taskbar::is_liteshell_window(hwnd) {
        return;
    }
    let desk = current();
    if let Ok(mut guard) = state().lock() {
        guard.hwnd_desk.entry(hwnd).or_insert(desk);
    }
}

pub fn desk_of(hwnd: isize) -> Option<usize> {
    state()
        .lock()
        .ok()
        .and_then(|g| g.hwnd_desk.get(&hwnd).copied())
}

pub fn move_window_to(hwnd: isize, desk: usize) {
    if hwnd == 0 || desk >= DESK_COUNT {
        return;
    }
    if let Ok(mut guard) = state().lock() {
        guard.hwnd_desk.insert(hwnd, desk);
        let on_current = desk == guard.current;
        apply_visibility(hwnd, on_current, &mut guard.hidden);
    }
    save();
}

fn apply_visibility(hwnd: isize, show: bool, hidden: &mut HashMap<isize, bool>) {
    let h = HWND(hwnd as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            hidden.remove(&hwnd);
            return;
        }
        // Hard guard (P1): a LiteShell surface tagged by mistake is never desk-hidden.
        if !show && crate::taskbar::is_liteshell_window(hwnd) {
            hidden.remove(&hwnd);
            return;
        }
        if show {
            // Only what this desk switch hid comes back. A window its own program keeps
            // hidden (a topmost popup, a tray flyout) was tagged too while it showed for a
            // moment — showing every hidden one put such a popup over everything, for good.
            if hidden.remove(&hwnd).is_some() && !IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNA);
            }
        } else if IsWindowVisible(h).as_bool() {
            let _ = ShowWindow(h, SW_HIDE);
            hidden.insert(hwnd, true);
        }
    }
}

/// Switch current desk; hide foreign windows, show this desk's.
pub fn switch_to(desk: usize) {
    if desk >= DESK_COUNT {
        return;
    }
    let Ok(mut guard) = state().lock() else {
        return;
    };
    if guard.current == desk {
        return;
    }
    guard.current = desk;
    let map = guard.hwnd_desk.clone();
    for (hwnd, d) in map {
        if crate::taskbar::is_liteshell_window(hwnd) {
            logutil::info(&format!("desks: dropped LiteShell hwnd={hwnd} from desk map"));
            guard.hwnd_desk.remove(&hwnd);
            guard.hidden.remove(&hwnd);
            continue;
        }
        let show = d == desk;
        apply_visibility(hwnd, show, &mut guard.hidden);
    }
    drop(guard);
    save();
    logutil::info(&format!("desks: switch → {desk}"));
}

pub fn switch_delta(delta: i32) {
    let cur = current() as i32;
    let next = (cur + delta).rem_euclid(DESK_COUNT as i32) as usize;
    switch_to(next);
}

/// True if this HWND belongs on the bar / Alt+Tab for the current desk.
pub fn visible_on_current(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    match desk_of(hwnd) {
        Some(d) => d == current(),
        // Untagged: treat as current (will be noted on next activation).
        None => true,
    }
}

/// True while `switch_to` keeps this window SW_HIDE'd because it lives on another desk.
pub fn is_desk_hidden(hwnd: isize) -> bool {
    state()
        .lock()
        .map(|g| g.hidden.contains_key(&hwnd))
        .unwrap_or(false)
}

/// Show every window a desk switch hid, back on the first desk (the shell is leaving).
pub fn show_all_hidden() {
    let Ok(mut guard) = state().lock() else { return };
    let hidden: Vec<isize> = guard.hidden.drain().map(|(h, _)| h).collect();
    for hwnd in &hidden {
        let h = HWND(*hwnd as *mut core::ffi::c_void);
        unsafe {
            if IsWindow(Some(h)).as_bool() && !IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNA);
            }
        }
    }
    guard.current = 0;
    drop(guard);
    save();
    if !hidden.is_empty() {
        logutil::info(&format!("desks: {} window(s) of other desks shown", hidden.len()));
    }
}
pub fn forget(hwnd: isize) {
    if let Ok(mut guard) = state().lock() {
        guard.hwnd_desk.remove(&hwnd);
        guard.hidden.remove(&hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desk_count_is_four() {
        assert_eq!(DESK_COUNT, 4);
    }

    #[test]
    fn normalize_pads_to_four() {
        let n = normalize_pins(vec![vec![Pin {
            path: "a".into(),
            title: "A".into(),
        }]]);
        assert_eq!(n[0].len(), 1);
        assert!(n[1].is_empty());
        assert!(n[3].is_empty());
    }

    #[test]
    fn switch_delta_wraps() {
        if let Ok(mut g) = state().lock() {
            g.current = 0;
        }
        switch_delta(-1);
        assert_eq!(current(), DESK_COUNT - 1);
        switch_to(0);
    }
}
