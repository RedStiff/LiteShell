//! NotifyIcon overflow: ToolbarWindow32 (legacy Explorer), COM ITrayNotify
//! callback, and a `Shell_TrayWnd` host when Explorer is not the shell.

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, GUID, HRESULT, Interface, IUnknown, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ,
};
use windows::Win32::UI::Controls::{TBBUTTON, TB_BUTTONCOUNT, TB_GETBUTTON, TB_GETBUTTONTEXTW, TB_GETITEMRECT};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_READ,
    RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, HKEY,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, SHGetKnownFolderPath, KF_FLAG_DEFAULT, NOTIFYICONIDENTIFIER,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CopyIcon, CreateWindowExW, DefWindowProcW, DestroyIcon, FindWindowExW, FindWindowW,
    GetCursorPos, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SendMessageW, SendNotifyMessageW, SetCursorPos,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CW_USEDEFAULT, GWLP_USERDATA, HICON, HMENU,
    HWND_BROADCAST, HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_COPYDATA, WM_CREATE, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_NCCREATE, WM_USER, WNDCLASSW, WS_POPUP,
};

use crate::icons;
use crate::logutil;

const MK_LBUTTON: usize = 1;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
const COPYDATA_TRAY: usize = 1;
const TRAY_MAGIC: u32 = 0x3475_3423;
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
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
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
    pub rgba: Option<Vec<u8>>,
    /// Explorer NOTIFYITEM.dwPreference (0 when inactive, 1 never, 2 always).
    pub preference: u32,
    pub guid: GUID,
    /// Screen rect from Shell_NotifyIconGetRect when available.
    pub click_rect: Option<(i32, i32, i32, i32)>,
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
    });
}

pub fn list_notify_icons() -> Vec<TrayIcon> {
    start();
    let mut by_key: HashMap<(isize, u32), TrayIcon> = HashMap::new();
    let mut toolbar_count = 0usize;
    for toolbar in find_tray_toolbars() {
        match read_toolbar_icons(toolbar) {
            Ok(found) => {
                toolbar_count += found.len();
                for icon in found {
                    by_key.insert(icon_key(&icon), icon);
                }
            }
            Err(err) => logutil::info(&format!(
                "tray ToolbarWindow32 hwnd={:?} read failed: {err}",
                toolbar.0
            )),
        }
    }
    let com = com_icons().lock().map(|m| m.clone()).unwrap_or_default();
    let host = host_icons().lock().map(|m| m.clone()).unwrap_or_default();
    for (key, icon) in com.iter().chain(host.iter()) {
        by_key.entry(*key).or_insert_with(|| icon.clone());
    }
    let registry = list_from_notify_settings();
    let registry_count = registry.len();
    // Stable order: UIOrderList (registry), then remaining live sources sorted by title.
    let mut icons = Vec::with_capacity(by_key.len().max(registry_count));
    let mut seen = HashMap::<(isize, u32), ()>::new();
    for mut icon in registry {
        let key = icon_key(&icon);
        if let Some(existing) = by_key.remove(&key) {
            if icon.rgba.is_none() {
                icon.rgba = existing.rgba;
            }
            if icon.hwnd == 0 {
                icon.hwnd = existing.hwnd;
            }
            if icon.callback == 0 {
                icon.callback = existing.callback;
            }
            if icon.toolbar == 0 {
                icon.toolbar = existing.toolbar;
                icon.index = existing.index;
            }
        }
        seen.insert(key, ());
        icons.push(icon);
    }
    let mut rest: Vec<TrayIcon> = by_key
        .into_values()
        .filter(|icon| {
            let key = icon_key(icon);
            !seen.contains_key(&key)
                && (icon.hwnd != 0
                    || icon.toolbar != 0
                    || icon.click_rect.is_some()
                    || icon.guid != GUID::default()
                    || icon.rgba.is_some())
        })
        .collect();
    rest.sort_by(|a, b| {
        a.title
            .to_ascii_lowercase()
            .cmp(&b.title.to_ascii_lowercase())
            .then_with(|| a.pin_key().cmp(&b.pin_key()))
    });
    icons.extend(rest);
    let fingerprint = (icons.len() as u32)
        .wrapping_mul(1009)
        .wrapping_add(toolbar_count as u32)
        .wrapping_mul(17)
        .wrapping_add(com.len() as u32)
        .wrapping_mul(13)
        .wrapping_add(host.len() as u32)
        .wrapping_mul(11)
        .wrapping_add(registry_count as u32);
    if LAST_LIST_LOG.swap(fingerprint, Ordering::Relaxed) != fingerprint {
        logutil::info(&format!(
            "tray icons total={} toolbar={} com={} host={} registry={}",
            icons.len(),
            toolbar_count,
            com.len(),
            host.len(),
            registry_count
        ));
    }
    icons
}

