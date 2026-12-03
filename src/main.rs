#![windows_subsystem = "windows"]

mod app_icon;
mod appbar_host;
mod attention;
mod layered_present;
mod bar_events;
mod audio;
mod clip_history;
mod bar_logic;
mod browser;
mod catalog;
mod category_moves;
mod builtin_apps;
mod clock_page;
mod defaults_page;
mod input_page;
mod security_page;
mod services_page;
mod sound_page;
mod sysutil;
mod chrome;
mod classic_chrome;
mod cpl;
mod cpl_layout;
mod desk_widgets;
mod desktop;
mod desktop_dragdrop;
mod desktop_layout;
mod drag_snap;
mod display_settings;
mod explorer_bar;
mod explorer_factory;
mod file_conflict;
mod files;
mod files_dragdrop;
mod files_host;
mod files_shellwindow;
mod fullscreen;
mod explorer_takeover;
mod hidden_apps;
mod hotkey;
mod icon_atlas;
mod icons;
mod jumplist;
mod known_folders;
mod launcher_folders;
mod loc;
mod logutil;
mod launcher;
mod media;
mod video_wallpaper;
mod wallpaper_accent;
mod msa_cut;
mod notifications;
mod open_with;
mod open_with_com;
mod personalization;
mod pins;
mod removable;
mod popout_geom;
mod devices_page;
mod firewall_page;
mod fonts_page;
mod network_page;
mod page_icons;
mod power_page;
mod programs_page;
mod prompt_chrome;
mod recycle;
mod screenshot;
mod desks;
mod settings;
mod shell_clipboard;
mod shell_ops;
mod system_page;
mod shell_swap;
mod shell_watchdog;
mod slim_hosts;
mod snap_assist;
mod snip_editor;
mod snip_image;
mod snip_overlay;
mod switcher;
mod start_dismiss;
mod startup_run;
mod status;
mod sysstat;
mod thumbs;
mod taskbar;
mod thumb_preview;
mod tiling;
mod tray;
mod users_page;
mod tray_agent;
mod ui;
mod user_choice;
mod win_key_state;
mod window_accent;
mod window_snap;
mod windows_update;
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
    // Before any window: legacy GL drivers need frameless windows created as plain popups.
    ui::init_legacy_gl_frame();
    // Elevated helper of the Update page (UAC): write the AU policy and exit.
    let args: Vec<String> = std::env::args().collect();
    // Elevated helper of «Оновлення Windows» (UAC): install the given updates.
    if let Some(at) = args.iter().position(|a| a == "--clock-admin") {
        let code = clock_page::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--users-admin") {
        let code = users_page::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--svc-admin") {
        let code = services_page::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--builtin-admin") {
        let code = builtin_apps::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--wu-install") {
        let code = windows_update::run_install_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--wu-policy") {
        let code = windows_update::run_policy_helper(args.get(at + 1).map(String::as_str));
        std::process::exit(code);
    }
    // Elevated helper of «Електроживлення» (UAC): shutdown settings in HKLM, hibernation.
    if let Some(at) = args.iter().position(|a| a == "--fw-admin") {
        let code = firewall_page::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--net-admin") {
        let code = network_page::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    if let Some(at) = args.iter().position(|a| a == "--power-admin") {
        let code = power_page::run_admin_helper(&args[at + 1..]);
        std::process::exit(code);
    }
    // Elevated helper of R13 «Без Microsoft-акаунта» (UAC): SCM apply / restore and exit.
    if let Some(at) = args.iter().position(|a| a == "--msa-cut") {
        let code = msa_cut::run_helper(
            args.get(at + 1).map(String::as_str),
            args.get(at + 2).map(String::as_str),
        );
        std::process::exit(code);
    }

    // The Files host: its own process, so a hung folder or a panic in Files never takes the
    // shell down (docs/files-process.md). No shell mutex.
    if let Some(at) = args.iter().position(|a| a == "--files") {
        logutil::init_named("files.log");
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let path = args.get(at + 1).map(std::path::PathBuf::from);
        // Started by Windows for a folder (the Directory verb) while Files runs: its window.
        if files_host::forward(path.as_deref()) {
            return;
        }
        ui::run_files_host(path);
        return;
    }

    // The screenshot editor (from the «Знімок екрана» banner): its own process too.
    if let Some(at) = args.iter().position(|a| a == "--snip-edit") {
        logutil::init_named("snip-edit.log");
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        if let Some(path) = args.get(at + 1) {
            snip_editor::run(std::path::PathBuf::from(path));
        }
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

/// A LiteShell shell process (not the tray agent) holds the single-instance mutex.
pub fn shell_instance_running() -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, SINGLE_INSTANCE_MUTEX) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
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
