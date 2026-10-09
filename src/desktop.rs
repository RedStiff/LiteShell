//! B3: own desktop surface when Explorer `Progman` is absent (full shell swap).
//! In Cairo overlay mode Progman stays — this module stays dormant.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect, SelectObject, SetBkMode,
    SetTextColor, StretchBlt, TextOutW, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    BLACK_BRUSH, DIB_RGB_COLORS, HBRUSH, HDC, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::FOLDERID_Desktop;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    EnumWindows, FindWindowW, GetClassNameW, GetClientRect, GetCursorPos, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TrackPopupMenu, GWL_EXSTYLE, HWND_BOTTOM, IDC_ARROW,
    MF_POPUP, MF_SEPARATOR, MF_STRING, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SPI_GETDESKWALLPAPER, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_PAINT,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::icons;
use crate::logutil;
use crate::taskbar;

const CLASS: windows::core::PCWSTR = w!("LiteShellDesktop");
const ICON_PX: i32 = 48;
const CELL_PX: i32 = 80;
const PAD_PX: i32 = 16;

const CMD_REFRESH: u32 = 1;
const CMD_NEW_FOLDER: u32 = 2;
const CMD_DISPLAY: u32 = 3;
const CMD_OPEN: u32 = 4;

static DESKTOP_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_SYNC_LOG: AtomicU32 = AtomicU32::new(u32::MAX);

#[derive(Clone, Debug)]
pub struct DesktopItem {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

struct DesktopState {
    items: Vec<DesktopItem>,
    wallpaper: Option<PathBuf>,
    /// Cached wallpaper as 32bpp BGRA for BitBlt (w, h, pixels).
    wallpaper_bgra: Option<(i32, i32, Vec<u8>)>,
}

fn state() -> &'static Mutex<DesktopState> {
    static STATE: OnceLock<Mutex<DesktopState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(DesktopState {
            items: Vec::new(),
            wallpaper: None,
            wallpaper_bgra: None,
        })
    })
}

pub fn hwnd() -> Option<HWND> {
    let raw = DESKTOP_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return None;
    }
    let h = HWND(raw as *mut core::ffi::c_void);
    if unsafe { IsWindow(Some(h)).as_bool() } {
        Some(h)
    } else {
        DESKTOP_HWND.store(0, Ordering::Relaxed);
        None
    }
}

pub fn progman_present() -> bool {
    unsafe {
        FindWindowW(w!("Progman"), PCWSTR::null())
            .ok()
            .is_some_and(|h| !h.0.is_null())
    }
}

/// Own the desktop only when Explorer's desktop host is gone (B1+ session).
pub fn should_own() -> bool {
    !progman_present()
}

pub fn wallpaper_path() -> Option<PathBuf> {
    let mut buf = vec![0u16; 260];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = String::from_utf16_lossy(&buf[..end]);
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

pub fn desktop_folder() -> Option<PathBuf> {
    crate::known_folders::known_folder(&FOLDERID_Desktop)
}

pub fn list_items() -> Vec<DesktopItem> {
    let Some(root) = desktop_folder() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        out.push(DesktopItem { path, name, is_dir });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

/// Create / destroy / refresh the surface. Safe to call from the UI tick.
pub fn sync() {
    if should_own() {
        ensure_surface();
        refresh_content(false);
    } else {
        destroy_surface();
        static IDLE: AtomicU32 = AtomicU32::new(0);
        if IDLE.fetch_add(1, Ordering::Relaxed) == 0 {
            logutil::info("desktop B3: idle (Progman present — Explorer still owns desktop)");
        }
    }
}

pub fn show_desktop() {
    if let Some(h) = hwnd() {
        // Own desktop (no Progman): minimize other apps, keep our PID windows.
        minimize_foreign_windows();
        unsafe {
            let _ = SetForegroundWindow(h);
            let _ = ShowWindow(h, SW_SHOW);
        }
        restore_our_windows();
        logutil::info("desktop B3: show_desktop focused own surface");
    } else {
        // Explorer still owns the desktop — use Shell ToggleDesktop, then un-minimize us.
        // Never EnumWindows-minimize first: winit bars are class "Window Class", not LiteShell*.
        taskbar::toggle_desktop_shell();
        restore_our_windows();
        logutil::info("desktop: Win+D via Explorer ToggleDesktop; restored LiteShell windows");
    }
}

fn ensure_surface() {
    if hwnd().is_some() {
        return;
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(desktop_wndproc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);

        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("LiteShell Desktop"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(instance.into()),
            None,
        );
        match created {
            Ok(hwnd) if !hwnd.0.is_null() => {
                DESKTOP_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_BOTTOM),
                    x,
                    y,
                    w,
                    h,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = UpdateWindow(hwnd);
                logutil::info(&format!(
                    "desktop B3: surface hwnd={:?} {}x{} @ {},{}",
                    hwnd.0, w, h, x, y
                ));
            }
            _ => logutil::info("desktop B3: CreateWindowExW failed"),
        }
    }
}

fn destroy_surface() {
    if let Some(h) = hwnd() {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
            let _ = DestroyWindow(h);
        }
        DESKTOP_HWND.store(0, Ordering::Relaxed);
        logutil::info("desktop B3: surface destroyed (Progman returned)");
    }
}

