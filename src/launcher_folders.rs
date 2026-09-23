//! Chrome OS Start launcher folders.
//! File: `%LOCALAPPDATA%\LiteShell\launcher_folders.json`.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::logutil;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderItem {
    pub path: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LauncherFolder {
    pub id: String,
    pub title: String,
    pub items: Vec<FolderItem>,
}

pub fn folders_path() -> PathBuf {
    logutil::app_dir().join("launcher_folders.json")
}

pub fn load() -> Vec<LauncherFolder> {
    let path = folders_path();
    match fs::read_to_string(&path) {
        Ok(text) => match from_json(&text) {
            Ok(folders) => folders,
            Err(err) => {
                logutil::error(&format!("launcher_folders.json parse: {err}"));
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

pub fn save(folders: &[LauncherFolder]) {
    if cfg!(test) {
        return;
    }
    let path = folders_path();
    match to_json(folders) {
        Ok(text) => {
            if let Err(err) = fs::write(&path, text) {
                logutil::error(&format!("launcher_folders.json write: {err}"));
            }
        }
        Err(err) => logutil::error(&format!("launcher_folders.json encode: {err}")),
    }
}

pub fn to_json(folders: &[LauncherFolder]) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(folders)
}

pub fn from_json(text: &str) -> Result<Vec<LauncherFolder>, serde_json::Error> {
    serde_json::from_str(text)
}

/// Merge two launcher shortcuts into a folder (or append into an existing folder id).
pub fn merge_into_folder(
    folders: &mut Vec<LauncherFolder>,
    target_folder_id: Option<&str>,
    a: FolderItem,
    b: FolderItem,
) -> String {
    if let Some(id) = target_folder_id {
        if let Some(folder) = folders.iter_mut().find(|f| f.id == id) {
            push_unique(&mut folder.items, a);
            push_unique(&mut folder.items, b);
            return id.to_string();
        }
    }
    let id = next_folder_id(folders);
    let title = "Folder".into();
    let mut items = Vec::new();
    push_unique(&mut items, a);
    push_unique(&mut items, b);
    folders.push(LauncherFolder {
        id: id.clone(),
        title,
        items,
    });
    id
}

/// Move every item from `source_id` into `target_id` and drop the source folder.
pub fn merge_folders(
    folders: &mut Vec<LauncherFolder>,
    source_id: &str,
    target_id: &str,
) -> bool {
    if source_id == target_id {
        return false;
    }
    let Some(source_index) = folders.iter().position(|folder| folder.id == source_id) else {
        return false;
    };
    if !folders.iter().any(|folder| folder.id == target_id) {
        return false;
    }
    let items = folders.remove(source_index).items;
    let Some(target) = folders.iter_mut().find(|folder| folder.id == target_id) else {
        return false;
    };
    for item in items {
        push_unique(&mut target.items, item);
    }
    true
}

pub fn unpack_folder(folders: &mut Vec<LauncherFolder>, id: &str) -> Vec<FolderItem> {
    let Some(index) = folders.iter().position(|f| f.id == id) else {
        return Vec::new();
    };
    folders.remove(index).items
}

pub fn add_item_to_folder(folders: &mut Vec<LauncherFolder>, id: &str, item: FolderItem) -> bool {
    let Some(folder) = folders.iter_mut().find(|f| f.id == id) else {
        return false;
    };
    push_unique(&mut folder.items, item);
    true
}

pub fn remove_item_from_folder(folders: &mut [LauncherFolder], id: &str, path: &str) -> bool {
    let Some(folder) = folders.iter_mut().find(|f| f.id == id) else {
        return false;
    };
    let before = folder.items.len();
    folder.items.retain(|item| !item.path.eq_ignore_ascii_case(path));
    folder.items.len() != before
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn ensure_named_folder(folders: &mut Vec<LauncherFolder>, title: &str) -> String {
    let trimmed = title.trim();
    let title = if trimmed.is_empty() {
        "Folder".to_string()
    } else {
        trimmed.to_string()
    };
    if let Some(folder) = folders
        .iter()
        .find(|folder| folder.title.eq_ignore_ascii_case(&title))
    {
        return folder.id.clone();
    }
    let id = next_folder_id(folders);
    folders.push(LauncherFolder {
        id: id.clone(),
        title,
        items: Vec::new(),
    });
    id
}

pub fn rename_folder(folders: &mut [LauncherFolder], id: &str, title: &str) -> bool {
    let Some(folder) = folders.iter_mut().find(|f| f.id == id) else {
        return false;
    };
    let trimmed = title.trim();
    folder.title = if trimmed.is_empty() {
        "Folder".into()
    } else {
        trimmed.to_string()
    };
    true
}

pub fn paths_in_any_folder(folders: &[LauncherFolder], path: &str) -> bool {
    folders.iter().any(|f| {
        f.items
            .iter()
            .any(|item| item.path.eq_ignore_ascii_case(path))
    })
}

fn push_unique(items: &mut Vec<FolderItem>, item: FolderItem) {
    if item.path.is_empty() {
        return;
    }
    if items
        .iter()
        .any(|existing| existing.path.eq_ignore_ascii_case(&item.path))
    {
        return;
    }
    items.push(item);
}

pub fn next_folder_id(folders: &[LauncherFolder]) -> String {
    let max = folders
        .iter()
        .filter_map(|f| f.id.strip_prefix("folder-")?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    format!("folder-{}", max.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_two_icons_creates_folder() {
        let mut folders = Vec::new();
        let id = merge_into_folder(
            &mut folders,
            None,
            FolderItem {
                path: r"C:\a.lnk".into(),
                title: "A".into(),
            },
            FolderItem {
                path: r"C:\b.lnk".into(),
                title: "B".into(),
            },
        );
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].id, id);
        assert_eq!(folders[0].items.len(), 2);
    }

    #[test]
    fn unpack_returns_items_and_removes_folder() {
        let mut folders = vec![LauncherFolder {
            id: "folder-1".into(),
            title: "Folder".into(),
            items: vec![
                FolderItem {
                    path: r"C:\a.lnk".into(),
                    title: "A".into(),
                },
                FolderItem {
                    path: r"C:\b.lnk".into(),
                    title: "B".into(),
                },
            ],
        }];
        let items = unpack_folder(&mut folders, "folder-1");
        assert!(folders.is_empty());
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn move_item_between_named_folders() {
        let mut folders = Vec::new();
        let a = ensure_named_folder(&mut folders, "A");
        let b = ensure_named_folder(&mut folders, "B");
        assert_ne!(a, b);
        assert!(add_item_to_folder(
            &mut folders,
            &a,
            FolderItem {
                path: r"C:\x.lnk".into(),
                title: "X".into(),
            },
        ));
        assert!(remove_item_from_folder(&mut folders, &a, r"C:\x.lnk"));
        assert!(add_item_to_folder(
            &mut folders,
            &b,
            FolderItem {
                path: r"C:\x.lnk".into(),
                title: "X".into(),
            },
        ));
        assert!(folders
            .iter()
            .find(|f| f.id == b)
            .is_some_and(|f| f.items.len() == 1));
    }

    #[test]
    fn json_roundtrip() {
        let folders = vec![LauncherFolder {
            id: "folder-1".into(),
            title: "Games".into(),
            items: vec![FolderItem {
                path: r"C:\game.lnk".into(),
                title: "Game".into(),
            }],
        }];
        let json = to_json(&folders).expect("encode");
        let parsed = from_json(&json).expect("decode");
        assert_eq!(parsed, folders);
    }

    #[test]
    fn empty_path_is_not_pushed() {
        let mut folders = Vec::new();
        merge_into_folder(
            &mut folders,
            None,
            FolderItem {
                path: r"C:\a.lnk".into(),
                title: "A".into(),
            },
            FolderItem {
                path: String::new(),
                title: String::new(),
            },
        );
        assert_eq!(folders[0].items.len(), 1);
    }

    #[test]
    fn add_item_to_existing_folder() {
        let mut folders = vec![LauncherFolder {
            id: "folder-1".into(),
            title: "Folder".into(),
            items: vec![FolderItem {
                path: r"C:\a.lnk".into(),
                title: "A".into(),
            }],
        }];
        assert!(add_item_to_folder(
            &mut folders,
            "folder-1",
            FolderItem {
                path: r"C:\b.lnk".into(),
                title: "B".into(),
            },
        ));
        assert_eq!(folders[0].items.len(), 2);
        assert!(!add_item_to_folder(
            &mut folders,
            "missing",
            FolderItem {
                path: r"C:\c.lnk".into(),
                title: "C".into(),
            },
        ));
    }

    #[test]
    fn merge_folders_concatenates_and_removes_source() {
        let mut folders = vec![
            LauncherFolder {
                id: "folder-1".into(),
                title: "A".into(),
                items: vec![FolderItem {
                    path: r"C:\a.lnk".into(),
                    title: "A".into(),
                }],
            },
            LauncherFolder {
                id: "folder-2".into(),
                title: "B".into(),
                items: vec![
                    FolderItem {
                        path: r"C:\b.lnk".into(),
                        title: "B".into(),
                    },
                    FolderItem {
                        path: r"C:\a.lnk".into(),
                        title: "A dup".into(),
                    },
                ],
            },
        ];
        assert!(merge_folders(&mut folders, "folder-1", "folder-2"));
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].id, "folder-2");
        assert_eq!(folders[0].title, "B");
        assert_eq!(folders[0].items.len(), 2);
        assert!(!merge_folders(&mut folders, "folder-2", "folder-2"));
        assert!(!merge_folders(&mut folders, "missing", "folder-2"));
    }

    #[test]
    fn next_id_survives_unpack_hole() {
        let folders = vec![LauncherFolder {
            id: "folder-2".into(),
            title: "Left".into(),
            items: vec![],
        }];
        assert_eq!(next_folder_id(&folders), "folder-3");
        assert_eq!(next_folder_id(&[]), "folder-1");
    }

    #[test]
    fn paths_in_folder_are_case_insensitive() {
        let folders = vec![LauncherFolder {
            id: "folder-1".into(),
            title: "F".into(),
            items: vec![FolderItem {
                path: r"C:\Apps\Foo.lnk".into(),
                title: "Foo".into(),
            }],
        }];
        assert!(paths_in_any_folder(&folders, r"c:\apps\foo.lnk"));
        assert!(!paths_in_any_folder(&folders, r"C:\Apps\Bar.lnk"));
    }

    #[test]
    fn rename_folder_keeps_items() {
        let mut folders = vec![LauncherFolder {
            id: "folder-1".into(),
            title: "Folder".into(),
            items: vec![FolderItem {
                path: r"C:\a.lnk".into(),
                title: "A".into(),
            }],
        }];
        assert!(rename_folder(&mut folders, "folder-1", "  Ігри  "));
        assert_eq!(folders[0].title, "Ігри");
        assert_eq!(folders[0].items.len(), 1);
        assert!(rename_folder(&mut folders, "folder-1", "   "));
        assert_eq!(folders[0].title, "Folder");
        assert!(!rename_folder(&mut folders, "missing", "X"));
    }
}
