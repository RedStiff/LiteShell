//! Toast history via `UserNotificationListener` (WinRT).
//! Unpackaged apps often get Denied — UI falls back to Win+N / settings.

use windows::Foundation::DateTime;
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

use crate::logutil;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    Unknown,
    Allowed,
    Denied,
    Unavailable,
}

#[derive(Clone, Debug)]
pub struct ToastEntry {
    pub id: u32,
    pub app: String,
    /// The sender (`shell:AppsFolder\<aumid>` starts it); may be empty.
    pub aumid: String,
    pub body: String,
    pub when_label: String,
}

#[derive(Clone, Debug)]
pub struct ToastSnapshot {
    pub access: AccessKind,
    pub entries: Vec<ToastEntry>,
}

impl Default for ToastSnapshot {
    fn default() -> Self {
        Self {
            access: AccessKind::Unknown,
            entries: Vec::new(),
        }
    }
}

pub fn list_toasts() -> ToastSnapshot {
    match list_toasts_inner() {
        Ok(snapshot) => snapshot,
        Err(access) => {
            logutil::info(&format!("notifications: access={access:?}"));
            ToastSnapshot {
                access,
                entries: Vec::new(),
            }
        }
    }
}

/// Result of a dismiss / clear. `Denied` = the listener refused removal (unpackaged
/// apps without notification-listener access) — UI greys out × / Clear with a reason.
/// A toast that just arrived, for LiteShell's own pop-up (`watch`).
#[derive(Clone, Debug)]
pub struct NewToast {
    pub id: u32,
    pub app: String,
    /// The sender (`shell:AppsFolder\<aumid>` starts it); may be empty.
    pub aumid: String,
    /// The first text line.
    pub title: String,
    /// The other lines.
    pub text: String,
}

/// `NotificationChanged` is not raised for an unpackaged listener. A new toast is written to
/// the user's notification database (`%LOCALAPPDATA%\Microsoft\Windows\Notifications`), so the
/// history is compared when that folder changes; this backs up a missed change.
const WATCH_MS: u64 = 30_000;
/// Without a folder watch: the old 2 s comparison.
const POLL_MS: u64 = 2000;

/// Pop up toasts as they arrive. In sole-shell nobody draws them — `ShellExperienceHost`
/// does not run (checked: toasts land in the history, nothing shows) — so LiteShell
/// watches the history and shows the new ones itself. Toasts already there at start, and
/// those Windows would not show as a banner (notifications off, the app's banners off),
/// do not pop up.
pub fn watch(on_new: impl Fn(NewToast) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("liteshell-toasts".into())
        .spawn(move || {
            let _ = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            };
            let mut seen: Option<std::collections::HashSet<u32>> = None;
            let change = database_change();
            loop {
                if let Some(current) = current_toasts() {
                    if let Some(old) = &seen {
                        for (id, notif) in &current {
                            if old.contains(id) {
                                continue;
                            }
                            let Some(toast) = new_toast(notif) else {
                                continue;
                            };
                            if banners_allowed(&toast.aumid) {
                                logutil::info(&format!(
                                    "notifications: new toast id={} from {}",
                                    toast.id, toast.app
                                ));
                                on_new(toast);
                            }
                        }
                    }
                    seen = Some(current.iter().map(|(id, _)| *id).collect());
                }
                wait_for_change(change);
            }
        });
    if let Err(err) = spawned {
        logutil::error(&format!("notifications: watch thread failed: {err}"));
    }
}

/// A change notification on the notification database's folder; `None` = poll.
fn database_change() -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Storage::FileSystem::{FindFirstChangeNotificationW, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE};
    let dir = std::env::var_os("LOCALAPPDATA")?;
    let dir = std::path::Path::new(&dir).join("Microsoft").join("Windows").join("Notifications");
    let wide: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    };
    let flags = FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME;
    match unsafe { FindFirstChangeNotificationW(windows::core::PCWSTR(wide.as_ptr()), false, flags) } {
        Ok(handle) => Some(handle),
        Err(err) => {
            logutil::info(&format!("notifications: no watch on {} ({err}) — polling", dir.display()));
            None
        }
    }
}

