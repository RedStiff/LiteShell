//! «Безпека й обслуговування»: Defender and the antivirus, the firewall, UAC, SmartScreen,
//! the last threats, a quick scan and a signature update, and the maintenance tools
//! (`security_page.rs`).

use super::*;
use crate::security_page::{self as security, Tool};

#[derive(Clone, Default)]
pub(in crate::ui) struct SecurityState {
    pub snap: Option<security::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum SecurityCmd {
    Refresh,
    QuickScan,
    UpdateSignatures,
    Tool(Tool),
    Firewall,
    Update,
    Services,
}

impl ShellApp {
    pub(in crate::ui) fn security_reload(&mut self) {
        if self.security_state.loading {
            return;
        }
        self.security_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = security::snapshot();
            let _ = proxy.send_event(UserEvent::SecurityLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_security_loaded(&mut self, snap: security::Snapshot, event_loop: &ActiveEventLoop) {
        self.security_state.snap = Some(snap);
        self.security_state.loading = false;
        if std::mem::take(&mut self.security_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_security_done(&mut self, result: Result<String, String>) {
        self.security_state.busy = false;
        self.security_state.message = match result {
            Ok(text) => text,
            Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
        };
        self.security_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn security_job(&mut self, waiting: &str, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.security_state.busy {
            return;
        }
        self.security_state.busy = true;
        self.security_state.message = waiting.to_string();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = job();
            let _ = proxy.send_event(UserEvent::SecurityDone(result));
        });
    }

    pub(in crate::ui) fn apply_security_cmd(&mut self, cmd: SecurityCmd, event_loop: &ActiveEventLoop) {
        match cmd {
            SecurityCmd::Refresh => {
                self.security_state.message.clear();
                self.security_reload();
            }
            SecurityCmd::QuickScan => self.security_job(loc::t("Швидке сканування… (кілька хвилин)", "Quick scan… (a few minutes)"), || {
                security::quick_scan().map(|_| loc::t("Швидке сканування завершено.", "The quick scan is done.").to_string())
            }),
            SecurityCmd::UpdateSignatures => self.security_job(loc::t("Оновлення визначень…", "Updating definitions…"), || {
                security::update_signatures().map(|_| loc::t("Визначення оновлено.", "Definitions updated.").to_string())
            }),
            SecurityCmd::Tool(t) => security::open_tool(t),
            SecurityCmd::Firewall => {
                self.open_sys_page(SysPage::Firewall, event_loop);
                return;
            }
            SecurityCmd::Update => {
                self.open_sys_page(SysPage::Update, event_loop);
                return;
            }
            SecurityCmd::Services => {
                self.open_sys_page(SysPage::Services, event_loop);
                return;
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn status(ui: &mut egui::Ui, label: &str, ok: bool, text: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(260.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(260.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
        });
        let color = if ok { chrome::selected() } else { Color32::from_rgb(0xF2, 0xB8, 0x4B) };
        ui.label(RichText::new(text).color(color).size(13.0));
    });
}

fn days(d: Option<u32>) -> String {
    match d {
        None => loc::t("ніколи", "never").into(),
        Some(0) => loc::t("сьогодні", "today").into(),
        Some(1) => loc::t("вчора", "yesterday").into(),
        Some(n) => loc::owned(format!("{n} дн. тому"), format!("{n} days ago")),
    }
}

pub(in crate::ui) fn paint_security(ui: &mut egui::Ui, state: &SecurityState) -> Option<SecurityCmd> {
    let mut cmd: Option<SecurityCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Перевірка стану захисту…", "Checking protection…"));
        return cmd;
    };
    let idle = !state.busy;
    let yes_no = |b: bool| if b { loc::t("увімкнено", "on") } else { loc::t("вимкнено", "off") };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-security").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        personalize_caption(ui, loc::t("Захист від вірусів і загроз", "Virus & threat protection"));
        personalize_card(ui, |ui| {
            match &s.defender {
                Some(d) => {
                    let mode = if d.mode.eq_ignore_ascii_case("Normal") { loc::t("основний захист", "the main protection").to_string() } else { d.mode.clone() };
                    status(ui, "Microsoft Defender", d.antivirus, &mode);
                    status(ui, loc::t("Захист у реальному часі", "Real-time protection"), d.realtime, yes_no(d.realtime));
                    status(ui, loc::t("Захист від втручання", "Tamper protection"), d.tamper, yes_no(d.tamper));
                    status(ui, loc::t("Визначення загроз", "Threat definitions"), !d.signatures_updated.is_empty(), &format!("{} · {}", d.signatures_version, d.signatures_updated));
                    status(ui, loc::t("Швидке сканування", "Quick scan"), d.quick_scan_age_days.is_some_and(|n| n <= 7), &days(d.quick_scan_age_days));
                    status(ui, loc::t("Повне сканування", "Full scan"), true, &days(d.full_scan_age_days));
                }
                None => {
                    ui.label(RichText::new(loc::t("Стан Microsoft Defender недоступний.", "Microsoft Defender's state is not available.")).color(chrome::muted()).size(13.0));
                }
            }
            for av in s.antivirus.iter().filter(|a| !a.name.eq_ignore_ascii_case("Windows Defender")) {
                let text = match (av.enabled, av.up_to_date) {
                    (true, true) => loc::t("увімкнено, визначення актуальні", "on, up to date"),
                    (true, false) => loc::t("увімкнено, визначення застарілі", "on, definitions out of date"),
                    _ => loc::t("вимкнено", "off"),
                };
                status(ui, &av.name, av.enabled && av.up_to_date, text);
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if s.defender.is_some() {
                    if pill(ui, idle, loc::t("Швидке сканування", "Quick scan"), true) {
                        cmd = Some(SecurityCmd::QuickScan);
                    }
                    if pill(ui, idle, loc::t("Оновити визначення", "Update definitions"), false) {
                        cmd = Some(SecurityCmd::UpdateSignatures);
                    }
                }
            });
        });
        personalize_caption(ui, loc::t("Журнал захисту", "Protection history"));
        personalize_card(ui, |ui| {
            if s.threats.is_empty() {
                ui.label(RichText::new(loc::t("Загроз не виявлено.", "No threats found.")).color(chrome::muted()).size(13.0));
            }
            for t in &s.threats {
                let name = if t.name.is_empty() { loc::t("загроза", "threat") } else { t.name.as_str() };
                status(ui, &t.when, t.resolved, &format!("{name} — {}", if t.resolved { loc::t("знешкоджено", "removed") } else { loc::t("потребує уваги", "needs attention") }));
                if !t.resources.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&t.resources).color(chrome::muted()).size(11.0)).truncate());
                }
            }
        });
        personalize_caption(ui, loc::t("Захист системи", "System protection"));
        personalize_card(ui, |ui| {
            match s.firewall {
                Some((on, all)) => status(ui, loc::t("Брандмауер Windows", "Windows Firewall"), on == all, &loc::owned(format!("увімкнено для {on} з {all} профілів"), format!("on for {on} of {all} profiles"))),
                None => status(ui, loc::t("Брандмауер Windows", "Windows Firewall"), false, loc::t("стан невідомий", "state unknown")),
            }
            status(ui, loc::t("Контроль облікових записів (UAC)", "User Account Control"), s.uac.safe(), s.uac.label());
            if !s.smartscreen.is_empty() {
                let on = !s.smartscreen.eq_ignore_ascii_case("Off");
                let text = match s.smartscreen.to_ascii_lowercase().as_str() {
                    "warn" => loc::t("попереджати", "warn"),
                    "requireadmin" => loc::t("потрібне схвалення адміністратора", "admin approval"),
                    "off" => loc::t("вимкнено", "off"),
                    _ => s.smartscreen.as_str(),
                };
                status(ui, "SmartScreen", on, text);
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if pill(ui, true, loc::t("Брандмауер…", "Firewall…"), false) {
                    cmd = Some(SecurityCmd::Firewall);
                }
                if pill(ui, true, loc::t("Параметри UAC…", "UAC settings…"), false) {
                    cmd = Some(SecurityCmd::Tool(Tool::UacSettings));
                }
                if pill(ui, true, loc::t("Оновлення Windows…", "Windows Update…"), false) {
                    cmd = Some(SecurityCmd::Update);
                }
                if pill(ui, true, loc::t("Служби й фонова робота…", "Services and background work…"), false) {
                    cmd = Some(SecurityCmd::Services);
                }
            });
        });
        personalize_caption(ui, loc::t("Обслуговування", "Maintenance"));
        personalize_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (t, label) in [
                    (Tool::Reliability, loc::t("Журнал стабільності системи", "Reliability history")),
                    (Tool::DiskCleanup, loc::t("Очищення диска", "Disk Cleanup")),
                    (Tool::Optimize, loc::t("Оптимізація дисків", "Optimize drives")),
                    (Tool::RestorePoint, loc::t("Точки відновлення…", "Restore points…")),
                    (Tool::SystemRestore, loc::t("Відновлення системи", "System Restore")),
                    (Tool::RecoveryDrive, loc::t("Диск відновлення", "Recovery drive")),
                    (Tool::EventViewer, loc::t("Перегляд подій", "Event Viewer")),
                    (Tool::MemoryTest, loc::t("Перевірка пам'яті", "Memory Diagnostic")),
                ] {
                    if pill(ui, true, label, false) {
                        cmd = Some(SecurityCmd::Tool(t));
                    }
                }
            });
        });
        ui.add_space(4.0);
        if pill(ui, !state.loading && idle, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(SecurityCmd::Refresh);
        }
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    } else if let Some(err) = &s.error {
        ui.label(RichText::new(err).color(chrome::muted()).size(12.0));
    }
    cmd
}
