//! B3: own desktop surface when Explorer `Progman` is absent (full shell swap).
//! In Cairo overlay mode Progman stays — this module stays dormant.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, EndPaint, FillRect, FrameRect, GetStockObject, InvalidateRect, SelectObject,
    SetBkMode, SetTextColor, StretchBlt, TextOutW, UpdateWindow, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLACK_BRUSH, DIB_RGB_COLORS, HBRUSH, HDC, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, FOLDERID_Desktop, HDROP, IShellLinkW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    EnumWindows, FindWindowW, GetClassNameW, GetClientRect, GetCursorPos, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowPos,
    ShowWindow, SystemParametersInfoW, TrackPopupMenu, CS_DBLCLKS, GWL_EXSTYLE, HWND_BOTTOM,
    IDC_ARROW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETDESKWALLPAPER,
    SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_FORCEMINIMIZE, SW_HIDE,
    SW_RESTORE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_DROPFILES, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WNDCLASSW, WS_EX_ACCEPTFILES, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::icons;
use crate::loc;
use crate::logutil;
use crate::settings::BarEdge;
use crate::taskbar;

const CLASS: windows::core::PCWSTR = w!("LiteShellDesktop");
const ICON_PX: i32 = 48;
const CELL_PX: i32 = 80;
const PAD_PX: i32 = 16;
const DRAG_THRESHOLD_PX: i32 = 4;
const SETTING_CHANGE_MIN_INTERVAL: Duration = Duration::from_secs(2);
const LAYOUT_FILE: &str = "desktop-layout.json";

// user32 SetShellWindow — not wrapped in windows 0.61; required so clicks hit our desktop.
#[link(name = "user32")]
unsafe extern "system" {
    fn SetShellWindow(hwnd: HWND) -> windows::core::BOOL;
}

const CMD_REFRESH: u32 = 1;
const CMD_NEW_FOLDER: u32 = 2;
const CMD_DISPLAY: u32 = 3;
const CMD_OPEN: u32 = 4;
const CMD_PASTE: u32 = 5;
const CMD_NEW_SHORTCUT: u32 = 6;
const CMD_DELETE: u32 = 7;
const CMD_RENAME: u32 = 8;
const CMD_PROPERTIES: u32 = 9;
const CMD_ALIGN_GRID: u32 = 10;
const CMD_AUTO_ARRANGE: u32 = 11;

static DESKTOP_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_SYNC_LOG: AtomicU32 = AtomicU32::new(u32::MAX);
/// After thin `explorer.exe` folder launch, re-assert shell slot for a few sync ticks (C4.2).
static RECLAIM_SHELL_TICKS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Debug)]
pub struct DesktopItem {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

struct DragState {
    start: (i32, i32),
    /// Positions at drag start (for multi-move delta).
    origins: HashMap<String, (i32, i32)>,
    moved: bool,
}

struct RubberBand {
    origin: (i32, i32),
    current: (i32, i32),
}

struct DesktopState {
    items: Vec<DesktopItem>,
    wallpaper: Option<PathBuf>,
    /// Cached wallpaper as 32bpp BGRA for BitBlt (w, h, pixels).
    wallpaper_bgra: Option<(i32, i32, Vec<u8>)>,
    /// Per-path icon BGRA cache (ICON_PX).
    icon_bgra: HashMap<PathBuf, Vec<u8>>,
    /// Icon top-left in desktop client coords (keyed by full path).
    positions: HashMap<String, (i32, i32)>,
    /// Layout area in client coords (excludes taskbar / work-area chrome).
    work_client: RECT,
    selected: HashSet<PathBuf>,
    drag: Option<DragState>,
    band: Option<RubberBand>,
    last_setting_refresh: Option<Instant>,
    /// Extra inset beyond SPI work area: bar HWND expands inward by this many px (wave).
    bar_edge: BarEdge,
    bar_overflow_px: i32,
    /// When true, icons stay packed to the grid (Explorer-style Auto arrange).
    auto_arrange: bool,
    /// When true, free-placed icons snap to CELL_PX after drag (checkbox, not one-shot).
    align_to_grid: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct LayoutFile {
    positions: HashMap<String, [i32; 2]>,
    #[serde(default)]
    auto_arrange: bool,
    #[serde(default)]
    align_to_grid: bool,
}

fn state() -> &'static Mutex<DesktopState> {
    static STATE: OnceLock<Mutex<DesktopState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let (auto_arrange, align_to_grid) = load_layout_flags();
        Mutex::new(DesktopState {
            items: Vec::new(),
            wallpaper: None,
            wallpaper_bgra: None,
            icon_bgra: HashMap::new(),
            positions: load_layout(),
            work_client: RECT {
                left: PAD_PX,
                top: PAD_PX,
                right: 1920,
                bottom: 1080,
            },
            selected: HashSet::new(),
            drag: None,
            band: None,
            last_setting_refresh: None,
            bar_edge: BarEdge::Bottom,
            bar_overflow_px: 0,
            auto_arrange,
            align_to_grid,
        })
    })
}

