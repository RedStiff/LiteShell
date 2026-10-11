//! B4.2 — minimal LiteShell folder browser (Known Folders + one-level listing).
//! Full namespace/CID is out of scope; Common Item Dialog stays systemic.

use std::fs;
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
}

/// Top-level roots shown when the browser opens (Win+E).
pub fn roots() -> Vec<FileEntry> {
    let mut out = Vec::new();
    // This PC first — Explorer parity for sole-shell (drives via thin Explorer open).
    out.push(FileEntry {
        name: loc::t("Цей ПК", "This PC").to_string(),
        path: std::path::PathBuf::from("shell:MyComputerFolder"),
        is_dir: true,
    });
    push_known(&mut out, loc::t("Робочий стіл", "Desktop"), &FOLDERID_Desktop);
    push_known(
        &mut out,
        loc::t("Документи", "Documents"),
        &FOLDERID_Documents,
    );
    push_known(
        &mut out,
        loc::t("Завантаження", "Downloads"),
        &FOLDERID_Downloads,
    );
    push_known(
        &mut out,
        loc::t("Зображення", "Pictures"),
        &FOLDERID_Pictures,
    );
    push_known(&mut out, loc::t("Музика", "Music"), &FOLDERID_Music);
    push_known(&mut out, loc::t("Відео", "Videos"), &FOLDERID_Videos);
    push_known(
        &mut out,
        loc::t("Профіль користувача", "User profile"),
        &FOLDERID_Profile,
    );
    out
}

fn push_known(out: &mut Vec<FileEntry>, name: &str, id: &windows::core::GUID) {
    if let Some(path) = known_folders::known_folder(id) {
        out.push(FileEntry {
            name: name.to_string(),
            path,
            is_dir: true,
        });
    }
}

pub fn list_dir(path: &Path) -> Result<Vec<FileEntry>, String> {
    let rd = fs::read_dir(path).map_err(|err| format!("read_dir {}: {err}", path.display()))?;
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push(FileEntry { name, path, is_dir });
    }
    entries.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(entries)
}

pub fn open_path(path: &Path) {
    let s = path.to_string_lossy();
    if s.eq_ignore_ascii_case("shell:MyComputerFolder") {
        taskbar::open_explorer_home();
        return;
    }
    taskbar::shell_execute_open(&s);
}

pub fn open_in_explorer(path: &Path) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots_resolve_some_known_folders() {
        let r = roots();
        assert!(r.len() >= 3, "expected several Known Folder roots, got {}", r.len());
        assert!(r.iter().any(|e| {
            e.path
                .to_string_lossy()
                .eq_ignore_ascii_case("shell:MyComputerFolder")
        }));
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
