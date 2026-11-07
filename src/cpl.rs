//! Control Panel hub: LiteShell pages + classic Win32 applets (`*.cpl`, `*.msc`, shell folders).
//!
//! No `control.exe /name Microsoft.*` rows: under sole-shell most of those only redirect to
//! `ms-settings:` and open nothing. Every row is either a LiteShell page (the UI opens it)
//! or a classic applet that works without the immersive shell. A `*.cpl` row never goes to
//! ShellExecute bare — `shell_ops::open_classic` runs it through `rundll32 Control_RunDLL`.

use crate::{loc, shell_ops};

/// What a hub row does when clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CplAction {
    OpenPersonalize,
    OpenDisplay,
    /// Personalize → Taskbar tab.
    OpenTaskbarSettings,
    /// LiteShell's thin Windows Update page (`windows_update.rs`).
    OpenWindowsUpdate,
    /// LiteShell's «Електроживлення» (`power_page.rs`) — `powercfg.cpl` is an Explorer page.
    OpenPower,
    /// LiteShell's «Пристрої та принтери» (`devices_page.rs`) — `shell:PrintersFolder` is one.
    OpenDevices,
    /// LiteShell's «Шрифти» (`fonts_page.rs`) — `shell:Fonts` is an Explorer folder page.
    OpenFonts,
    /// LiteShell's «Система» (`system_page.rs`) — what `ms-settings:about` shows.
    OpenSystem,
    /// LiteShell's «Облікові записи користувачів» (`users_page.rs`).
    OpenUsers,
    /// LiteShell's «Годинник і регіон» (`clock_page.rs`).
    OpenClock,
    /// LiteShell's «Програми за замовчуванням» (`defaults_page.rs`).
    OpenDefaults,
    /// LiteShell's «Безпека й обслуговування» (`security_page.rs`).
    OpenSecurity,
    Classic {
        file: &'static str,
        params: Option<&'static str>,
        /// Launches a thin `explorer.exe` folder window (needs `after_thin_explorer_launch`).
        thin_explorer: bool,
    },
}

/// A request `dispatch` hands back to the UI (`cpl` never calls into `ui`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CplUiRequest {
    OpenPersonalize,
    OpenDisplay,
    OpenTaskbarSettings,
    OpenWindowsUpdate,
    OpenPower,
    OpenDevices,
    OpenFonts,
    OpenSystem,
    OpenUsers,
    OpenClock,
    OpenDefaults,
    OpenSecurity,
    ShowUnavailable { title: &'static str, body: &'static str },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CplDispatchResult {
    /// A classic applet was started.
    Launched,
    NeedsUi(CplUiRequest),
}

#[derive(Clone, Copy, Debug)]
pub struct CplItem {
    /// Stable id (the former canonical name); not passed to `control.exe` anymore. The
    /// user's hub layout (`cpl_layout.rs`) keys rows by it.
    pub canonical: &'static str,
    /// English title / category key. Display text: [`CplItem::title`], [`CplItem::category`].
    pub title: &'static str,
    pub category: &'static str,
    title_uk: &'static str,
    action: CplAction,
}

impl CplItem {
    pub fn title(&self) -> &'static str {
        self.title_for(loc::is_ukrainian())
    }

    pub fn category(&self) -> &'static str {
        category_for(self.category, loc::is_ukrainian())
    }

    pub fn action(&self) -> CplAction {
        self.action
    }

    fn title_for(&self, uk: bool) -> &'static str {
        if uk { self.title_uk } else { self.title }
    }
}

const HARDWARE: &str = "Hardware";
const APPEARANCE: &str = "Appearance";
const NETWORK: &str = "Network";
const CLOCK: &str = "Clock and Region";
const ACCOUNTS: &str = "Accounts";
const PROGRAMS: &str = "Programs";
const SYSTEM: &str = "System";
const UPDATE: &str = "Update";
const ACCESSIBILITY: &str = "Accessibility";
const TOOLS: &str = "Windows Tools";

