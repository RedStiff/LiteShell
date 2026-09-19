#![windows_subsystem = "windows"]

mod catalog;
mod hotkey;
mod logutil;
mod taskbar;
mod ui;
mod win_key_state;

use std::sync::OnceLock;

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

const SINGLE_INSTANCE_MUTEX: windows::core::PCWSTR = w!("Local\\LiteShell.StartMenu.MVP");
static INSTANCE_MUTEX: OnceLock<isize> = OnceLock::new();

fn main() {
    if !acquire_single_instance() {
        return;
    }

    logutil::init();
    let _ = taskbar::is_implemented();

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            logutil::error("CoInitializeEx failed");
        }
    }

    let items = catalog::load();
    ui::run(items);
}

fn acquire_single_instance() -> bool {
    unsafe {
        match CreateMutexW(None, true, SINGLE_INSTANCE_MUTEX) {
            Ok(handle) => {
                let _ = INSTANCE_MUTEX.set(handle.0 as isize);
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    logutil::init();
                    logutil::info("another instance is already running");
                    false
                } else {
                    true
                }
            }
            Err(_) => {
                logutil::init();
                logutil::error("CreateMutexW failed");
                false
            }
        }
    }
}