/// Optional extra inset beyond SPI work area (resting bar already excluded by SPI).
/// Wave overflow must stay 0 here — click-through on the bar HWND covers that band.
pub fn set_bar_reserve(edge: BarEdge, overflow_px: i32) {
    let overflow_px = overflow_px.max(0);
    let mut changed = false;
    if let Ok(mut guard) = state().lock() {
        if guard.bar_edge != edge || guard.bar_overflow_px != overflow_px {
            guard.bar_edge = edge;
            guard.bar_overflow_px = overflow_px;
            changed = true;
        }
    }
    if changed {
        if let Some(h) = hwnd() {
            update_work_client(h);
            refresh_content(true);
        }
        logutil::info(&format!(
            "desktop B3: bar reserve edge={edge:?} overflow_px={overflow_px}"
        ));
    }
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
        if FindWindowW(w!("Progman"), PCWSTR::null())
            .ok()
            .is_some_and(|h| !h.0.is_null())
        {
            return true;
        }
        // Fallback: some sessions keep a live Progman as GetShellWindow even when
        // FindWindow briefly fails during explorer teardown.
        let shell = windows::Win32::UI::WindowsAndMessaging::GetShellWindow();
        if shell.0.is_null() || !IsWindow(Some(shell)).as_bool() {
            return false;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(shell, &mut class);
        n > 0 && String::from_utf16_lossy(&class[..n as usize]) == "Progman"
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

/// Call after starting a folder-only `explorer.exe` so Progman cannot steal the desk.
pub fn after_thin_explorer_launch() {
    if !crate::shell_swap::is_liteshell_shell_registered() {
        return;
    }
    RECLAIM_SHELL_TICKS.store(12, Ordering::SeqCst);
    logutil::info("desktop B3: thin explorer launch — reclaim shell ticks armed");
    // Immediate pass (Progman creation is often a beat later — ticks cover that).
    crate::shell_swap::dismiss_explorer_shell_if_needed();
    if let Some(h) = hwnd() {
        claim_shell_window(h);
    }
}

/// Create / destroy / refresh the surface. Safe to call from the UI tick.
pub fn sync() {
    // C1.1 test hook: `%LOCALAPPDATA%\LiteShell\panic.flag` → same path as Settings panic.
    let panic_flag = crate::logutil::app_dir().join("panic.flag");
    if panic_flag.is_file() {
        let _ = std::fs::remove_file(&panic_flag);
        logutil::info("desktop: panic.flag — restore_explorer_shell (C1.1)");
        crate::shell_swap::restore_explorer_shell();
        if let Some(code) = crate::shell_swap::take_pending_exit_code() {
            std::process::exit(code);
        }
    }
    let reclaim = RECLAIM_SHELL_TICKS.load(Ordering::SeqCst);
    if reclaim > 0 {
        RECLAIM_SHELL_TICKS.store(reclaim - 1, Ordering::SeqCst);
    }
    // Registered Shell + leftover Progman (Explorer started while Shell=LiteShell).
    crate::shell_swap::dismiss_explorer_shell_if_needed();
    if should_own() {
        ensure_surface();
        if let Some(h) = hwnd() {
            update_work_client(h);
            // Claim shell slot so folder explorer does not recreate Progman.
            // Handoff clears this by destroying our HWND then exiting before Explorer starts.
            claim_shell_window(h);
            if reclaim > 0 {
                force_claim_shell_window(h);
            }
        }
        refresh_content(false);
    } else {
        destroy_surface();
        static IDLE: AtomicU32 = AtomicU32::new(0);
        if IDLE.fetch_add(1, Ordering::Relaxed) == 0 {
            logutil::info("desktop B3: idle (Progman present — Explorer still owns desktop)");
        }
    }
}

fn claim_shell_window(hwnd: HWND) {
    unsafe {
        let current = windows::Win32::UI::WindowsAndMessaging::GetShellWindow();
        if !current.0.is_null() && current.0 == hwnd.0 {
            return;
        }
        if !current.0.is_null() && IsWindow(Some(current)).as_bool() {
            // Live foreign shell window — dismiss_explorer_shell_if_needed handles Progman.
            return;
        }
        let ok = SetShellWindow(hwnd).as_bool();
        logutil::info(&format!(
            "desktop B3: SetShellWindow({:?}) ok={ok}",
            hwnd.0
        ));
    }
}

/// After thin Explorer, re-SetShellWindow even if a stale HWND briefly occupied the slot.
fn force_claim_shell_window(hwnd: HWND) {
    unsafe {
        let current = windows::Win32::UI::WindowsAndMessaging::GetShellWindow();
        if !current.0.is_null() && current.0 == hwnd.0 {
            return;
        }
        if !current.0.is_null() && IsWindow(Some(current)).as_bool() {
            let mut class = [0u16; 64];
            let n = GetClassNameW(current, &mut class);
            let class = if n > 0 {
                String::from_utf16_lossy(&class[..n as usize])
            } else {
                String::new()
            };
            if class == "Progman" {
                // Leave to dismiss_explorer_shell_if_needed — do not SetShellWindow over Progman.
                return;
            }
        }
        let ok = SetShellWindow(hwnd).as_bool();
        if !ok {
            logutil::info(&format!(
                "desktop B3: force SetShellWindow({:?}) ok=false",
                hwnd.0
            ));
        }
    }
}

pub fn show_desktop() {
    if let Some(h) = hwnd() {
        // Own desktop: minimize apps (no animation ghosts), focus wallpaper surface.
        // Never un-hide LiteShell popouts — that created empty "halo" frames over the desk.
        minimize_foreign_windows();
        unsafe {
            let _ = SetForegroundWindow(h);
            let _ = ShowWindow(h, SW_SHOW);
        }
        restore_bar_windows_only();
        logutil::info("desktop B3: show_desktop focused own surface");
    } else {
        // Explorer owns the desktop — ToggleDesktop; keep only our bar visible.
        taskbar::toggle_desktop_shell();
        restore_bar_windows_only();
        logutil::info("desktop: Win+D via Explorer ToggleDesktop; restored bar only");
    }
}

fn ensure_surface() {
    if hwnd().is_some() {
        return;
    }
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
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

        // Shell desktop: must accept activation for clicks. TOOLWINDOW hides from Alt-Tab.
        let created = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_ACCEPTFILES,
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
                // C2.4: accept Explorer / app file drops onto the wallpaper surface.
                DragAcceptFiles(hwnd, true);
                pin_desktop_zorder(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = UpdateWindow(hwnd);
                update_work_client(hwnd);
                logutil::info(&format!(
                    "desktop B3: surface hwnd={:?} {}x{} @ {},{}",
                    hwnd.0, w, h, x, y
                ));
            }
            _ => logutil::info("desktop B3: CreateWindowExW failed"),
        }
    }
}

fn pin_desktop_zorder(hwnd: HWND) {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_BOTTOM),
            x,
            y,
            w,
            h,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
}

