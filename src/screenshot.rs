//! Print Screen under sole-shell: nothing else owns PrtSc once Explorer is not the shell.
//! - PrtSc — LiteShell's own snip overlay ([`crate::snip_overlay`]):
//!   rectangle, window, screen or all screens → clipboard; Esc / right click cancel. Only if
//!   the overlay cannot be created: `ms-screenclip:`, the Snipping Tool alias, last a
//!   full-screen clipboard capture;
//! - Win+Shift+S / Ctrl+PrtSc — virtual screen (every monitor) → clipboard (the classic PrtSc);
//! - Alt+PrtSc — foreground window (DWM frame bounds, like the classic chord) → clipboard;
//! - Win+PrtSc — virtual screen → clipboard + PNG, always.
//!
//! With `Settings::screenshot_save` every shot is also a PNG in the Screenshots known
//! folder (as the Snipping Tool does); each one is reported to the UI ([`set_done_sink`])
//! for the «Знімок екрана» banner. Runs on a short-lived worker, never on the hook thread.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Ole::CF_BITMAP;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::FOLDERID_Screenshots;
use windows::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetSystemMetrics, GetWindowRect, IsIconic, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::logutil;
use crate::win_key_state::ShotKind;

/// Hidden flyouts need a DWM frame or two before they are off the screen.
const FLYOUT_SETTLE: Duration = Duration::from_millis(150);
/// `ms-screenclip:` answers in ~0.3 s with a working activation; sole-shell may block ~45 s.
const SNIP_WAIT: Duration = Duration::from_secs(4);
const CLIPBOARD_TRIES: u32 = 10;

/// One region-snip overlay at a time (a repeated PrtSc while it is up is ignored).
static SNIP_ACTIVE: AtomicBool = AtomicBool::new(false);
/// `Settings::screenshot_save` for the shot being taken.
static SAVE_ALL: AtomicBool = AtomicBool::new(true);

/// A finished screenshot, for the UI's banner.
#[derive(Clone, Debug)]
pub struct ShotDone {
    pub width: i32,
    pub height: i32,
    /// The PNG in «Знімки екрана», when one was saved.
    pub path: Option<PathBuf>,
    /// The PNG the editor opens: `path`, or a temporary copy when the shot was not saved.
    pub edit: Option<PathBuf>,
}

static DONE_SINK: OnceLock<Box<dyn Fn(ShotDone) + Send + Sync>> = OnceLock::new();

/// Where finished shots are reported (the UI turns them into a banner).
pub fn set_done_sink(sink: impl Fn(ShotDone) + Send + Sync + 'static) {
    let _ = DONE_SINK.set(Box::new(sink));
}

fn report(width: i32, height: i32, path: Option<PathBuf>, edit: Option<PathBuf>) {
    if let Some(sink) = DONE_SINK.get() {
        sink(ShotDone { width, height, path, edit });
    }
}

/// A temporary PNG of a shot that was not saved, for the editor.
fn temp_copy(bitmap: HBITMAP, width: i32, height: i32) -> Option<PathBuf> {
    let img = crate::snip_image::from_bitmap(bitmap, width, height)?;
    let path = crate::snip_image::temp_edit_path();
    match crate::snip_image::save_png(&img, &path) {
        Ok(()) => Some(path),
        Err(err) => {
            logutil::error(&format!("screenshot: temp PNG failed: {err}"));
            None
        }
    }
}