/// Until the database folder changes (or `WATCH_MS`); a fixed `POLL_MS` without a watch.
fn wait_for_change(change: Option<windows::Win32::Foundation::HANDLE>) {
    use windows::Win32::Storage::FileSystem::FindNextChangeNotification;
    use windows::Win32::System::Threading::WaitForSingleObject;
    let Some(change) = change else {
        std::thread::sleep(std::time::Duration::from_millis(POLL_MS));
        return;
    };
    unsafe {
        let _ = WaitForSingleObject(change, WATCH_MS as u32);
        // The database is written in a burst (the WAL, then the checkpoint).
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = FindNextChangeNotification(change);
    }
}

/// The toasts in the history now; `None` when the listener is not allowed / not there
/// (never prompts — the first open of the notification list does).
fn current_toasts() -> Option<Vec<(u32, UserNotification)>> {
    let listener = UserNotificationListener::Current().ok()?;
    if listener.GetAccessStatus().ok()? != UserNotificationListenerAccessStatus::Allowed {
        return None;
    }
    let view = listener
        .GetNotificationsAsync(NotificationKinds::Toast)
        .ok()?
        .get()
        .ok()?;
    let size = view.Size().unwrap_or(0);
    let mut out = Vec::with_capacity(size as usize);
    for index in 0..size {
        if let Ok(notif) = view.GetAt(index) {
            if let Ok(id) = notif.Id() {
                out.push((id, notif));
            }
        }
    }
    Some(out)
}

fn new_toast(notif: &UserNotification) -> Option<NewToast> {
    let entry = entry_from_notification(notif)?;
    let aumid = entry.aumid.clone();
    let mut lines = entry.body.split(" — ");
    let title = lines.next().unwrap_or_default().to_string();
    let text = lines.collect::<Vec<_>>().join("\n");
    Some(NewToast {
        id: entry.id,
        app: entry.app,
        aumid,
        title,
        text,
    })
}

/// A click on a toast: the sender's open window comes to the front; only a sender with no
/// window (closed, or hidden in the tray) is started. `skip` = LiteShell's own windows.
pub fn open_sender(aumid: &str, skip: &[isize]) {
    if aumid.is_empty() {
        return;
    }
    match sender_window(aumid, skip) {
        Some(hwnd) => {
            logutil::info(&format!("notifications: sender {aumid} has window {hwnd} — switching"));
            crate::hotkey::unlock_foreground();
            crate::taskbar::switch_to(hwnd);
        }
        None => launch_sender(aumid),
    }
}

/// The topmost window of the program `aumid` names. By the window's own AppUserModelID,
/// then the process's package identity, then the executable: a program that names itself
/// per process (`SetCurrentProcessExplicitAppUserModelID`) shows its ID nowhere outside.
fn sender_window(aumid: &str, skip: &[isize]) -> Option<isize> {
    let tasks = crate::taskbar::list_tasks(skip);
    if let Some(task) = tasks.iter().find(|task| {
        crate::jumplist::app_id_from_window(task.hwnd)
            .or_else(|| process_aumid(task.hwnd))
            .is_some_and(|id| id.eq_ignore_ascii_case(aumid))
    }) {
        return Some(task.hwnd);
    }
    // An ID Windows made from the path: `{known folder}\Vendor\app.exe` or the full path.
    let lower = aumid.to_lowercase();
    if lower.ends_with(".exe") {
        let tail = lower.rsplit_once('}').map_or(lower.as_str(), |(_, tail)| tail);
        if let Some(task) = tasks
            .iter()
            .find(|task| !task.exe_path.is_empty() && task.exe_path.to_lowercase().ends_with(tail))
        {
            return Some(task.hwnd);
        }
    }
    let exe = crate::shell_ops::app_exe_for_aumid(aumid)?;
    let full = exe.to_string_lossy().to_lowercase();
    if let Some(task) = tasks.iter().find(|task| task.exe_path.to_lowercase() == full) {
        return Some(task.hwnd);
    }
    // The shortcut of a self-updating program points at a stub beside the versioned folder
    // (`app\app.exe` → `app\app-1.2.3\app.exe`): the same file name under the same folder.
    let name = exe.file_name()?.to_string_lossy().to_lowercase();
    let root = exe.parent()?.to_string_lossy().to_lowercase();
    tasks
        .iter()
        .find(|task| {
            let path = std::path::Path::new(&task.exe_path);
            path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name)
                && task.exe_path.to_lowercase().starts_with(&root)
        })
        .map(|task| task.hwnd)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetApplicationUserModelId(
        process: windows::Win32::Foundation::HANDLE,
        length: *mut u32,
        id: *mut u16,
    ) -> u32;
}

