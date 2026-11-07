//! Win+X style menu (ПКМ по Start).

use crate::loc;
use crate::taskbar;

#[derive(Clone, Copy, Debug)]
pub struct WinXItem {
    pub id: &'static str,
    pub uk: &'static str,
    pub en: &'static str,
    pub separator_before: bool,
}

pub const ITEMS: &[WinXItem] = &[
    WinXItem { id: "apps", uk: "Інстальовані програми", en: "Installed apps", separator_before: false },
    WinXItem { id: "powercfg", uk: "Параметри вимкнення", en: "Power options", separator_before: false },
    WinXItem { id: "eventvwr", uk: "Перегляд подій", en: "Event Viewer", separator_before: false },
    WinXItem { id: "system", uk: "Система", en: "System", separator_before: false },
    WinXItem { id: "devmgmt", uk: "Диспетчер пристроїв", en: "Device Manager", separator_before: false },
    WinXItem { id: "ncpa", uk: "Мережеві підключення", en: "Network connections", separator_before: false },
    WinXItem { id: "diskmgmt", uk: "Керування дисками", en: "Disk Management", separator_before: false },
    WinXItem { id: "compmgmt", uk: "Керування комп'ютером", en: "Computer Management", separator_before: false },
    WinXItem { id: "terminal", uk: "Термінал", en: "Terminal", separator_before: false },
    WinXItem { id: "terminal_admin", uk: "Термінал (Адміністратор)", en: "Terminal (Admin)", separator_before: false },
    WinXItem { id: "taskmgr", uk: "Диспетчер завдань", en: "Task Manager", separator_before: true },
    WinXItem { id: "settings", uk: "Налаштування", en: "Settings", separator_before: false },
    WinXItem { id: "explorer", uk: "Файловий провідник", en: "File Explorer", separator_before: false },
    WinXItem { id: "search", uk: "Пошук", en: "Search", separator_before: false },
    WinXItem { id: "run", uk: "Запуск", en: "Run", separator_before: false },
    WinXItem { id: "shutdown", uk: "Завершити роботу або вийти", en: "Shut down or sign out", separator_before: true },
    WinXItem { id: "desktop", uk: "Робочий стіл", en: "Desktop", separator_before: false },
];

pub fn label(item: &WinXItem) -> &'static str {
    loc::t(item.uk, item.en)
}

pub fn launch(id: &str) {
    match id {
        "apps" => taskbar::open_uri("ms-settings:appsfeatures"),
        "powercfg" => {
            crate::shell_ops::open_classic("powercfg.cpl", None, false);
        }
        "eventvwr" => taskbar::open_uri("eventvwr.msc"),
        "system" => crate::shell_ops::open_system_settings(),
        "devmgmt" => taskbar::open_uri("devmgmt.msc"),
        "ncpa" => {
            crate::shell_ops::open_classic("ncpa.cpl", None, false);
        }
        "diskmgmt" => taskbar::open_uri("diskmgmt.msc"),
        "compmgmt" => taskbar::open_uri("compmgmt.msc"),
        "terminal" => {
            taskbar::open_uri("wt.exe");
        }
        "terminal_admin" => taskbar::runas("wt.exe"),
        "taskmgr" => taskbar::open_uri("taskmgr"),
        "settings" => crate::shell_ops::open_settings_home(),
        "explorer" => taskbar::open_uri("explorer"),
        "search" => taskbar::open_uri("ms-search:"),
        "run" => crate::hotkey::open_run(),
        // As Windows' own menu: hybrid with fast startup on (`power_page`).
        "shutdown_s" => crate::power_page::shutdown(),
        "sleep" => crate::power_page::sleep(),
        "hibernate" => crate::power_page::hibernate(),
        "shutdown_r" => taskbar::open_cmd("shutdown.exe", "/r /t 0"),
        "shutdown_l" => taskbar::open_cmd("shutdown.exe", "/l"),
        "desktop" => taskbar::toggle_desktop(),
        _ => {}
    }
}
