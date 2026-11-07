//! NotifyIcon list for LiteShell: registry snapshots + optional own/proxy
//! `Shell_TrayWnd` for NIM_ADD. Native app menus need `uCallbackMessage` from
//! NIM_ADD — while Explorer owns a protected `Shell_TrayWnd`, that path is
//! blocked (see docs/native-taskbar-parity.md #34). Do not redirect clicks to
//! the system tray via GetRect/SendInput.

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, GUID, HRESULT, Interface, IUnknown, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, WaitForSingleObject, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows::Win32::UI::Controls::{TBBUTTON, TB_BUTTONCOUNT, TB_GETBUTTON, TB_GETBUTTONTEXTW};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER,
    KEY_READ, KEY_SET_VALUE, REG_DWORD, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, HKEY,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, SetWindowSubclass, SHGetKnownFolderPath, KF_FLAG_DEFAULT, NIF_GUID,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CopyIcon, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetCursorPos,
    GetWindowRect, GetWindowThreadProcessId, IsWindow, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SendMessageW, SendNotifyMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CW_USEDEFAULT, GWLP_USERDATA, GWLP_WNDPROC,
    HICON, HMENU, HWND_BROADCAST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_CONTEXTMENU, WM_COPYDATA, WM_CREATE, WM_LBUTTONDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NULL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_USER, WNDCLASSW,
    WS_POPUP,
};

use crate::icons;
use crate::logutil;

#[allow(dead_code)]
const NIF_MESSAGE: u32 = 1;
#[allow(dead_code)]
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
/// Balloon notification (`szInfo` / `szInfoTitle` / `dwInfoFlags`).
const NIF_INFO: u32 = 0x10;
/// Wire offsets of the balloon fields (32-bit handles, as the other `TRAY_WIRE_*`).
const TRAY_WIRE_INFO: usize = 288;
const TRAY_WIRE_INFO_BYTES: usize = 512;
const TRAY_WIRE_INFO_TITLE: usize = 804;
const TRAY_WIRE_INFO_TITLE_BYTES: usize = 128;
const TRAY_WIRE_INFO_FLAGS: usize = 932;
/// Balloon callbacks to the icon's owner (`shellapi.h`).
pub const NIN_BALLOONSHOW: u32 = WM_USER + 2;
pub const NIN_BALLOONHIDE: u32 = WM_USER + 3;
pub const NIN_BALLOONTIMEOUT: u32 = WM_USER + 4;
pub const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
const COPYDATA_TRAY: usize = 1;
const TRAY_MAGIC: u32 = 0x3475_3423;
const NIN_SELECT: u32 = WM_USER;
#[allow(dead_code)]
const NIN_KEYSELECT: u32 = WM_USER + 1;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
/// Wire `NOTIFYICONDATA` inside `TRAYNOTIFYDATA` uses 32-bit HWND/HICON (see zebar systray-util).
const TRAY_WIRE_HWND: usize = 4;
const TRAY_WIRE_UID: usize = 8;
const TRAY_WIRE_FLAGS: usize = 12;
const TRAY_WIRE_CALLBACK: usize = 16;
#[allow(dead_code)]
const TRAY_WIRE_HICON: usize = 20;
const TRAY_WIRE_TIP: usize = 24;
const TRAY_WIRE_TIP_BYTES: usize = 256;
/// Wire offset of `uVersion` (union with `uTimeout`) after `szInfo[256]`.
const TRAY_WIRE_VERSION: usize = 800;
const TRAY_WIRE_GUID: usize = 936;
/// Classic Vista+ wire NID size including `hBalloonIcon` (32-bit handles).
const TRAY_WIRE_NID_SIZE: usize = 956;
const NOTIFY_ICON_VERSION_4: u32 = 4;
const CLSID_TRAY_NOTIFY: GUID = GUID::from_u128(0x25DEAD04_1EAC_4911_9E3A_AD0A4AB560FD);
/// Legacy ITrayNotify (pre-Win8). Unused on Win11 but kept as fallback.
const IID_ITRAY_NOTIFY_LEGACY: GUID = GUID::from_u128(0xFB852B2C_6BAD_4605_9551_F15F87830935);
/// ITrayNotify since Windows 8 (RegisterCallback + cookie).
const IID_ITRAY_NOTIFY_WIN8: GUID = GUID::from_u128(0xD133CE13_3537_48BA_93A7_AFCD5D2053B4);
/// Callback interface Explorer invokes with each NOTIFYITEM.
const IID_INOTIFICATION_CB: GUID = GUID::from_u128(0xD782CCBA_AFB0_43F1_94DB_FDA3779EACCB);

const PREFERENCE_SHOW_WHEN_ACTIVE: u32 = 0;
#[allow(dead_code)]
const PREFERENCE_SHOW_NEVER: u32 = 1;
const PREFERENCE_SHOW_ALWAYS: u32 = 2;

fn com_icons() -> &'static Mutex<HashMap<(isize, u32), TrayIcon>> {
    static MAP: OnceLock<Mutex<HashMap<(isize, u32), TrayIcon>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn host_icons() -> &'static Mutex<HashMap<(isize, u32), TrayIcon>> {
    static MAP: OnceLock<Mutex<HashMap<(isize, u32), TrayIcon>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cross-source click targets from NIM_ADD: keys `exe|uid` and `guid:…`.
fn notify_targets() -> &'static Mutex<HashMap<String, (isize, u32, u32)>> {
    static MAP: OnceLock<Mutex<HashMap<String, (isize, u32, u32)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
/// Message sink for tray_hook.dll forwards (class `LiteShellTraySink`).
static SINK_HWND: AtomicIsize = AtomicIsize::new(0);
/// Explorer Shell_TrayWnd we subclass while coexisting (not owned by LiteShell).
static PROXY_HWND: AtomicIsize = AtomicIsize::new(0);
/// 1 = tray_hook.dll inject into explorer attempted/succeeded this session.
static HOOK_INJECTED: AtomicU32 = AtomicU32::new(0);
static TRAY_OBJ: AtomicIsize = AtomicIsize::new(0);
static TRAY_COOKIE: AtomicU32 = AtomicU32::new(0);
static LAST_LIST_LOG: AtomicU32 = AtomicU32::new(u32::MAX);

pub fn host_hwnd() -> isize {
    HOST_HWND.load(Ordering::Relaxed)
}
static TRAY_STARTED: OnceLock<()> = OnceLock::new();
static CB_VTBL: INotificationCbVtbl = INotificationCbVtbl {
    query_interface: cb_query_interface,
    add_ref: cb_add_ref,
    release: cb_release,
    notify: cb_notify,
};

#[derive(Clone, Debug)]
pub struct TrayIcon {
    pub title: String,
    pub exe: String,
    pub toolbar: isize,
    pub index: usize,
    pub hwnd: isize,
    pub uid: u32,
    pub callback: u32,
    /// `NOTIFYICON_VERSION` / `_4` from NIM_SETVERSION (affects click wParam/lParam).
    pub notify_version: u32,
    pub rgba: Option<Vec<u8>>,
    /// Explorer NOTIFYITEM.dwPreference (0 when inactive, 1 never, 2 always).
    pub preference: u32,
    pub guid: GUID,
    /// Reserved (legacy Explorer rect path removed).
    #[allow(dead_code)]
    pub click_rect: Option<(i32, i32, i32, i32)>,
    /// Subkey under HKCU\Control Panel\NotifyIconSettings (for IsPromoted).
    pub reg_key: String,
    #[allow(dead_code)]
    pub source: &'static str,
}

impl TrayIcon {
    pub fn texture_key(&self) -> String {
        if self.hwnd != 0 {
            format!("tray:{}:{}", self.hwnd, self.uid)
        } else if !self.exe.is_empty() {
            icons::texture_key(&self.exe, 0)
        } else {
            format!("tray-i:{}:{}", self.toolbar, self.index)
        }
    }

    /// Stable id for "show on taskbar corner" preference.
    pub fn pin_key(&self) -> String {
        if self.guid != GUID::default() {
            let g = self.guid;
            return format!(
                "guid:{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                g.data1,
                g.data2,
                g.data3,
                g.data4[0],
                g.data4[1],
                g.data4[2],
                g.data4[3],
                g.data4[4],
                g.data4[5],
                g.data4[6],
                g.data4[7]
            );
        }
        if !self.exe.is_empty() {
            return self.exe.to_ascii_lowercase();
        }
        if self.hwnd != 0 {
            return format!("hwnd:{}:{}", self.hwnd, self.uid);
        }
        if !self.title.is_empty() {
            return format!("title:{}", self.title.to_ascii_lowercase());
        }
        self.texture_key()
    }

    pub fn shown_on_taskbar(&self) -> bool {
        self.preference == PREFERENCE_SHOW_ALWAYS
    }
}

pub fn start() {
    TRAY_STARTED.get_or_init(|| {
        register_tray_notify();
        install_shell_tray_host();
        // Explorer normally runs Run/Startup; without it tray apps never appear (C1.3 sole-shell).
        crate::startup_run::kickoff_if_shell();
    });
}

/// Ask running tray apps to NIM_ADD again (also used by startup_run delayed retries).
pub fn rebroadcast_taskbar_created(reason: &str) {
    logutil::info(&format!("tray TaskbarCreated broadcast ({reason})"));
    broadcast_taskbar_created();
}

/// B2 / Cairo: after native bar is hidden, ensure sink+hook and ask apps to NIM_ADD again.
pub fn on_cairo_overlay(active: bool) {
    start();
    if active {
        reset_taskbar_created_budget();
        ensure_tray_ownership();
        broadcast_taskbar_created();
        logutil::info("tray: Cairo overlay on — TaskbarCreated broadcast");
    } else {
        logutil::info("tray: Cairo overlay off");
    }
}

