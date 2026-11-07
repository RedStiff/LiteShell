//! «Програми за замовчуванням» (`Microsoft.DefaultPrograms`): what opens each common kind of
//! file, and changing it with LiteShell's own picker (`open_with::show_assign` — LiteShell's
//! «Завжди» and Windows' `UserChoice`, `user_choice.rs`). Web links and e-mail are schemes
//! Windows keeps to its Settings (UCPD protects `http`/`https`): shown here, changed there.

use std::path::PathBuf;

use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

use crate::{loc, logutil};

/// One row: a kind of file (or a scheme).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    /// `.mp3`, or a scheme (`mailto`, `http`).
    pub ext: &'static str,
    pub uk: &'static str,
    pub en: &'static str,
}

impl Kind {
    pub fn label(&self) -> &'static str {
        loc::t(self.uk, self.en)
    }

    /// A scheme, not a file type: Windows' Settings change it.
    pub fn scheme(&self) -> bool {
        !self.ext.starts_with('.')
    }
}

const fn kind(ext: &'static str, uk: &'static str, en: &'static str) -> Kind {
    Kind { ext, uk, en }
}

/// The groups of the page, as Windows' «Програми за замовчуванням» has them.
pub const GROUPS: &[(&str, &str, &[Kind])] = &[
    (
        "Інтернет і пошта",
        "Web and e-mail",
        &[kind("http", "Веб-переглядач", "Web browser"), kind(".html", "Веб-сторінки (.html)", "Web pages (.html)"), kind("mailto", "Електронна пошта", "E-mail")],
    ),
    (
        "Документи",
        "Documents",
        &[kind(".pdf", "PDF", "PDF"), kind(".txt", "Текст (.txt)", "Text (.txt)"), kind(".docx", "Документи Word (.docx)", "Word documents (.docx)"), kind(".xlsx", "Таблиці (.xlsx)", "Spreadsheets (.xlsx)")],
    ),
    (
        "Мультимедіа",
        "Media",
        &[
            kind(".jpg", "Фото (.jpg)", "Photos (.jpg)"),
            kind(".png", "Зображення (.png)", "Images (.png)"),
            kind(".mp3", "Музика (.mp3)", "Music (.mp3)"),
            kind(".mp4", "Відео (.mp4)", "Video (.mp4)"),
            kind(".mkv", "Відео (.mkv)", "Video (.mkv)"),
        ],
    ),
    ("Архіви", "Archives", &[kind(".zip", "ZIP", "ZIP"), kind(".7z", "7z", "7z"), kind(".rar", "RAR", "RAR")]),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub ext: String,
    /// The program, or empty when none is set.
    pub program: String,
    /// LiteShell's own choice (not Windows').
    pub own: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    /// A type the user looked up (`.ext` typed on the page).
    pub custom: Option<Row>,
}

fn row(ext: &str) -> Row {
    match crate::open_with::program_for(ext) {
        Some((program, own)) => Row { ext: ext.to_string(), program, own },
        None => Row { ext: ext.to_string(), ..Default::default() },
    }
}

/// Everything the page shows (blocking: COM — an STA thread of its own).
pub fn snapshot(custom: Option<String>) -> Snapshot {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let rows = GROUPS.iter().flat_map(|(_, _, kinds)| kinds.iter()).map(|k| row(k.ext)).collect::<Vec<_>>();
    let custom = custom.as_deref().and_then(normalize_ext).map(|e| row(&e));
    logutil::info(&format!("defaults: {} types read", rows.len()));
    Snapshot { rows, custom }
}

/// `mp3`, `.MP3`, ` .mp3 ` → `.mp3`; `None` for what is not an extension.
pub fn normalize_ext(text: &str) -> Option<String> {
    let t = text.trim().trim_start_matches('*').trim_start_matches('.').to_lowercase();
    (!t.is_empty() && t.len() <= 16 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')).then(|| format!(".{t}"))
}

/// LiteShell's picker for the type (the file is not opened: a name for its title only).
pub fn change(ext: &str, label: &str) {
    // «Текст (.txt)» → «Текст»: the extension comes once, from `ext`.
    let label = label.split(" (").next().unwrap_or(label);
    let name: String = label.chars().filter(|c| !r#"\/:*?"<>|"#.contains(*c)).collect();
    let file = if name.trim().is_empty() { format!("file{ext}") } else { format!("{}{ext}", name.trim()) };
    let path: PathBuf = std::env::temp_dir().join(file);
    crate::open_with::show_assign(&path);
}

/// Windows' own Settings page for defaults (web browser, e-mail — the schemes).
pub fn open_settings() {
    crate::shell_ops::open_windows_settings("ms-settings:defaultapps");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(normalize_ext(" .MP3 ").as_deref(), Some(".mp3"));
        assert_eq!(normalize_ext("*.tar").as_deref(), Some(".tar"));
        assert_eq!(normalize_ext("mkv").as_deref(), Some(".mkv"));
        assert_eq!(normalize_ext("a b"), None);
        assert_eq!(normalize_ext(""), None);
    }

    #[test]
    fn schemes_are_marked() {
        let all: Vec<&Kind> = GROUPS.iter().flat_map(|(_, _, k)| k.iter()).collect();
        assert!(all.iter().any(|k| k.ext == "http" && k.scheme()));
        assert!(all.iter().all(|k| k.scheme() || k.ext.starts_with('.')));
    }

    /// Live: what opens the common types (no change).
    #[test]
    #[ignore]
    fn live_snapshot() {
        for r in snapshot(Some("log".into())).rows {
            eprintln!("{} → {} own={}", r.ext, r.program, r.own);
        }
    }
}
