//! LiteShell's «Шрифти» (`shell:Fonts` is an Explorer folder page). Families from GDI
//! (`EnumFontFamiliesExW`), their files from the `Fonts` keys (HKLM — the system's, HKCU —
//! installed for this user). A preview is the family's name drawn in it by GDI into a small
//! bitmap (no egui font atlas rebuild per font). Install / remove are per user — no
//! administrator: the file goes to `%LOCALAPPDATA%\Microsoft\Windows\Fonts`, its HKCU value
//! is written, `AddFontResourceExW` + `WM_FONTCHANGE`.

use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AddFontResourceExW, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, EnumFontFamiliesExW,
    GetDC, GetTextExtentPoint32W, ReleaseDC, RemoveFontResourceExW, SelectObject, SetBkMode, SetTextColor, TextOutW,
    ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS,
    FONT_RESOURCE_CHARACTERISTICS, LOGFONTW, OUT_DEFAULT_PRECIS, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_FONTCHANGE};

use crate::{loc, logutil};

// ---- opening the page ----

type Opener = Box<dyn Fn() + Send + Sync>;
static OPENER: std::sync::OnceLock<Opener> = std::sync::OnceLock::new();

pub fn set_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = OPENER.set(Box::new(opener));
}

/// Show the page; `false` when the UI is not up (a caller falls back to the classic route).
pub fn open() -> bool {
    match OPENER.get() {
        Some(open) => {
            open();
            true
        }
        None => false,
    }
}

// ---- the list ----

/// One registered font file (a value of a `Fonts` key).
#[derive(Clone, Debug, Default)]
pub struct FontFile {
    /// The value name: «Arial Bold (TrueType)».
    pub name: String,
    pub path: PathBuf,
    /// Installed for this user (HKCU) — removable without rights.
    pub user: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Family {
    pub name: String,
    /// A symbol font (its characters are not letters).
    pub symbol: bool,
    pub files: Vec<FontFile>,
}

impl Family {
    pub fn user_installed(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.user)
    }

    /// «Bold, Italic, …» — the styles its files name.
    pub fn styles(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        for f in &self.files {
            let style = style_of(&f.name, &self.name);
            if !out.contains(&style) {
                out.push(style);
            }
        }
        out.join(", ")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub families: Vec<Family>,
}

const FONTS_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// «Arial Bold (TrueType)» → «Arial Bold».
pub fn strip_kind(name: &str) -> &str {
    match name.rfind(" (") {
        Some(at) if name.ends_with(')') => &name[..at],
        _ => name,
    }
}

/// The style a file's value name gives after the family: «Bold Italic», or «Regular».
pub fn style_of(value_name: &str, family: &str) -> String {
    let base = strip_kind(value_name);
    // «Cambria & Cambria Math»: the part that names this family.
    let part = base.split(" & ").find(|p| p.starts_with(family)).unwrap_or(base);
    let rest = part.strip_prefix(family).unwrap_or(part).trim();
    if rest.is_empty() || rest.starts_with('&') {
        loc::t("Звичайний", "Regular").into()
    } else {
        rest.to_string()
    }
}

/// Words that name a style, not another family («Courier New» is its own family, «Arial
/// Black» is Arial's).
const STYLE_WORDS: [&str; 26] = [
    "regular", "normal", "bold", "italic", "oblique", "light", "semilight", "extralight", "ultralight", "xlight",
    "thin", "hairline", "medium", "demi", "demibold", "semibold", "extrabold", "ultrabold", "black", "heavy",
    "condensed", "semicondensed", "extracondensed", "expanded", "book", "roman",
];

/// `rest` (after a family name) is only style words.
/// GDI cuts face names at 31 characters: a cut last word counts if it starts a style word.
fn only_style(rest: &str) -> bool {
    let words: Vec<String> = rest.split_whitespace().map(str::to_ascii_lowercase).collect();
    words.iter().enumerate().all(|(i, w)| {
        STYLE_WORDS.contains(&w.as_str()) || (i + 1 == words.len() && w.len() >= 4 && STYLE_WORDS.iter().any(|s| s.starts_with(w.as_str())))
    })
}

/// Does a value name belong to `family`: the family name, then nothing or style words only?
pub fn belongs(value_name: &str, family: &str) -> bool {
    let base = strip_kind(value_name);
    base.split(" & ").any(|part| {
        part == family || (part.len() > family.len() && part.starts_with(family) && part.as_bytes()[family.len()] == b' ' && only_style(&part[family.len()..]))
    })
}

fn system_fonts_dir() -> PathBuf {
    PathBuf::from(crate::taskbar::expand_env_path(r"%SystemRoot%\Fonts"))
}

fn user_fonts_dir() -> PathBuf {
    PathBuf::from(crate::taskbar::expand_env_path(r"%LOCALAPPDATA%\Microsoft\Windows\Fonts"))
}

fn registry_files(root: HKEY, user: bool) -> Vec<FontFile> {
    let mut out = Vec::new();
    let path = wide(FONTS_KEY);
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(root, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) } != ERROR_SUCCESS {
        return out;
    }
    for index in 0.. {
        let mut name = [0u16; 512];
        let mut name_len = name.len() as u32;
        let mut data = [0u16; 1024];
        let mut data_len = (data.len() * 2) as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let got = unsafe {
            RegEnumValueW(
                key,
                index,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind.0),
                Some(data.as_mut_ptr() as *mut u8),
                Some(&mut data_len),
            )
        };
        if got != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        let units = (data_len as usize / 2).min(data.len());
        let end = data[..units].iter().position(|&u| u == 0).unwrap_or(units);
        let file = String::from_utf16_lossy(&data[..end]);
        if file.is_empty() {
            continue;
        }
        // A bare file name is in the system folder.
        let p = PathBuf::from(crate::taskbar::expand_env_path(&file));
        let path = if p.is_absolute() { p } else { system_fonts_dir().join(p) };
        out.push(FontFile { name, path, user });
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
    out
}

