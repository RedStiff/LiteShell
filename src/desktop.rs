//! B3: own desktop surface when Explorer `Progman` is absent (full shell swap).
//! In Cairo overlay mode Progman stays — this module stays dormant.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::Graphics::Gdi::{
    AlphaBlend, BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateFontIndirectW, CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW,
    EndPaint, FillRect, FrameRect, FrameRgn, GetStockObject, GetTextMetricsW, InvalidateRect,
    RestoreDC, SaveDC, ScreenToClient, SelectClipRgn, SelectObject, SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor, StretchBlt, UpdateWindow, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, BLENDFUNCTION,
    DIB_RGB_COLORS, DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
    DT_WORDBREAK, HALFTONE, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ, LOGFONTW, PAINTSTRUCT,
    SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER,
};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
    OpenClipboard,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_A, VK_C, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F2, VK_F4, VK_F5, VK_HOME,
    VK_LEFT, VK_MENU, VK_N, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_UP, VK_V, VK_X,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, FOLDERID_Desktop, HDROP,
    IShellLinkW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, EnumWindows, FindWindowW, GetClassNameW, GetClientRect,
    GetCursorPos, WindowFromPoint, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, InsertMenuW,
    IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, ARW_HIDE,
    CS_DBLCLKS, GWL_EXSTYLE, HWND_BOTTOM, ICONMETRICSW, IDC_ARROW, MF_BYCOMMAND, MF_BYPOSITION,
    MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MINIMIZEDMETRICS, SM_CXICON,
    SM_CXVIRTUALSCREEN, SM_CYICON, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPI_GETDESKWALLPAPER, SPI_GETICONMETRICS, SPI_GETMINIMIZEDMETRICS, SPI_GETWORKAREA,
    SPI_SETMINIMIZEDMETRICS, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_FORCEMINIMIZE, SW_HIDE, SW_RESTORE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_DROPFILES,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_APP, WM_CLIPBOARDUPDATE, WM_CONTEXTMENU, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP,
    WM_CHAR, WM_CLOSE, WM_DEVICECHANGE, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_SYSKEYDOWN, WM_TIMECHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::chrome;
use crate::desktop_layout;
use crate::icons;
use crate::loc;
use crate::logutil;
use crate::personalization::{self, WallpaperFit};
use crate::settings::BarEdge;
use crate::taskbar;

const CLASS: windows::core::PCWSTR = w!("LiteShellDesktop");
/// View presets — Small / Medium / Large, same values Explorer keeps in Bags `IconSize` (H1).
const ICON_SIZES: [i32; 3] = [32, 48, 96];
const DEFAULT_ICON_PX: i32 = 48;
/// Any size in between is allowed too (H4): Ctrl+wheel and the Personalize slider.
pub const MIN_ICON_PX: i32 = 16;
pub const MAX_ICON_PX: i32 = 256;
/// One Ctrl+wheel notch.
const WHEEL_STEP_PX: i32 = 4;
/// At most one icon cache / grid rebuild per this interval while the wheel or slider moves.
const ICON_RESIZE_COALESCE_MS: u32 = 60;
const ICON_RESIZE_TIMER: usize = 1;
/// F4.1: drains `PENDING_PARK` while a minimize event outran `IsIconic` (or arrived
/// before the surface existed). Killed as soon as the queue is empty.
const PARK_RETRY_TIMER: usize = 2;
const PARK_RETRY_MS: u32 = 100;
/// Posted to the desktop window: `PENDING_ICON_PX` holds a new size.
const WM_APP_ICON_SIZE: u32 = WM_APP + 1;
/// `SHChangeNotifyRegister` callback (Desktop folder + Recycle Bin), `SHCNRF_NewDelivery`.
const WM_APP_SHELL_NOTIFY: u32 = WM_APP + 2;
/// Posted by `tick`'s fallback fingerprint: arm the coalesced live refresh.
const WM_APP_LIVE_REFRESH: u32 = WM_APP + 3;
/// Coalesces bursts of shell notifications (a copy of 50 files) into one refresh.
const LIVE_REFRESH_TIMER: usize = 3;
const LIVE_REFRESH_MS: u32 = 150;
/// `tick` queries the Recycle Bin (`SHQueryRecycleBinW`) every this many ticks.
const RECYCLE_POLL_TICKS: u32 = 3;
const PAD_PX: i32 = 16;
/// Icon inset from the cell top, and the gap between icon and label.
const ICON_TOP_PX: i32 = 4;
const LABEL_GAP_PX: i32 = 4;
/// Label inset from the cell sides / bottom (room for the shadow and selection frame).
const LABEL_SIDE_PX: i32 = 4;
const LABEL_BOTTOM_PX: i32 = 6;
/// Bounds for the `ICONMETRICS` spacing left around an icon (a broken registry value
/// must not collapse or explode the grid).
pub const MIN_ICON_GAP_PX: i32 = 28;
pub const MAX_ICON_GAP_PX: i32 = 120;
/// Selection frame / rubber band: `chrome::COLOR_SELECTED` (#8ab4f8) as a `COLORREF`.
const CHROME_SELECTION: COLORREF = COLORREF(0x00F8_B48A);
const SELECTION_FILL_ALPHA: u8 = 56;
/// Constant alpha of a cut icon until it is pasted (Explorer's ghosted look).
const CUT_ICON_ALPHA: u8 = 128;
/// Hover wash (lighter than selection).
const HOVER_FILL_ALPHA: u8 = 28;
/// Corner radius for icon selection / hover — matches bar `chrome::RADIUS_ROW`.
const SELECTION_RADIUS_AT_48: i32 = chrome::RADIUS_ROW as i32;
/// Frame thickness for hover/selection outline (px).
const SELECTION_FRAME_PX: i32 = 2;
const WHEEL_DELTA: i32 = 120;
const MK_CONTROL: usize = 0x0008;
const DRAG_THRESHOLD_PX: i32 = 4;
const SETTING_CHANGE_MIN_INTERVAL: Duration = Duration::from_secs(2);
const LAYOUT_FILE: &str = "desktop-layout.json";
/// Where minimized windows are parked while LiteShell owns the desktop (F4.1) — the same
/// off-screen spot Explorer's taskbar uses.
const PARK_XY: i32 = -32000;
/// How long a background-menu click point waits for the item it should receive (F4.2):
/// «Створити → Ярлик» runs a wizard, Paste may copy for a while.
const PENDING_PLACE_TTL: Duration = Duration::from_secs(120);
/// Retries (`PARK_RETRY_TIMER` ticks / `sync` / `tick`) a minimize event gets until the
/// window reports `IsIconic`.
const PARK_RETRY_TICKS: u8 = 10;
/// Upper bound for `PENDING_PARK` — a queue nobody drains must not grow forever.
const PARK_QUEUE_MAX: usize = 32;

const EVENT_SYSTEM_MINIMIZESTART: u32 = 0x0016;
const WINEVENT_OUTOFCONTEXT: u32 = 0;
const WINEVENT_SKIPOWNPROCESS: u32 = 2;

type WinEventProc = unsafe extern "system" fn(isize, u32, HWND, i32, i32, u32, u32);

// Undocumented user32 exports (not in every user32.lib): the "taskman" window is the one the
// system treats as the taskbar — with none registered, Win11 leaves minimized windows as
// captions at the bottom-left, and LiteShell cannot move an elevated app's window (UIPI).
#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SetTaskmanWindow(hwnd: HWND) -> windows::core::BOOL;
    fn GetTaskmanWindow() -> HWND;
}

static TASKMAN_BAR: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The bar is the taskbar: Windows then hides minimized windows itself (off-screen, like with
/// Explorer), elevated ones included. Only while no live taskman window exists (Explorer's).
pub fn set_taskman_bar(bar: HWND) {
    TASKMAN_BAR.store(bar.0 as isize, Ordering::SeqCst);
    claim_taskman();
}

fn claim_taskman() {
    let bar = HWND(TASKMAN_BAR.load(Ordering::SeqCst) as *mut core::ffi::c_void);
    if bar.0.is_null() {
        return;
    }
    unsafe {
        let current = GetTaskmanWindow();
        if current == bar || (!current.0.is_null() && IsWindow(Some(current)).as_bool()) {
            return;
        }
        let ok = SetTaskmanWindow(bar).as_bool();
        logutil::info(&format!("desktop F4: SetTaskmanWindow(bar {:?}) ok={ok} (was {:?})", bar.0, current.0));
    }
}

// user32 SetShellWindow — not wrapped in windows 0.61; required so clicks hit our desktop.
// SetWinEventHook lives behind the `Win32_UI_Accessibility` feature — declared here instead.
#[link(name = "user32")]
unsafe extern "system" {
    fn SetShellWindow(hwnd: HWND) -> windows::core::BOOL;
    fn SetWinEventHook(
        event_min: u32,
        event_max: u32,
        module: *mut core::ffi::c_void,
        callback: Option<WinEventProc>,
        process: u32,
        thread: u32,
        flags: u32,
    ) -> isize;
    fn UnhookWinEvent(hook: isize) -> windows::core::BOOL;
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
const CMD_PERSONALIZE: u32 = 12;
const CMD_SYSTEM: u32 = 13;
const CMD_SORT_NAME: u32 = 14;
/// View → Small / Medium / Large, in `ICON_SIZES` order.
const CMD_VIEW_FIRST: u32 = 15;
const CMD_VIEW_LAST: u32 = CMD_VIEW_FIRST + ICON_SIZES.len() as u32 - 1;
/// Disabled «Власний (N px)» row, shown while the size is not one of the presets (H4).
const CMD_VIEW_CUSTOM: u32 = CMD_VIEW_LAST + 1;
/// «Закріпити на панелі» / «Відкріпити з панелі» on a single `.lnk` / `.exe` icon (I3).
const CMD_PIN: u32 = CMD_VIEW_CUSTOM + 1;
/// Sort by size / type / date (name keeps `CMD_SORT_NAME`); ids stay below `SHELL_CMD_FIRST` (J2).
const CMD_SORT_SIZE: u32 = CMD_PIN + 1;
const CMD_SORT_TYPE: u32 = CMD_PIN + 2;
const CMD_SORT_DATE: u32 = CMD_PIN + 3;
/// View → Show desktop icons (J2).
const CMD_SHOW_ICONS: u32 = CMD_PIN + 4;
/// LiteShell's «Відкрити за допомогою…» (`open_with.rs`) — the system one is dead.
const CMD_OPEN_WITH: u32 = CMD_PIN + 5;
/// View → Hidden items.
const CMD_SHOW_HIDDEN: u32 = CMD_PIN + 6;
/// View → Widgets.
const CMD_SHOW_WIDGETS: u32 = CMD_PIN + 7;
/// A folder's «Відкрити в новому вікні» — another Files window.
const CMD_NEW_WINDOW: u32 = CMD_PIN + 8;

/// The shell's «Відкрити» / «Відкрити в новому вікні» of a folder start Explorer windows:
/// LiteShell takes them (`(shell id, ours)`), so folders open in Files.
fn reroute_folder_open(labels: &[crate::shell_ops::MenuLabel]) -> Vec<(u32, u32)> {
    labels
        .iter()
        .filter(|label| label.id != u32::MAX && label.id >= crate::shell_ops::SHELL_CMD_FIRST)
        .filter_map(|label| match label.text.as_str() {
            "відкрити" | "open" | "відкрити у файлах" | "open in files" => Some((label.id, CMD_OPEN)),
            "відкрити в новому вікні" | "open in new window" => Some((label.id, CMD_NEW_WINDOW)),
            _ => None,
        })
        .collect()
}

/// One-shot desktop pack order (J2). Namespace icons always stay first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
    Type,
    Date,
}

/// Synthetic desktop entries (not filesystem paths under Desktop KF).
const SHELL_THIS_PC: &str = "shell:MyComputerFolder";
const SHELL_RECYCLE_BIN: &str = "shell:RecycleBinFolder";
const SHELL_USER_FILES: &str = "shell:UsersFilesFolder";
const SHELL_NETWORK: &str = "shell:NetworkPlacesFolder";

static DESKTOP_HWND: AtomicIsize = AtomicIsize::new(0);
static LAST_SYNC_LOG: AtomicU32 = AtomicU32::new(u32::MAX);
/// After thin `explorer.exe` folder launch, re-assert shell slot for a few sync ticks (C4.2).
static RECLAIM_SHELL_TICKS: AtomicU32 = AtomicU32::new(0);
/// Bumped when the wallpaper pixels, its position, the background colour or the monitor
/// layout change → cached wallpaper layer is stale.
static WALLPAPER_GEN: AtomicU32 = AtomicU32::new(0);
/// `HWINEVENTHOOK` for minimize events (F4.1); 0 = not installed.
static MINIMIZE_HOOK: AtomicIsize = AtomicIsize::new(0);
/// Minimize events whose window was not iconic yet (or no surface yet): `(hwnd, ticks
/// left)`, drained by `PARK_RETRY_TIMER`, `sync` and `tick`.
static PENDING_PARK: Mutex<Vec<(isize, u8)>> = Mutex::new(Vec::new());
/// F3.1: LiteShell set `ARW_HIDE` this session (only then may it reassert / clear it).
static ARW_HIDE_APPLIED: AtomicBool = AtomicBool::new(false);
/// Bumped when the label font may have changed → the paint thread rebuilds its `HFONT`.
static METRICS_GEN: AtomicU32 = AtomicU32::new(0);
/// Ctrl+wheel remainder (precision touchpads send fractions of `WHEEL_DELTA`).
static WHEEL_ACCUM: AtomicI32 = AtomicI32::new(0);
/// Icon size asked for but not applied yet (0 = none) — see `request_icon_size`.
static PENDING_ICON_PX: AtomicI32 = AtomicI32::new(0);
static ICON_RESIZE_ARMED: AtomicBool = AtomicBool::new(false);
/// `SHChangeNotifyRegister` ids (empty = not registered) and the PIDLs they watch (kept
/// alive until deregistration, freed with `CoTaskMemFree`).
static SHELL_NOTIFY_IDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static SHELL_NOTIFY_PIDLS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// `LIVE_REFRESH_TIMER` is running (throttle: a stream of events refreshes every
/// `LIVE_REFRESH_MS`, not once at its very end).
static LIVE_REFRESH_ARMED: AtomicBool = AtomicBool::new(false);
/// `tick` fallback: Desktop folder listing fingerprint (0 = not taken yet), Recycle Bin
/// item count (-1 = unknown) and the tick counter pacing the bin query.
static LIVE_FS_FP: AtomicU32 = AtomicU32::new(0);
static LIVE_RECYCLE_ITEMS: AtomicI64 = AtomicI64::new(-1);
static LIVE_TICKS: AtomicU32 = AtomicU32::new(0);
/// How a desktop click closes the bar flyouts (an `EventLoopProxy` send set by the UI).
static FLYOUT_DISMISSER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// The UI registers how a ЛКМ on the desktop dismisses its flyouts / context menus.
pub fn set_flyout_dismisser(dismiss: impl Fn() + Send + Sync + 'static) {
    let _ = FLYOUT_DISMISSER.set(Box::new(dismiss));
}

fn dismiss_flyouts() {
    if let Some(dismiss) = FLYOUT_DISMISSER.get() {
        dismiss();
    }
}

/// Desktop view options the Personalize popout edits (H4); all kept in `desktop-layout.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewSettings {
    /// 16…256 px.
    pub icon_px: i32,
    /// Space left around an icon, px; 0 = the system `ICONMETRICS` spacing.
    pub icon_gap: i32,
    pub this_pc: bool,
    pub recycle_bin: bool,
    pub user_files: bool,
    pub network: bool,
    /// Selection in the Windows accent colour instead of the chrome blue.
    pub system_accent: bool,
}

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

/// Icon size, cell and label metrics of the current view (H1).
#[derive(Clone, Copy)]
struct Metrics {
    icon: i32,
    cell_w: i32,
    cell_h: i32,
    /// Height of one label line in the title font.
    line_h: i32,
    /// 2 when `ICONMETRICS.iTitleWrap` is set, else 1.
    label_lines: i32,
    font: LOGFONTW,
}

/// Icon grid: the layout area plus the cell size of the current view.
#[derive(Clone, Copy)]
struct Grid {
    work: RECT,
    cell_w: i32,
    cell_h: i32,
}

impl Grid {
    fn area(&self) -> desktop_layout::Area {
        desktop_layout::Area {
            left: self.work.left,
            top: self.work.top,
            right: self.work.right,
            bottom: self.work.bottom,
            cell_w: self.cell_w,
            cell_h: self.cell_h,
        }
    }
}

/// A desk's icon layout as the user arranged it, in the area (screen size, bar, icon cell)
/// it was arranged in. Live `positions` are derived from it for the current area, so a
/// resolution change and back (a game, a projector) restores it exactly.
#[derive(Clone, Default)]
struct DeskLayout {
    /// `None` = not known yet (a file from before this field): adopt the first real area.
    area: Option<desktop_layout::Area>,
    positions: HashMap<String, (i32, i32)>,
}

struct DesktopState {
    items: Vec<DesktopItem>,
    wallpaper: Option<PathBuf>,
    /// Cached wallpaper as 32bpp BGRA for BitBlt (w, h, pixels).
    wallpaper_bgra: Option<(i32, i32, Vec<u8>)>,
    /// Fill / Fit / Stretch / Tile / Center / Span, from `HKCU\Control Panel\Desktop` (H2).
    wallpaper_fit: WallpaperFit,
    /// `COLOR_BACKGROUND`: the whole desktop without a wallpaper, the bars around one (H2).
    background: COLORREF,
    /// Per-path icon BGRA cache at `metrics.icon` px — cleared when the size changes.
    icon_bgra: HashMap<PathBuf, Vec<u8>>,
    metrics: Metrics,
    /// Icon top-left in desktop client coords (keyed by full path), for the current area.
    positions: HashMap<String, (i32, i32)>,
    /// What `derive_positions` put in `positions`: an icon whose live place still equals
    /// this was not moved, so its arranged place in `layouts` stands.
    derived: HashMap<String, (i32, i32)>,
    /// Virtual desk `positions` belongs to.
    desk: usize,
    /// Arranged layout per desk (`layouts[desk]` is the source of `positions`).
    layouts: Vec<DeskLayout>,
    /// `work_client` holds the real work area (not the startup placeholder): until then
    /// nothing is derived or saved into `layouts`.
    work_known: bool,
    /// Per-desk membership of Desktop-folder items (`member_key`s). One FOLDERID_Desktop
    /// folder for all desks; an item shows only on the desks listing it. Namespace icons
    /// (This PC, Recycle Bin, …) are not members — they show on every desk.
    members: Vec<HashSet<String>>,
    /// Layout area in client coords (excludes taskbar / work-area chrome).
    work_client: RECT,
    selected: HashSet<PathBuf>,
    /// Icon clicked last — the one F2 renames in a multi-selection.
    focused: Option<PathBuf>,
    /// Fixed end of a Shift+click / Shift+arrow range (the other end is `focused`).
    anchor: Option<PathBuf>,
    /// The keyboard moved the focus: draw its focus frame until the next click.
    keyboard_cues: bool,
    /// Letters typed for type-ahead and when the last one came.
    type_ahead: Option<(String, Instant)>,
    /// Icons put on the clipboard by Ctrl+X — drawn ghosted until the clipboard changes.
    cut: HashSet<PathBuf>,
    /// `GetClipboardSequenceNumber` right after the Cut; any other value ends the ghosting.
    cut_seq: u32,
    /// Icon under the cursor (rounded hover outline); cleared on mouse leave / rubber band.
    hovered: Option<PathBuf>,
    /// `TrackMouseEvent(TME_LEAVE)` armed so we get `WM_MOUSELEAVE`.
    tracking_leave: bool,
    drag: Option<DragState>,
    /// The icon drag after it left for another program (`desktop_dragdrop::drag_out`): its
    /// icons back on their origins, kept for a drop back onto the wallpaper (`self_drop`).
    ole_drag: Option<DragState>,
    band: Option<RubberBand>,
    last_setting_refresh: Option<Instant>,
    /// Extra inset beyond SPI work area: bar HWND expands inward by this many px (wave).
    bar_edge: BarEdge,
    bar_overflow_px: i32,
    /// When true, icons stay packed to the grid (Explorer-style Auto arrange).
    auto_arrange: bool,
    /// When true, free-placed icons snap to the grid after drag (checkbox, not one-shot).
    align_to_grid: bool,
    /// Background-menu click / drop point (client coords) for the next items that appear
    /// without a saved position (F4.2).
    pending_place: Option<((i32, i32), Instant)>,
    /// `ViewSettings::icon_gap`.
    icon_gap: i32,
    /// Which namespace icons `list_items` adds (H4).
    show_this_pc: bool,
    show_recycle_bin: bool,
    show_user_files: bool,
    show_network: bool,
    system_accent: bool,
    /// When false, icons are not painted or hit-tested (J2); wallpaper still shows.
    show_desktop_icons: bool,
    /// View → «Приховані елементи»: Hidden items (and dot-files) show; Hidden + System
    /// (`desktop.ini`, protected OS files) never do — Explorer's default for that switch.
    show_hidden_files: bool,
    /// View → «Віджети»: clock, date, CPU / RAM / network on the desktop.
    show_widgets: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct LayoutFile {
    /// Positions of desk 0 (legacy single-desk key).
    positions: HashMap<String, [i32; 2]>,
    /// Positions of desks 1…3 (index 0 = desk 1); missing = empty layouts.
    other_desks: Vec<HashMap<String, [i32; 2]>>,
    /// Per desk (index = desk): the area the positions above were arranged in,
    /// `[left, top, right, bottom, cell_w, cell_h]`; missing = the first area seen.
    layout_areas: Vec<Option<[i32; 6]>>,
    /// Desktop items per desk (`member_key`s, index = desk). Missing (pre-membership file)
    /// = empty: every existing item is then unclaimed and joins the current desk.
    desk_members: Vec<Vec<String>>,
    auto_arrange: bool,
    align_to_grid: bool,
    /// Icon px, 16…256 (32 / 48 / 96 are Explorer's Bags `IconSize`); missing / 0 = Medium.
    icon_size: i32,
    /// Px around an icon; missing / 0 = system spacing.
    icon_gap: i32,
    show_this_pc: bool,
    show_recycle_bin: bool,
    show_user_files: bool,
    show_network: bool,
    system_accent: bool,
    /// Missing key = show icons (Explorer default).
    show_desktop_icons: bool,
    /// Missing key = hidden items stay hidden (Explorer default).
    show_hidden_files: bool,
    /// View → «Віджети»: clock, date, CPU / RAM / network on the desktop.
    show_widgets: bool,
}

impl Default for LayoutFile {
    fn default() -> Self {
        Self {
            positions: HashMap::new(),
            other_desks: Vec::new(),
            layout_areas: Vec::new(),
            desk_members: Vec::new(),
            auto_arrange: false,
            align_to_grid: false,
            icon_size: 0,
            icon_gap: 0,
            // Explorer parity until the user says otherwise.
            show_this_pc: true,
            show_recycle_bin: true,
            show_user_files: false,
            show_network: false,
            system_accent: false,
            show_desktop_icons: true,
            show_hidden_files: false,
            show_widgets: false,
        }
    }
}

impl DesktopState {
    fn grid(&self) -> Grid {
        Grid {
            work: self.work_client,
            cell_w: self.metrics.cell_w,
            cell_h: self.metrics.cell_h,
        }
    }
}

fn state() -> &'static Mutex<DesktopState> {
    static STATE: OnceLock<Mutex<DesktopState>> = OnceLock::new();
    STATE.get_or_init(|| {
        let file = load_layout_file();
        let icon_gap = normalize_icon_gap(file.icon_gap);
        let desk = crate::desks::current();
        let layouts: Vec<DeskLayout> = (0..crate::desks::DESK_COUNT)
            .map(|i| {
                let src = if i == 0 {
                    Some(&file.positions)
                } else {
                    file.other_desks.get(i - 1)
                };
                let area = file.layout_areas.get(i).copied().flatten().and_then(|a| {
                    let area = desktop_layout::Area {
                        left: a[0],
                        top: a[1],
                        right: a[2],
                        bottom: a[3],
                        cell_w: a[4],
                        cell_h: a[5],
                    };
                    (area.right > area.left && area.bottom > area.top && area.cell_w > 0 && area.cell_h > 0)
                        .then_some(area)
                });
                DeskLayout {
                    area,
                    positions: src
                        .map(|m| m.iter().map(|(k, v)| (k.clone(), (v[0], v[1]))).collect())
                        .unwrap_or_default(),
                }
            })
            .collect();
        let members: Vec<HashSet<String>> = (0..crate::desks::DESK_COUNT)
            .map(|i| {
                file.desk_members
                    .get(i)
                    .map(|keys| keys.iter().cloned().collect())
                    .unwrap_or_default()
            })
            .collect();
        Mutex::new(DesktopState {
            items: Vec::new(),
            wallpaper: None,
            wallpaper_bgra: None,
            wallpaper_fit: personalization::current_fit(),
            background: personalization::background_color(),
            icon_bgra: HashMap::new(),
            metrics: load_metrics(normalize_icon_px(file.icon_size), icon_gap),
            // Filled by `derive_positions` once the real work area is known.
            positions: HashMap::new(),
            derived: HashMap::new(),
            desk,
            layouts,
            work_known: false,
            members,
            work_client: RECT {
                left: PAD_PX,
                top: PAD_PX,
                right: 1920,
                bottom: 1080,
            },
            selected: HashSet::new(),
            focused: None,
            anchor: None,
            keyboard_cues: false,
            type_ahead: None,
            cut: HashSet::new(),
            cut_seq: 0,
            hovered: None,
            tracking_leave: false,
            drag: None,
            ole_drag: None,
            band: None,
            last_setting_refresh: None,
            bar_edge: BarEdge::Bottom,
            bar_overflow_px: 0,
            auto_arrange: file.auto_arrange,
            align_to_grid: file.align_to_grid,
            pending_place: None,
            icon_gap,
            show_this_pc: file.show_this_pc,
            show_recycle_bin: file.show_recycle_bin,
            show_user_files: file.show_user_files,
            show_network: file.show_network,
            system_accent: file.system_accent,
            show_desktop_icons: file.show_desktop_icons,
            show_hidden_files: {
                SHOW_HIDDEN.store(file.show_hidden_files, Ordering::Relaxed);
                file.show_hidden_files
            },
            show_widgets: file.show_widgets,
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

/// `C:\Users\Public\Desktop` — shortcuts installers put there «for all users». Explorer
/// shows them on everyone's desktop, merged with the user's own Desktop folder. Writes there
/// (delete, rename) need admin; the shell's file operation asks for it.
fn public_desktop_folder() -> Option<PathBuf> {
    crate::known_folders::known_folder(&windows::Win32::UI::Shell::FOLDERID_PublicDesktop)
}

/// Mirror of `DesktopState::show_hidden_files` for the folder scan, which runs without the
/// state lock.
static SHOW_HIDDEN: AtomicBool = AtomicBool::new(false);

/// What the current desk shows: namespace icons (every desk) + the Desktop-folder items
/// that are members of this desk (P4). Unclaimed folder items join the current desk.
pub fn list_items() -> Vec<DesktopItem> {
    let mut out = namespace_items();
    if let Some(files) = scan_desktop_files() {
        out.extend(filter_for_current_desk(files));
    }
    out
}

/// Namespace icons first (Explorer parity) — not under the Desktop KF path. Which ones
/// show is the user's choice (H4).
fn namespace_items() -> Vec<DesktopItem> {
    let mut out = Vec::new();
    let (this_pc, recycle_bin, user_files, network) = state()
        .lock()
        .map(|g| (g.show_this_pc, g.show_recycle_bin, g.show_user_files, g.show_network))
        .unwrap_or((true, true, false, false));
    let mut namespace = |show: bool, path: &str, name: String| {
        if show {
            out.push(DesktopItem {
                path: PathBuf::from(path),
                name,
                is_dir: true,
            });
        }
    };
    namespace(this_pc, SHELL_THIS_PC, loc::t("Цей ПК", "This PC").to_string());
    namespace(recycle_bin, SHELL_RECYCLE_BIN, loc::t("Кошик", "Recycle Bin").to_string());
    namespace(
        user_files,
        SHELL_USER_FILES,
        std::env::var("USERNAME")
            .unwrap_or_else(|_| loc::t("Файли користувача", "User's Files").to_string()),
    );
    namespace(network, SHELL_NETWORK, loc::t("Мережа", "Network").to_string());
    out
}

/// Every visible item of the Desktop folder and the Public Desktop, folders first; `None` =
/// the user's Desktop folder unreadable (membership is then left alone — nothing is pruned
/// on a transient failure). A Public item with the name of one of the user's is left out.
fn scan_desktop_files() -> Option<Vec<DesktopItem>> {
    let root = desktop_folder()?;
    let show_hidden = SHOW_HIDDEN.load(Ordering::Relaxed);
    let mut files = Vec::new();
    scan_folder_into(&root, show_hidden, &mut files).ok()?;
    if let Some(public) = public_desktop_folder() {
        let mut shared = Vec::new();
        let _ = scan_folder_into(&public, show_hidden, &mut shared);
        let own: HashSet<String> = files.iter().map(|f| f.name.to_lowercase()).collect();
        files.extend(
            shared
                .into_iter()
                .filter(|item| !own.contains(&item.name.to_lowercase())),
        );
    }
    files.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Some(files)
}

/// Membership key of a Desktop-folder path (NTFS names are case-insensitive).
fn member_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Bring `members` in line with the folder listing `live`: forget keys that no longer
/// exist, give every unclaimed key to `desk` (new file / paste / drop / an app saving to
/// the Desktop; on the first run with membership: everything). `true` = changed.
fn sync_membership(members: &mut [HashSet<String>], live: &[String], desk: usize) -> bool {
    let live_set: HashSet<&str> = live.iter().map(String::as_str).collect();
    let mut changed = false;
    for set in members.iter_mut() {
        let before = set.len();
        set.retain(|key| live_set.contains(key.as_str()));
        changed |= set.len() != before;
    }
    if desk < members.len() {
        for key in live {
            if !members.iter().any(|set| set.contains(key)) {
                members[desk].insert(key.clone());
                changed = true;
            }
        }
    }
    changed
}

/// Keep the folder items that belong to the desktop surface's current desk.
fn filter_for_current_desk(files: Vec<DesktopItem>) -> Vec<DesktopItem> {
    let keys: Vec<String> = files.iter().map(|item| member_key(&item.path)).collect();
    let Ok(mut guard) = state().lock() else {
        return files;
    };
    let desk = guard.desk.min(guard.members.len().saturating_sub(1));
    if sync_membership(&mut guard.members, &keys, desk) {
        persist_layout(&mut guard);
    }
    let Some(current) = guard.members.get(desk) else {
        return files;
    };
    files
        .into_iter()
        .zip(keys)
        .filter(|(_, key)| current.contains(key))
        .map(|(item, _)| item)
        .collect()
}

/// Drop `path` from every desk's membership (deleted / recycled by LiteShell).
fn forget_membership(guard: &mut DesktopState, path: &Path) {
    let key = member_key(path);
    for set in guard.members.iter_mut() {
        set.remove(&key);
    }
}

fn scan_folder_into(
    folder: &Path,
    show_hidden: bool,
    files: &mut Vec<DesktopItem>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)?.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let attrs = {
            use std::os::windows::fs::MetadataExt;
            entry.metadata().map(|m| m.file_attributes()).unwrap_or(0)
        };
        if desktop_entry_hidden(&name, attrs, show_hidden) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        files.push(DesktopItem { path, name, is_dir });
    }
    Ok(())
}

/// Explorer parity: no dot-files, no `desktop.ini`, nothing Hidden / System
/// (`desktop.ini` is Hidden|System, but a copied one may have lost the bits). With
/// `show_hidden`, Hidden items and dot-files show; Hidden + System still never do.
fn desktop_entry_hidden(name: &str, attrs: u32, show_hidden: bool) -> bool {
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    if name.eq_ignore_ascii_case("desktop.ini") {
        return true;
    }
    if show_hidden {
        return attrs & FILE_ATTRIBUTE_SYSTEM != 0 && attrs & FILE_ATTRIBUTE_HIDDEN != 0;
    }
    name.starts_with('.') || attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
}

fn is_shell_namespace_item(item: &DesktopItem) -> bool {
    is_shell_namespace_path(&item.path)
}

fn is_shell_namespace_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    [SHELL_THIS_PC, SHELL_RECYCLE_BIN, SHELL_USER_FILES, SHELL_NETWORK]
        .iter()
        .any(|ns| s.eq_ignore_ascii_case(ns))
}

/// What the bar can pin (I3): an `.exe`, or a `.lnk` that does not point at a folder.
/// Never This PC / Recycle Bin / other namespace icons.
fn pinnable_path(path: &Path) -> bool {
    if is_shell_namespace_path(path) || path.is_dir() {
        return false;
    }
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    if ext.eq_ignore_ascii_case("exe") {
        return true;
    }
    ext.eq_ignore_ascii_case("lnk")
        && !icons::resolve_lnk_target(path).is_some_and(|target| target.is_dir())
}

/// The cursor is over a LiteShell bar window (primary or a secondary monitor's).
fn cursor_over_liteshell_bar() -> bool {
    let mut cursor = POINT::default();
    unsafe {
        if GetCursorPos(&mut cursor).is_err() {
            return false;
        }
        let target = WindowFromPoint(cursor);
        !target.0.is_null()
            && window_pid(target) == GetCurrentProcessId()
            && is_liteshell_bar_title(&window_title(target))
    }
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
    poll_panic_flag();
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
        retry_pending_parks();
        refresh_content(false);
    } else {
        destroy_surface();
        clear_pending_parks();
        static IDLE: AtomicU32 = AtomicU32::new(0);
        if IDLE.fetch_add(1, Ordering::Relaxed) == 0 {
            logutil::info("desktop B3: idle (Progman present — Explorer still owns desktop)");
        }
    }
}

/// `%LOCALAPPDATA%\LiteShell\panic.flag` → same path as Settings panic. Written by the
/// tray agent's «Повернути Explorer» (and the C1.1 test hook).
pub fn poll_panic_flag() {
    let panic_flag = crate::logutil::app_dir().join(crate::shell_swap::RESTORE_FLAG_FILE);
    if panic_flag.is_file() {
        let _ = std::fs::remove_file(&panic_flag);
        logutil::info("desktop: panic.flag — restore_explorer_shell (C1.1)");
        crate::shell_swap::restore_explorer_shell();
        if let Some(code) = crate::shell_swap::take_pending_exit_code() {
            std::process::exit(code);
        }
    }
}

/// panic.flag is acted on when it is written, not at the next housekeeping minute: a thread
/// sleeps on the app folder's file-name changes and wakes the UI (`bar_events::PANIC`).
pub fn watch_panic_flag() {
    use windows::Win32::Storage::FileSystem::{FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME};
    use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    let dir = crate::logutil::app_dir();
    let _ = std::thread::Builder::new().name("liteshell-panic-watch".into()).spawn(move || unsafe {
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let Ok(change) = FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), false, FILE_NOTIFY_CHANGE_FILE_NAME) else {
            logutil::info("desktop: panic.flag watch unavailable — housekeeping checks it");
            return;
        };
        loop {
            if WaitForSingleObject(change, INFINITE).0 != 0 {
                return;
            }
            let flag = dir.join(crate::shell_swap::RESTORE_FLAG_FILE);
            if flag.is_file() {
                crate::bar_events::mark(crate::bar_events::PANIC);
            }
            if FindNextChangeNotification(change).is_err() {
                return;
            }
        }
    });
}

