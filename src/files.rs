//! B4.2 — minimal LiteShell folder browser (Known Folders + one-level listing).
//! Full namespace/CID is out of scope; Common Item Dialog stays systemic.

use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Profile, FOLDERID_Videos,
};

use crate::known_folders;
use crate::loc;
use crate::taskbar;

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    /// A USB / removable drive in the roots — offers «Вилучити».
    pub ejectable: bool,
    /// File size (folders: `None`).
    pub size: Option<u64>,
    pub modified: Option<std::time::SystemTime>,
}

/// «Цей ПК» — what the browser opens with (Win+E): the drives (the known folders are the
/// side panel's Quick access).
pub fn roots() -> Vec<FileEntry> {
    let mut out = Vec::new();
    if !own_folder_windows() {
        // Explorer's This PC while folders still open there (`own_folder_windows` off).
        out.push(FileEntry {
            name: loc::t("Цей ПК", "This PC").to_string(),
            path: std::path::PathBuf::from("shell:MyComputerFolder"),
            is_dir: true,
            ejectable: false,
            size: None,
            modified: None,
        });
    }
    // Otherwise this list is LiteShell's «Цей ПК»: drives first — USB ones with «Вилучити» (the tray's Safely Remove is
    // Explorer's).
    for drive in crate::removable::drives() {
        out.push(FileEntry {
            name: drive.name,
            path: drive.root,
            is_dir: true,
            ejectable: drive.ejectable,
            size: None,
            modified: None,
        });
    }
    out
}

#[allow(dead_code)]
fn push_known(out: &mut Vec<FileEntry>, name: &str, id: &windows::core::GUID) {
    if let Some(path) = known_folders::known_folder(id) {
        out.push(FileEntry {
            name: name.to_string(),
            path,
            is_dir: true,
            ejectable: false,
            size: None,
            modified: None,
        });
    }
}

pub fn list_dir(path: &Path) -> Result<Vec<FileEntry>, String> {
    list_dir_with(path, false)
}

/// The folder's rows, folders first; hidden / system ones only with `show_hidden`.
pub fn list_dir_with(path: &Path, show_hidden: bool) -> Result<Vec<FileEntry>, String> {
    let rd = fs::read_dir(path).map_err(|err| format!("read_dir {}: {err}", path.display()))?;
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
        // One `GetFileInformationByHandle`-free call: `DirEntry::metadata` comes from the
        // directory listing itself on Windows.
        let meta = item.metadata().ok();
        if !show_hidden && is_hidden(&name, meta.as_ref()) {
            continue;
        }
        entries.push(FileEntry {
            name,
            path,
            is_dir,
            ejectable: false,
            size: meta.as_ref().filter(|_| !is_dir).map(|m| m.len()),
            modified: meta.and_then(|m| m.modified().ok()),
        });
    }
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(entries)
}

