use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const APP_DIR_NAME: &str = "LiteShell";
const LOG_FILE_NAME: &str = "liteshell.log";

pub fn app_dir() -> PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| {
        std::env::temp_dir().into_os_string()
    });
    PathBuf::from(local).join(APP_DIR_NAME)
}

pub fn icon_cache_dir() -> PathBuf {
    app_dir().join("icon_cache")
}

pub fn init() {
    let dir = app_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::create_dir_all(icon_cache_dir());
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
    }));
}

pub fn info(message: &str) {
    write_line("INFO", message);
}

pub fn error(message: &str) {
    write_line("ERROR", message);
}

fn write_line(level: &str, message: &str) {
    let path = app_dir().join(LOG_FILE_NAME);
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
