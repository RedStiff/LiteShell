//! `%LOCALAPPDATA%\LiteShell\settings.json`

use serde::{Deserialize, Serialize};

use crate::logutil;

const FILE_NAME: &str = "settings.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarEdge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl BarEdge {
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CombineButtons {
    /// One tile per app (Win11 default).
    Always,
    /// Separate tiles until the seat runs out of room.
    WhenFull,
    /// One tile per window.
    #[default]
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskbarAppsOn {
    /// Same buttons on every display.
    #[default]
    AllDisplays,
    /// Primary shows everything; secondary shows windows open there.
    MainAndOpen,
    /// Each bar only shows windows open on that monitor.
    OpenOnly,
}

/// Shelf chrome palette (N2). Unknown legacy values (e.g. `"studio"`) map to Dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UiTheme {
    #[default]
    Dark,
    Light,
}

impl<'de> Deserialize<'de> for UiTheme {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.to_ascii_lowercase().as_str() {
            "light" => UiTheme::Light,
            _ => UiTheme::Dark,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub edge: BarEdge,
    /// Dark (default Chrome OS shelf) or Light.
    #[serde(default)]
    pub theme: UiTheme,
    /// Optional custom bar/panel RGB; `None` = theme preset.
    #[serde(default)]
    pub panel_rgb: Option<[u8; 3]>,
    /// Inner-edge highlight (PowerToys-style accent border).
    #[serde(default = "default_edge_accent_rgb")]
    pub edge_accent_rgb: [u8; 3],
    #[serde(default)]
    pub edge_accent_enabled: bool,
    /// N7 — accent (`edge_accent_rgb`) as the DWM window border; independent of the bar
    /// strip (`edge_accent_enabled`).
    #[serde(default)]
    pub window_accent_enabled: bool,
    /// Border scopes (only while `window_accent_enabled`):
    /// LiteShell windows / Explorer folder windows / every top-level app window.
    #[serde(default = "default_true")]
    pub window_accent_liteshell: bool,
    #[serde(default = "default_true")]
    pub window_accent_explorer: bool,
    #[serde(default)]
    pub window_accent_all: bool,
    /// Classic CPL / MMC title bars use the LiteShell panel colour
    /// (`DWMWA_CAPTION_COLOR`). Default on.
    #[serde(default = "default_true")]
    pub classic_frame_chrome: bool,
    /// Bar *body* fill alpha 0.0–1.0 (icons stay opaque). Default solid.
    #[serde(default = "default_bar_opacity")]
    pub bar_opacity: f32,
    /// Free popouts (Personalize / Files / Display) HWND alpha 0.70–1.00.
    #[serde(default = "default_popout_opacity")]
    pub popout_opacity: f32,
    #[serde(default = "default_true")]
    pub bar_on_cursor_monitor: bool,
    #[serde(default = "default_true")]
    pub show_wifi: bool,
    #[serde(default = "default_true")]
    pub show_bluetooth: bool,
    #[serde(default = "default_true")]
    pub show_volume: bool,
    #[serde(default = "default_true")]
    pub show_overflow: bool,
    #[serde(default)]
    pub show_labels: bool,
    #[serde(default = "default_true")]
    pub clock_24h: bool,
    #[serde(default)]
    pub clock_seconds: bool,
    #[serde(default = "default_true")]
    pub show_date: bool,
    #[serde(default = "default_true")]
    pub show_language: bool,
    #[serde(default = "default_true")]
    pub show_battery: bool,
    #[serde(default = "default_true")]
    pub show_desktop: bool,
    #[serde(default = "default_true")]
    pub show_task_view: bool,
    #[serde(default = "default_true")]
    pub show_search: bool,
    /// «Не турбувати»: new toasts go to the history (calendar) without popping up.
    #[serde(default)]
    pub toasts_quiet: bool,
    /// Folders (desktop, Start, pins, «Цей ПК») open in LiteShell's Files instead of an
    /// `explorer.exe` window. Off until Files is ready for everyday work (several windows,
    /// icons, columns); the saving is in docs/recycle-bin-own-estimate.md.
    #[serde(default)]
    pub own_folder_windows: bool,
    /// Accent (selection, bar edge, window borders) from the wallpaper's dominant colour
    /// (`wallpaper_accent.rs`); `edge_accent_rgb` stays the user's own pick.
    #[serde(default)]
    pub accent_from_wallpaper: bool,
    /// Master + stack tiling of app windows (`tiling.rs`); Win+Shift+T toggles it.
    #[serde(default)]
    pub tiling: bool,
    #[serde(default)]
    pub auto_hide: bool,
    #[serde(default)]
    pub combine_buttons: CombineButtons,
    #[serde(default)]
    pub show_on_all_displays: bool,
    #[serde(default)]
    pub taskbar_apps_on: TaskbarAppsOn,
    /// Stable keys of NotifyIcons kept visible on the taskbar corner.
    #[serde(default)]
    pub corner_tray: Vec<String>,
    /// Cairo-style: hide Explorer `Shell_TrayWnd` while LiteShell runs (Explorer stays shell).
    #[serde(default = "default_true")]
    pub hide_native_taskbar: bool,
    /// B5.1–B5.4 + B5.6: Widgets/Feeds/Copilot (policy + AppBkgnd) + Search UI +
    /// Edge StartupBoost/background quiet + ShellHost/Copilot soft-hide (no kills).
    /// Reverted by `restore_declutter()` on Explorer restore or toggle-off.
    #[serde(default = "default_true")]
    pub declutter_shell_hosts: bool,
    /// B5.5: opt-in — stop WSearch / DEMAND_START + HKCU indexer policies (needs admin for service).
    #[serde(default)]
    pub slim_search_indexer: bool,
    /// R3: sole-shell only — end an `explorer.exe /factory,… -Embedding` that has had no
    /// visible window for 10 min. Never the shell Explorer, never with a visible window.
    #[serde(default = "default_true")]
    pub idle_explorer_factory: bool,
    /// R6 opt-in: Game DVR / app capture off + background access off for Phone Link /
    /// Xbox / Game Bar / consumer chat packages (HKCU, journaled restore).
    #[serde(default)]
    pub quiet_background_apps: bool,
    /// Web links behind `microsoft-edge:` / `msedge.exe <url>` (and plain `http(s)`) open
    /// in the default browser's own command, not in Edge. See `browser.rs`.
    #[serde(default = "default_true")]
    pub redirect_edge_to_default_browser: bool,
    /// «Контроль автооновлень»: AU policy LiteShell keeps in force (re-applied on shell start).
    #[serde(default)]
    pub windows_update_mode: crate::windows_update::AutoMode,
}

fn default_true() -> bool {
    true
}

fn default_bar_opacity() -> f32 {
    1.0
}

fn default_popout_opacity() -> f32 {
    1.0
}

fn default_edge_accent_rgb() -> [u8; 3] {
    [0x8a, 0xb4, 0xf8] // Google Blue — same as chrome selected
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            edge: BarEdge::Bottom,
            theme: UiTheme::Dark,
            panel_rgb: None,
            edge_accent_rgb: default_edge_accent_rgb(),
            edge_accent_enabled: false,
            window_accent_enabled: false,
            window_accent_liteshell: true,
            window_accent_explorer: true,
            window_accent_all: false,
            classic_frame_chrome: true,
            bar_opacity: default_bar_opacity(),
            popout_opacity: default_popout_opacity(),
            bar_on_cursor_monitor: true,
            show_wifi: true,
            show_bluetooth: true,
            show_volume: true,
            show_overflow: true,
            show_labels: false,
            clock_24h: true,
            clock_seconds: false,
            show_date: true,
            show_language: true,
            show_battery: true,
            show_desktop: true,
            show_task_view: true,
            show_search: true,
            toasts_quiet: false,
            own_folder_windows: false,
            accent_from_wallpaper: false,
            tiling: false,
            auto_hide: false,
            combine_buttons: CombineButtons::Never,
            show_on_all_displays: false,
            taskbar_apps_on: TaskbarAppsOn::AllDisplays,
            corner_tray: Vec::new(),
            hide_native_taskbar: true,
            declutter_shell_hosts: true,
            slim_search_indexer: false,
            idle_explorer_factory: true,
            quiet_background_apps: false,
            redirect_edge_to_default_browser: true,
            windows_update_mode: crate::windows_update::AutoMode::default(),
        }
    }
}

