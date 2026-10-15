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
    let when_label = notif
        .CreationTime()
        .ok()
        .map(format_datetime)
        .unwrap_or_default();
    Some(ToastEntry {
        id,
        app,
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
