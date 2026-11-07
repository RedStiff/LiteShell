//! LiteShell's Control Panel: one window (`PopoutId::SysPage`) with a quick-access column and
//! the page it shows — the hub of all items, Personalize, Display, Windows Update (painted by
//! `ui.rs`) and the Explorer folder pages of `powercfg.cpl`, `ncpa.cpl`, … (stage 4). One
//! window: the popout plumbing once, and no window of its own per settings page.

use super::*;
use crate::page_icons::PageIcon;
use crate::power_page::{self, AdminOp, Kind, PowerMode, Setting, Snapshot};

mod bin;
mod builtin;
mod clock;
mod defaults;
mod input;
mod security;
mod services;
mod sound;
mod devices;
mod firewall;
mod fonts;
mod network;
mod programs;
mod system;
mod users;
pub(super) use bin::{BinCmd, BinState};
pub(super) use builtin::{BuiltinCmd, BuiltinState};
pub(super) use defaults::{DefaultsCmd, DefaultsState};
pub(super) use input::{InputCmd, InputState};
pub(super) use security::{SecurityCmd, SecurityState};
pub(super) use services::{ServicesCmd, ServicesState};
pub(super) use sound::{SoundCmd, SoundState};
pub(super) use clock::{ClockCmd, ClockState};
pub(super) use devices::{DevicesCmd, DevicesState};
pub(super) use system::{SystemCmd, SystemState};
pub(super) use users::{UsersCmd, UsersState};
pub(super) use firewall::{FirewallCmd, FirewallState};
pub(super) use fonts::{FontsCmd, FontsState};
pub(super) use network::{NetCmd, NetState};
pub(super) use programs::{ProgramsCmd, ProgramsState};

/// Default size of the pages' window (the user sizes it; kept in `PopoutSizes`).
pub(super) const SYS_PAGE_WIDTH_DIP: f32 = 1000.0;
pub(super) const SYS_PAGE_HEIGHT_DIP: f32 = 720.0;
/// The quick-access column on the left.
const NAV_WIDTH_DIP: f32 = 210.0;
/// Room under a page's scroll area for its status line.
pub(super) const FOOTER_DIP: f32 = 28.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SysPage {
    #[default]
    Power,
    Network,
    Programs,
    Firewall,
    Devices,
    Fonts,
    /// «Система» (the device's and Windows' specifications).
    System,
    /// «Віджети й Copilot» (Windows' own, turned off).
    Builtin,
    /// «Облікові записи користувачів».
    Users,
    /// «Годинник і регіон».
    Clock,
    /// «Програми за замовчуванням».
    Defaults,
    /// «Безпека й обслуговування».
    Security,
    /// «Звук».
    Sound,
    /// «Миша й клавіатура».
    Input,
    /// «Кошик».
    Bin,
    /// «Служби й фонова робота».
    Services,
    /// Every Control Panel item (the hub, `paint_cpl_panel`).
    Hub,
    Personalize,
    Display,
    Update,
}

impl SysPage {
    /// Its icon (bar button, Alt+Tab, the quick-access column).
    fn icon(self) -> PageIcon {
        match self {
            SysPage::Power => PageIcon::Power,
            SysPage::Network => PageIcon::Network,
            SysPage::Programs => PageIcon::Programs,
            SysPage::Firewall => PageIcon::Firewall,
            SysPage::Devices => PageIcon::Printers,
            SysPage::Fonts => PageIcon::Fonts,
            SysPage::System => PageIcon::Computer,
            SysPage::Builtin => PageIcon::Widgets,
            SysPage::Defaults => PageIcon::DefaultApps,
            SysPage::Security => PageIcon::Security,
            SysPage::Sound => PageIcon::Sound,
            SysPage::Input => PageIcon::Input,
            SysPage::Bin => PageIcon::RecycleBin,
            SysPage::Services => PageIcon::Services,
            SysPage::Users => PageIcon::Users,
            SysPage::Clock => PageIcon::Clock,
            SysPage::Hub => PageIcon::ControlPanel,
            SysPage::Personalize => PageIcon::Personalize,
            SysPage::Display => PageIcon::Display,
            SysPage::Update => PageIcon::Update,
        }
    }

    /// Painted by `ui.rs` (a page that was a window of its own before).
    fn hosted(self) -> bool {
        matches!(self, SysPage::Hub | SysPage::Personalize | SysPage::Display | SysPage::Update)
    }

