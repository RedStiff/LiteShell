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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub edge: BarEdge,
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
    /// B5.1–B5.4: Widgets/Feeds/Copilot + Search UI + ShellHost soft-hide (no kills).
    #[serde(default = "default_true")]
    pub declutter_shell_hosts: bool,
    /// B5.5: opt-in — stop WSearch / DEMAND_START + HKCU indexer policies (needs admin for service).
    #[serde(default)]
    pub slim_search_indexer: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            edge: BarEdge::Bottom,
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
            auto_hide: false,
            combine_buttons: CombineButtons::Never,
            show_on_all_displays: false,
            taskbar_apps_on: TaskbarAppsOn::AllDisplays,
            corner_tray: Vec::new(),
            hide_native_taskbar: true,
            declutter_shell_hosts: true,
            slim_search_indexer: false,
        }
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
        Ok(settings) => settings,
        Err(err) => {
            logutil::info(&format!("settings.json parse: {err}"));
            Settings::default()
        }
    }
}

pub fn save(settings: &Settings) {
    let path = path();
    if let Ok(json) = serde_json::to_string_pretty(settings) {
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
    fn ignores_legacy_studio_theme_field() {
        let json = r#"{"theme":"studio","edge":"bottom"}"#;
        let parsed: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.edge, BarEdge::Bottom);
    }
}
