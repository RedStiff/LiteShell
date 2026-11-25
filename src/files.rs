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
    /// When it was made (the «Створено» column; `None` where it is not read).
    pub created: Option<std::time::SystemTime>,
    /// A Recycle Bin item: the folder it was deleted from (`modified` is then when).
    pub origin: Option<String>,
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
            modified: None, created: None, origin: None,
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
            modified: None, created: None, origin: None,
        });
    }
    for (root, name) in network_drives() {
        out.push(FileEntry { name, path: root, is_dir: true, ejectable: false, size: None, modified: None , created: None, origin: None });
    }
    out
}

/// Mapped network drives (`Z:` → `\\server\share`): the root and «share (\\server) (Z:)».
/// From the local mapping list only (`WNetGetConnectionW`) — a server that is away does not
/// stall the list.
pub fn network_drives() -> Vec<(PathBuf, String)> {
    use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const DRIVE_REMOTE: u32 = 4;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let root_w: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        if unsafe { GetDriveTypeW(windows::core::PCWSTR(root_w.as_ptr())) } != DRIVE_REMOTE {
            continue;
        }
        let local: Vec<u16> = format!("{letter}:").encode_utf16().chain(std::iter::once(0)).collect();
        let mut remote = [0u16; 512];
        let mut len = remote.len() as u32;
        let ok = unsafe { WNetGetConnectionW(windows::core::PCWSTR(local.as_ptr()), Some(windows::core::PWSTR(remote.as_mut_ptr())), &mut len) };
        let unc = if ok.0 == 0 {
            let end = remote.iter().position(|&c| c == 0).unwrap_or(remote.len());
            String::from_utf16_lossy(&remote[..end])
        } else {
            String::new()
        };
        out.push((PathBuf::from(&root), network_drive_name(letter, &unc)));
    }
    out
}

/// «share (\\server) (Z:)» as Explorer names a mapped drive; «Z:» when the mapping is unknown.
fn network_drive_name(letter: char, unc: &str) -> String {
    let mut parts = unc.trim_start_matches('\\').splitn(2, '\\');
    match (parts.next(), parts.next()) {
        (Some(server), Some(share)) if !server.is_empty() && !share.is_empty() => {
            format!("{share} (\\\\{server}) ({letter}:)")
        }
        _ => format!("{} ({letter}:)", loc::t("Мережевий диск", "Network drive")),
    }
}

/// `\\server` alone (no share): its shares are what it lists.
pub fn server_of(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix("\\\\")?.trim_end_matches('\\');
    (!rest.is_empty() && !rest.contains('\\')).then(|| rest.to_string())
}

/// `\\server` for a share's root `\\server\share\` (its «up»); `None` for anything else.
pub fn server_of_share(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?.trim_end_matches('\\');
    let (server, share) = rest.split_once('\\')?;
    (!server.is_empty() && !share.is_empty() && !share.contains('\\')).then(|| PathBuf::from(format!(r"\\{server}")))
}

/// A server's disk shares (`NetShareEnum`, the `$` admin ones left out), asked on a thread of
/// its own: a server that does not answer gives up after a few seconds, not the window.
pub fn server_shares(server: &str) -> Result<Vec<FileEntry>, String> {
    const WAIT: std::time::Duration = std::time::Duration::from_secs(4);
    let (tx, rx) = std::sync::mpsc::channel();
    let name = server.to_string();
    let _ = std::thread::Builder::new().name("liteshell-shares".into()).spawn(move || {
        let _ = tx.send(enum_shares(&name));
    });
    let shares = rx.recv_timeout(WAIT).map_err(|_| format!("\\\\{server}: no answer"))??;
    Ok(shares
        .into_iter()
        .map(|share| FileEntry {
            path: PathBuf::from(format!("\\\\{server}\\{share}\\")),
            name: share,
            is_dir: true,
            ejectable: false,
            size: None,
            modified: None,
            created: None, origin: None,
        })
        .collect())
}

fn enum_shares(server: &str) -> Result<Vec<String>, String> {
    use windows::Win32::NetworkManagement::NetManagement::{NetApiBufferFree, MAX_PREFERRED_LENGTH};
    use windows::Win32::Storage::FileSystem::{NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK, STYPE_SPECIAL};
    let wide: Vec<u16> = format!("\\\\{server}").encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    let status = unsafe { NetShareEnum(windows::core::PCWSTR(wide.as_ptr()), 1, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, None) };
    if status != 0 || buf.is_null() {
        return Err(format!("NetShareEnum \\\\{server}: {status}"));
    }
    let rows = unsafe { std::slice::from_raw_parts(buf as *const SHARE_INFO_1, read as usize) };
    let mut shares: Vec<String> = rows
        .iter()
        .filter(|r| r.shi1_type.0 & STYPE_MASK.0 == STYPE_DISKTREE.0 && r.shi1_type.0 & STYPE_SPECIAL.0 == 0)
        .filter_map(|r| unsafe { r.shi1_netname.to_string() }.ok())
        .filter(|n| !n.ends_with('$'))
        .collect();
    unsafe {
        NetApiBufferFree(Some(buf as *const _));
    }
    shares.sort_by_key(|s| s.to_lowercase());
    Ok(shares)
}