pub fn list_notify_icons() -> Vec<TrayIcon> {
    start();
    ensure_tray_ownership();
    prune_dead_host_icons();
    // NIM_ADD host is the only source of hwnd+callback for native menus.
    let mut host = host_icons().lock().map(|m| m.clone()).unwrap_or_default();
    if host.is_empty() || host.values().all(|i| i.callback == 0) {
        harvest_toolbar_callbacks(&mut host);
    }
    let host_count = host.len();
    if host_count == 0 {
        request_taskbar_created_once();
    }
    let mut live: HashMap<(isize, u32), TrayIcon> = host;
    if let Ok(com) = com_icons().lock() {
        for (key, icon) in com.iter() {
            // COM has no callback — only fill gaps for display.
            live.entry(*key).or_insert_with(|| icon.clone());
        }
    }
    let registry = list_from_notify_settings();
    let registry_count = registry.len();
    let mut icons = Vec::with_capacity(live.len().max(registry_count));
    let mut seen = HashMap::<(isize, u32), ()>::new();

    // Prefer live NIM icons (correct hwnd/callback); registry only for order/rgba/pin.
    if !live.is_empty() {
        for reg in &registry {
            if let Some(mut live_icon) = take_matching_live(&mut live, reg) {
                enrich_live_from_registry(&mut live_icon, reg);
                let key = icon_key(&live_icon);
                seen.insert(key, ());
                icons.push(live_icon);
            }
        }
        let mut rest: Vec<TrayIcon> = live.into_values().collect();
        rest.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then_with(|| a.pin_key().cmp(&b.pin_key()))
        });
        for icon in rest {
            let key = icon_key(&icon);
            if seen.insert(key, ()).is_none() {
                icons.push(icon);
            }
        }
    } else {
        // Display-only until TaskbarCreated fills the host.
        for mut icon in registry {
            enrich_from_process(&mut icon);
            let key = icon_key(&icon);
            seen.insert(key, ());
            icons.push(icon);
        }
    }

    refresh_tray_display_icons(&mut icons);

    let with_cb = icons.iter().filter(|i| i.callback != 0).count();
    let fingerprint = (icons.len() as u32)
        .wrapping_mul(1009)
        .wrapping_add(host_count as u32)
        .wrapping_mul(17)
        .wrapping_add(registry_count as u32)
        .wrapping_mul(13)
        .wrapping_add(with_cb as u32);
    if LAST_LIST_LOG.swap(fingerprint, Ordering::Relaxed) != fingerprint {
        logutil::info(&format!(
            "tray icons total={} host={} registry={} with_callback={} owned={} proxy={} hook={}",
            icons.len(),
            host_count,
            registry_count,
            with_cb,
            HOST_HWND.load(Ordering::Relaxed) != 0,
            PROXY_HWND.load(Ordering::Relaxed) != 0,
            HOOK_INJECTED.load(Ordering::Relaxed) != 0
        ));
    }
    icons
}

fn enrich_live_from_registry(live: &mut TrayIcon, reg: &TrayIcon) {
    if live.rgba.is_none() {
        live.rgba = reg.rgba.clone();
    }
    // Live NIM tip is authoritative; never replace a non-empty live tip with registry InitialTooltip.
    if live.title.is_empty() && !reg.title.is_empty() {
        live.title = reg.title.clone();
    }
    if live.exe.is_empty() && !reg.exe.is_empty() {
        live.exe = reg.exe.clone();
    }
    if live.guid == GUID::default() && reg.guid != GUID::default() {
        live.guid = reg.guid;
    }
    if live.reg_key.is_empty() && !reg.reg_key.is_empty() {
        live.reg_key = reg.reg_key.clone();
    }
    if reg.preference == PREFERENCE_SHOW_ALWAYS {
        live.preference = PREFERENCE_SHOW_ALWAYS;
    }
}

/// Prefer live COM HICONs, then exe shell icons — avoid sticky registry snapshots.
fn refresh_tray_display_icons(icons: &mut [TrayIcon]) {
    let com = com_icons().lock().ok();
    for icon in icons.iter_mut() {
        let mut from_com = false;
        if let Some(ref guard) = com {
            if let Some(live) = guard
                .get(&icon_key(icon))
                .or_else(|| guard.values().find(|other| icons_match(icon, other)))
            {
                if let Some(ref rgba) = live.rgba {
                    icon.rgba = Some(rgba.clone());
                    from_com = true;
                }
            }
        }
        if from_com {
            continue;
        }
        if !icon.exe.is_empty() {
            // The exe's icon from the cache (the list is rebuilt on every tray change).
            if let Some(rgba) = exe_icon_cached(&icon.exe) {
                icon.rgba = Some(rgba);
            }
        }
    }
}

fn take_matching_live(
    live: &mut HashMap<(isize, u32), TrayIcon>,
    icon: &TrayIcon,
) -> Option<TrayIcon> {
    let key = icon_key(icon);
    if let Some(found) = live.remove(&key) {
        return Some(found);
    }
    let match_key = live.iter().find_map(|(k, other)| {
        if icons_match(icon, other) {
            Some(*k)
        } else {
            None
        }
    });
    match_key.and_then(|k| live.remove(&k))
}

fn icons_match(a: &TrayIcon, b: &TrayIcon) -> bool {
    if a.guid != GUID::default() && a.guid == b.guid {
        return true;
    }
    if a.hwnd != 0 && a.hwnd == b.hwnd && a.uid == b.uid {
        return true;
    }
    if a.uid != 0 && a.uid == b.uid && exe_names_match(&a.exe, &b.exe) {
        return true;
    }
    false
}

