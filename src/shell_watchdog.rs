//! Shell watchdog, run by the tray agent (its own process, so it outlives the shell).
//!
//! Watches the shell process that owns the `LiteShellBar` window:
//! - the shell died abnormally (a crash, a kill — any exit code but 0 / 42 / 43) and no
//!   other copy came up (the shell host relaunches in 2 s) → start it again;
//! - the bar has not answered for `HUNG_AFTER` → write `hang-<ms>.dmp` (every thread's
//!   stack, for the log) and end the process; the exit path above restarts it.
//!
//! 2026-11-24: the Intel GL driver crashed inside the bar with the system out of commit;
//! Windows held the process behind a hard-error box and the bar stood frozen until it was
//! killed by hand. `logutil::install_crash_exit` now ends such a process at once; this
//! brings the shell back after that, and after a hang of any other cause.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Diagnostics::Debug::CheckRemoteDebuggerPresent;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    PROCESS_VM_READ, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_NULL,
};
use windows::core::{BOOL, w};

use crate::logutil;
use crate::shell_swap::{EXIT_ALREADY_RUNNING, EXIT_RESTORE_EXPLORER};

/// Exit code of a shell this watchdog ended for not answering.
pub const EXIT_HUNG: u32 = 44;

const PROBE_EVERY: Duration = Duration::from_secs(5);
/// Each probe waits this long for the bar's answer.
const PROBE_TIMEOUT_MS: u32 = 5_000;
/// No answer for this long = hung. Modal loops (menus, file-operation progress, dialogs)
/// keep pumping messages, so the bar answers through them.
const HUNG_AFTER: Duration = Duration::from_secs(30);
/// After the shell died: the shell host relaunches it in 2 s — this waits longer, so the
/// two never start one each (the second would only find the mutex taken).
const RESTART_DELAY: Duration = Duration::from_secs(6);
/// A probe gap this long means the machine slept: the hang clock starts over.
const SLEEP_GAP: Duration = Duration::from_secs(20);
/// At most this many restarts within `RESTART_WINDOW`; a shell that keeps dying is left
/// down (the agent's tray menu still starts it by hand).
const MAX_RESTARTS: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(10 * 60);
const DUMPS_KEPT: usize = 3;

struct Watched {
    pid: u32,
    process: HANDLE,
    bar: HWND,
    silent_since: Option<Instant>,
    killed: bool,
}

impl Drop for Watched {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process);
        }
    }
}

pub fn spawn() {
    let spawned = std::thread::Builder::new()
        .name("liteshell-watchdog".into())
        .spawn(watch_loop);
    if let Err(err) = spawned {
        logutil::error(&format!("watchdog: thread spawn failed: {err}"));
    }
}

fn watch_loop() {
    let mut watched: Option<Watched> = None;
    let mut restarts: VecDeque<Instant> = VecDeque::new();
    let mut last_tick = Instant::now();
    loop {
        std::thread::sleep(PROBE_EVERY);
        let now = Instant::now();
        let slept = now.duration_since(last_tick) > SLEEP_GAP;
        last_tick = now;

        let Some(shell) = watched.as_mut() else {
            watched = attach();
            continue;
        };

        if let Some(code) = exit_code(shell.process) {
            let pid = shell.pid;
            let killed = shell.killed;
            watched = None;
            if is_deliberate_exit(code) {
                logutil::info(&format!("watchdog: shell pid={pid} exited code={code} — not restarting"));
                continue;
            }
            logutil::info(&format!(
                "watchdog: shell pid={pid} died code={code:#x}{}",
                if killed { " (ended for hanging)" } else { "" }
            ));
            std::thread::sleep(RESTART_DELAY);
            last_tick = Instant::now();
            if crate::shell_instance_running() {
                logutil::info("watchdog: a new shell is already up (shell host) — nothing to do");
                continue;
            }
            while restarts.front().is_some_and(|at| at.elapsed() > RESTART_WINDOW) {
                restarts.pop_front();
            }
            if restarts.len() >= MAX_RESTARTS {
                logutil::error(&format!(
                    "watchdog: {MAX_RESTARTS} restarts within {} min — leaving the shell down",
                    RESTART_WINDOW.as_secs() / 60
                ));
                continue;
            }
            restarts.push_back(Instant::now());
            relaunch();
            continue;
        }

        if shell.killed {
            continue;
        }
        if slept {
            shell.silent_since = None;
        }
        if answers(shell.bar) {
            if let Some(since) = shell.silent_since.take() {
                logutil::info(&format!(
                    "watchdog: bar answers again after {} s",
                    since.elapsed().as_secs()
                ));
            }
            continue;
        }
        // The bar window can be recreated (monitor changes): look it up again first.
        if let Some((bar, pid)) = find_bar(Some(shell.pid)) {
            if bar != shell.bar && pid == shell.pid {
                shell.bar = bar;
                continue;
            }
        }
        let since = *shell.silent_since.get_or_insert_with(|| {
            logutil::info(&format!("watchdog: bar of pid={} does not answer", shell.pid));
            now
        });
        if now.duration_since(since) < HUNG_AFTER {
            continue;
        }
        if debugger_attached(shell.process) {
            continue;
        }
        logutil::error(&format!(
            "watchdog: shell pid={} hung for {} s — writing a dump and ending it",
            shell.pid,
            now.duration_since(since).as_secs()
        ));
        write_dump(shell.process, shell.pid);
        match unsafe { TerminateProcess(shell.process, EXIT_HUNG) } {
            Ok(()) => shell.killed = true,
            Err(err) => logutil::error(&format!("watchdog: TerminateProcess failed: {err}")),
        }
    }
}

