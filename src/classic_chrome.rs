//! Classic CPL / MMC title bars: `DWMWA_CAPTION_COLOR` (+ text / immersive dark)
//! matching the LiteShell panel theme. Client area of the dialog is left alone.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

use crate::chrome;
use crate::logutil;
use crate::settings::Settings;

/// How long after `open_classic` a matching HWND may still be claimed.
const LAUNCH_ARM: Duration = Duration::from_secs(12);
const DIALOG_CLASS: &str = "#32770";
const EXPLORER_CLASSES: [&str; 2] = ["CabinetWClass", "ExploreWClass"];
const SKIP_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];
/// Processes that host classic Control Panel / MMC UIs.
const CLASSIC_EXES: [&str; 7] = [
    "rundll32.exe",
    "mmc.exe",
    "colorcpl.exe",
    "netplwiz.exe",
    "msinfo32.exe",
    "eventvwr.exe",
    "control.exe",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Colors {
    caption: u32,
    text: u32,
    dark: bool,
}

struct Tint {
    colors: Colors,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Config {
    enabled: bool,
    colors: Colors,
}

#[derive(Default)]
struct State {
    tinted: HashMap<isize, Tint>,
    refused: HashSet<isize>,
    /// Any classic launch (dialogs + MMC).
    arm_until: Option<Instant>,
    /// Thin Explorer CP folder page — only Cabinet/Explore during this window.
    thin_until: Option<Instant>,
}

static CONFIG: Mutex<Config> = Mutex::new(Config {
    enabled: true,
    colors: Colors {
        caption: 0,
        text: 0,
        dark: true,
    },
});
static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let Ok(mut guard) = STATE.lock() else {
        return None;
    };
    Some(f(guard.get_or_insert_with(State::default)))
}

fn colorref_rgb(r: u8, g: u8, b: u8) -> u32 {
    // Pure 0x000000 is ignored by DWM on some builds (falls back to the system blue
    // caption). Nudge the darkest channel so a black panel still paints a real title bar.
    let (r, g, b) = if r | g | b == 0 {
        (1, 1, 1)
    } else {
        (r, g, b)
    };
    (b as u32) << 16 | (g as u32) << 8 | r as u32
}

fn colors_from_chrome() -> Colors {
    // Match LiteShell free-window title strips (`chrome::caption`), derived from the panel.
    let caption = chrome::caption();
    let text = chrome::text();
    Colors {
        caption: colorref_rgb(caption.r(), caption.g(), caption.b()),
        text: colorref_rgb(text.r(), text.g(), text.b()),
        dark: chrome::is_dark(),
    }
}

fn config_of(settings: &Settings) -> Config {
    Config {
        enabled: settings.classic_frame_chrome,
        colors: colors_from_chrome(),
    }
}

fn config() -> Config {
    CONFIG
        .lock()
        .map(|guard| *guard)
        .unwrap_or(Config {
            enabled: false,
            colors: Colors {
                caption: 0,
                text: 0,
                dark: true,
            },
        })
}

fn process_basename(hwnd: HWND) -> String {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => handle,
            Err(_) => return String::new(),
        };
        let mut buf = [0u16; MAX_PATH as usize];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        if ok.is_err() {
            return String::new();
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(size as usize);
        let path = String::from_utf16_lossy(&buf[..end]);
        Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or(path)
    }
}

fn class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..len.min(buf.len())])
    }
}

fn armed(until: Option<Instant>) -> bool {
    until.is_some_and(|at| Instant::now() < at)
}