fn exe_names_match(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let name = |p: &str| {
        std::path::Path::new(p)
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let na = name(a);
    let nb = name(b);
    !na.is_empty() && na == nb
}

fn remember_notify_target(icon: &TrayIcon) {
    if icon.hwnd == 0 || icon.callback == 0 {
        return;
    }
    let Ok(mut guard) = notify_targets().lock() else {
        return;
    };
    if !icon.exe.is_empty() {
        guard.insert(
            format!("{}|{}", icon.exe.to_ascii_lowercase(), icon.uid),
            (icon.hwnd, icon.uid, icon.callback),
        );
        if let Some(name) = std::path::Path::new(&icon.exe).file_name() {
            guard.insert(
                format!("{}|{}", name.to_string_lossy().to_ascii_lowercase(), icon.uid),
                (icon.hwnd, icon.uid, icon.callback),
            );
        }
    }
    if icon.guid != GUID::default() {
        guard.insert(
            icon.pin_key(),
            (icon.hwnd, icon.uid, icon.callback),
        );
    }
}

fn forget_notify_target(hwnd: isize, uid: u32) {
    let Ok(mut guard) = notify_targets().lock() else {
        return;
    };
    guard.retain(|_, (h, u, _)| !(*h == hwnd && *u == uid));
}

fn enrich_from_process(icon: &mut TrayIcon) {
    if icon.hwnd != 0 || icon.exe.is_empty() {
        return;
    }
    if let Some(hwnd) = windows_for_exe(&icon.exe).into_iter().next() {
        icon.hwnd = hwnd;
    }
}

/// Toggle "show on taskbar corner" via NotifyIconSettings.IsPromoted (Win11-safe).
/// Avoids ITrayNotify::SetPreference — wrong vtable fallback was crashing on RMB.
pub fn set_corner_preference(icon: &TrayIcon, show_always: bool) -> bool {
    start();
    let preference = if show_always {
        PREFERENCE_SHOW_ALWAYS
    } else {
        PREFERENCE_SHOW_WHEN_ACTIVE
    };
    let promoted: u32 = if show_always { 1 } else { 0 };
    let wrote = if !icon.reg_key.is_empty() {
        write_is_promoted(&icon.reg_key, promoted)
    } else {
        write_is_promoted_for_icon(icon, promoted)
    };
    if !wrote {
        logutil::info(&format!(
            "tray IsPromoted write failed title={} key={}",
            icon.title, icon.reg_key
        ));
    }
    if let Ok(mut guard) = com_icons().lock() {
        if let Some(entry) = guard.get_mut(&icon_key(icon)) {
            entry.preference = preference;
        }
    }
    wrote
}

fn write_is_promoted(reg_key: &str, promoted: u32) -> bool {
    unsafe {
        let mut root = HKEY::default();
        let path = w!("Control Panel\\NotifyIconSettings");
        if RegOpenKeyExW(HKEY_CURRENT_USER, path, Some(0), KEY_READ, &mut root).is_err() {
            return false;
        }
        let key_wide: Vec<u16> = reg_key.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sub = HKEY::default();
        let opened = RegOpenKeyExW(
            root,
            windows::core::PCWSTR(key_wide.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut sub,
        );
        let _ = RegCloseKey(root);
        if opened.is_err() {
            return false;
        }
        let value = promoted;
        let ok = RegSetValueExW(
            sub,
            w!("IsPromoted"),
            Some(0),
            REG_DWORD,
            Some(std::slice::from_raw_parts(
                (&value as *const u32).cast::<u8>(),
                4,
            )),
        )
        .is_ok();
        let _ = RegCloseKey(sub);
        ok
    }
}

fn write_is_promoted_for_icon(icon: &TrayIcon, promoted: u32) -> bool {
    let icons = list_from_notify_settings();
    if let Some(found) = icons.iter().find(|other| {
        (!icon.reg_key.is_empty() && other.reg_key == icon.reg_key)
            || (icon.guid != GUID::default() && other.guid == icon.guid)
            || (icon.uid != 0
                && other.uid == icon.uid
                && !icon.exe.is_empty()
                && other.exe.eq_ignore_ascii_case(&icon.exe))
    }) {
        if !found.reg_key.is_empty() {
            return write_is_promoted(&found.reg_key, promoted);
        }
    }
    false
}

/// Optional: show Explorer overflow when present. Not used by default — Win11 XAML
/// island often steals focus and shows empty while LiteShell has its own popout.
#[allow(dead_code)]
pub fn open_native_overflow() -> bool {
    use crate::bar_logic::NATIVE_OVERFLOW_CLASSES;
    use windows::core::PCWSTR;
    unsafe {
        for class in NATIVE_OVERFLOW_CLASSES {
            let wide: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
            if let Ok(hwnd) = FindWindowW(PCWSTR(wide.as_ptr()), PCWSTR::null()) {
                if hwnd.0.is_null() {
                    continue;
                }
                let mut cursor = windows::Win32::Foundation::POINT::default();
                let _ = GetCursorPos(&mut cursor);
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                let w = (rect.right - rect.left).max(280);
                let h = (rect.bottom - rect.top).max(120);
                let x = cursor.x - w / 2;
                let y = cursor.y - h - 8;
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                logutil::info(&format!("tray native overflow shown class={class}"));
                return true;
            }
        }
    }
    logutil::info("tray native overflow window not found");
    false
}

/// Which click a tray icon got.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotifyClick {
    Left,
    /// The second click of a double click: Explorer sends `WM_LBUTTONDBLCLK` + up after
    /// the first click's down + up. Programs that open on a double click (µTorrent)
    /// never opened without it.
    Double,
    Right,
}

/// Activate a tray icon by posting to the owner window's uCallbackMessage.
/// Returns false when callback is unknown (own host not receiving NIM_ADD yet).
pub fn click_notify_icon_button(icon: &TrayIcon, click: NotifyClick) -> bool {
    let Some((hwnd, uid, callback)) = resolve_notify_target(icon) else {
        logutil::info(&format!(
            "tray click deferred (no own callback yet) title={}",
            icon.title
        ));
        return false;
    };
    let version = resolve_notify_version(icon);
    post_notify_click(hwnd, uid, callback, version, click);
    logutil::info(&format!(
        "tray {click:?} click hwnd={hwnd:#x} uid={uid} cb={callback} ver={version} title={}",
        icon.title
    ));
    true
}

fn post_notify_click(hwnd: isize, uid: u32, callback: u32, version: u32, click: NotifyClick) {
    let right = click == NotifyClick::Right;
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if !unsafe { IsWindow(Some(window)).as_bool() } {
        logutil::info(&format!("tray click: IsWindow=0 hwnd={hwnd:#x}"));
        return;
    }
    unsafe {
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(window, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        // TrackPopupMenu in many tray apps needs the owner foreground. Not on a left click:
        // a program that hides to the tray (µTorrent) read its own window in front as
        // "already open" and hid it again — Explorer only allows it to come forward.
        if right {
            let _ = SetForegroundWindow(window);
        }

        let mut cursor = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut cursor);

        // Match Explorer/zebar: mouse DOWN+UP, then v3+ extras (NIN_SELECT / WM_CONTEXTMENU).
        // SendNotifyMessage — async, no UI deadlock (unlike SendMessage+AttachThreadInput).
        let mouse: &[u32] = match click {
            NotifyClick::Right => &[WM_RBUTTONDOWN, WM_RBUTTONUP],
            NotifyClick::Double => &[WM_LBUTTONDBLCLK, WM_LBUTTONUP],
            NotifyClick::Left => &[WM_LBUTTONDOWN, WM_LBUTTONUP],
        };
        for &ev in mouse {
            notify_icon_message(window, callback, uid, version, ev, cursor);
        }
        // Explorer sends NIN_SELECT / WM_CONTEXTMENU for notify version >= 3.
        if version >= 3 && click != NotifyClick::Double {
            let extra = if right { WM_CONTEXTMENU } else { NIN_SELECT };
            notify_icon_message(window, callback, uid, version, extra, cursor);
        }
        // Lets TrackPopupMenu dismiss cleanly when clicking away (MSDN tray sample).
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// A classic tray balloon (`NIF_INFO`) — Explorer drew these; LiteShell shows them as a
/// toast by the status area (`ui.rs` `PopoutId::Balloon`).
#[derive(Clone, Debug)]
pub struct Balloon {
    pub hwnd: isize,
    pub uid: u32,
    pub callback: u32,
    pub version: u32,
    /// The program: its tray tooltip, else its exe name.
    pub app: String,
    pub title: String,
    /// Empty = the program takes its balloon back.
    pub text: String,
    /// `NIIF_INFO` 1 / `NIIF_WARNING` 2 / `NIIF_ERROR` 3, else 0.
    pub kind: u32,
}

static BALLOON_SINK: OnceLock<Box<dyn Fn(Balloon) + Send + Sync>> = OnceLock::new();

pub fn set_balloon_sink(sink: impl Fn(Balloon) + Send + Sync + 'static) {
    let _ = BALLOON_SINK.set(Box::new(sink));
}

/// Tell the balloon's program what happened to it (`NIN_BALLOON*`).
pub fn balloon_event(balloon: &Balloon, message: u32) {
    let window = HWND(balloon.hwnd as *mut core::ffi::c_void);
    if balloon.callback == 0 || !unsafe { IsWindow(Some(window)).as_bool() } {
        return;
    }
    let mut cursor = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
        if message == NIN_BALLOONUSERCLICK {
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(window, Some(&mut pid));
            if pid != 0 {
                let _ = AllowSetForegroundWindow(pid);
            }
        }
    }
    notify_icon_message(window, balloon.callback, balloon.uid, balloon.version, message, cursor);
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

/// The balloon of a NIM_ADD / NIM_MODIFY that carries `NIF_INFO`.
fn wire_balloon(nid: &[u8], icon: &TrayIcon) -> Option<Balloon> {
    if nid.len() < TRAY_WIRE_INFO_FLAGS + 4 {
        return None;
    }
    let text = utf16z_from_bytes(&nid[TRAY_WIRE_INFO..TRAY_WIRE_INFO + TRAY_WIRE_INFO_BYTES]);
    let title = utf16z_from_bytes(
        &nid[TRAY_WIRE_INFO_TITLE..TRAY_WIRE_INFO_TITLE + TRAY_WIRE_INFO_TITLE_BYTES],
    );
    let kind = u32_at(nid, TRAY_WIRE_INFO_FLAGS) & 0x0F;
    Some(Balloon {
        hwnd: icon.hwnd,
        uid: icon.uid,
        callback: icon.callback,
        version: icon.notify_version,
        app: icon.title.clone(),
        title,
        text,
        kind: if (1..=3).contains(&kind) { kind } else { 0 },
    })
}

/// Pack tray callback wParam/lParam like Shell32 / zebar systray-util.
fn notify_icon_message(
    window: HWND,
    callback: u32,
    uid: u32,
    version: u32,
    message: u32,
    cursor: windows::Win32::Foundation::POINT,
) {
    // version > 3 (NOTIFYICON_VERSION_4): wParam=MAKELONG(x,y), lParam=MAKELPARAM(msg, uid)
    // version <= 3 (incl. 0): wParam=uid, lParam=MAKELPARAM(msg, 0)
    let (wparam, lparam) = if version > 3 {
        let wparam = WPARAM(
            (((cursor.y as u16 as u32) << 16) | (cursor.x as u16 as u32)) as usize,
        );
        let lparam = LPARAM((((uid as u32) << 16) | (message & 0xffff)) as isize);
        (wparam, lparam)
    } else {
        (
            WPARAM(uid as usize),
            LPARAM((message & 0xffff) as isize),
        )
    };
    unsafe {
        let _ = SendNotifyMessageW(window, callback, wparam, lparam);
    }
}

fn resolve_notify_target(icon: &TrayIcon) -> Option<(isize, u32, u32)> {
    let mut hwnd = icon.hwnd;
    let mut uid = icon.uid;
    let mut callback = icon.callback;

    if let Some(live) = lookup_live_icon(icon) {
        if live.hwnd != 0 {
            hwnd = live.hwnd;
        }
        if live.uid != 0 || live.callback != 0 {
            uid = live.uid;
        }
        if live.callback != 0 {
            callback = live.callback;
        }
    }

    if callback == 0 || hwnd == 0 {
        if let Ok(guard) = notify_targets().lock() {
            let keys = [
                icon.pin_key(),
                format!("{}|{}", icon.exe.to_ascii_lowercase(), icon.uid),
                std::path::Path::new(&icon.exe)
                    .file_name()
                    .map(|n| format!("{}|{}", n.to_string_lossy().to_ascii_lowercase(), icon.uid))
                    .unwrap_or_default(),
            ];
            for key in keys {
                if key.is_empty() {
                    continue;
                }
                if let Some((h, u, cb)) = guard.get(&key) {
                    if *h != 0 && *cb != 0 {
                        hwnd = *h;
                        uid = *u;
                        callback = *cb;
                        break;
                    }
                }
            }
        }
    }

    // Never guess WM_USER — wrong callback opens/activates the main window.
    if hwnd == 0 || callback == 0 {
        return None;
    }
    let window = HWND(hwnd as *mut core::ffi::c_void);
    if !unsafe { IsWindow(Some(window)).as_bool() } {
        return None;
    }
    Some((hwnd, uid, callback))
}

fn resolve_notify_version(icon: &TrayIcon) -> u32 {
    if icon.notify_version != 0 {
        return icon.notify_version;
    }
    if let Some(live) = lookup_live_icon(icon) {
        if live.notify_version != 0 {
            return live.notify_version;
        }
    }
    0
}

/// True when we have a live owner hwnd + uCallbackMessage (native tray menu possible).
#[allow(dead_code)]
pub fn can_notify_click(icon: &TrayIcon) -> bool {
    resolve_notify_target(icon).is_some()
}

fn lookup_live_icon(icon: &TrayIcon) -> Option<TrayIcon> {
    let maps = [host_icons(), com_icons()];
    for map in maps {
        if let Ok(guard) = map.lock() {
            if let Some(found) = guard.values().find(|other| icons_match(icon, other)) {
                return Some(found.clone());
            }
        }
    }
    None
}

fn harvest_toolbar_callbacks(host: &mut HashMap<(isize, u32), TrayIcon>) {
    for toolbar in find_tray_toolbars() {
        let Ok(found) = read_toolbar_icons(toolbar) else {
            continue;
        };
        for icon in found {
            if icon.hwnd == 0 || icon.callback == 0 {
                continue;
            }
            remember_notify_target(&icon);
            let key = icon_key(&icon);
            match host.get_mut(&key) {
                Some(existing) => {
                    if existing.callback == 0 {
                        existing.callback = icon.callback;
                    }
                    if existing.hwnd == 0 {
                        existing.hwnd = icon.hwnd;
                    }
                }
                None => {
                    host.insert(key, icon.clone());
                    upsert_icon(host_icons(), icon);
                }
            }
        }
    }
}

fn find_tray_toolbars() -> Vec<HWND> {
    let mut found = Vec::new();
    unsafe {
        if let Ok(overflow) = FindWindowW(w!("NotifyIconOverflowWindow"), windows::core::PCWSTR::null())
        {
            collect_toolbars(overflow, &mut found);
        }
        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), windows::core::PCWSTR::null()) {
            if let Ok(notify) = FindWindowExW(Some(tray), None, w!("TrayNotifyWnd"), windows::core::PCWSTR::null())
            {
                collect_toolbars(notify, &mut found);
                if let Ok(pager) =
                    FindWindowExW(Some(notify), None, w!("SysPager"), windows::core::PCWSTR::null())
                {
                    collect_toolbars(pager, &mut found);
                }
            }
        }
    }
    found.sort_by_key(|hwnd| hwnd.0 as isize);
    found.dedup_by_key(|hwnd| hwnd.0 as isize);
    found
}

fn collect_toolbars(parent: HWND, out: &mut Vec<HWND>) {
    unsafe {
        let mut after: Option<HWND> = None;
        loop {
            match FindWindowExW(Some(parent), after, w!("ToolbarWindow32"), windows::core::PCWSTR::null())
            {
                Ok(child) if !child.0.is_null() => {
                    out.push(child);
                    after = Some(child);
                }
                _ => break,
            }
        }
    }
}

fn read_toolbar_icons(toolbar: HWND) -> Result<Vec<TrayIcon>, String> {
    unsafe {
        let count = SendMessageW(toolbar, TB_BUTTONCOUNT, None, None).0;
        if count <= 0 {
            return Ok(Vec::new());
        }
        let Some((process, remote)) = remote_buffer(toolbar, 1024) else {
            return Err("OpenProcess/VirtualAllocEx Explorer failed".into());
        };
        let mut icons = Vec::new();
        for index in 0..count as usize {
            let ok = SendMessageW(
                toolbar,
                TB_GETBUTTON,
                Some(WPARAM(index)),
                Some(LPARAM(remote as isize)),
            );
            if ok.0 == 0 {
                continue;
            }
            let mut button = TBBUTTON::default();
            if ReadProcessMemory(
                process,
                remote,
                &mut button as *mut TBBUTTON as *mut core::ffi::c_void,
                std::mem::size_of::<TBBUTTON>(),
                None,
            )
            .is_err()
            {
                continue;
            }
            let mut tray = TrayData::default();
            if button.dwData != 0 {
                let _ = ReadProcessMemory(
                    process,
                    button.dwData as *const core::ffi::c_void,
                    &mut tray as *mut TrayData as *mut core::ffi::c_void,
                    std::mem::size_of::<TrayData>(),
                    None,
                );
            }
            let title = button_text(toolbar, process, remote, button.idCommand)
                .or_else(|| remote_wstring(process, button.iString as usize))
                .unwrap_or_else(|| format!("Tray icon {}", index + 1));
            let hwnd = HWND(tray.hwnd as *mut core::ffi::c_void);
            let exe = if hwnd.0.is_null() {
                String::new()
            } else {
                icons::exe_path_for_window(hwnd)
            };
            icons.push(TrayIcon {
                title,
                exe,
                toolbar: toolbar.0 as isize,
                index,
                hwnd: tray.hwnd as isize,
                uid: tray.uid,
                callback: tray.callback,
                notify_version: 0,
                rgba: None,
                preference: PREFERENCE_SHOW_WHEN_ACTIVE,
                guid: GUID::default(),
                click_rect: None,
                reg_key: String::new(),
                source: "toolbar",
            });
        }
        let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        let _ = windows::Win32::Foundation::CloseHandle(process);
        Ok(icons)
    }
}

fn button_text(
    toolbar: HWND,
    process: windows::Win32::Foundation::HANDLE,
    remote: *mut core::ffi::c_void,
    id_command: i32,
) -> Option<String> {
    unsafe {
        let len = SendMessageW(
            toolbar,
            TB_GETBUTTONTEXTW,
            Some(WPARAM(id_command as usize)),
            Some(LPARAM(remote as isize)),
        )
        .0;
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).saturating_add(1).min(512)];
        let _ = ReadProcessMemory(
            process,
            remote,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            buf.len() * 2,
            None,
        );
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

fn remote_wstring(process: windows::Win32::Foundation::HANDLE, addr: usize) -> Option<String> {
    if addr == 0 || addr < 0x10000 {
        return None;
    }
    let mut buf = [0u16; 128];
    unsafe {
        ReadProcessMemory(
            process,
            addr as *const core::ffi::c_void,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            buf.len() * 2,
            None,
        )
        .ok()?;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn remote_buffer(hwnd: HWND, size: usize) -> Option<(windows::Win32::Foundation::HANDLE, *mut core::ffi::c_void)> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let access = PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_QUERY_INFORMATION;
    let process = unsafe { OpenProcess(access, false, pid).ok()? };
    let remote = unsafe {
        VirtualAllocEx(
            process,
            None,
            size.max(1024),
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote.is_null() {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(process) };
        return None;
    }
    Some((process, remote))
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TrayData {
    hwnd: usize,
    uid: u32,
    callback: u32,
    reserved: [u32; 2],
    hicon: usize,
}

fn icon_key(icon: &TrayIcon) -> (isize, u32) {
    if icon.hwnd != 0 {
        (icon.hwnd, icon.uid)
    } else if icon.guid != GUID::default() {
        (guid_to_key(&icon.guid), 1)
    } else if !icon.exe.is_empty() && icon.uid != 0 {
        (exe_to_key(&icon.exe), icon.uid)
    } else {
        (icon.toolbar, icon.index as u32)
    }
}

fn guid_to_key(guid: &GUID) -> isize {
    let mut h = guid.data1 as u64;
    h = h.wrapping_mul(0x1000_0001).wrapping_add(guid.data2 as u64);
    h = h.wrapping_mul(0x1000_0001).wrapping_add(guid.data3 as u64);
    for b in guid.data4 {
        h = h.wrapping_mul(31).wrapping_add(b as u64);
    }
    h as isize
}

fn exe_to_key(exe: &str) -> isize {
    let mut h = 0u64;
    for b in exe.to_ascii_lowercase().bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as u64);
    }
    h as isize
}

fn list_from_notify_settings() -> Vec<TrayIcon> {
    unsafe {
        let mut root = HKEY::default();
        let path = w!("Control Panel\\NotifyIconSettings");
        if RegOpenKeyExW(HKEY_CURRENT_USER, path, Some(0), KEY_READ, &mut root).is_err() {
            return Vec::new();
        }
        let order = read_ui_order_list(root);
        let mut by_key: HashMap<String, TrayIcon> = HashMap::new();
        // The open windows by program, made once for all the entries (on demand).
        let mut owners: Option<HashMap<String, isize>> = None;
        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 64];
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumKeyExW(
                root,
                index,
                Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if status.is_err() {
                break;
            }
            index += 1;
            let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let mut sub = HKEY::default();
            if RegOpenKeyExW(
                root,
                windows::core::PCWSTR(name_buf.as_ptr()),
                Some(0),
                KEY_READ,
                &mut sub,
            )
            .is_err()
            {
                continue;
            }
            let exe_raw = reg_sz(sub, w!("ExecutablePath")).unwrap_or_default();
            let exe = resolve_notify_exe_path(&exe_raw);
            let tip = reg_sz(sub, w!("InitialTooltip")).unwrap_or_default();
            let guid = reg_sz(sub, w!("IconGuid"))
                .and_then(|s| parse_guid(&s))
                .unwrap_or_default();
            let uid = reg_dword(sub, w!("UID")).unwrap_or(0);
            let promoted = reg_dword(sub, w!("IsPromoted")).unwrap_or(0) == 1;
            let snapshot = reg_binary(sub, w!("IconSnapshot"));
            let _ = RegCloseKey(sub);

            let (running, hwnd) = probe_notify_owner(&guid, uid, &exe, &mut owners);
            // Skip stale history entries that are not live and not promoted.
            if !running && !promoted {
                continue;
            }

            // Prefer live shell icon from the exe — IconSnapshot often keeps old badges
            // (Defender alert / Intel update) long after the app tip is fine.
            let rgba = if !exe.is_empty() {
                exe_icon_cached(&exe).or_else(|| snapshot.as_deref().and_then(png_bytes_to_rgba))
            } else {
                snapshot.as_deref().and_then(png_bytes_to_rgba)
            };
            let title = if !tip.is_empty() {
                tip
            } else {
                std::path::Path::new(&exe)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Tray {key_name}"))
            };
            by_key.insert(
                key_name.clone(),
                TrayIcon {
                    title,
                    exe,
                    toolbar: 0,
                    index: 0,
                    hwnd,
                    uid,
                    callback: 0,
                    notify_version: 0,
                    rgba,
                    preference: if promoted {
                        PREFERENCE_SHOW_ALWAYS
                    } else {
                        PREFERENCE_SHOW_WHEN_ACTIVE
                    },
                    guid,
                    click_rect: None,
                    reg_key: key_name,
                    source: "registry",
                },
            );
        }
        let _ = RegCloseKey(root);
        let mut icons = Vec::with_capacity(by_key.len());
        if !order.is_empty() {
            for key in &order {
                if let Some(icon) = by_key.remove(key) {
                    icons.push(icon);
                }
            }
        }
        let mut rest: Vec<_> = by_key.into_values().collect();
        rest.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then_with(|| a.pin_key().cmp(&b.pin_key()))
        });
        icons.extend(rest);
        icons
    }
}