/// `Settings::own_folder_windows`, readable from any thread (the desktop, the hook host).
static OWN_FOLDER_WINDOWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_own_folder_windows(on: bool) {
    OWN_FOLDER_WINDOWS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Folders open in Files rather than in `explorer.exe`.
pub fn own_folder_windows() -> bool {
    OWN_FOLDER_WINDOWS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Column the Files list is sorted by (folders always first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Kind,
    Size,
}

pub fn sort_entries(entries: &mut [FileEntry], key: SortKey, descending: bool) {
    entries.sort_by(|a, b| {
        let folders_first = b.is_dir.cmp(&a.is_dir);
        let by = match key {
            SortKey::Name => std::cmp::Ordering::Equal,
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Kind => kind_label(a).cmp(&kind_label(b)),
            SortKey::Size => a.size.cmp(&b.size),
        };
        let by = if descending { by.reverse() } else { by };
        let name = a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let name = if descending && key == SortKey::Name { name.reverse() } else { name };
        folders_first.then(by).then(name)
    });
}

/// «Тека», or the extension in capitals («ZIP», «TXT»), «Файл» without one.
pub fn kind_label(entry: &FileEntry) -> String {
    if entry.is_dir {
        return loc::t("Тека", "Folder").to_string();
    }
    entry
        .path
        .extension()
        .map(|ext| ext.to_string_lossy().to_uppercase())
        .unwrap_or_else(|| loc::t("Файл", "File").to_string())
}

/// `512 Б`, `12,3 КБ`, `4,1 ГБ`.
pub fn size_label(bytes: u64) -> String {
    const UNITS: [(&str, &str); 4] = [("КБ", "KB"), ("МБ", "MB"), ("ГБ", "GB"), ("ТБ", "TB")];
    if bytes < 1024 {
        return format!("{bytes} {}", loc::t("Б", "B"));
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let (uk, en) = UNITS[unit];
    let text = if value >= 100.0 { format!("{value:.0}") } else { format!("{value:.1}") };
    format!("{} {}", text.replace('.', loc::t(",", ".")), loc::t(uk, en))
}

/// Local `22.10.2026 14:05`.
pub fn time_label(time: std::time::SystemTime) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let Ok(since) = time.duration_since(std::time::UNIX_EPOCH) else {
        return String::new();
    };
    // FILETIME: 100 ns ticks since 1601.
    let ticks = since.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
    }
    format!(
        "{:02}.{:02}.{} {:02}:{:02}",
        local.wDay, local.wMonth, local.wYear, local.wHour, local.wMinute
    )
}

/// Shows the Files window at a folder (`ui.rs` posts `UserEvent::OpenFilesAt`).
static FILES_OPENER: std::sync::OnceLock<Box<dyn Fn(PathBuf) + Send + Sync>> =
    std::sync::OnceLock::new();

pub fn set_opener(open: impl Fn(PathBuf) + Send + Sync + 'static) {
    let _ = FILES_OPENER.set(Box::new(open));
}

/// The Files window at `folder` (an empty path = the roots, LiteShell's «Цей ПК») —
/// folders opened anywhere, AutoPlay of a new USB drive.
pub fn open_at(folder: PathBuf) {
    if let Some(open) = FILES_OPENER.get() {
        open(folder);
    }
}

pub fn open_path(path: &Path) {
    let s = path.to_string_lossy();
    if s.eq_ignore_ascii_case("shell:MyComputerFolder") {
        if own_folder_windows() {
            open_at(PathBuf::new());
        } else {
            taskbar::open_explorer_home();
        }
        return;
    }
    if crate::open_with::open_file(path) {
        return;
    }
    taskbar::shell_execute_open(&s);
}

pub fn open_in_explorer(path: &Path) {
    crate::explorer_takeover::allow_next();
    let s = path.to_string_lossy();
    if s.eq_ignore_ascii_case("shell:MyComputerFolder") {
        taskbar::open_explorer_home();
        return;
    }
    if path.is_dir() {
        // Folder window only — `/n` keeps Progman from replacing LiteShell (C4.2).
        taskbar::open_cmd("explorer.exe", &format!("/n,\"{}\"", path.display()));
    } else {
        taskbar::open_file_location(&path.to_string_lossy());
    }
    crate::desktop::after_thin_explorer_launch();
}

pub fn is_shell_namespace(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.eq_ignore_ascii_case("shell:MyComputerFolder")
        || s.eq_ignore_ascii_case("shell:RecycleBinFolder")
}

/// Path segments for the Files breadcrumb trail (drive/root → leaf).
pub fn breadcrumbs(cwd: &Path) -> Vec<FileEntry> {
    let mut chain = Vec::new();
    let mut cur = Some(cwd.to_path_buf());
    while let Some(path) = cur {
        let name = if let Some(file) = path.file_name() {
            file.to_string_lossy().into_owned()
        } else {
            // Drive root (`C:\`) or UNC prefix.
            path.to_string_lossy().trim_end_matches('\\').to_string()
        };
        chain.push(FileEntry {
            name,
            path: path.clone(),
            is_dir: true,
            ejectable: false,
            size: None,
            modified: None,
        });
        cur = path.parent().map(|p| p.to_path_buf());
        if path.parent() == Some(path.as_path()) {
            break;
        }
    }
    chain.reverse();
    // Prefer a friendly root label when it matches a Known Folder.
    if let Some(first) = chain.first_mut() {
        for root in roots() {
            if root.path == first.path {
                first.name = root.name;
                break;
            }
        }
    }
    chain
}


// ---- Navigation helpers (address bar, Quick access, drive space) ----

/// `shell:<name>` folders the address bar knows (the common ones Explorer accepts).
fn shell_folder(name: &str) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_Programs, FOLDERID_Recent, FOLDERID_RoamingAppData,
        FOLDERID_Screenshots, FOLDERID_SendTo, FOLDERID_Startup, FOLDERID_Windows,
    };
    let id = match name.to_ascii_lowercase().as_str() {
        "desktop" => FOLDERID_Desktop,
        "documents" | "personal" | "my documents" => FOLDERID_Documents,
        "downloads" => FOLDERID_Downloads,
        "pictures" | "my pictures" => FOLDERID_Pictures,
        "music" | "my music" => FOLDERID_Music,
        "videos" | "my video" => FOLDERID_Videos,
        "profile" => FOLDERID_Profile,
        "appdata" => FOLDERID_RoamingAppData,
        "local appdata" | "localappdata" => FOLDERID_LocalAppData,
        "startup" => FOLDERID_Startup,
        "programs" => FOLDERID_Programs,
        "sendto" => FOLDERID_SendTo,
        "recent" => FOLDERID_Recent,
        "windows" => FOLDERID_Windows,
        "screenshots" => FOLDERID_Screenshots,
        _ => return None,
    };
    known_folders::known_folder(&id)
}