/// The AppUserModelID of a packaged program's process; `None` for an unpackaged one.
fn process_aumid(hwnd: isize) -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, HWND};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(HWND(hwnd as *mut std::ffi::c_void), Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let rc = GetApplicationUserModelId(process, &mut len, buf.as_mut_ptr());
        let _ = CloseHandle(process);
        if rc != 0 {
            return None;
        }
        let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
        (end > 0).then(|| String::from_utf16_lossy(&buf[..end]))
    }
}

/// Start the program a toast came from (`shell:AppsFolder\<aumid>`) — what clicking the
/// banner does, short of the toast's own arguments (the listener does not give them).
fn launch_sender(aumid: &str) {
    if aumid.is_empty() {
        return;
    }
    let target = format!(r"shell:AppsFolder\{aumid}");
    logutil::info(&format!("notifications: start sender {aumid}"));
    // Through the packaged-app chain (`shell_ops::open_special_uri`): works without Explorer.
    crate::taskbar::open_uri(&target);
}

/// Windows' own switches for banners: all notifications off
/// (`NOC_GLOBAL_SETTING_TOASTS_ENABLED` = 0), the app off (`Enabled` = 0) or its banners off
/// (`ShowBanner` = 0) under `Notifications\Settings\<aumid>`.
fn banners_allowed(aumid: &str) -> bool {
    const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
    if read_dword(SETTINGS, "NOC_GLOBAL_SETTING_TOASTS_ENABLED") == Some(0) {
        return false;
    }
    if aumid.is_empty() {
        return true;
    }
    let app = format!(r"{SETTINGS}\{aumid}");
    read_dword(&app, "Enabled") != Some(0) && read_dword(&app, "ShowBanner") != Some(0)
}

fn read_dword(key: &str, value: &str) -> Option<u32> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(value),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    rc.is_ok().then_some(data)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveOutcome {
    Done,
    Partial,
    Denied,
}

pub fn dismiss(id: u32) -> RemoveOutcome {
    let Ok(listener) = UserNotificationListener::Current() else {
        return RemoveOutcome::Denied;
    };
    match listener.RemoveNotification(id) {
        Ok(()) => {
            logutil::info(&format!("notifications: dismissed id={id}"));
            RemoveOutcome::Done
        }
        Err(err) => {
            logutil::info(&format!("notifications: dismiss id={id} failed: {err}"));
            RemoveOutcome::Denied
        }
    }
}

/// `ClearNotifications` first; when it fails (often E_ACCESSDENIED / unsupported for an
/// unpackaged listener) fall back to `RemoveNotification` per listed id.
pub fn clear_all() -> RemoveOutcome {
    let Ok(listener) = UserNotificationListener::Current() else {
        logutil::info("notifications: clear denied (no listener)");
        return RemoveOutcome::Denied;
    };
    match listener.ClearNotifications() {
        Ok(()) => {
            logutil::info("notifications: cleared");
            return RemoveOutcome::Done;
        }
        Err(err) => {
            logutil::info(&format!(
                "notifications: ClearNotifications failed: {err}; per-id fallback"
            ));
        }
    }
    let snapshot = list_toasts();
    if snapshot.access != AccessKind::Allowed {
        logutil::info(&format!(
            "notifications: clear denied (access={:?})",
            snapshot.access
        ));
        return RemoveOutcome::Denied;
    }
    let total = snapshot.entries.len();
    let mut removed = 0usize;
    for entry in &snapshot.entries {
        match listener.RemoveNotification(entry.id) {
            Ok(()) => removed += 1,
            Err(err) => {
                logutil::info(&format!(
                    "notifications: remove id={} failed: {err}",
                    entry.id
                ));
            }
        }
    }
    logutil::info(&format!(
        "notifications: clear fallback removed {removed}/{total}"
    ));
    if removed == total {
        RemoveOutcome::Done
    } else if removed > 0 {
        RemoveOutcome::Partial
    } else {
        RemoveOutcome::Denied
    }
}