fn category_for(key: &'static str, uk: bool) -> &'static str {
    if !uk {
        return key;
    }
    match key {
        HARDWARE => "Обладнання",
        APPEARANCE => "Оформлення",
        NETWORK => "Мережа",
        CLOCK => "Годинник і регіон",
        ACCOUNTS => "Облікові записи",
        PROGRAMS => "Програми",
        SYSTEM => "Система",
        UPDATE => "Оновлення",
        ACCESSIBILITY => "Спеціальні можливості",
        TOOLS => "Інструменти Windows",
        other => other,
    }
}

const fn item(
    canonical: &'static str,
    title_uk: &'static str,
    title: &'static str,
    category: &'static str,
    action: CplAction,
) -> CplItem {
    CplItem { canonical, title, category, title_uk, action }
}

const fn classic(file: &'static str) -> CplAction {
    CplAction::Classic { file, params: None, thin_explorer: false }
}

const fn classic_args(file: &'static str, params: &'static str) -> CplAction {
    CplAction::Classic { file, params: Some(params), thin_explorer: false }
}

/// Shell folder in a thin `explorer.exe` window.
type HubOpener = Box<dyn Fn() + Send + Sync>;
static HUB_OPENER: std::sync::OnceLock<HubOpener> = std::sync::OnceLock::new();

/// The UI's way to show the hub (all Control Panel items).
pub fn set_hub_opener(opener: impl Fn() + Send + Sync + 'static) {
    let _ = HUB_OPENER.set(Box::new(opener));
}

/// Show the hub; `false` when the UI is not up.
pub fn open_hub() -> bool {
    match HUB_OPENER.get() {
        Some(open) => {
            open();
            true
        }
        None => false,
    }
}

pub const ITEMS: &[CplItem] = &[
    item("Microsoft.Sound", "Звук", "Sound", HARDWARE, classic("mmsys.cpl")),
    item("Microsoft.PowerOptions", "Електроживлення", "Power Options", HARDWARE, CplAction::OpenPower),
    item(
        "Microsoft.Keyboard",
        "Клавіатура",
        "Keyboard",
        HARDWARE,
        classic_args("main.cpl", "@1"),
    ),
    item("Microsoft.Mouse", "Миша", "Mouse", HARDWARE, classic("main.cpl")),
    item("Microsoft.DeviceManager", "Диспетчер пристроїв", "Device Manager", HARDWARE, classic("devmgmt.msc")),
    item("Microsoft.GameControllers", "Ігрові контролери", "Game Controllers", HARDWARE, classic("joy.cpl")),
    item("Microsoft.PhoneAndModem", "Телефон і модем", "Phone and Modem", HARDWARE, classic("telephon.cpl")),
    item(
        "Microsoft.DevicesAndPrinters",
        "Пристрої та принтери",
        "Devices and Printers",
        HARDWARE,
        CplAction::OpenDevices,
    ),
    item("Microsoft.Personalization", "Персоналізація", "Personalization", APPEARANCE, CplAction::OpenPersonalize),
    item("Microsoft.Display", "Дисплей", "Display", APPEARANCE, CplAction::OpenDisplay),
    item("Microsoft.Taskbar", "Панель завдань", "Taskbar", APPEARANCE, CplAction::OpenTaskbarSettings),
    item("Microsoft.Fonts", "Шрифти", "Fonts", APPEARANCE, CplAction::OpenFonts),
    item("Microsoft.ColorManagement", "Керування кольором", "Color Management", APPEARANCE, classic("colorcpl.exe")),
    item(
        "Microsoft.NetworkAndSharingCenter",
        "Мережеві підключення",
        "Network Connections",
        NETWORK,
        classic("ncpa.cpl"),
    ),
    item("Microsoft.InternetOptions", "Властивості браузера", "Internet Options", NETWORK, classic("inetcpl.cpl")),
    item("Microsoft.WindowsFirewall", "Брандмауер Windows", "Windows Firewall", NETWORK, classic("firewall.cpl")),
    item("Microsoft.ActionCenter", "Безпека й обслуговування", "Security and Maintenance", SYSTEM, CplAction::OpenSecurity),
    item("Microsoft.DefaultPrograms", "Програми за замовчуванням", "Default Programs", PROGRAMS, CplAction::OpenDefaults),
    item("Microsoft.RemoteDesktop", "Підключення до віддаленого робочого стола", "Remote Desktop Connection", NETWORK, classic("mstsc.exe")),
    item("Microsoft.DateAndTime", "Дата й час", "Date and Time", CLOCK, CplAction::OpenClock),
    item("Microsoft.RegionAndLanguage", "Регіон", "Region", CLOCK, CplAction::OpenClock),
    item("Microsoft.UserAccounts", "Облікові записи користувачів", "User Accounts", ACCOUNTS, CplAction::OpenUsers),
    item(
        "Microsoft.CredentialManager",
        "Диспетчер облікових даних",
        "Credential Manager",
        ACCOUNTS,
        classic_args("rundll32.exe", "keymgr.dll,KRShowKeyMgr"),
    ),
    item("Microsoft.ProgramsAndFeatures", "Програми та компоненти", "Programs and Features", PROGRAMS, classic("appwiz.cpl")),
    item("Microsoft.WindowsFeatures", "Компоненти Windows", "Windows Features", PROGRAMS, classic("optionalfeatures.exe")),
    // Default Programs / computerdefaults.exe only opens Settings on Win11 sole-shell — omitted.
    item("Microsoft.System", "Система", "System", SYSTEM, CplAction::OpenSystem),
    item("Microsoft.SystemRestore", "Відновлення системи", "System Restore", SYSTEM, classic("rstrui.exe")),
    item("Microsoft.RecoveryDrive", "Диск відновлення", "Recovery Drive", SYSTEM, classic("RecoveryDrive.exe")),
    item(
        "Microsoft.IndexingOptions",
        "Параметри індексування",
        "Indexing Options",
        SYSTEM,
        classic_args("rundll32.exe", "shell32.dll,Control_RunDLL srchadmin.dll"),
    ),
    // Administrative Tools as its own consoles — the shell folder only opened Explorer.
    item("Microsoft.EventViewer", "Перегляд подій", "Event Viewer", SYSTEM, classic("eventvwr.msc")),
    item("Microsoft.Services", "Служби", "Services", SYSTEM, classic("services.msc")),
    item(
        "Microsoft.ComputerManagement",
        "Керування комп'ютером",
        "Computer Management",
        SYSTEM,
        classic("compmgmt.msc"),
    ),
    // Windows Tools (the folder was an Explorer page): each its own program or console.
    item("Microsoft.DiskCleanup", "Очищення диска", "Disk Cleanup", TOOLS, classic("cleanmgr.exe")),
    item("Microsoft.Defrag", "Дефрагментація й оптимізація дисків", "Defragment and Optimize Drives", TOOLS, classic("dfrgui.exe")),
    item("Microsoft.DiskManagement", "Керування дисками", "Disk Management", TOOLS, classic("diskmgmt.msc")),
    item("Microsoft.ResourceMonitor", "Монітор ресурсів", "Resource Monitor", TOOLS, classic("resmon.exe")),
    item("Microsoft.PerformanceMonitor", "Системний монітор", "Performance Monitor", TOOLS, classic("perfmon.msc")),
    item("Microsoft.TaskScheduler", "Планувальник завдань", "Task Scheduler", TOOLS, classic("taskschd.msc")),
    item("Microsoft.SystemConfiguration", "Конфігурація системи", "System Configuration", TOOLS, classic("msconfig.exe")),
    item("Microsoft.SystemInformation", "Відомості про систему", "System Information", TOOLS, classic("msinfo32.exe")),
    item("Microsoft.RegistryEditor", "Редактор реєстру", "Registry Editor", TOOLS, classic("regedit.exe")),
    item("Microsoft.LocalSecurityPolicy", "Локальна політика безпеки", "Local Security Policy", TOOLS, classic("secpol.msc")),
    item("Microsoft.GroupPolicy", "Редактор локальної групової політики", "Local Group Policy Editor", TOOLS, classic("gpedit.msc")),
    item("Microsoft.LocalUsers", "Локальні користувачі та групи", "Local Users and Groups", TOOLS, classic("lusrmgr.msc")),
    item("Microsoft.Certificates", "Сертифікати", "Certificates", TOOLS, classic("certmgr.msc")),
    item("Microsoft.SharedFolders", "Спільні теки", "Shared Folders", TOOLS, classic("fsmgmt.msc")),
    item("Microsoft.ODBC", "Джерела даних ODBC", "ODBC Data Sources", TOOLS, classic("odbcad32.exe")),
    item("Microsoft.MemoryDiagnostic", "Діагностика пам'яті Windows", "Windows Memory Diagnostic", TOOLS, classic("MdSched.exe")),
    item("Microsoft.ComponentServices", "Служби компонентів", "Component Services", TOOLS, classic("comexp.msc")),
    item("Microsoft.PrintManagement", "Керування друком", "Print Management", TOOLS, classic("printmanagement.msc")),
    item("Microsoft.iSCSIInitiator", "Ініціатор iSCSI", "iSCSI Initiator", TOOLS, classic("iscsicpl.exe")),
    item("Microsoft.DirectXDiag", "Засіб діагностики DirectX", "DirectX Diagnostic Tool", TOOLS, classic("dxdiag.exe")),
    item("Microsoft.CharacterMap", "Таблиця символів", "Character Map", TOOLS, classic("charmap.exe")),
    item("Microsoft.Magnifier", "Екранна лупа", "Magnifier", ACCESSIBILITY, classic("magnify.exe")),
    item("Microsoft.OnScreenKeyboard", "Екранна клавіатура", "On-Screen Keyboard", ACCESSIBILITY, classic("osk.exe")),
    item("Microsoft.Narrator", "Екранний диктор", "Narrator", ACCESSIBILITY, classic("Narrator.exe")),
    item(
        "Microsoft.WindowsUpdate",
        "Оновлення Windows",
        "Windows Update",
        UPDATE,
        CplAction::OpenWindowsUpdate,
    ),
];

pub fn items() -> &'static [CplItem] {
    ITEMS
}