/// Whether this top-level HWND is a classic CPL / MMC / thin CP target.
fn is_classic_target(hwnd: HWND, thin_armed: bool, launch_armed: bool) -> bool {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let tool = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        if tool {
            return false;
        }
    }
    let class = class_name(hwnd);
    if SKIP_CLASSES.iter().any(|name| *name == class) {
        return false;
    }
    let exe = process_basename(hwnd);
    let exe_l = exe.to_ascii_lowercase();
    let classic_host = CLASSIC_EXES.iter().any(|name| *name == exe_l);
    // Never tint every `#32770` on the desktop — that re-DWM'd random dialogs each sweep.
    if class == DIALOG_CLASS && (classic_host || launch_armed) {
        return true;
    }
    if classic_host {
        return true;
    }
    if thin_armed && EXPLORER_CLASSES.iter().any(|name| *name == class) {
        return true;
    }
    // MMC frame windows are not `#32770`; claim them while the classic launch arm is hot.
    if launch_armed && (class.starts_with("MMC") || class.contains("PropSheet")) {
        return true;
    }
    false
}

fn set_attr(hwnd: HWND, attr: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE, value: u32) -> u32 {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr,
            &value as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .map_or_else(|err| err.code().0 as u32, |()| 0)
    }
}

fn set_immersive_dark(hwnd: HWND, dark: bool) -> u32 {
    let value: i32 = if dark { 1 } else { 0 };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        )
        .map_or_else(|err| err.code().0 as u32, |()| 0)
    }
}

fn apply_colors(hwnd: HWND, colors: Colors) -> u32 {
    // Immersive dark first — otherwise Win11 keeps a light system caption over our colour.
    let mut hr = set_immersive_dark(hwnd, colors.dark);
    if hr != 0 {
        return hr;
    }
    hr = set_attr(hwnd, DWMWA_CAPTION_COLOR, colors.caption);
    if hr != 0 {
        return hr;
    }
    set_attr(hwnd, DWMWA_TEXT_COLOR, colors.text)
}

fn reset_colors(hwnd: HWND) {
    let _ = set_attr(hwnd, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT);
    let _ = set_attr(hwnd, DWMWA_TEXT_COLOR, DWMWA_COLOR_DEFAULT);
    let _ = set_immersive_dark(hwnd, false);
}

fn apply_to(hwnd: HWND, config: Config, force_target: bool) {
    let key = hwnd.0 as isize;
    let Some((already, thin_armed, launch_armed, skip_same)) = with_state(|state| {
        let already = state.tinted.contains_key(&key);
        let thin_armed = armed(state.thin_until);
        let launch_armed = armed(state.arm_until);
        // Same colours → never re-DWM (settle retries use `note_launch` / arm sweep only).
        let skip_same = state
            .tinted
            .get(&key)
            .is_some_and(|tint| tint.colors == config.colors);
        (already, thin_armed, launch_armed, skip_same)
    }) else {
        return;
    };
    let target = force_target || already || is_classic_target(hwnd, thin_armed, launch_armed);
    if !config.enabled {
        if already {
            reset_colors(hwnd);
            let _ = with_state(|state| {
                state.tinted.remove(&key);
                state.refused.remove(&key);
            });
        }
        return;
    }
    if !target || skip_same {
        return;
    }
    let hr = apply_colors(hwnd, config.colors);
    let _ = with_state(|state| {
        if hr != 0 {
            if state.refused.insert(key) {
                logutil::info(&format!(
                    "classic_chrome: refused hwnd={key:#x} class={} hr={hr:#010x}",
                    class_name(hwnd)
                ));
            }
            return;
        }
        state.refused.remove(&key);
        if !already {
            logutil::info(&format!(
                "classic_chrome: tint hwnd={key:#x} class={} caption={:#08x}",
                class_name(hwnd),
                config.colors.caption
            ));
        }
        match state.tinted.get_mut(&key) {
            Some(tint) => tint.colors = config.colors,
            None => {
                state.tinted.insert(key, Tint { colors: config.colors });
            }
        }
    });
}

unsafe extern "system" fn sweep_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let config = unsafe { *(lparam.0 as *const Config) };
    apply_to(hwnd, config, false);
    BOOL(1)
}

fn sweep(config: Config) {
    unsafe {
        let _ = EnumWindows(
            Some(sweep_proc),
            LPARAM(&config as *const Config as isize),
        );
    }
}