fn list_toasts_inner() -> Result<ToastSnapshot, AccessKind> {
    let listener = UserNotificationListener::Current().map_err(|_| AccessKind::Unavailable)?;
    let status = ensure_access(&listener)?;
    if status != AccessKind::Allowed {
        return Err(status);
    }

    let op = listener
        .GetNotificationsAsync(NotificationKinds::Toast)
        .map_err(|_| AccessKind::Unavailable)?;
    let view = op.get().map_err(|_| AccessKind::Unavailable)?;
    let size = view.Size().unwrap_or(0);
    let mut entries = Vec::with_capacity(size as usize);
    for index in 0..size {
        let Ok(notif) = view.GetAt(index) else {
            continue;
        };
        if let Some(entry) = entry_from_notification(&notif) {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(ToastSnapshot {
        access: AccessKind::Allowed,
        entries,
    })
}

fn ensure_access(listener: &UserNotificationListener) -> Result<AccessKind, AccessKind> {
    match listener.GetAccessStatus() {
        Ok(UserNotificationListenerAccessStatus::Allowed) => Ok(AccessKind::Allowed),
        Ok(UserNotificationListenerAccessStatus::Denied) => {
            // First open may still prompt.
            request_access(listener)
        }
        Ok(UserNotificationListenerAccessStatus::Unspecified) => request_access(listener),
        Ok(_) => request_access(listener),
        Err(_) => Err(AccessKind::Unavailable),
    }
}

fn request_access(listener: &UserNotificationListener) -> Result<AccessKind, AccessKind> {
    let op = listener
        .RequestAccessAsync()
        .map_err(|_| AccessKind::Unavailable)?;
    match op.get() {
        Ok(UserNotificationListenerAccessStatus::Allowed) => Ok(AccessKind::Allowed),
        Ok(UserNotificationListenerAccessStatus::Denied) => Err(AccessKind::Denied),
        Ok(_) => Err(AccessKind::Denied),
        Err(_) => Err(AccessKind::Unavailable),
    }
}

fn entry_from_notification(notif: &UserNotification) -> Option<ToastEntry> {
    let id = notif.Id().ok()?;
    let app = notif
        .AppInfo()
        .ok()
        .and_then(|info| info.DisplayInfo().ok())
        .and_then(|display| display.DisplayName().ok())
        .map(|h| h.to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "App".into());
    let body = toast_body(notif).unwrap_or_default();
    let aumid = notif
        .AppInfo()
        .ok()
        .and_then(|info| info.AppUserModelId().ok())
        .map(|h| h.to_string())
        .unwrap_or_default();
    let when_label = notif
        .CreationTime()
        .ok()
        .map(format_datetime)
        .unwrap_or_default();
    Some(ToastEntry {
        id,
        app,
        aumid,
        body,
        when_label,
    })
}

fn toast_body(notif: &UserNotification) -> Option<String> {
    let notification = notif.Notification().ok()?;
    let visual = notification.Visual().ok()?;
    let template = KnownNotificationBindings::ToastGeneric().ok()?;
    let binding = visual.GetBinding(&template).ok()?;
    let texts = binding.GetTextElements().ok()?;
    let size = texts.Size().ok()?;
    let mut parts = Vec::new();
    for index in 0..size {
        let Ok(element) = texts.GetAt(index) else {
            continue;
        };
        if let Ok(text) = element.Text() {
            let s = text.to_string().trim().to_string();
            if !s.is_empty() {
                parts.push(s);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" — "))
    }
}

fn format_datetime(dt: DateTime) -> String {
    let ut = dt.UniversalTime;
    let ft = FILETIME {
        dwLowDateTime: (ut & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ut >> 32) as u32,
    };
    unsafe {
        let mut utc = SYSTEMTIME::default();
        if FileTimeToSystemTime(&ft, &mut utc).is_err() {
            return String::new();
        }
        let mut local = SYSTEMTIME::default();
        if SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            local = utc;
        }
        format!(
            "{:02}.{:02} {:02}:{:02}",
            local.wDay, local.wMonth, local.wHour, local.wMinute
        )
    }
}
