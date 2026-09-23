//! Hidden Start-launcher shortcuts.
//! File: `%LOCALAPPDATA%\LiteShell\hidden_launcher.json`.

use std::fs;
use std::path::PathBuf;

use crate::logutil;

pub fn hidden_path() -> PathBuf {
    logutil::app_dir().join("hidden_launcher.json")
}

pub fn load() -> Vec<String> {
    let path = hidden_path();
    match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Vec<String>>(&text) {
            Ok(list) => list,
            Err(err) => {
                logutil::error(&format!("hidden_launcher.json parse: {err}"));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

pub fn save(paths: &[String]) {
    if cfg!(test) {
        return;
    }
    match serde_json::to_string_pretty(paths) {
        Ok(text) => {
            if let Err(err) = fs::write(hidden_path(), text) {
                logutil::error(&format!("hidden_launcher.json write: {err}"));
            }
        }
        Err(err) => logutil::error(&format!("hidden_launcher.json encode: {err}")),
    }
}

pub fn contains(hidden: &[String], path: &str) -> bool {
    hidden
        .iter()
        .any(|entry| entry.eq_ignore_ascii_case(path))
}

pub fn hide(hidden: &mut Vec<String>, path: String) {
    if path.is_empty() || contains(hidden, &path) {
        return;
    }
    hidden.push(path);
}

pub fn unhide(hidden: &mut Vec<String>, path: &str) {
    hidden.retain(|entry| !entry.eq_ignore_ascii_case(path));
}

pub fn categories_path() -> PathBuf {
    logutil::app_dir().join("hidden_categories.json")
}

pub fn load_categories() -> Vec<String> {
    match fs::read_to_string(categories_path()) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(list) => list,
            Err(err) => {
                logutil::error(&format!("hidden_categories.json parse: {err}"));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

pub fn save_categories(names: &[String]) {
    if cfg!(test) {
        return;
    }
    match serde_json::to_string_pretty(names) {
        Ok(text) => {
            if let Err(err) = fs::write(categories_path(), text) {
                logutil::error(&format!("hidden_categories.json write: {err}"));
            }
        }
        Err(err) => logutil::error(&format!("hidden_categories.json encode: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hide_unhide_roundtrip() {
        let mut hidden = Vec::new();
        hide(&mut hidden, r"C:\a.lnk".into());
        hide(&mut hidden, r"C:\a.lnk".into());
        assert_eq!(hidden.len(), 1);
        assert!(contains(&hidden, r"c:\A.lnk"));
        unhide(&mut hidden, r"C:\a.lnk");
        assert!(hidden.is_empty());
    }

    #[test]
    fn hide_category_roundtrip() {
        let mut cats = Vec::new();
        hide(&mut cats, "Logi".into());
        assert!(contains(&cats, "logi"));
        unhide(&mut cats, "Logi");
        assert!(cats.is_empty());
    }
}