fn read_ui_order_list(root: HKEY) -> Vec<String> {
    let Some(bytes) = reg_binary(root, w!("UIOrderList")) else {
        return Vec::new();
    };
    bytes
        .chunks_exact(8)
        .map(|chunk| {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(chunk);
            u64::from_le_bytes(arr).to_string()
        })
        .collect()
}

fn reg_sz(key: HKEY, name: windows::core::PCWSTR) -> Option<String> {
    unsafe {
        let mut size = 0u32;
        let mut kind = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
        if RegGetValueW(
            key,
            None,
            name,
            RRF_RT_REG_SZ,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
        .is_err()
            || size < 2
        {
            return None;
        }
        let mut buf = vec![0u16; (size as usize / 2).max(1)];
        let mut byte_size = (buf.len() * 2) as u32;
        if RegGetValueW(
            key,
            None,
            name,
            RRF_RT_REG_SZ,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut byte_size),
        )
        .is_err()
        {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

fn reg_dword(key: HKEY, name: windows::core::PCWSTR) -> Option<u32> {
    unsafe {
        let mut value = 0u32;
        let mut size = 4u32;
        let mut kind = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
        if RegGetValueW(
            key,
            None,
            name,
            RRF_RT_REG_DWORD,
            Some(&mut kind),
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
        .is_err()
        {
            return None;
        }
        Some(value)
    }
}

fn reg_binary(key: HKEY, name: windows::core::PCWSTR) -> Option<Vec<u8>> {
    unsafe {
        let mut size = 0u32;
        let mut kind = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
        if RegGetValueW(
            key,
            None,
            name,
            RRF_RT_REG_BINARY,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
        .is_err()
            || size == 0
        {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let mut byte_size = size;
        if RegGetValueW(
            key,
            None,
            name,
            RRF_RT_REG_BINARY,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut byte_size),
        )
        .is_err()
        {
            return None;
        }
        buf.truncate(byte_size as usize);
        Some(buf)
    }
}

fn parse_guid(text: &str) -> Option<GUID> {
    let trimmed = text.trim().trim_start_matches('{').trim_end_matches('}');
    GUID::try_from(trimmed).ok()
}

fn resolve_notify_exe_path(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if let Some(rest) = raw.strip_prefix('{') {
        if let Some((guid_part, path_part)) = rest.split_once('}') {
            if let Ok(guid) = GUID::try_from(guid_part) {
                if let Some(folder) = known_folder_path(&guid) {
                    let joined = folder.join(path_part.trim_start_matches('\\'));
                    return joined.to_string_lossy().into_owned();
                }
            }
        }
    }
    raw.to_string()
}

fn known_folder_path(id: &GUID) -> Option<std::path::PathBuf> {
    unsafe {
        let pw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let ptr = pw.0;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let path = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(Some(ptr.cast()));
        Some(std::path::PathBuf::from(path))
    }
}

fn png_bytes_to_rgba(bytes: &[u8]) -> Option<Vec<u8>> {
    let px = crate::chrome::BAR_ICON_SIZE as u32;
    let img = image::load_from_memory(bytes)
        .ok()?
        .resize_exact(px, px, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Some(img.into_raw())
}

/// Resolve owner hwnd without Explorer's Shell_NotifyIconGetRect.
/// A program's icon for the tray list, kept a few minutes: the list is read every two
/// seconds, and taking the icon out of the exe each time (for every registry entry) was
/// most of the bar's frame.
fn exe_icon_cached(exe: &str) -> Option<Vec<u8>> {
    const KEEP: std::time::Duration = std::time::Duration::from_secs(300);
    static ICONS: Mutex<Option<HashMap<String, (std::time::Instant, Option<Vec<u8>>)>>> = Mutex::new(None);
    let key = exe.to_ascii_lowercase();
    if let Some(hit) = ICONS
        .lock()
        .ok()
        .and_then(|m| m.as_ref()?.get(&key).filter(|(at, _)| at.elapsed() < KEEP).map(|(_, rgba)| rgba.clone()))
    {
        return hit;
    }
    let rgba = icons::rgba_from_path(std::path::Path::new(exe), crate::chrome::BAR_ICON_SIZE as i32);
    if let Ok(mut m) = ICONS.lock() {
        let m = m.get_or_insert_with(HashMap::new);
        if m.len() > 256 {
            m.clear();
        }
        m.insert(key, (std::time::Instant::now(), rgba.clone()));
    }
    rgba
}

/// The first top-level window of each program (lower-case exe path → hwnd): one pass over
/// the windows, each process asked for its path once.
fn windows_by_exe() -> HashMap<String, isize> {
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    unsafe extern "system" fn push(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<(u32, isize)>) };
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0 {
            list.push((pid, hwnd.0 as isize));
        }
        windows::core::BOOL(1)
    }
    let mut list: Vec<(u32, isize)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(push), LPARAM(&mut list as *mut _ as isize));
    }
    let mut done: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut out: HashMap<String, isize> = HashMap::new();
    for (pid, hwnd) in list {
        if !done.insert(pid) {
            continue;
        }
        let path = icons::exe_path_for_window(HWND(hwnd as *mut _)).to_ascii_lowercase();
        if !path.is_empty() {
            out.entry(path).or_insert(hwnd);
        }
    }
    out
}

fn probe_notify_owner(
    guid: &GUID,
    uid: u32,
    exe: &str,
    owners: &mut Option<HashMap<String, isize>>,
) -> (bool, isize) {
    if let Ok(guard) = host_icons().lock() {
        if let Some(found) = guard.values().find(|icon| {
            (*guid != GUID::default() && icon.guid == *guid)
                || (uid != 0
                    && icon.uid == uid
                    && !exe.is_empty()
                    && icon.exe.eq_ignore_ascii_case(exe))
        }) {
            if found.hwnd != 0 {
                return (true, found.hwnd);
            }
        }
    }
    if !exe.is_empty() {
        let owners = owners.get_or_insert_with(windows_by_exe);
        if let Some(hwnd) = owners.get(&exe.to_ascii_lowercase()) {
            return (true, *hwnd);
        }
    }
    (false, 0)
}

fn windows_for_exe(exe: &str) -> Vec<isize> {
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    let target = exe.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut state = (&target, &mut out);
    unsafe {
        let _ = EnumWindows(
            Some(enum_exe_windows),
            LPARAM(&mut state as *mut _ as isize),
        );
    }
    out
}

unsafe extern "system" fn enum_exe_windows(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut (&String, &mut Vec<isize>)) };
    let path = icons::exe_path_for_window(hwnd).to_ascii_lowercase();
    if !path.is_empty() && path == *state.0 {
        state.1.push(hwnd.0 as isize);
    }
    windows::core::BOOL(1)
}

