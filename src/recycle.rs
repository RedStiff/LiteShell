//! The Recycle Bin in Files, through the bin's own shell folder — no Explorer window:
//! its items (name and folder they came from, when deleted, size), «Відновити»,
//! «Видалити назавжди», «Очистити кошик», and the bin's shell menu.
//!
//! An item's row path is the shell's parsing name for it: the `$R…` file in
//! `X:\$Recycle.Bin\<SID>\` — a real file, so icons, thumbnails and sizes come as for any
//! other. Its display name is the full path it was deleted from. Verbs go to the bin's
//! `IShellFolder` with the items' own IDs (parsing the `$R…` path would give the plain file
//! system item, whose menu has no «Відновити»).

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::{FILETIME, HWND};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, BHID_SFObject, FOLDERID_RecycleBinFolder, IContextMenu, IEnumShellItems,
    IShellFolder, IShellItem, IShellItem2, ILFindLastID, SHEmptyRecycleBinW, SHGetIDListFromObject,
    SHGetKnownFolderItem, SHQueryRecycleBinW, CMF_NORMAL, CMINVOKECOMMANDINFO, KF_FLAG_DEFAULT,
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHQUERYRBINFO,
    SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, SW_SHOWNORMAL};

use windows::Win32::System::SystemServices::SFGAO_FOLDER;

use crate::files::FileEntry;
use crate::loc;
use crate::logutil;

/// The bin as a Files location (`files_cwd`); `files::is_shell_namespace` knows it.
pub const BIN: &str = "shell:RecycleBinFolder";

/// `System.Recycle.DateDeleted`.
const PKEY_DATE_DELETED: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9b174b33_40ff_11d2_a27e_00c04fc30871),
    pid: 3,
};
/// `System.Size` (a deleted folder's too).
const PKEY_SIZE: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0xb725f130_47ef_101a_a5f1_02608c9eebac),
    pid: 12,
};

pub fn is_bin(path: &Path) -> bool {
    path.to_string_lossy().eq_ignore_ascii_case(BIN)
}

/// A row path inside a bin (`X:\$Recycle.Bin\…`): not a place to browse or paste into.
pub fn is_inside_bin(path: &Path) -> bool {
    path.components()
        .nth(1)
        .is_some_and(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("$Recycle.Bin"))
        || path.components().nth(2).is_some_and(|c| {
            c.as_os_str().to_string_lossy().eq_ignore_ascii_case("$Recycle.Bin")
        })
}

/// The folder a bin item was deleted from, and its name there: the display name is the
/// whole original path (`C:\Users\…\Звіт.docx`).
pub fn split_original(display: &str) -> (String, String) {
    let path = Path::new(display);
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => (
            name.to_string_lossy().into_owned(),
            parent.to_string_lossy().into_owned(),
        ),
        _ => (display.to_string(), String::new()),
    }
}

fn bin_item() -> Option<IShellItem> {
    unsafe { SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None).ok() }
}

fn display(item: &IShellItem, kind: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    unsafe {
        let text = item.GetDisplayName(kind).ok()?;
        let out = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        out
    }
}

/// Every item in the bin, with its parsing name (the row path).
fn items() -> Vec<(IShellItem, String)> {
    let mut out = Vec::new();
    let Some(bin) = bin_item() else {
        return out;
    };
    unsafe {
        let Ok(enumerator) = bin.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
            return out;
        };
        loop {
            let mut slot: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if enumerator.Next(&mut slot, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = slot[0].take() else {
                break;
            };
            if let Some(parse) = display(&item, SIGDN_DESKTOPABSOLUTEPARSING) {
                out.push((item, parse));
            }
        }
    }
    out
}

fn filetime_to_system(ft: FILETIME) -> Option<std::time::SystemTime> {
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    // 100 ns since 1601 → since 1970.
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    let since = ticks.checked_sub(UNIX_EPOCH_TICKS)?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_nanos(since.saturating_mul(100)))
}

