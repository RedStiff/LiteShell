//! Known Folder paths via `SHGetKnownFolderPath` (not `%APPDATA%` / `%ProgramData%`).

use std::path::PathBuf;

use windows::core::GUID;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    SHGetKnownFolderPath, FOLDERID_CommonPrograms, FOLDERID_LocalAppData, FOLDERID_Programs,
    FOLDERID_QuickLaunch, FOLDERID_UserPinned, KF_FLAG_DEFAULT,
};

pub fn programs() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs)
}

pub fn common_programs() -> Option<PathBuf> {
    known_folder(&FOLDERID_CommonPrograms)
}

pub fn quick_launch() -> Option<PathBuf> {
    known_folder(&FOLDERID_QuickLaunch)
}

pub fn user_pinned() -> Option<PathBuf> {
    known_folder(&FOLDERID_UserPinned)
}

pub fn local_app_data() -> Option<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let pw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let ptr = pw.0;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let path = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(Some(ptr.cast()));
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_roots_resolve_on_this_machine() {
        let user = programs().expect("FOLDERID_Programs");
        let common = common_programs().expect("FOLDERID_CommonPrograms");
        assert!(user.as_os_str().len() > 3);
        assert!(common.as_os_str().len() > 3);
        assert!(user
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("programs"));
        assert!(common
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("programs"));
    }

    #[test]
    fn local_app_data_resolves() {
        let path = local_app_data().expect("FOLDERID_LocalAppData");
        let lower = path.to_string_lossy().to_ascii_lowercase();
        assert!(lower.contains("appdata") || lower.contains("local"));
    }
}
