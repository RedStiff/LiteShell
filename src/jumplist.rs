//! Recent documents for a task-button menu.
//!
//! Apps publish the Recent category through `ICustomDestinationList`. The shell
//! reads that category with `IApplicationDocumentLists`, keyed by the window or
//! shortcut AppUserModelID, then by the executable path.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::Common::IObjectArray;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{
    IApplicationDestinations, IApplicationDocumentLists, IShellItem, IShellLinkW, ADLT_FREQUENT,
    ADLT_RECENT, ApplicationDestinations, ApplicationDocumentLists, FOLDERID_Recent,
    SHCreateItemFromParsingName, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY, SIGDN_URL, ShellLink,
};

pub const RECENT_LIMIT: u32 = 8;

const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentItem {
    pub label: String,
    pub target: String,
}

pub fn recent_for_task(hwnd: isize, path: &str) -> Vec<RecentItem> {
    let explicit = app_id_from_window(hwnd).or_else(|| app_id_from_link(path));
    let exe = resolved_exe(path);
    let candidates = app_id_candidates(explicit.as_deref(), &exe, path);
    let mut items = Vec::new();
    for app_id in &candidates {
        let found = recent_for_app_id(app_id).unwrap_or_default();
        merge_recent(&mut items, found, &exe, path);
        if items.len() >= RECENT_LIMIT as usize {
            return items;
        }
    }
    if items.is_empty() {
        merge_recent(
            &mut items,
            recent_from_shell_folder(&candidates, &exe),
            &exe,
            path,
        );
    }
    items
}

/// Remove a recent destination for the app (partial jump-list write via
/// `IApplicationDestinations`, not a full `ICustomDestinationList` commit).
pub fn remove_recent(app_path: &str, target: &str) -> bool {
    let exe = resolved_exe(app_path);
    let candidates = app_id_candidates(None, &exe, app_path);
    let Ok(item) = (unsafe {
        let wide = wide_null(target);
        SHCreateItemFromParsingName::<_, _, IShellItem>(
            PCWSTR(wide.as_ptr()),
            None::<&windows::Win32::System::Com::IBindCtx>,
        )
    }) else {
        return false;
    };
    let Ok(destinations) = (unsafe {
        CoCreateInstance::<_, IApplicationDestinations>(
            &ApplicationDestinations,
            None,
            CLSCTX_INPROC_SERVER,
        )
    }) else {
        return false;
    };
    let Ok(unknown) = item.cast::<windows::core::IUnknown>() else {
        return false;
    };
    for app_id in &candidates {
        let wide = wide_null(app_id);
        let _ = unsafe { destinations.SetAppID(PCWSTR(wide.as_ptr())) };
        if unsafe { destinations.RemoveDestination(&unknown) }.is_ok() {
            return true;
        }
    }
    // Last resort: remove without a specific AppID.
    unsafe { destinations.RemoveDestination(&unknown) }.is_ok()
}

pub fn app_id_candidates(explicit: Option<&str>, exe_path: &str, link_path: &str) -> Vec<String> {
    let mut ids = Vec::new();
    push_id(&mut ids, explicit.unwrap_or(""));
    push_id(&mut ids, exe_path);
    push_id(&mut ids, link_path);
    if let Some(name) = Path::new(exe_path).file_name() {
        push_id(&mut ids, &name.to_string_lossy());
    }
    if let Some(stem) = Path::new(exe_path).file_stem() {
        push_id(&mut ids, &stem.to_string_lossy());
    }
    ids
}

fn merge_recent(into: &mut Vec<RecentItem>, extra: Vec<RecentItem>, exe: &str, path: &str) {
    for item in extra {
        if same_path(&item.target, exe) || same_path(&item.target, path) {
            continue;
        }
        if into
            .iter()
            .any(|existing| same_path(&existing.target, &item.target))
        {
            continue;
        }
        into.push(item);
        if into.len() >= RECENT_LIMIT as usize {
            break;
        }
    }
}

pub fn recent_label(target: &str, display: &str) -> String {
    let target = target.trim();
    let display = display.trim();
    if !target.contains("://") {
        if let Some(name) = Path::new(target).file_name() {
            let name = name.to_string_lossy();
            if !name.is_empty() {
                return truncate_label(&name);
            }
        }
    }
    if !display.is_empty() && !display.contains("://") {
        return truncate_label(display);
    }
    if let Some(short) = short_location(target).or_else(|| short_location(display)) {
        return short;
    }
    if !display.is_empty() {
        truncate_label(display)
    } else {
        truncate_label(target)
    }
}