fn wide_ptr_to_string(ptr: PWSTR) -> String {
    if ptr.0.is_null() {
        return String::new();
    }
    unsafe { ptr.to_string().unwrap_or_default() }
}

fn rgba_from_hicon(icon: HICON) -> Option<Vec<u8>> {
    if icon.0.is_null() {
        return None;
    }
    unsafe {
        let copy = CopyIcon(icon).ok()?;
        let rgba = icons::hicon_to_rgba(copy, crate::chrome::BAR_ICON_SIZE as i32);
        let _ = DestroyIcon(copy);
        rgba
    }
}

/// `true` when the icon was not there before.
fn upsert_icon(map: &Mutex<HashMap<(isize, u32), TrayIcon>>, icon: TrayIcon) -> bool {
    // The bar lists the icons again on this, not on a timer.
    crate::bar_events::mark(crate::bar_events::TRAY);
    match map.lock() {
        Ok(mut guard) => guard.insert(icon_key(&icon), icon).is_none(),
        Err(_) => false,
    }
}

fn remove_icon(map: &Mutex<HashMap<(isize, u32), TrayIcon>>, hwnd: isize, uid: u32) {
    // The bar lists the icons again on this, not on a timer.
    crate::bar_events::mark(crate::bar_events::TRAY);
    if let Ok(mut guard) = map.lock() {
        guard.remove(&(hwnd, uid));
    }
}

#[repr(C)]
struct NotifyItem {
    psz_exe: PWSTR,
    psz_tip: PWSTR,
    hicon: HICON,
    hwnd: HWND,
    dw_preference: u32,
    uid: u32,
    guid: GUID,
}

#[repr(C)]
struct INotificationCbVtbl {
    query_interface: unsafe extern "system" fn(
        *mut NotificationCb,
        *const GUID,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut NotificationCb) -> u32,
    release: unsafe extern "system" fn(*mut NotificationCb) -> u32,
    notify: unsafe extern "system" fn(*mut NotificationCb, u32, *const NotifyItem) -> HRESULT,
}

#[repr(C)]
struct NotificationCb {
    vtbl: *const INotificationCbVtbl,
    refs: AtomicU32,
}

unsafe extern "system" fn cb_query_interface(
    this: *mut NotificationCb,
    iid: *const GUID,
    out: *mut *mut core::ffi::c_void,
) -> HRESULT {
    if this.is_null() || iid.is_null() || out.is_null() {
        return HRESULT(0x8000_4003u32 as i32); // E_POINTER
    }
    let iid = unsafe { *iid };
    if iid == IUnknown::IID || iid == IID_INOTIFICATION_CB {
        unsafe {
            *out = this as *mut core::ffi::c_void;
            cb_add_ref(this);
        }
        HRESULT(0)
    } else {
        logutil::info(&format!(
            "tray cb QI rejected {:08x}-{:04x}-{:04x}",
            iid.data1, iid.data2, iid.data3
        ));
        // Keep quiet after first few — Explorer probes many optional IIDs.
        unsafe {
            *out = std::ptr::null_mut();
        }
        HRESULT(0x8000_4002u32 as i32) // E_NOINTERFACE
    }
}