    fn title(self) -> &'static str {
        match self {
            SysPage::Power => loc::t("Електроживлення", "Power Options"),
            SysPage::Network => loc::t("Мережеві підключення", "Network Connections"),
            SysPage::Programs => loc::t("Програми й засоби", "Programs and Features"),
            SysPage::Firewall => loc::t("Брандмауер Windows", "Windows Firewall"),
            SysPage::Devices => loc::t("Пристрої та принтери", "Devices and Printers"),
            SysPage::Fonts => loc::t("Шрифти", "Fonts"),
            SysPage::System => loc::t("Система", "System"),
            SysPage::Builtin => loc::t("Віджети й Copilot", "Widgets and Copilot"),
            SysPage::Users => loc::t("Облікові записи користувачів", "User Accounts"),
            SysPage::Clock => loc::t("Годинник і регіон", "Clock and Region"),
            SysPage::Defaults => loc::t("Програми за замовчуванням", "Default Programs"),
            SysPage::Security => loc::t("Безпека й обслуговування", "Security and Maintenance"),
            SysPage::Sound => loc::t("Звук", "Sound"),
            SysPage::Input => loc::t("Миша й клавіатура", "Mouse and Keyboard"),
            SysPage::Bin => loc::t("Кошик", "Recycle Bin"),
            SysPage::Services => loc::t("Служби й фонова робота", "Services and background work"),
            SysPage::Hub => loc::t("Усі елементи панелі керування", "All Control Panel items"),
            SysPage::Personalize => loc::t("Персоналізація", "Personalization"),
            SysPage::Display => loc::t("Дисплей", "Display"),
            SysPage::Update => loc::t("Оновлення Windows", "Windows Update"),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct PowerState {
    pub snap: Option<Snapshot>,
    /// A read is on its way.
    pub loading: bool,
    /// An elevated change (UAC) is running.
    pub busy: bool,
    /// The window waits for the first read: shown with its content, so it is placed for the
    /// size it has (a window that grows after showing runs off the screen).
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(super) enum PowerCmd {
    Close,
    Drag,
    /// Show this scheme's settings.
    Edit(GUID),
    Activate(GUID),
    Create,
    Rename,
    Delete,
    Restore,
    RestoreAll,
    Write { group: GUID, setting: GUID, value: u32, ac: bool, dc: bool },
    Mode(PowerMode),
    Admin(AdminOp),
    Classic,
}

impl ShellApp {
    /// A Control Panel page of LiteShell («Електроживлення», …).
    pub(super) fn open_sys_page(&mut self, page: SysPage, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            logutil::info("sys page ignored: windows not created yet");
            return;
        }
        logutil::info(&format!("ui sys page {page:?}"));
        // Leaving a page ends what only it shows: an unconfirmed display mode goes back, the
        // wallpaper picker closes.
        if self.sys_page != page {
            match self.sys_page {
                SysPage::Display => self.display_revert(),
                SysPage::Personalize => self.close_wallpaper_picker(),
                SysPage::Fonts => self.fonts_drop_previews(),
                _ => {}
            }
        }
        self.sys_page = page;
        // Its taskbar button / Alt+Tab name is the page shown.
        if let Some(pop) = self.popout(PopoutId::SysPage) {
            pop.surface.window().set_title(page.title());
        }
        self.set_popout_icon(PopoutId::SysPage, page.icon());
        self.forget_tasks();
        let ready = match page {
            SysPage::Power => {
                self.power_state.message.clear();
                self.power_reload(None);
                self.power_state.snap.is_some()
            }
            SysPage::Network => {
                self.net_state.message.clear();
                self.net_reload();
                self.net_state.snap.is_some()
            }
            SysPage::Programs => {
                if self.programs_state.running.is_none() {
                    self.programs_state.message.clear();
                }
                self.programs_reload();
                self.programs_state.snap.is_some()
            }
            SysPage::Firewall => {
                if !self.firewall_state.busy {
                    self.firewall_state.message.clear();
                }
                self.firewall_reload();
                self.firewall_state.snap.is_some()
            }
            SysPage::Devices => {
                self.devices_state.message.clear();
                self.devices_reload();
                self.devices_state.snap.is_some()
            }
            SysPage::Fonts => {
                self.fonts_state.message.clear();
                self.fonts_reload();
                self.fonts_state.snap.is_some()
            }
            SysPage::System => {
                self.system_state.message.clear();
                self.system_reload();
                self.system_state.snap.is_some()
            }
            SysPage::Defaults => {
                self.defaults_state.message.clear();
                self.defaults_reload();
                self.defaults_state.snap.is_some()
            }
            SysPage::Security => {
                if !self.security_state.busy {
                    self.security_state.message.clear();
                }
                self.security_reload();
                self.security_state.snap.is_some()
            }
            SysPage::Sound => {
                if !self.sound_state.busy {
                    self.sound_state.message.clear();
                }
                self.sound_reload();
                self.sound_state.snap.is_some()
            }
            SysPage::Input => {
                self.input_state.message.clear();
                self.input_reload();
                self.input_state.snap.is_some()
            }
            SysPage::Bin => {
                self.bin_state.message.clear();
                self.bin_reload();
                self.bin_state.snap.is_some()
            }
            SysPage::Services => {
                if !self.services_state.busy {
                    self.services_state.message.clear();
                }
                self.services_reload();
                self.services_state.snap.is_some()
            }
            SysPage::Clock => {
                if !self.clock_state.busy {
                    self.clock_state.message.clear();
                }
                self.clock_reload();
                self.clock_state.snap.is_some()
            }
            SysPage::Users => {
                if !self.users_state.busy {
                    self.users_state.message.clear();
                }
                self.users_reload();
                self.users_state.snap.is_some()
            }
            SysPage::Builtin => {
                if !self.builtin_state.busy {
                    self.builtin_state.message.clear();
                }
                self.builtin_reload();
                self.builtin_state.snap.is_some()
            }
            // Their state is read by whoever opens them (`open_display`, …).
            SysPage::Hub | SysPage::Personalize | SysPage::Display | SysPage::Update => true,
        };
        if self.popout_visible(PopoutId::SysPage) {
            self.request_popout_redraw(PopoutId::SysPage);
            self.activate_popout_foreground(PopoutId::SysPage);
            return;
        }
        if ready {
            self.show_popout(PopoutId::SysPage, event_loop);
        } else {
            match page {
                SysPage::Power => self.power_state.show_when_loaded = true,
                SysPage::Network => self.net_state.show_when_loaded = true,
                SysPage::Programs => self.programs_state.show_when_loaded = true,
                SysPage::Firewall => self.firewall_state.show_when_loaded = true,
                SysPage::Devices => self.devices_state.show_when_loaded = true,
                SysPage::Fonts => self.fonts_state.show_when_loaded = true,
                SysPage::System => self.system_state.show_when_loaded = true,
                SysPage::Builtin => self.builtin_state.show_when_loaded = true,
                SysPage::Users => self.users_state.show_when_loaded = true,
                SysPage::Clock => self.clock_state.show_when_loaded = true,
                SysPage::Services => self.services_state.show_when_loaded = true,
                SysPage::Defaults => self.defaults_state.show_when_loaded = true,
                SysPage::Security => self.security_state.show_when_loaded = true,
                SysPage::Sound => self.sound_state.show_when_loaded = true,
                SysPage::Input => self.input_state.show_when_loaded = true,
                SysPage::Bin => self.bin_state.show_when_loaded = true,
                SysPage::Hub | SysPage::Personalize | SysPage::Display | SysPage::Update => {}
            }
        }
    }

    /// Read everything again off the UI thread; `editing` = the scheme to show (kept if
    /// `None`).
    fn power_reload(&mut self, editing: Option<GUID>) {
        let editing = editing.or_else(|| self.power_state.snap.as_ref().and_then(|s| s.editing));
        self.power_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = power_page::snapshot(editing);
            let _ = proxy.send_event(UserEvent::PowerLoaded(snap));
        });
    }

