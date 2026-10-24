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

/// A block of the bar, in the order the user set (`Settings::bar_blocks`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BarBlock {
    /// Start, Search, Task View.
    Launcher,
    /// Pinned and running apps.
    Apps,
    /// Tray, network, volume, clock, Show desktop.
    Status,
}

pub const DEFAULT_BAR_BLOCKS: [BarBlock; 3] = [BarBlock::Launcher, BarBlock::Apps, BarBlock::Status];

/// A module of the bar. Each sits in one of the two fixed blocks — `launcher_order` (the Start
/// block) or `status_order` (the tray block) — in the user's order, and may move between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusModule {
    Start,
    Search,
    TaskView,
    /// Now playing: ⏯ and the track (off by default, `show_media`).
    Media,
    /// CPU and memory (`show_system`).
    System,
    /// Recycle Bin with its item count (`show_recycle`).
    Recycle,
    /// Tray icons kept by the clock (`corner_tray`).
    Corner,
    /// The hidden-icons ⌃ button.
    Overflow,
    Wifi,
    Bluetooth,
    Volume,
    Battery,
    Language,
    Clock,
}

pub const DEFAULT_LAUNCHER_ORDER: [StatusModule; 3] =
    [StatusModule::Start, StatusModule::Search, StatusModule::TaskView];

pub const DEFAULT_STATUS_ORDER: [StatusModule; 11] = [
    StatusModule::Media,
    StatusModule::System,
    StatusModule::Recycle,
    StatusModule::Corner,
    StatusModule::Overflow,
    StatusModule::Wifi,
    StatusModule::Bluetooth,
    StatusModule::Volume,
    StatusModule::Battery,
    StatusModule::Language,
    StatusModule::Clock,
];

/// How a running window shows on its app button (Personalize → «Панель» → «Кнопки програм»).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskIndicator {
    /// A line at the bar's edge, wider for the active window.
    #[default]
    Line,
    /// A dot; a short pill for the active window.
    Dot,
    /// The active window's button filled; a dot for the others.
    Fill,
}

/// What the bars on the other monitors carry (`show_on_all_displays`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtraBarModules {
    /// The same modules as the main bar.
    #[default]
    All,
    /// Start, apps and the clock (as Windows 11 does).
    Clock,
    /// Start and apps only.
    Apps,
}

/// Where the app buttons sit in their band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppsAlign {
    Start,
    #[default]
    Center,
    End,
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
    /// Every screenshot also lands as a PNG in «Знімки екрана» (as the Snipping Tool does).
    #[serde(default = "default_true")]
    pub screenshot_save: bool,
    /// A banner after each screenshot (click: open it).
    #[serde(default = "default_true")]
    pub screenshot_notify: bool,
    #[serde(default)]
    pub show_media: bool,
    #[serde(default)]
    pub show_system: bool,
    #[serde(default)]
    pub show_recycle: bool,
    /// «Не турбувати»: new toasts go to the history (calendar) without popping up.
    #[serde(default)]
    pub toasts_quiet: bool,
    /// Order of the bar's blocks along it (Personalize → «Панель» → «Розкладка»).
    #[serde(default = "default_bar_blocks")]
    pub bar_blocks: [BarBlock; 3],
    #[serde(default)]
    pub apps_align: AppsAlign,
    /// Order of the status block's modules (Personalize → «Панель» → «Розкладка»).
    #[serde(default = "default_status_order")]
    pub status_order: Vec<StatusModule>,
    #[serde(default = "default_launcher_order")]
    pub launcher_order: Vec<StatusModule>,
    /// Bar size: height, tiles and icons × this (0.75 … 1.5; Personalize → «Панель»).
    #[serde(default = "default_bar_scale")]
    pub bar_scale: f32,
    /// «Плаваючий острів»: the bar off the screen edges, with rounded corners.
    #[serde(default)]
    pub bar_island: bool,
    /// Dock: the bar only as long as what it holds, centred, off the edges (implies the island).
    #[serde(default)]
    pub bar_dock: bool,
    #[serde(default)]
    pub task_indicator: TaskIndicator,
    #[serde(default)]
    pub extra_bar_modules: ExtraBarModules,
    /// Set on the copy the other monitors' bars paint with (`ExtraBarModules::Apps`).
    #[serde(skip)]
    pub hide_clock: bool,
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

fn default_bar_scale() -> f32 {
    1.0
}

fn default_launcher_order() -> Vec<StatusModule> {
    DEFAULT_LAUNCHER_ORDER.to_vec()
}

fn default_status_order() -> Vec<StatusModule> {
    DEFAULT_STATUS_ORDER.to_vec()
}

fn default_bar_blocks() -> [BarBlock; 3] {
    DEFAULT_BAR_BLOCKS
}