impl Settings {
    /// Clamp opacity sliders after load / UI edit.
    pub fn normalize_opacity(&mut self) {
        // Bar body may go fully clear; icons stay opaque in paint.
        self.bar_opacity = self.bar_opacity.clamp(0.0, 1.0);
        self.popout_opacity = self.popout_opacity.clamp(0.70, 1.0);
    }
}

fn path() -> std::path::PathBuf {
    logutil::app_dir().join(FILE_NAME)
}

pub fn load() -> Settings {
    let path = path();
    let Ok(bytes) = std::fs::read(&path) else {
        return Settings::default();
    };
    match serde_json::from_slice::<Settings>(&bytes) {
        Ok(mut settings) => {
            settings.normalize_opacity();
            settings
        }
        Err(err) => {
            logutil::info(&format!("settings.json parse: {err}"));
            Settings::default()
        }
    }
}

pub fn save(settings: &Settings) {
    let path = path();
    let mut normalized = settings.clone();
    normalized.normalize_opacity();
    if let Ok(json) = serde_json::to_string_pretty(&normalized) {
        if let Err(err) = std::fs::write(&path, json) {
            logutil::info(&format!("settings.json write: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_edges() {
        assert!(!BarEdge::Bottom.is_vertical());
        assert!(BarEdge::Left.is_vertical());
        assert!(BarEdge::Right.is_vertical());
    }

    #[test]
    fn roundtrip_edge() {
        let json = serde_json::to_string(&Settings {
            edge: BarEdge::Top,
            ..Settings::default()
        })
        .unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.edge, BarEdge::Top);
        assert!(parsed.show_date);
    }

    #[test]
    fn legacy_studio_theme_falls_back_to_dark() {
        let json = r#"{"theme":"studio","edge":"bottom"}"#;
        let parsed: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.edge, BarEdge::Bottom);
        assert_eq!(parsed.theme, UiTheme::Dark);
        assert!((parsed.bar_opacity - 1.0).abs() < f32::EPSILON);
        assert!((parsed.popout_opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn theme_and_opacity_roundtrip() {
        let mut s = Settings {
            theme: UiTheme::Light,
            bar_opacity: 0.75,
            popout_opacity: 0.85,
            ..Settings::default()
        };
        s.normalize_opacity();
        let json = serde_json::to_string(&s).unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.theme, UiTheme::Light);
        assert!((parsed.bar_opacity - 0.75).abs() < f32::EPSILON);
        assert!((parsed.popout_opacity - 0.85).abs() < f32::EPSILON);
    }

    #[test]
    fn opacity_clamped() {
        let mut s = Settings {
            bar_opacity: -0.2,
            popout_opacity: 1.5,
            ..Settings::default()
        };
        s.normalize_opacity();
        assert!((s.bar_opacity - 0.0).abs() < f32::EPSILON);
        assert!((s.popout_opacity - 1.0).abs() < f32::EPSILON);
        s.bar_opacity = 0.0;
        s.normalize_opacity();
        assert!((s.bar_opacity - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn custom_panel_and_edge_accent_roundtrip() {
        let s = Settings {
            panel_rgb: Some([32, 64, 96]),
            edge_accent_enabled: true,
            edge_accent_rgb: [255, 128, 0],
            ..Settings::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.panel_rgb, Some([32, 64, 96]));
        assert!(parsed.edge_accent_enabled);
        assert_eq!(parsed.edge_accent_rgb, [255, 128, 0]);
    }

    #[test]
    fn window_accent_scopes_default_and_roundtrip() {
        let legacy: Settings = serde_json::from_str(r#"{"edge":"bottom"}"#).unwrap();
        assert!(legacy.window_accent_liteshell && legacy.window_accent_explorer);
        assert!(!legacy.window_accent_all);
        // Window frames are opt-in and do not follow the bar strip.
        assert!(!legacy.window_accent_enabled);
        let strip_only: Settings =
            serde_json::from_str(r#"{"edge":"bottom","edge_accent_enabled":true}"#).unwrap();
        assert!(strip_only.edge_accent_enabled && !strip_only.window_accent_enabled);
        let s = Settings {
            window_accent_enabled: true,
            window_accent_liteshell: false,
            window_accent_explorer: false,
            window_accent_all: true,
            ..Settings::default()
        };
        let parsed: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(parsed, s);
    }

    #[test]
    fn browser_redirect_defaults_on() {
        let legacy: Settings = serde_json::from_str(r#"{"edge":"bottom"}"#).unwrap();
        assert!(legacy.redirect_edge_to_default_browser);
        let off = Settings {
            redirect_edge_to_default_browser: false,
            ..Settings::default()
        };
        let parsed: Settings =
            serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!parsed.redirect_edge_to_default_browser);
    }

    #[test]
    fn classic_frame_chrome_defaults_on() {
        let legacy: Settings = serde_json::from_str(r#"{"edge":"bottom"}"#).unwrap();
        assert!(legacy.classic_frame_chrome);
        let off = Settings {
            classic_frame_chrome: false,
            ..Settings::default()
        };
        let parsed: Settings =
            serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!parsed.classic_frame_chrome);
    }
}