    pub(super) fn on_power_loaded(&mut self, snap: Snapshot, event_loop: &ActiveEventLoop) {
        self.power_state.snap = Some(snap);
        self.power_state.loading = false;
        if std::mem::take(&mut self.power_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(super) fn on_power_admin_done(&mut self, result: Result<(), String>) {
        self.power_state.busy = false;
        self.power_state.message = match result {
            Ok(()) => loc::t("Застосовано.", "Applied.").into(),
            Err(err) => loc::owned(format!("Не застосовано: {err}"), format!("Not applied: {err}")),
        };
        self.power_reload(None);
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn power_report(&mut self, result: Result<(), String>) {
        self.power_state.message = match result {
            Ok(()) => String::new(),
            Err(err) => loc::owned(format!("Помилка: {err}"), format!("Error: {err}")),
        };
    }

    pub(super) fn apply_power_cmd(&mut self, event_loop: &ActiveEventLoop, cmd: PowerCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        let editing = self.power_state.snap.as_ref().and_then(|s| s.editing);
        let editing_name = self.power_state.snap.as_ref().and_then(|s| {
            s.schemes.iter().find(|x| Some(x.guid) == s.editing).map(|x| x.name.clone())
        });
        match cmd {
            PowerCmd::Close => {
                self.hide_popout(PopoutId::SysPage, event_loop);
                return;
            }
            PowerCmd::Drag => {
                self.start_popout_drag(PopoutId::SysPage);
                return;
            }
            PowerCmd::Edit(guid) => self.power_reload(Some(guid)),
            PowerCmd::Activate(guid) => {
                let got = power_page::set_active(&guid);
                self.power_report(got);
                self.power_reload(Some(guid));
            }
            PowerCmd::Create => {
                let Some(base) = editing else { return };
                let base_name = editing_name.unwrap_or_default();
                let name = loc::owned(format!("Моя схема ({base_name})"), format!("My plan ({base_name})"));
                let Some(name) = crate::shell_ops::prompt_text_owned(
                    owner,
                    loc::t("Назва нової схеми (копія поточної):", "Name of the new plan (a copy of this one):"),
                    loc::t("Створити схему живлення", "Create a power plan"),
                    &name,
                ) else {
                    return;
                };
                match power_page::create(&base, name.trim()) {
                    Ok(guid) => {
                        self.power_state.message.clear();
                        self.power_reload(Some(guid));
                    }
                    Err(err) => self.power_report(Err(err)),
                }
            }
            PowerCmd::Rename => {
                let (Some(guid), Some(current)) = (editing, editing_name) else { return };
                let Some(name) = crate::shell_ops::prompt_text_owned(
                    owner,
                    loc::t("Нова назва схеми:", "New plan name:"),
                    loc::t("Перейменувати схему", "Rename plan"),
                    &current,
                ) else {
                    return;
                };
                let got = power_page::rename(&guid, name.trim());
                self.power_report(got);
                self.power_reload(Some(guid));
            }
            PowerCmd::Delete => {
                let (Some(guid), Some(name)) = (editing, editing_name) else { return };
                if !crate::shell_ops::confirm_owned(
                    owner,
                    &loc::owned(format!("Видалити схему «{name}»?"), format!("Delete the plan «{name}»?")),
                    loc::t("Видалити схему", "Delete plan"),
                ) {
                    return;
                }
                let got = power_page::delete(&guid);
                let deleted = got.is_ok();
                self.power_report(got);
                let next = if deleted { self.power_state.snap.as_ref().and_then(|s| s.active) } else { Some(guid) };
                self.power_reload(next);
            }
            PowerCmd::Restore => {
                let (Some(guid), Some(name)) = (editing, editing_name) else { return };
                if !crate::shell_ops::confirm_owned(
                    owner,
                    &loc::owned(
                        format!("Повернути типові значення схеми «{name}»?"),
                        format!("Restore the default settings of «{name}»?"),
                    ),
                    loc::t("Типові значення", "Restore defaults"),
                ) {
                    return;
                }
                let got = power_page::restore(&guid);
                self.power_report(got);
                self.power_reload(Some(guid));
            }
            PowerCmd::RestoreAll => {
                if !crate::shell_ops::confirm_owned(
                    owner,
                    loc::t(
                        "Повернути всі схеми живлення до типових Windows? Власні схеми буде видалено.",
                        "Restore all power plans to Windows' defaults? Your own plans will be deleted.",
                    ),
                    loc::t("Відновити всі схеми", "Restore all plans"),
                ) {
                    return;
                }
                let got = power_page::restore_all();
                self.power_report(got);
                self.power_reload(None);
            }
            PowerCmd::Write { group, setting, value, ac, dc } => {
                let Some(scheme) = editing else { return };
                let got = power_page::write(&scheme, &group, &setting, value, ac, dc);
                if got.is_ok() {
                    // The value as written — no re-read for one setting.
                    if let Some(s) = self.power_state.snap.as_mut() {
                        for g in s.groups.iter_mut().filter(|g| g.guid == group) {
                            for x in g.settings.iter_mut().filter(|x| x.guid == setting) {
                                if ac {
                                    x.ac = value;
                                }
                                if dc {
                                    x.dc = value;
                                }
                            }
                        }
                    }
                }
                self.power_report(got);
            }
            PowerCmd::Mode(mode) => {
                if power_page::set_power_mode(mode) {
                    if let Some(s) = self.power_state.snap.as_mut() {
                        s.mode = Some(mode);
                    }
                    self.power_state.message.clear();
                } else {
                    self.power_report(Err(loc::t("режим не змінено", "mode not changed").into()));
                }
            }
            PowerCmd::Admin(op) => {
                if self.power_state.busy {
                    return;
                }
                self.power_state.busy = true;
                self.power_state.message =
                    loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.").into();
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let result = power_page::apply_admin(op);
                    let _ = proxy.send_event(UserEvent::PowerAdminDone(result));
                });
            }
            PowerCmd::Classic => {
                if !power_page::open_classic_advanced() {
                    self.power_report(Err(loc::t("класичний діалог не відкрився", "the classic dialog did not open").into()));
                }
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

/// The window's content for the page shown.
/// What each page paints from (copied for the frame).
#[derive(Clone)]
pub(super) struct SysPageView {
    pub page: SysPage,
    pub power: PowerState,
    pub net: NetState,
    pub programs: ProgramsState,
    pub firewall: FirewallState,
    pub devices: DevicesState,
    pub fonts: FontsState,
    pub system: SystemState,
    pub builtin: BuiltinState,
    pub users: UsersState,
    pub clock: ClockState,
    pub defaults: DefaultsState,
    pub security: SecurityState,
    pub sound: SoundState,
    pub input: InputState,
    pub bin: BinState,
    pub services: ServicesState,
}

/// The window: title bar, the quick-access column, the page. `hosted` paints the pages
/// `ui.rs` keeps (hub, Personalize, Display, Update).
pub(super) fn paint_sys_page(ui: &mut egui::Ui, view: &SysPageView, hosted: impl FnOnce(&mut egui::Ui, SysPage) -> BarCmd) -> BarCmd {
    ui.set_width(ui.available_width());
    match floating_header(ui, view.page.title()) {
        FloatingHeader::Close => return BarCmd::Power(PowerCmd::Close),
        FloatingHeader::Drag => return BarCmd::Power(PowerCmd::Drag),
        FloatingHeader::None => {}
    }
    let height = ui.available_height();
    let mut cmd = BarCmd::None;
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(NAV_WIDTH_DIP, height), Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(Vec2::new(NAV_WIDTH_DIP, height));
            if let Some(to) = paint_nav(ui, view.page) {
                cmd = BarCmd::SysNav(to);
            }
        });
        ui.add_space(8.0);
        // Room on the right: the window's own margin (the page ran under its edge).
        let width = (ui.available_width() - 12.0).max(200.0);
        ui.allocate_ui_with_layout(Vec2::new(width, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            let page = match view.page {
                SysPage::Power => paint_power(ui, &view.power).map_or(BarCmd::None, BarCmd::Power),
                SysPage::Network => network::paint_network(ui, &view.net).map_or(BarCmd::None, BarCmd::Net),
                SysPage::Programs => programs::paint_programs(ui, &view.programs).map_or(BarCmd::None, BarCmd::Programs),
                SysPage::Firewall => firewall::paint_firewall(ui, &view.firewall).map_or(BarCmd::None, BarCmd::Firewall),
                SysPage::Devices => devices::paint_devices(ui, &view.devices).map_or(BarCmd::None, BarCmd::Devices),
                SysPage::Fonts => fonts::paint_fonts(ui, &view.fonts).map_or(BarCmd::None, BarCmd::Fonts),
                SysPage::System => system::paint_system(ui, &view.system).map_or(BarCmd::None, BarCmd::System),
                SysPage::Builtin => builtin::paint_builtin(ui, &view.builtin).map_or(BarCmd::None, BarCmd::Builtin),
                SysPage::Users => users::paint_users(ui, &view.users).map_or(BarCmd::None, BarCmd::Users),
                SysPage::Clock => clock::paint_clock(ui, &view.clock).map_or(BarCmd::None, BarCmd::Clock),
                SysPage::Defaults => defaults::paint_defaults(ui, &view.defaults).map_or(BarCmd::None, BarCmd::Defaults),
                SysPage::Security => security::paint_security(ui, &view.security).map_or(BarCmd::None, BarCmd::Security),
                SysPage::Sound => sound::paint_sound(ui, &view.sound).map_or(BarCmd::None, BarCmd::Sound),
                SysPage::Input => input::paint_input(ui, &view.input).map_or(BarCmd::None, BarCmd::Input),
                SysPage::Bin => bin::paint_bin(ui, &view.bin).map_or(BarCmd::None, BarCmd::Bin),
                SysPage::Services => services::paint_services(ui, &view.services).map_or(BarCmd::None, BarCmd::Services),
                // Display and Update were sized to their content: a scroll area keeps them
                // whole in a smaller window. The hub and Personalize scroll by themselves.
                SysPage::Display | SysPage::Update => egui::ScrollArea::vertical()
                    .id_salt(("liteshell-hosted-page", view.page as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| super::paint_embedded(|| hosted(ui, view.page)))
                    .inner,
                page => {
                    debug_assert!(page.hosted());
                    super::paint_embedded(|| hosted(ui, page))
                }
            };
            if !matches!(page, BarCmd::None) {
                cmd = page;
            }
        });
    });
    cmd
}

/// One row of the quick-access column: the page's icon (from the shared atlas) and name.
fn nav_row(ui: &mut egui::Ui, icon: PageIcon, label: &str, current: bool) -> bool {
    let fill = if current { chrome::elevated() } else { Color32::TRANSPARENT };
    let response = Frame::new()
        .fill(fill)
        .corner_radius(chrome::row_rounding())
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // 24 dip: at 20 the glyph inside the tile was ~15 px and lost its detail.
                let size = Vec2::splat(24.0);
                match crate::page_icons::atlas_icon(ui.ctx(), icon, size.x) {
                    Some(i) => {
                        // On whole physical pixels: the atlas copy is made at exactly this size, and
                        // off by half a pixel (150 %) linear filtering would smear it.
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        let ppp = ui.ctx().pixels_per_point();
                        let min = egui::Pos2::new((rect.min.x * ppp).round() / ppp, (rect.min.y * ppp).round() / ppp);
                        i.image(size).paint_at(ui, egui::Rect::from_min_size(min, size));
                    }
                    None => {
                        ui.allocate_exact_size(size, egui::Sense::hover());
                    }
                }
                ui.add(egui::Label::new(RichText::new(label).color(chrome::text()).size(13.0)).truncate());
            });
        })
        .response
        .interact(egui::Sense::click());
    let response = if current { response } else { response.on_hover_cursor(egui::CursorIcon::PointingHand) };
    response.clicked() && !current
}