/// The bar's look in a file of its own (`bar-theme.json`): exported, shared, imported.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BarTheme {
    pub theme: UiTheme,
    pub panel_rgb: Option<[u8; 3]>,
    pub bar_opacity: f32,
    pub edge_accent_enabled: bool,
    pub edge_accent_rgb: [u8; 3],
    pub bar_blocks: [BarBlock; 3],
    pub apps_align: AppsAlign,
    pub launcher_order: Vec<StatusModule>,
    pub status_order: Vec<StatusModule>,
    pub bar_scale: f32,
    pub bar_island: bool,
    pub bar_dock: bool,
    pub task_indicator: TaskIndicator,
    pub show_labels: bool,
    pub show_search: bool,
    pub show_task_view: bool,
    pub show_desktop: bool,
    pub show_overflow: bool,
    pub show_language: bool,
    pub show_wifi: bool,
    pub show_bluetooth: bool,
    pub show_volume: bool,
    pub show_battery: bool,
    pub show_media: bool,
    pub show_system: bool,
    pub show_recycle: bool,
    pub show_date: bool,
}

impl Default for BarTheme {
    fn default() -> Self {
        BarTheme::from_settings(&Settings::default())
    }
}

impl BarTheme {
    pub fn from_settings(s: &Settings) -> Self {
        BarTheme {
            theme: s.theme,
            panel_rgb: s.panel_rgb,
            bar_opacity: s.bar_opacity,
            edge_accent_enabled: s.edge_accent_enabled,
            edge_accent_rgb: s.edge_accent_rgb,
            bar_blocks: s.bar_blocks,
            apps_align: s.apps_align,
            launcher_order: s.launcher_order.clone(),
            status_order: s.status_order.clone(),
            bar_scale: s.bar_scale,
            bar_island: s.bar_island,
            bar_dock: s.bar_dock,
            task_indicator: s.task_indicator,
            show_labels: s.show_labels,
            show_search: s.show_search,
            show_task_view: s.show_task_view,
            show_desktop: s.show_desktop,
            show_overflow: s.show_overflow,
            show_language: s.show_language,
            show_wifi: s.show_wifi,
            show_bluetooth: s.show_bluetooth,
            show_volume: s.show_volume,
            show_battery: s.show_battery,
            show_media: s.show_media,
            show_system: s.show_system,
            show_recycle: s.show_recycle,
            show_date: s.show_date,
        }
    }

    pub fn apply_to(&self, s: &mut Settings) {
        s.theme = self.theme;
        s.panel_rgb = self.panel_rgb;
        s.bar_opacity = self.bar_opacity.clamp(0.0, 1.0);
        s.edge_accent_enabled = self.edge_accent_enabled;
        s.edge_accent_rgb = self.edge_accent_rgb;
        s.bar_blocks = self.bar_blocks;
        s.apps_align = self.apps_align;
        s.launcher_order = self.launcher_order.clone();
        s.status_order = self.status_order.clone();
        s.bar_scale = self.bar_scale.clamp(0.75, 1.5);
        s.bar_island = self.bar_island;
        s.bar_dock = self.bar_dock;
        s.task_indicator = self.task_indicator;
        s.show_labels = self.show_labels;
        s.show_search = self.show_search;
        s.show_task_view = self.show_task_view;
        s.show_desktop = self.show_desktop;
        s.show_overflow = self.show_overflow;
        s.show_language = self.show_language;
        s.show_wifi = self.show_wifi;
        s.show_bluetooth = self.show_bluetooth;
        s.show_volume = self.show_volume;
        s.show_battery = self.show_battery;
        s.show_media = self.show_media;
        s.show_system = self.show_system;
        s.show_recycle = self.show_recycle;
        s.show_date = self.show_date;
    }
}

/// `bar-theme.json` beside `settings.json`.
pub fn bar_theme_path() -> std::path::PathBuf {
    crate::logutil::app_dir().join("bar-theme.json")
}