unsafe extern "system" fn cb_add_ref(this: *mut NotificationCb) -> u32 {
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn cb_release(this: *mut NotificationCb) -> u32 {
    let n = unsafe { (*this).refs.fetch_sub(1, Ordering::Release) } - 1;
    if n == 0 {
        unsafe {
            drop(Box::from_raw(this));
        }
    }
    n
}

unsafe extern "system" fn cb_notify(
    _this: *mut NotificationCb,
    event: u32,
    item: *const NotifyItem,
) -> HRESULT {
    if item.is_null() {
        logutil::info(&format!("tray cb Notify event={event} item=null"));
        return HRESULT(0);
    }
    let item = unsafe { &*item };
    let hwnd = item.hwnd.0 as isize;
    let uid = item.uid;
    logutil::info(&format!(
        "tray cb Notify event={event} hwnd={hwnd} uid={uid} pref={}",
        item.dw_preference
    ));
    if event == NIM_DELETE {
        remove_icon(com_icons(), hwnd, uid);
        return HRESULT(0);
    }
    let exe = wide_ptr_to_string(item.psz_exe);
    let title = wide_ptr_to_string(item.psz_tip);
    let title = if title.is_empty() {
        std::path::Path::new(&exe)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Tray".into())
    } else {
        title
    };
    let exe_path = if exe.is_empty() && !item.hwnd.0.is_null() {
        icons::exe_path_for_window(item.hwnd)
    } else {
        exe
    };
    upsert_icon(
        com_icons(),
        TrayIcon {
            title,
            exe: exe_path,
            toolbar: 0,
            index: 0,
            hwnd,
            uid,
            callback: 0,
            notify_version: 0,
            rgba: rgba_from_hicon(item.hicon),
            preference: item.dw_preference,
            guid: item.guid,
            click_rect: None,
            reg_key: String::new(),
            source: "itraynotify",
        },
    );
    HRESULT(0)
}

fn register_tray_notify() {
    unsafe {
        let unk: IUnknown = match CoCreateInstance(&CLSID_TRAY_NOTIFY, None, CLSCTX_ALL) {
            Ok(unk) => unk,
            Err(err) => {
                logutil::info(&format!("tray ITrayNotify CoCreateInstance: {err}"));
                return;
            }
        };
        let cb = Box::new(NotificationCb {
            vtbl: &CB_VTBL,
            refs: AtomicU32::new(1),
        });
        let cb_ptr = Box::into_raw(cb);

        // Prefer Win8+ ITrayNotify (cookie-based RegisterCallback).
        let mut obj: *mut core::ffi::c_void = std::ptr::null_mut();
        let win8 = unk.query(&IID_ITRAY_NOTIFY_WIN8, &mut obj).is_ok() && !obj.is_null();
        if win8 {
            let vtbl = *(obj as *mut *mut usize);
            type Register2 = unsafe extern "system" fn(
                *mut core::ffi::c_void,
                *mut core::ffi::c_void,
                *mut u32,
            ) -> HRESULT;
            let register: Register2 = std::mem::transmute(*vtbl.add(3));
            let mut cookie = 0u32;
            let hr = register(obj, cb_ptr as *mut core::ffi::c_void, &mut cookie);
            if hr.is_ok() {
                TRAY_OBJ.store(obj as isize, Ordering::Relaxed);
                TRAY_COOKIE.store(cookie, Ordering::Relaxed);
                logutil::info(&format!(
                    "tray ITrayNotifyWin8 RegisterCallback ok cookie={cookie}"
                ));
                std::mem::forget(unk);
                return;
            }
            logutil::info(&format!("tray ITrayNotifyWin8 RegisterCallback hr={hr:?}"));
        }

        // Legacy pre-Win8 fallback.
        obj = std::ptr::null_mut();
        if unk.query(&IID_ITRAY_NOTIFY_LEGACY, &mut obj).is_err() || obj.is_null() {
            logutil::info("tray ITrayNotify QueryInterface failed (win8+legacy)");
            let _ = Box::from_raw(cb_ptr);
            return;
        }
        let vtbl = *(obj as *mut *mut usize);
        type Register1 =
            unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void) -> HRESULT;
        let register1: Register1 = std::mem::transmute(*vtbl.add(3));
        let hr1 = register1(obj, cb_ptr as *mut core::ffi::c_void);
        if hr1.is_ok() {
            TRAY_OBJ.store(obj as isize, Ordering::Relaxed);
            logutil::info("tray ITrayNotify legacy RegisterCallback ok");
            std::mem::forget(unk);
        } else {
            logutil::info(&format!("tray ITrayNotify legacy RegisterCallback hr={hr1:?}"));
            let _ = Box::from_raw(cb_ptr);
        }
    }
}

fn install_shell_tray_host() {
    ensure_tray_ownership();
}

const TRAY_SUBCLASS_ID: usize = 0x4C49_5445; // "LITE"

/// Prefer in-process hook on Explorer's tray (Cairo). Cross-process subclass
/// fails on Win11; own `Shell_TrayWnd` only helps once Explorer is not the shell.
fn ensure_tray_ownership() {
    unsafe {
        ensure_tray_sink();

        let proxy = PROXY_HWND.load(Ordering::Relaxed);
        if proxy != 0 {
            let hwnd = HWND(proxy as *mut core::ffi::c_void);
            if !IsWindow(Some(hwnd)).as_bool() {
                PROXY_HWND.store(0, Ordering::Relaxed);
            }
        }

        let ours = HOST_HWND.load(Ordering::Relaxed);
        if ours != 0 {
            let hwnd = HWND(ours as *mut core::ffi::c_void);
            if IsWindow(Some(hwnd)).as_bool() {
                // Already owning Shell_TrayWnd — do not proxy/inject into ourselves.
                return;
            }
            HOST_HWND.store(0, Ordering::Relaxed);
        }

        if let Ok(existing) = FindWindowW(w!("Shell_TrayWnd"), windows::core::PCWSTR::null()) {
            if !existing.0.is_null() {
                let existing_id = existing.0 as isize;
                // Foreign Explorer tray (Cairo coexistence): proxy + hook, then stop.
                if existing_id != HOST_HWND.load(Ordering::Relaxed) {
                    if HOOK_INJECTED.load(Ordering::Relaxed) == 0
                        && PROXY_HWND.load(Ordering::Relaxed) == 0
                    {
                        let _ = proxy_existing_tray(existing);
                    }
                    if inject_tray_hook(existing) {
                        return;
                    }
                }
            }
        }

        let _ = create_own_tray_host();
        if HOST_HWND.load(Ordering::Relaxed) != 0 {
            broadcast_taskbar_created();
        }
    }
}

fn ensure_tray_sink() {
    let existing = SINK_HWND.load(Ordering::Relaxed);
    if existing != 0 {
        let hwnd = HWND(existing as *mut core::ffi::c_void);
        if unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return;
        }
        SINK_HWND.store(0, Ordering::Relaxed);
    }
    unsafe {
        let class = w!("LiteShellTraySink");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_sink_wndproc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        // Top-level hidden popup so FindWindowW from the injected DLL can resolve it.
        // HWND_MESSAGE windows are not discoverable via FindWindow.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("LiteShell tray sink"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            Some(HMENU::default()),
            None,
            None,
        );
        match hwnd {
            Ok(hwnd) if !hwnd.0.is_null() => {
                SINK_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                logutil::info(&format!("tray sink LiteShellTraySink hwnd={:?}", hwnd.0));
            }
            _ => logutil::info("tray sink CreateWindowExW failed"),
        }
    }
}

unsafe extern "system" fn tray_sink_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA {
        static SEEN: AtomicU32 = AtomicU32::new(0);
        if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
            if lparam.0 != 0 {
                #[repr(C)]
                struct Cds {
                    dw_data: usize,
                    cb_data: u32,
                    lp_data: *mut core::ffi::c_void,
                }
                let cds = unsafe { &*(lparam.0 as *const Cds) };
                logutil::info(&format!(
                    "tray sink WM_COPYDATA dwData={} cb={}",
                    cds.dw_data, cds.cb_data
                ));
            }
        }
        handle_copydata(lparam);
        return LRESULT(1);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn inject_tray_hook(tray: HWND) -> bool {
    if HOOK_INJECTED.load(Ordering::Relaxed) != 0 {
        return true;
    }
    let dll_path = match tray_hook_dll_path() {
        Some(p) => p,
        None => {
            logutil::info("tray hook: liteshell_tray_hook.dll not found next to exe");
            return false;
        }
    };
    unsafe {
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(tray, Some(&mut pid));
        if pid == 0 {
            logutil::info("tray hook: explorer pid=0");
            return false;
        }
        let access = PROCESS_CREATE_THREAD
            | PROCESS_QUERY_INFORMATION
            | PROCESS_VM_OPERATION
            | PROCESS_VM_WRITE
            | PROCESS_VM_READ;
        let Ok(process) = OpenProcess(access, false, pid) else {
            logutil::info(&format!("tray hook: OpenProcess pid={pid} failed"));
            return false;
        };
        let wide: Vec<u16> = dll_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let bytes = wide.len() * 2;
        let remote = VirtualAllocEx(
            process,
            None,
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote.is_null() {
            let _ = CloseHandle(process);
            logutil::info("tray hook: VirtualAllocEx failed");
            return false;
        }
        if WriteProcessMemory(
            process,
            remote,
            wide.as_ptr() as *const _,
            bytes,
            None,
        )
        .is_err()
        {
            let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
            let _ = CloseHandle(process);
            logutil::info("tray hook: WriteProcessMemory failed");
            return false;
        }
        let Ok(k32) = GetModuleHandleW(w!("kernel32.dll")) else {
            let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
            let _ = CloseHandle(process);
            logutil::info("tray hook: GetModuleHandleW kernel32 failed");
            return false;
        };
        let Some(load_library) = GetProcAddress(k32, windows::core::s!("LoadLibraryW")) else {
            let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
            let _ = CloseHandle(process);
            logutil::info("tray hook: GetProcAddress LoadLibraryW failed");
            return false;
        };
        let start: windows::Win32::System::Threading::LPTHREAD_START_ROUTINE =
            Some(std::mem::transmute(load_library));
        let thread = match CreateRemoteThread(process, None, 0, start, Some(remote), 0, None) {
            Ok(t) => t,
            Err(_) => {
                let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
                let _ = CloseHandle(process);
                logutil::info("tray hook: CreateRemoteThread failed");
                return false;
            }
        };
        let _ = WaitForSingleObject(thread, 8_000);
        let _ = CloseHandle(thread);
        // Leave remote path allocated — LoadLibrary may still touch it briefly; leaked bytes ok.
        let _ = CloseHandle(process);
        HOOK_INJECTED.store(1, Ordering::Relaxed);
        reset_taskbar_created_budget();
        broadcast_taskbar_created();
        logutil::info(&format!(
            "tray hook: injected into explorer pid={pid} dll={}",
            dll_path
        ));
        true
    }
}

fn tray_hook_dll_path() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join("liteshell_tray_hook.dll");
    if candidate.is_file() {
        return Some(candidate.to_string_lossy().into_owned());
    }
    None
}