/// Localized category names, unique, in `ITEMS` order.
pub fn categories() -> Vec<&'static str> {
    categories_for(loc::is_ukrainian())
}

fn categories_for(uk: bool) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for item in ITEMS {
        let name = category_for(item.category, uk);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Second classic route for applets whose first one may be missing on this edition.
fn classic_fallback(file: &str, params: Option<&str>) -> Option<(&'static str, Option<&'static str>)> {
    let _ = params;
    Some(match file {
        "firewall.cpl" => ("wf.msc", None),
        _ => return None,
    })
}

fn unavailable() -> CplDispatchResult {
    CplDispatchResult::NeedsUi(CplUiRequest::ShowUnavailable {
        title: loc::t("Недоступно", "Unavailable"),
        body: loc::t(
            "Цей розділ не вдалося відкрити: у режимі єдиної оболонки для нього немає класичного аплету.",
            "This page could not be opened: there is no classic applet for it in sole-shell mode.",
        ),
    })
}

/// Run a hub action. Classic applets are launched here; LiteShell pages and the
/// "unavailable" info box (applet failed to start) come back as
/// [`CplDispatchResult::NeedsUi`] for the UI to handle.
pub fn dispatch(action: CplAction) -> CplDispatchResult {
    match action {
        CplAction::OpenPersonalize => CplDispatchResult::NeedsUi(CplUiRequest::OpenPersonalize),
        CplAction::OpenDisplay => CplDispatchResult::NeedsUi(CplUiRequest::OpenDisplay),
        CplAction::OpenTaskbarSettings => CplDispatchResult::NeedsUi(CplUiRequest::OpenTaskbarSettings),
        CplAction::OpenWindowsUpdate => CplDispatchResult::NeedsUi(CplUiRequest::OpenWindowsUpdate),
        CplAction::OpenPower => CplDispatchResult::NeedsUi(CplUiRequest::OpenPower),
        CplAction::OpenDevices => CplDispatchResult::NeedsUi(CplUiRequest::OpenDevices),
        CplAction::OpenFonts => CplDispatchResult::NeedsUi(CplUiRequest::OpenFonts),
        CplAction::OpenSystem => CplDispatchResult::NeedsUi(CplUiRequest::OpenSystem),
        CplAction::OpenUsers => CplDispatchResult::NeedsUi(CplUiRequest::OpenUsers),
        CplAction::OpenClock => CplDispatchResult::NeedsUi(CplUiRequest::OpenClock),
        CplAction::OpenDefaults => CplDispatchResult::NeedsUi(CplUiRequest::OpenDefaults),
        CplAction::OpenSecurity => CplDispatchResult::NeedsUi(CplUiRequest::OpenSecurity),
        CplAction::Classic { file, params, thin_explorer } => {
            let launched = shell_ops::open_classic(file, params, thin_explorer)
                || classic_fallback(file, params)
                    .is_some_and(|(file, params)| shell_ops::open_classic(file, params, false));
            if !launched {
                return unavailable();
            }
            CplDispatchResult::Launched
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(id: &str) -> Option<&'static CplItem> {
        ITEMS.iter().find(|i| i.canonical == id)
    }

    fn action_of(id: &str) -> CplAction {
        find(id).unwrap_or_else(|| panic!("missing {id}")).action()
    }

    fn classic_file(id: &str) -> &'static str {
        match action_of(id) {
            CplAction::Classic { file, .. } => file,
            other => panic!("{id}: expected Classic, got {other:?}"),
        }
    }

    #[test]
    fn pruned_items_absent() {
        for id in [
            "Microsoft.FolderOptions",
            "Microsoft.SyncCenter",
            "Microsoft.WorkFolders",
            "Microsoft.BitLockerDriveEncryption",
            "Microsoft.BackupAndRestore",
            "Microsoft.Recovery",
            "Microsoft.Troubleshooting",
            "Microsoft.StorageSpaces",
            "Microsoft.EaseOfAccessCenter",
            "Microsoft.SpeechRecognition",
            "Microsoft.WindowsDefender",
            "Microsoft.NotificationAreaIcons",
            "Microsoft.AutoPlay",
            "Microsoft.AdministrativeTools",
        ] {
            assert!(find(id).is_none(), "{id} should be pruned");
        }
    }

    #[test]
    fn no_control_exe_rows() {
        for item in ITEMS {
            if let CplAction::Classic { file, .. } = item.action() {
                assert_ne!(file, "control.exe", "{}", item.canonical);
            }
        }
    }

    #[test]
    fn liteshell_links() {
        assert_eq!(action_of("Microsoft.Personalization"), CplAction::OpenPersonalize);
        assert_eq!(action_of("Microsoft.Display"), CplAction::OpenDisplay);
        assert_eq!(action_of("Microsoft.Taskbar"), CplAction::OpenTaskbarSettings);
        assert_eq!(action_of("Microsoft.WindowsUpdate"), CplAction::OpenWindowsUpdate);
        assert_eq!(action_of("Microsoft.PowerOptions"), CplAction::OpenPower);
        assert_eq!(action_of("Microsoft.DevicesAndPrinters"), CplAction::OpenDevices);
        assert_eq!(action_of("Microsoft.Fonts"), CplAction::OpenFonts);
    }

    #[test]
    fn classic_routes() {
        assert_eq!(classic_file("Microsoft.Sound"), "mmsys.cpl");
        assert_eq!(classic_file("Microsoft.NetworkAndSharingCenter"), "ncpa.cpl");
        assert_eq!(classic_file("Microsoft.WindowsFirewall"), "firewall.cpl");
        assert_eq!(classic_file("Microsoft.DeviceManager"), "devmgmt.msc");
        assert_eq!(action_of("Microsoft.System"), CplAction::OpenSystem);
        assert_eq!(classic_fallback("firewall.cpl", None), Some(("wf.msc", None)));
        assert_eq!(classic_fallback("mmsys.cpl", None), None);
    }

    #[test]
    fn applet_rows_are_bare_cpl_for_rundll32() {
        for (id, file, params) in [
            ("Microsoft.Sound", "mmsys.cpl", None),
            ("Microsoft.Keyboard", "main.cpl", Some("@1")),
            ("Microsoft.Mouse", "main.cpl", None),
            ("Microsoft.NetworkAndSharingCenter", "ncpa.cpl", None),
            ("Microsoft.InternetOptions", "inetcpl.cpl", None),
            ("Microsoft.WindowsFirewall", "firewall.cpl", None),
            ("Microsoft.ProgramsAndFeatures", "appwiz.cpl", None),
        ] {
            assert_eq!(action_of(id), CplAction::Classic { file, params, thin_explorer: false }, "{id}");
        }
        assert_eq!(action_of("Microsoft.DefaultPrograms"), CplAction::OpenDefaults);
        assert_eq!(action_of("Microsoft.ActionCenter"), CplAction::OpenSecurity);
        assert_eq!(action_of("Microsoft.DateAndTime"), CplAction::OpenClock);
        assert_eq!(action_of("Microsoft.UserAccounts"), CplAction::OpenUsers);
        assert_eq!(
            action_of("Microsoft.CredentialManager"),
            CplAction::Classic {
                file: "rundll32.exe",
                params: Some("keymgr.dll,KRShowKeyMgr"),
                thin_explorer: false
            }
        );
        assert_eq!(classic_fallback("appwiz.cpl", None), None);
    }

    #[test]
    fn admin_rows_are_consoles_not_explorer() {
        assert_eq!(classic_file("Microsoft.EventViewer"), "eventvwr.msc");
        assert_eq!(classic_file("Microsoft.Services"), "services.msc");
        assert_eq!(classic_file("Microsoft.ComputerManagement"), "compmgmt.msc");
        for item in ITEMS {
            if let CplAction::Classic { params: Some(params), .. } = item.action() {
                assert!(!params.contains("Administrative"), "{}", item.canonical);
            }
        }
    }

    #[test]
    fn no_item_needs_a_thin_explorer() {
        // The shell folder pages (printers, fonts, …) are LiteShell's own now.
        for item in ITEMS {
            assert!(!matches!(item.action(), CplAction::Classic { thin_explorer: true, .. }), "{}", item.canonical);
        }
    }

    #[test]
    fn ids_unique() {
        for (n, item) in ITEMS.iter().enumerate() {
            assert!(ITEMS[..n].iter().all(|i| i.canonical != item.canonical), "{}", item.canonical);
        }
    }

    #[test]
    fn categories_nonempty_and_stable() {
        assert!(!categories().is_empty());
        let en = categories_for(false);
        assert_eq!(en.first(), Some(&"Hardware"));
        assert_eq!(en.len(), categories_for(true).len());
        // Every category has at least one row under its localized name.
        for category in categories() {
            assert!(ITEMS.iter().any(|i| i.category() == category), "{category}");
        }
    }

    #[test]
    fn titles_and_categories_switch_with_locale() {
        let network = find("Microsoft.NetworkAndSharingCenter").unwrap();
        assert_eq!(network.title_for(true), "Мережеві підключення");
        assert_eq!(network.title_for(false), "Network Connections");
        assert_eq!(category_for(HARDWARE, true), "Обладнання");
        assert_eq!(category_for(HARDWARE, false), "Hardware");
        for item in ITEMS {
            assert_ne!(item.title_for(true), item.title_for(false), "{}", item.canonical);
            assert_ne!(category_for(item.category, true), item.category, "{}", item.canonical);
        }
    }

    #[test]
    fn dispatch_hands_liteshell_pages_to_ui() {
        assert_eq!(
            dispatch(CplAction::OpenPersonalize),
            CplDispatchResult::NeedsUi(CplUiRequest::OpenPersonalize)
        );
        assert_eq!(dispatch(CplAction::OpenDisplay), CplDispatchResult::NeedsUi(CplUiRequest::OpenDisplay));
        assert_eq!(
            dispatch(CplAction::OpenTaskbarSettings),
            CplDispatchResult::NeedsUi(CplUiRequest::OpenTaskbarSettings)
        );
        assert_eq!(
            dispatch(CplAction::OpenWindowsUpdate),
            CplDispatchResult::NeedsUi(CplUiRequest::OpenWindowsUpdate)
        );
        assert!(matches!(unavailable(), CplDispatchResult::NeedsUi(CplUiRequest::ShowUnavailable { .. })));
    }
}