/// The bin's rows for Files.
pub fn list() -> Vec<FileEntry> {
    items()
        .into_iter()
        .map(|(item, parse)| unsafe {
            let shown = display(&item, SIGDN_NORMALDISPLAY).unwrap_or_else(|| parse.clone());
            let (name, origin) = split_original(&shown);
            let is_dir = item.GetAttributes(SFGAO_FOLDER).is_ok_and(|a| a.0 & SFGAO_FOLDER.0 != 0);
            let item2 = item.cast::<IShellItem2>().ok();
            let deleted = item2
                .as_ref()
                .and_then(|i| i.GetFileTime(&PKEY_DATE_DELETED).ok())
                .and_then(filetime_to_system);
            let size = item2.as_ref().and_then(|i| i.GetUInt64(&PKEY_SIZE).ok());
            FileEntry {
                name,
                path: PathBuf::from(parse),
                is_dir,
                ejectable: false,
                size: if is_dir { None } else { size },
                modified: deleted,
                created: None,
                origin: Some(origin),
            }
        })
        .collect()
}

/// How many items, and their bytes (`SHQueryRecycleBinW`, all drives).
pub fn count() -> (i64, i64) {
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    match unsafe { SHQueryRecycleBinW(windows::core::PCWSTR::null(), &mut info) } {
        Ok(()) => (info.i64NumItems, info.i64Size),
        Err(_) => (0, 0),
    }
}

/// The bin's shell menu for `paths` (rows of the bin): Відновити, Вирізати, Видалити,
/// Властивості — built from the bin folder and the items' own IDs.
pub fn context_menu(owner: HWND, paths: &[PathBuf]) -> Option<IContextMenu> {
    let wanted: Vec<String> = paths.iter().map(|p| p.to_string_lossy().to_lowercase()).collect();
    let picked: Vec<IShellItem> = items()
        .into_iter()
        .filter(|(_, parse)| wanted.contains(&parse.to_lowercase()))
        .map(|(item, _)| item)
        .collect();
    if picked.is_empty() {
        return None;
    }
    unsafe {
        let folder: IShellFolder = bin_item()?.BindToHandler(None, &BHID_SFObject).ok()?;
        let absolute: Vec<*mut ITEMIDLIST> = picked
            .iter()
            .filter_map(|item| SHGetIDListFromObject(item).ok())
            .collect();
        let children: Vec<*const ITEMIDLIST> = absolute.iter().map(|&p| ILFindLastID(p) as *const _).collect();
        let menu = folder.GetUIObjectOf::<IContextMenu>(owner, &children, None).ok();
        for pidl in absolute {
            CoTaskMemFree(Some(pidl as *const _));
        }
        menu
    }
}

