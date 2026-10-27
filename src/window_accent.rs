//! N7 — accent-coloured window borders (`DWMWA_BORDER_COLOR`, Windows 11): LiteShell
//! windows, Explorer folder windows and, opt-in, every top-level app window.
//! Colour and scopes come from `Settings` (`edge_accent_*`, `window_accent_*`).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

use crate::logutil;
use crate::settings::Settings;

/// `DWMWA_COLOR_DEFAULT` — back to the system border colour.
const COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
/// `DWMWA_COLOR_NONE` — no border: a maximised window (it hangs past the screen edges, and
/// its top border lay across the bar).
const COLOR_NONE: u32 = 0xFFFF_FFFE;
/// A new window (Explorer most of all) finishes its own frame setup after it is shown and
/// can drop a border set that early — until it is this old every event re-applies.
const SETTLE: Duration = Duration::from_secs(3);
const DESKTOP_CLASS: &str = "LiteShellDesktop";
const EXPLORER_CLASSES: [&str; 2] = ["CabinetWClass", "ExploreWClass"];
/// Shell surfaces that are never an «app window».
const SKIP_CLASSES: [&str; 5] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    DESKTOP_CLASS,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Config {
    /// `COLORREF` (0x00BBGGRR); `None` = accent off.
    color: Option<u32>,
    liteshell: bool,
    explorer: bool,
    all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// Bar / popouts of this process.
    Ours,
    Explorer,
    App,
    Skip,
}

static CONFIG: Mutex<Config> = Mutex::new(Config {
    color: None,
    liteshell: false,
    explorer: false,
    all: false,
});
struct Tint {
    color: u32,
    since: Instant,
}

#[derive(Default)]
struct State {
    /// HWNDs whose border LiteShell coloured, with the `COLORREF` set — only these are
    /// ever reset, and a settled window that has the wanted colour is not touched again.
    tinted: HashMap<isize, Tint>,
    /// DWM refused these (elevated windows) — logged once each.
    refused: HashSet<isize>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn colorref(rgb: [u8; 3]) -> u32 {
    (rgb[2] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[0] as u32
}

fn config_of(settings: &Settings) -> Config {
    Config {
        // Independent of the bar strip (`edge_accent_enabled`); only the colour is shared.
        color: settings
            .window_accent_enabled
            .then(|| colorref(crate::wallpaper_accent::effective(settings))),
        liteshell: settings.window_accent_liteshell,
        explorer: settings.window_accent_explorer,
        all: settings.window_accent_all,
    }
}

fn classify(class: &str, ours: bool, visible: bool, tool: bool) -> Scope {
    // Shell / IME / sink noise first — even when the HWND is our process (tray host).
    if class == DESKTOP_CLASS
        || SKIP_CLASSES.contains(&class)
        || class == "IME"
        || class == "MSCTFIME UI"
        || class == "Winit Thread Event Target"
        || class == "LiteShellTraySink"
        || class == "LiteShellTrayAgent"
    {
        Scope::Skip
    } else if ours {
        // Popouts are created hidden and are tool windows — still ours.
        Scope::Ours
    } else if !visible || tool {
        Scope::Skip
    } else if EXPLORER_CLASSES.contains(&class) {
        Scope::Explorer
    } else {
        Scope::App
    }
}

/// Border colour `scope` gets under `config`; `None` = the system default.
fn wanted_color(config: Config, scope: Scope) -> Option<u32> {
    let on = match scope {
        Scope::Ours => config.liteshell,
        Scope::Explorer => config.explorer || config.all,
        Scope::App => config.all,
        Scope::Skip => false,
    };
    config.color.filter(|_| on)
}

fn config() -> Config {
    CONFIG.lock().map(|guard| *guard).unwrap_or_default()
}

/// Window class and the scope it falls into.
fn scope_of(hwnd: HWND) -> (String, Scope) {
    unsafe {
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let tool = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        let scope = classify(
            &class,
            pid == GetCurrentProcessId(),
            IsWindowVisible(hwnd).as_bool(),
            tool,
        );
        (class, scope)
    }
}

/// `DwmSetWindowAttribute(DWMWA_BORDER_COLOR)`; the HRESULT, 0 = set.
fn set_border(hwnd: HWND, color: u32) -> u32 {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &color as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .map_or_else(|err| err.code().0 as u32, |()| 0)
    }
}

/// DWM call `wanted` needs for a window whose border LiteShell last set to `current`
/// (colour, settled); `None` = already there.
///
/// Same colour must never re-hit DWM — even during SETTLE. Re-applying
/// `DWMWA_BORDER_COLOR` every foreground poll (~150 ms) made windows blink for seconds.
fn border_update(current: Option<(u32, bool)>, wanted: Option<u32>) -> Option<u32> {
    match (current, wanted) {
        (Some((have, _)), Some(want)) if have == want => None,
        (_, Some(want)) => Some(want),
        (Some(_), None) => Some(COLOR_DEFAULT),
        (None, None) => None,
    }
}

/// Colour or reset one window according to `config`.
fn apply_to(hwnd: HWND, config: Config) {
    let key = hwnd.0 as isize;
    let Ok(mut guard) = STATE.lock() else {
        return;
    };
    let state = guard.get_or_insert_with(State::default);
    let (class, scope) = scope_of(hwnd);
    let zoomed = unsafe { windows::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd) }.as_bool();
    let wanted = wanted_color(config, scope).map(|color| if zoomed { COLOR_NONE } else { color });
    let current = state
        .tinted
        .get(&key)
        .map(|tint| (tint.color, tint.since.elapsed() >= SETTLE));
    let Some(color) = border_update(current, wanted) else {
        return;
    };
    let hr = set_border(hwnd, color);
    if wanted.is_none() {
        state.tinted.remove(&key);
        return;
    }
    if hr != 0 {
        // Elevated windows refuse (E_ACCESSDENIED) — nothing to undo there.
        if state.refused.insert(key) {
            logutil::info(&format!(
                "window_accent: refused hwnd={key:#x} class={class} scope={scope:?} hr={hr:#010x}"
            ));
        }
        return;
    }
    state.refused.remove(&key);
    match state.tinted.get_mut(&key) {
        Some(tint) => tint.color = color,
        None => {
            logutil::info(&format!(
                "window_accent: tint hwnd={key:#x} class={class} scope={scope:?} color={color:#08x}"
            ));
            state.tinted.insert(
                key,
                Tint {
                    color,
                    since: Instant::now(),
                },
            );
        }
    }
}

