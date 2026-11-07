//! «Служби й фонова робота» — the background work that costs a weak PC most and that a home
//! user rarely needs: telemetry (DiagTrack, WAP push, its scheduled tasks, policies), Delivery
//! Optimization's peer upload (a policy — the service itself is protected and Windows Update
//! and the Store need it), and services like Maps, Retail Demo, Fax, Insider, link tracking;
//! optional ones with a stated cost (SysMain, the search indexer, error reporting, Xbox,
//! the print spooler).
//!
//! Every row names what stops working. Changes run in `liteshell.exe --svc-admin` (UAC) by
//! row id only — the helper takes no service name from the command line. A service's start
//! type before the first change is journaled (`HKLM\SOFTWARE\LiteShell\ServicesJournal`):
//! «Повернути» puts back exactly that; tasks are enabled again, policy values removed.

use windows::core::PCWSTR;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS};
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceConfig2W,
    QueryServiceConfigW, QueryServiceStatus, QUERY_SERVICE_CONFIGW, SC_MANAGER_CONNECT, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
    SERVICE_CONFIG_DELAYED_AUTO_START_INFO, SERVICE_CONTROL_STOP, SERVICE_DELAYED_AUTO_START_INFO, SERVICE_DEMAND_START, SERVICE_DISABLED,
    SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_TYPE, SERVICE_STATUS,
    SERVICE_STOP,
};

use crate::{loc, logutil, sysutil};

/// What a row changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A service, set to `Disabled` (or `Manual` where `manual`).
    Service { name: &'static str, manual: bool },
    /// A scheduled task (full path), disabled.
    Task(&'static str),
    /// `HKLM` policy DWORD.
    Policy { key: &'static str, name: &'static str, value: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Nothing a home user notices: «Застосувати рекомендоване».
    Safe,
    /// A stated cost: by hand only.
    Optional,
}

#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: &'static str,
    pub group: (&'static str, &'static str),
    pub title: (&'static str, &'static str),
    /// What it does and what turning it off costs.
    pub note: (&'static str, &'static str),
    pub tier: Tier,
    pub targets: &'static [Target],
}

impl Item {
    pub fn title(&self) -> &'static str {
        loc::t(self.title.0, self.title.1)
    }
    pub fn note(&self) -> &'static str {
        loc::t(self.note.0, self.note.1)
    }
    pub fn group(&self) -> &'static str {
        loc::t(self.group.0, self.group.1)
    }
}

const TELEMETRY: (&str, &str) = ("Телеметрія і збір даних", "Telemetry and data collection");
const UPDATES: (&str, &str) = ("Оновлення", "Updates");
const BACKGROUND: (&str, &str) = ("Фонові служби", "Background services");
const OPTIONAL: (&str, &str) = ("За бажанням — з помітною ціною", "Optional — with a cost");

const DC: &str = r"SOFTWARE\Policies\Microsoft\Windows\DataCollection";