/// A document path opens itself. A program path yields to a URL or file argument.
pub fn launch_target(path: &str, args: &str) -> String {
    let path = path.trim();
    let args = args.trim().trim_matches('"');
    if !path.is_empty() && !is_program(path) {
        return path.to_string();
    }
    if is_document_arg(args) {
        return args.to_string();
    }
    path.to_string()
}

fn recent_for_app_id(app_id: &str) -> windows::core::Result<Vec<RecentItem>> {
    unsafe {
        let lists: IApplicationDocumentLists =
            CoCreateInstance(&ApplicationDocumentLists, None, CLSCTX_INPROC_SERVER)?;
        let wide = wide_null(app_id);
        lists.SetAppID(PCWSTR(wide.as_ptr()))?;
        let mut items = Vec::new();
        for list_type in [ADLT_RECENT, ADLT_FREQUENT] {
            let Ok(array) = lists.GetList::<IObjectArray>(list_type, RECENT_LIMIT) else {
                continue;
            };
            let count = array.GetCount().unwrap_or(0).min(RECENT_LIMIT);
            for index in 0..count {
                let Some(item) = item_at(&array, index) else {
                    continue;
                };
                if items
                    .iter()
                    .any(|existing: &RecentItem| same_path(&existing.target, &item.target))
                {
                    continue;
                }
                items.push(item);
                if items.len() >= RECENT_LIMIT as usize {
                    break;
                }
            }
            if items.len() >= RECENT_LIMIT as usize {
                break;
            }
        }
        Ok(items)
    }
}

/// Fallback when AppID lists are empty: Recent folder .lnk whose AppUserModelID matches.
fn recent_from_shell_folder(app_ids: &[String], exe: &str) -> Vec<RecentItem> {
    let Some(folder) = crate::known_folders::known_folder(&FOLDERID_Recent) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return Vec::new();
    };
    let exe_name = Path::new(exe)
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mut scored: Vec<(u64, RecentItem)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(ext) = path.extension() else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("lnk") {
            continue;
        }
        let path_str = path.to_string_lossy();
        let Some(item) = item_from_recent_link(path_str.as_ref(), app_ids, &exe_name) else {
            continue;
        };
        let mtime = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|dur| dur.as_secs())
            .unwrap_or(0);
        scored.push((mtime, item));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    scored
        .into_iter()
        .map(|(_, item)| item)
        .take(RECENT_LIMIT as usize)
        .collect()
}

fn item_from_recent_link(path: &str, app_ids: &[String], exe_name: &str) -> Option<RecentItem> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide = wide_null(path);
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        if let Ok(store) = link.cast::<IPropertyStore>() {
            if let Some(id) = prop_string(&store) {
                let matched = app_ids.iter().any(|candidate| same_path(candidate, &id));
                if !matched {
                    return None;
                }
            } else if !exe_name.is_empty() {
                // No AppID on the shortcut — keep only links that launch this exe.
                let link_path = link_string(|buf| link.GetPath(buf, std::ptr::null_mut(), 0));
                let link_exe = Path::new(&link_path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if link_exe != *exe_name {
                    return None;
                }
            }
        }
        item_from_link(&link)
    }
}

fn item_at(array: &IObjectArray, index: u32) -> Option<RecentItem> {
    unsafe {
        if let Ok(item) = array.GetAt::<IShellItem>(index) {
            return item_from_shell(&item);
        }
        let link = array.GetAt::<IShellLinkW>(index).ok()?;
        item_from_link(&link)
    }
}

fn item_from_shell(item: &IShellItem) -> Option<RecentItem> {
    let display = shell_name(item, SIGDN_NORMALDISPLAY).unwrap_or_default();
    let target = shell_name(item, SIGDN_FILESYSPATH).or_else(|| shell_name(item, SIGDN_URL))?;
    let label = recent_label(&target, &display);
    if label.is_empty() || target.is_empty() {
        None
    } else {
        Some(RecentItem { label, target })
    }
}

fn item_from_link(link: &IShellLinkW) -> Option<RecentItem> {
    let path = link_string(|buf| unsafe { link.GetPath(buf, std::ptr::null_mut(), 0) });
    let args = link_string(|buf| unsafe { link.GetArguments(buf) });
    let description = link_string(|buf| unsafe { link.GetDescription(buf) });
    let target = launch_target(&path, &args);
    let label = recent_label(&target, &description);
    if label.is_empty() || target.is_empty() {
        None
    } else {
        Some(RecentItem { label, target })
    }
}

