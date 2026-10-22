use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use image::RgbaImage;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::{
    IEnumShellItems, IShellItem, IShellLinkW, BHID_EnumItems, FOLDERID_AppsFolder,
    KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
    SLGP_RAWPATH, ShellLink,
};

use crate::bar_logic;
use crate::icons;
use crate::known_folders;
use crate::logutil;

const ICON_PX: i32 = bar_logic::LAUNCHER_ICON_DIP as i32;
const LNK_EXTENSION: &str = "lnk";
const MAX_APPS_FOLDER_ITEMS: usize = 500;

/// First-level folder under Start Menu\\Programs, or [`ROOT_GROUP`] for loose .lnk files.
pub const ROOT_GROUP: &str = "Programs";
/// Store / UWP / packaged apps from `FOLDERID_AppsFolder`.
pub const APPS_GROUP: &str = "Apps";

#[derive(Clone)]
pub struct StartItem {
    pub name: String,
    pub lnk_path: PathBuf,
    pub icon_path: PathBuf,
    pub _target_path: String,
    pub _arguments: String,
    pub _working_dir: String,
}

#[derive(Clone)]
pub struct StartGroup {
    pub name: String,
    pub items: Vec<StartItem>,
}

pub fn load() -> Vec<StartGroup> {
    let mut pairs = Vec::new();
    for root in start_menu_roots() {
        if root.is_dir() {
            collect_lnk_files(&root, &root, &mut pairs);
        }
    }
    collect_apps_folder(&mut pairs);
    let groups = assemble_groups(pairs);
    let total: usize = groups.iter().map(|g| g.items.len()).sum();
    logutil::info(&format!(
        "catalog loaded: {} groups, {} shortcuts",
        groups.len(),
        total
    ));
    groups
}

/// Group name from the first folder under `programs_root`. Root-level .lnk → [`ROOT_GROUP`].
pub fn group_name_for(programs_root: &Path, lnk: &Path) -> String {
    let Ok(relative) = lnk.strip_prefix(programs_root) else {
        return ROOT_GROUP.to_string();
    };
    let mut parts = relative.iter();
    let first = parts.next();
    let has_nested = parts.next().is_some();
    match (first, has_nested) {
        (Some(folder), true) => folder.to_string_lossy().into_owned(),
        _ => ROOT_GROUP.to_string(),
    }
}

pub fn assemble_groups(pairs: Vec<(String, StartItem)>) -> Vec<StartGroup> {
    let mut map: BTreeMap<String, Vec<StartItem>> = BTreeMap::new();
    for (group, item) in pairs {
        let list = map.entry(group).or_default();
        if list.iter().any(|existing| existing.lnk_path == item.lnk_path) {
            continue;
        }
        list.push(item);
    }

    let mut root = None;
    let mut others = Vec::new();
    for (name, mut items) in map {
        items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let group = StartGroup { name, items };
        if group.name == ROOT_GROUP {
            root = Some(group);
        } else {
            others.push(group);
        }
    }
    others.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let mut groups = Vec::new();
    if let Some(root) = root {
        groups.push(root);
    }
    groups.extend(others);
    groups
}

/// Start search: ranked fuzzy match, also from the other keyboard layout (`launcher.rs`).
pub fn name_matches_query(name: &str, query: &str) -> bool {
    crate::launcher::score(name, query).is_some()
}

fn start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for root in [known_folders::programs(), known_folders::common_programs()] {
        if let Some(path) = root {
            if !roots.iter().any(|existing| existing == &path) {
                roots.push(path);
            }
        }
    }
    if roots.is_empty() {
        logutil::error("SHGetKnownFolderPath returned no Start Menu\\Programs roots");
    }
    roots
}

fn collect_apps_folder(pairs: &mut Vec<(String, StartItem)>) {
    let mut seen_names: HashSet<String> = pairs
        .iter()
        .map(|(_, item)| item.name.to_lowercase())
        .collect();
    let before = pairs.len();
    unsafe {
        let Ok(folder) =
            SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
        else {
            logutil::info("catalog: AppsFolder unavailable");
            return;
        };
        let Ok(enumerator) = folder.BindToHandler(None, &BHID_EnumItems) else {
            logutil::info("catalog: AppsFolder BindToHandler failed");
            return;
        };
        let enumerator: IEnumShellItems = enumerator;
        loop {
            if pairs.len() - before >= MAX_APPS_FOLDER_ITEMS {
                break;
            }
            let mut slot: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if enumerator
                .Next(&mut slot, Some(&mut fetched as *mut u32))
                .is_err()
                || fetched == 0
            {
                break;
            }
            let Some(item) = slot[0].take() else {
                break;
            };
            let Some(name) = shell_display_name(&item, SIGDN_NORMALDISPLAY) else {
                continue;
            };
            let key = name.to_lowercase();
            if seen_names.contains(&key) {
                continue;
            }
            let Some(launch) = apps_folder_launch_path(&item) else {
                continue;
            };
            let lnk_path = PathBuf::from(&launch);
            let icon_path = cache_file_for(&lnk_path, &lnk_path);
            seen_names.insert(key);
            pairs.push((
                APPS_GROUP.to_string(),
                StartItem {
                    name,
                    lnk_path,
                    icon_path,
                    _target_path: launch,
                    _arguments: String::new(),
                    _working_dir: String::new(),
                },
            ));
        }
    }
    let added = pairs.len().saturating_sub(before);
    if added > 0 {
        logutil::info(&format!("catalog: AppsFolder added {added} apps"));
    }
}