/// Light steady-state tick from the UI loop (seconds apart). `sync` runs only on
/// bar-geometry changes since the quiet reconcile, so what must keep working while
/// nothing moves lives here: panic.flag poll, F3 `ARW_HIDE` reassert, F4 minimize hook
/// presence + pending parks. No SetShellWindow / work area / repaint here.
pub fn tick() {
    poll_panic_flag();
    if hwnd().is_none() {
        return;
    }
    reassert_minimized_hidden();
    if MINIMIZE_HOOK.load(Ordering::SeqCst) == 0 {
        logutil::info("desktop F4: minimize hook missing — reinstalling");
        install_minimize_hook();
    }
    retry_pending_parks();
    live_fallback_check();
}

/// P5: Desktop folder + Recycle Bin change notifications → coalesced `refresh_content`.
/// Registered with the surface; the callback is `WM_APP_SHELL_NOTIFY` on its thread.
fn register_shell_notify(hwnd: HWND) {
    use windows::Win32::UI::Shell::{
        FOLDERID_RecycleBinFolder, SHChangeNotifyEntry, SHChangeNotifyRegister,
        SHGetKnownFolderIDList, SHCNE_ATTRIBUTES, SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR,
        SHCNE_RENAMEFOLDER, SHCNE_RENAMEITEM, SHCNE_RMDIR, SHCNE_UPDATEDIR, SHCNE_UPDATEIMAGE,
        SHCNE_UPDATEITEM, SHCNRF_InterruptLevel, SHCNRF_NewDelivery, SHCNRF_ShellLevel,
    };
    let Ok(mut ids) = SHELL_NOTIFY_IDS.lock() else {
        return;
    };
    if !ids.is_empty() {
        return;
    }
    let events = (SHCNE_CREATE
        | SHCNE_DELETE
        | SHCNE_MKDIR
        | SHCNE_RMDIR
        | SHCNE_RENAMEITEM
        | SHCNE_RENAMEFOLDER
        | SHCNE_UPDATEDIR
        | SHCNE_UPDATEITEM
        | SHCNE_UPDATEIMAGE
        | SHCNE_ATTRIBUTES)
        .0 as i32;
    // Desktop is a file-system folder (interrupt level catches other apps' writes); the
    // Recycle Bin is virtual — shell level only.
    let watches = [
        (&FOLDERID_Desktop, SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery),
        (
            &windows::Win32::UI::Shell::FOLDERID_PublicDesktop,
            SHCNRF_ShellLevel | SHCNRF_InterruptLevel | SHCNRF_NewDelivery,
        ),
        (&FOLDERID_RecycleBinFolder, SHCNRF_ShellLevel | SHCNRF_NewDelivery),
    ];
    let mut pidls = SHELL_NOTIFY_PIDLS.lock().ok();
    for (folder, sources) in watches {
        let Ok(pidl) = (unsafe { SHGetKnownFolderIDList(folder, 0, None) }) else {
            continue;
        };
        if pidl.is_null() {
            continue;
        }
        let entry = SHChangeNotifyEntry {
            pidl,
            fRecursive: false.into(),
        };
        let id = unsafe {
            SHChangeNotifyRegister(hwnd, sources, events, WM_APP_SHELL_NOTIFY, 1, &entry)
        };
        if id == 0 {
            unsafe { CoTaskMemFree(Some(pidl as *const core::ffi::c_void)) };
            continue;
        }
        ids.push(id);
        if let Some(pidls) = pidls.as_mut() {
            pidls.push(pidl as isize);
        }
    }
    logutil::info(&format!("desktop P5: shell change notify registered={}", ids.len()));
}

fn deregister_shell_notify() {
    use windows::Win32::UI::Shell::SHChangeNotifyDeregister;
    if let Ok(mut ids) = SHELL_NOTIFY_IDS.lock() {
        for id in ids.drain(..) {
            unsafe {
                let _ = SHChangeNotifyDeregister(id);
            }
        }
    }
    if let Ok(mut pidls) = SHELL_NOTIFY_PIDLS.lock() {
        for pidl in pidls.drain(..) {
            unsafe { CoTaskMemFree(Some(pidl as *const core::ffi::c_void)) };
        }
    }
    LIVE_REFRESH_ARMED.store(false, Ordering::SeqCst);
}

/// `SHCNRF_NewDelivery`: the notification memory is freed by Lock + Unlock. Which event
/// it was does not matter — any of them re-lists the desktop and the bin icon.
fn on_shell_notify(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{SHChangeNotification_Lock, SHChangeNotification_Unlock};
    let mut pidls: *mut *mut ITEMIDLIST = std::ptr::null_mut();
    let mut event = 0i32;
    unsafe {
        let lock = SHChangeNotification_Lock(
            HANDLE(wparam.0 as *mut core::ffi::c_void),
            lparam.0 as u32,
            Some(&mut pidls),
            Some(&mut event),
        );
        if !lock.is_invalid() {
            let _ = SHChangeNotification_Unlock(lock);
        }
    }
    // The bar's bin chip counts again on this, not on a timer.
    crate::sysstat::poke_recycle();
    arm_live_refresh(hwnd);
}

/// Start the coalescing timer unless it already runs.
fn arm_live_refresh(hwnd: HWND) {
    if LIVE_REFRESH_ARMED.swap(true, Ordering::SeqCst) {
        return;
    }
    if unsafe { SetTimer(Some(hwnd), LIVE_REFRESH_TIMER, LIVE_REFRESH_MS, None) } == 0 {
        LIVE_REFRESH_ARMED.store(false, Ordering::SeqCst);
        live_refresh_now();
    }
}

fn on_live_refresh_timer(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), LIVE_REFRESH_TIMER);
    }
    LIVE_REFRESH_ARMED.store(false, Ordering::SeqCst);
    live_refresh_now();
}

/// Re-list (membership included) and repaint; the Recycle Bin icon is re-extracted so
/// empty / full follows copy, restore and Empty Recycle Bin without a manual Refresh.
fn live_refresh_now() {
    if let Ok(mut guard) = state().lock() {
        guard.icon_bgra.remove(Path::new(SHELL_RECYCLE_BIN));
    }
    refresh_content(true);
    if let Some(fp) = fs_fingerprint() {
        LIVE_FS_FP.store(fp, Ordering::Relaxed);
    }
}

/// Fingerprint of the raw Desktop folder listing (all desks); never 0.
fn fs_fingerprint() -> Option<u32> {
    scan_desktop_files().map(|files| items_fingerprint(&files, None).max(1))
}

fn recycle_bin_items() -> Option<i64> {
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }
        .ok()
        .map(|_| info.i64NumItems)
}