/// What the address bar means: quotes trimmed, `%VAR%` expanded, `~` = the profile,
/// `shell:downloads\sub` = that known folder, a relative path = under `cwd`.
pub fn resolve_address(input: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let raw = input.trim().trim_matches('"').trim();
    if raw.is_empty() {
        return None;
    }
    let expanded = taskbar::expand_env_path(raw);
    let text = expanded.as_str();
    if let Some(rest) = text.strip_prefix('~') {
        let home = known_folders::known_folder(&FOLDERID_Profile)?;
        let rest = rest.trim_start_matches(['\\', '/']);
        return Some(if rest.is_empty() { home } else { home.join(rest) });
    }
    if text.len() > 6 && text[..6].eq_ignore_ascii_case("shell:") {
        let body = &text[6..];
        let (name, rest) = match body.find(['\\', '/']) {
            Some(i) => (&body[..i], body[i + 1..].trim_start_matches(['\\', '/'])),
            None => (body, ""),
        };
        // An unknown shell: name stays a namespace path (Explorer opens it).
        let base = shell_folder(name).unwrap_or_else(|| PathBuf::from(text));
        return Some(if rest.is_empty() { base } else { base.join(rest) });
    }
    let path = PathBuf::from(text);
    if path.is_absolute() || text.starts_with("\\\\") {
        return Some(path);
    }
    // «C:» alone is the drive's root, not its current directory.
    if text.len() == 2 && text.ends_with(':') {
        return Some(PathBuf::from(format!("{text}\\")));
    }
    Some(match cwd {
        Some(cwd) => cwd.join(path),
        None => path,
    })
}

/// Address bar completion: sub-folders of the typed parent whose names start with the
/// typed rest, as full strings to put in the field (at most `max`).
pub fn complete_dirs(input: &str, cwd: Option<&Path>, max: usize) -> Vec<String> {
    let Some(cut) = input.rfind(['\\', '/']) else {
        return Vec::new();
    };
    let (head, prefix) = (&input[..=cut], &input[cut + 1..]);
    let Some(parent) = resolve_address(head, cwd) else {
        return Vec::new();
    };
    let Ok(read) = fs::read_dir(&parent) else {
        return Vec::new();
    };
    let lower = prefix.to_lowercase();
    let mut names: Vec<String> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && n.to_lowercase().starts_with(&lower))
        .filter(|n| !n.eq_ignore_ascii_case(prefix))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.truncate(max);
    names.into_iter().map(|n| format!("{head}{n}")).collect()
}

fn quick_path() -> PathBuf {
    crate::logutil::app_dir().join("files_quick.json")
}

/// «Швидкий доступ»: the user's pinned folders (`files_quick.json`); the known folders until
/// the user changes the list.
pub fn quick_access() -> Vec<PathBuf> {
    if let Some(list) = fs::read_to_string(quick_path())
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<PathBuf>>(&text).ok())
    {
        return list;
    }
    [
        FOLDERID_Desktop,
        FOLDERID_Downloads,
        FOLDERID_Documents,
        FOLDERID_Pictures,
        FOLDERID_Music,
        FOLDERID_Videos,
    ]
    .iter()
    .filter_map(known_folders::known_folder)
    .collect()
}

