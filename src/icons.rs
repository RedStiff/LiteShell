//! Window / exe icons for the taskbar and flyout fallback.
//!
//! Order: `WM_GETICON` (small / small2 / big) → `GCLP_HICONSM` / `GCLP_HICON` →
//! `SHGetFileInfoW` on the process image. Class and `WM_GETICON` handles are not
//! destroyed; `SHGetFileInfoW` icons are.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use egui::{ColorImage, TextureHandle, TextureOptions};
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetObjectW, ReleaseDC,
    SelectObject, StretchBlt, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellItemImageFactory, IShellLinkW, SHCreateItemFromParsingName, SHGetFileInfoW,
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SMALLICON, SIIGBF, SIIGBF_BIGGERSIZEOK,
    SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT, SLGP_RAWPATH, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetClassLongPtrW, GetWindowThreadProcessId, SendMessageTimeoutW,
    DI_NORMAL, GCLP_HICON, GCLP_HICONSM, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2, SMTO_ABORTIFHUNG,
    WM_GETICON,
};

const GETICON_TIMEOUT_MS: u32 = 50;

pub fn exe_path_for_window(hwnd: HWND) -> String {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let handle = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => handle,
            Err(_) => return String::new(),
        };
        let mut buf = [0u16; MAX_PATH as usize];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        if ok.is_err() {
            return String::new();
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(size as usize);
        String::from_utf16_lossy(&buf[..end])
    }
}

pub fn texture_key(exe: &str, hwnd: isize) -> String {
    if hwnd != 0 {
        format!("hwnd:{hwnd}")
    } else if !exe.is_empty() {
        format!("exe:{}", exe.to_lowercase())
    } else {
        String::new()
    }
}

pub fn rgba_from_window(hwnd: HWND, exe: &str, px: i32) -> Option<Vec<u8>> {
    if hwnd.0.is_null() {
        return rgba_from_path(Path::new(exe), px);
    }
    for which in [ICON_SMALL, ICON_SMALL2, ICON_BIG] {
        if let Some(icon) = send_get_icon(hwnd, which as usize) {
            if let Some(rgba) = hicon_to_rgba(icon, px) {
                return Some(rgba);
            }
        }
    }
    for index in [GCLP_HICONSM, GCLP_HICON] {
        let raw = unsafe { GetClassLongPtrW(hwnd, index) };
        if raw != 0 {
            let icon = HICON(raw as *mut core::ffi::c_void);
            if let Some(rgba) = hicon_to_rgba(icon, px) {
                return Some(rgba);
            }
        }
    }
    if !exe.is_empty() {
        return rgba_from_path(Path::new(exe), px);
    }
    None
}

pub fn rgba_from_path(path: &Path, px: i32) -> Option<Vec<u8>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let (icon_loc, icon_idx) = lnk_icon_location(path);
    let icon_loc = expand_env_strings(&icon_loc);
    if let Some(pixels) = rgba_from_raster_file(Path::new(&icon_loc), px) {
        return Some(pixels);
    }
    if let Some(pixels) = rgba_from_raster_file(path, px) {
        return Some(pixels);
    }
    if let Some(pixels) = rgba_from_shell_item(path, px) {
        if pixels_visible(&pixels) {
            return Some(pixels);
        }
    }
    let source = icon_source_path(path);
    if !icon_loc.is_empty() {
        if let Some(pixels) = rgba_from_icon_location(&icon_loc, icon_idx, px) {
            if pixels_visible(&pixels) {
                return Some(pixels);
            }
        }
    }
    shgfi_rgba(&source, px)
        .filter(|pixels| pixels_visible(pixels))
        .or_else(|| {
            if source != path {
                shgfi_rgba(path, px).filter(|pixels| pixels_visible(pixels))
            } else {
                None
            }
        })
}

/// A Windows icon by location (`%SystemRoot%\System32\ncpa.cpl`, index; a negative index is
/// a resource id) as RGBA `px`×`px`.
pub fn rgba_from_system_icon(file: &str, index: i32, px: i32) -> Option<Vec<u8>> {
    rgba_from_icon_location(&expand_env_strings(file), index, px).filter(|p| pixels_visible(p))
}

pub fn pixels_visible(rgba: &[u8]) -> bool {
    rgba.chunks_exact(4)
        .any(|px| px[3] > 8 && (px[0] > 4 || px[1] > 4 || px[2] > 4))
}

fn rgba_from_raster_file(path: &Path, px: i32) -> Option<Vec<u8>> {
    if px <= 0 || !path.is_file() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())?;
    if !matches!(ext.as_str(), "ico" | "png" | "bmp") {
        return None;
    }
    let image = image::open(path).ok()?.into_rgba8();
    let resized = image::imageops::resize(
        &image,
        px as u32,
        px as u32,
        image::imageops::FilterType::Triangle,
    );
    let raw = resized.into_raw();
    pixels_visible(&raw).then_some(raw)
}

