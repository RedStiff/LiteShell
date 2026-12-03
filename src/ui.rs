//! Several winit windows on one EventLoop: locked taskbar + distinct popouts
//! (Start, Wi-Fi, volume, Bluetooth, overflow, task menu). They never replace
//! each other. Hide of a popout must not freeze the bar (egui #5229).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Button, Color32, ColorImage, FontId, Frame, Id, Image, Key, Layout, Margin, Pos2,
    Rect,
    RichText, Sense, Slider, Stroke, TextureHandle, TextureOptions, UiBuilder, Vec2,
};
use glow::HasContext as _;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::GUID;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmFlush, DwmSetWindowAttribute, DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    FillRect, GetMonitorInfoW, MonitorFromPoint, ScreenToClient, SetWindowRgn, HDC, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, RGN_OR,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetFocus, SetFocus, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CallWindowProcW, DefWindowProcW, GetAncestor,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowLongW, SetWindowPos, WindowFromPoint, ASFW_ANY, GA_ROOT, GWL_EXSTYLE, GWLP_WNDPROC, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTMAXBUTTON, HTMINBUTTON, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT,
    HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOREDRAW, SWP_SHOWWINDOW, WM_ENTERSIZEMOVE,
    WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_NCACTIVATE, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCPAINT,
    WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WS_EX_LAYERED, WNDPROC,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
use winit::window::{Window, WindowAttributes, WindowButtons, WindowId, WindowLevel};

use crate::audio::{self, VolumeState};
use crate::bar_logic;
use crate::catalog::{self, StartGroup, StartItem};
use crate::notifications::{self, AccessKind, RemoveOutcome, ToastEntry};
use crate::clip_history;
use crate::open_with;
use crate::category_moves;
use crate::chrome;
use crate::cpl;
use crate::display_settings;
use crate::hidden_apps;
use crate::hotkey;
use crate::icons;
use crate::jumplist;
use crate::launcher_folders::{self, FolderItem, LauncherFolder};
use crate::loc;
use crate::logutil;
use crate::personalization::{self, WallpaperFit};
use crate::pins::{self, Pin};
use crate::popout_geom::{self, FrameHit};
use crate::settings::{self, BarEdge, CombineButtons, Settings, TaskbarAppsOn, UiTheme};
use crate::start_dismiss;
use crate::switcher;
use crate::status::{self, BtDevice, StatusChips, WifiNetwork};
use crate::taskbar::{self, TaskEntry};
use crate::tray::{self, TrayIcon};
use crate::win_key_state::{ShotKind, TaskMods, TaskNav, WindowKey};
use crate::windows_update;
use crate::winx;
use crate::work_area;

mod sys_pages;
use sys_pages::{
    BinCmd, BinState, BuiltinCmd, BuiltinState, ClockCmd, ClockState, DefaultsCmd, DefaultsState, InputCmd, InputState, SecurityCmd,
    SecurityState, ServicesCmd, ServicesState, SoundCmd, SoundState, UsersCmd, UsersState, DevicesCmd, DevicesState, SystemCmd, SystemState, FirewallCmd, FirewallState, FontsCmd, FontsState, NetCmd, NetState, PowerCmd, PowerState, ProgramsCmd, ProgramsState, SysPage, SysPageView,
    SYS_PAGE_HEIGHT_DIP, SYS_PAGE_WIDTH_DIP,
};

const MENU_HEIGHT_DIP: f32 = 640.0;
const WIFI_WIDTH_DIP: f32 = 340.0;
const WIFI_HEIGHT_DIP: f32 = 620.0;
const WIFI_HEADER_DIP: f32 = 180.0;
const WIFI_ROW_DIP: f32 = 32.0;
const WIFI_ROW_GAP_DIP: f32 = 8.0;
const WIFI_MAX_VISIBLE: usize = 10;
const VOLUME_WIDTH_DIP: f32 = 300.0;
/// Cap of the content-fitted window: level + bar + controls row (~95) plus the panel
/// margins already pass 120 — at 120 the controls row was cut off at the bottom.
const VOLUME_HEIGHT_DIP: f32 = 200.0;
/// Wide enough for the month grid + toast actions without clipping the right edge.
const CALENDAR_WIDTH_DIP: f32 = 348.0;
const CALENDAR_HEIGHT_DIP: f32 = 560.0;
const CALENDAR_MAX_HEIGHT_DIP: f32 = 680.0;
const LANGUAGE_WIDTH_DIP: f32 = 260.0;
const LANGUAGE_HEIGHT_DIP: f32 = 280.0;
const BATTERY_WIDTH_DIP: f32 = 260.0;
const BATTERY_HEIGHT_DIP: f32 = 220.0;
const FILES_WIDTH_DIP: f32 = 560.0;
const FILES_HEIGHT_DIP: f32 = 640.0;
/// «У Explorer» row under the Files list.
const FILES_FOOTER_DIP: f32 = 52.0;
/// The preview pane's width (Alt+P).
const FILES_PREVIEW_DIP: f32 = 300.0;
/// A table column the user sizes: from, to (DIP).
const COLUMN_MIN_DIP: f32 = 48.0;
const COLUMN_MAX_DIP: f32 = 480.0;
const BATTERY_LOW_PERCENT: u8 = 15;
const BT_WIDTH_DIP: f32 = 340.0;
const BT_HEIGHT_DIP: f32 = 440.0;
const OVERFLOW_WIDTH_DIP: f32 = 200.0;
const OVERFLOW_POPOUT_HEIGHT_DIP: f32 = 160.0;
const OVERFLOW_MAX_WIDTH_DIP: f32 = 420.0;
const OVERFLOW_MAX_HEIGHT_DIP: f32 = 520.0;
const TASK_MENU_WIDTH_DIP: f32 = 280.0;
const TASK_MENU_HEIGHT_DIP: f32 = 220.0;
const TASK_MENU_LIST_MAX_DIP: f32 = 400.0;
/// Bar ПКМ tools menu (K3); the bar options live in Personalize → «Панель».
const SETTINGS_WIDTH_DIP: f32 = 320.0;
const SETTINGS_HEIGHT_DIP: f32 = 420.0;
const DISPLAY_WIDTH_DIP: f32 = 440.0;
const DISPLAY_HEIGHT_DIP: f32 = 660.0;
const UPDATE_WIDTH_DIP: f32 = 480.0;
const UPDATE_HEIGHT_DIP: f32 = 640.0;
const RUN_WIDTH_DIP: f32 = 420.0;
/// Alt+Tab overlay before its first showing; then it is the work area of the bar monitor.
const SWITCHER_WIDTH_DIP: f32 = 720.0;
const SWITCHER_HEIGHT_DIP: f32 = 220.0;
const DESKS_OVERVIEW_WIDTH_DIP: f32 = 960.0;
/// Columns plus the title bar.
const DESKS_OVERVIEW_HEIGHT_DIP: f32 = 520.0 + popout_geom::CAPTION_DIP;
/// Room of the "1/4" desk indicator beside the Task View button.
const DESK_INDICATOR_DIP: f32 = 32.0;
/// Space for egui widget hover/active frame: expansion(1) + stroke(1) + slack.
/// Must stay ≥ style.visuals.clip_rect_margin so outlines are not clipped on the bar.
const BAR_HOVER_OUTLINE_PAD: f32 = 3.0;
const RUN_HEIGHT_DIP: f32 = 80.0;
const RUN_HISTORY_MAX: usize = 12;
const OPEN_WITH_WIDTH_DIP: f32 = 440.0;
const OPEN_WITH_HEIGHT_DIP: f32 = 640.0;
const CLIP_WIDTH_DIP: f32 = 400.0;
const CLIP_HEIGHT_DIP: f32 = 520.0;
const BALLOON_WIDTH_DIP: f32 = 360.0;
const BALLOON_HEIGHT_DIP: f32 = 240.0;
/// How long a tray balloon stays (Explorer: about 10 s unless hovered).
const BALLOON_HOLD: Duration = Duration::from_secs(9);
const WINX_WIDTH_DIP: f32 = 300.0;
const WINX_HEIGHT_DIP: f32 = 560.0;
const DEFAULT_DPI: u32 = 96;
/// B5.2: at most one delayed follow-up when Start is visible but HWND not found yet.
const DISMISS_ASYNC_RETRIES: u8 = 1;
const DISMISS_RETRY_MS: u64 = 200;
/// Foreground re-check after a tools launch (TaskMgr already open: no shell hook fires).
const LAUNCH_DISMISS_MS: u64 = 200;
/// Foreground / outside-click poll: while a flyout is open, and the pace of the accent
/// border re-check of the foreground window.
const FLYOUT_POLL_MS: u64 = 150;
/// N7 safety net: full re-sweep of window borders this often.
/// Rare EnumWindows safety net only — never a few-second cadence (that flickered DWM).
const ACCENT_SWEEP: Duration = Duration::from_secs(120);
/// B5.4: re-hide ShellHost / Copilot top-level windows that came back (process
/// restarted, Win+A / Copilot hotkey). Independent of bar geometry; SW_HIDE only.
/// R3: how often the idle explorer `/factory` check runs (the idle limit itself is 10 min).
/// `desktop::tick`: panic.flag poll, F3 ARW_HIDE reassert, F4 hook + pending parks.
/// `desktop::sync` itself only runs on bar-geometry changes (quiet reconcile).
/// The slow checks and safety nets (`housekeeping`): desktop fallback scan, bar visibility,
/// idle Explorer factory, ShellHost re-hide, status / tray re-read. Everything with an event
/// of its own reacts to that (`bar_events`); this only catches what an event missed.
const HOUSEKEEPING: Duration = Duration::from_secs(60);
/// Flyouts a click elsewhere closes; the floating windows (Files, Personalize, Display,
/// Control Panel) stay until an explicit close.
const DISMISSIBLE_POPOUTS: [PopoutId; 13] = [
    PopoutId::Start,
    PopoutId::Wifi,
    PopoutId::Volume,
    PopoutId::Bluetooth,
    PopoutId::Overflow,
    PopoutId::TaskMenu,
    PopoutId::Settings,
    PopoutId::WinX,
    PopoutId::Calendar,
    PopoutId::Language,
    PopoutId::Battery,
    PopoutId::Run,
    PopoutId::ClipHistory,
];
/// Off-screen paints a popout may take for its fitted size to settle before the reveal.
const PARKED_FIT_PASSES: u8 = 3;
/// Personalize opacity sliders: at most one `ReplaceSettings` per this many seconds of drag.
const SLIDER_DEBOUNCE_SECS: f64 = 0.1;
const WIFI_REFRESH_MS: u64 = 3000;
const AUTO_HIDE_POLL_MS: u64 = 100;
const AUTO_HIDE_HIDE_DELAY: Duration = Duration::from_millis(500);
const FOCUS_GRACE: Duration = Duration::from_millis(400);
const VOLUME_OSD_HOLD: Duration = Duration::from_millis(1400);

#[derive(Clone, Debug)]
pub enum UserEvent {
    ToggleMenu,
    /// A LiteShell Control Panel page asked for (`power_page::open`, the hub, Win+X).
    OpenSysPage(SysPage),
    /// «Електроживлення» read (`power_page::snapshot`).
    PowerLoaded(crate::power_page::Snapshot),
    /// An elevated shutdown-settings change finished.
    PowerAdminDone(Result<(), String>),
    /// «Мережеві підключення» read (`network_page::snapshot`).
    NetLoaded(crate::network_page::Snapshot),
    NetAdminDone(Result<(), String>),
    /// An IP interface changed (`network_page::watch`).
    NetChanged,
    /// A Bluetooth inquiry (several seconds) finished off the UI thread.
    BtScanned(Vec<BtDevice>),
    /// A Bluetooth connect / disconnect / pair finished off the UI thread.
    BtActionDone {
        address: String,
        paired: bool,
        result: Result<(), String>,
    },
    /// «Програми й засоби» read (`programs_page::snapshot`).
    ProgramsLoaded(crate::programs_page::Snapshot),
    /// An uninstaller / setup a program page started has ended.
    ProgramsActionDone(Result<(), String>),
    /// «Брандмауер Windows» read (`firewall_page::snapshot`).
    FirewallLoaded(crate::firewall_page::Snapshot),
    /// «Пристрої та принтери» read (`devices_page::snapshot`).
    DevicesLoaded(crate::devices_page::Snapshot),
    /// «Шрифти» read (`fonts_page::snapshot`).
    FontsLoaded(crate::fonts_page::Snapshot),
    /// «Система» read (`system_page::snapshot`).
    SystemLoaded(crate::system_page::Snapshot),
    /// «Віджети й Copilot» read / a change done.
    BuiltinLoaded(crate::builtin_apps::Snapshot),
    BuiltinDone(Result<String, String>),
    /// «Облікові записи користувачів» read / a change done.
    UsersLoaded(crate::users_page::Snapshot),
    UsersDone(Result<String, String>),
    /// «Годинник і регіон» read / a change done.
    ClockLoaded(crate::clock_page::Snapshot),
    ClockDone(Result<String, String>),
    /// «Програми за замовчуванням» read.
    DefaultsLoaded(crate::defaults_page::Snapshot),
    /// «Безпека й обслуговування» read / a change done.
    SecurityLoaded(crate::security_page::Snapshot),
    SecurityDone(Result<String, String>),
    /// «Звук» read / a change done.
    SoundLoaded(crate::sound_page::Snapshot),
    SoundDone(Result<String, String>),
    /// «Миша й клавіатура» read / a change done.
    InputLoaded(crate::input_page::Snapshot),
    InputDone(Result<(), String>),
    /// «Кошик» read.
    BinLoaded(crate::recycle::BinSettings),
    /// «Служби й фонова робота» read / a change done.
    ServicesLoaded(crate::services_page::Snapshot),
    ServicesDone(Result<String, String>),
    FirewallAdminDone(Result<(), String>),
    /// PrtSc (fragment) / Alt+PrtSc / Win+PrtSc / Win+Shift+S (whole screen) (`screenshot.rs`).
    Screenshot(ShotKind),
    /// A screenshot landed in the clipboard (and maybe a PNG): the «Знімок екрана» banner.
    ShotDone(crate::screenshot::ShotDone),
    OpenSearch,
    /// Win+R / Win+X «Запуск» — the Run popout.
    OpenRun,
    OpenExplorer,
    ToggleQuickSettings,
    ToggleCalendar,
    /// A repaint was asked for — by the egui context of that window, when it names one.
    RequestRedraw(Option<WindowId>),
    StartIconReady {
        key: String,
        rgba: Vec<u8>,
        px: i32,
    },
    ActivateTask {
        index: u8,
        mods: TaskMods,
    },
    TaskNavigate(TaskNav),
    /// Win+Ctrl+Left/Right — switch LiteShell desk.
    DeskDelta { delta: i32 },
    /// Alt+Tab (hold Alt): step the selection, opening the switcher on the first step.
    AltTabStep { backward: bool, focus: bool },
    /// A foreground / location event: bars under a full-screen window, or back on top.
    FullscreenCheck,
    /// Something the bar shows changed (`bar_events`): tasks, tray, status, audio, wallpaper.
    BarChanged,
    AltTabCommit,
    AltTabCancel,
    /// Win+Tab / bar task view — desks overview.
    OpenDesksOverview,
    /// Win+arrows / Home / M — snap, maximize, minimize the foreground window (`window_snap`).
    Window(WindowKey),
    /// ЛКМ on the desktop (empty area or icon) — close bar flyouts / context menus.
    DismissFlyouts,
    /// Another app's HWND was activated (shell hook) — dismiss flyouts if it is not ours.
    ForeignWindowActivated(isize),
    /// H4 — desktop «Персоналізація» / `ms-settings:personalization*`.
    OpenPersonalize,
    /// M3 — a thumbnail for the wallpaper picker (`None` = the picture could not be read);
    /// `generation` is the folder listing it was decoded for.
    WallpaperThumb {
        generation: u64,
        path: PathBuf,
        thumb: Option<(usize, usize, Vec<u8>)>,
    },
    /// M2 — the system move / size loop of a floating window ended.
    FloatingSettled,
    /// `personalization::apply_settings` finished on its worker thread.
    PersonalizeApplied(Result<(), String>),
    /// I2 — desktop «Параметри екрана» / `ms-settings:display`.
    OpenDisplay,
    /// A display mode change finished on its worker thread.
    DisplayDone(DisplayOutcome),
    /// CPL «Оновлення Windows» / `ms-settings:windowsupdate*`.
    OpenUpdate,
    /// A file to open with LiteShell's «Відкрити за допомогою» window.
    /// The «Відкрити за допомогою» window for a file; `true` = to assign its type's program.
    OpenWith(PathBuf, bool),
    /// The Files window at a folder (AutoPlay of a USB drive).
    OpenFilesAt(PathBuf),
    /// The shell asked Files window `hwnd` to select a file («show in folder»).
    FilesSelectIn(isize, PathBuf),
    /// The folder Files shows changed on disk (`files::watch_dir`).
    FilesChanged(PathBuf),
    /// A thumbnail is ready / a drag lit another folder row: repaint Files.
    FilesRedraw,
    /// A program's tray balloon (`NIF_INFO`).
    Balloon(tray::Balloon),
    /// A new toast (`notifications::watch`) — shown in the balloon window.
    Toast(notifications::NewToast),
    /// A Windows Update worker (status / scan / Settings) finished.
    UpdateDone(UpdateOutcome),
    /// I3 — pin / unpin asked for by the desktop (drag onto the bar, ПКМ).
    PinRequest(pins::PinRequest),
}

#[derive(Clone, Debug)]
pub enum DisplayOutcome {
    /// `Ok(None)` — the display already ran that mode.
    Applied(Result<Option<display_settings::Pending>, String>),
    Kept(Result<(), String>),
    Reverted,
}

#[derive(Clone, Debug)]
pub enum UpdateOutcome {
    Status(windows_update::Status),
    /// `Err` — UsoClient did not start.
    Scanned(Result<windows_update::ScanResult, String>),
    /// «Системні оновлення»: whether any Settings route opened.
    System(bool),
    Posture(windows_update::Posture),
    /// A mode pill / «Застосувати як адміністратор» finished; posture re-read after it.
    Applied(windows_update::ApplyOutcome, windows_update::Posture),
    /// Download + install of the selected subset finished.
    Installed(windows_update::InstallOutcome),
}

enum FlyoutCmd {
    None,
    Hide,
    Launch(StartItem),
    TogglePin { path: String, title: String },
    MergeFolder {
        a: FolderItem,
        b: FolderItem,
        into_folder: Option<String>,
    },
    CombineFolders { source_id: String, target_id: String },
    UnpackFolder(String),
    OpenFolder(String),
    RenameFolder { id: String, title: String },
    HideApp(String),
    UnhideApp(String),
    ToggleShowHidden,
    MoveToFolder {
        path: String,
        title: String,
        from_id: Option<String>,
        to_id: String,
    },
    HideCategory(String),
    UnhideCategory(String),
    MergeCategories { source_id: String, target_id: String },
    /// The calculator's result → clipboard.
    CopyText(String),
    /// A Control Panel hub row found by the search.
    RunCpl(cpl::CplAction),
}

enum FlyoutShellCmd {
    None,
    Hide,
    Launch(StartItem),
    TogglePin { path: String, title: String },
    MergeFolder {
        a: FolderItem,
        b: FolderItem,
        into_folder: Option<String>,
    },
    CombineFolders { source_id: String, target_id: String },
    UnpackFolder(String),
    OpenFolder(String),
    RenameFolder { id: String, title: String },
    HideApp(String),
    UnhideApp(String),
    ToggleShowHidden,
    MoveToFolder {
        path: String,
        title: String,
        from_id: Option<String>,
        to_id: String,
    },
    HideCategory(String),
    UnhideCategory(String),
    MergeCategories { source_id: String, target_id: String },
    CopyText(String),
    RunCpl(cpl::CplAction),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopoutId {
    Start,
    Wifi,
    Volume,
    Bluetooth,
    Overflow,
    TaskMenu,
    Settings,
    ControlPanel,
    WinX,
    Calendar,
    Language,
    Battery,
    Files,
    Personalize,
    Display,
    Update,
    /// LiteShell's own Control Panel pages (`sys_pages.rs`: «Електроживлення», …).
    SysPage,
    Run,
    Switcher,
    DesksOverview,
    /// LiteShell's «Відкрити за допомогою» (`open_with.rs`).
    OpenWith,
    /// Win+V — clipboard history (`clip_history.rs`).
    ClipHistory,
    /// A tray balloon (`NIF_INFO`) as a toast by the status area.
    Balloon,
}

/// What the Display window shows (I2); refreshed on open and after every mode change.
#[derive(Clone, Default)]
struct DisplayState {
    devices: Vec<display_settings::Device>,
    device: usize,
    modes: Vec<display_settings::Mode>,
    current: Option<display_settings::Mode>,
    current_orientation: Option<display_settings::Orientation>,
    /// Picked in the list / pills, not applied yet.
    mode: Option<display_settings::Mode>,
    orientation: Option<display_settings::Orientation>,
    scale_note: String,
    status: String,
    /// Applied dynamically; saved on «Зберегти», reverted at `deadline`.
    pending: Option<display_settings::Pending>,
    deadline: Option<Instant>,
    /// A mode change is running on its worker thread.
    busy: bool,
    /// Win+P topology (`display_settings::projection`); `None` = unknown.
    projection: Option<display_settings::Projection>,
}

enum DisplayCmd {
    Close,
    Drag,
    Device(usize),
    Mode(display_settings::Mode),
    Orientation(display_settings::Orientation),
    Projection(display_settings::Projection),
    Apply,
    Keep,
    Revert,
}

/// Explorer list actions in the Files window: clicks and keys on the selection.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FilesSel {
    Click { index: usize, ctrl: bool, shift: bool },
    /// Arrows / Home / End / Page: `ctrl` moves the focus alone (the selection stays),
    /// `shift` stretches the selection from the anchor (with `ctrl`: added to it).
    Step { delta: i32, shift: bool, ctrl: bool },
    /// Space: the row in focus selected; Ctrl+Space: in or out of the selection.
    Toggle { ctrl: bool },
    /// Every row not selected becomes selected, and the other way round.
    Invert,
    All,
    Open,
    Copy { cut: bool },
    Paste,
    Delete { permanent: bool },
    Rename,
    Context(usize),
    /// The rubber band over these rows (`add`: Ctrl held — added to the selection).
    Band { rows: Vec<usize>, add: bool },
}

/// What the Win+V window shows: the history when it opened, the row the arrows are on, and
/// the window a pick is pasted into.
#[derive(Clone, Default)]
struct ClipState {
    items: Vec<clip_history::ClipItem>,
    selected: usize,
    target: isize,
}

/// What the «Відкрити за допомогою» window shows (`open_with.rs`).
#[derive(Clone, Default)]
struct OpenWithState {
    path: PathBuf,
    handlers: Vec<open_with::HandlerInfo>,
    /// «Завжди відкривати … цією програмою».
    always: bool,
    /// Choosing the program for the type (Windows' «Змінити…»): a pick is kept, the file is
    /// not opened.
    assign: bool,
    /// The last pick failed to start.
    failed: bool,
}

/// What the Update window shows; `status` is `None` until the first wuapi read lands.
#[derive(Clone, Default)]
struct UpdateState {
    status: Option<windows_update::Status>,
    /// Pending updates from the last «Перевірити» search; `None` until one answered.
    pending: Option<u32>,
    /// Concrete updates from the last successful list search.
    updates: Vec<windows_update::PendingUpdate>,
    /// Selected [`windows_update::PendingUpdate::id`] values for install.
    selected: HashSet<String>,
    message: String,
    /// `UsoClient StartScan` + the last-search watch are running.
    scanning: bool,
    /// Download + install of the selection is running.
    installing: bool,
    /// The Settings chain for `ms-settings:windowsupdate` is running.
    opening_system: bool,
    /// AU policy + wuapi notification level; `None` until read.
    posture: Option<windows_update::Posture>,
    /// LiteShell's saved preference (copied from settings for the paint).
    mode: windows_update::AutoMode,
    /// A policy write (plain or UAC) is running.
    applying: bool,
    /// Result line under «Автооновлення».
    policy_message: String,
}

enum UpdateCmd {
    Close,
    Drag,
    Check,
    OpenSystem,
    SetMode(windows_update::AutoMode),
    /// UAC run of `--wu-policy` for the saved mode.
    ApplyElevated,
    ToggleUpdate { id: String },
    SelectAll(bool),
    InstallSelected,
}

/// What the Personalize popout shows of the system background (H4). Desktop icon options
/// are read live from `desktop::view_settings`.
#[derive(Clone)]
struct PersonalizeState {
    solid: bool,
    /// Last picture — kept while «Суцільний колір» is on, to switch back.
    picture: Option<std::path::PathBuf>,
    /// X1 — video wallpaper settings as saved (`path` set = «Відео» is on).
    video: crate::video_wallpaper::Config,
    /// Last video — kept while «Зображення» / «Суцільний колір» is on, to switch back.
    last_video: Option<std::path::PathBuf>,
    fit: WallpaperFit,
    color: [u8; 3],
    status: String,
    /// «Інший…» — the in-app colour picker, shown in place of the pages.
    color_picker: Option<(ColorTarget, personalization::ColorPicker)>,
    tab: PersonalizeTab,
}

/// Pages of the Personalize window (K3): desktop look / bar options.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum PersonalizeTab {
    /// Wallpaper and background colour.
    Look,
    /// Desktop icons and selection.
    Desktop,
    /// Theme, colours, opacity, window borders, tiling.
    Appearance,
    /// The desktop widget.
    Widgets,
    Taskbar,
}

/// What the colour picker of Personalize is choosing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ColorTarget {
    /// Desktop solid background.
    Background,
    /// Bar / panel body (`Settings::panel_rgb`).
    Panel,
    /// Inner-edge highlight of the bar (`Settings::edge_accent_rgb`).
    EdgeAccent,
}

enum PersonalizeCmd {
    Close,
    Drag,
    Tab(PersonalizeTab),
    Solid(bool),
    Browse,
    /// X1 — «Відео» on (the last video, or the picker) / off.
    Video(bool),
    BrowseVideo,
    VideoPause { battery: bool, remote: bool },
    Fit(WallpaperFit),
    Color([u8; 3]),
    ChooseColor(ColorTarget),
    ColorPicker(personalization::ColorPickerCmd),
    View(crate::desktop::ViewSettings),
    /// M3 — wallpaper picker: open a folder / mark a picture / apply it / back to the pages.
    PickerGoto(PathBuf),
    PickerSelect(PathBuf),
    PickerChoose(PathBuf),
    PickerCancel,
}

/// M3 — the in-app wallpaper picker, shown in the Personalize window in place of its pages.
struct WallpaperPicker {
    /// Shortcut pills: Pictures / Desktop / Downloads, Windows wallpapers, fixed drives.
    places: Vec<crate::files::FileEntry>,
    cwd: PathBuf,
    crumbs: Vec<crate::files::FileEntry>,
    dirs: Vec<crate::files::FileEntry>,
    pictures: Vec<crate::files::FileEntry>,
    selected: Option<PathBuf>,
    error: Option<String>,
    thumbs: HashMap<PathBuf, TextureHandle>,
    /// X1 — lists videos (MP4 …) for the video wallpaper instead of pictures.
    videos: bool,
    /// Bumped per folder listing and on close — thumbnail workers of an older one stop.
    generation: Arc<AtomicU64>,
}

/// Files, Personalize and the Control Panel are sized by the user (M2); Display stays
/// fitted to its content.
fn user_resizable(id: PopoutId) -> bool {
    matches!(
        id,
        PopoutId::Files | PopoutId::Personalize | PopoutId::ControlPanel | PopoutId::SysPage
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PopoutAnchor {
    StartLeft,
    StatusRight,
    /// Floating window (I1): centred on the primary work area when shown, then wherever
    /// the user drags it — never tied to the bar.
    Free,
    /// Overlay over the whole work area of the bar monitor (Alt+Tab).
    WorkArea,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverflowPanel {
    Tray,
    Windows,
}

#[derive(Clone, Debug)]
struct TaskMenuTarget {
    hwnd: isize,
    path: String,
    title: String,
    pinned: bool,
    recent: Vec<jumplist::RecentItem>,
}

enum BarCmd {
    None,
    ToggleMenu,
    Activate(isize),
    LaunchExe(String),
    RunAs(String),
    TogglePin { path: String, title: String },
    OpenFileLocation(String),
    /// Launch another instance (jump-list style "Open new window").
    OpenNewWindow(String),
    RemoveRecent { app_path: String, target: String },
    ReorderPins { from: usize, to: usize },
    CloseWindow(isize),
    CloseWindows(Vec<isize>),
    OpenTaskMenu {
        hwnd: isize,
        path: String,
        title: String,
        pinned: bool,
    },
    ToggleWifi,
    ToggleVolume,
    ToggleCalendar,
    ShiftCalendar(i32),
    CalendarToday,
    ToggleLanguage,
    ToggleBattery,
    SelectLanguage(u32),
    ToggleBluetooth,
    ToggleOverflow,
    ToggleSeatOverflow,
    /// A left click on a tray icon; `true` = the second of a double click.
    ClickTray(TrayIcon, bool),
    /// Native right-click menu for a tray icon (Explorer / owner hwnd).
    ContextTray(TrayIcon),
    ToggleCornerTray(String),
    ConnectWifi { guid: GUID, profile: String },
    /// Prompt for WPA2 passphrase, create profile, connect.
    ConnectWifiPassphrase { guid: GUID, ssid: String },
    SetWifiRadio { on: bool },
    RefreshWifi,
    SetBluetooth { on: bool },
    SetVolume { percent: u8 },
    WheelVolume { percent: u8 },
    SetMute { muted: bool },
    SetBrightness { percent: u8 },
    OpenSettings,
    /// Personalize on its «Панель» page (K3) — from the bar tools menu.
    OpenBarSettings,
    OpenTaskMgr,
    OpenRecycleBin,
    OpenLiteShellDir,
    OpenSound,
    OpenWifiSettings,
    OpenBtSettings,
    /// BT popout «Додати пристрій» → `DevicePairingWizard.exe`.
    OpenBtPairing,
    OpenLanguageSettings,
    OpenPowerSettings,
    ToggleDesktop,
    OpenTaskView,
    /// Switcher tile clicked.
    SwitcherPick(usize),
    /// Desks overview: desk header or the empty part of its column clicked.
    DesksSwitch(usize),
    DesksClose,
    DesksDrag,
    /// Desks overview: a window tile clicked.
    DesksActivate { desk: usize, hwnd: isize },
    /// A window tile dropped on another desk's column (Win+Tab).
    DesksMove { hwnd: isize, desk: usize },
    OpenNotificationCenter,
    OpenCalendarDay { year: i32, month: u32, day: u32 },
    OpenSearch,
    /// Run popout: execute the line.
    RunCommand(String),
    /// B4.2 — navigate LiteShell folder browser.
    FilesEnter(std::path::PathBuf),
    FilesOpen(std::path::PathBuf),
    FilesGoUp,
    /// Back / forward through the Files history (`steps` places at once — the ← / → lists).
    FilesHistory { back: bool, steps: usize },
    /// «Цей ПК» — the roots list.
    FilesRoots,
    /// The filter box's text: the rows of the folder whose names contain it.
    FilesFilter(String),
    /// Enter in the filter field: look in the subfolders too.
    FilesSearch(String),
    FilesNewFolder,
    /// A row dragged out: a shell drag of the selection (with that row).
    FilesDragOut(usize),
    /// A folder in a Files window of its own.
    FilesNewWindow(std::path::PathBuf),
    /// The Recycle Bin in Files: the selected rows back where they were.
    FilesBinRestore,
    /// The Recycle Bin in Files: empty it (after LiteShell's question).
    FilesBinEmpty,
    /// Tabs: activate, close, a new one (at a folder, `None` = «Цей ПК»).
    FilesTab(usize),
    FilesTabClose(usize),
    FilesTabNew(Option<std::path::PathBuf>),
    /// A tab dragged along the strip: from, to (strip order).
    FilesTabMove(usize, usize),
    /// A tab dragged out of the window: a window of its own.
    FilesTabDetach(usize),
    FilesUndo,
    FilesView(crate::files::ViewOptions),
    /// Title strip of the floating Files window (L2).
    FilesClose,
    FilesDrag,
    /// Navigate Files browser to an absolute path (breadcrumb / address bar).
    FilesGoto(std::path::PathBuf),
    FilesDelete(std::path::PathBuf),
    FilesRename(std::path::PathBuf),
    FilesProperties(std::path::PathBuf),
    /// «Вилучити» on a USB drive in the Files roots (`removable::eject`).
    FilesEject(std::path::PathBuf),
    /// E5 — native shell menu for a Files row (`Some`) or the cwd background (`None`).
    FilesShellMenu(Option<std::path::PathBuf>),
    /// Selection, keys and the row menu of the Files list.
    FilesSel(FilesSel),
    /// A column header: sort by it (the same again: reverse).
    FilesSortBy(crate::files::SortKey),
    OpenWinX,
    OpenControlPanel,
    CplClose,
    CplDrag,
    OpenWithLaunch(usize),
    /// Win+V window: paste row, select row (arrows), forget row, forget all, close, drag.
    ClipPaste(usize),
    ClipSelect(usize),
    ClipRemove(usize),
    ClipClear,
    ClipClose,
    ClipDrag,
    OpenWithBrowse,
    OpenWithAlways(bool),
    OpenWithClose,
    OpenWithDrag,
    BalloonClick,
    BalloonClose,
    Personalize(PersonalizeCmd),
    Display(DisplayCmd),
    Update(UpdateCmd),
    Power(PowerCmd),
    Net(NetCmd),
    Programs(ProgramsCmd),
    Firewall(FirewallCmd),
    Devices(DevicesCmd),
    Fonts(FontsCmd),
    System(SystemCmd),
    Builtin(BuiltinCmd),
    Users(UsersCmd),
    Clock(ClockCmd),
    Defaults(DefaultsCmd),
    Security(SecurityCmd),
    Sound(SoundCmd),
    Input(InputCmd),
    Bin(BinCmd),
    Services(ServicesCmd),
    /// The Control Panel window's quick-access column: a page to show.
    SysNav(SysPage),
    SetLiteShellShell,
    RestoreExplorerShell,
    SetEdge(BarEdge),
    /// A Control Panel hub row was clicked.
    LaunchCplAction(cpl::CplAction),
    /// A row the user added to the Control Panel hub: its target.
    CplOpenCustom(String),
    WinXLaunch(&'static str),
    RefreshBluetooth,
    ConnectBluetooth { address: String },
    DisconnectBluetooth { address: String },
    PairBluetooth { address: String },
    RefreshToasts,
    DismissToast { id: u32 },
    ClearToasts,
    /// «Не турбувати» in the calendar's notifications.
    ToggleToastsQuiet,
    /// ⏮ ⏯ ⏭ of the media card in Quick Settings.
    Media(crate::media::MediaCmd),
    /// A history row: start the program it came from.
    LaunchToastSender(String),
    ReplaceSettings(settings::Settings),
}

/// `liteshell.exe --files [folder]`: only the Files window, in a process of its own — no bar,
/// desktop, keyboard hook or tray. Closing the window ends the process.
pub fn run_files_host(path: Option<PathBuf>) {
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            logutil::error(&format!("files host: EventLoop build failed: {err}"));
            return;
        }
    };
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);
    let proxy = event_loop.create_proxy();
    let files_proxy = proxy.clone();
    crate::files::set_opener(move |path| {
        let _ = files_proxy.send_event(UserEvent::OpenFilesAt(path));
    });
    let changed_proxy = proxy.clone();
    crate::files::set_change_sink(move |path| {
        let _ = changed_proxy.send_event(UserEvent::FilesChanged(path));
    });
    let thumbs_proxy = proxy.clone();
    crate::thumbs::set_sink(move || {
        let _ = thumbs_proxy.send_event(UserEvent::FilesRedraw);
    });
    let drop_proxy = proxy.clone();
    crate::files_dragdrop::set_redraw(move || {
        let _ = drop_proxy.send_event(UserEvent::FilesRedraw);
    });
    let open_with_proxy = proxy.clone();
    open_with::set_opener(move |path, assign| {
        let _ = open_with_proxy.send_event(UserEvent::OpenWith(path, assign));
    });
    let select_proxy = proxy.clone();
    crate::files_shellwindow::set_select_sink(move |hwnd, path| {
        let _ = select_proxy.send_event(UserEvent::FilesSelectIn(hwnd, path));
    });
    logutil::info(&format!("files host: start at {path:?}"));
    // The shell's «open this folder» (Win+E, a folder opened anywhere) comes here.
    let ipc_proxy = proxy.clone();
    crate::files_host::serve(move |folder| {
        let _ = ipc_proxy.send_event(UserEvent::OpenFilesAt(folder));
    });
    // Pending in the shell's window list before the window exists («show in folder» waits).
    if let Some(folder) = path.as_deref().filter(|p| p.is_dir()) {
        crate::files_shellwindow::register_pending(folder);
    }
    let mut app = ShellApp::new(Vec::new(), proxy);
    app.files_host = true;
    app.files_host_start = Some(path.unwrap_or_default());
    if let Err(err) = event_loop.run_app(&mut app) {
        logutil::error(&format!("files host: event loop exited: {err}"));
    }
    logutil::info("files host: exit");
    // Done: the windows are gone, the sizes saved. The process ends here, without the
    // teardown after `main` (DLL detach — on another PC's GL driver it spun for good and the
    // closed Files window hung «not responding»).
    files_host_terminate();
}

/// End the Files process at once.
fn files_host_terminate() {
    unsafe {
        let _ = windows::Win32::System::Threading::TerminateProcess(
            windows::Win32::System::Threading::GetCurrentProcess(),
            0,
        );
    }
}

/// The last Files window closed: whatever stalls the way out (a GL driver, a COM call), the
/// process is gone in a few seconds.
fn arm_files_exit_watchdog() {
    let _ = std::thread::Builder::new().name("liteshell-files-exit".into()).spawn(|| {
        std::thread::sleep(Duration::from_secs(3));
        logutil::error("files host: exit stalled 3 s — terminated");
        files_host_terminate();
    });
}

pub fn run(groups: Vec<StartGroup>) {
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            logutil::error(&format!("winit EventLoop build failed: {err}"));
            return;
        }
    };
    // No raw input. By default winit registers the keyboard for raw input while one of its
    // windows has focus, and then Windows does not call this process's own `WH_KEYBOARD_LL`
    // hook at all while a LiteShell window is in front (Start, Quick Settings, the desktop):
    // Win chords went past LiteShell to the system (stock Quick Settings on Win+A, Win held
    // + A again did nothing, Win up opened Start). LiteShell uses no device events.
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);
    let proxy = event_loop.create_proxy();
    let wake_proxy = proxy.clone();
    clip_history::start();
    hotkey::start(Arc::new(move |event| {
        let user = match event {
            hotkey::HotkeyWake::ToggleMenu => UserEvent::ToggleMenu,
            hotkey::HotkeyWake::OpenSearch => UserEvent::OpenSearch,
            hotkey::HotkeyWake::OpenRun => UserEvent::OpenRun,
            hotkey::HotkeyWake::OpenExplorer => UserEvent::OpenExplorer,
            hotkey::HotkeyWake::ToggleQuickSettings => UserEvent::ToggleQuickSettings,
            hotkey::HotkeyWake::ToggleCalendar => UserEvent::ToggleCalendar,
            hotkey::HotkeyWake::ActivateTask { index, mods } => {
                UserEvent::ActivateTask { index, mods }
            }
            hotkey::HotkeyWake::TaskNavigate(nav) => UserEvent::TaskNavigate(nav),
            hotkey::HotkeyWake::DeskDelta { delta } => UserEvent::DeskDelta { delta },
            hotkey::HotkeyWake::AltTabStep { backward, focus } => UserEvent::AltTabStep { backward, focus },
            hotkey::HotkeyWake::AltTabCommit => UserEvent::AltTabCommit,
            hotkey::HotkeyWake::AltTabCancel => UserEvent::AltTabCancel,
            hotkey::HotkeyWake::OpenDesksOverview => UserEvent::OpenDesksOverview,
            hotkey::HotkeyWake::Screenshot(kind) => UserEvent::Screenshot(kind),
            hotkey::HotkeyWake::Window(key) => UserEvent::Window(key),
        };
        let _ = wake_proxy.send_event(user);
    }));
    let bar_proxy = proxy.clone();
    crate::bar_events::set_wake(move || {
        let _ = bar_proxy.send_event(UserEvent::BarChanged);
    });
    let attention_proxy = proxy.clone();
    crate::attention::set_redraw(Arc::new(move || {
        let _ = attention_proxy.send_event(UserEvent::RequestRedraw(None));
    }));
    let balloon_proxy = proxy.clone();
    tray::set_balloon_sink(move |balloon| {
        let _ = balloon_proxy.send_event(UserEvent::Balloon(balloon));
    });
    crate::audio::watch();
    crate::open_with_com::register();
    status::watch_wifi();
    crate::desktop::watch_panic_flag();
    let media_proxy = proxy.clone();
    crate::media::start(move || {
        let _ = media_proxy.send_event(UserEvent::RequestRedraw(None));
    });
    let shot_proxy = proxy.clone();
    crate::screenshot::set_done_sink(move |done| {
        let _ = shot_proxy.send_event(UserEvent::ShotDone(done));
    });
    let sysstat_proxy = proxy.clone();
    crate::sysstat::start(move || {
        let _ = sysstat_proxy.send_event(UserEvent::RequestRedraw(None));
    });
    let toast_proxy = proxy.clone();
    notifications::watch(move |toast| {
        let _ = toast_proxy.send_event(UserEvent::Toast(toast));
    });
    let files_proxy = proxy.clone();
    crate::files::set_opener(move |path| {
        let _ = files_proxy.send_event(UserEvent::OpenFilesAt(path));
    });
    let changed_proxy = proxy.clone();
    crate::files::set_change_sink(move |path| {
        let _ = changed_proxy.send_event(UserEvent::FilesChanged(path));
    });
    let thumbs_proxy = proxy.clone();
    crate::thumbs::set_sink(move || {
        let _ = thumbs_proxy.send_event(UserEvent::FilesRedraw);
    });
    let drop_proxy = proxy.clone();
    crate::files_dragdrop::set_redraw(move || {
        let _ = drop_proxy.send_event(UserEvent::FilesRedraw);
    });
    let open_with_proxy = proxy.clone();
    open_with::set_opener(move |path, assign| {
        let _ = open_with_proxy.send_event(UserEvent::OpenWith(path, assign));
    });
    // The system Open With is dead in sole-shell — LiteShell's own window replaces it.
    // Aero Snap is Explorer's: LiteShell's own drag snapping and layout picker.
    crate::drag_snap::install();
    crate::tiling::install();
    let personalize_proxy = proxy.clone();
    personalization::set_opener(move || {
        let _ = personalize_proxy.send_event(UserEvent::OpenPersonalize);
    });
    let dismiss_proxy = proxy.clone();
    crate::desktop::set_flyout_dismisser(move || {
        let _ = dismiss_proxy.send_event(UserEvent::DismissFlyouts);
    });
    let foreign_proxy = proxy.clone();
    crate::attention::set_foreign_activate(Arc::new(move |hwnd| {
        let _ = foreign_proxy.send_event(UserEvent::ForeignWindowActivated(hwnd));
    }));
    let display_proxy = proxy.clone();
    display_settings::set_opener(move || {
        let _ = display_proxy.send_event(UserEvent::OpenDisplay);
    });
    let update_proxy = proxy.clone();
    windows_update::set_opener(move || {
        let _ = update_proxy.send_event(UserEvent::OpenUpdate);
    });
    let power_proxy = proxy.clone();
    crate::power_page::set_opener(move || {
        let _ = power_proxy.send_event(UserEvent::OpenSysPage(SysPage::Power));
    });
    let hub_proxy = proxy.clone();
    cpl::set_hub_opener(move || {
        let _ = hub_proxy.send_event(UserEvent::OpenSysPage(SysPage::Hub));
    });
    let search_proxy = proxy.clone();
    crate::shell_ops::set_search_opener(move || {
        let _ = search_proxy.send_event(UserEvent::OpenSearch);
    });
    let page_proxy = proxy.clone();
    crate::sysutil::set_page_opener(move |name| {
        let page = match name {
            "defaults" => SysPage::Defaults,
            "security" => SysPage::Security,
            "sound" => SysPage::Sound,
            "input" => SysPage::Input,
            "bin" => SysPage::Bin,
            "services" => SysPage::Services,
            _ => return,
        };
        let _ = page_proxy.send_event(UserEvent::OpenSysPage(page));
    });
    let clock_proxy = proxy.clone();
    crate::clock_page::set_opener(move || {
        let _ = clock_proxy.send_event(UserEvent::OpenSysPage(SysPage::Clock));
    });
    let users_proxy = proxy.clone();
    crate::users_page::set_opener(move || {
        let _ = users_proxy.send_event(UserEvent::OpenSysPage(SysPage::Users));
    });
    let builtin_proxy = proxy.clone();
    crate::builtin_apps::set_opener(move || {
        let _ = builtin_proxy.send_event(UserEvent::OpenSysPage(SysPage::Builtin));
    });
    let system_proxy = proxy.clone();
    crate::system_page::set_opener(move || {
        let _ = system_proxy.send_event(UserEvent::OpenSysPage(SysPage::System));
    });
    let fonts_proxy = proxy.clone();
    crate::fonts_page::set_opener(move || {
        let _ = fonts_proxy.send_event(UserEvent::OpenSysPage(SysPage::Fonts));
    });
    let devices_proxy = proxy.clone();
    crate::devices_page::set_opener(move || {
        let _ = devices_proxy.send_event(UserEvent::OpenSysPage(SysPage::Devices));
    });
    let firewall_proxy = proxy.clone();
    crate::firewall_page::set_opener(move || {
        let _ = firewall_proxy.send_event(UserEvent::OpenSysPage(SysPage::Firewall));
    });
    let programs_proxy = proxy.clone();
    crate::programs_page::set_opener(move || {
        let _ = programs_proxy.send_event(UserEvent::OpenSysPage(SysPage::Programs));
    });
    let net_proxy = proxy.clone();
    crate::network_page::set_opener(move || {
        let _ = net_proxy.send_event(UserEvent::OpenSysPage(SysPage::Network));
    });
    // One wake per burst of interface changes (a switch fires several).
    static NET_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let net_watch_proxy = proxy.clone();
    crate::network_page::watch(move || {
        if !NET_PENDING.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let proxy = net_watch_proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(400));
                NET_PENDING.store(false, std::sync::atomic::Ordering::Release);
                let _ = proxy.send_event(UserEvent::NetChanged);
            });
        }
    });
    if let Ok(mut settled) = FREE_SETTLED_PROXY.lock() {
        *settled = Some(proxy.clone());
    }
    let pin_proxy = proxy.clone();
    pins::set_requester(move |request| {
        let _ = pin_proxy.send_event(UserEvent::PinRequest(request));
    });
    tray::start();
    logutil::info("entering winit+egui event loop (bar always visible, flyout toggled)");
    if crate::shell_swap::is_liteshell_shell_registered() {
        logutil::info("shell_swap: HKCU Shell points at LiteShell (B1 registered; active after logon)");
    }
    let mut app = ShellApp::new(groups, proxy);
    // Folders opened by any program go to Files (stage 5: always — Explorer does not open them).
    crate::files_host::register_folder_handler(true);
    if let Err(err) = event_loop.run_app(&mut app) {
        logutil::error(&format!("winit event loop exited: {err}"));
    }
    if let Some(code) = crate::shell_swap::take_pending_exit_code() {
        logutil::info(&format!("ui process exit {code} (shell host handoff)"));
        std::process::exit(code);
    }
}

pub(crate) struct GlowSurface {
    gl_window: GlutinWindowContext,
    gl: Arc<glow::Context>,
    egui_glow: egui_glow::EguiGlow,
    /// Physical outer position + inner size. egui ViewportCommand must not override this.
    locked_pos: Option<PhysicalPosition<i32>>,
    locked_size: Option<PhysicalSize<u32>>,
    /// Floating window: the user moves it, so only the size is enforced.
    free_pos: bool,
    /// Parked off-screen for the first paint of a showing — do not snap back to `locked_pos`.
    hold_offscreen: bool,
    /// Floating window the user also sizes (M2): its edges are sizing grips, the bounds
    /// come from the window attributes.
    user_sized: bool,
    /// Bar strips: per-pixel alpha so the body can fade while icons stay opaque.
    transparent: bool,
    /// Last `run_and_swap` presented a frame (a reveal may rely on the buffer).
    painted: bool,
    /// `destroy` ran (GL objects freed).
    destroyed: bool,
    /// For a fresh egui context (`reset_egui`): its repaint callback wakes the loop.
    proxy: EventLoopProxy<UserEvent>,
    /// The bar: frames go to the window as a layered bitmap (`layered_present`), not by
    /// `SwapBuffers`. `layered` is the render target, made on the first frame / resize.
    layered_mode: bool,
    /// The bar keeps a click-through band (`bar_click_band`); a page takes every click.
    layered_is_bar: bool,
    layered: Option<crate::layered_present::LayeredTarget>,
}

/// An egui context on `gl` for the window `source`: LiteShell's fonts and style, repaints
/// asked through `proxy`.
/// Surfaces egui asked to repaint later (`request_repaint_after`), with when.
static REPAINT_LATER: std::sync::Mutex<Vec<(WindowId, Instant)>> = std::sync::Mutex::new(Vec::new());

fn repaint_later(source: WindowId, delay: Duration) {
    // Longer than the housekeeping minute: that repaint comes anyway.
    if delay > HOUSEKEEPING {
        return;
    }
    let at = Instant::now() + delay;
    if let Ok(mut list) = REPAINT_LATER.lock() {
        match list.iter_mut().find(|(id, _)| *id == source) {
            Some(entry) => entry.1 = entry.1.min(at),
            None => list.push((source, at)),
        }
    }
}

/// The earliest pending later-repaint.
fn repaint_later_due() -> Option<Instant> {
    REPAINT_LATER.lock().ok().and_then(|list| list.iter().map(|(_, at)| *at).min())
}

/// The surfaces whose later-repaint is due (taken out of the list).
fn take_due_repaints(now: Instant) -> Vec<WindowId> {
    let Ok(mut list) = REPAINT_LATER.lock() else {
        return Vec::new();
    };
    let due = list.iter().filter(|(_, at)| *at <= now).map(|(id, _)| *id).collect();
    list.retain(|(_, at)| *at > now);
    due
}

fn new_egui(
    event_loop: &ActiveEventLoop,
    gl: &Arc<glow::Context>,
    proxy: EventLoopProxy<UserEvent>,
    source: WindowId,
) -> egui_glow::EguiGlow {
    let egui_glow = egui_glow::EguiGlow::new(event_loop, Arc::clone(gl), None, None, true);
    chrome::apply(&egui_glow.egui_ctx);
    egui_glow.egui_ctx.set_request_repaint_callback(move |info| {
        if info.delay.is_zero() {
            let _ = proxy.send_event(UserEvent::RequestRedraw(Some(source)));
        } else {
            repaint_later(source, info.delay);
        }
    });
    egui_glow
}

impl GlowSurface {
    pub(crate) fn new(
        event_loop: &ActiveEventLoop,
        attrs: WindowAttributes,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Result<Self, String> {
        let transparent = attrs.transparent;
        // The bar, and the windows the user sizes (Files, the pages): both are transparent
        // GL windows, and both lost their image on the same system events.
        let is_bar = attrs.title == "LiteShellBar";
        let layered_mode = transparent && if is_bar { bar_layered_present() } else { pages_layered_present() };
        let gl_window = unsafe { GlutinWindowContext::new(event_loop, attrs)? };
        guard_taskbar_created(gl_window.window());
        if layered_mode {
            if let Ok(handle) = gl_window.window().window_handle() {
                if let RawWindowHandle::Win32(win) = handle.as_raw() {
                    crate::layered_present::make_layered(HWND(win.hwnd.get() as *mut c_void));
                }
            }
        }
        let gl = Arc::new(unsafe {
            glow::Context::from_loader_function(|symbol| {
                let Ok(cstr) = std::ffi::CString::new(symbol) else {
                    return std::ptr::null();
                };
                gl_window.get_proc_address(&cstr)
            })
        });
        static RENDERER_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !RENDERER_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            use glow::HasContext as _;
            let (vendor, renderer, version) = unsafe {
                (
                    gl.get_parameter_string(glow::VENDOR),
                    gl.get_parameter_string(glow::RENDERER),
                    gl.get_parameter_string(glow::VERSION),
                )
            };
            logutil::info(&format!("ui GL: {vendor} / {renderer} / {version}"));
            let (double, alpha, samples) = unsafe {
                (
                    gl.get_parameter_i32(0x0C32), // GL_DOUBLEBUFFER
                    gl.get_parameter_i32(0x0D55), // GL_ALPHA_BITS (compat)
                    gl.get_parameter_i32(glow::SAMPLES),
                )
            };
            logutil::info(&format!("ui GL: doublebuffer={double} alpha_bits={alpha} samples={samples} transparent={transparent}"));
            let on = LEGACY_GL_FRAME.load(std::sync::atomic::Ordering::Relaxed);
            if legacy_gl_frame(&vendor, &version) != on {
                logutil::info(&format!(
                    "ui GL: popup styles {} but this GL driver says {} — check `legacy_display_driver`",
                    if on { "on" } else { "off" },
                    if on { "modern" } else { "legacy" },
                ));
            }
        }
        let egui_glow = new_egui(event_loop, &gl, proxy.clone(), gl_window.window().id());
        Ok(Self {
            gl_window,
            gl,
            egui_glow,
            locked_pos: None,
            locked_size: None,
            free_pos: false,
            hold_offscreen: false,
            user_sized: false,
            transparent,
            painted: false,
            destroyed: false,
            proxy,
            layered_mode,
            layered_is_bar: is_bar,
            layered: None,
        })
    }

    /// A hidden flyout gives its egui context back: the font atlas (CPU image + GL texture,
    /// a few MB each, one per context — egui shares none), the painter's buffers and the
    /// memory of its widgets. The next showing builds them again in a frame.
    fn reset_egui(&mut self, event_loop: &ActiveEventLoop) -> [usize; 2] {
        let atlas = self.egui_glow.egui_ctx.fonts(|f| f.font_image_size());
        // A user-sized window's HWND: `floating_header` draws minimise / maximise from it (it
        // went with the old context — after an Escape the window came back with close only).
        let app_hwnd: Option<isize> = self.egui_glow.egui_ctx.data(|d| d.get_temp(Id::new(APP_HWND_KEY)));
        let _ = self.make_current();
        self.egui_glow.destroy();
        self.egui_glow = new_egui(event_loop, &self.gl, self.proxy.clone(), self.window_id());
        if let Some(hwnd) = app_hwnd {
            self.egui_glow.egui_ctx.data_mut(|d| d.insert_temp(Id::new(APP_HWND_KEY), hwnd));
        }
        self.painted = false;
        atlas
    }

    pub(crate) fn window(&self) -> &Window {
        self.gl_window.window()
    }

    fn window_id(&self) -> WindowId {
        self.window().id()
    }

    pub(crate) fn hwnd(&self) -> Option<HWND> {
        let handle = self.window().window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win) => Some(HWND(win.hwnd.get() as *mut c_void)),
            _ => None,
        }
    }

    fn make_current(&self) -> Result<(), String> {
        self.gl_window.make_current()
    }

    pub(crate) fn resize(&mut self, physical_size: PhysicalSize<u32>) {
        if self.make_current().is_ok() {
            self.gl_window.resize(physical_size);
        }
    }

    pub(crate) fn on_window_event(&mut self, event: &WindowEvent) -> bool {
        // The click that picked a text field's menu item also reaches the window under the
        // menu (Files: a breadcrumb or a row under it navigated, the pasted text was gone).
        if matches!(event, WindowEvent::MouseInput { .. }) && text_menu_just_closed() {
            return false;
        }
        self.egui_glow
            .on_window_event(self.gl_window.window(), event)
            .repaint
    }

    fn set_locked_geom(&mut self, pos: PhysicalPosition<i32>, size: PhysicalSize<u32>) {
        self.locked_pos = Some(pos);
        self.locked_size = Some(size);
    }

    /// Undo egui `ViewportCommand::{InnerSize,MinInnerSize,MaxInnerSize,OuterPosition}`.
    /// Never `SWP_SHOWWINDOW` here — that steals focus from the flyout.
    fn enforce_locked_geom(&self) {
        let Some(size) = self.locked_size else {
            return;
        };
        let window = self.window();
        if self.user_sized {
            // Maximised or minimised, the system owns the size.
            if window.is_maximized() || window.is_minimized() == Some(true) {
                return;
            }
            // A drag of the user owns the size until the system size / move loop ends.
            if !FREE_SIZEMOVE.load(AtomicOrdering::Relaxed) && window.inner_size() != size {
                let _ = window.request_inner_size(size);
            }
            return;
        }
        window.set_resizable(false);
        window.set_min_inner_size(Some(size));
        window.set_max_inner_size(Some(size));
        if window.inner_size() != size {
            let _ = window.request_inner_size(size);
        }
        if self.free_pos || self.hold_offscreen {
            return;
        }
        let Some(pos) = self.locked_pos else {
            return;
        };
        let drifted = match window.outer_position() {
            Ok(current) => (current.x - pos.x).abs() > 8 || (current.y - pos.y).abs() > 8,
            Err(_) => true,
        };
        if drifted {
            window.set_outer_position(pos);
        }
    }

    pub(crate) fn run_and_swap<F>(&mut self, paint: F) -> Result<(), String>
    where
        F: FnMut(&egui::Context),
    {
        self.painted = false;
        let t0 = Instant::now();
        self.make_current()?;
        // egui TextEdit caret requires RawInput.focused. On Win32, SetForegroundWindow
        // can succeed while GetFocus is elsewhere and winit never emits Focused(true).
        if window_has_keyboard_focus(self.hwnd()) || self.window().has_focus() {
            self.egui_glow.egui_winit.egui_input_mut().focused = true;
        }
        if let Some(hwnd) = self.hwnd() {
            let mut origin = POINT::default();
            if unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
                self.egui_glow
                    .egui_ctx
                    .data_mut(|d| d.insert_temp(Id::new(CLIENT_ORIGIN_PX), (origin.x, origin.y)));
            }
        }
        crate::bar_events::add_time(crate::bar_events::Span::MakeCurrent, t0);
        let t1 = Instant::now();
        self.egui_glow.run(self.gl_window.window(), paint);
        crate::bar_events::add_time(crate::bar_events::Span::EguiRun, t1);
        let t2 = Instant::now();
        // egui_glow applies viewport resize/move; snap back before present.
        self.enforce_locked_geom();
        if self.layered_mode {
            if let Some(result) = self.paint_layered() {
                crate::bar_events::add_time(crate::bar_events::Span::GlPaint, t2);
                let raw = self.hwnd().map(|h| h.0 as isize).unwrap_or(0);
                trace(|| format!("{raw:#x} layered {}", result.is_ok()));
                if trace_on() {
                    ring_note(format!("{raw:#x} layered {}", result.is_ok()));
                }
                match result {
                    Ok(()) => {
                        self.painted = true;
                        return Ok(());
                    }
                    // An invisible bar is worse than a blinking one.
                    Err(err) => logutil::error(&format!("ui bar: {err} — presenting by SwapBuffers")),
                }
            } else {
                logutil::error("ui bar: layered target failed — presenting by SwapBuffers");
            }
            // No render target (FBO / DIB failed) or no layered update: GL from now on.
            self.layered_mode = false;
            if let Some(target) = self.layered.take() {
                target.destroy(&self.gl);
            }
            if let Some(hwnd) = self.hwnd() {
                crate::layered_present::forget(hwnd);
                unsafe {
                    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
                    SetWindowLongW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_LAYERED.0 as i32));
                }
            }
        }
        unsafe {
            if self.transparent {
                self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
            } else {
                // Same colour as the panel fill: a frame that shows the clear (resize,
                // first present) must not read as a gray / white flash.
                let panel = chrome::panel();
                self.gl.clear_color(
                    f32::from(panel.r()) / 255.0,
                    f32::from(panel.g()) / 255.0,
                    f32::from(panel.b()) / 255.0,
                    1.0,
                );
            }
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        self.egui_glow.paint(self.gl_window.window());
        crate::bar_events::add_time(crate::bar_events::Span::GlPaint, t2);
        let t3 = Instant::now();
        let swapped = self
            .gl_window
            .swap_buffers()
            .map_err(|err| format!("swap_buffers failed: {err}"));
        crate::bar_events::add_time(crate::bar_events::Span::Swap, t3);
        trace(|| format!("{:#x} swapped {}", self.hwnd().map(|h| h.0 as isize).unwrap_or(0), swapped.is_ok()));
        if trace_on() {
            ring_note(format!("{:#x} swapped {}", self.hwnd().map(|h| h.0 as isize).unwrap_or(0), swapped.is_ok()));
        }
        let first = swapped.is_ok() && !self.painted;
        self.painted = swapped.is_ok();
        if first && LEGACY_GL_FRAME.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(hwnd) = self.hwnd() {
                keep_popup_styles(hwnd);
            }
        }
        swapped
    }

    /// The frame into the layered target and on to the window; `None` when no target
    /// could be made.
    fn paint_layered(&mut self) -> Option<Result<(), String>> {
        let size = self.window().inner_size();
        let (w, h) = (size.width.max(1) as i32, size.height.max(1) as i32);
        if self.layered.as_ref().is_some_and(|t| t.size() != (w, h)) {
            if let Some(old) = self.layered.take() {
                old.destroy(&self.gl);
            }
        }
        if self.layered.is_none() {
            self.layered = Some(crate::layered_present::LayeredTarget::new(&self.gl, w, h)?);
        }
        let hwnd = self.hwnd()?;
        let target = self.layered.as_ref()?;
        target.bind(&self.gl);
        unsafe {
            self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        self.egui_glow.paint(self.gl_window.window());
        crate::layered_present::make_layered(hwnd);
        let band = if self.layered_is_bar { bar_click_band() } else { None };
        Some(target.present(&self.gl, hwnd, band))
    }

    fn destroy(&mut self) {
        if std::mem::replace(&mut self.destroyed, true) {
            return;
        }
        // The context is shared: current on this window's surface while its GL objects go.
        let _ = self.make_current();
        if let Some(target) = self.layered.take() {
            target.destroy(&self.gl);
        }
        self.egui_glow.destroy();
    }
}

impl Drop for GlowSurface {
    /// A surface dropped without `destroy` (an extra bar of a monitor gone): with the GL
    /// context shared and alive, its textures and buffers would stay allocated for good.
    fn drop(&mut self) {
        self.destroy();
    }
}

struct PopoutWin {
    surface: GlowSurface,
    /// An app window (Files, Personalize, Control Panel): never made topmost.
    app_window: bool,
    visible: bool,
    saw_focus: bool,
    ignore_focus_loss_until: Instant,
    width_dip: f32,
    height_dip: f32,
    anchor: PopoutAnchor,
    /// `PopoutAnchor::Free`: already centred for this showing — keep where it is.
    placed: bool,
}

impl PopoutWin {
    fn window_id(&self) -> WindowId {
        self.surface.window_id()
    }

    fn hwnd(&self) -> Option<HWND> {
        self.surface.hwnd()
    }

    fn arm_focus_grace(&mut self) {
        self.saw_focus = false;
        self.ignore_focus_loss_until = Instant::now() + FOCUS_GRACE;
    }
}

struct ShellApp {
    groups: Vec<StartGroup>,
    proxy: EventLoopProxy<UserEvent>,
    start: Option<PopoutWin>,
    wifi: Option<PopoutWin>,
    volume: Option<PopoutWin>,
    bluetooth: Option<PopoutWin>,
    overflow: Option<PopoutWin>,
    task_menu: Option<PopoutWin>,
    settings_win: Option<PopoutWin>,
    cpl_win: Option<PopoutWin>,
    winx: Option<PopoutWin>,
    calendar: Option<PopoutWin>,
    language: Option<PopoutWin>,
    battery: Option<PopoutWin>,
    files: Option<PopoutWin>,
    files_cwd: Option<std::path::PathBuf>,
    /// Files history: where Back goes (latest last; `None` = the roots), and Forward.
    files_back: Vec<Option<std::path::PathBuf>>,
    files_forward: Vec<Option<std::path::PathBuf>>,
    /// A Back / Forward step is navigating: it does not record itself.
    files_replay: bool,
    /// Ctrl+L / Alt+D / F4: the next paint focuses the address bar.
    files_focus_address: bool,
    /// Ctrl+F / F3: the next paint focuses the filter box.
    files_focus_filter: bool,
    /// The filter box's text and the folder's rows before it (`files_entries` = filtered).
    files_filter: String,
    files_unfiltered: Vec<crate::files::FileEntry>,
    /// What Ctrl+Z takes back, latest last.
    files_undo: Vec<crate::files::Undo>,
    /// Enter in the filter field: a search through the subfolders (`files::search`), its
    /// rows the list while it lasts.
    files_search: Option<crate::files::Search>,
    /// What Ctrl+Z took back, for Ctrl+Y (a new action clears it).
    files_redo: Vec<crate::files::Undo>,
    /// The Files process's other windows (`FilesSlot`).
    files_others: Vec<FilesSlot>,
    /// The active window's other tabs (in order, the active tab left out) and the active
    /// tab's place among them.
    files_tabs: Vec<FilesSlot>,
    files_tab_at: usize,
    /// Type-ahead: the letters typed in the list and when the last one came.
    files_typed: (String, Instant),
    /// `redraw_popout` nesting (a paint's command repainting at once).
    redraw_depth: u32,
    /// The Files process: the last window event, and whether the working set was trimmed
    /// since.
    files_last_event: Instant,
    files_trimmed: bool,
    files_entries: Vec<crate::files::FileEntry>,
    /// Row whose shell menu failed — next Files frame opens the egui verbs for it.
    files_menu_fallback: Option<std::path::PathBuf>,
    /// Selected rows of `files_entries` (Explorer: click selects, double-click opens).
    files_selected: Vec<usize>,
    /// Where a Shift+click / Shift+arrow range starts.
    files_anchor: Option<usize>,
    /// The row the arrows move from.
    files_focus: Option<usize>,
    /// Scroll this row into view on the next paint (keyboard moves).
    files_scroll_to: Option<usize>,
    /// Ctrl / Shift / Alt as the Files window last heard them (`ModifiersChanged`).
    files_mods: winit::keyboard::ModifiersState,
    /// This process is the Files host (`--files`): only the Files window, nothing of the shell.
    files_host: bool,
    /// Where the host opens (empty = the roots), taken at `resumed`.
    files_host_start: Option<PathBuf>,
    /// The column the Files list is sorted by, and descending.
    files_sort: (crate::files::SortKey, bool),
    personalize: Option<PopoutWin>,
    personalize_state: PersonalizeState,
    /// M3 — open wallpaper picker; taken out of `self` while the Personalize frame paints.
    wallpaper_picker: Option<WallpaperPicker>,
    /// M2 — sizes the user gave the resizable floating windows (`popouts.json`).
    popout_sizes: popout_geom::PopoutSizes,
    popout_sizes_dirty: bool,
    run_win: Option<PopoutWin>,
    open_with_win: Option<PopoutWin>,
    clip_win: Option<PopoutWin>,
    clip: ClipState,
    /// The file and handlers the «Відкрити за допомогою» window shows.
    open_with: Option<OpenWithState>,
    balloon_win: Option<PopoutWin>,
    /// The tray balloon on show and when it goes away by itself.
    balloon: Option<(tray::Balloon, Instant)>,
    /// The toast on show in the balloon window: its id and sender (a click starts it).
    toast_sender: Option<(u32, String)>,
    /// The screenshot banner showing: its uid and the PNG a click opens in the editor.
    shot_open: Option<(u32, std::path::PathBuf)>,
    /// Toasts that came while another was on show — each gets its turn.
    toast_queue: VecDeque<notifications::NewToast>,
    run_text: String,
    run_focus: bool,
    run_history: Vec<String>,
    switcher_win: Option<PopoutWin>,
    switcher_entries: Vec<switcher::SwitcherEntry>,
    switcher_index: usize,
    switcher_open: bool,
    desks_win: Option<PopoutWin>,
    desks_entries: Vec<Vec<switcher::SwitcherEntry>>,
    desks_overview_open: bool,
    display: Option<PopoutWin>,
    display_state: DisplayState,
    update_win: Option<PopoutWin>,
    /// LiteShell's Control Panel pages: the window, the page it shows, their state.
    sys_page_win: Option<PopoutWin>,
    sys_page: SysPage,
    power_state: PowerState,
    net_state: NetState,
    programs_state: ProgramsState,
    firewall_state: FirewallState,
    devices_state: DevicesState,
    fonts_state: FontsState,
    system_state: SystemState,
    builtin_state: BuiltinState,
    users_state: UsersState,
    clock_state: ClockState,
    defaults_state: DefaultsState,
    security_state: SecurityState,
    sound_state: SoundState,
    input_state: InputState,
    bin_state: BinState,
    services_state: ServicesState,
    update_state: UpdateState,
    bar: Option<GlowSurface>,
    /// Start's app icons (`icon_atlas.rs`: a few textures, not one per icon).
    textures: crate::icon_atlas::IconAtlas,
    query: String,
    selected: usize,
    focus_search: bool,
    /// Win / Start pressed before the bar existed — the only thing that may open Start in `resumed`.
    pending_toggle: bool,
    /// Win+E / Win+S pressed before the bar existed.
    pending_files: bool,
    pending_search: bool,
    /// Cold boot: `ToggleMenu` inside `BOOT_TOGGLE_GRACE` is ignored (no Start on logon).
    boot_at: Instant,
    /// Last Start toggle that took effect — debounces a double-fired Win / mark click.
    last_start_toggle: Option<Instant>,
    /// Start closed by focus loss; the click that caused it must not re-open it.
    start_focus_hidden_at: Option<Instant>,
    task_nav: Option<usize>,
    create_failed: bool,
    dismiss_retries: u8,
    /// The next timer tick (clock, layout, polls) — fixed once set: events in between do
    /// not push it back.
    tick_at: std::cell::Cell<Option<Instant>>,
    /// Tools launch pending its foreground re-check (`LAUNCH_DISMISS_MS`).
    launch_dismiss_at: Option<Instant>,
    /// Last run of `tick_foreground`.
    fg_poll_at: Instant,
    accent_sweep_at: Instant,
    /// Last `housekeeping` (`HOUSEKEEPING`): the slow checks and safety nets.
    housekeeping_at: Instant,
    /// (hour, minute, second) of the clock face last drawn: the bar repaints when it moves.
    clock_drawn: (u16, u16, u16),
    /// Bar HWNDs seen not visible at the last `housekeeping` (hide / show logging).
    bar_hidden_seen: Vec<isize>,
    /// Foreground window at the previous flyout poll; `None` = no flyout was open.
    flyout_poll_fg: Option<isize>,
    /// A mouse button was down at the previous flyout poll (a drag, not a new click).
    flyout_mouse_down: bool,
    bar_textures: HashMap<String, TextureHandle>,
    overflow_textures: HashMap<String, TextureHandle>,
    icon_failed: HashSet<String>,
    icon_preload_started: bool,
    user_pins: Vec<Pin>,
    status: StatusChips,
    volume_state: VolumeState,
    last_bar_geom: Option<(i32, i32, i32, i32)>,
    /// The dock length changed in the last paint: place the bar again.
    need_place_bar: bool,
    /// Slow reconcile of work area while geom is stable (avoid SPI every redraw).
    last_work_area_reconcile: Instant,
    wifi_networks: Vec<WifiNetwork>,
    wifi_error: Option<String>,
    wifi_radio_on: bool,
    wifi_hardware_on: bool,
    wifi_connected_ssid: Option<String>,
    last_wifi_refresh: Instant,
    wifi_opened_at: Option<Instant>,
    volume_osd_until: Option<Instant>,
    quick_settings: bool,
    brightness: Option<status::MonitorBrightness>,
    tray_icons: Vec<TrayIcon>,
    last_tray_refresh: Instant,
    hwnd_order: HashMap<isize, u64>,
    hwnd_order_seq: u64,
    task_menu_target: Option<TaskMenuTarget>,
    settings: Settings,
    bt_devices: Vec<BtDevice>,
    /// Unpaired devices the last inquiry found (the radio cache may not keep them).
    bt_found: Vec<BtDevice>,
    bt_scanning: bool,
    /// The device a connect / disconnect / pair is running for.
    bt_busy: Option<String>,
    launcher_folders: Vec<LauncherFolder>,
    open_launcher_folder: Option<String>,
    hidden_apps: Vec<String>,
    show_hidden_apps: bool,
    hidden_categories: Vec<String>,
    category_overrides: HashMap<String, String>,
    /// Last foreground HWND that was not LiteShell (for native minimize-toggle).
    last_app_hwnd: Option<isize>,
    bar_overflow: Vec<BarSlot>,
    bar_peers: Vec<(isize, String)>,
    overflow_panel: OverflowPanel,
    /// Screen px of the tray ▲ chip (left, top, right, bottom) for flyout anchoring.
    overflow_chip_screen: Option<(i32, i32, i32, i32)>,
    calendar_year: i32,
    calendar_month: u32,
    toast_entries: Vec<ToastEntry>,
    toast_access: AccessKind,
    /// Listener refused Remove/Clear this session — × / Clear shown disabled with a reason.
    toast_remove_denied: bool,
    /// When `settings.auto_hide`, true while the bar is slid onto the monitor.
    auto_hide_revealed: bool,
    /// Hide the bar after this instant if the cursor stays off the edge.
    auto_hide_hide_after: Option<Instant>,
    /// How many hotseat tiles fit on the last paint (for Combine WhenFull).
    seat_slot_capacity: usize,
    /// Extra bars on secondary monitors when `show_on_all_displays`.
    extra_bars: Vec<GlowSurface>,
    need_sync_extra_bars: bool,
    /// The bar's window list between window events (`tasks_on_current_desk`).
    tasks_cache: std::cell::RefCell<Option<Vec<taskbar::TaskEntry>>>,
    /// The Windows taskbar's pinned shortcuts, read once (`displayed_pins`).
    windows_pins: std::cell::RefCell<Option<Vec<Pin>>>,
    /// Bars stepped under a full-screen window on their monitor (`fullscreen`).
    bars_under_fullscreen: Vec<isize>,
    thumb_preview: Option<crate::thumb_preview::ThumbPreview>,
    /// Live previews inside the Alt+Tab tiles.
    switcher_thumbs: crate::thumb_preview::ThumbGrid,
    /// Hovered running task for delayed DWM thumbnail preview.
    thumb_hover: Option<(isize, Instant)>,
}

#[derive(Clone)]
struct ThumbHoverHit {
    hwnd: isize,
    group: Vec<isize>,
    rect: Rect,
}

impl Default for ThumbHoverHit {
    fn default() -> Self {
        Self {
            hwnd: 0,
            group: Vec::new(),
            rect: Rect::NOTHING,
        }
    }
}

impl ShellApp {
    fn new(groups: Vec<StartGroup>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let mut launcher_folders = launcher_folders::load();
        normalize_launcher_folder_paths(&mut launcher_folders, &groups);
        launcher_folders::save(&launcher_folders);
        let this = Self {
            groups,
            proxy,
            start: None,
            wifi: None,
            volume: None,
            bluetooth: None,
            overflow: None,
            task_menu: None,
            settings_win: None,
            cpl_win: None,
            winx: None,
            calendar: None,
            language: None,
            battery: None,
            files: None,
            files_cwd: None,
            files_back: Vec::new(),
            files_forward: Vec::new(),
            files_replay: false,
            files_focus_address: false,
            files_focus_filter: false,
            files_filter: String::new(),
            files_unfiltered: Vec::new(),
            files_undo: Vec::new(),
            files_search: None,
            files_redo: Vec::new(),
            files_others: Vec::new(),
            files_tabs: Vec::new(),
            files_tab_at: 0,
            files_typed: (String::new(), Instant::now()),
            redraw_depth: 0,
            files_last_event: Instant::now(),
            files_trimmed: false,
            files_entries: Vec::new(),
            files_menu_fallback: None,
            files_selected: Vec::new(),
            files_anchor: None,
            files_focus: None,
            files_scroll_to: None,
            files_mods: winit::keyboard::ModifiersState::empty(),
            files_host: false,
            files_host_start: None,
            files_sort: (crate::files::SortKey::Name, false),
            run_win: None,
            open_with_win: None,
            clip_win: None,
            clip: ClipState::default(),
            open_with: None,
            balloon_win: None,
            balloon: None,
            toast_sender: None,
            shot_open: None,
            toast_queue: VecDeque::new(),
            run_text: String::new(),
            run_focus: false,
            run_history: load_run_history(),
            switcher_win: None,
            switcher_entries: Vec::new(),
            switcher_index: 0,
            switcher_open: false,
            desks_win: None,
            desks_entries: Vec::new(),
            desks_overview_open: false,
            display: None,
            display_state: DisplayState::default(),
            update_win: None,
            update_state: UpdateState::default(),
            sys_page_win: None,
            sys_page: SysPage::default(),
            power_state: PowerState::default(),
            net_state: NetState::default(),
            programs_state: ProgramsState::default(),
            firewall_state: FirewallState::default(),
            devices_state: DevicesState::default(),
            fonts_state: FontsState::default(),
            system_state: SystemState::default(),
            builtin_state: BuiltinState::default(),
            users_state: UsersState::default(),
            clock_state: ClockState::default(),
            defaults_state: DefaultsState::default(),
            security_state: SecurityState::default(),
            sound_state: SoundState::default(),
            input_state: InputState::default(),
            bin_state: BinState::default(),
            services_state: ServicesState::default(),
            personalize: None,
            personalize_state: PersonalizeState {
                solid: false,
                picture: None,
                video: crate::video_wallpaper::Config::default(),
                last_video: None,
                fit: WallpaperFit::Fill,
                color: [0, 0, 0],
                status: String::new(),
                color_picker: None,
                tab: PersonalizeTab::Look,
            },
            wallpaper_picker: None,
            popout_sizes: popout_geom::load(),
            popout_sizes_dirty: false,
            bar: None,
            textures: crate::icon_atlas::IconAtlas::default(),
            query: String::new(),
            selected: 0,
            focus_search: true,
            pending_toggle: false,
            pending_files: false,
            pending_search: false,
            boot_at: Instant::now(),
            last_start_toggle: None,
            start_focus_hidden_at: None,
            task_nav: None,
            create_failed: false,
            dismiss_retries: 0,
            tick_at: std::cell::Cell::new(None),
            launch_dismiss_at: None,
            fg_poll_at: Instant::now(),
            accent_sweep_at: Instant::now(),
            housekeeping_at: Instant::now(),
            clock_drawn: (u16::MAX, 0, 0),
            bar_hidden_seen: Vec::new(),
            flyout_poll_fg: None,
            flyout_mouse_down: false,
            bar_textures: HashMap::new(),
            overflow_textures: HashMap::new(),
            icon_failed: HashSet::new(),
            icon_preload_started: false,
            user_pins: {
                crate::desks::load();
                let pins = crate::desks::pins_for_current();
                if pins.is_empty() {
                    pins::load()
                } else {
                    pins
                }
            },
            status: status::probe(),
            volume_state: audio::probe(),
            last_bar_geom: None,
            need_place_bar: false,
            last_work_area_reconcile: Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
            wifi_networks: Vec::new(),
            wifi_error: None,
            wifi_radio_on: false,
            wifi_hardware_on: true,
            wifi_connected_ssid: None,
            last_wifi_refresh: Instant::now(),
            wifi_opened_at: None,
            volume_osd_until: None,
            quick_settings: false,
            brightness: None,
            tray_icons: Vec::new(),
            last_tray_refresh: Instant::now()
                .checked_sub(Duration::from_secs(10))
                .unwrap_or_else(Instant::now),
            hwnd_order: HashMap::new(),
            hwnd_order_seq: 0,
            task_menu_target: None,
            settings: {
                let s = settings::load();
                crate::browser::set_redirect_enabled(s.redirect_edge_to_default_browser);
                // Stage 5: Files owns folder windows for good (the setting is kept for old files).
                crate::files::set_own_folder_windows(true);
                chrome::set_bar_scale(s.bar_scale);
                chrome::set_bar_island(s.bar_island || s.bar_dock);
                chrome::set_task_indicator(s.task_indicator);
                s
            },
            bt_devices: Vec::new(),
            bt_found: Vec::new(),
            bt_scanning: false,
            bt_busy: None,
            launcher_folders,
            open_launcher_folder: None,
            hidden_apps: hidden_apps::load(),
            show_hidden_apps: false,
            hidden_categories: hidden_apps::load_categories(),
            category_overrides: category_moves::load(),
            last_app_hwnd: None,
            bar_overflow: Vec::new(),
            bar_peers: Vec::new(),
            overflow_panel: OverflowPanel::Tray,
            overflow_chip_screen: None,
            calendar_year: 1,
            calendar_month: 1,
            toast_entries: Vec::new(),
            toast_access: AccessKind::Unknown,
            toast_remove_denied: false,
            auto_hide_revealed: false,
            auto_hide_hide_after: None,
            seat_slot_capacity: 64,
            extra_bars: Vec::new(),
            need_sync_extra_bars: false,
            tasks_cache: std::cell::RefCell::new(None),
            windows_pins: std::cell::RefCell::new(None),
            bars_under_fullscreen: Vec::new(),
            thumb_preview: crate::thumb_preview::ThumbPreview::new(),
            switcher_thumbs: crate::thumb_preview::ThumbGrid::default(),
            thumb_hover: None,
        };
        logutil::info(&format!(
            "pins on bar: {}",
            this.user_pins.len()
        ));
        this
    }

    fn attach_displays(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_some() || self.create_failed {
            return;
        }

        let bar_attrs = WindowAttributes::default()
            .with_title("LiteShellBar")
            .with_inner_size(LogicalSize::new(800.0, chrome::bar_height()))
            .with_resizable(false)
            .with_decorations(false)
            .with_visible(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true)
            .with_transparent(true)
            .with_corner_preference(CornerPreference::DoNotRound);

        match GlowSurface::new(event_loop, bar_attrs, self.proxy.clone()) {
            Ok(bar) => {
                match bar.hwnd() {
                    Some(hwnd) => {
                        suppress_window_flash(hwnd);
                        install_frameless_wnd_proc(hwnd);
                        crate::attention::register_shell_hook(hwnd);
                        let fullscreen_proxy = self.proxy.clone();
                        crate::fullscreen::install(move || {
                            let _ = fullscreen_proxy.send_event(UserEvent::FullscreenCheck);
                        });
                        crate::desktop::set_taskman_bar(hwnd);
                        logutil::info(&format!("ui bar hwnd={:?}", hwnd.0));
                    }
                    None => logutil::error("ui bar window has no Win32 HWND"),
                }
                self.bar = Some(bar);
            }
            Err(err) => {
                logutil::error(&format!("taskbar window create failed: {err}"));
                self.create_failed = true;
                return;
            }
        }

        self.start = self.make_popout(
            event_loop,
            "LiteShell",
            bar_logic::launcher_flyout_width(bar_logic::LAUNCHER_FOLDER_DIP)
                + f32::from(chrome::PAD_PANEL) * 2.0,
            MENU_HEIGHT_DIP,
            PopoutAnchor::StartLeft,
        );
        self.wifi = self.make_popout(
            event_loop,
            "LiteShellWifi",
            WIFI_WIDTH_DIP,
            WIFI_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.volume = self.make_popout(
            event_loop,
            "LiteShellVolume",
            VOLUME_WIDTH_DIP,
            VOLUME_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.bluetooth = self.make_popout(
            event_loop,
            "LiteShellBluetooth",
            BT_WIDTH_DIP,
            BT_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.overflow = self.make_popout(
            event_loop,
            "LiteShellOverflow",
            OVERFLOW_WIDTH_DIP,
            OVERFLOW_POPOUT_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.task_menu = self.make_popout(
            event_loop,
            "LiteShellTaskMenu",
            TASK_MENU_WIDTH_DIP,
            TASK_MENU_HEIGHT_DIP,
            PopoutAnchor::StartLeft,
        );
        self.settings_win = self.make_popout(
            event_loop,
            "LiteShellSettings",
            SETTINGS_WIDTH_DIP,
            SETTINGS_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        // The Control Panel hub, Personalize, Display and Windows Update are pages of the one
        // Control Panel window (`sys_page_win`, `SysPage`): no windows of their own.
        self.cpl_win = None;
        self.winx = self.make_popout(
            event_loop,
            "LiteShellWinX",
            WINX_WIDTH_DIP,
            WINX_HEIGHT_DIP,
            PopoutAnchor::StartLeft,
        );
        self.calendar = self.make_popout(
            event_loop,
            "LiteShellCalendar",
            CALENDAR_WIDTH_DIP,
            CALENDAR_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.language = self.make_popout(
            event_loop,
            "LiteShellLanguage",
            LANGUAGE_WIDTH_DIP,
            LANGUAGE_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.battery = self.make_popout(
            event_loop,
            "LiteShellBattery",
            BATTERY_WIDTH_DIP,
            BATTERY_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.files = self.make_resizable_popout(
            event_loop,
            "LiteShellFiles",
            PopoutId::Files,
            self.popout_sizes.files_size,
            (FILES_WIDTH_DIP, FILES_HEIGHT_DIP),
        );
        self.personalize = None;
        self.display = None;
        self.update_win = None;
        self.sys_page_win = self.make_resizable_popout(
            event_loop,
            "LiteShellSysPage",
            PopoutId::SysPage,
            self.popout_sizes.sys_page_size,
            (SYS_PAGE_WIDTH_DIP, SYS_PAGE_HEIGHT_DIP),
        );
        self.balloon_win = self.make_popout(
            event_loop,
            "LiteShellBalloon",
            BALLOON_WIDTH_DIP,
            BALLOON_HEIGHT_DIP,
            PopoutAnchor::StatusRight,
        );
        self.open_with_win = self.make_popout(
            event_loop,
            "LiteShellOpenWith",
            OPEN_WITH_WIDTH_DIP,
            OPEN_WITH_HEIGHT_DIP,
            PopoutAnchor::Free,
        );
        self.clip_win = self.make_popout(
            event_loop,
            "LiteShellClipHistory",
            CLIP_WIDTH_DIP,
            CLIP_HEIGHT_DIP,
            PopoutAnchor::Free,
        );

        self.run_win = self.make_popout(
            event_loop,
            "LiteShellRun",
            RUN_WIDTH_DIP,
            RUN_HEIGHT_DIP,
            PopoutAnchor::StartLeft,
        );
        self.switcher_win = self.make_popout(
            event_loop,
            "LiteShellSwitcher",
            SWITCHER_WIDTH_DIP,
            SWITCHER_HEIGHT_DIP,
            PopoutAnchor::WorkArea,
        );
        self.desks_win = self.make_popout(
            event_loop,
            "LiteShellDesksOverview",
            DESKS_OVERVIEW_WIDTH_DIP,
            DESKS_OVERVIEW_HEIGHT_DIP,
            PopoutAnchor::Free,
        );

        self.apply_chrome_all();
        self.apply_opacity_all();
        self.preload_icons();
        crate::explorer_bar::sync_with_setting(self.settings.hide_native_taskbar);
        if self.settings.declutter_shell_hosts {
            crate::slim_hosts::apply_taskbar_declutter();
        }
        if self.settings.slim_search_indexer {
            crate::slim_hosts::apply_indexer_slim();
        }
        if self.settings.quiet_background_apps {
            crate::slim_hosts::apply_background_leftovers();
        }
        let wu_mode = self.settings.windows_update_mode;
        std::thread::spawn(move || windows_update::enforce_on_start(wu_mode));
        crate::desktop::sync();
        self.place_bar();
        self.need_sync_extra_bars = true;
        self.lock_popout_geom(PopoutId::Start);
        if let Some(bar) = self.bar.as_ref() {
            bar.window().request_redraw();
        }
    }

    fn make_popout(
        &self,
        event_loop: &ActiveEventLoop,
        title: &'static str,
        width_dip: f32,
        height_dip: f32,
        anchor: PopoutAnchor,
    ) -> Option<PopoutWin> {
        self.make_popout_sized(event_loop, title, width_dip, height_dip, anchor, None)
    }

    /// Floating window the user sizes (M2): opens with the saved size, else `default`.
    fn make_resizable_popout(
        &self,
        event_loop: &ActiveEventLoop,
        title: &'static str,
        id: PopoutId,
        saved: Option<[f32; 2]>,
        default: (f32, f32),
    ) -> Option<PopoutWin> {
        let limits = self.popout_fit_limits(id);
        let (width_dip, height_dip) = popout_geom::fitted(saved, default, limits);
        self.make_popout_sized(
            event_loop,
            title,
            width_dip,
            height_dip,
            PopoutAnchor::Free,
            Some(limits),
        )
    }

    /// `resize_limits` (`min_w, min_h, max_w, max_h` DIP): the user may size the window.
    fn make_popout_sized(
        &self,
        event_loop: &ActiveEventLoop,
        title: &'static str,
        width_dip: f32,
        height_dip: f32,
        anchor: PopoutAnchor,
        resize_limits: Option<(f32, f32, f32, f32)>,
    ) -> Option<PopoutWin> {
        let free = anchor == PopoutAnchor::Free;
        let app_window = self.files_host || resize_limits.is_some() || app_window_title(title).is_some();
        let mut attrs = WindowAttributes::default()
            .with_title(title)
            .with_inner_size(LogicalSize::new(width_dip, height_dip))
            .with_resizable(resize_limits.is_some())
            .with_decorations(false)
            .with_visible(false)
            // Windows the user sizes (Files, Personalize, Control Panel) are app windows:
            // in Alt+Tab, under the app brought to the front; the flyouts stay on top.
            .with_window_level(if app_window { WindowLevel::Normal } else { WindowLevel::AlwaysOnTop })
            .with_skip_taskbar(!app_window)
            .with_corner_preference(CornerPreference::Round)
            .with_undecorated_shadow(true)
            // Floating windows the user sizes (Files, Personalize…): «Видимість вікон» is the
            // alpha of their background only — the content stays opaque (needs the alpha GL
            // config of `GlutinWindowContext`).
            .with_transparent(resize_limits.is_some());
        if free && resize_limits.is_none() {
            // Its title bar is a real one to the system (M1) — but never maximise / snap.
            attrs = attrs.with_enabled_buttons(WindowButtons::CLOSE);
        }
        if let Some((min_w, min_h, max_w, max_h)) = resize_limits {
            attrs = attrs
                .with_min_inner_size(LogicalSize::new(min_w, min_h))
                .with_max_inner_size(LogicalSize::new(max_w, max_h));
        }
        match GlowSurface::new(event_loop, attrs, self.proxy.clone()) {
            Ok(mut surface) => {
                surface.free_pos = free;
                // The taskbar button shows the window's title: the page's name, not the class —
                // and an icon of its own (the exe's would make them all alike).
                if let Some(name) = app_window_title(title) {
                    surface.window().set_title(name);
                }
                if let Some(icon) = app_window_icon(title) {
                    crate::page_icons::set_window_icon(surface.window(), icon);
                }
                surface.user_sized = resize_limits.is_some();
                surface.window().set_visible(false);
                match surface.hwnd() {
                    Some(hwnd) => {
                        if let Some(icon) = app_window_icon(title) {
                            crate::page_icons::remember_window(hwnd.0 as isize, icon);
                        }
                        suppress_window_flash(hwnd);
                        install_frameless_wnd_proc(hwnd);
                        if free {
                            register_free_popout(hwnd, resize_limits.is_some());
                        }
                        if resize_limits.is_some() {
                            // `floating_header` draws minimise / maximise for this window.
                            surface
                                .egui_glow
                                .egui_ctx
                                .data_mut(|d| d.insert_temp(Id::new(APP_HWND_KEY), hwnd.0 as isize));
                        }
                        logutil::info(&format!("ui {title} hwnd={:?}", hwnd.0));
                    }
                    None => logutil::error(&format!("ui {title} has no Win32 HWND")),
                }
                Some(PopoutWin {
                    surface,
                    app_window,
                    visible: false,
                    saw_focus: false,
                    ignore_focus_loss_until: Instant::now(),
                    width_dip,
                    height_dip,
                    anchor,
                    placed: false,
                })
            }
            Err(err) => {
                logutil::error(&format!("{title} window create failed: {err}"));
                None
            }
        }
    }

    fn preload_icons(&mut self) {
        if self.icon_preload_started {
            return;
        }
        self.icon_preload_started = true;
        let Some(start) = self.start.as_ref() else {
            self.icon_preload_started = false;
            return;
        };
        let ctx = start.surface.egui_glow.egui_ctx.clone();
        let px = bar_logic::LAUNCHER_ICON_DIP as i32;
        let mut pending = Vec::new();
        for group in &self.groups {
            for item in &group.items {
                let key = item.lnk_path.to_string_lossy().into_owned();
                if self.textures.contains_key(&key) {
                    continue;
                }
                if !load_icon_into(&ctx, &mut self.textures, key, item) {
                    pending.push(item.clone());
                }
            }
        }
        if pending.is_empty() {
            logutil::info("launcher icons: all from cache");
            return;
        }
        let proxy = self.proxy.clone();
        let missing = pending.len();
        std::thread::spawn(move || {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let mut ready = 0usize;
            for item in pending {
                let key = item.lnk_path.to_string_lossy().into_owned();
                let Some(path) = catalog::ensure_icon_cached(&item) else {
                    continue;
                };
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let Ok(image) = image::load_from_memory(&bytes) else {
                    continue;
                };
                let rgba = image.to_rgba8();
                if !icons::pixels_visible(rgba.as_raw()) {
                    continue;
                }
                if proxy
                    .send_event(UserEvent::StartIconReady {
                        key,
                        rgba: rgba.into_raw(),
                        px,
                    })
                    .is_err()
                {
                    break;
                }
                ready += 1;
            }
            logutil::info(&format!("launcher icons: cached {ready}/{missing} off UI thread"));
        });
    }

    fn apply_start_icon(&mut self, key: String, rgba: Vec<u8>, px: i32) {
        if self.textures.contains_key(&key) {
            return;
        }
        let Some(start) = self.start.as_ref() else {
            return;
        };
        let ctx = start.surface.egui_glow.egui_ctx.clone();
        let px = px.max(0) as usize;
        if self.textures.insert(&ctx, key, &rgba, px, px) {
            if self.popout_visible(PopoutId::Start) {
                if let Some(pop) = self.popout(PopoutId::Start) {
                    pop.surface.window().request_redraw();
                }
            }
        }
    }

    fn popout(&self, id: PopoutId) -> Option<&PopoutWin> {
        match id {
            PopoutId::Start => self.start.as_ref(),
            PopoutId::Wifi => self.wifi.as_ref(),
            PopoutId::Volume => self.volume.as_ref(),
            PopoutId::Bluetooth => self.bluetooth.as_ref(),
            PopoutId::Overflow => self.overflow.as_ref(),
            PopoutId::TaskMenu => self.task_menu.as_ref(),
            PopoutId::Settings => self.settings_win.as_ref(),
            PopoutId::ControlPanel => self.cpl_win.as_ref(),
            PopoutId::WinX => self.winx.as_ref(),
            PopoutId::Calendar => self.calendar.as_ref(),
            PopoutId::Language => self.language.as_ref(),
            PopoutId::Battery => self.battery.as_ref(),
            PopoutId::Files => self.files.as_ref(),
            PopoutId::Personalize => self.personalize.as_ref(),
            PopoutId::Display => self.display.as_ref(),
            PopoutId::Update => self.update_win.as_ref(),
            PopoutId::SysPage => self.sys_page_win.as_ref(),
            PopoutId::Run => self.run_win.as_ref(),
            PopoutId::OpenWith => self.open_with_win.as_ref(),
            PopoutId::ClipHistory => self.clip_win.as_ref(),
            PopoutId::Balloon => self.balloon_win.as_ref(),
            PopoutId::Switcher => self.switcher_win.as_ref(),
            PopoutId::DesksOverview => self.desks_win.as_ref(),
        }
    }

    fn popout_mut(&mut self, id: PopoutId) -> Option<&mut PopoutWin> {
        match id {
            PopoutId::Start => self.start.as_mut(),
            PopoutId::Wifi => self.wifi.as_mut(),
            PopoutId::Volume => self.volume.as_mut(),
            PopoutId::Bluetooth => self.bluetooth.as_mut(),
            PopoutId::Overflow => self.overflow.as_mut(),
            PopoutId::TaskMenu => self.task_menu.as_mut(),
            PopoutId::Settings => self.settings_win.as_mut(),
            PopoutId::ControlPanel => self.cpl_win.as_mut(),
            PopoutId::WinX => self.winx.as_mut(),
            PopoutId::Calendar => self.calendar.as_mut(),
            PopoutId::Language => self.language.as_mut(),
            PopoutId::Battery => self.battery.as_mut(),
            PopoutId::Files => self.files.as_mut(),
            PopoutId::Personalize => self.personalize.as_mut(),
            PopoutId::Display => self.display.as_mut(),
            PopoutId::Update => self.update_win.as_mut(),
            PopoutId::SysPage => self.sys_page_win.as_mut(),
            PopoutId::Run => self.run_win.as_mut(),
            PopoutId::OpenWith => self.open_with_win.as_mut(),
            PopoutId::ClipHistory => self.clip_win.as_mut(),
            PopoutId::Balloon => self.balloon_win.as_mut(),
            PopoutId::Switcher => self.switcher_win.as_mut(),
            PopoutId::DesksOverview => self.desks_win.as_mut(),
        }
    }

    fn popout_visible(&self, id: PopoutId) -> bool {
        self.popout(id).is_some_and(|pop| pop.visible)
    }

    fn our_hwnds(&self) -> Vec<isize> {
        let mut hwnds = Vec::new();
        if let Some(hwnd) = self.bar.as_ref().and_then(GlowSurface::hwnd) {
            hwnds.push(hwnd.0 as isize);
        }
        for bar in &self.extra_bars {
            if let Some(hwnd) = bar.hwnd() {
                hwnds.push(hwnd.0 as isize);
            }
        }
        if let Some(desk) = crate::desktop::hwnd() {
            hwnds.push(desk.0 as isize);
        }
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::ControlPanel,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::Run,
            PopoutId::OpenWith,
            PopoutId::ClipHistory,
            PopoutId::Balloon,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if let Some(hwnd) = self.popout(id).and_then(PopoutWin::hwnd) {
                hwnds.push(hwnd.0 as isize);
            }
        }
        hwnds
    }

    /// LiteShell windows the bar does not list: everything but its app windows (Control
    /// Panel, Personalize, Display, Update, the Control Panel pages) — those are windows the
    /// user works in and switches to like any program's (`app_window`).
    fn bar_skip_hwnds(&self) -> Vec<isize> {
        let own_apps: Vec<isize> = [
            PopoutId::ControlPanel,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
        ]
        .into_iter()
        .filter_map(|id| self.popout(id))
        .filter(|pop| pop.app_window)
        .filter_map(PopoutWin::hwnd)
        .map(|h| h.0 as isize)
        .collect();
        let mut skip = self.our_hwnds();
        skip.retain(|h| !own_apps.contains(h));
        skip
    }

    /// Remember the last foreground app that is not a LiteShell HWND.
    fn note_last_app_hwnd(&mut self) {
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        if fg != 0 && !self.our_hwnds().contains(&fg) {
            crate::desks::note_window(fg);
            self.last_app_hwnd = Some(fg);
        }
    }

    fn displayed_pins(&self) -> Vec<Pin> {
        if !self.user_pins.is_empty() {
            return self.user_pins.clone();
        }
        // Read once (two folders of shortcuts), then from the cache until housekeeping.
        self.windows_pins
            .borrow_mut()
            .get_or_insert_with(pins::load_windows_taskbar_pins)
            .clone()
    }

    /// The desk's pin list to change. A desk with no pins of its own shows the Windows
    /// taskbar's (`displayed_pins`) without holding them: they become its list first —
    /// otherwise «Unpin» on one of them pinned it alone and the rest vanished.
    fn pins_mut(&mut self) -> &mut Vec<Pin> {
        if self.user_pins.is_empty() {
            self.user_pins = self.displayed_pins();
        }
        &mut self.user_pins
    }

    fn sync_desk_pins(&mut self) {
        crate::desks::set_pins_for_current(self.user_pins.clone());
    }

    fn switch_desk(&mut self, desk: usize) {
        self.sync_desk_pins();
        crate::desks::switch_to(desk);
        crate::desktop::on_desk_switch(crate::desks::current());
        self.user_pins = crate::desks::pins_for_current();
        self.forget_tasks();
        self.request_bar_redraw();
    }

    /// The bar's windows: listed once and kept until a window event says they changed
    /// (`bar_events::TASKS`), a desk switch or housekeeping — not on every frame (the clock
    /// with seconds paints one a second).
    fn tasks_on_current_desk(&self) -> Vec<taskbar::TaskEntry> {
        if let Some(tasks) = self.tasks_cache.borrow().as_ref() {
            return tasks.clone();
        }
        let skip = self.bar_skip_hwnds();
        let tasks: Vec<taskbar::TaskEntry> = taskbar::list_tasks(&skip)
            .into_iter()
            .filter(|t| {
                crate::desks::note_window(t.hwnd);
                crate::desks::visible_on_current(t.hwnd)
            })
            .collect();
        *self.tasks_cache.borrow_mut() = Some(tasks.clone());
        tasks
    }

    /// A popout's window icon changed: the bar loads it again (its texture is per HWND).
    fn set_popout_icon(&mut self, id: PopoutId, icon: crate::page_icons::PageIcon) {
        let Some(pop) = self.popout(id) else { return };
        if !crate::page_icons::set_window_icon(pop.surface.window(), icon) {
            return;
        }
        if let Some(hwnd) = pop.hwnd() {
            crate::page_icons::remember_window(hwnd.0 as isize, icon);
            let key = icons::texture_key("", hwnd.0 as isize);
            self.bar_textures.remove(&key);
            self.icon_failed.remove(&key);
        }
        self.request_bar_redraw();
    }

    /// The window list is stale (an event, a desk switch, a window moved to another desk).
    fn forget_tasks(&self) {
        self.tasks_cache.borrow_mut().take();
    }

    fn persist_settings(&mut self) {
        crate::browser::set_redirect_enabled(self.settings.redirect_edge_to_default_browser);
        settings::save(&self.settings);
        self.apply_chrome_all();
        self.relayout_after_settings();
    }

    /// Bar rect + every visible popout re-anchored to it.
    fn relayout_after_settings(&mut self) {
        self.last_bar_geom = None;
        self.place_bar();
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::ControlPanel,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::Run,
            PopoutId::OpenWith,
            PopoutId::ClipHistory,
            PopoutId::Balloon,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if self.popout_visible(id) {
                self.lock_popout_geom(id);
            }
        }
    }

    fn relock_menus_to_bar(&mut self) {
        for id in [PopoutId::Settings, PopoutId::WinX, PopoutId::TaskMenu] {
            if self.popout_visible(id) {
                self.lock_popout_geom_follow(id, false);
            }
        }
    }

    fn apply_chrome_all(&mut self) {
        self.apply_chrome_style(true);
    }

    /// Palette onto every egui context (fonts stay — each surface installed them when
    /// it was created). `immersive`: also the DWM dark flag; only a dark / light flip
    /// needs it, and DWM repaints the frame of every window it touches.
    fn apply_chrome_style(&mut self, immersive: bool) {
        let selected = crate::wallpaper_accent::current()
            .filter(|_| self.settings.accent_from_wallpaper)
            .map_or(chrome::COLOR_SELECTED, chrome::color_from_rgb);
        chrome::set_appearance(self.settings.theme, self.settings.panel_rgb, selected);
        if let Some(bar) = self.bar.as_ref() {
            chrome::apply_style(&bar.egui_glow.egui_ctx);
            if let Some(hwnd) = bar.hwnd().filter(|_| immersive) {
                apply_immersive_dark(hwnd, chrome::is_dark());
            }
        }
        for bar in &self.extra_bars {
            chrome::apply_style(&bar.egui_glow.egui_ctx);
            if let Some(hwnd) = bar.hwnd().filter(|_| immersive) {
                apply_immersive_dark(hwnd, chrome::is_dark());
            }
        }
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::ControlPanel,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::Run,
            PopoutId::OpenWith,
            PopoutId::ClipHistory,
            PopoutId::Balloon,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if let Some(pop) = self.popout(id) {
                if pop.surface.transparent {
                    chrome::apply_style_alpha(&pop.surface.egui_glow.egui_ctx, self.settings.popout_opacity);
                } else {
                    chrome::apply_style(&pop.surface.egui_glow.egui_ctx);
                }
                if let Some(hwnd) = pop.surface.hwnd().filter(|_| immersive) {
                    apply_immersive_dark(hwnd, chrome::is_dark());
                }
            }
        }
    }

    /// N2 — layered alpha on Free floating windows. The bar is not layered: its body
    /// alpha is painted (`chrome::bar_body`) so icons stay opaque.
    /// The floating windows' opacity is their background fill now (`panel_fill`): repaint,
    /// and drop the old whole-window alpha a window may still carry.
    fn apply_opacity_all(&mut self) {
        let free_a = 1.0;
        for id in [
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::ControlPanel,
        ] {
            if let Some(pop) = self.popout(id) {
                if let Some(hwnd) = pop.surface.hwnd() {
                    apply_hwnd_opacity(hwnd, free_a);
                }
                if pop.surface.transparent {
                    chrome::apply_style_alpha(&pop.surface.egui_glow.egui_ctx, self.settings.popout_opacity);
                }
                pop.surface.window().request_redraw();
            }
        }
    }

    fn schedule_start_dismiss(&mut self) {
        let skip = self.our_hwnds();
        let outcome = start_dismiss::dismiss_native_start(&skip);
        // Hot path: no 10× EnumWindows poll. One retry only if Start reported up without HWND.
        self.dismiss_retries = if outcome.needs_retry {
            DISMISS_ASYNC_RETRIES
        } else {
            0
        };
        if outcome.dismissed > 0 {
            logutil::info(&format!(
                "native start dismissed count={} (no poll)",
                outcome.dismissed
            ));
        }
    }

    /// Bring a popout to the foreground so egui TextEdit gets a caret and keys.
    /// Closing SearchHost/Start via dismiss often steals FG — call again after dismiss.
    ///
    /// Important: winit `focus_window` is a no-op when the HWND is already the
    /// foreground window but does **not** have keyboard focus (`GetFocus`). egui
    /// only paints the TextEdit caret when `RawInput.focused` is true, which
    /// tracks winit `WindowEvent::Focused` / `has_focus` — so we must `SetFocus`.
    fn activate_popout_foreground(&mut self, id: PopoutId) {
        let Some(pop) = self.popout_mut(id) else {
            return;
        };
        if !pop.visible {
            return;
        }
        if let Some(hwnd) = pop.surface.hwnd() {
            // Minimised from its own header it is still "open": opening it again restores
            // it (focus alone left Personalize in the taskbar — "did not open twice").
            use windows::Win32::UI::WindowsAndMessaging::{IsIconic, ShowWindow, SW_RESTORE};
            if unsafe { IsIconic(hwnd) }.as_bool() {
                let _ = unsafe { ShowWindow(hwnd, SW_RESTORE) };
            }
            force_keyboard_focus(hwnd);
        } else {
            pop.surface.window().focus_window();
        }
        // Keep egui's focused flag in sync even if Focused(true) is delayed/lost.
        pop.surface
            .egui_glow
            .egui_winit
            .egui_input_mut()
            .focused = true;
        pop.surface.window().request_redraw();
    }

    fn should_hide_popout(&self, id: PopoutId) -> bool {
        // The floating windows (Files, Personalize, Display, Control Panel) stay until an
        // explicit close; bar context (Settings) and other flyouts dismiss.
        if matches!(
            id,
            PopoutId::ControlPanel
                | PopoutId::Files
                | PopoutId::Personalize
                | PopoutId::Display
                | PopoutId::Update
                | PopoutId::SysPage
        ) {
            return false;
        }
        if id == PopoutId::Switcher {
            // Alt is held; Alt-up / Esc arrive as hotkey commands.
            return false;
        }
        let Some(pop) = self.popout(id) else {
            return false;
        };
        if !pop.visible {
            return false;
        }
        if Instant::now() < pop.ignore_focus_loss_until {
            return false;
        }
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        // Focus moved to another LiteShell surface (bar or popout): do not hide on
        // focus alone — bar clicks dismiss via `dismiss_popouts_after_bar_click`.
        if fg != 0 && self.our_hwnds().contains(&fg) {
            return false;
        }
        true
    }

    /// Flyouts only — the floating windows (Files, Personalize, Display, Control Panel)
    /// close explicitly.
    fn hide_other_popouts(&mut self, keep: PopoutId, event_loop: &ActiveEventLoop) {
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Run,
            PopoutId::ClipHistory,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if id != keep && self.popout_visible(id) {
                self.hide_popout(id, event_loop);
            }
        }
    }

    /// Primary (ЛКМ) bar click that does not open/toggle a flyout closes context popouts.
    fn bar_cmd_manages_popout(cmd: &BarCmd) -> bool {
        matches!(
            cmd,
            BarCmd::ToggleMenu
                | BarCmd::ToggleWifi
                | BarCmd::ToggleVolume
                | BarCmd::ToggleBluetooth
                | BarCmd::ToggleOverflow
                | BarCmd::ToggleSeatOverflow
                | BarCmd::ToggleCalendar
                | BarCmd::ToggleLanguage
                | BarCmd::ToggleBattery
                | BarCmd::OpenTaskMenu { .. }
                | BarCmd::OpenSettings
                | BarCmd::OpenBarSettings
                | BarCmd::OpenWinX
                | BarCmd::OpenControlPanel
                | BarCmd::OpenSearch
                | BarCmd::ClickTray(..)
                | BarCmd::ContextTray(_)
                | BarCmd::ToggleCornerTray(_)
        )
    }

    fn clear_thumb_preview(&mut self) {
        self.thumb_hover = None;
        if let Some(preview) = self.thumb_preview.as_mut() {
            preview.hide();
        }
    }

    fn tick_thumb_preview(&mut self, hover: Option<ThumbHoverHit>) {
        const HOVER_DELAY: Duration = Duration::from_millis(420);
        let Some(hit) = hover.filter(|hit| hit.hwnd != 0) else {
            self.clear_thumb_preview();
            return;
        };
        let ready = match self.thumb_hover {
            Some((prev, since)) if prev == hit.hwnd => since.elapsed() >= HOVER_DELAY,
            _ => {
                // New tile (or first hover): hide any previous preview while the delay runs.
                if let Some(preview) = self.thumb_preview.as_mut() {
                    preview.hide();
                }
                self.thumb_hover = Some((hit.hwnd, Instant::now()));
                false
            }
        };
        if !ready {
            return;
        }
        let Some(bar) = self.bar.as_ref() else {
            return;
        };
        let Some(bar_hwnd) = bar.hwnd() else {
            return;
        };
        let ppp = bar.egui_glow.egui_ctx.pixels_per_point();
        let mut client = POINT { x: 0, y: 0 };
        unsafe {
            let _ = ClientToScreen(bar_hwnd, &mut client);
        }
        let screen = (
            client.x + (hit.rect.min.x * ppp).round() as i32,
            client.y + (hit.rect.min.y * ppp).round() as i32,
            client.x + (hit.rect.max.x * ppp).round() as i32,
            client.y + (hit.rect.max.y * ppp).round() as i32,
        );
        let sources = if hit.group.is_empty() {
            vec![hit.hwnd]
        } else {
            hit.group.clone()
        };
        if let Some(preview) = self.thumb_preview.as_mut() {
            preview.show_group(&sources, screen, self.settings.edge);
        }
    }

    /// The PrtSc region snip and the whole-screen / window chords. LiteShell flyouts close
    /// first (the bar stays, as the taskbar does — the snip overlay covers it);
    /// one the user is capturing with Alt+PrtSc stays. GDI + clipboard run on a worker.
    fn take_screenshot(&mut self, event_loop: &ActiveEventLoop, kind: ShotKind) {
        let foreground = unsafe { GetForegroundWindow() };
        let ours_in_front =
            kind == ShotKind::Window && self.our_hwnds().contains(&(foreground.0 as isize));
        let mut hid = false;
        if !ours_in_front {
            hid = self.thumb_hover.is_some()
                || DISMISSIBLE_POPOUTS
                    .into_iter()
                    .any(|id| self.popout_visible(id));
            self.clear_thumb_preview();
            self.hide_dismissible_popouts(event_loop);
        }
        crate::screenshot::spawn(kind, foreground.0 as isize, hid, self.settings.screenshot_save);
    }

    /// «Знімок екрана»: size, clipboard, where the PNG went; a click opens it in the editor.
    fn show_shot_banner(&mut self, done: crate::screenshot::ShotDone, event_loop: &ActiveEventLoop) {
        if !self.settings.screenshot_notify || self.settings.toasts_quiet {
            return;
        }
        // Not a tray balloon (`callback` 0) and an id no toast uses.
        const SHOT_BALLOON_UID: u32 = 0x5C5C_0001;
        let mut text = format!(
            "{} × {} · {}",
            done.width,
            done.height,
            loc::t("скопійовано в буфер", "copied to the clipboard")
        );
        if let Some(name) = done.path.as_ref().and_then(|p| p.file_name()) {
            text.push_str(&format!(
                "\n{} {}",
                loc::t("Збережено:", "Saved:"),
                name.to_string_lossy()
            ));
        }
        if done.edit.is_some() {
            text.push_str(&format!(
                "
{}",
                loc::t("Клацніть, щоб додати перо чи стрілки", "Click to add pen or arrows")
            ));
        }
        self.toast_sender = None;
        self.shot_open = done.edit.map(|path| (SHOT_BALLOON_UID, path));
        self.show_balloon(
            tray::Balloon {
                hwnd: 0,
                uid: SHOT_BALLOON_UID,
                callback: 0,
                version: 0,
                app: "LiteShell".into(),
                title: loc::t("Знімок екрана", "Screenshot").into(),
                text,
                kind: 0,
            },
            event_loop,
        );
    }

    fn hide_dismissible_popouts(&mut self, event_loop: &ActiveEventLoop) {
        for id in DISMISSIBLE_POPOUTS {
            if self.popout_visible(id) {
                self.hide_popout(id, event_loop);
            }
        }
    }

    /// A flyout the foreground poll watches. The volume OSD is not one: it shows over
    /// whatever the user is working in and times out by itself.
    fn flyout_poll_wanted(&self) -> bool {
        DISMISSIBLE_POPOUTS.into_iter().any(|id| {
            self.popout_visible(id)
                && !(id == PopoutId::Volume && self.volume_osd_until.is_some())
        })
    }

    /// Throttled (`FLYOUT_POLL_MS`) look at the foreground window and the mouse:
    /// - N7: the foreground window gets its accent border even when no hook reported it;
    /// - flyouts close when the user clicks another app or the foreground moves to one.
    ///   Focus loss and the shell hook miss the app that kept the foreground all along
    ///   (the flyout never got it), so a click there is read off the mouse itself.
    /// P1 diagnostics + safety net: the bar is never meant to be hidden (auto-hide slides
    /// it off-screen, still visible). Log any hide / show and bring a hidden bar back.
    fn watch_bar_visibility(&mut self) {
        let mut bars: Vec<HWND> = Vec::new();
        if let Some(hwnd) = self.bar.as_ref().and_then(GlowSurface::hwnd) {
            bars.push(hwnd);
        }
        bars.extend(self.extra_bars.iter().filter_map(|bar| bar.hwnd()));
        let mut hidden_now = Vec::new();
        for hwnd in bars {
            let raw = hwnd.0 as isize;
            let visible =
                unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool() };
            let was_hidden = self.bar_hidden_seen.contains(&raw);
            if !visible {
                hidden_now.push(raw);
                if !was_hidden {
                    logutil::info(&format!(
                        "ui bar: hwnd={raw} found hidden (desk={}) — re-showing",
                        crate::desks::current()
                    ));
                }
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                        hwnd,
                        windows::Win32::UI::WindowsAndMessaging::SW_SHOWNA,
                    );
                }
            } else if was_hidden {
                logutil::info(&format!("ui bar: hwnd={raw} visible again"));
            }
        }
        self.bar_hidden_seen = hidden_now;
    }

    /// A full-screen foreground window (game, Remote Desktop, video) gets the bar of its
    /// monitor under it; the bar is topmost again once it is gone. On `fullscreen` events
    /// (foreground, its location, the bar made topmost again by a display change).
    fn sync_bars_under_fullscreen(&mut self, fg: isize) {
        let fg = HWND(fg as *mut core::ffi::c_void);
        let covered = crate::fullscreen::covered_monitor(fg, &self.our_hwnds());
        let bars: Vec<HWND> = self.bar.iter().chain(&self.extra_bars).filter_map(GlowSurface::hwnd).collect();
        self.bars_under_fullscreen.retain(|raw| bars.iter().any(|b| b.0 as isize == *raw));
        for bar in bars {
            let raw = bar.0 as isize;
            let under = covered.is_some_and(|m| m == crate::fullscreen::monitor_of(bar));
            let was = self.bars_under_fullscreen.contains(&raw);
            let topmost = unsafe { GetWindowLongW(bar, windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE) } as u32
                & windows::Win32::UI::WindowsAndMessaging::WS_EX_TOPMOST.0
                != 0;
            if under && (!was || topmost) {
                crate::fullscreen::place_bar(bar, Some(fg));
                if !was {
                    self.bars_under_fullscreen.push(raw);
                    logutil::info(&format!("ui bar {raw:#x}: under full-screen hwnd={:#x}", fg.0 as isize));
                }
            } else if !under && was {
                crate::fullscreen::place_bar(bar, None);
                self.bars_under_fullscreen.retain(|b| *b != raw);
                logutil::info(&format!("ui bar {raw:#x}: on top again"));
            }
        }
    }

    /// Every `HOUSEKEEPING` (with the clock tick): what has no event, or whose event can be
    /// missed. Cheap at this rate; the bar repaints once with whatever it re-read.
    fn housekeeping(&mut self) {
        self.housekeeping_at = Instant::now();
        if let Some(stats) = crate::bar_events::report() {
            logutil::info(&format!("wake stats (1 min): {stats}"));
        }
        self.forget_tasks();
        self.windows_pins.borrow_mut().take();
        if self.accent_sweep_at.elapsed() >= ACCENT_SWEEP {
            self.accent_sweep_at = Instant::now();
            // Safety net for brand-new HWNDs that missed SHOW; skip-same exits immediately.
            crate::window_accent::refresh();
            crate::classic_chrome::refresh();
        }
        crate::desktop::tick();
        self.watch_bar_visibility();
        // The keyboard hook callback stuck: Windows drops the hook after a few timeouts
        // and every key goes past LiteShell (stock panels, «stuck» Win).
        if let Some((stage, ms)) = hotkey::hook_stuck(1000) {
            logutil::error(&format!("hotkey: hook callback stuck at stage {stage} for {ms} ms"));
        }
        if self.settings.idle_explorer_factory {
            crate::explorer_factory::tick();
        }
        self.wallpaper_accent_check();
        self.rehide_shell_hosts();
        // Status and tray have their notifications; this re-read catches a missed one and
        // runs the bar's geometry reconcile (`place_bar`).
        self.status = status::probe();
        self.volume_state = audio::probe();
        self.place_bar();
        self.tray_icons = tray::list_notify_icons();
        self.last_tray_refresh = Instant::now();
        self.request_bar_redraw();
    }

    /// A new wallpaper (any setter: LiteShell, Settings, a program): its accent, measured
    /// off-thread; the colour is applied once it is ready.
    fn wallpaper_accent_check(&mut self) {
        if self.settings.accent_from_wallpaper && crate::wallpaper_accent::poll() {
            self.apply_chrome_style(false);
            crate::window_accent::configure(&self.settings);
            self.request_bar_redraw();
            self.request_visible_popouts();
        }
    }

    /// B5.4: ShellHost / Copilot surfaces hidden again, a restarted ShellHost frozen; stage 5:
    /// a stray Search / Start / Widgets host frozen (whatever the declutter setting).
    fn rehide_shell_hosts(&mut self) {
        crate::slim_hosts::freeze_stray_hosts();
        if !self.settings.declutter_shell_hosts {
            return;
        }
        let n = crate::slim_hosts::rehide_shellhost_surfaces();
        let frozen = crate::slim_hosts::freeze_shellhost();
        if frozen > 0 {
            logutil::info(&format!("slim_hosts: froze {frozen} restarted ShellHost"));
        }
        if n > 0 {
            logutil::info(&format!("slim_hosts: re-hid {n} ShellHost window(s)"));
        }
    }

    /// What `bar_events` marked since the last frame: re-read just that, repaint once.
    fn on_bar_changed(&mut self) {
        use crate::bar_events::{AUDIO, HOSTS, PANIC, STATUS, TASKS, TRAY, WALLPAPER};
        let bits = crate::bar_events::take();
        if bits & TASKS != 0 {
            self.forget_tasks();
        }
        if bits & PANIC != 0 {
            crate::desktop::poll_panic_flag();
        }
        if bits & TRAY != 0 {
            self.tray_icons = tray::list_notify_icons();
            self.last_tray_refresh = Instant::now();
        }
        if bits & STATUS != 0 {
            self.status = status::probe();
            // The status icons' width may change.
            self.need_place_bar = true;
        }
        if bits & AUDIO != 0 {
            self.volume_state = audio::probe();
            if let Some(pop) = self.popout(PopoutId::Volume).filter(|pop| pop.visible) {
                pop.surface.window().request_redraw();
            }
        }
        if bits & WALLPAPER != 0 {
            self.wallpaper_accent_check();
        }
        if bits & HOSTS != 0 {
            self.rehide_shell_hosts();
        }
        if bits & (TASKS | TRAY) != 0 {
            if let Some(pop) = self.popout(PopoutId::Overflow).filter(|pop| pop.visible) {
                pop.surface.window().request_redraw();
            }
        }
        if bits & (TASKS | TRAY | STATUS | AUDIO) != 0 {
            self.request_bar_redraw();
        }
    }

    fn tick_foreground(&mut self, event_loop: &ActiveEventLoop) {
        if self.fg_poll_at.elapsed() < Duration::from_millis(FLYOUT_POLL_MS) {
            return;
        }
        self.fg_poll_at = Instant::now();
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        let fg_changed = self.flyout_poll_fg != Some(fg);
        // Tint only when foreground actually changes — not every 150 ms poll.
        if fg_changed {
            crate::window_accent::on_window(fg);
            crate::classic_chrome::on_window(fg);
        }
        if !self.flyout_poll_wanted() {
            self.flyout_poll_fg = Some(fg);
            self.flyout_mouse_down = false;
            return;
        }
        // Always read: it also drains the «pressed since the last call» bits.
        let (down, pressed) = mouse_buttons();
        let was_down = std::mem::replace(&mut self.flyout_mouse_down, down);
        let Some(last_fg) = self.flyout_poll_fg.replace(fg) else {
            // First poll of this flyout: `pressed` may be a click from long before it.
            return;
        };
        let ours = self.our_hwnds();
        let foreign =
            |hwnd: isize| hwnd != 0 && !ours.contains(&hwnd) && !hwnd_in_this_process(hwnd);
        // A new press only: a slider dragged out of its flyout (button held since an
        // earlier poll, or the mouse captured by a LiteShell window) is not a click away.
        // The click that picked an item of a text field's menu landed outside the flyout.
        let menu_click = TEXT_MENU_CLOSED.swap(false, std::sync::atomic::Ordering::Relaxed);
        let new_press = pressed && !was_down && !menu_click && unsafe { GetCapture() }.0.is_null();
        let clicked_away = new_press && foreign(window_under_cursor());
        // Opening a flyout shuffles the foreground (native Start dismiss, focus grab).
        let now = Instant::now();
        let settled = self.dismiss_retries == 0
            && !DISMISSIBLE_POPOUTS.into_iter().any(|id| {
                self.popout(id)
                    .is_some_and(|pop| pop.visible && now < pop.ignore_focus_loss_until)
            });
        let fg_moved = settled && fg != last_fg && foreign(fg);
        if clicked_away || fg_moved {
            logutil::info(&format!(
                "ui flyout dismiss (poll) click={clicked_away} fg_moved={fg_moved} fg={fg:#x}"
            ));
            self.clear_thumb_preview();
            self.hide_dismissible_popouts(event_loop);
        }
    }

    fn dismiss_popouts_after_bar_click(&mut self, event_loop: &ActiveEventLoop, cmd: &BarCmd) {
        if Self::bar_cmd_manages_popout(cmd) {
            return;
        }
        self.hide_dismissible_popouts(event_loop);
    }

    fn toggle(&mut self, event_loop: &ActiveEventLoop) {
        if self.boot_at.elapsed() < BOOT_TOGGLE_GRACE {
            logutil::info("Win toggle ignored (boot grace)");
            return;
        }
        if self.bar.is_none() {
            if self.create_failed {
                logutil::error("Win toggle ignored: windows were never created");
                return;
            }
            self.pending_toggle = !self.pending_toggle;
            logutil::info("Win toggle queued until winit resumed");
            return;
        }
        let now = Instant::now();
        let action = start_toggle_action(
            self.popout_visible(PopoutId::Start),
            self.last_start_toggle.map(|at| now.duration_since(at)),
            self.start_focus_hidden_at.map(|at| now.duration_since(at)),
        );
        match action {
            StartToggle::Ignore => {
                logutil::info("ui toggle ignored (debounce)");
                return;
            }
            StartToggle::Hide => {
                logutil::info("ui toggle take -> hide");
                self.hide_popout(PopoutId::Start, event_loop);
                // Close a native Start that slipped in, without the retry tick.
                self.schedule_start_dismiss();
                self.dismiss_retries = 0;
            }
            StartToggle::Show => {
                logutil::info("ui toggle take -> show");
                self.preload_icons();
                // `present_popout` dismisses native Start once, before the reveal.
                self.show_popout(PopoutId::Start, event_loop);
            }
        }
        self.last_start_toggle = Some(now);
        self.start_focus_hidden_at = None;
    }

    /// H4: show the Personalize popout with the background the system currently holds.
    fn open_personalize(&mut self, event_loop: &ActiveEventLoop, tab: PersonalizeTab) {
        if self.bar.is_none() {
            logutil::info("personalize ignored: windows not created yet");
            return;
        }
        self.close_wallpaper_picker();
        self.personalize_state.color_picker = None;
        let wallpaper = crate::desktop::wallpaper_path();
        let state = &mut self.personalize_state;
        state.solid = wallpaper.is_none();
        if wallpaper.is_some() {
            state.picture = wallpaper;
        }
        state.fit = personalization::current_fit();
        state.color = personalization::rgb_of(personalization::background_color());
        state.video = crate::video_wallpaper::config();
        if state.video.path.is_some() {
            state.last_video = state.video.path.clone();
        }
        state.status.clear();
        state.tab = tab;
        logutil::info(&format!("ui personalize page tab={tab:?}"));
        self.open_sys_page(SysPage::Personalize, event_loop);
        self.request_personalize_redraw();
    }

    fn request_personalize_redraw(&self) {
        self.request_page_redraw(SysPage::Personalize);
    }

    /// The Control Panel window shows `page` (and is on the screen).
    fn page_shown(&self, page: SysPage) -> bool {
        self.sys_page == page && self.popout_visible(PopoutId::SysPage)
    }

    fn request_page_redraw(&self, page: SysPage) {
        if self.page_shown(page) {
            self.request_popout_redraw(PopoutId::SysPage);
        }
    }

    /// The Control Panel window's HWND (owner of a page's dialogs).
    fn sys_page_owner(&self) -> Option<HWND> {
        self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd)
    }

    fn apply_personalize_cmd(&mut self, event_loop: &ActiveEventLoop, cmd: PersonalizeCmd) {
        match cmd {
            PersonalizeCmd::Close => {
                self.personalize_state.color_picker = None;
                self.hide_popout(PopoutId::SysPage, event_loop);
                return;
            }
            PersonalizeCmd::Drag => {
                self.start_popout_drag(PopoutId::SysPage);
                return;
            }
            PersonalizeCmd::Tab(tab) => self.personalize_state.tab = tab,
            PersonalizeCmd::Solid(solid) => {
                // «Зображення» / «Суцільний колір» also end the video.
                self.set_video_wallpaper(None);
                self.personalize_state.solid = solid;
                self.apply_personalize_background();
            }
            PersonalizeCmd::Video(true) => match self.personalize_state.last_video.clone() {
                Some(path) if path.is_file() => self.set_video_wallpaper(Some(path)),
                _ => self.open_wallpaper_picker(true),
            },
            PersonalizeCmd::Video(false) => self.set_video_wallpaper(None),
            PersonalizeCmd::BrowseVideo => self.open_wallpaper_picker(true),
            PersonalizeCmd::VideoPause { battery, remote } => {
                let mut next = self.personalize_state.video.clone();
                next.pause_on_battery = battery;
                next.pause_in_remote = remote;
                self.personalize_state.video = next.clone();
                crate::video_wallpaper::set_config(next);
            }
            PersonalizeCmd::Fit(fit) => {
                self.personalize_state.fit = fit;
                self.apply_personalize_background();
            }
            PersonalizeCmd::Color(color) => {
                self.personalize_state.color = color;
                self.apply_personalize_background();
            }
            PersonalizeCmd::Browse => self.open_wallpaper_picker(false),
            PersonalizeCmd::ChooseColor(target) => self.open_color_picker(target),
            PersonalizeCmd::ColorPicker(personalization::ColorPickerCmd::Edit(picker)) => {
                if let Some((_, open)) = self.personalize_state.color_picker.as_mut() {
                    *open = picker;
                }
            }
            PersonalizeCmd::ColorPicker(personalization::ColorPickerCmd::Accept(color)) => {
                if let Some((target, _)) = self.personalize_state.color_picker.take() {
                    self.apply_picked_color(event_loop, target, color);
                }
            }
            PersonalizeCmd::ColorPicker(personalization::ColorPickerCmd::Cancel) => {
                self.personalize_state.color_picker = None;
            }
            PersonalizeCmd::View(view) => crate::desktop::apply_view_settings(view),
            PersonalizeCmd::PickerGoto(dir) => self.wallpaper_picker_goto(dir),
            PersonalizeCmd::PickerSelect(path) => {
                if let Some(picker) = self.wallpaper_picker.as_mut() {
                    picker.selected = Some(path);
                }
            }
            PersonalizeCmd::PickerChoose(path) if crate::video_wallpaper::is_video_file(&path) => {
                self.close_wallpaper_picker();
                self.set_video_wallpaper(Some(path));
            }
            PersonalizeCmd::PickerChoose(path) => {
                self.close_wallpaper_picker();
                self.set_video_wallpaper(None);
                // Picking a file means «Зображення».
                self.personalize_state.picture = Some(path);
                self.personalize_state.solid = false;
                self.apply_personalize_background();
            }
            PersonalizeCmd::PickerCancel => self.close_wallpaper_picker(),
        }
        self.request_personalize_redraw();
    }

    /// Live apply of the background part. Off the UI thread: `SPI_SETDESKWALLPAPER` and
    /// `SetSysColors` broadcast to every top-level window.
    fn apply_personalize_background(&mut self) {
        let state = &mut self.personalize_state;
        let wallpaper = if state.solid {
            None
        } else {
            let Some(picture) = state.picture.clone() else {
                state.status = loc::t("Виберіть зображення.", "Choose a picture.").to_string();
                return;
            };
            if !personalization::readable_picture(&picture) {
                state.status = loc::t(
                    "Не вдалося прочитати зображення (підтримуються JPG, PNG, BMP).",
                    "Could not read the picture (JPG, PNG and BMP are supported).",
                )
                .to_string();
                return;
            }
            Some(picture)
        };
        state.status.clear();
        let (fit, color) = (state.fit, personalization::colorref_of(state.color));
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = personalization::apply_settings(wallpaper.as_deref(), fit, color);
            let _ = proxy.send_event(UserEvent::PersonalizeApplied(result));
        });
    }

    /// X1: play `path` as the desktop background (`None` = stop; the picture / colour shows).
    fn set_video_wallpaper(&mut self, path: Option<PathBuf>) {
        let state = &mut self.personalize_state;
        if state.video.path == path {
            return;
        }
        if path.is_some() {
            state.last_video = path.clone();
        }
        state.status.clear();
        let mut next = state.video.clone();
        next.path = path;
        state.video = next.clone();
        crate::video_wallpaper::set_config(next);
    }

    /// «Інший…» — the in-app colour picker takes over the Personalize window (no system
    /// colour dialog), starting at the colour the target has now.
    fn open_color_picker(&mut self, target: ColorTarget) {
        if self.personalize_state.color_picker.is_some() {
            return;
        }
        let current = match target {
            ColorTarget::Background => self.personalize_state.color,
            ColorTarget::Panel => self.settings.panel_rgb.unwrap_or_else(|| {
                let panel = chrome::panel();
                [panel.r(), panel.g(), panel.b()]
            }),
            ColorTarget::EdgeAccent => self.settings.edge_accent_rgb,
        };
        logutil::info(&format!("ui personalize: colour picker for {target:?}"));
        self.personalize_state.color_picker =
            Some((target, personalization::ColorPicker::new(current)));
    }

    /// «OK» of the colour picker.
    fn apply_picked_color(
        &mut self,
        event_loop: &ActiveEventLoop,
        target: ColorTarget,
        color: [u8; 3],
    ) {
        match target {
            ColorTarget::Background => {
                self.personalize_state.color = color;
                self.apply_personalize_background();
            }
            ColorTarget::Panel => {
                let mut next = self.settings.clone();
                next.panel_rgb = Some(color);
                self.apply_bar_cmd(event_loop, BarCmd::ReplaceSettings(next));
            }
            ColorTarget::EdgeAccent => {
                let mut next = self.settings.clone();
                next.edge_accent_rgb = color;
                next.edge_accent_enabled |= !next.window_accent_enabled;
                self.apply_bar_cmd(event_loop, BarCmd::ReplaceSettings(next));
            }
        }
    }

    /// M3: «Огляд…» — the in-app picker takes over the Personalize window (no system
    /// «Open» dialog), starting where the current picture lives.
    fn open_wallpaper_picker(&mut self, videos: bool) {
        self.close_wallpaper_picker();
        let places = personalization::wallpaper_places();
        let picture = if videos {
            self.personalize_state.last_video.clone()
        } else {
            self.personalize_state.picture.clone()
        };
        let start = personalization::wallpaper_start_dir(picture.as_deref(), &places);
        logutil::info(&format!(
            "ui personalize: wallpaper picker (videos={videos}) at {}",
            start.as_deref().map_or_else(|| "(nowhere)".into(), |dir| dir.display().to_string())
        ));
        self.wallpaper_picker = Some(WallpaperPicker {
            places,
            cwd: PathBuf::new(),
            crumbs: Vec::new(),
            dirs: Vec::new(),
            pictures: Vec::new(),
            selected: picture,
            error: None,
            thumbs: HashMap::new(),
            videos,
            generation: Arc::new(AtomicU64::new(0)),
        });
        if let Some(dir) = start {
            self.wallpaper_picker_goto(dir);
        }
    }

    /// List `dir` in the wallpaper picker and start decoding its thumbnails.
    fn wallpaper_picker_goto(&mut self, dir: PathBuf) {
        let Some(picker) = self.wallpaper_picker.as_mut() else {
            return;
        };
        match personalization::list_wallpaper_dir(&dir, picker.videos) {
            Ok((dirs, pictures)) => {
                let generation = picker.generation.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                picker.thumbs.clear();
                picker.error = None;
                // The mark stays only on a picture this folder shows.
                let listed = |path: &PathBuf| pictures.iter().any(|entry| &entry.path == path);
                if !picker.selected.as_ref().is_some_and(listed) {
                    picker.selected = None;
                }
                let wanted: Vec<PathBuf> = pictures
                    .iter()
                    .take(WALLPAPER_THUMB_LIMIT)
                    .map(|entry| entry.path.clone())
                    .collect();
                picker.crumbs = crate::files::breadcrumbs(&dir);
                picker.cwd = dir;
                picker.dirs = dirs;
                picker.pictures = pictures;
                spawn_wallpaper_thumbs(
                    self.proxy.clone(),
                    wanted,
                    generation,
                    Arc::clone(&picker.generation),
                );
            }
            Err(err) => {
                logutil::info(&format!("ui personalize: wallpaper picker: {err}"));
                picker.error = Some(
                    loc::t("Не вдалося відкрити теку.", "Could not open the folder.").to_string(),
                );
            }
        }
    }

    fn close_wallpaper_picker(&mut self) {
        if let Some(picker) = self.wallpaper_picker.take() {
            // Stops the thumbnail workers.
            picker.generation.fetch_add(1, AtomicOrdering::Relaxed);
        }
    }

    fn apply_wallpaper_thumb(
        &mut self,
        generation: u64,
        path: PathBuf,
        thumb: Option<(usize, usize, Vec<u8>)>,
    ) {
        let Some(picker) = self.wallpaper_picker.as_mut() else {
            return;
        };
        if picker.generation.load(AtomicOrdering::Relaxed) != generation {
            return;
        }
        // An unreadable picture keeps its plain card.
        let Some((width, height, rgba)) = thumb else {
            return;
        };
        // The page paints in the Control Panel window: its context holds the textures.
        let Some(pop) = self.sys_page_win.as_ref() else {
            return;
        };
        let texture = pop.surface.egui_glow.egui_ctx.load_texture(
            format!("wallpaper-thumb:{}", path.display()),
            ColorImage::from_rgba_unmultiplied([width, height], &rgba),
            TextureOptions::LINEAR,
        );
        picker.thumbs.insert(path, texture);
        self.request_personalize_redraw();
    }

    /// M2: the user dragged an edge of a resizable floating window — the new size is
    /// theirs, kept for relocks and for the next start.
    fn adopt_user_resize(&mut self, id: PopoutId, size: PhysicalSize<u32>) {
        // An app window takes any size it is given — a snap layout, Win+← / →, another
        // program's SetWindowPos — not only the user's own drag of its edge.
        let app_window = self.popout(id).is_some_and(|pop| pop.app_window);
        if !user_resizable(id) || (!FREE_SIZEMOVE.load(AtomicOrdering::Relaxed) && !app_window) {
            return;
        }
        let (min_w, min_h, max_w, max_h) = self.popout_fit_limits(id);
        let Some(pop) = self.popout_mut(id) else {
            return;
        };
        // Minimised, the window is the system's little placeholder (129 × 28) — taken as
        // the window's size it came back that small.
        if !pop.visible
            || size.width == 0
            || size.height == 0
            || pop.surface.locked_size == Some(size)
            || pop.surface.window().is_minimized() == Some(true)
        {
            return;
        }
        pop.surface.locked_size = Some(size);
        let scale = pop.surface.window().scale_factor() as f32;
        let width = (size.width as f32 / scale).clamp(min_w, max_w).round();
        let height = (size.height as f32 / scale).clamp(min_h, max_h).round();
        // Crossing to a monitor with another scale changes the pixels, not the size.
        if (pop.width_dip - width).abs() < 1.0 && (pop.height_dip - height).abs() < 1.0 {
            return;
        }
        pop.width_dip = width;
        pop.height_dip = height;
        // Maximised is not the window's own size — it restores to the one saved before.
        if pop.surface.window().is_maximized() {
            return;
        }
        let saved = Some([width, height]);
        match id {
            PopoutId::Files => self.popout_sizes.files_size = saved,
            PopoutId::Personalize => self.popout_sizes.personalize_size = saved,
            PopoutId::ControlPanel => self.popout_sizes.cpl_size = saved,
            PopoutId::SysPage => self.popout_sizes.sys_page_size = saved,
            _ => return,
        }
        self.popout_sizes_dirty = true;
    }

    /// Write `popouts.json` when a size changed — after the drag, not on every step of it.
    fn save_popout_sizes(&mut self) {
        if !self.popout_sizes_dirty {
            return;
        }
        self.popout_sizes_dirty = false;
        popout_geom::save(&self.popout_sizes);
        logutil::info(&format!("ui popout sizes saved: {:?}", self.popout_sizes));
    }

    /// Fallback of the title bar (the system moves a hit-tested window itself, M1): the egui
    /// grip was dragged — hand the move to the system.
    fn start_popout_drag(&mut self, id: PopoutId) {
        let Some(pop) = self.popout_mut(id) else {
            return;
        };
        if let Err(err) = pop.surface.window().drag_window() {
            logutil::error(&format!("{:?} drag_window: {err}", id));
            return;
        }
        // The system move loop swallows the button release — tell egui it happened.
        let ctx = &pop.surface.egui_glow.egui_ctx;
        let (pos, modifiers) = ctx.input(|i| (i.pointer.latest_pos(), i.modifiers));
        if let Some(pos) = pos {
            pop.surface
                .egui_glow
                .egui_winit
                .egui_input_mut()
                .events
                .push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                });
        }
    }

    /// A floating window moved (user drag): remember where, so relocks keep it there.
    fn note_popout_moved(&mut self, id: PopoutId) {
        let Some(pop) = self.popout_mut(id) else {
            return;
        };
        if pop.anchor != PopoutAnchor::Free || !pop.visible {
            return;
        }
        let Some(hwnd) = pop.surface.hwnd() else {
            return;
        };
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rc) }.is_err() {
            return;
        }
        // Parked off-screen while `present_popout` paints the first frame; minimised.
        if rc.left <= -30_000 || rc.top <= -30_000 || pop.surface.window().is_minimized() == Some(true) {
            return;
        }
        let pos = PhysicalPosition::new(rc.left, rc.top);
        if pop.surface.locked_pos == Some(pos) {
            return;
        }
        pop.surface.locked_pos = Some(pos);
        pop.placed = true;
        // A snap layout, Win+← / →, maximise move and size the window at once, and `Moved`
        // comes before `Resized`: the relock below must keep the size the system gave, not
        // put the old one back (it did — the window went to the corner at its old size).
        let given = pop.app_window.then(|| pop.surface.window().inner_size());
        if let Some(size) = given {
            self.adopt_user_resize(id, size);
        }
        // Another monitor may have another scale.
        let _ = self.lock_popout_geom(id);
    }

    /// Control Panel hub: a floating window like Personalize — show it, or raise it.
    fn open_control_panel(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            logutil::info("control panel ignored: windows not created yet");
            return;
        }
        logutil::info("ui control panel window");
        self.open_sys_page(SysPage::Hub, event_loop);
    }

    /// A hub row: classic applets start in `cpl::dispatch`, LiteShell pages open here.
    fn run_cpl_action(&mut self, event_loop: &ActiveEventLoop, action: cpl::CplAction) {
        let request = match cpl::dispatch(action) {
            cpl::CplDispatchResult::Launched => return,
            cpl::CplDispatchResult::NeedsUi(request) => request,
        };
        match request {
            cpl::CplUiRequest::OpenPersonalize => {
                self.open_personalize(event_loop, PersonalizeTab::Look);
            }
            cpl::CplUiRequest::OpenDisplay => self.open_display(event_loop),
            cpl::CplUiRequest::OpenWindowsUpdate => self.open_update(event_loop),
            cpl::CplUiRequest::OpenPower => self.open_sys_page(SysPage::Power, event_loop),
            cpl::CplUiRequest::OpenDevices => self.open_sys_page(SysPage::Devices, event_loop),
            cpl::CplUiRequest::OpenFonts => self.open_sys_page(SysPage::Fonts, event_loop),
            cpl::CplUiRequest::OpenSystem => self.open_sys_page(SysPage::System, event_loop),
            cpl::CplUiRequest::OpenUsers => self.open_sys_page(SysPage::Users, event_loop),
            cpl::CplUiRequest::OpenClock => self.open_sys_page(SysPage::Clock, event_loop),
            cpl::CplUiRequest::OpenDefaults => self.open_sys_page(SysPage::Defaults, event_loop),
            cpl::CplUiRequest::OpenSecurity => self.open_sys_page(SysPage::Security, event_loop),
            cpl::CplUiRequest::OpenTaskbarSettings => {
                self.open_personalize(event_loop, PersonalizeTab::Taskbar);
            }
            cpl::CplUiRequest::ShowUnavailable { title, body } => {
                logutil::info(&format!("ui control panel unavailable: {action:?}"));
                crate::shell_ops::info_owned(self.sys_page_owner(), body, title);
            }
        }
    }

    /// I2: show the Display window with what the displays run right now.
    fn open_display(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            logutil::info("display ignored: windows not created yet");
            return;
        }
        logutil::info("ui display page");
        if self.page_shown(SysPage::Display) {
            self.activate_popout_foreground(PopoutId::SysPage);
            return;
        }
        let state = &mut self.display_state;
        state.devices = display_settings::list_devices();
        state.device = state.devices.iter().position(|d| d.primary).unwrap_or(0);
        state.projection = display_settings::projection();
        state.status.clear();
        self.refresh_display_modes();
        self.open_sys_page(SysPage::Display, event_loop);
    }

    /// Reload the mode list of the selected display; the picks follow the current mode.
    fn refresh_display_modes(&mut self) {
        let state = &mut self.display_state;
        let Some(device) = state.devices.get(state.device) else {
            state.modes.clear();
            state.current = None;
            state.mode = None;
            return;
        };
        let snap = display_settings::snapshot(device);
        state.modes = snap.modes;
        state.current = snap.current;
        state.current_orientation = Some(snap.orientation);
        state.mode = snap.current;
        state.orientation = Some(snap.orientation);
        state.scale_note = snap.scale_note;
    }

    fn request_display_redraw(&self) {
        self.request_page_redraw(SysPage::Display);
    }

    fn apply_display_cmd(&mut self, event_loop: &ActiveEventLoop, cmd: DisplayCmd) {
        let locked = self.display_state.busy || self.display_state.pending.is_some();
        match cmd {
            DisplayCmd::Close => {
                self.hide_popout(PopoutId::SysPage, event_loop);
                return;
            }
            DisplayCmd::Drag => {
                self.start_popout_drag(PopoutId::SysPage);
                return;
            }
            DisplayCmd::Device(index) if !locked => {
                self.display_state.device = index;
                self.display_state.status.clear();
                self.refresh_display_modes();
            }
            DisplayCmd::Mode(mode) if !locked => self.display_state.mode = Some(mode),
            DisplayCmd::Orientation(orientation) if !locked => {
                self.display_state.orientation = Some(orientation);
            }
            DisplayCmd::Projection(projection) if !locked => {
                self.display_state.projection = Some(projection);
                self.display_state.status.clear();
                std::thread::spawn(move || {
                    if let Err(err) = display_settings::set_projection(projection) {
                        logutil::info(&format!("display projection: {err}"));
                    }
                });
            }
            DisplayCmd::Apply if !locked => self.display_apply(),
            DisplayCmd::Keep => self.display_keep(),
            DisplayCmd::Revert => self.display_revert(),
            _ => {}
        }
        self.request_display_redraw();
    }

    /// Mode changes broadcast `WM_DISPLAYCHANGE` to every top-level window — off the UI
    /// thread; the result comes back as `UserEvent::DisplayDone`.
    fn display_apply(&mut self) {
        let state = &mut self.display_state;
        let (Some(device), Some(mode), Some(orientation)) = (
            state.devices.get(state.device).cloned(),
            state.mode,
            state.orientation,
        ) else {
            return;
        };
        state.busy = true;
        state.status.clear();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = display_settings::apply(&device, mode, orientation);
            let _ = proxy.send_event(UserEvent::DisplayDone(DisplayOutcome::Applied(result)));
        });
    }

    fn display_keep(&mut self) {
        let state = &mut self.display_state;
        let Some(pending) = state.pending.take() else {
            return;
        };
        state.deadline = None;
        state.busy = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = display_settings::keep(pending);
            let _ = proxy.send_event(UserEvent::DisplayDone(DisplayOutcome::Kept(result)));
        });
    }

    /// Declined, timed out or the window closed: back to the previous mode.
    fn display_revert(&mut self) {
        let state = &mut self.display_state;
        let Some(pending) = state.pending.take() else {
            return;
        };
        state.deadline = None;
        state.busy = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            display_settings::revert(pending);
            let _ = proxy.send_event(UserEvent::DisplayDone(DisplayOutcome::Reverted));
        });
    }

    fn on_display_done(&mut self, outcome: DisplayOutcome) {
        let state = &mut self.display_state;
        state.busy = false;
        match outcome {
            DisplayOutcome::Applied(Ok(Some(pending))) => {
                state.pending = Some(pending);
                state.deadline =
                    Some(Instant::now() + Duration::from_secs(display_settings::CONFIRM_SECS));
                state.status.clear();
            }
            DisplayOutcome::Applied(Ok(None)) => {
                state.status =
                    loc::t("Цей режим уже активний.", "This mode is already active.").to_string();
            }
            DisplayOutcome::Applied(Err(err)) | DisplayOutcome::Kept(Err(err)) => {
                state.status = err;
            }
            DisplayOutcome::Kept(Ok(())) => {
                state.status = loc::t("Параметри збережено.", "Settings saved.").to_string();
            }
            DisplayOutcome::Reverted => {
                state.status =
                    loc::t("Повернуто попередні параметри.", "Previous settings restored.")
                        .to_string();
            }
        }
        if !self.page_shown(SysPage::Display) {
            // Closed while the change ran — a mode nobody can confirm must not stay.
            self.display_revert();
            return;
        }
        // Keep the picks while the confirm countdown runs; otherwise show what is active.
        if self.display_state.pending.is_none() {
            self.refresh_display_modes();
        }
        // The window may have ended up outside the new desktop bounds.
        if let Some(pop) = self.popout_mut(PopoutId::SysPage) {
            pop.placed = false;
        }
        let _ = self.lock_popout_geom(PopoutId::SysPage);
        self.sync_popout_surface(PopoutId::SysPage);
        self.activate_popout_foreground(PopoutId::SysPage);
    }

    /// Thin Windows Update window: the wuapi dates are read off the UI thread each open.
    fn open_update(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            logutil::info("update ignored: windows not created yet");
            return;
        }
        logutil::info("ui windows update page");
        if self.page_shown(SysPage::Update) {
            self.activate_popout_foreground(PopoutId::SysPage);
            return;
        }
        if !self.update_state.scanning && !self.update_state.opening_system {
            self.update_state.message.clear();
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let status = windows_update::read_status();
            let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::Status(status)));
            let posture = windows_update::read_posture();
            let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::Posture(posture)));
        });
        self.open_sys_page(SysPage::Update, event_loop);
    }

    /// A tray balloon arrived (`NIF_INFO`): show it by the status area without taking the
    /// focus; an empty one takes the program's current balloon back.
    fn show_balloon(&mut self, balloon: tray::Balloon, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            return;
        }
        if balloon.text.trim().is_empty() {
            let same = self
                .balloon
                .as_ref()
                .is_some_and(|(b, _)| b.hwnd == balloon.hwnd && b.uid == balloon.uid);
            if same {
                self.end_balloon(tray::NIN_BALLOONHIDE, event_loop);
            }
            return;
        }
        // A newer balloon replaces the one on show — that one timed out for its program.
        if let Some((old, _)) = self.balloon.take() {
            tray::balloon_event(&old, tray::NIN_BALLOONTIMEOUT);
        }
        tray::balloon_event(&balloon, tray::NIN_BALLOONSHOW);
        self.balloon = Some((balloon, Instant::now() + BALLOON_HOLD));
        if self.popout_visible(PopoutId::Balloon) {
            self.request_popout_redraw(PopoutId::Balloon);
        } else {
            self.present_popout(PopoutId::Balloon, false, event_loop);
        }
    }

    /// The balloon goes: clicked (`NIN_BALLOONUSERCLICK`), closed / timed out, or taken back.
    /// A toast waiting in the queue comes next.
    fn end_balloon(&mut self, message: u32, event_loop: &ActiveEventLoop) {
        if let Some((balloon, _)) = self.balloon.take() {
            tray::balloon_event(&balloon, message);
        }
        if self.popout_visible(PopoutId::Balloon) {
            self.hide_popout(PopoutId::Balloon, event_loop);
        }
        if !self.settings.toasts_quiet {
            if let Some(next) = self.toast_queue.pop_front() {
                self.show_toast(next, event_loop);
            }
        }
    }

    /// A toast in the balloon window. No tray program behind it (`callback` 0): the
    /// balloon's notifications to a program are skipped.
    fn show_toast(&mut self, toast: notifications::NewToast, event_loop: &ActiveEventLoop) {
        let (title, text) = if toast.text.is_empty() {
            (String::new(), toast.title)
        } else {
            (toast.title, toast.text)
        };
        self.toast_sender = Some((toast.id, toast.aumid));
        self.show_balloon(
            tray::Balloon {
                hwnd: 0,
                uid: toast.id,
                callback: 0,
                version: 0,
                app: toast.app,
                title,
                text,
                kind: 0,
            },
            event_loop,
        );
    }

    fn tick_balloon(&mut self, event_loop: &ActiveEventLoop) {
        let expired = self
            .balloon
            .as_ref()
            .is_some_and(|(_, until)| Instant::now() >= *until);
        if !expired {
            return;
        }
        // Under the cursor it stays, as Explorer's balloon does.
        if self
            .popout(PopoutId::Balloon)
            .is_some_and(|pop| pop.surface.egui_glow.egui_ctx.is_pointer_over_area())
        {
            if let Some((_, until)) = self.balloon.as_mut() {
                *until = Instant::now() + Duration::from_secs(2);
            }
            return;
        }
        self.end_balloon(tray::NIN_BALLOONTIMEOUT, event_loop);
    }

    /// LiteShell's «Відкрити за допомогою» for `path` (`open_with.rs`).
    fn open_open_with(&mut self, path: PathBuf, assign: bool, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() && !self.files_host {
            logutil::info("open_with ignored: windows not created yet");
            return;
        }
        let handlers = open_with::handlers(&path);
        logutil::info(&format!(
            "ui open with {} — {} handler(s)",
            path.display(),
            handlers.len()
        ));
        self.open_with = Some(OpenWithState {
            path,
            handlers,
            always: false,
            assign,
            failed: false,
        });
        if self.popout_visible(PopoutId::OpenWith) {
            self.request_popout_redraw(PopoutId::OpenWith);
            self.activate_popout_foreground(PopoutId::OpenWith);
            return;
        }
        self.show_popout(PopoutId::OpenWith, event_loop);
    }

    /// Win+V: the clipboard history, over the window it pastes into.
    fn open_clip_history(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            return;
        }
        if self.popout_visible(PopoutId::ClipHistory) {
            self.hide_popout(PopoutId::ClipHistory, event_loop);
            return;
        }
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        let target = if self.our_hwnds().contains(&fg) || hwnd_in_this_process(fg) {
            0
        } else {
            fg
        };
        self.clip = ClipState {
            items: clip_history::items(),
            selected: 0,
            target,
        };
        logutil::info(&format!(
            "ui Win+V -> clipboard history ({} item(s), target {target:#x})",
            self.clip.items.len()
        ));
        self.show_popout(PopoutId::ClipHistory, event_loop);
    }

    /// A pick: back on the clipboard, the window goes, Ctrl+V into the window it opened over.
    fn clip_paste(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        let Some(item) = self.clip.items.get(index).cloned() else {
            return;
        };
        let ok = clip_history::put(&item);
        self.hide_popout(PopoutId::ClipHistory, event_loop);
        if ok && self.clip.target != 0 {
            clip_history::paste_into(self.clip.target);
        }
        logutil::info(&format!("ui clipboard history: put #{index} ok={ok}"));
    }

    /// A row of the window (`Some(index)`) or «Інша програма…» (`None`).
    fn open_with_launch(&mut self, index: Option<usize>, event_loop: &ActiveEventLoop) {
        let Some(state) = self.open_with.clone() else {
            return;
        };
        let owner = self.popout(PopoutId::OpenWith).and_then(PopoutWin::hwnd);
        let ok = match (index, state.assign) {
            (Some(index), true) => open_with::assign(index, &state.path),
            (Some(index), false) => open_with::launch(index, &state.path, state.always),
            (None, true) => open_with::browse_assign(owner, &state.path),
            (None, false) => open_with::browse(owner, &state.path, state.always),
        };
        if ok {
            self.hide_popout(PopoutId::OpenWith, event_loop);
            // «Програми за замовчуванням» shows the new choice.
            if state.assign && self.sys_page == SysPage::Defaults {
                self.defaults_reload();
            }
        } else if index.is_some() {
            if let Some(state) = self.open_with.as_mut() {
                state.failed = true;
            }
            self.request_popout_redraw(PopoutId::OpenWith);
        }
    }

    fn request_popout_redraw(&self, id: PopoutId) {
        if let Some(pop) = self.popout(id) {
            if pop.visible {
                pop.surface.window().request_redraw();
            }
        }
    }

    fn request_update_redraw(&self) {
        self.request_page_redraw(SysPage::Update);
    }

    fn apply_update_cmd(&mut self, event_loop: &ActiveEventLoop, cmd: UpdateCmd) {
        if let UpdateCmd::SetMode(mode) = cmd {
            if self.settings.windows_update_mode != mode {
                self.settings.windows_update_mode = mode;
                settings::save(&self.settings);
            }
        }
        let mode = self.settings.windows_update_mode;
        let state = &mut self.update_state;
        match cmd {
            UpdateCmd::Close => {
                self.hide_popout(PopoutId::SysPage, event_loop);
                return;
            }
            UpdateCmd::Drag => {
                self.start_popout_drag(PopoutId::SysPage);
                return;
            }
            UpdateCmd::Check if !state.scanning && !state.installing => {
                state.scanning = true;
                state.message = loc::t(
                    "Пошук оновлень… До півтори хвилини.",
                    "Checking for updates… Up to a minute and a half.",
                )
                .to_string();
                let before = state.status.as_ref().and_then(|s| s.last_search.clone());
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let result = windows_update::start_scan(before);
                    let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::Scanned(result)));
                });
            }
            UpdateCmd::ToggleUpdate { id } => {
                if state.selected.contains(&id) {
                    state.selected.remove(&id);
                } else {
                    state.selected.insert(id);
                }
            }
            UpdateCmd::SelectAll(on) => {
                if on {
                    state.selected = state.updates.iter().map(|u| u.id.clone()).collect();
                } else {
                    state.selected.clear();
                }
            }
            UpdateCmd::InstallSelected if !state.installing && !state.scanning => {
                let ids: Vec<String> = state
                    .updates
                    .iter()
                    .filter(|u| state.selected.contains(&u.id))
                    .map(|u| u.id.clone())
                    .collect();
                if ids.is_empty() {
                    state.message = loc::t(
                        "Нічого не вибрано.",
                        "Nothing selected.",
                    )
                    .to_string();
                } else {
                    state.installing = true;
                    state.message = loc::owned(
                        format!("Завантаження й встановлення {}…", ids.len()),
                        format!("Downloading and installing {}…", ids.len()),
                    );
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let mut outcome = windows_update::install_by_ids(&ids);
                        // Some updates (drivers, cumulative ones) install only elevated: the
                        // same ones again through a UAC helper, not a dead end.
                        if outcome == windows_update::InstallOutcome::NeedsAdmin {
                            outcome = windows_update::install_elevated(&ids);
                        }
                        let _ = proxy
                            .send_event(UserEvent::UpdateDone(UpdateOutcome::Installed(outcome)));
                    });
                }
            }
            UpdateCmd::OpenSystem if !state.opening_system => {
                state.opening_system = true;
                state.message.clear();
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let opened = crate::shell_ops::try_open_system_windows_update();
                    let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::System(opened)));
                });
            }
            UpdateCmd::SetMode(_) | UpdateCmd::ApplyElevated if !state.applying => {
                let elevated = matches!(cmd, UpdateCmd::ApplyElevated);
                state.applying = true;
                state.policy_message = if elevated {
                    loc::t(
                        "Підтвердіть запит адміністратора (UAC)…",
                        "Confirm the administrator prompt (UAC)…",
                    )
                } else {
                    loc::t("Застосування…", "Applying…")
                }
                .to_string();
                logutil::info(&format!(
                    "ui windows update mode={} elevated={elevated}",
                    mode.token()
                ));
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let outcome = if elevated {
                        windows_update::apply_policy_elevated(mode)
                    } else {
                        windows_update::apply_policy(mode)
                    };
                    let posture = windows_update::read_posture();
                    let _ = proxy
                        .send_event(UserEvent::UpdateDone(UpdateOutcome::Applied(outcome, posture)));
                });
            }
            _ => {}
        }
        self.request_update_redraw();
    }

    fn on_update_done(&mut self, outcome: UpdateOutcome) {
        let state = &mut self.update_state;
        match outcome {
            UpdateOutcome::Status(status) => state.status = Some(status),
            UpdateOutcome::Posture(posture) => state.posture = Some(posture),
            UpdateOutcome::Applied(outcome, posture) => {
                use windows_update::ApplyOutcome;
                state.applying = false;
                state.posture = Some(posture);
                state.policy_message = match outcome {
                    ApplyOutcome::AlreadySet | ApplyOutcome::Applied => {
                        loc::t("Застосовано.", "Applied.").to_string()
                    }
                    ApplyOutcome::NeedsAdmin => loc::t(
                        "Збережено в LiteShell, але політика Windows потребує прав адміністратора.",
                        "Saved in LiteShell, but the Windows policy needs administrator rights.",
                    )
                    .to_string(),
                    ApplyOutcome::Cancelled => loc::t(
                        "Запит адміністратора скасовано — політику не змінено.",
                        "Administrator prompt cancelled — the policy is unchanged.",
                    )
                    .to_string(),
                    ApplyOutcome::Failed(err) => loc::owned(
                        format!("Не вдалося застосувати: {err}"),
                        format!("Could not apply: {err}"),
                    ),
                };
            }
            UpdateOutcome::Scanned(Ok(scan)) => {
                use windows_update::{AutoMode, Pending};
                let manual = state.posture.is_some_and(|posture| {
                    matches!(
                        posture.policy.mode(),
                        Some(AutoMode::NotifyDownload | AutoMode::Disabled)
                    )
                });
                let background = loc::t(
                    "Перевірку запущено; Windows Update завершить її у фоні.",
                    "Check started; Windows Update finishes it in the background.",
                );
                state.message = if scan.status.unavailable {
                    loc::t(
                        "Служба Windows Update недоступна.",
                        "The Windows Update service is unavailable.",
                    )
                    .to_string()
                } else {
                    match &scan.pending {
                        Pending::List(list) if list.is_empty() => {
                            loc::t("Оновлень немає.", "No updates available.").to_string()
                        }
                        Pending::List(list) => format!(
                            "{} {}",
                            windows_update::found_text(list.len() as u32),
                            if manual {
                                loc::t(
                                    "Виберіть потрібні й натисніть «Встановити вибрані».",
                                    "Select what you need and press “Install selected”.",
                                )
                            } else {
                                loc::t(
                                    "Можна встановити вибрані зараз, або Windows зробить це за розкладом.",
                                    "Install a selection now, or let Windows follow its schedule.",
                                )
                            }
                        ),
                        Pending::TimedOut if scan.landed => loc::t(
                            "Перевірку завершено; кількість оновлень не надійшла вчасно.",
                            "Check finished; the update count did not arrive in time.",
                        )
                        .to_string(),
                        Pending::Failed(_) if scan.landed => {
                            loc::t("Перевірку завершено.", "Check finished.").to_string()
                        }
                        Pending::TimedOut | Pending::Failed(_) => background.to_string(),
                    }
                };
                if let Pending::List(list) = scan.pending {
                    state.pending = Some(list.len() as u32);
                    state.selected = list.iter().map(|u| u.id.clone()).collect();
                    state.updates = list;
                }
                state.status = Some(scan.status);
                state.scanning = false;
            }
            UpdateOutcome::Scanned(Err(err)) => {
                state.message = err;
                state.scanning = false;
            }
            UpdateOutcome::Installed(outcome) => {
                use windows_update::InstallOutcome;
                state.installing = false;
                let refresh_list = matches!(outcome, InstallOutcome::Done { .. });
                state.message = match outcome {
                    InstallOutcome::Done { installed, reboot } => {
                        let base = loc::owned(
                            format!("Встановлено: {installed}."),
                            format!("Installed: {installed}."),
                        );
                        if reboot {
                            format!(
                                "{} {}",
                                base,
                                loc::t(
                                    "Потрібне перезавантаження Windows (LiteShell його не робить).",
                                    "Windows needs a restart (LiteShell will not reboot).",
                                )
                            )
                        } else {
                            base
                        }
                    }
                    InstallOutcome::NothingToDo => loc::t(
                        "Немає відповідних оновлень для встановлення (список застарів?). Натисніть «Перевірити».",
                        "No matching updates to install (stale list?). Press “Check”.",
                    )
                    .to_string(),
                    InstallOutcome::NeedsAdmin => loc::t(
                        "Встановлення потребує прав адміністратора, а запит UAC не підтверджено.",
                        "Install needs administrator rights and the UAC prompt was not confirmed.",
                    )
                    .to_string(),
                    InstallOutcome::Failed(err) => loc::owned(
                        format!("Не вдалося встановити: {err}"),
                        format!("Could not install: {err}"),
                    ),
                };
                if refresh_list {
                    state.updates.clear();
                    state.selected.clear();
                    state.pending = Some(0);
                }
            }
            UpdateOutcome::System(opened) => {
                state.opening_system = false;
                state.message = if opened {
                    String::new()
                } else {
                    loc::t(
                        "Системна сторінка оновлень недоступна в режимі єдиної оболонки — скористайтеся «Перевірити».",
                        "The system update page is unavailable in sole-shell mode — use «Check».",
                    )
                    .to_string()
                };
            }
        }
        self.request_update_redraw();
    }

    fn tick_display_confirm(&mut self) {
        if self
            .display_state
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.display_revert();
        }
    }

    /// The Files host's only windows: Files and «Відкрити за допомогою».
    fn resume_files_host(&mut self, event_loop: &ActiveEventLoop) {
        // The shell's look (theme, panel colour, wallpaper accent) and its accent borders.
        let _ = crate::wallpaper_accent::poll();
        self.apply_chrome_style(false);
        crate::window_accent::configure(&self.settings);
        if self.files.is_none() {
            // Not «LiteShell…»: the bar and Task Manager take it for an app window.
            self.files = self.make_resizable_popout(
                event_loop,
                loc::t("Цей ПК — Файли", "This PC — Files"),
                PopoutId::Files,
                self.popout_sizes.files_size,
                (FILES_WIDTH_DIP, FILES_HEIGHT_DIP),
            );
            self.open_with_win = self.make_popout(
                event_loop,
                "LiteShellOpenWith",
                OPEN_WITH_WIDTH_DIP,
                OPEN_WITH_HEIGHT_DIP,
                PopoutAnchor::Free,
            );
        }
        if self.files.is_none() {
            logutil::error("files host: no window — exit");
            event_loop.exit();
            return;
        }
        let start = self.files_host_start.take().unwrap_or_default();
        self.open_files_browser(event_loop);
        if !start.as_os_str().is_empty() {
            self.files_enter_at(start, event_loop);
        }
    }

    fn open_files_browser(&mut self, event_loop: &ActiveEventLoop) {
        // The shell shows no Files of its own: the Files process does (docs/files-process.md).
        if !self.files_host {
            crate::files_host::open(None);
            return;
        }
        if self.bar.is_none() && !self.files_host {
            if self.create_failed {
                logutil::error("Win+E ignored: windows were never created");
                return;
            }
            self.pending_files = true;
            logutil::info("Win+E queued until winit resumed");
            return;
        }
        self.files_cwd = None;
        self.files_track(None);
        self.files_filter.clear();
        self.files_back.clear();
        self.files_forward.clear();
        self.files_entries = crate::files::roots();
        self.files_selected.clear();
        self.files_anchor = None;
        self.files_focus = None;
        logutil::info(&format!(
            "ui Win+E -> files browser roots={}",
            self.files_entries.len()
        ));
        if self.popout_visible(PopoutId::Files) {
            self.activate_popout_foreground(PopoutId::Files);
            self.redraw_popout(PopoutId::Files, event_loop);
        } else {
            self.show_popout(PopoutId::Files, event_loop);
        }
        if let Some(hwnd) = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd) {
            crate::files_dragdrop::register(hwnd);
        }
        // A folder icon for its bar button and Alt+Tab (the exe has none of its own).
        if let Some(pop) = self.popout(PopoutId::Files) {
            let window = pop.surface.window();
            let windir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_default();
            if let Some(rgba) = crate::icons::rgba_from_path(&windir, 32) {
                window.set_window_icon(winit::window::Icon::from_rgba(rgba, 32, 32).ok());
            }
        }
    }

    /// `cwd` keeps `view`'s table / icons and size, and the sort — `files::folder_view`.
    fn files_remember_view(&self, cwd: &std::path::Path, view: crate::files::ViewOptions) {
        crate::files::remember_folder_view(
            cwd,
            crate::files::FolderView {
                mode: view.mode,
                icon_px: view.icon_px,
                sort: self.files_sort.0,
                descending: self.files_sort.1,
                group: view.group,
            },
        );
    }

    fn files_enter(&mut self, path: std::path::PathBuf, event_loop: &ActiveEventLoop) {
        let path = crate::files::backslashed(&path);
        let bin = crate::recycle::is_bin(&path);
        if crate::files::is_shell_namespace(&path) && !bin {
            crate::files::open_path(&path);
            return;
        }
        // A deleted folder is not browsed inside the bin (its `$R…` copy).
        if crate::recycle::is_inside_bin(&path) {
            return;
        }
        let view = crate::files::view_options();
        self.files_search = None;
        // A folder with a view of its own comes back sorted as it was left.
        if self.files_cwd.as_deref() != Some(path.as_path()) {
            if let Some(own) = crate::files::folder_view(&path) {
                self.files_sort = (own.sort, own.descending);
            } else if crate::files::is_recent_folder(&path) {
                // Recent reads newest first.
                self.files_sort = (crate::files::SortKey::Modified, true);
            }
        }
        let listed = if bin {
            Ok(crate::recycle::list())
        } else {
            crate::files::list_dir_with(&path, view.show_hidden)
        };
        match listed {
            Ok(mut entries) => {
                crate::files::sort_entries(&mut entries, self.files_sort.0, self.files_sort.1);
                crate::files::group_entries(&mut entries, crate::files::view_in(Some(&path)).group);
                // The same folder again (reload): the selection follows its paths.
                let same = self.files_cwd.as_deref() == Some(path.as_path());
                // Another folder: the filter goes (as Explorer's search box does), the
                // watcher follows.
                if !same {
                    self.files_filter.clear();
                    self.files_track(Some(&path));
                }
                self.files_unfiltered = entries.clone();
                let entries = crate::files::filter_entries(&entries, &self.files_filter);
                let keep: Vec<std::path::PathBuf> = if same {
                    self.files_selected_paths()
                } else {
                    Vec::new()
                };
                let focus = self
                    .files_focus
                    .filter(|_| same)
                    .and_then(|i| self.files_entries.get(i))
                    .map(|entry| entry.path.clone());
                self.files_selected = entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| keep.contains(&entry.path))
                    .map(|(i, _)| i)
                    .collect();
                self.files_focus = focus.and_then(|f| entries.iter().position(|e| e.path == f));
                if !same {
                    self.files_anchor = None;
                    self.files_record(Some(path.as_path()));
                }
                self.files_cwd = Some(path);
                self.files_entries = entries;
                self.redraw_popout(PopoutId::Files, event_loop);
            }
            Err(err) => logutil::error(&format!("files list: {err}")),
        }
    }

    /// Files shows the Recycle Bin (`recycle`): its rows are restored or deleted for good,
    /// never copied, pasted into, renamed or entered.
    fn files_in_bin(&self) -> bool {
        self.files_cwd.as_deref().is_some_and(crate::recycle::is_bin)
    }

    /// The selected rows' paths, in list order.
    fn files_selected_paths(&self) -> Vec<std::path::PathBuf> {
        let mut rows = self.files_selected.clone();
        rows.sort_unstable();
        rows.iter()
            .filter_map(|&i| self.files_entries.get(i))
            .map(|entry| entry.path.clone())
            .collect()
    }

    /// Explorer's list keys and clicks in the Files window (`BarCmd::FilesSel`).
    fn files_selection_cmd(&mut self, cmd: FilesSel, event_loop: &ActiveEventLoop) {
        let count = self.files_entries.len();
        let owner = self
            .popout(PopoutId::Files)
            .and_then(PopoutWin::hwnd)
            .unwrap_or_default();
        match cmd {
            FilesSel::Click { index, ctrl, shift } => {
                if index >= count {
                    return;
                }
                if shift {
                    let anchor = self.files_anchor.unwrap_or(index).min(count - 1);
                    let range = anchor.min(index)..=anchor.max(index);
                    if !ctrl {
                        self.files_selected.clear();
                    }
                    for i in range {
                        if !self.files_selected.contains(&i) {
                            self.files_selected.push(i);
                        }
                    }
                } else if ctrl {
                    if let Some(at) = self.files_selected.iter().position(|&i| i == index) {
                        self.files_selected.remove(at);
                    } else {
                        self.files_selected.push(index);
                    }
                    self.files_anchor = Some(index);
                } else {
                    self.files_selected = vec![index];
                    self.files_anchor = Some(index);
                }
                self.files_focus = Some(index);
            }
            FilesSel::Step { delta, shift, ctrl } => {
                if count == 0 {
                    return;
                }
                let from = self.files_focus.map_or(-1, |i| i as i64);
                // No row yet: ↓ / End start from before the first, ↑ / Home land on it.
                let to = (from + i64::from(delta)).clamp(0, count as i64 - 1) as usize;
                if shift {
                    let anchor = self.files_anchor.unwrap_or(to).min(count - 1);
                    let range = anchor.min(to)..=anchor.max(to);
                    if ctrl {
                        // Ctrl+Shift: the range joins what is selected.
                        for i in range {
                            if !self.files_selected.contains(&i) {
                                self.files_selected.push(i);
                            }
                        }
                    } else {
                        self.files_selected = range.collect();
                    }
                } else if ctrl {
                    // Ctrl: the focus alone walks (Ctrl+Space then picks rows apart).
                } else {
                    self.files_selected = vec![to];
                    self.files_anchor = Some(to);
                }
                self.files_focus = Some(to);
                self.files_scroll_to = Some(to);
            }
            FilesSel::All => {
                self.files_selected = (0..count).collect();
            }
            FilesSel::Toggle { ctrl } => {
                let Some(at) = self.files_focus.filter(|i| *i < count) else {
                    return;
                };
                match self.files_selected.iter().position(|&i| i == at) {
                    Some(pos) if ctrl => {
                        self.files_selected.remove(pos);
                    }
                    Some(_) => {}
                    None if ctrl => self.files_selected.push(at),
                    None => self.files_selected = vec![at],
                }
                self.files_anchor = Some(at);
            }
            FilesSel::Invert => {
                let was: std::collections::HashSet<usize> = self.files_selected.iter().copied().collect();
                self.files_selected = (0..count).filter(|i| !was.contains(i)).collect();
            }
            FilesSel::Band { rows, add } => {
                if !add {
                    self.files_selected.clear();
                }
                for i in rows.iter().copied().filter(|i| *i < count) {
                    if !self.files_selected.contains(&i) {
                        self.files_selected.push(i);
                    }
                }
                if let Some(last) = rows.last().copied() {
                    self.files_focus = Some(last);
                    self.files_anchor = rows.first().copied();
                }
            }
            FilesSel::Open => {
                let rows: Vec<crate::files::FileEntry> = {
                    let mut rows = self.files_selected.clone();
                    rows.sort_unstable();
                    rows.iter()
                        .filter_map(|&i| self.files_entries.get(i).cloned())
                        .collect()
                };
                match rows.as_slice() {
                    // In the bin a folder is not entered (its `$R…` copy).
                    [one] if one.is_dir && self.files_in_bin() => {}
                    [one] if one.is_dir => self.files_enter(one.path.clone(), event_loop),
                    _ => {
                        for row in rows.iter().filter(|row| !row.is_dir) {
                            crate::files::open_path(&row.path);
                        }
                    }
                }
                return;
            }
            FilesSel::Copy { cut } => {
                let paths = self.files_selected_paths();
                // The roots list (known folders, drives) is no place to cut from; the bin's
                // rows are put back with «Відновити», not pasted from their `$R…` copies.
                if !paths.is_empty() && self.files_cwd.is_some() && !self.files_in_bin() {
                    if let Err(err) = crate::shell_clipboard::set_files(&paths, cut) {
                        logutil::info(&format!("files: clipboard failed: {err}"));
                    }
                }
                return;
            }
            FilesSel::Paste => {
                if let Some(cwd) = self.files_cwd.clone().filter(|_| !self.files_in_bin()) {
                    // What the paste made (names before vs after), for Ctrl+Z.
                    let cut_from = crate::shell_clipboard::get_files()
                        .filter(|(_, cut)| *cut)
                        .map(|(paths, _)| paths);
                    let before = crate::files::children(&cwd);
                    crate::desktop::paste_clipboard_into(&cwd);
                    let made = crate::files::new_children(&cwd, &before);
                    if !made.is_empty() {
                        let undo = match cut_from {
                            Some(sources) => crate::files::Undo::Moved(
                                made.iter()
                                    .filter_map(|now| {
                                        sources
                                            .iter()
                                            .find(|src| src.file_name() == now.file_name())
                                            .map(|src| (now.clone(), src.clone()))
                                    })
                                    .collect(),
                            ),
                            None => crate::files::Undo::Created(made),
                        };
                        self.files_push_undo(undo);
                    }
                    self.files_reload(event_loop);
                }
                return;
            }
            FilesSel::Delete { .. } if self.files_in_bin() => {
                // Del in the bin: for good (Explorer's), after LiteShell's question.
                let paths = self.files_selected_paths();
                if crate::recycle::delete_for_good(owner, &paths) {
                    self.files_reload(event_loop);
                }
                return;
            }
            FilesSel::Delete { permanent } => {
                let paths = self.files_selected_paths();
                if !paths.is_empty() && self.files_cwd.is_some() {
                    crate::desktop::delete_items(owner, &paths, permanent, true);
                    self.files_reload(event_loop);
                }
                return;
            }
            FilesSel::Rename if self.files_in_bin() => return,
            FilesSel::Rename if self.files_selected.len() > 1 && self.files_cwd.is_some() => {
                self.files_rename_batch(event_loop);
                return;
            }
            FilesSel::Rename => {
                let path = self
                    .files_focus
                    .filter(|i| self.files_selected.contains(i))
                    .or_else(|| self.files_selected.first().copied())
                    .and_then(|i| self.files_entries.get(i))
                    .map(|entry| entry.path.clone());
                if let (Some(path), Some(_)) = (path, self.files_cwd.as_ref()) {
                    let _ = owner;
                    self.files_rename(path, event_loop);
                    return;
                }
            }
            FilesSel::Context(index) => {
                if index < count && !self.files_selected.contains(&index) {
                    self.files_selected = vec![index];
                    self.files_anchor = Some(index);
                    self.files_focus = Some(index);
                }
                self.redraw_popout(PopoutId::Files, event_loop);
                let paths = self.files_selected_paths();
                self.files_shell_menu(paths, event_loop);
                return;
            }
        }
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// A key in the Files window (not while its address field has the keyboard).
    fn files_key(&mut self, key: &winit::event::KeyEvent, event_loop: &ActiveEventLoop) -> bool {
        use winit::keyboard::{KeyCode, PhysicalKey};
        if key.state != winit::event::ElementState::Pressed {
            return false;
        }
        let typing = self
            .popout(PopoutId::Files)
            .is_some_and(|pop| pop.surface.egui_glow.egui_ctx.wants_keyboard_input());
        if typing {
            return false;
        }
        let mods = self.files_mods;
        let (ctrl, shift, alt) = (mods.control_key(), mods.shift_key(), mods.alt_key());
        // Named keys by their logical value (also right for keys without a scan code); the
        // letters by position, so Ctrl+C is Ctrl+C in any layout.
        use winit::keyboard::{Key as WKey, NamedKey};
        let letter = match key.physical_key {
            PhysicalKey::Code(code) => Some(code),
            _ => None,
        };
        // Explorer: Alt+← / Backspace back, Alt+→ forward, Alt+↑ up; Ctrl+L / Alt+D / F4 the
        // address bar.
        match (&key.logical_key, letter) {
            (WKey::Named(NamedKey::ArrowLeft), _) if alt => {
                self.files_history(true, 1, event_loop);
                return true;
            }
            (WKey::Named(NamedKey::Backspace), _) => {
                self.files_history(true, 1, event_loop);
                return true;
            }
            (WKey::Named(NamedKey::ArrowRight), _) if alt => {
                self.files_history(false, 1, event_loop);
                return true;
            }
            (WKey::Named(NamedKey::ArrowUp), _) if alt => {
                self.files_go_up(event_loop);
                return true;
            }
            (WKey::Named(NamedKey::F4), _) => {
                self.files_focus_address = true;
                self.redraw_popout(PopoutId::Files, event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyN)) if ctrl && shift => {
                self.files_new_folder(event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyN)) if ctrl => {
                self.files_new_window(self.files_cwd.clone(), event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyP)) if alt => {
                let mut view = crate::files::view_options();
                view.preview = !view.preview;
                crate::files::set_view_options(view);
                self.redraw_popout(PopoutId::Files, event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyT)) if ctrl => {
                self.files_tab_new(self.files_cwd.clone(), event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyW)) if ctrl => {
                self.files_tab_close(self.files_tab_at, event_loop);
                return true;
            }
            (WKey::Named(NamedKey::Tab), _) if ctrl => {
                let total = self.files_tabs.len() + 1;
                let next = if shift { (self.files_tab_at + total - 1) % total } else { (self.files_tab_at + 1) % total };
                self.files_tab_activate(next, event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyZ)) if ctrl => {
                self.files_undo(event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyY)) if ctrl => {
                self.files_redo(event_loop);
                return true;
            }
            // Ctrl+Shift+C: the selected paths as text, one a line (quoted, as Explorer).
            (_, Some(KeyCode::KeyC)) if ctrl && shift => {
                let paths = self.files_selected_paths();
                let list = if paths.is_empty() { self.files_cwd.iter().cloned().collect() } else { paths };
                let text: Vec<String> = list.iter().map(|p| format!("\"{}\"", p.display())).collect();
                if !text.is_empty() {
                    crate::clip_history::set_text(&text.join("\r\n"));
                }
                return true;
            }
            // Shift+F10 / the Menu key: the shell menu of the selection (of the folder when
            // nothing is selected).
            (WKey::Named(NamedKey::F10), _) if shift => {
                let paths = self.files_selected_paths();
                self.files_shell_menu(paths, event_loop);
                return true;
            }
            (WKey::Named(NamedKey::ContextMenu), _) => {
                let paths = self.files_selected_paths();
                self.files_shell_menu(paths, event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyF)) if ctrl => {
                self.files_focus_filter = true;
                self.redraw_popout(PopoutId::Files, event_loop);
                return true;
            }
            (WKey::Named(NamedKey::F3), _) => {
                self.files_focus_filter = true;
                self.redraw_popout(PopoutId::Files, event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyL)) if ctrl => {
                self.files_focus_address = true;
                self.redraw_popout(PopoutId::Files, event_loop);
                return true;
            }
            (_, Some(KeyCode::KeyD)) if alt => {
                self.files_focus_address = true;
                self.redraw_popout(PopoutId::Files, event_loop);
                return true;
            }
            _ => {}
        }
        // Type-ahead (Explorer): letters typed in the list go to the next row whose name starts
        // with them; a pause of a second starts a new word.
        let space = matches!(&key.logical_key, WKey::Named(NamedKey::Space));
        if !ctrl && !alt {
            if let Some(text) = key.text.as_ref().filter(|t| t.chars().all(|c| !c.is_control()) && !t.is_empty()) {
                // A space inside a name being typed goes on it.
                let typing_name = !self.files_typed.0.is_empty()
                    && self.files_typed.1.elapsed() < Duration::from_millis(1000);
                if !space || typing_name {
                    self.files_type_ahead(text, event_loop);
                    return true;
                }
            }
        }
        // Space: the row in focus selected; Ctrl+Space: in or out (Explorer's).
        if space && !alt {
            self.files_selection_cmd(FilesSel::Toggle { ctrl }, event_loop);
            return true;
        }
        // The icon view: ↑ / ↓ a row of the grid, ← / → one item.
        let cols = FILES_GRID_COLS.load(std::sync::atomic::Ordering::Relaxed) as i32;
        let row = cols.max(1);
        let cmd = match (&key.logical_key, letter) {
            (WKey::Named(NamedKey::ArrowUp), _) => FilesSel::Step { delta: -row, shift, ctrl },
            (WKey::Named(NamedKey::ArrowDown), _) => FilesSel::Step { delta: row, shift, ctrl },
            (WKey::Named(NamedKey::ArrowLeft), _) if cols > 0 => FilesSel::Step { delta: -1, shift, ctrl },
            (WKey::Named(NamedKey::ArrowRight), _) if cols > 0 => FilesSel::Step { delta: 1, shift, ctrl },
            (WKey::Named(NamedKey::PageUp), _) => FilesSel::Step { delta: -10, shift, ctrl },
            (WKey::Named(NamedKey::PageDown), _) => FilesSel::Step { delta: 10, shift, ctrl },
            (WKey::Named(NamedKey::Home), _) => FilesSel::Step { delta: i32::MIN / 2, shift, ctrl },
            (WKey::Named(NamedKey::End), _) => FilesSel::Step { delta: i32::MAX / 2, shift, ctrl },
            (WKey::Named(NamedKey::Enter), _) => FilesSel::Open,
            (WKey::Named(NamedKey::Delete), _) => FilesSel::Delete { permanent: shift },
            (WKey::Named(NamedKey::F2), _) => FilesSel::Rename,
            (_, Some(KeyCode::KeyA)) if ctrl => FilesSel::All,
            (_, Some(KeyCode::KeyC)) if ctrl => FilesSel::Copy { cut: false },
            (_, Some(KeyCode::KeyX)) if ctrl => FilesSel::Copy { cut: true },
            (_, Some(KeyCode::KeyV)) if ctrl => FilesSel::Paste,
            (WKey::Named(NamedKey::F5), _) => {
                self.files_reload(event_loop);
                return true;
            }
            _ => return false,
        };
        self.files_selection_cmd(cmd, event_loop);
        true
    }

    fn files_reload(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(cwd) = self.files_cwd.clone() {
            self.files_enter(cwd, event_loop);
        } else {
            self.files_entries = crate::files::roots();
            self.redraw_popout(PopoutId::Files, event_loop);
        }
    }

    /// E5: shell `IContextMenu` owned by the Files popout; egui verbs if it cannot be built.
    fn files_shell_menu(
        &mut self,
        items: Vec<std::path::PathBuf>,
        event_loop: &ActiveEventLoop,
    ) {
        let cwd = self.files_cwd.clone();
        let item = items.first().cloned();
        let (folder, items) = match &item {
            Some(path) => {
                let folder = cwd
                    .or_else(|| path.parent().map(|p| p.to_path_buf()))
                    .unwrap_or_default();
                (folder, items)
            }
            // Background menu needs a real folder — roots list has none.
            None => match cwd {
                Some(cwd) => (cwd, Vec::new()),
                None => return,
            },
        };
        let _ = item;
        let Some(owner) = self.popout(PopoutId::Files).and_then(|pop| pop.hwnd()) else {
            return;
        };
        if crate::recycle::is_bin(&folder) {
            if crate::recycle::show_menu(owner, &items) {
                self.files_reload(event_loop);
            }
            return;
        }
        // The desktop's menu (the shell's, with LiteShell's fixes): one for the whole shell.
        use crate::desktop::FolderMenuPick as Pick;
        match crate::desktop::show_folder_menu(owner, &folder, &items) {
            Pick::Nothing => {}
            Pick::Done | Pick::Refresh => self.files_reload(event_loop),
            Pick::Paste => self.files_selection_cmd(FilesSel::Paste, event_loop),
            // «Перейменувати» on one of several selected: all of them.
            Pick::Rename(path) if self.files_selected.len() > 1 && self.files_selected_paths().contains(&path) => {
                self.files_rename_batch(event_loop)
            }
            Pick::Rename(path) => self.files_rename(path, event_loop),
            Pick::NewFolder => self.files_new_folder(event_loop),
            Pick::Enter(path) => self.files_enter(path, event_loop),
            Pick::NewWindow(path) => self.files_new_window(Some(path), event_loop),
        }
    }

    /// Rename `path` (the name asked), remembered for Ctrl+Z, the renamed row selected.
    fn files_rename(&mut self, path: std::path::PathBuf, event_loop: &ActiveEventLoop) {
        let owner = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd);
        if let Some(renamed) = crate::shell_ops::rename_path(owner, &path) {
            self.files_push_undo(crate::files::Undo::Renamed { from: path, to: renamed.clone() });
            self.files_reload(event_loop);
            self.files_select_path(&renamed);
        }
    }

    /// Several selected: one name for all, numbered (Explorer's batch rename) — asked in
    /// the rename window, as one item is; one Ctrl+Z puts every name back.
    fn files_rename_batch(&mut self, event_loop: &ActiveEventLoop) {
        let mut picked: Vec<usize> = self.files_selected.clone();
        picked.sort_unstable();
        let paths: Vec<std::path::PathBuf> =
            picked.iter().filter_map(|i| self.files_entries.get(*i)).map(|e| e.path.clone()).collect();
        let Some(first) = paths.first() else {
            return;
        };
        let owner = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd);
        let default = if first.is_dir() {
            first.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            first.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        };
        let prompt = loc::owned(
            format!("Нове ім'я для {} елементів («#» — номер, інакше «ім'я (1)», «ім'я (2)»…):", paths.len()),
            format!("New name for {} items («#» is the number, else «name (1)», «name (2)»…):", paths.len()),
        );
        let Some(pattern) = crate::shell_ops::prompt_text_owned(owner, &prompt, loc::t("Перейменувати", "Rename"), &default) else {
            return;
        };
        let result = crate::files::batch_targets(&pattern, &paths)
            .and_then(|targets| crate::files::batch_rename(&paths, &targets).map(|done| (targets, done)));
        match result {
            Ok((targets, done)) => {
                logutil::info(&format!("files: batch rename {} items", done.len()));
                if !done.is_empty() {
                    self.files_push_undo(crate::files::Undo::Moved(done));
                }
                self.files_reload(event_loop);
                // The renamed items stay selected.
                self.files_selected = self
                    .files_entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| targets.contains(&e.path))
                    .map(|(i, _)| i)
                    .collect();
                self.files_focus = self.files_selected.first().copied();
                self.redraw_popout(PopoutId::Files, event_loop);
            }
            Err(why) => crate::shell_ops::info_owned(owner, &why, loc::t("Перейменувати", "Rename")),
        }
    }

    /// A window: its surface, its tabs and its active tab's state.
    fn files_swap(&mut self, slot: &mut FilesSlot) {
        use std::mem::swap;
        swap(&mut self.files, &mut slot.win);
        swap(&mut self.files_tabs, &mut slot.tabs);
        swap(&mut self.files_tab_at, &mut slot.tab_at);
        self.files_swap_state(slot);
    }

    /// A tab: the folder, its rows, selection, history, filter, undo.
    fn files_swap_state(&mut self, slot: &mut FilesSlot) {
        use std::mem::swap;
        swap(&mut self.files_cwd, &mut slot.cwd);
        swap(&mut self.files_entries, &mut slot.entries);
        swap(&mut self.files_selected, &mut slot.selected);
        swap(&mut self.files_anchor, &mut slot.anchor);
        swap(&mut self.files_focus, &mut slot.focus);
        swap(&mut self.files_scroll_to, &mut slot.scroll_to);
        swap(&mut self.files_menu_fallback, &mut slot.menu_fallback);
        swap(&mut self.files_back, &mut slot.back);
        swap(&mut self.files_forward, &mut slot.forward);
        swap(&mut self.files_filter, &mut slot.filter);
        swap(&mut self.files_unfiltered, &mut slot.unfiltered);
        swap(&mut self.files_undo, &mut slot.undo);
        swap(&mut self.files_redo, &mut slot.redo);
        swap(&mut self.files_focus_address, &mut slot.focus_address);
        swap(&mut self.files_focus_filter, &mut slot.focus_filter);
    }

    /// Tab `k` (in the strip's order) becomes the active one.
    fn files_tab_activate(&mut self, k: usize, event_loop: &ActiveEventLoop) {
        let total = self.files_tabs.len() + 1;
        if k >= total || k == self.files_tab_at {
            return;
        }
        let mut current = FilesSlot::default();
        self.files_swap_state(&mut current);
        self.files_tabs.insert(self.files_tab_at, current);
        let mut next = self.files_tabs.remove(k);
        self.files_swap_state(&mut next);
        self.files_tab_at = k;
        self.files_track(self.files_cwd.clone().as_deref());
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// Ctrl+T, a middle click on a folder: a tab right of the active one, at `folder`
    /// («Цей ПК» for `None`).
    fn files_tab_new(&mut self, folder: Option<std::path::PathBuf>, event_loop: &ActiveEventLoop) {
        let at = self.files_tab_at;
        self.files_tabs.insert(at, FilesSlot::default());
        // The new blank state sits right after the active tab.
        let mut current = FilesSlot::default();
        self.files_swap_state(&mut current);
        // `current` (the old active tab) goes before the new one.
        self.files_tabs[at] = current;
        self.files_tab_at = at + 1;
        self.files_entries = crate::files::roots();
        self.files_track(None);
        match folder.filter(|f| !f.as_os_str().is_empty()) {
            Some(folder) => self.files_enter_at(folder, event_loop),
            None => self.redraw_popout(PopoutId::Files, event_loop),
        }
    }

    /// Ctrl+W, a tab's ✕: the last tab closes the window.
    fn files_tab_close(&mut self, k: usize, event_loop: &ActiveEventLoop) {
        let total = self.files_tabs.len() + 1;
        if k >= total {
            return;
        }
        if total == 1 {
            self.hide_popout(PopoutId::Files, event_loop);
            return;
        }
        if k == self.files_tab_at {
            // The neighbour on the right (the left one for the last tab) takes over.
            let next = if k + 1 < total { k + 1 } else { k - 1 };
            self.files_tab_activate(next, event_loop);
        }
        let at = self.files_tab_at;
        let index = if k < at { k } else { k - 1 };
        self.files_tabs.remove(index);
        if k < at {
            self.files_tab_at -= 1;
        }
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// Tab `from` dragged to place `to` (strip order); the active one stays active.
    fn files_tab_move(&mut self, from: usize, to: usize, event_loop: &ActiveEventLoop) {
        let total = self.files_tabs.len() + 1;
        if from >= total || to >= total || from == to {
            return;
        }
        // The strip with the active tab as `None` in its place.
        let mut strip: Vec<Option<FilesSlot>> = self.files_tabs.drain(..).map(Some).collect();
        strip.insert(self.files_tab_at.min(strip.len()), None);
        let moved = strip.remove(from);
        strip.insert(to, moved);
        self.files_tab_at = strip.iter().position(Option::is_none).unwrap_or(0);
        self.files_tabs = strip.into_iter().flatten().collect();
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// The strip's titles, in order, and which one is active.
    fn files_tab_titles(&self) -> (Vec<String>, usize) {
        let mut titles: Vec<String> = self.files_tabs.iter().map(|t| files_place_name(&t.cwd)).collect();
        titles.insert(self.files_tab_at.min(titles.len()), files_place_name(&self.files_cwd));
        (titles, self.files_tab_at)
    }

    /// Make the Files window `window_id` the active one (an event of it is coming).
    fn files_activate(&mut self, window_id: WindowId) {
        if self.files.as_ref().is_some_and(|pop| pop.window_id() == window_id) {
            return;
        }
        let Some(i) = self
            .files_others
            .iter()
            .position(|slot| slot.win.as_ref().is_some_and(|pop| pop.window_id() == window_id))
        else {
            return;
        };
        let mut slot = self.files_others.remove(i);
        self.files_swap(&mut slot);
        self.files_others.push(slot);
    }

    /// `f` for every Files window, each made active in turn (then the active one is back).
    fn files_each_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        f: &mut dyn FnMut(&mut Self, &ActiveEventLoop),
    ) {
        f(self, event_loop);
        for i in 0..self.files_others.len() {
            let mut slot = std::mem::take(&mut self.files_others[i]);
            self.files_swap(&mut slot);
            f(self, event_loop);
            self.files_swap(&mut slot);
            self.files_others[i] = slot;
        }
    }

    /// Another Files window (the shell opened a folder, Ctrl+N, «Відкрити в новому вікні»),
    /// a step down and right of the one before.
    fn files_new_window(&mut self, folder: Option<std::path::PathBuf>, event_loop: &ActiveEventLoop) {
        // The window before it, where it is when restored: a minimised one's own position is
        // the -32000 parking spot (new windows went there — on the bar, not on the screen).
        let previous = self
            .files
            .as_ref()
            .and_then(|pop| pop.surface.hwnd())
            .map(crate::window_snap::normal_rect);
        let Some(win) = self.make_resizable_popout(
            event_loop,
            loc::t("Цей ПК — Файли", "This PC — Files"),
            PopoutId::Files,
            self.popout_sizes.files_size,
            (FILES_WIDTH_DIP, FILES_HEIGHT_DIP),
        ) else {
            return;
        };
        let mut slot = FilesSlot { win: Some(win), ..Default::default() };
        self.files_swap(&mut slot);
        if slot.win.is_some() {
            self.files_others.push(slot);
        }
        self.open_files_browser(event_loop);
        if let (Some(prev), Some(pop)) = (previous, self.files.as_ref()) {
            let step = (32.0 * pop.surface.window().scale_factor()) as i32;
            let size = pop.surface.window().outer_size();
            let monitor = unsafe {
                MonitorFromPoint(POINT { x: prev.left + step, y: prev.top + step }, MONITOR_DEFAULTTONEAREST)
            };
            if let Some(work) = crate::window_snap::work_area(monitor) {
                let (x, y) = cascade_position(
                    (prev.left, prev.top),
                    (size.width as i32, size.height as i32),
                    (work.left, work.top, work.right, work.bottom),
                    step,
                );
                pop.surface.window().set_outer_position(PhysicalPosition::new(x, y));
            }
        }
        if let Some(folder) = folder.filter(|f| !f.as_os_str().is_empty()) {
            self.files_enter_at(folder, event_loop);
        }
        logutil::info(&format!("files host: window {} of {}", self.files_others.len() + 1, self.files_others.len() + 1));
    }

    fn files_type_ahead(&mut self, text: &str, event_loop: &ActiveEventLoop) {
        const PAUSE: Duration = Duration::from_millis(1000);
        let (typed, at) = &mut self.files_typed;
        if at.elapsed() > PAUSE {
            typed.clear();
        }
        *at = Instant::now();
        typed.push_str(&text.to_lowercase());
        let typed = typed.clone();
        let count = self.files_entries.len();
        if count == 0 {
            return;
        }
        // One letter again and again cycles the rows that start with it; a word looks
        // from the row it is on.
        let repeat = typed.chars().count() > 1 && typed.chars().all(|c| Some(c) == typed.chars().next());
        let needle: String = if repeat { typed.chars().take(1).collect() } else { typed.clone() };
        let start = self.files_focus.map_or(0, |f| if typed.chars().count() == 1 || repeat { f + 1 } else { f });
        let hit = (0..count)
            .map(|k| (start + k) % count)
            .find(|&i| self.files_entries[i].name.to_lowercase().starts_with(&needle));
        if let Some(i) = hit {
            self.files_selected = vec![i];
            self.files_anchor = Some(i);
            self.files_focus = Some(i);
            self.files_scroll_to = Some(i);
            self.redraw_popout(PopoutId::Files, event_loop);
        }
    }

    /// Open `target`: a folder, or a file's folder with the file selected.
    fn files_enter_at(&mut self, target: std::path::PathBuf, event_loop: &ActiveEventLoop) {
        if target.is_file() {
            if let Some(parent) = target.parent() {
                self.files_enter(parent.to_path_buf(), event_loop);
                self.files_select_path(&target);
                self.redraw_popout(PopoutId::Files, event_loop);
                return;
            }
        }
        self.files_enter(target, event_loop);
    }

    /// The active window's folder for its watcher, its drop target and its title.
    fn files_track(&self, cwd: Option<&std::path::Path>) {
        let Some(hwnd) = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd) else {
            return;
        };
        if let Some(pop) = self.popout(PopoutId::Files).filter(|_| self.files_host) {
            let place = cwd.map_or_else(
                || loc::t("Цей ПК", "This PC").to_string(),
                crate::files::display_name,
            );
            pop.surface.window().set_title(&format!("{place} — {}", loc::t("Файли", "Files")));
        }
        let bin = cwd.is_some_and(crate::recycle::is_bin);
        let watched = if bin { crate::recycle::watch_folder() } else { cwd.map(std::path::Path::to_path_buf) };
        crate::files::watch_dir(hwnd.0 as isize, watched.as_deref());
        crate::files_dragdrop::set_cwd(hwnd, cwd.filter(|_| !bin).map(std::path::Path::to_path_buf));
        // In the shell's list of folder windows, so «show in folder» finds it.
        if self.files_host {
            crate::files_shellwindow::navigate(hwnd.0 as isize, cwd);
        }
    }

    /// Leaving `files_cwd` for `next`: it goes on the Back list, Forward is dropped.
    fn files_record(&mut self, next: Option<&std::path::Path>) {
        const HISTORY_MAX: usize = 100;
        if self.files_replay || self.files_cwd.as_deref() == next {
            return;
        }
        self.files_back.push(self.files_cwd.clone());
        if self.files_back.len() > HISTORY_MAX {
            self.files_back.remove(0);
        }
        self.files_forward.clear();
    }

    /// «Цей ПК»: the drives and known folders.
    fn files_show_roots(&mut self, event_loop: &ActiveEventLoop) {
        if self.files_cwd.is_some() {
            self.files_record(None);
        }
        self.files_track(None);
        self.files_filter.clear();
        self.files_cwd = None;
        self.files_entries = crate::files::roots();
        self.files_selected.clear();
        self.files_anchor = None;
        self.files_focus = None;
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// Back (or Forward) `steps` places: each one passed goes to the other list, as in
    /// Explorer's ← / → lists.
    fn files_history(&mut self, back: bool, steps: usize, event_loop: &ActiveEventLoop) {
        let mut at = self.files_cwd.clone();
        let mut moved = false;
        for _ in 0..steps.max(1) {
            let next = if back { self.files_back.pop() } else { self.files_forward.pop() };
            let Some(next) = next else {
                break;
            };
            if back {
                self.files_forward.push(at);
            } else {
                self.files_back.push(at);
            }
            at = next;
            moved = true;
        }
        if !moved {
            return;
        }
        let left = self.files_cwd.clone();
        self.files_replay = true;
        match at {
            Some(path) => self.files_enter(path, event_loop),
            None => {
                self.files_cwd = None;
                self.files_track(None);
                self.files_entries = crate::files::roots();
                self.files_selected.clear();
                self.files_anchor = None;
                self.files_focus = None;
            }
        }
        self.files_replay = false;
        // Back to a parent: the folder just left is the selected row, as Explorer does.
        if let Some(left) = left {
            if let Some(i) = self.files_entries.iter().position(|e| e.path == left) {
                self.files_selected = vec![i];
                self.files_anchor = Some(i);
                self.files_focus = Some(i);
                self.files_scroll_to = Some(i);
            }
        }
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// Enter in the filter field: the folder and its subfolders searched (in the
    /// background); the list shows what is found as it comes.
    fn files_start_search(&mut self, text: String, event_loop: &ActiveEventLoop) {
        let Some(cwd) = self.files_cwd.clone() else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        let proxy = self.proxy.clone();
        let view = crate::files::view_options();
        self.files_filter = text.clone();
        self.files_search = Some(crate::files::search(&cwd, &text, view.show_hidden, move || {
            let _ = proxy.send_event(UserEvent::FilesRedraw);
        }));
        self.files_entries.clear();
        self.files_selected.clear();
        self.files_anchor = None;
        self.files_focus = None;
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// The rows a running search found so far become the list.
    fn files_sync_search(&mut self) {
        let Some(search) = self.files_search.as_ref() else {
            return;
        };
        let found = search.found.lock().unwrap_or_else(|e| e.into_inner());
        if found.len() != self.files_entries.len() {
            self.files_entries = found.clone();
            crate::files::sort_entries(&mut self.files_entries, self.files_sort.0, self.files_sort.1);
            crate::files::group_entries(&mut self.files_entries, crate::files::view_in(self.files_cwd.as_deref()).group);
        }
    }

    fn files_set_filter(&mut self, text: String, event_loop: &ActiveEventLoop) {
        if self.files_cwd.is_none() || text == self.files_filter {
            return;
        }
        // Typing again: back to the folder's own rows.
        if self.files_search.take().is_some() {
            self.files_entries = self.files_unfiltered.clone();
        }
        self.files_filter = text;
        self.files_entries = crate::files::filter_entries(&self.files_unfiltered, &self.files_filter);
        self.files_selected.clear();
        self.files_anchor = None;
        self.files_focus = None;
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    /// Ctrl+Shift+N: «Нова тека» (or «Нова тека (2)»), then its name asked at once, as
    /// Explorer edits it in place.
    fn files_new_folder(&mut self, event_loop: &ActiveEventLoop) {
        let Some(cwd) = self.files_cwd.clone().filter(|_| !self.files_in_bin()) else {
            return;
        };
        let path = crate::files::unique_child(&cwd, loc::t("Нова тека", "New folder"));
        if let Err(err) = std::fs::create_dir(&path) {
            logutil::error(&format!("files: new folder {}: {err}", path.display()));
            crate::shell_ops::info_owned(None, &format!("{}: {err}", path.display()), "LiteShell");
            return;
        }
        let owner = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd);
        let made = crate::shell_ops::rename_path(owner, &path).unwrap_or(path);
        logutil::info(&format!("files: new folder {}", made.display()));
        self.files_push_undo(crate::files::Undo::Created(vec![made.clone()]));
        self.files_filter.clear();
        self.files_enter(cwd, event_loop);
        self.files_select_path(&made);
    }

    /// Drag the selection (with row `index` in it) out of Files: OLE's drag loop runs until
    /// the drop, then the folder is read again (a move took rows away).
    fn files_drag_out(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        if index >= self.files_entries.len() {
            return;
        }
        if !self.files_selected.contains(&index) {
            self.files_selected = vec![index];
            self.files_anchor = Some(index);
            self.files_focus = Some(index);
        }
        let paths = self.files_selected_paths();
        let Some(hwnd) = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd) else {
            return;
        };
        let effect = crate::files_dragdrop::drag_out(hwnd, &paths);
        logutil::info(&format!("files: drag out {} item(s) → {effect:?}", paths.len()));
        // The drag loop took the button-up: egui still thinks the button is down.
        if let Some(pop) = self.popout_mut(PopoutId::Files) {
            let ctx = pop.surface.egui_glow.egui_ctx.clone();
            let pos = ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
            let events = &mut pop.surface.egui_glow.egui_winit.egui_input_mut().events;
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            });
            events.push(egui::Event::PointerGone);
        }
        self.files_reload(event_loop);
    }

    fn files_select_path(&mut self, path: &std::path::Path) {
        if let Some(i) = self.files_entries.iter().position(|e| e.path == path) {
            self.files_selected = vec![i];
            self.files_anchor = Some(i);
            self.files_focus = Some(i);
            self.files_scroll_to = Some(i);
        }
    }

    /// Ctrl+Z: the last rename / new folder / paste taken back (a delete is in the Recycle
    /// Bin — restore it there).
    /// A new action: Ctrl+Z can take it back; what Ctrl+Y could redo is gone.
    fn files_push_undo(&mut self, undo: crate::files::Undo) {
        self.files_redo.clear();
        self.files_undo.push(undo);
    }

    /// Ctrl+Y: the last thing Ctrl+Z took back, done again (renames and moves; what went to
    /// the Recycle Bin is not brought back out of it).
    fn files_redo(&mut self, event_loop: &ActiveEventLoop) {
        let Some(step) = self.files_redo.pop() else {
            return;
        };
        let done = crate::files::undo_moves(&step);
        logutil::info(&format!("files: redo {step:?} ok={}", done.is_some()));
        if let Some(back) = done {
            self.files_undo.push(back);
        }
        self.files_reload(event_loop);
    }

    fn files_undo(&mut self, event_loop: &ActiveEventLoop) {
        let Some(last) = self.files_undo.pop() else {
            return;
        };
        // Renames and moves: taken back, and Ctrl+Y can do them again.
        if !matches!(last, crate::files::Undo::Created(_)) {
            let back = crate::files::undo_moves(&last);
            logutil::info(&format!("files: undo {last:?} ok={}", back.is_some()));
            if let Some(back) = back {
                self.files_redo.push(back);
            }
            self.files_reload(event_loop);
            if let crate::files::Undo::Renamed { from, .. } = &last {
                let from = from.clone();
                self.files_select_path(&from);
            }
            return;
        }
        let owner = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd);
        let done = match &last {
            crate::files::Undo::Renamed { from, to } => {
                !from.exists() && std::fs::rename(to, from).is_ok()
            }
            crate::files::Undo::Created(paths) => {
                let present: Vec<std::path::PathBuf> = paths.iter().filter(|p| p.exists()).cloned().collect();
                if !present.is_empty() {
                    crate::desktop::delete_items(owner.unwrap_or_default(), &present, false, false);
                }
                present.iter().all(|p| !p.exists())
            }
            crate::files::Undo::Moved(pairs) => {
                let mut all = true;
                for (now, from) in pairs {
                    all &= !from.exists() && std::fs::rename(now, from).is_ok();
                }
                all
            }
        };
        logutil::info(&format!("files: undo {last:?} ok={done}"));
        self.files_reload(event_loop);
        if let crate::files::Undo::Renamed { from, .. } = &last {
            let from = from.clone();
            self.files_select_path(&from);
        }
    }

    fn files_go_up(&mut self, event_loop: &ActiveEventLoop) {
        let Some(cwd) = self.files_cwd.clone() else {
            return;
        };
        // A share's root (`\\server\share\`) goes up to the server's list of shares.
        let up = cwd
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
            .or_else(|| crate::files::server_of_share(&cwd));
        match up {
            Some(parent) => self.files_enter(parent, event_loop),
            None => {
                self.files_record(None);
                self.files_cwd = None;
                self.files_entries = crate::files::roots();
            }
        }
        // Explorer: the folder just left is the selected row, the arrows go on from it.
        let left = self.files_entries.iter().position(|entry| entry.path == cwd);
        self.files_selected = left.into_iter().collect();
        self.files_anchor = left;
        self.files_focus = left;
        self.files_scroll_to = left;
        self.redraw_popout(PopoutId::Files, event_loop);
    }

    fn open_search(&mut self, event_loop: &ActiveEventLoop) {
        // Stage 5: always LiteShell's own search (Windows' is SearchHost — not started),
        // with the bar's button hidden too.
        if self.bar.is_none() {
            if self.create_failed {
                logutil::error("Win+S ignored: windows were never created");
                return;
            }
            self.pending_search = true;
            logutil::info("Win+S queued until winit resumed");
            return;
        }
        self.task_nav = None;
        self.schedule_start_dismiss();
        for id in [
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
        ] {
            if self.popout_visible(id) {
                self.hide_popout(id, event_loop);
            }
        }
        self.preload_icons();
        if self.popout_visible(PopoutId::Start) {
            self.focus_search = true;
            self.query.clear();
            self.selected = 0;
            logutil::info("ui Win+S -> focus search");
            self.activate_popout_foreground(PopoutId::Start);
            self.redraw_start(event_loop);
        } else {
            logutil::info("ui Win+S -> show search");
            self.show_popout(PopoutId::Start, event_loop);
        }
    }

    fn open_run(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            if !self.create_failed {
                logutil::info("Win+R queued until winit resumed");
            }
            return;
        }
        self.task_nav = None;
        self.schedule_start_dismiss();
        if self.popout_visible(PopoutId::Run) {
            self.run_focus = true;
            self.activate_popout_foreground(PopoutId::Run);
            return;
        }
        self.run_text.clear();
        self.run_focus = true;
        logutil::info("ui Win+R -> show run");
        self.show_popout(PopoutId::Run, event_loop);
    }

    /// `focus`: take the foreground (Alt+Tab by the hot key: an elevated / UIAccess window in
    /// front hides Alt from LiteShell, and its release would never be seen).
    fn switcher_step(&mut self, event_loop: &ActiveEventLoop, backward: bool, focus: bool) {
        if self.bar.is_none() {
            return;
        }
        if self.switcher_open {
            self.switcher_index =
                switcher::step_index(self.switcher_entries.len(), self.switcher_index, backward);
            if let Some(pop) = self.popout(PopoutId::Switcher) {
                pop.surface.window().request_redraw();
            }
            return;
        }
        self.task_nav = None;
        // The hover preview of a bar tile would sit over the overlay.
        self.clear_thumb_preview();
        let started = Instant::now();
        let mut entries = switcher::entries_current_desk(&self.our_hwnds());
        if entries.is_empty() {
            return;
        }
        switcher::foreground_first(&mut entries, unsafe { GetForegroundWindow() }.0 as isize);
        let listed = started.elapsed();
        self.switcher_index = switcher::step_index(entries.len(), 0, backward);
        self.switcher_entries = entries;
        self.switcher_open = true;
        // The first frame is the tiles alone: `sync_switcher_thumbs` registers no DWM
        // thumbnail while the overlay is parked, so the reveal does not wait for them.
        self.present_popout(PopoutId::Switcher, focus, event_loop);
        if !self.popout_visible(PopoutId::Switcher) {
            self.switcher_open = false;
            return;
        }
        // On screen now: the next frame adds the live previews, with the index of any
        // step that queued up meanwhile.
        if let Some(pop) = self.popout(PopoutId::Switcher) {
            pop.surface.window().request_redraw();
        }
        logutil::info(&format!(
            "ui switcher shown in {} ms (list {} ms) windows={}",
            started.elapsed().as_millis(),
            listed.as_millis(),
            self.switcher_entries.len()
        ));
    }

    /// Live DWM previews into the tiles the switcher just painted.
    fn sync_switcher_thumbs(&mut self, previews: &[(isize, Rect)]) {
        let Some(pop) = self.popout(PopoutId::Switcher).filter(|pop| pop.visible) else {
            return;
        };
        // Parked for the first paint: the previews come with the first on-screen frame.
        if pop.surface.hold_offscreen {
            return;
        }
        let Some(hwnd) = pop.surface.hwnd() else {
            return;
        };
        let ppp = pop.surface.egui_glow.egui_ctx.pixels_per_point();
        let cells: Vec<(isize, (i32, i32, i32, i32))> = previews
            .iter()
            .map(|(source, rect)| {
                (
                    *source,
                    (
                        (rect.min.x * ppp).round() as i32,
                        (rect.min.y * ppp).round() as i32,
                        (rect.max.x * ppp).round() as i32,
                        (rect.max.y * ppp).round() as i32,
                    ),
                )
            })
            .collect();
        self.switcher_thumbs.sync(hwnd, &cells);
    }

    fn switcher_commit(&mut self, event_loop: &ActiveEventLoop) {
        if !self.switcher_open {
            return;
        }
        let target = self.switcher_entries.get(self.switcher_index).map(|e| e.hwnd);
        logutil::info(&format!(
            "ui switcher commit index={} of {} hwnd={target:?}",
            self.switcher_index,
            self.switcher_entries.len()
        ));
        self.clear_thumb_preview();
        // The pick first, then the overlay goes: hiding a focused switcher would hand the
        // foreground back to the window it was opened over.
        if let Some(hwnd) = target {
            hotkey::unlock_foreground();
            taskbar::switch_to(hwnd);
        }
        self.hide_popout(PopoutId::Switcher, event_loop);
    }

    fn open_desks_overview(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            return;
        }
        self.task_nav = None;
        if self.desks_overview_open {
            self.hide_popout(PopoutId::DesksOverview, event_loop);
            return;
        }
        self.schedule_start_dismiss();
        self.sync_desk_pins();
        self.desks_entries = switcher::entries_all_desks(&self.our_hwnds()).into();
        self.desks_overview_open = true;
        self.show_popout(PopoutId::DesksOverview, event_loop);
        if !self.popout_visible(PopoutId::DesksOverview) {
            self.desks_overview_open = false;
        }
    }

    fn run_execute(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        self.run_history.retain(|entry| !entry.eq_ignore_ascii_case(line));
        self.run_history.insert(0, line.to_string());
        self.run_history.truncate(RUN_HISTORY_MAX);
        save_run_history(&self.run_history);
        taskbar::open_uri(line);
    }

    fn toggle_quick_settings(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            if self.create_failed {
                logutil::error("Win+A ignored: windows were never created");
                return;
            }
            logutil::info("Win+A queued until winit resumed");
            return;
        }
        self.task_nav = None;
        self.schedule_start_dismiss();
        self.volume_osd_until = None;
        if self.popout_visible(PopoutId::Volume) && self.quick_settings {
            logutil::info("ui Win+A -> hide quick settings");
            self.hide_popout(PopoutId::Volume, event_loop);
            return;
        }
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
        ] {
            if self.popout_visible(id) {
                self.hide_popout(id, event_loop);
            }
        }
        self.quick_settings = true;
        self.volume_state = audio::probe();
        self.status = status::probe();
        self.brightness = status::read_brightness();
        logutil::info("ui Win+A -> show quick settings");
        if self.popout_visible(PopoutId::Volume) {
            let _ = self.lock_popout_geom(PopoutId::Volume);
            self.redraw_popout(PopoutId::Volume, event_loop);
            if let Some(pop) = self.popout(PopoutId::Volume) {
                if let Some(hwnd) = pop.surface.hwnd() {
                    unsafe {
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                pop.surface.window().focus_window();
            }
        } else {
            self.show_popout(PopoutId::Volume, event_loop);
        }
    }

    fn activate_task_number(
        &mut self,
        event_loop: &ActiveEventLoop,
        index: u8,
        mods: TaskMods,
    ) {
        let skip = self.bar_skip_hwnds();
        let tasks = taskbar::list_tasks(&skip);
        let pins = self.displayed_pins();
        let slots = self.merge_slots_for_settings(&pins, &tasks);
        let Some(slot) = slots.get(usize::from(index)) else {
            return;
        };
        let hwnd = slot.hwnd;
        let exe = slot.exe.clone();
        let title = slot.title.clone();
        let pinned = slot.pinned;
        let running = slot.running;
        let group_hwnds = slot.group_hwnds.clone();
        let group_paths: Vec<&str> = group_hwnds.iter().map(|_| exe.as_str()).collect();
        self.hide_all_popouts(event_loop);
        if mods.alt {
            self.apply_bar_cmd(
                event_loop,
                BarCmd::OpenTaskMenu {
                    hwnd,
                    path: exe,
                    title,
                    pinned,
                },
            );
            return;
        }
        let focus = if running && hwnd != 0 {
            BarCmd::Activate(hwnd)
        } else if !exe.is_empty() {
            BarCmd::LaunchExe(exe.clone())
        } else {
            BarCmd::None
        };
        let cmd = match bar_logic::task_primary_modifier(mods.ctrl, mods.shift, !exe.is_empty()) {
            bar_logic::TaskPrimaryModifier::NewInstance => BarCmd::LaunchExe(exe),
            bar_logic::TaskPrimaryModifier::RunAsAdmin => BarCmd::RunAs(exe),
            bar_logic::TaskPrimaryModifier::CycleWindows => bar_logic::next_same_app_window(
                &group_hwnds,
                &group_paths,
                hwnd,
            )
            .map(BarCmd::Activate)
            .unwrap_or(focus),
            bar_logic::TaskPrimaryModifier::Focus => focus,
        };
        self.apply_bar_cmd(event_loop, cmd);
    }

    fn task_slots(&mut self) -> Vec<BarSlot> {
        let skip = self.bar_skip_hwnds();
        let tasks = taskbar::list_tasks(&skip);
        let pins = self.displayed_pins();
        self.merge_slots_for_settings(&pins, &tasks)
    }

    fn resolve_combine_mode(&self, never_count: usize) -> CombineButtons {
        match self.settings.combine_buttons {
            CombineButtons::WhenFull
                if bar_logic::should_combine_when_full(never_count, self.seat_slot_capacity) =>
            {
                CombineButtons::Always
            }
            CombineButtons::WhenFull => CombineButtons::Never,
            other => other,
        }
    }

    fn merge_slots_for_settings(&mut self, pins: &[Pin], tasks: &[TaskEntry]) -> Vec<BarSlot> {
        let fg = self.last_app_hwnd.unwrap_or(0);
        let never = merge_bar_slots(
            pins,
            tasks,
            &mut self.hwnd_order,
            &mut self.hwnd_order_seq,
            CombineButtons::Never,
            fg,
        );
        let mode = self.resolve_combine_mode(never.len());
        if mode == CombineButtons::Never {
            never
        } else {
            merge_bar_slots(
                pins,
                tasks,
                &mut self.hwnd_order,
                &mut self.hwnd_order_seq,
                CombineButtons::Always,
                fg,
            )
        }
    }

    fn on_task_nav(&mut self, event_loop: &ActiveEventLoop, nav: TaskNav) {
        let len = self.task_slots().len();
        match nav {
            TaskNav::Cancel => self.task_nav = None,
            TaskNav::Advance | TaskNav::Move(_) if len == 0 => self.task_nav = None,
            TaskNav::Advance => {
                self.task_nav = Some(match self.task_nav {
                    Some(index) => (index + 1) % len,
                    None => 0,
                });
            }
            TaskNav::Move(delta) => {
                let current = self.task_nav.unwrap_or(0) as i32;
                let next = (current + i32::from(delta)).rem_euclid(len as i32) as usize;
                self.task_nav = Some(next);
            }
            TaskNav::Activate => {
                if let Some(index) = self.task_nav.take() {
                    if let Ok(index) = u8::try_from(index) {
                        self.activate_task_number(event_loop, index, TaskMods::default());
                    }
                }
            }
            TaskNav::Menu => {
                if let Some(index) = self.task_nav.take() {
                    if let Ok(index) = u8::try_from(index) {
                        self.activate_task_number(
                            event_loop,
                            index,
                            TaskMods {
                                alt: true,
                                ..TaskMods::default()
                            },
                        );
                    }
                }
            }
        }
        self.request_bar_redraw();
    }

    fn toggle_overflow_panel(&mut self, panel: OverflowPanel, event_loop: &ActiveEventLoop) {
        let open = self.popout_visible(PopoutId::Overflow);
        if open && self.overflow_panel == panel {
            self.hide_popout(PopoutId::Overflow, event_loop);
            return;
        }
        self.overflow_panel = panel;
        if panel == OverflowPanel::Tray {
            self.prepare_tray_overflow_size();
        }
        if !open {
            self.show_popout(PopoutId::Overflow, event_loop);
        }
    }

    fn prepare_tray_overflow_size(&mut self) {
        self.tray_icons = tray::list_notify_icons();
        self.last_tray_refresh = Instant::now();
        let corner = &self.settings.corner_tray;
        let n = self
            .tray_icons
            .iter()
            .filter(|icon| {
                !icon.shown_on_taskbar() && !corner.iter().any(|key| key == &icon.pin_key())
            })
            .count();
        let (want_w, want_h) = tray_overflow_content_size(n);
        let pad = f32::from(chrome::PAD_PANEL) * 2.0;
        let (min_w, min_h, max_w, max_h) = self.popout_fit_limits(PopoutId::Overflow);
        let (width, height) =
            bar_logic::fitted_popout_dip(want_w, want_h, pad, min_w, min_h, max_w, max_h);
        if let Some(pop) = self.overflow.as_mut() {
            pop.width_dip = width;
            pop.height_dip = height;
        }
    }

    fn toggle_popout(&mut self, id: PopoutId, event_loop: &ActiveEventLoop) {
        if self.popout_visible(id) {
            self.hide_popout(id, event_loop);
            return;
        }
        match id {
            PopoutId::Wifi => {
                self.wifi_opened_at = Some(Instant::now());
                self.apply_wifi_snapshot(status::list_wifi());
            }
            PopoutId::Overflow => {
                self.tray_icons = tray::list_notify_icons();
            }
            PopoutId::Volume => {
                self.volume_state = audio::probe();
            }
            PopoutId::Bluetooth => self.prepare_bt_popout(),
            PopoutId::Calendar => {
                self.toast_remove_denied = false;
                self.refresh_toasts();
            }
            _ => {}
        }
        self.show_popout(id, event_loop);
    }

    fn refresh_toasts(&mut self) {
        let snapshot = notifications::list_toasts();
        self.toast_access = snapshot.access;
        self.toast_entries = snapshot.entries;
        if let Some(pop) = self.popout(PopoutId::Calendar) {
            pop.surface.window().request_redraw();
        }
    }

    fn note_toast_removal(&mut self, outcome: RemoveOutcome) {
        self.toast_remove_denied = outcome == RemoveOutcome::Denied;
        self.refresh_toasts();
        logutil::info(&format!(
            "notifications: after {outcome:?} list={} access={:?}",
            self.toast_entries.len(),
            self.toast_access
        ));
    }

    fn show_popout(&mut self, id: PopoutId, event_loop: &ActiveEventLoop) {
        self.present_popout(id, true, event_loop);
    }

    /// Paint a parked popout until its fitted size stops changing. `false` when it was
    /// hidden meanwhile or the buffer holds no settled frame.
    fn paint_parked_popout(&mut self, id: PopoutId, event_loop: &ActiveEventLoop) -> bool {
        for _ in 0..PARKED_FIT_PASSES {
            let before = self
                .popout(id)
                .map(|pop| (pop.width_dip, pop.height_dip));
            self.redraw_popout(id, event_loop);
            let Some(pop) = self.popout(id).filter(|pop| pop.visible) else {
                return false;
            };
            if before == Some((pop.width_dip, pop.height_dip)) {
                return pop.surface.painted;
            }
            // A floating window centres for its fitted size, not the one it started with.
            if let Some(pop) = self.popout_mut(id).filter(|pop| pop.anchor == PopoutAnchor::Free) {
                pop.placed = false;
            }
            let _ = self.lock_popout_geom(id);
            place_popout_offscreen(self.popout(id));
            self.sync_popout_surface(id);
        }
        false
    }

    /// Back from the off-screen park to the locked rect. The buffer already holds the
    /// frame for this size, so a settled popout needs no on-screen repaint.
    fn reveal_popout(&mut self, id: PopoutId, settled: bool) {
        if let Some(pop) = self.popout_mut(id) {
            pop.surface.hold_offscreen = false;
        }
        if settled {
            // Let DWM pick up the swapped frame before the uncloak shows the surface.
            unsafe {
                let _ = DwmFlush();
            }
        }
        place_popout_hidden(self.popout(id));
        if !settled {
            if let Some(pop) = self.popout(id) {
                pop.surface.window().request_redraw();
            }
        }
    }

    fn present_popout(&mut self, id: PopoutId, take_focus: bool, event_loop: &ActiveEventLoop) {
        if self.popout(id).is_some_and(|pop| pop.app_window) {
            self.forget_tasks();
            self.request_bar_redraw();
        }
        if id == PopoutId::TaskMenu && self.task_menu_target.is_none() {
            // Nothing to list — an empty panel would only flash.
            logutil::info("ui show TaskMenu skipped: no target");
            return;
        }
        // A balloon toast comes on its own — it closes nothing the user has open.
        if id != PopoutId::Balloon {
            self.hide_other_popouts(id, event_loop);
        }
        if id == PopoutId::Start {
            self.focus_search = true;
            self.query.clear();
            self.selected = 0;
        }
        {
            let Some(pop) = self.popout_mut(id) else {
                logutil::error(&format!("show_popout: missing {:?}", id));
                return;
            };
            pop.visible = true;
            pop.arm_focus_grace();
            // `run_and_swap` must not snap the window back on-screen before it has a frame.
            pop.surface.hold_offscreen = true;
        }
        if id == PopoutId::Start {
            // Dismiss before reveal / FG grab — closing SearchHost steals foreground.
            self.schedule_start_dismiss();
        }
        let locked = self.lock_popout_geom(id);
        // Become visible off-screen, paint there, then reveal once at the real rect —
        // avoids the white DWM/GDI erase frame of set_visible on an empty buffer.
        place_popout_offscreen(self.popout(id));
        self.sync_popout_surface(id);
        if let Some(pop) = self.popout(id) {
            let window = pop.surface.window();
            window.set_window_level(if pop.app_window { WindowLevel::Normal } else { WindowLevel::AlwaysOnTop });
            window.set_visible(true);
        }
        let settled = self.paint_parked_popout(id, event_loop);
        if !self.popout_visible(id) {
            // The first frame closed it (Esc, a command) — nothing to reveal.
            if let Some(pop) = self.popout_mut(id) {
                pop.surface.hold_offscreen = false;
            }
            return;
        }
        self.reveal_popout(id, settled);
        if take_focus {
            self.activate_popout_foreground(id);
        }
        if let (Some((.., scale)), Some(pop)) = (locked, self.popout(id)) {
            if let (Some(pos), Some(size)) = (pop.surface.locked_pos, pop.surface.locked_size) {
                logutil::info(&format!(
                    "ui show {:?} pos=({},{}) size={}x{} scale={scale:.2} settled={settled} reveal=uncloak",
                    id, pos.x, pos.y, size.width, size.height
                ));
            }
        }
        if !self.popout(id).is_some_and(|pop| {
            matches!(pop.anchor, PopoutAnchor::Free | PopoutAnchor::WorkArea)
        }) {
            self.ensure_auto_hide_revealed();
        }
        if let Some(bar) = self.bar.as_ref() {
            bar.window().request_redraw();
        }
    }

    fn hide_popout(&mut self, id: PopoutId, event_loop: &ActiveEventLoop) {
        if self.popout(id).is_some_and(|pop| pop.app_window) {
            self.forget_tasks();
            self.request_bar_redraw();
        }
        // The Files host lives for its Files windows: one closed, the next becomes active;
        // the last one closed ends the process.
        if self.files_host && id == PopoutId::Files {
            // Gone from the screen at once, whatever the rest takes.
            if let Some(pop) = self.popout(PopoutId::Files) {
                pop.surface.window().set_visible(false);
            }
            if let Some(mut slot) = self.files_others.pop() {
                self.files_track(None);
                self.save_popout_sizes();
                self.files_swap(&mut slot);
                if let Some(mut closed) = slot.win.take() {
                    if let Some(hwnd) = closed.surface.hwnd() {
                        crate::files_shellwindow::forget(hwnd.0 as isize);
                    }
                    logutil::info("files host: window closing — GL objects");
                    closed.surface.destroy();
                }
                logutil::info(&format!("files host: window closed, {} left", self.files_others.len() + 1));
                return;
            }
            logutil::info("files host: window closed — exit");
            arm_files_exit_watchdog();
            event_loop.exit();
            return;
        }
        if id == PopoutId::Display || (id == PopoutId::SysPage && self.sys_page == SysPage::Display) {
            self.display_revert();
        }
        if id == PopoutId::Personalize || (id == PopoutId::SysPage && self.sys_page == SysPage::Personalize) {
            self.close_wallpaper_picker();
        }
        if id == PopoutId::SysPage && self.sys_page == SysPage::Fonts {
            self.fonts_drop_previews();
        }
        self.save_popout_sizes();
        if let Some(pop) = self.popout_mut(id) {
            pop.visible = false;
            pop.saw_focus = false;
            pop.placed = false;
            pop.surface.hold_offscreen = false;
            pop.surface.window().set_visible(false);
            // Hidden mid-park: no stale cloak for a show that skips `present_popout`.
            if let Some(hwnd) = pop.surface.hwnd() {
                set_popout_cloak(hwnd, false);
            }
            // A hidden flyout keeps no full-size frame buffers: its surface goes to 1×1 (the
            // next show locks the real size before the first paint). App windows keep theirs
            // — their size is the user's.
            // Not on the legacy GL driver: resizing one window of the shared context there
            // blanked the bar for a frame on every flyout close (captured frame by frame).
            if !pop.app_window && !LEGACY_GL_FRAME.load(std::sync::atomic::Ordering::Relaxed) {
                let tiny = PhysicalSize::new(1u32, 1u32);
                pop.surface.locked_size = Some(tiny);
                let window = pop.surface.window();
                window.set_min_inner_size(None::<PhysicalSize<u32>>);
                window.set_max_inner_size(None::<PhysicalSize<u32>>);
                let _ = window.request_inner_size(tiny);
                pop.surface.resize(tiny);
            }
            // Flyouts with nothing of theirs outside the context (Start's icon atlas, the
            // switcher's thumbnails are kept by the shell) start over next time.
            if flyout_resets(id) {
                let atlas = pop.surface.reset_egui(event_loop);
                logutil::info(&format!("ui {id:?} hidden: egui reset (font atlas {}x{})", atlas[0], atlas[1]));
            }
        }
        if id == PopoutId::Overflow && flyout_resets(id) {
            // Its tray icons were textures of the context just dropped.
            self.overflow_textures.clear();
        }
        if id == PopoutId::Wifi {
            self.wifi_opened_at = None;
        }
        if id == PopoutId::Volume {
            self.volume_osd_until = None;
            self.quick_settings = false;
        }
        if id == PopoutId::TaskMenu {
            self.task_menu_target = None;
        }
        if id == PopoutId::Overflow {
            tray::set_panel_icon_rects(Vec::new());
        }
        if id == PopoutId::Switcher {
            self.switcher_open = false;
            self.switcher_thumbs.clear();
        }
        if id == PopoutId::DesksOverview {
            self.desks_overview_open = false;
        }
        event_loop.set_control_flow(self.wait_flow());
        if let Some(bar) = self.bar.as_ref() {
            bar.window().request_redraw();
        }
        logutil::info(&format!("ui hide {:?}", id));
    }

    /// Every flyout; the floating windows (Files, Personalize, Display, Control Panel) stay.
    fn hide_all_popouts(&mut self, event_loop: &ActiveEventLoop) {
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
        ] {
            if self.popout_visible(id) {
                self.hide_popout(id, event_loop);
            }
        }
    }

    fn lock_popout_geom(&mut self, id: PopoutId) -> Option<(i32, i32, i32, i32, f32)> {
        self.lock_popout_geom_follow(id, true)
    }

    fn lock_popout_geom_follow(
        &mut self,
        id: PopoutId,
        follow_cursor: bool,
    ) -> Option<(i32, i32, i32, i32, f32)> {
        let (width_dip, height_dip, anchor) = {
            let pop = self.popout(id)?;
            (pop.width_dip, pop.height_dip, pop.anchor)
        };
        if anchor == PopoutAnchor::Free {
            return self.lock_free_popout_geom(id);
        }
        if anchor == PopoutAnchor::WorkArea {
            return self.lock_work_area_popout_geom(id);
        }
        let (x, y, width, height, scale) = if matches!(
            id,
            PopoutId::Settings | PopoutId::WinX | PopoutId::TaskMenu
        ) {
            popout_rect_on_bar(
                width_dip,
                height_dip,
                self.settings.edge,
                self.settings.bar_on_cursor_monitor,
                follow_cursor,
            )?
        } else if id == PopoutId::Overflow {
            popout_rect_at_overflow_chip(
                width_dip,
                height_dip,
                self.settings.edge,
                self.settings.bar_on_cursor_monitor,
                self.overflow_chip_screen,
            )?
        } else {
            popout_rect(
                width_dip,
                height_dip,
                anchor,
                self.settings.edge,
                self.settings.bar_on_cursor_monitor,
            )?
        };
        let pop = self.popout_mut(id)?;
        pop.surface.set_locked_geom(
            PhysicalPosition::new(x, y),
            PhysicalSize::new(width as u32, height as u32),
        );
        pop.surface.enforce_locked_geom();
        Some((x, y, width, height, scale))
    }

    /// Overlay: the monitor of the bar less the bar strip, whatever the system work area is.
    fn lock_work_area_popout_geom(&mut self, id: PopoutId) -> Option<(i32, i32, i32, i32, f32)> {
        let (.., scale, monitor, bar) = bar_geom(&self.settings)?;
        let mut area = monitor;
        match self.settings.edge {
            BarEdge::Bottom => area.bottom = area.bottom.min(bar.top),
            BarEdge::Top => area.top = area.top.max(bar.bottom),
            BarEdge::Left => area.left = area.left.max(bar.right),
            BarEdge::Right => area.right = area.right.min(bar.left),
        }
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        if width <= 0 || height <= 0 {
            return None;
        }
        let pop = self.popout_mut(id)?;
        pop.width_dip = width as f32 / scale;
        pop.height_dip = height as f32 / scale;
        pop.surface.set_locked_geom(
            PhysicalPosition::new(area.left, area.top),
            PhysicalSize::new(width as u32, height as u32),
        );
        pop.surface.enforce_locked_geom();
        Some((area.left, area.top, width, height, scale))
    }

    /// Floating window: centred once per showing, afterwards only its size follows the
    /// content / monitor scale — the position is the user's.
    fn lock_free_popout_geom(&mut self, id: PopoutId) -> Option<(i32, i32, i32, i32, f32)> {
        let pop = self.popout_mut(id)?;
        let placed = pop.surface.locked_pos.filter(|_| pop.placed);
        let (x, y, mut width, mut height, scale) =
            free_popout_rect(pop.width_dip, pop.height_dip, placed.map(|pos| (pos.x, pos.y)))?;
        // A window the user sizes keeps its pixels once placed (M2): the system rescales
        // it across monitors, and a relock in the middle of a drag must not fight the drag.
        if let (true, Some(_), Some(size)) =
            (pop.surface.user_sized, placed, pop.surface.locked_size)
        {
            width = size.width as i32;
            height = size.height as i32;
        }
        pop.surface.set_locked_geom(
            PhysicalPosition::new(x, y),
            PhysicalSize::new(width as u32, height as u32),
        );
        pop.surface.enforce_locked_geom();
        if placed.is_none() {
            pop.placed = true;
            // Parked for a paint: `reveal_popout` moves it, not this relock.
            if pop.visible && !pop.surface.hold_offscreen {
                place_popout_hidden(Some(pop));
            }
            logutil::info(&format!(
                "ui show Free {:?} centered at ({x},{y}) size={width}x{height}",
                id
            ));
        }
        Some((x, y, width, height, scale))
    }

    fn popout_fit_limits(&self, id: PopoutId) -> (f32, f32, f32, f32) {
        match id {
            PopoutId::Volume => {
                if self.quick_settings {
                    (280.0, 200.0, 360.0, 480.0)
                } else {
                    (220.0, 64.0, VOLUME_WIDTH_DIP, VOLUME_HEIGHT_DIP)
                }
            }
            PopoutId::TaskMenu => (220.0, 96.0, 480.0, 560.0),
            PopoutId::Wifi => (280.0, 160.0, WIFI_WIDTH_DIP, WIFI_HEIGHT_DIP),
            PopoutId::Bluetooth => (280.0, 120.0, BT_WIDTH_DIP, BT_HEIGHT_DIP),
            PopoutId::Overflow => (
                bar_logic::TRAY_OVERFLOW_MIN_CONTENT_WIDTH + 40.0,
                120.0,
                OVERFLOW_MAX_WIDTH_DIP,
                OVERFLOW_MAX_HEIGHT_DIP,
            ),
            PopoutId::Settings => (
                SETTINGS_WIDTH_DIP,
                120.0,
                SETTINGS_WIDTH_DIP,
                SETTINGS_HEIGHT_DIP,
            ),
            PopoutId::WinX => (240.0, 120.0, WINX_WIDTH_DIP, WINX_HEIGHT_DIP),
            PopoutId::Calendar => (
                CALENDAR_WIDTH_DIP,
                420.0,
                CALENDAR_WIDTH_DIP,
                CALENDAR_MAX_HEIGHT_DIP,
            ),
            PopoutId::Language => (
                LANGUAGE_WIDTH_DIP,
                120.0,
                LANGUAGE_WIDTH_DIP,
                LANGUAGE_HEIGHT_DIP,
            ),
            PopoutId::Battery => (
                BATTERY_WIDTH_DIP,
                96.0,
                BATTERY_WIDTH_DIP,
                BATTERY_HEIGHT_DIP,
            ),
            // User-resizable (M2): the bounds of the drag and of a saved size.
            // App windows: no upper bound — a snap layout or a whole screen may want any size.
            PopoutId::Files => (420.0, 320.0, 8000.0, 8000.0),
            PopoutId::Personalize => (440.0, 360.0, 8000.0, 8000.0),
            PopoutId::ControlPanel => (360.0, 320.0, 8000.0, 8000.0),
            PopoutId::Run => (RUN_WIDTH_DIP, RUN_HEIGHT_DIP, RUN_WIDTH_DIP, RUN_HEIGHT_DIP),
            PopoutId::OpenWith => (OPEN_WITH_WIDTH_DIP, 200.0, OPEN_WITH_WIDTH_DIP, OPEN_WITH_HEIGHT_DIP),
            PopoutId::ClipHistory => (CLIP_WIDTH_DIP, 160.0, CLIP_WIDTH_DIP, CLIP_HEIGHT_DIP),
            PopoutId::Balloon => (BALLOON_WIDTH_DIP, 72.0, BALLOON_WIDTH_DIP, BALLOON_HEIGHT_DIP),
            PopoutId::Switcher => (
                SWITCHER_WIDTH_DIP,
                SWITCHER_HEIGHT_DIP,
                SWITCHER_WIDTH_DIP,
                SWITCHER_HEIGHT_DIP,
            ),
            PopoutId::DesksOverview => (
                DESKS_OVERVIEW_WIDTH_DIP,
                DESKS_OVERVIEW_HEIGHT_DIP,
                DESKS_OVERVIEW_WIDTH_DIP,
                DESKS_OVERVIEW_HEIGHT_DIP,
            ),
            PopoutId::Display => (
                DISPLAY_WIDTH_DIP,
                240.0,
                DISPLAY_WIDTH_DIP,
                DISPLAY_HEIGHT_DIP,
            ),
            PopoutId::Update => (
                UPDATE_WIDTH_DIP,
                200.0,
                UPDATE_WIDTH_DIP,
                UPDATE_HEIGHT_DIP,
            ),
            PopoutId::SysPage => (560.0, 420.0, 8000.0, 8000.0),
            PopoutId::Start => {
                let w = bar_logic::launcher_flyout_width(bar_logic::LAUNCHER_FOLDER_DIP);
                (w, 400.0, 720.0, MENU_HEIGHT_DIP)
            }
        }
    }

    fn fit_popout_to_content(&mut self, id: PopoutId, content: Vec2) {
        // The user's size, not the content's (M2).
        if user_resizable(id) || (content.x <= 1.0 && content.y <= 1.0) {
            return;
        }
        // The overlay is the work area, whatever it holds.
        if self.popout(id).is_some_and(|pop| pop.anchor == PopoutAnchor::WorkArea) {
            return;
        }
        let pad = f32::from(chrome::PAD_PANEL) * 2.0;
        // A floating window has no top margin — its title bar starts at the window edge.
        let content_h = if self.popout(id).is_some_and(|pop| pop.anchor == PopoutAnchor::Free) {
            content.y - f32::from(chrome::PAD_PANEL)
        } else {
            content.y
        };
        let (min_w, min_h, max_w, max_h) = self.popout_fit_limits(id);
        let (width, fitted_h) =
            bar_logic::fitted_popout_dip(content.x, content_h, pad, min_w, min_h, max_w, max_h);
        let height = if id == PopoutId::Start {
            MENU_HEIGHT_DIP
        } else {
            fitted_h
        };
        let Some(pop) = self.popout_mut(id) else {
            return;
        };
        if (pop.width_dip - width).abs() < 2.0 && (pop.height_dip - height).abs() < 2.0 {
            return;
        }
        pop.width_dip = width;
        pop.height_dip = height;
        if pop.surface.hold_offscreen {
            // `paint_parked_popout` relocks and repaints for the new size.
            return;
        }
        // On screen: resizing under a stale buffer shows the clear colour. Park, then
        // the redraw below paints the new size off-screen and reveals it once.
        let park = pop.visible && pop.anchor != PopoutAnchor::Free;
        if park {
            pop.surface.hold_offscreen = true;
            place_popout_offscreen(Some(&*pop));
        }
        let _ = self.lock_popout_geom(id);
        if park {
            place_popout_offscreen(self.popout(id));
            self.sync_popout_surface(id);
        }
        if let Some(pop) = self.popout(id) {
            pop.surface.window().request_redraw();
        }
    }

    fn apply_wifi_snapshot(&mut self, snap: status::WifiSnapshot) {
        self.wifi_networks = snap.networks;
        self.wifi_error = snap.error;
        self.wifi_radio_on = snap.radio_on;
        self.wifi_hardware_on = snap.hardware_on;
        self.wifi_connected_ssid = snap.connected_ssid;
        self.last_wifi_refresh = Instant::now();
        self.status.wifi_connected = self.wifi_connected_ssid.is_some();
        self.status.wifi_ssid = self.wifi_connected_ssid.clone();
        self.status.wifi_radio_on = snap.radio_on && snap.hardware_on;
    }

    fn place_bar(&mut self) {
        let Some((x, y, width, height, scale, monitor, bar_rect)) = bar_geom(&self.settings) else {
            logutil::error("place_bar: monitor rect failed");
            return;
        };
        let overflow = (bar_logic::wave_overflow_dip(chrome::tile_size(), chrome::bar_height())
            * scale)
            .round() as i32;
        let edge = match self.settings.edge {
            BarEdge::Bottom => bar_logic::DockEdge::Bottom,
            BarEdge::Top => bar_logic::DockEdge::Top,
            BarEdge::Left => bar_logic::DockEdge::Left,
            BarEdge::Right => bar_logic::DockEdge::Right,
        };
        let (x, y, width, height) =
            bar_logic::expand_bar_inward(x, y, width, height, overflow, edge);
        let (x, y, width, height) =
            if self.settings.auto_hide && !self.auto_hide_revealed {
                let peek = (bar_logic::AUTO_HIDE_PEEK_DIP * scale).round() as i32;
                bar_logic::tuck_bar_outward(x, y, width, height, peek, edge)
            } else {
                (x, y, width, height)
        };
        let geom = (x, y, width, height);
        let size = PhysicalSize::new(width as u32, height as u32);
        let pos = PhysicalPosition::new(x, y);
        let (geom_stable, bar_hwnd) = {
            let Some(bar) = self.bar.as_mut() else {
                return;
            };
            bar.set_locked_geom(pos, size);
            let bar_hwnd = bar.hwnd();
            let window = bar.window();
            window.set_resizable(false);
            window.set_min_inner_size(Some(size));
            window.set_max_inner_size(Some(size));
            let geom_stable = self.last_bar_geom == Some(geom) && window.inner_size() == size;
            if !geom_stable {
                self.last_bar_geom = Some(geom);
                if window.inner_size() != size {
                    let _ = window.request_inner_size(size);
                }
                window.set_outer_position(pos);
                window.set_window_level(WindowLevel::AlwaysOnTop);
                window.set_visible(true);
                if let Some(hwnd) = bar_hwnd {
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            x,
                            y,
                            width,
                            height,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                    // Topmost again: back under a full-screen window, if one is in front.
                    crate::fullscreen::changed();
                }
            }
            (geom_stable, bar_hwnd)
        };
        if geom_stable {
            // Quiet path: no SPI / AppBar / desktop reclaim / ABS nudge on a timer.
            // Those caused periodic bar + window flashes. Geom-change path still does them.
            const RECONCILE: Duration = Duration::from_secs(120);
            if self.last_work_area_reconcile.elapsed() >= RECONCILE {
                self.last_work_area_reconcile = Instant::now();
                // Only hide if Explorer taskbar became visible again (no ABS nudge if already hid).
                crate::explorer_bar::sync_with_setting(self.settings.hide_native_taskbar);
                // ShellHost re-hide lives in `tick_foreground` (SHELLHOST_REHIDE).
                self.publish_bar_click_through(overflow);
            }
            return;
        }
        logutil::info(&format!(
            "ui bar pos=({x},{y}) size={width}x{height} scale={scale:.2} edge={:?} auto_hide={} revealed={} SPI_SETWORKAREA",
            self.settings.edge,
            self.settings.auto_hide,
            self.auto_hide_revealed,
        ));
        // «Плаваючий острів»: reserve the island's margin on its inner side too, so maximized
        // windows stop that far short of it rather than touching it.
        let gap = (chrome::bar_island_margin() * scale).round() as i32;
        let mut reserve = bar_rect;
        match self.settings.edge {
            BarEdge::Bottom => reserve.top -= gap,
            BarEdge::Top => reserve.bottom += gap,
            BarEdge::Left => reserve.right += gap,
            BarEdge::Right => reserve.left -= gap,
        }
        work_area::apply_for_bar_mode(
            bar_hwnd,
            monitor,
            reserve,
            self.settings.edge,
            self.settings.auto_hide,
        );
        self.last_work_area_reconcile = Instant::now();
        self.place_extra_bars_geom();
        self.publish_bar_click_through(overflow);
        crate::desktop::sync();
    }

    fn publish_bar_click_through(&self, overflow_px: i32) {
        let mut hwnds = Vec::new();
        if let Some(hwnd) = self.bar.as_ref().and_then(GlowSurface::hwnd) {
            hwnds.push(hwnd.0 as isize);
        }
        for bar in &self.extra_bars {
            if let Some(hwnd) = bar.hwnd() {
                hwnds.push(hwnd.0 as isize);
            }
        }
        set_bar_click_through(self.settings.edge, overflow_px, &hwnds);
    }

    fn secondary_monitors(&self) -> Vec<RECT> {
        let Some((_, _, _, _, _, primary, _)) = bar_geom(&self.settings) else {
            return Vec::new();
        };
        work_area::list_monitor_rects()
            .into_iter()
            .filter(|monitor| !work_area::same_monitor_rect(*monitor, primary))
            .collect()
    }

    fn sync_extra_bars(&mut self, event_loop: &ActiveEventLoop) {
        self.need_sync_extra_bars = false;
        if !self.settings.show_on_all_displays {
            for bar in self.extra_bars.drain(..) {
                if let Some(hwnd) = bar.hwnd() {
                    work_area::unregister_appbar(hwnd);
                }
            }
            return;
        }
        let others = self.secondary_monitors();
        while self.extra_bars.len() > others.len() {
            if let Some(bar) = self.extra_bars.pop() {
                if let Some(hwnd) = bar.hwnd() {
                    work_area::unregister_appbar(hwnd);
                }
            }
        }
        while self.extra_bars.len() < others.len() {
            let attrs = WindowAttributes::default()
                .with_title("LiteShellBar")
                .with_inner_size(LogicalSize::new(800.0, chrome::bar_height()))
                .with_resizable(false)
                .with_decorations(false)
                .with_visible(false)
                .with_window_level(WindowLevel::AlwaysOnTop)
                .with_skip_taskbar(true)
                .with_transparent(true)
                .with_corner_preference(CornerPreference::DoNotRound);
            match GlowSurface::new(event_loop, attrs, self.proxy.clone()) {
                Ok(bar) => {
                    if let Some(hwnd) = bar.hwnd() {
                        suppress_window_flash(hwnd);
                        install_frameless_wnd_proc(hwnd);
                    }
                    chrome::apply(&bar.egui_glow.egui_ctx);
                    self.extra_bars.push(bar);
                }
                Err(err) => {
                    logutil::error(&format!("secondary bar create failed: {err}"));
                    break;
                }
            }
        }
        logutil::info(&format!(
            "secondary bars={} monitors={}",
            self.extra_bars.len(),
            others.len()
        ));
        self.place_extra_bars_geom();
    }

    fn place_extra_bars_geom(&mut self) {
        if self.extra_bars.is_empty() {
            return;
        }
        let others = self.secondary_monitors();
        let auto_hide = self.settings.auto_hide;
        let revealed = self.auto_hide_revealed;
        let edge_setting = self.settings.edge;
        for (bar, monitor) in self.extra_bars.iter_mut().zip(others.iter()) {
            let Some((x, y, width, height, scale, monitor_rect, bar_rect)) =
                bar_geom_on_monitor(*monitor, &self.settings)
            else {
                continue;
            };
            let overflow =
                (bar_logic::wave_overflow_dip(chrome::tile_size(), chrome::bar_height())
                    * scale)
                    .round() as i32;
            let edge = match edge_setting {
                BarEdge::Bottom => bar_logic::DockEdge::Bottom,
                BarEdge::Top => bar_logic::DockEdge::Top,
                BarEdge::Left => bar_logic::DockEdge::Left,
                BarEdge::Right => bar_logic::DockEdge::Right,
            };
            let (x, y, width, height) =
                bar_logic::expand_bar_inward(x, y, width, height, overflow, edge);
            let (x, y, width, height) = if auto_hide && !revealed {
                let peek = (bar_logic::AUTO_HIDE_PEEK_DIP * scale).round() as i32;
                bar_logic::tuck_bar_outward(x, y, width, height, peek, edge)
            } else {
                (x, y, width, height)
            };
            let size = PhysicalSize::new(width as u32, height as u32);
            let pos = PhysicalPosition::new(x, y);
            bar.set_locked_geom(pos, size);
            let window = bar.window();
            window.set_resizable(false);
            window.set_min_inner_size(Some(size));
            window.set_max_inner_size(Some(size));
            if window.inner_size() != size {
                let _ = window.request_inner_size(size);
            }
            window.set_outer_position(pos);
            window.set_window_level(WindowLevel::AlwaysOnTop);
            window.set_visible(true);
            if let Some(hwnd) = bar.hwnd() {
        unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        x,
                        y,
                        width,
                        height,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                crate::fullscreen::changed();
            }
            work_area::apply_for_bar_mode(
                bar.hwnd(),
                monitor_rect,
                bar_rect,
                edge_setting,
                auto_hide,
            );
        }
    }

    fn launch(&mut self, item: &StartItem, event_loop: &ActiveEventLoop) {
        taskbar::open_uri(&item.lnk_path.to_string_lossy());
        self.hide_all_popouts(event_loop);
    }

    fn apply_volume_percent(&mut self, percent: u8, from_wheel: bool, event_loop: &ActiveEventLoop) {
        if self.volume_state.muted && percent > 0 {
            let _ = audio::set_mute(false);
        }
        self.volume_state = audio::set_percent(percent);
        let pinned = self.popout_visible(PopoutId::Volume)
            && self.volume_osd_until.is_none()
            && !self.quick_settings;
        if !pinned {
            self.volume_osd_until = Some(Instant::now() + VOLUME_OSD_HOLD);
            self.quick_settings = false;
            if self.popout_visible(PopoutId::Volume) {
                if let Some(pop) = self.popout(PopoutId::Volume) {
                    pop.surface.window().request_redraw();
                }
            } else if from_wheel {
                self.present_popout(PopoutId::Volume, false, event_loop);
            }
        } else if let Some(pop) = self.popout(PopoutId::Volume) {
            pop.surface.window().request_redraw();
        }
        self.request_bar_redraw();
    }

    fn tick_volume_osd(&mut self, event_loop: &ActiveEventLoop) {
        let Some(until) = self.volume_osd_until else {
            return;
        };
        if Instant::now() < until {
            return;
        }
        self.volume_osd_until = None;
        if self.popout_visible(PopoutId::Volume) {
            self.hide_popout(PopoutId::Volume, event_loop);
        }
    }

    fn wait_flow(&self) -> ControlFlow {
        let mut ms = if self.dismiss_retries > 0 {
            DISMISS_RETRY_MS
        } else if self.popout_visible(PopoutId::Wifi)
            && self
                .wifi_opened_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            400
        } else if self.popout_visible(PopoutId::Wifi) || self.popout_visible(PopoutId::Bluetooth) {
            WIFI_REFRESH_MS
        } else if let Some(until) = self.auto_hide_hide_after.filter(|_| self.settings.auto_hide) {
            // Hiding is due at a known time.
            (until.saturating_duration_since(Instant::now()).as_millis() as u64).max(16)
        } else if self.settings.auto_hide && self.auto_hide_revealed && !self.cursor_over_bar() {
            // Shown for a flyout with the pointer elsewhere: the pointer's way back is not an
            // event of the bar's window.
            AUTO_HIDE_POLL_MS
        } else {
            // Hidden, or the pointer is on the bar: the bar's own cursor events (`window_event`)
            // reveal / hide it — no polling.
            let (_, _, second, millis) = crate::bar_events::local_clock();
            crate::bar_events::ms_to_next_clock_tick(second, millis, self.settings.clock_seconds)
        };
        let housekeeping = HOUSEKEEPING
            .saturating_sub(self.housekeeping_at.elapsed())
            .as_millis() as u64;
        ms = ms.min(housekeeping.max(16));
        if let Some(at) = repaint_later_due() {
            ms = ms.min(at.saturating_duration_since(Instant::now()).as_millis() as u64);
        }
        if let Some(until) = self.volume_osd_until {
            let left = until.saturating_duration_since(Instant::now()).as_millis() as u64;
            ms = ms.min(left.max(32));
        }
        if let Some((_, until)) = &self.balloon {
            let left = until.saturating_duration_since(Instant::now()).as_millis() as u64;
            ms = ms.min(left.max(32));
        }
        if let Some(until) = self.auto_hide_hide_after {
            let left = until.saturating_duration_since(Instant::now()).as_millis() as u64;
            ms = ms.min(left.max(32));
        }
        if let Some(at) = self.launch_dismiss_at {
            let left = at.saturating_duration_since(Instant::now()).as_millis() as u64;
            ms = ms.min(left.max(16));
        }
        if self.flyout_poll_wanted() {
            ms = ms.min(FLYOUT_POLL_MS);
        }
        if self.display_state.deadline.is_some() {
            // Confirm countdown repaints about twice a second.
            ms = ms.min(500);
        }
        // Anchored: a stream of other events (window hooks, shell messages) re-arming this
        // after each batch put the tick off for good — the clock and the layout froze
        // until the mouse over the bar painted it.
        let now = Instant::now();
        let fresh = now + Duration::from_millis(ms);
        let at = match self.tick_at.get() {
            Some(at) if at > now => at.min(fresh),
            _ => fresh,
        };
        self.tick_at.set(Some(at));
        ControlFlow::WaitUntil(at)
    }

    fn tick_dismiss(&mut self) {
        if self.dismiss_retries == 0 {
            return;
        }
        self.dismiss_retries -= 1;
        let skip = self.our_hwnds();
        let outcome = start_dismiss::dismiss_native_start(&skip);
        if outcome.dismissed > 0 && self.popout_visible(PopoutId::Start) {
            // Only re-grab FG when we actually closed a native host this tick.
            self.activate_popout_foreground(PopoutId::Start);
        }
    }

    /// Flyouts go before a tools launch (Task Manager, LiteShell folder, ms-settings);
    /// the floating windows (Files, Personalize, Display) stay.
    fn dismiss_for_launch(&mut self, event_loop: &ActiveEventLoop) {
        self.clear_thumb_preview();
        self.hide_dismissible_popouts(event_loop);
        self.launch_dismiss_at = Some(Instant::now() + Duration::from_millis(LAUNCH_DISMISS_MS));
        event_loop.set_control_flow(self.wait_flow());
    }

    /// The launched app was already open: it takes the foreground without a shell hook
    /// event, so a flyout opened in between would stay. Check the foreground once more.
    fn tick_launch_dismiss(&mut self, event_loop: &ActiveEventLoop) {
        let Some(at) = self.launch_dismiss_at else {
            return;
        };
        if Instant::now() < at {
            return;
        }
        self.launch_dismiss_at = None;
        let fg = unsafe { GetForegroundWindow() }.0 as isize;
        if fg != 0 && !self.our_hwnds().contains(&fg) && !hwnd_in_this_process(fg) {
            self.clear_thumb_preview();
            self.hide_dismissible_popouts(event_loop);
        }
    }

    fn tick_wifi_refresh(&mut self) {
        if !self.popout_visible(PopoutId::Wifi) {
            return;
        }
        let opened = self.wifi_opened_at.unwrap_or_else(Instant::now);
        let poll_fast = opened.elapsed() < Duration::from_secs(5);
        let interval = if poll_fast {
            Duration::from_millis(400)
        } else {
            Duration::from_millis(WIFI_REFRESH_MS)
        };
        if self.last_wifi_refresh.elapsed() < interval {
            return;
        }
        self.apply_wifi_snapshot(if poll_fast {
            status::poll_wifi()
        } else {
            status::list_wifi()
        });
        if let Some(pop) = self.popout(PopoutId::Wifi) {
            pop.surface.window().request_redraw();
        }
    }

    fn tick_bt_refresh(&mut self) {
        if !self.popout_visible(PopoutId::Bluetooth) {
            return;
        }
        self.status = status::probe();
        // A cache read while an inquiry / pairing holds the radio may wait on it too;
        // their completion events refresh the list.
        if !self.bt_scanning && self.bt_busy.is_none() {
            self.refresh_bt_cached();
        }
    }

    /// Opening the flyout: the radio cache is instant; the inquiry runs in the background.
    fn prepare_bt_popout(&mut self) {
        self.status = status::probe();
        self.refresh_bt_cached();
        self.start_bt_scan();
    }

    fn refresh_bt_cached(&mut self) {
        self.bt_devices =
            status::merge_bt_devices(status::list_bluetooth_devices(false), &self.bt_found);
        self.redraw_bt_popout();
    }

    fn redraw_bt_popout(&self) {
        if let Some(pop) = self.popout(PopoutId::Bluetooth) {
            pop.surface.window().request_redraw();
        }
    }

    /// `BluetoothFindFirstDevice` with an inquiry blocks for seconds — never on the UI thread.
    fn start_bt_scan(&mut self) {
        if self.bt_scanning || !self.status.bluetooth_present {
            return;
        }
        self.bt_scanning = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let devices = status::list_bluetooth_devices(true);
            let _ = proxy.send_event(UserEvent::BtScanned(devices));
        });
        self.redraw_bt_popout();
    }

    fn on_bt_scanned(&mut self, devices: Vec<BtDevice>) {
        self.bt_scanning = false;
        self.bt_found = devices.into_iter().filter(|d| !d.remembered).collect();
        self.refresh_bt_cached();
    }

    /// Connect / disconnect / pair can block for long (pairing waits on the system PIN
    /// dialog): a hung flyout gets a DWM ghost frame, so these run off the UI thread.
    fn start_bt_action(&mut self, cmd: BarCmd) {
        if self.bt_busy.is_some() {
            return;
        }
        type BtAction = fn(&str) -> Result<(), String>;
        let (address, action, paired): (String, BtAction, bool) = match cmd {
            BarCmd::ConnectBluetooth { address } => {
                (address, status::connect_bluetooth_device, false)
            }
            BarCmd::DisconnectBluetooth { address } => {
                (address, status::disconnect_bluetooth_device, false)
            }
            BarCmd::PairBluetooth { address } => (address, status::pair_bluetooth_device, true),
            _ => return,
        };
        self.bt_busy = Some(address.clone());
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = action(&address);
            let _ = proxy.send_event(UserEvent::BtActionDone {
                address,
                paired,
                result,
            });
        });
        self.redraw_bt_popout();
    }

    fn on_bt_action_done(&mut self, address: String, paired: bool, result: Result<(), String>) {
        self.bt_busy = None;
        match &result {
            Err(err) => logutil::info(&format!("bluetooth action {address}: {err}")),
            Ok(()) if paired => self.bt_found.retain(|d| d.address != address),
            Ok(()) => {}
        }
        self.status = status::probe();
        self.refresh_bt_cached();
    }

    /// A bar flyout is open (floating windows do not count — they are not tied to the bar).
    fn any_popout_visible(&self) -> bool {
        [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
        ]
        .into_iter()
        .any(|id| self.popout_visible(id))
    }

    fn cursor_over_bar(&self) -> bool {
        let Some(hwnd) = self.bar.as_ref().and_then(GlowSurface::hwnd) else {
            return false;
        };
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            return false;
        }
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rc) }.is_err() {
            return false;
        }
        cursor.x >= rc.left && cursor.x < rc.right && cursor.y >= rc.top && cursor.y < rc.bottom
    }

    fn cursor_wants_auto_hide_reveal(&self) -> bool {
        if self.cursor_over_bar() {
            return true;
        }
        let Some((_, _, _, _, scale, monitor, _)) = bar_geom(&self.settings) else {
            return false;
        };
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            return false;
        }
        let edge = match self.settings.edge {
            BarEdge::Bottom => bar_logic::DockEdge::Bottom,
            BarEdge::Top => bar_logic::DockEdge::Top,
            BarEdge::Left => bar_logic::DockEdge::Left,
            BarEdge::Right => bar_logic::DockEdge::Right,
        };
        let pad = ((bar_logic::AUTO_HIDE_PEEK_DIP + bar_logic::AUTO_HIDE_REVEAL_PAD_DIP) * scale)
            .round() as i32;
        bar_logic::cursor_on_auto_hide_edge(
            cursor.x,
            cursor.y,
            (monitor.left, monitor.top, monitor.right, monitor.bottom),
            pad,
            edge,
        )
    }

    fn ensure_auto_hide_revealed(&mut self) {
        if !self.settings.auto_hide {
            return;
        }
        self.auto_hide_hide_after = None;
        if self.auto_hide_revealed {
            return;
        }
        self.auto_hide_revealed = true;
        self.last_bar_geom = None;
        self.place_bar();
    }

    fn tick_auto_hide(&mut self) {
        if !self.settings.auto_hide {
            if self.auto_hide_revealed || self.auto_hide_hide_after.is_some() {
                self.auto_hide_revealed = false;
                self.auto_hide_hide_after = None;
                self.last_bar_geom = None;
                self.place_bar();
            }
            return;
        }
        let keep_shown = self.any_popout_visible() || self.cursor_wants_auto_hide_reveal();
        if keep_shown {
            self.auto_hide_hide_after = None;
            if !self.auto_hide_revealed {
                self.auto_hide_revealed = true;
                self.last_bar_geom = None;
                self.place_bar();
            }
            return;
        }
        if !self.auto_hide_revealed {
            self.auto_hide_hide_after = None;
            return;
        }
        let now = Instant::now();
        match self.auto_hide_hide_after {
            None => {
                self.auto_hide_hide_after = Some(now + AUTO_HIDE_HIDE_DELAY);
            }
            Some(until) if now >= until => {
                self.auto_hide_revealed = false;
                self.auto_hide_hide_after = None;
                self.last_bar_geom = None;
                self.place_bar();
            }
            Some(_) => {}
        }
    }

    fn redraw_start(&mut self, event_loop: &ActiveEventLoop) {
        if !self.popout_visible(PopoutId::Start) {
            return;
        }
        let pins_snapshot = self.displayed_pins();
        let folders_snapshot = self.launcher_folders.clone();
        let hidden_snapshot = self.hidden_apps.clone();
        let hidden_cats = self.hidden_categories.clone();
        let overrides_snapshot = self.category_overrides.clone();
        let show_hidden = self.show_hidden_apps;
        let open_folder = self.open_launcher_folder.clone();
        let groups = &self.groups;
        let textures = &self.textures;
        let query = &mut self.query;
        let selected = &mut self.selected;
        let focus_search = &mut self.focus_search;
        let cmd = {
            let Some(pop) = self.start.as_mut() else {
                return;
            };
            let mut cmd = FlyoutShellCmd::None;
            if let Err(err) = pop.surface.run_and_swap(|ctx| {
                cmd = match paint_flyout(
                    ctx,
                    groups,
                    textures,
                    query,
                    selected,
                    focus_search,
                    &pins_snapshot,
                    &folders_snapshot,
                    open_folder.as_deref(),
                    &hidden_snapshot,
                    &hidden_cats,
                    &overrides_snapshot,
                    show_hidden,
                ) {
                    FlyoutCmd::Hide => FlyoutShellCmd::Hide,
                    FlyoutCmd::Launch(item) => FlyoutShellCmd::Launch(item),
                    FlyoutCmd::TogglePin { path, title } => FlyoutShellCmd::TogglePin { path, title },
                    FlyoutCmd::MergeFolder {
                        a,
                        b,
                        into_folder,
                    } => FlyoutShellCmd::MergeFolder {
                        a,
                        b,
                        into_folder,
                    },
                    FlyoutCmd::CombineFolders { source_id, target_id } => {
                        FlyoutShellCmd::CombineFolders { source_id, target_id }
                    }
                    FlyoutCmd::UnpackFolder(id) => FlyoutShellCmd::UnpackFolder(id),
                    FlyoutCmd::OpenFolder(id) => FlyoutShellCmd::OpenFolder(id),
                    FlyoutCmd::RenameFolder { id, title } => {
                        FlyoutShellCmd::RenameFolder { id, title }
                    }
                    FlyoutCmd::HideApp(path) => FlyoutShellCmd::HideApp(path),
                    FlyoutCmd::UnhideApp(path) => FlyoutShellCmd::UnhideApp(path),
                    FlyoutCmd::ToggleShowHidden => FlyoutShellCmd::ToggleShowHidden,
                    FlyoutCmd::MoveToFolder {
                        path,
                        title,
                        from_id,
                        to_id,
                    } => FlyoutShellCmd::MoveToFolder {
                        path,
                        title,
                        from_id,
                        to_id,
                    },
                    FlyoutCmd::HideCategory(name) => FlyoutShellCmd::HideCategory(name),
                    FlyoutCmd::UnhideCategory(name) => FlyoutShellCmd::UnhideCategory(name),
                    FlyoutCmd::MergeCategories { source_id, target_id } => {
                        FlyoutShellCmd::MergeCategories { source_id, target_id }
                    },
                    FlyoutCmd::CopyText(text) => FlyoutShellCmd::CopyText(text),
                    FlyoutCmd::RunCpl(action) => FlyoutShellCmd::RunCpl(action),
                    FlyoutCmd::None => FlyoutShellCmd::None,
                };
            }) {
                logutil::error(&err);
            }
            cmd
        };
        if !matches!(cmd, FlyoutShellCmd::Hide) {
            let max_folder = self
                .launcher_folders
                .iter()
                .map(|folder| bar_logic::folder_tile_dip(folder.items.len()))
                .fold(bar_logic::LAUNCHER_FOLDER_DIP, f32::max);
            let grid = bar_logic::launcher_flyout_width(max_folder);
            self.fit_popout_to_content(PopoutId::Start, Vec2::new(grid, MENU_HEIGHT_DIP));
        }
        match cmd {
            FlyoutShellCmd::Hide => {
                self.open_launcher_folder = None;
                self.hide_popout(PopoutId::Start, event_loop);
            }
            FlyoutShellCmd::Launch(item) => self.launch(&item, event_loop),
            FlyoutShellCmd::TogglePin { path, title } => {
                let now_pinned = pins::toggle(self.pins_mut(), path.clone(), title);
                self.sync_desk_pins();
                logutil::info(&format!(
                    "flyout pin {} {path}",
                    if now_pinned { "add" } else { "remove" }
                ));
            }
            FlyoutShellCmd::MergeFolder {
                a,
                b,
                into_folder,
            } => {
                if let Some(id) = into_folder {
                    if a.path.is_empty() {
                        // ignore
                    } else if b.path.is_empty() {
                        let _ = launcher_folders::add_item_to_folder(
                            &mut self.launcher_folders,
                            &id,
                            a,
                        );
                        launcher_folders::save(&self.launcher_folders);
                        logutil::info(&format!("launcher folder add -> {id}"));
                    } else {
                        let id = launcher_folders::merge_into_folder(
                            &mut self.launcher_folders,
                            Some(&id),
                            a,
                            b,
                        );
                        launcher_folders::save(&self.launcher_folders);
                        logutil::info(&format!("launcher folder merge -> {id}"));
                    }
                } else if !a.path.is_empty() && !b.path.is_empty() {
                    let id = launcher_folders::merge_into_folder(
                        &mut self.launcher_folders,
                        None,
                        a,
                        b,
                    );
                    if let Some(folder) = self
                        .launcher_folders
                        .iter_mut()
                        .find(|f| f.id == id && f.title == "Folder")
                    {
                        folder.title = loc::t("Тека", "Folder").to_string();
                    }
                    launcher_folders::save(&self.launcher_folders);
                    logutil::info(&format!("launcher folder merge -> {id}"));
                }
            }
            FlyoutShellCmd::CombineFolders { source_id, target_id } => {
                if source_id.starts_with("catalog:") || target_id.starts_with("catalog:") {
                    self.merge_categories(&source_id, &target_id);
                } else if launcher_folders::merge_folders(
                    &mut self.launcher_folders,
                    &source_id,
                    &target_id,
                ) {
                    launcher_folders::save(&self.launcher_folders);
                    if self.open_launcher_folder.as_deref() == Some(source_id.as_str()) {
                        self.open_launcher_folder = Some(target_id.clone());
                    }
                    logutil::info(&format!(
                        "launcher folders combine {source_id} -> {target_id}"
                    ));
                }
            }
            FlyoutShellCmd::UnpackFolder(id) => {
                let _ = launcher_folders::unpack_folder(&mut self.launcher_folders, &id);
                launcher_folders::save(&self.launcher_folders);
                if self.open_launcher_folder.as_deref() == Some(id.as_str()) {
                    self.open_launcher_folder = None;
                }
                logutil::info(&format!("launcher folder unpack {id}"));
            }
            FlyoutShellCmd::OpenFolder(id) => {
                self.open_launcher_folder = if id.is_empty() { None } else { Some(id) };
            }
            FlyoutShellCmd::RenameFolder { id, title } => {
                if launcher_folders::rename_folder(&mut self.launcher_folders, &id, &title) {
                    if self
                        .launcher_folders
                        .iter()
                        .find(|f| f.id == id)
                        .is_some_and(|f| f.title == "Folder")
                    {
                        if let Some(folder) = self.launcher_folders.iter_mut().find(|f| f.id == id) {
                            folder.title = loc::t("Тека", "Folder").to_string();
                        }
                    }
                    launcher_folders::save(&self.launcher_folders);
                    logutil::info(&format!("launcher folder rename {id}"));
                }
            }
            FlyoutShellCmd::HideApp(path) => {
                hidden_apps::hide(&mut self.hidden_apps, path.clone());
                hidden_apps::save(&self.hidden_apps);
                logutil::info(&format!("launcher hide {path}"));
            }
            FlyoutShellCmd::UnhideApp(path) => {
                hidden_apps::unhide(&mut self.hidden_apps, &path);
                hidden_apps::save(&self.hidden_apps);
            }
            FlyoutShellCmd::ToggleShowHidden => {
                self.show_hidden_apps = !self.show_hidden_apps;
            }
            FlyoutShellCmd::CopyText(text) => {
                let ok = clip_history::put(&clip_history::ClipItem::Text(text.clone()));
                logutil::info(&format!("start calc: copied {text} ok={ok}"));
                self.hide_popout(PopoutId::Start, event_loop);
            }
            FlyoutShellCmd::RunCpl(action) => {
                self.hide_popout(PopoutId::Start, event_loop);
                self.run_cpl_action(event_loop, action);
            }
            FlyoutShellCmd::MoveToFolder {
                path,
                title,
                from_id,
                to_id,
            } => {
                if let Some(name) = to_id.strip_prefix("catalog:") {
                    category_moves::set(
                        &mut self.category_overrides,
                        path.clone(),
                        name.to_string(),
                    );
                    category_moves::save(&self.category_overrides);
                    if let Some(from) = from_id {
                        if !from.starts_with("catalog:") {
                            let _ = launcher_folders::remove_item_from_folder(
                                &mut self.launcher_folders,
                                &from,
                                &path,
                            );
                            launcher_folders::save(&self.launcher_folders);
                        }
                    }
                } else {
                    category_moves::clear(&mut self.category_overrides, &path);
                    category_moves::save(&self.category_overrides);
                    let _ = launcher_folders::add_item_to_folder(
                        &mut self.launcher_folders,
                        &to_id,
                        FolderItem {
                            path: path.clone(),
                            title,
                        },
                    );
                    if let Some(from) = from_id {
                        if !from.starts_with("catalog:") {
                            let _ = launcher_folders::remove_item_from_folder(
                                &mut self.launcher_folders,
                                &from,
                                &path,
                            );
                        }
                    }
                    launcher_folders::save(&self.launcher_folders);
                }
            }
            FlyoutShellCmd::HideCategory(name) => {
                hidden_apps::hide(&mut self.hidden_categories, name.clone());
                hidden_apps::save_categories(&self.hidden_categories);
                let cat_id = catalog_folder_id(&name);
                if self.open_launcher_folder.as_deref() == Some(cat_id.as_str()) {
                    self.open_launcher_folder = None;
                }
            }
            FlyoutShellCmd::UnhideCategory(name) => {
                hidden_apps::unhide(&mut self.hidden_categories, &name);
                hidden_apps::save_categories(&self.hidden_categories);
            }
            FlyoutShellCmd::MergeCategories { source_id, target_id } => {
                self.merge_categories(&source_id, &target_id);
            }
            FlyoutShellCmd::None => {}
        }
    }

    fn merge_categories(&mut self, source_id: &str, target_id: &str) {
        if source_id == target_id {
            return;
        }
        let source_items: Vec<FolderItem> = if source_id.starts_with("catalog:") {
            catalog_group_folder(
                &self.groups,
                source_id,
                &self.category_overrides,
                &self.launcher_folders,
            )
            .map(|folder| folder.items)
            .unwrap_or_default()
        } else {
            self.launcher_folders
                .iter()
                .find(|folder| folder.id == source_id)
                .map(|folder| folder.items.clone())
                .unwrap_or_default()
        };
        if source_items.is_empty() {
            return;
        }
        if let Some(target_name) = target_id.strip_prefix("catalog:") {
            for item in &source_items {
                category_moves::set(
                    &mut self.category_overrides,
                    item.path.clone(),
                    target_name.to_string(),
                );
            }
            category_moves::save(&self.category_overrides);
            if !source_id.starts_with("catalog:") {
                let _ = launcher_folders::unpack_folder(&mut self.launcher_folders, source_id);
                launcher_folders::save(&self.launcher_folders);
            }
            if let Some(source_name) = source_id.strip_prefix("catalog:") {
                hidden_apps::hide(&mut self.hidden_categories, source_name.to_string());
                hidden_apps::save_categories(&self.hidden_categories);
            }
        } else {
            for item in source_items {
                let _ = launcher_folders::add_item_to_folder(
                    &mut self.launcher_folders,
                    target_id,
                    item,
                );
            }
            if !source_id.starts_with("catalog:") {
                let _ = launcher_folders::unpack_folder(&mut self.launcher_folders, source_id);
            }
            launcher_folders::save(&self.launcher_folders);
            if let Some(source_name) = source_id.strip_prefix("catalog:") {
                hidden_apps::hide(&mut self.hidden_categories, source_name.to_string());
                hidden_apps::save_categories(&self.hidden_categories);
            }
        }
        if self.open_launcher_folder.as_deref() == Some(source_id) {
            self.open_launcher_folder = Some(target_id.to_string());
        }
    }

    fn redraw_status_popout(&mut self, id: PopoutId, event_loop: &ActiveEventLoop) {
        if !self.popout_visible(id) {
            return;
        }
        if matches!(id, PopoutId::Overflow) {
            if self.last_tray_refresh.elapsed() >= Duration::from_millis(800)
                || self.tray_icons.is_empty()
            {
                self.tray_icons = tray::list_notify_icons();
                self.last_tray_refresh = Instant::now();
            }
            let skip = self.our_hwnds();
            let overflow = taskbar::list_overflow(&skip);
            let px = chrome::bar_icon_size() as i32;
            let mut overflow_fail = HashSet::new();
            if let Some(pop) = self.overflow.as_ref() {
                let ctx = pop.surface.egui_glow.egui_ctx.clone();
                let mut live_overflow: HashSet<String> = HashSet::new();
                match self.overflow_panel {
                    OverflowPanel::Windows => {
                        for slot in &self.bar_overflow {
                            live_overflow.insert(icons::texture_key(&slot.exe, slot.hwnd));
                            ensure_bar_icon(
                                &ctx,
                                &mut self.overflow_textures,
                                &mut overflow_fail,
                                &slot.exe,
                                slot.hwnd,
                                px,
                            );
                        }
                    }
                    OverflowPanel::Tray => {
                        for task in &overflow {
                            live_overflow.insert(icons::texture_key(&task.exe_path, task.hwnd));
                            ensure_bar_icon(
                                &ctx,
                                &mut self.overflow_textures,
                                &mut overflow_fail,
                                &task.exe_path,
                                task.hwnd,
                                px,
                            );
                        }
                        for icon in &self.tray_icons {
                            live_overflow.insert(icon.texture_key());
                            ensure_tray_icon(&ctx, &mut self.overflow_textures, icon, px);
                        }
                    }
                }
                self.overflow_textures
                    .retain(|key, _| live_overflow.contains(key));
            }
            self.redraw_overflow_with(event_loop, overflow);
            return;
        }
        let wifi_networks = self.wifi_networks.clone();
        let wifi_error = self.wifi_error.clone();
        let radio_on = self.wifi_radio_on;
        let hardware_on = self.wifi_hardware_on;
        let connected = self.wifi_connected_ssid.clone();
        let status = self.status.clone();
        let volume = self.volume_state.clone();
        let brightness = self.brightness;
        let quick_settings = self.quick_settings;
        let task = self.task_menu_target.clone();
        let task_windows = task.as_ref().map(|target| {
            let tasks = taskbar::list_tasks(&self.bar_skip_hwnds());
            windows_of_same_app(&tasks, target.hwnd)
        });
        let bt_devices = self.bt_devices.clone();
        let bt_scanning = self.bt_scanning;
        let bt_busy = self.bt_busy.clone();
        let settings = self.settings.clone();
        let calendar_year = self.calendar_year;
        let calendar_month = self.calendar_month;
        let toast_entries = self.toast_entries.clone();
        let toast_access = self.toast_access;
        let toast_remove_denied = self.toast_remove_denied;
        let today = taskbar::local_ymd();
        let (input_layouts, current_langid) = taskbar::input_layouts(self.last_app_hwnd);
        if id == PopoutId::Files {
            self.files_sync_search();
        }
        let files_cwd = self.files_cwd.clone();
        let files_entries = self.files_entries.clone();
        let files_menu_fallback = if id == PopoutId::Files {
            self.files_menu_fallback.take()
        } else {
            None
        };
        let files_selected = self.files_selected.clone();
        let files_sort = self.files_sort;
        let files_nav = FilesNavView {
            back: self.files_back.iter().rev().map(files_place_name).collect(),
            forward: self.files_forward.iter().rev().map(files_place_name).collect(),
            focus_address: id == PopoutId::Files && std::mem::take(&mut self.files_focus_address),
            focus_filter: id == PopoutId::Files && std::mem::take(&mut self.files_focus_filter),
            filter: self.files_filter.clone(),
            view: crate::files::view_in(self.files_cwd.as_deref()),
            can_undo: !self.files_undo.is_empty(),
            tabs: self.files_tab_titles(),
            focus: self.files_focus,
            searching: self
                .files_search
                .as_ref()
                .map(|s| !s.done.load(std::sync::atomic::Ordering::Relaxed)),
        };
        let media_now = if id == PopoutId::Volume {
            crate::media::current()
        } else {
            None
        };
        let files_scroll_to = if id == PopoutId::Files {
            self.files_scroll_to.take()
        } else {
            None
        };
        let personalize = self.personalize_state.clone();
        // Desktop state lock — only for the popout that shows it.
        let embedded = |page: SysPage| id == PopoutId::SysPage && self.sys_page == page;
        let personalize_view =
            (id == PopoutId::Personalize || embedded(SysPage::Personalize)).then(crate::desktop::view_settings);
        let mut run_text = self.run_text.clone();
        let run_history = self.run_history.clone();
        let mut run_focus = self.run_focus;
        let switcher_entries = if id == PopoutId::Switcher {
            self.switcher_entries.clone()
        } else {
            Vec::new()
        };
        let switcher_index = self.switcher_index;
        let mut switcher_previews: Vec<(isize, Rect)> = Vec::new();
        let desks_entries = if id == PopoutId::DesksOverview {
            self.desks_entries.clone()
        } else {
            Vec::new()
        };
        let desk_now = crate::desks::current();
        let display = if id == PopoutId::Display || embedded(SysPage::Display) {
            self.display_state.clone()
        } else {
            DisplayState::default()
        };
        let balloon_state = if id == PopoutId::Balloon {
            self.balloon.as_ref().map(|(b, _)| b.clone())
        } else {
            None
        };
        let open_with_state = if id == PopoutId::OpenWith {
            self.open_with.clone()
        } else {
            None
        };
        let clip_state = if id == PopoutId::ClipHistory {
            Some(self.clip.clone())
        } else {
            None
        };
        let sys_page = (id == PopoutId::SysPage).then(|| SysPageView {
            page: self.sys_page,
            power: self.power_state.clone(),
            net: self.net_state.clone(),
            programs: self.programs_state.clone(),
            firewall: self.firewall_state.clone(),
            devices: self.devices_state.clone(),
            fonts: self.fonts_state.clone(),
            system: self.system_state.clone(),
            builtin: self.builtin_state.clone(),
            users: self.users_state.clone(),
            clock: self.clock_state.clone(),
            defaults: self.defaults_state.clone(),
            security: self.security_state.clone(),
            sound: self.sound_state.clone(),
            input: self.input_state.clone(),
            bin: self.bin_state.clone(),
            services: self.services_state.clone(),
        });
        let update = if id == PopoutId::Update || embedded(SysPage::Update) {
            UpdateState {
                mode: self.settings.windows_update_mode,
                ..self.update_state.clone()
            }
        } else {
            UpdateState::default()
        };
        // Out of `self` for the frame (it holds textures); back right after the paint.
        let picker = if id == PopoutId::Personalize || embedded(SysPage::Personalize) {
            self.wallpaper_picker.take()
        } else {
            None
        };
        let (cmd, hide, used) = {
            let popout_opacity = self.settings.popout_opacity;
            let Some(pop) = self.popout_mut(id) else {
                self.wallpaper_picker = picker;
                return;
            };
            let margin = if pop.anchor == PopoutAnchor::Free {
                // The title bar of a floating window starts at the window edge (M1).
                Margin {
                    top: 0,
                    ..Margin::same(chrome::PAD_PANEL)
                }
            } else {
                Margin::same(chrome::PAD_PANEL)
            };
            // Maximised, the window has the screen's square corners and no outline (it is
            // the whole work area — an outline showed as a frame by Start).
            let maximized = pop.surface.window().is_maximized();
            // The outline that stays when the background goes (transparent windows).
            let panel_stroke = if pop.surface.transparent && !maximized {
                Stroke::new(1.0_f32, chrome::muted())
            } else {
                Stroke::NONE
            };
            // A transparent window shows its own corners: round them as DWM rounds the frame.
            let panel_radius = if maximized {
                egui::CornerRadius::ZERO
            } else if pop.surface.transparent {
                egui::CornerRadius::same(chrome::RADIUS_DWM)
            } else {
                chrome::panel_rounding()
            };
            let panel_fill = if pop.surface.transparent {
                chrome::bar_body(popout_opacity)
            } else {
                chrome::panel()
            };
            let surface_alpha = if pop.surface.transparent { popout_opacity } else { 1.0 };
            if id == PopoutId::Files {
                if let Some(hwnd) = pop.surface.hwnd() {
                    crate::files_dragdrop::set_painting(hwnd);
                }
            }
            let mut cmd = BarCmd::None;
            let mut hide = false;
            let mut used = Vec2::ZERO;
            if let Err(err) = chrome::with_surface_alpha(surface_alpha, || pop.surface.run_and_swap(|ctx| {
                let files_escape_up =
                    id == PopoutId::Files && files_cwd.is_some() && ctx.input(|i| i.key_pressed(Key::Escape));
                // Esc leaves the wallpaper / colour picker, not the window.
                let picker_open = picker.is_some()
                    || ((id == PopoutId::Personalize || personalize_view.is_some()) && personalize.color_picker.is_some());
                let picker_escape = picker_open && ctx.input(|i| i.key_pressed(Key::Escape));
                if ctx.input(|i| i.key_pressed(Key::Escape))
                    && !files_escape_up
                    && !picker_escape
                    && id != PopoutId::Files
                {
                    hide = true;
                }
                egui::CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(panel_fill)
                            .inner_margin(margin)
                            .corner_radius(panel_radius)
                            .stroke(panel_stroke)
                            .shadow(chrome::panel_shadow()),
                    )
                    .show(ctx, |ui| {
                        if hide {
                            return;
                        }
                        // The panel margin keeps room for the hover expansion + stroke of
                        // edge-to-edge rows; a clip at the content edge cut it on both sides.
                        ui.set_clip_rect(ui.max_rect().expand(BAR_HOVER_OUTLINE_PAD));
                        // Solid (not floating) scroll bars: a scrolling list gets its own
                        // strip and `available_width` shrinks, instead of the bar covering
                        // the right edge of the rows.
                        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                        used = ui
                            .vertical(|ui| {
                        cmd = match id {
                            PopoutId::Wifi => paint_wifi_panel(
                                ui,
                                &wifi_networks,
                                wifi_error.as_deref(),
                                radio_on,
                                hardware_on,
                                connected.as_deref(),
                            ),
                                    PopoutId::Volume => {
                                        if quick_settings {
                                            paint_quick_settings_panel(
                                                ui,
                                                &volume,
                                                &status,
                                                brightness,
                                                media_now.as_ref(),
                                            )
                                        } else {
                                            paint_volume_panel(ui, &volume)
                                        }
                                    }
                                    PopoutId::Bluetooth => paint_bt_panel(
                                        ui,
                                        &status,
                                        &bt_devices,
                                        bt_scanning,
                                        bt_busy.as_deref(),
                                    ),
                                    PopoutId::Settings => paint_bar_tools_panel(ui),
                                    PopoutId::ControlPanel => paint_cpl_panel(ui),
                                    PopoutId::WinX => paint_winx_panel(ui),
                                    PopoutId::Calendar => paint_calendar_panel(
                                        ui,
                                        calendar_year,
                                        calendar_month,
                                        today,
                                        &toast_entries,
                                        toast_access,
                                        toast_remove_denied,
                                        settings.toasts_quiet,
                                    ),
                                    PopoutId::Language => {
                                        paint_language_panel(ui, &input_layouts, current_langid)
                                    }
                                    PopoutId::Battery => {
                                        paint_battery_panel(ui, &status.battery, brightness)
                                    }
                                    PopoutId::Files => paint_files_panel(
                                        ui,
                                        files_cwd.as_deref(),
                                        &files_entries,
                                        files_menu_fallback.as_deref(),
                                        &files_selected,
                                        files_scroll_to,
                                        files_sort,
                                        &files_nav,
                                    ),
                                    PopoutId::Personalize => personalize_view
                                        .map_or(BarCmd::None, |view| {
                                            paint_personalize_panel(
                                                ui,
                                                &personalize,
                                                view,
                                                &settings,
                                                picker.as_ref(),
                                            )
                                        }),
                                    PopoutId::Display => paint_display_panel(ui, &display),
                                    PopoutId::Update => paint_update_panel(ui, &update),
                                    PopoutId::SysPage => sys_page.as_ref().map_or(BarCmd::None, |view| {
                                        // The pages that live in `ui.rs`, painted in the window's
                                        // content area under its own title bar.
                                        sys_pages::paint_sys_page(ui, view, |ui, page| match page {
                                            SysPage::Hub => paint_cpl_panel(ui),
                                            SysPage::Display => paint_display_panel(ui, &display),
                                            SysPage::Update => paint_update_panel(ui, &update),
                                            SysPage::Personalize => personalize_view.map_or(BarCmd::None, |v| {
                                                paint_personalize_panel(ui, &personalize, v, &settings, picker.as_ref())
                                            }),
                                            _ => BarCmd::None,
                                        })
                                    }),
                                    PopoutId::Switcher => {
                                        paint_switcher_panel(
                                            ui,
                                            &switcher_entries,
                                            switcher_index,
                                            &mut switcher_previews,
                                        )
                                    }
                                    PopoutId::DesksOverview => {
                                        paint_desks_overview(ui, &desks_entries, desk_now)
                                    }
                                    PopoutId::Balloon => balloon_state
                                        .as_ref()
                                        .map_or(BarCmd::None, |b| paint_balloon_panel(ui, b)),
                                    PopoutId::OpenWith => open_with_state
                                        .as_ref()
                                        .map_or(BarCmd::None, |state| paint_open_with_panel(ui, state)),
                                    PopoutId::ClipHistory => clip_state
                                        .as_ref()
                                        .map_or(BarCmd::None, |state| paint_clip_panel(ui, state)),
                                    PopoutId::Run => paint_run_panel(
                                        ui,
                                        &mut run_text,
                                        &run_history,
                                        &mut run_focus,
                                    ),
                            PopoutId::TaskMenu => {
                                if let Some(target) = &task {
                                    paint_task_menu(
                                        ui,
                                        target.hwnd,
                                        &target.path,
                                        &target.title,
                                        target.pinned,
                                                task_windows.as_deref().unwrap_or(&[]),
                                                &target.recent,
                                    )
                                } else {
                                    BarCmd::None
                                }
                            }
                            _ => BarCmd::None,
                        };
                        if files_escape_up && matches!(cmd, BarCmd::None) {
                            // Esc first clears an active filter, then goes up.
                            cmd = if files_nav.filter.is_empty() {
                                BarCmd::FilesGoUp
                            } else {
                                BarCmd::FilesFilter(String::new())
                            };
                        }
                        if picker_escape && matches!(cmd, BarCmd::None) {
                            cmd = BarCmd::Personalize(PersonalizeCmd::PickerCancel);
                        }
                                ui.min_size()
                            })
                            .inner;
                    });
            })) {
                logutil::error(&err);
            }
            (cmd, hide, used)
        };
        if id == PopoutId::Run {
            self.run_text = run_text;
            self.run_focus = run_focus;
        }
        if picker.is_some() {
            self.wallpaper_picker = picker;
        }
        if hide {
            self.hide_popout(id, event_loop);
            return;
        }
        if id == PopoutId::Wifi {
            let (want_w, want_h) = bar_logic::wifi_flyout_size(
                wifi_networks.len(),
                WIFI_ROW_DIP,
                WIFI_ROW_GAP_DIP,
                WIFI_HEADER_DIP,
                WIFI_MAX_VISIBLE,
            );
            self.fit_popout_to_content(id, Vec2::new(want_w, want_h));
        } else {
            self.fit_popout_to_content(id, used);
        }
        if id == PopoutId::Switcher {
            self.sync_switcher_thumbs(&switcher_previews);
        }
        self.apply_bar_cmd(event_loop, cmd);
    }

    fn redraw_overflow_with(&mut self, event_loop: &ActiveEventLoop, overflow: Vec<TaskEntry>) {
        let corner_keys = self.settings.corner_tray.clone();
        let tray_icons: Vec<TrayIcon> = self
            .tray_icons
            .iter()
            .filter(|icon| {
                !icon.shown_on_taskbar()
                    && !corner_keys.iter().any(|key| key == &icon.pin_key())
            })
            .cloned()
            .collect();
        let bar_hidden = self.bar_overflow.clone();
        let bar_peers = self.bar_peers.clone();
        let panel = self.overflow_panel;
        let textures = &self.overflow_textures;
        let (cmd, hide, used) = {
            let Some(pop) = self.overflow.as_mut() else {
                return;
            };
            let mut cmd = BarCmd::None;
            let mut hide = false;
            let mut used = Vec2::ZERO;
            if let Err(err) = pop.surface.run_and_swap(|ctx| {
                hide = ctx.input(|i| i.key_pressed(Key::Escape));
                egui::CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(chrome::panel())
                            .inner_margin(Margin::same(chrome::PAD_PANEL))
                            .corner_radius(chrome::panel_rounding())
                            .shadow(chrome::panel_shadow()),
                    )
                    .show(ctx, |ui| {
                        if hide {
                            return;
                        }
                        ui.set_clip_rect(ui.max_rect());
                        cmd = paint_overflow(
                            ui,
                            panel,
                            &overflow,
                            &bar_hidden,
                            &bar_peers,
                            &tray_icons,
                            textures,
                            &corner_keys,
                        );
                        used = ui.min_rect().size();
                    });
            }) {
                logutil::error(&err);
            }
            (cmd, hide, used)
        };
        let content = match panel {
            OverflowPanel::Windows => {
                let (w, h) = bar_logic::windows_overflow_size(
                    bar_hidden.len(),
                    chrome::tile_size(),
                    8.0,
                    chrome::WINDOWS_OVERFLOW_HEADER_DIP,
                    chrome::WINDOWS_OVERFLOW_MAX_VISIBLE,
                );
                Vec2::new(w, h)
            }
            OverflowPanel::Tray => {
                let (w, h) = tray_overflow_content_size(tray_icons.len());
                // Grow to measured content when the first paint needed more room.
                Vec2::new(used.x.max(w), used.y.max(h))
            }
        };
        if hide {
            self.hide_popout(PopoutId::Overflow, event_loop);
            return;
        }
        self.fit_popout_to_content(PopoutId::Overflow, content);
        self.apply_bar_cmd(event_loop, cmd);
    }

    fn redraw_popout(&mut self, id: PopoutId, event_loop: &ActiveEventLoop) {
        crate::bar_events::bump(crate::bar_events::Stat::PopoutFrame);
        // A paint's command repaints at once (and that paint may send one again): past a
        // few levels the repaint waits for the next frame instead of recursing on.
        const DEPTH_MAX: u32 = 4;
        if self.redraw_depth >= DEPTH_MAX {
            if let Some(pop) = self.popout(id) {
                pop.surface.window().request_redraw();
            }
            return;
        }
        self.redraw_depth += 1;
        match id {
            PopoutId::Start => self.redraw_start(event_loop),
            PopoutId::Overflow => self.redraw_status_popout(id, event_loop),
            _ => self.redraw_status_popout(id, event_loop),
        }
        self.redraw_depth -= 1;
    }

    fn sync_popout_surface(&mut self, id: PopoutId) {
        let Some(size) = self.popout(id).and_then(|pop| pop.surface.locked_size) else {
            return;
        };
        if let Some(pop) = self.popout_mut(id) {
            pop.surface.resize(size);
        }
    }

    fn redraw_bar(&mut self, event_loop: &ActiveEventLoop) {
        crate::bar_events::bump(crate::bar_events::Stat::BarFrame);
        let prep_at = Instant::now();
        if self.need_sync_extra_bars {
            self.sync_extra_bars(event_loop);
        }
        if std::mem::take(&mut self.need_place_bar) {
            self.place_bar();
        }
        let tasks = self.tasks_on_current_desk();
        let pins = self.displayed_pins();
        let slots = self.merge_slots_for_settings(&pins, &tasks);
        self.bar_peers = slots
            .iter()
            .map(|slot| (slot.hwnd, slot.exe.clone()))
            .collect();
        let primary_monitor = bar_geom(&self.settings).map(|g| g.5);
        let apps_on = self.settings.taskbar_apps_on;
        let primary_slots = match primary_monitor {
            Some(monitor) => filter_slots_for_display(&slots, monitor, apps_on, true),
            None => slots.clone(),
        };
        let clock = taskbar::clock_face(
            self.settings.clock_24h,
            self.settings.clock_seconds,
            self.settings.show_date,
        );
        let lang = taskbar::keyboard_label_for(self.last_app_hwnd);
        let status = self.status.clone();
        let volume = self.volume_state.clone();
        let wifi_open = self.popout_visible(PopoutId::Wifi);
        let vol_open = self.popout_visible(PopoutId::Volume);
        let bt_open = self.popout_visible(PopoutId::Bluetooth);
        let calendar_open = self.popout_visible(PopoutId::Calendar);
        let lang_open = self.popout_visible(PopoutId::Language);
        let battery_open = self.popout_visible(PopoutId::Battery);
        let overflow_open = self.popout_visible(PopoutId::Overflow)
            && self.overflow_panel == OverflowPanel::Tray;
        let seat_overflow_open = self.popout_visible(PopoutId::Overflow)
            && self.overflow_panel == OverflowPanel::Windows;
        let px = chrome::bar_icon_size() as i32;
        // Re-listed on the tray host's own changes (`bar_events::TRAY`); this only fills
        // the first frame and backs up a missed one.
        if self.tray_icons.is_empty() || self.last_tray_refresh.elapsed() >= HOUSEKEEPING {
            self.tray_icons = tray::list_notify_icons();
            self.last_tray_refresh = Instant::now();
        }
        let icon_jobs: Vec<(String, isize)> = slots
            .iter()
            .map(|slot| (slot.exe.clone(), slot.hwnd))
            .collect();
        let mut live_keys: HashSet<String> = slots
            .iter()
            .map(|slot| icons::texture_key(&slot.exe, slot.hwnd))
            .collect();
        for icon in &self.tray_icons {
            if icon.shown_on_taskbar()
                || self
                    .settings
                    .corner_tray
                    .iter()
                    .any(|key| key == &icon.pin_key())
            {
                live_keys.insert(icon.texture_key());
            }
        }
        self.bar_textures.retain(|key, _| {
            live_keys.contains(key) || key.starts_with("tray:") || key.starts_with("tray-i:")
        });
        self.icon_failed.retain(|key| live_keys.contains(key));
        {
            let Some(bar) = self.bar.as_ref() else {
                return;
            };
            let ctx = bar.egui_glow.egui_ctx.clone();
            for (exe, hwnd) in icon_jobs {
                ensure_bar_icon(
                    &ctx,
                    &mut self.bar_textures,
                    &mut self.icon_failed,
                    &exe,
                    hwnd,
                    px,
                );
            }
            for icon in &self.tray_icons {
                if icon.shown_on_taskbar()
                    || self
                        .settings
                        .corner_tray
                        .iter()
                        .any(|key| key == &icon.pin_key())
                {
                    ensure_tray_icon(&ctx, &mut self.bar_textures, icon, px);
                }
            }
        }
        let tray_icons = self.tray_icons.clone();
        let (cmd, bar_clicked, thumb_hover) = {
            let Some(bar) = self.bar.as_mut() else {
                return;
            };
            let mut cmd = BarCmd::None;
            let textures = &self.bar_textures;
            let mut hidden_slots = Vec::new();
            let bar_hwnd = bar.hwnd();
            crate::bar_events::add_time(crate::bar_events::Span::BarPrep, prep_at);
            if let Err(err) = bar.run_and_swap(|ctx| {
                cmd = paint_bar(
                    ctx,
                    &primary_slots,
                    textures,
                    &clock,
                    &status,
                    &volume,
                    wifi_open,
                    vol_open,
                    bt_open,
                    overflow_open,
                    seat_overflow_open,
                    calendar_open,
                    lang_open,
                    battery_open,
                    self.settings.edge,
                    &self.settings,
                    &lang,
                    self.task_nav,
                    bar_hwnd,
                    &mut hidden_slots,
                    &tray_icons,
                    self.last_app_hwnd.unwrap_or(0),
                );
            }) {
                logutil::error(&err);
            }
            // Dock: size the bar to what it holds (rounded to 4 DIP so a title change does not
            // move it); the full edge again when the dock is off.
            let want = if self.settings.bar_dock {
                bar.egui_glow
                    .egui_ctx
                    .memory(|m| m.data.get_temp::<f32>(Id::new("dock-len")))
                    .map(|len| (len / 4.0).ceil() * 4.0)
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            if (chrome::dock_len() - want).abs() > 0.5 {
                chrome::set_dock_len(want);
                self.last_bar_geom = None;
                self.need_place_bar = true;
            }
            // Only ЛКМ dismisses context flyouts; ПКМ opens menus and must not close them.
            let bar_clicked = bar
                .egui_glow
                .egui_ctx
                .input(|i| i.pointer.primary_clicked());
            // `take` (not get): egui temp renews on access, so get_temp every frame
            // would keep a stale hover forever and the preview would never hide.
            let thumb_hover = bar.egui_glow.egui_ctx.memory_mut(|m| {
                m.data.remove_temp::<ThumbHoverHit>(Id::new("thumb-hover"))
            });
            if let Some(chip) = bar.egui_glow.egui_ctx.memory(|m| {
                m.data.get_temp::<Rect>(Id::new("overflow-chip-rect"))
            }) {
                if let (Ok(_pos), Some(hwnd)) = (bar.window().outer_position(), bar.hwnd()) {
                    let ppp = bar.egui_glow.egui_ctx.pixels_per_point();
                    let mut client = POINT { x: 0, y: 0 };
                    unsafe {
                        let _ = ClientToScreen(hwnd, &mut client);
                    }
                    let origin_x = client.x;
                    let origin_y = client.y;
                    self.overflow_chip_screen = Some((
                        origin_x + (chip.min.x * ppp).round() as i32,
                        origin_y + (chip.min.y * ppp).round() as i32,
                        origin_x + (chip.max.x * ppp).round() as i32,
                        origin_y + (chip.max.y * ppp).round() as i32,
                    ));
                }
            }
            if let Some(cap) = bar.egui_glow.egui_ctx.memory(|m| {
                m.data.get_temp::<usize>(Id::new("seat-capacity"))
            }) {
                self.seat_slot_capacity = cap;
            }
            self.bar_overflow = hidden_slots;
            (cmd, bar_clicked, thumb_hover)
        };
        let any_popout_open = [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
        ]
        .iter()
        .any(|id| self.popout_visible(*id));
        let escape = self.bar.as_ref().is_some_and(|bar| {
            bar.egui_glow
                .egui_ctx
                .input(|i| i.key_pressed(egui::Key::Escape))
        });
        if escape {
            self.clear_thumb_preview();
            self.hide_dismissible_popouts(event_loop);
        } else if bar_clicked
            || any_popout_open
            || matches!(
                cmd,
                BarCmd::OpenTaskMenu { .. }
                    | BarCmd::Activate(_)
                    | BarCmd::LaunchExe(_)
                    | BarCmd::OpenNewWindow(_)
            )
        {
            self.clear_thumb_preview();
        } else {
            self.tick_thumb_preview(thumb_hover);
        }
        // Mirror onto secondary bars, optionally filtered per monitor.
        let edge = self.settings.edge;
        let settings = self.settings.clone();
        let task_nav = self.task_nav;
        let apps_on = self.settings.taskbar_apps_on;
        let others = self.secondary_monitors();
        let mirror = (
            clock,
            status,
            volume,
            wifi_open,
            vol_open,
            bt_open,
            overflow_open,
            seat_overflow_open,
            calendar_open,
            lang_open,
            battery_open,
            lang,
        );
        let mut extra_cmds = Vec::new();
        let extra_settings = settings.for_extra_bar();
        for (bar, monitor) in self.extra_bars.iter_mut().zip(others.iter()) {
            let filtered = filter_slots_for_display(&slots, *monitor, apps_on, false);
            let (
                clock,
                status,
                volume,
                wifi_open,
                vol_open,
                bt_open,
                overflow_open,
                seat_overflow_open,
                calendar_open,
                lang_open,
                battery_open,
                lang,
            ) = &mirror;
            let textures = &self.bar_textures;
            let bar_hwnd = bar.hwnd();
            let mut hidden = Vec::new();
            let mut extra_cmd = BarCmd::None;
            if let Err(err) = bar.run_and_swap(|ctx| {
                extra_cmd = paint_bar(
                    ctx,
                    &filtered,
                    textures,
                    clock,
                    status,
                    volume,
                    *wifi_open,
                    *vol_open,
                    *bt_open,
                    *overflow_open,
                    *seat_overflow_open,
                    *calendar_open,
                    *lang_open,
                    *battery_open,
                    edge,
                    &extra_settings,
                    lang,
                    task_nav,
                    bar_hwnd,
                    &mut hidden,
                    &tray_icons,
                    self.last_app_hwnd.unwrap_or(0),
                );
            }) {
                logutil::error(&err);
            }
            if !matches!(extra_cmd, BarCmd::None) {
                extra_cmds.push(extra_cmd);
            }
        }
        if bar_clicked {
            self.dismiss_popouts_after_bar_click(event_loop, &cmd);
        }
        self.apply_bar_cmd(event_loop, cmd);
        for extra_cmd in extra_cmds {
            self.apply_bar_cmd(event_loop, extra_cmd);
        }
    }

    fn apply_bar_cmd(&mut self, event_loop: &ActiveEventLoop, cmd: BarCmd) {
        match cmd {
            BarCmd::ToggleMenu => self.toggle(event_loop),
            BarCmd::Activate(hwnd) => {
                self.hide_all_popouts(event_loop);
                self.clear_thumb_preview();
                crate::attention::clear(hwnd);
                let was_fg = self.last_app_hwnd == Some(hwnd);
                taskbar::activate(hwnd, was_fg);
            }
            BarCmd::LaunchExe(exe) => {
                self.hide_all_popouts(event_loop);
                taskbar::open_uri(&exe);
            }
            BarCmd::RunAs(exe) => {
                self.hide_all_popouts(event_loop);
                taskbar::runas(&exe);
            }
            BarCmd::TogglePin { path, title } => {
                let now_pinned = pins::toggle(self.pins_mut(), path.clone(), title);
                self.sync_desk_pins();
                self.hide_popout(PopoutId::TaskMenu, event_loop);
                logutil::info(&format!(
                    "pin {} {path}",
                    if now_pinned { "add" } else { "remove" }
                ));
            }
            BarCmd::OpenFileLocation(path) => {
                self.hide_popout(PopoutId::TaskMenu, event_loop);
                taskbar::open_file_location(&path);
            }
            BarCmd::OpenNewWindow(path) => {
                self.hide_all_popouts(event_loop);
                taskbar::open_uri(&path);
            }
            BarCmd::RemoveRecent { app_path, target } => {
                if jumplist::remove_recent(&app_path, &target) {
                    if let Some(menu) = self.task_menu_target.as_mut() {
                        menu.recent.retain(|item| item.target != target);
                    }
                    if let Some(pop) = self.popout(PopoutId::TaskMenu) {
                        pop.surface.window().request_redraw();
                    }
                    logutil::info(&format!("jump recent remove {target}"));
                }
            }
            BarCmd::ReorderPins { from, to } => {
                pins::reorder(self.pins_mut(), from, to);
                self.sync_desk_pins();
                logutil::info(&format!("pin reorder {from} -> {to}"));
            }
            BarCmd::CloseWindow(hwnd) => {
                taskbar::close_window(hwnd);
                self.hide_popout(PopoutId::TaskMenu, event_loop);
            }
            BarCmd::CloseWindows(hwnds) => {
                for hwnd in hwnds {
                    taskbar::close_window(hwnd);
                }
                self.hide_popout(PopoutId::TaskMenu, event_loop);
            }
            BarCmd::OpenTaskMenu {
                hwnd,
                path,
                title,
                pinned,
            } => {
                let recent = jumplist::recent_for_task(hwnd, &path);
                if !recent.is_empty() {
                    logutil::info(&format!("jump recent {} for {path}", recent.len()));
                }
                self.task_menu_target = Some(TaskMenuTarget {
                    hwnd,
                    path,
                    title,
                    pinned,
                    recent,
                });
                self.show_popout(PopoutId::TaskMenu, event_loop);
            }
            BarCmd::ToggleWifi => {
                if self.quick_settings {
                    self.hide_popout(PopoutId::Volume, event_loop);
                    self.show_popout(PopoutId::Wifi, event_loop);
                } else {
                    self.toggle_popout(PopoutId::Wifi, event_loop);
                }
            }
            BarCmd::ToggleVolume => {
                self.volume_osd_until = None;
                self.quick_settings = false;
                self.toggle_popout(PopoutId::Volume, event_loop);
            }
            BarCmd::ToggleCalendar => {
                if self.quick_settings {
                    self.hide_popout(PopoutId::Volume, event_loop);
                }
                if !self.popout_visible(PopoutId::Calendar) {
                    let (year, month, _) = taskbar::local_ymd();
                    self.calendar_year = year;
                    self.calendar_month = month;
                }
                self.toggle_popout(PopoutId::Calendar, event_loop);
            }
            BarCmd::ToggleLanguage => self.toggle_popout(PopoutId::Language, event_loop),
            BarCmd::ToggleBattery => {
                if !self.popout_visible(PopoutId::Battery) {
                    self.brightness = status::read_brightness();
                }
                self.toggle_popout(PopoutId::Battery, event_loop);
            }
            BarCmd::SetBrightness { percent } => {
                self.brightness = status::set_brightness_percent(percent);
                if let Some(pop) = self.popout(PopoutId::Battery) {
                    pop.surface.window().request_redraw();
                }
                if self.quick_settings {
                    if let Some(pop) = self.popout(PopoutId::Volume) {
                        pop.surface.window().request_redraw();
                    }
                }
            }
            BarCmd::SelectLanguage(langid) => {
                taskbar::activate_input_layout(self.last_app_hwnd, langid);
                self.hide_popout(PopoutId::Language, event_loop);
                self.request_bar_redraw();
            }
            BarCmd::ShiftCalendar(delta) => {
                let (year, month) =
                    bar_logic::shift_month(self.calendar_year, self.calendar_month, delta);
                self.calendar_year = year;
                self.calendar_month = month;
            }
            BarCmd::CalendarToday => {
                let (year, month, _) = taskbar::local_ymd();
                self.calendar_year = year;
                self.calendar_month = month;
            }
            BarCmd::ToggleBluetooth => {
                if self.quick_settings {
                    self.hide_popout(PopoutId::Volume, event_loop);
                    self.prepare_bt_popout();
                    self.show_popout(PopoutId::Bluetooth, event_loop);
                } else {
                    self.toggle_popout(PopoutId::Bluetooth, event_loop);
                }
            }
            BarCmd::ToggleOverflow => {
                self.prepare_tray_overflow_size();
                self.toggle_overflow_panel(OverflowPanel::Tray, event_loop);
            }
            BarCmd::ToggleSeatOverflow => {
                self.toggle_overflow_panel(OverflowPanel::Windows, event_loop);
            }
            BarCmd::ClickTray(icon, double) => {
                if let Some(pop) = self.popout_mut(PopoutId::Overflow) {
                    pop.arm_focus_grace();
                }
                let click = if double { tray::NotifyClick::Double } else { tray::NotifyClick::Left };
                if !tray::click_notify_icon_button(&icon, click) {
                    logutil::info(&format!(
                        "tray LMB: no callback yet title={}",
                        icon.title
                    ));
                }
            }
            BarCmd::ContextTray(icon) => {
                // Keep overflow open — hiding it was the "ПКМ closes tray" bug.
                // Grace so focus moving to the app menu does not dismiss us.
                if let Some(pop) = self.popout_mut(PopoutId::Overflow) {
                    pop.ignore_focus_loss_until =
                        Instant::now() + Duration::from_millis(1500);
                }
                if !tray::click_notify_icon_button(&icon, tray::NotifyClick::Right) {
                    logutil::info(&format!(
                        "tray RMB: no callback yet title={}",
                        icon.title
                    ));
                }
            }
            BarCmd::ToggleCornerTray(key) => {
                let icon = self
                    .tray_icons
                    .iter()
                    .find(|icon| icon.pin_key() == key)
                    .cloned();
                let currently = self.settings.corner_tray.iter().any(|k| k == &key)
                    || icon.as_ref().is_some_and(|i| i.shown_on_taskbar());
                if currently {
                    self.settings.corner_tray.retain(|k| k != &key);
                } else if self.settings.corner_tray.len() < 8 {
                    self.settings.corner_tray.push(key.clone());
                }
                if let Some(icon) = icon {
                    let _ = tray::set_corner_preference(&icon, !currently);
                }
                settings::save(&self.settings);
                self.tray_icons = tray::list_notify_icons();
                self.request_bar_redraw();
                if self.popout_visible(PopoutId::Overflow)
                    && self.overflow_panel == OverflowPanel::Tray
                {
                    if let Some(pop) = self.popout(PopoutId::Overflow) {
                        pop.surface.window().request_redraw();
                    }
                }
            }
            BarCmd::ConnectWifiPassphrase { guid, ssid } => {
                let prompt = loc::owned(
                    format!("Пароль для «{ssid}»"),
                    format!("Password for '{ssid}'"),
                );
                if let Some(pass) = crate::shell_ops::prompt_text(
                    &prompt,
                    loc::t("Wi‑Fi", "Wi‑Fi"),
                    "",
                ) {
                    match status::connect_with_passphrase(guid, &ssid, &pass) {
                        Ok(()) => {
                            self.apply_wifi_snapshot(status::refresh_wifi());
                        }
                        Err(err) => {
                            logutil::info(&format!("wifi passphrase connect failed: {err}"));
                        }
                    }
                }
            }
            BarCmd::ConnectWifi { guid, profile } => {
                if status::connect_profile(guid, &profile) {
                    logutil::info(&format!("wifi connect profile={profile}"));
                } else {
                    logutil::info(&format!("wifi connect failed profile={profile}"));
                }
                self.apply_wifi_snapshot(status::list_wifi());
                self.status = status::probe();
            }
            BarCmd::SetWifiRadio { on } => {
                match status::set_wifi_radio(on) {
                    Ok(()) => logutil::info(&format!("wifi radio {}", if on { "on" } else { "off" })),
                    Err(err) => {
                        logutil::info(&format!("wifi radio failed: {err}"));
                        self.wifi_error = Some(err);
                    }
                }
                self.apply_wifi_snapshot(status::list_wifi());
                self.status = status::probe();
                if self.quick_settings {
                    if let Some(pop) = self.popout(PopoutId::Volume) {
                        pop.surface.window().request_redraw();
                    }
                }
            }
            BarCmd::RefreshWifi => {
                self.apply_wifi_snapshot(status::refresh_wifi());
                self.status = status::probe();
            }
            BarCmd::SetBluetooth { on } => {
                let _ = status::set_bluetooth_connectable(on);
                self.status = status::probe();
                self.refresh_bt_cached();
                if self.quick_settings {
                    if let Some(pop) = self.popout(PopoutId::Volume) {
                        pop.surface.window().request_redraw();
                    }
                }
            }
            BarCmd::SetVolume { percent } => {
                self.apply_volume_percent(percent, false, event_loop);
            }
            BarCmd::WheelVolume { percent } => {
                self.apply_volume_percent(percent, true, event_loop);
            }
            BarCmd::SetMute { muted } => {
                self.volume_state = audio::set_mute(muted);
            }
            // Bar ПКМ context: always show/reposition — never toggle-close on a second RMB.
            BarCmd::OpenSettings => self.show_popout(PopoutId::Settings, event_loop),
            BarCmd::OpenBarSettings => {
                self.hide_popout(PopoutId::Settings, event_loop);
                self.open_personalize(event_loop, PersonalizeTab::Taskbar);
            }
            BarCmd::Personalize(cmd) => self.apply_personalize_cmd(event_loop, cmd),
            BarCmd::Display(cmd) => self.apply_display_cmd(event_loop, cmd),
            BarCmd::Update(cmd) => self.apply_update_cmd(event_loop, cmd),
            BarCmd::Power(cmd) => self.apply_power_cmd(event_loop, cmd),
            BarCmd::Net(cmd) => self.apply_net_cmd(event_loop, cmd),
            BarCmd::Programs(cmd) => self.apply_programs_cmd(event_loop, cmd),
            BarCmd::Firewall(cmd) => self.apply_firewall_cmd(cmd),
            BarCmd::Devices(cmd) => self.apply_devices_cmd(cmd),
            BarCmd::Fonts(cmd) => self.apply_fonts_cmd(cmd),
            BarCmd::System(cmd) => self.apply_system_cmd(cmd),
            BarCmd::Builtin(cmd) => self.apply_builtin_cmd(cmd),
            BarCmd::Users(cmd) => self.apply_users_cmd(cmd),
            BarCmd::Clock(cmd) => self.apply_clock_cmd(cmd),
            BarCmd::Defaults(cmd) => self.apply_defaults_cmd(cmd),
            BarCmd::Security(cmd) => self.apply_security_cmd(cmd, event_loop),
            BarCmd::Sound(cmd) => self.apply_sound_cmd(cmd),
            BarCmd::Input(cmd) => self.apply_input_cmd(cmd),
            BarCmd::Bin(cmd) => self.apply_bin_cmd(cmd),
            BarCmd::Services(cmd) => self.apply_services_cmd(cmd),
            BarCmd::SysNav(page) => match page {
                SysPage::Hub => self.open_control_panel(event_loop),
                SysPage::Display => self.open_display(event_loop),
                SysPage::Update => self.open_update(event_loop),
                SysPage::Personalize => self.open_personalize(event_loop, PersonalizeTab::Look),
                page => self.open_sys_page(page, event_loop),
            },
            BarCmd::OpenTaskView => {
                self.hide_all_popouts(event_loop);
                self.open_desks_overview(event_loop);
            }
            BarCmd::SwitcherPick(index) => {
                self.switcher_index = index;
                self.switcher_commit(event_loop);
            }
            BarCmd::DesksSwitch(desk) => {
                self.hide_popout(PopoutId::DesksOverview, event_loop);
                self.switch_desk(desk);
            }
            BarCmd::DesksClose => self.hide_popout(PopoutId::DesksOverview, event_loop),
            BarCmd::DesksDrag => self.start_popout_drag(PopoutId::DesksOverview),
            BarCmd::DesksActivate { desk, hwnd } => {
                self.hide_popout(PopoutId::DesksOverview, event_loop);
                if desk != crate::desks::current() {
                    self.switch_desk(desk);
                }
                taskbar::activate(hwnd, false);
            }
            BarCmd::DesksMove { hwnd, desk } => {
                crate::desks::move_window_to(hwnd, desk);
                self.forget_tasks();
                logutil::info(&format!("desks: moved hwnd={hwnd} -> desk {desk}"));
                self.desks_entries = switcher::entries_all_desks(&self.our_hwnds()).into();
                if let Some(pop) = self.popout(PopoutId::DesksOverview) {
                    pop.surface.window().request_redraw();
                }
                self.request_bar_redraw();
            }
            BarCmd::OpenNotificationCenter => {
                self.hide_all_popouts(event_loop);
                hotkey::open_notification_center();
            }
            BarCmd::OpenCalendarDay { year, month, day } => {
                self.hide_all_popouts(event_loop);
                // Prefer the Windows Calendar protocol; falls back via ShellExecute.
                let uri = format!("ms-calendar:view=day&date={year}-{month:02}-{day:02}");
                taskbar::open_uri(&uri);
            }
            BarCmd::OpenSearch => self.open_search(event_loop),
            BarCmd::FilesEnter(path) => self.files_enter(path, event_loop),
            BarCmd::FilesOpen(path) => crate::files::open_path(&path),
            BarCmd::FilesGoUp => self.files_go_up(event_loop),
            BarCmd::FilesHistory { back, steps } => self.files_history(back, steps, event_loop),
            BarCmd::FilesRoots => self.files_show_roots(event_loop),
            BarCmd::FilesFilter(text) => self.files_set_filter(text, event_loop),
            BarCmd::FilesSearch(text) => self.files_start_search(text, event_loop),
            BarCmd::FilesNewFolder => self.files_new_folder(event_loop),
            BarCmd::FilesDragOut(index) => self.files_drag_out(index, event_loop),
            BarCmd::FilesNewWindow(path) => {
                if self.files_host {
                    self.files_new_window(Some(path), event_loop);
                }
            }
            BarCmd::FilesTab(k) => self.files_tab_activate(k, event_loop),
            BarCmd::FilesTabClose(k) => self.files_tab_close(k, event_loop),
            BarCmd::FilesTabNew(folder) => self.files_tab_new(folder, event_loop),
            BarCmd::FilesTabMove(from, to) => self.files_tab_move(from, to, event_loop),
            BarCmd::FilesTabDetach(k) => {
                if self.files_host && !self.files_tabs.is_empty() {
                    let folder = if k == self.files_tab_at {
                        self.files_cwd.clone()
                    } else {
                        let index = if k < self.files_tab_at { k } else { k - 1 };
                        self.files_tabs.get(index).and_then(|t| t.cwd.clone())
                    };
                    self.files_tab_close(k, event_loop);
                    self.files_new_window(folder, event_loop);
                }
            }
            BarCmd::FilesUndo => self.files_undo(event_loop),
            BarCmd::FilesView(view) => {
                // Table / icons and their size: this folder's own from now on (Explorer's) —
                // the other folders keep theirs; «Цей ПК» sets the default.
                let mut global = view;
                if let Some(cwd) = self.files_cwd.clone() {
                    let default = crate::files::view_options();
                    global.mode = default.mode;
                    global.icon_px = default.icon_px;
                    global.group = default.group;
                    self.files_remember_view(&cwd, view);
                }
                crate::files::set_view_options(global);
                self.files_reload(event_loop);
            }
            BarCmd::FilesClose => self.hide_popout(PopoutId::Files, event_loop),
            BarCmd::FilesDrag => self.start_popout_drag(PopoutId::Files),
            BarCmd::FilesBinRestore | BarCmd::FilesBinEmpty => {
                let Some(owner) = self.popout(PopoutId::Files).and_then(PopoutWin::hwnd) else {
                    return;
                };
                let done = if matches!(cmd, BarCmd::FilesBinRestore) {
                    crate::recycle::restore(owner, &self.files_selected_paths())
                } else {
                    crate::recycle::empty(owner)
                };
                if done {
                    self.files_reload(event_loop);
                }
            }
            BarCmd::FilesGoto(path) => {
                // The address bar's words: %VAR%, ~, shell:downloads, a path under the folder.
                let path = crate::files::resolve_address(&path.to_string_lossy(), self.files_cwd.as_deref())
                    .unwrap_or(path);
                if crate::recycle::is_bin(&path) {
                    self.files_enter(path, event_loop);
                } else if crate::files::is_shell_namespace(&path) {
                    crate::files::open_path(&path);
                } else if path.is_dir() || crate::files::server_of(&path).is_some() {
                    // `\\server` alone is no folder to Windows — its shares are its list.
                    self.files_enter(path, event_loop);
                } else if path.exists() {
                    crate::files::open_path(&path);
                }
            }
            BarCmd::FilesDelete(path) => {
                if crate::shell_ops::delete_to_recycle(None, &[path]) {
                    self.files_reload(event_loop);
                }
            }
            BarCmd::FilesRename(path) => self.files_rename(path, event_loop),
            BarCmd::FilesEject(root) => {
                // Windows asks the programs first — off the UI thread, then a message.
                std::thread::spawn(move || {
                    let text = match crate::removable::eject(&root) {
                        Ok(()) => loc::owned(
                            format!("Пристрій {} можна від'єднати.", root.display()),
                            format!("{} can be removed now.", root.display()),
                        ),
                        Err(why) => loc::owned(
                            format!("Не вдалося вилучити {}: {why}", root.display()),
                            format!("Could not remove {}: {why}", root.display()),
                        ),
                    };
                    crate::shell_ops::info_owned(None, &text, "LiteShell");
                });
            }
            BarCmd::FilesProperties(path) => {
                crate::shell_ops::show_properties(&path);
            }
            BarCmd::FilesShellMenu(item) => {
                self.files_shell_menu(item.into_iter().collect(), event_loop);
            }
            BarCmd::FilesSel(sel) => self.files_selection_cmd(sel, event_loop),
            BarCmd::FilesSortBy(key) => {
                let descending = self.files_sort.0 == key && !self.files_sort.1;
                self.files_sort = (key, descending);
                if let Some(cwd) = self.files_cwd.clone() {
                    self.files_remember_view(&cwd, crate::files::view_in(Some(&cwd)));
                }
                // The selection follows its paths through the new order.
                let keep = self.files_selected_paths();
                crate::files::sort_entries(&mut self.files_entries, key, descending);
                crate::files::group_entries(&mut self.files_entries, crate::files::view_in(self.files_cwd.as_deref()).group);
                self.files_selected = self
                    .files_entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| keep.contains(&e.path))
                    .map(|(i, _)| i)
                    .collect();
                self.files_focus = self.files_selected.first().copied();
                self.redraw_popout(PopoutId::Files, event_loop);
            }
            BarCmd::OpenWinX => self.show_popout(PopoutId::WinX, event_loop),
            BarCmd::OpenControlPanel => {
                self.hide_popout(PopoutId::Settings, event_loop);
                self.open_control_panel(event_loop);
            }
            BarCmd::CplClose => self.hide_popout(PopoutId::SysPage, event_loop),
            BarCmd::OpenWithLaunch(index) => self.open_with_launch(Some(index), event_loop),
            BarCmd::OpenWithBrowse => self.open_with_launch(None, event_loop),
            BarCmd::OpenWithAlways(always) => {
                if let Some(state) = self.open_with.as_mut() {
                    state.always = always;
                }
                self.request_popout_redraw(PopoutId::OpenWith);
            }
            BarCmd::OpenWithClose => self.hide_popout(PopoutId::OpenWith, event_loop),
            BarCmd::ClipPaste(index) => self.clip_paste(index, event_loop),
            BarCmd::ClipSelect(index) => {
                self.clip.selected = index;
                self.request_popout_redraw(PopoutId::ClipHistory);
            }
            BarCmd::ClipRemove(index) => {
                clip_history::remove(index);
                self.clip.items = clip_history::items();
                self.clip.selected = self.clip.selected.min(self.clip.items.len().saturating_sub(1));
                self.request_popout_redraw(PopoutId::ClipHistory);
            }
            BarCmd::ClipClear => {
                clip_history::clear();
                self.clip.items.clear();
                self.clip.selected = 0;
                self.request_popout_redraw(PopoutId::ClipHistory);
            }
            BarCmd::ClipClose => self.hide_popout(PopoutId::ClipHistory, event_loop),
            BarCmd::ClipDrag => self.start_popout_drag(PopoutId::ClipHistory),
            BarCmd::OpenWithDrag => self.start_popout_drag(PopoutId::OpenWith),
            BarCmd::BalloonClick => {
                // A toast: start its program, as clicking the banner would.
                let toast = self.balloon.as_ref().filter(|(b, _)| b.callback == 0).map(|(b, _)| b.uid);
                if let Some((id, aumid)) = self.toast_sender.take() {
                    if toast == Some(id) {
                        notifications::open_sender(&aumid, &self.bar_skip_hwnds());
                    }
                }
                if let Some((id, path)) = self.shot_open.take() {
                    if toast == Some(id) {
                        crate::snip_editor::spawn(&path);
                    }
                }
                self.end_balloon(tray::NIN_BALLOONUSERCLICK, event_loop);
            }
            BarCmd::BalloonClose => self.end_balloon(tray::NIN_BALLOONTIMEOUT, event_loop),
            BarCmd::CplDrag => self.start_popout_drag(PopoutId::SysPage),
            BarCmd::SetLiteShellShell => {
                match crate::shell_swap::set_liteshell_shell() {
                    Ok(host) => {
                        logutil::info(&format!(
                            "ui B1 Shell registered host={} — sign out to apply",
                            host.display()
                        ));
                    }
                    Err(err) => logutil::error(&format!("ui B1 set shell: {err}")),
                }
            }
            BarCmd::RestoreExplorerShell => {
                self.hide_all_popouts(event_loop);
                // restore_explorer_shell tears down desktop/SetShellWindow + work area
                // before starting Explorer; then exit 42 stops the host loop.
                crate::shell_swap::restore_explorer_shell();
                if crate::shell_swap::pending_exit_code().is_some() {
                    event_loop.exit();
                }
            }
            BarCmd::SetEdge(edge) => {
                let changed = self.settings.edge != edge;
                self.settings.edge = edge;
                self.persist_settings();
                if changed {
                    self.relock_menus_to_bar();
                }
                self.request_personalize_redraw();
            }
            BarCmd::LaunchCplAction(action) => self.run_cpl_action(event_loop, action),
            BarCmd::CplOpenCustom(target) => taskbar::open_uri(&target),
            BarCmd::RunCommand(line) => {
                self.hide_popout(PopoutId::Run, event_loop);
                self.run_execute(&line);
            }
            BarCmd::WinXLaunch(id) => {
                winx::launch(id);
                self.hide_popout(PopoutId::WinX, event_loop);
            }
            BarCmd::RefreshBluetooth => {
                self.status = status::probe();
                self.start_bt_scan();
            }
            cmd @ (BarCmd::ConnectBluetooth { .. }
            | BarCmd::DisconnectBluetooth { .. }
            | BarCmd::PairBluetooth { .. }) => self.start_bt_action(cmd),
            BarCmd::RefreshToasts => {
                self.refresh_toasts();
            }
            BarCmd::DismissToast { id } => {
                let outcome = notifications::dismiss(id);
                self.note_toast_removal(outcome);
            }
            BarCmd::ClearToasts => {
                let outcome = notifications::clear_all();
                self.note_toast_removal(outcome);
            }
            BarCmd::Media(media_cmd) => crate::media::command(media_cmd),
            BarCmd::ToggleToastsQuiet => {
                self.settings.toasts_quiet = !self.settings.toasts_quiet;
                settings::save(&self.settings);
                if self.settings.toasts_quiet {
                    self.toast_queue.clear();
                }
                logutil::info(&format!("ui toasts quiet={}", self.settings.toasts_quiet));
                self.request_popout_redraw(PopoutId::Calendar);
            }
            BarCmd::LaunchToastSender(aumid) => {
                self.dismiss_for_launch(event_loop);
                notifications::open_sender(&aumid, &self.bar_skip_hwnds());
            }
            BarCmd::OpenTaskMgr => {
                self.dismiss_for_launch(event_loop);
                taskbar::open_uri("taskmgr");
            }
            BarCmd::OpenRecycleBin => {
                self.dismiss_for_launch(event_loop);
                crate::files::open_path(std::path::Path::new(crate::recycle::BIN));
            }
            BarCmd::OpenLiteShellDir => {
                self.dismiss_for_launch(event_loop);
                let dir = crate::logutil::app_dir();
                taskbar::open_uri(&dir.to_string_lossy());
            }
            BarCmd::OpenSound => {
                self.dismiss_for_launch(event_loop);
                taskbar::open_uri("ms-settings:sound");
            }
            BarCmd::OpenWifiSettings => {
                self.dismiss_for_launch(event_loop);
                taskbar::open_uri("ms-settings:network-wifi");
            }
            BarCmd::OpenBtSettings => {
                self.dismiss_for_launch(event_loop);
                taskbar::open_uri("ms-settings:bluetooth");
            }
            BarCmd::OpenBtPairing => {
                self.dismiss_for_launch(event_loop);
                crate::shell_ops::open_bt_pairing_wizard();
            }
            BarCmd::OpenLanguageSettings => {
                self.dismiss_for_launch(event_loop);
                taskbar::open_uri("ms-settings:regionlanguage");
            }
            BarCmd::OpenPowerSettings => {
                self.dismiss_for_launch(event_loop);
                taskbar::open_uri("ms-settings:powersleep");
            }
            BarCmd::ToggleDesktop => {
                // Keep the bar; only dismiss flyouts. Win+D must not bury LiteShell.
                self.hide_all_popouts(event_loop);
                taskbar::toggle_desktop();
                if let Some(bar) = self.bar.as_ref() {
                    bar.window().set_visible(true);
                    bar.window().request_redraw();
                }
            }
            BarCmd::ReplaceSettings(next) => {
                let auto_hide_changed = self.settings.auto_hide != next.auto_hide;
                let displays_changed =
                    self.settings.show_on_all_displays != next.show_on_all_displays;
                let hide_native_changed =
                    self.settings.hide_native_taskbar != next.hide_native_taskbar;
                let bar_size_changed = (self.settings.bar_scale - next.bar_scale).abs() > f32::EPSILON
                    || self.settings.bar_island != next.bar_island
                    || self.settings.bar_dock != next.bar_dock;
                if bar_size_changed {
                    chrome::set_bar_scale(next.bar_scale);
                    chrome::set_bar_island(next.bar_island || next.bar_dock);
                    // The next paint measures the dock length anew.
                    chrome::set_dock_len(0.0);
                }
                chrome::set_task_indicator(next.task_indicator);
                let theme_changed = self.settings.theme != next.theme
                    || self.settings.panel_rgb != next.panel_rgb
                    || self.settings.accent_from_wallpaper != next.accent_from_wallpaper;
                let bar_look_changed = self.settings.bar_blocks != next.bar_blocks
                    || self.settings.task_indicator != next.task_indicator
                    || self.settings.extra_bar_modules != next.extra_bar_modules
                    || self.settings.status_order != next.status_order
                    || self.settings.launcher_order != next.launcher_order
                    || self.settings.apps_align != next.apps_align
                    || (self.settings.bar_opacity - next.bar_opacity).abs()
                    > f32::EPSILON
                    || self.settings.edge_accent_enabled != next.edge_accent_enabled
                    || self.settings.edge_accent_rgb != next.edge_accent_rgb;
                // The strip colour reaches DWM only while the window border uses it.
                let tiling_changed = self.settings.tiling != next.tiling;
                let window_accent_changed = self.settings.window_accent_enabled
                    != next.window_accent_enabled
                    || self.settings.accent_from_wallpaper != next.accent_from_wallpaper
                    || (next.window_accent_enabled
                        && self.settings.edge_accent_rgb != next.edge_accent_rgb)
                    || self.settings.window_accent_liteshell != next.window_accent_liteshell
                    || self.settings.window_accent_explorer != next.window_accent_explorer
                    || self.settings.window_accent_all != next.window_accent_all;
                let classic_chrome_changed = self.settings.classic_frame_chrome
                    != next.classic_frame_chrome
                    || theme_changed;
                let popout_opacity_changed =
                    (self.settings.popout_opacity - next.popout_opacity).abs() > f32::EPSILON;
                // Only the look differs (opacity, colours, accent): nothing moves, so no
                // bar re-place and no popout relock — those are what flicker on a drag.
                let look_only = {
                    let mut probe = next.clone();
                    probe.theme = self.settings.theme;
                    probe.panel_rgb = self.settings.panel_rgb;
                    probe.edge_accent_rgb = self.settings.edge_accent_rgb;
                    probe.edge_accent_enabled = self.settings.edge_accent_enabled;
                    probe.window_accent_enabled = self.settings.window_accent_enabled;
                    probe.window_accent_liteshell = self.settings.window_accent_liteshell;
                    probe.window_accent_explorer = self.settings.window_accent_explorer;
                    probe.window_accent_all = self.settings.window_accent_all;
                    probe.classic_frame_chrome = self.settings.classic_frame_chrome;
                    probe.bar_opacity = self.settings.bar_opacity;
                    probe.popout_opacity = self.settings.popout_opacity;
                    probe == self.settings
                };
                let declutter_on = next.declutter_shell_hosts
                    && !self.settings.declutter_shell_hosts;
                let declutter_off = !next.declutter_shell_hosts
                    && self.settings.declutter_shell_hosts;
                let indexer_on =
                    next.slim_search_indexer && !self.settings.slim_search_indexer;
                let indexer_off =
                    !next.slim_search_indexer && self.settings.slim_search_indexer;
                let quiet_bg_changed =
                    next.quiet_background_apps != self.settings.quiet_background_apps;
                self.settings = next;
                self.settings.normalize_opacity();
                if auto_hide_changed {
                    self.auto_hide_revealed = false;
                    self.auto_hide_hide_after = None;
                }
                if displays_changed {
                    self.need_sync_extra_bars = true;
                }
                if hide_native_changed {
                    crate::explorer_bar::sync_with_setting(self.settings.hide_native_taskbar);
                    self.last_bar_geom = None;
                }
                if bar_size_changed {
                    // New thickness: the bar window, the reserved work area and the flyouts
                    // beside it all follow on the next geometry pass.
                    self.last_bar_geom = None;
                    self.need_sync_extra_bars = true;
                    self.request_bar_redraw();
                }
                if declutter_on {
                    crate::slim_hosts::apply_taskbar_declutter();
                } else if declutter_off {
                    crate::slim_hosts::release_shellhost();
                    crate::slim_hosts::restore_declutter();
                }
                if indexer_on {
                    crate::slim_hosts::apply_indexer_slim();
                } else if indexer_off {
                    crate::slim_hosts::restore_indexer();
                }
                if quiet_bg_changed {
                    if self.settings.quiet_background_apps {
                        crate::slim_hosts::apply_background_leftovers();
                    } else {
                        crate::slim_hosts::restore_background_leftovers();
                    }
                }
                if theme_changed {
                    let was_dark = chrome::is_dark();
                    self.apply_chrome_style(false);
                    if chrome::is_dark() != was_dark {
                        self.apply_chrome_style(true);
                    }
                    self.request_bar_redraw();
                    self.request_visible_popouts();
                }
                if popout_opacity_changed {
                    self.apply_opacity_all();
                }
                if bar_look_changed {
                    self.request_bar_redraw();
                }
                if window_accent_changed {
                    crate::window_accent::configure(&self.settings);
                }
                if tiling_changed {
                    crate::tiling::set_enabled(self.settings.tiling);
                }
                if classic_chrome_changed {
                    crate::classic_chrome::configure(&self.settings);
                }
                settings::save(&self.settings);
                if !look_only {
                    self.relayout_after_settings();
                }
                if hide_native_changed {
                    self.place_bar();
                }
                self.request_personalize_redraw();
            }
            BarCmd::None => {}
        }
    }

    fn request_bar_redraw(&self) {
        if let Some(bar) = self.bar.as_ref() {
            bar.window().request_redraw();
        }
        for bar in &self.extra_bars {
            bar.window().request_redraw();
        }
    }

    fn request_visible_popouts(&self) {
        self.request_popouts(|_, _| true);
    }

    /// Clock ticks and repaints another surface asked for. The Control Panel hub shows
    /// nothing live, so it repaints only for itself — idle while the mouse is still.
    fn request_live_popouts(&self, source: Option<WindowId>) {
        self.request_popouts(|id, pop| {
            id != PopoutId::ControlPanel || source == Some(pop.window_id())
        });
    }

    fn request_popouts(&self, wanted: impl Fn(PopoutId, &PopoutWin) -> bool) {
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::ControlPanel,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::Run,
            PopoutId::OpenWith,
            PopoutId::ClipHistory,
            PopoutId::Balloon,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if let Some(pop) = self.popout(id) {
                if pop.visible && wanted(id, pop) {
                    pop.surface.window().request_redraw();
                }
            }
        }
    }

    fn popout_id_for(&self, window_id: WindowId) -> Option<PopoutId> {
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::ControlPanel,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::Run,
            PopoutId::OpenWith,
            PopoutId::ClipHistory,
            PopoutId::Balloon,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if self.popout(id).is_some_and(|pop| pop.window_id() == window_id) {
                return Some(id);
            }
        }
        None
    }
}

/// Logon noise (stray Win wake while the session settles) must not open Start.
const BOOT_TOGGLE_GRACE: Duration = Duration::from_millis(500);

impl ApplicationHandler<UserEvent> for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.files_host {
            self.resume_files_host(event_loop);
            return;
        }
        event_loop.set_control_flow(self.wait_flow());
        self.attach_displays(event_loop);
        // N7 — startup sweep: accent border on our windows and the already open ones.
        crate::window_accent::configure(&self.settings);
        crate::classic_chrome::configure(&self.settings);
        crate::tiling::set_enabled(self.settings.tiling);
        if std::mem::take(&mut self.pending_toggle) {
            self.toggle(event_loop);
        }
        if std::mem::take(&mut self.pending_files) {
            self.open_files_browser(event_loop);
        }
        if std::mem::take(&mut self.pending_search) {
            self.open_search(event_loop);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.files_host {
            self.files_activate(window_id);
            // The user's input wakes it; a repaint (an icon, a thumbnail) does not.
            if matches!(
                event,
                WindowEvent::CursorMoved { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::KeyboardInput { .. }
                    | WindowEvent::Focused(_)
                    | WindowEvent::Resized(_)
            ) {
                self.files_last_event = Instant::now();
                self.files_trimmed = false;
            }
        }
        let is_bar = self.bar.as_ref().is_some_and(|bar| bar.window_id() == window_id)
            || self
                .extra_bars
                .iter()
                .any(|bar| bar.window_id() == window_id);

        if is_bar {
            // Auto-hide on the bar's own cursor events: the pointer on the peek strip reveals
            // it, leaving it starts the hide delay.
            if self.settings.auto_hide
                && match &event {
                    WindowEvent::CursorEntered { .. } | WindowEvent::CursorMoved { .. } => !self.auto_hide_revealed,
                    WindowEvent::CursorLeft { .. } => true,
                    _ => false,
                }
            {
                self.tick_auto_hide();
            }
            match &event {
                WindowEvent::CloseRequested => {
                    logutil::info("taskbar CloseRequested ignored (bar stays)");
                    return;
                }
                WindowEvent::Focused(false) => {
                    self.clear_thumb_preview();
                }
                WindowEvent::CursorLeft { .. } => {
                    self.clear_thumb_preview();
                    self.request_bar_redraw();
                }
                WindowEvent::MouseInput { state, .. } => {
                    if matches!(*state, winit::event::ElementState::Pressed) {
                        self.clear_thumb_preview();
                        if self.task_nav.is_some() {
                            self.task_nav = None;
                            self.request_bar_redraw();
                        }
                    }
                }
                WindowEvent::Destroyed => {
                    if self.bar.as_ref().is_some_and(|bar| bar.window_id() == window_id) {
                    logutil::error("taskbar window destroyed unexpectedly");
                    self.bar = None;
                    } else {
                        self.extra_bars.retain(|bar| bar.window_id() != window_id);
                        self.need_sync_extra_bars = true;
                    }
                    return;
                }
                WindowEvent::RedrawRequested => {
                    self.redraw_bar(event_loop);
                    return;
                }
                WindowEvent::DroppedFile(path) => {
                    let path = path.to_string_lossy().into_owned();
                    if pins::pin_from_path(self.pins_mut(), &path) {
                        self.sync_desk_pins();
                        logutil::info(&format!("pin dropped onto bar: {path}"));
                        self.request_bar_redraw();
                    }
                    return;
                }
                WindowEvent::Resized(physical_size) => {
                    if let Some(bar) = self.bar.as_mut().filter(|bar| bar.window_id() == window_id)
                    {
                        bar.resize(*physical_size);
                        bar.enforce_locked_geom();
                    }
                    for bar in &mut self.extra_bars {
                        if bar.window_id() == window_id {
                            bar.resize(*physical_size);
                            bar.enforce_locked_geom();
                        }
                    }
                    if let Some((_, _, w, h, _, _, _)) = bar_geom(&self.settings) {
                        let locked = PhysicalSize::new(w as u32, h as u32);
                        if *physical_size != locked {
                            self.last_bar_geom = None;
                            self.place_bar();
                        }
                    }
                }
                _ => {}
            }
            if let Some(bar) = self.bar.as_mut().filter(|bar| bar.window_id() == window_id) {
                if bar.on_window_event(&event) {
                    bar.window().request_redraw();
                }
            }
            for bar in &mut self.extra_bars {
                if bar.window_id() == window_id && bar.on_window_event(&event) {
                    bar.window().request_redraw();
                }
            }
            return;
        }

        let Some(id) = self.popout_id_for(window_id) else {
            return;
        };
        match &event {
            WindowEvent::CloseRequested => {
                self.hide_popout(id, event_loop);
                return;
            }
            WindowEvent::Destroyed => {
                logutil::error(&format!("{:?} window destroyed unexpectedly", id));
                if let Some(hwnd) = self.popout(id).and_then(PopoutWin::hwnd) {
                    unregister_free_popout(hwnd);
                }
                match id {
                    PopoutId::Start => self.start = None,
                    PopoutId::Wifi => self.wifi = None,
                    PopoutId::Volume => self.volume = None,
                    PopoutId::Bluetooth => self.bluetooth = None,
                    PopoutId::Overflow => self.overflow = None,
                    PopoutId::TaskMenu => self.task_menu = None,
                    PopoutId::Settings => self.settings_win = None,
                    PopoutId::ControlPanel => self.cpl_win = None,
                    PopoutId::WinX => self.winx = None,
                    PopoutId::Calendar => self.calendar = None,
                    PopoutId::Language => self.language = None,
                    PopoutId::Battery => self.battery = None,
                    PopoutId::Files => self.files = None,
                    PopoutId::Personalize => self.personalize = None,
                    PopoutId::Display => self.display = None,
                    PopoutId::Update => self.update_win = None,
                    PopoutId::SysPage => self.sys_page_win = None,
                    PopoutId::Run => self.run_win = None,
                    PopoutId::OpenWith => self.open_with_win = None,
                    PopoutId::ClipHistory => self.clip_win = None,
                    PopoutId::Balloon => self.balloon_win = None,
                    PopoutId::Switcher => self.switcher_win = None,
                    PopoutId::DesksOverview => self.desks_win = None,
                }
                return;
            }
            WindowEvent::Focused(focused) => {
                if *focused {
                    if let Some(pop) = self.popout_mut(id) {
                        pop.saw_focus = true;
                    }
                    if id == PopoutId::Volume {
                        self.volume_osd_until = None;
                    }
                } else {
                    let saw = self.popout(id).is_some_and(|pop| pop.saw_focus);
                    if saw && self.should_hide_popout(id) {
                        if id == PopoutId::Start {
                            self.start_focus_hidden_at = Some(Instant::now());
                        }
                        self.hide_popout(id, event_loop);
                        return;
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                if id == PopoutId::TaskMenu
                    && self.task_menu_target.is_none()
                    && self.popout_visible(id)
                {
                    self.hide_popout(id, event_loop);
                    return;
                }
                let parked = self
                    .popout(id)
                    .is_some_and(|pop| pop.visible && pop.surface.hold_offscreen);
                if parked {
                    // A fit changed the size on screen: paint the new size, then reveal.
                    let settled = self.paint_parked_popout(id, event_loop);
                    if self.popout_visible(id) {
                        self.reveal_popout(id, settled);
                    }
                } else {
                    self.redraw_popout(id, event_loop);
                }
                return;
            }
            WindowEvent::Resized(physical_size) => {
                // The size the window has now, not the event's: a queued `Resized` of a size
                // already undone, adopted, made the next relock undo the current one — the
                // window flipped between two sizes without end and took no snap.
                let size = self
                    .popout(id)
                    .map_or(*physical_size, |pop| pop.surface.window().inner_size());
                self.adopt_user_resize(id, size);
                if let Some(pop) = self.popout_mut(id) {
                    pop.surface.resize(size);
                    pop.surface.enforce_locked_geom();
                }
            }
            WindowEvent::Moved(_) => self.note_popout_moved(id),
            // Explorer's list keys, before egui: it turns Ctrl+C / X into its own events
            // and drops Ctrl+V when the clipboard holds files rather than text.
            WindowEvent::ModifiersChanged(mods) if id == PopoutId::Files => {
                self.files_mods = mods.state();
            }
            // Mouse buttons 4 / 5: Back / Forward, as in Explorer.
            WindowEvent::MouseInput {
                state: winit::event::ElementState::Pressed,
                button: button @ (winit::event::MouseButton::Back | winit::event::MouseButton::Forward),
                ..
            } if id == PopoutId::Files => {
                self.files_history(*button == winit::event::MouseButton::Back, 1, event_loop);
                return;
            }
            WindowEvent::KeyboardInput { event: key, is_synthetic: false, .. }
                if id == PopoutId::Files =>
            {
                if self.files_key(key, event_loop) {
                    return;
                }
            }
            _ => {}
        }
        let visible = self.popout_visible(id);
        if let Some(pop) = self.popout_mut(id) {
            if pop.surface.on_window_event(&event) && visible {
                pop.surface.window().request_redraw();
            }
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ToggleMenu => self.toggle(event_loop),
            UserEvent::OpenSearch => self.open_search(event_loop),
            UserEvent::OpenRun => self.open_run(event_loop),
            UserEvent::DismissFlyouts => {
                self.clear_thumb_preview();
                self.hide_dismissible_popouts(event_loop);
            }
            UserEvent::ForeignWindowActivated(hwnd) => {
                // Rename prompt / thumbnail preview are LiteShell's too, though not listed.
                let exe = crate::icons::exe_path_for_window(HWND(hwnd as *mut c_void));
                let shellhost = std::path::Path::new(&exe)
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("ShellHost.exe"));
                if hwnd != 0 && shellhost {
                    // The stock Quick Settings / notification surfaces (Win+A reached
                    // ShellHost before LiteShell — its hook got ahead): hide them, keep
                    // LiteShell's flyouts, and put LiteShell's hook first again.
                    let hidden = crate::slim_hosts::rehide_shellhost_surfaces();
                    let frozen = if self.settings.declutter_shell_hosts {
                        crate::slim_hosts::freeze_shellhost()
                    } else {
                        0
                    };
                    crate::hotkey::request_rehook();
                    logutil::info(&format!(
                        "ui ShellHost surface {hwnd:#x} activated — hid {hidden}, froze {frozen}, rehook asked"
                    ));
                } else if hwnd != 0
                    && !self.our_hwnds().contains(&hwnd)
                    && !hwnd_in_this_process(hwnd)
                {
                    let open = DISMISSIBLE_POPOUTS
                        .iter()
                        .copied()
                        .filter(|id| self.popout_visible(*id))
                        .collect::<Vec<_>>();
                    if !open.is_empty() {
                        // Which window took over — a flyout that closes by itself says why.
                        let h = HWND(hwnd as *mut c_void);
                        let mut class = [0u16; 64];
                        let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClassNameW(h, &mut class) }
                            .max(0) as usize;
                        logutil::info(&format!(
                            "ui foreign activate {hwnd:#x} class={} exe={} closes {open:?}",
                            String::from_utf16_lossy(&class[..n]),
                            crate::icons::exe_path_for_window(h)
                        ));
                    }
                    self.clear_thumb_preview();
                    self.hide_dismissible_popouts(event_loop);
                }
            }
            UserEvent::OpenExplorer => {
                self.task_nav = None;
                self.open_files_browser(event_loop);
            }
            UserEvent::ToggleQuickSettings => self.toggle_quick_settings(event_loop),
            UserEvent::ToggleCalendar => {
                self.task_nav = None;
                self.apply_bar_cmd(event_loop, BarCmd::ToggleCalendar);
            }
            UserEvent::ActivateTask { index, mods } => {
                self.task_nav = None;
                self.activate_task_number(event_loop, index, mods);
            }
            UserEvent::TaskNavigate(nav) => self.on_task_nav(event_loop, nav),
            UserEvent::DeskDelta { delta } => {
                let next = (crate::desks::current() as i32 + delta)
                    .rem_euclid(crate::desks::DESK_COUNT as i32) as usize;
                self.switch_desk(next);
            }
            UserEvent::AltTabStep { backward, focus } => self.switcher_step(event_loop, backward, focus),
            UserEvent::BarChanged => {
                crate::bar_events::bump(crate::bar_events::Stat::BarChanged);
                self.on_bar_changed();
            }
            UserEvent::FullscreenCheck => {
                if crate::fullscreen::take_pending() {
                    let fg = unsafe { GetForegroundWindow() }.0 as isize;
                    self.sync_bars_under_fullscreen(fg);
                }
            }
            UserEvent::AltTabCommit => self.switcher_commit(event_loop),
            UserEvent::AltTabCancel => {
                if self.switcher_open {
                    self.clear_thumb_preview();
                    self.hide_popout(PopoutId::Switcher, event_loop);
                }
            }
            UserEvent::OpenDesksOverview => self.open_desks_overview(event_loop),
            UserEvent::Window(WindowKey::OpenSettings) => self.open_control_panel(event_loop),
            UserEvent::Window(WindowKey::ClipboardHistory) => self.open_clip_history(event_loop),
            UserEvent::Window(WindowKey::ToggleTiling) => {
                self.settings.tiling = !self.settings.tiling;
                settings::save(&self.settings);
                crate::tiling::set_enabled(self.settings.tiling);
            }
            UserEvent::Window(WindowKey::Project) => self.open_display(event_loop),
            UserEvent::Window(WindowKey::SystemProperties) => self.run_cpl_action(
                event_loop,
                cpl::CplAction::Classic {
                    file: "sysdm.cpl",
                    params: None,
                    thin_explorer: false,
                },
            ),
            UserEvent::Window(key) => crate::window_snap::apply(key),
            UserEvent::Screenshot(kind) => self.take_screenshot(event_loop, kind),
            UserEvent::ShotDone(done) => self.show_shot_banner(done, event_loop),
            UserEvent::RequestRedraw(source) => {
                crate::bar_events::bump(crate::bar_events::Stat::RequestRedraw);
                self.request_bar_redraw();
                self.request_live_popouts(source);
            }
            UserEvent::StartIconReady { key, rgba, px } => {
                self.apply_start_icon(key, rgba, px);
            }
            UserEvent::OpenPersonalize => {
                self.task_nav = None;
                self.open_personalize(event_loop, PersonalizeTab::Look);
            }
            UserEvent::WallpaperThumb {
                generation,
                path,
                thumb,
            } => self.apply_wallpaper_thumb(generation, path, thumb),
            UserEvent::FloatingSettled => {
                self.save_popout_sizes();
                self.request_visible_popouts();
            }
            UserEvent::PersonalizeApplied(result) => {
                if let Err(err) = result {
                    self.personalize_state.status = loc::owned(
                        format!("Не вдалося встановити шпалери: {err}"),
                        format!("Could not set the wallpaper: {err}"),
                    );
                }
                self.request_personalize_redraw();
            }
            UserEvent::OpenDisplay => {
                self.task_nav = None;
                self.open_display(event_loop);
            }
            UserEvent::DisplayDone(outcome) => self.on_display_done(outcome),
            UserEvent::OpenWith(path, assign) => self.open_open_with(path, assign, event_loop),
            UserEvent::Balloon(balloon) => {
                self.toast_sender = None;
                self.show_balloon(balloon, event_loop);
            }
            UserEvent::Toast(toast) => {
                if self.popout_visible(PopoutId::Calendar) {
                    self.refresh_toasts();
                }
                if self.settings.toasts_quiet {
                    logutil::info(&format!("ui toast {} kept quiet (Не турбувати)", toast.id));
                } else if self.balloon.is_some() {
                    // One at a time, as Windows stacks them: the next shows when this goes.
                    const QUEUE_MAX: usize = 5;
                    if self.toast_queue.len() == QUEUE_MAX {
                        self.toast_queue.pop_front();
                    }
                    self.toast_queue.push_back(toast);
                } else {
                    self.show_toast(toast, event_loop);
                }
            }
            UserEvent::FilesRedraw => {
                self.files_each_window(event_loop, &mut |app, event_loop| {
                    if app.popout_visible(PopoutId::Files) {
                        app.redraw_popout(PopoutId::Files, event_loop);
                    }
                });
            }
            UserEvent::FilesChanged(path) => {
                self.files_each_window(event_loop, &mut |app, event_loop| {
                    // The bin is watched through its `$Recycle.Bin` folder.
                    let shown = app.files_cwd.as_deref() == Some(path.as_path())
                        || (app.files_in_bin() && crate::recycle::is_inside_bin(&path));
                    if shown && app.popout_visible(PopoutId::Files) {
                        app.files_reload(event_loop);
                    }
                });
            }
            UserEvent::OpenFilesAt(path) if !self.files_host => {
                crate::files_host::open((!path.as_os_str().is_empty()).then_some(path.as_path()));
            }
            UserEvent::FilesSelectIn(hwnd, path) => {
                self.files_activate(WindowId::from(hwnd as u64));
                self.files_enter_at(path, event_loop);
                self.activate_popout_foreground(PopoutId::Files);
                self.redraw_popout(PopoutId::Files, event_loop);
            }
            UserEvent::OpenFilesAt(path) if self.files_host && self.files.is_some() => {
                // «Відкрити розташування файлу»: its folder, the file selected.
                if path.is_file() {
                    if let Some(parent) = path.parent().map(std::path::Path::to_path_buf) {
                        crate::files_shellwindow::register_pending(&parent);
                        self.files_new_window(Some(parent), event_loop);
                        self.files_select_path(&path);
                        self.redraw_popout(PopoutId::Files, event_loop);
                        return;
                    }
                }
                if path.is_dir() {
                    crate::files_shellwindow::register_pending(&path);
                }
                // A folder opened anywhere: a window of its own, as Explorer opens one.
                self.files_new_window(Some(path), event_loop);
            }
            UserEvent::OpenFilesAt(path) => {
                self.open_files_browser(event_loop);
                if self.popout_visible(PopoutId::Files) && !path.as_os_str().is_empty() {
                    self.files_enter(path, event_loop);
                }
            }
            UserEvent::OpenUpdate => {
                self.task_nav = None;
                self.open_update(event_loop);
            }
            UserEvent::UpdateDone(outcome) => self.on_update_done(outcome),
            UserEvent::OpenSysPage(page) => {
                self.task_nav = None;
                self.open_sys_page(page, event_loop);
            }
            UserEvent::PowerLoaded(snap) => self.on_power_loaded(snap, event_loop),
            UserEvent::PowerAdminDone(result) => self.on_power_admin_done(result),
            UserEvent::NetLoaded(snap) => self.on_net_loaded(snap, event_loop),
            UserEvent::NetAdminDone(result) => self.on_net_admin_done(result),
            UserEvent::NetChanged => self.on_net_changed(),
            UserEvent::BtScanned(devices) => self.on_bt_scanned(devices),
            UserEvent::BtActionDone {
                address,
                paired,
                result,
            } => self.on_bt_action_done(address, paired, result),
            UserEvent::ProgramsLoaded(snap) => self.on_programs_loaded(snap, event_loop),
            UserEvent::ProgramsActionDone(result) => self.on_programs_action_done(result),
            UserEvent::FirewallLoaded(snap) => self.on_firewall_loaded(snap, event_loop),
            UserEvent::FirewallAdminDone(result) => self.on_firewall_admin_done(result),
            UserEvent::DevicesLoaded(snap) => self.on_devices_loaded(snap, event_loop),
            UserEvent::FontsLoaded(snap) => self.on_fonts_loaded(snap, event_loop),
            UserEvent::SystemLoaded(snap) => self.on_system_loaded(snap, event_loop),
            UserEvent::BuiltinLoaded(snap) => self.on_builtin_loaded(snap, event_loop),
            UserEvent::BuiltinDone(result) => self.on_builtin_done(result),
            UserEvent::UsersLoaded(snap) => self.on_users_loaded(snap, event_loop),
            UserEvent::UsersDone(result) => self.on_users_done(result),
            UserEvent::ClockLoaded(snap) => self.on_clock_loaded(snap, event_loop),
            UserEvent::ClockDone(result) => self.on_clock_done(result),
            UserEvent::DefaultsLoaded(snap) => self.on_defaults_loaded(snap, event_loop),
            UserEvent::SecurityLoaded(snap) => self.on_security_loaded(snap, event_loop),
            UserEvent::SecurityDone(result) => self.on_security_done(result),
            UserEvent::SoundLoaded(snap) => self.on_sound_loaded(snap, event_loop),
            UserEvent::SoundDone(result) => self.on_sound_done(result),
            UserEvent::InputLoaded(snap) => self.on_input_loaded(snap, event_loop),
            UserEvent::InputDone(result) => self.on_input_done(result),
            UserEvent::BinLoaded(snap) => self.on_bin_loaded(snap, event_loop),
            UserEvent::ServicesLoaded(snap) => self.on_services_loaded(snap, event_loop),
            UserEvent::ServicesDone(result) => self.on_services_done(result),
            UserEvent::PinRequest(request) => {
                match request {
                    pins::PinRequest::Pin(path) => {
                        if pins::pin_from_path(self.pins_mut(), &path) {
                            self.sync_desk_pins();
                            logutil::info(&format!("pin add (desktop) {path}"));
                        }
                    }
                    pins::PinRequest::Toggle { path, title } => {
                        let now_pinned = pins::toggle(self.pins_mut(), path.clone(), title);
                        self.sync_desk_pins();
                        logutil::info(&format!(
                            "pin {} (desktop) {path}",
                            if now_pinned { "add" } else { "remove" }
                        ));
                    }
                }
                self.request_bar_redraw();
            }
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if !self.files_host {
            crate::bar_events::bump(crate::bar_events::Stat::Wake);
        }
        // The tick is due (also when other events woke the loop past its time).
        let due = match cause {
            StartCause::ResumeTimeReached { .. } => true,
            StartCause::WaitCancelled { requested_resume: Some(at), .. } => Instant::now() >= at,
            _ => false,
        };
        if due && self.files_host {
            // The Files process is no shell: only egui's later repaints of its windows. Its
            // trim timer (`about_to_wait`) made this due, and the shell's ticks below ran
            // here — a second tray host, the Run keys started again, the tray hook injected
            // into the bar, a status popout painted that panicked (2026-11-24).
            for source in take_due_repaints(Instant::now()) {
                self.request_live_popouts(Some(source));
            }
            return;
        }
        if due {
            crate::bar_events::bump(crate::bar_events::Stat::Due);
            self.note_last_app_hwnd();
            self.tick_dismiss();
            self.tick_launch_dismiss(event_loop);
            self.tick_wifi_refresh();
            self.tick_bt_refresh();
            self.tick_volume_osd(event_loop);
            self.tick_balloon(event_loop);
            self.tick_display_confirm();
            self.tick_auto_hide();
            // The clock face moved (minute, or second with seconds on): the bar and the
            // calendar repaint — nothing else does on a timer.
            let (hour, minute, second, _) = crate::bar_events::local_clock();
            let face = (hour, minute, if self.settings.clock_seconds { second } else { 0 });
            if face != self.clock_drawn {
                self.clock_drawn = face;
                self.request_bar_redraw();
                if let Some(pop) = self.popout(PopoutId::Calendar).filter(|pop| pop.visible) {
                    pop.surface.window().request_redraw();
                }
            }
            if self.housekeeping_at.elapsed() >= HOUSEKEEPING {
                self.housekeeping();
            }
            let due = take_due_repaints(Instant::now());
            if !due.is_empty() {
                self.request_bar_redraw();
                for source in due {
                    self.request_live_popouts(Some(source));
                }
            }
            event_loop.set_control_flow(self.wait_flow());
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.files_host {
            // Idle a few seconds: the working set back to the system (the GL driver, fonts,
            // textures are paged in again on the next frame — what Explorer's windows get).
            const TRIM_AFTER: Duration = Duration::from_secs(3);
            if self.files_trimmed {
                event_loop.set_control_flow(ControlFlow::Wait);
            } else if self.files_last_event.elapsed() >= TRIM_AFTER {
                unsafe {
                    let _ = windows::Win32::System::Threading::SetProcessWorkingSetSize(
                        windows::Win32::System::Threading::GetCurrentProcess(),
                        usize::MAX,
                        usize::MAX,
                    );
                }
                self.files_trimmed = true;
                event_loop.set_control_flow(ControlFlow::Wait);
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(self.files_last_event + TRIM_AFTER));
            }
            return;
        }
        self.note_last_app_hwnd();
        self.tick_foreground(event_loop);
        event_loop.set_control_flow(self.wait_flow());
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // The Files host owns nothing of the shell: no work area, taskbar, accent borders or
        // frozen ShellHost to give back — only its own windows (and the size the user chose).
        if self.files_host {
            self.save_popout_sizes();
            crate::files_shellwindow::forget_all();
            logutil::info("files host: exiting — GL objects");
            for id in [PopoutId::Files, PopoutId::OpenWith] {
                if let Some(pop) = self.popout_mut(id) {
                    pop.surface.destroy();
                }
            }
            logutil::info("files host: exiting — done");
            return;
        }
        // Windows other desks keep hidden come back (no desk switching without the shell).
        crate::desks::show_all_hidden();
        crate::slim_hosts::release_shellhost();
        crate::slim_hosts::release_stray_hosts();
        self.close_wallpaper_picker();
        self.save_popout_sizes();
        for id in [
            PopoutId::Start,
            PopoutId::Wifi,
            PopoutId::Volume,
            PopoutId::Bluetooth,
            PopoutId::Overflow,
            PopoutId::TaskMenu,
            PopoutId::Settings,
            PopoutId::ControlPanel,
            PopoutId::WinX,
            PopoutId::Calendar,
            PopoutId::Language,
            PopoutId::Battery,
            PopoutId::Files,
            PopoutId::Personalize,
            PopoutId::Display,
            PopoutId::Update,
            PopoutId::SysPage,
            PopoutId::Run,
            PopoutId::OpenWith,
            PopoutId::ClipHistory,
            PopoutId::Balloon,
            PopoutId::Switcher,
            PopoutId::DesksOverview,
        ] {
            if let Some(pop) = self.popout_mut(id) {
                pop.surface.destroy();
            }
        }
        if let Some(bar) = self.bar.as_mut() {
            bar.destroy();
        }
        for bar in &mut self.extra_bars {
            if let Some(hwnd) = bar.hwnd() {
                work_area::unregister_appbar(hwnd);
            }
            bar.destroy();
        }
        self.extra_bars.clear();
        crate::window_accent::reset_all();
        crate::classic_chrome::reset_all();
        work_area::restore();
        crate::explorer_bar::show_native_taskbars();
        logutil::error("winit event loop exiting");
    }
}

fn paint_flyout(
    ctx: &egui::Context,
    groups: &[StartGroup],
    textures: &crate::icon_atlas::IconAtlas,
    query: &mut String,
    selected: &mut usize,
    focus_search: &mut bool,
    pins: &[Pin],
    folders: &[LauncherFolder],
    open_folder: Option<&str>,
    hidden: &[String],
    hidden_cats: &[String],
    overrides: &HashMap<String, String>,
    show_hidden: bool,
) -> FlyoutCmd {
    // While searching, `filtered` is exactly what the result grid shows (same order), so
    // arrows / Enter act on a visible cell: hidden icons are out, foldered apps are in.
    let searching = !query.trim().is_empty();
    let search_id = egui::Id::new("liteshell-search");
    let filtered_groups: Vec<(&str, Vec<&StartItem>)> = groups
        .iter()
        .filter_map(|group| {
            let items: Vec<&StartItem> = group
                .items
                .iter()
                .filter(|item| crate::catalog::name_matches_query(&item.name, query))
                .filter(|item| {
                    !searching
                        || show_hidden
                        || !(hidden_apps::contains(hidden, &launcher_path_for_item(item))
                            || hidden_apps::contains(hidden, &pin_path_for_item(item)))
                })
                .collect();
            if items.is_empty() {
                None
            } else {
                Some((group.name.as_str(), items))
            }
        })
        .collect();
    // Best match first: within a group by score, groups by their best item.
    let mut filtered_groups = filtered_groups;
    if searching {
        let score = |item: &StartItem| crate::launcher::score(&item.name, query).unwrap_or(0);
        for (_, items) in filtered_groups.iter_mut() {
            items.sort_by_key(|item| std::cmp::Reverse(score(item)));
        }
        filtered_groups.sort_by_key(|(_, items)| {
            std::cmp::Reverse(items.first().map_or(0, |item| score(item)))
        });
    }
    let filtered: Vec<&StartItem> = filtered_groups
        .iter()
        .flat_map(|(_, items)| items.iter().copied())
        .collect();
    let calc_result = searching.then(|| crate::launcher::calc(query)).flatten();
    let cpl_hits: Vec<&'static cpl::CplItem> = if searching && calc_result.is_none() {
        let mut hits: Vec<(u32, &'static cpl::CplItem)> = cpl::items()
            .iter()
            .filter_map(|item| crate::launcher::score(item.title(), query).map(|s| (s, item)))
            .filter(|(s, _)| *s >= 400)
            .collect();
        hits.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
        hits.into_iter().take(4).map(|(_, item)| item).collect()
    } else {
        Vec::new()
    };
    if *selected >= filtered.len() {
        *selected = filtered.len().saturating_sub(1);
    }

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        if open_folder.is_some() {
            return FlyoutCmd::OpenFolder(String::new());
        }
        return FlyoutCmd::Hide;
    }
    // Keyboard selection exists only for search results. With an empty query Enter used to
    // launch the first catalog item, and it also swallowed Enter from the folder-rename field.
    let other_field_focused = ctx.memory(|m| m.focused().is_some_and(|id| id != search_id));
    let mut selection_moved = false;
    if let Some(result) = calc_result.as_ref().filter(|_| !other_field_focused) {
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            return FlyoutCmd::CopyText(result.clone());
        }
    }
    if searching && !other_field_focused {
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) && !filtered.is_empty() {
            *selected = (*selected + 1).min(filtered.len() - 1);
            selection_moved = true;
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
            *selected = selected.saturating_sub(1);
            selection_moved = true;
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) && !filtered.is_empty() {
            let index = (*selected).min(filtered.len() - 1);
            return FlyoutCmd::Launch(filtered[index].clone());
        }
    }

    let selected_now = *selected;
    let mut cmd = FlyoutCmd::None;
    egui::CentralPanel::default()
        .frame(
            Frame::new()
                .fill(chrome::panel())
                .inner_margin(Margin::same(chrome::PAD_PANEL))
                .corner_radius(chrome::panel_rounding())
                .shadow(chrome::panel_shadow()),
        )
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(12.0, 10.0);
            Frame::new()
                .fill(chrome::elevated())
                .corner_radius(chrome::pill_rounding())
                .inner_margin(Margin::symmetric(14, chrome::PAD_PILL))
                .show(ui, |ui| {
                    let hint = loc::t(
                        "Шукайте ярлики, файли, програми",
                        "Search shortcuts, files, apps",
                    );
                    // Built-in hint uses visuals.weak_text_color (set in chrome::apply).
                    // egui paints it whenever the buffer is empty — including while focused.
                    let edit = egui::TextEdit::singleline(query)
                        .desired_width(f32::INFINITY)
                        .frame(false)
                        .margin(Margin::symmetric(4, 2))
                        .text_color(chrome::text())
                        .id(search_id)
                        .hint_text(RichText::new(hint).color(chrome::muted()).size(14.0));
                    let output = edit.show(ui);
                    let search = text_edit_menu(output.response, query);
                    if search.changed() {
                        // New result set — the old index would point at an unrelated app.
                        *selected = 0;
                    }
                    if *focus_search {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Focus);
                        ui.memory_mut(|m| m.request_focus(search_id));
                        search.request_focus();
                        if search.has_focus() {
                            *focus_search = false;
                        } else {
                            ui.ctx().request_repaint();
                        }
                    }
                    // Fallback caret: egui skips painting when RawInput.focused is false
                    // even if the TextEdit has widget focus (Win32 FG≠GetFocus race).
                    if search.has_focus() && !ui.input(|i| i.focused) {
                        if let Some(range) = output.cursor_range {
                            let local = output.galley.pos_from_cursor(range.primary);
                            let caret = local.translate(output.galley_pos.to_vec2());
                            let on = (ui.input(|i| i.time) % 1.0) < 0.55;
                            if on {
                                ui.painter().line_segment(
                                    [caret.center_top(), caret.center_bottom()],
                                    Stroke::new(2.0_f32, chrome::text()),
                                );
                            }
                            ui.ctx().request_repaint_after(Duration::from_millis(80));
                        }
                    }
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                    let label = if show_hidden {
                        loc::t("Приховані значки: видимі", "Hidden icons: visible")
                    } else {
                        loc::t("Показати приховані значки", "Show hidden icons")
                    };
                    if ui
                        .add(
                            Button::new(label)
                                .fill(chrome::elevated())
                                .sense(Sense::click()),
                        )
                        .clicked()
                    {
                        cmd = FlyoutCmd::ToggleShowHidden;
                    }
                });
                ui.add_space(6.0);
                if let Some(result) = &calc_result {
                    let row = Frame::new()
                        .fill(chrome::elevated())
                        .corner_radius(chrome::row_rounding())
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!("= {result}"))
                                    .color(chrome::text())
                                    .size(22.0)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(loc::t(
                                    "Enter або клік — скопіювати",
                                    "Enter or click — copy",
                                ))
                                .color(chrome::muted())
                                .size(12.0),
                            );
                        })
                        .response
                        .interact(Sense::click());
                    if row.clicked() {
                        cmd = FlyoutCmd::CopyText(result.clone());
                    }
                    ui.add_space(6.0);
                }
                if !cpl_hits.is_empty() {
                    ui.colored_label(chrome::muted(), loc::t("Параметри", "Settings"));
                    ui.horizontal_wrapped(|ui| {
                        for item in &cpl_hits {
                            let button = Button::new(item.title())
                                .fill(chrome::elevated())
                                .corner_radius(chrome::row_rounding());
                            if ui.add(button).clicked() {
                                cmd = FlyoutCmd::RunCpl(item.action());
                            }
                        }
                    });
                    ui.add_space(6.0);
                }
                let icon = bar_logic::LAUNCHER_ICON_DIP;
                let cols = bar_logic::LAUNCHER_GRID_COLUMNS;
                let folder_cols = bar_logic::LAUNCHER_FOLDER_COLUMNS;
                let drag_mem = Id::new("launcher-drag-src");
                // Search results replace an open folder view (it ignores the query).
                if let Some(folder_id) = open_folder.filter(|_| !searching) {
                    let catalog_owned = catalog_group_folder(groups, folder_id, overrides, folders);
                    let folder = folders
                        .iter()
                        .find(|f| f.id == folder_id)
                        .or(catalog_owned.as_ref());
                    if let Some(folder) = folder {
                        let is_catalog = folder_id.starts_with("catalog:");
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    Button::new(loc::t("← Назад", "← Back"))
                                        .fill(chrome::elevated())
                                        .sense(Sense::click()),
                                )
                                .clicked()
                            {
                                cmd = FlyoutCmd::OpenFolder(String::new());
                            }
                            ui.colored_label(chrome::text(), &folder.title);
                            if !is_catalog {
                                if ui
                                    .add(
                                        Button::new(loc::t("Розібрати", "Unpack"))
                                            .fill(chrome::elevated())
                                            .sense(Sense::click()),
                                    )
                                    .clicked()
                                {
                                    cmd = FlyoutCmd::UnpackFolder(folder.id.clone());
                    }
                }
            });
            ui.separator();
                        let folder_list_h = ui.available_height().max(120.0);
                        egui::ScrollArea::vertical()
                            .max_height(folder_list_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                        let cell_w = bar_logic::launcher_cell_width(ui.available_width(), cols);
                        egui::Grid::new("chromeos-folder-open")
                            .num_columns(cols)
                            .min_col_width(cell_w)
                            .max_col_width(cell_w)
                            .min_row_height(bar_logic::launcher_cell_height(icon))
                            .spacing([bar_logic::LAUNCHER_GRID_GAP_DIP, 12.0])
                            .show(ui, |ui| {
                                let mut painted = 0usize;
                                for item in folder.items.iter() {
                                    if !show_hidden && hidden_apps::contains(hidden, &item.path) {
                                        continue;
                                    }
                                    let tex = texture_for_path(textures, groups, &item.path);
                                    let response = paint_launcher_app_cell(
                                        ui,
                                        cell_w,
                                        icon,
                                        tex,
                                        &item.title,
                                        Sense::click(),
                                        chrome::elevated(),
                                    );
                                    response.clone().on_hover_text(&item.title);
                                    let pinned = pins::is_pinned(pins, &item.path);
                                    response.clone().context_menu(|ui| {
                                            let pin_label = if pinned {
                                                loc::t(
                                                    "Відкріпити з панелі",
                                                    "Unpin from taskbar",
                                                )
                                            } else {
                                                loc::t(
                                                    "Закріпити на панелі",
                                                    "Pin to taskbar",
                                                )
                                            };
                                            if ui.button(pin_label).clicked() {
                                                cmd = FlyoutCmd::TogglePin {
                                                    path: item.path.clone(),
                                                    title: item.title.clone(),
                                                };
                                                ui.close();
                                            }
                                            let hide_now =
                                                hidden_apps::contains(hidden, &item.path);
                                            if hide_now {
                                                if ui
                                                    .button(loc::t(
                                                        "Показати значок",
                                                        "Show icon",
                                                    ))
                                                    .clicked()
                                                {
                                                    cmd = FlyoutCmd::UnhideApp(item.path.clone());
                                                    ui.close();
                                                }
                                            } else if ui
                                                .button(loc::t("Приховати значок", "Hide icon"))
                                                .clicked()
                                            {
                                                cmd = FlyoutCmd::HideApp(item.path.clone());
                                                ui.close();
                                            }
                                            paint_move_to_folder_menu(
                                                ui,
                                                &mut cmd,
                                                item.path.clone(),
                                                item.title.clone(),
                                                Some(folder_id.to_string()),
                                                folders,
                                                groups,
                                            );
                                        });
                                        if response.clicked() {
                                            taskbar::open_uri(&item.path);
                                            cmd = FlyoutCmd::Hide;
                                        }
                                    painted += 1;
                                    if painted % cols == 0 {
                                        ui.end_row();
                                    }
                                }
                                if painted > 0 && painted % cols != 0 {
                                    ui.end_row();
                                }
                            });
                            });
                        return;
                    }
                }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                        let mut drop_hits: Vec<(Rect, LauncherDropHit)> = Vec::new();
                        let catalog_folders: Vec<LauncherFolder> = groups
                            .iter()
                            .filter(|group| group.name != crate::catalog::ROOT_GROUP)
                            .filter(|group| {
                                crate::catalog::name_matches_query(&group.name, query)
                                    || group.items.iter().any(|item| {
                                        crate::catalog::name_matches_query(&item.name, query)
                                    })
                            })
                            .filter(|group| {
                                group.items.iter().any(|item| {
                                    let path = launcher_path_for_item(item);
                                    !launcher_folders::paths_in_any_folder(folders, &path)
                                })
                            })
                            .filter_map(|group| {
                                catalog_group_folder(
                                    groups,
                                    &catalog_folder_id(&group.name),
                                    overrides,
                                    folders,
                                )
                            })
                            .filter(|folder| {
                                show_hidden
                                    || !hidden_apps::contains(hidden_cats, &folder.title)
                            })
                            .collect();
                        // Searching: only folders that match by title or content, so the
                        // result grid is not pushed below every user folder.
                        let shown_folders: Vec<&LauncherFolder> = folders
                            .iter()
                            .filter(|folder| {
                                !searching
                                    || crate::catalog::name_matches_query(&folder.title, query)
                                    || folder.items.iter().any(|item| {
                                        crate::catalog::name_matches_query(&item.title, query)
                                    })
                            })
                            .collect();
                        if !shown_folders.is_empty() || !catalog_folders.is_empty() {
                            ui.colored_label(
                                chrome::muted(),
                                RichText::new(loc::t("Теки", "Folders")).size(13.0),
                            );
                            ui.add_space(4.0);
                            // One tile size for the whole grid (the largest, as the flyout width
                            // is sized for): tiles growing with their item count put the labels of
                            // one row at different heights.
                            let visible_count = |folder: &LauncherFolder| {
                                folder
                                    .items
                                    .iter()
                                    .filter(|item| {
                                        show_hidden || !hidden_apps::contains(hidden, &item.path)
                                    })
                                    .count()
                            };
                            let uniform_tile = shown_folders
                                .iter()
                                .copied()
                                .chain(catalog_folders.iter())
                                .map(|folder| bar_logic::folder_tile_dip(visible_count(folder)))
                                .fold(bar_logic::LAUNCHER_FOLDER_DIP, f32::max);
                            egui::Grid::new("chromeos-folders")
                                .num_columns(folder_cols)
                                .spacing([20.0, 18.0])
                                .show(ui, |ui| {
                                    for (i, folder) in shown_folders.iter().copied().enumerate() {
                                        ui.vertical_centered(|ui| {
                                            let rename_flag = Id::new(("folder-renaming", &folder.id));
                                            let draft_id = Id::new(("folder-rename-draft", &folder.id));
                                            let renaming = ui.memory_mut(|m| {
                                                m.data.get_persisted::<bool>(rename_flag).unwrap_or(false)
                                            });
                                            let vis = folder
                                                .items
                                                .iter()
                                                .filter(|item| {
                                                    show_hidden
                                                        || !hidden_apps::contains(hidden, &item.path)
                                                })
                                                .count();
                                            let folder_tile = uniform_tile.max(bar_logic::folder_tile_dip(vis));
                                            let (rect, response) = ui.allocate_exact_size(
                                                Vec2::splat(folder_tile),
                                                if renaming {
                                                    Sense::click()
                                                } else {
                                                    Sense::click_and_drag()
                                                },
                                            );
                                            let folder_fill = if response.hovered() || response.dragged()
                                            {
                                                chrome::hover()
                                            } else {
                                                chrome::elevated()
                                            };
                                            ui.painter().rect_filled(rect, 12.0, folder_fill);
                                            drop_hits.push((
                                                rect,
                                                LauncherDropHit::Folder {
                                                    id: folder.id.clone(),
                                                },
                                            ));
                                            paint_folder_preview(
                                                ui,
                                                rect,
                                                folder,
                                                textures,
                                                groups,
                                                hidden,
                                                show_hidden,
                                            );
                                            if renaming {
                                                let mut draft = ui.memory_mut(|m| {
                                                    m.data
                                                        .get_persisted::<String>(draft_id)
                                                        .unwrap_or_else(|| folder.title.clone())
                                                });
                                                let edit = ui.add(
                                                    egui::TextEdit::singleline(&mut draft)
                                                        .desired_width(folder_tile)
                                                        .text_color(chrome::text()),
                                                );
                                                ui.memory_mut(|m| {
                                                    m.data.insert_persisted(draft_id, draft.clone())
                                                });
                                                let focus_id = Id::new(("folder-rename-focus", &folder.id));
                                                if ui.memory(|m| {
                                                    m.data.get_temp::<bool>(focus_id).unwrap_or(true)
                                                }) {
                                                    edit.request_focus();
                                                    ui.memory_mut(|m| m.data.insert_temp(focus_id, false));
                                                }
                                                let submit = ui.input(|i| i.key_pressed(Key::Enter))
                                                    || edit.lost_focus();
                                                if ui.input(|i| i.key_pressed(Key::Escape)) {
                                                    ui.memory_mut(|m| {
                                                        m.data.remove::<bool>(rename_flag);
                                                        m.data.remove::<String>(draft_id);
                                                    });
                                                } else if submit && !edit.has_focus() {
                                                    cmd = FlyoutCmd::RenameFolder {
                                                        id: folder.id.clone(),
                                                        title: draft,
                                                    };
                                                    ui.memory_mut(|m| {
                                                        m.data.remove::<bool>(rename_flag);
                                                        m.data.remove::<String>(draft_id);
                                                    });
                                                } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                                                    cmd = FlyoutCmd::RenameFolder {
                                                        id: folder.id.clone(),
                                                        title: draft,
                                                    };
                                                    ui.memory_mut(|m| {
                                                        m.data.remove::<bool>(rename_flag);
                                                        m.data.remove::<String>(draft_id);
                                                    });
                                                }
                                            } else {
                                                ui.label(
                                                    RichText::new(&folder.title)
                                                        .color(chrome::text())
                                                        .size(12.0),
                                                );
                                            }
                                            let drag_delta = ui.input(|i| {
                                                match (
                                                    i.pointer.press_origin(),
                                                    i.pointer.latest_pos(),
                                                ) {
                                                    (Some(o), Some(p))
                                                        if response.dragged()
                                                            || response.drag_started()
                                                            || response.drag_stopped() =>
                                                    {
                                                        o.distance(p)
                                                    }
                                                    _ => 0.0,
                                                }
                                            });
                                            let dragging_source = ui.memory_mut(|m| {
                                                m.data.get_persisted::<String>(drag_mem)
                                            });
                                            if !renaming && dragging_source.is_none() {
                                                if (response.dragged() || response.drag_started())
                                                    && drag_delta
                                                        >= bar_logic::PIN_DRAG_THRESHOLD_DIP
                                                {
                                                    ui.memory_mut(|m| {
                                                        m.data.insert_persisted(
                                                            drag_mem,
                                                            folder.id.clone(),
                                                        )
                                                    });
                                                } else if response.clicked()
                                                    || (response.drag_stopped()
                                                        && drag_delta
                                                            < bar_logic::PIN_DRAG_THRESHOLD_DIP)
                                                {
                                                    cmd = FlyoutCmd::OpenFolder(folder.id.clone());
                                                }
                                            }
                                            let dragging_source = ui.memory_mut(|m| {
                                                m.data.get_persisted::<String>(drag_mem)
                                            });
                                            if dragging_source.as_deref() != Some(folder.id.as_str())
                                            {
                                                if let Some(pos) =
                                                    ui.input(|i| i.pointer.latest_pos())
                                                {
                                                    if dragging_source.is_some() && rect.contains(pos)
                                                    {
                                                        ui.painter().rect_stroke(
                                                            rect.expand(4.0),
                                                            10.0,
                                                            Stroke::new(
                                                                1.6_f32,
                                                                chrome::accent(),
                                                            ),
                                                            egui::StrokeKind::Outside,
                                                        );
                                                    }
                                                }
                                            }
                                            if dragging_source.as_deref() == Some(folder.id.as_str())
                                                && drag_delta >= bar_logic::PIN_DRAG_THRESHOLD_DIP
                                            {
                                                if let Some(pos) =
                                                    ui.input(|i| i.pointer.latest_pos())
                                                {
                                                    let ghost = Rect::from_center_size(
                                                        pos,
                                                        Vec2::splat(folder_tile * 0.55),
                                                    );
                                                    ui.painter().rect_filled(
                                                        ghost,
                                                        10.0,
                                                        chrome::elevated().gamma_multiply(0.85),
                                                    );
                                                }
                                            }
                                            response.context_menu(|ui| {
                                                if ui
                                                    .button(loc::t(
                                                        "Перейменувати",
                                                        "Rename",
                                                    ))
                                                    .clicked()
                                                {
                                                    ui.memory_mut(|m| {
                                                        m.data.insert_persisted(rename_flag, true);
                                                        m.data.insert_persisted(
                                                            draft_id,
                                                            folder.title.clone(),
                                                        );
                                                    });
                                                    ui.close();
                                                }
                                                if ui
                                                    .button(loc::t(
                                                        "Розібрати теку",
                                                        "Unpack folder",
                                                    ))
                                                    .clicked()
                                                {
                                                    cmd = FlyoutCmd::UnpackFolder(
                                                        folder.id.clone(),
                                                    );
                                                    ui.close();
                                                }
                                            });
                                        });
                                        if (i + 1) % folder_cols == 0 {
                                            ui.end_row();
                                        }
                                    }
                                    for (ci, folder) in catalog_folders.iter().enumerate() {
                                        let i = shown_folders.len() + ci;
                                        ui.vertical_centered(|ui| {
                                            let vis = folder
                                                .items
                                                .iter()
                                                .filter(|item| {
                                                    show_hidden
                                                        || !hidden_apps::contains(hidden, &item.path)
                                                })
                                                .count();
                                            let folder_tile = uniform_tile.max(bar_logic::folder_tile_dip(vis));
                                            let (rect, response) = ui.allocate_exact_size(
                                                Vec2::splat(folder_tile),
                                                Sense::click_and_drag(),
                                            );
                                            let folder_fill = if response.hovered() || response.dragged()
                                            {
                                                chrome::hover()
                                            } else {
                                                chrome::elevated()
                                            };
                                            ui.painter().rect_filled(rect, 12.0, folder_fill);
                                            drop_hits.push((
                                                rect,
                                                LauncherDropHit::Folder {
                                                    id: folder.id.clone(),
                                                },
                                            ));
                                            paint_folder_preview(
                                                ui,
                                                rect,
                                                folder,
                                                textures,
                                                groups,
                                                hidden,
                                                show_hidden,
                                            );
                                            ui.label(
                                                RichText::new(&folder.title)
                                                    .color(chrome::text())
                                                    .size(12.0),
                                            );
                                            let drag_delta = ui.input(|i| {
                                                match (
                                                    i.pointer.press_origin(),
                                                    i.pointer.latest_pos(),
                                                ) {
                                                    (Some(o), Some(p))
                                                        if response.dragged()
                                                            || response.drag_started()
                                                            || response.drag_stopped() =>
                                                    {
                                                        o.distance(p)
                                                    }
                                                    _ => 0.0,
                                                }
                                            });
                                            let dragging_source = ui.memory_mut(|m| {
                                                m.data.get_persisted::<String>(drag_mem)
                                            });
                                            if dragging_source.is_none() {
                                                if (response.dragged() || response.drag_started())
                                                    && drag_delta
                                                        >= bar_logic::PIN_DRAG_THRESHOLD_DIP
                                                {
                                                    ui.memory_mut(|m| {
                                                        m.data.insert_persisted(
                                                            drag_mem,
                                                            folder.id.clone(),
                                                        )
                                                    });
                                                } else if response.clicked()
                                                    || (response.drag_stopped()
                                                        && drag_delta
                                                            < bar_logic::PIN_DRAG_THRESHOLD_DIP)
                                                {
                                                    cmd = FlyoutCmd::OpenFolder(folder.id.clone());
                                                }
                                            }
                                            let cat_hidden = hidden_apps::contains(
                                                hidden_cats,
                                                &folder.title,
                                            );
                                            response.clone().context_menu(|ui| {
                                                if cat_hidden {
                                                    if ui
                                                        .button(loc::t(
                                                            "Показати категорію",
                                                            "Show category",
                                                        ))
                                                        .clicked()
                                                    {
                                                        cmd = FlyoutCmd::UnhideCategory(
                                                            folder.title.clone(),
                                                        );
                                                        ui.close();
                                                    }
                                                } else if ui
                                                    .button(loc::t(
                                                        "Приховати категорію",
                                                        "Hide category",
                                                    ))
                                                    .clicked()
                                                {
                                                    cmd = FlyoutCmd::HideCategory(
                                                        folder.title.clone(),
                                                    );
                                                    ui.close();
                                                }
                                                ui.menu_button(
                                                    loc::t(
                                                        "Об'єднати з категорією",
                                                        "Merge with category",
                                                    ),
                                                    |ui| {
                                                        launcher_scroll_menu(ui, |ui| {
                                                            for group in groups {
                                                                let dest_id =
                                                                    catalog_folder_id(&group.name);
                                                                if dest_id == folder.id {
                                                                    continue;
                                                                }
                                                                if ui.button(&group.name).clicked()
                                                                {
                                                                    cmd = FlyoutCmd::MergeCategories {
                                                                        source_id: folder.id.clone(),
                                                                        target_id: dest_id,
                                                                    };
                                                                    ui.close();
                                                                }
                                                            }
                                                            for dest in folders {
                                                                if ui.button(&dest.title).clicked()
                                                                {
                                                                    cmd = FlyoutCmd::MergeCategories {
                                                                        source_id: folder.id.clone(),
                                                                        target_id: dest.id.clone(),
                                                                    };
                                                                    ui.close();
                                                                }
                                                            }
                                                        });
                                                    },
                                                );
                                            });
                                        });
                                        if (i + 1) % folder_cols == 0 {
                                            ui.end_row();
                                        }
                                    }
                                    let folder_total = shown_folders.len() + catalog_folders.len();
                                    if folder_total > 0 && folder_total % folder_cols != 0 {
                                        ui.end_row();
                                    }
                                });
                            ui.add_space(10.0);
                        }
                    // Index of the group's first cell in `filtered` (keyboard selection).
                    let mut flat_base = 0usize;
                    for (group_name, items) in &filtered_groups {
                            let group_base = flat_base;
                            flat_base += items.len();
                            if !searching && *group_name != crate::catalog::ROOT_GROUP {
                                continue;
                            }
                            let visible: Vec<&StartItem> = if !searching
                                && *group_name == crate::catalog::ROOT_GROUP
                            {
                                let q = query.as_str();
                                groups
                                    .iter()
                                    .flat_map(|group| {
                                        group.items.iter().filter(move |item| {
                                            let lnk = launcher_path_for_item(item);
                                            let pin = pin_path_for_item(item);
                                            if launcher_folders::paths_in_any_folder(folders, &lnk)
                                                || launcher_folders::paths_in_any_folder(
                                                    folders, &pin,
                                                )
                                            {
                                                return false;
                                            }
                                            if category_moves::assigned(
                                                overrides,
                                                &lnk,
                                                group.name.as_str(),
                                            ) != crate::catalog::ROOT_GROUP
                                            {
                                                return false;
                                            }
                                            let hidden_item = hidden_apps::contains(hidden, &lnk)
                                                || hidden_apps::contains(hidden, &pin);
                                            crate::catalog::name_matches_query(&item.name, q)
                                                && (show_hidden || !hidden_item)
                                        })
                                    })
                                    .collect()
                            } else {
                                // Already name- and hidden-filtered above; apps moved into
                                // launcher folders stay findable by search.
                                items.clone()
                            };
                            if visible.is_empty() {
                                continue;
                            }
                            ui.add_space(8.0);
                            ui.colored_label(
                                chrome::muted(),
                                RichText::new(*group_name).size(13.0),
                            );
                            ui.add_space(4.0);
                            let cell_w = bar_logic::launcher_cell_width(ui.available_width(), cols);
                            egui::Grid::new(format!("chromeos-{group_name}"))
                                .num_columns(cols)
                                .min_col_width(cell_w)
                                .max_col_width(cell_w)
                                .min_row_height(bar_logic::launcher_cell_height(icon))
                                .spacing([bar_logic::LAUNCHER_GRID_GAP_DIP, 12.0])
                            .show(ui, |ui| {
                                    for (i, item) in visible.iter().enumerate() {
                                    let key = item.lnk_path.to_string_lossy().into_owned();
                                        let launch_path = launcher_path_for_item(item);
                                    let pin_path = pin_path_for_item(item);
                                    let pinned = pins.iter().any(|pin| {
                                        pin.path.eq_ignore_ascii_case(&pin_path)
                                                || pin.path.eq_ignore_ascii_case(&launch_path)
                                                || pins::paths_match(
                                                    &pin.path,
                                                    &item._target_path,
                                                )
                                        });
                                        let tex = textures.get(&key);
                                        let key_selected =
                                            searching && group_base + i == selected_now;
                                        let response = paint_launcher_app_cell(
                                            ui,
                                            cell_w,
                                            icon,
                                            tex,
                                            &item.name,
                                            Sense::click_and_drag(),
                                            if key_selected {
                                                chrome::hover()
                                            } else {
                                                Color32::TRANSPARENT
                                            },
                                        );
                                        if key_selected && selection_moved {
                                            response.scroll_to_me(None);
                                        }
                                        response.clone().on_hover_text(&item.name);
                                            drop_hits.push((
                                                response.rect,
                                                LauncherDropHit::App {
                                                    path: launch_path.clone(),
                                                    title: item.name.clone(),
                                                },
                                            ));
                                            let drag_delta = ui.input(|i| {
                                                match (
                                                    i.pointer.press_origin(),
                                                    i.pointer.latest_pos(),
                                                ) {
                                                    (Some(o), Some(p))
                                                        if response.dragged()
                                                            || response.drag_started()
                                                            || response.drag_stopped() =>
                                                    {
                                                        o.distance(p)
                                                    }
                                                    _ => 0.0,
                                                }
                                            });
                                            let dragging_source = ui.memory_mut(|m| {
                                                m.data.get_persisted::<String>(drag_mem)
                                            });
                                            let this_is_source = dragging_source.as_deref()
                                                == Some(launch_path.as_str())
                                                || response.dragged()
                                                || response.drag_started();
                                            if dragging_source.is_none() {
                                                if this_is_source
                                                    && drag_delta >= bar_logic::PIN_DRAG_THRESHOLD_DIP
                                                {
                                                    ui.memory_mut(|m| {
                                                        m.data.insert_persisted(
                                                            drag_mem,
                                                            launch_path.clone(),
                                                        )
                                                    });
                                                } else if response.clicked()
                                                    || (response.drag_stopped()
                                                        && drag_delta
                                                            < bar_logic::PIN_DRAG_THRESHOLD_DIP)
                                                {
                                                    cmd = FlyoutCmd::Launch((**item).clone());
                                                }
                                            }
                                            let pointer = ui.input(|i| i.pointer.latest_pos());
                                            if dragging_source.is_some()
                                                && pointer.is_some_and(|p| response.rect.contains(p))
                                                && dragging_source.as_deref()
                                                    != Some(launch_path.as_str())
                                            {
                                                ui.painter().rect_stroke(
                                                    response.rect.expand(4.0),
                                                    10.0,
                                                    Stroke::new(1.6_f32, chrome::accent()),
                                                    egui::StrokeKind::Outside,
                                                );
                                            }
                                            if this_is_source {
                                                if let Some(pos) =
                                                    ui.input(|i| i.pointer.latest_pos())
                                                {
                                                    if drag_delta
                                                        >= bar_logic::PIN_DRAG_THRESHOLD_DIP
                                                    {
                                                        if let Some(tex) = textures.get(&key) {
                                                            let ghost = Vec2::splat(icon * 0.9);
                                                            ui.painter().circle_filled(
                                                                pos,
                                                                icon * 0.48,
                                                                chrome::elevated()
                                                                    .gamma_multiply(0.7),
                                                            );
                                                            tex.image(ghost).paint_at(
                                                                ui,
                                                                Rect::from_center_size(pos, ghost),
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                    response.clone().context_menu(|ui| {
                                        let label = if pinned {
                                                    loc::t(
                                                        "Відкріпити з панелі",
                                                        "Unpin from taskbar",
                                                    )
                                        } else {
                                                    loc::t(
                                                        "Закріпити на панелі",
                                                        "Pin to taskbar",
                                                    )
                                        };
                                        if ui.button(label).clicked() {
                                            cmd = FlyoutCmd::TogglePin {
                                                        path: launch_path.clone(),
                                                title: item.name.clone(),
                                            };
                                            ui.close();
                                        }
                                                let hide_now = hidden_apps::contains(hidden, &launch_path)
                                                    || hidden_apps::contains(hidden, &pin_path);
                                                if hide_now {
                                                    if ui
                                                        .button(loc::t(
                                                            "Показати значок",
                                                            "Show icon",
                                                        ))
                                                        .clicked()
                                                    {
                                                        cmd = FlyoutCmd::UnhideApp(launch_path.clone());
                                                        ui.close();
                                                    }
                                                } else if ui
                                                    .button(loc::t("Приховати значок", "Hide icon"))
                                                    .clicked()
                                                {
                                                    cmd = FlyoutCmd::HideApp(launch_path.clone());
                                                    ui.close();
                                                }
                                                paint_move_to_folder_menu(
                                                    ui,
                                                    &mut cmd,
                                                    launch_path.clone(),
                                                    item.name.clone(),
                                                    None,
                                                    folders,
                                                    groups,
                                                );
                                            });
                                        if (i + 1) % cols == 0 {
                                            ui.end_row();
                                        }
                                    }
                                    if !visible.is_empty() && visible.len() % cols != 0 {
                                        ui.end_row();
                                }
                            });
                    }
                        resolve_launcher_drop(
                            ui,
                            drag_mem,
                            &drop_hits,
                            &filtered,
                            folders,
                            &mut cmd,
                        );
                    });
                if filtered.is_empty() && folders.is_empty() {
                    ui.colored_label(
                        chrome::muted(),
                        loc::t("Немає відповідних ярликів", "No matching shortcuts"),
                    );
                }
                if ui.input(|i| !i.pointer.any_down() && !i.pointer.any_released()) {
                    ui.memory_mut(|m| m.data.remove::<String>(drag_mem));
                }
                return;
        });
    cmd
}

fn paint_bar(
    ctx: &egui::Context,
    slots: &[BarSlot],
    textures: &HashMap<String, TextureHandle>,
    clock: &taskbar::ClockFace,
    status: &StatusChips,
    volume: &VolumeState,
    wifi_open: bool,
    vol_open: bool,
    bt_open: bool,
    overflow_open: bool,
    seat_overflow_open: bool,
    calendar_open: bool,
    lang_open: bool,
    battery_open: bool,
    edge: BarEdge,
    settings: &Settings,
    lang: &str,
    task_nav: Option<usize>,
    hwnd: Option<HWND>,
    hidden_slots: &mut Vec<BarSlot>,
    tray_icons: &[TrayIcon],
    fg_hwnd: isize,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    egui::CentralPanel::default()
        .frame(
            Frame::new()
                .fill(chrome::bar_body(settings.bar_opacity))
                .corner_radius(if settings.bar_island || settings.bar_dock {
                    egui::CornerRadius::same(chrome::BAR_ISLAND_RADIUS)
                } else {
                    egui::CornerRadius::ZERO
                })
                // Cross-axis pad keeps hover expansion+stroke inside the HWND;
                // along-axis pad keeps launcher/cluster edges from clipping too.
                .inner_margin(if edge.is_vertical() {
                    Margin {
                        left: BAR_HOVER_OUTLINE_PAD as i8,
                        right: BAR_HOVER_OUTLINE_PAD as i8,
                        top: 4,
                        bottom: 4,
                    }
                } else {
                    Margin {
                        left: 4,
                        right: 4,
                        top: BAR_HOVER_OUTLINE_PAD as i8,
                        bottom: BAR_HOVER_OUTLINE_PAD as i8,
                    }
                }),
        )
        .show(ctx, |ui| {
            ui.memory_mut(|m| {
                m.data.remove::<Vec<Rect>>(Id::new("bar-shape"));
                m.data.insert_temp(Id::new("fg-hwnd"), fg_hwnd);
            });
            ui.spacing_mut().button_padding = Vec2::splat(4.0);
            if edge.is_vertical() {
                paint_bar_vertical(
                    ui,
                    slots,
                    textures,
                    clock,
                    status,
                    volume,
                    wifi_open,
                    vol_open,
                    bt_open,
                    overflow_open,
                    seat_overflow_open,
                    calendar_open,
                    lang_open,
                    battery_open,
                    settings,
                    lang,
                    task_nav,
                    &mut cmd,
                    hidden_slots,
                    tray_icons,
                );
            } else {
                paint_bar_horizontal(
                    ui,
                    slots,
                    textures,
                    clock,
                    status,
                    volume,
                    wifi_open,
                    vol_open,
                    bt_open,
                    overflow_open,
                    seat_overflow_open,
                    calendar_open,
                    lang_open,
                    battery_open,
                    settings,
                    lang,
                    task_nav,
                    &mut cmd,
                    hidden_slots,
                    tray_icons,
                );
            }
            if ui.input(|i| i.pointer.secondary_clicked()) && matches!(cmd, BarCmd::None) {
                cmd = BarCmd::OpenSettings;
            }
            if let Some(hwnd) = hwnd {
                let icons = ui
                    .memory(|m| m.data.get_temp::<Vec<Rect>>(Id::new("bar-shape")))
                    .unwrap_or_default();
                apply_bar_region(hwnd, ui.ctx().pixels_per_point(), edge, &icons);
            }
        });
    cmd
}

fn paint_start_button(ui: &mut egui::Ui, cmd: &mut BarCmd) {
    let start = chrome::paint_start_mark(ui);
    if start.secondary_clicked() {
        *cmd = BarCmd::OpenWinX;
    }
    if start
        .on_hover_text(loc::t("Пуск · Win", "Start · Win"))
        .clicked()
    {
        *cmd = BarCmd::ToggleMenu;
    }
}

fn paint_task_view_button(ui: &mut egui::Ui, cmd: &mut BarCmd) {
    let button = ui.add_sized(
        Vec2::splat(chrome::tile_size()),
        Button::new(chrome::bar_glyph_text(chrome::GLYPH_TASK_VIEW))
            .fill(Color32::TRANSPARENT)
                        .sense(Sense::click())
                        .corner_radius(chrome::row_rounding()),
                );
    if button
        .on_hover_text(loc::t(
            "Перегляд завдань · Win+Tab",
            "Task View · Win+Tab",
        ))
        .clicked()
    {
        *cmd = BarCmd::OpenTaskView;
    }
    ui.label(
        egui::RichText::new(format!(
            "{}/{}",
            crate::desks::current() + 1,
            crate::desks::DESK_COUNT
        ))
        .small(),
    );
}

fn paint_search_button(ui: &mut egui::Ui, cmd: &mut BarCmd) {
    let button = ui.add_sized(
        Vec2::splat(chrome::tile_size()),
        Button::new(chrome::bar_glyph_text(chrome::GLYPH_SEARCH))
            .fill(Color32::TRANSPARENT)
            .sense(Sense::click())
            .corner_radius(chrome::row_rounding()),
    );
    if button
        .on_hover_text(loc::t("Пошук · Win+S", "Search · Win+S"))
        .clicked()
    {
        *cmd = BarCmd::OpenSearch;
    }
}

/// Length of `module` along the bar (DIP, at the bar's scale; 0 = hidden): the same budget the
/// old fixed blocks had, now per module so any module fits whichever block holds it.
fn module_len(
    module: crate::settings::StatusModule,
    settings: &Settings,
    status: &StatusChips,
    corner_n: usize,
    vertical: bool,
) -> f32 {
    use crate::settings::StatusModule as M;
    let s = chrome::bar_scale();
    let tile = chrome::tile_size();
    let chip = if vertical { bar_logic::STATUS_CHIP_DIP + 4.0 } else { bar_logic::STATUS_CHIP_DIP } * s;
    match module {
        M::Start => tile + 4.0,
        M::Search if settings.show_search => tile + 4.0,
        M::TaskView if settings.show_task_view => tile + 4.0 + DESK_INDICATOR_DIP,
        M::Clock if !settings.hide_clock => {
            let date = if settings.show_date { 16.0 } else { 0.0 };
            (if vertical { 40.0 } else { 88.0 } + date) * s
        }
        M::Language if settings.show_language => {
            (if vertical { bar_logic::STATUS_CHIP_DIP } else { 48.0 }) * s
        }
        M::Overflow if settings.show_overflow => chip,
        M::Wifi if settings.show_wifi => chip,
        M::Bluetooth if settings.show_bluetooth => chip,
        M::Volume if settings.show_volume => chip,
        M::Battery if settings.show_battery && status.battery.present => chip,
        M::Corner => corner_n.min(8) as f32 * chip,
        M::Media if settings.show_media && crate::media::brief().is_some() => {
            if vertical { chip } else { chip + MEDIA_LABEL_DIP * s }
        }
        M::System if settings.show_system => {
            if vertical { chip + 8.0 * s } else { SYSTEM_LABEL_DIP * s }
        }
        M::Recycle if settings.show_recycle => chip,
        _ => 0.0,
    }
}

/// Track title / artist beside the bar's ⏯ (horizontal bar).
const MEDIA_LABEL_DIP: f32 = 150.0;
/// «ЦП 12 % · 8,1 ГБ» (horizontal bar).
const SYSTEM_LABEL_DIP: f32 = 112.0;

/// A block's length: its modules plus the padding the blocks always had.
fn block_len(
    modules: &[crate::settings::StatusModule],
    settings: &Settings,
    status: &StatusChips,
    corner_n: usize,
    vertical: bool,
) -> f32 {
    modules
        .iter()
        .map(|m| module_len(*m, settings, status, corner_n, vertical))
        .sum::<f32>()
        + 8.0 * chrome::bar_scale()
}

#[allow(dead_code)]
fn launcher_side_buttons_dip(settings: &Settings) -> f32 {
    let tile = chrome::tile_size() + 4.0;
    let mut extra = 0.0;
    if settings.show_search {
        extra += tile;
    }
    if settings.show_task_view {
        // The button and the "1/4" desk indicator beside it.
        extra += tile + DESK_INDICATOR_DIP;
    }
    extra
}

fn paint_bar_horizontal(
    ui: &mut egui::Ui,
    slots: &[BarSlot],
    textures: &HashMap<String, TextureHandle>,
    clock: &taskbar::ClockFace,
    status: &StatusChips,
    volume: &VolumeState,
    wifi_open: bool,
    vol_open: bool,
    bt_open: bool,
    overflow_open: bool,
    seat_overflow_open: bool,
    calendar_open: bool,
    lang_open: bool,
    battery_open: bool,
    settings: &Settings,
    lang: &str,
    task_nav: Option<usize>,
    cmd: &mut BarCmd,
    hidden_slots: &mut Vec<BarSlot>,
    tray_icons: &[TrayIcon],
) {
    let full = ui.max_rect();
    ui.allocate_rect(full, Sense::hover());
    let tile = chrome::tile_size();
    let pitch = tile + 2.0;
    let corner_n = corner_tray_icons(tray_icons, &settings.corner_tray).len().min(8);
    let (launcher_mods, status_mods) = settings.bar_modules();
    crate::sysstat::set_wanted(settings.show_system, settings.show_recycle);
    let start_w = block_len(&launcher_mods, settings, status, corner_n, false);
    let status_w = block_len(&status_mods, settings, status, corner_n, false) + if settings.show_desktop {
        bar_logic::SHOW_DESKTOP_DIP
    } else {
        0.0
    };
    let bands = bar_logic::dock_bands_ordered(full.width(), start_w, status_w, 8.0, bar_order_ids(settings));
    note_bar_spans(&bands);
    let thick = chrome::bar_height().min(full.height());
    let strip_top = if settings.edge == BarEdge::Bottom {
        full.bottom() - thick
    } else {
        full.top()
    };
    let launcher_rect = Rect::from_min_size(
        Pos2::new(full.left() + bands.start, strip_top),
        Vec2::new(bands.start_len, thick),
    );
    let status_rect = Rect::from_min_size(
        Pos2::new(full.left() + bands.status, strip_top),
        Vec2::new(bands.status_len.max(1.0), thick),
    );
    let (cluster_rect, desktop_strip) = split_status_band(status_rect, settings.show_desktop, false);
    let hotseat_rect = hotseat_inset_rect(
        Rect::from_min_size(
            Pos2::new(full.left() + bands.seat, full.top()),
            Vec2::new(bands.seat_len.max(0.0), full.height()),
        ),
        thick,
        settings.edge,
    );
    paint_edge_accent(
        ui,
        Rect::from_min_size(Pos2::new(full.left(), strip_top), Vec2::new(full.width(), thick)),
        settings,
    );
    // Labelled buttons (`show_labels`) are wider than a tile: fit, «…» and centring all go by
    // each button's own length, not by the tile pitch.
    let lens: Vec<f32> = slots.iter().map(|slot| task_button_len(slot, settings, false)).collect();
    let label_pitch = if settings.show_labels { task_label_len() + 2.0 } else { pitch };
    ui.ctx().memory_mut(|m| {
        m.data.insert_temp(
            Id::new("seat-capacity"),
            bar_logic::hotseat_tile_capacity(hotseat_rect.width(), label_pitch),
        );
    });
    let visible = bar_logic::fit_lens(hotseat_rect.width(), &lens, 2.0, tile);
    let show_ellipsis = visible < slots.len();
    let (shown, hidden) = slots.split_at(visible.min(slots.len()));
    hidden_slots.clear();
    hidden_slots.extend_from_slice(hidden);
    let extra_if_centered = if show_ellipsis {
        0.0
    } else {
        let used: f32 = lens[..shown.len()].iter().map(|l| l + 2.0).sum();
        apps_lead(settings, bar_logic::lead_for(hotseat_rect.width(), used))
    };
    // Dock: everything at full length — the bar is sized to it (`chrome::dock_len`).
    let apps_all: f32 = lens.iter().map(|l| l + 2.0).sum();
    // Plus the wave's widest reach: the magnified row once ran under the status cluster.
    note_dock_len(ui, start_w + status_w + apps_all + bar_logic::wave_headroom(&lens) + DOCK_SLACK_DIP);

    ui.scope_builder(UiBuilder::new().max_rect(launcher_rect), |ui| {
        ui.set_clip_rect(launcher_rect.expand(BAR_HOVER_OUTLINE_PAD));
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            paint_status_cluster(
                ui,
                clock,
                status,
                volume,
                wifi_open,
                vol_open,
                bt_open,
                overflow_open,
                calendar_open,
                lang_open,
                battery_open,
                settings,
                lang,
                cmd,
                false,
                tray_icons,
                textures,
                &launcher_mods,
            );
        });
    });
    ui.scope_builder(UiBuilder::new().max_rect(hotseat_rect), |ui| {
        ui.set_clip_rect(hotseat_rect.expand(BAR_HOVER_OUTLINE_PAD));
        paint_slot_strip(
            ui,
            shown,
            slots,
            textures,
            settings,
            false,
            show_ellipsis,
            extra_if_centered,
            seat_overflow_open,
            task_nav,
            cmd,
        );
    });
    ui.scope_builder(UiBuilder::new().max_rect(cluster_rect), |ui| {
        ui.set_clip_rect(cluster_rect.expand(BAR_HOVER_OUTLINE_PAD));
        ui.horizontal_centered(|ui| {
            paint_status_cluster(
                ui,
                clock,
                status,
                volume,
                wifi_open,
                vol_open,
                bt_open,
                overflow_open,
                calendar_open,
                lang_open,
                battery_open,
                settings,
                lang,
                cmd,
                false,
                tray_icons,
                textures,
                &status_mods,
            );
        });
    });
    if let Some(strip) = desktop_strip {
        paint_show_desktop(ui, strip, cmd);
    }
}

/// `Settings::bar_order` as `dock_bands_ordered` takes it.
fn bar_order_ids(settings: &Settings) -> [u8; 3] {
    settings.bar_order().map(|block| match block {
        crate::settings::BarBlock::Launcher => 0,
        crate::settings::BarBlock::Apps => 1,
        crate::settings::BarBlock::Status => 2,
    })
}

/// Lead space before the app buttons for `Settings::apps_align` (centred = half the slack).
fn apps_lead(settings: &Settings, centred: f32) -> f32 {
    // A dock's row sits mid-band: the wave grows into the room left on both sides.
    if settings.bar_dock {
        return centred;
    }
    match settings.apps_align {
        crate::settings::AppsAlign::Start => 0.0,
        crate::settings::AppsAlign::Center => centred,
        crate::settings::AppsAlign::End => centred * 2.0,
    }
}

fn dock_edge(edge: BarEdge) -> bar_logic::DockEdge {
    match edge {
        BarEdge::Bottom => bar_logic::DockEdge::Bottom,
        BarEdge::Top => bar_logic::DockEdge::Top,
        BarEdge::Left => bar_logic::DockEdge::Left,
        BarEdge::Right => bar_logic::DockEdge::Right,
    }
}

/// Pull the hotseat off the docked edge so resting tiles (Align::Max/Min) share the
/// status-strip midline on every edge; the wave still grows inward from there.
fn hotseat_inset_rect(rect: Rect, thick: f32, edge: BarEdge) -> Rect {
    let inset = bar_logic::hotseat_cross_inset(thick, chrome::tile_size());
    let (left, top, right, bottom) = bar_logic::hotseat_layout_rect(
        rect.left(),
        rect.top(),
        rect.right(),
        rect.bottom(),
        inset,
        dock_edge(edge),
    );
    Rect::from_min_max(Pos2::new(left, top), Pos2::new(right, bottom))
}

/// Thin accent line on the inward edge of the visible strip (always opaque).
fn paint_edge_accent(ui: &egui::Ui, strip: Rect, settings: &Settings) {
    if !settings.edge_accent_enabled {
        return;
    }
    let (x, y, w, h) = bar_logic::edge_accent_rect(
        strip.left(),
        strip.top(),
        strip.width(),
        strip.height(),
        chrome::EDGE_ACCENT_THICK_DIP,
        dock_edge(settings.edge),
    );
    ui.painter().rect_filled(
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h)),
        0.0,
        chrome::color_from_rgb(crate::wallpaper_accent::effective(settings)),
    );
}

#[derive(Clone, Copy)]
struct WaveAnimation {
    from: f32,
    to: f32,
    started_at: f64,
}

impl WaveAnimation {
    fn value_at(self, now: f64) -> f32 {
        let progress = ((now - self.started_at) / f64::from(bar_logic::WAVE_ANIM_SECS)) as f32;
        bar_logic::wave_eased_value(self.from, self.to, progress)
    }
}

fn animate_wave_scale(ui: &egui::Ui, id: Id, target: f32) -> f32 {
    let now = ui.ctx().input(|input| input.time);
    let mut animation = ui
        .memory(|memory| memory.data.get_temp::<WaveAnimation>(id))
        .unwrap_or(WaveAnimation {
            from: 1.0,
            to: target,
            started_at: now,
        });
    let current = animation.value_at(now);
    if animation.to != target {
        animation = WaveAnimation {
            from: current,
            to: target,
            started_at: now,
        };
    }
    let value = animation.value_at(now);
    if value != target {
        ui.ctx().request_repaint();
    }
    ui.memory_mut(|memory| memory.data.insert_temp(id, animation));
    value
}

fn paint_slot_strip(
    ui: &mut egui::Ui,
    slots: &[BarSlot],
    peers: &[BarSlot],
    textures: &HashMap<String, TextureHandle>,
    settings: &Settings,
    vertical: bool,
    show_ellipsis: bool,
    lead: f32,
    overflow_open: bool,
    task_nav: Option<usize>,
    cmd: &mut BarCmd,
) {
    let mut pin_hits: Vec<(Rect, usize)> = Vec::new();
    let _ = peers;
    ui.spacing_mut().item_spacing = Vec2::splat(2.0);
    // Wave grows *inward* from the docked edge (2× tiles use the overflow band). Align::Center
    // spilled magnified icons outside the HWND into click-through — unclickable + broken anim.
    let outer_align = match settings.edge {
        BarEdge::Bottom | BarEdge::Right => Align::Max,
        BarEdge::Top | BarEdge::Left => Align::Min,
    };
    ui.memory_mut(|m| m.data.remove::<usize>(Id::new("task-wave-hover-now")));
    let center = ui
        .memory(|m| m.data.get_temp::<usize>(Id::new("task-wave-hover")))
        .or(task_nav);
    // A dock grows the row both ways from its middle (the room is in `wave_headroom`).
    let lead = if settings.bar_dock {
        let grown: f32 = slots
            .iter()
            .enumerate()
            .map(|(index, slot)| {
                let id = Id::new(("task-wave", slot.hwnd, slot.exe.as_str()));
                let scale = animate_wave_scale(ui, id, bar_logic::wave_target(index, center));
                (scale - 1.0) * task_button_len(slot, settings, vertical)
            })
            .sum();
        (lead - grown * 0.5).max(0.0)
    } else {
        lead
    };
    if vertical {
        ui.with_layout(Layout::top_down(outer_align), |ui| {
            if lead > 0.0 {
                ui.add_space(lead);
            }
            for (index, slot) in slots.iter().enumerate() {
                // A vertical bar is a tile wide: no room for a label.
                let icon_only = true;
                let target = bar_logic::wave_target(index, center);
                let scale = animate_wave_scale(
                    ui,
                    Id::new(("task-wave", slot.hwnd, slot.exe.as_str())),
                    target,
                );
                if let Some(next) = paint_task_button(
                    ui,
                    slot,
                    textures,
                    icon_only,
                    index,
                    &mut pin_hits,
                    task_nav == Some(index),
                    scale,
                    vertical,
                    settings.edge,
                ) {
                    *cmd = next;
                }
            }
            if show_ellipsis {
                paint_seat_ellipsis(ui, overflow_open, cmd);
            }
        });
    } else {
        ui.with_layout(Layout::left_to_right(outer_align), |ui| {
            if lead > 0.0 {
                ui.add_space(lead);
            }
            for (index, slot) in slots.iter().enumerate() {
                let icon_only = task_icon_only(slot, settings);
                let target = bar_logic::wave_target(index, center);
                let scale = animate_wave_scale(
                    ui,
                    Id::new(("task-wave", slot.hwnd, slot.exe.as_str())),
                    target,
                );
                if let Some(next) =
                    paint_task_button(
                        ui,
                        slot,
                        textures,
                        icon_only,
                        index,
                        &mut pin_hits,
                        task_nav == Some(index),
                        scale,
                        vertical,
                        settings.edge,
                    )
                {
                    *cmd = next;
                }
            }
            if show_ellipsis {
                paint_seat_ellipsis(ui, overflow_open, cmd);
            }
        });
    }
    let hovered_now = ui.memory(|m| m.data.get_temp::<usize>(Id::new("task-wave-hover-now")));
    ui.memory_mut(|m| {
        if let Some(index) = hovered_now {
            m.data.insert_temp(Id::new("task-wave-hover"), index);
        } else {
            m.data.remove::<usize>(Id::new("task-wave-hover"));
        }
    });
    finish_pin_drag(ui, &pin_hits, cmd);
}

fn paint_seat_ellipsis(ui: &mut egui::Ui, overflow_open: bool, cmd: &mut BarCmd) {
    let fill = if overflow_open {
        chrome::selected()
    } else {
        chrome::elevated()
    };
    let btn = ui.add_sized(
        Vec2::splat(chrome::tile_size().min(ui.available_width().max(22.0))),
        Button::new(chrome::bar_glyph_text(chrome::GLYPH_MORE))
            .fill(fill)
            .sense(Sense::click())
            .corner_radius(chrome::row_rounding()),
    );
    if btn
        .on_hover_text(loc::t("Інші вікна", "More windows"))
        .clicked()
    {
        *cmd = BarCmd::ToggleSeatOverflow;
    }
}

fn paint_bar_vertical(
    ui: &mut egui::Ui,
    slots: &[BarSlot],
    textures: &HashMap<String, TextureHandle>,
    clock: &taskbar::ClockFace,
    status: &StatusChips,
    volume: &VolumeState,
    wifi_open: bool,
    vol_open: bool,
    bt_open: bool,
    overflow_open: bool,
    seat_overflow_open: bool,
    calendar_open: bool,
    lang_open: bool,
    battery_open: bool,
    settings: &Settings,
    lang: &str,
    task_nav: Option<usize>,
    cmd: &mut BarCmd,
    hidden_slots: &mut Vec<BarSlot>,
    tray_icons: &[TrayIcon],
) {
    let full = ui.max_rect();
    ui.allocate_rect(full, Sense::hover());
    let tile = chrome::tile_size();
    let pitch = tile + 2.0;
    let corner_n = corner_tray_icons(tray_icons, &settings.corner_tray).len().min(8);
    let (launcher_mods, status_mods) = settings.bar_modules();
    crate::sysstat::set_wanted(settings.show_system, settings.show_recycle);
    let start_h = block_len(&launcher_mods, settings, status, corner_n, true);
    let status_h = block_len(&status_mods, settings, status, corner_n, true) + if settings.show_desktop {
        bar_logic::SHOW_DESKTOP_DIP
    } else {
        0.0
    };
    let bands = bar_logic::dock_bands_ordered(full.height(), start_h, status_h, 4.0, bar_order_ids(settings));
    note_bar_spans(&bands);
    let thick = chrome::bar_height().min(full.width());
    let strip_left = if settings.edge == BarEdge::Right {
        full.right() - thick
    } else {
        full.left()
    };
    let launcher_rect = Rect::from_min_size(
        Pos2::new(strip_left, full.top() + bands.start),
        Vec2::new(thick, bands.start_len),
    );
    let hotseat_rect = hotseat_inset_rect(
        Rect::from_min_size(
            Pos2::new(full.left(), full.top() + bands.seat),
            Vec2::new(full.width(), bands.seat_len.max(0.0)),
        ),
        thick,
        settings.edge,
    );
    paint_edge_accent(
        ui,
        Rect::from_min_size(Pos2::new(strip_left, full.top()), Vec2::new(thick, full.height())),
        settings,
    );
    let status_rect = Rect::from_min_size(
        Pos2::new(strip_left, full.top() + bands.status),
        Vec2::new(thick, bands.status_len.max(0.0)),
    );
    let (cluster_rect, desktop_strip) = split_status_band(status_rect, settings.show_desktop, true);
    ui.ctx().memory_mut(|m| {
        m.data.insert_temp(
            Id::new("seat-capacity"),
            bar_logic::hotseat_tile_capacity(hotseat_rect.height(), pitch),
        );
    });
    note_dock_len(
        ui,
        start_h + status_h + slots.len() as f32 * pitch + bar_logic::wave_headroom(&vec![tile; slots.len()]) + DOCK_SLACK_DIP,
    );
    let visible = bar_logic::hotseat_visible_count(hotseat_rect.height(), slots.len(), pitch);
    let show_ellipsis = visible < slots.len();
    let (shown, hidden) = slots.split_at(visible.min(slots.len()));
    hidden_slots.clear();
    hidden_slots.extend_from_slice(hidden);
    let extra_if_centered = if show_ellipsis {
        0.0
    } else {
        apps_lead(
            settings,
            bar_logic::strip_lead_space(
                hotseat_rect.height(),
            shown.len() + usize::from(show_ellipsis),
            tile,
            2.0,
            ),
        )
    };

    ui.scope_builder(UiBuilder::new().max_rect(launcher_rect), |ui| {
        ui.set_clip_rect(launcher_rect.expand(BAR_HOVER_OUTLINE_PAD));
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            paint_status_cluster(
                ui,
                clock,
                status,
                volume,
                wifi_open,
                vol_open,
                bt_open,
                overflow_open,
                calendar_open,
                lang_open,
                battery_open,
                settings,
                lang,
                cmd,
                true,
                tray_icons,
                textures,
                &launcher_mods,
            );
        });
    });
    ui.scope_builder(UiBuilder::new().max_rect(hotseat_rect), |ui| {
        ui.set_clip_rect(hotseat_rect.expand(BAR_HOVER_OUTLINE_PAD));
        paint_slot_strip(
            ui,
            shown,
            slots,
            textures,
            settings,
            true,
            show_ellipsis,
            extra_if_centered,
            seat_overflow_open,
            task_nav,
            cmd,
        );
    });
    ui.scope_builder(UiBuilder::new().max_rect(cluster_rect), |ui| {
        ui.set_clip_rect(cluster_rect.expand(BAR_HOVER_OUTLINE_PAD));
        ui.set_max_width(cluster_rect.width());
        ui.spacing_mut().item_spacing = Vec2::new(2.0, 4.0);
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            paint_status_cluster(
                ui,
                clock,
                status,
                volume,
                wifi_open,
                vol_open,
                bt_open,
                        overflow_open,
                calendar_open,
                lang_open,
                battery_open,
                settings,
                lang,
                cmd,
                true,
                tray_icons,
                textures,
                &status_mods,
            );
        });
    });
    if let Some(strip) = desktop_strip {
        paint_show_desktop(ui, strip, cmd);
    }
}

fn split_status_band(status: Rect, show_desktop: bool, vertical: bool) -> (Rect, Option<Rect>) {
    let ((x, y, w, h), strip) = bar_logic::status_with_show_desktop(
        status.min.x,
        status.min.y,
        status.width(),
        status.height(),
        show_desktop,
        vertical,
    );
    let cluster = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
    let strip = strip.map(|(sx, sy, sw, sh)| Rect::from_min_size(Pos2::new(sx, sy), Vec2::new(sw, sh)));
    (cluster, strip)
}

fn paint_show_desktop(ui: &mut egui::Ui, strip: Rect, cmd: &mut BarCmd) {
    let response = ui.interact(strip, Id::new("show-desktop"), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(strip, 0.0, chrome::selected());
    }
    let mark = if strip.width() <= strip.height() {
        Rect::from_center_size(
            strip.center(),
            Vec2::new(2.0, (strip.height() * 0.42).max(8.0)),
        )
    } else {
        Rect::from_center_size(
            strip.center(),
            Vec2::new((strip.width() * 0.42).max(8.0), 2.0),
        )
    };
    let color = if hovered {
        chrome::accent()
    } else {
        chrome::text().gamma_multiply(0.45)
    };
    ui.painter().rect_filled(mark, 1.0, color);
    if response
        .on_hover_cursor(egui::CursorIcon::Default)
        .on_hover_text(loc::t(
            "Показати робочий стіл · Win+D",
            "Show desktop · Win+D",
        ))
        .clicked()
    {
        *cmd = BarCmd::ToggleDesktop;
    }
}

fn paint_status_cluster(
    ui: &mut egui::Ui,
    clock: &taskbar::ClockFace,
    status: &StatusChips,
    volume: &VolumeState,
    wifi_open: bool,
    vol_open: bool,
    bt_open: bool,
    overflow_open: bool,
    calendar_open: bool,
    lang_open: bool,
    battery_open: bool,
    settings: &Settings,
    lang: &str,
    cmd: &mut BarCmd,
    vertical: bool,
    tray_icons: &[TrayIcon],
    textures: &HashMap<String, TextureHandle>,
    modules: &[crate::settings::StatusModule],
) {
    let paint_clock = |ui: &mut egui::Ui, cmd: &mut BarCmd| {
        let fill = if calendar_open {
            chrome::selected()
        } else {
            Color32::TRANSPARENT
        };
        let clock_ui = Frame::new()
            .fill(fill)
            .corner_radius(chrome::row_rounding())
            .inner_margin(Margin::symmetric(4, 1))
            .show(ui, |ui| {
        if vertical {
            let (hour, minute, date_short) =
                bar_logic::vertical_clock_lines(&clock.time, clock.date.as_deref());
            let clock_size = Vec2::new(
                ui.available_width().min(chrome::tile_size()).max(22.0),
                bar_logic::vertical_clock_height(settings.show_date) * chrome::bar_scale(),
            );
            ui.allocate_ui_with_layout(
                clock_size,
                Layout::top_down(Align::Center),
                |ui| {
                    ui.set_width(clock_size.x);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(hour).color(chrome::text()).size(13.0 * chrome::bar_scale()).strong(),
                        )
                        .truncate(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(minute).color(chrome::text()).size(13.0 * chrome::bar_scale()).strong(),
                        )
                        .truncate(),
                    );
                    if settings.show_date {
                        if let Some(date) = date_short {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(date).color(chrome::muted()).size(10.0 * chrome::bar_scale()),
                                )
                                .truncate(),
                            );
                        }
                    }
                },
            );
        } else {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add(
                    egui::Label::new(
                        RichText::new(&clock.time)
                            .color(chrome::text())
                            .size(16.0 * chrome::bar_scale())
                            .strong(),
                    )
                    .truncate(),
                );
                if settings.show_date {
                    if let Some(date) = clock.date.as_deref() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(date)
                                    .color(chrome::muted())
                                    .size(12.0 * chrome::bar_scale()),
                            )
                            .truncate(),
                        );
                    }
                }
            });
        }
            });
        let hit = clock_ui.response.interact(Sense::click());
        let tip = loc::t(
            "ЛКМ: календар · ПКМ / Win+N: центр сповіщень",
            "Left-click: calendar · Right-click / Win+N: notification center",
        );
        let response = hit
            .on_hover_cursor(egui::CursorIcon::Default)
            .on_hover_text(tip);
        if response.secondary_clicked() {
            *cmd = BarCmd::OpenNotificationCenter;
        } else if response.clicked() {
            *cmd = BarCmd::ToggleCalendar;
        }
    };
    let paint_lang = |ui: &mut egui::Ui, cmd: &mut BarCmd| {
        if !settings.show_language {
            return;
        }
        let lang_fill = if lang_open {
            chrome::selected()
        } else {
            chrome::elevated()
        };
        let lang_btn = ui.add_sized(
            Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0)),
            Button::new(RichText::new(lang).color(chrome::text()).size(13.0).strong())
                .fill(lang_fill)
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        if lang_btn
            .on_hover_cursor(egui::CursorIcon::Default)
            .on_hover_text(loc::t("Мова введення", "Input language"))
            .clicked()
        {
            *cmd = BarCmd::ToggleLanguage;
        }
    };
    // Where the tray icons land on screen this frame (`tray::set_icon_rects`, for
    // `Shell_NotifyIconGetRect`).
    let tray_rects: std::cell::RefCell<(Vec<(isize, u32, windows::core::GUID, (i32, i32, i32, i32))>, Option<(i32, i32, i32, i32)>)> =
        std::cell::RefCell::new((Vec::new(), None));
    let screen_rect = |ui: &egui::Ui, r: Rect| screen_px_rect(ui.ctx(), r);
    let paint_overflow = |ui: &mut egui::Ui, cmd: &mut BarCmd| {
        if !settings.show_overflow {
            return;
        }
        let fill = if overflow_open {
            chrome::selected()
        } else {
            chrome::elevated()
        };
        let ov = ui.add_sized(
            Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0)),
            Button::new(chrome::bar_glyph_text(chrome::GLYPH_CHEVRON_UP))
                .fill(fill)
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        ui.memory_mut(|m| {
            m.data.insert_temp(Id::new("overflow-chip-rect"), ov.rect);
        });
        tray_rects.borrow_mut().1 = Some(screen_rect(ui, ov.rect));
        if ov
            .on_hover_text(loc::t("Відобразити приховані піктограми", "Show hidden icons"))
            .clicked()
        {
            *cmd = BarCmd::ToggleOverflow;
        }
    };
    let paint_corner_tray = |ui: &mut egui::Ui, cmd: &mut BarCmd| {
        for icon in corner_tray_icons(tray_icons, &settings.corner_tray) {
            let tex_key = icon.texture_key();
            let image = textures.get(&tex_key).map(|tex| {
                Image::new((tex.id(), Vec2::splat(chrome::bar_icon_size())))
                    .fit_to_exact_size(Vec2::splat(chrome::bar_icon_size()))
            });
            let inner = if let Some(image) = image {
                Button::image(image)
            } else {
                let letter = icon
                    .title
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "•".into());
                Button::new(RichText::new(letter).color(chrome::text()).size(12.0))
            };
            let button = ui.add_sized(
                Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0)),
                inner
                    .fill(chrome::elevated())
                    .sense(Sense::click_and_drag())
                    .corner_radius(chrome::row_rounding()),
            );
            let tip = format!(
                "{}\n{}",
                icon.title,
                loc::t(
                    "Перетягніть, щоб сховати · ПКМ: меню · СКМ: сховати",
                    "Drag to hide · Right-click: menu · Middle-click: hide",
                )
            );
            tray_rects.borrow_mut().0.push((icon.hwnd, icon.uid, icon.guid, screen_rect(ui, button.rect)));
            let response = button.on_hover_text(tip);
            let drag_delta = ui.input(|i| {
                match (i.pointer.press_origin(), i.pointer.latest_pos()) {
                    (Some(origin), Some(pos)) if response.dragged() || response.drag_stopped() => {
                        origin.distance(pos)
                    }
                    _ => 0.0,
                }
            });
            if response.dragged() && drag_delta >= bar_logic::PIN_DRAG_THRESHOLD_DIP {
                if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
                    ui.painter().circle_filled(pos, 8.0, chrome::accent().gamma_multiply(0.7));
                }
            }
            if response.middle_clicked() {
                *cmd = BarCmd::ToggleCornerTray(icon.pin_key());
            } else if response.secondary_clicked() {
                *cmd = BarCmd::ContextTray(icon.clone());
            } else {
                match bar_logic::tray_icon_gesture(
                    drag_delta,
                    response.clicked(),
                    response.drag_stopped(),
                ) {
                    bar_logic::TrayIconGesture::TogglePin => {
                        *cmd = BarCmd::ToggleCornerTray(icon.pin_key());
                    }
                    bar_logic::TrayIconGesture::Click => {
                        *cmd = BarCmd::ClickTray(icon.clone(), response.double_clicked());
                    }
                    bar_logic::TrayIconGesture::None => {}
                }
            }
        }
    };
                    let vol_glyph = if volume.muted {
                        chrome::GLYPH_VOLUME_MUTE
                    } else {
                        chrome::GLYPH_VOLUME
                    };
                    let vol_tip = if volume.muted {
        loc::t("Без звуку", "Volume muted").to_string()
                    } else {
        format!("{} {}%", loc::t("Гучність", "Volume"), volume.percent)
    };
                    let bt_tip = if !status.bluetooth_present {
        loc::t("Bluetooth — немає радіо", "Bluetooth — no radio")
                    } else if status.bluetooth_connectable {
        loc::t("Bluetooth увімкнено", "Bluetooth on")
                    } else {
        loc::t("Bluetooth вимкнено", "Bluetooth off")
    };
    let wifi_tip = if let Some(ssid) = status.wifi_ssid.as_deref() {
        format!("Wi-Fi · {ssid}")
    } else if status.wifi_radio_on {
        loc::t("Wi-Fi · немає з'єднання", "Wi-Fi · disconnected").into()
    } else {
        loc::t("Wi-Fi вимкнено", "Wi-Fi off").into()
    };

    // The user's order (Personalize → «Панель» → «Розкладка»); the same along a vertical bar.
    let _ = vertical;
    for module in modules.iter().copied() {
        use crate::settings::StatusModule as M;
        match module {
            M::Start => paint_start_button(ui, cmd),
            M::Search if settings.show_search => paint_search_button(ui, cmd),
            M::TaskView if settings.show_task_view => paint_task_view_button(ui, cmd),
            M::Corner => paint_corner_tray(ui, cmd),
            M::Overflow => paint_overflow(ui, cmd),
            M::Wifi if settings.show_wifi => {
                glyph_chip(
                    ui,
                    chrome::GLYPH_WIFI,
                    wifi_open,
                    &wifi_tip,
                    status.wifi_connected,
                    cmd,
                    BarCmd::ToggleWifi,
                    None,
                );
            }
            M::Bluetooth if settings.show_bluetooth => {
                glyph_chip(
                    ui,
                    chrome::GLYPH_BLUETOOTH,
                    bt_open,
                    bt_tip,
                    status.bluetooth_connectable,
                    cmd,
                    BarCmd::ToggleBluetooth,
                    None,
                );
            }
            M::Volume if settings.show_volume => {
                glyph_chip(
                    ui,
                    vol_glyph,
                    vol_open,
                    &vol_tip,
                    false,
                    cmd,
                    BarCmd::ToggleVolume,
                    Some(volume.percent),
                );
            }
            M::Battery => {
                paint_battery_chip(ui, &status.battery, battery_open, settings.show_battery, cmd)
            }
            M::Language => paint_lang(ui, cmd),
            M::Clock if !settings.hide_clock => paint_clock(ui, cmd),
            M::Media if settings.show_media => paint_media_chip(ui, vertical, vol_open, cmd),
            M::System if settings.show_system => paint_system_chip(ui, vertical, cmd),
            M::Recycle if settings.show_recycle => paint_recycle_chip(ui, cmd),
            _ => {}
        }
    }
    // Only a bar that painted the tray tells where its icons are (the extra bars have none).
    let (shown, overflow) = tray_rects.take();
    if !shown.is_empty() || overflow.is_some() {
        tray::set_icon_rects(shown, overflow);
    }
}

/// Now playing on the bar: ⏯ (right-click: next), and on a horizontal bar the track,
/// which opens Quick settings with the full media card.
fn paint_media_chip(ui: &mut egui::Ui, vertical: bool, open: bool, cmd: &mut BarCmd) {
    use crate::media::MediaCmd;
    let Some(media) = crate::media::brief() else {
        return;
    };
    let s = chrome::bar_scale();
    let tile = Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0));
    let title = if media.title.is_empty() { media.app.clone() } else { media.title.clone() };
    let mut tip = title.clone();
    if !media.artist.is_empty() {
        tip.push_str(" — ");
        tip.push_str(&media.artist);
    }
    tip.push_str(&format!(
        "\n{}",
        loc::t("ЛКМ: пауза / відтворення · ПКМ: наступний", "Click: play / pause · Right-click: next")
    ));
    let glyph = if media.playing { GLYPH_MEDIA_PAUSE } else { GLYPH_MEDIA_PLAY };
    let button = ui
        .add_sized(
            tile,
            Button::new(chrome::bar_glyph_text(glyph))
                .fill(chrome::elevated())
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        )
        .on_hover_text(&tip);
    if button.clicked() && media.can_toggle {
        *cmd = BarCmd::Media(MediaCmd::PlayPause);
    } else if button.secondary_clicked() && media.can_next {
        *cmd = BarCmd::Media(MediaCmd::Next);
    }
    if vertical {
        return;
    }
    let size = Vec2::new(MEDIA_LABEL_DIP * s - 8.0, tile.y);
    let fill = if open { chrome::selected() } else { Color32::TRANSPARENT };
    let label = Frame::new()
        .fill(fill)
        .corner_radius(chrome::row_rounding())
        .inner_margin(Margin::symmetric(4, 0))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(size);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(((size.y - 30.0 * s) / 2.0).max(0.0));
                ui.add(
                    egui::Label::new(
                        RichText::new(&title).color(chrome::text()).size(12.0 * s).strong(),
                    )
                    .truncate()
                    .selectable(false),
                );
                let second = if media.artist.is_empty() { &media.app } else { &media.artist };
                ui.add(
                    egui::Label::new(RichText::new(second).color(chrome::muted()).size(11.0 * s))
                        .truncate()
                        .selectable(false),
                );
            });
        });
    let hit = label
        .response
        .interact(Sense::click())
        .on_hover_cursor(egui::CursorIcon::Default)
        .on_hover_text(&tip);
    if hit.clicked() {
        *cmd = BarCmd::ToggleVolume;
    } else if hit.secondary_clicked() && media.can_next {
        *cmd = BarCmd::Media(MediaCmd::Next);
    }
}

/// CPU and memory on the bar (`sysstat`); a click opens Task Manager.
fn paint_system_chip(ui: &mut egui::Ui, vertical: bool, cmd: &mut BarCmd) {
    let stats = crate::sysstat::current();
    let s = chrome::bar_scale();
    let cpu = stats.cpu.map_or_else(|| "—".to_string(), |c| format!("{c}%"));
    let ram = format!("{:.1}", stats.ram_used_gb).replace('.', loc::t(",", "."));
    let tip = format!(
        "{} {cpu}\n{} {ram} / {:.1} {} ({}%)\n{}",
        loc::t("Процесор", "CPU"),
        loc::t("Пам'ять", "Memory"),
        stats.ram_total_gb,
        loc::t("ГБ", "GB"),
        stats.ram_pct,
        loc::t("ЛКМ: Диспетчер завдань", "Click: Task Manager"),
    );
    let tile = chrome::tile_size().min(ui.available_width()).max(22.0);
    let size = if vertical {
        Vec2::new(tile, tile + 8.0 * s)
    } else {
        Vec2::new(SYSTEM_LABEL_DIP * s - 8.0, tile)
    };
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let hover = response.hovered();
    ui.painter().rect_filled(
        rect,
        chrome::row_rounding(),
        if hover { chrome::hover() } else { chrome::elevated() },
    );
    let painter = ui.painter();
    let strong = FontId::proportional(12.0 * s);
    let small = FontId::proportional(10.0 * s);
    // CPU over 85 % in the accent, so a pegged core shows from the corner of an eye.
    let cpu_color = if stats.cpu.is_some_and(|c| c >= 85) { chrome::accent() } else { chrome::text() };
    if vertical {
        painter.text(rect.center() - Vec2::new(0.0, 7.0 * s), egui::Align2::CENTER_CENTER, &cpu, strong, cpu_color);
        painter.text(rect.center() + Vec2::new(0.0, 8.0 * s), egui::Align2::CENTER_CENTER, &ram, small, chrome::muted());
    } else {
        let left = rect.left_center() + Vec2::new(8.0 * s, 0.0);
        let cpu_label = format!("{} {cpu}", loc::t("ЦП", "CPU"));
        let used = painter.text(left, egui::Align2::LEFT_CENTER, &cpu_label, strong, cpu_color);
        painter.text(
            Pos2::new(used.right() + 8.0 * s, rect.center().y),
            egui::Align2::LEFT_CENTER,
            format!("{ram} {}", loc::t("ГБ", "GB")),
            small,
            chrome::muted(),
        );
    }
    if response.on_hover_cursor(egui::CursorIcon::Default).on_hover_text(tip).clicked() {
        *cmd = BarCmd::OpenTaskMgr;
    }
}

/// Recycle Bin on the bar: the bin glyph, a badge with the item count; a click opens it.
fn paint_recycle_chip(ui: &mut egui::Ui, cmd: &mut BarCmd) {
    let stats = crate::sysstat::current();
    let items = stats.recycle_items.unwrap_or(0);
    let tile = Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0));
    let button = ui.add_sized(
        tile,
        Button::new(chrome::bar_glyph_text(GLYPH_RECYCLE))
            .fill(chrome::elevated())
            .sense(Sense::click())
            .corner_radius(chrome::row_rounding()),
    );
    if items > 0 {
        let text = if items > 99 { "99+".to_string() } else { items.to_string() };
        let s = chrome::bar_scale();
        let font = FontId::proportional(9.0 * s);
        let galley = ui.painter().layout_no_wrap(text, font, Color32::WHITE);
        let badge = Rect::from_min_size(
            button.rect.right_top() + Vec2::new(-galley.size().x - 8.0 * s, 3.0 * s),
            galley.size() + Vec2::new(5.0 * s, 1.0 * s),
        );
        ui.painter().rect_filled(badge, badge.height() / 2.0, chrome::accent());
        ui.painter().galley(badge.min + Vec2::new(2.5 * s, 0.5 * s), galley, Color32::WHITE);
    }
    let mb = stats.recycle_bytes as f64 / (1024.0 * 1024.0);
    let tip = if items == 0 {
        loc::t("Кошик порожній", "Recycle Bin is empty").to_string()
    } else if mb >= 1024.0 {
        format!("{} · {items} · {:.1} {}", loc::t("Кошик", "Recycle Bin"), mb / 1024.0, loc::t("ГБ", "GB"))
    } else {
        format!("{} · {items} · {:.0} {}", loc::t("Кошик", "Recycle Bin"), mb.max(1.0), loc::t("МБ", "MB"))
    };
    if button.on_hover_text(tip).clicked() {
        *cmd = BarCmd::OpenRecycleBin;
    }
}

const GLYPH_RECYCLE: &str = "\u{E74D}";

fn paint_battery_chip(
    ui: &mut egui::Ui,
    battery: &status::BatteryState,
    open: bool,
    show: bool,
    cmd: &mut BarCmd,
) {
    if !show || !battery.present {
        return;
    }
    let fill = if open {
        chrome::selected()
    } else {
        chrome::elevated()
    };
    let tile = Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0));
    let percent = battery.percent.unwrap_or(0);
    let tip = match battery.percent {
        Some(value) if battery.charging => format!(
            "{} {value}% · {}",
            loc::t("Батарея", "Battery"),
            loc::t("заряджається", "charging")
        ),
        Some(value) => format!("{} {value}%", loc::t("Батарея", "Battery")),
        None => loc::t("Батарея", "Battery").to_string(),
    };
    let button = ui.add_sized(
        tile,
        Button::new("")
            .fill(fill)
            .sense(Sense::click())
            .corner_radius(chrome::row_rounding()),
    );
    paint_battery_icon(ui.painter(), button.rect, percent, battery.charging);
    if button
        .on_hover_cursor(egui::CursorIcon::Default)
        .on_hover_text(tip)
        .clicked()
    {
        *cmd = BarCmd::ToggleBattery;
    }
}

fn paint_battery_icon(painter: &egui::Painter, tile: Rect, percent: u8, charging: bool) {
    let body = Rect::from_center_size(tile.center() - Vec2::new(1.2, 0.0), Vec2::new(16.0, 9.0));
    let nub = Rect::from_center_size(
        Pos2::new(body.right() + 1.4, body.center().y),
        Vec2::new(2.2, 4.0),
    );
    let stroke = chrome::text();
    painter.rect_stroke(
        body,
        1.5,
        egui::Stroke::new(1.2_f32, stroke),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(nub, 0.6, stroke);
    let inner = body.shrink(1.8);
    let ratio = (f32::from(percent) / 100.0).clamp(0.0, 1.0);
    if ratio <= 0.0 {
        return;
    }
    let fill = Rect::from_min_size(
        inner.min,
        Vec2::new((inner.width() * ratio).max(1.0), inner.height()),
    );
    let color = if percent <= BATTERY_LOW_PERCENT && !charging {
        Color32::from_rgb(232, 96, 80)
    } else if charging {
        chrome::accent()
    } else {
        stroke
    };
    painter.rect_filled(fill, 1.0, color);
}

fn glyph_chip(
    ui: &mut egui::Ui,
    glyph: &str,
    selected: bool,
    tip: &str,
    dot: bool,
    cmd: &mut BarCmd,
    next: BarCmd,
    wheel_volume: Option<u8>,
) {
    let fill = if selected {
        chrome::selected()
    } else {
        chrome::elevated()
    };
    let tile = Vec2::splat(chrome::tile_size().min(ui.available_width()).max(22.0));
    let button = ui.add_sized(
        tile,
        Button::new(chrome::bar_glyph_text(glyph))
            .fill(fill)
            .sense(Sense::click())
            .corner_radius(chrome::row_rounding()),
    );
    if dot {
        let pos = button.rect.right_top() + Vec2::new(-7.0, 7.0);
        ui.painter()
            .circle_filled(pos, 3.2, chrome::text());
    }
    let button = button.on_hover_text(tip);
    if let Some(percent) = wheel_volume {
        if button.hovered() {
            let next_percent =
                bar_logic::volume_after_wheel(percent, ui.input(|i| i.raw_scroll_delta.y));
            if next_percent != percent {
                *cmd = BarCmd::WheelVolume {
                    percent: next_percent,
                };
                return;
            }
        }
    }
    if button.clicked() {
        *cmd = next;
    }
}

fn task_primary_cmd(
    clicked: bool,
    ctrl: bool,
    shift: bool,
    target: &str,
    hwnds: &[isize],
    paths: &[&str],
    current_hwnd: isize,
) -> Option<BarCmd> {
    if !clicked {
        return None;
    }
    match bar_logic::task_primary_modifier(ctrl, shift, !target.is_empty()) {
        bar_logic::TaskPrimaryModifier::NewInstance => Some(BarCmd::LaunchExe(target.to_string())),
        bar_logic::TaskPrimaryModifier::RunAsAdmin => Some(BarCmd::RunAs(target.to_string())),
        bar_logic::TaskPrimaryModifier::CycleWindows => {
            bar_logic::next_same_app_window(hwnds, paths, current_hwnd).map(BarCmd::Activate)
        }
        bar_logic::TaskPrimaryModifier::Focus => None,
    }
}

fn task_middle_cmd(middle: bool, slot: &BarSlot) -> Option<BarCmd> {
    if !middle {
        return None;
    }
    match bar_logic::task_middle_click(slot.running && slot.hwnd != 0, !slot.exe.is_empty()) {
        Some(bar_logic::TaskMiddleClick::Close) => Some(BarCmd::CloseWindow(slot.hwnd)),
        Some(bar_logic::TaskMiddleClick::Launch) => Some(BarCmd::LaunchExe(slot.exe.clone())),
        None => None,
    }
}

/// Dock length beyond the blocks: the gaps between them, the frame margins, the hotseat inset.
const DOCK_SLACK_DIP: f32 = 44.0;

/// What a docked bar needs along its edge, for `ShellApp` to size the window after the paint.
fn note_dock_len(ui: &egui::Ui, len: f32) {
    ui.ctx().memory_mut(|m| m.data.insert_temp(Id::new("dock-len"), len));
}

/// Width of a labelled task button (icon + title), at the bar's scale.
fn task_label_len() -> f32 {
    TASK_LABEL_DIP * chrome::bar_scale()
}

const TASK_LABEL_DIP: f32 = 168.0;

/// Pinned-only tiles and a bar without labels show the icon alone.
fn task_icon_only(slot: &BarSlot, settings: &Settings) -> bool {
    slot.pinned || !settings.show_labels
}

/// A task button's length along the bar (the wave magnification aside).
fn task_button_len(slot: &BarSlot, settings: &Settings, vertical: bool) -> f32 {
    if vertical || task_icon_only(slot, settings) {
        chrome::tile_size()
    } else {
        task_label_len()
    }
}

fn paint_task_button(
    ui: &mut egui::Ui,
    slot: &BarSlot,
    textures: &HashMap<String, TextureHandle>,
    icon_only: bool,
    index: usize,
    pin_hits: &mut Vec<(Rect, usize)>,
    keyboard_focus: bool,
    scale: f32,
    vertical: bool,
    edge: BarEdge,
) -> Option<BarCmd> {
    let drag_id = Id::new("bar-pin-drag");
    let group_hwnds = &slot.group_hwnds;
    let group_paths: Vec<&str> = group_hwnds.iter().map(|_| slot.exe.as_str()).collect();
    let response = paint_task_tile(
        ui,
        slot,
        textures,
        icon_only,
        slot.pinned,
        scale,
        vertical,
        edge,
    );
    if response.hovered() {
        ui.memory_mut(|m| m.data.insert_temp(Id::new("task-wave-hover-now"), index));
    }
    if keyboard_focus {
        ui.painter().rect_stroke(
            response.rect,
            chrome::row_rounding(),
            Stroke::new(2.0_f32, chrome::accent()),
            egui::StrokeKind::Outside,
        );
    }
    let caption = if scale >= bar_logic::WAVE_FOCUS_SCALE - 0.2 {
        Some(wave_caption(ui, response.rect, &slot.title, edge))
    } else {
        None
    };
    ui.memory_mut(|m| {
        let rects = m
            .data
            .get_temp_mut_or_insert_with(Id::new("bar-shape"), Vec::new);
        rects.push(response.rect);
        if let Some(caption) = caption {
            rects.push(caption);
        }
    });
    if slot.pinned {
        pin_hits.push((response.rect, index));
    }
    let alt = ui.input(|i| i.modifiers.alt);
    if response.secondary_clicked() || (response.clicked() && alt) {
        return Some(BarCmd::OpenTaskMenu {
            hwnd: slot.hwnd,
            path: slot.exe.clone(),
            title: slot.title.clone(),
            pinned: slot.pinned,
        });
    }
    if let Some(cmd) = task_middle_cmd(response.middle_clicked(), slot) {
        return Some(cmd);
    }
    if response.hovered() {
        let notches = bar_logic::wheel_notches(ui.input(|i| i.raw_scroll_delta.y));
        if let Some(hwnd) =
            bar_logic::step_same_app_window(group_hwnds, &group_paths, slot.hwnd, notches)
        {
            return Some(BarCmd::Activate(hwnd));
        }
    }
    let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
    if let Some(cmd) = task_primary_cmd(
        response.clicked(),
        ctrl,
        shift,
        &slot.exe,
        group_hwnds,
        &group_paths,
        slot.hwnd,
    ) {
        ui.memory_mut(|m| m.data.remove::<usize>(drag_id));
        return Some(cmd);
    }
    let drag_delta = ui.input(|i| {
        match (i.pointer.press_origin(), i.pointer.latest_pos()) {
            (Some(origin), Some(pos))
                if response.dragged() || response.drag_started() || response.drag_stopped() =>
            {
                origin.distance(pos)
            }
            _ => 0.0,
        }
    });
    let this_is_source = response.dragged() || response.drag_started() || response.drag_stopped();
    if slot.pinned {
        let dragging_from = ui.memory_mut(|m| m.data.get_persisted::<usize>(drag_id));
        match bar_logic::pin_tile_action(
            dragging_from,
            index,
            this_is_source,
            drag_delta,
            response.clicked(),
            false,
            ui.input(|i| i.pointer.primary_released()),
        ) {
            bar_logic::PinTileAction::BeginDrag => {
                ui.memory_mut(|m| m.data.insert_persisted(drag_id, index));
                if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
    let key = icons::texture_key(&slot.exe, slot.hwnd);
                    if let Some(tex) = textures.get(&key) {
                        let ghost = Rect::from_center_size(pos, Vec2::splat(chrome::tile_size()));
                        ui.painter().rect_filled(
                            ghost,
                            chrome::row_rounding(),
                            chrome::elevated().gamma_multiply(0.85),
                        );
                        egui::Image::new((tex.id(), Vec2::splat(chrome::bar_icon_size()))).paint_at(
                            ui,
                            Rect::from_center_size(pos, Vec2::splat(chrome::bar_icon_size())),
                        );
                    }
                }
            }
            bar_logic::PinTileAction::Launch => {
                ui.memory_mut(|m| m.data.remove::<usize>(drag_id));
                if slot.running && slot.hwnd != 0 {
                    return Some(BarCmd::Activate(slot.hwnd));
                }
                if !slot.exe.is_empty() {
                    return Some(BarCmd::LaunchExe(slot.exe.clone()));
                }
            }
            bar_logic::PinTileAction::DropReorder { .. } | bar_logic::PinTileAction::None => {}
        }
        let pointer = ui.input(|i| i.pointer.latest_pos());
        if dragging_from.is_some() && pointer.is_some_and(|p| response.rect.contains(p)) {
            let shift = ui.ctx().animate_bool_with_time(
                ui.id().with(("pin-shift", index)),
                true,
                0.12,
            );
            let r = response.rect.translate(Vec2::new(6.0 * shift, 0.0));
            ui.painter().rect_stroke(
                r,
                chrome::row_rounding(),
                Stroke::new(1.5_f32, chrome::accent()),
                egui::StrokeKind::Outside,
            );
        }
    } else if response.clicked() {
        if slot.running && slot.hwnd != 0 {
            return Some(BarCmd::Activate(slot.hwnd));
        }
        if !slot.exe.is_empty() {
            return Some(BarCmd::LaunchExe(slot.exe.clone()));
        }
    }
    None
}

fn finish_pin_drag(ui: &mut egui::Ui, hits: &[(Rect, usize)], cmd: &mut BarCmd) {
    let drag_id = Id::new("bar-pin-drag");
    let released = ui.input(|i| i.pointer.primary_released());
    let idle = ui.input(|i| !i.pointer.any_down() && !i.pointer.any_released());
    if idle {
        ui.memory_mut(|m| m.data.remove::<usize>(drag_id));
        return;
    }
    if !released {
        return;
    }
    let Some(from) = ui.memory_mut(|m| m.data.get_persisted::<usize>(drag_id)) else {
        return;
    };
    if let Some(pos) = ui.input(|i| i.pointer.latest_pos().or(i.pointer.interact_pos())) {
        let rects: Vec<(f32, f32, f32, f32)> = hits
            .iter()
            .map(|(rect, _)| (rect.min.x, rect.min.y, rect.width(), rect.height()))
            .collect();
        let hit = bar_logic::hit_index(pos.x, pos.y, &rects).map(|index| hits[index].1);
        if let Some(to) = bar_logic::pin_drop_to(from, hit) {
            *cmd = BarCmd::ReorderPins { from, to };
        }
    }
    ui.memory_mut(|m| m.data.remove::<usize>(drag_id));
}

fn wave_caption(ui: &mut egui::Ui, anchor: Rect, title: &str, edge: BarEdge) -> Rect {
    let label = short_caption(title);
    let galley = ui.fonts(|fonts| {
        fonts.layout_no_wrap(label, FontId::proportional(13.0), chrome::text())
    });
    let size = galley.size() + Vec2::splat(8.0);
    let pos = match edge {
        BarEdge::Top => Pos2::new(anchor.center().x - size.x * 0.5, anchor.bottom() + 6.0),
        BarEdge::Bottom => Pos2::new(
            anchor.center().x - size.x * 0.5,
            anchor.top() - 6.0 - size.y,
        ),
        BarEdge::Left => Pos2::new(anchor.right() + 6.0, anchor.center().y - size.y * 0.5),
        BarEdge::Right => Pos2::new(
            anchor.left() - 6.0 - size.x,
            anchor.center().y - size.y * 0.5,
        ),
    };
    let background = Rect::from_min_size(pos, size);
    ui.painter()
        .rect_filled(background, chrome::row_rounding(), chrome::elevated());
    ui.painter()
        .galley(pos + Vec2::splat(4.0), galley, chrome::text());
    background
}

fn short_caption(title: &str) -> String {
    let trimmed = title.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else if head.is_empty() {
        "Програма".to_string()
    } else {
        head
    }
}

fn paint_task_tile(
    ui: &mut egui::Ui,
    slot: &BarSlot,
    textures: &HashMap<String, TextureHandle>,
    icon_only: bool,
    allow_drag: bool,
    scale: f32,
    vertical: bool,
    edge: BarEdge,
) -> egui::Response {
    let key = icons::texture_key(&slot.exe, slot.hwnd);
    let hover_id = ui.id().with(("hov", slot.hwnd, slot.exe.as_str()));
    let last_hovered = ui.memory(|m| m.data.get_temp::<bool>(hover_id)).unwrap_or(false);
    let fg = ui.memory(|m| m.data.get_temp::<isize>(Id::new("fg-hwnd")).unwrap_or(0));
    let active = slot.running && slot.hwnd != 0 && (slot.hwnd == fg || slot.group_hwnds.contains(&fg));
    let indicator = chrome::task_indicator();
    let fill = if last_hovered {
        chrome::hover()
    } else if active && indicator == crate::settings::TaskIndicator::Fill {
        chrome::selected()
    } else {
        Color32::TRANSPARENT
    };
    let (tile_w, tile_h, icon_sz) = bar_logic::wave_button_size(
        scale,
        chrome::tile_size(),
        chrome::tile_size(),
        chrome::bar_icon_size(),
        vertical,
    );
    let tile = Vec2::new(tile_w, tile_h);
    let (nudge_x, nudge_y) =
        bar_logic::icon_optical_nudge(dock_edge(edge), chrome::BAR_ICON_OPTICAL_NUDGE);
    let optical = Vec2::new(nudge_x, nudge_y);
    let button = if icon_only {
        // Hit tile stays edge-aligned for the wave; paint the glyph a few DIP toward the
        // bar interior so app bitmap centers match Wi-Fi / tray / Start on every edge.
        let sense = if allow_drag {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let response = ui.allocate_response(tile, sense);
        if fill != Color32::TRANSPARENT {
            ui.painter()
                .rect_filled(response.rect, chrome::row_rounding(), fill);
        }
        let icon_center = response.rect.center() + optical;
        if let Some(tex) = textures.get(&key) {
            Image::new((tex.id(), Vec2::splat(icon_sz))).paint_at(
                ui,
                Rect::from_center_size(icon_center, Vec2::splat(icon_sz)),
            );
        } else {
            let letter = slot
                .title
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "•".into());
            let galley = ui.fonts(|fonts| {
                fonts.layout_no_wrap(letter, FontId::proportional(16.0), chrome::text())
            });
            let text_pos = Pos2::new(
                icon_center.x - galley.size().x * 0.5,
                icon_center.y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, chrome::text());
        }
        response
    } else {
        // Fixed width (`task_label_len`): icon, then the title cut with «…» — a long title
        // must not widen the button past what the seat fitting counted.
        let size = Vec2::new(task_label_len(), tile_h);
        let response = ui.allocate_response(size, Sense::click());
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(response.rect, chrome::row_rounding(), fill);
        }
        let pad = 8.0 * chrome::bar_scale();
        let icon_rect = Rect::from_center_size(
            Pos2::new(response.rect.left() + pad + icon_sz * 0.5, response.rect.center().y) + optical,
            Vec2::splat(icon_sz),
        );
        if let Some(tex) = textures.get(&key) {
            Image::new((tex.id(), Vec2::splat(icon_sz))).paint_at(ui, icon_rect);
        }
        let color = if slot.running { chrome::text() } else { chrome::muted() };
        let text_left = icon_rect.right() + pad * 0.75;
        let max_w = (response.rect.right() - pad * 0.5 - text_left).max(0.0);
        let mut job = egui::text::LayoutJob::single_section(
            slot.title.clone(),
            egui::TextFormat::simple(FontId::proportional(13.0 * chrome::bar_scale()), color),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
        let galley = ui.fonts(|fonts| fonts.layout_job(job));
        let pos = Pos2::new(text_left, response.rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(pos, galley, color);
        response
    };
    ui.memory_mut(|m| m.data.insert_temp(hover_id, button.hovered()));
    if slot.running {
        let (x, y, w, h) = bar_logic::chromeos_running_bar_ex(
            button.rect.left(),
            button.rect.top(),
            button.rect.width(),
            button.rect.height(),
            active,
        );
        let line = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h));
        match indicator {
            crate::settings::TaskIndicator::Line => {
                ui.painter().rect_filled(line, 1.0, chrome::accent());
            }
            // Same place as the line: a dot, or a short pill for the active window.
            crate::settings::TaskIndicator::Dot | crate::settings::TaskIndicator::Fill => {
                let r = 2.0 * chrome::bar_scale();
                if active && indicator == crate::settings::TaskIndicator::Dot {
                    let pill = Rect::from_center_size(line.center(), Vec2::new(5.0 * r, 2.0 * r));
                    ui.painter().rect_filled(pill, r, chrome::accent());
                } else if !active {
                    ui.painter().circle_filled(line.center(), r, chrome::muted());
                }
            }
        }
    }
    if crate::attention::any(&slot.group_hwnds) {
        paint_attention_badge(ui, button.rect);
    } else if slot.group_hwnds.len() > 1 {
        paint_window_count_badge(ui, button.rect, slot.group_hwnds.len());
    }
    if button.hovered() && slot.running && slot.hwnd != 0 {
        let group = if slot.group_hwnds.is_empty() {
            vec![slot.hwnd]
        } else {
            slot.group_hwnds.clone()
        };
        ui.memory_mut(|m| {
            m.data.insert_temp(
                Id::new("thumb-hover"),
                ThumbHoverHit {
            hwnd: slot.hwnd,
                    group,
                    rect: button.rect,
                },
            );
        });
    }
    button.on_hover_text(task_tile_hover_tip(slot))
}

fn task_tile_hover_tip(slot: &BarSlot) -> String {
    let gestures = loc::t(
        "Shift — нове · Ctrl — наступне · Alt — меню · СКМ — закрити/запустити",
        "Shift — new · Ctrl — next · Alt — menu · Middle-click — close/launch",
    );
    format!("{}\n{}", slot.title, gestures)
}

fn paint_attention_badge(ui: &mut egui::Ui, tile: Rect) {
    let center = Pos2::new(tile.right() - 7.0, tile.top() + 7.0);
    ui.painter()
        .circle_filled(center, 7.5, Color32::from_rgb(232, 112, 0));
    ui.painter()
        .circle_filled(center, 3.0, Color32::WHITE);
}

fn paint_window_count_badge(ui: &mut egui::Ui, tile: Rect, count: usize) {
    let label = if count > 9 {
        "9+".to_string()
    } else {
        count.to_string()
    };
    let radius = 7.5;
    let center = Pos2::new(tile.right() - 7.0, tile.top() + 7.0);
    ui.painter()
        .circle_filled(center, radius, chrome::accent());
    let galley = ui.fonts(|fonts| {
        fonts.layout_no_wrap(
            label,
            FontId::proportional(10.0),
            Color32::WHITE,
        )
    });
    let text_pos = Pos2::new(
        center.x - galley.size().x * 0.5,
        center.y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, Color32::WHITE);
}

fn paint_overflow(
    ui: &mut egui::Ui,
    panel: OverflowPanel,
    overflow: &[TaskEntry],
    bar_hidden: &[BarSlot],
    bar_peers: &[(isize, String)],
    tray_icons: &[TrayIcon],
    textures: &HashMap<String, TextureHandle>,
    corner_keys: &[String],
) -> BarCmd {
    match panel {
        OverflowPanel::Windows => paint_windows_overflow(ui, bar_hidden, bar_peers, textures),
        OverflowPanel::Tray => {
            paint_tray_overflow(ui, overflow, tray_icons, textures, corner_keys)
        }
    }
}

fn paint_windows_overflow(
    ui: &mut egui::Ui,
    bar_hidden: &[BarSlot],
    bar_peers: &[(isize, String)],
    textures: &HashMap<String, TextureHandle>,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.spacing_mut().item_spacing = Vec2::splat(8.0);
    ui.colored_label(chrome::text(), loc::t("Інші вікна", "More windows"));
    ui.separator();
    if bar_hidden.is_empty() {
        ui.colored_label(chrome::muted(), loc::t("Немає прихованих вікон", "No overflow windows"));
        return cmd;
    }
    let _ = bar_peers;
    let paint_rows = |ui: &mut egui::Ui, cmd: &mut BarCmd| {
        for slot in bar_hidden {
            let key = icons::texture_key(&slot.exe, slot.hwnd);
            let image = textures.get(&key).map(|tex| {
                Image::new((tex.id(), Vec2::splat(chrome::bar_icon_size())))
                    .fit_to_exact_size(Vec2::splat(chrome::bar_icon_size()))
            });
            let text = RichText::new(&slot.title).color(chrome::text());
            let inner = if let Some(image) = image {
                Button::image_and_text(image, text)
            } else {
                Button::new(text)
            };
            let row = ui.add(
                inner
                    .fill(chrome::elevated())
                    .sense(Sense::click())
                    .min_size(Vec2::new(ui.available_width(), chrome::tile_size())),
            );
            let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
            let group_paths: Vec<&str> = slot.group_hwnds.iter().map(|_| slot.exe.as_str()).collect();
            if let Some(next) = task_middle_cmd(row.middle_clicked(), slot) {
                *cmd = next;
            } else if let Some(next) = task_primary_cmd(
                row.clicked(),
                ctrl,
                shift,
                &slot.exe,
                &slot.group_hwnds,
                &group_paths,
                slot.hwnd,
            ) {
                *cmd = next;
            } else if row.clicked() {
                if slot.hwnd != 0 {
                    *cmd = BarCmd::Activate(slot.hwnd);
                } else if !slot.exe.is_empty() {
                    *cmd = BarCmd::LaunchExe(slot.exe.clone());
                }
            }
        }
    };
    let viewport = ui.available_height().max(chrome::tile_size());
    egui::ScrollArea::vertical()
        .max_height(viewport)
        .auto_shrink([true, false])
        .show(ui, |ui| paint_rows(ui, &mut cmd));
    cmd
}

/// `run_and_swap` keeps the window's client origin (screen pixels) here for the frame.
const CLIENT_ORIGIN_PX: &str = "client-origin-px";

/// `r` of this frame's window in screen pixels (left, top, right, bottom).
fn screen_px_rect(ctx: &egui::Context, r: Rect) -> (i32, i32, i32, i32) {
    let ppp = ctx.pixels_per_point();
    let (ox, oy) = ctx.data(|d| d.get_temp::<(i32, i32)>(Id::new(CLIENT_ORIGIN_PX))).unwrap_or_default();
    let px = |v: f32| (v * ppp).round() as i32;
    (ox + px(r.min.x), oy + px(r.min.y), ox + px(r.max.x), oy + px(r.max.y))
}

fn paint_tray_overflow(
    ui: &mut egui::Ui,
    overflow: &[TaskEntry],
    tray_icons: &[TrayIcon],
    textures: &HashMap<String, TextureHandle>,
    corner_keys: &[String],
) -> BarCmd {
    let mut cmd = BarCmd::None;
    // Where its icons are on screen (`Shell_NotifyIconGetRect` of a program clicked here).
    let mut panel_rects: Vec<(isize, u32, windows::core::GUID, (i32, i32, i32, i32))> = Vec::new();
    ui.spacing_mut().item_spacing = Vec2::splat(8.0);
    ui.colored_label(
        chrome::text(),
        loc::t("Відобразити приховані піктограми", "Show hidden icons"),
    );
    ui.colored_label(
        chrome::muted(),
        loc::t(
            "Перетягніть на панель · ПКМ — меню · СКМ — на панелі",
            "Drag to taskbar · Right-click — menu · Middle-click — pin",
        ),
    );
    ui.separator();
    // Reserve full content width so Grid cells are not compressed/clipped.
    let (content_w, _) = tray_overflow_content_size(if tray_icons.is_empty() {
        overflow.len()
                    } else {
        tray_icons.len()
    });
    ui.set_min_width(content_w);
    let tile = chrome::tile_size();
    let paint_icon_button =
        |ui: &mut egui::Ui, title: &str, image: Option<Image<'_>>, pinned: bool| -> egui::Response {
            let inner = if let Some(image) = image {
                Button::image(image)
            } else {
                let letter = title
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "•".into());
                Button::new(RichText::new(letter).color(chrome::text()))
            };
            ui.add_sized(
                Vec2::splat(tile),
                inner
                    .fill(if pinned {
                        chrome::selected()
                    } else {
                        chrome::elevated()
                    })
                    .sense(Sense::click_and_drag())
                    .corner_radius(chrome::row_rounding()),
            )
        };
    let tray_drag_delta = |ui: &egui::Ui, response: &egui::Response| -> f32 {
        ui.input(|i| match (i.pointer.press_origin(), i.pointer.latest_pos()) {
            (Some(origin), Some(pos)) if response.dragged() || response.drag_stopped() => {
                origin.distance(pos)
            }
            _ => 0.0,
        })
    };
    let mut painted = 0usize;
    let cols = bar_logic::tray_overflow_cols(
        if tray_icons.is_empty() {
            overflow.len()
        } else {
            tray_icons.len()
        },
        chrome::TRAY_OVERFLOW_COLS,
    );
    let rows = if tray_icons.is_empty() {
        overflow.len()
    } else {
        tray_icons.len()
    }
    .div_ceil(cols.max(1));
    let grid_h = rows as f32 * tile + (rows.saturating_sub(1) as f32) * 8.0;
    // Prefer a fitted window over a ScrollArea that eats the last row.
    let grid_viewport = ui.available_height().max(grid_h + chrome::TRAY_OVERFLOW_FOOTER_DIP);
    if !tray_icons.is_empty() {
        egui::ScrollArea::vertical()
            .id_salt("tray-overflow-scroll")
            .max_height(grid_viewport)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("tray-overflow-grid")
                    .num_columns(cols)
                    .spacing(Vec2::splat(8.0))
                    .show(ui, |ui| {
                        for (i, icon) in tray_icons.iter().enumerate() {
                            let key = icon.texture_key();
                            let pinned = corner_keys.iter().any(|k| k == &icon.pin_key())
                                || icon.shown_on_taskbar();
                    let image = textures.get(&key).map(|tex| {
                        Image::new((tex.id(), Vec2::splat(chrome::bar_icon_size())))
                            .fit_to_exact_size(Vec2::splat(chrome::bar_icon_size()))
                    });
                            let tip = format!(
                                "{}\n{}",
                                icon.title,
                                if pinned {
                                    loc::t(
                                        "Перетягніть, щоб сховати · ПКМ: меню · СКМ: сховати",
                                        "Drag to hide · Right-click: menu · Middle-click: hide",
                                    )
                    } else {
                                    loc::t(
                                        "Перетягніть на панель · ПКМ: меню · СКМ: показати",
                                        "Drag to taskbar · Right-click: menu · Middle-click: show",
                                    )
                                }
                            );
                            let response =
                                paint_icon_button(ui, &icon.title, image, pinned).on_hover_text(tip);
                            panel_rects.push((icon.hwnd, icon.uid, icon.guid, screen_px_rect(ui.ctx(), response.rect)));
                            let drag_delta = tray_drag_delta(ui, &response);
                            if response.dragged() && drag_delta >= bar_logic::PIN_DRAG_THRESHOLD_DIP {
                                if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
                                    ui.painter().circle_filled(
                                        pos,
                                        8.0,
                                        chrome::accent().gamma_multiply(0.7),
                                    );
                                }
                            }
                            if response.middle_clicked() {
                                cmd = BarCmd::ToggleCornerTray(icon.pin_key());
                            } else if response.secondary_clicked() {
                                cmd = BarCmd::ContextTray(icon.clone());
                            } else {
                                match bar_logic::tray_icon_gesture(
                                    drag_delta,
                                    response.clicked(),
                                    response.drag_stopped(),
                                ) {
                                    bar_logic::TrayIconGesture::TogglePin => {
                                        cmd = BarCmd::ToggleCornerTray(icon.pin_key());
                                    }
                                    bar_logic::TrayIconGesture::Click => {
                        cmd = BarCmd::ClickTray(icon.clone(), response.double_clicked());
                    }
                                    bar_logic::TrayIconGesture::None => {}
                                }
                            }
                            painted += 1;
                            if (i + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                        if painted % cols != 0 {
                            ui.end_row();
                        }
                    });
            });
    } else if !overflow.is_empty() {
        egui::ScrollArea::vertical()
            .id_salt("tray-overflow-fallback-scroll")
            .max_height(grid_viewport)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("tray-overflow-fallback")
                    .num_columns(cols)
                    .spacing(Vec2::splat(8.0))
                    .show(ui, |ui| {
                        for (i, task) in overflow.iter().enumerate() {
                            let key = icons::texture_key(&task.exe_path, task.hwnd);
                            let image = textures.get(&key).map(|tex| {
                                Image::new((tex.id(), Vec2::splat(chrome::bar_icon_size())))
                                    .fit_to_exact_size(Vec2::splat(chrome::bar_icon_size()))
                            });
                            let response = paint_icon_button(ui, &task.title, image, false)
                                .on_hover_text(&task.title);
                            if response.clicked() {
                                cmd = BarCmd::Activate(task.hwnd);
                            }
                            painted += 1;
                            if (i + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                        if painted % cols != 0 {
                            ui.end_row();
                        }
                    });
            });
    }
    if painted == 0 {
        ui.colored_label(
            chrome::muted(),
            loc::t("Немає прихованих піктограм", "No hidden icons"),
        );
    }
    tray::set_panel_icon_rects(panel_rects);
    cmd
}

fn paint_wifi_panel(
    ui: &mut egui::Ui,
    networks: &[WifiNetwork],
    error: Option<&str>,
    radio_on: bool,
    hardware_on: bool,
    connected_ssid: Option<&str>,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.spacing_mut().item_spacing = Vec2::splat(WIFI_ROW_GAP_DIP);
    ui.horizontal(|ui| {
        ui.colored_label(chrome::text(), "Wi-Fi");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(
                    Button::new(loc::t("Оновити", "Refresh"))
                        .fill(chrome::elevated())
                        .sense(Sense::click()),
                )
                .clicked()
            {
                cmd = BarCmd::RefreshWifi;
            }
        });
    });
    let radio_label = if !hardware_on {
        loc::t("Апаратне радіо вимкнено", "Hardware radio off (airplane?)")
    } else if radio_on {
        loc::t("Радіо увімкнено", "Radio on")
    } else {
        loc::t("Радіо вимкнено", "Radio off")
    };
    ui.colored_label(chrome::muted(), radio_label);
    if let Some(ssid) = connected_ssid {
        ui.colored_label(
            chrome::text(),
            format!("{}: {ssid}", loc::t("Підключено", "Connected")),
        );
    }
    ui.horizontal(|ui| {
        let toggle = if radio_on {
            loc::t("Вимкнути", "Turn off")
        } else {
            loc::t("Увімкнути", "Turn on")
        };
        if ui
            .add(
                Button::new(toggle)
                    .fill(chrome::elevated())
                    .sense(Sense::click()),
            )
            .clicked()
        {
            cmd = BarCmd::SetWifiRadio { on: !radio_on };
        }
        if ui
            .add(
                Button::new(loc::t("Параметри мережі", "Network settings"))
                    .fill(chrome::elevated())
                    .sense(Sense::click()),
            )
            .on_hover_text(loc::t(
                "Потрібно для мереж без збереженого профілю",
                "Needed to join a network that has no saved profile",
            ))
            .clicked()
        {
            cmd = BarCmd::OpenWifiSettings;
        }
    });
    ui.label(
        RichText::new(loc::t(
            "Збережені профілі підключаються тут. Нові мережі — через параметри Windows.",
            "Saved profiles connect here. New networks need Windows settings (no password UI).",
        ))
        .color(chrome::muted())
            .small(),
    );
    ui.separator();
    let list_max = WIFI_MAX_VISIBLE as f32 * WIFI_ROW_DIP
        + (WIFI_MAX_VISIBLE.saturating_sub(1) as f32) * WIFI_ROW_GAP_DIP;
    let paint_nets = |ui: &mut egui::Ui, cmd: &mut BarCmd| {
            if networks.is_empty() {
                ui.colored_label(
                    chrome::muted(),
                    error.unwrap_or(loc::t("Немає мереж", "No networks")),
                );
                return;
            }
            if let Some(err) = error {
                ui.colored_label(chrome::muted(), err);
            }
            for net in networks {
                let mark = if net.connected { "● " } else { "○ " };
                let extra = if net.can_connect {
                    format!("  {}%", net.signal)
                } else {
                    format!(
                        "  {}%  · {}",
                        net.signal,
                        loc::t("ввести пароль", "enter password")
                    )
                };
                let label = format!("{mark}{}{extra}", net.ssid);
                let tip = if net.can_connect {
                    net.ssid.clone()
                } else {
                    format!(
                        "{}\n{}",
                        net.ssid,
                        loc::t(
                            "Клік — пароль WPA2 · ПКМ — Параметри Windows",
                            "Click — WPA2 password · Right-click — Windows Settings",
                        )
                    )
                };
                let button = ui.add(
                    Button::new(RichText::new(label).color(chrome::text()))
                        .fill(if net.connected {
                            chrome::selected()
                        } else {
                            chrome::elevated()
                        })
                        .sense(Sense::click())
                        .min_size(Vec2::new(ui.available_width(), WIFI_ROW_DIP))
                        .corner_radius(chrome::row_rounding()),
                );
                let response = button.on_hover_text(tip);
                if response.secondary_clicked() {
                    *cmd = BarCmd::OpenWifiSettings;
                } else if response.clicked() {
                    if net.can_connect && !net.profile.is_empty() {
                        *cmd = BarCmd::ConnectWifi {
                            guid: net.guid,
                            profile: net.profile.clone(),
                        };
                    } else {
                        *cmd = BarCmd::ConnectWifiPassphrase {
                            guid: net.guid,
                            ssid: net.ssid.clone(),
                        };
                    }
                }
            }
    };
    if networks.len() > WIFI_MAX_VISIBLE {
        egui::ScrollArea::vertical()
            .max_height(list_max)
            .auto_shrink([true, true])
            .show(ui, |ui| paint_nets(ui, &mut cmd));
    } else {
        paint_nets(ui, &mut cmd);
    }
    cmd
}

fn paint_language_panel(ui: &mut egui::Ui, layouts: &[taskbar::InputLayout], current: u32) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.label(
        RichText::new(loc::t("Мова введення", "Input language"))
            .color(chrome::text())
            .size(15.0)
            .strong(),
    );
    ui.add_space(6.0);
    if layouts.is_empty() {
        ui.colored_label(
            chrome::muted(),
            loc::t("Немає розкладок", "No layouts"),
        );
    }
    for layout in layouts {
        let fill = if layout.langid == current {
            chrome::selected()
        } else {
            chrome::elevated()
        };
        let label = if layout.name.eq_ignore_ascii_case(&layout.tag) {
            layout.tag.clone()
        } else {
            format!("{}  {}", layout.tag, layout.name)
        };
        if ui
            .add_sized(
                Vec2::new(ui.available_width(), 36.0),
                Button::new(RichText::new(label).color(chrome::text()).size(14.0))
                    .fill(fill)
                    .sense(Sense::click())
                    .corner_radius(chrome::row_rounding()),
            )
            .on_hover_cursor(egui::CursorIcon::Default)
            .clicked()
        {
            cmd = BarCmd::SelectLanguage(layout.langid);
        }
    }
    ui.add_space(8.0);
        if ui
            .add(
            Button::new(loc::t("Мова й регіон", "Language & region"))
                .fill(Color32::TRANSPARENT)
                .sense(Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::Default)
        .clicked()
    {
        cmd = BarCmd::OpenLanguageSettings;
    }
    cmd
}

/// How much a cut item keeps (Explorer ghosts them at about half).
const CUT_FADE: f32 = 0.5;

/// The paths on the clipboard as a Cut (any program's), re-read only when the clipboard
/// changed (`GetClipboardSequenceNumber`), kept in egui's memory.
fn files_cut_set(ctx: &egui::Context) -> std::sync::Arc<std::collections::HashSet<std::path::PathBuf>> {
    type Cached = (u32, std::sync::Arc<std::collections::HashSet<std::path::PathBuf>>);
    let id = Id::new("liteshell-files-cut");
    let seq = unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    if let Some((s, set)) = ctx.data(|d| d.get_temp::<Cached>(id)) {
        if s == seq {
            return set;
        }
    }
    let set: std::collections::HashSet<std::path::PathBuf> = crate::shell_clipboard::get_files()
        .filter(|(_, cut)| *cut)
        .map(|(paths, _)| paths.into_iter().collect())
        .unwrap_or_default();
    let set = std::sync::Arc::new(set);
    ctx.data_mut(|d| d.insert_temp::<Cached>(id, (seq, set.clone())));
    set
}

fn cut_tint(cut: &std::collections::HashSet<std::path::PathBuf>, path: &std::path::Path) -> Color32 {
    if cut.contains(path) {
        Color32::from_white_alpha((255.0 * CUT_FADE) as u8)
    } else {
        Color32::WHITE
    }
}

fn paint_files_panel(
    ui: &mut egui::Ui,
    cwd: Option<&std::path::Path>,
    entries: &[crate::files::FileEntry],
    menu_fallback: Option<&std::path::Path>,
    selected: &[usize],
    scroll_to: Option<usize>,
    sort: (crate::files::SortKey, bool),
    nav: &FilesNavView,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Файли", "Files")) {
        FloatingHeader::Close => cmd = BarCmd::FilesClose,
        FloatingHeader::Drag => cmd = BarCmd::FilesDrag,
        FloatingHeader::None => {}
    }
    // Tabs (Ctrl+T / Ctrl+W / Ctrl+Tab, the middle button on a folder): a pill each, ✕ on it.
    let (titles, active) = &nav.tabs;
    // A tab dragged: along the strip it moves there, out of the window it becomes a window.
    let mut tab_rects: Vec<Rect> = Vec::new();
    let mut dragged_tab: Option<(usize, bool)> = None;
    let mut dragging_tab: Option<usize> = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (k, title) in titles.iter().enumerate() {
            let on = k == *active;
            let tab = Frame::new()
                .fill(if on { chrome::selected() } else { chrome::elevated() })
                .corner_radius(chrome::row_rounding())
                .inner_margin(Margin { left: 10, right: 4, top: 3, bottom: 3 })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let color = if on { chrome::panel() } else { chrome::text() };
                        let label = ui.add(
                            egui::Label::new(RichText::new(title).color(color).size(13.0))
                                .truncate()
                                .sense(Sense::click_and_drag()),
                        );
                        if label.clicked() {
                            cmd = BarCmd::FilesTab(k);
                        }
                        if label.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                            dragging_tab = Some(k);
                        }
                        if label.drag_stopped() {
                            dragged_tab = Some((k, cursor_outside_window(ui.ctx())));
                        }
                        if label.middle_clicked() {
                            cmd = BarCmd::FilesTabClose(k);
                        }
                        if ui
                            .add(Button::new(RichText::new(GLYPH_CLOSE).family(chrome::glyph_family()).color(color).size(9.0)).frame(false))
                            .on_hover_text(loc::t("Закрити вкладку (Ctrl+W)", "Close tab (Ctrl+W)"))
                            .clicked()
                        {
                            cmd = BarCmd::FilesTabClose(k);
                        }
                    });
                });
            tab_rects.push(tab.response.rect);
        }
        if ui
            .add(Button::new("+").fill(chrome::elevated()).min_size(Vec2::new(26.0, 24.0)))
            .on_hover_text(loc::t("Нова вкладка (Ctrl+T)", "New tab (Ctrl+T)"))
            .clicked()
        {
            cmd = BarCmd::FilesTabNew(cwd.map(std::path::Path::to_path_buf));
        }
    });
    // Where a dragged tab goes: after every other tab that is before the pointer (rows of
    // the strip in reading order, a tab's middle the line) — as a browser's tab strip.
    let slot_of = |k: usize, pos: Pos2| -> usize {
        tab_rects
            .iter()
            .enumerate()
            .filter(|(i, r)| *i != k && (r.bottom() < pos.y || (r.y_range().contains(pos.y) && r.center().x < pos.x)))
            .count()
    };
    if let (Some(k), Some(pos)) = (dragging_tab, ui.input(|i| i.pointer.latest_pos())) {
        // The place it would land: a bar at that edge.
        let slot = slot_of(k, pos);
        let others: Vec<&Rect> = tab_rects.iter().enumerate().filter(|(i, _)| *i != k).map(|(_, r)| r).collect();
        let x_y = match others.get(slot) {
            Some(r) => Some((r.left() - 2.0, r.y_range())),
            None => others.last().map(|r| (r.right() + 2.0, r.y_range())),
        };
        if let Some((x, ys)) = x_y {
            ui.painter().vline(x, ys, Stroke::new(2.0_f32, chrome::accent()));
        }
    }
    if let Some((k, outside)) = dragged_tab {
        if outside && titles.len() > 1 {
            cmd = BarCmd::FilesTabDetach(k);
        } else if let Some(pos) = ui.input(|i| i.pointer.latest_pos()) {
            let to = slot_of(k, pos);
            if to != k {
                cmd = BarCmd::FilesTabMove(k, to);
            }
        }
    }
    ui.add_space(4.0);

    // Address bar + Up (C4.1).
    let addr_id = Id::new("files-address-draft");
    let path_text = cwd
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        // ← → ↑; a right click on ← / → lists the places (Explorer's history menu).
        for (back, glyph, tip, list) in [
            (true, "←", loc::t("Назад (Alt+←)", "Back (Alt+Left)"), &nav.back),
            (false, "→", loc::t("Вперед (Alt+→)", "Forward (Alt+Right)"), &nav.forward),
        ] {
            let button = ui
                .add_enabled(
                    !list.is_empty(),
                    Button::new(glyph).fill(chrome::elevated()).min_size(Vec2::new(32.0, 28.0)),
                )
                .on_hover_text(tip);
            if button.clicked() {
                cmd = BarCmd::FilesHistory { back, steps: 1 };
            }
            button.context_menu(|ui| {
                for (i, name) in list.iter().enumerate().take(15) {
                    if ui.button(name).clicked() {
                        cmd = BarCmd::FilesHistory { back, steps: i + 1 };
                        ui.close();
                    }
                }
            });
        }
        if ui
            .add_enabled(
                cwd.is_some(),
                Button::new("↑").fill(chrome::elevated()).min_size(Vec2::new(32.0, 28.0)),
            )
            .on_hover_text(loc::t("Вгору (Alt+↑)", "Up (Alt+Up)"))
            .clicked()
        {
            cmd = BarCmd::FilesGoUp;
        }
        if let Some(cwd) = cwd {
            let mut quick = files_quick_cached(ui.ctx());
            let pinned = quick.iter().any(|p| p == cwd);
            let star = if pinned { "★" } else { "☆" };
            let tip = if pinned {
                loc::t("Відкріпити від «Швидкого доступу»", "Unpin from Quick access")
            } else {
                loc::t("Закріпити в «Швидкому доступі»", "Pin to Quick access")
            };
            if ui
                .add(Button::new(star).fill(chrome::elevated()).min_size(Vec2::new(32.0, 28.0)))
                .on_hover_text(tip)
                .clicked()
            {
                if pinned {
                    quick.retain(|p| p != cwd);
                } else {
                    quick.push(cwd.to_path_buf());
                }
                files_quick_store(ui.ctx(), quick);
            }
        }
        let mut draft = ui.memory(|m| {
            m.data
                .get_temp::<String>(addr_id)
                .unwrap_or_else(|| path_text.clone())
        });
        // Sync draft when navigation changed cwd from outside the edit.
        let prev_cwd = ui.memory(|m| {
            m.data
                .get_temp::<String>(Id::new("files-address-cwd"))
                .unwrap_or_default()
        });
        if prev_cwd != path_text {
            draft = path_text.clone();
            ui.memory_mut(|m| {
                m.data
                    .insert_temp(Id::new("files-address-cwd"), path_text.clone());
            });
        }
        // The button's own width, not a guess: a field wider than what it leaves pushed
        // the whole window content past the right edge (rows and buttons cut off).
        const GO_W_DIP: f32 = 96.0;
        let gap = ui.spacing().item_spacing.x;
        let edit_id = Id::new("files-address-edit");
        // Completion: the typed parent's sub-folders (cached per text).
        let typing = ui.memory(|m| m.has_focus(edit_id)) && draft != path_text;
        let suggestions: Vec<String> = if typing {
            let key_id = Id::new("files-complete-key");
            let list_id = Id::new("files-complete-list");
            let cached = ui.data(|d| d.get_temp::<String>(key_id));
            if cached.as_deref() == Some(draft.as_str()) {
                ui.data(|d| d.get_temp::<Vec<String>>(list_id)).unwrap_or_default()
            } else {
                let list = crate::files::complete_dirs(&draft, cwd, 8);
                ui.data_mut(|d| {
                    d.insert_temp(key_id, draft.clone());
                    d.insert_temp(list_id, list.clone());
                });
                list
            }
        } else {
            Vec::new()
        };
        let mut completed = false;
        if !suggestions.is_empty() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab)) {
            draft = format!("{}\\", suggestions[0]);
            completed = true;
        }
        let edit = ui.add(
            egui::TextEdit::singleline(&mut draft)
                .id(edit_id)
                .min_size(Vec2::new(0.0, 28.0))
                .vertical_align(Align::Center)
                // `desired_width` is the text area; the field's margin (4 DIP a side) adds on.
                .desired_width((ui.available_width() - GO_W_DIP - gap - 8.0 - files_tools_w(cwd.is_some(), gap)).max(80.0))
                .hint_text(loc::t("Шлях, %змінна%, shell:downloads…", "Path, %var%, shell:downloads…")),
        );
        let edit = text_edit_menu(edit, &mut draft);
        if !suggestions.is_empty() && edit.has_focus() {
            egui::Area::new(Id::new("files-complete"))
                .order(egui::Order::Foreground)
                .fixed_pos(edit.rect.left_bottom() + Vec2::new(0.0, 2.0))
                .show(ui.ctx(), |ui| {
                    Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(edit.rect.width());
                        for s in &suggestions {
                            let name = s.rsplit(['\\', '/']).next().unwrap_or(s);
                            if ui.selectable_label(false, name).clicked() {
                                draft = format!("{s}\\");
                                completed = true;
                            }
                        }
                    });
                });
        }
        // Ctrl+L / Alt+D / F4, or a completion: the field focused, the caret where it belongs.
        if completed {
            // The next level's list shows on the next frame.
            ui.ctx().request_repaint();
        }
        if nav.focus_address || completed {
            edit.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), edit_id) {
                let end = egui::text::CCursor::new(draft.chars().count());
                let from = if completed { end } else { egui::text::CCursor::new(0) };
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(from, end)));
                state.store(ui.ctx(), edit_id);
            }
        }
        ui.memory_mut(|m| m.data.insert_temp(addr_id, draft.clone()));
        let go = ui
            .add_sized(
                Vec2::new(GO_W_DIP, 28.0),
                Button::new(loc::t("Перейти", "Go"))
                    .fill(chrome::elevated())
                    .sense(Sense::click()),
            )
            .clicked();
        if cwd.is_some() {
            // Filter (Ctrl+F / F3): the rows whose names contain it.
            let filter_id = Id::new("files-filter-edit");
            let mut filter = ui.data(|d| d.get_temp::<String>(filter_id)).unwrap_or_else(|| nav.filter.clone());
            if !ui.memory(|m| m.has_focus(filter_id)) {
                filter = nav.filter.clone();
            }
            let edit = ui.add(
                egui::TextEdit::singleline(&mut filter)
                    .id(filter_id)
                    .min_size(Vec2::new(0.0, 28.0))
                    .vertical_align(Align::Center)
                    .desired_width(FILES_FILTER_DIP)
                    .hint_text(loc::t("Фільтр", "Filter")),
            );
            let edit = text_edit_menu(edit, &mut filter);
            if nav.focus_filter {
                edit.request_focus();
            }
            if edit.changed() {
                cmd = BarCmd::FilesFilter(filter.clone());
            }
            // Enter: the subfolders too (Explorer's search box).
            if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !filter.trim().is_empty() {
                cmd = BarCmd::FilesSearch(filter.clone());
            }
            let edit = edit.on_hover_text(loc::t(
                "Фільтр цієї теки; Enter — пошук і в підтеках.\nтип:pdf,docx  розмір:>10мб  дата:сьогодні|тиждень|місяць|рік",
                "Filter this folder; Enter searches the subfolders too.\ntype:pdf,docx  size:>10mb  date:today|week|month|year",
            ));
            let _ = edit;
            ui.data_mut(|d| d.insert_temp(filter_id, filter));
            if ui
                .add(Button::new("+").fill(chrome::elevated()).min_size(Vec2::new(28.0, 28.0)))
                .on_hover_text(loc::t("Нова тека (Ctrl+Shift+N)", "New folder (Ctrl+Shift+N)"))
                .clicked()
            {
                cmd = BarCmd::FilesNewFolder;
            }
        }
        ui.menu_button(loc::t("Вигляд", "View"), |ui| {
            use crate::files::ViewMode;
            for (uk, en, mode, px) in [
                ("Таблиця", "Details", ViewMode::Details, 0u16),
                ("Малі значки", "Small icons", ViewMode::Icons, 48),
                ("Середні значки", "Medium icons", ViewMode::Icons, 96),
                ("Великі значки", "Large icons", ViewMode::Icons, 192),
                ("Дуже великі значки", "Extra large icons", ViewMode::Icons, 256),
            ] {
                let on = nav.view.mode == mode && (mode == ViewMode::Details || nav.view.icon_px == px);
                if ui.radio(on, loc::t(uk, en)).clicked() {
                    let mut next = nav.view;
                    next.mode = mode;
                    if px > 0 {
                        next.icon_px = px;
                    }
                    cmd = BarCmd::FilesView(next);
                    ui.close();
                }
            }
            ui.label(RichText::new(loc::t("Ctrl+коліщатко — розмір", "Ctrl+wheel — size")).color(chrome::muted()).size(11.0));
            ui.separator();
            let mut view = nav.view;
            if ui.checkbox(&mut view.show_hidden, loc::t("Приховані елементи", "Hidden items")).changed()
                || ui.checkbox(&mut view.show_ext, loc::t("Розширення імен файлів", "File name extensions")).changed()
                || ui.checkbox(&mut view.preview, loc::t("Область перегляду (Alt+P)", "Preview pane (Alt+P)")).changed()
            {
                cmd = BarCmd::FilesView(view);
            }
            ui.separator();
            ui.label(RichText::new(loc::t("Групувати", "Group by")).color(chrome::muted()).size(11.0));
            for (by, name) in [
                (crate::files::GroupBy::None, loc::t("Немає", "None")),
                (crate::files::GroupBy::Kind, loc::t("За типом", "Type")),
                (crate::files::GroupBy::Date, loc::t("За датою зміни", "Date modified")),
            ] {
                if ui.radio(nav.view.group == by, name).clicked() {
                    let mut next = nav.view;
                    next.group = by;
                    cmd = BarCmd::FilesView(next);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button(loc::t("Інвертувати виділення", "Invert selection")).clicked() {
                cmd = BarCmd::FilesSel(FilesSel::Invert);
                ui.close();
            }
            if ui.add_enabled(nav.can_undo, Button::new(loc::t("Скасувати (Ctrl+Z)", "Undo (Ctrl+Z)"))).clicked() {
                cmd = BarCmd::FilesUndo;
                ui.close();
            }
        });
        if go || (edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
            // Explorer: after going there the list has the keyboard, not the address field.
            edit.surrender_focus();
            let trimmed = draft.trim();
            if !trimmed.is_empty() {
                cmd = BarCmd::FilesGoto(std::path::PathBuf::from(trimmed));
            }
        }
    });

    // The side panel (Quick access, This PC with drive space) when the window is wide enough;
    // the list beside it.
    let full = ui.available_rect_before_wrap();
    let side_w = if full.width() > 640.0 { FILES_SIDE_DIP } else { 0.0 };
    if side_w > 0.0 {
        let side = Rect::from_min_size(
            full.min + Vec2::new(0.0, 4.0),
            Vec2::new(side_w, (full.height() - FILES_FOOTER_DIP).max(80.0)),
        );
        ui.scope_builder(UiBuilder::new().max_rect(side), |ui| {
            paint_files_side(ui, cwd, &mut cmd);
        });
    }
    // The preview pane (Alt+P) on the right when the window has room for it and the list.
    let preview_w = if nav.view.preview && full.width() - side_w > 600.0 { FILES_PREVIEW_DIP } else { 0.0 };
    let main = Rect::from_min_max(
        Pos2::new(full.min.x + side_w + if side_w > 0.0 { 10.0 } else { 0.0 }, full.min.y),
        Pos2::new(full.max.x - if preview_w > 0.0 { preview_w + 10.0 } else { 0.0 }, full.max.y),
    );
    if preview_w > 0.0 {
        let pane = Rect::from_min_size(
            Pos2::new(full.max.x - preview_w, full.min.y + 4.0),
            Vec2::new(preview_w, (full.height() - FILES_FOOTER_DIP).max(80.0)),
        );
        let picked: Vec<&crate::files::FileEntry> = selected.iter().filter_map(|i| entries.get(*i)).collect();
        ui.scope_builder(UiBuilder::new().max_rect(pane), |ui| {
            paint_files_preview(ui, &picked);
        });
    }
    ui.scope_builder(UiBuilder::new().max_rect(main), |ui| {
    // Breadcrumbs under the address bar.
    if let Some(cwd) = cwd {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let crumbs = crate::files::breadcrumbs(cwd);
            for (i, crumb) in crumbs.iter().enumerate() {
                if i > 0 {
                    // The chevron between two crumbs: the folders beside the next one
                    // (Explorer's) — the one on the path marked.
                    let parent = &crumbs[i - 1].path;
                    let on_path = &crumb.path;
                    files_crumb_chevron(ui, |ui| {
                        if let Some(path) = files_crumb_menu(ui, parent, Some(on_path), nav.view.show_hidden) {
                            cmd = BarCmd::FilesGoto(path);
                            ui.close();
                        }
                    });
                }
                let btn = ui.add(
                    Button::new(RichText::new(&crumb.name).color(chrome::text()).size(12.0))
                        .fill(if i + 1 == crumbs.len() {
                            chrome::selected()
                        } else {
                            chrome::elevated()
                        })
                        .sense(Sense::click())
                        .corner_radius(chrome::row_rounding()),
                );
                if btn.clicked() {
                    cmd = BarCmd::FilesGoto(crumb.path.clone());
                }
            }
            // After the last crumb: its own subfolders.
            if let Some(last) = crumbs.last() {
                files_crumb_chevron(ui, |ui| {
                    if let Some(path) = files_crumb_menu(ui, &last.path, None, nav.view.show_hidden) {
                        cmd = BarCmd::FilesGoto(path);
                        ui.close();
                    }
                });
            }
        });
    } else {
        ui.label(
            RichText::new(loc::t("Відомі теки", "Known folders"))
                .color(chrome::muted())
                .size(12.0),
        );
    }
    ui.add_space(6.0);
    let list_top = ui.cursor().top();
    // Column header: name / modified / type / size — a click sorts by it (again: reverse).
    let row_h = 28.0;
    const ICON_DIP: f32 = 20.0;
    let width = ui.available_width();
    // Every column has its own width (Explorer's): the right edge of a header sizes that
    // column alone, the ones after it just move. «Ім'я» by default takes what the other
    // columns' DEFAULT widths leave — never what they are now, so sizing one of them does
    // not change it.
    const DEFAULT_W: [f32; 5] = [0.0, 130.0, 130.0, 90.0, 90.0];
    let live_id = Id::new("liteshell-files-columns-live");
    let live: Option<[f32; 5]> = ui.data(|d| d.get_temp(live_id));
    let saved = {
        let mut w = nav.view.widths.map(f32::from);
        // The older saved widths of «Змінено» / «Тип» / «Розмір».
        for (slot, old) in [(1, 0), (3, 1), (4, 2)] {
            if w[slot] <= 0.0 && nav.view.columns[old] > 0 {
                w[slot] = f32::from(nav.view.columns[old]);
            }
        }
        w
    };
    let user = live.unwrap_or(saved);
    let on = nav.view.columns_on;
    // Shown: as the user keeps them (right click on the header); a narrow window drops
    // «Тип» and «Створено», then the dates.
    let shown = [
        true,
        on[0] && width > 480.0,
        on[1] && width > 640.0,
        on[2] && width > 640.0,
        on[3],
    ];
    let default_name =
        (width - 24.0 - (1..5).filter(|&i| shown[i]).map(|i| DEFAULT_W[i]).sum::<f32>()).max(160.0);
    let col_w: [f32; 5] = std::array::from_fn(|i| {
        if !shown[i] {
            0.0
        } else if user[i] > 0.0 {
            user[i].clamp(COLUMN_MIN_DIP, if i == 0 { 2000.0 } else { COLUMN_MAX_DIP })
        } else if i == 0 {
            default_name
        } else {
            DEFAULT_W[i]
        }
    });
    let [w_name, w_date, w_made, w_kind, w_size] = col_w;
    // The bin's rows: when deleted, and where from (in the «Створено» column's place).
    let in_bin = cwd.is_some_and(crate::recycle::is_bin);
    let columns = [
        (crate::files::SortKey::Name, loc::t("Ім'я", "Name"), w_name),
        (
            crate::files::SortKey::Modified,
            if in_bin { loc::t("Видалено", "Deleted") } else { loc::t("Змінено", "Modified") },
            w_date,
        ),
        (
            crate::files::SortKey::Created,
            if in_bin { loc::t("Звідки", "Original location") } else { loc::t("Створено", "Created") },
            w_made,
        ),
        (crate::files::SortKey::Kind, loc::t("Тип", "Type"), w_kind),
        (crate::files::SortKey::Size, loc::t("Розмір", "Size"), w_size),
    ];
    if cwd.is_some() && nav.view.mode == crate::files::ViewMode::Details {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // The headers first, their edges after: an edge sits over the next header, and
            // added before it the header took the press (a click sorted, nothing sized).
            let mut edges: Vec<(usize, f32, Rect)> = Vec::new();
            for (k, (key, title, w)) in columns.into_iter().enumerate() {
                if w <= 0.0 {
                    continue;
                }
                let arrow = match sort {
                    (s, false) if s == key => " ▲",
                    (s, true) if s == key => " ▼",
                    _ => "",
                };
                let header = ui.add_sized(
                    [w, 22.0],
                    Button::new(RichText::new(format!("{title}{arrow}")).color(chrome::muted()).size(12.0))
                        .frame(false),
                );
                if header.clicked() {
                    cmd = BarCmd::FilesSortBy(key);
                }
                edges.push((
                    k,
                    w,
                    Rect::from_center_size(Pos2::new(header.rect.right(), header.rect.center().y), Vec2::new(8.0, 22.0)),
                ));
                // Right click: which columns show, and the widths back to the defaults.
                header.context_menu(|ui| {
                    let mut view = nav.view;
                    let names = [
                        loc::t("Змінено", "Modified"),
                        loc::t("Створено", "Created"),
                        loc::t("Тип", "Type"),
                        loc::t("Розмір", "Size"),
                    ];
                    for (i, name) in names.into_iter().enumerate() {
                        if ui.checkbox(&mut view.columns_on[i], name).changed() {
                            cmd = BarCmd::FilesView(view);
                        }
                    }
                    ui.separator();
                    if ui.button(loc::t("Типова ширина колонок", "Default column widths")).clicked() {
                        view.columns = [0; 3];
                        view.widths = [0; 5];
                        cmd = BarCmd::FilesView(view);
                        ui.close();
                    }
                });
            }
            // The right edge of each: drag to size that column (right = wider), a double
            // click gives its default back.
            for (k, w, edge) in edges {
                let grip = ui
                    .interact(edge, Id::new(("liteshell-files-column-edge", k)), Sense::click_and_drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                if grip.hovered() || grip.dragged() {
                    ui.painter().vline(edge.center().x, edge.y_range(), Stroke::new(1.0_f32, chrome::muted()));
                }
                let mut next = col_w;
                if grip.dragged() {
                    next[k] = (w + grip.drag_delta().x).clamp(COLUMN_MIN_DIP, if k == 0 { 2000.0 } else { COLUMN_MAX_DIP });
                    ui.data_mut(|d| d.insert_temp(live_id, next));
                }
                if grip.drag_stopped() {
                    ui.data_mut(|d| d.remove::<[f32; 5]>(live_id));
                    let mut view = nav.view;
                    // Only the column dragged keeps a width of its own.
                    view.widths[k] = next[k].round() as u16;
                    for (slot, old) in [(1, 0), (3, 1), (4, 2)] {
                        if slot == k {
                            view.columns[old] = 0;
                        }
                    }
                    cmd = BarCmd::FilesView(view);
                }
                if grip.double_clicked() {
                    let mut view = nav.view;
                    view.widths[k] = 0;
                    for (slot, old) in [(1, 0), (3, 1), (4, 2)] {
                        if slot == k {
                            view.columns[old] = 0;
                        }
                    }
                    cmd = BarCmd::FilesView(view);
                }
            }
        });
    }
    // Icons: one texture per type (per file for programs / shortcuts / icons), in this
    // popout's egui context; at most a couple dozen new ones a frame.
    let icon_id = Id::new("liteshell-files-icons");
    // One atlas per window (`icon_atlas.rs`): a thumbnail or an icon each its own texture
    // cost the GL driver ~1 MB apiece.
    let atlas: crate::icon_atlas::SharedAtlas = ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<crate::icon_atlas::SharedAtlas>(icon_id).clone());
    let mut icons = atlas.lock().unwrap_or_else(|e| e.into_inner());
    let mut icon_budget = 24;
    let mut icons_pending = false;
    let icon_key = |entry: &crate::files::FileEntry| -> String {
        if entry.is_dir {
            // The roots (drives, Desktop, Documents…) have icons of their own; a plain
            // folder shares one.
            if cwd.is_none() {
                return format!("path:{}", entry.path.display());
            }
            return "dir".into();
        }
        let ext = entry
            .path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "scr" | "msc" | "cpl") {
            format!("path:{}", entry.path.display())
        } else {
            format!("ext:{ext}")
        }
    };
    // The list takes what the window leaves (the user sizes it, M2) above the footer row;
    // only the rows in view are laid out (a folder of thousands stays fast) — so a row the
    // arrows reach off screen is scrolled to by offset (it has no widget to scroll to).
    let list_h = (ui.available_height() - FILES_FOOTER_DIP).max(120.0);
    // Groups (the rows come grouped already): a title row before each group's first row.
    // (The table only: the icon grid keeps its plain order.)
    let group_by = if cwd.is_some() && nav.view.mode == crate::files::ViewMode::Details { nav.view.group } else { crate::files::GroupBy::None };
    let display: Vec<Result<usize, String>> = if group_by == crate::files::GroupBy::None {
        (0..entries.len()).map(Ok).collect()
    } else {
        let today = crate::files::today();
        let mut out = Vec::with_capacity(entries.len() + 8);
        let mut last: Option<String> = None;
        for (i, entry) in entries.iter().enumerate() {
            let (_, title) = crate::files::group_of(entry, group_by, today);
            if last.as_deref() != Some(title.as_str()) {
                out.push(Err(title.clone()));
                last = Some(title);
            }
            out.push(Ok(i));
        }
        out
    };
    // The row to bring into view, counted with the titles above it.
    let scroll_to = scroll_to.and_then(|index| display.iter().position(|d| *d == Ok(index)));
    let mut area = egui::ScrollArea::vertical()
        .id_salt("liteshell-files-list")
        .max_height(list_h)
        .auto_shrink([false, false]);
    if let Some(index) = scroll_to {
        let pitch = row_h + ui.spacing().item_spacing.y;
        let id = ui.make_persistent_id(Id::new("liteshell-files-list"));
        let current = egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.offset.y);
        let top = index as f32 * pitch;
        let offset = if top < current {
            top
        } else if top + pitch > current + list_h {
            top + pitch - list_h
        } else {
            current
        };
        area = area.vertical_scroll_offset(offset);
    }
    let grid = cwd.is_some() && nav.view.mode == crate::files::ViewMode::Icons;
    // Cut items look faded until pasted (Explorer's ghosting), whoever cut them.
    let cut = files_cut_set(ui.ctx());
    // Rubber band: a drag starting on empty space of the list (rows are on top of it).
    let band_area = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), list_h));
    let band_response = ui.interact(band_area, Id::new("liteshell-files-band"), Sense::click_and_drag());
    let band_on_id = Id::new("liteshell-files-band-on");
    let primary_down = ui.input(|i| i.pointer.primary_down());
    if !primary_down {
        ui.data_mut(|d| d.remove::<bool>(band_on_id));
    }
    let from_row = ui.data(|d| d.get_temp::<bool>(band_on_id)).unwrap_or(false);
    let band = ((band_response.dragged() || from_row) && primary_down && cwd.is_some())
        .then(|| {
            let (from, to) = ui.input(|i| (i.pointer.press_origin(), i.pointer.latest_pos()));
            Some(Rect::from_two_pos(from?, to?))
        })
        .flatten();
    // A plain click on empty space clears the selection (Explorer).
    if band_response.clicked() && !ui.input(|i| i.modifiers.command) && cwd.is_some() {
        cmd = BarCmd::FilesSel(FilesSel::Band { rows: Vec::new(), add: false });
    }
    let mut row_rects: Vec<(usize, Rect)> = Vec::new();
    FILES_GRID_COLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let hot = crate::files_dragdrop::hot_folder();
    let ppp = ui.ctx().pixels_per_point();
    let mut drop_rows: Vec<([f32; 4], std::path::PathBuf)> = Vec::new();
    // Ctrl+wheel over the list: bigger / smaller items, the table at the small end.
    if cwd.is_some() && ui.rect_contains_pointer(ui.max_rect()) {
        // egui turns Ctrl+wheel into zoom (no scroll delta): read the wheel events.
        let wheel: f32 = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { delta, modifiers, .. } if modifiers.command => Some(delta.y),
                    _ => None,
                })
                .sum()
        });
        if wheel != 0.0 {
            cmd = BarCmd::FilesView(nav.view.zoomed(wheel > 0.0));
            ui.input_mut(|i| {
                i.raw_scroll_delta = Vec2::ZERO;
                i.smooth_scroll_delta = Vec2::ZERO;
            });
        }
    }
    if grid {
        let px = f32::from(nav.view.icon_px);
        let cell = Vec2::new(px + 28.0, px + 46.0);
        let gap = 4.0;
        let cols = ((ui.available_width() - 12.0) / (cell.x + gap)).floor().max(1.0) as usize;
        FILES_GRID_COLS.store(cols, std::sync::atomic::Ordering::Relaxed);
        let rows = entries.len().div_ceil(cols).max(1);
        let nothumb_id = Id::new("liteshell-files-nothumb");
        let mut nothumb: std::collections::HashSet<String> =
            ui.ctx().data(|d| d.get_temp(nothumb_id)).unwrap_or_default();
        // Thumbnails are big: past a few hundred textures the ones of other folders go.
        // Past 16 pages (64 MB of thumbnails) the atlas starts over (what is on screen comes
        // back from the shell's thumbnail cache).
        if icons.pages() > 16 {
            *icons = crate::icon_atlas::IconAtlas::default();
        }
        let mut grid_area = egui::ScrollArea::vertical()
            .id_salt("liteshell-files-grid")
            .max_height(list_h)
            .auto_shrink([false, false]);
        if let Some(index) = scroll_to {
            let pitch = cell.y + gap;
            let id = ui.make_persistent_id(Id::new("liteshell-files-grid"));
            let current = egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.offset.y);
            let top = (index / cols) as f32 * pitch;
            let offset = if top < current {
                top
            } else if top + pitch > current + list_h {
                top + pitch - list_h
            } else {
                current
            };
            grid_area = grid_area.vertical_scroll_offset(offset);
        }
        grid_area.show_rows(ui, cell.y, rows, |ui, range| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            if entries.is_empty() {
                ui.label(RichText::new(loc::t("Порожня тека", "Empty folder")).color(chrome::muted()));
                return;
            }
            for r in range {
                ui.horizontal(|ui| {
                    for c in 0..cols {
                        let index = r * cols + c;
                        let Some(entry) = entries.get(index) else {
                            break;
                        };
                        let is_selected = selected.contains(&index);
                        let (rect, row) = ui.allocate_exact_size(cell, Sense::click_and_drag());
                        row_rects.push((index, rect));
                        if entry.is_dir {
                            drop_rows.push((
                                [rect.left() * ppp, rect.top() * ppp, rect.right() * ppp, rect.bottom() * ppp],
                                entry.path.clone(),
                            ));
                        }
                        let lit = is_selected || hot.as_deref() == Some(entry.path.as_path());
                        let fill = if lit {
                            chrome::selected()
                        } else if row.hovered() {
                            chrome::elevated()
                        } else {
                            Color32::TRANSPARENT
                        };
                        ui.painter().rect_filled(rect, chrome::row_rounding(), fill);
                        if nav.focus == Some(index) && !lit {
                            ui.painter().rect_stroke(
                                rect.shrink(0.5),
                                chrome::row_rounding(),
                                Stroke::new(1.0_f32, chrome::selected()),
                                egui::StrokeKind::Inside,
                            );
                        }
                        let image_box = Rect::from_min_size(
                            Pos2::new(rect.center().x - px / 2.0, rect.top() + 6.0),
                            Vec2::splat(px),
                        );
                        let phys = (px * ppp).round() as i32;
                        let mut drawn = false;
                        // The shell's thumbnail (made in the background), the icon until then.
                        if !entry.is_dir && crate::thumbs::has_thumbnail(&entry.path) {
                            let tkey = format!("thumb:{}:{phys}:{:?}", entry.path.display(), entry.modified);
                            if !icons.contains_key(&tkey) && !nothumb.contains(&tkey) {
                                match crate::thumbs::take(&tkey) {
                                    Some(Some(t)) => {
                                        icons.insert(ui.ctx(), tkey.clone(), &t.rgba, t.width as usize, t.height as usize);
                                    }
                                    Some(None) => {
                                        nothumb.insert(tkey.clone());
                                    }
                                    None => crate::thumbs::request(&tkey, &entry.path, phys),
                                }
                            }
                            if let Some(tex) = icons.get(&tkey) {
                                let size = tex.size() / ppp;
                                let fit = (px / size.x.max(size.y)).min(1.0);
                                let shown = Rect::from_center_size(image_box.center(), size * fit);
                                tex.image(shown.size()).tint(cut_tint(&cut, &entry.path)).paint_at(ui, shown);
                                drawn = true;
                            }
                        }
                        if !drawn {
                            let key = format!("{}@{phys}", icon_key(entry));
                            if !icons.contains_key(&key) && icon_budget > 0 {
                                icon_budget -= 1;
                                if let Some(rgba) = crate::icons::rgba_from_path(&entry.path, phys) {
                                    icons.insert(ui.ctx(), key.clone(), &rgba, phys as usize, phys as usize);
                                }
                            } else if !icons.contains_key(&key) {
                                icons_pending = true;
                            }
                            if let Some(tex) = icons.get(&key) {
                                tex.image(image_box.size()).tint(cut_tint(&cut, &entry.path)).paint_at(ui, image_box);
                            }
                        }
                        let mut color = if is_selected { chrome::panel() } else { chrome::text() };
                        if cut.contains(&entry.path) && !is_selected {
                            color = color.gamma_multiply(CUT_FADE);
                        }
                        let name = crate::files::shown_name(entry, nav.view.show_ext);
                        let mut job = egui::text::LayoutJob::single_section(
                            name,
                            egui::TextFormat::simple(FontId::proportional(12.0), color),
                        );
                        job.wrap = egui::text::TextWrapping {
                            max_width: cell.x - 8.0,
                            max_rows: 2,
                            break_anywhere: true,
                            overflow_character: Some('…'),
                        };
                        job.halign = Align::Center;
                        let galley = ui.fonts(|f| f.layout_job(job));
                        ui.painter().galley(Pos2::new(rect.center().x, image_box.bottom() + 4.0), galley, color);
                        files_entry_interact(ui, entry, index, &row, None, menu_fallback, cwd, &mut cmd);
                    }
                });
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(nothumb_id, nothumb));
    } else {
    area.show_rows(ui, row_h, display.len().max(1), |ui, range| {
            if entries.is_empty() {
                ui.label(
                    RichText::new(loc::t("Порожня тека", "Empty folder"))
                        .color(chrome::muted()),
                );
                return;
            }
            for r in range {
                let index = match &display[r] {
                    Ok(index) => *index,
                    Err(title) => {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h - 2.0), Sense::hover());
                        ui.painter().text(
                            Pos2::new(rect.left() + 6.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            title,
                            FontId::proportional(13.0),
                            chrome::accent(),
                        );
                        ui.painter().hline(
                            (rect.left() + 14.0 + title.chars().count() as f32 * 7.5)..=rect.right(),
                            rect.center().y,
                            Stroke::new(1.0_f32, chrome::elevated()),
                        );
                        continue;
                    }
                };
                let entry = &entries[index];
                let is_selected = selected.contains(&index);
                // A USB drive: room on the right for its «Вилучити» button.
                const EJECT_DIP: f32 = 34.0;
                let full_w = ui.available_width();
                let row_w = if entry.ejectable {
                    full_w - EJECT_DIP - ui.spacing().item_spacing.x
                } else {
                    full_w
                };
                let (row, eject, grab) = ui
                    .horizontal(|ui| {
                        let (rect, row) =
                            ui.allocate_exact_size(Vec2::new(row_w, row_h - 2.0), Sense::click_and_drag());
                        row_rects.push((index, rect));
                        let grab: Rect;
                        if entry.is_dir {
                            drop_rows.push((
                                [rect.left() * ppp, rect.top() * ppp, rect.right() * ppp, rect.bottom() * ppp],
                                entry.path.clone(),
                            ));
                        }
                        let fill = if is_selected || hot.as_deref() == Some(entry.path.as_path()) {
                            chrome::selected()
                        } else if row.hovered() {
                            chrome::elevated()
                        } else {
                            Color32::TRANSPARENT
                        };
                        ui.painter().rect_filled(rect, chrome::row_rounding(), fill);
                        if nav.focus == Some(index) && !is_selected {
                            ui.painter().rect_stroke(
                                rect.shrink(0.5),
                                chrome::row_rounding(),
                                Stroke::new(1.0_f32, chrome::selected()),
                                egui::StrokeKind::Inside,
                            );
                        }
                        let is_cut = cut.contains(&entry.path);
                        let text_color = if is_selected {
                            chrome::panel()
                        } else if is_cut {
                            chrome::text().gamma_multiply(CUT_FADE)
                        } else {
                            chrome::text()
                        };
                        // Icon
                        let key = icon_key(entry);
                        if !icons.contains_key(&key) && icon_budget > 0 {
                            icon_budget -= 1;
                            let px = (ICON_DIP * ui.ctx().pixels_per_point()).round() as i32;
                            if let Some(rgba) = crate::icons::rgba_from_path(&entry.path, px) {
                                icons.insert(ui.ctx(), key.clone(), &rgba, px as usize, px as usize);
                            }
                        } else if !icons.contains_key(&key) {
                            icons_pending = true;
                        }
                        let icon_rect = Rect::from_min_size(
                            Pos2::new(rect.left() + 6.0, rect.center().y - ICON_DIP / 2.0),
                            Vec2::splat(ICON_DIP),
                        );
                        if let Some(tex) = icons.get(&key) {
                            tex.image(icon_rect.size()).tint(cut_tint(&cut, &entry.path)).paint_at(ui, icon_rect);
                        }
                        // Columns
                        let mut x = rect.left();
                        let cell = |ui: &egui::Ui, x: f32, w: f32, text: &str, right: bool, color: Color32| {
                            if w <= 0.0 || text.is_empty() {
                                return;
                            }
                            let mut job = egui::text::LayoutJob::single_section(
                                text.to_owned(),
                                egui::TextFormat::simple(FontId::proportional(13.0), color),
                            );
                            job.wrap = egui::text::TextWrapping::truncate_at_width(w - 12.0);
                            let galley = ui.fonts(|f| f.layout_job(job));
                            let gx = if right { x + w - 6.0 - galley.size().x } else { x + 6.0 };
                            ui.painter().galley(
                                Pos2::new(gx, rect.center().y - galley.size().y / 2.0),
                                galley,
                                color,
                            );
                        };
                        let name = crate::files::shown_name(entry, nav.view.show_ext);
                        cell(ui, x + ICON_DIP + 6.0, w_name - ICON_DIP - 6.0, &name, false, text_color);
                        let name_w = ui
                            .fonts(|f| f.layout_no_wrap(name.clone(), FontId::proportional(13.0), text_color).size().x)
                            .min(w_name - ICON_DIP - 18.0);
                        grab = Rect::from_min_max(
                            rect.min,
                            Pos2::new(rect.left() + ICON_DIP + 18.0 + name_w, rect.bottom()),
                        );
                        x += w_name;
                        let muted = if is_selected { text_color } else { chrome::muted() };
                        if cwd.is_some() {
                            let date = entry.modified.map(crate::files::time_label).unwrap_or_default();
                            cell(ui, x, w_date, &date, false, muted);
                            x += w_date;
                            if w_made > 0.0 {
                                let made = match &entry.origin {
                                    Some(origin) => origin.clone(),
                                    None => entry.created.map(crate::files::time_label).unwrap_or_default(),
                                };
                                cell(ui, x, w_made, &made, false, muted);
                                x += w_made;
                            }
                            cell(ui, x, w_kind, &crate::files::kind_label(entry), false, muted);
                            x += w_kind;
                            let size = entry.size.map(crate::files::size_label).unwrap_or_default();
                            cell(ui, x, w_size, &size, true, muted);
                        } else if let Some((free, total)) = files_drives_cached(ui.ctx())
                            .into_iter()
                            .find(|(root, _, _)| *root == entry.path)
                            .and_then(|(_, _, space)| space)
                            .filter(|(_, total)| *total > 0)
                        {
                            // «Цей ПК»: a drive's free space (the local ones — a network
                            // drive is not asked, it may be away).
                            let text = format!(
                                "{} {} {}",
                                crate::files::size_label(free),
                                loc::t("вільно з", "free of"),
                                crate::files::size_label(total)
                            );
                            cell(ui, x, w_date + w_kind + w_size, &text, true, muted);
                        }
                        let eject = entry.ejectable.then(|| {
                            ui.add_sized(
                                Vec2::new(EJECT_DIP, row_h - 2.0),
                                Button::new(RichText::new("⏏").color(chrome::text()))
                                    .fill(chrome::elevated())
                                    .corner_radius(chrome::row_rounding()),
                            )
                            .on_hover_text(loc::t(
                                "Безпечно вилучити пристрій",
                                "Safely remove the device",
                            ))
                        });
                        (row, eject, grab)
                    })
                    .inner;
                let (row, eject, grab) = (row, eject, grab);
                if eject.is_some_and(|button| button.clicked()) {
                    cmd = BarCmd::FilesEject(entry.path.clone());
                }
                files_entry_interact(ui, entry, index, &row, Some(grab), menu_fallback, cwd, &mut cmd);
            }
        });
    }
    crate::files_dragdrop::set_folder_rows(drop_rows);
    if let Some(band) = band {
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("files-band-layer")));
        let accent = chrome::accent();
        painter.rect_filled(band, 2.0, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 40));
        painter.rect_stroke(band, 2.0, egui::Stroke::new(1.0_f32, accent), egui::StrokeKind::Inside);
        let rows: Vec<usize> = row_rects.iter().filter(|(_, r)| r.intersects(band)).map(|(i, _)| *i).collect();
        // With Ctrl the band adds to what was selected when it began; the command goes only
        // when the selection would change (it repaints at once — an unchanged one, sent
        // again every paint, recursed until the stack ran out).
        let base_id = Id::new("liteshell-files-band-base");
        let base: Vec<usize> = ui.data_mut(|d| d.get_temp_mut_or_insert_with(base_id, || selected.to_vec()).clone());
        let mut target = if ui.input(|i| i.modifiers.command) { base } else { Vec::new() };
        for i in rows {
            if !target.contains(&i) {
                target.push(i);
            }
        }
        let mut now = selected.to_vec();
        now.sort_unstable();
        let mut want = target.clone();
        want.sort_unstable();
        if matches!(cmd, BarCmd::None) && want != now {
            cmd = BarCmd::FilesSel(FilesSel::Band { rows: target, add: false });
        }
    } else {
        ui.data_mut(|d| d.remove::<Vec<usize>>(Id::new("liteshell-files-band-base")));
    }
    drop(icons);
    if icons_pending {
        ui.ctx().request_repaint();
    }
    // ПКМ below the header but not on a row → shell background menu for cwd.
    if cwd.is_some() && matches!(cmd, BarCmd::None) {
        let on_list = ui.input(|i| {
            i.pointer.secondary_clicked()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| pos.y >= list_top && ui.clip_rect().contains(pos))
        });
        if on_list {
            cmd = BarCmd::FilesShellMenu(None);
        }
    }
    });
    ui.add_space(6.0);
    // Status bar: items, the selection and its size, free space on the drive.
    let picked: Vec<&crate::files::FileEntry> = selected.iter().filter_map(|i| entries.get(*i)).collect();
    let mut status = match nav.searching {
        Some(running) => format!(
            "{} «{}»: {} {}{}",
            loc::t("Пошук у підтеках", "Search in subfolders"),
            nav.filter.trim(),
            loc::t("знайдено", "found"),
            entries.len(),
            if running { loc::t(" · шукаю…", " · searching…") } else { "" }
        ),
        None => format!("{} {}", entries.len(), loc::t("елементів", "items")),
    };
    if !nav.filter.trim().is_empty() && nav.searching.is_none() {
        status.push_str(&format!(" · {} «{}»", loc::t("фільтр", "filter"), nav.filter.trim()));
    }
    if !picked.is_empty() {
        status.push_str(&format!(" · {} {}", loc::t("вибрано", "selected"), picked.len()));
        let bytes: u64 = picked.iter().filter(|e| !e.is_dir).filter_map(|e| e.size).sum();
        if bytes > 0 {
            status.push_str(&format!(" · {}", crate::files::size_label(bytes)));
        }
    }
    if let Some((free, total)) = cwd.and_then(|c| files_space_cached(ui.ctx(), c)) {
        status.push_str(&format!(
            " · {} {} {} {}",
            crate::files::size_label(free),
            loc::t("вільно з", "free of"),
            crate::files::size_label(total),
            ""
        ));
    }
    // The row ends at the window's edge: the list above (its columns) can leave the panel
    // wider than the window, and the right-hand buttons went past it, cut off.
    let row_w = (ui.clip_rect().right() - ui.cursor().left() - 12.0).max(120.0);
    ui.allocate_ui_with_layout(Vec2::new(row_w, 30.0), Layout::left_to_right(Align::Center), |ui| {
        ui.label(RichText::new(status.trim_end()).color(chrome::muted()).size(12.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let button = |ui: &mut egui::Ui, text: &str| {
                ui.add(Button::new(text).fill(chrome::elevated()).sense(Sense::click())).clicked()
            };
            if cwd.is_some_and(crate::recycle::is_bin) {
                // The bin's own verbs; it never opens in Explorer.
                if button(ui, loc::t("Очистити кошик", "Empty Recycle Bin")) {
                    cmd = BarCmd::FilesBinEmpty;
                }
                if !picked.is_empty() && button(ui, loc::t("Відновити", "Restore")) {
                    cmd = BarCmd::FilesBinRestore;
                }
            }
        });
    });
    cmd
}

/// A Files row's (or grid cell's) mouse: drag out, the shell menu (egui verbs if it failed),
/// double-click to open, click to select.
fn files_entry_interact(
    ui: &mut egui::Ui,
    entry: &crate::files::FileEntry,
    index: usize,
    row: &egui::Response,
    grab: Option<Rect>,
    menu_fallback: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
    cmd: &mut BarCmd,
) {
    // Dragged past the threshold: a shell drag of the selection (with this row in it) — in
    // the table only from the icon and the name (`grab`), as Explorer: a drag anywhere else
    // on a row is the rubber band.
    if row.drag_started() && cwd.is_some() {
        let origin = ui.input(|i| i.pointer.press_origin());
        if grab.is_some_and(|g| origin.is_some_and(|o| !g.contains(o))) {
            ui.data_mut(|d| d.insert_temp(Id::new("liteshell-files-band-on"), true));
            return;
        }
        *cmd = BarCmd::FilesDragOut(index);
        return;
    }
    // The middle button on a folder: a new tab there (Windows 11 Explorer's).
    if row.middle_clicked() && entry.is_dir {
        *cmd = BarCmd::FilesTabNew(Some(entry.path.clone()));
        return;
    }
                // ПКМ → shell IContextMenu (E5) for the selection; egui verbs below only if
                // that failed.
                if row.secondary_clicked() {
                    *cmd = BarCmd::FilesSel(FilesSel::Context(index));
                }
                if menu_fallback == Some(entry.path.as_path()) {
                    let pos = ui.ctx().pointer_latest_pos();
                    // No non-deprecated way to open a pointer-fixed popup from outside a click.
                    #[allow(deprecated)]
                    ui.memory_mut(|m| {
                        m.open_popup_at(egui::Popup::default_response_id(row), pos);
                    });
                }
                // Opened only by the fallback above: `Popup::menu` alone also toggles on a
                // plain left click, stacking these verbs over the open action (F3.2).
                egui::Popup::menu(row)
                    .open_memory(None)
                    .at_pointer_fixed()
                    .show(|ui| {
                    if ui
                        .button(loc::t("Відкрити", "Open"))
                        .clicked()
                    {
                        *cmd = if entry.is_dir {
                            BarCmd::FilesEnter(entry.path.clone())
                        } else {
                            BarCmd::FilesOpen(entry.path.clone())
                        };
                        ui.close();
                    }
                    if cwd.is_some() {
                        ui.separator();
                        if ui
                            .button(loc::t("Перейменувати", "Rename"))
                            .clicked()
                        {
                            *cmd = BarCmd::FilesRename(entry.path.clone());
                            ui.close();
                        }
                        if ui
                            .button(loc::t("Видалити", "Delete"))
                            .clicked()
                        {
                            *cmd = BarCmd::FilesDelete(entry.path.clone());
                            ui.close();
                        }
                        if ui
                            .button(loc::t("Властивості", "Properties"))
                            .clicked()
                        {
                            *cmd = BarCmd::FilesProperties(entry.path.clone());
                            ui.close();
                        }
                    }
                });
                // Explorer: a click selects (Ctrl / Shift add), a double-click opens.
                if row.double_clicked() {
                    *cmd = if entry.is_dir {
                        BarCmd::FilesEnter(entry.path.clone())
                    } else {
                        BarCmd::FilesOpen(entry.path.clone())
                    };
                } else if row.clicked() {
                    let mods = ui.input(|i| i.modifiers);
                    *cmd = BarCmd::FilesSel(FilesSel::Click {
                        index,
                        ctrl: mods.command,
                        shift: mods.shift,
                    });
                }
}

/// A Files window of the Files process other than the active one, with its own state. The
/// active window lives in `ShellApp::files` / `files_*`; an event for another window swaps
/// it in first (`ShellApp::files_activate`), so all the Files code works on «the» window.
#[derive(Default)]
struct FilesSlot {
    win: Option<PopoutWin>,
    cwd: Option<std::path::PathBuf>,
    entries: Vec<crate::files::FileEntry>,
    selected: Vec<usize>,
    anchor: Option<usize>,
    focus: Option<usize>,
    scroll_to: Option<usize>,
    menu_fallback: Option<std::path::PathBuf>,
    back: Vec<Option<std::path::PathBuf>>,
    forward: Vec<Option<std::path::PathBuf>>,
    filter: String,
    unfiltered: Vec<crate::files::FileEntry>,
    undo: Vec<crate::files::Undo>,
    redo: Vec<crate::files::Undo>,
    focus_address: bool,
    focus_filter: bool,
    /// A window's other tabs (each a `FilesSlot` without a window) and where the active one
    /// sits among them.
    tabs: Vec<FilesSlot>,
    tab_at: usize,
}

/// Icon view columns of the last paint (0 = the table): ↑ / ↓ step a row of them.
static FILES_GRID_COLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The Files history as the ← / → lists show it (latest first).
struct FilesNavView {
    back: Vec<String>,
    forward: Vec<String>,
    focus_address: bool,
    focus_filter: bool,
    filter: String,
    view: crate::files::ViewOptions,
    can_undo: bool,
    /// The tab strip: titles in order and the active one.
    tabs: (Vec<String>, usize),
    /// The row the keyboard is on (an outline when it is not selected — Ctrl+arrows).
    focus: Option<usize>,
    /// A search through the subfolders shows: `Some(true)` while it still runs.
    searching: Option<bool>,
}

fn files_place_name(place: &Option<std::path::PathBuf>) -> String {
    match place {
        Some(path) => crate::files::display_name(path),
        None => loc::t("Цей ПК", "This PC").to_string(),
    }
}

const FILES_SIDE_DIP: f32 = 196.0;
const FILES_FILTER_DIP: f32 = 150.0;

/// Width of what sits right of «Перейти»: the filter, «+» and «Вигляд».
fn files_tools_w(in_folder: bool, gap: f32) -> f32 {
    let view = 70.0 + gap;
    if in_folder { FILES_FILTER_DIP + 8.0 + gap + 28.0 + gap + view } else { view }
}

/// «Швидкий доступ», read once per Files window (`files_quick.json`).
fn files_quick_cached(ctx: &egui::Context) -> Vec<std::path::PathBuf> {
    let id = Id::new("files-quick");
    if let Some(list) = ctx.data(|d| d.get_temp::<Vec<std::path::PathBuf>>(id)) {
        return list;
    }
    let list = crate::files::quick_access();
    ctx.data_mut(|d| d.insert_temp(id, list.clone()));
    list
}

fn files_quick_store(ctx: &egui::Context, list: Vec<std::path::PathBuf>) {
    crate::files::set_quick_access(&list);
    ctx.data_mut(|d| d.insert_temp(Id::new("files-quick"), list));
}

/// Free / total of the folder's volume, asked again only when the folder changes or after
/// 10 s (a network drive may take a while to answer).
fn files_space_cached(ctx: &egui::Context, cwd: &std::path::Path) -> Option<(u64, u64)> {
    let id = Id::new("files-space");
    let now = ctx.input(|i| i.time);
    let key = cwd.to_string_lossy().into_owned();
    if let Some((k, at, space)) = ctx.data(|d| d.get_temp::<(String, f64, Option<(u64, u64)>)>(id)) {
        if k == key && now - at < 10.0 {
            return space;
        }
    }
    let space = crate::files::volume_space(cwd);
    ctx.data_mut(|d| d.insert_temp(id, (key, now, space)));
    space
}

/// Drives with their space, asked every 5 s.
fn files_drives_cached(ctx: &egui::Context) -> Vec<(std::path::PathBuf, String, Option<(u64, u64)>)> {
    let id = Id::new("files-drives");
    let now = ctx.input(|i| i.time);
    if let Some((at, list)) =
        ctx.data(|d| d.get_temp::<(f64, Vec<(std::path::PathBuf, String, Option<(u64, u64)>)>)>(id))
    {
        if now - at < 5.0 {
            return list;
        }
    }
    let list: Vec<_> = crate::removable::drives()
        .into_iter()
        .map(|d| {
            let space = crate::files::volume_space(&d.root);
            (d.root, d.name, space)
        })
        .collect();
    ctx.data_mut(|d| d.insert_temp(id, (now, list.clone())));
    list
}

/// Files' side panel: Quick access (pinned folders, right click to unpin / move), This PC and
/// the drives with a free-space bar.
/// `folder`'s subfolders by name (at most 500), read once and kept in the context — keyed by
/// the folder's date too, so a subfolder made or removed since is seen.
fn files_subfolders(
    ctx: &egui::Context,
    folder: &std::path::Path,
    show_hidden: bool,
) -> std::sync::Arc<Vec<(String, std::path::PathBuf)>> {
    const MAX_ROWS: usize = 500;
    let changed = std::fs::metadata(folder).and_then(|m| m.modified()).ok();
    let id = Id::new(("liteshell-files-subfolders", folder, changed, show_hidden));
    let cached: Option<std::sync::Arc<Vec<(String, std::path::PathBuf)>>> = ctx.data(|d| d.get_temp(id));
    cached.unwrap_or_else(|| {
        let mut dirs: Vec<(String, std::path::PathBuf)> = crate::files::list_dir_with(folder, show_hidden)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.is_dir)
            .map(|e| (e.name, e.path))
            .collect();
        dirs.sort_by_key(|(name, _)| name.to_lowercase());
        dirs.truncate(MAX_ROWS);
        let dirs = std::sync::Arc::new(dirs);
        ctx.data_mut(|d| d.insert_temp(id, dirs.clone()));
        dirs
    })
}

/// The side panel's folder tree under `folder` (a drive), `depth` levels in: ▸ / ▾ opens and
/// closes a folder (its subfolders read then), a click goes there; the open folder is lit.
fn files_tree(
    ui: &mut egui::Ui,
    folder: &std::path::Path,
    depth: usize,
    cwd: Option<&std::path::Path>,
    open: &mut std::collections::HashSet<std::path::PathBuf>,
    cmd: &mut BarCmd,
) {
    const INDENT: f32 = 12.0;
    let show_hidden = crate::files::view_options().show_hidden;
    for (name, path) in files_subfolders(ui.ctx(), folder, show_hidden).iter() {
        let is_open = open.contains(path);
        let here = cwd == Some(path.as_path());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_space(4.0 + INDENT * depth as f32);
            let arrow = if is_open { GLYPH_TREE_OPEN } else { GLYPH_TREE_SHUT };
            if ui.add(Button::new(RichText::new(arrow).family(chrome::glyph_family()).color(chrome::muted()).size(9.0)).frame(false)).clicked() {
                if is_open {
                    open.remove(path);
                } else {
                    open.insert(path.clone());
                }
            }
            let label = ui.add(
                Button::new(RichText::new(name).color(if here { chrome::panel() } else { chrome::text() }).size(12.5))
                    .fill(if here { chrome::selected() } else { Color32::TRANSPARENT })
                    .corner_radius(chrome::row_rounding())
                    .wrap_mode(egui::TextWrapMode::Truncate)
                    .min_size(Vec2::new(ui.available_width(), 22.0)),
            );
            if label.clicked() {
                *cmd = BarCmd::FilesGoto(path.clone());
            }
        });
        if open.contains(path) && depth < 32 {
            files_tree(ui, path, depth + 1, cwd, open, cmd);
        }
    }
}

/// The chevron between two breadcrumbs, opening `content`: narrow, no fill until hovered
/// (the crumbs are the buttons), a vector glyph in the text colour — the `›` character in
/// a full-padding button was a wide grey box with a speck in it.
fn files_crumb_chevron(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = Vec2::new(2.0, 8.0);
        let glyph = chrome::glyph_text(GLYPH_TREE_SHUT).size(11.0).color(chrome::text());
        let button = Button::new(glyph)
            .frame_when_inactive(false)
            .corner_radius(chrome::row_rounding())
            .min_size(Vec2::new(20.0, 0.0));
        egui::containers::menu::MenuButton::from_button(button).ui(ui, content);
    });
}

/// A breadcrumb chevron's list: `folder`'s subfolders (read when it opens, kept while it is
/// open), `on_path` marked; the one clicked.
fn files_crumb_menu(
    ui: &mut egui::Ui,
    folder: &std::path::Path,
    on_path: Option<&std::path::Path>,
    show_hidden: bool,
) -> Option<std::path::PathBuf> {
    let dirs = files_subfolders(ui.ctx(), folder, show_hidden);
    if dirs.is_empty() {
        ui.label(RichText::new(loc::t("Немає підтек", "No subfolders")).color(chrome::muted()));
        return None;
    }
    // Just opened (not painted the pass before): the folder on the path scrolls into view.
    let pass = ui.ctx().cumulative_pass_nr();
    let seen_id = Id::new(("liteshell-files-crumb-menu-pass", folder));
    let last: Option<u64> = ui.ctx().data(|d| d.get_temp(seen_id));
    let fresh = last.is_none_or(|p| p + 1 < pass);
    ui.ctx().data_mut(|d| d.insert_temp(seen_id, pass));
    let mut picked = None;
    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
        ui.set_min_width(200.0);
        for (name, path) in dirs.iter() {
            let here = on_path == Some(path.as_path());
            let row = if here {
                ui.add(Button::new(RichText::new(name).color(chrome::panel())).fill(chrome::selected()))
            } else {
                ui.add(Button::new(RichText::new(name).color(chrome::text())).frame(false))
            };
            if here && fresh {
                row.scroll_to_me(Some(Align::Center));
            }
            if row.clicked() {
                picked = Some(path.clone());
            }
        }
    });
    picked
}

/// The preview pane (Alt+P): the selected item's thumbnail or big icon, its name, type,
/// size and date, a text file's first lines, a folder's item count; several selected —
/// how many and their size.
fn paint_files_preview(ui: &mut egui::Ui, picked: &[&crate::files::FileEntry]) {
    Frame::new()
        .fill(chrome::elevated())
        .corner_radius(chrome::row_rounding())
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            let muted = |text: String| RichText::new(text).color(chrome::muted()).size(12.0);
            let entry = match picked {
                [] => {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(muted(loc::t("Виберіть файл, щоб переглянути його", "Select a file to preview it").to_string()));
                    });
                    return;
                }
                [one] => *one,
                many => {
                    ui.label(RichText::new(format!("{} {}", many.len(), loc::t("елементів вибрано", "items selected"))).color(chrome::text()).size(15.0));
                    let bytes: u64 = many.iter().filter(|e| !e.is_dir).filter_map(|e| e.size).sum();
                    if bytes > 0 {
                        ui.label(muted(crate::files::size_label(bytes)));
                    }
                    return;
                }
            };
            // A text file: its first lines (16 KB, read once per file and date) — they are the
            // preview, in place of the picture (Explorer's).
            let text = (!entry.is_dir && crate::files::is_text_kind(&entry.path)).then(|| {
                let id = Id::new(("liteshell-files-preview-text", &entry.path, entry.modified));
                let text: Option<Option<std::sync::Arc<String>>> = ui.ctx().data(|d| d.get_temp(id));
                text.unwrap_or_else(|| {
                    let t = crate::files::text_head(&entry.path).map(std::sync::Arc::new);
                    ui.ctx().data_mut(|d| d.insert_temp(id, t.clone()));
                    t
                })
            }).flatten();
            if text.is_none() {
                paint_files_preview_image(ui, entry);
                ui.add_space(8.0);
            }
            ui.add(egui::Label::new(RichText::new(&entry.name).color(chrome::text()).size(15.0)).wrap());
            let mut facts = vec![crate::files::kind_label(entry)];
            if let Some(bytes) = entry.size.filter(|_| !entry.is_dir) {
                facts.push(crate::files::size_label(bytes));
            }
            // A folder: how many items (read once per folder and date).
            if entry.is_dir {
                let id = Id::new(("liteshell-files-preview-count", &entry.path, entry.modified));
                let count: Option<Option<usize>> = ui.ctx().data(|d| d.get_temp(id));
                let count = count.unwrap_or_else(|| {
                    let n = crate::files::child_count(&entry.path, 10_000);
                    ui.ctx().data_mut(|d| d.insert_temp(id, n));
                    n
                });
                if let Some(n) = count {
                    let more = if n >= 10_000 { "+" } else { "" };
                    facts.push(format!("{n}{more} {}", loc::t("елементів", "items")));
                }
            }
            ui.label(muted(facts.join(" · ")));
            if let Some(time) = entry.modified {
                ui.label(muted(format!("{} {}", loc::t("Змінено", "Modified"), crate::files::time_label(time))));
            }
            if let Some(text) = text {
                ui.add_space(8.0);
                egui::ScrollArea::both()
                    .id_salt("liteshell-files-preview-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text.as_str()).monospace().size(11.5).color(chrome::text())).extend());
                    });
            }
        });
}

/// The preview's picture: the shell's thumbnail, else the big icon — at most 260 DIP and
/// under half the pane's height (the name and the facts stay in view in a low window).
fn paint_files_preview_image(ui: &mut egui::Ui, entry: &crate::files::FileEntry) {
    let ppp = ui.ctx().pixels_per_point();
    let side = ui.available_width().min(260.0).min(ui.available_height() * 0.45).max(48.0);
    let phys = (side * ppp).round() as i32;
    let (image_box, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), side), Sense::hover());
    let atlas: crate::icon_atlas::SharedAtlas = ui
        .ctx()
        .data_mut(|d| d.get_temp_mut_or_default::<crate::icon_atlas::SharedAtlas>(Id::new("liteshell-files-icons")).clone());
    let mut icons = atlas.lock().unwrap_or_else(|e| e.into_inner());
    if !entry.is_dir && crate::thumbs::has_thumbnail(&entry.path) {
        let key = format!("preview:{}:{phys}:{:?}", entry.path.display(), entry.modified);
        if !icons.contains_key(&key) {
            match crate::thumbs::take(&key) {
                Some(Some(t)) => {
                    icons.insert(ui.ctx(), key.clone(), &t.rgba, t.width as usize, t.height as usize);
                }
                Some(None) => {}
                None => crate::thumbs::request(&key, &entry.path, phys),
            }
        }
        if let Some(tex) = icons.get(&key) {
            let size = tex.size() / ppp;
            let fit = (side / size.x.max(size.y)).min(1.0);
            let shown = Rect::from_center_size(image_box.center(), size * fit);
            tex.image(shown.size()).paint_at(ui, shown);
            return;
        }
    }
    // The big icon (the shell's jumbo one), half the box.
    let icon = (side * 0.5).round();
    let iphys = (icon * ppp).round() as i32;
    let key = format!("path:{}@{iphys}", entry.path.display());
    if !icons.contains_key(&key) {
        if let Some(rgba) = crate::icons::rgba_from_path(&entry.path, iphys) {
            icons.insert(ui.ctx(), key.clone(), &rgba, iphys as usize, iphys as usize);
        }
    }
    if let Some(tex) = icons.get(&key) {
        let shown = Rect::from_center_size(image_box.center(), Vec2::splat(icon));
        tex.image(shown.size()).paint_at(ui, shown);
    }
}

fn paint_files_side(ui: &mut egui::Ui, cwd: Option<&std::path::Path>, cmd: &mut BarCmd) {
    let row = |ui: &mut egui::Ui, text: &str, current: bool| {
        ui.add(
            Button::new(RichText::new(text).color(chrome::text()).size(13.0))
                .fill(if current { chrome::selected() } else { Color32::TRANSPARENT })
                .corner_radius(chrome::row_rounding())
                .wrap_mode(egui::TextWrapMode::Truncate)
                .min_size(Vec2::new(ui.available_width(), 26.0)),
        )
    };
    egui::ScrollArea::vertical()
        .id_salt("files-side")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(loc::t("Швидкий доступ", "Quick access")).color(chrome::muted()).size(12.0));
            let quick = files_quick_cached(ui.ctx());
            let mut change: Option<Vec<std::path::PathBuf>> = None;
            for (i, path) in quick.iter().enumerate() {
                let response = row(ui, &crate::files::display_name(path), cwd == Some(path.as_path()))
                    .on_hover_text(path.to_string_lossy());
                if response.clicked() {
                    *cmd = BarCmd::FilesGoto(path.clone());
                }
                response.context_menu(|ui| {
                    if ui.button(loc::t("Відкріпити", "Unpin")).clicked() {
                        let mut next = quick.clone();
                        next.remove(i);
                        change = Some(next);
                        ui.close();
                    }
                    if i > 0 && ui.button(loc::t("Вище", "Move up")).clicked() {
                        let mut next = quick.clone();
                        next.swap(i, i - 1);
                        change = Some(next);
                        ui.close();
                    }
                    if i + 1 < quick.len() && ui.button(loc::t("Нижче", "Move down")).clicked() {
                        let mut next = quick.clone();
                        next.swap(i, i + 1);
                        change = Some(next);
                        ui.close();
                    }
                });
            }
            if let Some(next) = change {
                files_quick_store(ui.ctx(), next);
            }
            if let Some(recent) = crate::files::recent_folder() {
                if row(ui, loc::t("Нещодавні файли", "Recent files"), cwd == Some(recent.as_path())).clicked() {
                    *cmd = BarCmd::FilesGoto(recent);
                }
            }
            let in_bin = cwd.is_some_and(crate::recycle::is_bin);
            if row(ui, loc::t("Кошик", "Recycle Bin"), in_bin).clicked() {
                *cmd = BarCmd::FilesGoto(std::path::PathBuf::from(crate::recycle::BIN));
            }
            ui.add_space(8.0);
            if row(ui, loc::t("Цей ПК", "This PC"), cwd.is_none()).clicked() {
                *cmd = BarCmd::FilesRoots;
            }
            // The folder tree: what is open, and the way to the open folder opened with it.
            let open_id = Id::new("liteshell-files-tree-open");
            let mut open: std::collections::HashSet<std::path::PathBuf> =
                ui.data(|d| d.get_temp(open_id)).unwrap_or_default();
            let seen_id = Id::new("liteshell-files-tree-cwd");
            let seen: Option<std::path::PathBuf> = ui.data(|d| d.get_temp(seen_id));
            if seen.as_deref() != cwd {
                if let Some(cwd) = cwd {
                    for up in cwd.ancestors().skip(1) {
                        open.insert(up.to_path_buf());
                    }
                }
                ui.data_mut(|d| d.insert_temp(seen_id, cwd.map(std::path::Path::to_path_buf)));
            }
            for (root, name, space) in files_drives_cached(ui.ctx()) {
                let current = cwd.is_some_and(|c| c.starts_with(&root));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let is_open = open.contains(&root);
                    let arrow = if is_open { GLYPH_TREE_OPEN } else { GLYPH_TREE_SHUT };
                    if ui.add(Button::new(RichText::new(arrow).family(chrome::glyph_family()).color(chrome::muted()).size(9.0)).frame(false)).clicked() {
                        if is_open {
                            open.remove(&root);
                        } else {
                            open.insert(root.clone());
                        }
                    }
                    if row(ui, &name, current && cwd == Some(root.as_path())).clicked() {
                        *cmd = BarCmd::FilesGoto(root.clone());
                    }
                });
                if let Some((free, total)) = space.filter(|(_, t)| *t > 0) {
                    let used = 1.0 - free as f32 / total as f32;
                    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width() - 16.0, 4.0), Sense::hover());
                    let bar = bar.translate(Vec2::new(8.0, 0.0));
                    ui.painter().rect_filled(bar, 2.0, chrome::elevated());
                    let fill = if used > 0.9 { Color32::from_rgb(232, 96, 80) } else { chrome::accent() };
                    ui.painter().rect_filled(
                        Rect::from_min_size(bar.min, Vec2::new(bar.width() * used, bar.height())),
                        2.0,
                        fill,
                    );
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "{} {} {}",
                                crate::files::size_label(free),
                                loc::t("вільно з", "free of"),
                                crate::files::size_label(total)
                            ))
                            .color(chrome::muted())
                            .size(11.0),
                        );
                    });
                }
                if open.contains(&root) {
                    files_tree(ui, &root, 1, cwd, &mut open, cmd);
                }
            }
            ui.data_mut(|d| d.insert_temp(open_id, open));
            // Mapped network drives — no free-space bar: asking a server that is away for it
            // stalls the window.
            let network = files_network_cached(ui.ctx());
            if !network.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(loc::t("Мережа", "Network")).color(chrome::muted()).size(12.0));
                for (root, name) in network {
                    let current = cwd.is_some_and(|c| c.starts_with(&root));
                    if row(ui, &name, current).clicked() {
                        *cmd = BarCmd::FilesGoto(root);
                    }
                }
            }
        });
}

/// `files::network_drives`, read again every few seconds (a drive mapped meanwhile shows).
fn files_network_cached(ctx: &egui::Context) -> Vec<(std::path::PathBuf, String)> {
    let id = Id::new("files-network");
    let now = ctx.input(|i| i.time);
    if let Some((at, list)) = ctx.data(|d| d.get_temp::<(f64, Vec<(std::path::PathBuf, String)>)>(id)) {
        if now - at < 5.0 {
            return list;
        }
    }
    let list = crate::files::network_drives();
    ctx.data_mut(|d| d.insert_temp(id, (now, list.clone())));
    list
}

fn paint_battery_panel(
    ui: &mut egui::Ui,
    battery: &status::BatteryState,
    brightness: Option<status::MonitorBrightness>,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.label(
        RichText::new(loc::t("Живлення", "Power"))
            .color(chrome::text())
            .size(15.0)
            .strong(),
    );
    ui.add_space(6.0);
    let percent = match battery.percent {
        Some(value) => format!("{value}%"),
        None => loc::t("Невідомо", "Unknown").to_string(),
    };
    ui.label(
        RichText::new(percent)
            .color(chrome::text())
            .size(28.0)
            .strong(),
    );
    let state = if battery.charging {
        loc::t("Заряджається", "Charging")
    } else if battery.on_ac {
        loc::t("Від мережі", "On AC power")
                    } else {
        loc::t("Від батареї", "On battery")
    };
    ui.colored_label(chrome::muted(), state);
    if let Some(seconds) = battery.seconds_remaining {
        if let Some((hours, minutes)) = bar_logic::battery_remaining_parts(seconds) {
            let text = if hours == 0 {
                format!(
                    "{minutes} {}",
                    loc::t("хв залишилось", "min remaining")
                )
            } else {
                format!(
                    "{hours} {} {minutes} {}",
                    loc::t("год", "h"),
                    loc::t("хв залишилось", "min remaining")
                )
            };
            ui.colored_label(chrome::muted(), text);
        }
    }
    if let Some(level) = brightness {
        ui.add_space(8.0);
        ui.colored_label(
            chrome::muted(),
            format!("{}  {}%", loc::t("Яскравість", "Brightness"), level.percent()),
        );
        let mut percent = f32::from(level.percent());
        if ui
            .add_sized(
                Vec2::new(ui.available_width(), 28.0),
                Slider::new(&mut percent, 0.0..=100.0).integer().show_value(false),
            )
            .changed()
        {
            cmd = BarCmd::SetBrightness {
                percent: percent.round().clamp(0.0, 100.0) as u8,
            };
        }
    }
    ui.add_space(8.0);
    if ui
        .add_sized(
            Vec2::new(ui.available_width(), 36.0),
            Button::new(loc::t("Параметри живлення", "Power settings"))
                .fill(chrome::elevated())
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        )
        .on_hover_cursor(egui::CursorIcon::Default)
        .clicked()
    {
        cmd = BarCmd::OpenPowerSettings;
    }
    cmd
}

fn month_name(month: u32) -> &'static str {
    match month {
        1 => loc::t("Січень", "January"),
        2 => loc::t("Лютий", "February"),
        3 => loc::t("Березень", "March"),
        4 => loc::t("Квітень", "April"),
        5 => loc::t("Травень", "May"),
        6 => loc::t("Червень", "June"),
        7 => loc::t("Липень", "July"),
        8 => loc::t("Серпень", "August"),
        9 => loc::t("Вересень", "September"),
        10 => loc::t("Жовтень", "October"),
        11 => loc::t("Листопад", "November"),
        _ => loc::t("Грудень", "December"),
    }
}

fn weekday_long(year: i32, month: u32, day: u32) -> &'static str {
    // Sakamoto's methods — Monday=0 .. Sunday=6 to match our calendar grid.
    let mut y = year;
    let m = month;
    let d = day;
    static T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    if m < 3 {
        y -= 1;
    }
    let dow = (y + y / 4 - y / 100 + y / 400 + T[(m as usize).saturating_sub(1)] + d as i32).rem_euclid(7);
    // Sakamoto: 0=Sun … convert to Mon-first labels used by the grid.
    let mon_first = if dow == 0 { 6 } else { dow - 1 };
    match mon_first {
        0 => loc::t("понеділок", "Monday"),
        1 => loc::t("вівторок", "Tuesday"),
        2 => loc::t("середа", "Wednesday"),
        3 => loc::t("четвер", "Thursday"),
        4 => loc::t("п'ятниця", "Friday"),
        5 => loc::t("субота", "Saturday"),
        _ => loc::t("неділя", "Sunday"),
    }
}

fn paint_calendar_panel(
    ui: &mut egui::Ui,
    year: i32,
    month: u32,
    today: (i32, u32, u32),
    toasts: &[ToastEntry],
    toast_access: AccessKind,
    toast_remove_denied: bool,
    toasts_quiet: bool,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    let (today_year, today_month, today_day) = today;
    ui.label(
        RichText::new(format!(
            "{}, {today_day} {} {today_year}",
            weekday_long(today_year, today_month, today_day),
            month_name(today_month)
        ))
        .color(chrome::text())
        .size(15.0)
        .strong(),
    );
    ui.add_space(6.0);
    // Every chrome row below is laid out against this one width. The panel is fixed-width
    // (`CALENDAR_WIDTH_DIP`); a row wider than it would also widen the Ui's `max_rect`, and
    // every later `available_width()` would follow it past the popout edge.
    let content_w = ui.available_width();
    const NAV_W: f32 = 32.0;
    const NAV_H: f32 = 28.0;
    let (nav, _) = ui.allocate_exact_size(Vec2::new(content_w, NAV_H), Sense::hover());
    let prev = Rect::from_min_size(nav.min, Vec2::new(NAV_W, NAV_H));
    let next = Rect::from_min_size(Pos2::new(nav.max.x - NAV_W, nav.min.y), Vec2::new(NAV_W, NAV_H));
    if fixed_button(
        ui,
        prev,
        true,
        Button::new(RichText::new("‹").color(chrome::text()).size(18.0))
            .fill(chrome::elevated())
            .corner_radius(chrome::row_rounding()),
    )
    .clicked()
    {
        cmd = BarCmd::ShiftCalendar(-1);
    }
    ui.painter().text(
        nav.center(),
        egui::Align2::CENTER_CENTER,
        format!("{} {year}", month_name(month)),
        FontId::proportional(16.0),
        chrome::text(),
    );
    if fixed_button(
        ui,
        next,
        true,
        Button::new(RichText::new("›").color(chrome::text()).size(18.0))
            .fill(chrome::elevated())
            .corner_radius(chrome::row_rounding()),
    )
    .clicked()
    {
        cmd = BarCmd::ShiftCalendar(1);
    }
    let viewing_today = today_year == year && today_month == month;
    if !viewing_today
        && ui
            .add(
                Button::new(loc::t("Сьогодні", "Today"))
                    .fill(chrome::elevated())
                    .sense(Sense::click()),
            )
            .clicked()
        {
        cmd = BarCmd::CalendarToday;
    }
    ui.add_space(6.0);
    let weekdays = [
        loc::t("Пн", "Mo"),
        loc::t("Вт", "Tu"),
        loc::t("Ср", "We"),
        loc::t("Чт", "Th"),
        loc::t("Пт", "Fr"),
        loc::t("Сб", "Sa"),
        loc::t("Нд", "Su"),
    ];
    // Seven columns across the full content width — weekday labels and day buttons share
    // the same column rects, so they line up with each other and with the toast rows.
    const GAP: f32 = 4.0;
    const CELL_H: f32 = 36.0;
    let cell_w = (content_w - GAP * 6.0) / 7.0;
    let column = |row: Rect, index: usize| {
        Rect::from_min_size(
            Pos2::new(row.min.x + index as f32 * (cell_w + GAP), row.min.y),
            Vec2::new(cell_w, row.height()),
        )
    };
    let (head, _) = ui.allocate_exact_size(Vec2::new(content_w, 24.0), Sense::hover());
    for (index, label) in weekdays.into_iter().enumerate() {
        ui.painter().text(
            column(head, index).center(),
            egui::Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.0),
            chrome::muted(),
        );
    }
    let cells = bar_logic::month_cells(year, month);
    for week in cells.chunks(7) {
        let (row, _) = ui.allocate_exact_size(Vec2::new(content_w, CELL_H), Sense::hover());
        for (index, day) in week.iter().enumerate() {
            let Some(day) = day else {
                continue;
            };
            let is_today = viewing_today && u32::from(*day) == today_day;
            let fill = if is_today {
                chrome::selected()
            } else {
                Color32::TRANSPARENT
            };
            let day_btn = fixed_button(
                ui,
                column(row, index),
                true,
                Button::new(RichText::new(day.to_string()).color(chrome::text()).size(14.0))
                    .fill(fill)
                    .corner_radius(chrome::row_rounding()),
            );
            if day_btn
                .on_hover_text(loc::t("Відкрити в Календарі", "Open in Calendar"))
                .clicked()
            {
                cmd = BarCmd::OpenCalendarDay {
                    year,
                    month,
                    day: u32::from(*day),
                };
            }
        }
        ui.add_space(GAP - ui.spacing().item_spacing.y);
    }
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
    let can_clear = matches!(toast_access, AccessKind::Allowed)
        && !toasts.is_empty()
        && !toast_remove_denied;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(loc::t("Сповіщення", "Notifications"))
                .color(chrome::text())
                .size(14.0)
                .strong(),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let quiet = chrome_pill(ui, loc::t("Не турбувати", "Do not disturb"), toasts_quiet)
                .on_hover_text(loc::t(
                    "Нові сповіщення не спливають — лише потрапляють сюди",
                    "New notifications do not pop up — they only land here",
                ));
            if quiet.clicked() {
                cmd = BarCmd::ToggleToastsQuiet;
            }
        });
    });
    ui.add_space(4.0);
    {
        const BTN_GAP: f32 = 8.0;
        const BTN_H: f32 = 32.0;
        let (row, _) = ui.allocate_exact_size(Vec2::new(content_w, BTN_H), Sense::hover());
        let refresh_rect = if matches!(toast_access, AccessKind::Allowed) {
            let half = (content_w - BTN_GAP) * 0.5;
            let clear = fixed_button(
                ui,
                Rect::from_min_size(row.min, Vec2::new(half, BTN_H)),
                can_clear,
                Button::new(loc::t("Очистити", "Clear"))
                    .fill(chrome::elevated())
                    .corner_radius(chrome::row_rounding()),
            );
            let clear = if toast_remove_denied {
                clear.on_disabled_hover_text(toast_denied_reason())
            } else if toasts.is_empty() {
                clear.on_disabled_hover_text(loc::t(
                    "Немає сповіщень для очищення",
                    "Nothing to clear",
                ))
            } else {
                clear.on_hover_text(loc::t("Очистити все", "Clear all"))
            };
            if clear.clicked() {
                cmd = BarCmd::ClearToasts;
            }
            Rect::from_min_max(Pos2::new(row.max.x - half, row.min.y), row.max)
        } else {
            row
        };
        if fixed_button(
            ui,
            refresh_rect,
            true,
            Button::new(loc::t("Оновити", "Refresh"))
                .fill(chrome::elevated())
                .corner_radius(chrome::row_rounding()),
        )
        .clicked()
        {
            cmd = BarCmd::RefreshToasts;
        }
    }
    match toast_access {
        AccessKind::Allowed => {
            if toasts.is_empty() {
                ui.colored_label(
                    chrome::muted(),
                    loc::t("Немає активних тостів", "No active toasts"),
                );
            } else {
                const DISMISS_W: f32 = 28.0;
                const ROW_GAP: f32 = 8.0;
                // The popout's solid scroll bar shrinks `available_width` past the × column.
                egui::ScrollArea::vertical()
                    .id_salt("calendar-toasts")
                    .max_height(TOAST_LIST_MAX_HEIGHT_DIP)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let row_w = ui.available_width().min(content_w);
                        let text_w = (row_w - DISMISS_W - ROW_GAP).max(48.0);
                        for toast in toasts {
                            let top = ui.cursor().min;
                            let dismiss_rect = Rect::from_min_size(
                                Pos2::new(top.x + row_w - DISMISS_W, top.y),
                                Vec2::splat(DISMISS_W),
                            );
                            let text_block = ui.allocate_ui_with_layout(
                                Vec2::new(text_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(text_w);
                                    // Title centred on the line of the × button.
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(text_w, DISMISS_W),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.set_min_height(DISMISS_W);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&toast.app)
                                                        .color(chrome::text())
                                                        .size(13.0)
                                                        .strong(),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    );
                                    if !toast.body.is_empty() {
                                        ui.add(
                                            egui::Label::new(toast_body_job(
                                                ui,
                                                &toast.body,
                                                text_w,
                                            ))
                                            .wrap(),
                                        )
                                        .on_hover_text(&toast.body);
                                    }
                                    if !toast.when_label.is_empty() {
                                        ui.label(
                                            RichText::new(&toast.when_label)
                                                .color(chrome::muted())
                                                .size(11.0),
                                        );
                                    }
                                },
                            );
                            // The row starts the program it came from, as the banner does.
                            if !toast.aumid.is_empty() {
                                let open = text_block
                                    .response
                                    .interact(Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if open.clicked() {
                                    cmd = BarCmd::LaunchToastSender(toast.aumid.clone());
                                }
                            }
                            let dismiss = fixed_button(
                                ui,
                                dismiss_rect,
                                !toast_remove_denied,
                                Button::new("×")
                                    .fill(chrome::elevated())
                                    .corner_radius(chrome::row_rounding()),
                            );
                            if dismiss
                                .on_hover_text(loc::t("Закрити", "Dismiss"))
                                .on_disabled_hover_text(toast_denied_reason())
                                .clicked()
                            {
                                cmd = BarCmd::DismissToast { id: toast.id };
                            }
                            ui.add_space(4.0);
                        }
                    });
                if toast_remove_denied {
                    muted_wrapped(ui, toast_denied_reason());
                }
            }
        }
        AccessKind::Denied => {
            muted_wrapped(
                ui,
                loc::t(
                    "Немає доступу до історії тостів (розпакований застосунок). Win+N — системний центр.",
                    "Toast history access denied (unpackaged app). Use Win+N for the system center.",
                ),
            );
        }
        AccessKind::Unavailable | AccessKind::Unknown => {
            muted_wrapped(
                ui,
                loc::t(
                    "Історія тостів недоступна. Відкрийте системний центр.",
                    "Toast history unavailable. Open the system notification center.",
                ),
            );
        }
    }
    ui.add_space(6.0);
    let (center_rect, _) = ui.allocate_exact_size(Vec2::new(content_w, 32.0), Sense::hover());
    if fixed_button(
        ui,
        center_rect,
        true,
        Button::new(loc::t("Центр сповіщень", "Notification center"))
            .fill(chrome::elevated())
            .corner_radius(chrome::row_rounding()),
    )
    .on_hover_text(loc::t("Win+N (системний)", "Win+N (system)"))
    .clicked()
    {
        cmd = BarCmd::OpenNotificationCenter;
    }
    // `ms-settings:notifications` / `quiethours` have no host in sole-shell and no classic
    // counterpart (docs/host-service-replace.md) — no dead buttons, just where to look.
    muted_wrapped(
        ui,
        loc::t(
            "Параметри сповіщень і «Зосередження» недоступні без Settings.",
            "Notification and Focus settings are unavailable without Settings.",
        ),
    );
    cmd
}

const TOAST_LIST_MAX_HEIGHT_DIP: f32 = 220.0;
const TOAST_BODY_MAX_ROWS: usize = 4;

fn toast_denied_reason() -> &'static str {
    loc::t(
        "Windows не дозволяє LiteShell видаляти сповіщення (немає доступу слухача). Win+N — системний центр.",
        "Windows does not let LiteShell remove notifications (no listener access). Use Win+N.",
    )
}

/// Body text wrapped to `width`, capped at a few rows with an ellipsis.
fn toast_body_job(ui: &egui::Ui, body: &str, width: f32) -> LayoutJob {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job =
        LayoutJob::single_section(body.to_owned(), TextFormat::simple(font, chrome::muted()));
    job.wrap.max_width = width;
    job.wrap.max_rows = TOAST_BODY_MAX_ROWS;
    job.wrap.break_anywhere = true;
    job
}

/// A button filling exactly `rect`, without moving the Ui cursor. The chrome
/// `button_padding` (12 DIP) is a floor egui never shrinks a button below, so `add_sized`
/// lets small slots (×, ‹ ›, day cells) grow past their rect — at the right edge, past
/// the fixed-width popout.
fn fixed_button(ui: &mut egui::Ui, rect: Rect, enabled: bool, button: Button<'_>) -> egui::Response {
    let mut slot = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
    );
    slot.spacing_mut().button_padding = Vec2::new(4.0, 2.0);
    slot.add_enabled(enabled, button.sense(Sense::click()))
}

fn muted_wrapped(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(chrome::muted())).wrap());
}

/// Segoe Fluent Icons: Previous / Next / Play / Pause / MusicNote.
const GLYPH_MEDIA_PREV: &str = "\u{E892}";
const GLYPH_MEDIA_NEXT: &str = "\u{E893}";
const GLYPH_MEDIA_PLAY: &str = "\u{E768}";
const GLYPH_MEDIA_PAUSE: &str = "\u{E769}";
const GLYPH_MUSIC: &str = "\u{E8D6}";

/// Now playing (`media.rs`): cover, title / artist / player, ⏮ ⏯ ⏭.
fn paint_media_card(ui: &mut egui::Ui, media: &crate::media::MediaState) -> Option<crate::media::MediaCmd> {
    use crate::media::MediaCmd;
    const ART_DIP: f32 = 56.0;
    let mut cmd = None;
    personalize_card(ui, |ui| {
        ui.horizontal(|ui| {
            // The texture lives in this popout's egui context, cached by the track.
            let tex_id = egui::Id::new("liteshell-media-art");
            let texture = media.art.as_ref().map(|art| {
                let cached = ui
                    .ctx()
                    .data(|d| d.get_temp::<(u64, egui::TextureHandle)>(tex_id))
                    .filter(|(key, _)| *key == media.art_key)
                    .map(|(_, tex)| tex);
                cached.unwrap_or_else(|| {
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [art.width as usize, art.height as usize],
                        &art.rgba,
                    );
                    let tex = ui.ctx().load_texture("media-art", image, egui::TextureOptions::LINEAR);
                    ui.ctx().data_mut(|d| d.insert_temp(tex_id, (media.art_key, tex.clone())));
                    tex
                })
            });
            let (art_rect, _) = ui.allocate_exact_size(Vec2::splat(ART_DIP), Sense::hover());
            match &texture {
                Some(tex) => {
                    egui::Image::new(tex)
                        .corner_radius(chrome::row_rounding())
                        .paint_at(ui, art_rect);
                }
                None => {
                    ui.painter().rect_filled(art_rect, chrome::row_rounding(), chrome::elevated());
                    ui.painter().text(
                        art_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        GLYPH_MUSIC,
                        FontId::new(22.0, chrome::glyph_family()),
                        chrome::muted(),
                    );
                }
            }
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(RichText::new(&media.title).color(chrome::text()).size(14.0).strong())
                        .truncate(),
                );
                if !media.artist.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&media.artist).color(chrome::muted()).size(12.0)).truncate());
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let glyph_button = |ui: &mut egui::Ui, glyph: &str, enabled: bool, tip: &str| {
                        ui.add_enabled(
                            enabled,
                            Button::new(RichText::new(glyph).family(chrome::glyph_family()).size(14.0).color(chrome::text()))
                                .fill(chrome::elevated())
                                .min_size(Vec2::new(36.0, 28.0))
                                .corner_radius(chrome::row_rounding()),
                        )
                        .on_hover_text(tip)
                        .clicked()
                    };
                    if glyph_button(ui, GLYPH_MEDIA_PREV, media.can_prev, loc::t("Попередній", "Previous")) {
                        cmd = Some(MediaCmd::Previous);
                    }
                    let (glyph, tip) = if media.playing {
                        (GLYPH_MEDIA_PAUSE, loc::t("Пауза", "Pause"))
                    } else {
                        (GLYPH_MEDIA_PLAY, loc::t("Відтворити", "Play"))
                    };
                    if glyph_button(ui, glyph, media.can_toggle, tip) {
                        cmd = Some(MediaCmd::PlayPause);
                    }
                    if glyph_button(ui, GLYPH_MEDIA_NEXT, media.can_next, loc::t("Наступний", "Next")) {
                        cmd = Some(MediaCmd::Next);
                    }
                    if !media.app.is_empty() && media.app != media.title {
                        ui.add(egui::Label::new(RichText::new(&media.app).color(chrome::muted()).size(11.0)).truncate());
                    }
                });
            });
        });
    });
    cmd
}

fn paint_quick_settings_panel(
    ui: &mut egui::Ui,
    volume: &VolumeState,
    status: &StatusChips,
    brightness: Option<status::MonitorBrightness>,
    media: Option<&crate::media::MediaState>,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.label(
        RichText::new(loc::t("Швидкі параметри", "Quick settings"))
            .color(chrome::text())
            .size(15.0)
            .strong(),
    );
    ui.add_space(8.0);
    if let Some(media) = media {
        if let Some(media_cmd) = paint_media_card(ui, media) {
            cmd = BarCmd::Media(media_cmd);
        }
        ui.add_space(8.0);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        let wifi_on = status.wifi_radio_on;
        let wifi = ui.add_sized(
            Vec2::splat(chrome::tile_size() + 12.0),
            Button::new(chrome::glyph_text(chrome::GLYPH_WIFI))
                .fill(if wifi_on {
                    chrome::selected()
                } else {
                    chrome::elevated()
                })
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        if wifi
            .clone()
            .on_hover_text(loc::t("Мережа Wi-Fi", "Wi-Fi network"))
            .clicked()
            || wifi.secondary_clicked()
        {
            cmd = BarCmd::ToggleWifi;
        }
        let bt_on = status.bluetooth_present && status.bluetooth_connectable;
        let bt = ui.add_sized(
            Vec2::splat(chrome::tile_size() + 12.0),
            Button::new(chrome::glyph_text(chrome::GLYPH_BLUETOOTH))
                .fill(if bt_on {
                    chrome::selected()
                } else {
                    chrome::elevated()
                })
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        if bt
            .clone()
            .on_hover_text("Bluetooth")
            .clicked()
            || bt.secondary_clicked()
        {
            cmd = BarCmd::ToggleBluetooth;
        }
    });
    ui.add_space(10.0);
    let level = if volume.muted {
        loc::t("Без звуку", "Muted").to_string()
    } else {
        format!("{}%", volume.percent)
    };
    ui.colored_label(chrome::muted(), loc::t("Гучність", "Volume"));
    ui.label(
        RichText::new(level)
            .color(chrome::text())
            .size(18.0)
            .strong(),
    );
    ui.horizontal(|ui| {
        let mute_glyph = if volume.muted {
            chrome::GLYPH_VOLUME_MUTE
        } else {
            chrome::GLYPH_VOLUME
        };
        let mute = ui.add_sized(
            Vec2::splat(chrome::tile_size()),
            Button::new(chrome::glyph_text(mute_glyph))
                .fill(if volume.muted {
                    chrome::selected()
                } else {
                    chrome::elevated()
                })
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        if mute.clicked() {
            cmd = BarCmd::SetMute {
                muted: !volume.muted,
            };
        }
    let mut percent = f32::from(volume.percent);
        let slider_w = (ui.available_width() - chrome::tile_size() - 8.0).max(120.0);
        if ui
            .add_sized(
                Vec2::new(slider_w, 28.0),
                Slider::new(&mut percent, 0.0..=100.0)
                    .integer()
                    .show_value(true),
            )
        .changed()
    {
        cmd = BarCmd::SetVolume {
            percent: percent.round().clamp(0.0, 100.0) as u8,
        };
    }
    });
    if ui.ui_contains_pointer() {
        let next = bar_logic::volume_after_wheel(volume.percent, ui.input(|i| i.raw_scroll_delta.y));
        if next != volume.percent {
            cmd = BarCmd::WheelVolume { percent: next };
        }
    }
    if let Some(bri) = brightness {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add(
                Button::new(chrome::glyph_text(chrome::GLYPH_BRIGHTNESS))
                    .fill(Color32::TRANSPARENT)
                    .sense(Sense::hover()),
            );
            ui.colored_label(chrome::muted(), loc::t("Яскравість", "Brightness"));
        });
        let mut bright = f32::from(bri.percent());
    if ui
        .add(
                Slider::new(&mut bright, 0.0..=100.0)
                    .integer()
                    .show_value(true),
            )
            .changed()
        {
            cmd = BarCmd::SetBrightness {
                percent: bright.round().clamp(0.0, 100.0) as u8,
            };
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui
            .add(
                Button::new(loc::t("Мережа", "Network"))
                    .fill(chrome::elevated())
                    .sense(Sense::click()),
            )
            .clicked()
        {
            cmd = BarCmd::ToggleWifi;
        }
        if ui
            .add(
                Button::new(loc::t("Звук", "Sound"))
                    .fill(chrome::elevated())
                .sense(Sense::click()),
        )
        .clicked()
    {
        cmd = BarCmd::OpenSound;
    }
    });
    cmd
}

fn paint_volume_panel(ui: &mut egui::Ui, volume: &VolumeState) -> BarCmd {
    let mut cmd = BarCmd::None;
    if let Some(err) = volume.error.as_deref() {
        ui.colored_label(chrome::muted(), err);
    }
    let level = if volume.muted {
        loc::t("Без звуку", "Muted").to_string()
    } else {
        format!("{}%", volume.percent)
    };
    ui.label(
        RichText::new(level)
            .color(chrome::text())
            .size(22.0)
            .strong(),
    );
    let track = ui.available_width().max(160.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(track, 8.0), Sense::hover());
    ui.painter()
        .rect_filled(bar_rect, 4.0, chrome::elevated());
    let fill_w = bar_rect.width() * f32::from(volume.percent) / 100.0;
    if fill_w > 0.0 && !volume.muted {
        ui.painter().rect_filled(
            Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height())),
            4.0,
            chrome::accent(),
        );
    }
    ui.add_space(6.0);
    if ui.ui_contains_pointer() {
        let next = bar_logic::volume_after_wheel(volume.percent, ui.input(|i| i.raw_scroll_delta.y));
        if next != volume.percent {
            cmd = BarCmd::WheelVolume { percent: next };
        }
    }
    ui.horizontal(|ui| {
        let mute_glyph = if volume.muted {
            chrome::GLYPH_VOLUME_MUTE
        } else {
            chrome::GLYPH_VOLUME
        };
        let mute = ui.add_sized(
            Vec2::splat(chrome::tile_size()),
            Button::new(chrome::glyph_text(mute_glyph))
                .fill(if volume.muted {
                    chrome::selected()
                } else {
                    chrome::elevated()
                })
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        if mute
            .on_hover_text(if volume.muted {
                loc::t("Увімкнути звук", "Unmute")
            } else {
                loc::t("Вимкнути звук", "Mute")
            })
            .clicked()
        {
            cmd = BarCmd::SetMute {
                muted: !volume.muted,
            };
        }
        let mut percent = f32::from(volume.percent);
        // What the gear button and its gap leave — any more pushes the gear past the edge.
        let gap = ui.spacing().item_spacing.x;
        let slider_w = (ui.available_width() - chrome::tile_size() - gap).max(120.0);
        // The rail is `slider_width` whatever the allocation: it fills the slot. No value
        // box — the level is the big label above, and the box («100» wider than
        // `interact_size`) pushed the gear past the edge.
        ui.spacing_mut().slider_width = slider_w;
        if ui
            .add_sized(
                Vec2::new(slider_w, 28.0),
                Slider::new(&mut percent, 0.0..=100.0).integer().show_value(false),
            )
            .changed()
        {
            cmd = BarCmd::SetVolume {
                percent: percent.round().clamp(0.0, 100.0) as u8,
            };
        }
        let gear = ui.add_sized(
            Vec2::splat(chrome::tile_size()),
            Button::new(chrome::glyph_text(chrome::GLYPH_SETTINGS))
                .fill(chrome::elevated())
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        );
        if gear
            .on_hover_text(loc::t("Параметри звуку", "Sound settings"))
            .clicked()
        {
            cmd = BarCmd::OpenSound;
        }
    });
    cmd
}

fn paint_bt_panel(
    ui: &mut egui::Ui,
    status: &StatusChips,
    devices: &[BtDevice],
    scanning: bool,
    busy: Option<&str>,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    // Same discipline as the calendar flyout: measure once, then every chrome row is a
    // fixed rect of that width. Unconstrained `horizontal` + `right_to_left` buttons
    // grow past `button_padding` and push past the fixed BT popout edge.
    let content_w = ui.available_width();
    const ROW_H: f32 = 32.0;
    const GAP: f32 = 8.0;
    const REFRESH_W: f32 = 96.0;
    const DEVICE_ACTION_W: f32 = 104.0;

    let (head, _) = ui.allocate_exact_size(Vec2::new(content_w, ROW_H), Sense::hover());
    ui.painter().text(
        Pos2::new(head.min.x, head.center().y),
        egui::Align2::LEFT_CENTER,
        "Bluetooth",
        FontId::proportional(15.0),
        chrome::text(),
    );
    let refresh_rect = Rect::from_min_size(
        Pos2::new(head.max.x - REFRESH_W, head.min.y),
        Vec2::new(REFRESH_W, ROW_H),
    );
    let refresh_label = if scanning {
        loc::t("Пошук…", "Scanning…")
    } else {
        loc::t("Оновити", "Refresh")
    };
    if fixed_button(
        ui,
        refresh_rect,
        !scanning && status.bluetooth_present,
        Button::new(refresh_label)
            .fill(chrome::elevated())
            .corner_radius(chrome::row_rounding()),
    )
    .clicked()
    {
        cmd = BarCmd::RefreshBluetooth;
    }

    let state = if !status.bluetooth_present {
        loc::t("Радіо не знайдено", "Radio not found")
    } else if status.bluetooth_connectable {
        loc::t("Вхідні з'єднання увімкнено", "Incoming connections on")
    } else {
        loc::t("Вхідні з'єднання вимкнено", "Incoming connections off")
    };
    ui.allocate_ui_with_layout(
        Vec2::new(content_w, 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_max_width(content_w);
            muted_wrapped(ui, state);
        },
    );

    if status.bluetooth_present {
        let half = (content_w - GAP) * 0.5;
        let (row, _) = ui.allocate_exact_size(Vec2::new(content_w, ROW_H), Sense::hover());
        let toggle_label = if status.bluetooth_connectable {
            loc::t("Вимкнути", "Turn off")
        } else {
            loc::t("Увімкнути", "Turn on")
        };
        if fixed_button(
            ui,
            Rect::from_min_size(row.min, Vec2::new(half, ROW_H)),
            true,
            Button::new(toggle_label)
                .fill(chrome::elevated())
                .corner_radius(chrome::row_rounding()),
        )
        .clicked()
        {
            cmd = BarCmd::SetBluetooth {
                on: !status.bluetooth_connectable,
            };
        }
        if fixed_button(
            ui,
            Rect::from_min_size(
                Pos2::new(row.min.x + half + GAP, row.min.y),
                Vec2::new(half, ROW_H),
            ),
            true,
            Button::new(loc::t("Додати пристрій", "Add device"))
                .fill(chrome::elevated())
                .corner_radius(chrome::row_rounding()),
        )
        .clicked()
        {
            cmd = BarCmd::OpenBtPairing;
        }
    }

    let (settings_row, _) = ui.allocate_exact_size(Vec2::new(content_w, ROW_H), Sense::hover());
    if fixed_button(
        ui,
        settings_row,
        true,
        Button::new(loc::t("Пристрої Bluetooth", "Bluetooth devices"))
            .fill(chrome::elevated())
            .corner_radius(chrome::row_rounding()),
    )
    .clicked()
    {
        cmd = BarCmd::OpenBtSettings;
    }

    ui.separator();
    // The list gets what is left of the flyout's largest height, not a fixed 280: the
    // header rows above plus 280 ran past BT_HEIGHT_DIP and cut the last devices off.
    // `min_scrolled_height` lets it grow past the window's current (smaller) size, so the
    // fit can enlarge the window when more devices show up; auto-shrink keeps it short.
    let used_above = ui.cursor().min.y - ui.max_rect().min.y;
    let list_budget =
        (BT_HEIGHT_DIP - f32::from(chrome::PAD_PANEL) * 2.0 - used_above - 2.0).max(ROW_H * 2.0);
    egui::ScrollArea::vertical()
        .id_salt("bt-devices")
        .max_height(list_budget)
        .min_scrolled_height(list_budget)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let row_w = ui.available_width().min(content_w);
            let paired: Vec<&BtDevice> = devices.iter().filter(|d| d.remembered).collect();
            let other: Vec<&BtDevice> = devices.iter().filter(|d| !d.remembered).collect();
            ui.colored_label(chrome::muted(), loc::t("Зв'язані", "Paired"));
            if paired.is_empty() {
                ui.colored_label(chrome::muted(), loc::t("Немає", "None"));
            }
            for device in &paired {
                bt_device_row(
                    ui,
                    row_w,
                    ROW_H,
                    GAP,
                    DEVICE_ACTION_W,
                    if device.connected { "● " } else { "○ " },
                    &device.name,
                    busy,
                    &device.address,
                    if device.connected {
                        loc::t("Від'єднати", "Disconnect")
                    } else {
                        loc::t("З'єднати", "Connect")
                    },
                    || {
                        if device.connected {
                            BarCmd::DisconnectBluetooth {
                                address: device.address.clone(),
                            }
                        } else {
                            BarCmd::ConnectBluetooth {
                                address: device.address.clone(),
                            }
                        }
                    },
                    &mut cmd,
                );
            }
            ui.separator();
            ui.colored_label(
                chrome::muted(),
                if scanning {
                    loc::t("Доступні — пошук…", "Available — scanning…")
                } else {
                    loc::t("Доступні", "Available")
                },
            );
            if other.is_empty() {
                ui.allocate_ui_with_layout(
                    Vec2::new(row_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(row_w);
                        muted_wrapped(
                            ui,
                            if scanning {
                                loc::t("Шукаю пристрої поблизу…", "Looking for nearby devices…")
                            } else {
                                loc::t("Немає — натисніть Оновити", "None — Refresh to scan")
                            },
                        );
                    },
                );
            }
            for device in &other {
                bt_device_row(
                    ui,
                    row_w,
                    ROW_H,
                    GAP,
                    DEVICE_ACTION_W,
                    "○ ",
                    &device.name,
                    busy,
                    &device.address,
                    loc::t("Сполучити", "Pair"),
                    || BarCmd::PairBluetooth {
                        address: device.address.clone(),
                    },
                    &mut cmd,
                );
            }
        });
    cmd
}

fn bt_device_row(
    ui: &mut egui::Ui,
    row_w: f32,
    row_h: f32,
    gap: f32,
    action_w: f32,
    mark: &str,
    name: &str,
    busy: Option<&str>,
    address: &str,
    action_label: &str,
    action: impl FnOnce() -> BarCmd,
    cmd: &mut BarCmd,
) {
    // One Bluetooth action at a time; the row it runs for says so.
    let this_busy = busy == Some(address);
    let action_label = if this_busy { "…" } else { action_label };
    let (row, _) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::hover());
    let action_rect = Rect::from_min_size(
        Pos2::new(row.max.x - action_w, row.min.y),
        Vec2::new(action_w, row_h),
    );
    let name_rect = Rect::from_min_max(
        row.min,
        Pos2::new((action_rect.min.x - gap).max(row.min.x), row.max.y),
    );
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(name_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.set_max_width(name_rect.width());
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{mark}{name}"))
                        .color(chrome::text())
                        .size(13.0),
                )
                .truncate(),
            );
        },
    );
    if fixed_button(
        ui,
        action_rect,
        busy.is_none(),
        Button::new(action_label)
            .fill(chrome::elevated())
            .corner_radius(chrome::row_rounding()),
    )
    .clicked()
    {
        *cmd = action();
    }
}

/// Bar ПКМ menu (K3): tools only — the bar options are in Personalize → «Панель».
fn paint_bar_tools_panel(ui: &mut egui::Ui) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    let row = |ui: &mut egui::Ui, label: &str| {
        ui.add(
            Button::new(label)
                .fill(chrome::elevated())
                .corner_radius(chrome::row_rounding())
                .sense(Sense::click())
                .min_size(Vec2::new(ui.available_width(), 30.0)),
        )
    };
    if row(ui, loc::t("Диспетчер завдань", "Task Manager")).clicked() {
        cmd = BarCmd::OpenTaskMgr;
    }
    if row(ui, loc::t("Панель керування", "Control Panel")).clicked() {
        cmd = BarCmd::OpenControlPanel;
    }
    if row(ui, loc::t("Папка LiteShell", "LiteShell folder")).clicked() {
        cmd = BarCmd::OpenLiteShellDir;
    }
    if row(ui, loc::t("Параметри панелі…", "Taskbar settings…"))
        .on_hover_text(loc::t(
            "Положення, автоприховування, елементи панелі — у «Персоналізації».",
            "Position, auto-hide and bar items — in Personalization.",
        ))
        .clicked()
    {
        cmd = BarCmd::OpenBarSettings;
    }
    ui.separator();
    ui.colored_label(chrome::muted(), "Shell (B0 / B1)");
    if row(
        ui,
        loc::t(
            "Зробити LiteShell Shell (B1, експеримент)",
            "Make LiteShell the Shell (B1, experimental)",
        ),
    )
    .on_hover_text(loc::t(
        "Лише тестовий профіль. Sign out обов’язковий. Поки Explorer ще живий — подвійний shell лагає; Tray до B2. Краще лишити Explorer, доки B2/B3 не готові.",
        "Test profile only. Sign-out required. While Explorer still runs, dual-shell lags; tray needs B2. Prefer Explorer until B2/B3.",
    ))
    .clicked()
    {
        cmd = BarCmd::SetLiteShellShell;
    }
    if row(
        ui,
        loc::t("Повернути Explorer як Shell", "Restore Explorer as Shell"),
    )
    .on_hover_text(loc::t(
        "HKCU Winlogon Shell → explorer.exe і запуск Explorer; LiteShell завершується. Panic / відкат B1.",
        "Sets HKCU Winlogon Shell → explorer.exe and starts Explorer; LiteShell exits. Panic / B1 rollback.",
    ))
    .clicked()
    {
        cmd = BarCmd::RestoreExplorerShell;
    }
    let current = match crate::shell_swap::read_shell() {
        Some(current) => format!("{}: {current}", loc::t("Поточний Shell", "Current Shell")),
        None => loc::t(
            "Поточний Shell: (за замовчуванням explorer.exe)",
            "Current Shell: (default explorer.exe)",
        )
        .to_string(),
    };
    ui.label(RichText::new(current).color(chrome::muted()).small());
    ui.label(
        RichText::new(loc::t(
            "Після зміни Shell — Sign out. Не видаляйте SystemApps. Panic: кнопка вище або scripts\\restore-explorer-shell.ps1.",
            "After changing Shell — sign out. Do not delete SystemApps. Panic: the button above or scripts\\restore-explorer-shell.ps1.",
        ))
        .color(chrome::muted())
        .small(),
    );
    cmd
}

/// Bar options (K3) — the «Панель» page of Personalize. Every change applies at once:
/// `SetEdge` for the position, `ReplaceSettings` for the rest.
/// The bar thickness at scale 1 (`chrome::BAR_HEIGHT_DIP`).
const BAR_HEIGHT_BASE_DIP: f32 = chrome::BAR_HEIGHT_DIP;

fn paint_bar_settings_cards(ui: &mut egui::Ui, settings: &Settings) -> BarCmd {
    let mut cmd = BarCmd::None;
    let mut draft = settings.clone();
    let mut changed = false;

    personalize_caption(ui, loc::t("Розкладка панелі", "Bar layout"));
    personalize_card(ui, |ui| {
        use crate::settings::{AppsAlign, BarBlock};
        ui.label(
            RichText::new(loc::t(
                "Порядок блоків уздовж панелі (◀ ▶ — пересунути)",
                "Order of the blocks along the bar (◀ ▶ to move)",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        let mut order = draft.bar_order();
        ui.horizontal_wrapped(|ui| {
            for i in 0..order.len() {
                let name = match order[i] {
                    BarBlock::Launcher => loc::t("Пуск і пошук", "Start and search"),
                    BarBlock::Apps => loc::t("Програми", "Apps"),
                    BarBlock::Status => loc::t("Трей і годинник", "Tray and clock"),
                };
                Frame::new()
                    .fill(chrome::elevated())
                    .corner_radius(chrome::row_rounding())
                    .inner_margin(Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.add_enabled(i > 0, Button::new("◀").frame(false)).clicked() {
                                order.swap(i, i - 1);
                                changed = true;
                            }
                            ui.colored_label(chrome::text(), name);
                            if ui
                                .add_enabled(i + 1 < order.len(), Button::new("▶").frame(false))
                                .clicked()
                            {
                                order.swap(i, i + 1);
                                changed = true;
                            }
                        });
                    });
            }
        });
        draft.bar_blocks = order;
        ui.label(
            RichText::new(loc::t("Кнопки програм у своєму блоці", "App buttons in their block"))
                .color(chrome::muted())
                .size(12.0),
        );
        ui.horizontal_wrapped(|ui| {
            for (uk, en, align) in [
                ("На початку", "Start", AppsAlign::Start),
                ("По центру", "Center", AppsAlign::Center),
                ("В кінці", "End", AppsAlign::End),
            ] {
                if chrome_pill(ui, loc::t(uk, en), draft.apps_align == align).clicked()
                    && draft.apps_align != align
                {
                    draft.apps_align = align;
                    changed = true;
                }
            }
        });
        // Each module in one of the two blocks: ◀ ▶ moves it within, ⇄ to the other block.
        let (mut launcher, mut tray) = draft.bar_modules();
        let module_name = |m: crate::settings::StatusModule| {
            use crate::settings::StatusModule as M;
            match m {
                M::Start => loc::t("Пуск", "Start"),
                M::Search => loc::t("Пошук", "Search"),
                M::TaskView => loc::t("Перегляд завдань", "Task view"),
                M::Media => loc::t("Медіа", "Media"),
                M::System => loc::t("Система", "System"),
                M::Recycle => loc::t("Кошик", "Recycle Bin"),
                M::Corner => loc::t("Значки біля годинника", "Icons by the clock"),
                M::Overflow => loc::t("Приховані значки", "Hidden icons"),
                M::Wifi => "Wi-Fi",
                M::Bluetooth => "Bluetooth",
                M::Volume => loc::t("Гучність", "Volume"),
                M::Battery => loc::t("Батарея", "Battery"),
                M::Language => loc::t("Мова", "Language"),
                M::Clock => loc::t("Годинник", "Clock"),
            }
        };
        let mut moved: Option<(bool, usize)> = None;
        for (in_launcher, title) in [
            (true, loc::t("Блок «Пуск і пошук»", "Start block")),
            (false, loc::t("Блок трею", "Tray block")),
        ] {
            ui.label(RichText::new(title).color(chrome::muted()).size(12.0));
            let list = if in_launcher { &mut launcher } else { &mut tray };
            ui.horizontal_wrapped(|ui| {
                for i in 0..list.len() {
                    Frame::new()
                        .fill(chrome::elevated())
                        .corner_radius(chrome::row_rounding())
                        .inner_margin(Margin::symmetric(6, 4))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.add_enabled(i > 0, Button::new("◀").frame(false)).clicked() {
                                    list.swap(i, i - 1);
                                    changed = true;
                                }
                                ui.colored_label(chrome::text(), module_name(list[i]));
                                if ui
                                    .add_enabled(i + 1 < list.len(), Button::new("▶").frame(false))
                                    .clicked()
                                {
                                    list.swap(i, i + 1);
                                    changed = true;
                                }
                                if ui
                                    .add(Button::new("⇄").frame(false))
                                    .on_hover_text(loc::t("В інший блок", "To the other block"))
                                    .clicked()
                                {
                                    moved = Some((in_launcher, i));
                                }
                            });
                        });
                }
            });
        }
        if let Some((from_launcher, i)) = moved {
            if from_launcher {
                let m = launcher.remove(i);
                tray.insert(0, m);
            } else {
                let m = tray.remove(i);
                launcher.push(m);
            }
            changed = true;
        }
        draft.launcher_order = launcher;
        draft.status_order = tray;
    });

    personalize_caption(ui, loc::t("Розмір панелі", "Bar size"));
    personalize_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.colored_label(chrome::text(), loc::t("Висота й значки", "Height and icons"));
            // Applied on release: every step would re-lay out the bar and the work area. The
            // value in flight lives in egui memory (`draft` is rebuilt from the settings).
            let drag_id = Id::new("liteshell-bar-scale-drag");
            let mut value = ui.data(|d| d.get_temp::<f32>(drag_id)).unwrap_or(draft.bar_scale);
            let slider = ui.add(Slider::new(&mut value, 0.75..=1.5).show_value(false));
            if slider.dragged() {
                ui.data_mut(|d| d.insert_temp(drag_id, value));
            }
            if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                ui.data_mut(|d| d.remove::<f32>(drag_id));
                draft.bar_scale = value;
                changed = true;
            }
            ui.label(
                RichText::new(format!("{:.0} DIP", BAR_HEIGHT_BASE_DIP * value))
                    .color(chrome::muted()),
            );
        });
        changed |= ui
            .checkbox(
                &mut draft.bar_island,
                loc::t(
                    "Плаваючий острів (відступ від країв, заокруглення)",
                    "Floating island (off the edges, rounded)",
                ),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.bar_dock,
                loc::t(
                    "Dock: панель завдовжки з вміст, по центру",
                    "Dock: the bar as long as what it holds, centred",
                ),
            )
            .changed();
    });

    personalize_caption(ui, loc::t("Тема панелі", "Bar theme"));
    personalize_card(ui, |ui| {
        ui.label(
            RichText::new(loc::t(
                "Вигляд панелі (кольори, видимість, розмір, розкладка, модулі) — у файл bar-theme.json поруч із налаштуваннями і назад.",
                "The bar's look (colours, visibility, size, layout, modules) to bar-theme.json beside the settings and back.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        let status_id = Id::new("liteshell-bar-theme-status");
        ui.horizontal(|ui| {
            if ui.button(loc::t("Експортувати", "Export")).clicked() {
                let note = match crate::settings::export_bar_theme(&draft) {
                    Ok(path) => format!("{} {}", loc::t("Збережено:", "Saved:"), path.display()),
                    Err(err) => format!("{} {err}", loc::t("Помилка:", "Error:")),
                };
                ui.data_mut(|d| d.insert_temp(status_id, note));
            }
            if ui.button(loc::t("Імпортувати", "Import")).clicked() {
                let note = match crate::settings::import_bar_theme() {
                    Ok(theme) => {
                        theme.apply_to(&mut draft);
                        changed = true;
                        loc::t("Тему застосовано", "Theme applied").to_string()
                    }
                    Err(err) => format!("{} {err}", loc::t("Помилка:", "Error:")),
                };
                ui.data_mut(|d| d.insert_temp(status_id, note));
            }
            if ui.button(loc::t("Теку", "Folder")).clicked() {
                taskbar::open_uri(&crate::logutil::app_dir().to_string_lossy());
            }
        });
        if let Some(note) = ui.data(|d| d.get_temp::<String>(status_id)) {
            ui.label(RichText::new(note).color(chrome::muted()).size(12.0));
        }
    });

    personalize_caption(ui, loc::t("Положення панелі", "Bar position"));
    personalize_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (uk, en, edge) in [
                ("Низ", "Bottom", BarEdge::Bottom),
                ("Верх", "Top", BarEdge::Top),
                ("Ліворуч", "Left", BarEdge::Left),
                ("Праворуч", "Right", BarEdge::Right),
            ] {
                let selected = settings.edge == edge;
                if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                    cmd = BarCmd::SetEdge(edge);
                }
            }
        });
        changed |= ui
            .checkbox(
                &mut draft.auto_hide,
                loc::t("Автоматично приховувати панель", "Automatically hide the taskbar"),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.bar_on_cursor_monitor,
                loc::t(
                    "Панель на моніторі з курсором",
                    "Show taskbar on the monitor with the cursor",
                ),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.show_on_all_displays,
                loc::t(
                    "Показувати панель на всіх дисплеях",
                    "Show my taskbar on all displays",
                ),
            )
            .changed();
        if draft.show_on_all_displays {
            ui.label(
                RichText::new(loc::t("На інших моніторах", "On the other monitors"))
                    .color(chrome::muted())
                    .size(12.0),
            );
            ui.horizontal_wrapped(|ui| {
                use crate::settings::ExtraBarModules as X;
                for (uk, en, mode) in [
                    ("Усі модулі", "All modules", X::All),
                    ("Пуск, програми, годинник", "Start, apps, clock", X::Clock),
                    ("Лише Пуск і програми", "Start and apps only", X::Apps),
                ] {
                    let selected = draft.extra_bar_modules == mode;
                    if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                        draft.extra_bar_modules = mode;
                        changed = true;
                    }
                }
            });
            ui.label(
                RichText::new(loc::t(
                    "Показувати програми панелі на",
                    "Show my taskbar apps on",
                ))
                .color(chrome::muted())
                .size(12.0),
            );
            ui.horizontal_wrapped(|ui| {
                for (uk, en, mode) in [
                    ("Усіх панелях", "All taskbars", TaskbarAppsOn::AllDisplays),
                    (
                        "Головній і там, де відкрито вікно",
                        "Main taskbar and taskbar where window is open",
                        TaskbarAppsOn::MainAndOpen,
                    ),
                    (
                        "Лише там, де відкрито вікно",
                        "Taskbar where window is open",
                        TaskbarAppsOn::OpenOnly,
                    ),
                ] {
                    let selected = draft.taskbar_apps_on == mode;
                    if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                        draft.taskbar_apps_on = mode;
                        changed = true;
                    }
                }
            });
        }
        ui.label(
            RichText::new(loc::t(
                "Спливаючі вікна біля бару: Пуск біля launcher, статус — з протилежного боку.",
                "Popouts follow the bar: Start on the launcher side, status chips on the opposite side.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
    });

    personalize_caption(ui, loc::t("Кнопки програм", "App buttons"));
    personalize_card(ui, |ui| {
        changed |= ui
            .checkbox(
                &mut draft.show_labels,
                loc::t("Підписи відкритих вікон", "Show names on open apps"),
            )
            .changed();
        ui.label(
            RichText::new(loc::t("Позначка відкритого вікна", "Open window mark"))
                .color(chrome::muted())
                .size(12.0),
        );
        ui.horizontal_wrapped(|ui| {
            use crate::settings::TaskIndicator as T;
            for (uk, en, style) in [
                ("Лінія", "Line", T::Line),
                ("Крапка", "Dot", T::Dot),
                ("Фон активного", "Active fill", T::Fill),
            ] {
                let selected = draft.task_indicator == style;
                if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                    draft.task_indicator = style;
                    changed = true;
                }
            }
        });
        ui.label(
            RichText::new(loc::t(
                "Об'єднувати кнопки програм",
                "Combine taskbar buttons",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        ui.horizontal_wrapped(|ui| {
            for (uk, en, mode) in [
                ("Завжди", "Always", CombineButtons::Always),
                (
                    "Коли панель заповнена",
                    "When taskbar is full",
                    CombineButtons::WhenFull,
                ),
                ("Ніколи", "Never", CombineButtons::Never),
            ] {
                let selected = draft.combine_buttons == mode;
                if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                    draft.combine_buttons = mode;
                    changed = true;
                }
            }
        });
    });

    personalize_caption(ui, loc::t("Елементи панелі", "Bar items"));
    personalize_card(ui, |ui| {
        ui.columns(2, |cols| {
            for (col, flag, label) in [
                (0, &mut draft.show_search, loc::t("Пошук", "Search")),
                (
                    0,
                    &mut draft.show_task_view,
                    loc::t("Перегляд завдань", "Task View"),
                ),
                (
                    0,
                    &mut draft.show_desktop,
                    loc::t("Показати робочий стіл", "Show desktop"),
                ),
                (
                    0,
                    &mut draft.show_overflow,
                    loc::t("Приховані піктограми", "Hidden icons"),
                ),
                (
                    0,
                    &mut draft.show_language,
                    loc::t("Мова введення", "Language bar"),
                ),
                (1, &mut draft.show_wifi, "Wi-Fi"),
                (1, &mut draft.show_bluetooth, "Bluetooth"),
                (1, &mut draft.show_volume, loc::t("Гучність", "Volume")),
                (1, &mut draft.show_battery, loc::t("Батарея", "Battery")),
                (0, &mut draft.show_media, loc::t("Медіа (що грає)", "Media (now playing)")),
                (1, &mut draft.show_system, loc::t("ЦП і пам'ять", "CPU and memory")),
                (1, &mut draft.show_recycle, loc::t("Кошик", "Recycle Bin")),
            ] {
                changed |= cols[col].checkbox(flag, label).changed();
            }
        });
    });

    personalize_caption(ui, loc::t("Годинник", "Clock"));
    personalize_card(ui, |ui| {
        changed |= ui
            .checkbox(
                &mut draft.clock_24h,
                loc::t("24-годинний годинник", "24-hour clock"),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.clock_seconds,
                loc::t("Показувати секунди", "Show seconds"),
            )
            .changed();
        changed |= ui
            .checkbox(&mut draft.show_date, loc::t("Показувати дату", "Show date"))
            .changed();
    });

    personalize_caption(ui, loc::t("Система", "System"));
    personalize_card(ui, |ui| {
        changed |= ui
            .checkbox(
                &mut draft.hide_native_taskbar,
                loc::t(
                    "Приховати панель Explorer (режим Cairo)",
                    "Hide Explorer taskbar (Cairo-style overlay)",
                ),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.declutter_shell_hosts,
                "Slim hosts: Widgets / Search UI / ShellHost (B5)",
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.slim_search_indexer,
                loc::t(
                    "Звузити індексатор WSearch (B5.5, потрібні права адміна)",
                    "Slim WSearch indexer (B5.5, admin rights needed)",
                ),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.idle_explorer_factory,
                loc::t(
                    "Закривати забутий Explorer-фон (10 хв без вікон, R3)",
                    "End idle Explorer factory (10 min without windows, R3)",
                ),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.quiet_background_apps,
                loc::t(
                    "Тихі фонові застосунки: Game DVR, Xbox, Phone Link, Skype/Teams (R6)",
                    "Quiet background apps: Game DVR, Xbox, Phone Link, Skype/Teams (R6)",
                ),
            )
            .changed();
    });

    personalize_caption(ui, loc::t("Теки", "Folders"));
    personalize_card(ui, |ui| {
        ui.label(
            RichText::new(loc::t(
                "Теки (і ті, що відкривають інші програми) відкриваються у Файлах LiteShell.",
                "Folders (also those other programs open) open in LiteShell Files.",
            ))
            .color(chrome::text())
            .size(13.0),
        );
        ui.label(
            RichText::new(loc::t(
                "Вимкнено — теки, як раніше, відкриває Explorer.",
                "Off — Explorer opens folders, as before.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
    });

    personalize_caption(ui, loc::t("Знімки екрана", "Screenshots"));
    personalize_card(ui, |ui| {
        ui.label(
            RichText::new(loc::t(
                "PrtSc — вибір: прямокутник, вікно, екран, усі екрани · Alt+PrtSc — активне вікно · \
                 Win+Shift+S / Ctrl+PrtSc — усі екрани · Win+PrtSc — усі екрани у файл",
                "PrtSc — pick a rectangle, window, screen or all screens · Alt+PrtSc — active window · \
                 Win+Shift+S / Ctrl+PrtSc — all screens · Win+PrtSc — all screens to a file",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        changed |= ui
            .checkbox(
                &mut draft.screenshot_save,
                loc::t(
                    "Зберігати кожен знімок у «Знімки екрана» (PNG)",
                    "Save every screenshot to Screenshots (PNG)",
                ),
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut draft.screenshot_notify,
                loc::t("Сповіщення після знімка", "Notify after a screenshot"),
            )
            .changed();
    });

    personalize_caption(ui, loc::t("Автозапуск", "Startup apps"));
    personalize_card(ui, paint_startup_audit);

    personalize_caption(
        ui,
        loc::t("Без Microsoft-акаунта (opt-in)", "No Microsoft account (opt-in)"),
    );
    personalize_card(ui, paint_msa_cut_card);

    if matches!(cmd, BarCmd::None) && changed {
        cmd = BarCmd::ReplaceSettings(draft);
    }
    cmd
}

/// R2: Run / Startup-folder entries with a Task Manager-compatible StartupApproved toggle.
fn paint_startup_audit(ui: &mut egui::Ui) {
    ui.label(
        RichText::new(loc::t(
            "Те саме, що «Автозавантаження» в Диспетчері завдань. Діє з наступного входу.",
            "Same as Task Manager «Startup apps». Takes effect at next sign-in.",
        ))
        .color(chrome::muted())
        .size(12.0),
    );
    let entries = crate::startup_run::entries_cached();
    if entries.is_empty() {
        ui.label(loc::t("Записів немає.", "No entries."));
        return;
    }
    for entry in entries {
        let mut enabled = entry.enabled;
        let label = format!("{}  ·  {}", entry.name, entry.source.label());
        let response = ui
            .checkbox(&mut enabled, label)
            .on_hover_text(entry.command.as_str());
        if response.changed() {
            if let Err(err) = crate::startup_run::set_enabled(&entry, enabled) {
                logutil::info(&format!("startup audit: {err}"));
            }
        }
    }
}

/// R13 «Без Microsoft-акаунта»: two-step confirm → UAC helper; restore from the JSON journal.
fn paint_msa_cut_card(ui: &mut egui::Ui) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static CONFIRM: AtomicBool = AtomicBool::new(false);
    let danger = Color32::from_rgb(0xf2, 0x8b, 0x82);
    ui.label(
        RichText::new(loc::t(
            "Лише для ЛОКАЛЬНОГО облікового запису Windows. Перестануть працювати: вхід у \
             Microsoft Store / Xbox / OneDrive, «Додати обліковий запис Microsoft», Windows Hello \
             для MSA, Phone Link, синхронізація Пошти. Якісні оновлення Windows Update — працюють; \
             оновлення функцій, що вимагають MSA, можуть не пропонуватися. Потрібен UAC.",
            "LOCAL Windows account only. Stops working: Microsoft Store / Xbox / OneDrive sign-in, \
             «Add a Microsoft account», MSA Windows Hello, Phone Link, Mail sync. Windows Update \
             quality updates keep working; MSA-gated feature updates may not be offered. UAC needed.",
        ))
        .color(danger)
        .size(12.0),
    );
    let applied = crate::msa_cut::is_applied();
    let busy = crate::msa_cut::job_busy();
    ui.horizontal_wrapped(|ui| {
        for (name, start) in crate::msa_cut::states_cached() {
            let state = start.map_or("—", crate::msa_cut::start_type_label);
            ui.label(
                RichText::new(format!("{name}: {state}"))
                    .color(chrome::muted())
                    .size(11.0),
            );
        }
    });
    ui.horizontal(|ui| {
        if applied {
            ui.label(loc::t("Застосовано.", "Applied."));
            if ui
                .add_enabled(
                    !busy,
                    Button::new(loc::t("Повернути служби", "Restore services")),
                )
                .clicked()
            {
                crate::msa_cut::spawn_job(false, ui.ctx().clone());
            }
        } else if CONFIRM.load(Ordering::Relaxed) {
            if ui
                .add_enabled(
                    !busy,
                    Button::new(
                        RichText::new(loc::t(
                            "Так, від’єднати (UAC)",
                            "Yes, detach (UAC)",
                        ))
                        .color(danger),
                    ),
                )
                .clicked()
            {
                CONFIRM.store(false, Ordering::Relaxed);
                crate::msa_cut::spawn_job(true, ui.ctx().clone());
            }
            if ui.button(loc::t("Скасувати", "Cancel")).clicked() {
                CONFIRM.store(false, Ordering::Relaxed);
            }
        } else if ui
            .add_enabled(
                !busy,
                Button::new(loc::t(
                    "Без Microsoft-акаунта…",
                    "No Microsoft account…",
                )),
            )
            .clicked()
        {
            CONFIRM.store(true, Ordering::Relaxed);
        }
    });
    if busy {
        ui.label(loc::t("Виконується…", "Working…"));
    } else if let Some(status) = crate::msa_cut::job_status() {
        ui.label(RichText::new(status).color(chrome::muted()).size(12.0));
    }
}

/// Control Panel hub — floating window: LiteShell pages and classic applets by category.
/// A hub row: one of `cpl.rs`, or one the user added (`cpl_layout.rs`).
#[derive(Clone)]
enum CplRow {
    Builtin(&'static cpl::CplItem),
    Custom(crate::cpl_layout::CustomItem),
}

impl CplRow {
    fn key(&self) -> String {
        match self {
            CplRow::Builtin(item) => crate::cpl_layout::key_builtin(item.canonical),
            CplRow::Custom(item) => crate::cpl_layout::key_custom(item),
        }
    }

    fn title(&self) -> String {
        match self {
            CplRow::Builtin(item) => item.title().to_string(),
            CplRow::Custom(item) => item.name.clone(),
        }
    }

    fn open(&self) -> BarCmd {
        match self {
            CplRow::Builtin(item) => BarCmd::LaunchCplAction(item.action()),
            CplRow::Custom(item) => BarCmd::CplOpenCustom(item.target.clone()),
        }
    }
}

/// The Control Panel hub, arranged by the user (`cpl_layout.json`): search, favourites on
/// top, the categories, their own rows, the hidden ones on request; list or grid. Right
/// click on a row: pin / move / hide / remove.
fn paint_cpl_panel(ui: &mut egui::Ui) -> BarCmd {
    use crate::cpl_layout::{self, CplView, CustomItem};
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Панель керування", "Control Panel")) {
        FloatingHeader::Close => cmd = BarCmd::CplClose,
        FloatingHeader::Drag => cmd = BarCmd::CplDrag,
        FloatingHeader::None => {}
    }
    let layout = cpl_layout::get();
    let query_id = Id::new("liteshell-cpl-query");
    let adding_id = Id::new("liteshell-cpl-adding");
    let new_name_id = Id::new("liteshell-cpl-new-name");
    let new_target_id = Id::new("liteshell-cpl-new-target");
    let mut query = ui.data(|d| d.get_temp::<String>(query_id)).unwrap_or_default();
    let mut adding = ui.data(|d| d.get_temp::<bool>(adding_id)).unwrap_or(false);
    ui.horizontal(|ui| {
        let search = ui.add(
            egui::TextEdit::singleline(&mut query)
                .min_size(Vec2::new(0.0, 28.0))
                .vertical_align(Align::Center)
                .hint_text(loc::t("Пошук у панелі", "Search the panel"))
                .desired_width((ui.available_width() - 260.0).max(120.0)),
        );
        let search = text_edit_menu(search, &mut query);
        if search.changed() {
            ui.data_mut(|d| d.insert_temp(query_id, query.clone()));
        }
        for (uk, en, view) in [("Список", "List", CplView::List), ("Сітка", "Grid", CplView::Grid)] {
            let selected = layout.view == view;
            if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                cpl_layout::update(|l| l.view = view);
            }
        }
        if chrome_pill(ui, loc::t("+ Свій пункт", "+ Own item"), adding).clicked() {
            adding = !adding;
            ui.data_mut(|d| d.insert_temp(adding_id, adding));
        }
    });
    if adding {
        let mut name = ui.data(|d| d.get_temp::<String>(new_name_id)).unwrap_or_default();
        let mut target = ui.data(|d| d.get_temp::<String>(new_target_id)).unwrap_or_default();
        personalize_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(loc::t("Назва", "Name"));
                let field = ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0));
                text_edit_menu(field, &mut name);
                ui.label(loc::t("Що відкрити", "Opens"));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut target)
                        .hint_text("C:\\…\\app.exe · ms-settings:… · shell:…")
                        .desired_width((ui.available_width() - 90.0).max(120.0)),
                );
                text_edit_menu(field, &mut target);
            });
            ui.horizontal(|ui| {
                let ready = !name.trim().is_empty() && !target.trim().is_empty();
                if ui.add_enabled(ready, Button::new(loc::t("Додати", "Add"))).clicked() {
                    let item = CustomItem { name: name.trim().into(), target: target.trim().into() };
                    cpl_layout::update(|l| {
                        if !l.custom.iter().any(|c| c.target == item.target) {
                            l.custom.push(item);
                        }
                    });
                    name.clear();
                    target.clear();
                    adding = false;
                }
                if ui.button(loc::t("Скасувати", "Cancel")).clicked() {
                    adding = false;
                }
            });
        });
        ui.data_mut(|d| {
            d.insert_temp(new_name_id, name);
            d.insert_temp(new_target_id, target);
            d.insert_temp(adding_id, adding);
        });
    }

    let mut rows: Vec<(CplRow, &'static str)> = cpl::items()
        .iter()
        .map(|item| (CplRow::Builtin(item), item.category()))
        .collect();
    let own_category = loc::t("Мої пункти", "My items");
    rows.extend(layout.custom.iter().map(|c| (CplRow::Custom(c.clone()), own_category)));

    let mut change: Option<Box<dyn FnOnce(&mut cpl_layout::CplLayout)>> = None;
    let mut paint_rows = |ui: &mut egui::Ui, list: &[CplRow], cmd: &mut BarCmd| {
        let grid = layout.view == CplView::Grid;
        let mut row_ui = |ui: &mut egui::Ui, row: &CplRow| {
            let key = row.key();
            let favorite = layout.is_favorite(&key);
            let hidden = layout.is_hidden(&key);
            let label = if favorite { format!("★  {}", row.title()) } else { row.title() };
            let text = RichText::new(label).color(if hidden { chrome::muted() } else { chrome::text() });
            let size = if grid { Vec2::new(168.0, 52.0) } else { Vec2::new(ui.available_width(), 30.0) };
            let button = Button::new(text)
                .fill(chrome::elevated())
                .corner_radius(chrome::row_rounding())
                .sense(Sense::click())
                .min_size(size)
                .wrap_mode(egui::TextWrapMode::Truncate);
            // A list row as before (`min_size` across the width); a grid tile at its size.
            let response = if grid { ui.add_sized(size, button) } else { ui.add(button) };
            if response.clicked() {
                *cmd = row.open();
            }
            response.context_menu(|ui| {
                let pin = if favorite {
                    loc::t("Прибрати з обраного", "Unpin from favourites")
                } else {
                    loc::t("Закріпити в обраному", "Pin to favourites")
                };
                if ui.button(pin).clicked() {
                    let key = key.clone();
                    change = Some(Box::new(move |l| l.toggle_favorite(&key)));
                    ui.close();
                }
                if favorite {
                    if ui.button(loc::t("Вище", "Move up")).clicked() {
                        let key = key.clone();
                        change = Some(Box::new(move |l| l.move_favorite(&key, -1)));
                        ui.close();
                    }
                    if ui.button(loc::t("Нижче", "Move down")).clicked() {
                        let key = key.clone();
                        change = Some(Box::new(move |l| l.move_favorite(&key, 1)));
                        ui.close();
                    }
                }
                let hide = if hidden { loc::t("Показати", "Show") } else { loc::t("Приховати", "Hide") };
                if ui.button(hide).clicked() {
                    let key = key.clone();
                    change = Some(Box::new(move |l| l.toggle_hidden(&key)));
                    ui.close();
                }
                if matches!(row, CplRow::Custom(_)) && ui.button(loc::t("Видалити", "Remove")).clicked() {
                    let key = key.clone();
                    change = Some(Box::new(move |l| l.remove_custom(&key)));
                    ui.close();
                }
            });
        };
        if grid {
            ui.horizontal_wrapped(|ui| {
                for row in list {
                    row_ui(ui, row);
                }
            });
        } else {
            for row in list {
                row_ui(ui, row);
            }
        }
    };

    egui::ScrollArea::vertical()
        .id_salt("liteshell-cpl")
        .max_height(ui.available_height())
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let visible = |row: &CplRow| layout.show_hidden || !layout.is_hidden(&row.key());
            if !query.trim().is_empty() {
                // Search: one list, best match first (the same ranking as Start).
                let mut hits: Vec<(u32, CplRow)> = rows
                    .iter()
                    .filter(|(row, _)| visible(row))
                    .filter_map(|(row, _)| crate::launcher::score(&row.title(), &query).map(|s| (s, row.clone())))
                    .collect();
                hits.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
                let list: Vec<CplRow> = hits.into_iter().map(|(_, row)| row).collect();
                if list.is_empty() {
                    ui.label(RichText::new(loc::t("Нічого не знайдено", "Nothing found")).color(chrome::muted()));
                }
                paint_rows(ui, &list, &mut cmd);
                return;
            }
            let favorites: Vec<CplRow> = layout
                .favorites
                .iter()
                .filter_map(|key| rows.iter().find(|(row, _)| &row.key() == key).map(|(row, _)| row.clone()))
                .collect();
            if !favorites.is_empty() {
                personalize_caption(ui, loc::t("Обране", "Favourites"));
                paint_rows(ui, &favorites, &mut cmd);
            }
            let mut categories: Vec<&'static str> = cpl::categories();
            if !layout.custom.is_empty() {
                categories.push(own_category);
            }
            for category in categories {
                let list: Vec<CplRow> = rows
                    .iter()
                    .filter(|(row, c)| {
                        *c == category && !layout.is_favorite(&row.key()) && !layout.is_hidden(&row.key())
                    })
                    .map(|(row, _)| row.clone())
                    .collect();
                if list.is_empty() {
                    continue;
                }
                personalize_caption(ui, category);
                paint_rows(ui, &list, &mut cmd);
            }
            let hidden: Vec<CplRow> = rows
                .iter()
                .filter(|(row, _)| layout.is_hidden(&row.key()))
                .map(|(row, _)| row.clone())
                .collect();
            if !hidden.is_empty() {
                ui.add_space(6.0);
                let label = if layout.show_hidden {
                    format!("{} ({})", loc::t("Сховати приховані", "Collapse hidden"), hidden.len())
                } else {
                    format!("{} ({})", loc::t("Показати приховані", "Show hidden"), hidden.len())
                };
                if ui.add(Button::new(label).frame(false)).clicked() {
                    cpl_layout::update(|l| l.show_hidden = !l.show_hidden);
                }
                if layout.show_hidden {
                    personalize_caption(ui, loc::t("Приховані", "Hidden"));
                    paint_rows(ui, &hidden, &mut cmd);
                }
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(loc::t(
                    "ПКМ по пункту — обране, порядок, приховати. Налаштування — у cpl_layout.json.",
                    "Right-click an item — favourites, order, hide. Saved in cpl_layout.json.",
                ))
                .color(chrome::muted())
                .size(12.0),
            );
        });
    if let Some(change) = change {
        cpl_layout::update(change);
    }
    cmd
}

/// Solid background presets: chrome darks first, then the Google palette.
const PERSONALIZE_SWATCHES: [[u8; 3]; 12] = [
    [0x20, 0x21, 0x24],
    [0x00, 0x00, 0x00],
    [0x18, 0x20, 0x20],
    [0x3c, 0x40, 0x43],
    [0x17, 0x4e, 0xa6],
    [0x1a, 0x73, 0xe8],
    [0x12, 0x9e, 0xaf],
    [0x18, 0x80, 0x38],
    [0xe3, 0x74, 0x00],
    [0xc5, 0x22, 0x1f],
    [0x8e, 0x24, 0xaa],
    [0xe8, 0xea, 0xed],
];
/// Bar edge highlight presets: Google Blue (chrome accent) first.
const EDGE_ACCENT_SWATCHES: [[u8; 3]; 8] = [
    [0x8a, 0xb4, 0xf8],
    [0x1a, 0x73, 0xe8],
    [0x12, 0x9e, 0xaf],
    [0x34, 0xa8, 0x53],
    [0xfb, 0xbc, 0x04],
    [0xe3, 0x74, 0x00],
    [0xea, 0x43, 0x35],
    [0xc5, 0x8a, 0xf9],
];
const PERSONALIZE_SWATCH_DIP: f32 = 28.0;
/// Close (X) in Segoe MDL2 / Fluent.
const GLYPH_CLOSE: &str = "\u{E711}";
/// The folder tree's chevrons (Segoe Fluent / MDL2: ChevronRight, ChevronDown).
const GLYPH_TREE_SHUT: &str = "\u{E76C}";
const GLYPH_TREE_OPEN: &str = "\u{E70D}";

/// Rounded choice chip: accent fill when selected, shelf-dark otherwise.
fn chrome_pill(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    chrome_pill_on(ui, label, selected, chrome::panel())
}

/// `chrome_pill` with its resting fill given — for chips that sit on the panel itself.
fn chrome_pill_on(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    idle: Color32,
) -> egui::Response {
    let (fill, text) = if selected {
        (chrome::selected(), chrome::panel())
    } else {
        (idle, chrome::text())
    };
    ui.add(
        Button::new(RichText::new(label).color(text))
            .fill(fill)
            .corner_radius(chrome::pill_rounding())
            .sense(Sense::click()),
    )
}

/// Muted section caption above a card.
fn personalize_caption(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).color(chrome::muted()).size(12.0));
}

/// Elevated rounded block; widgets inside sit on the shelf-dark fill.
fn personalize_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(chrome::elevated())
        .corner_radius(chrome::row_rounding())
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let widgets = &mut ui.visuals_mut().widgets;
            widgets.inactive.bg_fill = chrome::panel();
            widgets.inactive.weak_bg_fill = chrome::panel();
            add(ui);
        });
}

fn personalize_swatch(ui: &mut egui::Ui, rgb: [u8; 3], current: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::splat(PERSONALIZE_SWATCH_DIP), Sense::click());
    let inner = rect.shrink(2.0);
    ui.painter()
        .rect_filled(inner, 8.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
    let ring = if current {
        Some(Stroke::new(2.0_f32, chrome::accent()))
    } else if response.hovered() {
        Some(Stroke::new(1.0_f32, chrome::text()))
    } else {
        None
    };
    if let Some(ring) = ring {
        ui.painter()
            .rect_stroke(inner, 8.0, ring, egui::StrokeKind::Outside);
    }
    response.on_hover_text(format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]))
}

enum FloatingHeader {
    None,
    Close,
    Drag,
}

/// Close (X) hit target, centred in the close zone of the title bar.
const FLOATING_CLOSE_DIP: f32 = 32.0;
/// egui temp data of a window the user sizes: its HWND (`floating_header` adds minimise /
/// maximise for it).
const APP_HWND_KEY: &str = "liteshell-app-hwnd";
const GLYPH_MINIMIZE: &str = "\u{E921}";
const GLYPH_MAXIMIZE: &str = "\u{E922}";
const GLYPH_RESTORE: &str = "\u{E923}";
/// Gap between the title bar and the window content.
const FLOATING_HEADER_GAP_DIP: f32 = 4.0;

/// Title bar of a floating window (I1 / K1 / M1): a filled strip across the whole window
/// width, flush with its top edge. The system moves the window by all of it but the close
/// (X) zone on the right (`WM_NCHITTEST` → `HTCAPTION`, see `free_popout_hit`); the egui
/// grip under it only serves a window that is not hit-tested.
/// The shell's own app windows (by class title) and the name they show in the taskbar and
/// Alt+Tab. These are normal windows — never always-on-top, a button on the bar — like Files.
fn app_window_title(class_title: &str) -> Option<&'static str> {
    Some(match class_title {
        "LiteShellControlPanel" => loc::t("Панель керування", "Control Panel"),
        "LiteShellPersonalize" => loc::t("Персоналізація", "Personalization"),
        "LiteShellDisplay" => loc::t("Дисплей", "Display"),
        "LiteShellUpdate" => loc::t("Оновлення Windows", "Windows Update"),
        "LiteShellSysPage" => loc::t("Панель керування", "Control Panel"),
        _ => return None,
    })
}

/// LiteShell's own icon (`page_icons.rs`) of a shell app window.
fn app_window_icon(class_title: &str) -> Option<crate::page_icons::PageIcon> {
    use crate::page_icons::PageIcon;
    Some(match class_title {
        "LiteShellControlPanel" | "LiteShellSysPage" => PageIcon::ControlPanel,
        "LiteShellPersonalize" => PageIcon::Personalize,
        "LiteShellDisplay" => PageIcon::Display,
        "LiteShellUpdate" => PageIcon::Update,
        _ => return None,
    })
}

thread_local! {
    /// A page painted inside the Control Panel window: the window has the title bar already.
    static EMBEDDED_PAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Paint a page with no title bar of its own (`floating_header` is a no-op meanwhile).
fn paint_embedded<R>(paint: impl FnOnce() -> R) -> R {
    EMBEDDED_PAGE.with(|e| e.set(true));
    let out = paint();
    EMBEDDED_PAGE.with(|e| e.set(false));
    out
}

fn floating_header(ui: &mut egui::Ui, title: &str) -> FloatingHeader {
    if EMBEDDED_PAGE.with(std::cell::Cell::get) {
        return FloatingHeader::None;
    }
    let window = ui.ctx().screen_rect();
    let (strip, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), popout_geom::CAPTION_DIP),
        Sense::hover(),
    );
    let bar = Rect::from_min_max(
        Pos2::new(window.left(), strip.top()),
        Pos2::new(window.right(), strip.bottom()),
    );
    let zone = popout_geom::CLOSE_ZONE_DIP;
    let close_zone = bar.right() - zone;
    let button_at = |k: f32| {
        Rect::from_center_size(
            Pos2::new(bar.right() - zone * (k + 0.5), bar.center().y),
            Vec2::splat(FLOATING_CLOSE_DIP),
        )
    };
    let close_rect = button_at(0.0);
    // A window the user sizes: maximise and minimise left of close (the system presses
    // them — `HTMAXBUTTON` / `HTMINBUTTON`, see `frameless_wnd_proc`).
    let app_hwnd: Option<isize> = ui.ctx().data(|d| d.get_temp(Id::new(APP_HWND_KEY)));
    let zoomed = app_hwnd.is_some_and(|hwnd| {
        unsafe { windows::Win32::UI::WindowsAndMessaging::IsZoomed(HWND(hwnd as *mut c_void)) }.as_bool()
    });
    let buttons_left = if app_hwnd.is_some() { bar.right() - 3.0 * zone } else { close_zone };
    let grip_rect = Rect::from_min_max(bar.min, Pos2::new(buttons_left, bar.bottom()));

    // The bar spans the panel margins — outside the clip the content is held to.
    let clip = ui.clip_rect();
    ui.set_clip_rect(clip.union(bar));
    // Top corners as DWM rounds the window (a transparent window shows them).
    let round = if zoomed { 0 } else { chrome::RADIUS_DWM };
    let top = egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 };
    ui.painter().rect_filled(bar, top, chrome::caption());
    let grip = ui.interact(
        grip_rect,
        ui.id().with("floating-header-grip"),
        Sense::drag(),
    );
    let close = ui
        .interact(
            close_rect,
            ui.id().with("floating-header-close"),
            Sense::click(),
        )
        .on_hover_text(loc::t("Закрити", "Close"));

    ui.painter().with_clip_rect(grip_rect).text(
        Pos2::new(strip.left(), bar.center().y),
        egui::Align2::LEFT_CENTER,
        title,
        FontId::proportional(16.0),
        chrome::text(),
    );
    if close.hovered() || close.is_pointer_button_down_on() {
        let fill = if close.is_pointer_button_down_on() {
            chrome::hover()
        } else {
            chrome::elevated()
        };
        ui.painter()
            .rect_filled(close_rect, chrome::row_rounding(), fill);
    }
    ui.painter().text(
        close_rect.center(),
        egui::Align2::CENTER_CENTER,
        GLYPH_CLOSE,
        FontId::new(12.0, chrome::glyph_family()),
        chrome::text(),
    );
    if let Some(hwnd) = app_hwnd {
        let hot = caption_hot(hwnd);
        let max_glyph = if zoomed { GLYPH_RESTORE } else { GLYPH_MAXIMIZE };
        for (k, glyph, hit) in [(1.0, max_glyph, HTMAXBUTTON), (2.0, GLYPH_MINIMIZE, HTMINBUTTON)] {
            let rect = button_at(k);
            if hot == hit {
                ui.painter().rect_filled(rect, chrome::row_rounding(), chrome::elevated());
            }
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                glyph,
                FontId::new(12.0, chrome::glyph_family()),
                chrome::text(),
            );
        }
    }
    ui.set_clip_rect(clip);
    ui.add_space(FLOATING_HEADER_GAP_DIP);

    if close.clicked() {
        FloatingHeader::Close
    } else if grip.drag_started_by(egui::PointerButton::Primary) {
        FloatingHeader::Drag
    } else {
        FloatingHeader::None
    }
}

/// Height left for the scrolling body of a content-fitted floating window `window_dip`
/// tall: below the title bar, and never more than the monitor shows (small screens scroll,
/// not clip). From the monitor, not the window — the window is fitted to this content.
fn floating_body_height(ui: &egui::Ui, window_dip: f32) -> f32 {
    /// Room kept for the bar.
    const BAR_ROOM_DIP: f32 = 64.0;
    let monitor_h = ui
        .ctx()
        .input(|i| i.viewport().monitor_size)
        .map_or(window_dip, |size| size.y - BAR_ROOM_DIP);
    window_dip.min(monitor_h)
        - popout_geom::CAPTION_DIP
        - FLOATING_HEADER_GAP_DIP
        - ui.spacing().item_spacing.y
        - f32::from(chrome::PAD_PANEL)
}

fn run_history_path() -> PathBuf {
    logutil::app_dir().join("run-history.json")
}

fn load_run_history() -> Vec<String> {
    let Ok(bytes) = std::fs::read(run_history_path()) else {
        return Vec::new();
    };
    let mut list = serde_json::from_slice::<Vec<String>>(&bytes).unwrap_or_default();
    list.truncate(RUN_HISTORY_MAX);
    list
}

fn save_run_history(list: &[String]) {
    if cfg!(test) {
        return;
    }
    match serde_json::to_string_pretty(list) {
        Ok(json) => {
            if let Err(err) = std::fs::write(run_history_path(), json) {
                logutil::info(&format!("run-history.json write: {err}"));
            }
        }
        Err(err) => logutil::info(&format!("run-history.json encode: {err}")),
    }
}

/// Alt+Tab — the current desk's windows as a grid of tiles centred on the overlay; the
/// tiles shrink as their number grows. `previews` gets `(hwnd, rect)` of every tile's
/// preview area: DWM draws the live thumbnail there, over what is painted here.
fn paint_switcher_panel(
    ui: &mut egui::Ui,
    entries: &[switcher::SwitcherEntry],
    selected: usize,
    previews: &mut Vec<(isize, Rect)>,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    previews.clear();
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let gap = switcher::GRID_GAP_DIP;
    let (cols, rows, tile) = switcher::fit_grid(entries.len(), (area.width(), area.height()));
    let cols = cols.max(1);
    let tile = Vec2::new(tile.0, tile.1);
    let grid_h = rows as f32 * tile.y + gap * rows.saturating_sub(1) as f32;
    let top = (area.center().y - grid_h / 2.0).max(area.top());
    for (i, entry) in entries.iter().enumerate() {
        let row = i / cols;
        // A short last row is centred like the full ones.
        let in_row = if row + 1 == rows {
            entries.len() - row * cols
        } else {
            cols
        };
        let row_w = in_row as f32 * tile.x + gap * in_row.saturating_sub(1) as f32;
        let rect = Rect::from_min_size(
            Pos2::new(
                area.center().x - row_w / 2.0 + (i % cols) as f32 * (tile.x + gap),
                top + row as f32 * (tile.y + gap),
            ),
            tile,
        );
        let (clicked, preview) = paint_switcher_tile(ui, rect, i, entry, i == selected);
        if clicked {
            cmd = BarCmd::SwitcherPick(i);
        }
        // More windows than the overlay holds: no thumbnail outside it.
        if area.contains_rect(preview) {
            previews.push((entry.hwnd, preview));
        }
    }
    cmd
}

/// One switcher tile at `rect`: `(clicked, preview area)`. The title sits under the preview.
fn paint_switcher_tile(
    ui: &mut egui::Ui,
    rect: Rect,
    index: usize,
    entry: &switcher::SwitcherEntry,
    selected: bool,
) -> (bool, Rect) {
    const PAD: f32 = 6.0;
    let response = ui.interact(
        rect,
        ui.id().with(("liteshell-switcher-tile", index)),
        Sense::click(),
    );
    let fill = if selected || response.hovered() {
        chrome::elevated()
    } else {
        chrome::panel()
    };
    let stroke = if selected {
        egui::Stroke::new(2.5_f32, chrome::COLOR_SELECTED)
    } else {
        egui::Stroke::new(1.0_f32, chrome::muted())
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        chrome::pill_rounding(),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let preview = Rect::from_min_max(
        rect.min + Vec2::splat(PAD),
        Pos2::new(rect.right() - PAD, rect.bottom() - switcher::TILE_TITLE_DIP),
    );
    // Shows only when DWM has no thumbnail for the window.
    let exe = std::path::Path::new(&entry.exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let exe = truncated_galley(painter, exe, 13.0, chrome::muted(), preview.width());
    painter.galley(preview.center() - exe.size() / 2.0, exe, chrome::muted());
    let title = truncated_galley(
        painter,
        &entry.title,
        13.0,
        chrome::text(),
        rect.width() - PAD * 2.0,
    );
    let strip = Rect::from_min_max(Pos2::new(rect.left(), preview.bottom()), rect.max);
    painter.galley(strip.center() - title.size() / 2.0, title, chrome::text());
    (response.clicked(), preview)
}

/// `text` on one line, cut with an ellipsis at `width`.
fn truncated_galley(
    painter: &egui::Painter,
    text: &str,
    size: f32,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    painter.layout_job(job)
}

/// Win+Tab — a floating window with one column per desk: the header or the empty part of
/// a column switches to the desk, a tile activates its window; a tile dragged onto another
/// column moves its window to that desk.
fn paint_desks_overview(
    ui: &mut egui::Ui,
    desks: &[Vec<switcher::SwitcherEntry>],
    current: usize,
) -> BarCmd {
    const GAP: f32 = 8.0;
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Робочі столи", "Desks")) {
        FloatingHeader::Close => cmd = BarCmd::DesksClose,
        FloatingHeader::Drag => cmd = BarCmd::DesksDrag,
        FloatingHeader::None => {}
    }
    let body_h = floating_body_height(ui, DESKS_OVERVIEW_HEIGHT_DIP);
    let (outer, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), body_h), Sense::hover());
    // Columns sit inset by the hover pad so the header button's expansion + stroke and the
    // column fill stay inside the popout client (the window edge clips anything past it).
    let body = outer.shrink(BAR_HOVER_OUTLINE_PAD);
    let count = desks.len().max(1) as f32;
    let col_w = ((body.width() - GAP * (count - 1.0)) / count).max(120.0);
    let column_of = |desk: usize| {
        Rect::from_min_size(
            Pos2::new(body.left() + desk as f32 * (col_w + GAP), body.top()),
            Vec2::new(col_w, body.height()),
        )
    };
    // The tile being dragged: (window, its desk, its title for the ghost).
    let drag_id = ui.id().with("liteshell-desk-drag");
    let mut dragging: Option<(isize, usize, String)> = ui.ctx().data(|d| d.get_temp(drag_id));
    let pointer = ui.ctx().pointer_latest_pos();
    let drop_desk = |pointer: Option<Pos2>| {
        pointer.and_then(|p| (0..desks.len()).find(|&d| column_of(d).contains(p)))
    };
    for (desk, entries) in desks.iter().enumerate() {
        let column = column_of(desk);
        // Under the header and the tiles: they take their own clicks, the rest of the
        // column is the desk's.
        let background = ui.interact(
            column,
            ui.id().with(("liteshell-desk-column", desk)),
            Sense::click(),
        );
        if background.hovered() {
            ui.painter().rect_filled(
                column,
                chrome::pill_rounding(),
                chrome::elevated().gamma_multiply(0.5),
            );
        }
        if background.clicked() {
            cmd = BarCmd::DesksSwitch(desk);
        }
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(column)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                // Room for the header button's hover expansion + stroke (same pad as the
                // bar bands); GAP between columns is wider, so neighbours never overlap.
                // `outer` = `body` + the pad, so the expanded clip stays inside the client.
                ui.set_clip_rect(column.expand(BAR_HOVER_OUTLINE_PAD).intersect(ui.clip_rect()));
                let head = RichText::new(format!("{} {}", loc::t("Стіл", "Desk"), desk + 1))
                    .color(chrome::text())
                    .size(15.0)
                    .strong();
                let mut button = egui::Button::new(head)
                    .fill(chrome::elevated())
                    .min_size(Vec2::new(col_w, 30.0));
                if desk == current {
                    button = button.stroke(egui::Stroke::new(2.0_f32, chrome::COLOR_SELECTED));
                }
                if ui.add(button).clicked() {
                    cmd = BarCmd::DesksSwitch(desk);
                }
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt(("liteshell-desk", desk))
                    .show(ui, |ui| {
                        for entry in entries {
                            let size = Vec2::new(ui.available_width(), 44.0);
                            let tile = paint_window_tile(ui, entry, false, size);
                            if tile.clicked() {
                                cmd = BarCmd::DesksActivate {
                                    desk,
                                    hwnd: entry.hwnd,
                                };
                            }
                            if tile.drag_started() {
                                dragging = Some((entry.hwnd, desk, entry.title.clone()));
                            }
                            ui.add_space(4.0);
                        }
                    });
            },
        );
    }
    if let Some((hwnd, from, title)) = dragging.clone() {
        let target = drop_desk(pointer).filter(|&d| d != from);
        if let Some(desk) = target {
            ui.painter().rect_stroke(
                column_of(desk),
                chrome::pill_rounding(),
                egui::Stroke::new(2.0_f32, chrome::accent()),
                egui::StrokeKind::Inside,
            );
        }
        if ui.input(|i| i.pointer.any_released() || !i.pointer.any_down()) {
            dragging = None;
            if let Some(desk) = target {
                cmd = BarCmd::DesksMove { hwnd, desk };
            }
        } else if let Some(at) = pointer {
            // The ghost of the tile under the cursor, over everything in the window.
            let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, drag_id));
            let ghost = Rect::from_center_size(at, Vec2::new((col_w - 16.0).max(80.0), 40.0));
            painter.rect(
                ghost,
                chrome::pill_rounding(),
                chrome::elevated().gamma_multiply(0.92),
                egui::Stroke::new(1.0_f32, chrome::accent()),
                egui::StrokeKind::Inside,
            );
            let text = truncated_galley(&painter, &title, 13.0, chrome::text(), ghost.width() - 16.0);
            painter.galley(ghost.left_center() + Vec2::new(8.0, -text.size().y / 2.0), text, chrome::text());
            ui.ctx().request_repaint();
        }
    }
    ui.ctx().data_mut(|d| match dragging {
        Some(drag) => d.insert_temp(drag_id, drag),
        None => d.remove::<(isize, usize, String)>(drag_id),
    });
    cmd
}

/// A titled tile: clicked to activate, dragged to move to another desk.
fn paint_window_tile(
    ui: &mut egui::Ui,
    entry: &switcher::SwitcherEntry,
    selected: bool,
    size: Vec2,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let fill = if response.hovered() {
        chrome::elevated()
    } else {
        chrome::panel()
    };
    let stroke = if selected {
        egui::Stroke::new(2.5_f32, chrome::COLOR_SELECTED)
    } else {
        egui::Stroke::new(1.0_f32, chrome::muted())
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        chrome::pill_rounding(),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    let exe = std::path::Path::new(&entry.exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let text_w = rect.width() - 16.0;
    let exe = truncated_galley(painter, exe, 11.0, chrome::muted(), text_w);
    painter.galley(rect.left_top() + Vec2::new(8.0, 6.0), exe, chrome::muted());
    let title = truncated_galley(painter, &entry.title, 13.0, chrome::text(), text_w);
    painter.galley(
        rect.left_bottom() + Vec2::new(8.0, -6.0 - title.size().y),
        title,
        chrome::text(),
    );
    response
}

/// A text field's menu was just tracked: its click is not a click away from the flyout.
static TEXT_MENU_CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// When (`GetTickCount64`) a text field's menu closed: mouse buttons right after go nowhere.
static TEXT_MENU_CLOSED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn text_menu_just_closed() -> bool {
    let at = TEXT_MENU_CLOSED_AT.load(std::sync::atomic::Ordering::Relaxed);
    at != 0 && unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }.saturating_sub(at) < 400
}

/// The text in the system clipboard, if any.
fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok().filter(|t| !t.is_empty())
}

/// A text field's right-click menu as in Windows: Cut / Copy / Paste / Select all — the
/// system's own popup menu (an egui one is clipped by small windows such as Win+R). Marks
/// `response` changed when the text changed, so the field's own `changed()` code runs.
pub(crate) fn text_edit_menu(mut response: egui::Response, text: &mut String) -> egui::Response {
    use egui::text::{CCursor, CCursorRange};
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    };
    let ctx = response.ctx.clone();
    let id = response.id;
    // The right press itself moves the caret: the selection to act on is the one before it.
    let kept_id = id.with("selection-before-menu");
    let right = ctx.input(|i| i.pointer.secondary_down() || i.pointer.secondary_released());
    if !right {
        let range = egui::TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range());
        ctx.data_mut(|d| match range {
            Some(range) => d.insert_temp(kept_id, range),
            None => d.remove::<CCursorRange>(kept_id),
        });
    } else if response.hovered() || response.has_focus() {
        // ...and put back, so the selection stays visible while the menu is open.
        if let (Some(kept), Some(mut state)) =
            (ctx.data(|d| d.get_temp::<CCursorRange>(kept_id)), egui::TextEdit::load_state(&ctx, id))
        {
            if state.cursor.char_range() != Some(kept) {
                state.cursor.set_char_range(Some(kept));
                state.store(&ctx, id);
                ctx.request_repaint();
            }
        }
    }
    // The menu blocks the frame: it opens two frames after the click, once the restored
    // selection is on screen.
    let pending_id = id.with("menu-pending");
    if response.secondary_clicked() {
        ctx.data_mut(|d| d.insert_temp(pending_id, 2u8));
        ctx.request_repaint();
        return response;
    }
    match ctx.data(|d| d.get_temp::<u8>(pending_id)) {
        Some(n) if n > 1 => {
            ctx.data_mut(|d| d.insert_temp(pending_id, n - 1));
            ctx.request_repaint();
            return response;
        }
        Some(_) => ctx.data_mut(|d| d.remove::<u8>(pending_id)),
        None => return response,
    }
    let mut state = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
    let chars = text.chars().count();
    let [from, to] = ctx
        .data(|d| d.get_temp::<CCursorRange>(kept_id))
        .or(state.cursor.char_range())
        .map_or([CCursor::new(chars); 2], |r| r.sorted_cursors());
    let [from, to] = [from, to].map(|c| CCursor::new(c.index.min(chars)));
    let byte = |c: CCursor| text.char_indices().nth(c.index).map_or(text.len(), |(i, _)| i);
    let (a, b) = (byte(from), byte(to));
    let paste = clipboard_text();
    const CUT: usize = 1;
    const COPY: usize = 2;
    const PASTE: usize = 3;
    const ALL: usize = 4;
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return response;
        };
        let items = [
            (CUT, "Вирізати\tCtrl+X", "Cut\tCtrl+X", a < b),
            (COPY, "Копіювати\tCtrl+C", "Copy\tCtrl+C", a < b),
            (PASTE, "Вставити\tCtrl+V", "Paste\tCtrl+V", paste.is_some()),
            (0, "", "", false),
            (ALL, "Виділити все\tCtrl+A", "Select all\tCtrl+A", chars > 0),
        ];
        for (cmd, uk, en, enabled) in items {
            if cmd == 0 {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                continue;
            }
            let label = loc::wide(uk, en);
            let flags = if enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
            let _ = AppendMenuW(menu, flags, cmd, windows::core::PCWSTR(label.as_ptr()));
        }
        // Owned by the field's own window: a separate menu owner took the focus, and Win+R
        // and the other flyouts close when they lose it.
        let owner = windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow();
        let mut at = windows::Win32::Foundation::POINT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at);
        let chosen = windows::Win32::UI::WindowsAndMessaging::TrackPopupMenu(
            menu,
            windows::Win32::UI::WindowsAndMessaging::TPM_RETURNCMD
                | windows::Win32::UI::WindowsAndMessaging::TPM_RIGHTBUTTON,
            at.x,
            at.y,
            Some(0),
            owner,
            None,
        )
        .0 as usize;
        TEXT_MENU_CLOSED.store(true, std::sync::atomic::Ordering::Relaxed);
        TEXT_MENU_CLOSED_AT.store(
            windows::Win32::System::SystemInformation::GetTickCount64(),
            std::sync::atomic::Ordering::Relaxed,
        );
        let _ = DestroyMenu(menu);
        chosen
    };
    let caret = match chosen {
        CUT => {
            ctx.copy_text(text[a..b].to_string());
            text.replace_range(a..b, "");
            Some(CCursorRange::one(from))
        }
        COPY => {
            ctx.copy_text(text[a..b].to_string());
            // The selection stays, as in a Windows edit box.
            Some(CCursorRange::two(from, to))
        }
        PASTE => {
            // One line, as Ctrl+V into a single-line field.
            let paste = paste.unwrap_or_default().replace(['\r', '\n'], " ");
            text.replace_range(a..b, &paste);
            Some(CCursorRange::one(CCursor::new(from.index + paste.chars().count())))
        }
        ALL => Some(CCursorRange::two(CCursor::new(0), CCursor::new(chars))),
        _ => None,
    };
    if let Some(range) = caret {
        if matches!(chosen, CUT | PASTE) {
            response.mark_changed();
        }
        state.cursor.set_char_range(Some(range));
        state.store(&ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }
    response
}

/// Win+R — one-line Run box: Enter launches, Esc closes, Up / Down walk the history.
fn paint_run_panel(
    ui: &mut egui::Ui,
    text: &mut String,
    history: &[String],
    focus: &mut bool,
) -> BarCmd {
    let mut cmd = BarCmd::None;
    let id = egui::Id::new("liteshell-run-input");
    let hint = loc::t(
        "Програма, тека, документ або адреса — Enter запускає",
        "Program, folder, document or URL — Enter to run",
    );
    Frame::new()
        .fill(chrome::elevated())
        .corner_radius(chrome::pill_rounding())
        .inner_margin(Margin::symmetric(14, chrome::PAD_PILL))
        .show(ui, |ui| {
            let edit = egui::TextEdit::singleline(text)
                .desired_width(f32::INFINITY)
                .frame(false)
                .margin(Margin::symmetric(4, 2))
                .text_color(chrome::text())
                .id(id)
                .hint_text(RichText::new(hint).color(chrome::muted()).size(14.0));
            let response = text_edit_menu(edit.show(ui).response, text);
            if *focus {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                ui.memory_mut(|m| m.request_focus(id));
                response.request_focus();
                if response.has_focus() {
                    *focus = false;
                } else {
                    ui.ctx().request_repaint();
                }
            }
            let step = ui.input(|i| {
                i.key_pressed(Key::ArrowUp) as i32 - i.key_pressed(Key::ArrowDown) as i32
            });
            if step != 0 && !history.is_empty() {
                let at = history.iter().position(|entry| entry == text.as_str());
                let next = match (at, step > 0) {
                    (None, true) => Some(0),
                    (Some(i), true) => (i + 1 < history.len()).then_some(i + 1),
                    (Some(i), false) => i.checked_sub(1),
                    (None, false) => None,
                };
                if let Some(i) = next {
                    *text = history[i].clone();
                }
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            if enter && !text.trim().is_empty() {
                cmd = BarCmd::RunCommand(text.clone());
            }
        });
    cmd
}

/// A tray balloon toast: the program, the title (warning / error marked), the text. A click
/// anywhere is the balloon's click for its program; × closes it.
fn paint_balloon_panel(ui: &mut egui::Ui, balloon: &tray::Balloon) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    // The whole toast is the click target; registered first, so the × above it wins.
    let background = ui.interact(ui.max_rect(), ui.id().with("balloon-click"), Sense::click());
    ui.horizontal(|ui| {
        let app = if balloon.app.is_empty() {
            loc::t("Сповіщення", "Notification").to_string()
        } else {
            balloon.app.clone()
        };
        ui.label(RichText::new(app).color(chrome::muted()).size(12.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let close = ui.add(
                Button::new(RichText::new(GLYPH_CLOSE).font(FontId::new(10.0, chrome::glyph_family())))
                    .fill(Color32::TRANSPARENT)
                    .min_size(Vec2::splat(24.0)),
            );
            if close.on_hover_text(loc::t("Закрити", "Close")).clicked() {
                cmd = BarCmd::BalloonClose;
            }
        });
    });
    let mark = match balloon.kind {
        2 => "⚠ ",
        3 => "⛔ ",
        _ => "",
    };
    if !balloon.title.is_empty() || !mark.is_empty() {
        ui.label(
            RichText::new(format!("{mark}{}", balloon.title))
                .color(chrome::text())
                .size(15.0)
                .strong(),
        );
    }
    ui.label(RichText::new(&balloon.text).color(chrome::text()).size(13.0));
    if matches!(cmd, BarCmd::None) && background.clicked() {
        cmd = BarCmd::BalloonClick;
    }
    cmd
}

/// «Відкрити за допомогою» (`open_with.rs`): the file, its handlers (packaged apps without
/// an execution alias greyed — they cannot start in sole-shell), «Інша програма…», and
/// «Завжди» for the extension.
fn paint_clip_panel(ui: &mut egui::Ui, state: &ClipState) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Буфер обміну", "Clipboard")) {
        FloatingHeader::Close => cmd = BarCmd::ClipClose,
        FloatingHeader::Drag => cmd = BarCmd::ClipDrag,
        FloatingHeader::None => {}
    }
    if state.items.is_empty() {
        ui.colored_label(
            chrome::muted(),
            loc::t(
                "Тут з’явиться те, що ви копіюєте (Ctrl+C).",
                "What you copy (Ctrl+C) shows up here.",
            ),
        );
        return cmd;
    }
    let last = state.items.len() - 1;
    let (step, enter, delete) = ui.input(|i| {
        (
            i.key_pressed(Key::ArrowDown) as i32 - i.key_pressed(Key::ArrowUp) as i32,
            i.key_pressed(Key::Enter),
            i.key_pressed(Key::Delete),
        )
    });
    if enter {
        return BarCmd::ClipPaste(state.selected);
    }
    if delete {
        return BarCmd::ClipRemove(state.selected);
    }
    if step != 0 {
        cmd = BarCmd::ClipSelect((state.selected as i32 + step).clamp(0, last as i32) as usize);
    }
    const FOOTER_DIP: f32 = 48.0;
    let list_h = (floating_body_height(ui, CLIP_HEIGHT_DIP) - FOOTER_DIP).max(100.0);
    egui::ScrollArea::vertical()
        .id_salt("liteshell-clip-history")
        .max_height(list_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (index, item) in state.items.iter().enumerate() {
                let selected = index == state.selected;
                let mut text = item.preview();
                if let clip_history::ClipItem::Files(paths) = item {
                    text = format!("{} {}: {text}", loc::t("Файли", "Files"), paths.len());
                }
                ui.horizontal(|ui| {
                    let row_w = ui.available_width() - 36.0;
                    // Drawn by hand: a `Button` centres its text even with a `min_size`.
                    let (rect, row) =
                        ui.allocate_exact_size(egui::vec2(row_w, 40.0), Sense::click());
                    if selected || row.hovered() {
                        ui.painter().rect_filled(rect, 8.0, chrome::elevated());
                    }
                    let mut job = egui::text::LayoutJob::single_section(
                        text,
                        egui::TextFormat::simple(FontId::proportional(14.0), chrome::text()),
                    );
                    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 24.0);
                    let galley = ui.fonts(|f| f.layout_job(job));
                    let pos = egui::pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0);
                    ui.painter().galley(pos, galley, chrome::text());
                    if selected && step != 0 {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        cmd = BarCmd::ClipPaste(index);
                    }
                    if ui
                        .add_sized([28.0, 28.0], Button::new("×").frame(false))
                        .on_hover_text(loc::t("Забути", "Forget"))
                        .clicked()
                    {
                        cmd = BarCmd::ClipRemove(index);
                    }
                });
            }
        });
    ui.add_space(8.0);
    if ui
        .add(Button::new(loc::t("Очистити все", "Clear all")).fill(chrome::elevated()))
        .clicked()
    {
        cmd = BarCmd::ClipClear;
    }
    cmd
}

fn paint_open_with_panel(ui: &mut egui::Ui, state: &OpenWithState) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.set_width(ui.available_width());
    let title = if state.assign {
        loc::t("Програма для файлів цього типу", "Program for this file type")
    } else {
        loc::t("Відкрити за допомогою", "Open with")
    };
    match floating_header(ui, title) {
        FloatingHeader::Close => cmd = BarCmd::OpenWithClose,
        FloatingHeader::Drag => cmd = BarCmd::OpenWithDrag,
        FloatingHeader::None => {}
    }
    let file = state
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| state.path.display().to_string());
    ui.label(RichText::new(file).color(chrome::text()).size(15.0).strong());
    if state.failed {
        ui.colored_label(
            chrome::muted(),
            loc::t(
                "Програма не запустилася — оберіть іншу.",
                "The program did not start — pick another one.",
            ),
        );
    }
    // Room below the list: the «Завжди» row, the buttons and their gaps.
    const FOOTER_DIP: f32 = 96.0;
    let list_h = (floating_body_height(ui, OPEN_WITH_HEIGHT_DIP) - FOOTER_DIP).max(120.0);
    egui::ScrollArea::vertical()
        .id_salt("liteshell-open-with")
        .max_height(list_h)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if state.handlers.is_empty() {
                ui.colored_label(
                    chrome::muted(),
                    loc::t(
                        "Windows не знає програм для цього типу файлів.",
                        "Windows knows no programs for this file type.",
                    ),
                );
            }
            let mut section: Option<bool> = None;
            for (index, handler) in state.handlers.iter().enumerate() {
                let rank = handler.available && handler.recommended;
                if section != Some(rank) {
                    personalize_caption(
                        ui,
                        if rank {
                            loc::t("Рекомендовані", "Recommended")
                        } else {
                            loc::t("Інші програми", "Other programs")
                        },
                    );
                    section = Some(rank);
                }
                let mut text = egui::text::LayoutJob::default();
                text.append(
                    &handler.name,
                    0.0,
                    egui::TextFormat::simple(FontId::proportional(14.0), chrome::text()),
                );
                if !handler.detail.is_empty() {
                    text.append(
                        &format!("\n{}", handler.detail),
                        0.0,
                        egui::TextFormat::simple(FontId::proportional(11.0), chrome::muted()),
                    );
                }
                text.wrap = egui::text::TextWrapping::truncate_at_width(ui.available_width() - 24.0);
                let row = ui.add_enabled(
                    handler.available,
                    Button::new(text)
                        .fill(chrome::elevated())
                        .corner_radius(chrome::row_rounding())
                        .min_size(Vec2::new(ui.available_width(), 36.0)),
                );
                let row = if handler.available {
                    row
                } else {
                    row.on_disabled_hover_text(loc::t(
                        "Застосунок Store без аліасу запуску — без оболонки Explorer не стартує.",
                        "A Store app without an execution alias — it cannot start without the Explorer shell.",
                    ))
                };
                if row.clicked() {
                    cmd = BarCmd::OpenWithLaunch(index);
                }
            }
        });
    ui.add_space(4.0);
    let ext = state
        .path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let mut always = state.always;
    if state.assign {
        // The pick is the default: no «Завжди» to tick.
        ui.colored_label(
            chrome::muted(),
            loc::owned(
                format!("Обрана програма відкриватиме файли {ext}."),
                format!("The program picked will open {ext} files."),
            ),
        );
    } else if !ext.is_empty()
        && ui
            .checkbox(
                &mut always,
                loc::owned(
                    format!("Завжди відкривати файли {ext} цією програмою (у LiteShell)"),
                    format!("Always open {ext} files with this program (in LiteShell)"),
                ),
            )
            .changed()
    {
        cmd = BarCmd::OpenWithAlways(always);
    }
    ui.horizontal(|ui| {
        if chrome_pill_on(ui, loc::t("Інша програма…", "Another program…"), false, chrome::elevated())
            .clicked()
        {
            cmd = BarCmd::OpenWithBrowse;
        }
        if chrome_pill_on(ui, loc::t("Скасувати", "Cancel"), false, chrome::elevated()).clicked() {
            cmd = BarCmd::OpenWithClose;
        }
    });
    cmd
}

/// I2 — floating chrome Display window: display, mode (size · Hz · depth), orientation;
/// Apply runs a 15 s keep / revert countdown. Scale is shown, not edited.
fn paint_display_panel(ui: &mut egui::Ui, state: &DisplayState) -> BarCmd {
    let mut cmd: Option<DisplayCmd> = None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Дисплей", "Display")) {
        FloatingHeader::Close => cmd = Some(DisplayCmd::Close),
        FloatingHeader::Drag => cmd = Some(DisplayCmd::Drag),
        FloatingHeader::None => {}
    }
    let confirm = state.pending.is_some();
    let editable = !confirm && !state.busy;

    // Status + buttons stay visible below; the cards scroll when the screen is low
    // (a small mode was just applied and waits for «Зберегти»).
    const FOOTER_DIP: f32 = 92.0;
    egui::ScrollArea::vertical()
        .id_salt("liteshell-display")
        .max_height((floating_body_height(ui, DISPLAY_HEIGHT_DIP) - FOOTER_DIP).max(120.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
    personalize_caption(ui, loc::t("Дисплей", "Display"));
    personalize_card(ui, |ui| {
        if state.devices.is_empty() {
            ui.colored_label(
                chrome::muted(),
                loc::t("Дисплеїв не знайдено.", "No displays found."),
            );
        }
        ui.add_enabled_ui(editable, |ui| {
            for (index, device) in state.devices.iter().enumerate() {
                let selected = index == state.device;
                let (fill, text) = if selected {
                    (chrome::selected(), chrome::panel())
                } else {
                    (chrome::panel(), chrome::text())
                };
                if ui
                    .add(
                        Button::new(RichText::new(&device.label).color(text))
                            .fill(fill)
                            .truncate()
                            .corner_radius(chrome::row_rounding())
                            .min_size(Vec2::new(ui.available_width(), 28.0)),
                    )
                    .clicked()
                    && !selected
                {
                    cmd = Some(DisplayCmd::Device(index));
                }
            }
        });
    });

    personalize_caption(
        ui,
        loc::t(
            "Роздільна здатність · частота · глибина кольору",
            "Resolution · refresh rate · colour depth",
        ),
    );
    personalize_card(ui, |ui| {
        ui.add_enabled_ui(editable, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("liteshell-display-modes")
                .max_height(200.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for mode in &state.modes {
                        let selected = state.mode == Some(*mode);
                        let active = state.current == Some(*mode);
                        let mut label = mode.label();
                        if active {
                            label.push_str(loc::t("  (поточний)", "  (current)"));
                        }
                        let (fill, text) = if selected {
                            (chrome::selected(), chrome::panel())
                        } else {
                            (chrome::panel(), chrome::text())
                        };
                        let row = ui.add(
                            Button::new(RichText::new(label).color(text))
                                .fill(fill)
                                .corner_radius(chrome::row_rounding())
                                .min_size(Vec2::new(ui.available_width(), 26.0)),
                        );
                        if row.clicked() && !selected {
                            cmd = Some(DisplayCmd::Mode(*mode));
                        }
                    }
                });
        });
    });

    personalize_caption(ui, loc::t("Проєкція (Win+P)", "Project (Win+P)"));
    personalize_card(ui, |ui| {
        ui.add_enabled_ui(editable, |ui| {
            ui.horizontal_wrapped(|ui| {
                for projection in display_settings::Projection::ALL {
                    let selected = state.projection == Some(projection);
                    if chrome_pill(ui, projection.label(), selected).clicked() && !selected {
                        cmd = Some(DisplayCmd::Projection(projection));
                    }
                }
            });
        });
    });

    personalize_caption(ui, loc::t("Орієнтація", "Orientation"));
    personalize_card(ui, |ui| {
        ui.add_enabled_ui(editable, |ui| {
            ui.horizontal_wrapped(|ui| {
                for orientation in display_settings::Orientation::ALL {
                    let selected = state.orientation == Some(orientation);
                    if chrome_pill(ui, orientation.label(), selected).clicked() && !selected {
                        cmd = Some(DisplayCmd::Orientation(orientation));
                    }
                }
            });
        });
        if !state.scale_note.is_empty() {
            ui.label(
                RichText::new(&state.scale_note)
                    .color(chrome::muted())
                    .size(12.0),
            );
        }
    });
        });

    ui.add_space(4.0);
    let status = match state.deadline {
        Some(deadline) => {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil() as u32;
            loc::owned(
                format!("Зберегти ці параметри дисплея? Повернення до попередніх через {left} с."),
                format!("Keep these display settings? Reverting in {left} s."),
            )
        }
        None => state.status.clone(),
    };
    if !status.is_empty() {
        ui.label(RichText::new(status).color(chrome::text()).size(13.0));
    }
    ui.horizontal(|ui| {
        let pill = |ui: &mut egui::Ui, enabled: bool, label: &str, accent: bool| {
            let (fill, text) = if accent {
                (chrome::selected(), chrome::panel())
            } else {
                (chrome::elevated(), chrome::text())
            };
            ui.add_enabled(
                enabled,
                Button::new(RichText::new(label).color(text))
                    .fill(fill)
                    .corner_radius(chrome::pill_rounding())
                    .min_size(Vec2::new(104.0, 30.0)),
            )
            .clicked()
        };
        if confirm {
            // Keeping needs an explicit click — a mode the user may not see must not stay.
            if pill(ui, !state.busy, loc::t("Зберегти", "Keep"), true) {
                cmd = Some(DisplayCmd::Keep);
            }
            if pill(ui, !state.busy, loc::t("Повернути", "Revert"), false) {
                cmd = Some(DisplayCmd::Revert);
            }
        } else {
            let changed = state.mode != state.current
                || state.orientation != state.current_orientation;
            if pill(
                ui,
                editable && changed && state.mode.is_some(),
                loc::t("Застосувати", "Apply"),
                true,
            ) {
                cmd = Some(DisplayCmd::Apply);
            }
        }
    });
    cmd.map_or(BarCmd::None, BarCmd::Display)
}

/// Thin «Оновлення Windows» (see `docs/windows-update-access.md`): wuapi dates, a scan via
/// `UsoClient StartScan`, a selectable pending list, and install of the chosen subset only.
fn paint_update_panel(ui: &mut egui::Ui, state: &UpdateState) -> BarCmd {
    let mut cmd: Option<UpdateCmd> = None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Оновлення Windows", "Windows Update")) {
        FloatingHeader::Close => cmd = Some(UpdateCmd::Close),
        FloatingHeader::Drag => cmd = Some(UpdateCmd::Drag),
        FloatingHeader::None => {}
    }

    personalize_caption(ui, loc::t("Стан", "Status"));
    personalize_card(ui, |ui| {
        let never = loc::t("ще не було", "never");
        match &state.status {
            None => {
                ui.colored_label(chrome::muted(), loc::t("Читання стану…", "Reading status…"));
            }
            Some(status) if status.unavailable => {
                ui.colored_label(
                    chrome::muted(),
                    loc::t(
                        "Служба Windows Update недоступна.",
                        "The Windows Update service is unavailable.",
                    ),
                );
            }
            Some(status) => {
                let row = |ui: &mut egui::Ui, label: &str, value: Option<&str>| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
                        ui.label(RichText::new(value.unwrap_or(never)).color(chrome::text()));
                    });
                };
                row(
                    ui,
                    loc::t("Остання перевірка:", "Last checked:"),
                    status.last_search.as_deref(),
                );
                row(
                    ui,
                    loc::t("Останнє встановлення:", "Last installed:"),
                    status.last_install.as_deref(),
                );
                if let Some(pending) = state.pending {
                    row(
                        ui,
                        loc::t("Очікують встановлення:", "Pending:"),
                        Some(&pending.to_string()),
                    );
                }
            }
        }
    });

    let pill = |ui: &mut egui::Ui, enabled: bool, label: &str, accent: bool| {
        let (fill, text) = if accent {
            (chrome::selected(), chrome::panel())
        } else {
            (chrome::elevated(), chrome::text())
        };
        ui.add_enabled(
            enabled,
            Button::new(RichText::new(label).color(text))
                .fill(fill)
                .corner_radius(chrome::pill_rounding())
                .min_size(Vec2::new(104.0, 30.0)),
        )
        .clicked()
    };

    ui.add_space(4.0);
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(13.0));
    }
    ui.horizontal(|ui| {
        if pill(
            ui,
            !state.scanning && !state.installing,
            loc::t("Перевірити", "Check"),
            true,
        ) {
            cmd = Some(UpdateCmd::Check);
        }
        if pill(
            ui,
            !state.opening_system && !state.installing,
            loc::t("Системні оновлення", "System updates"),
            false,
        ) {
            cmd = Some(UpdateCmd::OpenSystem);
        }
    });

    if !state.updates.is_empty() {
        ui.add_space(8.0);
        personalize_caption(ui, loc::t("Наявні оновлення", "Available updates"));
        personalize_card(ui, |ui| {
            let all_on = state.updates.iter().all(|u| state.selected.contains(&u.id));
            ui.horizontal(|ui| {
                if pill(
                    ui,
                    !state.installing && !state.scanning,
                    if all_on {
                        loc::t("Зняти всі", "Clear all")
                    } else {
                        loc::t("Вибрати всі", "Select all")
                    },
                    false,
                ) {
                    cmd = Some(UpdateCmd::SelectAll(!all_on));
                }
                let n = state
                    .updates
                    .iter()
                    .filter(|u| state.selected.contains(&u.id))
                    .count();
                if pill(
                    ui,
                    n > 0 && !state.installing && !state.scanning,
                    &loc::owned(
                        format!("Встановити вибрані ({n})"),
                        format!("Install selected ({n})"),
                    ),
                    true,
                ) {
                    cmd = Some(UpdateCmd::InstallSelected);
                }
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("wu-pending-list")
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for update in &state.updates {
                        let mut checked = state.selected.contains(&update.id);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(!state.installing, egui::Checkbox::without_text(&mut checked))
                                .changed()
                            {
                                cmd = Some(UpdateCmd::ToggleUpdate {
                                    id: update.id.clone(),
                                });
                            }
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&update.title)
                                        .color(chrome::text())
                                        .size(13.0),
                                );
                                ui.label(
                                    RichText::new(update.subtitle())
                                        .color(chrome::muted())
                                        .size(11.0),
                                );
                            });
                        });
                        ui.add_space(4.0);
                    }
                });
            ui.label(
                RichText::new(loc::t(
                    "Встановлюються лише позначені оновлення. Перезавантаження — вручну.",
                    "Only checked updates are installed. Restart is manual.",
                ))
                .color(chrome::muted())
                .size(12.0),
            );
        });
    }

    // «Контроль автооновлень»: no automatic download / install unless the user picks Windows.
    ui.add_space(8.0);
    personalize_caption(ui, loc::t("Автооновлення", "Automatic updates"));
    personalize_card(ui, |ui| {
        let row = |ui: &mut egui::Ui, label: &str, value: &str| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
                ui.label(RichText::new(value).color(chrome::text()));
            });
        };
        match &state.posture {
            None => {
                ui.colored_label(chrome::muted(), loc::t("Читання політики…", "Reading policy…"));
            }
            Some(posture) => {
                row(ui, loc::t("Політика:", "Policy:"), &posture.policy.describe());
                if let Some(level) = posture.level {
                    row(
                        ui,
                        loc::t("Windows Update:", "Windows Update:"),
                        windows_update::level_text(level),
                    );
                }
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for mode in windows_update::AutoMode::ALL {
                if pill(ui, !state.applying, mode.label(), mode == state.mode) {
                    cmd = Some(UpdateCmd::SetMode(mode));
                }
            }
        });
        let in_force = state
            .posture
            .is_some_and(|posture| posture.policy.mode() == Some(state.mode));
        if !state.policy_message.is_empty() {
            ui.label(RichText::new(&state.policy_message).color(chrome::text()).size(13.0));
        }
        if state.posture.is_some() && !in_force && !state.applying {
            ui.label(
                RichText::new(loc::t(
                    "Вибір LiteShell ще не діє: політика Windows Update пишеться в HKLM і потребує прав адміністратора.",
                    "LiteShell's choice is not in force yet: the Windows Update policy lives in HKLM and needs administrator rights.",
                ))
                .color(chrome::muted())
                .size(12.0),
            );
            if pill(
                ui,
                true,
                loc::t("Застосувати як адміністратор", "Apply as administrator"),
                true,
            ) {
                cmd = Some(UpdateCmd::ApplyElevated);
            }
        }
        ui.label(
            RichText::new(loc::t(
                "LiteShell не перезавантажує ПК сам. Автозавантаження лишається під контролем політики вище.",
                "LiteShell never restarts the PC by itself. Auto-download stays under the policy above.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
    });
    cmd.map_or(BarCmd::None, BarCmd::Update)
}

/// H4 — chrome-styled Personalization: background, colour, desktop icons, selection;
/// K3 — the «Панель» page holds the bar options. Every change applies at once; there is
/// no OK / Apply.
/// Personalize → «Віджети»: the desktop widget's look and content (`desk_widgets.rs`).
fn paint_widget_settings(ui: &mut egui::Ui) {
    use crate::desk_widgets::Corner;
    let current = crate::desk_widgets::style();
    let mut next = current.clone();
    let mut enabled = crate::desktop::widgets_enabled();
    personalize_caption(ui, loc::t("Віджет на столі", "Desktop widget"));
    personalize_card(ui, |ui| {
        if ui
            .checkbox(&mut enabled, loc::t("Показувати (годинник, ЦП, пам'ять, мережа)", "Show (clock, CPU, memory, network)"))
            .changed()
        {
            crate::desktop::set_widgets_enabled(enabled);
        }
        ui.label(RichText::new(loc::t("Розташування", "Position")).color(chrome::muted()).size(12.0));
        ui.horizontal_wrapped(|ui| {
            for (uk, en, corner) in [
                ("Вгорі ліворуч", "Top left", Corner::TopLeft),
                ("Вгорі праворуч", "Top right", Corner::TopRight),
                ("Внизу ліворуч", "Bottom left", Corner::BottomLeft),
                ("Внизу праворуч", "Bottom right", Corner::BottomRight),
            ] {
                if chrome_pill(ui, loc::t(uk, en), next.corner == corner).clicked() {
                    next.corner = corner;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.colored_label(chrome::text(), loc::t("Розмір", "Size"));
            ui.add(Slider::new(&mut next.scale, 0.6..=2.5).show_value(false));
            ui.label(RichText::new(format!("{:.0}%", next.scale * 100.0)).color(chrome::muted()));
        });
    });
    personalize_caption(ui, loc::t("Шрифт", "Font"));
    personalize_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (label, face) in [
                (loc::t("Як у значків", "Icon font"), ""),
                ("Segoe UI", "Segoe UI"),
                ("Segoe UI Variable", "Segoe UI Variable Display"),
                ("Bahnschrift", "Bahnschrift"),
                ("Cascadia Mono", "Cascadia Mono"),
                ("Consolas", "Consolas"),
                ("Georgia", "Georgia"),
            ] {
                if chrome_pill(ui, label, next.font == face).clicked() {
                    next.font = face.to_string();
                }
            }
        });
        ui.label(RichText::new(loc::t("Годинник", "Clock")).color(chrome::muted()).size(12.0));
        ui.horizontal_wrapped(|ui| {
            for (uk, en, weight) in [("Тонкий", "Light", 300), ("Звичайний", "Regular", 400), ("Жирний", "Bold", 700)] {
                if chrome_pill(ui, loc::t(uk, en), next.clock_weight == weight).clicked() {
                    next.clock_weight = weight;
                }
            }
            ui.checkbox(&mut next.seconds, loc::t("Секунди", "Seconds"));
        });
    });
    personalize_caption(ui, loc::t("Наповнення", "Content"));
    personalize_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut next.show_date, loc::t("Дата", "Date"));
            ui.checkbox(&mut next.show_cpu, loc::t("ЦП", "CPU"));
            ui.checkbox(&mut next.show_ram, loc::t("Пам'ять", "Memory"));
            ui.checkbox(&mut next.show_net, loc::t("Мережа", "Network"));
        });
    });
    personalize_caption(ui, loc::t("Стиль", "Style"));
    personalize_card(ui, |ui| {
        ui.checkbox(&mut next.outline, loc::t("Темний контур тексту", "Dark text outline"));
        ui.horizontal(|ui| {
            ui.colored_label(chrome::text(), loc::t("Підкладка", "Backdrop"));
            let mut backdrop = f32::from(next.backdrop) / 255.0;
            if ui.add(Slider::new(&mut backdrop, 0.0..=1.0).show_value(false)).changed() {
                next.backdrop = (backdrop * 255.0).round() as u8;
            }
            ui.label(RichText::new(format!("{:.0}%", backdrop * 100.0)).color(chrome::muted()));
        });
        ui.label(RichText::new(loc::t("Колір тексту", "Text color")).color(chrome::muted()).size(12.0));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(4.0);
            let mut swatches = vec![[255, 255, 255], [0x20, 0x20, 0x20]];
            swatches.extend(EDGE_ACCENT_SWATCHES);
            for rgb in swatches {
                if personalize_swatch(ui, rgb, next.color == rgb).clicked() {
                    next.color = rgb;
                }
            }
        });
    });
    if next != current {
        crate::desk_widgets::set_style(next);
    }
}

fn paint_personalize_panel(
    ui: &mut egui::Ui,
    state: &PersonalizeState,
    view: crate::desktop::ViewSettings,
    settings: &Settings,
    picker: Option<&WallpaperPicker>,
) -> BarCmd {
    use crate::desktop::{MAX_ICON_GAP_PX, MAX_ICON_PX, MIN_ICON_GAP_PX, MIN_ICON_PX};
    /// Slider start when the system spacing is switched off (default `ICONMETRICS` gap).
    const DEFAULT_GAP_PX: i32 = 43;
    let mut cmd: Option<PersonalizeCmd> = None;
    let mut next = view;
    ui.set_width(ui.available_width());
    let title = match (picker, &state.color_picker) {
        (Some(picker), _) if picker.videos => loc::t("Вибір відео", "Choose a video"),
        (Some(_), _) => loc::t("Вибір шпалер", "Choose a wallpaper"),
        (None, Some((ColorTarget::Background, _))) => loc::t("Колір фону", "Background color"),
        (None, Some((ColorTarget::Panel, _))) => loc::t("Колір панелі", "Panel color"),
        (None, Some((ColorTarget::EdgeAccent, _))) => loc::t("Колір підсвітки", "Accent color"),
        (None, None) => loc::t("Персоналізація", "Personalization"),
    };
    match floating_header(ui, title) {
        FloatingHeader::Close => cmd = Some(PersonalizeCmd::Close),
        FloatingHeader::Drag => cmd = Some(PersonalizeCmd::Drag),
        FloatingHeader::None => {}
    }
    if let Some(picker) = picker {
        let picked = paint_wallpaper_picker(ui, picker);
        // Header clicks first.
        return cmd.or(picked).map_or(BarCmd::None, BarCmd::Personalize);
    }
    if let Some((_, color_picker)) = &state.color_picker {
        let picked = personalization::paint_color_picker(ui, color_picker)
            .map(PersonalizeCmd::ColorPicker);
        return cmd.or(picked).map_or(BarCmd::None, BarCmd::Personalize);
    }
    ui.horizontal_wrapped(|ui| {
        for (label, tab) in [
            (loc::t("Фон", "Background"), PersonalizeTab::Look),
            (loc::t("Стіл", "Desktop"), PersonalizeTab::Desktop),
            (loc::t("Оформлення", "Appearance"), PersonalizeTab::Appearance),
            (loc::t("Віджети", "Widgets"), PersonalizeTab::Widgets),
            (loc::t("Панель", "Taskbar"), PersonalizeTab::Taskbar),
        ] {
            if chrome_pill_on(ui, label, state.tab == tab, chrome::elevated()).clicked()
                && state.tab != tab
            {
                cmd = Some(PersonalizeCmd::Tab(tab));
            }
        }
    });
    ui.add_space(4.0);
    let mut bar_cmd = BarCmd::None;
    // The page takes what the window leaves — the user sizes it (M2).
    egui::ScrollArea::vertical()
        .id_salt(("liteshell-personalize", state.tab))
        .max_height(ui.available_height())
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if state.tab == PersonalizeTab::Taskbar {
                bar_cmd = paint_bar_settings_cards(ui, settings);
                return;
            }
            if state.tab == PersonalizeTab::Widgets {
                paint_widget_settings(ui);
                return;
            }
            if state.tab == PersonalizeTab::Look {
            personalize_caption(ui, loc::t("Фон", "Background"));
            personalize_card(ui, |ui| {
                let video_on = state.video.path.is_some();
                ui.horizontal(|ui| {
                    let picture_on = !state.solid && !video_on;
                    if chrome_pill(ui, loc::t("Зображення", "Picture"), picture_on).clicked()
                        && !picture_on
                    {
                        cmd = Some(PersonalizeCmd::Solid(false));
                    }
                    if chrome_pill(ui, loc::t("Відео", "Video"), video_on).clicked() && !video_on {
                        cmd = Some(PersonalizeCmd::Video(true));
                    }
                    let solid_on = state.solid && !video_on;
                    if chrome_pill(ui, loc::t("Суцільний колір", "Solid color"), solid_on)
                        .clicked()
                        && !solid_on
                    {
                        cmd = Some(PersonalizeCmd::Solid(true));
                    }
                });
                if video_on {
                    paint_video_wallpaper_options(ui, state, &mut cmd);
                    return;
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            state.color_picker.is_none(),
                            Button::new(loc::t("Огляд…", "Browse…"))
                                .fill(chrome::panel())
                                .corner_radius(chrome::pill_rounding()),
                        )
                        .clicked()
                    {
                        cmd = Some(PersonalizeCmd::Browse);
                    }
                    let name = state
                        .picture
                        .as_deref()
                        .and_then(Path::file_name)
                        .map(|name| name.to_string_lossy().into_owned());
                    let label = ui.add(
                        egui::Label::new(
                            RichText::new(
                                name.as_deref()
                                    .unwrap_or(loc::t("(не вибрано)", "(none)")),
                            )
                            .color(if state.solid {
                                chrome::muted()
                            } else {
                                chrome::text()
                            }),
                        )
                        .truncate(),
                    );
                    if let Some(path) = state.picture.as_deref() {
                        label.on_hover_text(path.to_string_lossy());
                    }
                });
                ui.label(
                    RichText::new(loc::t("Розташування", "Position"))
                        .color(chrome::muted())
                        .size(12.0),
                );
                ui.add_enabled_ui(!state.solid, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for fit in WallpaperFit::ALL {
                            if chrome_pill(ui, fit.label(), state.fit == fit).clicked()
                                && state.fit != fit
                            {
                                cmd = Some(PersonalizeCmd::Fit(fit));
                            }
                        }
                    });
                });
            });

            personalize_caption(ui, loc::t("Колір фону", "Background color"));
            personalize_card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    for rgb in PERSONALIZE_SWATCHES {
                        if personalize_swatch(ui, rgb, state.color == rgb).clicked()
                            && state.color != rgb
                        {
                            cmd = Some(PersonalizeCmd::Color(rgb));
                        }
                    }
                });
                ui.horizontal(|ui| {
                    // The current colour, also when it is none of the presets.
                    personalize_swatch(ui, state.color, true);
                    if ui
                        .add_enabled(
                            state.color_picker.is_none(),
                            Button::new(loc::t("Інший колір…", "Other color…"))
                                .fill(chrome::panel())
                                .corner_radius(chrome::pill_rounding()),
                        )
                        .clicked()
                    {
                        cmd = Some(PersonalizeCmd::ChooseColor(ColorTarget::Background));
                    }
                });
                ui.label(
                    RichText::new(loc::t(
                        "Також смуги навколо «За розміром» і «По центру».",
                        "Also the bars around Fit and Center.",
                    ))
                    .color(chrome::muted())
                    .size(12.0),
                );
            });

            }
            if state.tab == PersonalizeTab::Desktop {
            personalize_caption(ui, loc::t("Значки робочого столу", "Desktop icons"));
            personalize_card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(chrome::text(), loc::t("Розмір", "Size"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(chrome::muted(), format!("{} px", next.icon_px));
                    });
                });
                ui.spacing_mut().slider_width = ui.available_width();
                ui.add(
                    Slider::new(&mut next.icon_px, MIN_ICON_PX..=MAX_ICON_PX)
                        .show_value(false)
                        .trailing_fill(true),
                );
                ui.horizontal(|ui| {
                    for (uk, en, px) in [
                        ("Дрібні", "Small", 32),
                        ("Звичайні", "Medium", 48),
                        ("Великі", "Large", 96),
                    ] {
                        if chrome_pill(ui, loc::t(uk, en), view.icon_px == px).clicked() {
                            next.icon_px = px;
                        }
                    }
                });
                ui.add_space(4.0);
                let mut system_gap = next.icon_gap == 0;
                let mut gap = if system_gap { DEFAULT_GAP_PX } else { next.icon_gap };
                ui.horizontal(|ui| {
                    ui.colored_label(chrome::text(), loc::t("Проміжок", "Spacing"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(
                            chrome::muted(),
                            if system_gap {
                                loc::t("системний", "system").to_string()
                            } else {
                                format!("{gap} px")
                            },
                        );
                    });
                });
                ui.checkbox(
                    &mut system_gap,
                    loc::t("Як у системі", "Use the system spacing"),
                );
                ui.add_enabled(
                    !system_gap,
                    Slider::new(&mut gap, MIN_ICON_GAP_PX..=MAX_ICON_GAP_PX)
                        .show_value(false)
                        .trailing_fill(true),
                );
                next.icon_gap = if system_gap { 0 } else { gap };
                ui.add_space(4.0);
                ui.checkbox(&mut next.this_pc, loc::t("Цей ПК", "This PC"));
                ui.checkbox(&mut next.recycle_bin, loc::t("Кошик", "Recycle Bin"));
                ui.checkbox(
                    &mut next.user_files,
                    loc::t("Файли користувача", "User's Files"),
                );
                ui.checkbox(&mut next.network, loc::t("Мережа", "Network"));
            });

            personalize_caption(ui, loc::t("Колір виділення", "Selection color"));
            personalize_card(ui, |ui| {
                ui.horizontal(|ui| {
                    if chrome_pill(ui, "Chrome", !next.system_accent).clicked() {
                        next.system_accent = false;
                    }
                    if chrome_pill(
                        ui,
                        loc::t("Акцент Windows", "Windows accent"),
                        next.system_accent,
                    )
                    .clicked()
                    {
                        next.system_accent = true;
                    }
                });
            });

            }
            if state.tab == PersonalizeTab::Appearance {
            // N2 — shelf theme, custom colours, bar body / window opacity (ReplaceSettings).
            let mut draft = settings.clone();
            let mut appearance_changed = false;
            // Opacity in flight (bar, windows, time of the last `ReplaceSettings`): the
            // sliders keep the dragged value while the settings lag behind the debounce.
            let opacity_drag_id = egui::Id::new("personalize_opacity_drag");
            let mut opacity_drag: Option<(f32, f32, f64)> =
                ui.data(|data| data.get_temp(opacity_drag_id));
            if let Some((bar, popout, _)) = opacity_drag {
                draft.bar_opacity = bar;
                draft.popout_opacity = popout;
            }
            personalize_caption(ui, loc::t("Вигляд оболонки", "Shell appearance"));
            personalize_card(ui, |ui| {
                ui.label(
                    RichText::new(loc::t("Тема", "Theme"))
                        .color(chrome::muted())
                        .size(12.0),
                );
                ui.horizontal(|ui| {
                    for (uk, en, theme) in [
                        ("Темна", "Dark", UiTheme::Dark),
                        ("Світла", "Light", UiTheme::Light),
                    ] {
                        let selected = draft.theme == theme;
                        if chrome_pill(ui, loc::t(uk, en), selected).clicked() && !selected {
                            draft.theme = theme;
                            appearance_changed = true;
                        }
                    }
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(loc::t("Колір панелі", "Panel color"))
                        .color(chrome::muted())
                        .size(12.0),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    for rgb in PERSONALIZE_SWATCHES {
                        let current = draft.panel_rgb == Some(rgb);
                        if personalize_swatch(ui, rgb, current).clicked() && !current {
                            draft.panel_rgb = Some(rgb);
                            appearance_changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let preset = draft.panel_rgb.is_none();
                    if chrome_pill(ui, loc::t("Як у темі", "Theme preset"), preset).clicked()
                        && !preset
                    {
                        draft.panel_rgb = None;
                        appearance_changed = true;
                    }
                    if let Some(rgb) = draft.panel_rgb {
                        // The current colour, also when it is none of the presets.
                        personalize_swatch(ui, rgb, true);
                    }
                    if ui
                        .add_enabled(
                            state.color_picker.is_none(),
                            Button::new(loc::t("Інший…", "Other…"))
                                .fill(chrome::panel())
                                .corner_radius(chrome::pill_rounding()),
                        )
                        .clicked()
                    {
                        cmd = Some(PersonalizeCmd::ChooseColor(ColorTarget::Panel));
                    }
                });
                ui.add_space(6.0);
                appearance_changed |= ui
                    .checkbox(
                        &mut draft.edge_accent_enabled,
                        loc::t("Підсвітка краю панелі", "Bar edge highlight"),
                    )
                    .changed();
                appearance_changed |= ui
                    .checkbox(
                        &mut draft.accent_from_wallpaper,
                        loc::t("Акцент від шпалер", "Accent from wallpaper"),
                    )
                    .on_hover_text(loc::t(
                        "Колір виділення, краю панелі й рамок вікон — з домінантного кольору шпалер",
                        "Selection, bar edge and window border colour from the wallpaper's dominant colour",
                    ))
                    .changed();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                    for rgb in EDGE_ACCENT_SWATCHES {
                        let accent_on = draft.edge_accent_enabled || draft.window_accent_enabled;
                        let current = accent_on && draft.edge_accent_rgb == rgb;
                        if personalize_swatch(ui, rgb, current).clicked() && !current {
                            draft.edge_accent_rgb = rgb;
                            // A colour pick turns the strip on only when nothing uses the accent.
                            draft.edge_accent_enabled |= !draft.window_accent_enabled;
                            appearance_changed = true;
                        }
                    }
                });
                appearance_changed |= ui
                    .checkbox(
                        &mut draft.tiling,
                        loc::t(
                            "Автоматичне розташування вікон (тайлінг, Win+Shift+T)",
                            "Tile windows automatically (Win+Shift+T)",
                        ),
                    )
                    .on_hover_text(loc::t(
                        "Одне вікно — на всю робочу область; кілька — головне ліворуч, решта стовпцем праворуч. Перетягніть вікно на інше, щоб поміняти їх місцями",
                        "One window fills the work area; with more, the first is on the left and the rest stack on the right. Drag a window onto another to swap them",
                    ))
                    .changed();
                // N7 — the same accent as the DWM border of real windows; own switch,
                // independent of the bar strip.
                appearance_changed |= ui
                    .checkbox(
                        &mut draft.window_accent_enabled,
                        loc::t("Кольорова рамка вікон", "Accent window borders"),
                    )
                    .changed();
                ui.add_enabled_ui(draft.window_accent_enabled, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        appearance_changed |= ui
                            .checkbox(
                                &mut draft.window_accent_liteshell,
                                loc::t("Вікна LiteShell", "LiteShell windows"),
                            )
                            .changed();
                        appearance_changed |= ui
                            .checkbox(
                                &mut draft.window_accent_explorer,
                                loc::t("Провідник", "File Explorer"),
                            )
                            .changed();
                        appearance_changed |= ui
                            .checkbox(
                                &mut draft.window_accent_all,
                                loc::t("Усі вікна", "All windows"),
                            )
                            .changed();
                    });
                });
                appearance_changed |= ui
                    .checkbox(
                        &mut draft.classic_frame_chrome,
                        loc::t(
                            "Шапки класичних панелей",
                            "Classic panel title bars",
                        ),
                    )
                    .changed();
                ui.horizontal(|ui| {
                    personalize_swatch(
                        ui,
                        draft.edge_accent_rgb,
                        draft.edge_accent_enabled || draft.window_accent_enabled,
                    );
                    if ui
                        .add_enabled(
                            state.color_picker.is_none(),
                            Button::new(loc::t("Інший…", "Other…"))
                                .fill(chrome::panel())
                                .corner_radius(chrome::pill_rounding()),
                        )
                        .clicked()
                    {
                        cmd = Some(PersonalizeCmd::ChooseColor(ColorTarget::EdgeAccent));
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.colored_label(chrome::text(), loc::t("Видимість панелі", "Bar visibility"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(
                            chrome::muted(),
                            format!("{}%", (draft.bar_opacity * 100.0).round() as i32),
                        );
                    });
                });
                ui.spacing_mut().slider_width = ui.available_width();
                let bar_slider = ui.add(
                    Slider::new(&mut draft.bar_opacity, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true),
                );
                ui.horizontal(|ui| {
                    ui.colored_label(
                        chrome::text(),
                        loc::t("Видимість вікон", "Window visibility"),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.colored_label(
                            chrome::muted(),
                            format!("{}%", (draft.popout_opacity * 100.0).round() as i32),
                        );
                    });
                });
                let popout_slider = ui.add(
                    Slider::new(&mut draft.popout_opacity, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true),
                );
                let slid = bar_slider.changed() || popout_slider.changed();
                if slid || opacity_drag.is_some() {
                    let dragging = bar_slider.dragged() || popout_slider.dragged();
                    let now = ui.input(|i| i.time);
                    let last_sent = opacity_drag.map_or(f64::NEG_INFINITY, |drag| drag.2);
                    // A click / release goes out at once; a drag at most every interval.
                    let due = !dragging || now - last_sent >= SLIDER_DEBOUNCE_SECS;
                    let differs = (draft.bar_opacity - settings.bar_opacity).abs() > f32::EPSILON
                        || (draft.popout_opacity - settings.popout_opacity).abs() > f32::EPSILON;
                    if due && differs {
                        appearance_changed = true;
                    }
                    opacity_drag = dragging.then_some((
                        draft.bar_opacity,
                        draft.popout_opacity,
                        if due { now } else { last_sent },
                    ));
                    ui.data_mut(|data| match opacity_drag {
                        Some(drag) => data.insert_temp(opacity_drag_id, drag),
                        None => data.remove::<(f32, f32, f64)>(opacity_drag_id),
                    });
                }
                ui.label(
                    RichText::new(loc::t(
                        "Прозорим стає лише тло — значки й вміст лишаються чіткими; при 0 % видно тільки контур і вміст. Вікна: Personalize / Files / Дисплей / Оновлення / Панель керування.",
                        "Only the background fades — icons and content stay solid; at 0 % just the outline and the content show. Windows: Personalize / Files / Display / Update / Control Panel.",
                    ))
                    .color(chrome::muted())
                    .size(12.0),
                );
            });
            if appearance_changed && matches!(bar_cmd, BarCmd::None) {
                draft.normalize_opacity();
                bar_cmd = BarCmd::ReplaceSettings(draft);
            }
            }

            if !state.status.is_empty() {
                ui.label(RichText::new(&state.status).color(chrome::muted()));
            }
        });
    if cmd.is_none() && next != view {
        cmd = Some(PersonalizeCmd::View(next));
    }
    // Header / tab clicks first; otherwise whatever the «Панель» page changed.
    cmd.map_or(bar_cmd, BarCmd::Personalize)
}

/// Wallpaper picker card (DIP): the thumbnail above one line of file name.
const WALLPAPER_CARD_DIP: Vec2 = Vec2::new(132.0, 112.0);
const WALLPAPER_THUMB_DIP: Vec2 = Vec2::new(124.0, 78.0);
/// Pictures of one folder that get a thumbnail; the rest show as plain cards.
const WALLPAPER_THUMB_LIMIT: usize = 240;
const WALLPAPER_THUMB_WORKERS: usize = 3;
const GLYPH_FOLDER: &str = "\u{E8B7}";

/// Decode the thumbnails of `pictures` off the UI thread, a few at a time; each comes back
/// as `UserEvent::WallpaperThumb`. The workers stop once `live` moves past `generation`.
fn spawn_wallpaper_thumbs(
    proxy: EventLoopProxy<UserEvent>,
    pictures: Vec<PathBuf>,
    generation: u64,
    live: Arc<AtomicU64>,
) {
    let pictures = Arc::new(pictures);
    for worker in 0..WALLPAPER_THUMB_WORKERS.min(pictures.len()) {
        let (proxy, pictures, live) = (proxy.clone(), Arc::clone(&pictures), Arc::clone(&live));
        std::thread::spawn(move || {
            for path in pictures.iter().skip(worker).step_by(WALLPAPER_THUMB_WORKERS) {
                if live.load(AtomicOrdering::Relaxed) != generation {
                    return;
                }
                let event = UserEvent::WallpaperThumb {
                    generation,
                    path: path.clone(),
                    thumb: personalization::wallpaper_thumb(path),
                };
                if proxy.send_event(event).is_err() {
                    return;
                }
            }
        });
    }
}

/// X1 — the «Відео» part of the background card: the file, «Огляд…», when to hold.
fn paint_video_wallpaper_options(
    ui: &mut egui::Ui,
    state: &PersonalizeState,
    cmd: &mut Option<PersonalizeCmd>,
) {
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                state.color_picker.is_none(),
                Button::new(loc::t("Огляд…", "Browse…"))
                    .fill(chrome::panel())
                    .corner_radius(chrome::pill_rounding()),
            )
            .clicked()
        {
            *cmd = Some(PersonalizeCmd::BrowseVideo);
        }
        let path = state.video.path.as_deref();
        let name = path
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        let label = ui.add(
            egui::Label::new(
                RichText::new(name.as_deref().unwrap_or(loc::t("(не вибрано)", "(none)")))
                    .color(chrome::text()),
            )
            .truncate(),
        );
        if let Some(path) = path {
            label.on_hover_text(path.to_string_lossy());
        }
    });
    let (mut battery, mut remote) = (state.video.pause_on_battery, state.video.pause_in_remote);
    let battery_changed = ui
        .checkbox(
            &mut battery,
            loc::t(
                "Пауза від батареї та в режимі енергозбереження",
                "Pause on battery and with energy saver",
            ),
        )
        .changed();
    let remote_changed = ui
        .checkbox(
            &mut remote,
            loc::t("Пауза у віддаленому сеансі (RDP)", "Pause in a remote session (RDP)"),
        )
        .changed();
    if battery_changed || remote_changed {
        *cmd = Some(PersonalizeCmd::VideoPause { battery, remote });
    }
    ui.label(
        RichText::new(loc::t(
            "Відео заповнює кожен монітор і йде по колу без звуку. Коли стіл закривають вікна              на весь екран або сеанс заблоковано, воно стоїть і не навантажує систему.              Зображення або колір, вибрані раніше, лишаються запасними.",
            "The video fills every monitor and loops without sound. While full-screen windows              cover the desktop or the session is locked it holds still and costs nothing.              The picture or colour chosen before stays as the fallback.",
        ))
        .color(chrome::muted())
        .size(12.0),
    );
}

/// M3 — the in-app wallpaper picker, in the Personalize window in place of its pages:
/// places, breadcrumbs, subfolders, then picture cards (JPG / PNG / BMP). A click marks a
/// picture, a double click or «Вибрати» (Enter) applies it; «Скасувати» (Esc) goes back.
fn paint_wallpaper_picker(ui: &mut egui::Ui, picker: &WallpaperPicker) -> Option<PersonalizeCmd> {
    /// The marked name and the two buttons under the list.
    const FOOTER_DIP: f32 = 48.0;
    let mut cmd = None;
    ui.horizontal_wrapped(|ui| {
        for place in &picker.places {
            let here = place.path == picker.cwd;
            if chrome_pill_on(ui, &place.name, here, chrome::elevated()).clicked() && !here {
                cmd = Some(PersonalizeCmd::PickerGoto(place.path.clone()));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        if let Some(parent) = picker.cwd.parent() {
            if ui
                .add(
                    Button::new("↑")
                        .fill(chrome::elevated())
                        .min_size(Vec2::new(36.0, 28.0))
                        .sense(Sense::click()),
                )
                .on_hover_text(loc::t("Вгору", "Up"))
                .clicked()
            {
                cmd = Some(PersonalizeCmd::PickerGoto(parent.to_path_buf()));
            }
        }
        for (i, crumb) in picker.crumbs.iter().enumerate() {
            if i > 0 {
                ui.label(RichText::new("›").color(chrome::muted()));
            }
            let last = i + 1 == picker.crumbs.len();
            let button = ui.add(
                Button::new(RichText::new(&crumb.name).color(chrome::text()).size(12.0))
                    .fill(if last {
                        chrome::selected()
                    } else {
                        chrome::elevated()
                    })
                    .sense(Sense::click())
                    .corner_radius(chrome::row_rounding()),
            );
            if button.clicked() && !last {
                cmd = Some(PersonalizeCmd::PickerGoto(crumb.path.clone()));
            }
        }
    });
    egui::ScrollArea::vertical()
        .id_salt(("liteshell-wallpaper-picker", &picker.cwd))
        .max_height((ui.available_height() - FOOTER_DIP).max(120.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some(error) = &picker.error {
                ui.label(RichText::new(error).color(chrome::muted()));
            }
            for dir in &picker.dirs {
                if wallpaper_folder_row(ui, &dir.name).clicked() {
                    cmd = Some(PersonalizeCmd::PickerGoto(dir.path.clone()));
                }
            }
            if picker.pictures.is_empty() {
                if picker.error.is_none() {
                    let empty = if picker.videos {
                        loc::t(
                            "У цій папці немає відео (MP4, MOV, WMV, AVI, MKV).",
                            "No videos in this folder (MP4, MOV, WMV, AVI, MKV).",
                        )
                    } else {
                        loc::t(
                            "У цій папці немає зображень (JPG, PNG, BMP).",
                            "No pictures in this folder (JPG, PNG, BMP).",
                        )
                    };
                    ui.label(RichText::new(empty).color(chrome::muted()));
                }
                return;
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                for picture in &picker.pictures {
                    let marked = picker.selected.as_deref() == Some(picture.path.as_path());
                    let card =
                        wallpaper_card(ui, &picture.name, picker.thumbs.get(&picture.path), marked);
                    if card.double_clicked() {
                        cmd = Some(PersonalizeCmd::PickerChoose(picture.path.clone()));
                    } else if card.clicked() && !marked {
                        cmd = Some(PersonalizeCmd::PickerSelect(picture.path.clone()));
                    }
                }
            });
        });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let choose = ui.add_enabled(
                picker.selected.is_some(),
                Button::new(RichText::new(loc::t("Вибрати", "Choose")).color(chrome::panel()))
                    .fill(chrome::selected())
                    .corner_radius(chrome::pill_rounding())
                    .min_size(Vec2::new(104.0, 30.0)),
            );
            if choose.clicked() {
                cmd = picker.selected.clone().map(PersonalizeCmd::PickerChoose);
            }
            if ui
                .add(
                    Button::new(RichText::new(loc::t("Скасувати", "Cancel")).color(chrome::text()))
                        .fill(chrome::elevated())
                        .corner_radius(chrome::pill_rounding())
                        .min_size(Vec2::new(104.0, 30.0)),
                )
                .clicked()
            {
                cmd = Some(PersonalizeCmd::PickerCancel);
            }
            let name = picker
                .selected
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned());
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(name.as_deref().unwrap_or(if picker.videos {
                            loc::t("Виберіть відео.", "Choose a video.")
                        } else {
                            loc::t("Виберіть зображення.", "Choose a picture.")
                        }))
                        .color(chrome::muted()),
                    )
                    .truncate(),
                );
            });
        });
    });
    if cmd.is_none() && ui.input(|i| i.key_pressed(Key::Enter)) {
        cmd = picker.selected.clone().map(PersonalizeCmd::PickerChoose);
    }
    cmd
}

/// Subfolder row of the wallpaper picker: folder glyph + name on an elevated strip.
fn wallpaper_folder_row(ui: &mut egui::Ui, name: &str) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let fill = if response.hovered() {
        chrome::hover()
    } else {
        chrome::elevated()
    };
    ui.painter().rect_filled(rect, chrome::row_rounding(), fill);
    ui.painter().text(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        GLYPH_FOLDER,
        FontId::new(14.0, chrome::glyph_family()),
        chrome::muted(),
    );
    let label = Rect::from_min_max(
        Pos2::new(rect.left() + 36.0, rect.top()),
        Pos2::new(rect.right() - 12.0, rect.bottom()),
    );
    ui.painter()
        .with_clip_rect(label.intersect(ui.clip_rect()))
        .text(
            label.left_center(),
            egui::Align2::LEFT_CENTER,
            name,
            FontId::proportional(13.0),
            chrome::text(),
        );
    response
}

/// Picture card of the wallpaper picker: the thumbnail cropped to cover its frame (a dark
/// frame until it is decoded), the file name under it, an accent ring when marked.
fn wallpaper_card(
    ui: &mut egui::Ui,
    name: &str,
    thumb: Option<&TextureHandle>,
    marked: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(WALLPAPER_CARD_DIP, Sense::click());
    let fill = if response.hovered() {
        chrome::hover()
    } else {
        chrome::elevated()
    };
    ui.painter().rect_filled(rect, chrome::row_rounding(), fill);
    let frame = Rect::from_min_size(rect.min + Vec2::splat(4.0), WALLPAPER_THUMB_DIP);
    match thumb {
        Some(texture) => {
            let size = texture.size_vec2();
            let (u0, v0, u1, v1) =
                personalization::cover_uv(size.x, size.y, frame.width(), frame.height());
            Image::new((texture.id(), frame.size()))
                .uv(Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u1, v1)))
                .corner_radius(egui::CornerRadius::same(8))
                .paint_at(ui, frame);
        }
        None => {
            ui.painter().rect_filled(frame, 8.0, chrome::panel());
        }
    }
    let label = Rect::from_min_max(
        Pos2::new(frame.left() + 2.0, frame.bottom()),
        Pos2::new(frame.right() - 2.0, rect.bottom()),
    );
    ui.painter()
        .with_clip_rect(label.intersect(ui.clip_rect()))
        .text(
            label.left_center(),
            egui::Align2::LEFT_CENTER,
            name,
            FontId::proportional(12.0),
            chrome::text(),
        );
    if marked {
        ui.painter().rect_stroke(
            rect,
            chrome::row_rounding(),
            Stroke::new(2.0_f32, chrome::accent()),
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(name)
}

fn paint_winx_panel(ui: &mut egui::Ui) -> BarCmd {
    let mut cmd = BarCmd::None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
        for item in winx::ITEMS {
            if item.separator_before {
                ui.separator();
            }
            if item.id == "shutdown" {
                ui.menu_button(winx::label(item), |ui| {
                    // Sleep / Hibernate as the shutdown settings show them (`power_page`).
                    let (sleep, hibernate, _) = crate::power_page::menu_items();
                    if sleep && ui.button(loc::t("Сон", "Sleep")).clicked() {
                        cmd = BarCmd::WinXLaunch("sleep");
                        ui.close();
                    }
                    if hibernate && ui.button(loc::t("Гібернація", "Hibernate")).clicked() {
                        cmd = BarCmd::WinXLaunch("hibernate");
                        ui.close();
                    }
                    if ui.button(loc::t("Завершити роботу", "Shut down")).clicked() {
                        cmd = BarCmd::WinXLaunch("shutdown_s");
                        ui.close();
                    }
                    if ui.button(loc::t("Перезавантажити", "Restart")).clicked() {
                        cmd = BarCmd::WinXLaunch("shutdown_r");
                        ui.close();
                    }
                    if ui.button(loc::t("Вийти", "Sign out")).clicked() {
                        cmd = BarCmd::WinXLaunch("shutdown_l");
                        ui.close();
                    }
                });
                continue;
            }
            if ui
                .add(
                    Button::new(winx::label(item))
                        .fill(chrome::elevated())
                        .sense(Sense::click())
                        .min_size(Vec2::new(ui.available_width(), 28.0)),
                )
                .clicked()
            {
                cmd = BarCmd::WinXLaunch(item.id);
            }
        }
    });
    cmd
}

fn windows_of_same_app(tasks: &[TaskEntry], hwnd: isize) -> Vec<(isize, String)> {
    let Some(anchor) = tasks.iter().position(|task| task.hwnd == hwnd) else {
        return Vec::new();
    };
    let paths: Vec<&str> = tasks.iter().map(|task| task.exe_path.as_str()).collect();
    bar_logic::same_app_indexes(&paths, anchor)
        .into_iter()
        .filter_map(|index| {
            let task = tasks.get(index)?;
            Some((
                task.hwnd,
                bar_logic::short_task_label(&task.title, &task.exe_path),
            ))
        })
        .collect()
}

fn paint_task_menu(
    ui: &mut egui::Ui,
    hwnd: isize,
    path: &str,
    title: &str,
    pinned: bool,
    windows: &[(isize, String)],
    recent: &[jumplist::RecentItem],
) -> BarCmd {
    let mut cmd = BarCmd::None;
    ui.set_max_width(ui.available_width());
    ui.label(
        RichText::new(title)
            .color(chrome::text())
            .size(15.0)
            .strong(),
    );
    // Native-ish order for LiteShell: actions first, recent/windows history below.
    ui.add_space(4.0);
    if let Some(next) = paint_task_menu_actions(ui, hwnd, path, title, pinned, windows) {
        cmd = next;
    }
    if !recent.is_empty() || windows.len() > 1 {
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        let list_cap = (ui.available_height() - 24.0)
            .clamp(80.0, TASK_MENU_LIST_MAX_DIP);
        egui::ScrollArea::vertical()
            .id_salt("task-menu-body")
            .max_height(list_cap)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let list_cmd = paint_task_menu_lists(ui, hwnd, path, windows, recent);
                if !matches!(list_cmd, BarCmd::None) {
                    cmd = list_cmd;
                }
            });
    }
    cmd
}

fn paint_task_menu_lists(
    ui: &mut egui::Ui,
    hwnd: isize,
    path: &str,
    windows: &[(isize, String)],
    recent: &[jumplist::RecentItem],
) -> BarCmd {
    let mut cmd = BarCmd::None;
    if windows.len() > 1 {
        ui.add_space(4.0);
        ui.colored_label(chrome::muted(), loc::t("Вікна", "Windows"));
        let cycle_hwnds: Vec<isize> = windows.iter().map(|(window_hwnd, _)| *window_hwnd).collect();
        let cycle_paths: Vec<&str> = vec![path; cycle_hwnds.len()];
        for (window_hwnd, window_title) in windows {
            let row = ui
                .add_sized(
                    Vec2::new(ui.available_width(), 32.0),
                    Button::new(RichText::new(window_title).color(chrome::text()).size(13.0))
                        .fill(if *window_hwnd == hwnd {
                            chrome::selected()
                        } else {
                            chrome::elevated()
                        })
                        .sense(Sense::click())
                        .corner_radius(chrome::row_rounding()),
                )
                .on_hover_cursor(egui::CursorIcon::Default);
            let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
            if row.middle_clicked() {
                cmd = BarCmd::CloseWindow(*window_hwnd);
            } else if let Some(next) = task_primary_cmd(
                row.clicked(),
                ctrl,
                shift,
                path,
                &cycle_hwnds,
                &cycle_paths,
                *window_hwnd,
            ) {
                cmd = next;
            } else if row.clicked() {
                cmd = BarCmd::Activate(*window_hwnd);
            }
        }
        ui.add_space(4.0);
    }
    if !recent.is_empty() {
        ui.add_space(4.0);
        ui.colored_label(chrome::muted(), loc::t("Недавні", "Recent"));
        for item in recent {
            let tip = format!(
                "{}\n{}",
                item.target,
                loc::t(
                    "Shift — знову · Ctrl+Shift — від адміна · ПКМ: розташування · СКМ: прибрати",
                    "Shift — again · Ctrl+Shift — run as admin · Right-click: location · Middle: remove",
                )
            );
            let row = ui
                .add_sized(
                    Vec2::new(ui.available_width(), 32.0),
                    Button::new(RichText::new(&item.label).color(chrome::text()).size(13.0))
                        .fill(chrome::elevated())
                        .sense(Sense::click())
                        .corner_radius(chrome::row_rounding()),
                )
                .on_hover_text(tip);
            let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
            if row.middle_clicked() {
                cmd = BarCmd::RemoveRecent {
                    app_path: path.to_string(),
                    target: item.target.clone(),
                };
            } else if row.secondary_clicked() {
                cmd = BarCmd::OpenFileLocation(item.target.clone());
            } else if let Some(next) = task_primary_cmd(
                row.clicked(),
                ctrl,
                shift,
                &item.target,
                &[],
                &[],
                0,
            ) {
                cmd = next;
            } else if row.clicked() {
                cmd = BarCmd::LaunchExe(item.target.clone());
            }
        }
        ui.add_space(4.0);
    }
    cmd
}

fn paint_task_menu_actions(
    ui: &mut egui::Ui,
    hwnd: isize,
    path: &str,
    title: &str,
    pinned: bool,
    windows: &[(isize, String)],
) -> Option<BarCmd> {
    let mut cmd = None;
    let row_w = ui.available_width();
    let row_h = 32.0;
    let action = |ui: &mut egui::Ui, label: &str| {
        ui.add_sized(
            Vec2::new(row_w, row_h),
            Button::new(RichText::new(label).color(chrome::text()).size(13.0))
                .fill(chrome::elevated())
                .sense(Sense::click())
                .corner_radius(chrome::row_rounding()),
        )
    };
    let pin_label = if pinned {
        loc::t("Відкріпити", "Unpin from taskbar")
    } else {
        loc::t("Закріпити", "Pin to taskbar")
    };
    if !path.is_empty() && action(ui, pin_label).clicked() {
        cmd = Some(BarCmd::TogglePin {
            path: path.to_string(),
            title: title.to_string(),
        });
    }
    if !path.is_empty()
        && action(
            ui,
            loc::t("Відкрити нове вікно", "Open new window"),
        )
        .clicked()
    {
        cmd = Some(BarCmd::OpenNewWindow(path.to_string()));
    }
    if !path.is_empty()
        && action(
            ui,
            loc::t("Відкрити розташування файлу", "Open file location"),
        )
        .clicked()
    {
        cmd = Some(BarCmd::OpenFileLocation(path.to_string()));
    }
    if !path.is_empty()
        && action(
            ui,
            loc::t("Запуск від імені адміністратора", "Run as administrator"),
        )
        .clicked()
    {
        cmd = Some(BarCmd::RunAs(path.to_string()));
    }
    if hwnd != 0 && action(ui, loc::t("Закрити", "Close")).clicked() {
        cmd = Some(BarCmd::CloseWindow(hwnd));
    }
    if windows.len() > 1 && action(ui, loc::t("Закрити всі", "Close all")).clicked() {
        cmd = Some(BarCmd::CloseWindows(
            windows.iter().map(|(hwnd, _)| *hwnd).collect(),
        ));
    }
    cmd
}

#[derive(Clone)]
struct BarSlot {
    title: String,
    exe: String,
    hwnd: isize,
    running: bool,
    pinned: bool,
    /// All live windows behind this tile (for Ctrl-cycle when combined).
    group_hwnds: Vec<isize>,
}

fn filter_slots_for_display(
    slots: &[BarSlot],
    monitor: RECT,
    mode: TaskbarAppsOn,
    is_primary: bool,
) -> Vec<BarSlot> {
    match mode {
        TaskbarAppsOn::AllDisplays => slots.to_vec(),
        TaskbarAppsOn::MainAndOpen if is_primary => slots.to_vec(),
        TaskbarAppsOn::MainAndOpen | TaskbarAppsOn::OpenOnly => slots
            .iter()
            .filter_map(|slot| filter_slot_to_monitor(slot, monitor, is_primary, mode))
            .collect(),
    }
}

fn filter_slot_to_monitor(
    slot: &BarSlot,
    monitor: RECT,
    is_primary: bool,
    mode: TaskbarAppsOn,
) -> Option<BarSlot> {
    if slot.hwnd == 0 {
        return is_primary.then(|| slot.clone());
    }
    let group: Vec<isize> = slot
        .group_hwnds
        .iter()
        .copied()
        .filter(|hwnd| {
            taskbar::window_monitor_rect(*hwnd)
                .is_some_and(|rect| work_area::same_monitor_rect(rect, monitor))
        })
        .collect();
    if group.is_empty() {
        if matches!(mode, TaskbarAppsOn::OpenOnly) && is_primary && slot.pinned {
            return Some(BarSlot {
                title: slot.title.clone(),
                exe: slot.exe.clone(),
                hwnd: 0,
                running: false,
                pinned: true,
                group_hwnds: Vec::new(),
            });
        }
        return None;
    }
    let hwnd = if group.contains(&slot.hwnd) {
        slot.hwnd
    } else {
        group[0]
    };
    Some(BarSlot {
        title: slot.title.clone(),
        exe: slot.exe.clone(),
        hwnd,
        running: true,
        pinned: slot.pinned,
        group_hwnds: group,
    })
}

fn merge_bar_slots(
    pins: &[Pin],
    tasks: &[TaskEntry],
    hwnd_order: &mut HashMap<isize, u64>,
    hwnd_order_seq: &mut u64,
    combine: CombineButtons,
    foreground: isize,
) -> Vec<BarSlot> {
    for task in tasks {
        if task.hwnd != 0 {
            taskbar::remember_hwnd(hwnd_order, hwnd_order_seq, task.hwnd);
        }
    }
    let live: Vec<isize> = tasks.iter().map(|task| task.hwnd).collect();
    taskbar::prune_hwnd_order(hwnd_order, &live);

    let mut slots = Vec::new();
    let mut shown: HashSet<isize> = HashSet::new();
    for pin in pins {
        let mut matches: Vec<&TaskEntry> = tasks
            .iter()
            .filter(|task| pins::pin_matches_task(&pin.path, &pin.title, &task.exe_path, &task.title))
            .collect();
        matches.sort_by_key(|task| hwnd_order.get(&task.hwnd).copied().unwrap_or(u64::MAX));
        if matches.is_empty() {
        slots.push(BarSlot {
                title: pin.title.clone(),
            exe: pin.path.clone(),
                hwnd: 0,
                running: false,
            pinned: true,
                group_hwnds: Vec::new(),
            });
            continue;
        }
        if combine == CombineButtons::Always {
            let chosen = pick_combined_task(&matches, foreground);
            let group_hwnds: Vec<isize> = matches.iter().map(|task| task.hwnd).collect();
            for task in &matches {
                shown.insert(task.hwnd);
            }
            slots.push(BarSlot {
                title: if matches.len() == 1 {
                    bar_logic::short_task_label(&chosen.title, &chosen.exe_path)
                } else {
                    pin.title.clone()
                },
                exe: pin.path.clone(),
                hwnd: chosen.hwnd,
                running: true,
                pinned: true,
                group_hwnds,
            });
            continue;
        }
        for task in matches {
            if !shown.insert(task.hwnd) {
                continue;
            }
            slots.push(BarSlot {
                title: bar_logic::short_task_label(&task.title, &task.exe_path),
                exe: pin.path.clone(),
                hwnd: task.hwnd,
                running: true,
                pinned: true,
                group_hwnds: vec![task.hwnd],
            });
        }
    }
    let mut unpinned: Vec<&TaskEntry> = tasks
        .iter()
        .filter(|task| !shown.contains(&task.hwnd))
        .collect();
    unpinned.sort_by_key(|task| hwnd_order.get(&task.hwnd).copied().unwrap_or(u64::MAX));
    if combine == CombineButtons::Always {
        for task in unpinned {
            if shown.contains(&task.hwnd) {
                continue;
            }
            let mut group: Vec<&TaskEntry> = tasks
                .iter()
                .filter(|other| {
                    !shown.contains(&other.hwnd)
                        && other.exe_path.eq_ignore_ascii_case(&task.exe_path)
        })
        .collect();
            group.sort_by_key(|entry| hwnd_order.get(&entry.hwnd).copied().unwrap_or(u64::MAX));
            let chosen = pick_combined_task(&group, foreground);
            let group_hwnds: Vec<isize> = group.iter().map(|entry| entry.hwnd).collect();
            for entry in &group {
                shown.insert(entry.hwnd);
            }
            slots.push(BarSlot {
                title: bar_logic::short_task_label(&chosen.title, &chosen.exe_path),
                exe: chosen.exe_path.clone(),
                hwnd: chosen.hwnd,
                running: true,
                pinned: false,
                group_hwnds,
            });
        }
    } else {
    for task in unpinned {
        slots.push(BarSlot {
                title: bar_logic::short_task_label(&task.title, &task.exe_path),
            exe: task.exe_path.clone(),
            hwnd: task.hwnd,
            running: true,
            pinned: false,
                group_hwnds: vec![task.hwnd],
        });
        }
    }
    slots
}

fn pick_combined_task<'a>(matches: &[&'a TaskEntry], foreground: isize) -> &'a TaskEntry {
    matches
        .iter()
        .find(|task| task.hwnd == foreground)
        .copied()
        .unwrap_or(matches[0])
}

const START_TOGGLE_DEBOUNCE: Duration = Duration::from_millis(150);
const START_FOCUS_HIDE_GUARD: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartToggle {
    Show,
    Hide,
    Ignore,
}

/// Win key, hotkey and Start-mark click share this: visible → hide, else show. A second
/// fire inside the debounce, or a click that already closed Start by focus loss, is dropped.
fn start_toggle_action(
    visible: bool,
    since_last_toggle: Option<Duration>,
    since_focus_hide: Option<Duration>,
) -> StartToggle {
    if since_last_toggle.is_some_and(|d| d < START_TOGGLE_DEBOUNCE) {
        return StartToggle::Ignore;
    }
    if visible {
        return StartToggle::Hide;
    }
    if since_focus_hide.is_some_and(|d| d < START_FOCUS_HIDE_GUARD) {
        return StartToggle::Ignore;
    }
    StartToggle::Show
}

#[cfg(test)]
mod cascade_tests {
    use super::cascade_position;

    const WORK: (i32, i32, i32, i32) = (0, 72, 2560, 1600);

    #[test]
    fn steps_from_the_window_before_and_stays_on_screen() {
        assert_eq!(cascade_position((100, 200), (1400, 900), WORK, 48), (148, 248));
        // At the bottom right: back to the work area's corner.
        assert_eq!(cascade_position((1100, 690), (1400, 900), WORK, 48), (48, 120));
        // A minimised window's parking spot never leaks into the new one.
        assert_eq!(cascade_position((-32000, -32000), (1400, 900), WORK, 48), (48, 120));
        // Bigger than the work area: centred (from its top-left).
        assert_eq!(cascade_position((0, 0), (3000, 2000), WORK, 48), (0, 72));
    }
}

#[cfg(test)]
mod start_toggle_tests {
    use super::*;

    fn ms(n: u64) -> Option<Duration> {
        Some(Duration::from_millis(n))
    }

    #[test]
    fn toggles_by_visibility() {
        assert_eq!(start_toggle_action(false, None, None), StartToggle::Show);
        assert_eq!(start_toggle_action(true, None, None), StartToggle::Hide);
        assert_eq!(start_toggle_action(true, ms(400), None), StartToggle::Hide);
        assert_eq!(start_toggle_action(false, ms(400), ms(900)), StartToggle::Show);
    }

    #[test]
    fn double_fire_is_dropped() {
        assert_eq!(start_toggle_action(true, ms(20), None), StartToggle::Ignore);
        assert_eq!(start_toggle_action(false, ms(149), None), StartToggle::Ignore);
        assert_eq!(start_toggle_action(false, ms(150), None), StartToggle::Show);
    }

    #[test]
    fn click_that_closed_start_does_not_reopen() {
        assert_eq!(start_toggle_action(false, ms(900), ms(30)), StartToggle::Ignore);
        assert_eq!(start_toggle_action(false, ms(900), ms(250)), StartToggle::Show);
    }
}

#[cfg(test)]
mod legacy_gl_tests {
    use super::*;

    #[test]
    fn legacy_intel_driver_is_detected() {
        assert!(legacy_gl_frame("Intel", "3.3.0 - Build 20.19.15.5171"));
        assert!(legacy_gl_frame("Intel", "4.3.0 - Build 10.18.14.5074"));
        assert!(!legacy_gl_frame("Intel", "4.6.0 - Build 31.0.101.5590"));
        assert!(!legacy_gl_frame("Intel", "4.6.0 - Build 27.20.100.9664"));
        assert!(!legacy_gl_frame("NVIDIA Corporation", "4.6.0 NVIDIA 560.94"));
        assert!(!legacy_gl_frame("Intel", "4.6.0"));
    }

    #[test]
    fn legacy_intel_builds() {
        assert!(legacy_intel_build("20.19.15.5171"));
        assert!(!legacy_intel_build("27.20.20913.2000"));
        assert!(!legacy_intel_build("31.0.101.5590"));
        assert!(!legacy_intel_build(""));
    }
}

#[cfg(test)]
mod bar_slot_tests {
    use super::*;

    fn task(hwnd: isize, exe: &str, title: &str) -> TaskEntry {
        TaskEntry {
            hwnd,
            title: title.into(),
            exe_path: exe.into(),
            iconic: false,
        }
    }

    #[test]
    fn bar_slots_keep_pin_order_and_sticky_hwnds() {
        let pins = vec![Pin {
            path: r"C:\Windows\notepad.exe".into(),
            title: "Notepad".into(),
        }];
        let z_order = vec![
            task(30, r"C:\Windows\System32\calc.exe", "Calc"),
            task(10, r"C:\Windows\notepad.exe", "Untitled"),
            task(20, r"C:\Windows\System32\cmd.exe", "cmd"),
        ];
        let mut map = HashMap::new();
        let mut seq = 0;
        let first = merge_bar_slots(
            &pins,
            &z_order,
            &mut map,
            &mut seq,
            CombineButtons::Never,
            0,
        );
        assert_eq!(first[0].exe, r"C:\Windows\notepad.exe");
        assert!(first[0].pinned && first[0].running);
        assert_eq!(first[1].hwnd, 30);
        assert_eq!(first[2].hwnd, 20);

        let shuffled = vec![
            task(20, r"C:\Windows\System32\cmd.exe", "cmd"),
            task(30, r"C:\Windows\System32\calc.exe", "Calc"),
            task(10, r"C:\Windows\notepad.exe", "Untitled"),
        ];
        let second = merge_bar_slots(
            &pins,
            &shuffled,
            &mut map,
            &mut seq,
            CombineButtons::Never,
            0,
        );
        assert_eq!(second[1].hwnd, 30);
        assert_eq!(second[2].hwnd, 20);
    }

    #[test]
    fn task_tiles_are_compact_icon_only_size() {
        assert!((32.0..=40.0).contains(&chrome::tile_size()));
        assert!(chrome::bar_icon_size() < chrome::tile_size());
        assert_eq!(chrome::bar_height(), 48.0);
    }

    #[test]
    fn same_exe_windows_keep_separate_tiles() {
        let pins: Vec<Pin> = Vec::new();
        let tasks = vec![
            task(1, r"C:\app.exe", "One"),
            task(2, r"C:\app.exe", "Two"),
            task(3, r"C:\other.exe", "Other"),
        ];
        let mut map = HashMap::new();
        let mut seq = 0;
        let slots = merge_bar_slots(
            &pins,
            &tasks,
            &mut map,
            &mut seq,
            CombineButtons::Never,
            0,
        );
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0].hwnd, 1);
        assert_eq!(slots[1].hwnd, 2);
        assert_eq!(slots[2].hwnd, 3);
    }

    #[test]
    fn always_combine_collapses_same_exe() {
        let pins: Vec<Pin> = Vec::new();
        let tasks = vec![
            task(1, r"C:\app.exe", "One"),
            task(2, r"C:\app.exe", "Two"),
            task(3, r"C:\other.exe", "Other"),
        ];
        let mut map = HashMap::new();
        let mut seq = 0;
        let slots = merge_bar_slots(
            &pins,
            &tasks,
            &mut map,
            &mut seq,
            CombineButtons::Always,
            2,
        );
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].hwnd, 2);
        assert_eq!(slots[0].group_hwnds, vec![1, 2]);
        assert_eq!(slots[1].hwnd, 3);
        assert_eq!(slots[1].group_hwnds, vec![3]);
    }

    #[test]
    fn pinned_exe_keeps_every_open_window() {
        let pins = vec![Pin {
            path: r"C:\Windows\explorer.exe".into(),
            title: "Explorer".into(),
        }];
        let tasks = vec![
            task(11, r"C:\Windows\explorer.exe", "Downloads"),
            task(12, r"C:\Windows\explorer.exe", "Desktop"),
        ];
        let mut map = HashMap::new();
        let mut seq = 0;
        let slots = merge_bar_slots(
            &pins,
            &tasks,
            &mut map,
            &mut seq,
            CombineButtons::Never,
            0,
        );
        assert_eq!(slots.len(), 2);
        assert!(slots.iter().all(|slot| slot.pinned && slot.running));
        assert_eq!(slots[0].hwnd, 11);
        assert_eq!(slots[1].hwnd, 12);

        let combined = merge_bar_slots(
            &pins,
            &tasks,
            &mut map,
            &mut seq,
            CombineButtons::Always,
            12,
        );
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].hwnd, 12);
        assert_eq!(combined[0].group_hwnds, vec![11, 12]);
        assert_eq!(combined[0].title, "Explorer");
    }

    #[test]
    fn quick_access_pins_show_without_running_tasks() {
        let pins = vec![
            Pin {
                path: r"C:\QuickLaunch\Chrome.lnk".into(),
                title: "Chrome".into(),
            },
            Pin {
                path: r"C:\QuickLaunch\Edge.lnk".into(),
                title: "Edge".into(),
            },
        ];
        let mut map = HashMap::new();
        let mut seq = 0;
        let slots = merge_bar_slots(
            &pins,
            &[],
            &mut map,
            &mut seq,
            CombineButtons::Never,
            0,
        );
        assert_eq!(slots.len(), 2);
        assert!(slots.iter().all(|slot| slot.pinned));
        assert_eq!(slots[0].title, "Chrome");
        assert_eq!(slots[1].title, "Edge");
    }

    #[test]
    fn open_window_labels_are_not_absolute_paths() {
        let pins: Vec<Pin> = Vec::new();
        let tasks = vec![task(
            1,
            r"C:\Windows\explorer.exe",
            r"C:\Users\me\Documents",
        )];
        let mut map = HashMap::new();
        let mut seq = 0;
        let slots = merge_bar_slots(
            &pins,
            &tasks,
            &mut map,
            &mut seq,
            CombineButtons::Never,
            0,
        );
        assert_eq!(slots[0].title, "Documents");
    }

    #[test]
    fn chromeos_running_indicator_is_not_full_tile() {
        let (x, y, w, h) = bar_logic::chromeos_running_bar(10.0, 10.0, 36.0, 36.0);
        assert!(w < 36.0);
        assert!(h < 6.0);
        assert!(x >= 10.0);
        assert!(y > 10.0);
    }
}

fn pin_path_for_item(item: &StartItem) -> String {
    if !item._target_path.is_empty() {
        item._target_path.clone()
    } else {
        item.lnk_path.to_string_lossy().into_owned()
    }
}

enum LauncherDropHit {
    App { path: String, title: String },
    Folder { id: String },
}

fn resolve_launcher_drop(
    ui: &mut egui::Ui,
    drag_mem: Id,
    hits: &[(Rect, LauncherDropHit)],
    filtered: &[&StartItem],
    folders: &[LauncherFolder],
    cmd: &mut FlyoutCmd,
) {
    if !ui.input(|i| i.pointer.primary_released()) {
        return;
    }
    let src = ui.memory_mut(|m| m.data.get_persisted::<String>(drag_mem));
    let Some(pos) = ui.input(|i| {
        i.pointer
            .latest_pos()
            .or(i.pointer.interact_pos())
            .or(i.pointer.hover_pos())
    }) else {
        return;
    };
    let logic_hits: Vec<(f32, f32, f32, f32, bar_logic::LauncherHit)> = hits
        .iter()
        .map(|(rect, hit)| {
            let kind = match hit {
                LauncherDropHit::App { path, .. } => bar_logic::LauncherHit::App {
                    path: path.clone(),
                },
                LauncherDropHit::Folder { id } => bar_logic::LauncherHit::Folder { id: id.clone() },
            };
            (rect.min.x, rect.min.y, rect.width(), rect.height(), kind)
        })
        .collect();
    let drop = src
        .as_deref()
        .and_then(|src| bar_logic::launcher_drop_from_hits(src, pos.x, pos.y, &logic_hits));
    let Some(src) = src else {
        return;
    };
    match drop {
        Some(bar_logic::LauncherDrop::MergeFolders { source_id, target_id }) => {
            *cmd = FlyoutCmd::CombineFolders {
                source_id,
                target_id,
            };
            ui.memory_mut(|m| m.data.remove::<String>(drag_mem));
        }
        Some(bar_logic::LauncherDrop::MergeApps { target_path }) => {
            if bar_logic::is_launcher_folder_id(&src) {
                if let Some(item) = folder_item_from_launcher_path(&target_path, folders, filtered) {
                    *cmd = FlyoutCmd::MergeFolder {
                        a: item,
                        b: FolderItem {
                            path: String::new(),
                            title: String::new(),
                        },
                        into_folder: Some(src),
                    };
                    ui.memory_mut(|m| m.data.remove::<String>(drag_mem));
                }
                return;
            }
            let target_title = hits.iter().find_map(|(_, hit)| match hit {
                LauncherDropHit::App { path, title } if path.eq_ignore_ascii_case(&target_path) => {
                    Some(title.clone())
                }
                _ => None,
            }).unwrap_or_else(|| target_path.clone());
            let src_title = filtered
                .iter()
                .find_map(|it| {
                    launcher_path_for_item(it)
                        .eq_ignore_ascii_case(&src)
                        .then(|| it.name.clone())
                })
                .unwrap_or_else(|| src.clone());
            *cmd = FlyoutCmd::MergeFolder {
                a: FolderItem {
                    path: target_path,
                    title: target_title,
                },
                b: FolderItem {
                    path: src,
                    title: src_title,
                },
                into_folder: None,
            };
            ui.memory_mut(|m| m.data.remove::<String>(drag_mem));
        }
        Some(bar_logic::LauncherDrop::IntoFolder { id }) => {
            if bar_logic::is_launcher_folder_id(&src) {
                if src != id {
                    *cmd = FlyoutCmd::CombineFolders {
                        source_id: src,
                        target_id: id,
                    };
                    ui.memory_mut(|m| m.data.remove::<String>(drag_mem));
                }
                return;
            }
            if let Some(item) = folder_item_from_launcher_path(&src, folders, filtered) {
                *cmd = FlyoutCmd::MergeFolder {
                    a: item,
                    b: FolderItem {
                        path: String::new(),
                        title: String::new(),
                    },
                    into_folder: Some(id),
                };
                ui.memory_mut(|m| m.data.remove::<String>(drag_mem));
            }
        }
        None => {}
    }
}

fn catalog_folder_id(name: &str) -> String {
    format!("catalog:{name}")
}

fn launcher_scroll_menu(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    ui.set_max_width(260.0);
    egui::ScrollArea::vertical()
        .max_height(chrome::LAUNCHER_MENU_MAX_DIP)
        .auto_shrink([true, true])
        .show(ui, add_contents);
}

fn paint_move_to_folder_menu(
    ui: &mut egui::Ui,
    cmd: &mut FlyoutCmd,
    path: String,
    title: String,
    from_id: Option<String>,
    folders: &[LauncherFolder],
    groups: &[StartGroup],
) {
    ui.menu_button(loc::t("Перемістити в теку", "Move to folder"), |ui| {
        launcher_scroll_menu(ui, |ui| {
            for dest in folders {
                if from_id.as_deref() == Some(dest.id.as_str()) {
                    continue;
                }
                if ui.button(&dest.title).clicked() {
                    *cmd = FlyoutCmd::MoveToFolder {
                        path: path.clone(),
                        title: title.clone(),
                        from_id: from_id.clone(),
                        to_id: dest.id.clone(),
                    };
                    ui.close();
                }
            }
            for group in groups {
                let dest_id = catalog_folder_id(&group.name);
                if from_id.as_deref() == Some(dest_id.as_str()) {
                    continue;
                }
                if ui.button(&group.name).clicked() {
                    *cmd = FlyoutCmd::MoveToFolder {
                        path: path.clone(),
                        title: title.clone(),
                        from_id: from_id.clone(),
                        to_id: dest_id,
                    };
                    ui.close();
                }
            }
        });
    });
}

fn catalog_group_folder(
    groups: &[StartGroup],
    id: &str,
    overrides: &HashMap<String, String>,
    user_folders: &[LauncherFolder],
) -> Option<LauncherFolder> {
    let name = id.strip_prefix("catalog:")?;
    if !groups.iter().any(|group| group.name == name) {
        return None;
    }
    let mut items = Vec::new();
    for group in groups {
        for item in &group.items {
            let path = launcher_path_for_item(item);
            if launcher_folders::paths_in_any_folder(user_folders, &path) {
                continue;
            }
            if category_moves::assigned(overrides, &path, group.name.as_str()) != name {
                continue;
            }
            if items
                .iter()
                .any(|existing: &FolderItem| existing.path.eq_ignore_ascii_case(&path))
            {
                continue;
            }
            items.push(FolderItem {
                path,
                title: item.name.clone(),
            });
        }
    }
    Some(LauncherFolder {
        id: id.to_string(),
        title: name.to_string(),
        items,
    })
}

/// Prefer .lnk for launcher folders / ShellExecute (stable launch path).
fn launcher_path_for_item(item: &StartItem) -> String {
    let lnk = item.lnk_path.to_string_lossy();
    if !lnk.is_empty() {
        lnk.into_owned()
    } else {
        item._target_path.clone()
    }
}

fn normalize_launcher_folder_paths(folders: &mut [LauncherFolder], groups: &[StartGroup]) {
    for folder in folders.iter_mut() {
        for item in folder.items.iter_mut() {
            if let Some(si) = groups.iter().flat_map(|g| &g.items).find(|it| {
                let lnk = it.lnk_path.to_string_lossy();
                lnk.eq_ignore_ascii_case(&item.path)
                    || it._target_path.eq_ignore_ascii_case(&item.path)
                    || (!item.path.is_empty()
                        && !it._target_path.is_empty()
                        && paths_env_equal(&item.path, &it._target_path))
            }) {
                item.path = launcher_path_for_item(si);
                if item.title.is_empty() {
                    item.title = si.name.clone();
                }
            }
        }
    }
}

fn paths_env_equal(a: &str, b: &str) -> bool {
    let ae = taskbar::expand_env_path(a);
    let be = taskbar::expand_env_path(b);
    ae.eq_ignore_ascii_case(&be)
}

fn texture_for_path(
    textures: &crate::icon_atlas::IconAtlas,
    groups: &[StartGroup],
    path: &str,
) -> Option<crate::icon_atlas::AtlasIcon> {
    for group in groups {
        for item in &group.items {
            let lnk = item.lnk_path.to_string_lossy();
            if lnk.eq_ignore_ascii_case(path)
                || item._target_path.eq_ignore_ascii_case(path)
            {
                return textures.get(&lnk);
            }
        }
    }
    textures.get(path)
}

fn folder_item_from_launcher_path(
    path: &str,
    folders: &[LauncherFolder],
    filtered: &[&StartItem],
) -> Option<FolderItem> {
    if let Some(item) = folders
        .iter()
        .flat_map(|f| f.items.iter())
        .find(|it| it.path.eq_ignore_ascii_case(path))
    {
        return Some(item.clone());
    }
    filtered.iter().find_map(|it| {
        let p = launcher_path_for_item(it);
        (p.eq_ignore_ascii_case(path)).then(|| FolderItem {
            path: p,
            title: it.name.clone(),
        })
    })
}

fn paint_launcher_app_cell(
    ui: &mut egui::Ui,
    cell_w: f32,
    icon: f32,
    tex: Option<crate::icon_atlas::AtlasIcon>,
    title: &str,
    sense: Sense,
    fill: Color32,
) -> egui::Response {
    let cell_h = bar_logic::launcher_cell_height(icon);
    let size = Vec2::new(cell_w, cell_h);
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, chrome::row_rounding(), chrome::hover());
    }
    let icon_center = Pos2::new(
        rect.center().x,
        rect.top() + bar_logic::LAUNCHER_CELL_PAD_Y + icon * 0.5,
    );
    let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(icon));
    if fill != Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(icon_rect.expand(2.0), chrome::row_rounding(), fill);
    }
    if let Some(tex) = tex {
        tex.image(Vec2::splat(icon))
            .fit_to_exact_size(Vec2::splat(icon))
            .paint_at(ui, icon_rect);
    } else {
        let letter = title
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "•".into());
        ui.painter().text(
            icon_center,
            egui::Align2::CENTER_CENTER,
            letter,
            FontId::proportional(22.0),
            chrome::text(),
        );
    }
    let mut job = LayoutJob::single_section(
        title.to_string(),
        TextFormat {
            font_id: FontId::proportional(bar_logic::LAUNCHER_LABEL_SIZE_DIP),
            color: chrome::text(),
            line_height: Some(bar_logic::LAUNCHER_LABEL_LINE_DIP),
            ..Default::default()
        },
    );
    job.wrap.max_width = cell_w;
    job.wrap.max_rows = bar_logic::LAUNCHER_LABEL_MAX_LINES;
    job.wrap.overflow_character = Some('…');
    job.halign = Align::Center;
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let label_top = icon_center.y + icon * 0.5 + 2.0;
    let label_pos = Pos2::new(rect.center().x, label_top);
    let painter = ui.painter().with_clip_rect(rect);
    painter.galley(label_pos, galley, chrome::text());
    response
}

fn paint_folder_preview(
    ui: &mut egui::Ui,
    rect: Rect,
    folder: &LauncherFolder,
    textures: &crate::icon_atlas::IconAtlas,
    groups: &[StartGroup],
    hidden: &[String],
    show_hidden: bool,
) {
    let visible: Vec<&FolderItem> = folder
        .items
        .iter()
        .filter(|item| show_hidden || !hidden_apps::contains(hidden, &item.path))
        .collect();
    let side = bar_logic::folder_preview_side(visible.len());
    let cap = side.saturating_mul(side);
    for (i, item) in visible.iter().take(cap).enumerate() {
        let (x, y, cell) = bar_logic::folder_preview_cell_grid(
            rect.left(),
            rect.top(),
            rect.width(),
            i,
            side,
        );
        let cell_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::splat(cell));
        if let Some(tex) = texture_for_path(textures, groups, &item.path) {
            tex.image(Vec2::splat(cell))
                .fit_to_exact_size(Vec2::splat(cell))
                .paint_at(ui, cell_rect);
        } else {
            let letter = item
                .title
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "•".into());
            ui.painter().text(
                cell_rect.center(),
                egui::Align2::CENTER_CENTER,
                letter,
                egui::FontId::proportional((cell * 0.55).clamp(10.0, 18.0)),
                chrome::text(),
            );
        }
    }
}

fn ensure_bar_icon(
    ctx: &egui::Context,
    textures: &mut HashMap<String, TextureHandle>,
    failed: &mut HashSet<String>,
    exe: &str,
    hwnd: isize,
    px: i32,
) {
    let key = icons::texture_key(exe, hwnd);
    if key.is_empty() || textures.contains_key(&key) || failed.contains(&key) {
        return;
    }
    let hwnd_win = if hwnd == 0 {
        HWND::default()
    } else {
        HWND(hwnd as *mut c_void)
    };
    let own = crate::page_icons::icon_of_window(hwnd).and_then(|icon| crate::page_icons::rgba(icon, px.max(1) as u32));
    let rgba = if own.is_some() {
        own
    } else if exe.to_lowercase().ends_with(".lnk") {
        icons::rgba_from_path(Path::new(exe), px)
            .or_else(|| icons::rgba_from_window(hwnd_win, exe, px))
    } else {
        icons::rgba_from_window(hwnd_win, exe, px)
            .or_else(|| icons::rgba_from_path(Path::new(exe), px))
    };
    match rgba.and_then(|pixels| icons::load_texture(ctx, &key, &pixels, px)) {
        Some(texture) => {
            textures.insert(key, texture);
        }
        None => {
            failed.insert(key);
        }
    }
}

fn ensure_tray_icon(
    ctx: &egui::Context,
    textures: &mut HashMap<String, TextureHandle>,
    icon: &TrayIcon,
    px: i32,
) {
    let key = icon.texture_key();
    if key.is_empty() || textures.contains_key(&key) {
        return;
    }
    if let Some(pixels) = icon.rgba.as_ref() {
        if let Some(texture) = icons::load_texture(ctx, &key, pixels, px) {
            textures.insert(key, texture);
            return;
        }
    }
    let hwnd_win = if icon.hwnd == 0 {
        HWND::default()
    } else {
        HWND(icon.hwnd as *mut c_void)
    };
    let rgba = icons::rgba_from_window(hwnd_win, &icon.exe, px)
        .or_else(|| icons::rgba_from_path(Path::new(&icon.exe), px));
    if let Some(pixels) = rgba {
        if let Some(texture) = icons::load_texture(ctx, &key, &pixels, px) {
            textures.insert(key, texture);
        }
    }
}

fn corner_tray_icons<'a>(
    tray_icons: &'a [TrayIcon],
    corner_keys: &[String],
) -> Vec<&'a TrayIcon> {
    let mut out = Vec::new();
    for icon in tray_icons {
        let pinned = icon.shown_on_taskbar()
            || corner_keys.iter().any(|key| key == &icon.pin_key());
        if pinned {
            out.push(icon);
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

/// `item`'s cached icon into the atlas under `key`; `false` = not there (yet).
fn load_icon_into(
    ctx: &egui::Context,
    atlas: &mut crate::icon_atlas::IconAtlas,
    key: String,
    item: &StartItem,
) -> bool {
    let Some(image) = std::fs::read(&item.icon_path)
        .ok()
        .and_then(|bytes| image::load_from_memory(&bytes).ok())
        .map(|image| image.to_rgba8())
    else {
        return false;
    };
    if !icons::pixels_visible(image.as_raw()) {
        return false;
    }
    atlas.insert(ctx, key, image.as_raw(), image.width() as usize, image.height() as usize)
}

struct MonitorGeom {
    monitor: RECT,
    scale: f32,
}

fn monitor_geom(use_cursor: bool) -> Option<MonitorGeom> {
    unsafe {
        let mut cursor = POINT::default();
        // Denied for as long as the secure desktop (lock screen, UAC) has the input — logged
        // once per such stretch, not on every call (it filled the log by hundreds of MB).
        static CURSOR_FAILING: AtomicBool = AtomicBool::new(false);
        let cursor_ok = match GetCursorPos(&mut cursor) {
            Ok(()) => {
                CURSOR_FAILING.store(false, AtomicOrdering::Relaxed);
                true
            }
            Err(err) => {
                if !CURSOR_FAILING.swap(true, AtomicOrdering::Relaxed) {
                    // Normal while the lock screen or a UAC prompt holds the input desktop.
                    logutil::info(&format!(
                        "GetCursorPos failed ({err}) — input desktop not ours (lock / UAC); placing on the primary monitor"
                    ));
                }
                false
            }
        };
        let mut monitor = if use_cursor && cursor_ok {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                logutil::error("GetMonitorInfoW failed for cursor and primary");
                return None;
            }
        }
        let mut dpi_x = DEFAULT_DPI;
        let mut dpi_y = DEFAULT_DPI;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(1) as f32) / (DEFAULT_DPI as f32);
        Some(MonitorGeom {
            monitor: info.rcMonitor,
            scale,
        })
    }
}

fn apply_bar_region(hwnd: HWND, ppp: f32, edge: BarEdge, icons: &[Rect]) {
    unsafe {
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client).is_err() {
            return;
        }
        let thick = (chrome::bar_height() * ppp).round().max(1.0) as i32;
        let strip = match edge {
            BarEdge::Top => RECT {
                left: 0,
                top: 0,
                right: client.right,
                bottom: thick.min(client.bottom),
            },
            BarEdge::Bottom => RECT {
                left: 0,
                top: (client.bottom - thick).max(0),
                right: client.right,
                bottom: client.bottom,
            },
            BarEdge::Left => RECT {
                left: 0,
                top: 0,
                right: thick.min(client.right),
                bottom: client.bottom,
            },
            BarEdge::Right => RECT {
                left: (client.right - thick).max(0),
                top: 0,
                right: client.right,
                bottom: client.bottom,
            },
        };
        let mut parts = vec![(strip.left, strip.top, strip.right, strip.bottom)];
        for icon in icons {
            let rect = points_to_client(*icon, ppp);
            if rect.right > rect.left && rect.bottom > rect.top {
                parts.push((rect.left, rect.top, rect.right, rect.bottom));
            }
        }
        static LAST: std::sync::Mutex<Vec<(i32, i32, i32, i32)>> =
            std::sync::Mutex::new(Vec::new());
        if let Ok(last) = LAST.lock() {
            if *last == parts {
                return;
            }
        }
        let region = CreateRectRgn(strip.left, strip.top, strip.right, strip.bottom);
        let corner = (chrome::RADIUS_ROW as f32 * ppp * 2.0).round().max(2.0) as i32;
        for (left, top, right, bottom) in parts.iter().skip(1) {
            let piece = CreateRoundRectRgn(*left, *top, *right, *bottom, corner, corner);
            let _ = CombineRgn(Some(region), Some(region), Some(piece), RGN_OR);
            let _ = DeleteObject(piece.into());
        }
        if SetWindowRgn(hwnd, Some(region), false) == 0 {
            let _ = DeleteObject(region.into());
            crate::logutil::error("SetWindowRgn failed; magnified icons stay clipped");
            return;
        }
        if let Ok(mut last) = LAST.lock() {
            *last = parts;
        }
    }
}

fn points_to_client(rect: Rect, ppp: f32) -> RECT {
    let pad = 2.0;
    RECT {
        left: ((rect.min.x - pad) * ppp).floor() as i32,
        top: ((rect.min.y - pad) * ppp).floor() as i32,
        right: ((rect.max.x + pad) * ppp).ceil() as i32,
        bottom: ((rect.max.y + pad) * ppp).ceil() as i32,
    }
}

fn bar_geom(settings: &Settings) -> Option<(i32, i32, i32, i32, f32, RECT, RECT)> {
    let geom = monitor_geom(settings.bar_on_cursor_monitor)?;
    let mut bar = taskbar::bar_rect_edge(geom.monitor, geom.scale, 0.0, settings.edge);
    if work_area::explorer_taskbar_present() {
        bar = work_area::clip_bar_away_from_native(bar, work_area::native_taskbar_rect());
    }
    let width = bar.right - bar.left;
    let height = bar.bottom - bar.top;
    if width <= 0 || height <= 0 {
        logutil::error(&format!("bar size invalid {width}x{height}"));
        return None;
    }
    Some((
        bar.left,
        bar.top,
        width,
        height,
        geom.scale,
        geom.monitor,
        bar,
    ))
}

fn bar_geom_on_monitor(
    monitor: RECT,
    settings: &Settings,
) -> Option<(i32, i32, i32, i32, f32, RECT, RECT)> {
    let center = POINT {
        x: (monitor.left + monitor.right) / 2,
        y: (monitor.top + monitor.bottom) / 2,
    };
    let geom = unsafe {
        let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut info).as_bool() {
            return None;
        }
        let mut dpi_x = DEFAULT_DPI;
        let mut dpi_y = DEFAULT_DPI;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(1) as f32) / (DEFAULT_DPI as f32);
        MonitorGeom {
            monitor: info.rcMonitor,
            scale,
        }
    };
    let mut bar = taskbar::bar_rect_edge(geom.monitor, geom.scale, 0.0, settings.edge);
    if work_area::explorer_taskbar_present() {
        bar = work_area::clip_bar_away_from_native(bar, work_area::native_taskbar_rect());
    }
    let width = bar.right - bar.left;
    let height = bar.bottom - bar.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((
        bar.left,
        bar.top,
        width,
        height,
        geom.scale,
        geom.monitor,
        bar,
    ))
}

fn popout_rect_on_bar(
    width_dip: f32,
    height_dip: f32,
    edge: BarEdge,
    cursor_monitor: bool,
    follow_cursor: bool,
) -> Option<(i32, i32, i32, i32, f32)> {
    let geom = monitor_geom(cursor_monitor)?;
    let bar = taskbar::bar_rect_edge(geom.monitor, geom.scale, 0.0, edge);
    let mut cursor = POINT {
        x: (bar.left + bar.right) / 2,
        y: (bar.top + bar.bottom) / 2,
    };
    if follow_cursor {
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }
    }
    let width = (width_dip * geom.scale).round() as i32;
    let height = (height_dip * geom.scale).round() as i32;
    let pad = (8.0 * geom.scale).round() as i32;
    let dock = match edge {
        BarEdge::Bottom => bar_logic::DockEdge::Bottom,
        BarEdge::Top => bar_logic::DockEdge::Top,
        BarEdge::Left => bar_logic::DockEdge::Left,
        BarEdge::Right => bar_logic::DockEdge::Right,
    };
    let (x, y) = bar_logic::popout_against_bar(
        (bar.left, bar.top, bar.right, bar.bottom),
        (
            geom.monitor.left,
            geom.monitor.top,
            geom.monitor.right,
            geom.monitor.bottom,
        ),
        dock,
        (cursor.x, cursor.y),
        width.max(1),
        height.max(1),
        pad,
    );
    Some((x, y, width, height, geom.scale))
}

fn popout_rect_at_overflow_chip(
    width_dip: f32,
    height_dip: f32,
    edge: BarEdge,
    cursor_monitor: bool,
    chip: Option<(i32, i32, i32, i32)>,
) -> Option<(i32, i32, i32, i32, f32)> {
    let geom = monitor_geom(cursor_monitor)?;
    let bar = taskbar::bar_rect_edge(geom.monitor, geom.scale, 0.0, edge);
    let mut cursor = POINT {
        x: (bar.left + bar.right) / 2,
        y: (bar.top + bar.bottom) / 2,
    };
    unsafe {
        let _ = GetCursorPos(&mut cursor);
    }
    let width = (width_dip * geom.scale).round() as i32;
    let height = (height_dip * geom.scale).round() as i32;
    let pad = (8.0 * geom.scale).round() as i32;
    let dock = match edge {
        BarEdge::Bottom => bar_logic::DockEdge::Bottom,
        BarEdge::Top => bar_logic::DockEdge::Top,
        BarEdge::Left => bar_logic::DockEdge::Left,
        BarEdge::Right => bar_logic::DockEdge::Right,
    };
    let (x, y) = bar_logic::popout_at_chip(
        (bar.left, bar.top, bar.right, bar.bottom),
        (
            geom.monitor.left,
            geom.monitor.top,
            geom.monitor.right,
            geom.monitor.bottom,
        ),
        dock,
        chip,
        (cursor.x, cursor.y),
        width.max(1),
        height.max(1),
        pad,
    );
    Some((x, y, width, height, geom.scale))
}

fn tray_overflow_content_size(count: usize) -> (f32, f32) {
    let cols = bar_logic::tray_overflow_cols(count, chrome::TRAY_OVERFLOW_COLS);
    bar_logic::tray_overflow_size(
        count.max(1),
        chrome::tile_size(),
        8.0,
        cols,
        chrome::TRAY_OVERFLOW_HEADER_DIP,
        chrome::TRAY_OVERFLOW_FOOTER_DIP,
    )
}

/// Where the launcher and the status block sit along the bar, in DIP from its start
/// (`(launcher_start, launcher_end, status_start, status_end)`), as last painted: the flyouts
/// of each open beside their block, wherever `Settings::bar_blocks` put it.
static BAR_SPANS: std::sync::Mutex<Option<(f32, f32, f32, f32)>> = std::sync::Mutex::new(None);

fn note_bar_spans(bands: &bar_logic::DockBands) {
    if let Ok(mut spans) = BAR_SPANS.lock() {
        *spans = Some((
            bands.start,
            bands.start + bands.start_len,
            bands.status,
            bands.status + bands.status_len,
        ));
    }
}

fn popout_rect(
    width_dip: f32,
    height_dip: f32,
    anchor: PopoutAnchor,
    edge: BarEdge,
    cursor_monitor: bool,
) -> Option<(i32, i32, i32, i32, f32)> {
    let geom = monitor_geom(cursor_monitor)?;
    let bar = taskbar::bar_rect_edge(geom.monitor, geom.scale, 0.0, edge);
    let width = (width_dip * geom.scale).round() as i32;
    let height = (height_dip * geom.scale).round() as i32;
    if width <= 0 || height <= 0 {
        return None;
    }
    let pad = (12.0 * geom.scale).round() as i32;
    let start_side = matches!(anchor, PopoutAnchor::StartLeft);
    // Along the bar: beside the block the flyout belongs to (its start for the launcher's,
    // its end for the status block's), at least `pad` in from the monitor edge.
    let spans = BAR_SPANS.lock().ok().and_then(|s| *s);
    let along = |origin: i32, far: i32, len: i32| -> i32 {
        let px = |dip: f32| origin + (dip * geom.scale).round() as i32;
        match spans {
            Some((ls, _, _, _)) if start_side => px(ls).max(origin + pad),
            Some((_, _, _, se)) => (px(se) - len).min(far - len - pad),
            None if start_side => origin + pad,
            None => far - len - pad,
        }
    };
    let (mut x, mut y) = match edge {
        BarEdge::Bottom => (along(geom.monitor.left, geom.monitor.right, width), bar.top - height),
        BarEdge::Top => (along(geom.monitor.left, geom.monitor.right, width), bar.bottom),
        BarEdge::Left => (bar.right, along(geom.monitor.top, geom.monitor.bottom, height)),
        BarEdge::Right => (bar.left - width, along(geom.monitor.top, geom.monitor.bottom, height)),
    };
    x = x.max(geom.monitor.left).min(geom.monitor.right - width);
    y = y.max(geom.monitor.top).min(geom.monitor.bottom - height);
    Some((x, y, width, height, geom.scale))
}

/// Rect of a floating window: at `placed` (physical px) when the user already has it
/// somewhere, else centred on the primary work area. Scale is that monitor's.
fn free_popout_rect(
    width_dip: f32,
    height_dip: f32,
    placed: Option<(i32, i32)>,
) -> Option<(i32, i32, i32, i32, f32)> {
    unsafe {
        let monitor = match placed {
            Some((x, y)) => MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY),
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let mut dpi_x = DEFAULT_DPI;
        let mut dpi_y = DEFAULT_DPI;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(1) as f32) / (DEFAULT_DPI as f32);
        let work = info.rcWork;
        // A small work area (low resolution just applied) must still show the whole window.
        let width = ((width_dip * scale).round() as i32).min(work.right - work.left);
        let height = ((height_dip * scale).round() as i32).min(work.bottom - work.top);
        if width <= 0 || height <= 0 {
            return None;
        }
        let (x, y) = placed.unwrap_or((
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
        ));
        Some((x, y, width, height, scale))
    }
}

/// The mouse is outside this context's window (a tab dragged out of it).
fn cursor_outside_window(ctx: &egui::Context) -> bool {
    let Some(hwnd) = ctx.data(|d| d.get_temp::<isize>(Id::new(APP_HWND_KEY))) else {
        return false;
    };
    let mut pt = POINT::default();
    let mut rc = RECT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_err() || GetWindowRect(HWND(hwnd as *mut c_void), &mut rc).is_err() {
            return false;
        }
    }
    pt.x < rc.left || pt.x >= rc.right || pt.y < rc.top || pt.y >= rc.bottom
}

/// Where the next Files window goes: `step` below and right of the one before (`prev`, its
/// restored top-left), inside the work area `work` (left, top, right, bottom); back to the
/// work area's top-left corner + `step` when the cascade would leave it, centred when even
/// that does not fit.
fn cascade_position(prev: (i32, i32), size: (i32, i32), work: (i32, i32, i32, i32), step: i32) -> (i32, i32) {
    let (left, top, right, bottom) = work;
    let fits = |x: i32, y: i32| x >= left && y >= top && x + size.0 <= right && y + size.1 <= bottom;
    let next = (prev.0 + step, prev.1 + step);
    if fits(next.0, next.1) {
        return next;
    }
    let corner = (left + step, top + step);
    if fits(corner.0, corner.1) {
        return corner;
    }
    (
        left + ((right - left - size.0) / 2).max(0),
        top + ((bottom - top - size.1) / 2).max(0),
    )
}

/// Flyouts whose egui context goes when they hide (`GlowSurface::reset_egui`).
fn flyout_resets(id: PopoutId) -> bool {
    matches!(
        id,
        PopoutId::Volume
            | PopoutId::Wifi
            | PopoutId::Bluetooth
            | PopoutId::Calendar
            | PopoutId::Language
            | PopoutId::Battery
            | PopoutId::Settings
            | PopoutId::WinX
            | PopoutId::TaskMenu
            | PopoutId::Overflow
            | PopoutId::Run
            | PopoutId::ClipHistory
            | PopoutId::Display
            | PopoutId::Update
            | PopoutId::SysPage
    )
}

fn place_popout_hidden(pop: Option<&PopoutWin>) {
    let Some(pop) = pop else {
        return;
    };
    let (Some(hwnd), Some(pos), Some(size)) = (
        pop.surface.hwnd(),
        pop.surface.locked_pos,
        pop.surface.locked_size,
    ) else {
        return;
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            if pop.app_window { None } else { Some(HWND_TOPMOST) },
            pos.x,
            pos.y,
            size.width as i32,
            size.height as i32,
            SWP_NOACTIVATE | SWP_NOREDRAW | if pop.app_window { windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER } else { windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0) },
        );
    }
    set_popout_cloak(hwnd, false);
}

/// Park a popout for its first paint: DWM-cloaked at the real rect, so the frame lands
/// in the surface DWM shows on reveal. A window painted at -32000 is clipped away and
/// comes back with an empty (white) surface for one frame. Off-screen only when the
/// cloak is refused or the rect is not locked yet.
fn place_popout_offscreen(pop: Option<&PopoutWin>) {
    let Some(pop) = pop else {
        return;
    };
    let (Some(hwnd), Some(size)) = (pop.surface.hwnd(), pop.surface.locked_size) else {
        return;
    };
    let (x, y) = match pop.surface.locked_pos {
        Some(pos) if set_popout_cloak(hwnd, true) => (pos.x, pos.y),
        _ => (-32_000, -32_000),
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            if pop.app_window { None } else { Some(HWND_TOPMOST) },
            x,
            y,
            size.width as i32,
            size.height as i32,
            SWP_NOACTIVATE | SWP_NOREDRAW | if pop.app_window { windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER } else { windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0) },
        );
    }
}

/// `DWMWA_CLOAK`: the window keeps composing into its surface but is not shown.
fn set_popout_cloak(hwnd: HWND, cloak: bool) -> bool {
    let value: i32 = i32::from(cloak);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            &value as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        )
        .is_ok()
    }
}

/// Mouse buttons: `(one is down now, one is down or went down since the last call)`.
fn mouse_buttons() -> (bool, bool) {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .into_iter()
        .fold((false, false), |(down, pressed), key| {
            let state = unsafe { GetAsyncKeyState(i32::from(key.0)) } as u16;
            (down | (state & 0x8000 != 0), pressed | (state & 0x8001 != 0))
        })
}

/// Top-level window under the mouse cursor; 0 when there is none.
fn window_under_cursor() -> isize {
    unsafe {
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return 0;
        }
        let hit = WindowFromPoint(cursor);
        if hit.0.is_null() {
            return 0;
        }
        GetAncestor(hit, GA_ROOT).0 as isize
    }
}

fn hwnd_in_this_process(hwnd: isize) -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut c_void), Some(&mut pid));
    }
    pid == std::process::id()
}

fn suppress_window_flash(hwnd: HWND) {
    unsafe {
        let disabled: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disabled as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
    apply_immersive_dark(hwnd, chrome::is_dark());
    // N7 — a new LiteShell surface takes the accent border right away.
    crate::window_accent::on_window(hwnd.0 as isize);
}

fn apply_immersive_dark(hwnd: HWND, dark: bool) {
    unsafe {
        let value: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// N2 — `WS_EX_LAYERED` + `LWA_ALPHA` (70–100% Free popouts; never the bar).
fn apply_hwnd_opacity(hwnd: HWND, opacity: f32) {
    // Presented by `UpdateLayeredWindow` (per-pixel alpha): `SetLayeredWindowAttributes`
    // on such a window makes every later update fail.
    if crate::layered_present::is_layered(hwnd) {
        return;
    }
    let alpha = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if alpha >= 255 {
            if style & WS_EX_LAYERED.0 as i32 != 0 {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
                SetWindowLongW(hwnd, GWL_EXSTYLE, style & !WS_EX_LAYERED.0 as i32);
            }
            return;
        }
        if style & WS_EX_LAYERED.0 as i32 == 0 {
            SetWindowLongW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as i32);
        }
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
    }
}

static FRAMELESS_WNDPROC_ORIG: std::sync::Mutex<Vec<(isize, isize)>> =
    std::sync::Mutex::new(Vec::new());

/// Floating windows (`PopoutAnchor::Free`) as `(hwnd, user-resizable)`: the system moves
/// them by the title bar and sizes the resizable ones by their edges (M1). The bar and the
/// flyouts are not listed — they stay all client.
static FREE_POPOUT_HWNDS: std::sync::Mutex<Vec<(isize, bool)>> = std::sync::Mutex::new(Vec::new());
/// A floating window is inside the system move / size loop.
static FREE_SIZEMOVE: AtomicBool = AtomicBool::new(false);
/// Wakes the UI when that loop ends (`UserEvent::FloatingSettled`).
static FREE_SETTLED_PROXY: std::sync::Mutex<Option<EventLoopProxy<UserEvent>>> =
    std::sync::Mutex::new(None);

fn register_free_popout(hwnd: HWND, resizable: bool) {
    if let Ok(mut entries) = FREE_POPOUT_HWNDS.lock() {
        entries.retain(|(window, _)| *window != hwnd.0 as isize);
        entries.push((hwnd.0 as isize, resizable));
    }
}

fn unregister_free_popout(hwnd: HWND) {
    if let Ok(mut entries) = FREE_POPOUT_HWNDS.lock() {
        entries.retain(|(window, _)| *window != hwnd.0 as isize);
    }
}

/// `Some(resizable)` when `hwnd` is a floating window.
fn free_popout_resizable(hwnd: HWND) -> Option<bool> {
    FREE_POPOUT_HWNDS.lock().ok().and_then(|entries| {
        entries
            .iter()
            .find(|(window, _)| *window == hwnd.0 as isize)
            .map(|(_, resizable)| *resizable)
    })
}

/// `WM_NCHITTEST` answer of a floating window for the screen point `(sx, sy)`.
fn free_popout_hit(hwnd: HWND, sx: i32, sy: i32, resizable: bool) -> u32 {
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rc) }.is_err() {
        return HTCLIENT;
    }
    let dpi = match unsafe { GetDpiForWindow(hwnd) } {
        0 => DEFAULT_DPI,
        dpi => dpi,
    };
    let hit = popout_geom::frame_hit(
        sx - rc.left,
        sy - rc.top,
        rc.right - rc.left,
        rc.bottom - rc.top,
        dpi as f32 / DEFAULT_DPI as f32,
        resizable,
    );
    match hit {
        FrameHit::Client => HTCLIENT,
        FrameHit::Caption => HTCAPTION,
        FrameHit::Left => HTLEFT,
        FrameHit::Right => HTRIGHT,
        FrameHit::Top => HTTOP,
        FrameHit::Bottom => HTBOTTOM,
        FrameHit::TopLeft => HTTOPLEFT,
        FrameHit::TopRight => HTTOPRIGHT,
        FrameHit::BottomLeft => HTBOTTOMLEFT,
        FrameHit::BottomRight => HTBOTTOMRIGHT,
        FrameHit::Minimize => HTMINBUTTON,
        FrameHit::Maximize => HTMAXBUTTON,
    }
}

/// The caption button (`HTMINBUTTON` / `HTMAXBUTTON`) under the pointer, and the window —
/// the header paints it hot; and the one pressed, acted on at release over it.
/// Floating windows maximised now (their accent border is off).
static ZOOMED_POPOUTS: std::sync::Mutex<std::collections::BTreeSet<isize>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());
static CAPTION_HOT: std::sync::Mutex<(isize, u32)> = std::sync::Mutex::new((0, 0));
static CAPTION_DOWN: std::sync::Mutex<(isize, u32)> = std::sync::Mutex::new((0, 0));

fn caption_hot(hwnd: isize) -> u32 {
    CAPTION_HOT.lock().map(|g| if g.0 == hwnd { g.1 } else { 0 }).unwrap_or(0)
}

/// A new hot button of `hwnd` (`0` = none): repaint the header.
fn set_caption_hot(hwnd: HWND, hit: u32) {
    let changed = CAPTION_HOT.lock().is_ok_and(|mut g| {
        let next = if hit == 0 { (0, 0) } else { (hwnd.0 as isize, hit) };
        let was_ours = g.0 == hwnd.0 as isize;
        if *g == next || (hit == 0 && !was_ours) {
            return false;
        }
        *g = next;
        true
    });
    if !changed {
        return;
    }
    unsafe {
        if hit != 0 {
            use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
        }
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

/// Minimise / maximise / restore of a caption button released over itself.
fn caption_button_action(hwnd: HWND, hit: u32) {
    use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, ShowWindow, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE};
    unsafe {
        let show = match hit {
            HTMINBUTTON => SW_MINIMIZE,
            _ if IsZoomed(hwnd).as_bool() => SW_RESTORE,
            _ => SW_MAXIMIZE,
        };
        let _ = ShowWindow(hwnd, show);
    }
}

/// Bar HWNDs expand inward for the magnify wave; that band must click-through to desktop.
#[derive(Clone, Copy, Debug)]
struct BarClickThrough {
    edge: BarEdge,
    overflow_px: i32,
}

static BAR_CLICK_THROUGH: std::sync::Mutex<Option<BarClickThrough>> = std::sync::Mutex::new(None);

/// The bar's click-through band for the layered bitmap (`frameless_wnd_proc` makes the same
/// band `HTTRANSPARENT`).
fn bar_click_band() -> Option<crate::layered_present::Band> {
    use crate::layered_present::Band;
    let band = BAR_CLICK_THROUGH.lock().ok().and_then(|g| *g)?;
    let px = band.overflow_px.max(0);
    Some(match band.edge {
        BarEdge::Bottom => Band::Top(px),
        BarEdge::Top => Band::Bottom(px),
        BarEdge::Left => Band::Right(px),
        BarEdge::Right => Band::Left(px),
    })
}

/// The bar presents as a layered window unless `bar-gl-present` beside the settings says
/// otherwise (the old `SwapBuffers` path, for comparison).
fn pages_layered_present() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = !logutil::app_dir().join("pages-gl-present").exists();
        logutil::info(&format!("ui pages: present as layered windows = {on}"));
        on
    })
}

fn bar_layered_present() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = !logutil::app_dir().join("bar-gl-present").exists();
        logutil::info(&format!("ui bar: present as layered window = {on}"));
        on
    })
}
static BAR_HIT_HWNDS: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

fn set_bar_click_through(edge: BarEdge, overflow_px: i32, hwnds: &[isize]) {
    if let Ok(mut guard) = BAR_CLICK_THROUGH.lock() {
        *guard = Some(BarClickThrough {
            edge,
            overflow_px: overflow_px.max(0),
        });
    }
    if let Ok(mut guard) = BAR_HIT_HWNDS.lock() {
        *guard = hwnds.to_vec();
    }
    // Wave band is HTTRANSPARENT → desktop receives drags there. Do not carve the
    // full overflow out of icon layout (that left a huge dead strip under the bar).
    // SPI work area already excludes the resting bar strip.
    crate::desktop::set_bar_reserve(edge, 0);
}

fn bar_overflow_is_click_through(hwnd: HWND, screen_x: i32, screen_y: i32) -> bool {
    let is_bar = BAR_HIT_HWNDS
        .lock()
        .map(|h| h.contains(&(hwnd.0 as isize)))
        .unwrap_or(false);
    if !is_bar {
        return false;
    }
    let Some(band) = BAR_CLICK_THROUGH.lock().ok().and_then(|g| *g) else {
        return false;
    };
    if band.overflow_px <= 0 {
        return false;
    }
    unsafe {
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        if !ScreenToClient(hwnd, &mut pt as *mut POINT).as_bool() {
            return false;
        }
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        match band.edge {
            // expand_bar_inward grows client toward the work area; overflow is that inward strip.
            BarEdge::Bottom => pt.y < band.overflow_px,
            BarEdge::Top => pt.y > ch - band.overflow_px,
            BarEdge::Left => pt.x > cw - band.overflow_px,
            BarEdge::Right => pt.x < band.overflow_px,
        }
    }
}

unsafe extern "system" fn frameless_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let original = FRAMELESS_WNDPROC_ORIG
        .lock()
        .ok()
        .and_then(|entries| {
            entries
                .iter()
                .find(|(window, _)| *window == hwnd.0 as isize)
                .map(|(_, proc)| *proc)
        });
    let Some(original) = original else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    if msg == WM_NCHITTEST {
        let sx = (lparam.0 & 0xffff) as i16 as i32;
        let sy = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
        if bar_overflow_is_click_through(hwnd, sx, sy) {
            return LRESULT(HTTRANSPARENT as isize);
        }
        if let Some(resizable) = free_popout_resizable(hwnd) {
            return LRESULT(free_popout_hit(hwnd, sx, sy, resizable) as isize);
        }
    }
    // The minimise / maximise buttons of a window the user sizes are the system's
    // (`HTMINBUTTON` / `HTMAXBUTTON`: the snap layouts on hover) — painted by the header,
    // pressed here: the default handling would track them with the classic frame.
    if free_popout_resizable(hwnd) == Some(true) {
        use windows::Win32::UI::WindowsAndMessaging::{WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE};
        let hit = wparam.0 as u32;
        let button = hit == HTMINBUTTON || hit == HTMAXBUTTON;
        match msg {
            WM_NCMOUSEMOVE => set_caption_hot(hwnd, if button { hit } else { 0 }),
            WM_NCMOUSELEAVE | WM_MOUSEMOVE => set_caption_hot(hwnd, 0),
            WM_NCLBUTTONDOWN if button => {
                if let Ok(mut down) = CAPTION_DOWN.lock() {
                    *down = (hwnd.0 as isize, hit);
                }
                return LRESULT(0);
            }
            WM_NCLBUTTONUP if button => {
                let pressed = CAPTION_DOWN
                    .lock()
                    .map(|mut down| std::mem::take(&mut *down) == (hwnd.0 as isize, hit))
                    .unwrap_or(false);
                if pressed {
                    set_caption_hot(hwnd, 0);
                    caption_button_action(hwnd, hit);
                }
                return LRESULT(0);
            }
            // A double click on the title bar maximises / restores (the system's own).
            WM_NCLBUTTONDBLCLK if hit == HTCAPTION => {
                let original: WNDPROC = unsafe { std::mem::transmute(original) };
                return unsafe { CallWindowProcW(original, hwnd, msg, wparam, lparam) };
            }
            WM_NCLBUTTONDBLCLK if button => return LRESULT(0),
            _ => {}
        }
    }
    if matches!(
        msg,
        WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE | WM_NCLBUTTONDBLCLK | WM_NCRBUTTONDOWN | WM_NCRBUTTONUP
    ) && free_popout_resizable(hwnd).is_some()
    {
        match msg {
            WM_ENTERSIZEMOVE => FREE_SIZEMOVE.store(true, AtomicOrdering::Relaxed),
            WM_EXITSIZEMOVE => {
                FREE_SIZEMOVE.store(false, AtomicOrdering::Relaxed);
                if let Some(proxy) = FREE_SETTLED_PROXY.lock().ok().and_then(|p| p.clone()) {
                    let _ = proxy.send_event(UserEvent::FloatingSettled);
                }
            }
            // No system menu; a fixed window has no maximise either.
            _ => return LRESULT(0),
        }
    }

    // Maximised and back: the accent border goes and comes back (`window_accent`).
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_SIZE && free_popout_resizable(hwnd) == Some(true) {
        let zoomed = wparam.0 == windows::Win32::UI::WindowsAndMessaging::SIZE_MAXIMIZED as usize;
        let changed = ZOOMED_POPOUTS.lock().is_ok_and(|mut set| {
            if zoomed { set.insert(hwnd.0 as isize) } else { set.remove(&(hwnd.0 as isize)) }
        });
        if changed {
            let original: WNDPROC = unsafe { std::mem::transmute(original) };
            let result = unsafe { CallWindowProcW(original, hwnd, msg, wparam, lparam) };
            crate::window_accent::on_window(hwnd.0 as isize);
            return result;
        }
    }

    let shellhook = crate::attention::shellhook_msg();
    if shellhook != 0 && msg == shellhook {
        crate::attention::on_shell_hook(wparam, lparam);
        return LRESULT(0);
    }
    if msg == WM_NCACTIVATE {
        return LRESULT(1);
    }
    if msg == WM_NCPAINT {
        return LRESULT(0);
    }
    if msg == WM_ERASEBKGND {
        // Returning 1 without painting left a white flash; fill panel chrome color.
        unsafe {
            let hdc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            // COLORREF is 0x00BBGGRR — the live theme panel, same as the GL clear.
            let panel = chrome::panel();
            let brush = CreateSolidBrush(COLORREF(
                u32::from(panel.r()) | u32::from(panel.g()) << 8 | u32::from(panel.b()) << 16,
            ));
            let _ = FillRect(hdc, &rc, brush);
            let _ = DeleteObject(brush.into());
        }
        return LRESULT(1);
    }

    let original: WNDPROC = unsafe { std::mem::transmute(original) };
    unsafe { CallWindowProcW(original, hwnd, msg, wparam, lparam) }
}

fn window_has_keyboard_focus(hwnd: Option<HWND>) -> bool {
    let Some(hwnd) = hwnd else {
        return false;
    };
    unsafe {
        let focus = GetFocus();
        !focus.0.is_null() && focus.0 == hwnd.0
    }
}

/// SetForegroundWindow alone is not enough — winit then skips focus_window when
/// already FG, leaving GetFocus elsewhere. Attach + SetFocus fixes the caret path.
fn force_keyboard_focus(hwnd: HWND) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let fg = GetForegroundWindow();
        let mut fg_pid = 0u32;
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, Some(&mut fg_pid))
        } else {
            0
        };
        let mut our_pid = 0u32;
        let our_tid = GetWindowThreadProcessId(hwnd, Some(&mut our_pid));
        let cur_tid = GetCurrentThreadId();
        // Not attached to the foreground app any more: with its input queue joined to ours
        // in the middle of a Win chord (Win+A, Win+R), the system held the chord's key-ups
        // for seconds — the hook saw them late or never, the stock Quick Settings opened,
        // and the keyboard felt stuck. `AllowSetForegroundWindow` above + the hook thread's
        // grant are what let `SetForegroundWindow` through.
        let attached_fg = false;
        let _ = fg_pid;
        let attached_our = our_tid != 0
            && our_tid != cur_tid
            && our_tid != fg_tid
            && AttachThreadInput(our_tid, cur_tid, true).as_bool();
        // Windows lets only the process with the last input take the foreground; when the
        // keys came from another program's `SendInput` (or a slow hook grant), that is not
        // LiteShell — an empty mouse input makes it so (moves and presses nothing).
        crate::hotkey::unlock_foreground();
        let _ = BringWindowToTop(hwnd);
        if !SetForegroundWindow(hwnd).as_bool() {
            logutil::info(&format!("ui focus: SetForegroundWindow {:#x} refused", hwnd.0 as isize));
        }
        let _ = SetFocus(Some(hwnd));
        if attached_our {
            let _ = AttachThreadInput(our_tid, cur_tid, false);
        }
        if attached_fg {
            let _ = AttachThreadInput(fg_tid, cur_tid, false);
        }
    }
}

fn taskbar_created_msg() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe {
        windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!("TaskbarCreated"))
    })
}

thread_local! {
    /// Windows whose last style write changed nothing (see `WM_WINDOWPOSCHANGING` below).
    static SKIP_FRAMECHANGED: std::cell::RefCell<Vec<isize>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    /// Windows of this thread inside winit's `TaskbarCreated` handling right now.
    static TASKBAR_CREATED_BUSY: std::cell::RefCell<Vec<isize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// winit answers `TaskbarCreated` by re-applying skip-taskbar through `ITaskbarList` **while
/// holding the window's state lock**; that call sends a message to the taskbar of another
/// thread / process and waits. A second `TaskbarCreated` (the startup re-broadcasts, an
/// Explorer restart, the tray agent) arriving during the wait re-enters the same handler,
/// which takes the lock again — the UI thread hangs for good (a slow i3 laptop: shell and
/// Files frozen at start, both dumps stuck in `window_state_lock`). The nested one is dropped:
/// the outer handling re-applies the same state.
unsafe extern "system" fn taskbar_created_guard(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, STYLESTRUCT, SWP_FRAMECHANGED, WINDOWPOS, WM_NCDESTROY,
        WM_STYLECHANGING, WM_WINDOWPOSCHANGING,
    };
    if trace_on() {
        if msg == 0x0201 || msg == 0x0021 {
            // WM_LBUTTONDOWN / WM_MOUSEACTIVATE
            TRACE_UNTIL.store(now_ms() + 400, std::sync::atomic::Ordering::Relaxed);
        }
        trace(|| format!("{:#x} msg={msg:#06x} w={:#x} l={:#x}", hwnd.0 as isize, wparam.0, lparam.0));
        let mut extra = String::new();
        if (msg == 0x0046 || msg == 0x0047) && lparam.0 != 0 {
            // WM_WINDOWPOSCHANGING / CHANGED: what moves the window.
            let p = unsafe { &*(lparam.0 as *const WINDOWPOS) };
            extra = format!(
                " pos after={:#x} ({},{}) {}x{} flags={:#x}",
                p.hwndInsertAfter.0 as isize, p.x, p.y, p.cx, p.cy, p.flags.0
            );
            trace(|| format!(" {extra}"));
        }
        ring_note(format!("{:#x} msg={msg:#06x} w={:#x} l={:#x}{extra}", hwnd.0 as isize, wparam.0, lparam.0));
    }
    if msg == WM_STYLECHANGING && lparam.0 != 0 && wparam.0 as i32 == GWL_EXSTYLE.0 && crate::layered_present::is_layered(hwnd) {
        // winit rebuilds the extended style from its flags (every `set_resizable` of the
        // bar) and drops WS_EX_LAYERED — the bar's frames then had nowhere to go.
        let styles = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        styles.styleNew |= windows::Win32::UI::WindowsAndMessaging::WS_EX_LAYERED.0;
    }
    if msg == WM_NCDESTROY {
        crate::layered_present::forget(hwnd);
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(taskbar_created_guard), id) };
    } else if msg == WM_STYLECHANGING && lparam.0 != 0 && data == KEEP_POPUP_STYLES {
        let styles = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        let which = wparam.0 as i32;
        if which == GWL_STYLE.0 {
            // winit re-applies its styles (caption included) on flag changes: keep them off.
            styles.styleNew = popup_styles(styles.styleNew);
        }
        if (which == GWL_STYLE.0 || which == GWL_EXSTYLE.0) && styles.styleNew == styles.styleOld {
            // …and then forces a frame recalculation, which on the legacy driver blanks the
            // window for a frame (the bar blinked on clicks). Nothing changed: skip it.
            SKIP_FRAMECHANGED.with(|s| {
                let mut s = s.borrow_mut();
                if !s.contains(&(hwnd.0 as isize)) {
                    s.push(hwnd.0 as isize);
                }
            });
        }
    } else if msg == windows::Win32::UI::WindowsAndMessaging::WM_NCACTIVATE && data == KEEP_POPUP_STYLES {
        // Activation redraws the (absent) frame; on the legacy driver that blanked the window
        // for a frame — the bar vanished on the click that activated it (captured). lParam -1:
        // DefWindowProc skips the non-client repaint; winit still sees the focus change.
        return unsafe { DefSubclassProc(hwnd, msg, wparam, LPARAM(-1)) };
    } else if msg == WM_WINDOWPOSCHANGING && lparam.0 != 0 && data == KEEP_POPUP_STYLES {
        let pos = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
        trace(|| format!("{:#x} poschanging after={:#x} flags={:#x}", hwnd.0 as isize, pos.hwndInsertAfter.0 as isize, pos.flags.0));
        if raise_is_noop(hwnd, pos) {
            // On the legacy driver any z-order change blanked the window until its next
            // present: the bar vanished on the click that activated it and when a flyout
            // closed and handed it the focus (traced). Keep the z-order as it is.
            pos.flags |= windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
            trace(|| format!("{:#x} activation raise skipped", hwnd.0 as isize));
        }
        if pos.flags.contains(SWP_FRAMECHANGED) {
            let skip = SKIP_FRAMECHANGED.with(|s| {
                let mut s = s.borrow_mut();
                let had = s.contains(&(hwnd.0 as isize));
                s.retain(|h| *h != hwnd.0 as isize);
                had
            });
            if skip {
                pos.flags &= !SWP_FRAMECHANGED;
                static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 10 {
                    logutil::info(&format!("ui: frame recalc skipped on {:#x} (styles unchanged)", hwnd.0 as isize));
                }
            }
        }
    } else if msg != 0 && msg == taskbar_created_msg() {
        let key = hwnd.0 as isize;
        let nested = TASKBAR_CREATED_BUSY.with(|busy| {
            let mut busy = busy.borrow_mut();
            let nested = busy.contains(&key);
            if !nested {
                busy.push(key);
            }
            nested
        });
        if nested {
            return LRESULT(0);
        }
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        TASKBAR_CREATED_BUSY.with(|busy| busy.borrow_mut().retain(|h| *h != key));
        return result;
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// The display driver presents a frameless window's image as if it had the standard caption
/// and border: winit keeps `WS_CAPTION | WS_SIZEBOX` on undecorated windows and trims the frame
/// in `WM_NCCALCSIZE`, and a legacy Intel ICD (HD 5500, driver 20.19.15) ignores that — all
/// drawn shifted by the frame (9 × 38 px at 125 %), cut at the edges, clicks beside what they
/// show. Created without them the window stays empty; changed on its own (GL) thread the next
/// `SwapBuffers` never returns — so `keep_popup_styles` drops them after the first present, from
/// another thread (tested on that laptop).
static LEGACY_GL_FRAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const SURFACE_GUARD_ID: usize = 0x4C53_5442;

/// `bar-trace` beside the settings: for 400 ms after a mouse press, log every message of the
/// frameless windows and every present (to find what blanks the bar on the legacy driver).
static TRACE_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| logutil::app_dir().join("bar-trace").exists())
}
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
/// `bar-trace`: the last 2 s of messages and presents of our frameless windows, kept in
/// memory and written out by `ring_dump` (for an event that comes *after* the blink).
static MSG_RING: std::sync::Mutex<std::collections::VecDeque<(u64, String)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
fn ring_note(line: String) {
    let now = now_ms();
    if let Ok(mut ring) = MSG_RING.lock() {
        while ring.front().is_some_and(|(t, _)| now.saturating_sub(*t) > 2000) || ring.len() > 4000 {
            ring.pop_front();
        }
        ring.push_back((now, line));
    }
}
pub(crate) fn ring_dump(reason: &str) {
    if !trace_on() {
        return;
    }
    let lines: Vec<(u64, String)> = MSG_RING.lock().map(|r| r.iter().cloned().collect()).unwrap_or_default();
    let mut out = format!("ring dump ({reason}), {} entries:", lines.len());
    for (t, l) in lines {
        out.push_str(&format!("\n  {t} {l}"));
    }
    logutil::info(&out);
}

/// Opens the `bar-trace` window from elsewhere (another program's appbar request).
pub(crate) fn trace_for(ms: u64) {
    if trace_on() {
        TRACE_UNTIL.store(now_ms() + ms, std::sync::atomic::Ordering::Relaxed);
    }
}
fn trace(what: impl FnOnce() -> String) {
    if trace_on() && now_ms() < TRACE_UNTIL.load(std::sync::atomic::Ordering::Relaxed) {
        logutil::info(&format!("trace {}", what()));
    }
}
/// Subclass data: this window has lost its caption styles for good.
const KEEP_POPUP_STYLES: usize = 1;

/// Window styles without the caption, system menu and sizing frame — a plain popup.
fn popup_styles(style: u32) -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::{WS_CAPTION, WS_POPUP, WS_SYSMENU, WS_THICKFRAME};
    (style & !(WS_CAPTION.0 | WS_SYSMENU.0 | WS_THICKFRAME.0)) | WS_POPUP.0
}

/// After a window's first present only, and from another thread: the legacy driver showed
/// nothing in windows created without the caption, and its next `SwapBuffers` never returned
/// when the styles changed on the window's own (GL) thread. From another thread the style
/// messages reach the window between frames — as when another process changes them (tested).
/// The reorder that activation does (no move / size / show; after `HWND_TOP` or after the
/// window it now goes above) of an always-on-top window (the bar, flyouts), and a repeated
/// `HWND_TOPMOST` while nothing visible covers it. `HWND_NOTOPMOST` / `HWND_BOTTOM` (under a
/// full-screen app) pass; a normal window (a page the user sized) keeps its raise.
fn raise_is_noop(hwnd: HWND, pos: &windows::Win32::UI::WindowsAndMessaging::WINDOWPOS) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GWL_EXSTYLE, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST, SWP_FRAMECHANGED,
        SWP_HIDEWINDOW, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WS_EX_TOPMOST,
    };
    let f = pos.flags.0;
    if f & SWP_NOZORDER.0 != 0
        || f & SWP_NOMOVE.0 == 0
        || f & SWP_NOSIZE.0 == 0
        || f & (SWP_SHOWWINDOW.0 | SWP_HIDEWINDOW.0 | SWP_FRAMECHANGED.0) != 0
        || [HWND_NOTOPMOST, HWND_BOTTOM].contains(&pos.hwndInsertAfter)
    {
        return false;
    }
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if ex & WS_EX_TOPMOST.0 == 0 {
        return false;
    }
    // LiteShell's own re-topmost (each foreground change, `fullscreen::place_bar`): only a
    // move when a visible window overlaps it from above.
    pos.hwndInsertAfter != HWND_TOPMOST || !overlapped_from_above(hwnd)
}

fn overlapped_from_above(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GetWindowRect, IsWindowVisible, GW_HWNDPREV};
    unsafe {
        let mut me = RECT::default();
        if GetWindowRect(hwnd, &mut me).is_err() {
            return true;
        }
        let mut above = GetWindow(hwnd, GW_HWNDPREV).unwrap_or_default();
        while !above.0.is_null() {
            let mut r = RECT::default();
            if IsWindowVisible(above).as_bool()
                && !popout_is_cloaked(above)
                && GetWindowRect(above, &mut r).is_ok()
                && r.left < me.right
                && me.left < r.right
                && r.top < me.bottom
                && me.top < r.bottom
            {
                return true;
            }
            above = GetWindow(above, GW_HWNDPREV).unwrap_or_default();
        }
    }
    false
}

fn popout_is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            4,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn keep_popup_styles(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(
            hwnd,
            Some(taskbar_created_guard),
            SURFACE_GUARD_ID,
            KEEP_POPUP_STYLES,
        );
    }
    let key = hwnd.0 as isize;
    std::thread::spawn(move || {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        };
        let hwnd = HWND(key as *mut c_void);
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let want = popup_styles(style);
            if want != style {
                let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, want as isize);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
        }
    });
}

/// Intel's pre-DCH drivers (build 10.x … 20.x: Gen7 / Gen8 GPUs, whose last drivers stopped
/// there) have the offset; DCH drivers (26.x and later) and other vendors do not.
fn legacy_intel_build(version: &str) -> bool {
    version
        .trim()
        .split('.')
        .next()
        .and_then(|m| m.trim().parse::<u32>().ok())
        .is_some_and(|major| major < 26)
}

/// The same from the GL strings (a check on the start-up decision).
fn legacy_gl_frame(vendor: &str, version: &str) -> bool {
    vendor.to_ascii_lowercase().contains("intel")
        && version.split("Build").nth(1).is_some_and(legacy_intel_build)
}

/// An Intel display adapter with a legacy driver (the one that draws the desktop on hybrid
/// laptops; GL runs on it). Read before any window exists.
fn legacy_display_driver() -> Option<String> {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    (0..8).find_map(|i| {
        let key = format!(r"{CLASS}\{i:04}");
        let provider = crate::sysutil::read_sz(HKEY_LOCAL_MACHINE, &key, "ProviderName")?;
        let version = crate::sysutil::read_sz(HKEY_LOCAL_MACHINE, &key, "DriverVersion")?;
        (provider.to_ascii_lowercase().contains("intel") && legacy_intel_build(&version))
            .then(|| format!("{provider} {version}"))
    })
}

/// Before the first window: plain popup styles for undecorated windows on a legacy driver.
/// `frame-popup-on` / `frame-popup-off` beside the settings force it either way.
pub(crate) fn init_legacy_gl_frame() {
    let dir = logutil::app_dir();
    let (on, why) = if dir.join("frame-popup-off").exists() {
        (false, "frame-popup-off".to_string())
    } else if dir.join("frame-popup-on").exists() {
        (true, "frame-popup-on".to_string())
    } else {
        match legacy_display_driver() {
            Some(driver) => (true, driver),
            None => (false, String::new()),
        }
    };
    LEGACY_GL_FRAME.store(on, std::sync::atomic::Ordering::Relaxed);
    if on || !why.is_empty() {
        logutil::info(&format!("ui: frameless windows as plain popups = {on} ({why})"));
    }
}

fn guard_taskbar_created(window: &Window) -> Option<HWND> {
    let Ok(handle) = window.window_handle() else { return None };
    let RawWindowHandle::Win32(win) = handle.as_raw() else { return None };
    let hwnd = HWND(win.hwnd.get() as *mut c_void);
    let _ = taskbar_created_msg();
    let ok = unsafe {
        windows::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(taskbar_created_guard), SURFACE_GUARD_ID, 0)
    };
    if !ok.as_bool() {
        logutil::info(&format!("ui: TaskbarCreated guard not set on {:#x}", hwnd.0 as isize));
    }
    Some(hwnd)
}

fn install_frameless_wnd_proc(hwnd: HWND) {
    let key = hwnd.0 as isize;
    if FRAMELESS_WNDPROC_ORIG
        .lock()
        .map(|entries| entries.iter().any(|(window, _)| *window == key))
        .unwrap_or(true)
    {
        return;
    }

    unsafe {
        let previous = SetWindowLongPtrW(
            hwnd,
            GWLP_WNDPROC,
            frameless_wnd_proc as *const () as isize,
        );
        if previous != 0 {
            if let Ok(mut entries) = FRAMELESS_WNDPROC_ORIG.lock() {
                entries.push((key, previous));
            }
        }
    }
}

struct GlutinWindowContext {
    window: Window,
    /// One GL context for every window of this process with the same pixel format
    /// (`SharedGl`): each window has only its own surface. A context per window cost the
    /// driver's per-context memory (tens of MB) once for every popout and Files window.
    gl_context: std::rc::Rc<glutin::context::PossiblyCurrentContext>,
    gl_display: glutin::display::Display,
    gl_surface: glutin::surface::Surface<glutin::surface::WindowSurface>,
}

/// The process's GL context for windows of one transparency (one pixel format each).
struct SharedGl {
    transparent: bool,
    config: glutin::config::Config,
    display: glutin::display::Display,
    context: std::rc::Rc<glutin::context::PossiblyCurrentContext>,
}

thread_local! {
    static SHARED_GL: std::cell::RefCell<Vec<SharedGl>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl GlutinWindowContext {
    unsafe fn new(event_loop: &ActiveEventLoop, winit_window_builder: WindowAttributes) -> Result<Self, String> {
        use glutin::context::NotCurrentGlContext as _;
        use glutin::display::GetGlDisplay as _;
        use glutin::display::GlDisplay as _;
        use glutin::prelude::GlSurface as _;

        // A transparent window needs a framebuffer with alpha (per-pixel transparency):
        // without it the alpha the content paints is lost and DWM shows a torn mix.
        let transparent = winit_window_builder.transparent;
        // A context of this kind exists already: a window in its pixel format and a surface
        // of its own, the context is shared.
        // A `gl-share-off` file beside the settings: a context per window, as before (to
        // compare memory).
        let share = !crate::logutil::app_dir().join("gl-share-off").exists();
        let shared = SHARED_GL.with(|all| {
            all.borrow()
                .iter()
                .find(|gl| share && gl.transparent == transparent)
                .map(|gl| (gl.config.clone(), gl.display.clone(), gl.context.clone()))
        });
        if let Some((gl_config, gl_display, gl_context)) = shared {
            let window = glutin_winit::finalize_window(event_loop, winit_window_builder, &gl_config)
                .map_err(|err| format!("finalize_window: {err}"))?;
            let gl_surface = unsafe { Self::surface_for(&window, &gl_display, &gl_config)? };
            use glutin::context::PossiblyCurrentGlContext as _;
            gl_context
                .make_current(&gl_surface)
                .map_err(|err| format!("make_current: {err}"))?;
            let _ = gl_surface.set_swap_interval(
                &gl_context,
                glutin::surface::SwapInterval::Wait(NonZeroU32::MIN),
            );
            return Ok(Self {
                window,
                gl_context,
                gl_display,
                gl_surface,
            });
        }
        let config_template_builder = glutin::config::ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(transparent);

        let (mut window, gl_config) = glutin_winit::DisplayBuilder::new()
            .with_preference(glutin_winit::ApiPreference::FallbackEgl)
            .with_window_attributes(Some(winit_window_builder.clone()))
            .build(event_loop, config_template_builder, |configs| {
                use glutin::config::GlConfig as _;
                let configs: Vec<_> = configs.collect();
                let pick = configs
                    .iter()
                    .find(|c| !transparent || c.supports_transparency().unwrap_or(false))
                    .or(configs.first())
                    .cloned()
                    .expect("no matching GL config");
                logutil::info(&format!(
                    "ui GL config: {} candidates, picked hw={} transparency={:?} alpha={} samples={} (transparent window={transparent})",
                    configs.len(),
                    pick.hardware_accelerated(),
                    pick.supports_transparency(),
                    pick.alpha_size(),
                    pick.num_samples(),
                ));
                pick
            })
            .map_err(|err| format!("glutin DisplayBuilder: {err}"))?;

        let gl_display = gl_config.display();
        let raw_window_handle = window.as_ref().and_then(|win| {
            win.window_handle()
                .ok()
                .map(|handle| handle.as_raw())
        });
        let context_attributes =
            glutin::context::ContextAttributesBuilder::new().build(raw_window_handle);
        let fallback_context_attributes = glutin::context::ContextAttributesBuilder::new()
            .with_context_api(glutin::context::ContextApi::Gles(None))
            .build(raw_window_handle);
        let not_current_gl_context = unsafe {
            gl_display
                .create_context(&gl_config, &context_attributes)
                .or_else(|_| {
                    gl_config
                        .display()
                        .create_context(&gl_config, &fallback_context_attributes)
                })
                .map_err(|err| format!("create GL context: {err}"))?
        };

        let window = match window.take() {
            Some(window) => window,
            None => glutin_winit::finalize_window(event_loop, winit_window_builder, &gl_config)
                .map_err(|err| format!("finalize_window: {err}"))?,
        };
        let gl_surface = unsafe { Self::surface_for(&window, &gl_display, &gl_config)? };
        let gl_context = std::rc::Rc::new(
            not_current_gl_context
                .make_current(&gl_surface)
                .map_err(|err| format!("make_current: {err}"))?,
        );
        let _ = gl_surface.set_swap_interval(
            &gl_context,
            glutin::surface::SwapInterval::Wait(NonZeroU32::MIN),
        );
        SHARED_GL.with(|all| {
            all.borrow_mut().push(SharedGl {
                transparent,
                config: gl_config.clone(),
                display: gl_display.clone(),
                context: gl_context.clone(),
            })
        });

        Ok(Self {
            window,
            gl_context,
            gl_display,
            gl_surface,
        })
    }

    unsafe fn surface_for(
        window: &Window,
        gl_display: &glutin::display::Display,
        gl_config: &glutin::config::Config,
    ) -> Result<glutin::surface::Surface<glutin::surface::WindowSurface>, String> {
        use glutin::display::GlDisplay as _;
        let (width, height): (u32, u32) = window.inner_size().into();
        let width = NonZeroU32::new(width).unwrap_or(NonZeroU32::MIN);
        let height = NonZeroU32::new(height).unwrap_or(NonZeroU32::MIN);
        let surface_attributes =
            glutin::surface::SurfaceAttributesBuilder::<glutin::surface::WindowSurface>::new()
                .build(
                    window
                        .window_handle()
                        .map_err(|err| format!("window_handle: {err}"))?
                        .as_raw(),
                    width,
                    height,
                );
        unsafe {
            gl_display
                .create_window_surface(gl_config, &surface_attributes)
                .map_err(|err| format!("create_window_surface: {err}"))
        }
    }

    fn window(&self) -> &Window {
        &self.window
    }

    fn make_current(&self) -> Result<(), String> {
        use glutin::context::PossiblyCurrentGlContext as _;
        self.gl_context
            .make_current(&self.gl_surface)
            .map_err(|err| format!("make_current: {err}"))
    }

    fn resize(&self, physical_size: PhysicalSize<u32>) {
        let Some(width) = NonZeroU32::new(physical_size.width) else {
            return;
        };
        let Some(height) = NonZeroU32::new(physical_size.height) else {
            return;
        };
        use glutin::surface::GlSurface as _;
        self.gl_surface.resize(&self.gl_context, width, height);
    }

    fn swap_buffers(&self) -> glutin::error::Result<()> {
        use glutin::surface::GlSurface as _;
        self.gl_surface.swap_buffers(&self.gl_context)
    }

    fn get_proc_address(&self, addr: &std::ffi::CStr) -> *const c_void {
        use glutin::display::GlDisplay as _;
        self.gl_display.get_proc_address(addr)
    }
}