fn refresh_content(force_repaint: bool) {
    let wall = wallpaper_path();
    let items = list_items();
    let fingerprint = (items.len() as u32)
        .wrapping_mul(31)
        .wrapping_add(
            wall
                .as_ref()
                .map(|p| p.to_string_lossy().len() as u32)
                .unwrap_or(0),
        );
    let changed = LAST_SYNC_LOG.swap(fingerprint, Ordering::Relaxed) != fingerprint;

    if let Ok(mut guard) = state().lock() {
        let wall_changed = guard.wallpaper != wall;
        if wall_changed {
            guard.wallpaper = wall.clone();
            guard.wallpaper_bgra = wall.as_ref().and_then(|p| load_wallpaper_bgra(p));
        }
        guard.items = items;
    }
    if (changed || force_repaint) && let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, true);
        }
        if changed {
            logutil::info(&format!(
                "desktop B3: refresh items={} wallpaper={}",
                state().lock().map(|s| s.items.len()).unwrap_or(0),
                wall.as_ref()
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "(none)".into())
            ));
        }
    }
}

fn load_wallpaper_bgra(path: &Path) -> Option<(i32, i32, Vec<u8>)> {
    let img = image::open(path).ok()?.into_rgba8();
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    // GDI bottom-up BGRA
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get_pixel(x as u32, y as u32).0;
            bgra.push(p[2]);
            bgra.push(p[1]);
            bgra.push(p[0]);
            bgra.push(p[3]);
        }
    }
    Some((w, h, bgra))
}

fn item_at(x: i32, y: i32) -> Option<DesktopItem> {
    let Ok(guard) = state().lock() else {
        return None;
    };
    let cols = ((client_width().saturating_sub(PAD_PX)) / CELL_PX).max(1);
    let col = (x - PAD_PX) / CELL_PX;
    let row = (y - PAD_PX) / CELL_PX;
    if col < 0 || row < 0 {
        return None;
    }
    let index = (row * cols + col) as usize;
    guard.items.get(index).cloned()
}

fn client_width() -> i32 {
    hwnd()
        .and_then(|h| {
            let mut rc = RECT::default();
            unsafe { GetClientRect(h, &mut rc) }.ok()?;
            Some(rc.right - rc.left)
        })
        .unwrap_or(1920)
}

unsafe extern "system" fn desktop_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            if let Some(item) = item_at(x, y) {
                open_item(&item);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let hit = item_at(x, y);
            show_context_menu(hwnd, hit.as_ref());
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = (wparam.0 & 0xffff) as u32;
            handle_command(cmd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if DESKTOP_HWND.load(Ordering::Relaxed) == hwnd.0 as isize {
                DESKTOP_HWND.store(0, Ordering::Relaxed);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let cw = (rc.right - rc.left).max(1);
        let ch = (rc.bottom - rc.top).max(1);

        // Wallpaper or solid fill.
        if let Ok(guard) = state().lock() {
            if let Some((ww, wh, pixels)) = guard.wallpaper_bgra.as_ref() {
                blit_bgra(hdc, cw, ch, *ww, *wh, pixels);
            } else {
                let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x0020_2018));
                let _ = FillRect(hdc, &rc, brush);
                let _ = DeleteObject(brush.into());
            }
        }

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));

        if let Ok(guard) = state().lock() {
            let cols = ((cw - PAD_PX) / CELL_PX).max(1);
            for (i, item) in guard.items.iter().enumerate() {
                let col = (i as i32) % cols;
                let row = (i as i32) / cols;
                let cx = PAD_PX + col * CELL_PX;
                let cy = PAD_PX + row * CELL_PX;
                draw_item_icon(hdc, item, cx, cy);
                let label = truncate_label(&item.name, 12);
                let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = TextOutW(hdc, cx, cy + ICON_PX + 4, &wide[..wide.len() - 1]);
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

fn blit_bgra(hdc: HDC, cw: i32, ch: i32, ww: i32, wh: i32, pixels: &[u8]) {
    unsafe {
        let mem = CreateCompatibleDC(Some(hdc));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: ww,
                biHeight: wh,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0 as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            if !bits.is_null() {
                let len = (ww * wh * 4) as usize;
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr(),
                    bits as *mut u8,
                    len.min(pixels.len()),
                );
            }
            let old = SelectObject(mem, dib.into());
            let _ = StretchBlt(hdc, 0, 0, cw, ch, Some(mem), 0, 0, ww, wh, SRCCOPY);
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
    }
}

fn draw_item_icon(hdc: HDC, item: &DesktopItem, x: i32, y: i32) {
    let Some(rgba) = icons::rgba_from_path(&item.path, ICON_PX) else {
        return;
    };
    // rgba is top-down RGBA; convert to bottom-up BGRA for DIB.
    let w = ICON_PX;
    let h = ICON_PX;
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for row in (0..h).rev() {
        for col in 0..w {
            let i = ((row * w + col) * 4) as usize;
            if i + 3 >= rgba.len() {
                bgra.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                bgra.push(rgba[i + 2]);
                bgra.push(rgba[i + 1]);
                bgra.push(rgba[i]);
                bgra.push(rgba[i + 3]);
            }
        }
    }
    unsafe {
        let mem = CreateCompatibleDC(Some(hdc));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0 as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        if let Ok(dib) = CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
            }
            let old = SelectObject(mem, dib.into());
            let _ = BitBlt(hdc, x + (CELL_PX - ICON_PX) / 2, y, w, h, Some(mem), 0, 0, SRCCOPY);
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
    }
}

