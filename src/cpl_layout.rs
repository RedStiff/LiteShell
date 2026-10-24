//! The user's Control Panel hub (`cpl_layout.json` beside `settings.json`): favourites on
//! top in their order, hidden rows, own rows (an exe, a script, an `ms-settings:` page, a
//! folder) and the view (list or grid). The rows themselves stay in `cpl.rs`; this is only
//! how they are arranged.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::logutil;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CplView {
    #[default]
    List,
    Grid,
}

/// A row the user added: a name and what it opens (`taskbar::open_uri`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomItem {
    pub name: String,
    pub target: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CplLayout {
    /// Row keys (`key_builtin` / `key_custom`) in the user's order.
    pub favorites: Vec<String>,
    pub hidden: Vec<String>,
    pub custom: Vec<CustomItem>,
    pub view: CplView,
    pub show_hidden: bool,
}

static LAYOUT: Mutex<Option<CplLayout>> = Mutex::new(None);

pub fn key_builtin(canonical: &str) -> String {
    format!("cpl:{canonical}")
}

pub fn key_custom(item: &CustomItem) -> String {
    format!("custom:{}", item.target)
}

fn path() -> std::path::PathBuf {
    logutil::app_dir().join("cpl_layout.json")
}

/// The layout now (read once from disk).
pub fn get() -> CplLayout {
    let mut guard = LAYOUT.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .get_or_insert_with(|| {
            std::fs::read_to_string(path())
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        })
        .clone()
}

/// Change the layout and write it out.
pub fn update(change: impl FnOnce(&mut CplLayout)) {
    let mut layout = get();
    change(&mut layout);
    match serde_json::to_string_pretty(&layout) {
        Ok(json) => {
            if let Err(err) = std::fs::write(path(), json) {
                logutil::error(&format!("cpl layout: save failed: {err}"));
            }
        }
        Err(err) => logutil::error(&format!("cpl layout: {err}")),
    }
    *LAYOUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(layout);
}

impl CplLayout {
    pub fn is_favorite(&self, key: &str) -> bool {
        self.favorites.iter().any(|k| k == key)
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden.iter().any(|k| k == key)
    }

    pub fn toggle_favorite(&mut self, key: &str) {
        if self.is_favorite(key) {
            self.favorites.retain(|k| k != key);
        } else {
            self.favorites.push(key.to_string());
            self.hidden.retain(|k| k != key);
        }
    }

    pub fn toggle_hidden(&mut self, key: &str) {
        if self.is_hidden(key) {
            self.hidden.retain(|k| k != key);
        } else {
            self.hidden.push(key.to_string());
            self.favorites.retain(|k| k != key);
        }
    }

    /// Move a favourite one place earlier (`-1`) or later (`1`).
    pub fn move_favorite(&mut self, key: &str, delta: i32) {
        let Some(i) = self.favorites.iter().position(|k| k == key) else {
            return;
        };
        let j = i as i32 + delta;
        if j >= 0 && (j as usize) < self.favorites.len() {
            self.favorites.swap(i, j as usize);
        }
    }

    pub fn remove_custom(&mut self, key: &str) {
        self.custom.retain(|c| key_custom(c) != key);
        self.favorites.retain(|k| k != key);
        self.hidden.retain(|k| k != key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favourite_and_hidden_exclude_each_other_and_reorder() {
        let mut l = CplLayout::default();
        l.toggle_favorite("cpl:a");
        l.toggle_favorite("cpl:b");
        l.move_favorite("cpl:b", -1);
        assert_eq!(l.favorites, vec!["cpl:b", "cpl:a"]);
        l.toggle_hidden("cpl:a");
        assert!(l.is_hidden("cpl:a") && !l.is_favorite("cpl:a"));
        l.toggle_favorite("cpl:a");
        assert!(!l.is_hidden("cpl:a"));
        let item = CustomItem { name: "Tool".into(), target: "C:\\t.exe".into() };
        l.custom.push(item.clone());
        l.toggle_favorite(&key_custom(&item));
        l.remove_custom(&key_custom(&item));
        assert!(l.custom.is_empty() && !l.is_favorite(&key_custom(&item)));
        // A partial file loads with the defaults.
        let p: CplLayout = serde_json::from_str(r#"{"view":"grid"}"#).unwrap();
        assert_eq!(p.view, CplView::Grid);
    }
}