fn paint_nav(ui: &mut egui::Ui, page: SysPage) -> Option<SysPage> {
    let mut to = None;
    let mut row = |ui: &mut egui::Ui, p: SysPage, label: &str| {
        if nav_row(ui, p.icon(), label, p == page) {
            to = Some(p);
        }
    };
    ui.add_space(4.0);
    row(ui, SysPage::Hub, loc::t("Усі елементи", "All items"));
    row(ui, SysPage::System, SysPage::System.title());
    row(ui, SysPage::Builtin, SysPage::Builtin.title());
    row(ui, SysPage::Users, loc::t("Облікові записи", "Accounts"));
    row(ui, SysPage::Clock, SysPage::Clock.title());
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(2.0);
    for p in [SysPage::Personalize, SysPage::Display, SysPage::Fonts, SysPage::Devices, SysPage::Sound, SysPage::Input, SysPage::Power, SysPage::Update] {
        row(ui, p, p.title());
    }
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(2.0);
    for p in [SysPage::Network, SysPage::Firewall, SysPage::Security, SysPage::Services, SysPage::Programs, SysPage::Defaults, SysPage::Bin] {
        row(ui, p, p.title());
    }
    to
}

fn pill(ui: &mut egui::Ui, enabled: bool, label: &str, accent: bool) -> bool {
    let (fill, text) = if accent { (chrome::selected(), chrome::panel()) } else { (chrome::panel(), chrome::text()) };
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).color(text))
            .fill(fill)
            .corner_radius(chrome::pill_rounding())
            .min_size(Vec2::new(0.0, 28.0)),
    )
    .clicked()
}