pub fn export_bar_theme(s: &Settings) -> Result<std::path::PathBuf, String> {
    let path = bar_theme_path();
    let json = serde_json::to_string_pretty(&BarTheme::from_settings(s)).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

pub fn import_bar_theme() -> Result<BarTheme, String> {
    let path = bar_theme_path();
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

impl Settings {
    /// The copy the bars on the other monitors paint with (`extra_bar_modules`).
    pub fn for_extra_bar(&self) -> Settings {
        let mut s = self.clone();
        if s.extra_bar_modules == ExtraBarModules::All {
            return s;
        }
        s.show_wifi = false;
        s.show_bluetooth = false;
        s.show_volume = false;
        s.show_battery = false;
        s.show_language = false;
        s.show_overflow = false;
        s.show_media = false;
        s.show_system = false;
        s.show_recycle = false;
        s.corner_tray.clear();
        if s.extra_bar_modules == ExtraBarModules::Apps {
            s.hide_clock = true;
            s.show_desktop = false;
        }
        s
    }

    /// `bar_blocks` when it holds each block once; the default order otherwise (a hand-edited
    /// or older `settings.json`).
    pub fn bar_order(&self) -> [BarBlock; 3] {
        let b = self.bar_blocks;
        let each_once = DEFAULT_BAR_BLOCKS.iter().all(|block| b.contains(block));
        if each_once { b } else { DEFAULT_BAR_BLOCKS }
    }

    /// `status_order` with every module once: unknown repeats dropped, missing ones appended
    /// in the default order (an older `settings.json`, a module added later).
    /// The two blocks' modules: every module exactly once — the Start block's list first
    /// (duplicates dropped), the tray block's without those, and a module in neither joins its
    /// default block (an older `settings.json`, a module added later).
    pub fn bar_modules(&self) -> (Vec<StatusModule>, Vec<StatusModule>) {
        let mut launcher: Vec<StatusModule> = Vec::new();
        for m in &self.launcher_order {
            if !launcher.contains(m) {
                launcher.push(*m);
            }
        }
        let mut status: Vec<StatusModule> = Vec::new();
        for m in &self.status_order {
            if !launcher.contains(m) && !status.contains(m) {
                status.push(*m);
            }
        }
        for m in DEFAULT_LAUNCHER_ORDER {
            if !launcher.contains(&m) && !status.contains(&m) {
                launcher.push(m);
            }
        }
        for m in DEFAULT_STATUS_ORDER {
            if !launcher.contains(&m) && !status.contains(&m) {
                status.push(m);
            }
        }
        (launcher, status)
    }

    #[cfg(test)]
    pub fn status_modules(&self) -> Vec<StatusModule> {
        self.bar_modules().1
    }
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
            screenshot_save: true,
            screenshot_notify: true,
            show_media: false,
            show_system: false,
            show_recycle: false,
            toasts_quiet: false,
            bar_blocks: DEFAULT_BAR_BLOCKS,
            apps_align: AppsAlign::Center,
            status_order: DEFAULT_STATUS_ORDER.to_vec(),
            launcher_order: DEFAULT_LAUNCHER_ORDER.to_vec(),
            bar_scale: 1.0,
            bar_island: false,
            bar_dock: false,
            task_indicator: TaskIndicator::Line,
            extra_bar_modules: ExtraBarModules::All,
            hide_clock: false,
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
        self.popout_opacity = self.popout_opacity.clamp(0.0, 1.0);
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

    #[test]
    fn status_modules_keep_each_module_once() {
        let mut s = Settings::default();
        s.status_order = vec![StatusModule::Clock, StatusModule::Clock, StatusModule::Wifi];
        let m = s.status_modules();
        assert_eq!(m.len(), DEFAULT_STATUS_ORDER.len());
        assert_eq!(&m[..2], &[StatusModule::Clock, StatusModule::Wifi]);
        assert!(DEFAULT_STATUS_ORDER.iter().all(|x| m.contains(x)));
        // The clock moved to the Start block: there, and not in the tray block any more.
        s.launcher_order = vec![StatusModule::Start, StatusModule::Clock];
        let (launcher, status) = s.bar_modules();
        assert!(launcher.contains(&StatusModule::Clock) && !status.contains(&StatusModule::Clock));
        assert!(launcher.contains(&StatusModule::Search) && launcher.contains(&StatusModule::TaskView));
        assert_eq!(launcher.len() + status.len(), 14);
    }

    #[test]
    fn bar_theme_round_trips_and_extra_bars_shed_modules() {
        let mut s = Settings::default();
        s.bar_dock = true;
        s.task_indicator = TaskIndicator::Dot;
        s.show_system = true;
        let theme = BarTheme::from_settings(&s);
        let json = serde_json::to_string(&theme).unwrap();
        let back: BarTheme = serde_json::from_str(&json).unwrap();
        let mut t = Settings::default();
        back.apply_to(&mut t);
        assert!(t.bar_dock && t.show_system && t.task_indicator == TaskIndicator::Dot);
        // A partial file keeps the defaults for what it leaves out.
        let partial: BarTheme = serde_json::from_str(r#"{"bar_dock": true}"#).unwrap();
        assert!(partial.bar_dock && partial.show_volume);
        s.extra_bar_modules = ExtraBarModules::Apps;
        let extra = s.for_extra_bar();
        assert!(extra.hide_clock && !extra.show_system && !extra.show_wifi);
    }

}
