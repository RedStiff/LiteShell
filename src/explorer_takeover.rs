//! Folder windows other programs open through `explorer.exe` («Показати в теці» of a
//! torrent client, `explorer /select,…`) — taken over by Files while `own_folder_windows`
//! is on: the new Explorer window's folder and selection are read through the shell's
//! `IShellWindows`, the window is closed and Files opens there instead. Only real folders:
//! the Recycle Bin, Control Panel and other namespaces, an archive opened as a folder, and
//! an Explorer window LiteShell itself asked for («У Explorer») stay in Explorer.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, ResetEvent, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{IShellFolderViewDual, IShellWindows, IWebBrowser2, ShellWindows};
use windows::core::{Interface, w};

use crate::logutil;

/// How long a new Explorer window gets to reach its folder before it is left alone.
const SETTLE: Duration = Duration::from_millis(4000);

/// Set by LiteShell right before it opens an Explorer window on purpose («У Explorer»):
/// that window is not taken over (any process of the session may set it).
const ALLOW_EVENT: windows::core::PCWSTR = w!("Local\\LiteShellExplorerAllowed");

/// The next Explorer window is wanted (called before launching it).
pub fn allow_next() {
    unsafe {
        if let Ok(event) = CreateEventW(None, true, false, ALLOW_EVENT) {
            let _ = SetEvent(event);
            // Left open a moment so the shell still finds it set; it closes with the process
            // or when the shell resets it.
            std::mem::forget(event);
        }
    }
}

fn take_allowance() -> bool {
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE, false, ALLOW_EVENT) else {
            return false;
        };
        let set = WaitForSingleObject(event, 0).0 == 0;
        if set {
            let _ = ResetEvent(event);
        }
        let _ = windows::Win32::Foundation::CloseHandle(event);
        set
    }
}

/// A top-level window was shown (shell process): an Explorer folder window is taken over.
pub fn on_window_shown(hwnd: HWND, class: &str) {
    if !class.eq_ignore_ascii_case("CabinetWClass") || !crate::files::own_folder_windows() {
        return;
    }
    if take_allowance() {
        logutil::info("explorer takeover: an Explorer window LiteShell asked for — left");
        return;
    }
    let raw = hwnd.0 as isize;
    let _ = std::thread::Builder::new()
        .name("liteshell-explorer-takeover".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            let started = Instant::now();
            // When the folder first showed: «show in folder» selects the file a moment after.
            let mut folder_seen: Option<Instant> = None;
            while started.elapsed() < SETTLE {
                std::thread::sleep(Duration::from_millis(150));
                match read_and_close(raw, &mut folder_seen) {
                    Some(Some(target)) => {
                        logutil::info(&format!("explorer takeover: {} → Files", target.display()));
                        crate::files_host::open(Some(&target));
                        return;
                    }
                    // A namespace / archive: Explorer keeps it.
                    Some(None) => return,
                    None => {}
                }
            }
            logutil::info("explorer takeover: the window never reached a folder — left");
        });
}

/// `None` = not ready yet; `Some(None)` = not a real folder (left open); `Some(Some(path))`
/// = closed, open `path` (the one selected file, else the folder) in Files.
fn read_and_close(hwnd: isize, folder_seen: &mut Option<Instant>) -> Option<Option<PathBuf>> {
    /// How long a shown folder may stay without a selection before it is taken as is.
    const SELECTION_WAIT: Duration = Duration::from_millis(1200);
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let count = windows.Count().ok()?;
        for i in 0..count {
            let Ok(item) = windows.Item(&VARIANT::from(i)) else {
                continue;
            };
            let Ok(browser) = item.cast::<IWebBrowser2>() else {
                continue;
            };
            if browser.HWND().ok().map(|h| h.0 as isize) != Some(hwnd) {
                continue;
            }
            let view: IShellFolderViewDual = browser.Document().ok()?.cast().ok()?;
            let folder = view.Folder().ok()?.cast::<windows::Win32::UI::Shell::Folder2>().ok()?.Self_().ok()?.Path().ok()?.to_string();
            if folder.is_empty() {
                return None;
            }
            let folder = PathBuf::from(folder);
            if !folder.is_dir() {
                return Some(None);
            }
            let selected = view.SelectedItems().ok().and_then(|items| {
                (items.Count().ok()? == 1)
                    .then(|| items.Item(&VARIANT::from(0)).ok())
                    .flatten()
                    .and_then(|item| item.Path().ok())
                    .map(|p| PathBuf::from(p.to_string()))
            });
            // «Show in folder» (`explorer /select,…`, `SHOpenFolderAndSelectItems`): Explorer
            // selects the file only after the folder shows — closed at once, Files got the
            // folder without it. Wait a little for a selection.
            let seen = *folder_seen.get_or_insert_with(Instant::now);
            if selected.is_none() && seen.elapsed() < SELECTION_WAIT {
                return None;
            }
            let _ = browser.Quit();
            return Some(Some(selected.filter(|p| p.exists()).unwrap_or(folder)));
        }
        None
    }
}