pub fn set_quick_access(list: &[PathBuf]) {
    match serde_json::to_string_pretty(list) {
        Ok(json) => {
            if let Err(err) = fs::write(quick_path(), json) {
                crate::logutil::error(&format!("files: quick access save failed: {err}"));
            }
        }
        Err(err) => crate::logutil::error(&format!("files: quick access: {err}")),
    }
}

/// A folder's name for the side panel: its last part, or the drive (`C:\`).
pub fn display_name(path: &Path) -> String {
    static NAMES: std::sync::Mutex<Vec<(PathBuf, String)>> = std::sync::Mutex::new(Vec::new());
    if let Some(name) = NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, n)| n.clone())
    {
        return name;
    }
    // The shell's own name: «Робочий стіл», «Завантаження», «Локальний диск (C:)» — what
    // Explorer shows (the folders' desktop.ini names, in the UI language).
    let name = shell_display_name(path).unwrap_or_else(|| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned())
    });
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if names.len() > 512 {
        names.clear();
    }
    names.push((path.to_path_buf(), name.clone()));
    name
}

fn shell_display_name(path: &Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
    use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_DISPLAYNAME, SHGetFileInfoW};
    use windows::core::PCWSTR;
    if is_shell_namespace(path) {
        return None;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = info.szDisplayName.iter().position(|c| *c == 0).unwrap_or(info.szDisplayName.len());
    let name = String::from_utf16_lossy(&info.szDisplayName[..len]);
    (!name.is_empty()).then_some(name)
}

/// (free, total) bytes of the volume holding `path`.
pub fn volume_space(path: &Path) -> Option<(u64, u64)> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut free, mut total) = (0u64, 0u64);
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), Some(&mut total), None) }
        .ok()
        .map(|_| (free, total))
}


// ---- View options, folder watching, new folder, undo ----

/// Files' view options (`files_view.json`, its own file: the Files host is a process of
/// its own and must not race the shell over `settings.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ViewOptions {
    /// Hidden and system items (and dot-files) shown, as Explorer's «Приховані елементи».
    pub show_hidden: bool,
    /// File name extensions shown («Розширення імен файлів»).
    pub show_ext: bool,
    pub mode: ViewMode,
    /// Icon view: the icon / thumbnail side (DIP; Ctrl+wheel steps through `ICON_SIZES`).
    pub icon_px: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// «Таблиця»: rows with columns.
    #[default]
    Details,
    /// «Значки»: a grid of icons / thumbnails.
    Icons,
}

/// The icon view's sizes: small, medium, large, extra large and the steps between.
pub const ICON_SIZES: [u16; 6] = [48, 64, 96, 128, 192, 256];

impl ViewOptions {
    /// Ctrl+wheel: `up` makes items bigger — the table, then icons growing step by step.
    pub fn zoomed(self, up: bool) -> Self {
        let mut next = self;
        match (self.mode, up) {
            (ViewMode::Details, true) => {
                next.mode = ViewMode::Icons;
                next.icon_px = ICON_SIZES[0];
            }
            (ViewMode::Details, false) => {}
            (ViewMode::Icons, _) => {
                let i = ICON_SIZES.iter().position(|s| *s >= self.icon_px).unwrap_or(0);
                if up {
                    next.icon_px = ICON_SIZES[(i + 1).min(ICON_SIZES.len() - 1)];
                } else if i == 0 {
                    next.mode = ViewMode::Details;
                } else {
                    next.icon_px = ICON_SIZES[i - 1];
                }
            }
        }
        next
    }
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self { show_hidden: false, show_ext: true, mode: ViewMode::Details, icon_px: 96 }
    }
}

static VIEW: std::sync::Mutex<Option<ViewOptions>> = std::sync::Mutex::new(None);

fn view_path() -> PathBuf {
    crate::logutil::app_dir().join("files_view.json")
}