pub const ITEMS: &[Item] = &[
    Item {
        id: "diagtrack",
        group: TELEMETRY,
        title: ("Телеметрія (DiagTrack)", "Telemetry (DiagTrack)"),
        note: (
            "«Функціональні можливості для підключених користувачів і телеметрія»: постійно збирає й відправляє діагностику. Windows без неї працює так само.",
            "«Connected User Experiences and Telemetry»: collects and uploads diagnostics all the time. Windows works the same without it.",
        ),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "DiagTrack", manual: false }],
    },
    Item {
        id: "wappush",
        group: TELEMETRY,
        title: ("Маршрутизація push-повідомлень WAP", "WAP Push Message Routing"),
        note: (
            "dmwappushservice — канал телеметрії та керування пристроями (MDM). Для домашнього ПК не потрібен; керованим організацією ПК — потрібен.",
            "dmwappushservice — a telemetry and device-management (MDM) channel. Not needed at home; needed on organisation-managed PCs.",
        ),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "dmwappushservice", manual: false }],
    },
    Item {
        id: "telemetry-tasks",
        group: TELEMETRY,
        title: ("Завдання збору даних у Планувальнику", "Data-collection scheduled tasks"),
        note: (
            "Оцінювач сумісності, програма покращення (CEIP), збір даних про диски й відгуки: щодня сканують систему й диск у фоні.",
            "The compatibility appraiser, CEIP, disk data collection and feedback: scan the system and disk in the background every day.",
        ),
        tier: Tier::Safe,
        targets: &[
            Target::Task(r"\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser"),
            Target::Task(r"\Microsoft\Windows\Application Experience\ProgramDataUpdater"),
            Target::Task(r"\Microsoft\Windows\Application Experience\Microsoft Compatibility Appraiser Exp"),
            Target::Task(r"\Microsoft\Windows\Application Experience\MareBackup"),
            Target::Task(r"\Microsoft\Windows\Customer Experience Improvement Program\Consolidator"),
            Target::Task(r"\Microsoft\Windows\Customer Experience Improvement Program\UsbCeip"),
            Target::Task(r"\Microsoft\Windows\DiskDiagnostic\Microsoft-Windows-DiskDiagnosticDataCollector"),
            Target::Task(r"\Microsoft\Windows\Feedback\Siuf\DmClient"),
            Target::Task(r"\Microsoft\Windows\Feedback\Siuf\DmClientOnScenarioDownload"),
        ],
    },
    Item {
        id: "telemetry-policies",
        group: TELEMETRY,
        title: ("Політики: мінімум даних, без реклами й «порад»", "Policies: least data, no ads or «tips»"),
        note: (
            "Лише обов'язкові діагностичні дані, без запитів відгуків, рекламного ідентифікатора, історії дій і самовстановлення «рекомендованих» програм (ігри в меню «Пуск»).",
            "Required diagnostic data only, no feedback prompts, advertising ID, activity history or self-installing «suggested» apps (games in Start).",
        ),
        tier: Tier::Safe,
        targets: &[
            Target::Policy { key: DC, name: "AllowTelemetry", value: 1 },
            Target::Policy { key: DC, name: "DoNotShowFeedbackNotifications", value: 1 },
            Target::Policy { key: r"SOFTWARE\Policies\Microsoft\Windows\AdvertisingInfo", name: "DisabledByGroupPolicy", value: 1 },
            Target::Policy { key: r"SOFTWARE\Policies\Microsoft\Windows\System", name: "EnableActivityFeed", value: 0 },
            Target::Policy { key: r"SOFTWARE\Policies\Microsoft\Windows\System", name: "PublishUserActivities", value: 0 },
            Target::Policy { key: r"SOFTWARE\Policies\Microsoft\Windows\CloudContent", name: "DisableWindowsConsumerFeatures", value: 1 },
        ],
    },
    Item {
        id: "delivery",
        group: UPDATES,
        title: ("Оптимізація доставки: без роздачі іншим ПК", "Delivery Optimization: no sharing with other PCs"),
        note: (
            "Оновлення й програми Store качаються лише з серверів Microsoft — без вивантаження ваших файлів іншим ПК в інтернеті (навантаження на мережу й диск). Саму службу Windows захищає: без неї не працюють оновлення й Store.",
            "Updates and Store apps download from Microsoft only — no uploading your copies to other PCs on the internet (network and disk load). Windows protects the service itself: updates and the Store need it.",
        ),
        tier: Tier::Safe,
        targets: &[Target::Policy { key: r"SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization", name: "DODownloadMode", value: 0 }],
    },
    Item {
        id: "maps",
        group: BACKGROUND,
        title: ("Диспетчер завантажених карт", "Downloaded Maps Manager"),
        note: ("MapsBroker — офлайн-карти застосунку «Карти». Без нього карти завантажуються з мережі.", "MapsBroker — offline maps of the Maps app. Without it maps load from the network."),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "MapsBroker", manual: false }],
    },
    Item {
        id: "retaildemo",
        group: BACKGROUND,
        title: ("Демонстрація в магазині", "Retail Demo"),
        note: ("RetailDemo — демо-режим вітрини магазину.", "RetailDemo — the shop-window demo mode."),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "RetailDemo", manual: false }],
    },
    Item {
        id: "fax",
        group: BACKGROUND,
        title: ("Факс", "Fax"),
        note: ("Надсилання й отримання факсів через модем.", "Sending and receiving faxes through a modem."),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "Fax", manual: false }],
    },
    Item {
        id: "parental",
        group: BACKGROUND,
        title: ("Батьківський контроль", "Parental Controls"),
        note: ("WpcMonSvc — обмеження Microsoft Family. Потрібна лише дитячим обліковим записам Microsoft.", "WpcMonSvc — Microsoft Family limits. Needed only for children's Microsoft accounts."),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "WpcMonSvc", manual: false }],
    },
    Item {
        id: "insider",
        group: BACKGROUND,
        title: ("Програма попередньої оцінки Windows", "Windows Insider"),
        note: ("wisvc — тестові збірки Windows. Не потрібна, якщо ви не учасник програми.", "wisvc — Windows test builds. Not needed unless you are in the programme."),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "wisvc", manual: false }],
    },
    Item {
        id: "linktracking",
        group: BACKGROUND,
        title: ("Відстеження змінених зв'язків", "Distributed Link Tracking"),
        note: (
            "TrkWks — виправляє ярлики на файли, переміщені між ПК домашньої мережі. Локальні ярлики шукають ціль і без неї.",
            "TrkWks — repairs shortcuts to files moved between PCs of a network. Local shortcuts find their target without it.",
        ),
        tier: Tier::Safe,
        targets: &[Target::Service { name: "TrkWks", manual: false }],
    },
    Item {
        id: "sysmain",
        group: OPTIONAL,
        title: ("SysMain (Superfetch)", "SysMain (Superfetch)"),
        note: (
            "Заздалегідь читає програми в пам'ять. На HDD і з 4–8 ГБ пам'яті часто сама дає постійне навантаження на диск — тоді її вимкнення помітно допомагає. На SSD виграш малий, програми можуть запускатися трохи довше.",
            "Preloads programs into memory. On an HDD with 4–8 GB it often keeps the disk busy itself — then turning it off helps a lot. On an SSD the gain is small; programs may start a bit slower.",
        ),
        tier: Tier::Optional,
        targets: &[Target::Service { name: "SysMain", manual: false }],
    },
    Item {
        id: "search",
        group: OPTIONAL,
        title: ("Індексатор пошуку Windows", "Windows Search indexer"),
        note: (
            "WSearch — індекс файлів і пошти. Пошук LiteShell без нього працює; перестане швидко шукати пошта Outlook і пошук за вмістом файлів у програмах. Вмикається вручну за потреби.",
            "WSearch — the index of files and mail. LiteShell's search works without it; Outlook mail search and content search in apps get slow. Starts on demand.",
        ),
        tier: Tier::Optional,
        targets: &[Target::Service { name: "WSearch", manual: true }],
    },
    Item {
        id: "wer",
        group: OPTIONAL,
        title: ("Звіти про помилки Windows", "Windows Error Reporting"),
        note: ("WerSvc — надсилає звіти про збої. Без неї розв'язки Microsoft для збоїв не пропонуються.", "WerSvc — sends crash reports. Without it Microsoft's solutions for crashes are not offered."),
        tier: Tier::Optional,
        targets: &[Target::Service { name: "WerSvc", manual: false }],
    },
    Item {
        id: "pca",
        group: OPTIONAL,
        title: ("Помічник із сумісності програм", "Program Compatibility Assistant"),
        note: ("PcaSvc — стежить за кожним запуском старих програм і пропонує режим сумісності. Без неї такі підказки не з'являються.", "PcaSvc — watches every start of old programs and offers compatibility mode. Without it no such hints."),
        tier: Tier::Optional,
        targets: &[Target::Service { name: "PcaSvc", manual: false }],
    },
    Item {
        id: "xbox",
        group: OPTIONAL,
        title: ("Служби Xbox", "Xbox services"),
        note: (
            "Вхід Xbox, хмарні збереження, мережа й геймпади Xbox через застосунок. Без них не працюють застосунок Xbox, Game Pass і збереження ігор Store; Steam та інші — працюють.",
            "Xbox sign-in, cloud saves, networking and Xbox controllers via the app. Without them the Xbox app, Game Pass and Store game saves stop; Steam and others work.",
        ),
        tier: Tier::Optional,
        targets: &[
            Target::Service { name: "XblAuthManager", manual: false },
            Target::Service { name: "XblGameSave", manual: false },
            Target::Service { name: "XboxNetApiSvc", manual: false },
            Target::Service { name: "XboxGipSvc", manual: false },
        ],
    },
    Item {
        id: "spooler",
        group: OPTIONAL,
        title: ("Диспетчер друку", "Print Spooler"),
        note: ("Spooler — без нього не друкує жоден принтер, також «Microsoft Print to PDF». Лише якщо ви не друкуєте.", "Spooler — no printer prints without it, «Microsoft Print to PDF» too. Only if you never print."),
        tier: Tier::Optional,
        targets: &[Target::Service { name: "Spooler", manual: false }],
    },
];

