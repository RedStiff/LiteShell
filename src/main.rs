#![windows_subsystem = "windows"]

mod attention;
mod audio;
mod bar_logic;
mod catalog;
mod category_moves;
mod chrome;
mod classic_chrome;
mod cpl;
mod desktop;
mod display_settings;
mod explorer_bar;
mod files;
mod hidden_apps;
mod hotkey;
mod icons;
mod jumplist;
mod known_folders;
mod launcher_folders;
mod loc;
mod logutil;
mod notifications;
mod personalization;
mod pins;
mod popout_geom;
mod settings;
mod shell_ops;
mod shell_swap;
mod slim_hosts;
mod start_dismiss;
mod startup_run;
mod status;
mod taskbar;
mod thumb_preview;
mod tray;
mod tray_agent;
mod ui;
mod win_key_state;
mod window_accent;
mod winx;
mod work_area;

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
    // Recover tray survives Explorer restore; must not take the shell single-instance mutex.
    if std::env::args().any(|a| a == "--tray-agent") {
        tray_agent::run();
        return;
    }

    if !acquire_single_instance() {
        // A second host must not relaunch us every 2 s (busy cursor, log spam).
        std::process::exit(shell_swap::EXIT_ALREADY_RUNNING);
    }

    logutil::init();
    let _ = taskbar::is_implemented();
    // Always keep a tray recover icon while the shell runs (bar vanish / soft hide).
    tray_agent::spawn_recover_agent();

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            logutil::error("CoInitializeEx failed");
        }
    }

    let groups = catalog::load();
    ui::run(groups);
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