/// Toggle Explorer "show on taskbar" preference for a NotifyIcon.
pub fn set_corner_preference(icon: &TrayIcon, show_always: bool) -> bool {
    start();
    let obj = TRAY_OBJ.load(Ordering::Relaxed);
    if obj == 0 {
        return false;
    }
    let preference = if show_always {
        PREFERENCE_SHOW_ALWAYS
    } else {
        PREFERENCE_SHOW_WHEN_ACTIVE
    };
    let mut item = NotifyItem {
        psz_exe: PWSTR::null(),
        psz_tip: PWSTR::null(),
        hicon: HICON::default(),
        hwnd: HWND(icon.hwnd as *mut core::ffi::c_void),
        dw_preference: preference,
        uid: icon.uid,
        guid: icon.guid,
    };
    let exe_wide: Vec<u16> = if icon.exe.is_empty() {
        Vec::new()
    } else {
        icon.exe.encode_utf16().chain(std::iter::once(0)).collect()
    };
    if !exe_wide.is_empty() {
        item.psz_exe = PWSTR(exe_wide.as_ptr() as *mut u16);
    }
    unsafe {
        let vtbl = *(obj as *mut *mut usize);
        // Win8: RegisterCallback=3, UnregisterCallback=4, SetPreference=5
        type SetPreference =
            unsafe extern "system" fn(*mut core::ffi::c_void, *const NotifyItem) -> HRESULT;
        let set_pref: SetPreference = std::mem::transmute(*vtbl.add(5));
        let hr = set_pref(obj as *mut core::ffi::c_void, &item);
        if hr.is_err() {
            // Legacy: RegisterCallback=3, SetPreference=4
            let set_legacy: SetPreference = std::mem::transmute(*vtbl.add(4));
            let hr2 = set_legacy(obj as *mut core::ffi::c_void, &item);
            if hr2.is_err() {
                logutil::info(&format!(
                    "tray SetPreference failed hr={hr:?} hr2={hr2:?} title={}",
                    icon.title
                ));
                return false;
            }
        }
    }
    if let Ok(mut guard) = com_icons().lock() {
        if let Some(entry) = guard.get_mut(&icon_key(icon)) {
            entry.preference = preference;
        }
    }
    true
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

pub fn click_notify_icon(icon: &TrayIcon) {
    if icon.toolbar != 0 {
        click_toolbar(icon);
        return;
    }
    // Prefer clicking Explorer's live icon at its screen rect (Win11 XAML tray).
    let rect = icon.click_rect.or_else(|| {
        let (_, rect, _) = probe_notify_icon(&icon.guid, icon.uid, &icon.exe);
        rect
    });
    if let Some(rect) = rect {
        click_screen_rect(rect);
        logutil::info(&format!(
            "tray click rect {:?} title={}",
            rect, icon.title
        ));
        return;
    }
    if icon.hwnd == 0 {
        return;
    }
    let hwnd = HWND(icon.hwnd as *mut core::ffi::c_void);
    let msg = if icon.callback != 0 {
        icon.callback
    } else {
        WM_USER
    };
    const NIN_SELECT: u32 = WM_USER + 0;
    unsafe {
        let _ = PostMessageW(
            Some(hwnd),
            msg,
            WPARAM(icon.uid as usize),
            LPARAM(WM_LBUTTONDOWN as isize),
        );
        let _ = PostMessageW(
            Some(hwnd),
            msg,
            WPARAM(icon.uid as usize),
            LPARAM(WM_LBUTTONUP as isize),
        );
        let _ = PostMessageW(
            Some(hwnd),
            msg,
            WPARAM(icon.uid as usize),
            LPARAM(NIN_SELECT as isize),
        );
    }
    logutil::info(&format!(
        "tray click hwnd={} uid={} title={}",
        icon.hwnd, icon.uid, icon.title
    ));
}

fn click_toolbar(icon: &TrayIcon) {
    let toolbar = HWND(icon.toolbar as *mut core::ffi::c_void);
    unsafe {
        let Some((process, remote)) = remote_buffer(toolbar, std::mem::size_of::<RECT>()) else {
            logutil::info("tray click: cannot map Explorer memory; skip WM_LBUTTONUP");
            return;
        };
        let sent = SendMessageW(
            toolbar,
            TB_GETITEMRECT,
            Some(WPARAM(icon.index)),
            Some(LPARAM(remote as isize)),
        );
        let mut rect = RECT::default();
        let read = ReadProcessMemory(
            process,
            remote,
            &mut rect as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>(),
            None,
        );
        let _ = VirtualFreeEx(process, remote, 0, MEM_RELEASE);
        let _ = windows::Win32::Foundation::CloseHandle(process);
        if sent.0 == 0 || read.is_err() {
            logutil::info("tray click: TB_GETITEMRECT failed");
            return;
        }
        let x = ((rect.left + rect.right) / 2) as usize;
        let y = ((rect.top + rect.bottom) / 2) as usize;
        let lp = LPARAM(((y & 0xffff) << 16 | (x & 0xffff)) as isize);
        let _ = PostMessageW(Some(toolbar), WM_LBUTTONDOWN, WPARAM(MK_LBUTTON), lp);
        let _ = PostMessageW(Some(toolbar), WM_LBUTTONUP, WPARAM(0), lp);
        logutil::info(&format!("tray click index={} title={}", icon.index, icon.title));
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
                rgba: None,
                preference: PREFERENCE_SHOW_WHEN_ACTIVE,
                guid: GUID::default(),
                click_rect: None,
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

            let (running, click_rect, hwnd) = probe_notify_icon(&guid, uid, &exe);
            // Skip stale history entries that are not live and not promoted.
            if !running && !promoted {
                continue;
            }

            let rgba = snapshot.as_deref().and_then(png_bytes_to_rgba);
            let title = if !tip.is_empty() {
                tip
            } else {
                std::path::Path::new(&exe)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("Tray {key_name}"))
            };
            by_key.insert(
                key_name,
                TrayIcon {
                    title,
                    exe,
                    toolbar: 0,
                    index: 0,
                    hwnd,
                    uid,
                    callback: 0,
                    rgba,
                    preference: if promoted {
                        PREFERENCE_SHOW_ALWAYS
                    } else {
                        PREFERENCE_SHOW_WHEN_ACTIVE
                    },
                    guid,
                    click_rect,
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

fn probe_notify_icon(
    guid: &GUID,
    uid: u32,
    exe: &str,
) -> (bool, Option<(i32, i32, i32, i32)>, isize) {
    if *guid != GUID::default() {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: HWND::default(),
            uID: 0,
            guidItem: *guid,
        };
        if let Ok(rect) = unsafe { Shell_NotifyIconGetRect(&id) } {
            return (
                true,
                Some((rect.left, rect.top, rect.right, rect.bottom)),
                0,
            );
        }
    }
    if uid != 0 && !exe.is_empty() {
        for hwnd in windows_for_exe(exe) {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: HWND(hwnd as *mut core::ffi::c_void),
                uID: uid,
                guidItem: GUID::default(),
            };
            if let Ok(rect) = unsafe { Shell_NotifyIconGetRect(&id) } {
                return (
                    true,
                    Some((rect.left, rect.top, rect.right, rect.bottom)),
                    hwnd,
                );
            }
        }
    }
    (false, None, 0)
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

fn click_screen_rect(rect: (i32, i32, i32, i32)) {
    let (left, top, right, bottom) = rect;
    let x = (left + right) / 2;
    let y = (top + bottom) / 2;
    unsafe {
        let mut prev = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut prev);
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(1) as i64;
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(1) as i64;
        let abs_x = ((x as i64) * 65535 / (screen_w - 1)).clamp(0, 65535) as i32;
        let abs_y = ((y as i64) * 65535 / (screen_h - 1)).clamp(0, 65535) as i32;
        let mut inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: abs_x,
                        dy: abs_y,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: abs_x,
                        dy: abs_y,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTDOWN | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: abs_x,
                        dy: abs_y,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTUP | MOUSEEVENTF_ABSOLUTE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        let _ = SendInput(&mut inputs, std::mem::size_of::<INPUT>() as i32);
        let _ = SetCursorPos(prev.x, prev.y);
    }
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

fn upsert_icon(map: &Mutex<HashMap<(isize, u32), TrayIcon>>, icon: TrayIcon) {
    if let Ok(mut guard) = map.lock() {
        guard.insert(icon_key(&icon), icon);
    }
}

fn remove_icon(map: &Mutex<HashMap<(isize, u32), TrayIcon>>, hwnd: isize, uid: u32) {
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
            rgba: rgba_from_hicon(item.hicon),
            preference: item.dw_preference,
            guid: item.guid,
            click_rect: None,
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
    unsafe {
        if FindWindowW(w!("Shell_TrayWnd"), windows::core::PCWSTR::null()).is_ok() {
            logutil::info("tray host skipped: Explorer Shell_TrayWnd exists");
            return;
        }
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
                HOST_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
                logutil::info(&format!("tray host Shell_TrayWnd hwnd={:?}", hwnd.0));
                let msg = RegisterWindowMessageW(w!("TaskbarCreated"));
                if msg != 0 {
                    let _ = SendNotifyMessageW(HWND_BROADCAST, msg, WPARAM(0), LPARAM(0));
                }
            }
            _ => logutil::info("tray host CreateWindowExW Shell_TrayWnd failed"),
        }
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
            handle_copydata(lparam);
            LRESULT(1)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn handle_copydata(lparam: LPARAM) {
    #[repr(C)]
    struct CopyData {
        dw_data: usize,
        cb_data: u32,
        lp_data: *const u8,
    }
    if lparam.0 == 0 {
        return;
    }
    let cds = unsafe { &*(lparam.0 as *const CopyData) };
    if cds.dw_data != COPYDATA_TRAY || cds.lp_data.is_null() || cds.cb_data < 16 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(cds.lp_data, cds.cb_data as usize) };
    let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4]));
    let message = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or([0; 4]));
    let nid = if magic == TRAY_MAGIC { &bytes[8..] } else { bytes };
    if nid.len() < 40 {
        return;
    }
    let hwnd = isize::from_le_bytes(nid[8..16].try_into().unwrap_or([0; 8]));
    let uid = u32::from_le_bytes(nid[16..20].try_into().unwrap_or([0; 4]));
    let flags = u32::from_le_bytes(nid[20..24].try_into().unwrap_or([0; 4]));
    let callback = u32::from_le_bytes(nid[24..28].try_into().unwrap_or([0; 4]));
    let hicon_bits = usize::from_le_bytes(nid[32..40].try_into().unwrap_or([0; 8]));
    if message == NIM_DELETE {
        remove_icon(host_icons(), hwnd, uid);
        return;
    }
    if message != NIM_ADD && message != NIM_MODIFY {
        return;
    }
    let mut title = String::new();
    if flags & NIF_TIP != 0 && nid.len() >= 40 + 256 {
        let tip: Vec<u16> = nid[40..40 + 256]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = tip.iter().position(|&c| c == 0).unwrap_or(tip.len());
        title = String::from_utf16_lossy(&tip[..end]).trim().to_string();
    }
    let window = HWND(hwnd as *mut core::ffi::c_void);
    let exe = if hwnd == 0 {
        String::new()
    } else {
        icons::exe_path_for_window(window)
    };
    if title.is_empty() {
        title = std::path::Path::new(&exe)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Tray".into());
    }
    let rgba = if flags & NIF_ICON != 0 {
        rgba_from_hicon(HICON(hicon_bits as *mut core::ffi::c_void))
    } else {
        None
    };
    let _ = flags & NIF_MESSAGE;
    upsert_icon(
        host_icons(),
        TrayIcon {
            title,
            exe,
            toolbar: 0,
            index: 0,
            hwnd,
            uid,
            callback,
            rgba,
            preference: PREFERENCE_SHOW_WHEN_ACTIVE,
            guid: GUID::default(),
            click_rect: None,
            source: "host",
        },
    );
}