fn truncate_label(name: &str, max_chars: usize) -> String {
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    if stem.chars().count() <= max_chars {
        stem
    } else {
        let t: String = stem.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{t}…")
    }
}

fn show_context_menu(hwnd: HWND, hit: Option<&DesktopItem>) {
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        if hit.is_some() {
            let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, w!("Open"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let _ = AppendMenuW(menu, MF_STRING, CMD_REFRESH as usize, w!("Refresh"));
        let new_menu = CreatePopupMenu().ok();
        if let Some(sub) = new_menu {
            let _ = AppendMenuW(sub, MF_STRING, CMD_NEW_FOLDER as usize, w!("Folder"));
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("New"));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_DISPLAY as usize, w!("Display settings"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        )
        .0 as u32;
        // DestroyMenu on the root also tears down MF_POPUP children.
        let _ = DestroyMenu(menu);
        let _ = new_menu;
        if cmd == 0 {
            return;
        }
        if cmd == CMD_OPEN {
            if let Some(item) = hit {
                open_item(item);
            }
        } else {
            handle_command(cmd);
        }
    }
}

fn handle_command(cmd: u32) {
    match cmd {
        CMD_REFRESH => refresh_content(true),
        CMD_NEW_FOLDER => {
            if let Some(root) = desktop_folder() {
                let mut path = root.join("New folder");
                let mut n = 2;
                while path.exists() {
                    path = root.join(format!("New folder ({n})"));
                    n += 1;
                }
                if std::fs::create_dir(&path).is_ok() {
                    logutil::info(&format!("desktop B3: created {}", path.display()));
                    refresh_content(true);
                }
            }
        }
        CMD_DISPLAY => {
            let _ = taskbar::shell_execute_open("ms-settings:display");
        }
        _ => {}
    }
}

fn open_item(item: &DesktopItem) {
    let path = item.path.to_string_lossy();
    logutil::info(&format!("desktop B3: open {}", path));
    let _ = taskbar::shell_execute_open(&path);
}

fn minimize_foreign_windows() {
    let pid = unsafe { GetCurrentProcessId() };
    unsafe {
        let _ = EnumWindows(Some(enum_minimize), LPARAM(pid as isize));
    }
}

fn restore_our_windows() {
    let pid = unsafe { GetCurrentProcessId() };
    unsafe {
        let _ = EnumWindows(Some(enum_restore_ours), LPARAM(pid as isize));
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn is_liteshell_window(hwnd: HWND, self_pid: u32) -> bool {
    if window_pid(hwnd) == self_pid {
        return true;
    }
    let title = window_title(hwnd);
    title.starts_with("LiteShell")
}

unsafe extern "system" fn enum_minimize(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let self_pid = lparam.0 as u32;
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return windows::core::BOOL(1);
        }
        if is_liteshell_window(hwnd, self_pid) {
            return windows::core::BOOL(1);
        }
        let desktop = DESKTOP_HWND.load(Ordering::Relaxed);
        if desktop != 0 && hwnd.0 as isize == desktop {
            return windows::core::BOOL(1);
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class);
        if n > 0 {
            let class = String::from_utf16_lossy(&class[..n as usize]);
            if class == "Shell_TrayWnd"
                || class == "Shell_SecondaryTrayWnd"
                || class == "Progman"
                || class == "WorkerW"
                || class == "LiteShellDesktop"
            {
                return windows::core::BOOL(1);
            }
        }
        // Skip untitled tool windows (overlays / ghost HWNDs).
        if GetWindowTextLengthW(hwnd) == 0 {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if style & WS_EX_TOOLWINDOW.0 as isize != 0 {
                return windows::core::BOOL(1);
            }
        }
        let _ = ShowWindow(hwnd, SW_MINIMIZE);
    }
    windows::core::BOOL(1)
}

unsafe extern "system" fn enum_restore_ours(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let self_pid = lparam.0 as u32;
    unsafe {
        if !is_liteshell_window(hwnd, self_pid) {
            return windows::core::BOOL(1);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            // ToggleDesktop can hide shell-adjacent windows without iconic state.
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    windows::core::BOOL(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_folder_resolves() {
        let path = desktop_folder().expect("FOLDERID_Desktop");
        assert!(path.as_os_str().len() > 3);
    }

    #[test]
    fn truncate_keeps_short_names() {
        assert_eq!(truncate_label("Notes.txt", 12), "Notes");
        assert!(truncate_label("VeryLongDesktopShortcutName.lnk", 12).ends_with('…'));
    }
}
