//! Next phase: a custom taskbar, then HKCU Winlogon `Shell`.
//! Do not set `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon` `Shell` until the
//! taskbar can show running windows and replace Explorer’s bar. A net10 WinForms fallback is
//! not implemented in this crate.

#![allow(dead_code)]

pub const NEXT_PHASE: &str = "taskbar, then HKCU Shell (not MVP)";

pub fn is_implemented() -> bool {
    false
}