unsafe extern "system" fn on_family(lf: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, lparam: LPARAM) -> i32 {
    let out = unsafe { &mut *(lparam.0 as *mut Vec<(String, bool)>) };
    let Some(lf) = (unsafe { lf.as_ref() }) else { return 1 };
    let end = lf.lfFaceName.iter().position(|&u| u == 0).unwrap_or(lf.lfFaceName.len());
    let name = String::from_utf16_lossy(&lf.lfFaceName[..end]);
    // `@Name`: the vertical twin of a CJK family.
    if !name.is_empty() && !name.starts_with('@') && !out.iter().any(|(n, _)| n == &name) {
        out.push((name, lf.lfCharSet.0 == 2)); // SYMBOL_CHARSET
    }
    1
}

fn gdi_families() -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    unsafe {
        let dc = GetDC(None);
        let lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        EnumFontFamiliesExW(dc, &lf, Some(on_family), LPARAM(&mut out as *mut _ as isize), 0);
        ReleaseDC(None, dc);
    }
    out
}

/// Every family (blocking — off the UI thread).
pub fn snapshot() -> Snapshot {
    let mut files = registry_files(HKEY_LOCAL_MACHINE, false);
    files.extend(registry_files(HKEY_CURRENT_USER, true));
    let mut families: Vec<Family> = gdi_families()
        .into_iter()
        .map(|(name, symbol)| {
            let mine: Vec<FontFile> = files.iter().filter(|f| belongs(&f.name, &name)).cloned().collect();
            Family { name, symbol, files: mine }
        })
        .collect();
    // A family whose name extends another's («Bahnschrift Light», «Arial Black») is one of
    // its styles, as the folder groups them: the files are under the shorter one already.
    let names: Vec<(String, bool)> = families.iter().map(|f| (f.name.clone(), !f.files.is_empty())).collect();
    families.retain(|f| {
        !names.iter().any(|(p, has)| *has && p != &f.name && f.name.starts_with(&format!("{p} ")) && only_style(&f.name[p.len()..]))
    });
    families.sort_by_key(|f| f.name.to_lowercase());
    logutil::info(&format!("fonts: {} families, {} files", families.len(), files.len()));
    Snapshot { families }
}

// ---- preview ----