unsafe extern "system" fn sweep_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let config = unsafe { *(lparam.0 as *const Config) };
    apply_to(hwnd, config);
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

/// Take the accent colour / scopes from `settings` and re-colour every top-level window
/// (startup and each settings change).
pub fn configure(settings: &Settings) {
    let next = config_of(settings);
    let changed = CONFIG
        .lock()
        .map(|mut guard| std::mem::replace(&mut *guard, next) != next)
        .unwrap_or(false);
    if changed {
        logutil::info(&format!("window_accent: {next:?}"));
    }
    // Windows that left the scope go back to the default colour.
    let stale: Vec<isize> = STATE
        .lock()
        .ok()
        .and_then(|guard| {
            guard
                .as_ref()
                .map(|state| state.tinted.keys().copied().collect())
        })
        .unwrap_or_default();
    for raw in stale {
        let hwnd = HWND(raw as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            apply_to(hwnd, next);
        } else {
            forget(raw);
        }
    }
    if next.color.is_some() {
        sweep(next);
    }
    if changed {
        let tinted = STATE
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|state| state.tinted.len()))
            .unwrap_or(0);
        logutil::info(&format!("window_accent: sweep done, tinted={tinted}"));
    }
}

/// A window was created / activated (shell hook, foreground event, foreground poll) or is
/// a new LiteShell surface.
pub fn on_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let config = config();
    if config.color.is_some() {
        apply_to(HWND(hwnd as *mut c_void), config);
    }
}

/// Rare safety net for windows that never fired a WinEvent. Only touches HWNDs that
/// still need a colour change — never re-DWM settled matches (see `border_update`).
pub fn refresh() {
    let config = config();
    if config.color.is_some() {
        sweep(config);
    }
}