fn find<'a>(snap: &'a Snapshot, group: GUID, setting: GUID) -> Option<&'a Setting> {
    snap.groups
        .iter()
        .filter(|g| g.guid == group)
        .flat_map(|g| g.settings.iter())
        .find(|s| s.guid == setting)
}

fn choice_label(choices: &[(u32, String)], value: u32) -> String {
    choices
        .iter()
        .find(|(v, _)| *v == value)
        .map_or_else(|| value.to_string(), |(_, name)| name.clone())
}

/// One value's editor; `Some(new)` when the user changed it.
fn value_editor(ui: &mut egui::Ui, setting: &Setting, value: u32, salt: &str, timeouts: bool) -> Option<u32> {
    let id = ui.id().with(("power-value", setting.group, setting.guid, salt));
    let mut out = None;
    match &setting.kind {
        Kind::Choices(choices) if !choices.is_empty() => {
            egui::ComboBox::from_id_salt(id)
                .selected_text(choice_label(choices, value))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for (v, name) in choices {
                        if ui.selectable_label(*v == value, name).clicked() && *v != value {
                            out = Some(*v);
                        }
                    }
                });
        }
        _ if timeouts => {
            egui::ComboBox::from_id_salt(id)
                .selected_text(power_page::timeout_label(value))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for v in power_page::timeout_choices(value) {
                        if ui.selectable_label(v == value, power_page::timeout_label(v)).clicked() && v != value {
                            out = Some(v);
                        }
                    }
                });
        }
        kind => {
            let (min, max, step, units) = match kind {
                Kind::Range { min, max, step, units } => (*min, (*max).max(*min), *step, units.clone()),
                _ => (0, u32::MAX, 1, String::new()),
            };
            // The drag keeps its own value until let go: the state is re-read each frame.
            let mut edit: u32 = ui.data(|d| d.get_temp(id)).unwrap_or(value);
            let (changed, done) = if is_seconds(&units) && max >= 60 {
                // Timers: minutes and seconds, not a bare count of seconds.
                let (mut minutes, mut seconds) = (edit / 60, edit % 60);
                let a = ui.add(egui::DragValue::new(&mut minutes).range(min / 60..=max / 60).speed(0.25).suffix(loc::t(" хв", " min")));
                let b = ui.add(egui::DragValue::new(&mut seconds).range(0..=59).speed(0.25).suffix(loc::t(" с", " s")));
                edit = minutes.saturating_mul(60).saturating_add(seconds).clamp(min, max);
                (a.changed() || b.changed(), editor_done(&a) || editor_done(&b))
            } else {
                let mut drag = egui::DragValue::new(&mut edit).range(min..=max).speed(f64::from(step).max(1.0) * 0.25);
                if !units.is_empty() {
                    drag = drag.suffix(format!(" {units}"));
                }
                let response = ui.add(drag);
                (response.changed(), editor_done(&response))
            };
            if changed {
                ui.data_mut(|d| d.insert_temp(id, edit));
            }
            if done {
                ui.data_mut(|d| d.remove::<u32>(id));
                if edit != value {
                    out = Some(edit - (edit - min) % step.max(1));
                }
            }
        }
    }
    out
}