/// `text` drawn in `family` at `px` height: (width, height, RGBA — white with coverage as
/// alpha, to tint). `None` if GDI drew nothing.
pub fn render_sample(family: &str, text: &str, px: i32, max_width: i32) -> Option<(usize, usize, Vec<u8>)> {
    let face = wide(family);
    let line = wide(text);
    let line = &line[..line.len() - 1];
    unsafe {
        let font = CreateFontW(
            -px,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        );
        if font.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        let old_font = SelectObject(dc, font.into());
        let mut size = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(dc, line, &mut size);
        let w = size.cx.clamp(1, max_width) as usize;
        let h = (size.cy.max(px) + 2) as usize;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            SelectObject(dc, old_font);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
            return None;
        };
        let old_bitmap = SelectObject(dc, bitmap.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00ff_ffff));
        let _ = TextOutW(dc, 0, 1, line);
        let src = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
        let mut rgba = Vec::with_capacity(w * h * 4);
        let mut any = false;
        for px in src.chunks_exact(4) {
            let a = px[0].max(px[1]).max(px[2]);
            any |= a > 0;
            rgba.extend_from_slice(&[255, 255, 255, a]);
        }
        SelectObject(dc, old_bitmap);
        SelectObject(dc, old_font);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        any.then_some((w, h, rgba))
    }
}

// ---- install / remove (this user) ----

fn broadcast_font_change() {
    unsafe {
        let mut result = 0usize;
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_FONTCHANGE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 1000, Some(&mut result));
    }
}

/// Is this a font file Windows installs?
pub fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc" | "fon" | "fnt"))
}

/// The HKCU value name for a file: «<stem> (TrueType)» / «(OpenType)».
pub fn value_name_for(path: &Path) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let kind = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("otf") | Some("otc") => "OpenType",
        _ => "TrueType",
    };
    format!("{stem} ({kind})")
}