/// Run the bin's `verb` («undelete», «delete») on `paths`; `quiet`: no shell prompt (LiteShell
/// asked already). `true` when it ran.
fn invoke(owner: HWND, paths: &[PathBuf], verb: &str, quiet: bool) -> bool {
    const CMIC_MASK_FLAG_NO_UI: u32 = 0x0000_0400;
    let Some(ctx) = context_menu(owner, paths) else {
        logutil::info(&format!("recycle: no menu for {} item(s)", paths.len()));
        return false;
    };
    let verb_z: Vec<u8> = verb.bytes().chain(std::iter::once(0)).collect();
    unsafe {
        // Some handlers answer a verb only after their menu was built.
        if let Ok(menu) = CreatePopupMenu() {
            let _ = ctx.QueryContextMenu(menu, 0, 1, 0x7fff, CMF_NORMAL);
            let info = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                fMask: if quiet { CMIC_MASK_FLAG_NO_UI } else { 0 },
                hwnd: owner,
                lpVerb: PCSTR(verb_z.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            let done = ctx.InvokeCommand(&info);
            let _ = DestroyMenu(menu);
            logutil::info(&format!("recycle: {verb} {} item(s) → {done:?}", paths.len()));
            return done.is_ok();
        }
    }
    false
}

/// Put `paths` back where they were deleted from.
pub fn restore(owner: HWND, paths: &[PathBuf]) -> bool {
    invoke(owner, paths, "undelete", false)
}

/// Delete `paths` for good, after LiteShell's own question.
pub fn delete_for_good(owner: HWND, paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let question = if paths.len() == 1 {
        loc::t("Видалити цей елемент назавжди?", "Delete this item permanently?").to_string()
    } else {
        format!("{} ({})", loc::t("Видалити ці елементи назавжди?", "Delete these items permanently?"), paths.len())
    };
    if !crate::shell_ops::confirm_owned(Some(owner), &question, loc::t("Кошик", "Recycle Bin")) {
        return false;
    }
    remove_for_good(paths) > 0
}

/// `$I…` beside a `$R…` row: the record of where the item came from.
fn info_file(row: &Path) -> Option<PathBuf> {
    let name = row.file_name()?.to_string_lossy();
    let rest = name.strip_prefix("$R").or_else(|| name.strip_prefix("$r"))?;
    Some(row.with_file_name(format!("$I{rest}")))
}

/// Remove the bin items `paths` (their `$R…` copy and `$I…` record) — the bin's own «delete»
/// verb shows the system's question, whatever the flags. Only `$R…` paths inside a
/// `$Recycle.Bin` are touched. How many went.
pub(crate) fn remove_for_good(paths: &[PathBuf]) -> usize {
    let mut removed = 0;
    for row in paths {
        let Some(info) = info_file(row).filter(|_| is_inside_bin(row)) else {
            logutil::info(&format!("recycle: not a bin item, left: {}", row.display()));
            continue;
        };
        let gone = if row.is_dir() {
            std::fs::remove_dir_all(row)
        } else {
            // A read-only file is deleted as Explorer deletes it.
            if let Ok(meta) = std::fs::metadata(row) {
                let mut perms = meta.permissions();
                if perms.readonly() {
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    let _ = std::fs::set_permissions(row, perms);
                }
            }
            std::fs::remove_file(row)
        };
        match gone {
            Ok(()) => {
                let _ = std::fs::remove_file(&info);
                removed += 1;
            }
            Err(err) => logutil::info(&format!("recycle: delete {}: {err}", row.display())),
        }
    }
    logutil::info(&format!("recycle: deleted for good {removed} of {}", paths.len()));
    if removed > 0 {
        notify_changed(paths);
    }
    removed
}

/// The bin's icon and every view of it (the desktop's, Explorer's) are told it changed.
fn notify_changed(paths: &[PathBuf]) {
    use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_UPDATEDIR, SHCNF_PATHW};
    let mut dirs: Vec<PathBuf> = paths.iter().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
    dirs.dedup();
    unsafe {
        for dir in dirs {
            let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            SHChangeNotify(SHCNE_UPDATEDIR, SHCNF_PATHW, Some(wide.as_ptr().cast()), None);
        }
        // The desktop's bin icon (full / empty) follows its own change notification.
    }
}

/// Empty the whole bin, after LiteShell's own question. `true` when it was emptied.
pub fn empty(owner: HWND) -> bool {
    let (items, bytes) = count();
    if items == 0 {
        return false;
    }
    let question = format!(
        "{} ({}, {})",
        loc::t("Очистити кошик? Усі елементи буде видалено назавжди.", "Empty the Recycle Bin? All items will be deleted permanently."),
        items,
        crate::files::size_label(bytes.max(0) as u64)
    );
    if !crate::shell_ops::confirm_owned(Some(owner), &question, loc::t("Кошик", "Recycle Bin")) {
        return false;
    }
    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    let done = unsafe { SHEmptyRecycleBinW(Some(owner), windows::core::PCWSTR::null(), flags) };
    logutil::info(&format!("recycle: empty {items} item(s) → {done:?}"));
    done.is_ok()
}