fn apps_folder_launch_path(item: &IShellItem) -> Option<String> {
    // `SIGDN_DESKTOPABSOLUTEPARSING` yields the bare AUMID for AppsFolder items — not
    // launchable and not parseable from the desktop root, so the prefix is always added.
    let relative = shell_display_name(item, SIGDN_PARENTRELATIVEPARSING)?;
    if relative.is_empty() {
        return None;
    }
    Some(format!("shell:AppsFolder\\{relative}"))
}

fn shell_display_name(item: &IShellItem, kind: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    unsafe {
        let pw = item.GetDisplayName(kind).ok()?;
        let ptr = pw.0;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(Some(ptr.cast()));
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }
}

fn collect_lnk_files(programs_root: &Path, dir: &Path, pairs: &mut Vec<(String, StartItem)>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) => {
            logutil::error(&format!("read_dir {}: {err}", dir.display()));
            return;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lnk_files(programs_root, &path, pairs);
            continue;
        }
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(LNK_EXTENSION));
        if !is_lnk {
            continue;
        }
        match resolve_lnk(&path) {
            Ok(item) => {
                let group = group_name_for(programs_root, &path);
                pairs.push((group, item));
            }
            Err(err) => logutil::error(&format!("lnk {}: {err}", path.display())),
        }
    }
}

fn resolve_lnk(lnk: &Path) -> windows::core::Result<StartItem> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let persist: IPersistFile = link.cast()?;
        let wide = wide_null(lnk);
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ)?;

        let mut path_buf = [0u16; MAX_PATH as usize];
        let _ = link.GetPath(&mut path_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
        let target_path = utf16_to_string(&path_buf);

        let mut arg_buf = [0u16; MAX_PATH as usize];
        let _ = link.GetArguments(&mut arg_buf);
        let arguments = utf16_to_string(&arg_buf);

        let mut dir_buf = [0u16; MAX_PATH as usize];
        let _ = link.GetWorkingDirectory(&mut dir_buf);
        let working_dir = utf16_to_string(&dir_buf);

        let name = lnk
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Shortcut")
            .to_string();

        let icon_source = if target_path.is_empty() {
            lnk.to_path_buf()
        } else {
            PathBuf::from(&target_path)
        };
        // Cache path only — PNG extraction runs off the UI thread.
        let icon_path = cache_file_for(&icon_source, lnk);

        Ok(StartItem {
            name,
            lnk_path: lnk.to_path_buf(),
            icon_path,
            _target_path: target_path,
            _arguments: arguments,
            _working_dir: working_dir,
        })
    }
}

/// Ensure the launcher PNG cache exists for this shortcut (safe off the UI thread).
pub fn ensure_icon_cached(item: &StartItem) -> Option<PathBuf> {
    let source = if item._target_path.is_empty() {
        item.lnk_path.clone()
    } else {
        PathBuf::from(&item._target_path)
    };
    let path = extract_and_cache_icon(&source, &item.lnk_path);
    if path.is_file() && png_has_visible_pixels(&path) {
        Some(path)
    } else {
        None
    }
}

/// Paths whose extract already failed this process — skip retry + ERROR spam (J1).
fn failed_icon_cache() -> &'static Mutex<HashSet<PathBuf>> {
    static FAILED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    FAILED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn extract_and_cache_icon(source: &Path, lnk: &Path) -> PathBuf {
    let cache_path = cache_file_for(source, lnk);
    if cache_path.is_file() && png_has_visible_pixels(&cache_path) {
        return cache_path;
    }
    if failed_icon_cache()
        .lock()
        .map(|failed| failed.contains(&cache_path))
        .unwrap_or(false)
    {
        return cache_path;
    }
    let _ = fs::remove_file(&cache_path);

    match extract_icon_png(source, lnk, &cache_path) {
        Ok(()) => {
            if let Ok(mut failed) = failed_icon_cache().lock() {
                failed.remove(&cache_path);
            }
            cache_path
        }
        Err(err) => {
            if let Ok(mut failed) = failed_icon_cache().lock() {
                if failed.insert(cache_path.clone()) {
                    logutil::info(&format!("icon cache miss {}: {err}", lnk.display()));
                }
            }
            cache_path
        }
    }
}