fn expand_env_strings(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let wide = wide_null(Path::new(raw));
    unsafe {
        let need = ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), None);
        if need == 0 {
            return raw.to_string();
        }
        let mut buf = vec![0u16; need as usize];
        let written = ExpandEnvironmentStringsW(PCWSTR(wide.as_ptr()), Some(&mut buf));
        if written == 0 {
            return raw.to_string();
        }
        let end = (written as usize).saturating_sub(1).min(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

fn rgba_from_shell_item(path: &Path, px: i32) -> Option<Vec<u8>> {
    if px <= 0 {
        return None;
    }
    unsafe {
        let wide = wide_null(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let flags = SIIGBF(SIIGBF_ICONONLY.0 | SIIGBF_RESIZETOFIT.0 | SIIGBF_BIGGERSIZEOK.0);
        let hbmp = factory
            .GetImage(SIZE { cx: px, cy: px }, flags)
            .ok()?;
        let pixels = hbitmap_to_rgba(hbmp, px);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        pixels
    }
}

fn hbitmap_to_rgba(hbmp: HBITMAP, px: i32) -> Option<Vec<u8>> {
    unsafe {
        let mut bm = BITMAP::default();
        if GetObjectW(
            HGDIOBJ(hbmp.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        ) == 0
        {
            return None;
        }
        let src_w = bm.bmWidth;
        let src_h = bm.bmHeight.abs();
        if src_w <= 0 || src_h <= 0 {
            return None;
        }
        let hdc_screen = GetDC(Some(HWND::default()));
        if hdc_screen.is_invalid() {
            return None;
        }
        let hdc_src = CreateCompatibleDC(Some(hdc_screen));
        let hdc_dst = CreateCompatibleDC(Some(hdc_screen));
        if hdc_src.is_invalid() || hdc_dst.is_invalid() {
            if !hdc_src.is_invalid() {
                let _ = DeleteDC(hdc_src);
            }
            if !hdc_dst.is_invalid() {
                let _ = DeleteDC(hdc_dst);
            }
            let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px,
                biHeight: -px,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dest = match CreateDIBSection(Some(hdc_dst), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(dest) => dest,
            Err(_) => {
                let _ = DeleteDC(hdc_src);
                let _ = DeleteDC(hdc_dst);
                let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
                return None;
            }
        };
        let old_src = SelectObject(hdc_src, HGDIOBJ(hbmp.0));
        let old_dst = SelectObject(hdc_dst, HGDIOBJ(dest.0));
        let _ = StretchBlt(
            hdc_dst,
            0,
            0,
            px,
            px,
            Some(hdc_src),
            0,
            0,
            src_w,
            src_h,
            SRCCOPY,
        );
        let byte_count = (px * px * 4) as usize;
        let mut rgba = vec![0u8; byte_count];
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits as *const u8, rgba.as_mut_ptr(), byte_count);
        }
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        restore_icon_color_alpha(&mut rgba);
        let _ = SelectObject(hdc_src, old_src);
        let _ = SelectObject(hdc_dst, old_dst);
        let _ = DeleteObject(HGDIOBJ(dest.0));
        let _ = DeleteDC(hdc_src);
        let _ = DeleteDC(hdc_dst);
        let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
        Some(rgba)
    }
}

fn shgfi_rgba(path: &Path, px: i32) -> Option<Vec<u8>> {
    unsafe {
        let mut info = SHFILEINFOW::default();
        let wide = wide_null(path);
        let flags = if px <= 20 {
            SHGFI_ICON | SHGFI_SMALLICON
        } else {
            SHGFI_ICON | SHGFI_LARGEICON
        };
        let handle = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        );
        if handle == 0 {
            return None;
        }
        let hicon = info.hIcon;
        let pixels = hicon_to_rgba(hicon, px);
        let _ = DestroyIcon(hicon);
        pixels
    }
}

fn rgba_from_icon_location(icon_loc: &str, index: i32, px: i32) -> Option<Vec<u8>> {
    let wide = wide_null(Path::new(icon_loc));
    let mut large = HICON::default();
    let mut small = HICON::default();
    let extracted = unsafe {
        ExtractIconExW(
            PCWSTR(wide.as_ptr()),
            index,
            Some(&mut large as *mut HICON),
            Some(&mut small as *mut HICON),
            1,
        )
    };
    if extracted == 0 {
        return shgfi_rgba(Path::new(icon_loc), px);
    }
    let prefer = if px <= 20 {
        if !small.0.is_null() {
            small
        } else {
            large
        }
    } else if !large.0.is_null() {
        large
    } else {
        small
    };
    let pixels = hicon_to_rgba(prefer, px);
    unsafe {
        if !large.0.is_null() {
            let _ = DestroyIcon(large);
        }
        if !small.0.is_null() {
            let _ = DestroyIcon(small);
        }
    }
    pixels
}

/// Resolve `.lnk` to the target so SHGetFileInfo does not stamp GIL_FORSHORTCUT overlay.
fn icon_source_path(path: &Path) -> std::path::PathBuf {
    let is_lnk = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
    if !is_lnk {
        return path.to_path_buf();
    }
    resolve_lnk_target(path).unwrap_or_else(|| path.to_path_buf())
}

fn lnk_icon_location(path: &Path) -> (String, i32) {
    let is_lnk = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
    if !is_lnk {
        return (String::new(), 0);
    }
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
        else {
            return (String::new(), -1);
        };
        let Ok(persist) = link.cast::<IPersistFile>() else {
            return (String::new(), -1);
        };
        let wide = wide_null(path);
        if persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).is_err() {
            return (String::new(), -1);
        }
        let mut buf = [0u16; 1024];
        let mut index = 0i32;
        if link.GetIconLocation(&mut buf, &mut index).is_err() {
            return (String::new(), -2);
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        (String::from_utf16_lossy(&buf[..end]), index)
    }
}