/// The menu of rows of the bin, or of its background (`paths` empty: «Очистити кошик»…).
/// `true` when a verb ran (the list is read again).
pub fn show_menu(owner: HWND, paths: &[PathBuf]) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, MF_SEPARATOR, MF_STRING};
    const CMD_RESTORE: u32 = 1;
    const CMD_DELETE: u32 = 2;
    const CMD_EMPTY: u32 = 3;
    const CMD_REFRESH: u32 = 4;
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return false;
        };
        let item = |id: u32, uk: &str, en: &str, enabled: bool| {
            let text: Vec<u16> = loc::t(uk, en).encode_utf16().chain(std::iter::once(0)).collect();
            let flags = if enabled { MF_STRING } else { MF_STRING | windows::Win32::UI::WindowsAndMessaging::MF_GRAYED };
            let _ = AppendMenuW(menu, flags, id as usize, windows::core::PCWSTR(text.as_ptr()));
        };
        if paths.is_empty() {
            item(CMD_EMPTY, "Очистити кошик", "Empty Recycle Bin", count().0 > 0);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
            item(CMD_REFRESH, "Оновити", "Refresh", true);
        } else {
            item(CMD_RESTORE, "Відновити", "Restore", true);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
            item(CMD_DELETE, "Видалити назавжди", "Delete permanently", true);
        }
        let picked = crate::shell_ops::track_shell_menu_at(owner, menu, None, None);
        let _ = DestroyMenu(menu);
        match picked {
            CMD_RESTORE => restore(owner, paths),
            CMD_DELETE => delete_for_good(owner, paths),
            CMD_EMPTY => empty(owner),
            CMD_REFRESH => true,
            _ => false,
        }
    }
}

/// The user's bin folder on the system drive (`C:\$Recycle.Bin\<SID>`): what Files watches
/// for changes while it shows the bin.
pub fn watch_folder() -> Option<PathBuf> {
    let sid = user_sid()?;
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let dir = PathBuf::from(format!("{drive}\\$Recycle.Bin\\{sid}"));
    dir.is_dir().then_some(dir)
}

pub(crate) fn user_sid() -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut buf = vec![0u8; 256];
        let mut len = 0u32;
        let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), buf.len() as u32, &mut len);
        let _ = CloseHandle(token);
        got.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = windows::core::PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let sid = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        sid
    }
}

// ---- properties (the bin's «Властивості») ----

/// One drive's bin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VolumeBin {
    /// `C:\`.
    pub root: String,
    pub label: String,
    /// `{…}` of `\\?\Volume{…}\` — the key under `BitBucket\Volume`.
    pub guid: String,
    pub total_bytes: u64,
    /// In the bin now.
    pub used_bytes: u64,
    pub items: u64,
    /// The size limit (MB); `None` = Windows' own (not set).
    pub max_mb: Option<u32>,
    /// «Не переміщувати файли до Кошика»: delete right away.
    pub nuke: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BinSettings {
    pub volumes: Vec<VolumeBin>,
    /// Ask before moving to the bin (LiteShell's own switch, `confirm_recycle`).
    pub confirm: bool,
}

const BIT_BUCKET: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume";
/// LiteShell's own «ask before moving to the bin» (it always asked before this switch:
/// Windows' `fNoConfirmRecycle` is off by default since Windows 8, and following it would
/// have dropped the question silently).
const CONFIRM_KEY: &str = r"Software\LiteShell";

/// Ask before a file goes to the bin (desktop, Files). On unless turned off on the page.
pub fn confirm_recycle() -> bool {
    crate::sysutil::read_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, CONFIRM_KEY, "ConfirmRecycle") != Some(0)
}

