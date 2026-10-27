//! Pinned taskbar apps. File: `%LOCALAPPDATA%\LiteShell\pinned.json` (exe or .lnk).
//! Legacy `%LOCALAPPDATA%\LiteShell\pins.json` is imported once if the new file is missing.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::known_folders;
use crate::logutil;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    #[serde(alias = "exe")]
    pub path: String,
    pub title: String,
}

/// A pin change asked for outside the UI thread (desktop drag / ПКМ, I3). The UI owns the
/// live pin list, so it applies the request and saves.
#[derive(Clone, Debug)]
pub enum PinRequest {
    /// Pin a `.lnk` / `.exe` (no-op if already pinned).
    Pin(String),
    Toggle { path: String, title: String },
}

type Requester = Box<dyn Fn(PinRequest) + Send + Sync>;

static REQUESTER: OnceLock<Requester> = OnceLock::new();

/// How `request` reaches the egui loop (an `EventLoopProxy` send).
pub fn set_requester(requester: impl Fn(PinRequest) + Send + Sync + 'static) {
    let _ = REQUESTER.set(Box::new(requester));
}

/// Safe from any thread.
pub fn request(request: PinRequest) {
    match REQUESTER.get() {
        Some(requester) => requester(request),
        None => logutil::info("pins: request ignored — UI not running yet"),
    }
}

pub fn pins_path() -> PathBuf {
    logutil::app_dir().join("pinned.json")
}

fn legacy_path() -> PathBuf {
    logutil::app_dir().join("pins.json")
}

pub fn load() -> Vec<Pin> {
    let raw = load_user_pins();
    let user: Vec<Pin> = dedupe_pins(raw.clone())
        .into_iter()
        .filter(|pin| !is_test_poison_pin(pin))
        .collect();
    if !user.is_empty() {
        if user.len() != raw.len() {
            save(&user);
        }
        return user;
    }
    let seeded = dedupe_pins(load_windows_taskbar_pins());
    if !seeded.is_empty() {
        save(&seeded);
        logutil::info(&format!("quick access: seeded pinned.json with {} items", seeded.len()));
    }
    seeded
}

pub fn load_user_pins() -> Vec<Pin> {
    let path = pins_path();
    if path.is_file() {
        return read_file(&path);
    }
    let legacy = legacy_path();
    if legacy.is_file() {
        let pins = read_file(&legacy);
        if !pins.is_empty() {
            save(&pins);
            logutil::info("migrated pins.json -> pinned.json");
        }
        return pins;
    }
    Vec::new()
}

/// Windows Quick Launch + TaskBar pinned `.lnk` (even when `pinned.json` is empty).
pub fn load_windows_taskbar_pins() -> Vec<Pin> {
    let mut dirs = Vec::new();
    if let Some(pinned) = known_folders::user_pinned() {
        dirs.push(pinned.join("TaskBar"));
    }
    if let Some(quick) = known_folders::quick_launch() {
        dirs.push(quick);
    }
    let mut pins = Vec::new();
    for dir in &dirs {
        collect_lnk_pins(dir, &mut pins);
    }
    if pins.is_empty() {
        logutil::info("quick access: no .lnk in Quick Launch / User Pinned\\TaskBar");
    } else {
        logutil::info(&format!("quick access: {} Windows pinned shortcuts", pins.len()));
    }
    pins
}