/// Shell hook: the window is gone.
pub fn forget(hwnd: isize) {
    if let Ok(mut guard) = STATE.lock() {
        if let Some(state) = guard.as_mut() {
            state.tinted.remove(&hwnd);
            state.refused.remove(&hwnd);
        }
    }
}

/// LiteShell exit / Explorer restore: every border LiteShell coloured back to default.
pub fn reset_all() {
    if let Ok(mut guard) = CONFIG.lock() {
        *guard = Config::default();
    }
    let tinted = STATE
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
        .map(|state| state.tinted)
        .unwrap_or_default();
    for raw in tinted.into_keys() {
        let hwnd = HWND(raw as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            set_border(hwnd, COLOR_DEFAULT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_is_bgr() {
        assert_eq!(colorref([0x8a, 0xb4, 0xf8]), 0x00F8_B48A);
        assert_eq!(colorref([255, 0, 0]), 0x0000_00FF);
    }

    #[test]
    fn classify_scopes() {
        assert_eq!(classify("Window Class", true, false, true), Scope::Ours);
        assert_eq!(classify(DESKTOP_CLASS, true, true, true), Scope::Skip);
        assert_eq!(classify("CabinetWClass", false, true, false), Scope::Explorer);
        assert_eq!(classify("ExploreWClass", false, true, false), Scope::Explorer);
        assert_eq!(classify("Notepad", false, true, false), Scope::App);
        assert_eq!(classify("Notepad", false, false, false), Scope::Skip);
        assert_eq!(classify("Notepad", false, true, true), Scope::Skip);
        assert_eq!(classify("Progman", false, true, false), Scope::Skip);
        assert_eq!(classify("Shell_TrayWnd", false, true, false), Scope::Skip);
        assert_eq!(classify("Shell_TrayWnd", true, true, false), Scope::Skip);
        assert_eq!(classify("IME", true, true, false), Scope::Skip);
    }

    #[test]
    fn wanted_color_follows_scopes() {
        let mut config = Config {
            color: Some(0x0011_2233),
            liteshell: true,
            explorer: true,
            all: false,
        };
        assert_eq!(wanted_color(config, Scope::Ours), Some(0x0011_2233));
        assert_eq!(wanted_color(config, Scope::Explorer), Some(0x0011_2233));
        assert_eq!(wanted_color(config, Scope::App), None);
        assert_eq!(wanted_color(config, Scope::Skip), None);
        // «All windows» covers Explorer too.
        config.explorer = false;
        config.all = true;
        assert_eq!(wanted_color(config, Scope::Explorer), Some(0x0011_2233));
        assert_eq!(wanted_color(config, Scope::App), Some(0x0011_2233));
        config.liteshell = false;
        assert_eq!(wanted_color(config, Scope::Ours), None);
        // Accent off → nothing is coloured.
        config.color = None;
        assert_eq!(wanted_color(config, Scope::App), None);
    }

    #[test]
    fn config_from_settings() {
        let mut settings = Settings::default();
        assert_eq!(config_of(&settings).color, None);
        // The bar strip alone never colours window frames.
        settings.edge_accent_enabled = true;
        settings.edge_accent_rgb = [1, 2, 3];
        settings.window_accent_all = true;
        assert_eq!(config_of(&settings).color, None);
        // Frames work without the strip and take its colour.
        settings.edge_accent_enabled = false;
        settings.window_accent_enabled = true;
        let config = config_of(&settings);
        assert_eq!(config.color, Some(0x0003_0201));
        assert!(config.liteshell && config.explorer && config.all);
    }

    #[test]
    fn border_update_skips_same_color() {
        assert_eq!(border_update(Some((7, true)), Some(7)), None);
        // Same colour while "unsettled" must also skip — re-DWM blinked every ~500 ms.
        assert_eq!(border_update(Some((7, false)), Some(7)), None);
        assert_eq!(border_update(None, Some(7)), Some(7));
        assert_eq!(border_update(Some((7, true)), Some(9)), Some(9));
        assert_eq!(border_update(Some((7, true)), None), Some(COLOR_DEFAULT));
        assert_eq!(border_update(None, None), None);
    }
}
