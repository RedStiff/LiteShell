//! Win+V — LiteShell's clipboard history. The stock one is drawn by `TextInputHost.exe`, which
//! does not run in sole-shell, so Win+V did nothing. A message-only window on its own thread
//! listens for `WM_CLIPBOARDUPDATE` and keeps the last `MAX_ITEMS` texts / file lists (in
//! memory only, gone at sign-out); the «Буфер обміну» window (`ui.rs`, `PopoutId::ClipHistory`)
//! lists them, and a pick goes back on the clipboard and is pasted into the window that was in
//! front (Ctrl+V).
//!
//! Content a program marks as private is never kept: the `ExcludeClipboardContentFromMonitor
//! Processing` format, or `CanIncludeInClipboardHistory` = 0 (password managers set these).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, RegisterClassW,
    SetTimer, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE, WM_TIMER,
    WNDCLASSW,
};

use crate::logutil;

/// Entries kept, newest first (Windows keeps 25 too).
const MAX_ITEMS: usize = 25;
/// Longer texts are kept whole but shown cut (`ClipItem::preview`).
const PREVIEW_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipItem {
    Text(String),
    Files(Vec<PathBuf>),
}

impl ClipItem {
    /// One line for the list: the text with whitespace runs folded, or the file names.
    pub fn preview(&self) -> String {
        match self {
            ClipItem::Text(text) => {
                let folded = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if folded.chars().count() > PREVIEW_CHARS {
                    let cut: String = folded.chars().take(PREVIEW_CHARS).collect();
                    format!("{cut}…")
                } else {
                    folded
                }
            }
            ClipItem::Files(paths) => paths
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.display().to_string())
                })
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

static HISTORY: Mutex<Vec<ClipItem>> = Mutex::new(Vec::new());
/// Clipboard sequence number of LiteShell's own `put` — that update is not a new entry.
static OWN_SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// Start the listener thread. Call once.
pub fn start() {
    if let Err(err) = std::thread::Builder::new()
        .name("liteshell-clip-history".into())
        .spawn(listen)
    {
        logutil::error(&format!("clip_history: thread spawn failed: {err}"));
    }
}

/// Newest first.
pub fn items() -> Vec<ClipItem> {
    HISTORY.lock().map(|h| h.clone()).unwrap_or_default()
}

pub fn remove(index: usize) {
    if let Ok(mut history) = HISTORY.lock() {
        if index < history.len() {
            history.remove(index);
        }
    }
}

pub fn clear() {
    if let Ok(mut history) = HISTORY.lock() {
        history.clear();
    }
}

/// Put `item` back on the clipboard (and at the top of the history). Files go through the
/// shell's data object — call on the UI thread (OLE STA).
pub fn put(item: &ClipItem) -> bool {
    let ok = match item {
        ClipItem::Text(text) => set_text(text),
        ClipItem::Files(paths) => crate::shell_clipboard::set_files(paths, false).is_ok(),
    };
    if ok {
        OWN_SEQUENCE.store(unsafe { GetClipboardSequenceNumber() }, Ordering::Relaxed);
        push(item.clone());
    }
    ok
}

fn push(item: ClipItem) {
    if let Ok(mut history) = HISTORY.lock() {
        history.retain(|old| *old != item);
        history.insert(0, item);
        history.truncate(MAX_ITEMS);
    }
}

fn listen() {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = HINSTANCE(module.0);
        let class_name = w!("LiteShellClipHistory");
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: class_name,
            ..std::mem::zeroed()
        };
        if RegisterClassW(&class) == 0 {
            logutil::error("clip_history: RegisterClassW failed");
            return;
        }
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            class_name,
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        ) else {
            logutil::error("clip_history: window failed");
            return;
        };
        if AddClipboardFormatListener(hwnd).is_err() {
            logutil::error("clip_history: AddClipboardFormatListener failed");
            return;
        }
        logutil::info("clip_history: listening (Win+V)");
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
}