fn create_own_tray_host() -> bool {
    unsafe {
        let class = w!("Shell_TrayWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tray_host_wndproc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("LiteShell tray host"),
            WS_POPUP,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            Some(HMENU::default()),
            None,
            None,
        );
        match hwnd {
            Ok(hwnd) if !hwnd.0.is_null() => {
                let _ = SetWindowLongPtrW(
                    hwnd,
                    GWLP_WNDPROC,
                    tray_host_wndproc as *const () as isize,
                );
                HOST_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                logutil::info(&format!("tray host Shell_TrayWnd hwnd={:?}", hwnd.0));
                true
            }
            _ => {
                logutil::info("tray host CreateWindowExW Shell_TrayWnd failed");
                false
            }
        }
    }
}

#[allow(dead_code)]
fn remove_foreign_tray_windows(keep: isize) {
    if keep == 0 {
        return;
    }
    static LAST: AtomicU32 = AtomicU32::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u32)
        .unwrap_or(0);
    let prev = LAST.load(Ordering::Relaxed);
    if now.wrapping_sub(prev) < 750 {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    unsafe {
        let mut state = keep;
        let _ = EnumWindows(
            Some(enum_destroy_foreign_tray),
            LPARAM(&mut state as *mut isize as isize),
        );
    }
}

#[allow(dead_code)]
unsafe extern "system" fn enum_destroy_foreign_tray(
    hwnd: HWND,
    lparam: LPARAM,
) -> windows::core::BOOL {
    let keep = unsafe { *(lparam.0 as *const isize) };
    if hwnd.0 as isize == keep {
        return windows::core::BOOL(1);
    }
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        return windows::core::BOOL(1);
    }
    let class = String::from_utf16_lossy(&buf[..n as usize]);
    if class == "Shell_TrayWnd" {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = DestroyWindow(hwnd);
        }
    }
    windows::core::BOOL(1)
}

fn proxy_existing_tray(hwnd: HWND) -> bool {
    unsafe {
        if PROXY_HWND.load(Ordering::Relaxed) == hwnd.0 as isize {
            return true;
        }
        // SetWindowLongPtr on Explorer often fails on Win11; SetWindowSubclass usually works.
        let ok = SetWindowSubclass(
            hwnd,
            Some(tray_subclass_proc),
            TRAY_SUBCLASS_ID,
            0,
        )
        .as_bool();
        if !ok {
            logutil::info("tray proxy: SetWindowSubclass failed");
            return false;
        }
        PROXY_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        logutil::info(&format!(
            "tray proxy subclass attached hwnd={:?}",
            hwnd.0
        ));
        broadcast_taskbar_created();
        true
    }
}

