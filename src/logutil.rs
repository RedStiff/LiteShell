use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const APP_DIR_NAME: &str = "LiteShell";
/// `liteshell.log`; the Files host (`--files`) writes `files.log` (`init_named`).
static LOG_FILE_NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

fn log_file_name() -> &'static str {
    LOG_FILE_NAME.get().copied().unwrap_or("liteshell.log")
}

pub fn app_dir() -> PathBuf {
    let local = crate::known_folders::local_app_data().unwrap_or_else(std::env::temp_dir);
    local.join(APP_DIR_NAME)
}

pub fn icon_cache_dir() -> PathBuf {
    app_dir().join("icon_cache")
}

/// A log past this size is moved to `liteshell.old.log` at start (one old copy kept).
const LOG_ROTATE_BYTES: u64 = 8 * 1024 * 1024;

/// A helper process with its own log file (before `init`).
pub fn init_named(name: &'static str) {
    let _ = LOG_FILE_NAME.set(name);
    init();
}

pub fn init() {
    let dir = app_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::create_dir_all(icon_cache_dir());
    let log = dir.join(log_file_name());
    if fs::metadata(&log).is_ok_and(|meta| meta.len() > LOG_ROTATE_BYTES) {
        let _ = fs::rename(&log, log.with_extension("old.log"));
    }
    install_panic_hook();
    info("LiteShell starting");
}

pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(message) = info.payload().downcast_ref::<&str>() {
            (*message).to_string()
        } else if let Some(message) = info.payload().downcast_ref::<String>() {
            message.clone()
        } else {
            "Box<dyn Any>".to_string()
        };
        error(&format!("panic at {location}: {payload}"));
        error(&format!("panic backtrace:
{}", std::backtrace::Backtrace::force_capture()));
    }));
    install_crash_logger();
}

/// Hardware faults (access violation, stack overflow, a fault inside a window procedure)
/// kill the process without a panic: the first sight of one is logged with where it was
/// and the stack, before Windows ends the process.
fn install_crash_logger() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};
    static LOGGING: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
        const CONTINUE_SEARCH: i32 = 0;
        let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
        let Some(record) = record else {
            return CONTINUE_SEARCH;
        };
        let code = record.ExceptionCode.0 as u32;
        // Faults only — not the exceptions programs throw and catch (C++, RPC, debug output).
        let fatal = matches!(
            code,
            0xC000_0005 // access violation
                | 0xC000_00FD // stack overflow
                | 0xC000_001D // illegal instruction
                | 0xC000_0094 // integer divide by zero
                | 0xC000_0409 // fail fast
                | 0xC000_041D // fault in a user callback
                | 0xC000_0374 // heap corruption
        );
        if !fatal || LOGGING.swap(true, Ordering::SeqCst) {
            return CONTINUE_SEARCH;
        }
        let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }
            .map(|h| h.0 as usize)
            .unwrap_or(0);
        let at = record.ExceptionAddress as usize;
        let detail = if code == 0xC000_0005 && record.NumberParameters >= 2 {
            let kind = match record.ExceptionInformation[0] { 0 => "read", 1 => "write", 8 => "execute", _ => "?" };
            format!(" ({kind} of {:#x})", record.ExceptionInformation[1])
        } else {
            String::new()
        };
        error(&format!(
            "crash: exception {code:#010x}{detail} at {at:#x} (exe+{:#x})",
            at.wrapping_sub(module)
        ));
        // A stack overflow has no stack left for this.
        if code != 0xC000_00FD {
            error(&format!("crash backtrace:
{}", std::backtrace::Backtrace::force_capture()));
        }
        LOGGING.store(false, Ordering::SeqCst);
        CONTINUE_SEARCH
    }
    unsafe {
        let _ = AddVectoredExceptionHandler(1, Some(handler));
    }
}

pub fn info(message: &str) {
    write_line("INFO", message);
}

pub fn error(message: &str) {
    write_line("ERROR", message);
}

/// Log without touching the disk on this thread — a writer thread does it (the keyboard
/// hook thread: file I/O there made Windows drop the hook, `LowLevelHooksTimeout`). The
/// time stamp is taken here, so the line keeps its moment.
pub fn info_async(message: String) {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};
    static WRITER: OnceLock<Mutex<Sender<String>>> = OnceLock::new();
    let line = format!("{} [INFO] {message}", unix_millis());
    let writer = WRITER.get_or_init(|| {
        let (tx, rx) = channel::<String>();
        let _ = std::thread::Builder::new()
            .name("liteshell-log".into())
            .spawn(move || {
                let path = app_dir().join(log_file_name());
                for line in rx {
                    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
                        let _ = writeln!(file, "{line}");
                    }
                }
            });
        Mutex::new(tx)
    });
    if let Ok(tx) = writer.lock() {
        let _ = tx.send(line);
    }
}

fn write_line(level: &str, message: &str) {
    let path = app_dir().join(log_file_name());
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{} [{level}] {message}", unix_millis());
    }
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}