pub fn view_options() -> ViewOptions {
    let mut guard = VIEW.lock().unwrap_or_else(|e| e.into_inner());
    *guard.get_or_insert_with(|| {
        fs::read_to_string(view_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    })
}

pub fn set_view_options(next: ViewOptions) {
    *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(next);
    if let Ok(json) = serde_json::to_string_pretty(&next) {
        if let Err(err) = fs::write(view_path(), json) {
            crate::logutil::error(&format!("files: view options save failed: {err}"));
        }
    }
}

/// Hidden / system by attribute, or a dot-file.
fn is_hidden(name: &str, meta: Option<&fs::Metadata>) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    name.starts_with('.') || meta.is_some_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0)
}

/// How a row's name reads: without the extension when extensions are off (folders keep
/// theirs — «v1.2» is a folder name, not a type).
pub fn shown_name(entry: &FileEntry, show_ext: bool) -> String {
    if show_ext || entry.is_dir {
        return entry.name.clone();
    }
    match entry.name.rfind('.') {
        Some(i) if i > 0 => entry.name[..i].to_string(),
        _ => entry.name.clone(),
    }
}

/// Rows whose names contain `filter` (case-insensitive); all of them for an empty one.
pub fn filter_entries(entries: &[FileEntry], filter: &str) -> Vec<FileEntry> {
    let f = filter.trim().to_lowercase();
    if f.is_empty() {
        return entries.to_vec();
    }
    entries.iter().filter(|e| e.name.to_lowercase().contains(&f)).cloned().collect()
}

static WATCH_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The generation each Files window's watcher runs under (a newer one ends the older).
static WATCHERS: std::sync::Mutex<Vec<(isize, u64)>> = std::sync::Mutex::new(Vec::new());

fn watcher_current(key: isize) -> u64 {
    WATCHERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(0, |(_, g)| *g)
}
static CHANGE_SINK: std::sync::OnceLock<Box<dyn Fn(PathBuf) + Send + Sync>> = std::sync::OnceLock::new();

/// Where «the folder changed» goes (the UI reloads the list).
pub fn set_change_sink(sink: impl Fn(PathBuf) + Send + Sync + 'static) {
    let _ = CHANGE_SINK.set(Box::new(sink));
}

/// Watch `folder` for the Files window `key` (only it; `None` stops): a file or folder
/// added, removed, renamed or written there reports once per burst. A watcher of a folder
/// left behind ends itself.
pub fn watch_dir(key: isize, folder: Option<&Path>) {
    use std::sync::atomic::Ordering;
    let generation = WATCH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut all = WATCHERS.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(k, _)| *k != key);
        all.push((key, generation));
    }
    let Some(folder) = folder.map(Path::to_path_buf) else {
        return;
    };
    if is_shell_namespace(&folder) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("liteshell-files-watch".into())
        .spawn(move || {
            use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
            use windows::Win32::Storage::FileSystem::{
                FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
                FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
                FindFirstChangeNotificationW, FindNextChangeNotification,
            };
            use windows::Win32::System::Threading::WaitForSingleObject;
            use windows::core::PCWSTR;
            let wide: Vec<u16> = folder.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_SIZE
                | FILE_NOTIFY_CHANGE_LAST_WRITE;
            let Ok(handle) = (unsafe { FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), false, filter) }) else {
                crate::logutil::info(&format!("files: cannot watch {}", folder.display()));
                return;
            };
            while watcher_current(key) == generation {
                let wait = unsafe { WaitForSingleObject(handle, 400) };
                if wait == WAIT_TIMEOUT {
                    continue;
                }
                if wait != WAIT_OBJECT_0 {
                    break;
                }
                // A copy of 200 files is 200 changes: let the burst settle, report once.
                std::thread::sleep(std::time::Duration::from_millis(250));
                if watcher_current(key) != generation {
                    break;
                }
                if let Some(sink) = CHANGE_SINK.get() {
                    sink(folder.clone());
                }
                if unsafe { FindNextChangeNotification(handle) }.is_err() {
                    break;
                }
            }
            unsafe {
                let _ = FindCloseChangeNotification(handle);
            }
        });
    if let Err(err) = spawned {
        crate::logutil::error(&format!("files: watcher spawn failed: {err}"));
    }
}

/// `base`, or `base (2)`, `base (3)`… — the first name free in `dir`.
pub fn unique_child(dir: &Path, base: &str) -> PathBuf {
    let first = dir.join(base);
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{base} ({n})")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// A Files action Ctrl+Z can take back.
#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    Renamed { from: PathBuf, to: PathBuf },
    /// New folder, pasted copies: taken back to the Recycle Bin.
    Created(Vec<PathBuf>),
    /// Pasted cut files: `(where now, where from)` — moved back.
    Moved(Vec<(PathBuf, PathBuf)>),
}