pub fn set_confirm_recycle(on: bool) {
    let got = crate::sysutil::write_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, CONFIRM_KEY, "ConfirmRecycle", on as u32);
    logutil::info(&format!("recycle: confirm = {on} ({got:?})"));
}
fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `\\?\Volume{…}\` → `{…}`.
pub fn volume_guid(volume_name: &str) -> Option<String> {
    let start = volume_name.find('{')?;
    let end = volume_name[start..].find('}')? + start;
    Some(volume_name[start..=end].to_string())
}

/// The fixed drives and their bins (blocking: a few file-system calls).
pub fn bin_settings() -> BinSettings {
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW};
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    let mut volumes = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let root_w = wide_z(&root);
        if unsafe { GetDriveTypeW(windows::core::PCWSTR(root_w.as_ptr())) } != DRIVE_FIXED {
            continue;
        }
        let mut name = [0u16; 64];
        if unsafe { GetVolumeNameForVolumeMountPointW(windows::core::PCWSTR(root_w.as_ptr()), &mut name) }.is_err() {
            continue;
        }
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let Some(guid) = volume_guid(&String::from_utf16_lossy(&name[..end])) else { continue };
        let mut label = [0u16; 128];
        let _ = unsafe { GetVolumeInformationW(windows::core::PCWSTR(root_w.as_ptr()), Some(&mut label), None, None, None, None) };
        let lend = label.iter().position(|&c| c == 0).unwrap_or(label.len());
        let mut total = 0u64;
        let _ = unsafe { GetDiskFreeSpaceExW(windows::core::PCWSTR(root_w.as_ptr()), None, Some(&mut total), None) };
        let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        let _ = unsafe { SHQueryRecycleBinW(windows::core::PCWSTR(root_w.as_ptr()), &mut info) };
        let key = format!(r"{BIT_BUCKET}\{guid}");
        volumes.push(VolumeBin {
            label: String::from_utf16_lossy(&label[..lend]),
            total_bytes: total,
            used_bytes: info.i64Size.max(0) as u64,
            items: info.i64NumItems.max(0) as u64,
            max_mb: crate::sysutil::read_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, &key, "MaxCapacity"),
            nuke: crate::sysutil::read_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, &key, "NukeOnDelete") == Some(1),
            root,
            guid,
        });
    }
    BinSettings { volumes, confirm: confirm_recycle() }
}

/// A drive's bin: its size limit (MB) and «delete right away».
pub fn set_volume_bin(guid: &str, max_mb: u32, nuke: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    if volume_guid(guid).as_deref() != Some(guid) {
        return Err("bad volume".into());
    }
    let key = format!(r"{BIT_BUCKET}\{guid}");
    crate::sysutil::write_dword(HKEY_CURRENT_USER, &key, "MaxCapacity", max_mb.max(1))?;
    crate::sysutil::write_dword(HKEY_CURRENT_USER, &key, "NukeOnDelete", nuke as u32)?;
    logutil::info(&format!("recycle: {guid} max={max_mb} MB nuke={nuke}"));
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_display_name_is_the_original_path() {
        assert_eq!(
            split_original(r"C:\Users\Me\Desktop\Звіт.docx"),
            ("Звіт.docx".to_string(), r"C:\Users\Me\Desktop".to_string())
        );
        assert_eq!(split_original("Звіт"), ("Звіт".to_string(), String::new()));
    }

    /// Live probe: delete for good only the bin items deleted from a `liteshell-bin-test*`
    /// file (a UI test's own), through the same verb as Files.
    #[test]
    #[ignore]
    fn delete_test_items_for_good() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        let ours: Vec<PathBuf> = list()
            .into_iter()
            .filter(|e| e.name.starts_with("liteshell-bin-test"))
            .map(|e| e.path)
            .collect();
        println!("test items: {}", ours.len());
        if !ours.is_empty() {
            println!("deleted={}", remove_for_good(&ours));
        }
        let left = list().into_iter().filter(|e| e.name.starts_with("liteshell-bin-test")).count();
        println!("left={left}");
    }

    #[test]
    fn info_record_sits_beside_the_copy() {
        assert_eq!(
            info_file(Path::new(r"C:\$Recycle.Bin\S-1\$R3O88LB.bmp")),
            Some(PathBuf::from(r"C:\$Recycle.Bin\S-1\$I3O88LB.bmp"))
        );
        assert_eq!(info_file(Path::new(r"C:\Users\a.txt")), None);
    }

    #[test]
    fn volume_guids() {
        assert_eq!(volume_guid(r"\\?\Volume{1b2c-77}\").as_deref(), Some("{1b2c-77}"));
        assert_eq!(volume_guid("C:\\"), None);
    }

    #[test]
    fn bin_paths_are_known() {
        assert!(is_bin(Path::new("shell:RecycleBinFolder")));
        assert!(is_bin(Path::new("SHELL:recyclebinfolder")));
        assert!(!is_bin(Path::new(r"C:\Users")));
        assert!(is_inside_bin(Path::new(r"C:\$Recycle.Bin\S-1-5-21-1\$R3O88LB.bmp")));
        assert!(is_inside_bin(Path::new(r"D:\$RECYCLE.BIN\S-1\$Rx")));
        assert!(!is_inside_bin(Path::new(r"C:\Users\Me\$Recycle.Bin.txt")));
    }
}