fn destroy_surface() {
    if let Some(h) = hwnd() {
        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(h, SW_HIDE);
            let _ = DestroyWindow(h);
        }
        DESKTOP_HWND.store(0, Ordering::Relaxed);
        logutil::info("desktop B3: surface destroyed (Progman returned)");
    }
}

/// Panic / B1 rollback: destroy our wallpaper surface before the process exits.
/// Explorer must be started **after** this process dies (host.cmd) so it can
/// create Progman. Destroying our HWND releases SetShellWindow; do not start
/// Explorer while this process still holds the slot.
pub fn shutdown_for_explorer_restore() {
    let had = hwnd();
    if let Some(h) = had {
        unsafe {
            let shell = windows::Win32::UI::WindowsAndMessaging::GetShellWindow();
            if !shell.0.is_null() && shell.0 == h.0 {
                let _ = SetShellWindow(HWND::default());
            }
        }
    }
    destroy_surface();
    pump_ui_messages_briefly();
    unsafe {
        let shell = windows::Win32::UI::WindowsAndMessaging::GetShellWindow();
        if !shell.0.is_null() && !IsWindow(Some(shell)).as_bool() {
            let _ = SetShellWindow(HWND::default());
        }
        let after = windows::Win32::UI::WindowsAndMessaging::GetShellWindow();
        logutil::info(&format!(
            "desktop B3: restore handoff had_surface={} GetShellWindow_after={:?}",
            had.is_some(),
            after.0
        ));
    }
}