/// The user's Recent folder (`FOLDERID_Recent`): shortcuts to the files opened last.
pub fn recent_folder() -> Option<PathBuf> {
    known_folders::known_folder(&windows::Win32::UI::Shell::FOLDERID_Recent)
}

pub fn is_recent_folder(path: &Path) -> bool {
    recent_folder().is_some_and(|r| r.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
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
            modified: None, created: None, origin: None,
        });
    }
}

pub fn list_dir(path: &Path) -> Result<Vec<FileEntry>, String> {
    list_dir_with(path, false)
}

/// The folder's rows, folders first; hidden / system ones only with `show_hidden`.
pub fn list_dir_with(path: &Path, show_hidden: bool) -> Result<Vec<FileEntry>, String> {
    if let Some(server) = server_of(path) {
        return server_shares(&server);
    }
    // Recent: the shortcuts only — the jump list stores beside them are not the user's.
    let recent = is_recent_folder(path);
    let rd = fs::read_dir(path).map_err(|err| format!("read_dir {}: {err}", path.display()))?;
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if recent && is_dir {
            continue;
        }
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
            created: meta.as_ref().and_then(|m| m.created().ok()),
            origin: None,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Kind,
    Size,
    Created,
}

pub fn sort_entries(entries: &mut [FileEntry], key: SortKey, descending: bool) {
    entries.sort_by(|a, b| {
        let folders_first = b.is_dir.cmp(&a.is_dir);
        let by = match key {
            SortKey::Name => std::cmp::Ordering::Equal,
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Kind => kind_label(a).cmp(&kind_label(b)),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Created => a.created.cmp(&b.created),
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

/// The table's groups («Вигляд» → «Групувати»), a folder's own like its view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupBy {
    #[default]
    None,
    Kind,
    Date,
}

/// The local calendar day of `time` (days since 1970-01-01, local time zone).
fn local_day(time: std::time::SystemTime) -> Option<i64> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
    let ticks = since.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(days_from_civil(i64::from(local.wYear), i64::from(local.wMonth), i64::from(local.wDay)))
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A day `age` days before today: its date group, in order (0 first).
fn date_bucket(age: Option<i64>) -> (u8, &'static str) {
    match age {
        Some(0) => (0, loc::t("Сьогодні", "Today")),
        Some(1) => (1, loc::t("Вчора", "Yesterday")),
        Some(2..=6) => (2, loc::t("Цього тижня", "This week")),
        Some(7..=30) => (3, loc::t("Цього місяця", "This month")),
        Some(31..=365) => (4, loc::t("Цього року", "This year")),
        Some(_) => (5, loc::t("Давно", "A long time ago")),
        None => (6, loc::t("Без дати", "No date")),
    }
}

/// `entry`'s group: its order and its title.
pub fn group_of(entry: &FileEntry, by: GroupBy, today: Option<i64>) -> (u8, String) {
    match by {
        GroupBy::None => (0, String::new()),
        GroupBy::Kind if entry.is_dir => (0, loc::t("Теки", "Folders").to_string()),
        GroupBy::Kind => (1, kind_label(entry)),
        GroupBy::Date => {
            let age = entry.modified.and_then(local_day).zip(today).map(|(day, today)| today - day);
            let (rank, title) = date_bucket(age);
            (rank, title.to_string())
        }
    }
}

/// Today's local day (for `group_of`).
pub fn today() -> Option<i64> {
    local_day(std::time::SystemTime::now())
}

/// `entries` (already sorted) brought together by group, the order within each kept: the
/// list, the arrows and the selection all go in the order the groups show.
pub fn group_entries(entries: &mut [FileEntry], by: GroupBy) {
    if by == GroupBy::None {
        return;
    }
    let today = today();
    entries.sort_by_cached_key(|e| group_of(e, by, today));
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
    // The Recycle Bin is a place in Files (`recycle`), not an Explorer window.
    if crate::recycle::is_bin(path) {
        open_at(path.to_path_buf());
        return;
    }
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

pub fn is_shell_namespace(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.eq_ignore_ascii_case("shell:MyComputerFolder")
        || s.eq_ignore_ascii_case("shell:RecycleBinFolder")
}

/// Path segments for the Files breadcrumb trail (drive/root → leaf).
pub fn breadcrumbs(cwd: &Path) -> Vec<FileEntry> {
    // The bin has no parent folders: one crumb, its name.
    if crate::recycle::is_bin(cwd) {
        return vec![FileEntry {
            name: display_name(cwd),
            path: cwd.to_path_buf(),
            is_dir: true,
            ejectable: false,
            size: None,
            modified: None, created: None, origin: None,
        }];
    }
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
            modified: None, created: None, origin: None,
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

/// `C:/Users/x` → `C:\Users\x` (drive and UNC paths; `\\?\` ones keep theirs). The file
/// APIs take both, the shell's parser (`SHParseDisplayName`) only backslashes: a folder
/// typed or pasted with `/` got the four-verb fallback menu and «Open with» for every file
/// (2026-11-25).
pub fn backslashed(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let unc = (text.starts_with("//") || text.starts_with("\\\\")) && !text.starts_with("\\\\?\\");
    if !(drive || unc) || !text.contains('/') {
        return path.to_path_buf();
    }
    PathBuf::from(text.replace('/', "\\"))
}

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
    if crate::recycle::is_bin(path) {
        return loc::t("Кошик", "Recycle Bin").to_string();
    }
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
    /// The preview pane on the right (Alt+P, Explorer's «Область перегляду»).
    pub preview: bool,
    /// The table's «Змінено» / «Тип» / «Розмір» widths the user dragged (DIP; 0 = the
    /// default); «Ім'я» takes the rest.
    pub columns: [u16; 3],
    /// Which of «Змінено» / «Створено» / «Тип» / «Розмір» the table shows (right click on
    /// its header).
    pub columns_on: [bool; 4],
    /// Each column's width the user dragged: «Ім'я», «Змінено», «Створено», «Тип»,
    /// «Розмір» (DIP; 0 = the default). `columns` is the older form of the last three.
    pub widths: [u16; 5],
    /// The table's groups where a folder has none of its own.
    pub group: GroupBy,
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
        Self { show_hidden: false, show_ext: true, mode: ViewMode::Details, icon_px: 96, preview: false, columns: [0; 3], columns_on: [true, false, true, true], widths: [0; 5], group: GroupBy::None }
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
            // A BOM (a file saved by Notepad / PowerShell) is not JSON: skipped.
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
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

/// A folder's own view (Explorer remembers it per folder): table or icons, their size, the
/// sort. `files_folders.json`, the folders seen last kept (`FOLDER_VIEWS_MAX`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FolderView {
    pub mode: ViewMode,
    pub icon_px: u16,
    pub sort: SortKey,
    pub descending: bool,
    #[serde(default)]
    pub group: GroupBy,
}

const FOLDER_VIEWS_MAX: usize = 500;

/// Most recent last.
static FOLDER_VIEWS: std::sync::Mutex<Option<Vec<(String, FolderView)>>> = std::sync::Mutex::new(None);

fn folder_key(folder: &Path) -> String {
    folder.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase()
}

fn folder_views_path() -> PathBuf {
    crate::logutil::app_dir().join("files_folders.json")
}

fn with_folder_views<R>(f: impl FnOnce(&mut Vec<(String, FolderView)>) -> R) -> R {
    let mut guard = FOLDER_VIEWS.lock().unwrap_or_else(|e| e.into_inner());
    let views = guard.get_or_insert_with(|| {
        if cfg!(test) {
            return Vec::new();
        }
        fs::read_to_string(folder_views_path())
            .ok()
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    });
    f(views)
}

/// The view `folder` was left with, if it has one of its own.
pub fn folder_view(folder: &Path) -> Option<FolderView> {
    let key = folder_key(folder);
    with_folder_views(|views| views.iter().find(|(k, _)| *k == key).map(|(_, v)| *v))
}

/// `folder` keeps `view` from now on (and moves to the recent end).
pub fn remember_folder_view(folder: &Path, view: FolderView) {
    let key = folder_key(folder);
    let json = with_folder_views(|views| {
        if views.iter().any(|(k, v)| *k == key && *v == view) {
            return None;
        }
        views.retain(|(k, _)| *k != key);
        views.push((key, view));
        if views.len() > FOLDER_VIEWS_MAX {
            let extra = views.len() - FOLDER_VIEWS_MAX;
            views.drain(..extra);
        }
        serde_json::to_string(views).ok()
    });
    if let Some(json) = json.filter(|_| !cfg!(test)) {
        if let Err(err) = fs::write(folder_views_path(), json) {
            crate::logutil::error(&format!("files: folder views save failed: {err}"));
        }
    }
}

/// The view options in `folder`: the global ones, its own table / icons and size over them.
pub fn view_in(folder: Option<&Path>) -> ViewOptions {
    let mut view = view_options();
    if let Some(own) = folder.and_then(folder_view) {
        view.mode = own.mode;
        view.icon_px = own.icon_px;
        view.group = own.group;
    }
    view
}

/// Kinds the preview pane shows as text (by extension).
pub fn is_text_kind(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(
        ext.as_str(),
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "toml" | "json" | "jsonc" | "xml" | "csv"
            | "tsv" | "yaml" | "yml" | "rs" | "c" | "h" | "cpp" | "hpp" | "cs" | "py" | "js" | "ts"
            | "tsx" | "jsx" | "html" | "htm" | "css" | "ps1" | "psm1" | "bat" | "cmd" | "sh" | "reg"
            | "sql" | "lua" | "go" | "java" | "kt" | "rb" | "php" | "srt" | "nfo" | "gitignore"
    )
}

/// The first lines of a text file for the preview pane: at most `PREVIEW_BYTES` read,
/// UTF-8 (a BOM skipped; UTF-16 with its BOM decoded), `None` when it does not read as text.
pub fn text_head(path: &Path) -> Option<String> {
    const PREVIEW_BYTES: usize = 16 * 1024;
    const PREVIEW_LINES: usize = 200;
    use std::io::Read;
    let mut buf = Vec::with_capacity(PREVIEW_BYTES);
    fs::File::open(path).ok()?.take(PREVIEW_BYTES as u64).read_to_end(&mut buf).ok()?;
    let text = if buf.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        let body = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
        // A binary file has NULs; a cut multi-byte character at the end is fine.
        if body.contains(&0) {
            return None;
        }
        String::from_utf8_lossy(body).into_owned()
    };
    Some(text.lines().take(PREVIEW_LINES).collect::<Vec<_>>().join("\n"))
}

/// How many items a folder holds (the preview pane), counted up to `cap`.
pub fn child_count(folder: &Path, cap: usize) -> Option<usize> {
    Some(fs::read_dir(folder).ok()?.take(cap).count())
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
    // A shortcut never shows «.lnk» (Explorer's): it reads as what it points to.
    if !entry.is_dir && entry.name.to_lowercase().ends_with(".lnk") {
        return entry.name[..entry.name.len() - 4].to_string();
    }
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
    let query = parse_query(filter);
    if query.is_empty() {
        return entries.to_vec();
    }
    let today = today();
    entries.iter().filter(|e| query.matches(e, today)).cloned().collect()
}

/// What the filter field (and the search through subfolders) asks: words of the name, and
/// `тип:` / `type:` (extensions, `тека` / `folder`), `розмір:` / `size:` (`>10мб`, `<1kb`,
/// `=0`), `дата:` / `date:` (`сьогодні` `вчора` `тиждень` `місяць` `рік` / `today`
/// `yesterday` `week` `month` `year` — modified within).
#[derive(Debug, Default, PartialEq)]
pub struct Query {
    pub words: Vec<String>,
    pub kinds: Vec<String>,
    pub size: Option<(std::cmp::Ordering, bool, u64)>,
    /// Modified at most this many days ago (0 = today).
    pub days: Option<i64>,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        *self == Query::default()
    }

    pub fn matches(&self, entry: &FileEntry, today: Option<i64>) -> bool {
        let name = entry.name.to_lowercase();
        if !self.words.iter().all(|w| name.contains(w.as_str())) {
            return false;
        }
        if !self.kinds.is_empty() {
            let ext = entry.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            let hit = self.kinds.iter().any(|k| {
                if entry.is_dir {
                    k == "тека" || k == "folder" || k == "dir"
                } else {
                    *k == ext
                }
            });
            if !hit {
                return false;
            }
        }
        if let Some((order, or_equal, bytes)) = self.size {
            let Some(size) = entry.size.filter(|_| !entry.is_dir) else {
                return false;
            };
            let got = size.cmp(&bytes);
            if !(got == order || (or_equal && got == std::cmp::Ordering::Equal)) {
                return false;
            }
        }
        if let Some(days) = self.days {
            let age = entry.modified.and_then(local_day).zip(today).map(|(day, today)| today - day);
            if !age.is_some_and(|age| (0..=days).contains(&age)) {
                return false;
            }
        }
        true
    }
}

/// `text` of the filter field as a `Query` (see there); what is not understood is a word.
pub fn parse_query(text: &str) -> Query {
    let mut query = Query::default();
    for token in text.split_whitespace() {
        let lower = token.to_lowercase();
        let (key, value) = match lower.split_once(':') {
            Some((key, value)) if !value.is_empty() => (key.to_string(), value.to_string()),
            _ => {
                query.words.push(lower);
                continue;
            }
        };
        match key.as_str() {
            "тип" | "type" | "ext" => {
                query.kinds.extend(value.split(',').map(|k| k.trim_start_matches('.').to_string()).filter(|k| !k.is_empty()));
            }
            "розмір" | "size" => match parse_size(&value) {
                Some(size) => query.size = Some(size),
                None => query.words.push(lower),
            },
            "дата" | "date" => {
                let days = match value.as_str() {
                    "сьогодні" | "today" => Some(0),
                    "вчора" | "yesterday" => Some(1),
                    "тиждень" | "week" => Some(6),
                    "місяць" | "month" => Some(30),
                    "рік" | "year" => Some(365),
                    _ => None,
                };
                match days {
                    Some(days) => query.days = Some(days),
                    None => query.words.push(lower),
                }
            }
            _ => query.words.push(lower),
        }
    }
    query
}

/// `>10мб`, `<=1kb`, `=0`, `500` (bytes, 1024-based units) → (order, or equal, bytes).
fn parse_size(value: &str) -> Option<(std::cmp::Ordering, bool, u64)> {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let (order, or_equal, rest) = if let Some(rest) = value.strip_prefix(">=") {
        (Greater, true, rest)
    } else if let Some(rest) = value.strip_prefix("<=") {
        (Less, true, rest)
    } else if let Some(rest) = value.strip_prefix('>') {
        (Greater, false, rest)
    } else if let Some(rest) = value.strip_prefix('<') {
        (Less, false, rest)
    } else {
        (Equal, false, value.strip_prefix('=').unwrap_or(value))
    };
    let digits_end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(rest.len());
    let number: f64 = rest[..digits_end].replace(',', ".").parse().ok()?;
    let unit = match &rest[digits_end..] {
        "" | "б" | "b" => 1u64,
        "кб" | "kb" | "k" => 1 << 10,
        "мб" | "mb" | "m" => 1 << 20,
        "гб" | "gb" | "g" => 1 << 30,
        _ => return None,
    };
    Some((order, or_equal, (number * unit as f64) as u64))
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

/// Batch rename (Explorer's, in a window of its own): `paths` in order get `pattern` — the
/// first run of `#` becomes the number (zero-padded to the run's length or the count's
/// width), without one « (n)» follows the name. Each file keeps its own extension; a folder
/// gets the name alone. `Err` (and nothing renamed) for a bad name or a name taken.
pub fn batch_targets(pattern: &str, paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(loc::t("Недопустиме ім'я", "Invalid name").to_string());
    }
    let width = paths.len().to_string().len();
    let mut targets: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for (i, path) in paths.iter().enumerate() {
        let n = i + 1;
        let stem = match pattern.find('#') {
            Some(at) => {
                let run = pattern[at..].chars().take_while(|c| *c == '#').count();
                let number = format!("{n:0w$}", w = run.max(width));
                format!("{}{number}{}", &pattern[..at], &pattern[at + run..])
            }
            None => format!("{pattern} ({n})"),
        };
        let ext = if path.is_dir() {
            String::new()
        } else {
            path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default()
        };
        let parent = path.parent().ok_or_else(|| path.display().to_string())?;
        targets.push(parent.join(format!("{stem}{ext}")));
    }
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    let sources: Vec<String> = paths.iter().map(|p| lower(p)).collect();
    for (i, target) in targets.iter().enumerate() {
        let key = lower(target);
        let twice = targets[..i].iter().any(|t| lower(t) == key);
        // Taken by an item that is not being renamed (one of the batch frees its name).
        let taken = target.exists() && !sources.contains(&key);
        if twice || taken {
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(format!("{} «{name}»", loc::t("Ім'я вже зайняте:", "Name already taken:")));
        }
    }
    Ok(targets)
}

/// Rename `paths` to `targets` (from `batch_targets`); through temporary names when a target
/// is another item's current name. The pairs done, `(now, was)` — Ctrl+Z moves them back.
pub fn batch_rename(paths: &[PathBuf], targets: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    let sources: Vec<String> = paths.iter().map(|p| lower(p)).collect();
    let crossing = targets.iter().zip(paths).any(|(t, p)| lower(t) != lower(p) && sources.contains(&lower(t)));
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (path, target) in paths.iter().zip(targets) {
        if path == target {
            continue;
        }
        let step = if crossing {
            let stage = path.with_file_name(format!(".liteshell-rename-{}-{}", std::process::id(), staged.len()));
            fs::rename(path, &stage).map(|()| stage)
        } else {
            fs::rename(path, target).map(|()| target.clone())
        };
        match step {
            Ok(now) if crossing => staged.push((now, path.clone())),
            Ok(now) => done.push((now, path.clone())),
            Err(err) => return Err(format!("{}: {err}", path.display())).inspect_err(|_| undo_pairs(&done, &staged)),
        }
    }
    for ((stage, was), target) in staged.iter().zip(targets.iter().zip(paths).filter(|(t, p)| t != p).map(|(t, _)| t)) {
        if let Err(err) = fs::rename(stage, target) {
            undo_pairs(&done, &staged);
            return Err(format!("{}: {err}", was.display()));
        }
        done.push((target.clone(), was.clone()));
    }
    Ok(done)
}

/// A failed batch puts back what it moved (best effort).
fn undo_pairs(done: &[(PathBuf, PathBuf)], staged: &[(PathBuf, PathBuf)]) {
    for (now, was) in done.iter().chain(staged) {
        if now.exists() && !was.exists() {
            let _ = fs::rename(now, was);
        }
    }
}

/// A search through a folder and its subfolders (Enter in the filter field), on a thread of
/// its own: the found rows grow in `found` (each named by its path under the folder), `done`
/// once the walk ends; dropped — the walk stops.
pub struct Search {
    pub query: String,
    pub found: std::sync::Arc<std::sync::Mutex<Vec<FileEntry>>>,
    pub done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// At most this many rows (a search for «e» on a drive is not a list anyone reads).
const SEARCH_MAX: usize = 5000;

/// Start a search under `root` for names containing `query` (case-insensitive); `wake` is
/// called (on the search thread) when rows came in and when it ends.
pub fn search(root: &Path, query: &str, show_hidden: bool, wake: impl Fn() + Send + 'static) -> Search {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    let found = Arc::new(Mutex::new(Vec::new()));
    let done = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let (root, needle) = (root.to_path_buf(), parse_query(query));
    let (found_t, done_t, cancel_t) = (found.clone(), done.clone(), cancel.clone());
    let _ = std::thread::Builder::new().name("liteshell-search".into()).spawn(move || {
        let mut queue = std::collections::VecDeque::from([root.clone()]);
        let mut batch: Vec<FileEntry> = Vec::new();
        let mut total = 0usize;
        let mut last_wake = std::time::Instant::now();
        while let Some(dir) = queue.pop_front() {
            if cancel_t.load(Ordering::Relaxed) || total >= SEARCH_MAX {
                break;
            }
            let Ok(rows) = list_dir_with(&dir, show_hidden) else {
                continue;
            };
            let today = today();
            for mut row in rows {
                // Junctions and symlinks are not walked into (loops, the same files twice).
                let link = fs::symlink_metadata(&row.path).is_ok_and(|m| m.file_type().is_symlink());
                if row.is_dir && !link {
                    queue.push_back(row.path.clone());
                }
                if needle.matches(&row, today) && total < SEARCH_MAX {
                    if let Ok(rel) = row.path.strip_prefix(&root) {
                        row.name = rel.display().to_string();
                    }
                    batch.push(row);
                    total += 1;
                }
            }
            if !batch.is_empty() && last_wake.elapsed() >= std::time::Duration::from_millis(150) {
                found_t.lock().unwrap_or_else(|e| e.into_inner()).append(&mut batch);
                last_wake = std::time::Instant::now();
                wake();
            }
        }
        found_t.lock().unwrap_or_else(|e| e.into_inner()).append(&mut batch);
        done_t.store(true, Ordering::Relaxed);
        wake();
    });
    Search { query: query.trim().to_string(), found, done, cancel }
}

/// Take a rename / move back (Ctrl+Z) or do it again (Ctrl+Y): the step that would reverse
/// what was just done, `None` when nothing could be moved (a name taken meanwhile).
pub fn undo_moves(step: &Undo) -> Option<Undo> {
    match step {
        Undo::Renamed { from, to } => {
            (!from.exists() && fs::rename(to, from).is_ok()).then(|| Undo::Renamed { from: to.clone(), to: from.clone() })
        }
        Undo::Moved(pairs) => {
            let mut back = Vec::new();
            for (now, was) in pairs {
                if !was.exists() && fs::rename(now, was).is_ok() {
                    back.push((was.clone(), now.clone()));
                }
            }
            (!back.is_empty()).then_some(Undo::Moved(back))
        }
        Undo::Created(_) => None,
    }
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
mod batch_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("LiteShellBatch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn search_finds_names_in_subfolders() {
        let dir = temp_dir("search");
        fs::create_dir_all(dir.join("one").join("two")).unwrap();
        fs::write(dir.join("Report.txt"), b"x").unwrap();
        fs::write(dir.join("one").join("two").join("old report.md"), b"x").unwrap();
        fs::write(dir.join("one").join("other.txt"), b"x").unwrap();
        let s = search(&dir, "REPORT", false, || {});
        let start = std::time::Instant::now();
        while !s.done.load(std::sync::atomic::Ordering::Relaxed) && start.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut names: Vec<String> = s.found.lock().unwrap().iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["Report.txt", r"one\two\old report.md"]);
        drop(s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_paths_list_and_rename() {
        let dir = temp_dir("long");
        let mut deep = dir.clone();
        while deep.as_os_str().len() < 300 {
            deep = deep.join("a-rather-long-folder-name-for-the-test");
        }
        fs::create_dir_all(&deep).unwrap();
        let file = deep.join("file.txt");
        fs::write(&file, b"x").unwrap();
        let rows = list_dir_with(&deep, false).unwrap();
        assert_eq!(rows.len(), 1);
        let targets = batch_targets("renamed", &[file.clone()]).unwrap();
        batch_rename(&[file], &targets).unwrap();
        assert!(targets[0].exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_then_redo_a_batch() {
        let dir = temp_dir("redo");
        let a = dir.join("a.txt");
        fs::write(&a, b"A").unwrap();
        let paths = vec![a.clone()];
        let targets = batch_targets("b", &paths).unwrap();
        let done = batch_rename(&paths, &targets).unwrap();
        let back = undo_moves(&Undo::Moved(done)).expect("undo");
        assert!(a.exists() && !targets[0].exists());
        let again = undo_moves(&back).expect("redo");
        assert!(!a.exists() && targets[0].exists());
        assert!(undo_moves(&again).is_some() && a.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbering_keeps_extensions_and_pads() {
        let dir = temp_dir("names");
        let paths: Vec<PathBuf> = ["b.jpg", "a.PNG", "c"].iter().map(|n| dir.join(n)).collect();
        for p in &paths {
            fs::write(p, b"x").unwrap();
        }
        let names = |pattern: &str| -> Vec<String> {
            batch_targets(pattern, &paths)
                .unwrap()
                .iter()
                .map(|t| t.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names("Trip"), ["Trip (1).jpg", "Trip (2).PNG", "Trip (3)"]);
        assert_eq!(names("IMG_###"), ["IMG_001.jpg", "IMG_002.PNG", "IMG_003"]);
        assert_eq!(names("# day"), ["1 day.jpg", "2 day.PNG", "3 day"]);
        assert!(batch_targets("a/b", &paths).is_err());
        assert!(batch_targets("  ", &paths).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_taken_name_stops_the_batch_and_crossing_names_swap() {
        let dir = temp_dir("swap");
        let a = dir.join("x (1).txt");
        let b = dir.join("x (2).txt");
        fs::write(&a, b"A").unwrap();
        fs::write(&b, b"B").unwrap();
        // Reversed order: each takes the other's name — through temporary names.
        let paths = vec![b.clone(), a.clone()];
        let targets = batch_targets("x", &paths).unwrap();
        let done = batch_rename(&paths, &targets).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"B");
        assert_eq!(fs::read(&b).unwrap(), b"A");
        assert_eq!(done.len(), 2);
        // A name held by an item outside the batch: nothing happens.
        fs::write(dir.join("y (1).txt"), b"other").unwrap();
        assert!(batch_targets("y", &[a.clone()]).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"B");
        let _ = fs::remove_dir_all(&dir);
    }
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
            modified: None, created: None, origin: None,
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

    /// Asks this PC's server service (run by hand: `cargo test -- --ignored local_shares`).
    #[test]
    #[ignore]
    fn local_shares() {
        let shares = list_dir_with(Path::new(r"\\localhost"), false).expect("localhost answers");
        for share in &shares {
            assert!(share.is_dir && share.path.to_string_lossy().starts_with(r"\\localhost\"), "{share:?}");
            assert!(!share.name.ends_with('$'));
        }
        eprintln!("localhost shares: {:?}", shares.iter().map(|s| &s.name).collect::<Vec<_>>());
    }

    #[test]
    fn network_names_and_servers() {
        assert_eq!(network_drive_name('Z', r"\\nas\media"), r"media (\\nas) (Z:)");
        assert!(network_drive_name('Y', "").ends_with("(Y:)"));
        assert_eq!(server_of(Path::new(r"\\nas")), Some("nas".to_string()));
        assert_eq!(server_of(Path::new(r"\\nas\")), Some("nas".to_string()));
        assert_eq!(server_of(Path::new(r"\\nas\media")), None);
        assert_eq!(server_of(Path::new(r"C:\nas")), None);
        assert_eq!(server_of_share(Path::new(r"\\nas\media\")), Some(PathBuf::from(r"\\nas")));
        assert_eq!(server_of_share(Path::new(r"\\nas\media\films")), None);
        assert_eq!(server_of_share(Path::new(r"C:\media")), None);
        let lnk = FileEntry { name: "Звіт.docx.lnk".into(), path: PathBuf::new(), is_dir: false, ejectable: false, size: None, modified: None , created: None, origin: None };
        assert_eq!(shown_name(&lnk, true), "Звіт.docx");
    }

    #[test]
    fn queries_parse_and_match() {
        use std::cmp::Ordering::{Greater, Less};
        let q = parse_query("звіт тип:pdf,DOCX розмір:>10мб дата:тиждень");
        assert_eq!(q.words, ["звіт"]);
        assert_eq!(q.kinds, ["pdf", "docx"]);
        assert_eq!(q.size, Some((Greater, false, 10 << 20)));
        assert_eq!(q.days, Some(6));
        assert_eq!(parse_query("size:<=1.5kb").size, Some((Less, true, 1536)));
        // Not understood: a word of the name.
        assert_eq!(parse_query("дата:вчорашня").words, ["дата:вчорашня"]);
        assert!(parse_query("   ").is_empty());
        let file = |name: &str, size: u64| FileEntry {
            name: name.into(),
            path: PathBuf::from(name),
            is_dir: false,
            ejectable: false,
            size: Some(size),
            modified: None,
            created: None, origin: None,
        };
        let big = parse_query("тип:pdf розмір:>1мб");
        assert!(big.matches(&file("Звіт.PDF", 2 << 20), None));
        assert!(!big.matches(&file("Звіт.pdf", 1000), None));
        assert!(!big.matches(&file("Звіт.docx", 2 << 20), None));
        // A date asked, none known: no match.
        assert!(!parse_query("дата:рік").matches(&file("a.txt", 1), Some(20_000)));
    }

    #[test]
    fn calendar_days_and_date_groups() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 10, 28) - days_from_civil(2026, 10, 27), 1);
        assert_eq!(days_from_civil(2025, 1, 1) - days_from_civil(2024, 12, 31), 1);
        assert_eq!(date_bucket(Some(0)).0, 0);
        assert_eq!(date_bucket(Some(1)).0, 1);
        assert_eq!(date_bucket(Some(6)).0, 2);
        assert_eq!(date_bucket(Some(400)).0, 5);
        assert_eq!(date_bucket(None).0, 6);
        let file = |name: &str, dir: bool| FileEntry {
            name: name.into(),
            path: PathBuf::from(name),
            is_dir: dir,
            ejectable: false,
            size: None,
            modified: None,
            created: None, origin: None,
        };
        let mut rows = vec![file("b.txt", false), file("a.pdf", false), file("dir", true), file("c.txt", false)];
        group_entries(&mut rows, GroupBy::Kind);
        let names: Vec<&str> = rows.iter().map(|e| e.name.as_str()).collect();
        // Folders first, then by type; the order inside a group stays.
        assert_eq!(names, ["dir", "a.pdf", "b.txt", "c.txt"]);
    }

    #[test]
    fn folder_views_are_per_folder_and_bounded() {
        let view = |px| FolderView { mode: ViewMode::Icons, icon_px: px, sort: SortKey::Size, descending: true, group: GroupBy::None };
        remember_folder_view(Path::new(r"C:\Test\Photos"), view(192));
        // The same folder however it is spelt.
        assert_eq!(folder_view(Path::new(r"c:\test\photos\")), Some(view(192)));
        assert_eq!(folder_view(Path::new(r"C:\Test\Other")), None);
        for i in 0..FOLDER_VIEWS_MAX + 5 {
            remember_folder_view(Path::new(&format!(r"C:\Many\{i}")), view(64));
        }
        // The oldest went first.
        assert_eq!(folder_view(Path::new(r"C:\Test\Photos")), None);
        assert_eq!(folder_view(Path::new(&format!(r"C:\Many\{}", FOLDER_VIEWS_MAX + 4))), Some(view(64)));
    }

    #[test]
    fn text_head_reads_text_and_refuses_binary() {
        let dir = std::env::temp_dir().join(format!("LiteShellPreviewTest-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let utf8 = dir.join("a.txt");
        fs::write(&utf8, b"\xEF\xBB\xBFfirst\nsecond\n").unwrap();
        assert_eq!(text_head(&utf8).as_deref(), Some("first\nsecond"));
        let utf16 = dir.join("b.txt");
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("тека".encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(&utf16, bytes).unwrap();
        assert_eq!(text_head(&utf16).as_deref(), Some("тека"));
        let binary = dir.join("c.txt");
        fs::write(&binary, [0x4D, 0x5A, 0x00, 0x01]).unwrap();
        assert_eq!(text_head(&binary), None);
        assert_eq!(child_count(&dir, 10), Some(3));
        assert_eq!(child_count(&dir, 2), Some(2));
        assert!(is_text_kind(Path::new("x.RS")) && !is_text_kind(Path::new("x.exe")));
        let _ = fs::remove_dir_all(&dir);
    }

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