fn shell_name(item: &IShellItem, kind: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    unsafe {
        let pw = item.GetDisplayName(kind).ok()?;
        let text = take_pwstr(pw);
        if text.is_empty() { None } else { Some(text) }
    }
}

pub(crate) fn app_id_from_window(hwnd: isize) -> Option<String> {
    if hwnd == 0 {
        return None;
    }
    unsafe {
        let store: IPropertyStore =
            SHGetPropertyStoreForWindow(HWND(hwnd as *mut c_void)).ok()?;
        prop_string(&store)
    }
}

fn app_id_from_link(path: &str) -> Option<String> {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide = wide_null(path);
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let store: IPropertyStore = link.cast().ok()?;
        prop_string(&store)
    }
}

fn prop_string(store: &IPropertyStore) -> Option<String> {
    unsafe {
        let mut value = store.GetValue(&PKEY_APP_USER_MODEL_ID).ok()?;
        let text = PropVariantToStringAlloc(&value)
            .ok()
            .map(take_pwstr)
            .filter(|text| !text.is_empty());
        let _ = PropVariantClear(&mut value);
        text
    }
}

fn resolved_exe(path: &str) -> String {
    if path.to_ascii_lowercase().ends_with(".lnk") {
        crate::icons::resolve_lnk_target(Path::new(path))
            .map(|target| target.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string())
    } else {
        path.to_string()
    }
}

fn link_string(read: impl FnOnce(&mut [u16]) -> windows::core::Result<()>) -> String {
    let mut buf = [0u16; 1024];
    if read(&mut buf).is_err() {
        return String::new();
    }
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn take_pwstr(pw: PWSTR) -> String {
    let ptr = pw.0;
    if ptr.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(Some(ptr.cast()));
        text
    }
}

fn push_id(ids: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if ids.iter().any(|id| same_path(id, trimmed)) {
        return;
    }
    ids.push(trimmed.to_string());
}

fn same_path(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

fn is_program(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".exe") || lower.ends_with(".lnk")
}

const LABEL_CHARS: usize = 42;

fn truncate_label(text: &str) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(LABEL_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn short_location(raw: &str) -> Option<String> {
    let start = raw.find("https://").or_else(|| raw.find("http://"))?;
    let rest = raw[start..].split_once("://")?.1;
    let without_query = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = without_query.split_once('/').unwrap_or((without_query, ""));
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() {
        return None;
    }
    let page = path.rsplit('/').find(|part| !part.is_empty());
    let label = match page {
        Some(page) => format!("{host} — {page}"),
        None => host.to_string(),
    };
    Some(truncate_label(&label))
}

fn is_document_arg(args: &str) -> bool {
    args.starts_with("http://")
        || args.starts_with("https://")
        || args.contains('\\')
        || args.contains('/')
}

fn wide_null(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_uses_file_name_then_display() {
        assert_eq!(
            recent_label(r"C:\Users\me\Docs\notes.txt", "Notes"),
            "notes.txt"
        );
        assert_eq!(recent_label("https://example.com/a", "Example"), "Example");
        assert_eq!(recent_label("", "Readme"), "Readme");
        assert_eq!(
            recent_label(
                "microsoft-edge:https://www.bing.com/search?q=hi",
                "microsoft-edge:https://www.bing.com/search?q=hi"
            ),
            "bing.com — search"
        );
    }

    #[test]
    fn candidates_prefer_explicit_id_without_duplicates() {
        let ids = app_id_candidates(
            Some("MSEdge"),
            r"C:\Program Files\Edge\msedge.exe",
            r"C:\Program Files\Edge\msedge.exe",
        );
        assert_eq!(
            ids,
            vec![
                "MSEdge".to_string(),
                r"C:\Program Files\Edge\msedge.exe".to_string(),
                "msedge.exe".to_string(),
            ]
        );
    }

    #[test]
    fn launch_target_opens_document_not_the_host_exe() {
        assert_eq!(
            launch_target(r"C:\docs\a.txt", ""),
            r"C:\docs\a.txt"
        );
        assert_eq!(
            launch_target(r"C:\chrome.exe", "https://example.com"),
            "https://example.com"
        );
        assert_eq!(launch_target(r"C:\notepad.exe", ""), r"C:\notepad.exe");
    }
}