/// Install font files for this user.
pub fn install(paths: &[PathBuf]) -> Result<usize, String> {
    let dir = user_fonts_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let key_path = wide(FONTS_KEY);
    let mut key = HKEY::default();
    let got = unsafe {
        windows::Win32::System::Registry::RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            None,
            PCWSTR::null(),
            windows::Win32::System::Registry::REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if got != ERROR_SUCCESS {
        return Err(format!("HKCU Fonts: {got:?}"));
    }
    let mut done = 0;
    let mut errors = Vec::new();
    for src in paths.iter().filter(|p| is_font_file(p)) {
        let Some(file_name) = src.file_name() else { continue };
        let dst = dir.join(file_name);
        if dst != *src {
            if let Err(e) = std::fs::copy(src, &dst) {
                errors.push(format!("{}: {e}", src.display()));
                continue;
            }
        }
        let dst_w = wide(&dst.to_string_lossy());
        if unsafe { AddFontResourceExW(PCWSTR(dst_w.as_ptr()), FONT_RESOURCE_CHARACTERISTICS(0), None) } == 0 {
            errors.push(format!("{}: {}", src.display(), loc::t("не шрифт або пошкоджений", "not a font or damaged")));
            let _ = std::fs::remove_file(&dst);
            continue;
        }
        let name = wide(&value_name_for(&dst));
        let data: Vec<u8> = dst_w.iter().flat_map(|u| u.to_le_bytes()).collect();
        unsafe {
            let _ = RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(&data));
        }
        done += 1;
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
    if done > 0 {
        broadcast_font_change();
    }
    logutil::info(&format!("fonts: installed {done}, errors {errors:?}"));
    if errors.is_empty() {
        Ok(done)
    } else {
        Err(errors.join("; "))
    }
}

/// Remove a family's user-installed files (system ones need an administrator: not here).
pub fn remove_user(family: &Family) -> Result<(), String> {
    let key_path = wide(FONTS_KEY);
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_path.as_ptr()), None, KEY_SET_VALUE, &mut key) } != ERROR_SUCCESS {
        return Err("HKCU Fonts".into());
    }
    let mut errors = Vec::new();
    for f in family.files.iter().filter(|f| f.user) {
        let path_w = wide(&f.path.to_string_lossy());
        unsafe {
            let _ = RemoveFontResourceExW(PCWSTR(path_w.as_ptr()), 0, None);
            let name = wide(&f.name);
            let _ = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
        }
        // Only a file in the user's own fonts folder is deleted.
        if f.path.starts_with(user_fonts_dir()) {
            if let Err(e) = std::fs::remove_file(&f.path) {
                errors.push(format!("{}: {e}", f.path.display()));
            }
        }
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
    broadcast_font_change();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// The font files' picker (several, `.ttf` / `.otf` / `.ttc`).
pub fn pick_files(owner: Option<windows::Win32::Foundation::HWND>) -> Vec<PathBuf> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, SIGDN_FILESYSPATH};
    let mut out = Vec::new();
    unsafe {
        let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else {
            return out;
        };
        let name = wide(loc::t("Шрифти", "Fonts"));
        let spec = wide("*.ttf;*.otf;*.ttc;*.otc;*.fon");
        let filters = [COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }];
        let _ = dialog.SetFileTypes(&filters);
        let title = wide(loc::t("Встановити шрифти", "Install fonts"));
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
        if let Ok(options) = dialog.GetOptions() {
            let _ = dialog.SetOptions(options | FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST);
        }
        if dialog.Show(owner).is_err() {
            return out;
        }
        let Ok(items) = dialog.GetResults() else { return out };
        let count = items.GetCount().unwrap_or(0);
        for i in 0..count {
            if let Ok(item) = items.GetItemAt(i) {
                if let Ok(p) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    out.push(PathBuf::from(p.to_string().unwrap_or_default()));
                    windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_and_styles() {
        assert!(belongs("Arial (TrueType)", "Arial"));
        assert!(belongs("Arial Bold Italic (TrueType)", "Arial"));
        assert!(!belongs("Arial Black (TrueType)", "Arial Narrow"));
        assert!(!belongs("Arialish (TrueType)", "Arial"));
        assert!(belongs("Cambria & Cambria Math (TrueType)", "Cambria Math"));
        assert!(!belongs("Courier New Bold (TrueType)", "Courier"));
        assert!(belongs("Courier New Bold (TrueType)", "Courier New"));
        assert!(belongs("Bahnschrift Light SemiCondensed (TrueType)", "Bahnschrift"));
        assert!(only_style(" SemiBold SemiConden"));
        assert_eq!(style_of("Cambria & Cambria Math (TrueType)", "Cambria Math"), loc::t("Звичайний", "Regular"));
        assert_eq!(style_of("Arial Bold Italic (TrueType)", "Arial"), "Bold Italic");
        assert_eq!(strip_kind("Segoe UI (TrueType)"), "Segoe UI");
        assert_eq!(value_name_for(Path::new(r"C:\x\Inter.otf")), "Inter (OpenType)");
        assert!(is_font_file(Path::new("a.TTF")) && !is_font_file(Path::new("a.txt")));
    }

    #[test]
    #[ignore = "installs a copy of a system font for this user, then removes it"]
    fn live_install_remove() {
        let src = system_fonts_dir().join("ebrima.ttf");
        let tmp = std::env::temp_dir().join("LiteShellFontTest.ttf");
        std::fs::copy(&src, &tmp).unwrap();
        assert_eq!(install(&[tmp.clone()]).unwrap(), 1);
        let dst = user_fonts_dir().join("LiteShellFontTest.ttf");
        assert!(dst.is_file());
        let files = registry_files(HKEY_CURRENT_USER, true);
        let mine: Vec<FontFile> = files.into_iter().filter(|f| f.name == "LiteShellFontTest (TrueType)").collect();
        assert_eq!(mine.len(), 1, "registered");
        let fam = Family { name: "test".into(), symbol: false, files: mine };
        remove_user(&fam).unwrap();
        assert!(!dst.exists(), "file removed");
        assert!(!registry_files(HKEY_CURRENT_USER, true).iter().any(|f| f.name == "LiteShellFontTest (TrueType)"), "value removed");
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    #[ignore = "reads this machine's fonts and draws one"]
    fn live_snapshot() {
        let s = snapshot();
        for f in s.families.iter().take(12) {
            println!("{} | sym={} | {} files | user={} | {}", f.name, f.symbol, f.files.len(), f.user_installed(), f.styles());
        }
        assert!(s.families.len() > 20);
        let (w, h, rgba) = render_sample("Segoe UI", "Segoe UI", 24, 600).expect("drawn");
        assert_eq!(rgba.len(), w * h * 4);
    }
}
