//! Files in its own process (docs/files-process.md, step 3): the shell never shows Files
//! itself. Win+E and every folder it opens go to the Files process — `WM_COPYDATA` to its
//! message-only window when one runs, else `liteshell.exe --files <folder>` is started.
//! A hung Files process is ended and started anew: the shell goes on either way.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowExW, GetWindowThreadProcessId,
    HWND_MESSAGE, RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_COPYDATA, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::logutil;

const CLASS: PCWSTR = w!("LiteShellFilesHost");
/// `COPYDATASTRUCT::dwData` of an «open this folder» request.
const OPEN: usize = 0x4C53_4601;
/// A Files process that has not answered in this long is taken for hung.
const ANSWER: Duration = Duration::from_millis(1500);

/// Show `folder` (`None` = «Цей ПК») in Files — the running Files process, or a new one.
pub fn open(folder: Option<&Path>) {
    let text = folder.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    unsafe {
        if let Ok(host) = FindWindowExW(Some(HWND_MESSAGE), None, CLASS, PCWSTR::null()) {
            let mut pid = 0u32;
            GetWindowThreadProcessId(host, Some(&mut pid));
            // Its window may come to the front: the user asked for it.
            let _ = AllowSetForegroundWindow(pid);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let data = COPYDATASTRUCT {
                dwData: OPEN,
                cbData: (wide.len() * 2) as u32,
                lpData: wide.as_ptr() as *mut _,
            };
            let mut answer = 0usize;
            let sent = SendMessageTimeoutW(
                host,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&data as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG,
                ANSWER.as_millis() as u32,
                Some(&mut answer),
            );
            if sent.0 != 0 && answer == 1 {
                logutil::info(&format!("files host: open {text:?} → pid {pid}"));
                return;
            }
            logutil::error(&format!("files host: pid {pid} did not answer — ended, started anew"));
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(process, 1);
                let _ = CloseHandle(process);
            }
        }
    }
    spawn(folder);
}

/// Hand `folder` to a Files process already running; `false` when none runs (or it did
/// not answer) — the caller becomes the Files process itself.
pub fn forward(folder: Option<&Path>) -> bool {
    let text = folder.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    unsafe {
        let Ok(host) = FindWindowExW(Some(HWND_MESSAGE), None, CLASS, PCWSTR::null()) else {
            return false;
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(host, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let data = COPYDATASTRUCT {
            dwData: OPEN,
            cbData: (wide.len() * 2) as u32,
            lpData: wide.as_ptr() as *mut _,
        };
        let mut answer = 0usize;
        let sent = SendMessageTimeoutW(
            host,
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&data as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            ANSWER.as_millis() as u32,
            Some(&mut answer),
        );
        sent.0 != 0 && answer == 1
    }
}

/// Folders and drives opened by any program (`ShellExecute` of a folder, double-click in
/// a file dialog's «open folder») go to Files while `on`: the default verb of `Directory`
/// and `Drive` in HKCU runs `liteshell.exe --files "%1"`. Off: the keys go, Explorer's
/// own verb is the default again.
pub fn register_folder_handler(on: bool) {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
    };
    const VERB: &str = "LiteShellFiles";
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let command = format!("\"{}\" --files \"%1\"", exe.display());
    let set = |key: &str, name: Option<&str>, value: &str| unsafe {
        let key_w: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut hkey, None).is_err() {
            return false;
        }
        let name_w: Option<Vec<u16>> = name.map(|n| n.encode_utf16().chain(std::iter::once(0)).collect());
        let data: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect();
        let ok = RegSetValueExW(
            hkey,
            name_w.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())),
            None,
            REG_SZ,
            Some(&data),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok
    };
    for class in ["Directory", "Drive"] {
        let shell = format!(r"Software\Classes\{class}\shell");
        if on {
            let ok = set(&shell, None, VERB)
                && set(&format!(r"{shell}\{VERB}"), None, crate::loc::t("Відкрити у Файлах", "Open in Files"))
                && set(&format!(r"{shell}\{VERB}\command"), None, &command);
            logutil::info(&format!("files host: {class} default verb → LiteShell Files ok={ok}"));
        } else {
            unsafe {
                let verb_w: Vec<u16> = format!(r"{shell}\{VERB}").encode_utf16().chain(std::iter::once(0)).collect();
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(verb_w.as_ptr()));
                // The default back to Explorer's own: the empty default value of `shell`.
                let shell_w: Vec<u16> = shell.encode_utf16().chain(std::iter::once(0)).collect();
                let mut hkey = HKEY::default();
                if windows::Win32::System::Registry::RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(shell_w.as_ptr()), None, KEY_WRITE, &mut hkey).is_ok() {
                    let _ = windows::Win32::System::Registry::RegDeleteValueW(hkey, PCWSTR::null());
                    let _ = RegCloseKey(hkey);
                }
            }
        }
    }
    // Explorer and file dialogs read the verbs anew.
    unsafe {
        windows::Win32::UI::Shell::SHChangeNotify(
            windows::Win32::UI::Shell::SHCNE_ASSOCCHANGED,
            windows::Win32::UI::Shell::SHCNF_IDLIST,
            None,
            None,
        );
    }
}

/// A Files process of its own (Ctrl+N: another window) at `folder`.
pub fn spawn(folder: Option<&Path>) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    command.arg("--files");
    if let Some(folder) = folder {
        command.arg(folder);
    }
    match command.spawn() {
        Ok(child) => {
            unsafe {
                let _ = AllowSetForegroundWindow(child.id());
            }
            logutil::info(&format!("files host: started pid {} at {folder:?}", child.id()));
        }
        Err(err) => logutil::error(&format!("files host: start failed: {err}")),
    }
}

thread_local! {
    static ON_OPEN: RefCell<Option<Box<dyn Fn(PathBuf)>>> = const { RefCell::new(None) };
}

/// In the Files process: answer the shell's requests (on this — the UI — thread; winit's
/// message loop dispatches to the window). `on_open` gets the folder (empty = the roots).
pub fn serve(on_open: impl Fn(PathBuf) + 'static) {
    ON_OPEN.with(|slot| *slot.borrow_mut() = Some(Box::new(on_open)));
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("LiteShell Files"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(module.into()),
            None,
        ) {
            Ok(_) => logutil::info("files host: listening for the shell"),
            Err(err) => logutil::error(&format!("files host: IPC window failed: {err}")),
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA && lparam.0 != 0 {
        let data = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
        if data.dwData == OPEN {
            let len = data.cbData as usize / 2;
            let text = if len == 0 || data.lpData.is_null() {
                String::new()
            } else {
                let units = unsafe { std::slice::from_raw_parts(data.lpData as *const u16, len) };
                String::from_utf16_lossy(units)
            };
            ON_OPEN.with(|slot| {
                if let Some(on_open) = slot.borrow().as_ref() {
                    on_open(PathBuf::from(text));
                }
            });
            return LRESULT(1);
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