/// P5 safety net for a missed notification: the folder listing every tick, the bin item
/// count every `RECYCLE_POLL_TICKS`. A change posts `WM_APP_LIVE_REFRESH` to the surface.
fn live_fallback_check() {
    let Some(h) = hwnd() else {
        return;
    };
    let mut stale = false;
    if let Some(fp) = fs_fingerprint() {
        let prev = LIVE_FS_FP.swap(fp, Ordering::Relaxed);
        stale |= prev != 0 && prev != fp;
    }
    if LIVE_TICKS.fetch_add(1, Ordering::Relaxed) % RECYCLE_POLL_TICKS == 0 {
        if let Some(n) = recycle_bin_items() {
            let prev = LIVE_RECYCLE_ITEMS.swap(n, Ordering::Relaxed);
            stale |= prev >= 0 && prev != n;
        }
    }
    if stale {
        logutil::info("desktop P5: tick fallback saw a desktop / bin change — refreshing");
        unsafe {
            let _ = PostMessageW(Some(h), WM_APP_LIVE_REFRESH, WPARAM(0), LPARAM(0));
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
    claim_taskman();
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
    claim_taskman();
}

pub fn show_desktop() {
    if let Some(h) = hwnd() {
        // Own desktop: minimize apps (no animation ghosts), focus wallpaper surface.
        // Never un-hide LiteShell popouts — that created empty "halo" frames over the desk.
        minimize_foreign_windows();
        sweep_minimized("show desktop");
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
            WS_EX_TOOLWINDOW,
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
                // C2.4: accept Explorer / app file drops onto the wallpaper surface — the
                // shell's own drop targets through OLE; `WM_DROPFILES` only if that fails.
                if !crate::desktop_dragdrop::register(hwnd) {
                    DragAcceptFiles(hwnd, true);
                }
                // WM_CLIPBOARDUPDATE ends the ghosting of cut icons.
                let _ = AddClipboardFormatListener(hwnd);
                pin_desktop_zorder(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = UpdateWindow(hwnd);
                update_work_client(hwnd);
                set_minimized_hidden(true);
                install_minimize_hook();
                register_shell_notify(hwnd);
                sweep_minimized("startup");
                // Minimizes queued before the surface existed (bar minimize during boot).
                if retry_pending_parks() {
                    let _ = SetTimer(Some(hwnd), PARK_RETRY_TIMER, PARK_RETRY_MS, None);
                }
                logutil::info(&format!(
                    "desktop B3: surface hwnd={:?} {}x{} @ {},{}",
                    hwnd.0, w, h, x, y
                ));
                // X1: a configured video wallpaper starts now that it has a surface.
                std::thread::spawn(crate::video_wallpaper::restart);
            }
            _ => logutil::info("desktop B3: CreateWindowExW failed"),
        }
    }
}

/// F3.1: without Explorer nobody sets `ARW_HIDE`, so minimized windows pile up as
/// caption stubs at the bottom-left. Set it while we own the desktop; clear it on the
/// Explorer handoff. GET → flip only that bit → SET, session-only (no ini update).
fn set_minimized_hidden(hide: bool) {
    // Only undo our own change — in overlay mode the flag belongs to Explorer.
    if !hide && !ARW_HIDE_APPLIED.swap(false, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let size = std::mem::size_of::<MINIMIZEDMETRICS>() as u32;
        let mut mm = MINIMIZEDMETRICS {
            cbSize: size,
            ..Default::default()
        };
        if let Err(err) = SystemParametersInfoW(
            SPI_GETMINIMIZEDMETRICS,
            size,
            Some(&mut mm as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        ) {
            logutil::info(&format!("desktop F3: SPI_GETMINIMIZEDMETRICS failed: {err}"));
            return;
        }
        let before = mm.iArrange.0;
        if hide {
            ARW_HIDE_APPLIED.store(true, Ordering::SeqCst);
            mm.iArrange.0 |= ARW_HIDE;
        } else {
            mm.iArrange.0 &= !ARW_HIDE;
        }
        if mm.iArrange.0 == before {
            logutil::info(&format!("desktop F3: ARW_HIDE already {hide} (iArrange={before:#x})"));
            return;
        }
        let result = SystemParametersInfoW(
            SPI_SETMINIMIZEDMETRICS,
            size,
            Some(&mut mm as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        logutil::info(&format!(
            "desktop F3: ARW_HIDE={hide} iArrange {before:#x} -> {:#x} ok={}",
            mm.iArrange.0,
            result.is_ok()
        ));
    }
}

/// F3.1 guard: a metrics reload (theme / DPI / another app's `SPI_SETMINIMIZEDMETRICS`,
/// thin `explorer.exe`) can drop the session-only `ARW_HIDE`. Quiet while still set.
fn reassert_minimized_hidden() {
    if !ARW_HIDE_APPLIED.load(Ordering::SeqCst) {
        return;
    }
    let size = std::mem::size_of::<MINIMIZEDMETRICS>() as u32;
    let mut mm = MINIMIZEDMETRICS {
        cbSize: size,
        ..Default::default()
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETMINIMIZEDMETRICS,
            size,
            Some(&mut mm as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() || mm.iArrange.0 & ARW_HIDE != 0 {
        return;
    }
    logutil::info(&format!(
        "desktop F3: ARW_HIDE was cleared (iArrange={:#x}) — reasserting",
        mm.iArrange.0
    ));
    set_minimized_hidden(true);
    sweep_minimized("ARW_HIDE reassert");
}

/// F4.1: Win11 keeps drawing iconic captions at the bottom-left even with `ARW_HIDE` when
/// no Explorer taskbar exists. Move an iconic window off-screen instead — it stays visible
/// to `IsWindowVisible`, so the taskbar button survives and `SW_RESTORE` brings it back to
/// its normal placement. No-op unless LiteShell owns the desktop. `true` = moved now.
pub fn park_minimized(target: HWND) -> bool {
    if target.0.is_null() || hwnd().is_none() {
        return false;
    }
    park_now(target)
}

/// Park now, else queue for `PARK_RETRY_TIMER` / the next `sync`: the window may not be
/// iconic yet (event outran the minimize, async `ShowWindow`) or the surface may not exist
/// yet (sole-shell boot). Used by the minimize hook and the bar's own minimize.
pub fn park_or_queue(target: HWND, why: &str) {
    if target.0.is_null() {
        return;
    }
    if park_minimized(target) {
        return;
    }
    let queued = queue_park(target);
    if hwnd().is_none() {
        logutil::info(&format!(
            "desktop F4: park queued hwnd={:?} ({why}) — no desktop surface yet, queued={queued}",
            target.0
        ));
    }
}

fn park_now(target: HWND) -> bool {
    // Hard guard (P1): the sweep enumerates every top-level window — never move ours.
    if taskbar::is_liteshell_window(target.0 as isize) {
        return false;
    }
    unsafe {
        if !IsWindow(Some(target)).as_bool()
            || !IsIconic(target).as_bool()
            || !IsWindowVisible(target).as_bool()
        {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(target, &mut rect).is_err() || rect.left <= PARK_XY + 2000 {
            return false; // already off-screen
        }
        // Async: never block the shell thread on a hung application.
        let moved = SetWindowPos(
            target,
            None,
            PARK_XY,
            PARK_XY,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
        logutil::info(&format!(
            "desktop F4: parked iconic hwnd={:?} from {},{} ok={}",
            target.0,
            rect.left,
            rect.top,
            moved.is_ok()
        ));
        moved.is_ok()
    }
}

/// Park every already-iconic top-level window (startup, show-desktop).
fn sweep_minimized(why: &str) {
    let mut parked = 0u32;
    unsafe {
        let _ = EnumWindows(
            Some(enum_park_minimized),
            LPARAM(&mut parked as *mut u32 as isize),
        );
    }
    logutil::info(&format!("desktop F4: minimized sweep ({why}) parked={parked}"));
}

unsafe extern "system" fn enum_park_minimized(
    hwnd: HWND,
    lparam: LPARAM,
) -> windows::core::BOOL {
    if park_minimized(hwnd) {
        unsafe { *(lparam.0 as *mut u32) += 1 };
    }
    windows::core::BOOL(1)
}

/// Catch title-bar / Win+Down / app-initiated minimizes. Out-of-context: the callback runs
/// on this (desktop) thread from its message loop.
fn install_minimize_hook() {
    if MINIMIZE_HOOK.load(Ordering::SeqCst) != 0 {
        return;
    }
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZESTART,
            std::ptr::null_mut(),
            Some(minimize_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    MINIMIZE_HOOK.store(hook, Ordering::SeqCst);
    logutil::info(&format!("desktop F4: minimize hook installed={}", hook != 0));
}

fn remove_minimize_hook() {
    let hook = MINIMIZE_HOOK.swap(0, Ordering::SeqCst);
    if hook != 0 {
        unsafe {
            let _ = UnhookWinEvent(hook);
        }
    }
    if let Ok(mut pending) = PENDING_PARK.lock() {
        pending.clear();
    }
}

unsafe extern "system" fn minimize_event(
    _hook: isize,
    _event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // OBJID_WINDOW only — not carets / child objects.
    if id_object != 0 || hwnd.0.is_null() {
        return;
    }
    // The event can outrun the minimize itself — `park_or_queue` retries on a timer.
    park_or_queue(hwnd, "minimize event");
}

/// Queue `target` (deduped, bounded) and arm `PARK_RETRY_TIMER` when the surface exists.
/// Returns the queue length.
fn queue_park(target: HWND) -> usize {
    let len = match PENDING_PARK.lock() {
        Ok(mut pending) => {
            let raw = target.0 as isize;
            pending.retain(|(h, _)| *h != raw);
            if pending.len() >= PARK_QUEUE_MAX {
                pending.remove(0);
            }
            pending.push((raw, PARK_RETRY_TICKS));
            pending.len()
        }
        Err(_) => 0,
    };
    if let Some(h) = hwnd() {
        if unsafe { SetTimer(Some(h), PARK_RETRY_TIMER, PARK_RETRY_MS, None) } == 0 {
            logutil::info("desktop F4: SetTimer(park retry) failed — UI tick drains the queue");
        }
    }
    len
}

fn clear_pending_parks() {
    if let Ok(mut pending) = PENDING_PARK.lock() {
        pending.clear();
    }
}

/// Drain `PENDING_PARK`; kept untouched while there is no surface. `true` = entries remain.
fn retry_pending_parks() -> bool {
    let Ok(mut pending) = PENDING_PARK.lock() else {
        return false;
    };
    if hwnd().is_none() {
        return !pending.is_empty();
    }
    pending.retain_mut(|(raw, ticks)| {
        let target = HWND(*raw as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(target)).as_bool() } {
            return false;
        }
        if unsafe { IsIconic(target).as_bool() } {
            // Already off-screen (ARW_HIDE did it) → `park_now` is a quiet no-op.
            park_now(target);
            return false;
        }
        *ticks = ticks.saturating_sub(1);
        *ticks > 0
    });
    !pending.is_empty()
}

fn on_park_retry_timer(hwnd: HWND) {
    if !retry_pending_parks() {
        unsafe {
            let _ = KillTimer(Some(hwnd), PARK_RETRY_TIMER);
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
        crate::video_wallpaper::stop();
        remove_minimize_hook();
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
    set_minimized_hidden(false);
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

/// Virtual desk changed: save this desk's icon layout, load the target's, repaint.
pub fn on_desk_switch(desk: usize) {
    {
        let Ok(mut guard) = state().lock() else {
            return;
        };
        if desk >= guard.layouts.len() || guard.desk == desk {
            return;
        }
        let grid = guard.grid();
        commit_layout(&mut guard, grid);
        guard.desk = desk;
        derive_positions(&mut guard);
        guard.selected.clear();
        guard.focused = None;
        guard.drag = None;
        guard.band = None;
        persist_layout(&mut guard);
    }
    refresh_content(true);
}

fn refresh_content(force_repaint: bool) {
    let wall = wallpaper_path();
    let fit = personalization::current_fit();
    let background = personalization::background_color();
    let items = list_items();
    let fingerprint = items_fingerprint(&items, wall.as_ref());
    let changed = LAST_SYNC_LOG.swap(fingerprint, Ordering::Relaxed) != fingerprint;
    let mut force_repaint = force_repaint;

    if let Ok(mut guard) = state().lock() {
        let wall_changed = guard.wallpaper != wall;
        if wall_changed {
            guard.wallpaper = wall.clone();
            guard.wallpaper_bgra = wall.as_ref().and_then(|p| load_wallpaper_bgra(p));
        }
        if wall_changed || guard.wallpaper_fit != fit || guard.background != background {
            guard.wallpaper_fit = fit;
            guard.background = background;
            WALLPAPER_GEN.fetch_add(1, Ordering::Relaxed);
            force_repaint = true;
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
        if ensure_default_positions(&mut guard, &items) && !guard.auto_arrange {
            // Keep the cell a new item was given (click point / first free) across restarts.
            persist_layout(&mut guard);
        }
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

/// Re-render the wallpaper layer (the video wallpaper went away / changed). Any thread.
pub fn repaint_wallpaper() {
    WALLPAPER_GEN.fetch_add(1, Ordering::Relaxed);
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// The Personalization window applied new settings (H2): reload the wallpaper even when its
/// path is unchanged, re-read position and colour, repaint. Safe from any thread.
pub fn wallpaper_changed() {
    let wall = wallpaper_path();
    // Decoded outside the lock — the desktop thread keeps painting meanwhile.
    let pixels = wall.as_ref().and_then(|p| load_wallpaper_bgra(p));
    let fit = personalization::current_fit();
    let background = personalization::background_color();
    if let Ok(mut guard) = state().lock() {
        guard.wallpaper = wall;
        guard.wallpaper_bgra = pixels;
        guard.wallpaper_fit = fit;
        guard.background = background;
    }
    WALLPAPER_GEN.fetch_add(1, Ordering::Relaxed);
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

fn prefetch_desktop_icons(items: Vec<DesktopItem>) {
    std::thread::spawn(move || {
        let Ok(px) = state().lock().map(|g| g.metrics.icon) else {
            return;
        };
        let mut warmed = 0u32;
        for item in items {
            let already = state()
                .lock()
                .ok()
                .is_some_and(|g| g.icon_bgra.contains_key(&item.path));
            if already {
                continue;
            }
            let Some(rgba) = icons::rgba_from_path(&item.path, px) else {
                continue;
            };
            let bgra = rgba_to_bgra_bottom_up(&rgba, px, px);
            if let Ok(mut guard) = state().lock() {
                if guard.metrics.icon != px {
                    // View size changed meanwhile — that change started its own prefetch.
                    return;
                }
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

/// Bottom-up BGRA with **premultiplied** alpha for `AlphaBlend` + `AC_SRC_ALPHA`.
fn rgba_to_bgra_bottom_up(rgba: &[u8], w: i32, h: i32) -> Vec<u8> {
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for row in (0..h).rev() {
        for col in 0..w {
            let i = ((row * w + col) * 4) as usize;
            if i + 3 >= rgba.len() {
                bgra.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                let a = u16::from(rgba[i + 3]);
                bgra.push(((u16::from(rgba[i + 2]) * a) / 255) as u8);
                bgra.push(((u16::from(rgba[i + 1]) * a) / 255) as u8);
                bgra.push(((u16::from(rgba[i]) * a) / 255) as u8);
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
    if let Ok(mut guard) = state().lock() {
        let (cell_w, cell_h) = (guard.metrics.cell_w, guard.metrics.cell_h);
        let overflow = guard.bar_overflow_px;
        if overflow > 0 {
            match guard.bar_edge {
                BarEdge::Bottom => {
                    client.bottom = (client.bottom - overflow).max(client.top + cell_h)
                }
                BarEdge::Top => client.top = (client.top + overflow).min(client.bottom - cell_h),
                BarEdge::Left => client.left = (client.left + overflow).min(client.right - cell_w),
                BarEdge::Right => {
                    client.right = (client.right - overflow).max(client.left + cell_w)
                }
            }
        }
        if client.right <= client.left + cell_w {
            client.right = client.left + cell_w * 4;
        }
        if client.bottom <= client.top + cell_h {
            client.bottom = client.top + cell_h * 4;
        }
        if !guard.work_known || guard.work_client != client {
            let old = guard.work_client;
            guard.work_client = client;
            guard.work_known = true;
            // Re-lay the arranged layout for the new area (resolution / DPI / bar change):
            // derived from `layouts`, so the way back restores it exactly.
            derive_positions(&mut guard);
            logutil::info(&format!(
                "desktop: work area {}x{} -> {}x{}, {} icon(s) re-laid",
                old.right - old.left,
                old.bottom - old.top,
                client.right - client.left,
                client.bottom - client.top,
                guard.positions.len()
            ));
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}

fn clamp_pos(pos: (i32, i32), grid: &Grid) -> (i32, i32) {
    let work = &grid.work;
    let max_x = (work.right - grid.cell_w).max(work.left);
    let max_y = (work.bottom - grid.cell_h).max(work.top);
    (pos.0.clamp(work.left, max_x), pos.1.clamp(work.top, max_y))
}

/// Grid size of the work area as `(cols, rows)`.
fn grid_dims(grid: &Grid) -> (i32, i32) {
    (
        ((grid.work.right - grid.work.left) / grid.cell_w).max(1),
        ((grid.work.bottom - grid.work.top) / grid.cell_h).max(1),
    )
}

/// Nearest grid cell `(col, row)` for an icon's top-left corner.
fn cell_of(pos: (i32, i32), grid: &Grid) -> (i32, i32) {
    let (cols, rows) = grid_dims(grid);
    let col = ((pos.0 - grid.work.left) as f32 / grid.cell_w as f32).round() as i32;
    let row = ((pos.1 - grid.work.top) as f32 / grid.cell_h as f32).round() as i32;
    (col.clamp(0, cols - 1), row.clamp(0, rows - 1))
}

/// Grid cell `(col, row)` that contains a client point (click / drop).
fn cell_at_point(pt: (i32, i32), grid: &Grid) -> (i32, i32) {
    let (cols, rows) = grid_dims(grid);
    (
        (pt.0 - grid.work.left).div_euclid(grid.cell_w).clamp(0, cols - 1),
        (pt.1 - grid.work.top).div_euclid(grid.cell_h).clamp(0, rows - 1),
    )
}

fn cell_pos(cell: (i32, i32), grid: &Grid) -> (i32, i32) {
    clamp_pos(
        (
            grid.work.left + cell.0 * grid.cell_w,
            grid.work.top + cell.1 * grid.cell_h,
        ),
        grid,
    )
}

/// First cell not in `occupied`, walking row-major from `prefer` and wrapping around.
/// A full grid returns `prefer` itself (stacking is unavoidable then).
fn free_cell_from(grid: &Grid, occupied: &HashSet<(i32, i32)>, prefer: (i32, i32)) -> (i32, i32) {
    let (cols, rows) = grid_dims(grid);
    let prefer = (prefer.0.clamp(0, cols - 1), prefer.1.clamp(0, rows - 1));
    let total = cols * rows;
    let start = prefer.1 * cols + prefer.0;
    (0..total)
        .map(|step| {
            let slot = (start + step) % total;
            (slot % cols, slot / cols)
        })
        .find(|cell| !occupied.contains(cell))
        .unwrap_or(prefer)
}

fn occupied_cells(guard: &DesktopState) -> HashSet<(i32, i32)> {
    let grid = guard.grid();
    guard
        .positions
        .values()
        .map(|pos| cell_of(*pos, &grid))
        .collect()
}

/// Top-left of the first grid cell no icon sits on, searching from `prefer` (F4.3).
fn next_free_cell(guard: &DesktopState, prefer: (i32, i32)) -> (i32, i32) {
    let grid = guard.grid();
    cell_pos(free_cell_from(&grid, &occupied_cells(guard), prefer), &grid)
}

/// Give every item without a saved position a free cell: at the pending click point when
/// one is armed (F4.2), else the first free cell from the top-left. `true` = placed any.
fn ensure_default_positions(guard: &mut DesktopState, items: &[DesktopItem]) -> bool {
    if guard.auto_arrange {
        pack_icons_to_grid(guard, items);
        return false;
    }
    let grid = guard.grid();
    if guard
        .pending_place
        .is_some_and(|(_, at)| at.elapsed() > PENDING_PLACE_TTL)
    {
        guard.pending_place = None;
    }
    // With a click point: first item on that cell, the rest walk on from it.
    let mut prefer = guard.pending_place.map(|(pt, _)| cell_at_point(pt, &grid));
    let mut placed = 0u32;
    for item in items {
        let key = item.path.to_string_lossy().into_owned();
        if guard.positions.contains_key(&key) {
            continue;
        }
        let pos = next_free_cell(guard, prefer.unwrap_or((0, 0)));
        if prefer.is_some() {
            prefer = Some(cell_of(pos, &grid));
            logutil::info(&format!(
                "desktop F4: placed {} at click cell {},{}",
                item.name, pos.0, pos.1
            ));
        }
        guard.positions.insert(key, pos);
        placed += 1;
    }
    if placed > 0 {
        guard.pending_place = None;
    }
    placed > 0
}

/// Arm (or clear) the point where the next new desktop items should land (F4.2).
fn set_pending_place(point: Option<(i32, i32)>) {
    if let Ok(mut guard) = state().lock() {
        guard.pending_place = point.map(|pt| (pt, Instant::now()));
    }
}

fn pack_icons_to_grid(guard: &mut DesktopState, items: &[DesktopItem]) {
    let grid = guard.grid();
    let (cols, _) = grid_dims(&grid);
    guard.positions.clear();
    for (slot, item) in items.iter().enumerate() {
        let slot = slot as i32;
        let key = item.path.to_string_lossy().into_owned();
        guard
            .positions
            .insert(key, cell_pos((slot % cols, slot / cols), &grid));
    }
}

/// Snap every icon to the grid. Two icons never share a cell (F4.3): icons in `moved`
/// (the ones just dragged) are placed last and nudged to the next free cell.
fn snap_positions_to_grid(guard: &mut DesktopState, moved: &HashSet<String>) {
    let grid = guard.grid();
    let mut keys: Vec<String> = guard.positions.keys().cloned().collect();
    keys.sort();
    keys.sort_by_key(|key| moved.contains(key));
    let mut occupied = HashSet::new();
    for key in keys {
        let Some(pos) = guard.positions.get(&key).copied() else {
            continue;
        };
        let cell = free_cell_from(&grid, &occupied, cell_of(pos, &grid));
        occupied.insert(cell);
        guard.positions.insert(key, cell_pos(cell, &grid));
    }
}

/// Carry every icon over to the current grid after the cell size changed (H1): what was
/// moved on `old` goes into the arranged layout first, then the grid is derived anew.
fn regrid_positions(guard: &mut DesktopState, old: &Grid) {
    commit_layout(guard, *old);
    derive_positions(guard);
}

/// Live `positions` for the current grid from the desk's arranged layout (`layouts`).
fn derive_positions(guard: &mut DesktopState) {
    if !guard.work_known {
        return;
    }
    if guard.auto_arrange {
        let items = guard.items.clone();
        pack_icons_to_grid(guard, &items);
    } else {
        let cur = guard.grid().area();
        let desk = guard.desk;
        let snap = guard.align_to_grid;
        let layout = &mut guard.layouts[desk];
        let reference = *layout.area.get_or_insert(cur);
        let mut keys: Vec<String> = layout.positions.keys().cloned().collect();
        keys.sort();
        let src: Vec<(i32, i32)> = keys.iter().map(|key| layout.positions[key]).collect();
        let out = desktop_layout::remap(&src, reference, cur, snap);
        guard.positions = keys.into_iter().zip(out).collect();
    }
    guard.derived = guard.positions.clone();
}

/// Fold live `positions` (laid out on `grid`) back into the desk's arranged layout. An
/// icon the user moved makes the live layout the arranged one, for this area; icons that
/// only appeared (new file, rename) are added at the matching spot of the arranged area,
/// so a temporary resolution does not overwrite the layout that belongs to the usual one.
fn commit_layout(guard: &mut DesktopState, grid: Grid) {
    if !guard.work_known {
        // `positions` is not derived yet — it must not replace what was loaded.
        return;
    }
    let cur = grid.area();
    let desk = guard.desk;
    let moved = guard
        .positions
        .iter()
        .any(|(key, pos)| guard.derived.get(key).is_some_and(|d| d != pos));
    let layout = &mut guard.layouts[desk];
    match layout.area {
        Some(reference) if !moved && reference != cur => {
            layout.positions.retain(|key, _| guard.positions.contains_key(key));
            for (key, pos) in &guard.positions {
                if !guard.derived.contains_key(key) || !layout.positions.contains_key(key) {
                    layout
                        .positions
                        .insert(key.clone(), desktop_layout::map_back(*pos, cur, reference));
                }
            }
        }
        _ => {
            layout.area = Some(cur);
            layout.positions = guard.positions.clone();
        }
    }
    guard.derived = guard.positions.clone();
}

/// Any size in `MIN_ICON_PX`…`MAX_ICON_PX`; missing / broken = Medium.
fn normalize_icon_px(px: i32) -> i32 {
    if px <= 0 {
        return DEFAULT_ICON_PX;
    }
    px.clamp(MIN_ICON_PX, MAX_ICON_PX)
}

/// 0 (system spacing) or a gap in `MIN_ICON_GAP_PX`…`MAX_ICON_GAP_PX`.
fn normalize_icon_gap(px: i32) -> i32 {
    if px <= 0 {
        return 0;
    }
    px.clamp(MIN_ICON_GAP_PX, MAX_ICON_GAP_PX)
}

/// Cell `(w, h)` for an icon: the system spacing left around it, but never less than the
/// label needs.
fn cell_size(icon: i32, horz_gap: i32, vert_gap: i32, label_h: i32) -> (i32, i32) {
    let w = icon + horz_gap.clamp(MIN_ICON_GAP_PX, MAX_ICON_GAP_PX);
    let h = (icon + vert_gap.clamp(0, MAX_ICON_GAP_PX))
        .max(ICON_TOP_PX + icon + LABEL_GAP_PX + label_h + LABEL_BOTTOM_PX);
    (w, h)
}

/// `SPI_GETICONMETRICS` → title font, wrap and spacing for an `icon` px view. The system
/// spacing is defined for the system icon size, so only the gap around it is taken;
/// `gap_override` > 0 replaces that gap (H4).
fn load_metrics(icon: i32, gap_override: i32) -> Metrics {
    let size = std::mem::size_of::<ICONMETRICSW>() as u32;
    let mut im = ICONMETRICSW {
        cbSize: size,
        ..Default::default()
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETICONMETRICS,
            size,
            Some(&mut im as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    let (horz_gap, vert_gap) = if ok {
        unsafe {
            (
                im.iHorzSpacing - GetSystemMetrics(SM_CXICON),
                im.iVertSpacing - GetSystemMetrics(SM_CYICON),
            )
        }
    } else {
        logutil::info("desktop H1: SPI_GETICONMETRICS failed — default label font / spacing");
        im.iTitleWrap = 1;
        im.lfFont.lfHeight = -12;
        for (dst, src) in im.lfFont.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *dst = src;
        }
        (0, 0)
    };
    let (horz_gap, vert_gap) = if gap_override > 0 {
        (gap_override, gap_override)
    } else {
        (horz_gap, vert_gap)
    };
    let line_h = measure_line_height(&im.lfFont);
    let label_lines = if im.iTitleWrap != 0 { 2 } else { 1 };
    let (cell_w, cell_h) = cell_size(icon, horz_gap, vert_gap, line_h * label_lines);
    Metrics {
        icon,
        cell_w,
        cell_h,
        line_h,
        label_lines,
        font: im.lfFont,
    }
}

fn measure_line_height(font: &LOGFONTW) -> i32 {
    let fallback = font.lfHeight.abs().max(12) + 4;
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return fallback;
        }
        let hfont = CreateFontIndirectW(font);
        let old = SelectObject(dc, hfont.into());
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc, &mut tm).as_bool();
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(hfont.into());
        let _ = DeleteDC(dc);
        if ok && tm.tmHeight > 0 {
            tm.tmHeight
        } else {
            fallback
        }
    }
}

/// Apply an icon size now: View → Small / Medium / Large, and the coalesced Ctrl+wheel /
/// slider requests (H1, H4).
fn set_icon_size(px: i32) {
    let px = normalize_icon_px(px);
    let items = {
        let Ok(mut guard) = state().lock() else {
            return;
        };
        if guard.metrics.icon == px {
            return;
        }
        let old = guard.grid();
        guard.metrics = load_metrics(px, guard.icon_gap);
        guard.icon_bgra.clear();
        regrid_positions(&mut guard, &old);
        persist_layout(&mut guard);
        logutil::info(&format!(
            "desktop H1: icon size {px} cell {}x{}",
            guard.metrics.cell_w, guard.metrics.cell_h
        ));
        guard.items.clone()
    };
    METRICS_GEN.fetch_add(1, Ordering::Relaxed);
    prefetch_desktop_icons(items);
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// Size the desktop is heading to: a request not applied yet, else the current one.
fn icon_size_target() -> i32 {
    match PENDING_ICON_PX.load(Ordering::Relaxed) {
        0 => state().lock().map(|g| g.metrics.icon).unwrap_or(DEFAULT_ICON_PX),
        pending => pending,
    }
}

/// Ask for an icon size (H4). Requests are coalesced on the desktop thread — a fast wheel
/// or a dragged slider rebuilds the icon cache once per `ICON_RESIZE_COALESCE_MS`, with
/// the latest size. Safe from any thread.
pub fn request_icon_size(px: i32) {
    let px = normalize_icon_px(px);
    let Some(h) = hwnd() else {
        // No desktop window (Explorer owns the desktop) — nothing to throttle, just store.
        set_icon_size(px);
        return;
    };
    PENDING_ICON_PX.store(px, Ordering::Relaxed);
    unsafe {
        let _ = PostMessageW(Some(h), WM_APP_ICON_SIZE, WPARAM(0), LPARAM(0));
    }
}

fn apply_pending_icon_size() -> bool {
    match PENDING_ICON_PX.swap(0, Ordering::Relaxed) {
        0 => false,
        px => {
            set_icon_size(px);
            true
        }
    }
}

/// `WM_APP_ICON_SIZE`: the first request applies at once, later ones wait for the timer.
fn on_icon_size_request(hwnd: HWND) {
    if ICON_RESIZE_ARMED.swap(true, Ordering::Relaxed) {
        return;
    }
    apply_pending_icon_size();
    if unsafe { SetTimer(Some(hwnd), ICON_RESIZE_TIMER, ICON_RESIZE_COALESCE_MS, None) } == 0 {
        ICON_RESIZE_ARMED.store(false, Ordering::Relaxed);
    }
}

/// Coalescing timer: apply what piled up; a tick with nothing pending ends the burst.
fn on_icon_resize_timer(hwnd: HWND) {
    if apply_pending_icon_size() {
        return;
    }
    unsafe {
        let _ = KillTimer(Some(hwnd), ICON_RESIZE_TIMER);
    }
    ICON_RESIZE_ARMED.store(false, Ordering::Relaxed);
    // A request that raced the check above still has its message queued.
}

/// Ctrl+wheel: `WHEEL_STEP_PX` per notch — up = larger, down = smaller (H4).
fn step_icon_size(notches: i32) {
    request_icon_size(wheel_icon_px(icon_size_target(), notches));
}

fn wheel_icon_px(current: i32, notches: i32) -> i32 {
    current
        .saturating_add(notches.saturating_mul(WHEEL_STEP_PX))
        .clamp(MIN_ICON_PX, MAX_ICON_PX)
}

/// What the Personalize popout shows (H4). `icon_px` is the size being headed to, so a
/// dragged slider does not jump back while its requests are coalesced.
pub fn view_settings() -> ViewSettings {
    let icon_px = icon_size_target();
    state()
        .lock()
        .map(|g| ViewSettings {
            icon_px,
            icon_gap: g.icon_gap,
            this_pc: g.show_this_pc,
            recycle_bin: g.show_recycle_bin,
            user_files: g.show_user_files,
            network: g.show_network,
            system_accent: g.system_accent,
        })
        .unwrap_or(ViewSettings {
            icon_px,
            icon_gap: 0,
            this_pc: true,
            recycle_bin: true,
            user_files: false,
            network: false,
            system_accent: false,
        })
}

/// Apply and persist what differs from the current view options (H4). Safe from any thread.
pub fn apply_view_settings(new: ViewSettings) {
    let current = view_settings();
    if new.icon_px != current.icon_px {
        request_icon_size(new.icon_px);
    }
    let icon_gap = normalize_icon_gap(new.icon_gap);
    let namespace_changed = (new.this_pc, new.recycle_bin, new.user_files, new.network)
        != (current.this_pc, current.recycle_bin, current.user_files, current.network);
    let gap_changed = icon_gap != current.icon_gap;
    if !gap_changed && !namespace_changed && new.system_accent == current.system_accent {
        return;
    }
    if let Ok(mut guard) = state().lock() {
        guard.show_this_pc = new.this_pc;
        guard.show_recycle_bin = new.recycle_bin;
        guard.show_user_files = new.user_files;
        guard.show_network = new.network;
        guard.system_accent = new.system_accent;
        if gap_changed {
            let old = guard.grid();
            guard.icon_gap = icon_gap;
            guard.metrics = load_metrics(guard.metrics.icon, icon_gap);
            regrid_positions(&mut guard, &old);
        }
        persist_layout(&mut guard);
        logutil::info(&format!(
            "desktop H4: view gap={} this_pc={} recycle={} user={} network={} system_accent={}",
            guard.icon_gap,
            guard.show_this_pc,
            guard.show_recycle_bin,
            guard.show_user_files,
            guard.show_network,
            guard.system_accent
        ));
    }
    if namespace_changed {
        refresh_content(true);
    } else if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// System icon font / spacing may have changed (`WM_SETTINGCHANGE`).
fn reload_metrics() {
    if let Ok(mut guard) = state().lock() {
        let old = guard.grid();
        guard.metrics = load_metrics(guard.metrics.icon, guard.icon_gap);
        if (old.cell_w, old.cell_h) != (guard.metrics.cell_w, guard.metrics.cell_h) {
            regrid_positions(&mut guard, &old);
            persist_layout(&mut guard);
        }
    }
    METRICS_GEN.fetch_add(1, Ordering::Relaxed);
}

fn toggle_align_to_grid() {
    if let Ok(mut guard) = state().lock() {
        guard.align_to_grid = !guard.align_to_grid;
        if guard.align_to_grid && !guard.auto_arrange {
            snap_positions_to_grid(&mut guard, &HashSet::new());
        }
        persist_layout(&mut guard);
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
            snap_positions_to_grid(&mut guard, &HashSet::new());
        }
        persist_layout(&mut guard);
        logutil::info(&format!(
            "desktop B3: auto_arrange={}",
            guard.auto_arrange
        ));
    }
    refresh_content(true);
}

/// One-shot sort: re-order FS icons (namespace first), clear custom positions, pack (J2).
/// Flags (`auto_arrange` / `align_to_grid`) are left untouched.
fn sort_icons(key: SortKey) {
    if let Ok(mut guard) = state().lock() {
        let mut items = guard.items.clone();
        sort_desktop_items(&mut items, key);
        guard.items = items.clone();
        pack_icons_to_grid(&mut guard, &items);
        persist_layout(&mut guard);
        logutil::info(&format!(
            "desktop J2: sort by {:?} ({} items)",
            key,
            items.len()
        ));
    }
    refresh_content(true);
}

/// Personalize → «Віджети»: the widget on / off.
pub fn widgets_enabled() -> bool {
    state().lock().map(|g| g.show_widgets).unwrap_or(false)
}

pub fn set_widgets_enabled(on: bool) {
    if widgets_enabled() != on {
        toggle_show_widgets();
    }
}

fn toggle_show_widgets() {
    let on = if let Ok(mut guard) = state().lock() {
        guard.show_widgets = !guard.show_widgets;
        persist_layout(&mut guard);
        logutil::info(&format!("desktop: show_widgets={}", guard.show_widgets));
        guard.show_widgets
    } else {
        return;
    };
    if let Some(h) = hwnd() {
        arm_widget_timer(h, on);
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

fn toggle_show_hidden_files() {
    if let Ok(mut guard) = state().lock() {
        guard.show_hidden_files = !guard.show_hidden_files;
        SHOW_HIDDEN.store(guard.show_hidden_files, Ordering::Relaxed);
        persist_layout(&mut guard);
        logutil::info(&format!("desktop: show_hidden_files={}", guard.show_hidden_files));
    }
    refresh_content(true);
}

fn toggle_show_desktop_icons() {
    if let Ok(mut guard) = state().lock() {
        guard.show_desktop_icons = !guard.show_desktop_icons;
        if !guard.show_desktop_icons {
            guard.selected.clear();
            guard.band = None;
            guard.drag = None;
        }
        persist_layout(&mut guard);
        logutil::info(&format!(
            "desktop J2: show_desktop_icons={}",
            guard.show_desktop_icons
        ));
    }
    refresh_content(true);
}

/// Namespace icons stay first; folders before files for Name; Size / Type / Date on the rest.
fn sort_desktop_items(items: &mut [DesktopItem], key: SortKey) {
    let split = items
        .iter()
        .position(|item| !is_shell_namespace_item(item))
        .unwrap_or(items.len());
    let (ns, rest) = items.split_at_mut(split);
    let _ = ns;
    rest.sort_by(|a, b| match key {
        SortKey::Name => b
            .is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
        SortKey::Size => item_file_size(a)
            .cmp(&item_file_size(b))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
        SortKey::Type => item_type_key(a)
            .cmp(&item_type_key(b))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
        SortKey::Date => item_modified(b)
            .cmp(&item_modified(a))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
    });
}

fn item_file_size(item: &DesktopItem) -> u64 {
    if item.is_dir || is_shell_namespace_item(item) {
        return 0;
    }
    std::fs::metadata(&item.path)
        .map(|meta| meta.len())
        .unwrap_or(0)
}

fn item_type_key(item: &DesktopItem) -> String {
    if is_shell_namespace_item(item) {
        return String::new();
    }
    if item.is_dir {
        return "\u{0001}folder".to_string();
    }
    item.path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn item_modified(item: &DesktopItem) -> std::time::SystemTime {
    std::fs::metadata(&item.path)
        .and_then(|meta| meta.modified())
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

fn layout_path() -> PathBuf {
    logutil::app_dir().join(LAYOUT_FILE)
}

/// Missing or unreadable file = defaults.
fn load_layout_file() -> LayoutFile {
    std::fs::read(layout_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<LayoutFile>(&bytes).ok())
        .unwrap_or_default()
}

fn persist_layout(guard: &mut DesktopState) {
    let grid = guard.grid();
    commit_layout(guard, grid);
    let guard = &*guard;
    let desk_map = |i: usize| -> HashMap<String, [i32; 2]> {
        guard.layouts[i]
            .positions
            .iter()
            .map(|(k, (x, y))| (k.clone(), [*x, *y]))
            .collect()
    };
    let file = LayoutFile {
        positions: desk_map(0),
        other_desks: (1..guard.layouts.len()).map(desk_map).collect(),
        layout_areas: guard
            .layouts
            .iter()
            .map(|l| {
                l.area
                    .map(|a| [a.left, a.top, a.right, a.bottom, a.cell_w, a.cell_h])
            })
            .collect(),
        desk_members: guard
            .members
            .iter()
            .map(|set| {
                let mut keys: Vec<String> = set.iter().cloned().collect();
                keys.sort();
                keys
            })
            .collect(),
        auto_arrange: guard.auto_arrange,
        align_to_grid: guard.align_to_grid,
        icon_size: guard.metrics.icon,
        icon_gap: guard.icon_gap,
        show_this_pc: guard.show_this_pc,
        show_recycle_bin: guard.show_recycle_bin,
        show_user_files: guard.show_user_files,
        show_network: guard.show_network,
        system_accent: guard.system_accent,
        show_desktop_icons: guard.show_desktop_icons,
        show_hidden_files: guard.show_hidden_files,
        show_widgets: guard.show_widgets,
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
    item_at_unlocked(&guard, x, y)
}

/// Hit-test with an already-held lock (hover updates run inside `on_mouse_move`'s lock).
fn item_at_unlocked(guard: &DesktopState, x: i32, y: i32) -> Option<DesktopItem> {
    if !guard.show_desktop_icons {
        return None;
    }
    // Topmost in z-paint order = last in list wins for overlap; walk reverse.
    for item in guard.items.iter().rev() {
        let (ix, iy) = item_position(guard, item);
        if x >= ix && x < ix + guard.metrics.cell_w && y >= iy && y < iy + guard.metrics.cell_h {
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
        // paint() covers the whole client from the back buffer — skip the black erase flash.
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            on_lbutton_down(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            ensure_mouse_leave_track(hwnd);
            on_mouse_move(hwnd, x, y);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Ok(mut guard) = state().lock() {
                guard.tracking_leave = false;
                if guard.hovered.take().is_some() {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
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
        WM_MOUSEWHEEL if wparam.0 & MK_CONTROL != 0 => {
            // Ctrl+wheel resizes the icons in fine steps, as on Explorer's desktop (H1, H4).
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
            let total = WHEEL_ACCUM.load(Ordering::Relaxed) + delta;
            WHEEL_ACCUM.store(total % WHEEL_DELTA, Ordering::Relaxed);
            let notches = total / WHEEL_DELTA;
            if notches != 0 {
                step_icon_size(notches);
            }
            LRESULT(0)
        }
        WM_APP_ICON_SIZE => {
            on_icon_size_request(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == ICON_RESIZE_TIMER => {
            on_icon_resize_timer(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == PARK_RETRY_TIMER => {
            on_park_retry_timer(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == LIVE_REFRESH_TIMER => {
            on_live_refresh_timer(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == WIDGET_TIMER => {
            on_widget_timer(hwnd);
            LRESULT(0)
        }
        WM_APP_SHELL_NOTIFY => {
            on_shell_notify(hwnd, wparam, lparam);
            LRESULT(0)
        }
        WM_APP_LIVE_REFRESH => {
            arm_live_refresh(hwnd);
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut core::ffi::c_void);
            on_drop_files(hwnd, hdrop);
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
                    guard.focused = Some(item.path.clone());
                }
            } else {
                // Background menu: drop the selection first, as Explorer does (F3.2).
                let cleared = state()
                    .lock()
                    .map(|mut guard| {
                        let had = !guard.selected.is_empty();
                        guard.selected.clear();
                        had
                    })
                    .unwrap_or(false);
                if cleared {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        let _ = UpdateWindow(hwnd);
                    }
                }
            }
            show_context_menu(hwnd, hit.as_ref(), (x, y), None);
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            // Shift+F10 / Menu key (lParam = -1): the menu of the focused icon, at the icon.
            // A mouse WM_CONTEXTMENU never comes — WM_RBUTTONUP does not pass it on.
            if lparam.0 == -1 {
                show_keyboard_context_menu(hwnd);
            } else {
                let mut pt = POINT {
                    x: (lparam.0 & 0xffff) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
                };
                unsafe {
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                let hit = item_at(pt.x, pt.y);
                show_context_menu(hwnd, hit.as_ref(), (pt.x, pt.y), None);
            }
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            if expire_cut_ghosts() {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_F2.0 as usize => {
            // F2 renames the selected filesystem icon (F4.4) — in a multi-selection the one
            // clicked last. The prompt is a dialog (M4).
            let target = state()
                .lock()
                .ok()
                .and_then(|guard| rename_candidate(&guard.selected, guard.focused.as_ref()));
            if let Some(path) = target {
                rename_item(hwnd, &path);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_DELETE.0 as usize => {
            // Del — selected filesystem icons to the Recycle Bin; Shift+Del deletes for good.
            let paths: Vec<PathBuf> = state()
                .lock()
                .map(|guard| guard.selected.iter().cloned().collect())
                .unwrap_or_default();
            let paths: Vec<PathBuf> = paths
                .into_iter()
                .filter(|p| !is_shell_namespace_path(p))
                .collect();
            delete_items(hwnd, &paths, shift_held(), true);
            LRESULT(0)
        }
        WM_KEYDOWN
            if (wparam.0 == VK_C.0 as usize || wparam.0 == VK_X.0 as usize) && ctrl_held() =>
        {
            // Ctrl+C / Ctrl+X — selected filesystem icons to the clipboard (Explorer parity).
            copy_selection_to_clipboard(hwnd, wparam.0 == VK_X.0 as usize);
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_A.0 as usize && ctrl_held() => {
            select_all(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_N.0 as usize && ctrl_held() && shift_held() => {
            // Ctrl+Shift+N — the background menu's New → Folder; auto-repeat makes no extras.
            if !key_repeat(lparam) {
                handle_command(CMD_NEW_FOLDER);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_RETURN.0 as usize => {
            // Enter opens every selected icon, as a double-click on each.
            if !key_repeat(lparam) {
                open_selection();
            }
            LRESULT(0)
        }
        WM_SYSKEYDOWN if wparam.0 == VK_F4.0 as usize && alt_held() => {
            // Alt+F4 on the desktop: the power menu, as Explorer — never a close of it.
            if !key_repeat(lparam) {
                show_power_menu(hwnd);
            }
            LRESULT(0)
        }
        // The desktop surface is never closed (DefWindowProc would destroy it).
        WM_CLOSE => LRESULT(0),
        WM_DEVICECHANGE => {
            on_device_change(wparam, lparam);
            // A Bluetooth radio / adapter came or went: the bar's status chips.
            crate::bar_events::mark(crate::bar_events::STATUS);
            LRESULT(1)
        }
        // Power source, battery level, resume: the battery chip, and the clock after sleep.
        WM_POWERBROADCAST => {
            crate::bar_events::mark(crate::bar_events::STATUS | crate::bar_events::TASKS);
            LRESULT(1)
        }
        // The clock was set / the time zone changed: the clock face.
        WM_TIMECHANGE => {
            crate::bar_events::mark(crate::bar_events::TASKS);
            LRESULT(0)
        }
        WM_SYSKEYDOWN if wparam.0 == VK_RETURN.0 as usize && alt_held() => {
            // Alt+Enter — Properties of the focused filesystem icon.
            if !key_repeat(lparam) {
                show_selection_properties();
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE.0 as usize => {
            clear_selection(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if nav_key(wparam.0).is_some() => {
            // Arrows / Home / End move the focus; Shift extends a range from the anchor,
            // Ctrl moves the focus alone (Ctrl+Space then toggles it), as in Explorer.
            if let Some(key) = nav_key(wparam.0) {
                keyboard_nav(hwnd, key, shift_held(), ctrl_held());
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_SPACE.0 as usize && ctrl_held() => {
            toggle_focused_selection(hwnd);
            LRESULT(0)
        }
        WM_CHAR => {
            // Type-ahead: letters select the icon whose name starts with them.
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if !ch.is_control() && !ctrl_held() {
                    type_ahead(hwnd, ch);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_F5.0 as usize => {
            logutil::info("desktop B3: F5 refresh");
            refresh_content(true);
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_V.0 as usize && ctrl_held() => {
            // Ctrl+V — paste clipboard files onto the desktop (Explorer parity).
            if clipboard_has_files() {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                    let _ = ScreenToClient(hwnd, &mut pt);
                }
                set_pending_place(Some((pt.x, pt.y)));
                paste_clipboard_files();
                set_pending_place(None);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            resize_to_virtual_screen(hwnd);
            update_work_client(hwnd);
            pin_desktop_zorder(hwnd);
            WALLPAPER_GEN.fetch_add(1, Ordering::Relaxed);
            crate::video_wallpaper::layout_changed();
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
            // F3.1: a metrics broadcast may have reset `ARW_HIDE` — not throttled.
            reassert_minimized_hidden();
            // A new wallpaper: its accent (measured off-thread, `wallpaper_accent`).
            const SPI_SETDESKWALLPAPER: usize = 0x0014;
            if wparam.0 == SPI_SETDESKWALLPAPER {
                crate::bar_events::mark(crate::bar_events::WALLPAPER);
            }
            if allow {
                reload_metrics();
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
            crate::desktop_dragdrop::revoke(hwnd);
            drop_paint_cache();
            deregister_shell_notify();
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

fn shift_held() -> bool {
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

fn alt_held() -> bool {
    unsafe { GetKeyState(VK_MENU.0 as i32) < 0 }
}

/// `WM_KEYDOWN` lParam bit 30: the key was already down (auto-repeat).
fn key_repeat(lparam: LPARAM) -> bool {
    lparam.0 & (1 << 30) != 0
}

/// Selected icons minus the shell namespace ones (This PC, Recycle Bin, …).
fn selected_filesystem_paths() -> Vec<PathBuf> {
    state()
        .lock()
        .map(|guard| {
            guard
                .selected
                .iter()
                .filter(|p| !is_shell_namespace_path(p))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Ctrl+C / Ctrl+X: the shell data object (IDList array + `CF_HDROP` + `Preferred
/// DropEffect`) on the clipboard; a cut also ghosts the icons until the clipboard changes.
fn copy_selection_to_clipboard(hwnd: HWND, cut: bool) {
    let paths = selected_filesystem_paths();
    if paths.is_empty() {
        return;
    }
    let verb = if cut { "cut" } else { "copy" };
    match crate::shell_clipboard::set_files(&paths, cut) {
        Ok(()) => {
            logutil::info(&format!("desktop B3: {verb} {} item(s) to clipboard", paths.len()));
            if let Ok(mut guard) = state().lock() {
                guard.cut = if cut {
                    paths.into_iter().collect()
                } else {
                    HashSet::new()
                };
                guard.cut_seq = crate::shell_clipboard::sequence();
            }
        }
        Err(err) => logutil::info(&format!("desktop B3: {verb} to clipboard failed: {err}")),
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Drop the cut ghosting once the clipboard no longer holds our Cut; true when it changed.
fn expire_cut_ghosts() -> bool {
    let Ok(mut guard) = state().lock() else {
        return false;
    };
    if guard.cut.is_empty() || guard.cut_seq == crate::shell_clipboard::sequence() {
        return false;
    }
    guard.cut.clear();
    true
}

fn select_all(hwnd: HWND) {
    if let Ok(mut guard) = state().lock() {
        if !guard.show_desktop_icons {
            return;
        }
        guard.selected = guard.items.iter().map(|item| item.path.clone()).collect();
        let keep_focus = guard
            .focused
            .as_ref()
            .is_some_and(|path| guard.selected.contains(path));
        if !keep_focus {
            guard.focused = guard.items.first().map(|item| item.path.clone());
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn clear_selection(hwnd: HWND) {
    let cleared = state()
        .lock()
        .map(|mut guard| {
            let had = !guard.selected.is_empty();
            guard.selected.clear();
            had
        })
        .unwrap_or(false);
    if cleared {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

/// A key that moves the keyboard focus between icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

fn nav_key(vk: usize) -> Option<NavKey> {
    let vk = vk as u16;
    Some(match vk {
        v if v == VK_LEFT.0 => NavKey::Left,
        v if v == VK_RIGHT.0 => NavKey::Right,
        v if v == VK_UP.0 => NavKey::Up,
        v if v == VK_DOWN.0 => NavKey::Down,
        v if v == VK_HOME.0 => NavKey::Home,
        v if v == VK_END.0 => NavKey::End,
        _ => return None,
    })
}

/// Indices of `cells` (icon top-lefts) in the desktop's reading order: down the first
/// column, then the next — how Explorer counts desktop icons. A free-placed icon belongs
/// to the column its left edge lies in.
fn reading_order(cells: &[(i32, i32)], cell_w: i32) -> Vec<usize> {
    let w = cell_w.max(1);
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|&i| (cells[i].0.div_euclid(w), cells[i].1, cells[i].0));
    order
}

/// Where `key` moves the focus from icon `from`: the nearest icon that way, within 2:1 of
/// the key's axis (an arrow at the end of a column stops, it does not jump to a neighbour
/// diagonally). Home / End = first / last in reading order; no focus yet = the first.
fn nav_target(cells: &[(i32, i32)], cell_w: i32, from: Option<usize>, key: NavKey) -> Option<usize> {
    let order = reading_order(cells, cell_w);
    let Some(from) = from.filter(|&i| i < cells.len()) else {
        return order.first().copied();
    };
    let (dx, dy) = match key {
        NavKey::Home => return order.first().copied(),
        NavKey::End => return order.last().copied(),
        NavKey::Left => (-1, 0),
        NavKey::Right => (1, 0),
        NavKey::Up => (0, -1),
        NavKey::Down => (0, 1),
    };
    let (fx, fy) = cells[from];
    cells
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != from)
        .filter_map(|(i, &(x, y))| {
            let (rx, ry) = (x - fx, y - fy);
            let along = rx * dx + ry * dy;
            let across = (rx * dy - ry * dx).abs();
            (along > 0 && 2 * across <= along).then_some((along + 2 * across, i))
        })
        .min()
        .map(|(_, i)| i)
        .or(Some(from))
}

/// Icons from `a` to `b` (inclusive, either way round) in reading order.
fn reading_range(order: &[usize], a: usize, b: usize) -> Vec<usize> {
    let pa = order.iter().position(|&i| i == a);
    let pb = order.iter().position(|&i| i == b);
    match (pa, pb) {
        (Some(pa), Some(pb)) => order[pa.min(pb)..=pa.max(pb)].to_vec(),
        _ => vec![b],
    }
}

/// Type-ahead: the icon (index into `names`, given in reading order) for `query`. One
/// letter typed over and over cycles through the names starting with it, from the one
/// after `current`; a longer query is searched from `current` itself, so typing on keeps
/// the match. Case-insensitive; wraps.
fn type_ahead_match(names: &[String], query: &str, current: Option<usize>) -> Option<usize> {
    let query = query.to_lowercase();
    let first = query.chars().next()?;
    let repeated = query.chars().all(|c| c == first);
    let (needle, skip) = if repeated {
        (first.to_string(), 1)
    } else {
        (query.clone(), 0)
    };
    let n = names.len();
    let start = current.map_or(0, |c| (c + skip) % n.max(1));
    (0..n)
        .map(|k| (start + k) % n)
        .find(|&i| names[i].to_lowercase().starts_with(&needle))
}

/// Icon top-lefts and paths in `items` order (what the navigation helpers index).
fn nav_cells(guard: &DesktopState) -> (Vec<(i32, i32)>, Vec<PathBuf>) {
    guard
        .items
        .iter()
        .map(|item| (item_position(guard, item), item.path.clone()))
        .unzip()
}

fn keyboard_nav(hwnd: HWND, key: NavKey, shift: bool, ctrl: bool) {
    if let Ok(mut guard) = state().lock() {
        if !guard.show_desktop_icons || guard.items.is_empty() {
            return;
        }
        let (cells, paths) = nav_cells(&guard);
        let cell_w = guard.metrics.cell_w;
        let from = guard
            .focused
            .as_ref()
            .and_then(|f| paths.iter().position(|p| p == f));
        let Some(to) = nav_target(&cells, cell_w, from, key) else {
            return;
        };
        let target = paths[to].clone();
        if shift {
            let anchor = guard
                .anchor
                .as_ref()
                .and_then(|a| paths.iter().position(|p| p == a))
                .or(from)
                .unwrap_or(to);
            guard.anchor = Some(paths[anchor].clone());
            let order = reading_order(&cells, cell_w);
            let range: HashSet<PathBuf> = reading_range(&order, anchor, to)
                .into_iter()
                .map(|i| paths[i].clone())
                .collect();
            if ctrl {
                guard.selected.extend(range);
            } else {
                guard.selected = range;
            }
        } else if !ctrl {
            guard.selected.clear();
            guard.selected.insert(target.clone());
            guard.anchor = Some(target.clone());
        }
        guard.focused = Some(target);
        guard.keyboard_cues = true;
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Ctrl+Space — toggle the focused icon in the selection.
fn toggle_focused_selection(hwnd: HWND) {
    if let Ok(mut guard) = state().lock() {
        let Some(path) = guard.focused.clone() else {
            return;
        };
        if !guard.selected.remove(&path) {
            guard.selected.insert(path.clone());
        }
        guard.anchor = Some(path);
        guard.keyboard_cues = true;
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Pause after which typing starts a new type-ahead query.
const TYPE_AHEAD_RESET: Duration = Duration::from_millis(1000);

fn type_ahead(hwnd: HWND, ch: char) {
    if let Ok(mut guard) = state().lock() {
        if !guard.show_desktop_icons || guard.items.is_empty() {
            return;
        }
        let mut query = match guard.type_ahead.take() {
            Some((query, at)) if at.elapsed() < TYPE_AHEAD_RESET => query,
            _ => String::new(),
        };
        // A space only counts inside a name, never as the first letter.
        if query.is_empty() && ch == ' ' {
            return;
        }
        query.push(ch);
        let (cells, paths) = nav_cells(&guard);
        let order = reading_order(&cells, guard.metrics.cell_w);
        let names: Vec<String> = order
            .iter()
            .map(|&i| display_label(&guard.items[i]))
            .collect();
        let current = guard
            .focused
            .as_ref()
            .and_then(|f| order.iter().position(|&i| &paths[i] == f));
        if let Some(hit) = type_ahead_match(&names, &query, current) {
            let path = paths[order[hit]].clone();
            guard.selected.clear();
            guard.selected.insert(path.clone());
            guard.anchor = Some(path.clone());
            guard.focused = Some(path);
            guard.keyboard_cues = true;
        }
        guard.type_ahead = Some((query, Instant::now()));
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn open_selection() {
    let items: Vec<DesktopItem> = state()
        .lock()
        .map(|guard| {
            guard
                .items
                .iter()
                .filter(|item| guard.selected.contains(&item.path))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for item in &items {
        open_item(item);
    }
}

/// The selection's primary icon: the focused one when selected, else any selected.
fn primary_selected(guard: &DesktopState) -> Option<PathBuf> {
    guard
        .focused
        .clone()
        .filter(|path| guard.selected.contains(path))
        .or_else(|| guard.selected.iter().next().cloned())
}

fn show_selection_properties() {
    let target = state().lock().ok().and_then(|guard| primary_selected(&guard));
    // A file / folder — or «Цей комп'ютер» / «Мережа», whose Properties are LiteShell pages.
    let own = |p: &Path| {
        let s = p.to_string_lossy();
        s.eq_ignore_ascii_case(SHELL_THIS_PC) || s.eq_ignore_ascii_case(SHELL_NETWORK)
    };
    if let Some(path) = target.filter(|p| !is_shell_namespace_path(p) || own(p)) {
        logutil::info(&format!("desktop B3: properties {}", path.display()));
        crate::shell_ops::show_properties(&path);
    }
}

/// Shift+F10 / Menu key: the selection's menu at the focused icon, else the background menu
/// at the top-left of the work area.
fn show_keyboard_context_menu(hwnd: HWND) {
    let (hit, at) = {
        let Ok(guard) = state().lock() else {
            return;
        };
        let item = primary_selected(&guard)
            .and_then(|path| guard.items.iter().find(|item| item.path == path).cloned());
        match item {
            Some(item) => {
                let (x, y) = item_position(&guard, &item);
                let metrics = guard.metrics;
                let at = (x + metrics.cell_w / 2, y + ICON_TOP_PX + metrics.icon / 2);
                (Some(item), at)
            }
            None => (None, (guard.work_client.left + PAD_PX, guard.work_client.top + PAD_PX)),
        }
    };
    let mut screen = POINT { x: at.0, y: at.1 };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut screen);
    }
    show_context_menu(hwnd, hit.as_ref(), at, Some(screen));
}

fn on_lbutton_down(hwnd: HWND, x: i32, y: i32) {
    dismiss_flyouts();
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        let _ = SetCapture(hwnd);
    }
    let hit = item_at(x, y);
    let ctrl = ctrl_held();
    let shift = shift_held();
    if let Ok(mut guard) = state().lock() {
        guard.band = None;
        guard.keyboard_cues = false;
        match hit {
            Some(item) => {
                let path = item.path.clone();
                if shift {
                    // Shift+click — the range from the anchor (Ctrl+Shift adds it).
                    let (cells, paths) = nav_cells(&guard);
                    let to = paths.iter().position(|p| p == &path);
                    let anchor = guard
                        .anchor
                        .as_ref()
                        .or(guard.focused.as_ref())
                        .and_then(|a| paths.iter().position(|p| p == a));
                    if let Some(to) = to {
                        let anchor = anchor.unwrap_or(to);
                        let order = reading_order(&cells, guard.metrics.cell_w);
                        let range: HashSet<PathBuf> = reading_range(&order, anchor, to)
                            .into_iter()
                            .map(|i| paths[i].clone())
                            .collect();
                        guard.anchor = Some(paths[anchor].clone());
                        if ctrl {
                            guard.selected.extend(range);
                        } else {
                            guard.selected = range;
                        }
                    }
                } else if ctrl {
                    if !guard.selected.remove(&path) {
                        guard.selected.insert(path.clone());
                    }
                    guard.anchor = Some(path.clone());
                } else if !guard.selected.contains(&path) {
                    guard.selected.clear();
                    guard.selected.insert(path.clone());
                    guard.anchor = Some(path.clone());
                }
                guard.focused = Some(path.clone());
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

fn ensure_mouse_leave_track(hwnd: HWND) {
    let need = state()
        .lock()
        .map(|g| !g.tracking_leave)
        .unwrap_or(false);
    if !need {
        return;
    }
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
        if let Ok(mut guard) = state().lock() {
            guard.tracking_leave = true;
        }
    }
}

fn on_mouse_move(hwnd: HWND, x: i32, y: i32) {
    // An icon drag that reaches another program's window becomes a shell drag. Hit-tested
    // outside the state lock: `WindowFromPoint` may ask our own bar (same thread).
    let dragging = state()
        .lock()
        .is_ok_and(|guard| guard.drag.as_ref().is_some_and(|drag| drag.moved));
    if dragging && over_foreign_window(hwnd, x, y) && begin_drag_out(hwnd) {
        return;
    }
    // Folder / program / Recycle Bin icon the drag would drop into — outlined.
    let drop_item = if dragging {
        drag_drop_item(hwnd, x, y)
    } else {
        None
    };
    let mut dirty = false;
    if let Ok(mut guard) = state().lock() {
        if let Some(band) = guard.band.as_mut() {
            band.current = (x, y);
            let rect = norm_rect(band.origin, band.current);
            let ctrl = ctrl_held();
            if !ctrl {
                guard.selected.clear();
            }
            // No hover outline while rubber-banding.
            let _ = guard.hovered.take();
            let items = guard.items.clone();
            for item in &items {
                let (ix, iy) = item_position(&guard, item);
                let cell = RECT {
                    left: ix,
                    top: iy,
                    right: ix + guard.metrics.cell_w,
                    bottom: iy + guard.metrics.cell_h,
                };
                if rects_intersect(&rect, &cell) {
                    guard.selected.insert(item.path.clone());
                }
            }
            dirty = true;
        } else if guard.drag.is_some() {
            let (dx, dy, origins, grid) = {
                let drag = guard.drag.as_mut().unwrap();
                if !drag.moved {
                    let adx = (x - drag.start.0).abs();
                    let ady = (y - drag.start.1).abs();
                    if adx < DRAG_THRESHOLD_PX && ady < DRAG_THRESHOLD_PX {
                        // Still a click — keep hover on the pressed icon.
                        return;
                    }
                    drag.moved = true;
                }
                (
                    x - drag.start.0,
                    y - drag.start.1,
                    drag.origins.clone(),
                    guard.grid(),
                )
            };
            guard.hovered = drop_item;
            for (key, (ox, oy)) in origins {
                let pos = clamp_pos((ox + dx, oy + dy), &grid);
                guard.positions.insert(key, pos);
            }
            dirty = true;
        } else {
            let next = item_at_unlocked(&guard, x, y).map(|i| i.path);
            if guard.hovered != next {
                guard.hovered = next;
                dirty = true;
            }
        }
    }
    if dirty {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }
}

fn on_lbutton_up(hwnd: HWND, x: i32, y: i32) {
    unsafe {
        let _ = ReleaseCapture();
    }
    // Before the state lock: the bar lives on the UI thread, which reads this state too.
    let over_bar = cursor_over_liteshell_bar();
    // A folder / program / archive icon under the cursor takes the files (the Recycle Bin
    // keeps its own silent path below). Bound before the lock: it is a shell call.
    let drop_item = if over_bar {
        None
    } else {
        drag_drop_item(hwnd, x, y).filter(|path| {
            !path.to_string_lossy().eq_ignore_ascii_case(SHELL_RECYCLE_BIN)
        })
    };
    let mut save = false;
    let mut dropped_on_bar: Vec<String> = Vec::new();
    let mut dropped_on_bin: Vec<PathBuf> = Vec::new();
    let mut dropped_into: Vec<PathBuf> = Vec::new();
    if let Ok(mut guard) = state().lock() {
        guard.band = None;
        // The drop-target outline of the drag.
        if guard.drag.as_ref().is_some_and(|drag| drag.moved) {
            let _ = guard.hovered.take();
        }
        let mut moved = HashSet::new();
        if let Some(drag) = guard.drag.take() {
            // «Кошик» under the cursor — unless it is one of the dragged icons itself.
            let over_bin = drag.moved
                && !over_bar
                && !drag
                    .origins
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case(SHELL_RECYCLE_BIN))
                && guard.show_desktop_icons
                && guard.items.iter().any(|item| {
                    let (ix, iy) = item_position(&guard, item);
                    item.path
                        .to_string_lossy()
                        .eq_ignore_ascii_case(SHELL_RECYCLE_BIN)
                        && x >= ix
                        && x < ix + guard.metrics.cell_w
                        && y >= iy
                        && y < iy + guard.metrics.cell_h
                });
            if over_bin {
                // Recycle instead of moving (Explorer parity) — the icons go back where
                // they were, so a refused / failed delete leaves the layout untouched.
                for (key, origin) in drag.origins {
                    let path = PathBuf::from(&key);
                    guard.positions.insert(key, origin);
                    if !is_shell_namespace_path(&path) {
                        dropped_on_bin.push(path);
                    }
                }
            } else if drag.moved && drop_item.is_some() {
                // Into a folder / program: the icons go back; the moved files vanish from
                // the desktop through the shell notify.
                for (key, origin) in drag.origins {
                    let path = PathBuf::from(&key);
                    guard.positions.insert(key, origin);
                    if !is_shell_namespace_path(&path) {
                        dropped_into.push(path);
                    }
                }
            } else if drag.moved && over_bar {
                // I3: a drop on the bar pins — the icons go back where they were.
                for (key, origin) in drag.origins {
                    guard.positions.insert(key.clone(), origin);
                    dropped_on_bar.push(key);
                }
            } else if drag.moved {
                save = true;
                moved = drag.origins.into_keys().collect();
            }
        }
        if guard.auto_arrange {
            let items = guard.items.clone();
            pack_icons_to_grid(&mut guard, &items);
            save = true;
        } else if guard.align_to_grid && save {
            snap_positions_to_grid(&mut guard, &moved);
        }
        if save {
            persist_layout(&mut guard);
        }
    }
    if let (Some(item), false) = (drop_item.as_ref(), dropped_into.is_empty()) {
        let mut pt = POINT { x, y };
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
            let _ = InvalidateRect(Some(hwnd), None, false);
            let _ = UpdateWindow(hwnd);
        }
        let effect = crate::desktop_dragdrop::drop_on_item(hwnd, &dropped_into, item, pt);
        logutil::info(&format!(
            "desktop dragdrop: {} item(s) into {} effect={:?}",
            dropped_into.len(),
            item.display(),
            effect.map(|e| e.0)
        ));
    }
    for path in dropped_on_bar {
        if pinnable_path(Path::new(&path)) {
            logutil::info(&format!("desktop I3: pin from desktop drag {path}"));
            crate::pins::request(crate::pins::PinRequest::Pin(path));
        } else {
            logutil::info(&format!("desktop I3: drop on bar ignored (not pinnable) {path}"));
        }
    }
    if !dropped_on_bin.is_empty() {
        logutil::info(&format!(
            "desktop B3: icon drag onto Recycle Bin — {} item(s)",
            dropped_on_bin.len()
        ));
        // Silent like Explorer's drag-to-bin; the state lock is released by now.
        delete_items(hwnd, &dropped_on_bin, false, false);
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Client point `(x, y)` lies over a window of another process (not the desktop, not the
/// LiteShell bar or popouts — those keep the in-desktop drag: pin on the bar, I3).
fn over_foreign_window(hwnd: HWND, x: i32, y: i32) -> bool {
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ClientToScreen(hwnd, &mut pt);
        let target = WindowFromPoint(pt);
        if target.0.is_null() {
            return false;
        }
        let root = GetAncestor(target, GA_ROOT);
        let root = if root.0.is_null() { target } else { root };
        root != hwnd && window_pid(root) != GetCurrentProcessId()
    }
}

/// Hand the running icon drag to OLE (`SHDoDragDrop`): the icons go back to their origins,
/// the files travel as a shell data object. Blocks until the drop. `false` = nothing to
/// drag out (only namespace icons) — the in-desktop drag goes on.
fn begin_drag_out(hwnd: HWND) -> bool {
    let paths: Vec<PathBuf> = {
        let Ok(mut guard) = state().lock() else {
            return false;
        };
        let Some(drag) = guard.drag.as_ref() else {
            return false;
        };
        let paths: Vec<PathBuf> = drag
            .origins
            .keys()
            .map(PathBuf::from)
            .filter(|p| !is_shell_namespace_path(p))
            .collect();
        if paths.is_empty() {
            return false;
        }
        let Some(drag) = guard.drag.take() else {
            return false;
        };
        for (key, origin) in &drag.origins {
            guard.positions.insert(key.clone(), *origin);
        }
        let _ = guard.hovered.take();
        guard.ole_drag = Some(drag);
        paths
    };
    unsafe {
        let _ = ReleaseCapture();
        let _ = InvalidateRect(Some(hwnd), None, false);
        let _ = UpdateWindow(hwnd);
    }
    logutil::info(&format!(
        "desktop dragdrop: drag out — {} item(s)",
        paths.len()
    ));
    let effect = crate::desktop_dragdrop::drag_out(hwnd, &paths);
    if let Ok(mut guard) = state().lock() {
        guard.ole_drag = None;
    }
    // A move shows up through the shell notify; a link / copy leaves the icons as they are.
    logutil::info(&format!(
        "desktop dragdrop: drag out done effect={:?}",
        effect.map(|e| e.0)
    ));
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    true
}

/// What a drag over client point `(x, y)` would drop on. An icon of our own running drag
/// is not a target for itself.
pub(crate) fn drop_spot_at(x: i32, y: i32) -> crate::desktop_dragdrop::DropSpot {
    use crate::desktop_dragdrop::DropSpot;
    let Ok(guard) = state().lock() else {
        return DropSpot::Background;
    };
    if !guard.show_desktop_icons {
        return DropSpot::Background;
    }
    // The dragged icons follow the cursor (in-desktop drag) or wait on their origins (shell
    // drag): look under them, topmost first.
    let dragged = guard.drag.as_ref().or(guard.ole_drag.as_ref());
    guard
        .items
        .iter()
        .rev()
        .filter(|item| {
            !dragged.is_some_and(|drag| {
                drag.origins
                    .contains_key(item.path.to_string_lossy().as_ref())
            })
        })
        .find(|item| {
            let (ix, iy) = item_position(&guard, item);
            x >= ix && x < ix + guard.metrics.cell_w && y >= iy && y < iy + guard.metrics.cell_h
        })
        .map_or(DropSpot::Background, |item| DropSpot::Item(item.path.clone()))
}

/// The icon an in-desktop drag at `(x, y)` would drop into: one that takes drops (folder,
/// program, archive, Recycle Bin), not one of the dragged icons.
fn drag_drop_item(hwnd: HWND, x: i32, y: i32) -> Option<PathBuf> {
    match drop_spot_at(x, y) {
        crate::desktop_dragdrop::DropSpot::Item(path)
            if crate::desktop_dragdrop::accepts_drops(hwnd, &path) =>
        {
            Some(path)
        }
        _ => None,
    }
}

/// Outline the icon a drag would drop into (`None` clears it).
pub(crate) fn set_drop_highlight(path: Option<PathBuf>) {
    let changed = state()
        .lock()
        .map(|mut guard| {
            let changed = guard.hovered != path;
            guard.hovered = path;
            changed
        })
        .unwrap_or(false);
    if let (true, Some(h)) = (changed, hwnd()) {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// New items from a drop onto the wallpaper land on the drop point (F4.2). Not cleared
/// after the drop: the shell may copy on its own thread; the point expires by itself.
pub(crate) fn arm_drop_place(x: i32, y: i32) {
    set_pending_place(Some((x, y)));
}

/// Our own drag came back onto the wallpaper: move the icons there, as the in-desktop drag
/// would have — no file operation.
pub(crate) fn self_drop(x: i32, y: i32) {
    if let Ok(mut guard) = state().lock() {
        let Some(drag) = guard.ole_drag.take() else {
            return;
        };
        let (dx, dy) = (x - drag.start.0, y - drag.start.1);
        let grid = guard.grid();
        for (key, (ox, oy)) in &drag.origins {
            guard
                .positions
                .insert(key.clone(), clamp_pos((ox + dx, oy + dy), &grid));
        }
        let moved: HashSet<String> = drag.origins.into_keys().collect();
        if guard.auto_arrange {
            let items = guard.items.clone();
            pack_icons_to_grid(&mut guard, &items);
        } else if guard.align_to_grid {
            snap_positions_to_grid(&mut guard, &moved);
        }
        persist_layout(&mut guard);
    }
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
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

/// Off-screen surfaces for flicker-free paint (F1.2). Owned by the desktop window thread.
struct PaintCache {
    w: i32,
    h: i32,
    /// Frame composed here, then one `BitBlt` to the window. Under a video wallpaper (X1):
    /// the icon layer painted on black.
    back: MemSurface,
    /// Wallpaper already placed per monitor — re-rendered only when `WALLPAPER_GEN` moves.
    /// Under a video wallpaper: the icon layer painted on white.
    wall: MemSurface,
    wall_gen: u32,
}

/// A 32bpp top-down DIB section selected into its own DC — its pixels readable (X1).
struct MemSurface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
    len: usize,
}

impl MemSurface {
    fn new(hdc: HDC, w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(Some(hdc));
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0 as u32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bitmap.is_invalid() && !bits.is_null() => bitmap,
                _ => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Some(Self { dc, bitmap, old, bits: bits as *const u8, len: w as usize * h as usize * 4 })
        }
    }

    /// The pixels as drawn so far (GDI batches are flushed first).
    fn pixels(&self) -> &[u8] {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();
            std::slice::from_raw_parts(self.bits, self.len)
        }
    }
}

impl Drop for MemSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static PAINT_CACHE: std::cell::RefCell<Option<PaintCache>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    /// Label font of the paint thread, tagged with the `METRICS_GEN` it was built for.
    static LABEL_FONT: std::cell::Cell<Option<(u32, HFONT)>> =
        const { std::cell::Cell::new(None) };
}

fn drop_paint_cache() {
    PAINT_CACHE.with(|cache| cache.borrow_mut().take());
    if let Some((_, font)) = LABEL_FONT.take() {
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }
}

fn label_font(logfont: &LOGFONTW) -> HFONT {
    let metrics_gen = METRICS_GEN.load(Ordering::Relaxed);
    if let Some((font_gen, font)) = LABEL_FONT.get() {
        if font_gen == metrics_gen {
            return font;
        }
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }
    let font = unsafe { CreateFontIndirectW(logfont) };
    LABEL_FONT.set(Some((metrics_gen, font)));
    font
}

/// The desktop widget (`desk_widgets.rs`): once a second, only its own rect repaints.
const WIDGET_TIMER: usize = 4;
const WIDGET_MS: u32 = 1000;
static WIDGET_ARMED: AtomicBool = AtomicBool::new(false);
static WIDGET_TEXT: Mutex<Option<crate::desk_widgets::WidgetText>> = Mutex::new(None);
/// Client rect the widget last painted in (to invalidate exactly that).
static WIDGET_RECT: Mutex<Option<RECT>> = Mutex::new(None);

thread_local! {
    /// (metrics generation, clock font, line font) — rebuilt when the icon font changes.
    static WIDGET_FONTS: std::cell::Cell<Option<(u32, HFONT, HFONT)>> = const { std::cell::Cell::new(None) };
}

fn arm_widget_timer(hwnd: HWND, on: bool) {
    if on {
        if !WIDGET_ARMED.swap(true, Ordering::SeqCst) {
            if let Ok(mut text) = WIDGET_TEXT.lock() {
                *text = Some(crate::desk_widgets::sample());
            }
            if unsafe { SetTimer(Some(hwnd), WIDGET_TIMER, WIDGET_MS, None) } == 0 {
                WIDGET_ARMED.store(false, Ordering::SeqCst);
            }
        }
    } else if WIDGET_ARMED.swap(false, Ordering::SeqCst) {
        unsafe {
            let _ = KillTimer(Some(hwnd), WIDGET_TIMER);
        }
        if let Ok(mut text) = WIDGET_TEXT.lock() {
            *text = None;
        }
    }
}

fn on_widget_timer(hwnd: HWND) {
    let next = crate::desk_widgets::sample();
    let changed = WIDGET_TEXT
        .lock()
        .map(|mut text| {
            let changed = text.as_ref() != Some(&next);
            *text = Some(next);
            changed
        })
        .unwrap_or(false);
    if changed {
        if let Some(rect) = WIDGET_RECT.lock().ok().and_then(|r| *r) {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), Some(&rect), false);
            }
        }
    }
}

fn widget_fonts(metrics: &Metrics, look: &crate::desk_widgets::WidgetStyle) -> (HFONT, HFONT) {
    // Cache key: the icon font generation and the widget style generation together.
    let key = METRICS_GEN.load(Ordering::Relaxed)
        ^ crate::desk_widgets::STYLE_GEN.load(Ordering::Relaxed).rotate_left(16);
    if let Some((font_gen, big, small)) = WIDGET_FONTS.get() {
        if font_gen == key {
            return (big, small);
        }
        unsafe {
            let _ = DeleteObject(big.into());
            let _ = DeleteObject(small.into());
        }
    }
    let mut base = metrics.font;
    if !look.font.is_empty() {
        base.lfFaceName = [0; 32];
        for (slot, unit) in base.lfFaceName.iter_mut().zip(look.font.encode_utf16().take(31)) {
            *slot = unit;
        }
    }
    let scale = look.scale.clamp(0.6, 2.5);
    let mut big = base;
    big.lfHeight = (base.lfHeight as f32 * 3.4 * scale) as i32;
    big.lfWeight = look.clock_weight.clamp(100, 900);
    let mut small = base;
    small.lfHeight = (base.lfHeight as f32 * 1.1 * scale) as i32;
    let fonts = unsafe { (CreateFontIndirectW(&big), CreateFontIndirectW(&small)) };
    WIDGET_FONTS.set(Some((key, fonts.0, fonts.1)));
    fonts
}

/// Personalize changed the widget: new text (what it shows) and a full repaint (size, place).
pub fn widget_style_changed() {
    if let Ok(mut text) = WIDGET_TEXT.lock() {
        if text.is_some() {
            *text = Some(crate::desk_widgets::sample());
        }
    }
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// A corner of the primary work area (`WidgetStyle::corner`): the time big, the date and
/// the stats under it, aligned to that side; optional backdrop and dark outline.
fn paint_widget(hdc: HDC) {
    use crate::desk_widgets::Corner;
    let Some(text) = WIDGET_TEXT.lock().ok().and_then(|t| t.clone()) else {
        return;
    };
    let Ok(guard) = state().lock() else {
        return;
    };
    let metrics = guard.metrics;
    let work = guard.work_client;
    drop(guard);
    let look = crate::desk_widgets::style();
    let scale = look.scale.clamp(0.6, 2.5);
    let (big, small) = widget_fonts(&metrics, &look);
    let line = (metrics.line_h as f32 * scale) as i32;
    let pad = metrics.line_h;
    let width = line * 18;
    let mut rows: Vec<(HFONT, String, i32)> = vec![(big, text.time.clone(), line * 3)];
    if !text.date.is_empty() {
        rows.push((small, text.date.clone(), line + line / 4));
    }
    for stat in &text.stats {
        rows.push((small, stat.clone(), line + line / 4));
    }
    let total: i32 = rows.iter().map(|(_, _, h)| *h).sum();
    let right_side = matches!(look.corner, Corner::TopRight | Corner::BottomRight);
    let (left, right) = if right_side {
        (work.right - pad - width, work.right - pad)
    } else {
        (work.left + pad, work.left + pad + width)
    };
    let mut top = if matches!(look.corner, Corner::TopLeft | Corner::TopRight) {
        work.top + pad
    } else {
        work.bottom - pad - total
    };
    let rect = RECT { left: left - 12, top: top - 8, right: right + 12, bottom: top + total + 8 };
    if let Ok(mut slot) = WIDGET_RECT.lock() {
        *slot = Some(rect);
    }
    unsafe {
        if look.backdrop > 0 {
            // A 1×1 bitmap stretched under the widget at the backdrop's constant alpha.
            let mem = CreateCompatibleDC(Some(hdc));
            let px = CreateCompatibleBitmap(hdc, 1, 1);
            let old_px = SelectObject(mem, px.into());
            let _ = windows::Win32::Graphics::Gdi::SetPixel(mem, 0, 0, COLORREF(0x0020_2020));
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: look.backdrop,
                AlphaFormat: 0,
            };
            let _ = AlphaBlend(
                hdc,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                mem,
                0,
                0,
                1,
                1,
                blend,
            );
            SelectObject(mem, old_px);
            let _ = DeleteObject(px.into());
            let _ = DeleteDC(mem);
        }
        let _ = SetBkMode(hdc, TRANSPARENT);
        let color = COLORREF(
            u32::from(look.color[0]) | (u32::from(look.color[1]) << 8) | (u32::from(look.color[2]) << 16),
        );
        let align = if right_side {
            windows::Win32::Graphics::Gdi::DT_RIGHT
        } else {
            windows::Win32::Graphics::Gdi::DT_LEFT
        };
        let old = SelectObject(hdc, big.into());
        for (font, line_text, h) in rows {
            let _ = SelectObject(hdc, font.into());
            let mut wide: Vec<u16> = line_text.encode_utf16().collect();
            let row = RECT { left, top, right, bottom: top + h };
            let format = align | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS;
            if look.outline {
                let _ = SetTextColor(hdc, COLORREF(0x0000_0000));
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (1, 2)] {
                    let mut shadow = RECT { left: row.left + dx, top: row.top + dy, right: row.right + dx, bottom: row.bottom + dy };
                    let _ = DrawTextW(hdc, &mut wide, &mut shadow, format);
                }
            }
            let _ = SetTextColor(hdc, color);
            let mut row = row;
            let _ = DrawTextW(hdc, &mut wide, &mut row, format);
            top += h;
        }
        let _ = SelectObject(hdc, old);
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
        let show_widgets = state().lock().map(|g| g.show_widgets).unwrap_or(false);
        arm_widget_timer(hwnd, show_widgets);

        // Double-buffer: wallpaper + icons go to a memory DC, the window gets one BitBlt.
        let buffered = PAINT_CACHE.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_some_and(|c| c.w != cw || c.h != ch) {
                *slot = None;
            }
            if slot.is_none() {
                let (Some(back), Some(wall)) =
                    (MemSurface::new(hdc, cw, ch), MemSurface::new(hdc, cw, ch))
                else {
                    return false;
                };
                *slot = Some(PaintCache {
                    w: cw,
                    h: ch,
                    back,
                    wall,
                    wall_gen: u32::MAX,
                });
            }
            let Some(cache) = slot.as_mut() else {
                return false;
            };
            // Only the invalidated part is composed again: the widget's once-a-second tick
            // redrew the whole virtual screen (wallpaper copy + every icon) for a few
            // characters. The rest of the back buffer is never shown until it is invalid.
            let dirty = ps.rcPaint;
            if crate::video_wallpaper::overlay_active() {
                paint_video_overlay(cache, dirty, show_widgets);
                return true;
            }
            let wall_gen = WALLPAPER_GEN.load(Ordering::Relaxed);
            if cache.wall_gen != wall_gen {
                paint_background(cache.wall.dc, &rc);
                cache.wall_gen = wall_gen;
            }
            let (dw, dh) = (dirty.right - dirty.left, dirty.bottom - dirty.top);
            let _ = BitBlt(cache.back.dc, dirty.left, dirty.top, dw, dh, Some(cache.wall.dc), dirty.left, dirty.top, SRCCOPY);
            let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(cache.back.dc, dirty.left, dirty.top, dirty.right, dirty.bottom);
            paint_items(cache.back.dc, Some(dirty));
            if show_widgets {
                paint_widget(cache.back.dc);
            }
            let _ = windows::Win32::Graphics::Gdi::SelectClipRgn(cache.back.dc, None);
            let _ = BitBlt(
                hdc,
                dirty.left,
                dirty.top,
                dirty.right - dirty.left,
                dirty.bottom - dirty.top,
                Some(cache.back.dc),
                dirty.left,
                dirty.top,
                SRCCOPY,
            );
            true
        });
        if !buffered && !crate::video_wallpaper::overlay_active() {
            // No memory surface (GDI out of resources) — paint straight to the window.
            paint_background(hdc, &rc);
            paint_items(hdc, None);
            if show_widgets {
                paint_widget(hdc);
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

/// X1: the video shows on the GPU, under a layer of the icons. The changed part of that
/// layer is painted twice — on black (`back`) and on white (`wall`) — and the pair, which
/// gives each pixel's coverage, goes to `video_wallpaper` for upload. The window itself
/// shows nothing new (the composition covers it).
fn paint_video_overlay(cache: &mut PaintCache, dirty: RECT, show_widgets: bool) {
    // `wall` is scratch now: the picture is placed again once the video stops.
    cache.wall_gen = u32::MAX;
    for (surface, color) in [(&cache.back, 0x0000_0000), (&cache.wall, 0x00FF_FFFF)] {
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(surface.dc, dirty.left, dirty.top, dirty.right, dirty.bottom);
            let brush = CreateSolidBrush(COLORREF(color));
            let _ = FillRect(surface.dc, &dirty, brush);
            let _ = DeleteObject(brush.into());
        }
        paint_items(surface.dc, Some(dirty));
        if show_widgets {
            paint_widget(surface.dc);
        }
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::SelectClipRgn(surface.dc, None);
        }
    }
    let full = dirty.left <= 0 && dirty.top <= 0 && dirty.right >= cache.w && dirty.bottom >= cache.h;
    let clipped = RECT {
        left: dirty.left.max(0),
        top: dirty.top.max(0),
        right: dirty.right.min(cache.w),
        bottom: dirty.bottom.min(cache.h),
    };
    crate::video_wallpaper::submit_overlay(
        clipped,
        full,
        cache.back.pixels(),
        cache.wall.pixels(),
        cache.w as usize * 4,
    );
}

fn paint_background(hdc: HDC, rc: &RECT) {
    let Ok(guard) = state().lock() else {
        return;
    };
    unsafe {
        // Background colour first: it is the whole desktop in solid mode, the bars around a
        // Fit / Center wallpaper, and the gaps where monitors do not tile the virtual screen.
        let brush = CreateSolidBrush(guard.background);
        let _ = FillRect(hdc, rc, brush);
        let _ = DeleteObject(brush.into());
    }
    // Wallpaper: placed independently on each monitor (C2.5), not once across the whole
    // virtual desktop (which distorts / leaves gaps) — unless the position is Span.
    if let Some((ww, wh, pixels)) = guard.wallpaper_bgra.as_ref() {
        paint_wallpaper_per_monitor(hdc, *ww, *wh, pixels, guard.wallpaper_fit);
    }
}

/// The icons, only those near `dirty` (when given): a label can run past its cell, so a
/// cell's height of margin around it.
fn paint_items(hdc: HDC, dirty: Option<RECT>) {
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);

        if let Ok(mut guard) = state().lock() {
            if !guard.show_desktop_icons {
                return;
            }
            let metrics = guard.metrics;
            let old_font = SelectObject(hdc, label_font(&metrics.font).into());
            let selected = guard.selected.clone();
            if !guard.cut.is_empty() && guard.cut_seq != crate::shell_clipboard::sequence() {
                guard.cut.clear();
            }
            let cut = guard.cut.clone();
            let hovered = guard.hovered.clone();
            // Dotted focus frame only after keyboard navigation, as Windows keyboard cues.
            let focus_frame = guard.focused.clone().filter(|_| guard.keyboard_cues);
            let banding = guard.band.is_some();
            let band = guard.band.as_ref().map(|b| norm_rect(b.origin, b.current));
            let accent = selection_color(guard.system_accent);
            let items: Vec<DesktopItem> = guard.items.clone();
            for item in &items {
                let (cx, cy) = item_position(&guard, item);
                if let Some(d) = dirty {
                    let pad = metrics.cell_h;
                    let off = cx + metrics.cell_w + pad < d.left
                        || cx - pad > d.right
                        || cy + metrics.cell_h + pad < d.top
                        || cy - pad > d.bottom;
                    if off {
                        continue;
                    }
                }
                let is_sel = selected.contains(&item.path);
                if is_sel {
                    draw_selection(hdc, cx, cy, &metrics, accent);
                } else if !banding && hovered.as_ref() == Some(&item.path) {
                    draw_hover(hdc, cx, cy, &metrics, accent);
                }
                if focus_frame.as_ref() == Some(&item.path) {
                    let frame = RECT {
                        left: cx + 1,
                        top: cy + 1,
                        right: cx + metrics.cell_w - 1,
                        bottom: cy + metrics.cell_h - 1,
                    };
                    let _ = windows::Win32::Graphics::Gdi::DrawFocusRect(hdc, &frame);
                }
                let alpha = if cut.contains(&item.path) { CUT_ICON_ALPHA } else { 255 };
                draw_item_icon(hdc, &mut guard, item, cx, cy, alpha);
                draw_label(hdc, &display_label(item), cx, cy, &metrics);
            }
            let _ = SelectObject(hdc, old_font);
            if let Some(rect) = band {
                draw_rubber_band(hdc, &rect, accent);
            }
        }
    }
}

/// Label area of the cell at `(x, y)`: under the icon, inset from the cell sides.
fn label_rect(x: i32, y: i32, metrics: &Metrics) -> RECT {
    let top = y + ICON_TOP_PX + metrics.icon + LABEL_GAP_PX;
    RECT {
        left: x + LABEL_SIDE_PX,
        top,
        right: x + metrics.cell_w - LABEL_SIDE_PX,
        bottom: top + metrics.line_h * metrics.label_lines,
    }
}

/// Title under the icon in the system icon font: centered, wrapped to `label_lines` with
/// an end ellipsis. A dark outline + drop shadow goes first so white text stays readable
/// on light wallpapers.
fn draw_label(hdc: HDC, text: &str, x: i32, y: i32, metrics: &Metrics) {
    const SHADOW: [(i32, i32); 5] = [(-1, 0), (1, 0), (0, -1), (0, 1), (1, 2)];
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return;
    }
    let rect = label_rect(x, y, metrics);
    let format = if metrics.label_lines > 1 {
        // DT_EDITCONTROL: no partial last line, so the ellipsis lands on line 2.
        DT_CENTER | DT_NOPREFIX | DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS
    } else {
        DT_CENTER | DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS
    };
    unsafe {
        let _ = SetTextColor(hdc, COLORREF(0x0000_0000));
        for (dx, dy) in SHADOW {
            let mut shadow = RECT {
                left: rect.left + dx,
                top: rect.top + dy,
                right: rect.right + dx,
                bottom: rect.bottom + dy,
            };
            let _ = DrawTextW(hdc, &mut wide, &mut shadow, format);
        }
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let mut rect = rect;
        let _ = DrawTextW(hdc, &mut wide, &mut rect, format);
    }
}

/// Selection accent (H4): the chrome blue, or the Windows accent when the user asked for it
/// and DWM reports one.
fn selection_color(system_accent: bool) -> COLORREF {
    if !system_accent {
        return CHROME_SELECTION;
    }
    let mut argb = 0u32;
    let mut opaque = windows::core::BOOL(0);
    match unsafe { DwmGetColorizationColor(&mut argb, &mut opaque) } {
        Ok(()) => argb_to_colorref(argb),
        Err(_) => CHROME_SELECTION,
    }
}

/// `0xAARRGGBB` → `0x00BBGGRR`.
fn argb_to_colorref(argb: u32) -> COLORREF {
    COLORREF(((argb & 0xFF) << 16) | (argb & 0xFF00) | ((argb >> 16) & 0xFF))
}

/// Corner radius in px for icon cells — scales with icon size, matches bar row rounding at 48.
fn selection_radius_px(icon_px: i32) -> i32 {
    let r = (SELECTION_RADIUS_AT_48 * icon_px.max(1) + 24) / 48;
    r.clamp(6, 18)
}

fn cell_accent_rect(x: i32, y: i32, metrics: &Metrics) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + metrics.cell_w - 2,
        bottom: y + metrics.cell_h - 2,
    }
}

/// Translucent wash clipped to a round-rect, then a rounded outline (`FrameRgn`).
fn draw_rounded_accent(hdc: HDC, rect: &RECT, color: COLORREF, radius: i32, fill_alpha: u8) {
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let r = radius.min(w / 2).min(h / 2).max(1);
    unsafe {
        let rgn = CreateRoundRectRgn(rect.left, rect.top, rect.right + 1, rect.bottom + 1, r * 2, r * 2);
        if rgn.0.is_null() {
            return;
        }
        if fill_alpha > 0 {
            let saved = SaveDC(hdc);
            let _ = SelectClipRgn(hdc, Some(rgn));
            let mem = CreateCompatibleDC(Some(hdc));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 1,
                    biHeight: 1,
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
                    let pixel = [
                        ((color.0 >> 16) & 0xFF) as u8,
                        ((color.0 >> 8) & 0xFF) as u8,
                        (color.0 & 0xFF) as u8,
                        0xFF,
                    ];
                    std::ptr::copy_nonoverlapping(pixel.as_ptr(), bits as *mut u8, pixel.len());
                    let old = SelectObject(mem, dib.into());
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: fill_alpha,
                        AlphaFormat: 0,
                    };
                    let _ = AlphaBlend(hdc, rect.left, rect.top, w, h, mem, 0, 0, 1, 1, blend);
                    let _ = SelectObject(mem, old);
                }
                let _ = DeleteObject(dib.into());
            }
            let _ = DeleteDC(mem);
            let _ = RestoreDC(hdc, saved);
        }
        let brush = CreateSolidBrush(color);
        let _ = FrameRgn(hdc, rgn, brush, SELECTION_FRAME_PX, SELECTION_FRAME_PX);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(rgn.into());
    }
}

/// Rubber band stays rectangular (Explorer-like), distinct from rounded cell selection.
fn draw_accent_rect(hdc: HDC, rect: &RECT, color: COLORREF) {
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let mem = CreateCompatibleDC(Some(hdc));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 1,
                biHeight: 1,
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
                let pixel = [
                    ((color.0 >> 16) & 0xFF) as u8,
                    ((color.0 >> 8) & 0xFF) as u8,
                    (color.0 & 0xFF) as u8,
                    0xFF,
                ];
                std::ptr::copy_nonoverlapping(pixel.as_ptr(), bits as *mut u8, pixel.len());
                let old = SelectObject(mem, dib.into());
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: SELECTION_FILL_ALPHA,
                    AlphaFormat: 0,
                };
                let _ = AlphaBlend(hdc, rect.left, rect.top, w, h, mem, 0, 0, 1, 1, blend);
                let _ = SelectObject(mem, old);
            }
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
        let brush = CreateSolidBrush(color);
        let _ = FrameRect(hdc, rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn draw_rubber_band(hdc: HDC, rect: &RECT, color: COLORREF) {
    draw_accent_rect(hdc, rect, color);
}

fn draw_selection(hdc: HDC, x: i32, y: i32, metrics: &Metrics, color: COLORREF) {
    let rect = cell_accent_rect(x, y, metrics);
    draw_rounded_accent(
        hdc,
        &rect,
        color,
        selection_radius_px(metrics.icon),
        SELECTION_FILL_ALPHA,
    );
}

fn draw_hover(hdc: HDC, x: i32, y: i32, metrics: &Metrics, color: COLORREF) {
    let rect = cell_accent_rect(x, y, metrics);
    draw_rounded_accent(
        hdc,
        &rect,
        color,
        selection_radius_px(metrics.icon),
        HOVER_FILL_ALPHA,
    );
}

fn paint_wallpaper_per_monitor(hdc: HDC, ww: i32, wh: i32, pixels: &[u8], fit: WallpaperFit) {
    let virt_x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let virt_y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let monitors = crate::work_area::list_monitor_rects();
    // Target areas in client coords: every monitor, or the whole virtual screen for Span.
    let areas: Vec<(i32, i32, i32, i32)> = if fit == WallpaperFit::Span || monitors.is_empty() {
        let cw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
        let ch = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
        vec![(0, 0, cw, ch)]
    } else {
        monitors
            .iter()
            .map(|mon| {
                (
                    mon.left - virt_x,
                    mon.top - virt_y,
                    (mon.right - mon.left).max(1),
                    (mon.bottom - mon.top).max(1),
                )
            })
            .collect()
    };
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
            // HALFTONE averages on downscale (the default mode drops rows / columns); the
            // result is cached in the wallpaper layer, so the cost is paid once per change.
            let _ = SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
            for (x, y, w, h) in areas {
                if fit == WallpaperFit::Tile {
                    tile_wallpaper(hdc, mem, (x, y, w, h), ww, wh);
                    continue;
                }
                let place = personalization::placement(fit, ww, wh, w, h);
                let (sx, sy, sw, sh) = place.src;
                let (dx, dy, dw, dh) = place.dst;
                let _ = StretchBlt(hdc, x + dx, y + dy, dw, dh, Some(mem), sx, sy, sw, sh, SRCCOPY);
            }
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
    }
}

/// Repeat the unscaled image from the area's top-left, cut off at its right / bottom edge.
fn tile_wallpaper(hdc: HDC, source: HDC, area: (i32, i32, i32, i32), ww: i32, wh: i32) {
    let (x, y, w, h) = area;
    if ww <= 0 || wh <= 0 {
        return;
    }
    let mut ty = 0;
    while ty < h {
        let mut tx = 0;
        while tx < w {
            unsafe {
                let _ = BitBlt(
                    hdc,
                    x + tx,
                    y + ty,
                    ww.min(w - tx),
                    wh.min(h - ty),
                    Some(source),
                    0,
                    0,
                    SRCCOPY,
                );
            }
            tx += ww;
        }
        ty += wh;
    }
}

/// `alpha` < 255 ghosts the icon (a Cut waiting for its paste).
fn draw_item_icon(
    hdc: HDC,
    guard: &mut DesktopState,
    item: &DesktopItem,
    x: i32,
    y: i32,
    alpha: u8,
) {
    let px = guard.metrics.icon;
    let bgra = if let Some(cached) = guard.icon_bgra.get(&item.path) {
        cached.clone()
    } else {
        let Some(rgba) = icons::rgba_from_path(&item.path, px) else {
            return;
        };
        let bgra = rgba_to_bgra_bottom_up(&rgba, px, px);
        guard.icon_bgra.insert(item.path.clone(), bgra.clone());
        bgra
    };
    let w = px;
    let h = px;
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
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let dx = x + (guard.metrics.cell_w - px) / 2;
            let dy = y + ICON_TOP_PX;
            if !AlphaBlend(hdc, dx, dy, w, h, mem, 0, 0, w, h, blend).as_bool() {
                // Fallback if msimg32 unavailable — may show black edges.
                let _ = BitBlt(hdc, dx, dy, w, h, Some(mem), 0, 0, SRCCOPY);
            }
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(mem);
    }
}

/// Icon title: files lose the extension, folders keep their full name («v1.2 release»).
/// Fitting / ellipsis is `draw_label`'s job.
fn display_label(item: &DesktopItem) -> String {
    label_text(&item.name, item.is_dir)
}

/// `display_label` on a bare name.
fn label_text(name: &str, is_dir: bool) -> String {
    if is_dir {
        return name.to_string();
    }
    Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string())
}

/// `WM_DEVICECHANGE`: a USB stick / card plugged in → the Files window at it (AutoPlay is
/// Explorer's). Volume arrival is broadcast to every top-level window — the desktop gets it.
fn on_device_change(wparam: WPARAM, lparam: LPARAM) {
    const DBT_DEVICEARRIVAL: usize = 0x8000;
    const DBT_DEVTYP_VOLUME: u32 = 2;
    /// `DEV_BROADCAST_VOLUME`.
    #[repr(C)]
    struct Volume {
        size: u32,
        device_type: u32,
        reserved: u32,
        unit_mask: u32,
        flags: u16,
    }
    if wparam.0 != DBT_DEVICEARRIVAL || lparam.0 == 0 {
        return;
    }
    let volume = unsafe { &*(lparam.0 as *const Volume) };
    if volume.device_type != DBT_DEVTYP_VOLUME {
        return;
    }
    let drives = crate::removable::drives();
    for i in 0..26u32 {
        if volume.unit_mask & (1 << i) == 0 {
            continue;
        }
        let root = PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char));
        let removable = drives.iter().any(|d| d.ejectable && d.root == root);
        logutil::info(&format!(
            "desktop B3: volume {} arrived removable={removable}",
            root.display()
        ));
        if removable {
            crate::files::open_at(root);
        }
    }
}

const POWER_SHUTDOWN: usize = 1;
const POWER_RESTART: usize = 2;
const POWER_SLEEP: usize = 3;
const POWER_SIGN_OUT: usize = 4;
const POWER_LOCK: usize = 5;
const POWER_HIBERNATE: usize = 6;

/// Alt+F4 on the desktop — Explorer's «Завершення роботи Windows»: the power choices as a
/// menu in the middle of the bar monitor's work area.
fn show_power_menu(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::MF_DEFAULT;
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    // Sleep / Hibernate / Lock as the shutdown settings show them («Електроживлення»).
    let (sleep, hibernate, lock) = crate::power_page::menu_items();
    append_menu_loc(menu, MF_STRING | MF_DEFAULT, POWER_SHUTDOWN, "Завершити роботу", "Shut down");
    append_menu_loc(menu, MF_STRING, POWER_RESTART, "Перезавантажити", "Restart");
    if sleep {
        append_menu_loc(menu, MF_STRING, POWER_SLEEP, "Сон", "Sleep");
    }
    if hibernate {
        append_menu_loc(menu, MF_STRING, POWER_HIBERNATE, "Гібернація", "Hibernate");
    }
    append_menu_loc(menu, MF_SEPARATOR, 0, "", "");
    append_menu_loc(menu, MF_STRING, POWER_SIGN_OUT, "Вийти", "Sign out");
    if lock {
        append_menu_loc(menu, MF_STRING, POWER_LOCK, "Заблокувати", "Lock");
    }
    let mut work = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let at = POINT {
        x: work.left + (work.right - work.left) / 2,
        y: work.top + (work.bottom - work.top) / 3,
    };
    let cmd = crate::shell_ops::track_shell_menu_at(hwnd, menu, None, Some(at)) as usize;
    unsafe {
        let _ = DestroyMenu(menu);
    }
    logutil::info(&format!("desktop B3: Alt+F4 power menu → {cmd}"));
    match cmd {
        POWER_SHUTDOWN => crate::power_page::shutdown(),
        POWER_HIBERNATE => crate::power_page::hibernate(),
        POWER_RESTART => taskbar::open_cmd("shutdown.exe", "/r /t 0"),
        POWER_SIGN_OUT => taskbar::open_cmd("shutdown.exe", "/l"),
        POWER_LOCK => taskbar::open_cmd("rundll32.exe", "user32.dll,LockWorkStation"),
        POWER_SLEEP => crate::power_page::sleep(),
        _ => {}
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

/// `menu_at`: screen point for the popup (keyboard menu); `None` = at the cursor.
fn show_context_menu(
    hwnd: HWND,
    hit: Option<&DesktopItem>,
    at: (i32, i32),
    menu_at: Option<POINT>,
) {
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        let hit_path = hit.map(|i| i.path.clone());
        let (auto_arrange, align_to_grid, icon_px, show_icons) = state()
            .lock()
            .map(|g| {
                (
                    g.auto_arrange,
                    g.align_to_grid,
                    g.metrics.icon,
                    g.show_desktop_icons,
                )
            })
            .unwrap_or((false, false, DEFAULT_ICON_PX, true));

        let folder = desktop_folder().unwrap_or_else(|| PathBuf::from("shell:Desktop"));
        let selected: Vec<PathBuf> = state()
            .lock()
            .ok()
            .map(|g| g.selected.iter().cloned().collect())
            .unwrap_or_default();
        // Item menu only for a right-clicked icon: the whole selection when the hit is part
        // of it, else the hit alone. No hit → folder background menu (F3.2).
        let shell_items: Vec<PathBuf> = match hit_path.as_ref() {
            Some(path) if selected.contains(path) => selected,
            Some(path) => vec![path.clone()],
            None => Vec::new(),
        };

        let shell_ctx =
            crate::shell_ops::fill_shell_context_menu(hwnd, menu, &folder, &shell_items);
        let shell_ok = shell_ctx.is_some();
        if !shell_ok {
            // Fallback: minimal custom verbs when IContextMenu fails.
            if let Some(item) = hit {
                append_menu_loc(menu, MF_STRING, CMD_OPEN as usize, "Відкрити", "Open");
                if !is_shell_namespace_item(item) {
                    append_menu_loc(menu, MF_STRING, CMD_RENAME as usize, "Перейменувати", "Rename");
                    append_menu_loc(menu, MF_STRING, CMD_DELETE as usize, "Видалити", "Delete");
                }
                append_menu_loc(
                    menu,
                    MF_STRING,
                    CMD_PROPERTIES as usize,
                    "Властивості",
                    "Properties",
                );
            }
            // Background Paste is ensured below via `plan_background_paste` (shell or LiteShell).
        }
        let labels = if shell_ok {
            crate::shell_ops::menu_labels(menu)
        } else {
            Vec::new()
        };
        // Shell items LiteShell answers itself: `(shell id, LiteShell command)`.
        let mut reroute: Vec<(u32, u32)> = Vec::new();
        if hit.is_none() {
            // Refresh / Sort / Align / settings are background-only — never on an icon (F3.2).
            let (skip, dupes) = background_dedupe(&labels);
            reroute = dupes;
            // Sole-shell: shell Paste is often missing or dead — always own it (like Rename).
            match plan_background_paste(&labels) {
                PasteMenuPlan::Reroute(id) => reroute.push((id, CMD_PASTE)),
                PasteMenuPlan::Append => {
                    let paste_flags = if clipboard_has_files() {
                        MF_STRING
                    } else {
                        MF_STRING | MF_GRAYED
                    };
                    append_menu_loc(menu, paste_flags, CMD_PASTE as usize, "Вставити", "Paste");
                }
            }
            append_background_items(
                menu,
                auto_arrange,
                align_to_grid,
                icon_px,
                show_icons,
                &skip,
            );
            // New / Paste results land on the clicked cell (F4.2).
            set_pending_place(Some(at));
        } else if shell_ok && hit_path.as_ref().is_some_and(|path| !is_shell_namespace_path(path)) {
            // F4.4: without a DefView the shell's own Rename has nothing to put into edit
            // mode (and is usually absent — only PowerRename shows). Always end up with one
            // working Rename: take over the shell's item, or add ours. In a multi-selection
            // it renames the right-clicked icon only (L1, Explorer parity).
            match labels
                .iter()
                .find(|label| label.id != u32::MAX && is_rename_label(&label.text))
            {
                Some(label) => reroute.push((label.id, CMD_RENAME)),
                None => insert_rename_item(menu, &labels),
            }
        }
        // A folder icon: «Відкрити» / «… в новому вікні» go to Files, not to Explorer.
        let folder_like = hit.is_some_and(|item| {
            item.path.is_dir() || item.path.to_string_lossy().eq_ignore_ascii_case(SHELL_THIS_PC)
        });
        if folder_like && crate::files::own_folder_windows() {
            reroute.extend(reroute_folder_open(&labels));
        }
        // «Цей комп'ютер» / «Мережа»: the shell's Properties asks Explorer (nothing opens in
        // sole-shell) — LiteShell's «Система» / «Мережеві підключення» instead.
        let own_properties = hit.is_some_and(|item| {
            let p = item.path.to_string_lossy();
            // The bin's own sheet is Windows' too: LiteShell's «Кошик» page has its settings.
            p.eq_ignore_ascii_case(SHELL_THIS_PC) || p.eq_ignore_ascii_case(SHELL_NETWORK) || p.eq_ignore_ascii_case(SHELL_RECYCLE_BIN)
        });
        if own_properties {
            if let Some(label) = labels.iter().find(|l| l.id != u32::MAX && (l.text == "властивості" || l.text == "properties")) {
                reroute.push((label.id, CMD_PROPERTIES));
            }
        }
        // One file (not a folder, program or namespace icon): LiteShell's picker.
        let open_with_target = match (hit, shell_items.as_slice()) {
            (Some(_), [path]) if path.is_file() && !pinnable_path(path) => Some(path.clone()),
            _ => None,
        };
        // In place of the shell's cascade (its «Вибрати іншу програму» is dead), else added.
        if open_with_target.is_some()
            && !crate::shell_ops::replace_open_with_submenu(menu, CMD_OPEN_WITH)
        {
            append_menu_loc(
                menu,
                MF_STRING,
                CMD_OPEN_WITH as usize,
                "Відкрити за допомогою…",
                "Open with…",
            );
        }
        // I3: LiteShell Pin / Unpin for a single shortcut or exe (never a namespace icon).
        let pin_target = match (hit, shell_items.as_slice()) {
            (Some(_), [path]) if pinnable_path(path) => Some(path.to_string_lossy().into_owned()),
            _ => None,
        };
        if let Some(path) = pin_target.as_ref() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if crate::pins::is_pinned(&crate::pins::load_user_pins(), path) {
                append_menu_loc(
                    menu,
                    MF_STRING,
                    CMD_PIN as usize,
                    "Відкріпити з панелі",
                    "Unpin from taskbar",
                );
            } else {
                append_menu_loc(
                    menu,
                    MF_STRING,
                    CMD_PIN as usize,
                    "Закріпити на панелі",
                    "Pin to taskbar",
                );
            }
        }

        let picked = crate::shell_ops::track_shell_menu_at(hwnd, menu, shell_ctx.as_ref(), menu_at);
        let cmd = reroute
            .iter()
            .find(|(shell_id, _)| *shell_id == picked)
            .map_or(picked, |(_, ours)| *ours);
        let shell_cmd = cmd >= crate::shell_ops::SHELL_CMD_FIRST;
        if hit.is_none()
            && !shell_cmd
            && !matches!(cmd, CMD_PASTE | CMD_NEW_FOLDER | CMD_NEW_SHORTCUT)
        {
            // Cancelled or a non-creating verb — nothing will arrive for the click point.
            set_pending_place(None);
        }
        if shell_cmd {
            if let Some(ctx) = shell_ctx.as_ref() {
                crate::shell_ops::invoke_shell_command(
                    ctx,
                    hwnd,
                    cmd - crate::shell_ops::SHELL_CMD_FIRST,
                );
            }
        }
        let _ = DestroyMenu(menu);
        if shell_cmd {
            // New / Paste / Delete done synchronously show up now; the rest on a sync tick.
            refresh_content(true);
            return;
        }
        if cmd == 0 {
            return;
        }
        match cmd {
            CMD_OPEN | CMD_NEW_WINDOW => {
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
                let paths: Vec<PathBuf> = paths
                    .into_iter()
                    .filter(|p| !is_shell_namespace_path(p))
                    .collect();
                delete_items(hwnd, &paths, false, true);
            }
            CMD_RENAME => {
                if let Some(path) = hit_path.as_ref() {
                    rename_item(hwnd, path);
                }
            }
            CMD_OPEN_WITH => {
                if let Some(path) = open_with_target.as_ref() {
                    crate::open_with::show_picker(path);
                }
            }
            CMD_PROPERTIES => {
                if let Some(path) = hit_path.as_ref() {
                    crate::shell_ops::show_properties(path);
                }
            }
            CMD_PIN => {
                if let Some(path) = pin_target {
                    let title = Path::new(&path)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    logutil::info(&format!("desktop I3: pin toggle from ПКМ {path}"));
                    crate::pins::request(crate::pins::PinRequest::Toggle { path, title });
                }
            }
            _ => handle_command(cmd),
        }
    }
}

/// What the Files window does with a pick of its menu (`show_folder_menu`): the verbs it
/// answers itself (so Ctrl+Z can take them back) come back to it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FolderMenuPick {
    /// Cancelled.
    Nothing,
    /// The shell (or LiteShell here) did it: read the folder again.
    Done,
    Paste,
    Rename(PathBuf),
    NewFolder,
    Refresh,
    /// A folder's «Відкрити»: go into it.
    Enter(PathBuf),
    /// A folder's «Відкрити в новому вікні».
    NewWindow(PathBuf),
}

/// The desktop's menu for a folder window (Files): the shell's `IContextMenu` with the
/// same LiteShell fixes — junk verbs gone, a working Rename / Paste / «Відкрити за
/// допомогою…», Pin for programs — and on the background «Оновити» and «Нова тека» in
/// place of the desktop's view / sort items. One menu for the whole shell until LiteShell
/// draws its own.
pub(crate) fn show_folder_menu(owner: HWND, folder: &Path, items: &[PathBuf]) -> FolderMenuPick {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return FolderMenuPick::Nothing;
        };
        let shell_ctx = crate::shell_ops::fill_shell_context_menu(owner, menu, folder, items);
        let labels = if shell_ctx.is_some() {
            crate::shell_ops::menu_labels(menu)
        } else {
            Vec::new()
        };
        let mut reroute: Vec<(u32, u32)> = Vec::new();
        let first = items.first().cloned();
        if items.is_empty() {
            let (skip, dupes) = background_dedupe(&labels);
            reroute.extend(dupes.into_iter().filter(|(_, ours)| *ours == CMD_REFRESH));
            match plan_background_paste(&labels) {
                PasteMenuPlan::Reroute(id) => reroute.push((id, CMD_PASTE)),
                PasteMenuPlan::Append => {
                    let flags = if clipboard_has_files() { MF_STRING } else { MF_STRING | MF_GRAYED };
                    append_menu_loc(menu, flags, CMD_PASTE as usize, "Вставити", "Paste");
                }
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if !skip.refresh {
                append_menu_loc(menu, MF_STRING, CMD_REFRESH as usize, "Оновити", "Refresh");
            }
            append_menu_loc(menu, MF_STRING, CMD_NEW_FOLDER as usize, "Нова тека", "New folder");
        } else if shell_ctx.is_none() {
            append_menu_loc(menu, MF_STRING, CMD_OPEN as usize, "Відкрити", "Open");
            append_menu_loc(menu, MF_STRING, CMD_RENAME as usize, "Перейменувати", "Rename");
            append_menu_loc(menu, MF_STRING, CMD_DELETE as usize, "Видалити", "Delete");
            append_menu_loc(menu, MF_STRING, CMD_PROPERTIES as usize, "Властивості", "Properties");
        } else if first.as_ref().is_some_and(|path| !is_shell_namespace_path(path)) {
            match labels
                .iter()
                .find(|label| label.id != u32::MAX && is_rename_label(&label.text))
            {
                Some(label) => reroute.push((label.id, CMD_RENAME)),
                None => insert_rename_item(menu, &labels),
            }
        }
        if matches!(items, [path] if path.is_dir()) {
            reroute.extend(reroute_folder_open(&labels));
        }
        let open_with_target = match items {
            [path] if path.is_file() && !pinnable_path(path) => Some(path.clone()),
            _ => None,
        };
        if open_with_target.is_some()
            && !crate::shell_ops::replace_open_with_submenu(menu, CMD_OPEN_WITH)
        {
            append_menu_loc(menu, MF_STRING, CMD_OPEN_WITH as usize, "Відкрити за допомогою…", "Open with…");
        }
        let pin_target = match items {
            [path] if pinnable_path(path) => Some(path.to_string_lossy().into_owned()),
            _ => None,
        };
        if let Some(path) = pin_target.as_ref() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let (uk, en) = if crate::pins::is_pinned(&crate::pins::load_user_pins(), path) {
                ("Відкріпити з панелі", "Unpin from taskbar")
            } else {
                ("Закріпити на панелі", "Pin to taskbar")
            };
            append_menu_loc(menu, MF_STRING, CMD_PIN as usize, uk, en);
        }

        let picked = crate::shell_ops::track_shell_menu_at(owner, menu, shell_ctx.as_ref(), None);
        let cmd = reroute
            .iter()
            .find(|(shell_id, _)| *shell_id == picked)
            .map_or(picked, |(_, ours)| *ours);
        if cmd >= crate::shell_ops::SHELL_CMD_FIRST {
            if let Some(ctx) = shell_ctx.as_ref() {
                crate::shell_ops::invoke_shell_command(ctx, owner, cmd - crate::shell_ops::SHELL_CMD_FIRST);
            }
            let _ = DestroyMenu(menu);
            return FolderMenuPick::Done;
        }
        let _ = DestroyMenu(menu);
        match cmd {
            0 => FolderMenuPick::Nothing,
            CMD_PASTE => FolderMenuPick::Paste,
            CMD_NEW_FOLDER => FolderMenuPick::NewFolder,
            CMD_REFRESH => FolderMenuPick::Refresh,
            CMD_RENAME => first.map_or(FolderMenuPick::Nothing, FolderMenuPick::Rename),
            CMD_OPEN => match first {
                Some(path) if path.is_dir() => FolderMenuPick::Enter(path),
                Some(path) => {
                    crate::files::open_path(&path);
                    FolderMenuPick::Nothing
                }
                None => FolderMenuPick::Nothing,
            },
            CMD_NEW_WINDOW => first.map_or(FolderMenuPick::Nothing, FolderMenuPick::NewWindow),
            CMD_DELETE => {
                delete_items(owner, items, false, true);
                FolderMenuPick::Done
            }
            CMD_PROPERTIES => {
                if let Some(path) = first {
                    crate::shell_ops::show_properties(&path);
                }
                FolderMenuPick::Nothing
            }
            CMD_OPEN_WITH => {
                if let Some(path) = open_with_target.as_ref() {
                    crate::open_with::show_picker(path);
                }
                FolderMenuPick::Nothing
            }
            CMD_PIN => {
                if let Some(path) = pin_target {
                    let title = Path::new(&path)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    crate::pins::request(crate::pins::PinRequest::Toggle { path, title });
                }
                FolderMenuPick::Nothing
            }
            _ => FolderMenuPick::Nothing,
        }
    }
}

/// Exact Rename — not «PowerRename» / «Rename with …».
fn is_rename_label(text: &str) -> bool {
    text == "перейменувати" || text == "rename"
}

/// Exact Paste — not «Paste shortcut» / «Insert».
fn is_paste_label(text: &str) -> bool {
    text == "вставити" || text == "paste"
}

/// Whether the background menu already has Paste, and whether LiteShell should own it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PasteMenuPlan {
    /// Shell listed Paste — reroute that id to `CMD_PASTE`.
    Reroute(u32),
    /// No Paste — append our own (caller sets grayed flags).
    Append,
}

fn plan_background_paste(labels: &[crate::shell_ops::MenuLabel]) -> PasteMenuPlan {
    match labels
        .iter()
        .find(|label| label.id != u32::MAX && is_paste_label(&label.text))
    {
        Some(label) => PasteMenuPlan::Reroute(label.id),
        None => PasteMenuPlan::Append,
    }
}

/// LiteShell Rename for an icon: right above the shell's Properties, else at the end.
fn insert_rename_item(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    labels: &[crate::shell_ops::MenuLabel],
) {
    let text = loc::wide("Перейменувати", "Rename");
    let before = labels
        .iter()
        .rposition(|label| label.text == "властивості" || label.text == "properties");
    unsafe {
        match before {
            Some(pos) => {
                let _ = InsertMenuW(
                    menu,
                    pos as u32,
                    MF_BYPOSITION | MF_STRING,
                    CMD_RENAME as usize,
                    PCWSTR(text.as_ptr()),
                );
            }
            None => {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, CMD_RENAME as usize, PCWSTR(text.as_ptr()));
            }
        }
    }
}

/// LiteShell background verbs the shell menu already carries (F4.5).
#[derive(Default)]
struct BackgroundSkip {
    refresh: bool,
    display: bool,
    personalize: bool,
    system: bool,
}

fn label_has_word(text: &str, prefixes: &[&str]) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| prefixes.iter().any(|prefix| word.starts_with(prefix)))
}

/// Which LiteShell background verbs duplicate shell items, plus `(shell id, LiteShell
/// command)` pairs for the duplicates LiteShell must answer itself: the shell's Refresh
/// has no DefView to refresh and its Display / Personalize go through `ms-settings:`,
/// which is dead in sole-shell. Matching is by whole-word prefix so «Підсистема …» is
/// not taken for «Система».
fn background_dedupe(labels: &[crate::shell_ops::MenuLabel]) -> (BackgroundSkip, Vec<(u32, u32)>) {
    let mut skip = BackgroundSkip::default();
    let mut reroute = Vec::new();
    for label in labels {
        let text = label.text.as_str();
        let ours = if text == "оновити" || text == "refresh" {
            skip.refresh = true;
            Some(CMD_REFRESH)
        } else if label_has_word(text, &["екран", "display"]) {
            skip.display = true;
            Some(CMD_DISPLAY)
        } else if label_has_word(text, &["персоналіз", "personali"]) {
            skip.personalize = true;
            Some(CMD_PERSONALIZE)
        } else if label_has_word(text, &["систем", "system"]) {
            // Unknown target — leave the shell item as is, just do not add a second one.
            skip.system = true;
            None
        } else {
            None
        };
        if let Some(ours) = ours {
            if label.id != u32::MAX && label.id >= crate::shell_ops::SHELL_CMD_FIRST {
                reroute.push((label.id, ours));
            }
        }
    }
    (skip, reroute)
}

/// LiteShell-only verbs of the desktop **background** menu (ids `< SHELL_CMD_FIRST`).
/// View / Sort by / Refresh belong to Explorer's DefView, not to the folder background
/// IContextMenu, so the shell menu normally lacks them (E6); whatever it does carry is
/// left out via `skip` (F4.5).
fn append_background_items(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    auto_arrange: bool,
    align_to_grid: bool,
    icon_px: i32,
    show_icons: bool,
    skip: &BackgroundSkip,
) {
    unsafe {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        append_view_submenu(menu, icon_px, show_icons);
        if !skip.refresh {
            append_menu_loc(menu, MF_STRING, CMD_REFRESH as usize, "Оновити", "Refresh");
        }
        append_sort_submenu(menu, auto_arrange);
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
        // Guaranteed settings entry points (sole-shell; shell menu may omit them).
        if skip.display && skip.personalize && skip.system {
            return;
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        if !skip.display {
            append_menu_loc(
                menu,
                MF_STRING,
                CMD_DISPLAY as usize,
                "Параметри екрана",
                "Display settings",
            );
        }
        if !skip.personalize {
            append_menu_loc(
                menu,
                MF_STRING,
                CMD_PERSONALIZE as usize,
                "Персоналізація",
                "Personalize",
            );
        }
        if !skip.system {
            append_menu_loc(menu, MF_STRING, CMD_SYSTEM as usize, "Система", "System");
        }
    }
}

/// «Вигляд» cascade: Large / Medium / Small presets, radio mark on the current size (H1).
/// A size in between (Ctrl+wheel, Personalize slider) gets its own disabled, marked
/// «Власний (N px)» row (H4). Plus «Показати значки робочого столу» (J2).
/// The submenu is owned by `menu` and goes away with it.
fn append_view_submenu(
    menu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    icon_px: i32,
    show_icons: bool,
) {
    const LABELS: [(&str, &str); 3] = [
        ("Дрібні значки", "Small icons"),
        ("Звичайні значки", "Medium icons"),
        ("Великі значки", "Large icons"),
    ];
    unsafe {
        let Ok(view) = CreatePopupMenu() else {
            return;
        };
        // Explorer order: largest first.
        for (index, (uk, en)) in LABELS.iter().enumerate().rev() {
            append_menu_loc(view, MF_STRING, CMD_VIEW_FIRST as usize + index, uk, en);
        }
        let checked = match ICON_SIZES.iter().position(|size| *size == icon_px) {
            Some(index) => CMD_VIEW_FIRST + index as u32,
            None => {
                let text = loc::owned(
                    format!("Власний ({icon_px} px)"),
                    format!("Custom ({icon_px} px)"),
                );
                let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = AppendMenuW(
                    view,
                    MF_STRING | MF_GRAYED,
                    CMD_VIEW_CUSTOM as usize,
                    PCWSTR(text.as_ptr()),
                );
                CMD_VIEW_CUSTOM
            }
        };
        let _ = CheckMenuRadioItem(view, CMD_VIEW_FIRST, CMD_VIEW_CUSTOM, checked, MF_BYCOMMAND.0);
        let _ = AppendMenuW(view, MF_SEPARATOR, 0, PCWSTR::null());
        let show_flags = if show_icons {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_menu_loc(
            view,
            show_flags,
            CMD_SHOW_ICONS as usize,
            "Показати значки робочого столу",
            "Show desktop icons",
        );
        let hidden_flags = if SHOW_HIDDEN.load(Ordering::Relaxed) {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_menu_loc(
            view,
            hidden_flags,
            CMD_SHOW_HIDDEN as usize,
            "Приховані елементи",
            "Hidden items",
        );
        let widget_flags = if state().lock().map(|g| g.show_widgets).unwrap_or(false) {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        };
        append_menu_loc(
            view,
            widget_flags,
            CMD_SHOW_WIDGETS as usize,
            "Віджети (годинник, ЦП, пам'ять, мережа)",
            "Widgets (clock, CPU, memory, network)",
        );
        let text = loc::wide("Вигляд", "View");
        if AppendMenuW(menu, MF_POPUP, view.0 as usize, PCWSTR(text.as_ptr())).is_err() {
            let _ = DestroyMenu(view);
        }
    }
}

/// «Сортувати за» cascade: Name / Size / Type / Date (J2). Grey when Auto arrange is on.
fn append_sort_submenu(menu: windows::Win32::UI::WindowsAndMessaging::HMENU, auto_arrange: bool) {
    const ROWS: [(u32, &str, &str); 4] = [
        (CMD_SORT_NAME, "Імʼям", "Name"),
        (CMD_SORT_SIZE, "Розміром", "Size"),
        (CMD_SORT_TYPE, "Типом", "Type"),
        (CMD_SORT_DATE, "Датою змінення", "Date modified"),
    ];
    unsafe {
        let Ok(sort) = CreatePopupMenu() else {
            return;
        };
        let flags = if auto_arrange {
            MF_STRING | MF_GRAYED
        } else {
            MF_STRING
        };
        for (cmd, uk, en) in ROWS {
            append_menu_loc(sort, flags, cmd as usize, uk, en);
        }
        let text = loc::wide("Сортувати за", "Sort by");
        let popup_flags = if auto_arrange {
            MF_POPUP | MF_GRAYED
        } else {
            MF_POPUP
        };
        if AppendMenuW(menu, popup_flags, sort.0 as usize, PCWSTR(text.as_ptr())).is_err() {
            let _ = DestroyMenu(sort);
        }
    }
}

fn handle_command(cmd: u32) {
    match cmd {
        CMD_VIEW_FIRST..=CMD_VIEW_LAST => {
            // A preset wins over a wheel request still waiting for its timer.
            PENDING_ICON_PX.store(0, Ordering::Relaxed);
            set_icon_size(ICON_SIZES[(cmd - CMD_VIEW_FIRST) as usize]);
        }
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
        CMD_SORT_NAME => sort_icons(SortKey::Name),
        CMD_SORT_SIZE => sort_icons(SortKey::Size),
        CMD_SORT_TYPE => sort_icons(SortKey::Type),
        CMD_SORT_DATE => sort_icons(SortKey::Date),
        CMD_SHOW_ICONS => toggle_show_desktop_icons(),
        CMD_SHOW_HIDDEN => toggle_show_hidden_files(),
        CMD_SHOW_WIDGETS => toggle_show_widgets(),
        CMD_DISPLAY => crate::shell_ops::open_display_settings(),
        CMD_PERSONALIZE => crate::shell_ops::open_personalization_settings(),
        CMD_SYSTEM => crate::shell_ops::open_system_settings(),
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
    unsafe {
        IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok()
            || IsClipboardFormatAvailable(file_descriptor_format() as u32).is_ok()
    }
}

/// `CFSTR_FILEDESCRIPTORW` — virtual files (an RDP session's clipboard has no `CF_HDROP`).
fn file_descriptor_format() -> u16 {
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::UI::Shell::CFSTR_FILEDESCRIPTORW;
    unsafe { RegisterClipboardFormatW(CFSTR_FILEDESCRIPTORW) as u16 }
}

fn paste_clipboard_files() {
    if let Some(root) = desktop_folder() {
        paste_clipboard_into(&root);
    }
}

/// Explorer's Ctrl+V into `folder` (the desktop, a Files folder): a Cut moves and empties
/// the clipboard, a Copy copies (a name collision gets the OS « - копія»); RDP virtual files
/// are staged in %TEMP% first.
pub(crate) fn paste_clipboard_into(folder: &Path) {
    // OLE first: it carries `Preferred DropEffect`, so a Cut moves (Explorer parity).
    if let Some((paths, cut)) = crate::shell_clipboard::get_files() {
        if cut {
            if move_paths_into(folder, &paths) {
                // Explorer empties the clipboard after pasting cut files.
                crate::shell_clipboard::clear();
            }
        } else {
            copy_paths_into(folder, &paths, "paste");
        }
        return;
    }
    if let Some(paths) = read_clipboard_hdrop_paths().filter(|p| !p.is_empty()) {
        copy_paths_into(folder, &paths, "paste");
        return;
    }
    // No CF_HDROP (RDP): stage the virtual files in %TEMP%, then copy like real ones.
    match stage_clipboard_virtual_files() {
        Some((staging, paths)) => {
            if paths.is_empty() {
                logutil::info("desktop B3: Paste — virtual files gave no content");
            } else {
                copy_paths_into(folder, &paths, "paste (virtual)");
            }
            let _ = std::fs::remove_dir_all(&staging);
        }
        None => logutil::info(
            "desktop B3: Paste — clipboard has no CF_HDROP / FileGroupDescriptorW files",
        ),
    }
}

fn on_drop_files(hwnd: HWND, hdrop: HDROP) {
    let paths = read_hdrop_paths(hdrop);
    let mut pt = POINT::default();
    unsafe {
        // Client coords of the drop — new icons land there (F4.2).
        let _ = DragQueryPoint(hdrop, &mut pt);
        DragFinish(hdrop);
    }
    if paths.is_empty() {
        return;
    }
    // Dropped on «Кошик» — recycle instead of copying (Explorer parity).
    let on_recycle_bin = item_at(pt.x, pt.y).is_some_and(|item| {
        item.path
            .to_string_lossy()
            .eq_ignore_ascii_case(SHELL_RECYCLE_BIN)
    });
    if on_recycle_bin {
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !is_shell_namespace_path(p))
            .collect();
        logutil::info(&format!(
            "desktop B3: drop on Recycle Bin — {} item(s)",
            paths.len()
        ));
        delete_items(hwnd, &paths, false, true);
        return;
    }
    set_pending_place(Some((pt.x, pt.y)));
    if let Some(root) = desktop_folder() {
        copy_paths_into(&root, &paths, "drop");
    }
    set_pending_place(None);
}

/// Double-null-terminated path list for `SHFileOperationW`.
fn shell_path_list(paths: &[PathBuf]) -> Vec<u16> {
    let mut list: Vec<u16> = Vec::new();
    for path in paths {
        list.extend(path.as_os_str().encode_wide());
        list.push(0);
    }
    list.push(0);
    list
}

/// Copy `paths` into `root` with the shell's own engine: a name collision — a copy within
/// that folder included — gets the OS « - копія» name, and the copy can be undone.
fn copy_paths_into(root: &Path, paths: &[PathBuf], via: &str) {
    use windows::Win32::UI::Shell::FO_COPY;
    let sources: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
    transfer_onto_desktop(&sources, root, FO_COPY, via);
}

/// Paste after Cut: move `paths` into `root`. Items already there stay put (a
/// cut + paste in place is a no-op, as in Explorer). True when nothing was aborted — the
/// clipboard may then be emptied.
fn move_paths_into(root: &Path, paths: &[PathBuf]) -> bool {
    use windows::Win32::UI::Shell::FO_MOVE;
    let sources: Vec<PathBuf> = paths
        .iter()
        .filter(|p| p.exists() && !p.parent().is_some_and(|parent| same_dir(parent, root)))
        .cloned()
        .collect();
    if sources.is_empty() {
        logutil::info("desktop B3: paste (move) — nothing to move, already in that folder");
        return true;
    }
    transfer_onto_desktop(&sources, root, FO_MOVE, "paste (move)")
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a.as_os_str()
        .to_string_lossy()
        .trim_end_matches('\\')
        .eq_ignore_ascii_case(b.as_os_str().to_string_lossy().trim_end_matches('\\'))
}

/// `SHFileOperationW` copy / move of `sources` into `root`; true when it succeeded and
/// nothing was aborted or skipped. A name already taken there is asked about first
/// (LiteShell's «Replace / Keep both / Skip», `file_conflict`); the planned items then go
/// in one operation with their exact destinations.
fn transfer_onto_desktop(
    sources: &[PathBuf],
    root: &Path,
    func: u32,
    via: &str,
) -> bool {
    use windows::core::BOOL;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FO_MOVE, FOF_ALLOWUNDO, FOF_MULTIDESTFILES, FOF_NOCONFIRMATION,
        FOF_NOCONFIRMMKDIR, SHFILEOPSTRUCTW,
    };
    if sources.is_empty() {
        return false;
    }
    // The Files host has no desktop window: the prompt goes over the window pasted into.
    let owner = hwnd()
        .or_else(|| Some(unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() }))
        .filter(|h| !h.0.is_null());
    let mut asked = false;
    let plan = crate::file_conflict::plan(sources, root, &mut |conflict| {
        asked = true;
        ask_conflict(owner, conflict)
    });
    let Some(plan) = plan else {
        logutil::info(&format!("desktop B3: {via} → {} cancelled at a name collision", root.display()));
        return false;
    };
    let skipped = asked && plan.pairs.len() < sources.len();
    if plan.pairs.is_empty() {
        logutil::info(&format!("desktop B3: {via} → {} — everything skipped", root.display()));
        return false;
    }
    if !plan.recycle.is_empty() {
        delete_items(owner.unwrap_or_default(), &plan.recycle, false, false);
        if plan.recycle.iter().any(|p| p.exists()) {
            logutil::info("desktop B3: replace — the old item did not go; transfer stopped");
            refresh_content(true);
            return false;
        }
    }
    let (froms, tos): (Vec<PathBuf>, Vec<PathBuf>) = plan.pairs.iter().cloned().unzip();
    let mut from = shell_path_list(&froms);
    let mut to = shell_path_list(&tos);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner.unwrap_or_default(),
        wFunc: func,
        pFrom: PCWSTR(from.as_mut_ptr()),
        pTo: PCWSTR(to.as_mut_ptr()),
        // Every collision is answered already: an overwrite here is one asked for.
        fFlags: FOF_MULTIDESTFILES.0 as u16
            | FOF_NOCONFIRMATION.0 as u16
            | FOF_ALLOWUNDO.0 as u16
            | FOF_NOCONFIRMMKDIR.0 as u16,
        fAnyOperationsAborted: BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let result = unsafe { SHFileOperationW(&mut op) };
    let ok = result == 0 && !op.fAnyOperationsAborted.as_bool();
    // A move merged item by item leaves the source folders behind, empty.
    if ok && func == FO_MOVE {
        for dir in plan.merged.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
    logutil::info(&format!(
        "desktop B3: {via} {} item(s) → {} pairs={} recycled={} merged={} code={result} aborted={}",
        sources.len(),
        root.display(),
        plan.pairs.len(),
        plan.recycle.len(),
        plan.merged.len(),
        op.fAnyOperationsAborted.as_bool()
    ));
    // A cancelled / failed batch may still have copied some of the items.
    refresh_content(true);
    ok && !skipped
}

/// LiteShell's «the name is taken» window for one collision of a paste / drop.
fn ask_conflict(owner: Option<HWND>, conflict: &crate::file_conflict::Conflict) -> crate::file_conflict::Answer {
    use crate::file_conflict::{Answer, Choice};
    let name = |p: &Path| {
        crate::shell_ops::elide_name(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
    };
    let folder = conflict.dst.parent().map(name).unwrap_or_default();
    let item = name(conflict.dst);
    let about = |p: &Path| {
        let meta = std::fs::metadata(p).ok();
        let when = meta.as_ref().and_then(|m| m.modified().ok()).map(crate::files::time_label).unwrap_or_default();
        match meta {
            Some(m) if m.is_file() => format!("{}, {when}", crate::files::size_label(m.len())),
            _ => when,
        }
    };
    let dst_dir = conflict.dst.is_dir();
    let message = if conflict.folders {
        loc::owned(
            format!("У «{folder}» уже є тека «{item}».\n\nНаявна: {}\nНова: {}", about(conflict.dst), about(conflict.src)),
            format!("'{folder}' already has a folder '{item}'.\n\nExisting: {}\nNew: {}", about(conflict.dst), about(conflict.src)),
        )
    } else {
        let what = if dst_dir { loc::t("тека", "a folder") } else { loc::t("файл", "a file") };
        loc::owned(
            format!("У «{folder}» уже є {what} «{item}».\n\nНаявний: {}\nНовий: {}", about(conflict.dst), about(conflict.src)),
            format!("'{folder}' already has {what} '{item}'.\n\nExisting: {}\nNew: {}", about(conflict.dst), about(conflict.src)),
        )
    };
    let (choices, labels): (Vec<Choice>, Vec<&str>) = if conflict.folders {
        [
            (Choice::Merge, loc::t("Об'єднати теки", "Merge the folders")),
            (Choice::Replace, loc::t("Замінити повністю (стара — в Кошик)", "Replace entirely (old one to the Recycle Bin)")),
            (Choice::KeepBoth, loc::t("Зберегти обидві", "Keep both")),
            (Choice::Skip, loc::t("Пропустити", "Skip")),
        ]
        .into_iter()
        .unzip()
    } else {
        let replace = if dst_dir || conflict.src.is_dir() {
            loc::t("Замінити (наявне — в Кошик)", "Replace (the existing one to the Recycle Bin)")
        } else {
            loc::t("Замінити", "Replace")
        };
        [
            (Choice::Replace, replace),
            (Choice::KeepBoth, loc::t("Зберегти обидва", "Keep both")),
            (Choice::Skip, loc::t("Пропустити", "Skip")),
        ]
        .into_iter()
        .unzip()
    };
    let mut buttons = labels;
    buttons.push(loc::t("Скасувати", "Cancel"));
    let all = if conflict.folders {
        loc::t("Так само для решти тек", "The same for the other folders")
    } else {
        loc::t("Так само для решти файлів", "The same for the other files")
    };
    let title = loc::t("Таке ім'я вже є", "The name is taken");
    match crate::shell_ops::choose_owned(owner, &message, title, &buttons, Some(all)) {
        Some((i, all)) if i < choices.len() => Answer::Pick { choice: choices[i], all },
        _ => Answer::Cancel,
    }
}

/// One entry of a clipboard `FILEGROUPDESCRIPTORW`.
#[derive(Debug, PartialEq, Eq)]
struct VirtualFile {
    name: String,
    is_dir: bool,
    /// Byte length when the source declared it (`FD_FILESIZE`).
    size: Option<u64>,
}

const FD_ATTRIBUTES: u32 = 0x0004;
const FD_FILESIZE: u32 = 0x0040;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;

/// Parse the bytes of a `FILEGROUPDESCRIPTORW`; entries past the end of the block are dropped.
fn parse_file_group_descriptor(bytes: &[u8]) -> Vec<VirtualFile> {
    use windows::Win32::UI::Shell::FILEDESCRIPTORW;
    const HEADER: usize = std::mem::size_of::<u32>();
    let entry = std::mem::size_of::<FILEDESCRIPTORW>();
    let Some(count) = bytes.get(..HEADER) else {
        return Vec::new();
    };
    let count = u32::from_le_bytes([count[0], count[1], count[2], count[3]]) as usize;
    let mut files = Vec::new();
    for index in 0..count.min((bytes.len() - HEADER) / entry) {
        let chunk = &bytes[HEADER + index * entry..][..entry];
        // SAFETY: `chunk` is exactly one FILEDESCRIPTORW of plain integers.
        let desc: FILEDESCRIPTORW =
            unsafe { std::ptr::read_unaligned(chunk.as_ptr() as *const FILEDESCRIPTORW) };
        let (flags, attributes) = (desc.dwFlags, desc.dwFileAttributes);
        let (high, low) = (desc.nFileSizeHigh, desc.nFileSizeLow);
        let wide = desc.cFileName;
        let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        files.push(VirtualFile {
            name: String::from_utf16_lossy(&wide[..end]),
            is_dir: flags & FD_ATTRIBUTES != 0 && attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            size: (flags & FD_FILESIZE != 0).then(|| (high as u64) << 32 | low as u64),
        });
    }
    files
}

/// Where a virtual file goes inside the staging folder. The name comes from the other
/// side of the clipboard (an RDP peer), so anything that could leave the folder is `None`.
fn virtual_file_rel_path(name: &str) -> Option<PathBuf> {
    let mut rel = PathBuf::new();
    for part in name.split(['\\', '/']) {
        let bad_char = |c: char| c.is_control() || r#":*?"<>|"#.contains(c);
        if part.is_empty() || part.ends_with(['.', ' ']) || part.chars().any(bad_char) {
            return None;
        }
        rel.push(part);
    }
    (!rel.as_os_str().is_empty()).then_some(rel)
}

/// Write the clipboard's virtual files (`CFSTR_FILEDESCRIPTORW` + `CFSTR_FILECONTENTS`)
/// into a fresh folder under %TEMP%. Returns that folder and its top-level entries;
/// `None` when the clipboard holds no virtual files. The caller removes the folder.
fn stage_clipboard_virtual_files() -> Option<(PathBuf, Vec<PathBuf>)> {
    use windows::Win32::System::Ole::{OleGetClipboard, OleInitialize, OleUninitialize};
    unsafe {
        // The OLE clipboard needs OLE on this thread; S_FALSE (already on) balances too.
        let ole = OleInitialize(None).is_ok();
        let staged = (|| {
            let data = OleGetClipboard().ok()?;
            let files = read_virtual_file_list(&data)?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            let staging = std::env::temp_dir().join(format!(
                "LiteShellPaste-{}-{stamp}",
                GetCurrentProcessId()
            ));
            // `create_dir`, not `_all`: never write into a folder somebody else prepared.
            std::fs::create_dir(&staging).ok()?;
            let mut top: Vec<PathBuf> = Vec::new();
            for (index, file) in files.iter().enumerate() {
                let Some(rel) = virtual_file_rel_path(&file.name) else {
                    logutil::info(&format!(
                        "desktop B3: paste — skipped unsafe virtual name {:?}",
                        file.name
                    ));
                    continue;
                };
                let dest = staging.join(&rel);
                let written = if file.is_dir {
                    std::fs::create_dir_all(&dest).is_ok()
                } else {
                    dest.parent()
                        .is_some_and(|parent| std::fs::create_dir_all(parent).is_ok())
                        && write_virtual_file(&data, index as i32, file.size, &dest)
                };
                if !written {
                    logutil::info(&format!(
                        "desktop B3: paste — no content for virtual file {:?}",
                        file.name
                    ));
                    let _ = std::fs::remove_file(&dest);
                    continue;
                }
                if let Some(first) = rel.components().next() {
                    let entry = staging.join(first);
                    if !top.contains(&entry) {
                        top.push(entry);
                    }
                }
            }
            Some((staging, top))
        })();
        if ole {
            OleUninitialize();
        }
        staged
    }
}

fn read_virtual_file_list(
    data: &windows::Win32::System::Com::IDataObject,
) -> Option<Vec<VirtualFile>> {
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::ReleaseStgMedium;
    unsafe {
        let format = FORMATETC {
            cfFormat: file_descriptor_format(),
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0 as u32,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let mut medium = data.GetData(&format).ok()?;
        let mut files = None;
        if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            let global = medium.u.hGlobal;
            let ptr = GlobalLock(global) as *const u8;
            if !ptr.is_null() {
                let bytes = std::slice::from_raw_parts(ptr, GlobalSize(global));
                files = Some(parse_file_group_descriptor(bytes));
                let _ = GlobalUnlock(global);
            }
        }
        ReleaseStgMedium(&mut medium);
        files.filter(|list: &Vec<VirtualFile>| !list.is_empty())
    }
}

/// `CFSTR_FILECONTENTS` of entry `index` → `dest`.
fn write_virtual_file(
    data: &windows::Win32::System::Com::IDataObject,
    index: i32,
    size: Option<u64>,
    dest: &Path,
) -> bool {
    use std::io::Write;
    use windows::Win32::System::Com::{
        IStream, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL, TYMED_ISTREAM,
    };
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::ReleaseStgMedium;
    use windows::Win32::UI::Shell::CFSTR_FILECONTENTS;
    unsafe {
        let format = FORMATETC {
            cfFormat: RegisterClipboardFormatW(CFSTR_FILECONTENTS) as u16,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0 as u32,
            lindex: index,
            tymed: (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0) as u32,
        };
        let Ok(mut medium) = data.GetData(&format) else {
            return false;
        };
        let mut ok = false;
        if medium.tymed == TYMED_ISTREAM.0 as u32 {
            let stream: &Option<IStream> = &medium.u.pstm;
            if let (Some(stream), Ok(mut file)) = (stream, std::fs::File::create(dest)) {
                let mut buf = vec![0u8; 64 * 1024];
                ok = loop {
                    let mut read = 0u32;
                    let hr =
                        stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read));
                    if hr.is_err() {
                        break false;
                    }
                    if read == 0 {
                        break true;
                    }
                    if file.write_all(&buf[..read as usize]).is_err() {
                        break false;
                    }
                };
            }
        } else if medium.tymed == TYMED_HGLOBAL.0 as u32 {
            let global = medium.u.hGlobal;
            let ptr = GlobalLock(global) as *const u8;
            if !ptr.is_null() {
                // GlobalSize rounds up — trust the declared length when there is one.
                let len = GlobalSize(global);
                let len = size.map_or(len, |declared| len.min(declared as usize));
                ok = std::fs::write(dest, std::slice::from_raw_parts(ptr, len)).is_ok();
                let _ = GlobalUnlock(global);
            }
        }
        ReleaseStgMedium(&mut medium);
        ok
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
    if path.eq_ignore_ascii_case(SHELL_THIS_PC) {
        // LiteShell's Files roots (drives + known folders) once Files owns folder windows.
        if crate::files::own_folder_windows() {
            crate::files::open_at(PathBuf::new());
        } else {
            taskbar::open_explorer_home();
        }
        return;
    }
    if path.eq_ignore_ascii_case(SHELL_RECYCLE_BIN) {
        crate::files::open_path(&item.path);
        return;
    }
    if path.eq_ignore_ascii_case(SHELL_USER_FILES) {
        // The profile folder itself — a real path every folder opener understands.
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let _ = taskbar::shell_execute_open(&home.to_string_lossy());
            return;
        }
    }
    // A packaged default or no association: the app's alias or LiteShell's picker.
    if crate::open_with::open_file(&item.path) {
        return;
    }
    let _ = taskbar::shell_execute_open(&path);
}

/// Delete to the Recycle Bin, or for good when `permanent`. `confirm` asks Yes/No first;
/// without it a recycle is silent (drag onto «Кошик») — a permanent delete always asks.
pub(crate) fn delete_items(owner: HWND, paths: &[PathBuf], permanent: bool, confirm: bool) {
    use windows::core::{BOOL, PCWSTR};
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
        FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW,
    };
    if paths.is_empty() {
        return;
    }
    // The bin's «Показувати підтвердження видалення» (Windows' own switch, the bin's properties).
    let confirm = confirm && crate::recycle::confirm_recycle();
    let prompt = if paths.len() == 1 {
        let name = crate::shell_ops::elide_name(
            &paths[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| paths[0].to_string_lossy().into_owned()),
        );
        if permanent {
            loc::owned(
                format!("Остаточно видалити «{name}»?"),
                format!("Permanently delete '{name}'?"),
            )
        } else {
            loc::owned(
                format!("Перемістити «{name}» до Кошика?"),
                format!("Move '{name}' to the Recycle Bin?"),
            )
        }
    } else {
        let n = paths.len();
        if permanent {
            loc::owned(
                format!("Остаточно видалити {n} елементів?"),
                format!("Permanently delete {n} items?"),
            )
        } else {
            loc::owned(
                format!("Перемістити {n} елементів до Кошика?"),
                format!("Move {n} items to the Recycle Bin?"),
            )
        }
    };
    // LiteShell's own Так / Ні prompt (rename chrome) — not a Win32 message box.
    if confirm || permanent {
        let title = if permanent {
            loc::t("Остаточне видалення", "Permanent delete")
        } else {
            loc::t("Видалення", "Delete")
        };
        if !crate::shell_ops::confirm_owned(Some(owner), &prompt, title) {
            return;
        }
    }
    let mut from = shell_path_list(paths);
    // Permanent: the prompt above was the confirmation — the shell must not ask again.
    let mode = if permanent {
        FOF_NOCONFIRMATION.0
    } else if confirm {
        FOF_ALLOWUNDO.0
    } else {
        // Silent recycle — but the shell still warns when an item cannot go to the bin
        // and would be destroyed instead.
        FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_WANTNUKEWARNING.0
    };
    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_mut_ptr()),
        pTo: PCWSTR::null(),
        fFlags: mode as u16 | FOF_NOCONFIRMMKDIR.0 as u16,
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
                forget_membership(&mut guard, path);
            }
            persist_layout(&mut guard);
        }
        logutil::info(&format!(
            "desktop B3: deleted {} item(s) permanent={permanent}",
            paths.len()
        ));
        refresh_content(true);
    } else {
        logutil::info(&format!(
            "desktop B3: delete failed count={} code={result} permanent={permanent}",
            paths.len()
        ));
    }
}

/// Rename `path` with the LiteShell prompt dialog (M4 — the user prefers the popup to an
/// editor on the icon).
fn rename_item(owner: HWND, path: &Path) {
    if is_shell_namespace_path(path) {
        return;
    }
    if let Some(dest) = crate::shell_ops::rename_path(Some(owner), path) {
        rekey_renamed(path, &dest);
        refresh_content(true);
    }
}

/// The icon F2 renames: the single selected one, in a multi-selection the one clicked last.
/// Namespace icons («Цей ПК», «Кошик») have no file name to edit.
fn rename_candidate(selected: &HashSet<PathBuf>, focused: Option<&PathBuf>) -> Option<PathBuf> {
    let path = match focused.filter(|path| selected.contains(*path)) {
        Some(path) => path,
        None if selected.len() == 1 => selected.iter().next()?,
        None => return None,
    };
    (!is_shell_namespace_path(path)).then(|| path.clone())
}

/// The icon keeps its place and selection under the new path.
fn rekey_renamed(path: &Path, dest: &Path) {
    if let Ok(mut guard) = state().lock() {
        // The renamed item stays on the desk(s) it was on.
        let (old_key, new_key) = (member_key(path), member_key(dest));
        let mut rekeyed = false;
        for set in guard.members.iter_mut() {
            if set.remove(&old_key) {
                set.insert(new_key.clone());
                rekeyed = true;
            }
        }
        let (old_path_key, new_path_key) = (
            path.to_string_lossy().into_owned(),
            dest.to_string_lossy().into_owned(),
        );
        if let Some(pos) = guard.positions.remove(&old_path_key) {
            guard.positions.insert(new_path_key.clone(), pos);
            rekeyed = true;
        }
        // Its arranged place (and «not moved» mark) follow the new name too.
        if let Some(pos) = guard.derived.remove(&old_path_key) {
            guard.derived.insert(new_path_key.clone(), pos);
        }
        let desk = guard.desk;
        if let Some(layout) = guard.layouts.get_mut(desk)
            && let Some(pos) = layout.positions.remove(&old_path_key)
        {
            layout.positions.insert(new_path_key, pos);
        }
        if rekeyed {
            persist_layout(&mut guard);
        }
        if guard.selected.remove(path) {
            guard.selected.insert(dest.to_path_buf());
        }
        if guard.focused.as_deref() == Some(path) {
            guard.focused = Some(dest.to_path_buf());
        }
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
        // F4.1: FORCEMINIMIZE is async for other threads — park now or on the retry timer.
        park_or_queue(hwnd, "show desktop");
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

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| k.to_string()).collect()
    }

    fn sets(desks: usize) -> Vec<HashSet<String>> {
        vec![HashSet::new(); desks]
    }

    #[test]
    fn membership_first_run_claims_everything_for_current_desk() {
        let mut members = sets(4);
        assert!(sync_membership(&mut members, &keys(&["c:\\d\\a.txt", "c:\\d\\b"]), 2));
        assert!(members[0].is_empty());
        assert_eq!(members[2].len(), 2);
        // Stable afterwards.
        assert!(!sync_membership(&mut members, &keys(&["c:\\d\\a.txt", "c:\\d\\b"]), 2));
    }

    #[test]
    fn membership_new_items_join_current_desk_only() {
        let mut members = sets(4);
        members[0].insert("a".into());
        assert!(sync_membership(&mut members, &keys(&["a", "new"]), 1));
        assert!(members[0].contains("a") && !members[0].contains("new"));
        assert!(members[1].contains("new") && !members[1].contains("a"));
    }

    #[test]
    fn membership_prunes_deleted_items_from_every_desk() {
        let mut members = sets(4);
        members[0].insert("gone".into());
        members[3].insert("gone".into());
        members[3].insert("kept".into());
        assert!(sync_membership(&mut members, &keys(&["kept"]), 0));
        assert!(members.iter().all(|set| !set.contains("gone")));
        assert!(members[3].contains("kept"));
        assert!(members[0].is_empty());
    }

    #[test]
    fn member_key_is_case_insensitive() {
        assert_eq!(
            member_key(Path::new("C:\\Users\\X\\Desktop\\Notes.TXT")),
            member_key(Path::new("c:\\users\\x\\desktop\\notes.txt"))
        );
    }

    #[test]
    fn desktop_hides_ini_dotfiles_and_hidden_system() {
        assert!(desktop_entry_hidden("desktop.ini", 0, false));
        assert!(desktop_entry_hidden("Desktop.INI", 0x20, false));
        assert!(desktop_entry_hidden(".git", 0, false));
        assert!(desktop_entry_hidden("notes.txt", 0x2, false));
        assert!(desktop_entry_hidden("thumbs.db", 0x4, false));
        assert!(desktop_entry_hidden("x.lnk", 0x6, false));
        assert!(!desktop_entry_hidden("Chrome.lnk", 0x20, false));
        assert!(!desktop_entry_hidden("desktop.ini.txt", 0, false));
        assert!(!desktop_entry_hidden("Folder", 0x10, false));
        // «Приховані елементи» on: Hidden and dot-files show, Hidden + System never.
        assert!(!desktop_entry_hidden("notes.txt", 0x2, true));
        assert!(!desktop_entry_hidden(".git", 0, true));
        assert!(!desktop_entry_hidden("thumbs.db", 0x4, true));
        assert!(desktop_entry_hidden("x.lnk", 0x6, true));
        assert!(desktop_entry_hidden("desktop.ini", 0x20, true));
    }

    #[test]
    fn shell_path_list_is_double_null_terminated() {
        let list = shell_path_list(&[PathBuf::from("a"), PathBuf::from("bc")]);
        assert_eq!(list, [b'a' as u16, 0, b'b' as u16, b'c' as u16, 0, 0]);
        assert_eq!(shell_path_list(&[]), [0]);
    }

    #[test]
    fn virtual_file_names_stay_inside_staging() {
        assert_eq!(virtual_file_rel_path("a.txt"), Some(PathBuf::from("a.txt")));
        assert_eq!(
            virtual_file_rel_path(r"dir\sub\a.txt"),
            Some(PathBuf::from("dir").join("sub").join("a.txt"))
        );
        for bad in [
            "",
            r"..\a.txt",
            r"dir\..\..\a.txt",
            r"C:\Windows\a.txt",
            r"\\server\share\a.txt",
            r"\a.txt",
            "a.txt:stream",
            "dir/",
            "trailing. ",
        ] {
            assert_eq!(virtual_file_rel_path(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn file_group_descriptor_parses_entries() {
        use windows::Win32::UI::Shell::FILEDESCRIPTORW;
        let entry = |name: &str, flags: u32, attributes: u32, size: u64| {
            let mut wide = [0u16; 260];
            for (slot, unit) in wide.iter_mut().zip(name.encode_utf16()) {
                *slot = unit;
            }
            let desc = FILEDESCRIPTORW {
                dwFlags: flags,
                dwFileAttributes: attributes,
                nFileSizeHigh: (size >> 32) as u32,
                nFileSizeLow: size as u32,
                cFileName: wide,
                ..Default::default()
            };
            let len = std::mem::size_of::<FILEDESCRIPTORW>();
            // SAFETY: plain-integer struct viewed as its own bytes.
            unsafe { std::slice::from_raw_parts(&desc as *const _ as *const u8, len) }.to_vec()
        };
        let mut bytes = 3u32.to_le_bytes().to_vec();
        bytes.extend(entry("dir", FD_ATTRIBUTES, FILE_ATTRIBUTE_DIRECTORY, 0));
        bytes.extend(entry(r"dir\a.txt", FD_FILESIZE, 0, 0x1_0000_0002));
        // The third entry is announced but missing — dropped, not read out of bounds.
        let files = parse_file_group_descriptor(&bytes);
        assert_eq!(
            files,
            [
                VirtualFile {
                    name: "dir".into(),
                    is_dir: true,
                    size: None
                },
                VirtualFile {
                    name: r"dir\a.txt".into(),
                    is_dir: false,
                    size: Some(0x1_0000_0002)
                },
            ]
        );
        assert!(parse_file_group_descriptor(&[1, 0]).is_empty());
    }

    /// 2 columns × 3 rows, cell 80×100, given out of reading order.
    fn grid_cells() -> Vec<(i32, i32)> {
        vec![(80, 0), (0, 0), (0, 100), (80, 100), (0, 200)]
    }

    #[test]
    fn reading_order_goes_down_columns() {
        assert_eq!(reading_order(&grid_cells(), 80), vec![1, 2, 4, 0, 3]);
    }

    #[test]
    fn arrows_move_along_the_grid_and_stop_at_edges() {
        let cells = grid_cells();
        assert_eq!(nav_target(&cells, 80, Some(1), NavKey::Down), Some(2));
        assert_eq!(nav_target(&cells, 80, Some(1), NavKey::Right), Some(0));
        assert_eq!(nav_target(&cells, 80, Some(3), NavKey::Left), Some(2));
        assert_eq!(nav_target(&cells, 80, Some(0), NavKey::Down), Some(3));
        // Bottom of the right column: no icon straight below — no diagonal jump.
        assert_eq!(nav_target(&cells, 80, Some(3), NavKey::Down), Some(3));
        assert_eq!(nav_target(&cells, 80, Some(1), NavKey::Up), Some(1));
    }

    #[test]
    fn home_end_and_no_focus_use_reading_order() {
        let cells = grid_cells();
        assert_eq!(nav_target(&cells, 80, None, NavKey::Down), Some(1));
        assert_eq!(nav_target(&cells, 80, Some(3), NavKey::Home), Some(1));
        assert_eq!(nav_target(&cells, 80, Some(1), NavKey::End), Some(3));
        assert_eq!(nav_target(&[], 80, None, NavKey::Home), None);
    }

    #[test]
    fn range_spans_reading_order_either_way() {
        let order = reading_order(&grid_cells(), 80);
        assert_eq!(reading_range(&order, 2, 0), vec![2, 4, 0]);
        assert_eq!(reading_range(&order, 0, 2), vec![2, 4, 0]);
        assert_eq!(reading_range(&order, 9, 2), vec![2]);
    }

    #[test]
    fn type_ahead_cycles_one_letter_and_extends_longer_queries() {
        let names: Vec<String> = ["Blender", "Brave", "Chrome", "bat.txt"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(type_ahead_match(&names, "b", None), Some(0));
        assert_eq!(type_ahead_match(&names, "b", Some(0)), Some(1));
        assert_eq!(type_ahead_match(&names, "bb", Some(1)), Some(3));
        assert_eq!(type_ahead_match(&names, "bb", Some(3)), Some(0));
        assert_eq!(type_ahead_match(&names, "br", Some(0)), Some(1));
        assert_eq!(type_ahead_match(&names, "CH", None), Some(2));
        assert_eq!(type_ahead_match(&names, "z", None), None);
    }

    #[test]
    fn desktop_folder_resolves() {
        let path = desktop_folder().expect("FOLDERID_Desktop");
        assert!(path.as_os_str().len() > 3);
    }

    #[test]
    fn label_drops_file_extension_only() {
        let item = |name: &str, is_dir| DesktopItem {
            path: PathBuf::from(name),
            name: name.to_string(),
            is_dir,
        };
        assert_eq!(display_label(&item("Notes.txt", false)), "Notes");
        assert_eq!(
            display_label(&item("VeryLongDesktopShortcutName.lnk", false)),
            "VeryLongDesktopShortcutName"
        );
        assert_eq!(display_label(&item("v1.2 release", true)), "v1.2 release");
    }

    #[test]
    fn icon_size_keeps_any_value_in_range() {
        assert_eq!(normalize_icon_px(0), 48);
        assert_eq!(normalize_icon_px(-5), 48);
        assert_eq!(normalize_icon_px(32), 32);
        assert_eq!(normalize_icon_px(50), 50);
        assert_eq!(normalize_icon_px(256), 256);
        assert_eq!(normalize_icon_px(7), MIN_ICON_PX);
        assert_eq!(normalize_icon_px(4000), MAX_ICON_PX);
    }

    #[test]
    fn wheel_steps_four_px_and_stops_at_the_ends() {
        assert_eq!(wheel_icon_px(48, 1), 52);
        assert_eq!(wheel_icon_px(48, -1), 44);
        assert_eq!(wheel_icon_px(50, 3), 62);
        assert_eq!(wheel_icon_px(18, -1), MIN_ICON_PX);
        assert_eq!(wheel_icon_px(254, 1), MAX_ICON_PX);
        assert_eq!(wheel_icon_px(MAX_ICON_PX, i32::MAX), MAX_ICON_PX);
    }

    #[test]
    fn icon_gap_is_system_or_in_range() {
        assert_eq!(normalize_icon_gap(0), 0);
        assert_eq!(normalize_icon_gap(-3), 0);
        assert_eq!(normalize_icon_gap(5), MIN_ICON_GAP_PX);
        assert_eq!(normalize_icon_gap(60), 60);
        assert_eq!(normalize_icon_gap(999), MAX_ICON_GAP_PX);
    }

    #[test]
    fn selection_color_conversion() {
        // chrome::COLOR_SELECTED #8ab4f8.
        assert_eq!(argb_to_colorref(0xFF8A_B4F8), CHROME_SELECTION);
        assert_eq!(selection_color(false), CHROME_SELECTION);
    }

    #[test]
    fn layout_file_round_trips_view_settings() {
        // An old file: namespace icons default to Explorer's This PC + Recycle Bin.
        let old: LayoutFile = serde_json::from_str(r#"{"positions":{}}"#).unwrap();
        assert!(old.show_this_pc && old.show_recycle_bin);
        assert!(!old.show_user_files && !old.show_network && !old.system_accent);
        assert!(old.show_desktop_icons);
        assert_eq!(old.icon_gap, 0);
        let file = LayoutFile {
            icon_size: 68,
            icon_gap: 40,
            show_this_pc: false,
            show_network: true,
            system_accent: true,
            show_desktop_icons: false,
            ..Default::default()
        };
        let back: LayoutFile =
            serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap();
        assert_eq!((back.icon_size, back.icon_gap), (68, 40));
        assert!(!back.show_this_pc && back.show_network && back.system_accent);
        assert!(!back.show_desktop_icons);
    }

    #[test]
    fn sort_desktop_items_keeps_namespace_first() {
        let mut items = vec![
            DesktopItem {
                path: PathBuf::from(SHELL_THIS_PC),
                name: "This PC".into(),
                is_dir: true,
            },
            DesktopItem {
                path: PathBuf::from(r"C:\Desk\z.txt"),
                name: "z.txt".into(),
                is_dir: false,
            },
            DesktopItem {
                path: PathBuf::from(r"C:\Desk\a.txt"),
                name: "a.txt".into(),
                is_dir: false,
            },
            DesktopItem {
                path: PathBuf::from(r"C:\Desk\Folder"),
                name: "Folder".into(),
                is_dir: true,
            },
        ];
        sort_desktop_items(&mut items, SortKey::Name);
        assert_eq!(items[0].path.to_string_lossy(), SHELL_THIS_PC);
        assert!(items[1].is_dir);
        assert_eq!(items[2].name, "a.txt");
        assert_eq!(items[3].name, "z.txt");
        sort_desktop_items(&mut items, SortKey::Type);
        assert_eq!(items[0].path.to_string_lossy(), SHELL_THIS_PC);
        assert_eq!(item_type_key(&items[1]), "\u{0001}folder");
        assert_eq!(item_type_key(&items[2]), "txt");
    }

    #[test]
    fn cell_grows_with_icon_and_fits_label() {
        // Default ICONMETRICS: 75 px spacing for a 32 px icon → 43 px gap.
        assert_eq!(cell_size(32, 43, 43, 30), (75, 76));
        assert_eq!(cell_size(96, 43, 43, 30), (139, 140));
        // Broken spacing: still wide enough for a label and tall enough for two lines.
        let (w, h) = cell_size(48, -100, -100, 30);
        assert_eq!(w, 48 + MIN_ICON_GAP_PX);
        assert_eq!(h, ICON_TOP_PX + 48 + LABEL_GAP_PX + 30 + LABEL_BOTTOM_PX);
    }

    #[test]
    fn layout_file_without_icon_size_loads() {
        let file: LayoutFile =
            serde_json::from_str(r#"{"positions":{"a":[1,2]},"auto_arrange":true}"#).unwrap();
        assert_eq!(normalize_icon_px(file.icon_size), DEFAULT_ICON_PX);
        assert!(file.auto_arrange);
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
        let grid = Grid {
            work: RECT {
                left: 10,
                top: 20,
                right: 400,
                bottom: 300,
            },
            cell_w: CELL_W,
            cell_h: CELL_H,
        };
        let p = clamp_pos((-5, 1000), &grid);
        assert_eq!(p.0, 10);
        assert_eq!(p.1, 300 - CELL_H);
    }

    const CELL_W: i32 = 90;
    const CELL_H: i32 = 100;

    fn grid_work() -> Grid {
        // 4 columns × 3 rows.
        Grid {
            work: RECT {
                left: 16,
                top: 16,
                right: 16 + CELL_W * 4,
                bottom: 16 + CELL_H * 3,
            },
            cell_w: CELL_W,
            cell_h: CELL_H,
        }
    }

    #[test]
    fn free_cell_skips_occupied_and_wraps() {
        let work = grid_work();
        let mut occupied = HashSet::new();
        assert_eq!(free_cell_from(&work, &occupied, (0, 0)), (0, 0));
        occupied.insert((0, 0));
        occupied.insert((1, 0));
        assert_eq!(free_cell_from(&work, &occupied, (0, 0)), (2, 0));
        // Last cell taken → wraps to the first free one.
        occupied.insert((3, 2));
        assert_eq!(free_cell_from(&work, &occupied, (3, 2)), (2, 0));
        // Row end → continues on the next row.
        occupied.insert((3, 0));
        assert_eq!(free_cell_from(&work, &occupied, (3, 0)), (0, 1));
    }

    #[test]
    fn click_point_maps_to_containing_cell() {
        let work = grid_work();
        assert_eq!(cell_at_point((16 + CELL_W + 5, 16 + CELL_H * 2 + 70), &work), (1, 2));
        assert_eq!(cell_at_point((0, 0), &work), (0, 0));
        assert_eq!(cell_at_point((5000, 5000), &work), (3, 2));
        assert_eq!(cell_pos((1, 2), &work), (16 + CELL_W, 16 + CELL_H * 2));
    }

    #[test]
    fn background_paste_plan_reroutes_or_appends() {
        let label = |id: u32, text: &str| crate::shell_ops::MenuLabel {
            id,
            text: crate::shell_ops::normalize_menu_label(text),
        };
        assert_eq!(
            plan_background_paste(&[label(200, "&Вставити")]),
            PasteMenuPlan::Reroute(200)
        );
        assert_eq!(
            plan_background_paste(&[label(201, "Paste")]),
            PasteMenuPlan::Reroute(201)
        );
        assert_eq!(
            plan_background_paste(&[label(202, "Paste shortcut")]),
            PasteMenuPlan::Append
        );
        assert_eq!(plan_background_paste(&[]), PasteMenuPlan::Append);
    }

    #[test]
    fn background_dedupe_matches_whole_words() {
        let label = |id: u32, text: &str| crate::shell_ops::MenuLabel {
            id,
            text: crate::shell_ops::normalize_menu_label(text),
        };
        let labels = vec![
            label(101, "&Оновити"),
            label(102, "Параметри &екрана"),
            label(103, "Персоналізація"),
            label(104, "Підсистема Windows для Linux"),
        ];
        let (skip, reroute) = background_dedupe(&labels);
        assert!(skip.refresh && skip.display && skip.personalize);
        assert!(!skip.system, "«Підсистема» is not «Система»");
        assert_eq!(
            reroute,
            vec![(101, CMD_REFRESH), (102, CMD_DISPLAY), (103, CMD_PERSONALIZE)]
        );
        let (skip, reroute) = background_dedupe(&[label(105, "System")]);
        assert!(skip.system && !skip.display && reroute.is_empty());
    }

    #[test]
    fn rename_candidate_is_primary_filesystem_icon() {
        let a = PathBuf::from(r"C:\Desk\a.txt");
        let b = PathBuf::from(r"C:\Desk\b.txt");
        let pc = PathBuf::from(SHELL_THIS_PC);
        let one: HashSet<PathBuf> = [a.clone()].into();
        let two: HashSet<PathBuf> = [a.clone(), b.clone()].into();
        assert_eq!(rename_candidate(&one, None), Some(a.clone()));
        // A stale focus outside the selection does not count.
        assert_eq!(rename_candidate(&one, Some(&b)), Some(a.clone()));
        assert_eq!(rename_candidate(&two, Some(&b)), Some(b.clone()));
        assert_eq!(rename_candidate(&two, None), None);
        assert_eq!(rename_candidate(&HashSet::new(), Some(&a)), None);
        let ns: HashSet<PathBuf> = [pc.clone()].into();
        assert_eq!(rename_candidate(&ns, Some(&pc)), None);
        let mixed: HashSet<PathBuf> = [a.clone(), pc.clone()].into();
        assert_eq!(rename_candidate(&mixed, Some(&pc)), None);
        assert_eq!(rename_candidate(&mixed, Some(&a)), Some(a));
    }

    #[test]
    fn rename_label_is_exact() {
        assert!(is_rename_label("перейменувати"));
        assert!(is_rename_label("rename"));
        assert!(!is_rename_label("powerrename"));
        assert!(!is_rename_label("rename with powerrename"));
    }

    #[test]
    fn selection_radius_tracks_icon_size_like_bar_row() {
        assert_eq!(selection_radius_px(48), SELECTION_RADIUS_AT_48);
        assert!(selection_radius_px(16) >= 6);
        assert!(selection_radius_px(256) <= 18);
        assert!(selection_radius_px(96) > selection_radius_px(32));
    }
}