/// `WM_CLIPBOARDUPDATE` → read this much later. The program that just wrote often reads its
/// own data back at once (OLE, tests); opening the clipboard in that moment makes it fail
/// with `CLIPBRD_E_CANT_OPEN` — and asking for a delay-rendered `CF_HDROP` waits on the
/// writer's thread, which may not pump then (60 ms was not enough for the clipboard test).
/// A burst of updates is read once.
const READ_DELAY_MS: u32 = 250;
const READ_TIMER: usize = 1;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            unsafe { SetTimer(Some(hwnd), READ_TIMER, READ_DELAY_MS, None) };
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == READ_TIMER => {
            let _ = unsafe { KillTimer(Some(hwnd), READ_TIMER) };
            let sequence = unsafe { GetClipboardSequenceNumber() };
            if sequence != OWN_SEQUENCE.load(Ordering::Relaxed) {
                if let Some(item) = read() {
                    push(item);
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// The clipboard opened, retried a few times: the program that just wrote may still hold it.
fn open_clipboard() -> bool {
    for _ in 0..5 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

fn read() -> Option<ClipItem> {
    unsafe {
        let exclude = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        if IsClipboardFormatAvailable(exclude).is_ok() {
            return None;
        }
        if !open_clipboard() {
            return None;
        }
        let item = (|| {
            let allow = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
            if let Ok(handle) = GetClipboardData(allow) {
                if global_dword(handle) == Some(0) {
                    return None;
                }
            }
            if let Ok(handle) = GetClipboardData(u32::from(CF_HDROP.0)) {
                let paths = hdrop_paths(HDROP(handle.0));
                if !paths.is_empty() {
                    return Some(ClipItem::Files(paths));
                }
            }
            let handle = GetClipboardData(u32::from(CF_UNICODETEXT.0)).ok()?;
            let text = global_text(handle)?;
            (!text.trim().is_empty()).then_some(ClipItem::Text(text))
        })();
        let _ = CloseClipboard();
        item
    }
}

unsafe fn global_dword(handle: HANDLE) -> Option<u32> {
    unsafe {
        let global = HGLOBAL(handle.0);
        if GlobalSize(global) < 4 {
            return None;
        }
        let ptr = GlobalLock(global) as *const u32;
        if ptr.is_null() {
            return None;
        }
        let value = ptr.read_unaligned();
        let _ = GlobalUnlock(global);
        Some(value)
    }
}

unsafe fn global_text(handle: HANDLE) -> Option<String> {
    unsafe {
        let global = HGLOBAL(handle.0);
        let units = GlobalSize(global) / 2;
        let ptr = GlobalLock(global) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr, units);
        let end = slice.iter().position(|&c| c == 0).unwrap_or(units);
        let text = String::from_utf16_lossy(&slice[..end]);
        let _ = GlobalUnlock(global);
        Some(text)
    }
}

unsafe fn hdrop_paths(hdrop: HDROP) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            let needed = DragQueryFileW(hdrop, i, None);
            if needed == 0 {
                continue;
            }
            let mut buf = vec![0u16; needed as usize + 1];
            let written = DragQueryFileW(hdrop, i, Some(&mut buf));
            paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..written as usize])));
        }
        paths
    }
}

pub fn set_text(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) else {
            return false;
        };
        let ptr = GlobalLock(global) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(global);
        if !open_clipboard() {
            let _ = GlobalFree(Some(global));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(global.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(global));
        }
        ok
    }
}

/// Bring `target` back to the front and paste there (Ctrl+V), after the history window went
/// away. Off the UI thread: the focus has to settle before the keys go out.
pub fn paste_into(target: isize) {
    std::thread::spawn(move || {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
            KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL,
        };
        use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SetForegroundWindow};
        let hwnd = HWND(target as *mut _);
        unsafe {
            if target != 0 && IsWindow(Some(hwnd)).as_bool() {
                let _ = SetForegroundWindow(hwnd);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
        let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    ..Default::default()
                },
            },
        };
        let v = VIRTUAL_KEY(0x56);
        let inputs = [key(VK_CONTROL, false), key(v, false), key(v, true), key(VK_CONTROL, true)];
        unsafe {
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_folds_and_cuts() {
        assert_eq!(ClipItem::Text("a\n\n  b\tc".into()).preview(), "a b c");
        let long = "x".repeat(PREVIEW_CHARS + 10);
        let preview = ClipItem::Text(long).preview();
        assert_eq!(preview.chars().count(), PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
        assert_eq!(
            ClipItem::Files(vec![PathBuf::from(r"C:\a\one.txt"), PathBuf::from(r"D:\two")]).preview(),
            "one.txt, two"
        );
    }
}
