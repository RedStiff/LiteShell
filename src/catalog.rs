use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use image::RgbaImage;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, MAX_PATH};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SLGP_RAWPATH, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};

use crate::logutil;

const ICON_PX: i32 = 32;
const LNK_EXTENSION: &str = "lnk";

#[derive(Clone)]
pub struct StartItem {
    pub name: String,
    pub lnk_path: PathBuf,
    pub icon_path: PathBuf,
    pub _target_path: String,
    pub _arguments: String,
    pub _working_dir: String,
}

pub fn load() -> Vec<StartItem> {
    let mut items = Vec::new();
    for root in start_menu_roots() {
        if root.is_dir() {
            collect_lnk_files(&root, &mut items);
        }
    }
    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    logutil::info(&format!("catalog loaded: {} shortcuts", items.len()));
    items
}

pub fn name_matches_query(name: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || name.to_lowercase().contains(&q)
}

fn start_menu_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        roots.push(
            PathBuf::from(program_data)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
        );
    }
    roots
}

fn collect_lnk_files(dir: &Path, items: &mut Vec<StartItem>) {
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
            collect_lnk_files(&path, items);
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
            Ok(item) => items.push(item),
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
        let icon_path = extract_and_cache_icon(&icon_source, lnk);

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

fn extract_and_cache_icon(source: &Path, lnk: &Path) -> PathBuf {
    let cache_path = cache_file_for(source, lnk);
    if cache_path.is_file() {
        return cache_path;
    }

    match extract_icon_png(source, lnk, &cache_path) {
        Ok(()) => cache_path,
        Err(err) => {
            logutil::error(&format!("icon cache {}: {err}", lnk.display()));
            cache_path
        }
    }
}

fn cache_file_for(source: &Path, lnk: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    lnk.hash(&mut hasher);
    if let Ok(meta) = fs::metadata(lnk) {
        if let Ok(modified) = meta.modified() {
            modified.hash(&mut hasher);
        }
    }
    logutil::icon_cache_dir().join(format!("{:016x}.png", hasher.finish()))
}

fn extract_icon_png(source: &Path, lnk: &Path, dest: &Path) -> windows::core::Result<()> {
    unsafe {
        let mut info = SHFILEINFOW::default();
        let probe = if source.exists() { source } else { lnk };
        let wide = wide_null(probe);
        let handle = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if handle == 0 {
            return Err(windows::core::Error::from_win32());
        }
        let hicon = info.hIcon;
        let pixels = hicon_to_rgba(hicon, ICON_PX);
        let _ = DestroyIcon(hicon);
        let pixels = pixels.ok_or_else(windows::core::Error::from_win32)?;
        let image = RgbaImage::from_raw(ICON_PX as u32, ICON_PX as u32, pixels)
            .ok_or_else(windows::core::Error::from_win32)?;
        image
            .save(dest)
            .map_err(|_| windows::core::Error::from_win32())?;
        Ok(())
    }
}

fn hicon_to_rgba(icon: HICON, size: i32) -> Option<Vec<u8>> {
    unsafe {
        let hdc_screen = GetDC(Some(HWND::default()));
        if hdc_screen.is_invalid() {
            return None;
        }
        let hdc = CreateCompatibleDC(Some(hdc_screen));
        if hdc.is_invalid() {
            let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
            return None;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(hdc, HGDIOBJ(hbmp.0));
        let _ = DrawIconEx(hdc, 0, 0, icon, size, size, 0, None, DI_NORMAL);

        let byte_count = (size * size * 4) as usize;
        let mut rgba = vec![0u8; byte_count];
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, rgba.as_mut_ptr(), byte_count);
        }
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(hdc);
        let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
        Some(rgba)
    }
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
    use super::name_matches_query;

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
        assert!(!name_matches_query("Калькулятор", "notepad"));
    }
}
