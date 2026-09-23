//! Shortcut → Start-menu category (virtual move between catalog groups).
//! File: `%LOCALAPPDATA%\LiteShell\category_overrides.json`.

use std::collections::HashMap;
use std::fs;

use crate::logutil;

pub fn overrides_path() -> std::path::PathBuf {
    logutil::app_dir().join("category_overrides.json")
}

pub fn load() -> HashMap<String, String> {
    match fs::read_to_string(overrides_path()) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(map) => map,
            Err(err) => {
                logutil::error(&format!("category_overrides.json parse: {err}"));
                HashMap::new()
            }
        },
        Err(_) => HashMap::new(),
    }
}

pub fn save(map: &HashMap<String, String>) {
    if cfg!(test) {
        return;
    }
    match serde_json::to_string_pretty(map) {
        Ok(text) => {
            if let Err(err) = fs::write(overrides_path(), text) {
                logutil::error(&format!("category_overrides.json write: {err}"));
            }
        }
        Err(err) => logutil::error(&format!("category_overrides.json encode: {err}")),
    }
}

pub fn assigned<'a>(
    overrides: &'a HashMap<String, String>,
    path: &str,
    native_group: &'a str,
) -> &'a str {
    overrides
        .iter()
        .find(|(entry, _)| entry.eq_ignore_ascii_case(path))
        .map(|(_, group)| group.as_str())
        .unwrap_or(native_group)
}

pub fn set(overrides: &mut HashMap<String, String>, path: String, group: String) {
    overrides.retain(|entry, _| !entry.eq_ignore_ascii_case(&path));
    if !path.is_empty() && !group.is_empty() {
        overrides.insert(path, group);
    }
}

pub fn clear(overrides: &mut HashMap<String, String>, path: &str) {
    overrides.retain(|entry, _| !entry.eq_ignore_ascii_case(path));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assigned_uses_override_then_native() {
        let mut map = HashMap::new();
        set(&mut map, r"C:\a.lnk".into(), "Logi".into());
        assert_eq!(assigned(&map, r"c:\A.lnk", "Accessories"), "Logi");
        clear(&mut map, r"C:\a.lnk");
        assert_eq!(assigned(&map, r"C:\a.lnk", "Accessories"), "Accessories");
    }
}