/// A drag or typed edit is over: let go, focus left, or a step (arrow keys) without focus.
fn editor_done(response: &egui::Response) -> bool {
    response.drag_stopped() || response.lost_focus() || (response.changed() && !response.dragged() && !response.has_focus())
}

/// The setting counts seconds («Секунди» / «Seconds»; not milli- or microseconds).
fn is_seconds(units: &str) -> bool {
    let units = units.trim().to_lowercase();
    units.starts_with("секунд") || units.starts_with("second")
}

/// `m хв s с` for seconds-counting settings (read-only text).
fn seconds_text(value: u32) -> String {
    match (value / 60, value % 60) {
        (0, s) => loc::owned(format!("{s} с"), format!("{s} s")),
        (m, 0) => loc::owned(format!("{m} хв"), format!("{m} min")),
        (m, s) => loc::owned(format!("{m} хв {s} с"), format!("{m} min {s} s")),
    }
}

/// A setting as one row: its name, then one editor (no battery: AC and DC together) or two.
fn setting_row(ui: &mut egui::Ui, setting: &Setting, battery: bool, timeouts: bool, label: Option<&str>, cmd: &mut Option<PowerCmd>) {
    let name = label.unwrap_or(&setting.name);
    ui.horizontal_wrapped(|ui| {
        let text = ui.label(RichText::new(name).color(chrome::text()).size(13.0));
        if !setting.description.is_empty() {
            text.on_hover_text(&setting.description);
        }
    });
    ui.horizontal(|ui| {
        let write = |value: u32, ac: bool, dc: bool| PowerCmd::Write { group: setting.group, setting: setting.guid, value, ac, dc };
        if battery {
            ui.label(RichText::new(loc::t("Від батареї", "On battery")).color(chrome::muted()).size(12.0));
            if let Some(v) = value_editor(ui, setting, setting.dc, "dc", timeouts) {
                *cmd = Some(write(v, false, true));
            }
            ui.add_space(8.0);
            ui.label(RichText::new(loc::t("Від мережі", "Plugged in")).color(chrome::muted()).size(12.0));
            if let Some(v) = value_editor(ui, setting, setting.ac, "ac", timeouts) {
                *cmd = Some(write(v, true, false));
            }
        } else {
            // No battery: one value, written for both sources (as the classic page does).
            if let Some(v) = value_editor(ui, setting, setting.ac, "ac", timeouts) {
                *cmd = Some(write(v, true, true));
            }
            if setting.ac != setting.dc {
                ui.label(
                    RichText::new(loc::owned(
                        format!("від батареї: {}", value_text(setting, setting.dc, timeouts)),
                        format!("on battery: {}", value_text(setting, setting.dc, timeouts)),
                    ))
                    .color(chrome::muted())
                    .size(11.0),
                );
            }
        }
    });
    ui.add_space(4.0);
}