pub fn item(id: &str) -> Option<&'static Item> {
    ITEMS.iter().find(|i| i.id == id)
}

// ---- reading ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowState {
    /// As Windows has it.
    #[default]
    On,
    Off,
    /// Some targets changed.
    Partial,
    /// None of its services / tasks exist here.
    Absent,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub id: &'static str,
    pub state: RowState,
    /// Its services running now.
    pub running: usize,
    /// A start type before LiteShell's change is journaled («Повернути» has it).
    pub journaled: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    pub error: Option<String>,
}

const JOURNAL: &str = r"SOFTWARE\LiteShell\ServicesJournal";
/// Tasks LiteShell disabled (they were enabled): only these are enabled again.
const TASK_JOURNAL: &str = r"SOFTWARE\LiteShell\TasksJournal";
/// Policy values before LiteShell set them (`""` = there was none).
const POLICY_JOURNAL: &str = r"SOFTWARE\LiteShell\PoliciesJournal";

fn policy_slot(key: &str, name: &str) -> String {
    format!("{key}|{name}")
}

/// A task path as a journal value name (with `/`: easier to read in regedit).
fn task_slot(path: &str) -> String {
    path.replace('\\', "/")
}

struct Svc {
    start: u32,
    running: bool,
}

fn query_service(scm: windows::Win32::System::Services::SC_HANDLE, name: &str) -> Option<Svc> {
    let w = sysutil::wide(name);
    unsafe {
        let svc = OpenServiceW(scm, PCWSTR(w.as_ptr()), SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS).ok()?;
        let mut need = 0u32;
        let _ = QueryServiceConfigW(svc, None, 0, &mut need);
        let mut buf = vec![0u8; need.max(64) as usize];
        let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
        let ok = QueryServiceConfigW(svc, Some(cfg), buf.len() as u32, &mut need).is_ok();
        let mut status = SERVICE_STATUS::default();
        let running = QueryServiceStatus(svc, &mut status).is_ok() && status.dwCurrentState == SERVICE_RUNNING;
        let _ = CloseServiceHandle(svc);
        ok.then(|| Svc { start: (*cfg).dwStartType.0, running })
    }
}