pub fn resolve_lnk_target(path: &Path) -> Option<std::path::PathBuf> {
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let wide = wide_null(path);
        persist.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let _ = link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32);
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if end == 0 {
            return None;
        }
        let target = String::from_utf16_lossy(&buf[..end]);
        if target.is_empty() {
            None
        } else {
            Some(std::path::PathBuf::from(target))
        }
    }
}

pub fn load_texture(
    ctx: &egui::Context,
    name: &str,
    rgba: &[u8],
    px: i32,
) -> Option<TextureHandle> {
    let size = [px as usize, px as usize];
    if rgba.len() != size[0] * size[1] * 4 {
        return None;
    }
    let color = ColorImage::from_rgba_unmultiplied(size, rgba);
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
}

pub fn hicon_to_rgba(icon: HICON, size: i32) -> Option<Vec<u8>> {
    if icon.0.is_null() || size <= 0 {
        return None;
    }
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
        let hbmp = match CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(hbmp) => hbmp,
            Err(_) => {
                let _ = DeleteDC(hdc);
                let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
                return None;
            }
        };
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
        restore_icon_color_alpha(&mut rgba);

        let _ = SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        let _ = DeleteDC(hdc);
        let _ = ReleaseDC(Some(HWND::default()), hdc_screen);
        Some(rgba)
    }
}

fn send_get_icon(hwnd: HWND, which: usize) -> Option<HICON> {
    let mut result = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETICON,
            WPARAM(which),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            GETICON_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    if sent.0 == 0 || result == 0 {
        return None;
    }
    Some(HICON(result as *mut core::ffi::c_void))
}

fn wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// DrawIconEx/SHGetFileInfo often leave color pixels with alpha 0; egui then draws nothing.
fn restore_icon_color_alpha(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        if px[3] == 0 && (px[0] != 0 || px[1] != 0 || px[2] != 0) {
            px[3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pixels_visible, rgba_from_path, rgba_from_raster_file, restore_icon_color_alpha};
    use std::path::Path;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    fn zero_alpha_color_becomes_opaque() {
        let mut px = vec![10, 20, 30, 0];
        restore_icon_color_alpha(&mut px);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn mask_black_stays_transparent() {
        let mut px = vec![0, 0, 0, 0];
        restore_icon_color_alpha(&mut px);
        assert_eq!(px[3], 0);
    }

    #[test]
    fn existing_alpha_is_kept() {
        let mut px = vec![10, 20, 30, 128];
        restore_icon_color_alpha(&mut px);
        assert_eq!(px[3], 128);
    }

    #[test]
    fn png_ico_files_decode_visible_pixels() {
        let newpipe = Path::new(
            r"C:\Users\RedStiff\AppData\Local\Packages\MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe\LocalState\org.schabi.newpipe.ico",
        );
        if newpipe.is_file() {
            let rgba = rgba_from_raster_file(newpipe, 48).expect("newpipe ico");
            assert!(pixels_visible(&rgba));
        }
    }

    #[test]
    fn newpipe_lnk_uses_icon_location() {
        let lnk = Path::new(
            r"C:\Users\RedStiff\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\NewPipe.lnk",
        );
        if !lnk.is_file() {
            return;
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let rgba = rgba_from_path(lnk, 48).expect("newpipe lnk icon");
        assert!(pixels_visible(&rgba));
    }

    #[test]
    fn chrome_pwa_and_amazon_icos_decode() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let amazon = Path::new(
            r"C:\Users\RedStiff\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Amazon Appstore.lnk",
        );
        if amazon.is_file() {
            let rgba = rgba_from_path(amazon, 52).expect("amazon lnk icon");
            assert!(pixels_visible(&rgba));
        }
        let programs = Path::new(
            r"C:\Users\RedStiff\AppData\Roaming\Microsoft\Windows\Start Menu\Programs",
        );
        if let Ok(entries) = std::fs::read_dir(programs) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.contains("Chrome") {
                    let comfy = entry.path().join("ComfyUI.lnk");
                    if comfy.is_file() {
                        let rgba = rgba_from_path(&comfy, 52).expect("comfy lnk icon");
                        assert!(pixels_visible(&rgba));
                    }
                    let tail = entry.path().join("Tailscale.lnk");
                    if tail.is_file() {
                        let rgba = rgba_from_path(&tail, 52).expect("pwa tailscale lnk icon");
                        assert!(pixels_visible(&rgba));
                    }
                }
            }
        }
    }
}