/// 0 = the user quit; 42 = handing over to Explorer; 43 = a duplicate that found the
/// shell already running.
fn is_deliberate_exit(code: u32) -> bool {
    code == 0 || code == EXIT_RESTORE_EXPLORER as u32 || code == EXIT_ALREADY_RUNNING as u32
}

fn attach() -> Option<Watched> {
    let (bar, pid) = find_bar(None)?;
    let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_INFORMATION | PROCESS_VM_READ | PROCESS_TERMINATE;
    let process = match unsafe { OpenProcess(access, false, pid) } {
        Ok(process) => process,
        Err(err) => {
            logutil::error(&format!("watchdog: OpenProcess pid={pid} failed: {err}"));
            return None;
        }
    };
    logutil::info(&format!("watchdog: watching shell pid={pid}"));
    Some(Watched { pid, process, bar, silent_since: None, killed: false })
}

/// A `LiteShellBar` window — of `pid` when given — and its process.
fn find_bar(pid: Option<u32>) -> Option<(HWND, u32)> {
    let mut after: Option<HWND> = None;
    loop {
        let hwnd = unsafe { FindWindowExW(None, after, None, w!("LiteShellBar")) }.ok()?;
        if hwnd.is_invalid() {
            return None;
        }
        let mut owner = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
        }
        if owner != 0 && pid.is_none_or(|want| want == owner) {
            return Some((hwnd, owner));
        }
        after = Some(hwnd);
    }
}

/// The bar's thread took a message within `PROBE_TIMEOUT_MS`.
fn answers(bar: HWND) -> bool {
    let mut result = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(
            bar,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            PROBE_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    sent.0 != 0
}

fn exit_code(process: HANDLE) -> Option<u32> {
    unsafe {
        if WaitForSingleObject(process, 0) != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0u32;
        GetExitCodeProcess(process, &mut code).ok()?;
        Some(code)
    }
}

/// Someone is stepping through the shell: a breakpoint is not a hang.
fn debugger_attached(process: HANDLE) -> bool {
    let mut present = BOOL(0);
    unsafe { CheckRemoteDebuggerPresent(process, &mut present) }.is_ok() && present.as_bool()
}

fn relaunch() {
    let Ok(exe) = std::env::current_exe() else {
        logutil::error("watchdog: current_exe failed — cannot restart the shell");
        return;
    };
    match std::process::Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => logutil::info(&format!("watchdog: shell restarted pid={}", child.id())),
        Err(err) => logutil::error(&format!("watchdog: restart failed: {err}")),
    }
}

/// Minidump of the hung shell (thread stacks): `%LOCALAPPDATA%\LiteShell\hang-<ms>.dmp`,
/// the newest `DUMPS_KEPT` kept. dbghelp is loaded here only, so no other LiteShell
/// process maps it.
fn write_dump(process: HANDLE, pid: u32) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::s;
    type MiniDumpWriteDump = unsafe extern "system" fn(
        HANDLE,
        u32,
        HANDLE,
        i32,
        *const core::ffi::c_void,
        *const core::ffi::c_void,
        *const core::ffi::c_void,
    ) -> BOOL;
    // MiniDumpNormal | MiniDumpWithUnloadedModules | MiniDumpWithThreadInfo.
    const DUMP_TYPE: i32 = 0x0000 | 0x0020 | 0x1000;

    let dir = logutil::app_dir();
    prune_dumps(&dir);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = dir.join(format!("hang-{millis}.dmp"));
    let written = unsafe {
        let Ok(dbghelp) = LoadLibraryExW(w!("dbghelp.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            logutil::error("watchdog: dbghelp.dll did not load — no dump");
            return;
        };
        let Some(proc) = GetProcAddress(dbghelp, s!("MiniDumpWriteDump")) else {
            logutil::error("watchdog: MiniDumpWriteDump missing — no dump");
            return;
        };
        let write: MiniDumpWriteDump = std::mem::transmute(proc);
        let Ok(file) = std::fs::File::create(&path) else {
            logutil::error(&format!("watchdog: cannot create {}", path.display()));
            return;
        };
        let file_handle = HANDLE(file.as_raw_handle());
        let ok = write(
            process,
            pid,
            file_handle,
            DUMP_TYPE,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        );
        drop(file);
        ok.as_bool()
    };
    if written {
        logutil::info(&format!("watchdog: dump {}", path.display()));
    } else {
        let _ = std::fs::remove_file(&path);
        logutil::error("watchdog: MiniDumpWriteDump failed");
    }
}

/// Leaves room for one more: at most `DUMPS_KEPT - 1` older dumps stay.
fn prune_dumps(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dumps: Vec<std::path::PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("hang-") && n.ends_with(".dmp"))
        })
        .collect();
    // `hang-<ms>.dmp`: same width for centuries, so the name order is the time order.
    dumps.sort();
    while dumps.len() >= DUMPS_KEPT {
        let oldest = dumps.remove(0);
        let _ = std::fs::remove_file(oldest);
    }
}