/// `foreground` is the window in front when the chord was pressed; `settle` — LiteShell
/// flyouts were just hidden; `save` — `Settings::screenshot_save`.
pub fn spawn(kind: ShotKind, foreground: isize, settle: bool, save: bool) {
    SAVE_ALL.store(save, Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("liteshell-screenshot".into())
        .spawn(move || {
            if settle {
                std::thread::sleep(FLYOUT_SETTLE);
            }
            run(kind, HWND(foreground as *mut c_void));
        });
    if let Err(err) = spawned {
        logutil::error(&format!("screenshot: worker spawn failed: {err}"));
    }
}

fn run(kind: ShotKind, foreground: HWND) {
    match kind {
        ShotKind::Screen => {
            let save = SAVE_ALL.load(Ordering::Relaxed);
            let _ = capture_to_clipboard("Win+Shift+S / Ctrl+PrtSc", virtual_screen(), save);
        }
        ShotKind::Window => {
            let rect = window_rect(foreground).unwrap_or_else(virtual_screen);
            let save = SAVE_ALL.load(Ordering::Relaxed);
            let _ = capture_to_clipboard("Alt+PrtSc", rect, save);
        }
        ShotKind::ScreenToFile => {
            let _ = capture_to_clipboard("Win+PrtSc", virtual_screen(), true);
        }
        ShotKind::Snip => snip_region(),
    }
}

/// All monitors, in virtual-screen pixels (the process is per-monitor DPI aware).
fn virtual_screen() -> RECT {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RECT {
            left,
            top,
            right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// Visible frame of `hwnd` (no invisible resize borders), clipped to the virtual screen.
/// `None` for no window / the desktop / a minimized one — those capture the whole screen.
fn window_rect(hwnd: HWND) -> Option<RECT> {
    if hwnd.0.is_null() || unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    let desktop = crate::desktop::hwnd();
    if desktop == Some(hwnd) || unsafe { GetShellWindow() } == hwnd {
        return None;
    }
    let mut rect = RECT::default();
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm.is_err() && unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return None;
    }
    let screen = virtual_screen();
    let clipped = RECT {
        left: rect.left.max(screen.left),
        top: rect.top.max(screen.top),
        right: rect.right.min(screen.right),
        bottom: rect.bottom.min(screen.bottom),
    };
    (clipped.right > clipped.left && clipped.bottom > clipped.top).then_some(clipped)
}

fn capture_to_clipboard(label: &str, rect: RECT, save_png: bool) -> bool {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let Some(bitmap) = capture(rect) else {
        logutil::error(&format!(
            "screenshot: {label} BitBlt {width}x{height} failed"
        ));
        return false;
    };
    let saved = save_png
        .then(|| save_logged(label, bitmap, width, height))
        .flatten();
    // Before the clipboard owns the bitmap.
    let edit = saved.clone().or_else(|| temp_copy(bitmap, width, height));
    let ok = set_clipboard_bitmap(bitmap);
    if ok {
        logutil::info(&format!(
            "screenshot: {label} {width}x{height} at ({},{}) → clipboard",
            rect.left, rect.top
        ));
        report(width, height, saved, edit);
    } else {
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
        logutil::error(&format!("screenshot: {label} clipboard set failed"));
    }
    ok
}

/// Screen pixels of `rect` (layered windows included, like the system PrtSc).
fn capture(rect: RECT) -> Option<HBITMAP> {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let mut result = None;
        if !mem.is_invalid() && !bitmap.is_invalid() {
            let old = SelectObject(mem, bitmap.into());
            let blit = BitBlt(
                mem,
                0,
                0,
                width,
                height,
                Some(screen),
                rect.left,
                rect.top,
                SRCCOPY | CAPTUREBLT,
            );
            SelectObject(mem, old);
            match blit {
                Ok(()) => result = Some(bitmap),
                // Minimized / disconnected RDP client: no rendered desktop, ERROR_INVALID_HANDLE.
                Err(err) => logutil::error(&format!(
                    "screenshot: BitBlt hr=0x{:08X} (locked / minimized RDP session?)",
                    err.code().0 as u32
                )),
            }
        }
        if result.is_none() && !bitmap.is_invalid() {
            let _ = DeleteObject(bitmap.into());
        }
        if !mem.is_invalid() {
            let _ = DeleteDC(mem);
        }
        ReleaseDC(None, screen);
        result
    }
}

/// On success the clipboard owns `bitmap`.
fn set_clipboard_bitmap(bitmap: HBITMAP) -> bool {
    unsafe {
        // Another app may hold the clipboard for a moment.
        let mut opened = false;
        for _ in 0..CLIPBOARD_TRIES {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        if !opened {
            logutil::error("screenshot: OpenClipboard failed");
            return false;
        }
        let ok = EmptyClipboard().is_ok()
            && SetClipboardData(u32::from(CF_BITMAP.0), Some(HANDLE(bitmap.0))).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

fn save_logged(label: &str, bitmap: HBITMAP, width: i32, height: i32) -> Option<PathBuf> {
    match save_png_file(bitmap, width, height) {
        Ok(path) => {
            logutil::info(&format!("screenshot: {label} saved {}", path.display()));
            Some(path)
        }
        Err(err) => {
            logutil::error(&format!("screenshot: {label} PNG save failed: {err}"));
            None
        }
    }
}

fn save_png_file(bitmap: HBITMAP, width: i32, height: i32) -> Result<PathBuf, String> {
    let rgb = bitmap_rgb(bitmap, width, height).ok_or("GetDIBits failed")?;
    let dir = screenshots_dir().ok_or("no Screenshots / Pictures folder")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let path = unique_png_path(&dir);
    image::save_buffer_with_format(
        &path,
        &rgb,
        width as u32,
        height as u32,
        image::ColorType::Rgb8,
        image::ImageFormat::Png,
    )
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Top-down RGB8 rows of a screen bitmap.
fn bitmap_rgb(bitmap: HBITMAP, width: i32, height: i32) -> Option<Vec<u8>> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; width as usize * height as usize * 4];
    let lines = unsafe {
        let screen = GetDC(None);
        let lines = GetDIBits(
            screen,
            bitmap,
            0,
            height as u32,
            Some(bgra.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        lines
    };
    if lines != height {
        return None;
    }
    Some(
        bgra.chunks_exact(4)
            .flat_map(|px| [px[2], px[1], px[0]])
            .collect(),
    )
}

/// `FOLDERID_Screenshots` (default `%USERPROFILE%\Pictures\Screenshots`).
pub(crate) fn screenshots_dir() -> Option<PathBuf> {
    crate::known_folders::known_folder(&FOLDERID_Screenshots).or_else(|| {
        std::env::var_os("USERPROFILE")
            .map(|home| PathBuf::from(home).join("Pictures").join("Screenshots"))
    })
}

pub(crate) fn unique_png_path(dir: &std::path::Path) -> PathBuf {
    let t = unsafe { GetLocalTime() };
    let stem = format!(
        "Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    let first = dir.join(format!("{stem}.png"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}).png")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

/// PrtSc: freeze the virtual screen, let the user drag a rectangle over it, crop the
/// frozen shot (so the overlay itself is never in the picture) → clipboard.
fn snip_region() {
    if SNIP_ACTIVE.swap(true, Ordering::SeqCst) {
        logutil::info("screenshot: region snip already open — chord ignored");
        return;
    }
    // Cleared however this returns — a panic in the overlay must not leave PrtSc dead.
    struct Active;
    impl Drop for Active {
        fn drop(&mut self) {
            SNIP_ACTIVE.store(false, Ordering::SeqCst);
        }
    }
    let _active = Active;
    let screen = virtual_screen();
    let outcome = match capture(screen) {
        Some(frozen) => {
            let outcome = crate::snip_overlay::select_region(frozen, screen);
            if let Ok(Some(sel)) = &outcome {
                crop_to_clipboard(frozen, screen, sel.rect, &sel.outline);
            }
            unsafe {
                let _ = DeleteObject(frozen.into());
            }
            outcome
        }
        None => Err("frozen screen BitBlt failed".to_string()),
    };
    match outcome {
        Ok(Some(_)) => {}
        Ok(None) => logutil::info("screenshot: region snip cancelled"),
        Err(err) => {
            logutil::error(&format!(
                "screenshot: region overlay failed ({err}) — system snip"
            ));
            open_system_snip();
        }
    }
}

/// `rect` (virtual-screen pixels, inside `screen`) out of the frozen `screen` shot; with an
/// `outline` (freeform) the outside is cut away — transparent in the PNG, white on the clipboard.
fn crop_to_clipboard(frozen: HBITMAP, screen: RECT, rect: RECT, outline: &[POINT]) {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let cropped = unsafe {
        let dc = GetDC(None);
        let src = CreateCompatibleDC(Some(dc));
        let dst = CreateCompatibleDC(Some(dc));
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        let mut ok = false;
        if !src.is_invalid() && !dst.is_invalid() && !bitmap.is_invalid() {
            let old_src = SelectObject(src, frozen.into());
            let old_dst = SelectObject(dst, bitmap.into());
            ok = BitBlt(
                dst,
                0,
                0,
                width,
                height,
                Some(src),
                rect.left - screen.left,
                rect.top - screen.top,
                SRCCOPY,
            )
            .is_ok();
            SelectObject(dst, old_dst);
            SelectObject(src, old_src);
        }
        for mem in [src, dst] {
            if !mem.is_invalid() {
                let _ = DeleteDC(mem);
            }
        }
        ReleaseDC(None, dc);
        if !ok && !bitmap.is_invalid() {
            let _ = DeleteObject(bitmap.into());
        }
        ok.then_some(bitmap)
    };
    let Some(bitmap) = cropped else {
        logutil::error(&format!("screenshot: region {width}x{height} crop failed"));
        return;
    };
    let pixels = crate::snip_image::from_bitmap(bitmap, width, height);
    unsafe {
        let _ = DeleteObject(bitmap.into());
    }
    let Some(mut img) = pixels else {
        logutil::error("screenshot: region GetDIBits failed");
        return;
    };
    if !outline.is_empty() {
        let local: Vec<POINT> = outline
            .iter()
            .map(|p| POINT { x: p.x - rect.left, y: p.y - rect.top })
            .collect();
        crate::snip_image::mask_outline(&mut img, &local);
    }
    let saved = if SAVE_ALL.load(Ordering::Relaxed) {
        screenshots_dir().map(|dir| unique_png_path(&dir)).and_then(|path| {
            match crate::snip_image::save_png(&img, &path) {
                Ok(()) => {
                    logutil::info(&format!("screenshot: snip saved {}", path.display()));
                    Some(path)
                }
                Err(err) => {
                    logutil::error(&format!("screenshot: snip PNG save failed: {err}"));
                    None
                }
            }
        })
    } else {
        None
    };
    let edit = saved.clone().or_else(|| {
        let path = crate::snip_image::temp_edit_path();
        crate::snip_image::save_png(&img, &path).ok().map(|_| path)
    });
    if crate::snip_image::to_clipboard(&img) {
        logutil::info(&format!(
            "screenshot: region {width}x{height} at ({},{}) freeform={} → clipboard",
            rect.left,
            rect.top,
            !outline.is_empty()
        ));
        report(width, height, saved, edit);
    } else {
        logutil::error("screenshot: region clipboard set failed");
    }
}

/// Fallback when our overlay cannot be created. Each step time-boxed: a dead packaged
/// activation must not stall the chord.
fn open_system_snip() {
    if launch_within("ms-screenclip:") {
        logutil::info("screenshot: PrtSc → snip overlay via ms-screenclip:");
        return;
    }
    // Full-trust app execution alias — starts without the immersive shell (opens the
    // Snipping Tool window rather than the overlay).
    if let Some(local) = crate::known_folders::local_app_data() {
        let alias = local.join(r"Microsoft\WindowsApps\SnippingTool.exe");
        if alias.exists() && launch_within(&alias.to_string_lossy()) {
            logutil::info("screenshot: PrtSc → Snipping Tool via app alias (no overlay)");
            return;
        }
    }
    logutil::error(
        "screenshot: PrtSc — snip overlay unavailable (ms-screenclip: and SnippingTool \
         alias failed); fallback full screen → clipboard",
    );
    let _ = capture_to_clipboard("PrtSc snip fallback", virtual_screen(), false);
}

/// ShellExecute on its own thread; `false` if it fails or has not returned in [`SNIP_WAIT`].
fn launch_within(file: &str) -> bool {
    let file = file.to_string();
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("liteshell-snip-launch".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let ok = if file.ends_with(':') {
                crate::taskbar::open_uri_raw(&file)
            } else {
                crate::taskbar::open_cmd_checked(&file, None)
            };
            let _ = tx.send(ok);
        });
    if spawned.is_err() {
        return false;
    }
    match rx.recv_timeout(SNIP_WAIT) {
        Ok(ok) => ok,
        Err(_) => {
            logutil::info(&format!(
                "screenshot: launch timed out after {}s",
                SNIP_WAIT.as_secs()
            ));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live desktop only: `cargo test --bin liteshell screenshot -- --ignored`.
    #[test]
    #[ignore]
    fn virtual_screen_captures_to_png() {
        let rect = virtual_screen();
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let bitmap = capture(rect).expect("BitBlt");
        let rgb = bitmap_rgb(bitmap, width, height).expect("GetDIBits");
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
        assert_eq!(rgb.len(), width as usize * height as usize * 3);
        assert!(rgb.iter().any(|&b| b != 0), "screen capture is all black");
        let path = std::env::temp_dir().join("liteshell-screenshot-test.png");
        image::save_buffer_with_format(
            &path,
            &rgb,
            width as u32,
            height as u32,
            image::ColorType::Rgb8,
            image::ImageFormat::Png,
        )
        .expect("png");
        println!(
            "captured {width}x{height} at ({},{}) -> {}",
            rect.left,
            rect.top,
            path.display()
        );
        println!("screenshots dir: {:?}", screenshots_dir());
    }
}