fn pump_ui_messages_briefly() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
    };
    unsafe {
        let mut msg = MSG::default();
        for _ in 0..32 {
            if !PeekMessageW(&mut msg as *mut MSG, None, 0, 0, PM_REMOVE).as_bool() {
                break;
            }
            if msg.message == WM_QUIT {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn refresh_content(force_repaint: bool) {
    let wall = wallpaper_path();
    let items = list_items();
    let fingerprint = items_fingerprint(&items, wall.as_ref());
    let changed = LAST_SYNC_LOG.swap(fingerprint, Ordering::Relaxed) != fingerprint;

    if let Ok(mut guard) = state().lock() {
        let wall_changed = guard.wallpaper != wall;
        if wall_changed {
            guard.wallpaper = wall.clone();
            guard.wallpaper_bgra = wall.as_ref().and_then(|p| load_wallpaper_bgra(p));
        }
        // Drop icon cache entries for removed paths.
        guard
            .icon_bgra
            .retain(|path, _| items.iter().any(|item| &item.path == path));
        let live_keys: Vec<String> = items
            .iter()
            .map(|item| item.path.to_string_lossy().into_owned())
            .collect();
        guard.positions.retain(|key, _| live_keys.iter().any(|k| k == key));
        ensure_default_positions(&mut guard, &items);
        guard
            .selected
            .retain(|sel| items.iter().any(|item| &item.path == sel));
        guard.items = items.clone();
    }
    if changed {
        // C5.1: SHGetFileInfo off the UI tick — warm icon_bgra in a worker.
        prefetch_desktop_icons(items);
    }
    if (changed || force_repaint) && let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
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

fn prefetch_desktop_icons(items: Vec<DesktopItem>) {
    std::thread::spawn(move || {
        let mut warmed = 0u32;
        for item in items {
            let already = state()
                .lock()
                .ok()
                .is_some_and(|g| g.icon_bgra.contains_key(&item.path));
            if already {
                continue;
            }
            let Some(rgba) = icons::rgba_from_path(&item.path, ICON_PX) else {
                continue;
            };
            let bgra = rgba_to_bgra_bottom_up(&rgba, ICON_PX, ICON_PX);
            if let Ok(mut guard) = state().lock() {
                guard.icon_bgra.insert(item.path, bgra);
            }
            warmed += 1;
        }
        if warmed > 0 {
            if let Some(h) = hwnd() {
                unsafe {
                    let _ = InvalidateRect(Some(h), None, false);
                }
            }
            logutil::info(&format!("desktop B3: prefetched {warmed} icon(s) off-UI"));
        }
    });
}

fn rgba_to_bgra_bottom_up(rgba: &[u8], w: i32, h: i32) -> Vec<u8> {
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
    bgra
}

fn items_fingerprint(items: &[DesktopItem], wall: Option<&PathBuf>) -> u32 {
    let mut h = items.len() as u32;
    for item in items {
        for b in item.path.to_string_lossy().as_bytes() {
            h = h.wrapping_mul(16777619) ^ u32::from(*b);
        }
        h = h.wrapping_add(if item.is_dir { 1 } else { 0 });
    }
    if let Some(wall) = wall {
        h = h.wrapping_mul(31).wrapping_add(wall.to_string_lossy().len() as u32);
    }
    h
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

fn primary_work_area_screen() -> RECT {
    let mut rect = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
            return RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
        }
    }
    rect
}

fn update_work_client(hwnd: HWND) {
    let screen = primary_work_area_screen();
    let origin_x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let origin_y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let mut client = RECT {
        left: screen.left - origin_x,
        top: screen.top - origin_y,
        right: screen.right - origin_x,
        bottom: screen.bottom - origin_y,
    };
    // Keep a small pad so icons never sit flush under the bar edge.
    client.left += PAD_PX;
    client.top += PAD_PX;
    client.right = client.right.saturating_sub(PAD_PX);
    client.bottom = client.bottom.saturating_sub(PAD_PX);

    // Optional extra inset (normally 0). Wave zone stays usable via HTTRANSPARENT.
    let (edge, overflow) = state()
        .lock()
        .map(|g| (g.bar_edge, g.bar_overflow_px))
        .unwrap_or((BarEdge::Bottom, 0));
    if overflow > 0 {
        match edge {
            BarEdge::Bottom => {
                client.bottom = (client.bottom - overflow).max(client.top + CELL_PX)
            }
            BarEdge::Top => client.top = (client.top + overflow).min(client.bottom - CELL_PX),
            BarEdge::Left => client.left = (client.left + overflow).min(client.right - CELL_PX),
            BarEdge::Right => {
                client.right = (client.right - overflow).max(client.left + CELL_PX)
            }
        }
    }

    if client.right <= client.left + CELL_PX {
        client.right = client.left + CELL_PX * 4;
    }
    if client.bottom <= client.top + CELL_PX {
        client.bottom = client.top + CELL_PX * 4;
    }
    if let Ok(mut guard) = state().lock() {
        if guard.work_client != client {
            guard.work_client = client;
            // Clamp stored positions into the new work area.
            for pos in guard.positions.values_mut() {
                *pos = clamp_pos(*pos, &client);
            }
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

fn clamp_pos(pos: (i32, i32), work: &RECT) -> (i32, i32) {
    let max_x = (work.right - CELL_PX).max(work.left);
    let max_y = (work.bottom - CELL_PX).max(work.top);
    (pos.0.clamp(work.left, max_x), pos.1.clamp(work.top, max_y))
}

fn ensure_default_positions(guard: &mut DesktopState, items: &[DesktopItem]) {
    if guard.auto_arrange {
        pack_icons_to_grid(guard, items);
        return;
    }
    let work = guard.work_client;
    let cols = ((work.right - work.left) / CELL_PX).max(1);
    let mut slot = 0i32;
    for item in items {
        let key = item.path.to_string_lossy().into_owned();
        if guard.positions.contains_key(&key) {
            continue;
        }
        let col = slot % cols;
        let row = slot / cols;
        let pos = (
            work.left + col * CELL_PX,
            work.top + row * CELL_PX,
        );
        guard.positions.insert(key, clamp_pos(pos, &work));
        slot += 1;
    }
}

fn pack_icons_to_grid(guard: &mut DesktopState, items: &[DesktopItem]) {
    let work = guard.work_client;
    let cols = ((work.right - work.left) / CELL_PX).max(1);
    guard.positions.clear();
    for (slot, item) in items.iter().enumerate() {
        let slot = slot as i32;
        let col = slot % cols;
        let row = slot / cols;
        let key = item.path.to_string_lossy().into_owned();
        let pos = (
            work.left + col * CELL_PX,
            work.top + row * CELL_PX,
        );
        guard.positions.insert(key, clamp_pos(pos, &work));
    }
}

fn snap_positions_to_grid(guard: &mut DesktopState) {
    let work = guard.work_client;
    let keys: Vec<String> = guard.positions.keys().cloned().collect();
    for key in keys {
        if let Some((x, y)) = guard.positions.get(&key).copied() {
            let gx = work.left
                + ((x - work.left) as f32 / CELL_PX as f32).round() as i32 * CELL_PX;
            let gy = work.top
                + ((y - work.top) as f32 / CELL_PX as f32).round() as i32 * CELL_PX;
            guard.positions.insert(key, clamp_pos((gx, gy), &work));
        }
    }
}

fn toggle_align_to_grid() {
    if let Ok(mut guard) = state().lock() {
        guard.align_to_grid = !guard.align_to_grid;
        if guard.align_to_grid && !guard.auto_arrange {
            snap_positions_to_grid(&mut guard);
        }
        persist_layout(&guard);
        logutil::info(&format!(
            "desktop B3: align_to_grid={}",
            guard.align_to_grid
        ));
    }
    refresh_content(true);
}

fn toggle_auto_arrange() {
    if let Ok(mut guard) = state().lock() {
        guard.auto_arrange = !guard.auto_arrange;
        let items = guard.items.clone();
        if guard.auto_arrange {
            pack_icons_to_grid(&mut guard, &items);
        } else if guard.align_to_grid {
            snap_positions_to_grid(&mut guard);
        }
        persist_layout(&guard);
        logutil::info(&format!(
            "desktop B3: auto_arrange={}",
            guard.auto_arrange
        ));
    }
    refresh_content(true);
}

fn layout_path() -> PathBuf {
    logutil::app_dir().join(LAYOUT_FILE)
}

fn load_layout() -> HashMap<String, (i32, i32)> {
    let Ok(bytes) = std::fs::read(layout_path()) else {
        return HashMap::new();
    };
    let Ok(file) = serde_json::from_slice::<LayoutFile>(&bytes) else {
        return HashMap::new();
    };
    file.positions
        .into_iter()
        .map(|(k, v)| (k, (v[0], v[1])))
        .collect()
}

fn load_layout_flags() -> (bool, bool) {
    let Ok(bytes) = std::fs::read(layout_path()) else {
        return (false, false);
    };
    serde_json::from_slice::<LayoutFile>(&bytes)
        .map(|f| (f.auto_arrange, f.align_to_grid))
        .unwrap_or((false, false))
}

fn persist_layout(guard: &DesktopState) {
    save_layout(&guard.positions, guard.auto_arrange, guard.align_to_grid);
}

fn save_layout(positions: &HashMap<String, (i32, i32)>, auto_arrange: bool, align_to_grid: bool) {
    let file = LayoutFile {
        positions: positions
            .iter()
            .map(|(k, (x, y))| (k.clone(), [*x, *y]))
            .collect(),
        auto_arrange,
        align_to_grid,
    };
    let path = layout_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&file) {
        let _ = std::fs::write(path, json);
    }
}

fn item_position(guard: &DesktopState, item: &DesktopItem) -> (i32, i32) {
    let key = item.path.to_string_lossy();
    guard
        .positions
        .get(key.as_ref())
        .copied()
        .unwrap_or((guard.work_client.left, guard.work_client.top))
}

fn item_at(x: i32, y: i32) -> Option<DesktopItem> {
    let Ok(guard) = state().lock() else {
        return None;
    };
    // Topmost in z-paint order = last in list wins for overlap; walk reverse.
    for item in guard.items.iter().rev() {
        let (ix, iy) = item_position(&guard, item);
        if x >= ix && x < ix + CELL_PX && y >= iy && y < iy + CELL_PX {
            return Some(item.clone());
        }
    }
    None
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
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            on_lbutton_down(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            on_mouse_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            on_lbutton_up(hwnd, x, y);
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
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut core::ffi::c_void);
            on_drop_files(hdrop);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let hit = item_at(x, y);
            if let Some(item) = hit.as_ref() {
                if let Ok(mut guard) = state().lock() {
                    if !guard.selected.contains(&item.path) {
                        guard.selected.clear();
                        guard.selected.insert(item.path.clone());
                    }
                }
            }
            show_context_menu(hwnd, hit.as_ref());
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            resize_to_virtual_screen(hwnd);
            update_work_client(hwnd);
            pin_desktop_zorder(hwnd);
            refresh_content(true);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let mut allow = true;
            if let Ok(mut guard) = state().lock() {
                if let Some(last) = guard.last_setting_refresh {
                    if last.elapsed() < SETTING_CHANGE_MIN_INTERVAL {
                        allow = false;
                    }
                }
                if allow {
                    guard.last_setting_refresh = Some(Instant::now());
                }
            }
            if allow {
                update_work_client(hwnd);
                refresh_content(true);
            }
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

fn ctrl_held() -> bool {
    unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 }
}

fn on_lbutton_down(hwnd: HWND, x: i32, y: i32) {
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetCapture(hwnd);
    }
    let hit = item_at(x, y);
    let ctrl = ctrl_held();
    if let Ok(mut guard) = state().lock() {
        guard.band = None;
        match hit {
            Some(item) => {
                let path = item.path.clone();
                if ctrl {
                    if !guard.selected.remove(&path) {
                        guard.selected.insert(path.clone());
                    }
                } else if !guard.selected.contains(&path) {
                    guard.selected.clear();
                    guard.selected.insert(path.clone());
                }
                let (ix, iy) = item_position(&guard, &item);
                let paths: Vec<PathBuf> = if guard.selected.contains(&path) {
                    guard.selected.iter().cloned().collect()
                } else {
                    vec![path.clone()]
                };
                let mut origins = HashMap::new();
                for p in &paths {
                    let key = p.to_string_lossy().into_owned();
                    let pos = if p == &path {
                        (ix, iy)
                    } else if let Some(it) = guard.items.iter().find(|i| &i.path == p) {
                        item_position(&guard, it)
                    } else {
                        continue;
                    };
                    origins.insert(key, pos);
                }
                guard.drag = Some(DragState {
                    start: (x, y),
                    origins,
                    moved: false,
                });
            }
            None => {
                if !ctrl {
                    guard.selected.clear();
                }
                guard.drag = None;
                guard.band = Some(RubberBand {
                    origin: (x, y),
                    current: (x, y),
                });
            }
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    let mut dirty = false;
    if let Ok(mut guard) = state().lock() {
        if let Some(band) = guard.band.as_mut() {
            band.current = (x, y);
            let rect = norm_rect(band.origin, band.current);
            let ctrl = ctrl_held();
            if !ctrl {
                guard.selected.clear();
            }
            let items = guard.items.clone();
            for item in &items {
                let (ix, iy) = item_position(&guard, item);
                let cell = RECT {
                    left: ix,
                    top: iy,
                    right: ix + CELL_PX,
                    bottom: iy + CELL_PX,
                };
                if rects_intersect(&rect, &cell) {
                    guard.selected.insert(item.path.clone());
                }
            }
            dirty = true;
        } else if guard.drag.is_some() {
            let (dx, dy, origins, work) = {
                let drag = guard.drag.as_mut().unwrap();
                if !drag.moved {
                    let adx = (x - drag.start.0).abs();
                    let ady = (y - drag.start.1).abs();
                    if adx < DRAG_THRESHOLD_PX && ady < DRAG_THRESHOLD_PX {
                        return;
                    }
                    drag.moved = true;
                }
                (
                    x - drag.start.0,
                    y - drag.start.1,
                    drag.origins.clone(),
                    guard.work_client,
                )
            };
            for (key, (ox, oy)) in origins {
                let pos = clamp_pos((ox + dx, oy + dy), &work);
                guard.positions.insert(key, pos);
            }
            dirty = true;
        }
    }
    if dirty {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

fn on_lbutton_up(hwnd: HWND, _x: i32, _y: i32) {
    unsafe {
        let _ = ReleaseCapture();
    }
    let mut save = false;
    if let Ok(mut guard) = state().lock() {
        guard.band = None;
        if let Some(drag) = guard.drag.take() {
            if drag.moved {
                save = true;
            }
        }
        if guard.auto_arrange {
            let items = guard.items.clone();
            pack_icons_to_grid(&mut guard, &items);
            save = true;
        } else if guard.align_to_grid && save {
            snap_positions_to_grid(&mut guard);
        }
        if save {
            persist_layout(&guard);
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn norm_rect(a: (i32, i32), b: (i32, i32)) -> RECT {
    RECT {
        left: a.0.min(b.0),
        top: a.1.min(b.1),
        right: a.0.max(b.0),
        bottom: a.1.max(b.1),
    }
}

fn rects_intersect(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let cw = (rc.right - rc.left).max(1);
        let ch = (rc.bottom - rc.top).max(1);

        // Wallpaper: stretch independently onto each monitor (C2.5), not one stretch
        // across the whole virtual desktop (which distorts / leaves gaps).
        if let Ok(guard) = state().lock() {
            if let Some((ww, wh, pixels)) = guard.wallpaper_bgra.as_ref() {
                paint_wallpaper_per_monitor(hdc, *ww, *wh, pixels);
            } else {
                let brush = CreateSolidBrush(COLORREF(0x0020_2018));
                let _ = FillRect(hdc, &rc, brush);
                let _ = DeleteObject(brush.into());
            }
        }
        let _ = (cw, ch);

        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));

        if let Ok(mut guard) = state().lock() {
            let selected = guard.selected.clone();
            let band = guard.band.as_ref().map(|b| norm_rect(b.origin, b.current));
            let items: Vec<DesktopItem> = guard.items.clone();
            for item in &items {
                let (cx, cy) = item_position(&guard, item);
                if selected.contains(&item.path) {
                    draw_selection(hdc, cx, cy);
                }
                draw_item_icon(hdc, &mut guard, item, cx, cy);
                let label = truncate_label(&item.name, 12);
                let wide: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = TextOutW(hdc, cx, cy + ICON_PX + 4, &wide[..wide.len() - 1]);
            }
            if let Some(rect) = band {
                draw_rubber_band(hdc, &rect);
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

fn draw_rubber_band(hdc: HDC, rect: &RECT) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(0x00AA_8844));
        let _ = FrameRect(hdc, rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn draw_selection(hdc: HDC, x: i32, y: i32) {
    unsafe {
        let rect = RECT {
            left: x,
            top: y,
            right: x + CELL_PX - 4,
            bottom: y + CELL_PX - 4,
        };
        let brush = CreateSolidBrush(COLORREF(0x00C0_A060));
        let _ = FrameRect(hdc, &rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn paint_wallpaper_per_monitor(hdc: HDC, ww: i32, wh: i32, pixels: &[u8]) {
    let virt_x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let virt_y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let monitors = crate::work_area::list_monitor_rects();
    if monitors.is_empty() {
        let cw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
        let ch = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
        blit_bgra_rect(hdc, 0, 0, cw, ch, ww, wh, pixels);
        return;
    }
    for mon in monitors {
        let x = mon.left - virt_x;
        let y = mon.top - virt_y;
        let w = (mon.right - mon.left).max(1);
        let h = (mon.bottom - mon.top).max(1);
        blit_bgra_rect(hdc, x, y, w, h, ww, wh, pixels);
    }
}

fn blit_bgra_rect(
    hdc: HDC,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    ww: i32,
    wh: i32,
    pixels: &[u8],
) {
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
            let _ = StretchBlt(hdc, dx, dy, dw, dh, Some(mem), 0, 0, ww, wh, SRCCOPY);
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
    }
}

fn draw_item_icon(hdc: HDC, guard: &mut DesktopState, item: &DesktopItem, x: i32, y: i32) {
    let bgra = if let Some(cached) = guard.icon_bgra.get(&item.path) {
        cached.clone()
    } else {
        let Some(rgba) = icons::rgba_from_path(&item.path, ICON_PX) else {
            return;
        };
        let bgra = rgba_to_bgra_bottom_up(&rgba, ICON_PX, ICON_PX);
        guard.icon_bgra.insert(item.path.clone(), bgra.clone());
        bgra
    };
    let w = ICON_PX;
    let h = ICON_PX;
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

fn append_menu_loc(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    flags: windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS,
    id: usize,
    uk: &str,
    en: &str,
) {
    let wide = loc::wide(uk, en);
    unsafe {
        let _ = AppendMenuW(menu, flags, id, PCWSTR(wide.as_ptr()));
    }
}

fn show_context_menu(hwnd: HWND, hit: Option<&DesktopItem>) {
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        let hit_path = hit.map(|i| i.path.clone());
        let (auto_arrange, align_to_grid) = state()
            .lock()
            .map(|g| (g.auto_arrange, g.align_to_grid))
            .unwrap_or((false, false));
        if hit.is_some() {
            append_menu_loc(menu, MF_STRING, CMD_OPEN as usize, "Відкрити", "Open");
            append_menu_loc(menu, MF_STRING, CMD_RENAME as usize, "Перейменувати", "Rename");
            append_menu_loc(menu, MF_STRING, CMD_DELETE as usize, "Видалити", "Delete");
            append_menu_loc(menu, MF_STRING, CMD_PROPERTIES as usize, "Властивості", "Properties");
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }
        let paste_flags = if clipboard_has_files() {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        append_menu_loc(menu, paste_flags, CMD_PASTE as usize, "Вставити", "Paste");
        append_menu_loc(menu, MF_STRING, CMD_REFRESH as usize, "Оновити", "Refresh");
        let new_menu = CreatePopupMenu().ok();
        if let Some(sub) = new_menu {
            append_menu_loc(sub, MF_STRING, CMD_NEW_FOLDER as usize, "Тека", "Folder");
            append_menu_loc(sub, MF_STRING, CMD_NEW_SHORTCUT as usize, "Ярлик", "Shortcut");
            let new_w = loc::wide("Створити", "New");
            let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(new_w.as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let align_flags = if align_to_grid {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_menu_loc(
            menu,
            align_flags,
            CMD_ALIGN_GRID as usize,
            "Вирівнювати за сіткою",
            "Align icons to grid",
        );
        let arrange_flags = if auto_arrange {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_menu_loc(
            menu,
            arrange_flags,
            CMD_AUTO_ARRANGE as usize,
            "Автоупорядкування значків",
            "Auto arrange icons",
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append_menu_loc(
            menu,
            MF_STRING,
            CMD_DISPLAY as usize,
            "Параметри екрана",
            "Display settings",
        );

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
        match cmd {
            CMD_OPEN => {
                if let Some(item) = hit {
                    open_item(item);
                }
            }
            CMD_DELETE => {
                let paths: Vec<PathBuf> = state()
                    .lock()
                    .ok()
                    .map(|g| g.selected.iter().cloned().collect())
                    .unwrap_or_default();
                let paths = if paths.is_empty() {
                    hit_path.into_iter().collect()
                } else {
                    paths
                };
                delete_items(hwnd, &paths);
            }
            CMD_RENAME => {
                if let Some(path) = hit_path.as_ref() {
                    rename_item(hwnd, path);
                }
            }
            CMD_PROPERTIES => {
                if let Some(path) = hit_path.as_ref() {
                    let _ = taskbar::shell_execute_verb("properties", &path.to_string_lossy());
                }
            }
            _ => handle_command(cmd),
        }
    }
}

fn handle_command(cmd: u32) {
    match cmd {
        CMD_REFRESH => refresh_content(true),
        CMD_PASTE => paste_clipboard_files(),
        CMD_NEW_FOLDER => {
            if let Some(root) = desktop_folder() {
                let name = loc::t("Нова тека", "New folder");
                let path = unique_child_path(&root, name, None);
                if std::fs::create_dir(&path).is_ok() {
                    logutil::info(&format!("desktop B3: created {}", path.display()));
                    refresh_content(true);
                }
            }
        }
        CMD_NEW_SHORTCUT => create_new_shortcut(),
        CMD_ALIGN_GRID => toggle_align_to_grid(),
        CMD_AUTO_ARRANGE => toggle_auto_arrange(),
        CMD_DISPLAY => {
            let _ = taskbar::shell_execute_open("ms-settings:display");
        }
        _ => {}
    }
}

fn resize_to_virtual_screen(hwnd: HWND) {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

fn clipboard_has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

fn paste_clipboard_files() {
    let paths = match read_clipboard_hdrop_paths() {
        Some(p) if !p.is_empty() => p,
        _ => {
            logutil::info("desktop B3: Paste — clipboard has no CF_HDROP files");
            return;
        }
    };
    copy_paths_onto_desktop(&paths, "paste");
}

fn on_drop_files(hdrop: HDROP) {
    let paths = read_hdrop_paths(hdrop);
    unsafe {
        DragFinish(hdrop);
    }
    if paths.is_empty() {
        return;
    }
    copy_paths_onto_desktop(&paths, "drop");
}

fn copy_paths_onto_desktop(paths: &[PathBuf], via: &str) {
    let Some(root) = desktop_folder() else {
        return;
    };
    let mut copied = 0u32;
    for src in paths {
        if !src.exists() {
            continue;
        }
        // Skip if already on the desktop folder.
        if src
            .parent()
            .is_some_and(|p| p == root.as_path())
        {
            continue;
        }
        let name = src
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| OsStr::new("item").to_os_string());
        let dest = unique_child_path(&root, &name.to_string_lossy(), src.extension());
        let ok = if src.is_dir() {
            copy_dir_recursive(src, &dest).is_ok()
        } else {
            std::fs::copy(src, &dest).is_ok()
        };
        if ok {
            copied += 1;
            logutil::info(&format!(
                "desktop B3: {via} {} → {}",
                src.display(),
                dest.display()
            ));
        }
    }
    if copied > 0 {
        refresh_content(true);
    }
}

fn read_clipboard_hdrop_paths() -> Option<Vec<PathBuf>> {
    unsafe {
        OpenClipboard(None).ok()?;
        let result = (|| -> Option<Vec<PathBuf>> {
            let handle: HANDLE = GetClipboardData(CF_HDROP.0 as u32).ok()?;
            if handle.0.is_null() {
                return None;
            }
            Some(read_hdrop_paths(HDROP(handle.0)))
        })();
        let _ = CloseClipboard();
        result
    }
}

fn read_hdrop_paths(hdrop: HDROP) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        if count == 0 {
            return Vec::new();
        }
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            let needed = DragQueryFileW(hdrop, i, None);
            if needed == 0 {
                continue;
            }
            let mut buf = vec![0u16; needed as usize + 1];
            let written = DragQueryFileW(hdrop, i, Some(&mut buf));
            if written == 0 {
                continue;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(written as usize);
            paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..end])));
        }
        paths
    }
}

fn copy_dir_recursive(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Unique path under `root`: `"Name"`, then `"Name (2)"`, …; preserves extension when given.
fn unique_child_path(root: &Path, base_name: &str, ext: Option<&OsStr>) -> PathBuf {
    let stem = Path::new(base_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| base_name.to_string());
    let extension = ext
        .or_else(|| Path::new(base_name).extension())
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut path = root.join(format!("{stem}{extension}"));
    let mut n = 2;
    while path.exists() {
        path = root.join(format!("{stem} ({n}){extension}"));
        n += 1;
    }
    path
}

fn create_new_shortcut() {
    let Some(root) = desktop_folder() else {
        return;
    };
    // Prefer the classic New Shortcut wizard when available.
    let wizard = std::process::Command::new("rundll32.exe")
        .arg("appwiz.cpl,NewLinkHere")
        .arg(root.as_os_str())
        .spawn();
    if wizard.is_ok() {
        logutil::info(&format!(
            "desktop B3: New Shortcut wizard → {}",
            root.display()
        ));
        return;
    }
    // Fallback: drop a .lnk pointing at explorer.exe.
    let base = format!("{}.lnk", loc::t("Новий ярлик", "New Shortcut"));
    let dest = unique_child_path(&root, &base, Some(OsStr::new("lnk")));
    if create_shell_link(&dest, r"C:\Windows\explorer.exe").is_ok() {
        logutil::info(&format!("desktop B3: created {}", dest.display()));
        refresh_content(true);
    } else {
        logutil::info("desktop B3: New Shortcut failed");
    }
}

fn create_shell_link(lnk_path: &Path, target: &str) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let target_wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        link.SetPath(PCWSTR(target_wide.as_ptr()))?;
        let desc = loc::wide("Новий ярлик", "New Shortcut");
        let _ = link.SetDescription(PCWSTR(desc.as_ptr()));
        let persist: IPersistFile = link.cast()?;
        let path_wide: Vec<u16> = lnk_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        persist.Save(PCWSTR(path_wide.as_ptr()), true)?;
    }
    Ok(())
}

fn open_item(item: &DesktopItem) {
    let path = item.path.to_string_lossy();
    logutil::info(&format!("desktop B3: open {}", path));
    let _ = taskbar::shell_execute_open(&path);
}

fn delete_items(owner: HWND, paths: &[PathBuf]) {
    use windows::core::{BOOL, PCWSTR};
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMMKDIR, SHFILEOPSTRUCTW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_ICONWARNING, MB_YESNO,
    };
    if paths.is_empty() {
        return;
    }
    let prompt = if paths.len() == 1 {
        let name = paths[0]
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| paths[0].to_string_lossy().into_owned());
        loc::owned(
            format!("Перемістити «{name}» до Кошика?"),
            format!("Move '{name}' to the Recycle Bin?"),
        )
    } else {
        let n = paths.len();
        loc::owned(
            format!("Перемістити {n} елементів до Кошика?"),
            format!("Move {n} items to the Recycle Bin?"),
        )
    };
    let prompt_w: Vec<u16> = prompt.encode_utf16().chain(std::iter::once(0)).collect();
    let title = loc::wide("Робочий стіл LiteShell", "LiteShell Desktop");
    let answer = unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(prompt_w.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONWARNING,
        )
    };
    if answer != IDYES {
        return;
    }
    // Double-null-terminated multi-path list for SHFileOperation.
    let mut from: Vec<u16> = Vec::new();
    for path in paths {
        from.extend(path.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_mut_ptr()),
        pTo: PCWSTR::null(),
        fFlags: FOF_ALLOWUNDO.0 as u16 | FOF_NOCONFIRMMKDIR.0 as u16,
        fAnyOperationsAborted: BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let result = unsafe { SHFileOperationW(&mut op) };
    if result == 0 && !op.fAnyOperationsAborted.as_bool() {
        if let Ok(mut guard) = state().lock() {
            for path in paths {
                guard.positions.remove(&path.to_string_lossy().to_string());
                guard.selected.remove(path);
            }
            persist_layout(&guard);
        }
        logutil::info(&format!("desktop B3: deleted {} item(s)", paths.len()));
        refresh_content(true);
    } else {
        logutil::info(&format!(
            "desktop B3: delete failed count={} code={result}",
            paths.len()
        ));
    }
}

fn rename_item(owner: HWND, path: &Path) {
    let current = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(new_name) = prompt_rename(owner, &current) else {
        return;
    };
    let new_name = new_name.trim();
    if new_name.is_empty() || new_name == current {
        return;
    }
    if new_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        logutil::info("desktop B3: rename rejected — invalid characters");
        return;
    }
    let Some(parent) = path.parent() else {
        return;
    };
    let dest = parent.join(new_name);
    if dest.exists() {
        logutil::info(&format!(
            "desktop B3: rename aborted — exists {}",
            dest.display()
        ));
        return;
    }
    match std::fs::rename(path, &dest) {
        Ok(()) => {
            if let Ok(mut guard) = state().lock() {
                if let Some(pos) = guard.positions.remove(&path.to_string_lossy().to_string()) {
                    guard
                        .positions
                        .insert(dest.to_string_lossy().into_owned(), pos);
                    persist_layout(&guard);
                }
            }
            logutil::info(&format!(
                "desktop B3: renamed {} → {}",
                path.display(),
                dest.display()
            ));
            refresh_content(true);
        }
        Err(err) => logutil::info(&format!("desktop B3: rename failed: {err}")),
    }
}

/// Modal rename prompt (VB InputBox via PowerShell — no extra UI crate).
fn prompt_rename(owner: HWND, current: &str) -> Option<String> {
    let _ = owner;
    let current_escaped = current.replace('\'', "''");
    let prompt = loc::t("Нове імʼя:", "New name:").replace('\'', "''");
    let title = loc::t("Перейменувати", "Rename").replace('\'', "''");
    let ps = format!(
        "Add-Type -AssemblyName Microsoft.VisualBasic; \
         $r = [Microsoft.VisualBasic.Interaction]::InputBox('{prompt}','{title}','{current_escaped}'); \
         if ($null -eq $r) {{ '' }} else {{ $r }}"
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn minimize_foreign_windows() {
    let pid = unsafe { GetCurrentProcessId() };
    unsafe {
        let _ = EnumWindows(Some(enum_minimize), LPARAM(pid as isize));
    }
}

/// Keep only the taskbar HWND(s) visible after show-desktop — never popouts.
fn restore_bar_windows_only() {
    let pid = unsafe { GetCurrentProcessId() };
    unsafe {
        let _ = EnumWindows(Some(enum_restore_bars), LPARAM(pid as isize));
    }
}

fn is_liteshell_bar_title(title: &str) -> bool {
    title == "LiteShellBar" || title.starts_with("LiteShellBar ")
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

unsafe extern "system" fn enum_minimize(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let self_pid = lparam.0 as u32;
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return windows::core::BOOL(1);
        }
        let desktop = DESKTOP_HWND.load(Ordering::Relaxed);
        if desktop != 0 && hwnd.0 as isize == desktop {
            return windows::core::BOOL(1);
        }
        let title = window_title(hwnd);
        // Keep the bar; hide LiteShell popouts (Wifi/Volume/Settings/…) — restoring
        // those empty frames was the "halo" pile over the desktop.
        if window_pid(hwnd) == self_pid || title.starts_with("LiteShell") {
            if is_liteshell_bar_title(&title) || title == "LiteShell Desktop" {
                return windows::core::BOOL(1);
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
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
        // FORCEMINIMIZE avoids Win11 peek/halo frames from animated SW_MINIMIZE.
        let _ = ShowWindow(hwnd, SW_FORCEMINIMIZE);
    }
    windows::core::BOOL(1)
}

unsafe extern "system" fn enum_restore_bars(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let self_pid = lparam.0 as u32;
    unsafe {
        if window_pid(hwnd) != self_pid {
            return windows::core::BOOL(1);
        }
        let title = window_title(hwnd);
        if !is_liteshell_bar_title(&title) {
            return windows::core::BOOL(1);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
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

    #[test]
    fn unique_child_keeps_extension() {
        let dir = std::env::temp_dir().join("liteshell_desktop_unique_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique_child_path(&dir, "notes.txt", Some(OsStr::new("txt")));
        std::fs::write(&first, b"a").unwrap();
        let second = unique_child_path(&dir, "notes.txt", Some(OsStr::new("txt")));
        assert_eq!(first.file_name().unwrap(), "notes.txt");
        assert_eq!(second.file_name().unwrap(), "notes (2).txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamp_keeps_inside_work() {
        let work = RECT {
            left: 10,
            top: 20,
            right: 400,
            bottom: 300,
        };
        let p = clamp_pos((-5, 1000), &work);
        assert_eq!(p.0, 10);
        assert_eq!(p.1, 300 - CELL_PX);
    }
}