fn value_text(setting: &Setting, value: u32, timeouts: bool) -> String {
    match &setting.kind {
        Kind::Choices(c) if !c.is_empty() => choice_label(c, value),
        _ if timeouts => power_page::timeout_label(value),
        Kind::Range { units, .. } if is_seconds(units) => seconds_text(value),
        Kind::Range { units, .. } => format!("{value} {units}"),
        _ => value.to_string(),
    }
}

fn paint_power(ui: &mut egui::Ui, state: &PowerState) -> Option<PowerCmd> {
    let mut cmd: Option<PowerCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання параметрів…", "Reading settings…"));
        return cmd;
    };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical()
        .id_salt("liteshell-power")
        .max_height(body)
        .min_scrolled_height(body)
        .auto_shrink([false, true])
        .show(ui, |ui| paint_power_body(ui, state, snap, &mut cmd));
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}

fn paint_power_body(ui: &mut egui::Ui, state: &PowerState, snap: &Snapshot, cmd: &mut Option<PowerCmd>) {
    let caps = snap.caps;
    let editing = snap.editing;
    let is_active = editing.is_some() && editing == snap.active;

    // Wide window: plans and mode beside the screen / buttons / shutdown cards; the advanced
    // tree under both across the width.
    let wide = ui.available_width() >= 720.0;
    let sections = |ui: &mut egui::Ui, part: u8, cmd: &mut Option<PowerCmd>| {
    if part == 0 {
    // ---- schemes ----
    personalize_caption(ui, loc::t("Схеми живлення", "Power plans"));
    personalize_card(ui, |ui| {
        for scheme in &snap.schemes {
            let selected = Some(scheme.guid) == editing;
            let active = Some(scheme.guid) == snap.active;
            let mut label = scheme.name.clone();
            if active {
                label.push_str(loc::t("   ● активна", "   ● active"));
            }
            let (fill, text) = if selected { (chrome::selected(), chrome::panel()) } else { (chrome::panel(), chrome::text()) };
            let row = ui.add(
                Button::new(RichText::new(label).color(text))
                    .fill(fill)
                    .truncate()
                    .corner_radius(chrome::row_rounding())
                    .min_size(Vec2::new(ui.available_width(), 28.0)),
            );
            let row = if scheme.description.is_empty() { row } else { row.on_hover_text(&scheme.description) };
            if row.clicked() && !selected {
                *cmd = Some(PowerCmd::Edit(scheme.guid));
            }
            if row.double_clicked() && !active {
                *cmd = Some(PowerCmd::Activate(scheme.guid));
            }
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(guid) = editing {
                if pill(ui, !is_active, loc::t("Зробити активною", "Make active"), true) {
                    *cmd = Some(PowerCmd::Activate(guid));
                }
            }
            if pill(ui, editing.is_some(), loc::t("Створити копію…", "Create a copy…"), false) {
                *cmd = Some(PowerCmd::Create);
            }
            if pill(ui, editing.is_some(), loc::t("Перейменувати…", "Rename…"), false) {
                *cmd = Some(PowerCmd::Rename);
            }
            if pill(ui, editing.is_some() && !is_active, loc::t("Видалити", "Delete"), false) {
                *cmd = Some(PowerCmd::Delete);
            }
            if pill(ui, editing.is_some(), loc::t("Типові значення", "Restore defaults"), false) {
                *cmd = Some(PowerCmd::Restore);
            }
            if pill(ui, true, loc::t("Відновити всі схеми", "Restore all plans"), false) {
                *cmd = Some(PowerCmd::RestoreAll);
            }
        });
        if !is_active {
            ui.label(
                RichText::new(loc::t(
                    "Нижче — параметри вибраної схеми; діють, коли вона активна. Подвійний клік — зробити активною.",
                    "Below are the selected plan's settings; they apply while it is active. Double-click to make it active.",
                ))
                .color(chrome::muted())
                .size(12.0),
            );
        }
    });

    // ---- power mode (Balanced only) ----
    if let Some(mode) = snap.mode.filter(|_| snap.active == Some(power_page::BALANCED)) {
        personalize_caption(ui, loc::t("Режим живлення", "Power mode"));
        personalize_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for m in PowerMode::ALL {
                    if pill(ui, true, m.label(), m == mode) && m != mode {
                        *cmd = Some(PowerCmd::Mode(m));
                    }
                }
            });
        });
    }

    } else {
    // ---- display and sleep ----
    personalize_caption(ui, loc::t("Екран і сон", "Screen and sleep"));
    personalize_card(ui, |ui| {
        let rows: [(GUID, GUID, &str, bool); 3] = [
            (power_page::SUB_VIDEO, power_page::VIDEO_IDLE, loc::t("Вимикати дисплей через", "Turn off the display after"), true),
            (power_page::SUB_SLEEP, power_page::STANDBY_IDLE, loc::t("Переводити в режим сну через", "Put the computer to sleep after"), caps.sleep),
            (power_page::SUB_SLEEP, power_page::HIBERNATE_IDLE, loc::t("Гібернація через", "Hibernate after"), caps.hibernate && caps.hiberfile),
        ];
        for (group, setting, label, shown) in rows {
            if !shown {
                continue;
            }
            if let Some(s) = find(snap, group, setting) {
                setting_row(ui, s, caps.battery, true, Some(label), cmd);
            }
        }
        if !caps.sleep {
            ui.label(
                RichText::new(loc::t(
                    "Режим сну цей комп'ютер зараз не підтримує (див. powercfg /a).",
                    "This computer does not support sleep right now (see powercfg /a).",
                ))
                .color(chrome::muted())
                .size(12.0),
            );
        }
    });

    // ---- buttons and lid ----
    personalize_caption(ui, loc::t("Кнопки живлення та кришка", "Power buttons and lid"));
    personalize_card(ui, |ui| {
        let rows: [(GUID, GUID, &str, bool); 4] = [
            (power_page::SUB_BUTTONS, power_page::POWER_BUTTON, loc::t("Кнопка живлення", "Power button"), true),
            (power_page::SUB_BUTTONS, power_page::SLEEP_BUTTON, loc::t("Кнопка сну", "Sleep button"), caps.sleep_button),
            (power_page::SUB_BUTTONS, power_page::LID_ACTION, loc::t("Закриття кришки", "Closing the lid"), caps.lid),
            (power_page::NO_SUBGROUP, power_page::CONSOLE_LOCK, loc::t("Пароль під час пробудження", "Password on wake-up"), true),
        ];
        for (group, setting, label, shown) in rows {
            if !shown {
                continue;
            }
            if let Some(s) = find(snap, group, setting) {
                setting_row(ui, s, caps.battery, false, Some(label), cmd);
            }
        }
    });

    // ---- shutdown settings (HKLM) ----
    personalize_caption(ui, loc::t("Завершення роботи", "Shutdown settings"));
    personalize_card(ui, |ui| {
        let sd = snap.shutdown;
        ui.add_enabled_ui(!state.busy, |ui| {
            let mut check = |ui: &mut egui::Ui, on: bool, label: &str, shown: bool, op: fn(bool) -> AdminOp| {
                if !shown {
                    return;
                }
                let mut value = on;
                if ui.checkbox(&mut value, label).changed() {
                    *cmd = Some(PowerCmd::Admin(op(value)));
                }
            };
            check(ui, caps.hiberfile, loc::t("Гібернація (файл hiberfil.sys)", "Hibernation (hiberfil.sys)"), caps.hibernate, AdminOp::Hibernation);
            check(ui, sd.fast_startup, loc::t("Швидкий запуск", "Fast startup"), caps.hiberfile, AdminOp::FastStartup);
            check(ui, sd.show_sleep, loc::t("«Сон» у меню живлення", "«Sleep» in the power menu"), caps.sleep, AdminOp::ShowSleep);
            check(ui, sd.show_hibernate, loc::t("«Гібернація» у меню живлення", "«Hibernate» in the power menu"), caps.hibernate && caps.hiberfile, AdminOp::ShowHibernate);
            check(ui, sd.show_lock, loc::t("«Заблокувати» у меню живлення", "«Lock» in the power menu"), true, AdminOp::ShowLock);
        });
        ui.label(
            RichText::new(loc::t(
                "Ці параметри спільні для всіх користувачів — потрібні права адміністратора.",
                "These settings are shared by all users — administrator rights are needed.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
    });

    }
    };
    if wide {
        ui.columns(2, |cols| {
            sections(&mut cols[0], 0, cmd);
            sections(&mut cols[1], 1, cmd);
        });
    } else {
        sections(ui, 0, cmd);
        sections(ui, 1, cmd);
    }

    // ---- every setting ----
    personalize_caption(ui, loc::t("Додаткові параметри", "Advanced settings"));
    personalize_card(ui, |ui| {
        let filter_id = ui.id().with("power-filter");
        let hidden_id = ui.id().with("power-hidden");
        let mut filter: String = ui.data(|d| d.get_temp(filter_id)).unwrap_or_default();
        let mut show_hidden: bool = ui.data(|d| d.get_temp(hidden_id)).unwrap_or(false);
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut filter)
                    .hint_text(loc::t("Пошук параметра", "Find a setting"))
                    .desired_width(220.0),
            );
            if edit.changed() {
                ui.data_mut(|d| d.insert_temp(filter_id, filter.clone()));
            }
            if ui.checkbox(&mut show_hidden, loc::t("Приховані", "Hidden")).changed() {
                ui.data_mut(|d| d.insert_temp(hidden_id, show_hidden));
            }
            if pill(ui, true, loc::t("Класичний діалог…", "Classic dialog…"), false) {
                *cmd = Some(PowerCmd::Classic);
            }
        });
        let needle = filter.trim().to_lowercase();
        for group in &snap.groups {
            let shown: Vec<&Setting> = group
                .settings
                .iter()
                .filter(|s| show_hidden || !s.hidden)
                .filter(|s| needle.is_empty() || s.name.to_lowercase().contains(&needle) || group.name.to_lowercase().contains(&needle))
                .collect();
            if shown.is_empty() {
                continue;
            }
            let header = egui::CollapsingHeader::new(RichText::new(&group.name).color(chrome::text()))
                .id_salt(("power-group", group.guid));
            let header = if needle.is_empty() { header } else { header.open(Some(true)) };
            header.show(ui, |ui| {
                for s in shown {
                    setting_row(ui, s, caps.battery, false, None, cmd);
                }
            });
        }
    });
}