/// `Disabled` / `Ready` / … of each task path (one PowerShell call).
fn task_states() -> std::collections::HashMap<String, String> {
    let paths: Vec<&str> = ITEMS.iter().flat_map(|i| i.targets.iter()).filter_map(|t| if let Target::Task(p) = t { Some(*p) } else { None }).collect();
    let list = paths.iter().map(|p| format!("'{}'", p.replace('\'', "''"))).collect::<Vec<_>>().join(",");
    let script = format!(
        "foreach ($p in @({list})) {{ $i = $p.LastIndexOf('\\'); $t = Get-ScheduledTask -TaskPath ($p.Substring(0, $i + 1)) -TaskName ($p.Substring($i + 1)) -ErrorAction SilentlyContinue; if ($t) {{ '{{0}}|{{1}}' -f $p, $t.State }} }}"
    );
    let mut out = std::collections::HashMap::new();
    if let Ok(text) = sysutil::powershell(&script) {
        for line in text.lines() {
            if let Some((p, s)) = line.split_once('|') {
                out.insert(p.trim().to_string(), s.trim().to_string());
            }
        }
    }
    out
}

/// Everything the page shows (blocking: SCM + one PowerShell — off the UI thread).
pub fn snapshot() -> Snapshot {
    let scm = match unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) } {
        Ok(h) => h,
        Err(err) => return Snapshot { error: Some(err.to_string()), ..Default::default() },
    };
    let tasks = task_states();
    let mut rows = Vec::new();
    for item in ITEMS {
        let (mut present, mut off, mut running, mut journaled) = (0usize, 0usize, 0usize, false);
        for t in item.targets {
            match *t {
                Target::Service { name, manual } => {
                    if let Some(s) = query_service(scm, name) {
                        present += 1;
                        let goal = if manual { SERVICE_DEMAND_START.0 } else { SERVICE_DISABLED.0 };
                        if s.start == goal || s.start == SERVICE_DISABLED.0 {
                            off += 1;
                        }
                        running += s.running as usize;
                        journaled |= sysutil::read_sz(HKEY_LOCAL_MACHINE, JOURNAL, name).is_some();
                    }
                }
                Target::Task(path) => {
                    if let Some(state) = tasks.get(path) {
                        present += 1;
                        off += state.eq_ignore_ascii_case("Disabled") as usize;
                        journaled |= sysutil::read_sz(HKEY_LOCAL_MACHINE, TASK_JOURNAL, &task_slot(path)).is_some();
                    }
                }
                Target::Policy { key, name, value } => {
                    present += 1;
                    off += (sysutil::read_dword(HKEY_LOCAL_MACHINE, key, name) == Some(value)) as usize;
                    journaled |= sysutil::read_sz(HKEY_LOCAL_MACHINE, POLICY_JOURNAL, &policy_slot(key, name)).is_some();
                }
            }
        }
        let state = match (present, off) {
            (0, _) => RowState::Absent,
            (p, o) if o == p => RowState::Off,
            (_, 0) => RowState::On,
            _ => RowState::Partial,
        };
        rows.push(Row { id: item.id, state, running, journaled });
    }
    unsafe {
        let _ = CloseServiceHandle(scm);
    }
    logutil::info(&format!(
        "services: {}",
        rows.iter().map(|r| format!("{}={:?}", r.id, r.state)).collect::<Vec<_>>().join(" ")
    ));
    Snapshot { rows, error: None }
}