unsafe extern "system" fn tray_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_COPYDATA {
        handle_copydata(lparam);
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

fn broadcast_taskbar_created() {
    unsafe {
        let msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        if msg != 0 {
            let _ = SendNotifyMessageW(HWND_BROADCAST, msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn prune_dead_host_icons() {
    let Ok(mut guard) = host_icons().lock() else {
        return;
    };
    let before = guard.len();
    guard.retain(|_, icon| {
        if icon.hwnd == 0 {
            return true;
        }
        let hwnd = HWND(icon.hwnd as *mut core::ffi::c_void);
        unsafe { IsWindow(Some(hwnd)).as_bool() }
    });
    let removed = before.saturating_sub(guard.len());
    if removed > 0 {
        logutil::info(&format!("tray: pruned {removed} dead host icon(s)"));
    }
}

fn taskbar_created_asks() -> &'static AtomicU32 {
    static ASKED: AtomicU32 = AtomicU32::new(0);
    &ASKED
}

fn reset_taskbar_created_budget() {
    taskbar_created_asks().store(0, Ordering::Relaxed);
}

fn request_taskbar_created_once() {
    // Retry a few times after hook/proxy while host is still empty.
    let n = taskbar_created_asks().fetch_add(1, Ordering::Relaxed);
    if n < 5 {
        logutil::info(&format!(
            "tray host empty — rebroadcast TaskbarCreated ({})",
            n + 1
        ));
        broadcast_taskbar_created();
    }
}

unsafe extern "system" fn tray_host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE | WM_CREATE => {
            if msg == WM_CREATE {
                let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 1) };
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COPYDATA => {
            static SEEN: AtomicU32 = AtomicU32::new(0);
            if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
                if lparam.0 != 0 {
                    #[repr(C)]
                    struct Cds {
                        dw_data: usize,
                        cb_data: u32,
                        lp_data: *mut core::ffi::c_void,
                    }
                    let cds = unsafe { &*(lparam.0 as *const Cds) };
                    logutil::info(&format!(
                        "tray host WM_COPYDATA dwData={} cb={}",
                        cds.dw_data, cds.cb_data
                    ));
                }
            }
            // dwData 0 = `SHAppBarMessage` — the taskbar's part of the AppBar protocol.
            if lparam.0 != 0 {
                #[repr(C)]
                struct Cds {
                    dw_data: usize,
                    cb_data: u32,
                    lp_data: *const u8,
                }
                let cds = unsafe { &*(lparam.0 as *const Cds) };
                if cds.dw_data == 0 {
                    return LRESULT(crate::appbar_host::handle(cds.lp_data, cds.cb_data as usize));
                }
                // dwData `COPYDATA_PAGE`: another LiteShell process (Files) asks for a page.
                if cds.dw_data == crate::sysutil::COPYDATA_PAGE && !cds.lp_data.is_null() {
                    let bytes = unsafe { std::slice::from_raw_parts(cds.lp_data, cds.cb_data as usize) };
                    let name = String::from_utf8_lossy(bytes).into_owned();
                    return LRESULT(crate::sysutil::open_page_named(&name) as isize);
                }
                // dwData 3 = `Shell_NotifyIconGetRect`: where the program's icon is.
                if cds.dw_data == 3 && !cds.lp_data.is_null() {
                    let bytes = unsafe { std::slice::from_raw_parts(cds.lp_data, cds.cb_data as usize) };
                    return LRESULT(icon_rect_answer(bytes, icon_rect));
                }
            }
            handle_copydata(lparam);
            LRESULT(1)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Where the tray icons are on screen (physical pixels), as the bar last painted them, and
/// the overflow chevron the hidden ones sit behind — the answer to `Shell_NotifyIconGetRect`.
struct IconRects {
    shown: Vec<(isize, u32, GUID, (i32, i32, i32, i32))>,
    overflow: Option<(i32, i32, i32, i32)>,
    /// The icons in the open overflow panel (empty while it is closed).
    in_panel: Vec<(isize, u32, GUID, (i32, i32, i32, i32))>,
}

static ICON_RECTS: Mutex<IconRects> =
    Mutex::new(IconRects { shown: Vec::new(), overflow: None, in_panel: Vec::new() });

/// The overflow panel painted these icons there; empty when it closes.
pub fn set_panel_icon_rects(in_panel: Vec<(isize, u32, GUID, (i32, i32, i32, i32))>) {
    if let Ok(mut rects) = ICON_RECTS.lock() {
        rects.in_panel = in_panel;
    }
}

/// The bar painted these icons there (screen pixels: left, top, right, bottom).
pub fn set_icon_rects(shown: Vec<(isize, u32, GUID, (i32, i32, i32, i32))>, overflow: Option<(i32, i32, i32, i32)>) {
    if let Ok(mut rects) = ICON_RECTS.lock() {
        rects.shown = shown;
        rects.overflow = overflow;
    }
}

/// The rect of icon (`hwnd`, `uid`) — or `guid` — on the bar, else in the open overflow
/// panel, else the overflow chevron (where a hidden icon is).
fn icon_rect(hwnd: isize, uid: u32, guid: GUID) -> Option<(i32, i32, i32, i32)> {
    let rects = ICON_RECTS.lock().ok()?;
    let find = |list: &[(isize, u32, GUID, (i32, i32, i32, i32))]| {
        list.iter()
            .find(|(h, u, g, _)| (guid != GUID::zeroed() && *g == guid) || (*h == hwnd && *u == uid))
            .map(|(_, _, _, r)| *r)
    };
    find(&rects.shown).or_else(|| find(&rects.in_panel)).or(rects.overflow)
}

/// `Shell_NotifyIconGetRect`: `WM_COPYDATA` with `dwData` 3 to the taskbar, the data a
/// `NOTIFYICONIDENTIFIER` of the tray's own (magic, what is asked — 1 the top left corner,
/// 2 the size —, size, 4 bytes unused, hwnd, uid, guid). The answer is a `MAKELONG(x, y)` pair: the corner,
/// or width and height (the caller adds them to the corner: answering the bottom right
/// corner there gave rects twice the screen wide); 0 when the icon is unknown. Without it
/// a program's tray popup went anywhere.
fn icon_rect_answer(bytes: &[u8], rect_of: impl Fn(isize, u32, GUID) -> Option<(i32, i32, i32, i32)>) -> isize {
    if bytes.len() < 24 || u32_at(bytes, 0) != TRAY_MAGIC {
        return 0;
    }
    let corner = u32_at(bytes, 4);
    let hwnd = u32_at(bytes, 16) as isize;
    let uid = u32_at(bytes, 20);
    let guid = bytes
        .get(24..40)
        .map(|g| GUID::from_u128(u128::from_be_bytes(guid_be(g))))
        .unwrap_or(GUID::zeroed());
    let Some((left, top, right, bottom)) = rect_of(hwnd, uid, guid) else {
        return 0;
    };
    let (x, y) = if corner == 2 { (right - left, bottom - top) } else { (left, top) };
    ((x as u16 as u32) | ((y as u16 as u32) << 16)) as i32 as isize
}

/// A GUID's 16 wire bytes (little-endian fields) as the big-endian `u128` of `GUID::from_u128`.
fn guid_be(g: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&[g[3], g[2], g[1], g[0]]);
    out[4..6].copy_from_slice(&[g[5], g[4]]);
    out[6..8].copy_from_slice(&[g[7], g[6]]);
    out[8..16].copy_from_slice(&g[8..16]);
    out
}

fn handle_copydata(lparam: LPARAM) {
    #[repr(C)]
    struct CopyData {
        dw_data: usize,
        cb_data: u32,
        lp_data: *mut core::ffi::c_void,
    }
    if lparam.0 == 0 {
        return;
    }
    let cds = unsafe { &*(lparam.0 as *const CopyData) };
    if cds.dw_data != COPYDATA_TRAY || cds.lp_data.is_null() || cds.cb_data < 24 {
        return;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(cds.lp_data as *const u8, cds.cb_data as usize) };
    let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4]));
    if magic != TRAY_MAGIC {
        return;
    }
    let message = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or([0; 4]));
    let nid = &bytes[8..];
    if nid.len() < TRAY_WIRE_TIP {
        return;
    }

    let parsed = parse_tray_wire_nid(nid);
    let hwnd = parsed.hwnd;
    let uid = parsed.uid;
    let flags = parsed.flags;
    let mut callback = parsed.callback;
    let mut notify_version = parsed.set_version;
    // zebar ShellTrayMessage: optional u32 version after the classic 956-byte NID.
    if notify_version == 0 && bytes.len() >= 8 + TRAY_WIRE_NID_SIZE + 4 {
        let v = u32::from_le_bytes(
            bytes[8 + TRAY_WIRE_NID_SIZE..8 + TRAY_WIRE_NID_SIZE + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        if v > 0 && v <= NOTIFY_ICON_VERSION_4 {
            notify_version = v;
        }
    }

    if message == NIM_DELETE {
        forget_notify_target(hwnd, uid);
        remove_icon(host_icons(), hwnd, uid);
        return;
    }
    if message == NIM_SETVERSION {
        if notify_version == 0 && nid.len() >= TRAY_WIRE_VERSION + 4 {
            notify_version = u32::from_le_bytes(
                nid[TRAY_WIRE_VERSION..TRAY_WIRE_VERSION + 4]
                    .try_into()
                    .unwrap_or([0; 4]),
            );
            if notify_version > NOTIFY_ICON_VERSION_4 {
                notify_version = 0;
            }
        }
        // Keep 0 if the wire field is empty — classic callback layout until a real version arrives.
        if let Ok(mut guard) = host_icons().lock() {
            if let Some(prev) = guard.get_mut(&(hwnd, uid)) {
                if prev.notify_version != notify_version {
                    logutil::info(&format!(
                        "tray NIM_SETVERSION hwnd={hwnd:#x} uid={uid} ver={notify_version}"
                    ));
                }
                prev.notify_version = notify_version;
            } else {
                // SETVERSION before/without cached ADD — remember version via a stub entry.
                guard.insert(
                    (hwnd, uid),
                    TrayIcon {
                        title: String::new(),
                        exe: icons::exe_path_for_window(HWND(hwnd as *mut core::ffi::c_void)),
                        toolbar: 0,
                        index: 0,
                        hwnd,
                        uid,
                        callback: 0,
                        notify_version,
                        rgba: None,
                        preference: PREFERENCE_SHOW_WHEN_ACTIVE,
                        guid: parsed.guid,
                        click_rect: None,
                        reg_key: String::new(),
                        source: "host",
                    },
                );
                logutil::info(&format!(
                    "tray NIM_SETVERSION hwnd={hwnd:#x} uid={uid} ver={notify_version} (stub)"
                ));
            }
        }
        return;
    }
    if message != NIM_ADD && message != NIM_MODIFY {
        return;
    }

    let window = HWND(hwnd as *mut core::ffi::c_void);
    if hwnd == 0 || !unsafe { IsWindow(Some(window)).as_bool() } {
        static BAD: AtomicU32 = AtomicU32::new(0);
        if BAD.fetch_add(1, Ordering::Relaxed) < 6 {
            logutil::info(&format!(
                "tray wire drop: invalid hwnd={hwnd:#x} uid={uid} msg={message} cb={callback}"
            ));
        }
        return;
    }

    // Preserve callback / version across MODIFY when flags omit them.
    let mut prev_rgba = None;
    let mut prev_version = 0u32;
    let mut prev_title = String::new();
    if let Ok(guard) = host_icons().lock() {
        if let Some(prev) = guard.get(&(hwnd, uid)) {
            if callback == 0 {
                callback = prev.callback;
            }
            prev_rgba = prev.rgba.clone();
            prev_version = prev.notify_version;
            prev_title = prev.title.clone();
        }
    }
    if notify_version == 0 {
        notify_version = prev_version;
    }

    // A MODIFY without NIF_TIP (a balloon, a new icon) keeps the tooltip it had.
    let mut title = if flags & NIF_TIP == 0 && message == NIM_MODIFY && !prev_title.is_empty() {
        prev_title
    } else {
        parsed.title
    };
    if title.is_empty() && flags & NIF_TIP != 0 && nid.len() >= TRAY_WIRE_TIP + TRAY_WIRE_TIP_BYTES
    {
        title = utf16z_from_bytes(&nid[TRAY_WIRE_TIP..TRAY_WIRE_TIP + TRAY_WIRE_TIP_BYTES]);
    }
    let exe = icons::exe_path_for_window(window);
    if title.is_empty() {
        title = std::path::Path::new(&exe)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Tray".into());
    }
    // Wire HICON is a foreign-process handle truncated to 32 bits — not CopyIcon-safe.
    let rgba = prev_rgba;
    let icon = TrayIcon {
        title,
        exe,
        toolbar: 0,
        index: 0,
        hwnd,
        uid,
        callback,
        notify_version,
        rgba,
        preference: PREFERENCE_SHOW_WHEN_ACTIVE,
        guid: parsed.guid,
        click_rect: None,
        reg_key: String::new(),
        source: "host",
    };
    remember_notify_target(&icon);
    let balloon = (flags & NIF_INFO != 0).then(|| wire_balloon(nid, &icon)).flatten();
    let new = upsert_icon(host_icons(), icon);
    if let (Some(balloon), Some(sink)) = (balloon, BALLOON_SINK.get()) {
        logutil::info(&format!(
            "tray balloon hwnd={:#x} uid={} title={:?} len={}",
            balloon.hwnd,
            balloon.uid,
            balloon.title.chars().take(40).collect::<String>(),
            balloon.text.len()
        ));
        sink(balloon);
    }
    // Some programs (Intel DSA) add their icon again every minute: only a new one is logged.
    if message == NIM_ADD && new {
        logutil::info(&format!(
            "tray NIM_ADD hwnd={hwnd:#x} uid={uid} cb={callback} ver={notify_version} tip={}",
            parsed.title_log
        ));
    }
}

struct TrayWireParsed {
    hwnd: isize,
    uid: u32,
    flags: u32,
    callback: u32,
    title: String,
    title_log: String,
    guid: GUID,
    set_version: u32,
}

/// Parse Shell32's on-the-wire NOTIFYICONDATA (32-bit HWND/HICON, no x64 padding).
fn parse_tray_wire_nid(nid: &[u8]) -> TrayWireParsed {
    let hwnd = u32::from_le_bytes(nid[TRAY_WIRE_HWND..TRAY_WIRE_HWND + 4].try_into().unwrap_or([0; 4]))
        as isize;
    let uid = u32::from_le_bytes(nid[TRAY_WIRE_UID..TRAY_WIRE_UID + 4].try_into().unwrap_or([0; 4]));
    let flags =
        u32::from_le_bytes(nid[TRAY_WIRE_FLAGS..TRAY_WIRE_FLAGS + 4].try_into().unwrap_or([0; 4]));
    let callback = u32::from_le_bytes(
        nid[TRAY_WIRE_CALLBACK..TRAY_WIRE_CALLBACK + 4]
            .try_into()
            .unwrap_or([0; 4]),
    );
    let title = if nid.len() >= TRAY_WIRE_TIP + TRAY_WIRE_TIP_BYTES {
        utf16z_from_bytes(&nid[TRAY_WIRE_TIP..TRAY_WIRE_TIP + TRAY_WIRE_TIP_BYTES])
    } else {
        String::new()
    };
    let title_log = title.chars().take(32).collect::<String>();
    let mut guid = GUID::default();
    if nid.len() >= TRAY_WIRE_GUID + 16 {
        let g = &nid[TRAY_WIRE_GUID..TRAY_WIRE_GUID + 16];
        guid = GUID {
            data1: u32::from_le_bytes(g[0..4].try_into().unwrap()),
            data2: u16::from_le_bytes(g[4..6].try_into().unwrap()),
            data3: u16::from_le_bytes(g[6..8].try_into().unwrap()),
            data4: g[8..16].try_into().unwrap_or([0; 8]),
        };
        if (flags & NIF_GUID.0) == 0 && guid == GUID::default() {
            // keep default
        }
    }
    TrayWireParsed {
        hwnd,
        uid,
        flags,
        callback,
        title,
        title_log,
        guid,
        set_version: 0,
    }
}

fn utf16z_from_bytes(bytes: &[u8]) -> String {
    let tip: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = tip.iter().position(|&c| c == 0).unwrap_or(tip.len());
    String::from_utf16_lossy(&tip[..end]).trim().to_string()
}

#[cfg(test)]
mod icon_rect_tests {
    use super::*;

    fn request(corner: u32, hwnd: u32, uid: u32) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [TRAY_MAGIC, corner, 40, 0, hwnd, uid] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&[0u8; 16]);
        b
    }

    #[test]
    fn corners_come_back_packed() {
        let rect = |h: isize, u: u32, _g: GUID| (h == 0x1021a && u == 7).then_some((2300, 1540, 2340, 1580));
        let top_left = icon_rect_answer(&request(1, 0x1021a, 7), rect);
        assert_eq!((top_left & 0xffff, (top_left >> 16) & 0xffff), (2300, 1540));
        let size = icon_rect_answer(&request(2, 0x1021a, 7), rect);
        assert_eq!((size & 0xffff, (size >> 16) & 0xffff), (40, 40));
        // Unknown icon, bad magic: 0 (the call fails as it would in Explorer).
        assert_eq!(icon_rect_answer(&request(1, 1, 1), rect), 0);
        let mut bad = request(1, 0x1021a, 7);
        bad[0] = 0;
        assert_eq!(icon_rect_answer(&bad, rect), 0);
    }
}
