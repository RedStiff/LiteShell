//! Injected into explorer.exe: subclass `Shell_TrayWnd` in-process and forward
//! NotifyIcon `WM_COPYDATA` to LiteShell's `LiteShellTraySink`.
//!
//! Cross-process `SetWindowLongPtr(GWLP_WNDPROC)` is blocked; same-process subclass works.

#![allow(non_snake_case)]

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls;
use windows::Win32::System::SystemServices::{DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH};
use windows::Win32::System::Threading::CreateThread;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, FindWindowW, SendMessageW, SetWindowLongPtrW, GWLP_WNDPROC, WM_COPYDATA,
    WNDPROC,
};

const SINK_CLASS: windows::core::PCWSTR = w!("LiteShellTraySink");
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED: AtomicIsize = AtomicIsize::new(0);

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(
    module: windows::Win32::Foundation::HINSTANCE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> BOOL {
    match reason {
        DLL_PROCESS_ATTACH => unsafe {
            let _ = DisableThreadLibraryCalls(module.into());
            // Never subclass inside DllMain — loader lock. Defer to a worker thread.
            let _ = CreateThread(
                None,
                0,
                Some(subclass_thread),
                None,
                windows::Win32::System::Threading::THREAD_CREATION_FLAGS(0),
                None,
            );
            BOOL(1)
        },
        DLL_PROCESS_DETACH => {
            restore_shell_tray();
            BOOL(1)
        }
        _ => BOOL(1),
    }
}

unsafe extern "system" fn subclass_thread(_param: *mut core::ffi::c_void) -> u32 {
    // Brief settle so Shell_TrayWnd exists after explorer restart.
    for _ in 0..20 {
        if subclass_shell_tray() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    0
}

fn subclass_shell_tray() -> bool {
    unsafe {
        if SUBCLASSED.load(Ordering::SeqCst) != 0 {
            return true;
        }
        let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), windows::core::PCWSTR::null()) else {
            return false;
        };
        if tray.0.is_null() {
            return false;
        }
        let prev = SetWindowLongPtrW(tray, GWLP_WNDPROC, tray_subclass_proc as *const () as isize);
        if prev == 0 {
            return false;
        }
        ORIG_WNDPROC.store(prev, Ordering::SeqCst);
        SUBCLASSED.store(tray.0 as isize, Ordering::SeqCst);
        true
    }
}

fn restore_shell_tray() {
    let hwnd = SUBCLASSED.swap(0, Ordering::SeqCst);
    let orig = ORIG_WNDPROC.swap(0, Ordering::SeqCst);
    if hwnd == 0 || orig == 0 {
        return;
    }
    unsafe {
        let window = HWND(hwnd as *mut core::ffi::c_void);
        let _ = SetWindowLongPtrW(window, GWLP_WNDPROC, orig);
    }
}

unsafe extern "system" fn tray_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA {
        forward_copydata(lparam);
    }
    let orig = ORIG_WNDPROC.load(Ordering::SeqCst);
    if orig != 0 {
        let proc: WNDPROC = unsafe { std::mem::transmute(orig) };
        unsafe { CallWindowProcW(proc, hwnd, msg, wparam, lparam) }
    } else {
        LRESULT(0)
    }
}

fn forward_copydata(lparam: LPARAM) {
    if lparam.0 == 0 {
        return;
    }
    unsafe {
        let Ok(sink) = FindWindowW(SINK_CLASS, windows::core::PCWSTR::null()) else {
            return;
        };
        if sink.0.is_null() {
            return;
        }
        // Synchronous SendMessage — COPYDATASTRUCT pointer stays valid for the call.
        let _ = SendMessageW(sink, WM_COPYDATA, None, Some(lparam));
    }
}