// ---- changes (administrator) ----

fn set_start(name: &str, start: u32, delayed: Option<bool>) -> Result<(), String> {
    let w = sysutil::wide(name);
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).map_err(|e| e.to_string())?;
        let svc = match OpenServiceW(scm, PCWSTR(w.as_ptr()), SERVICE_CHANGE_CONFIG | SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG) {
            Ok(s) => s,
            Err(err) => {
                let _ = CloseServiceHandle(scm);
                return Err(format!("{name}: {err}"));
            }
        };
        let got = ChangeServiceConfigW(svc, SERVICE_NO_CHANGE_TYPE, SERVICE_START_TYPE(start), SERVICE_ERROR(SERVICE_NO_CHANGE), PCWSTR::null(), PCWSTR::null(), None, PCWSTR::null(), PCWSTR::null(), PCWSTR::null(), PCWSTR::null())
            .map_err(|e| format!("{name}: {e}"));
        if got.is_ok() {
            if let Some(d) = delayed {
                let mut info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: d.into() };
                let _ = ChangeServiceConfig2W(svc, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(std::ptr::addr_of_mut!(info).cast()));
            }
            // Off: stop it now too (disabled: it does not start again; manual: only on demand).
            if start == SERVICE_DISABLED.0 || start == SERVICE_DEMAND_START.0 {
                let mut status = SERVICE_STATUS::default();
                if QueryServiceStatus(svc, &mut status).is_ok() && status.dwCurrentState == SERVICE_RUNNING {
                    let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
                }
            }
        }
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        got
    }
}

const SERVICE_NO_CHANGE_TYPE: windows::Win32::System::Services::ENUM_SERVICE_TYPE = windows::Win32::System::Services::ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE);

fn delayed_of(name: &str) -> bool {
    let w = sysutil::wide(name);
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else { return false };
        let Ok(svc) = OpenServiceW(scm, PCWSTR(w.as_ptr()), SERVICE_QUERY_CONFIG) else {
            let _ = CloseServiceHandle(scm);
            return false;
        };
        let mut info = SERVICE_DELAYED_AUTO_START_INFO::default();
        let mut need = 0u32;
        let ok = QueryServiceConfig2W(
            svc,
            SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
            Some(std::slice::from_raw_parts_mut(std::ptr::addr_of_mut!(info).cast(), std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>())),
            &mut need,
        )
        .is_ok();
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        ok && info.fDelayedAutostart.as_bool()
    }
}

/// `"<start>:<delayed>"` of a journal entry.
pub fn journal_value(start: u32, delayed: bool) -> String {
    format!("{start}:{}", delayed as u32)
}

pub fn parse_journal(v: &str) -> Option<(u32, bool)> {
    let (s, d) = v.split_once(':')?;
    let start = s.parse::<u32>().ok().filter(|s| *s <= 4)?;
    Some((start, d == "1"))
}

