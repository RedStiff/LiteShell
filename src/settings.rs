//! `%LOCALAPPDATA%\LiteShell\settings.json`

use serde::{Deserialize, Serialize};

use crate::logutil;

const FILE_NAME: &str = "settings.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeId {
    #[default]
    Studio,
    Chromeos,
}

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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub theme: ThemeId,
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
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeId::Studio,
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
    fn roundtrip_theme_edge() {
        let json = serde_json::to_string(&Settings {
            theme: ThemeId::Chromeos,
            edge: BarEdge::Top,
            ..Settings::default()
        })
        .unwrap();
        let parsed: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.theme, ThemeId::Chromeos);
        assert_eq!(parsed.edge, BarEdge::Top);
        assert!(parsed.show_date);
    }
}