/// Settings / theme change: keep or clear classic captions.
pub fn configure(settings: &Settings) {
    let next = config_of(settings);
    let changed = CONFIG
        .lock()
        .map(|mut guard| std::mem::replace(&mut *guard, next) != next)
        .unwrap_or(false);
    if !next.enabled {
        reset_all_tinted();
        if changed {
            logutil::info("classic_chrome: off");
        }
        return;
    }
    // Re-colour windows we already claimed; also pick up any still settling after a launch.
    let keys: Vec<isize> = with_state(|state| state.tinted.keys().copied().collect())
        .unwrap_or_default();
    for raw in keys {
        let hwnd = HWND(raw as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            apply_to(hwnd, next, true);
        } else {
            forget(raw);
        }
    }
    let still_armed = with_state(|state| armed(state.arm_until) || armed(state.thin_until))
        .unwrap_or(false);
    if still_armed {
        sweep(next);
    }
    if changed {
        logutil::info(&format!(
            "classic_chrome: on caption={:#08x} text={:#08x} dark={}",
            next.colors.caption, next.colors.text, next.colors.dark
        ));
    }
}

/// `open_classic` just ran — arm SHOW/activate matching for a few seconds.
pub fn note_launch(thin_explorer: bool) {
    if !config().enabled {
        return;
    }
    let until = Instant::now() + LAUNCH_ARM;
    let _ = with_state(|state| {
        state.arm_until = Some(until);
        if thin_explorer {
            state.thin_until = Some(until);
        }
    });
    // Dialogs often appear a beat after ShellExecute returns.
    sweep(config());
}

/// Window created / shown / activated (same hooks as `window_accent`).
pub fn on_window(hwnd: isize) {
    if hwnd == 0 || !config().enabled {
        return;
    }
    apply_to(HWND(hwnd as *mut c_void), config(), false);
}

pub fn refresh() {
    let config = config();
    if !config.enabled {
        return;
    }
    let (keys, arm) = with_state(|state| {
        (
            state.tinted.keys().copied().collect::<Vec<_>>(),
            armed(state.arm_until) || armed(state.thin_until),
        )
    })
    .unwrap_or_default();
    // Re-apply only windows we already claimed (settle). Full EnumWindows only while a
    // classic launch arm is hot — otherwise every dialog on the desktop flickered.
    for raw in keys {
        let hwnd = HWND(raw as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            apply_to(hwnd, config, true);
        } else {
            forget(raw);
        }
    }
    if arm {
        sweep(config);
    }
}

pub fn forget(hwnd: isize) {
    let _ = with_state(|state| {
        state.tinted.remove(&hwnd);
        state.refused.remove(&hwnd);
    });
}

fn reset_all_tinted() {
    let tinted = with_state(|state| {
        state.arm_until = None;
        state.thin_until = None;
        state.refused.clear();
        std::mem::take(&mut state.tinted)
    })
    .unwrap_or_default();
    for raw in tinted.into_keys() {
        let hwnd = HWND(raw as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            reset_colors(hwnd);
        }
    }
}

/// Exit / Explorer restore.
pub fn reset_all() {
    if let Ok(mut guard) = CONFIG.lock() {
        guard.enabled = false;
    }
    reset_all_tinted();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_is_bgr() {
        assert_eq!(colorref_rgb(0x8a, 0xb4, 0xf8), 0x00F8_B48A);
        assert_eq!(colorref_rgb(0x20, 0x21, 0x24), 0x0024_2120);
        // Black panel must not stay 0 — DWM would keep the system caption.
        assert_eq!(colorref_rgb(0, 0, 0), 0x0001_0101);
    }

    #[test]
    fn classic_exes_listed() {
        assert!(CLASSIC_EXES.contains(&"rundll32.exe"));
        assert!(CLASSIC_EXES.contains(&"mmc.exe"));
        assert!(CLASSIC_EXES.contains(&"colorcpl.exe"));
    }

    #[test]
    fn config_follows_setting() {
        let mut settings = Settings::default();
        assert!(settings.classic_frame_chrome);
        assert!(config_of(&settings).enabled);
        settings.classic_frame_chrome = false;
        assert!(!config_of(&settings).enabled);
    }
}