fn png_has_visible_pixels(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let Ok(image) = image::load_from_memory(&bytes) else {
        return false;
    };
    icons::pixels_visible(image.to_rgba8().as_raw())
}

fn cache_file_for(source: &Path, lnk: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    lnk.hash(&mut hasher);
    2u32.hash(&mut hasher);
    if let Ok(meta) = fs::metadata(lnk) {
        if let Ok(modified) = meta.modified() {
            modified.hash(&mut hasher);
        }
    }
    logutil::icon_cache_dir().join(format!("{:016x}.png", hasher.finish()))
}

fn extract_icon_png(source: &Path, lnk: &Path, dest: &Path) -> windows::core::Result<()> {
    let pixels = icons::rgba_from_path(lnk, ICON_PX)
        .or_else(|| icons::rgba_from_path(source, ICON_PX))
        .ok_or_else(windows::core::Error::from_win32)?;
    let image = RgbaImage::from_raw(ICON_PX as u32, ICON_PX as u32, pixels)
        .ok_or_else(windows::core::Error::from_win32)?;
    image
        .save(dest)
        .map_err(|_| windows::core::Error::from_win32())?;
    Ok(())
}

fn wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn utf16_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn empty_query_matches_all() {
        assert!(name_matches_query("Notepad", ""));
        assert!(name_matches_query("Notepad", "   "));
    }

    #[test]
    fn substring_is_case_insensitive() {
        assert!(name_matches_query("Visual Studio Code", "studio"));
        assert!(name_matches_query("Visual Studio Code", "CODE"));
        assert!(!name_matches_query("Notepad", "excel"));
    }

    #[test]
    fn unicode_names() {
        assert!(name_matches_query("Калькулятор", "кальк"));
        assert!(name_matches_query("Калькулятор", "  КАЛЬК "));
        assert!(name_matches_query("Їжак і Ґанок", "їжак"));
        assert!(name_matches_query("їжак і ґанок", "ҐАНОК"));
        assert!(!name_matches_query("Калькулятор", "notepad"));
    }

    #[test]
    fn first_level_folder_is_group() {
        let root = Path::new(r"C:\Start\Programs");
        assert_eq!(
            group_name_for(root, Path::new(r"C:\Start\Programs\Notepad.lnk")),
            ROOT_GROUP
        );
        assert_eq!(
            group_name_for(root, Path::new(r"C:\Start\Programs\Accessories\Paint.lnk")),
            "Accessories"
        );
        assert_eq!(
            group_name_for(
                root,
                Path::new(r"C:\Start\Programs\Accessories\System\cmd.lnk")
            ),
            "Accessories"
        );
    }

    #[test]
    fn assemble_groups_root_first_then_az() {
        let pairs = vec![
            dummy_pair("Z Tools", "Zed"),
            dummy_pair(ROOT_GROUP, "Notepad"),
            dummy_pair("Accessories", "Paint"),
            dummy_pair("Accessories", "WordPad"),
        ];
        let groups = assemble_groups(pairs);
        let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec![ROOT_GROUP, "Accessories", "Z Tools"]);
        assert_eq!(
            groups[1]
                .items
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Paint", "WordPad"]
        );
    }

    #[test]
    fn assemble_groups_dedupes_same_lnk_path() {
        let path = PathBuf::from(r"C:\Start\Programs\Notepad.lnk");
        let pairs = vec![
            (
                ROOT_GROUP.to_string(),
                dummy_item("Notepad", path.clone()),
            ),
            (ROOT_GROUP.to_string(), dummy_item("Notepad", path)),
        ];
        let groups = assemble_groups(pairs);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items.len(), 1);
    }

    fn dummy_pair(group: &str, name: &str) -> (String, StartItem) {
        (
            group.to_string(),
            dummy_item(name, PathBuf::from(format!(r"C:\Start\Programs\{name}.lnk"))),
        )
    }

    fn dummy_item(name: &str, lnk_path: PathBuf) -> StartItem {
        StartItem {
            name: name.to_string(),
            lnk_path,
            icon_path: PathBuf::new(),
            _target_path: String::new(),
            _arguments: String::new(),
            _working_dir: String::new(),
        }
    }
}