/// A task is enabled (`schtasks /Query /XML` — `<Enabled>false</Enabled>` when not).
fn task_enabled(path: &str) -> Option<bool> {
    use std::os::windows::process::CommandExt;
    let exe = crate::taskbar::expand_env_path(r"%SystemRoot%\System32\schtasks.exe");
    let out = std::process::Command::new(exe).args(["/Query", "/TN", path, "/XML"]).creation_flags(0x0800_0000).output().ok()?;
    if !out.status.success() {
        return None;
    }
    // The XML comes as UTF-16 or UTF-8 depending on the console: look for the tag either way.
    let text = String::from_utf8_lossy(&out.stdout).replace('\0', "");
    let settings = text.split("<Settings>").nth(1).unwrap_or(&text);
    Some(!settings.contains("<Enabled>false</Enabled>"))
}

fn schtasks(path: &str, enable: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = crate::taskbar::expand_env_path(r"%SystemRoot%\System32\schtasks.exe");
    let out = std::process::Command::new(exe)
        .args(["/Change", "/TN", path, if enable { "/Enable" } else { "/Disable" }])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{path}: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn delete_policy(key: &str, name: &str) {
    use windows::Win32::System::Registry::{RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY};
    let (k, n) = (sysutil::wide(key), sysutil::wide(name));
    let mut h = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(k.as_ptr()), None, KEY_ALL_ACCESS, &mut h).is_ok() {
            let _ = RegDeleteValueW(h, PCWSTR(n.as_ptr()));
            let _ = RegCloseKey(h);
        }
    }
}

/// Turn a row off (`true`) or back as it was (`false`), here (elevated).
fn apply_here(item: &Item, off: bool) -> Vec<String> {
    let mut errors = Vec::new();
    for t in item.targets {
        let got = match *t {
            Target::Service { name, manual } => {
                let Some(now) = (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }).ok().and_then(|scm| {
                    let s = query_service(scm, name);
                    unsafe {
                        let _ = CloseServiceHandle(scm);
                    }
                    s
                }) else {
                    continue; // Not on this Windows.
                };
                if off {
                    // The start type before LiteShell's first change, once.
                    if sysutil::read_sz(HKEY_LOCAL_MACHINE, JOURNAL, name).is_none() {
                        let _ = sysutil::write_sz(HKEY_LOCAL_MACHINE, JOURNAL, name, &journal_value(now.start, delayed_of(name)));
                    }
                    set_start(name, if manual { SERVICE_DEMAND_START.0 } else { SERVICE_DISABLED.0 }, None)
                } else {
                    match sysutil::read_sz(HKEY_LOCAL_MACHINE, JOURNAL, name).as_deref().and_then(parse_journal) {
                        Some((start, delayed)) => {
                            let got = set_start(name, start, (start == SERVICE_AUTO_START.0).then_some(delayed));
                            if got.is_ok() {
                                delete_policy(JOURNAL, name);
                            }
                            got
                        }
                        // Not changed by LiteShell: Windows' «Manual» unless it was on already.
                        None if now.start == SERVICE_DISABLED.0 => set_start(name, SERVICE_DEMAND_START.0, None),
                        None => Ok(()),
                    }
                }
            }
            Target::Task(path) => {
                let slot = task_slot(path);
                if off {
                    // Journaled only when it was on: one Windows disabled itself stays so.
                    if task_enabled(path) == Some(true) {
                        let got = schtasks(path, false);
                        if got.is_ok() {
                            let _ = sysutil::write_sz(HKEY_LOCAL_MACHINE, TASK_JOURNAL, &slot, "1");
                        }
                        got
                    } else {
                        Ok(())
                    }
                } else if sysutil::read_sz(HKEY_LOCAL_MACHINE, TASK_JOURNAL, &slot).is_some() {
                    let got = schtasks(path, true);
                    if got.is_ok() {
                        delete_policy(TASK_JOURNAL, &slot);
                    }
                    got
                } else {
                    Ok(())
                }
            }
            Target::Policy { key, name, value } => {
                let slot = policy_slot(key, name);
                if off {
                    let before = sysutil::read_dword(HKEY_LOCAL_MACHINE, key, name);
                    if before != Some(value) && sysutil::read_sz(HKEY_LOCAL_MACHINE, POLICY_JOURNAL, &slot).is_none() {
                        let _ = sysutil::write_sz(HKEY_LOCAL_MACHINE, POLICY_JOURNAL, &slot, &before.map(|v| v.to_string()).unwrap_or_default());
                    }
                    sysutil::write_dword(HKEY_LOCAL_MACHINE, key, name, value)
                } else {
                    match sysutil::read_sz(HKEY_LOCAL_MACHINE, POLICY_JOURNAL, &slot) {
                        // As it was: the old value, or none.
                        Some(before) => {
                            let got = match before.parse::<u32>() {
                                Ok(v) => sysutil::write_dword(HKEY_LOCAL_MACHINE, key, name, v),
                                Err(_) => {
                                    delete_policy(key, name);
                                    Ok(())
                                }
                            };
                            delete_policy(POLICY_JOURNAL, &slot);
                            got
                        }
                        // Not set by LiteShell: left alone.
                        None => Ok(()),
                    }
                }
            }
        };
        if let Err(e) = got {
            errors.push(e);
        }
    }
    errors
}