fn collect_lnk_pins(dir: &Path, pins: &mut Vec<Pin>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if !is_lnk {
            continue;
        }
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Pinned".into());
        let pin = Pin {
            path: path.to_string_lossy().into_owned(),
            title,
        };
        if pins.iter().any(|existing| pin_same(existing, &pin)) {
            continue;
        }
        pins.push(pin);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn merge_pin_lists(system: Vec<Pin>, user: Vec<Pin>) -> Vec<Pin> {
    let mut out = system;
    for pin in user {
        if out.iter().any(|existing| pin_same(existing, &pin)) {
            continue;
        }
        out.push(pin);
    }
    dedupe_pins(out)
}

pub fn dedupe_pins(pins: Vec<Pin>) -> Vec<Pin> {
    let mut out = Vec::new();
    for pin in pins {
        if out.iter().any(|existing| pin_same(existing, &pin)) {
            continue;
        }
        out.push(pin);
    }
    out
}

fn is_test_poison_pin(pin: &Pin) -> bool {
    pin.path.eq_ignore_ascii_case(r"C:\Desktop\App.lnk")
}

fn is_lnk_path(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

fn pin_same(a: &Pin, b: &Pin) -> bool {
    if a.path.eq_ignore_ascii_case(&b.path) {
        return true;
    }
    // Distinct .lnk files stay distinct (Chrome PWAs share chrome_proxy.exe).
    if is_lnk_path(&a.path) && is_lnk_path(&b.path) {
        return false;
    }
    paths_match(&a.path, &b.path) || canonical_pin_key(&a.path) == canonical_pin_key(&b.path)
}

fn is_pwa_host_exe(path: &str) -> bool {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| {
            stem.eq_ignore_ascii_case("chrome_proxy") || stem.eq_ignore_ascii_case("msedge_proxy")
        })
}

fn titles_overlap(pin_title: &str, window_title: &str) -> bool {
    let a = pin_title.trim().to_lowercase();
    let b = window_title.trim().to_lowercase();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    b.contains(&a) || a.contains(&b)
}

pub fn pin_matches_task(pin_path: &str, pin_title: &str, exe_path: &str, window_title: &str) -> bool {
    if is_lnk_path(pin_path) && is_lnk_path(exe_path) {
        return pin_path.eq_ignore_ascii_case(exe_path);
    }
    if !paths_match(pin_path, exe_path) {
        return false;
    }
    if is_pwa_host_exe(&canonical_pin_key(pin_path)) {
        return titles_overlap(pin_title, window_title);
    }
    true
}

/// A shortcut's target, kept this long: the bar matches every pin with every window each
/// frame — resolving the `.lnk` (COM, a file read) each time cost ~20 ms a frame.
const LNK_CACHE_FOR: std::time::Duration = std::time::Duration::from_secs(60);

fn canonical_pin_key(path: &str) -> String {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::Instant;
    static RESOLVED: Mutex<Option<HashMap<String, (Instant, String)>>> = Mutex::new(None);
    let p = Path::new(path);
    let is_lnk = p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    if !is_lnk {
        return path.to_lowercase();
    }
    if let Some(key) = RESOLVED
        .lock()
        .ok()
        .and_then(|cache| cache.as_ref()?.get(path).filter(|(at, _)| at.elapsed() < LNK_CACHE_FOR).map(|(_, key)| key.clone()))
    {
        return key;
    }
    let key = crate::icons::resolve_lnk_target(p)
        .map(|t| t.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
        .to_lowercase();
    if let Ok(mut cache) = RESOLVED.lock() {
        let cache = cache.get_or_insert_with(HashMap::new);
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(path.to_string(), (Instant::now(), key.clone()));
    }
    key
}

pub fn reorder(pins: &mut Vec<Pin>, from: usize, to: usize) {
    apply_reorder(pins, from, to);
    save(pins);
}

pub fn apply_reorder(pins: &mut Vec<Pin>, from: usize, to: usize) {
    if from == to || from >= pins.len() || to >= pins.len() {
        return;
    }
    let item = pins.remove(from);
    pins.insert(to, item);
}

fn read_file(path: &Path) -> Vec<Pin> {
    match fs::read_to_string(path) {
        Ok(text) => match from_json(&text) {
            Ok(pins) => pins,
            Err(err) => {
                logutil::error(&format!("{} parse: {err}", path.display()));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

pub fn save(pins: &[Pin]) {
    if cfg!(test) {
        return;
    }
    let path = pins_path();
    match to_json(pins) {
        Ok(text) => {
            if let Err(err) = fs::write(&path, text) {
                logutil::error(&format!("pinned.json write: {err}"));
            }
        }
        Err(err) => logutil::error(&format!("pinned.json encode: {err}")),
    }
}

pub fn to_json(pins: &[Pin]) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(pins)
}

pub fn from_json(text: &str) -> Result<Vec<Pin>, serde_json::Error> {
    serde_json::from_str(text)
}

pub fn toggle(pins: &mut Vec<Pin>, path: String, title: String) -> bool {
    let pinned = apply_toggle(pins, path, title);
    save(pins);
    pinned
}

/// Pin a dropped desktop shortcut / exe (no-op if already pinned).
pub fn pin_from_path(pins: &mut Vec<Pin>, path: &str) -> bool {
    if apply_pin_from_path(pins, path) {
        save(pins);
        true
    } else {
        false
    }
}

pub fn apply_pin_from_path(pins: &mut Vec<Pin>, path: &str) -> bool {
    let Some((path, title)) = crate::bar_logic::pin_candidate_from_path(path) else {
        return false;
    };
    let candidate = Pin {
        path: path.clone(),
        title: title.clone(),
    };
    if pins.iter().any(|pin| pin_same(pin, &candidate)) {
        return false;
    }
    pins.push(Pin { path, title });
    true
}

pub fn is_pinned(pins: &[Pin], path: &str) -> bool {
    let candidate = Pin {
        path: path.to_string(),
        title: String::new(),
    };
    pins.iter().any(|pin| pin_same(pin, &candidate))
}

pub fn apply_toggle(pins: &mut Vec<Pin>, path: String, title: String) -> bool {
    if path.is_empty() {
        return false;
    }
    if let Some(index) = pins.iter().position(|pin| pin_same(pin, &Pin { path: path.clone(), title: title.clone() })) {
        pins.remove(index);
        false
    } else {
        pins.push(Pin { path, title });
        true
    }
}

pub fn paths_match(pin_path: &str, running_exe: &str) -> bool {
    if pin_path.is_empty() || running_exe.is_empty() {
        return false;
    }
    let pin_key = canonical_pin_key(pin_path);
    let run_key = canonical_pin_key(running_exe);
    if pin_key.eq_ignore_ascii_case(&run_key) {
        return true;
    }
    let pin_stem = Path::new(&pin_key).file_stem().and_then(|s| s.to_str());
    let exe_stem = Path::new(&run_key).file_stem().and_then(|s| s.to_str());
    matches!((pin_stem, exe_stem), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_json_roundtrip() {
        let pins = vec![
            Pin {
                path: r"C:\Windows\System32\notepad.exe".into(),
                title: "Notepad".into(),
            },
            Pin {
                path: r"C:\Users\me\Desktop\Code.lnk".into(),
                title: "VS Code".into(),
            },
        ];
        let json = to_json(&pins).expect("encode");
        assert!(json.contains("notepad.exe"));
        assert!(json.contains("path"));
        let parsed = from_json(&json).expect("decode");
        assert_eq!(parsed, pins);
    }

    #[test]
    fn pinned_json_accepts_legacy_exe_key() {
        let parsed = from_json(r#"[{"exe":"C:\\Windows\\notepad.exe","title":"Notepad"}]"#)
            .expect("alias");
        assert_eq!(parsed[0].path, r"C:\Windows\notepad.exe");
    }

    #[test]
    fn pinned_json_empty_array() {
        assert!(from_json("[]").expect("empty").is_empty());
    }

    #[test]
    fn toggle_pins_and_unpins() {
        let mut pins = Vec::new();
        assert!(apply_toggle(
            &mut pins,
            r"C:\Windows\notepad.exe".into(),
            "Notepad".into()
        ));
        assert_eq!(pins.len(), 1);
        assert!(!apply_toggle(
            &mut pins,
            r"C:\Start\Notepad.lnk".into(),
            "Notepad".into()
        ));
        assert!(pins.is_empty());
    }

    #[test]
    fn paths_match_lnk_to_exe_stem() {
        assert!(paths_match(
            r"C:\Start\Programs\Notepad.lnk",
            r"C:\Windows\System32\notepad.exe"
        ));
        assert!(!paths_match(
            r"C:\Start\Programs\Paint.lnk",
            r"C:\Windows\notepad.exe"
        ));
    }

    #[test]
    fn load_merges_windows_and_user_without_panic() {
        let _pins = load();
    }

    #[test]
    fn merge_keeps_windows_pins_then_user_extras() {
        let system = vec![Pin {
            path: r"C:\QuickLaunch\Edge.lnk".into(),
            title: "Edge".into(),
        }];
        let user = vec![
            Pin {
                path: r"C:\QuickLaunch\Edge.lnk".into(),
                title: "Edge".into(),
            },
            Pin {
                path: r"C:\Apps\Code.exe".into(),
                title: "Code".into(),
            },
        ];
        let merged = merge_pin_lists(system, user);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].title, "Edge");
        assert_eq!(merged[1].title, "Code");
    }

    #[test]
    fn apply_reorder_moves_without_wrap() {
        let mut pins = vec![
            Pin { path: "a".into(), title: "A".into() },
            Pin { path: "b".into(), title: "B".into() },
            Pin { path: "c".into(), title: "C".into() },
        ];
        apply_reorder(&mut pins, 0, 2);
        assert_eq!(pins[0].path, "b");
        assert_eq!(pins[2].path, "a");
        apply_reorder(&mut pins, 9, 0);
        assert_eq!(pins.len(), 3);
    }

    #[test]
    fn distinct_lnk_pins_are_kept() {
        let mut pins = Vec::new();
        assert!(apply_pin_from_path(&mut pins, r"C:\Desktop\Tailscale.lnk"));
        assert!(apply_pin_from_path(&mut pins, r"C:\Desktop\ComfyUI.lnk"));
        assert_eq!(pins.len(), 2);
    }

    #[test]
    fn pwa_host_matches_by_window_title() {
        let proxy = r"C:\Program Files\Google\Chrome\Application\chrome_proxy.exe";
        assert!(pin_matches_task(proxy, "Tailscale", proxy, "Tailscale"));
        assert!(!pin_matches_task(proxy, "Tailscale", proxy, "ComfyUI"));
    }

    #[test]
    fn pin_from_path_rejects_non_exec() {
        let mut pins = Vec::new();
        assert!(!apply_pin_from_path(&mut pins, r"C:\notes.txt"));
        assert!(apply_pin_from_path(&mut pins, r"C:\Desktop\App.lnk"));
        assert!(!apply_pin_from_path(&mut pins, r"C:\Desktop\App.lnk"));
        assert_eq!(pins.len(), 1);
    }

    #[test]
    fn poison_test_pin_is_detected() {
        assert!(is_test_poison_pin(&Pin {
            path: r"C:\Desktop\App.lnk".into(),
            title: "App".into(),
        }));
        assert!(!is_test_poison_pin(&Pin {
            path: r"C:\Windows\explorer.exe".into(),
            title: "Explorer".into(),
        }));
    }
}
