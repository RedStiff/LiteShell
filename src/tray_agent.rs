//! Persistent LiteShell tray icon so the shell can be re-enabled after Explorer restore,
//! and so the bar can be forced visible if it vanished.

use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, HMENU,
    MF_SEPARATOR, MF_STRING, MSG, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE,
    WM_APP, WM_CREATE, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_POPUP,
};

use crate::logutil;
use crate::shell_swap;

const WND_CLASS: PCWSTR = w!("LiteShellTrayAgent");
const CALLBACK: u32 = WM_APP + 77;
const ID_ENABLE: usize = 1;
const ID_SHOW_BAR: usize = 2;
const ID_EXIT: usize = 3;
const ID_RESTORE_EXPLORER: usize = 4;
const ICON_UID: u32 = 1;
const AGENT_MUTEX: PCWSTR = w!("Local\\LiteShell.TrayAgent");
/// `TaskbarCreated` — broadcast when a notification area (Explorer or LiteShell's tray
/// host) comes up; every icon has to be added again.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// Spawn a detached `--tray-agent` that survives Explorer restore / bar vanish.
pub fn spawn_recover_agent() {
    let Some(exe) = std::env::current_exe().ok() else {
        return;
    };
    match std::process::Command::new(&exe)
        .arg("--tray-agent")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => logutil::info(&format!(
            "tray_agent: spawned recover pid={}",
            child.id()
        )),
        Err(err) => logutil::error(&format!("tray_agent: spawn failed: {err}")),
    }
}

/// Message loop for `liteshell.exe --tray-agent`. Single-instance via agent mutex.
pub fn run() {
    logutil::init();
    if !acquire_agent_mutex() {
        logutil::info("tray_agent: already running");
        return;
    }
    logutil::info("tray_agent: starting");
    // Restarts the shell after a crash and ends it when it hangs (`shell_watchdog`).
    crate::shell_watchdog::spawn();
    unsafe {
        // Before the window exists: the first broadcast may come while it is created.
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            Ordering::SeqCst,
        );
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: WND_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            WND_CLASS,
            w!("LiteShell tray"),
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
        let Ok(hwnd) = hwnd else {
            logutil::error("tray_agent: CreateWindowExW failed");
            return;
        };
        if hwnd.0.is_null() {
            logutil::error("tray_agent: CreateWindowExW null hwnd");
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    logutil::info("tray_agent: exit");
}

fn acquire_agent_mutex() -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        match CreateMutexW(None, true, AGENT_MUTEX) {
            Ok(_) => GetLastError() != ERROR_ALREADY_EXISTS,
            Err(_) => false,
        }
    }
}

fn add_icon(hwnd: HWND) {
    unsafe {
        let icon = crate::app_icon::small_hicon();
        let tip = "LiteShell";
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: icon,
            ..Default::default()
        };
        for (i, unit) in tip.encode_utf16().take(data.szTip.len() - 1).enumerate() {
            data.szTip[i] = unit;
        }
        // ADD then MODIFY covers TaskbarCreated / already-present cases.
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn remove_icon(hwnd: HWND) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_UID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &mut data);
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let _ = AppendMenuW(menu, MF_STRING, ID_SHOW_BAR, w!("Показати панель"));
        let _ = AppendMenuW(menu, MF_STRING, ID_ENABLE, w!("Увімкнути LiteShell"));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            ID_RESTORE_EXPLORER,
            w!("Повернути Explorer"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Вихід"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        let id = cmd.0 as u32 as usize;
        if id != 0 {
            handle_cmd(hwnd, id);
        }
    }
}

fn handle_cmd(hwnd: HWND, cmd: usize) {
    match cmd {
        ID_SHOW_BAR => post_show_bar(),
        ID_ENABLE => enable_liteshell(hwnd),
        ID_RESTORE_EXPLORER => restore_explorer(),
        ID_EXIT => unsafe {
            remove_icon(hwnd);
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

fn enable_liteshell(hwnd: HWND) {
    match shell_swap::set_liteshell_shell() {
        Ok(host) => {
            logutil::info(&format!("tray_agent: Shell -> {}", host.display()));
            start_host();
            // Drop Explorer so the host can own the session without a dual shell.
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/IM", "explorer.exe"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        Err(err) => logutil::error(&format!("tray_agent: set shell: {err}")),
    }
}

/// The agent stays: its icon is the way back («Увімкнути LiteShell») once Explorer runs,
/// and `TaskbarCreated` re-adds it to Explorer's notification area.
fn restore_explorer() {
    match shell_swap::restore_explorer_from_agent() {
        Ok(()) => logutil::info("tray_agent: Повернути Explorer requested"),
        Err(err) => logutil::error(&format!("tray_agent: restore explorer: {err}")),
    }
}

fn start_host() {
    let vbs = logutil::app_dir().join("liteshell-shell-host.vbs");
    if !vbs.is_file() {
        logutil::error("tray_agent: host.vbs missing — run Set LiteShell Shell once");
        return;
    }
    let _ = std::process::Command::new("wscript.exe")
        .arg("//B")
        .arg("//nologo")
        .arg(vbs.as_os_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn post_show_bar() {
    unsafe {
        if let Ok(bar) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
            windows::core::PCWSTR::null(),
            w!("LiteShellBar"),
        ) {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                bar,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNA,
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                bar,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                0,
                0,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW,
            );
            logutil::info("tray_agent: ShowWindow LiteShellBar");
        } else {
            logutil::info("tray_agent: LiteShellBar not found — try Увімкнути LiteShell");
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            add_icon(hwnd);
            LRESULT(0)
        }
        CALLBACK => {
            let mouse = lparam.0 as u32;
            if mouse == WM_RBUTTONUP || mouse == WM_LBUTTONUP {
                show_menu(hwnd);
            }
            LRESULT(0)
        }
        _ if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::SeqCst) => {
            logutil::info("tray_agent: TaskbarCreated — re-adding icon");
            add_icon(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_icon(hwnd);
            unsafe {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