/// What a paste into `dir` made: the names there now that were not there `before`.
pub fn new_children(dir: &Path, before: &[PathBuf]) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| !before.contains(p)).collect())
        .unwrap_or_default()
}

pub fn children(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod ops_tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> FileEntry {
        FileEntry {
            name: name.into(),
            path: PathBuf::from(name),
            is_dir,
            ejectable: false,
            size: None,
            modified: None,
        }
    }

    #[test]
    fn names_filter_and_unique_child() {
        assert_eq!(shown_name(&entry("report.final.pdf", false), false), "report.final");
        assert_eq!(shown_name(&entry(".gitignore", false), false), ".gitignore");
        assert_eq!(shown_name(&entry("v1.2", true), false), "v1.2");
        assert_eq!(shown_name(&entry("a.txt", false), true), "a.txt");
        let v = ViewOptions::default().zoomed(true);
        assert_eq!((v.mode, v.icon_px), (ViewMode::Icons, 48));
        assert_eq!(v.zoomed(true).icon_px, 64);
        assert_eq!(v.zoomed(false).mode, ViewMode::Details);
        let p: ViewOptions = serde_json::from_str(r#"{"show_hidden":true}"#).unwrap();
        assert!(p.show_hidden && p.show_ext && p.mode == ViewMode::Details);
        let rows = vec![entry("Alpha.txt", false), entry("beta", true)];
        assert_eq!(filter_entries(&rows, "ALP").len(), 1);
        assert_eq!(filter_entries(&rows, " ").len(), 2);
        let dir = std::env::temp_dir().join(format!("LiteShellUnique-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("New")).unwrap();
        assert_eq!(unique_child(&dir, "New"), dir.join("New (2)"));
        let before = children(&dir);
        fs::create_dir(dir.join("Other")).unwrap();
        assert_eq!(new_children(&dir, &before), vec![dir.join("Other")]);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod nav_tests {
    use super::*;

    #[test]
    fn address_bar_resolves_relative_drive_and_quotes() {
        let cwd = Path::new(r"C:\Users");
        assert_eq!(resolve_address("Public", Some(cwd)), Some(PathBuf::from(r"C:\Users\Public")));
        assert_eq!(resolve_address("\"C:\\Windows\"", None), Some(PathBuf::from(r"C:\Windows")));
        assert_eq!(resolve_address("c:", None), Some(PathBuf::from(r"c:\")));
        assert_eq!(resolve_address("  ", None), None);
        let windir = std::env::var("WINDIR").unwrap();
        assert_eq!(resolve_address(r"%WINDIR%\System32", None), Some(PathBuf::from(format!(r"{windir}\System32"))));
        assert!(resolve_address("shell:downloads", None).is_some_and(|p| p.is_absolute()));
    }

    #[test]
    fn completion_lists_matching_subfolders() {
        let windir = std::env::var("WINDIR").unwrap();
        let got = complete_dirs(&format!(r"{windir}\Sys"), None, 8);
        assert!(got.iter().any(|g| g.eq_ignore_ascii_case(&format!(r"{windir}\System32"))), "{got:?}");
        assert!(complete_dirs("no separator", None, 8).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_resolve_some_known_folders() {
        let r = roots();
        assert!(r.len() >= 3, "expected several Known Folder roots, got {}", r.len());
        // Drives are always there; Explorer's This PC row only while folders open in Explorer.
        assert!(r.iter().any(|e| e.path.parent().is_none() && e.path.exists()));
        assert_eq!(
            r.iter().any(|e| is_shell_namespace(&e.path)),
            !own_folder_windows()
        );
        assert!(r
            .iter()
            .filter(|e| !is_shell_namespace(&e.path))
            .all(|e| e.is_dir && e.path.exists()));
    }

    #[test]
    fn breadcrumbs_include_leaf() {
        let dir = std::env::temp_dir();
        let crumbs = breadcrumbs(&dir);
        assert!(!crumbs.is_empty());
        assert_eq!(crumbs.last().map(|c| c.path.as_path()), Some(dir.as_path()));
    }
}