/// `liteshell.exe --svc-admin <id>=off|on …` (elevated). 0 = all applied.
pub fn run_admin_helper(tokens: &[String]) -> i32 {
    logutil::init();
    let mut errors = Vec::new();
    for t in tokens {
        let Some((id, v)) = t.split_once('=') else {
            errors.push(format!("bad op {t}"));
            continue;
        };
        let (Some(item), Some(off)) = (item(id), match v {
            "off" => Some(true),
            "on" => Some(false),
            _ => None,
        }) else {
            errors.push(format!("bad op {t}"));
            continue;
        };
        let got = apply_here(item, off);
        logutil::info(&format!("services helper: {id} off={off} → {got:?}"));
        errors.extend(got);
    }
    let _ = std::fs::write(result_path(), errors.join("; "));
    i32::from(!errors.is_empty())
}

fn result_path() -> std::path::PathBuf {
    logutil::app_dir().join("services-admin-result.txt")
}

/// Rows off (`true`) / back (`false`) in one UAC run. Blocking.
pub fn apply_admin(changes: &[(&'static str, bool)]) -> Result<(), String> {
    let params = std::iter::once("--svc-admin".to_string())
        .chain(changes.iter().map(|(id, off)| format!("{id}={}", if *off { "off" } else { "on" })))
        .collect::<Vec<_>>()
        .join(" ");
    let _ = std::fs::remove_file(result_path());
    let run = crate::power_page::run_elevated_wait(&params, 5 * 60 * 1000);
    let errors = std::fs::read_to_string(result_path()).unwrap_or_default();
    if !errors.is_empty() {
        return Err(errors);
    }
    run
}

/// Windows' own Services console.
pub fn open_console() {
    sysutil::system_cmd("mmc.exe", "services.msc");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_safe_ones_cost_nothing_critical() {
        let mut ids: Vec<&str> = ITEMS.iter().map(|i| i.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), ITEMS.len());
        // Never offered: what Windows needs to run, update or sign in.
        for i in ITEMS {
            for t in i.targets {
                if let Target::Service { name, .. } = t {
                    assert!(!["DoSvc", "wuauserv", "BITS", "RpcSs", "DcomLaunch", "Winmgmt", "AudioSrv", "Dhcp", "Dnscache", "WinDefend", "mpssvc", "TextInputManagementService", "UsoSvc"]
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(name)), "{name}");
                }
            }
        }
        assert!(ITEMS.iter().filter(|i| i.tier == Tier::Safe).all(|i| !["sysmain", "search", "spooler", "xbox"].contains(&i.id)));
    }

    #[test]
    fn journal_values() {
        assert_eq!(parse_journal(&journal_value(2, true)), Some((2, true)));
        assert_eq!(parse_journal("3:0"), Some((3, false)));
        assert_eq!(parse_journal("9:0"), None);
        assert_eq!(parse_journal("x"), None);
    }

    /// Live: the real state (no change).
    #[test]
    #[ignore]
    fn live_snapshot() {
        let s = snapshot();
        for r in &s.rows {
            eprintln!("{} {:?} running={} journaled={}", r.id, r.state, r.running, r.journaled);
        }
        assert!(s.error.is_none());
    }
}
