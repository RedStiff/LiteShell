//! «Брандмауер Windows» (`firewall.cpl`): the profiles and their switches, the rules with
//! search / filter and an on-off per rule, «Дозволити програму…» (`firewall_page.rs`).

use super::*;
use crate::firewall_page::{self as fw, FwOp, Profile, Rule};

#[derive(Clone, Default)]
pub(in crate::ui) struct FirewallState {
    pub snap: Option<fw::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
    /// The rule shown open (its index in `snap.rules`).
    pub selected: Option<usize>,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum FirewallCmd {
    Refresh,
    Select(usize),
    Admin(Vec<FwOp>),
    AllowApp,
    Restore,
    Advanced,
}

impl ShellApp {
    pub(in crate::ui) fn firewall_reload(&mut self) {
        if self.firewall_state.loading {
            return;
        }
        self.firewall_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = fw::snapshot();
            let _ = proxy.send_event(UserEvent::FirewallLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_firewall_loaded(&mut self, snap: fw::Snapshot, event_loop: &ActiveEventLoop) {
        if self.firewall_state.selected.is_some_and(|i| i >= snap.rules.len()) {
            self.firewall_state.selected = None;
        }
        self.firewall_state.snap = Some(snap);
        self.firewall_state.loading = false;
        if std::mem::take(&mut self.firewall_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_firewall_admin_done(&mut self, result: Result<(), String>) {
        self.firewall_state.busy = false;
        self.firewall_state.message = match result {
            Ok(()) => loc::t("Застосовано.", "Applied.").into(),
            Err(err) => loc::owned(format!("Не застосовано: {err}"), format!("Not applied: {err}")),
        };
        self.firewall_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn firewall_admin(&mut self, ops: Vec<FwOp>) {
        if self.firewall_state.busy || ops.is_empty() {
            return;
        }
        self.firewall_state.busy = true;
        self.firewall_state.message =
            loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.").into();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = fw::apply_admin(&ops);
            let _ = proxy.send_event(UserEvent::FirewallAdminDone(result));
        });
    }

    pub(in crate::ui) fn apply_firewall_cmd(&mut self, cmd: FirewallCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            FirewallCmd::Refresh => {
                self.firewall_state.message.clear();
                self.firewall_reload();
            }
            FirewallCmd::Select(i) => self.firewall_state.selected = Some(i),
            FirewallCmd::Admin(ops) => self.firewall_admin(ops),
            FirewallCmd::AllowApp => {
                let Some(path) = crate::open_with::pick_exe_titled(owner, loc::t("Дозволити програму в брандмауері", "Allow a program through the firewall")) else {
                    return;
                };
                // The networks it may be reached on: the ones connected now (as Windows asks).
                let current = self.firewall_state.snap.as_ref().map_or(0, |s| s.current & 7);
                let profiles = if current == 0 { Profile::Private.bit() } else { current };
                self.firewall_admin(vec![FwOp::AllowApp { path: path.to_string_lossy().to_string(), profiles }]);
            }
            FirewallCmd::Restore => {
                if crate::shell_ops::confirm_owned(
                    owner,
                    loc::t(
                        "Повернути типові параметри брандмауера? Усі додані правила й зміни буде видалено.",
                        "Restore the firewall defaults? Every rule and change you made is removed.",
                    ),
                    loc::t("Відновити типові", "Restore defaults"),
                ) {
                    self.firewall_admin(vec![FwOp::RestoreDefaults]);
                }
            }
            FirewallCmd::Advanced => fw::open_advanced(),
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Direction {
    #[default]
    Inbound,
    Outbound,
    Both,
}

pub(in crate::ui) fn paint_firewall(ui: &mut egui::Ui, state: &FirewallState) -> Option<FirewallCmd> {
    let mut cmd: Option<FirewallCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання параметрів брандмауера…", "Reading the firewall settings…"));
        return cmd;
    };
    if let Some(err) = &snap.error {
        ui.label(RichText::new(loc::owned(format!("Не вдалося прочитати: {err}"), format!("Could not read: {err}"))).color(chrome::text()));
        return cmd;
    }
    let idle = !state.busy;
    // ---- profiles ----
    personalize_caption(ui, loc::t("Профілі мереж", "Network profiles"));
    let wide = ui.available_width() >= 720.0;
    let mut profile_card = |ui: &mut egui::Ui, p: Profile, st: &fw::ProfileState| {
        personalize_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(p.label()).color(chrome::text()).size(13.0).strong());
                if snap.current & p.bit() != 0 {
                    ui.label(RichText::new(loc::t("● підключено", "● connected")).color(chrome::selected()).size(11.0));
                }
            });
            ui.add_enabled_ui(idle, |ui| {
                let mut on = st.enabled;
                if ui.checkbox(&mut on, loc::t("Брандмауер увімкнено", "Firewall on")).changed() {
                    cmd = Some(FirewallCmd::Admin(vec![FwOp::Enabled(p, on)]));
                }
                ui.add_enabled_ui(st.enabled, |ui| {
                    let mut block = st.block_all_inbound;
                    if ui.checkbox(&mut block, loc::t("Блокувати всі вхідні підключення", "Block all incoming connections")).changed() {
                        cmd = Some(FirewallCmd::Admin(vec![FwOp::BlockAllInbound(p, block)]));
                    }
                    let mut notify = st.notify;
                    if ui.checkbox(&mut notify, loc::t("Сповіщати, коли програму заблоковано", "Notify when a program is blocked")).changed() {
                        cmd = Some(FirewallCmd::Admin(vec![FwOp::Notify(p, notify)]));
                    }
                });
            });
            let text = |allowed: bool| if allowed { loc::t("дозволено", "allowed") } else { loc::t("блоковано", "blocked") };
            ui.label(
                RichText::new(loc::owned(
                    format!("Без правила: вхідні — {}, вихідні — {}", text(st.inbound_allowed), text(st.outbound_allowed)),
                    format!("With no rule: inbound {}, outbound {}", text(st.inbound_allowed), text(st.outbound_allowed)),
                ))
                .color(chrome::muted())
                .size(11.0),
            );
        });
    };
    if wide {
        ui.columns(3, |cols| {
            for (i, (p, st)) in snap.profiles.iter().enumerate() {
                profile_card(&mut cols[i.min(2)], *p, st);
            }
        });
    } else {
        for (p, st) in &snap.profiles {
            profile_card(ui, *p, st);
            ui.add_space(4.0);
        }
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if pill(ui, idle, loc::t("Дозволити програму…", "Allow a program…"), true) {
            cmd = Some(FirewallCmd::AllowApp);
        }
        if pill(ui, true, loc::t("Розширені параметри…", "Advanced settings…"), false) {
            cmd = Some(FirewallCmd::Advanced);
        }
        if pill(ui, idle, loc::t("Відновити типові…", "Restore defaults…"), false) {
            cmd = Some(FirewallCmd::Restore);
        }
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(FirewallCmd::Refresh);
        }
    });

    // ---- rules ----
    personalize_caption(ui, loc::t("Правила", "Rules"));
    let search_id = egui::Id::new("liteshell-fw-search");
    let dir_id = egui::Id::new("liteshell-fw-direction");
    let on_id = egui::Id::new("liteshell-fw-enabled-only");
    let mut search: String = ui.data(|d| d.get_temp(search_id)).unwrap_or_default();
    let mut dir: Direction = ui.data(|d| d.get_temp(dir_id)).unwrap_or_default();
    let mut enabled_only: bool = ui.data(|d| d.get_temp(on_id)).unwrap_or(false);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add(
                egui::TextEdit::singleline(&mut search)
                    .hint_text(loc::t("Пошук правил (назва, програма, група)", "Search rules (name, program, group)"))
                    .min_size(Vec2::new(0.0, 28.0))
                    .vertical_align(Align::Center)
                    .desired_width((ui.available_width() - 360.0).clamp(200.0, 420.0)),
            )
            .changed()
        {
            ui.data_mut(|d| d.insert_temp(search_id, search.clone()));
        }
        for (d, label) in [
            (Direction::Inbound, loc::t("Вхідні", "Inbound")),
            (Direction::Outbound, loc::t("Вихідні", "Outbound")),
            (Direction::Both, loc::t("Усі", "All")),
        ] {
            if pill(ui, true, label, dir == d) && dir != d {
                dir = d;
                ui.data_mut(|m| m.insert_temp(dir_id, d));
            }
        }
        if ui.checkbox(&mut enabled_only, loc::t("Лише увімкнені", "Enabled only")).changed() {
            ui.data_mut(|d| d.insert_temp(on_id, enabled_only));
        }
    });
    let needle = search.trim().to_lowercase();
    let shown: Vec<(usize, &Rule)> = snap
        .rules
        .iter()
        .enumerate()
        .filter(|(_, r)| match dir {
            Direction::Inbound => r.inbound,
            Direction::Outbound => !r.inbound,
            Direction::Both => true,
        })
        .filter(|(_, r)| !enabled_only || r.enabled)
        .filter(|(_, r)| {
            needle.is_empty()
                || r.name.to_lowercase().contains(&needle)
                || r.app.to_lowercase().contains(&needle)
                || r.group.to_lowercase().contains(&needle)
        })
        .collect();
    ui.label(
        RichText::new(loc::owned(format!("Правил: {} з {}", shown.len(), snap.rules.len()), format!("Rules: {} of {}", shown.len(), snap.rules.len())))
            .color(chrome::muted())
            .size(12.0),
    );
    // The open rule: its details and switch over the list.
    if let Some(r) = state.selected.and_then(|i| snap.rules.get(i)) {
        personalize_card(ui, |ui| paint_rule_details(ui, r, idle, &mut cmd));
    }
    rule_header(ui);
    const ROW_DIP: f32 = 26.0;
    let body = (ui.available_height() - FOOTER_DIP).max(140.0);
    egui::ScrollArea::vertical()
        .id_salt("liteshell-fw-rules")
        .max_height(body)
        .min_scrolled_height(body)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_DIP, shown.len(), |ui, range| {
            for &(i, r) in &shown[range] {
                paint_rule_row(ui, state, i, r, idle, &mut cmd);
            }
        });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}

const COL_ON_DIP: f32 = 28.0;
const COL_PROFILES_DIP: f32 = 130.0;
const COL_ACTION_DIP: f32 = 90.0;
const COL_PROTO_DIP: f32 = 76.0;
/// The rule list's scroll bar (and its gap): the header leaves it out.
const SCROLLBAR_DIP: f32 = 14.0;

fn col(ui: &mut egui::Ui, width: f32, text: RichText) {
    ui.allocate_ui_with_layout(Vec2::new(width, 20.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(width);
        ui.add(egui::Label::new(text).truncate());
    });
}

fn name_width(ui: &egui::Ui) -> f32 {
    let gaps = 5.0 * ui.spacing().item_spacing.x;
    // 12: the row frame's margins.
    let rest = ui.available_width() - COL_ON_DIP - COL_PROFILES_DIP - COL_ACTION_DIP - COL_PROTO_DIP - gaps - 12.0;
    // Name and group share what is left, the name more.
    (rest * 0.6).max(120.0)
}

fn rule_header(ui: &mut egui::Ui) {
    // The rows' own frame, and the width the list leaves beside its scroll bar: the columns
    // line up with the rows.
    let width = ui.available_width() - SCROLLBAR_DIP;
    ui.allocate_ui_with_layout(Vec2::new(width, 24.0), Layout::top_down(Align::Min), |ui| {
    ui.set_width(width);
    Frame::new().inner_margin(egui::Margin::symmetric(6, 1)).show(ui, |ui| {
    ui.set_width(ui.available_width());
    ui.horizontal(|ui| {
        let name_w = name_width(ui);
        let group_w = (ui.available_width() - name_w - COL_ON_DIP - COL_PROFILES_DIP - COL_ACTION_DIP - COL_PROTO_DIP - 5.0 * ui.spacing().item_spacing.x).max(60.0);
        let m = |t: &str| RichText::new(t).color(chrome::muted()).size(12.0);
        col(ui, COL_ON_DIP, m(""));
        col(ui, name_w, m(loc::t("Назва", "Name")));
        col(ui, group_w, m(loc::t("Група", "Group")));
        col(ui, COL_PROFILES_DIP, m(loc::t("Профілі", "Profiles")));
        col(ui, COL_ACTION_DIP, m(loc::t("Дія", "Action")));
        col(ui, COL_PROTO_DIP, m(loc::t("Протокол", "Protocol")));
    });
    });
    });
}

fn paint_rule_row(ui: &mut egui::Ui, state: &FirewallState, index: usize, r: &Rule, idle: bool, cmd: &mut Option<FirewallCmd>) {
    let open = state.selected == Some(index);
    let fill = if open { chrome::elevated() } else { Color32::TRANSPARENT };
    let row = Frame::new()
        .fill(fill)
        .corner_radius(chrome::row_rounding())
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let name_w = name_width(ui);
                let group_w = (ui.available_width() - name_w - COL_ON_DIP - COL_PROFILES_DIP - COL_ACTION_DIP - COL_PROTO_DIP - 5.0 * ui.spacing().item_spacing.x).max(60.0);
                ui.allocate_ui_with_layout(Vec2::new(COL_ON_DIP, 22.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(COL_ON_DIP);
                    let mut on = r.enabled;
                    if ui.add_enabled(idle, egui::Checkbox::without_text(&mut on)).changed() {
                        *cmd = Some(FirewallCmd::Admin(vec![r.switch(on)]));
                    }
                });
                let text = if r.enabled { chrome::text() } else { chrome::muted() };
                col(ui, name_w, RichText::new(&r.name).color(text).size(13.0));
                col(ui, group_w, RichText::new(r.group_label()).color(chrome::muted()).size(12.0));
                col(ui, COL_PROFILES_DIP, RichText::new(r.profiles_label()).color(chrome::muted()).size(12.0));
                let (action, color) = if r.allow { (loc::t("Дозволити", "Allow"), chrome::muted()) } else { (loc::t("Блокувати", "Block"), chrome::text()) };
                col(ui, COL_ACTION_DIP, RichText::new(action).color(color).size(12.0));
                col(ui, COL_PROTO_DIP, RichText::new(r.protocol_label()).color(chrome::muted()).size(12.0));
            });
        })
        .response
        .interact(egui::Sense::click());
    if row.clicked() && !open {
        *cmd = Some(FirewallCmd::Select(index));
    }
}

fn paint_rule_details(ui: &mut egui::Ui, r: &Rule, idle: bool, cmd: &mut Option<FirewallCmd>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&r.name).color(chrome::text()).size(14.0).strong());
        let label = if r.enabled { loc::t("Вимкнути правило", "Disable rule") } else { loc::t("Увімкнути правило", "Enable rule") };
        if pill(ui, idle, label, !r.enabled) {
            *cmd = Some(FirewallCmd::Admin(vec![r.switch(!r.enabled)]));
        }
    });
    let row = |ui: &mut egui::Ui, label: &str, value: &str| {
        if value.is_empty() {
            return;
        }
        ui.horizontal_top(|ui| {
            col(ui, 130.0, RichText::new(label).color(chrome::muted()).size(12.0));
            ui.add(egui::Label::new(RichText::new(value).color(chrome::text()).size(12.0)).wrap());
        });
    };
    let dir = if r.inbound { loc::t("вхідне", "inbound") } else { loc::t("вихідне", "outbound") };
    row(ui, loc::t("Напрямок", "Direction"), dir);
    row(ui, loc::t("Програма", "Program"), &r.app);
    row(ui, loc::t("Служба", "Service"), &r.service);
    row(ui, loc::t("Локальні порти", "Local ports"), &r.local_ports);
    row(ui, loc::t("Віддалені порти", "Remote ports"), &r.remote_ports);
    row(ui, loc::t("Опис", "Description"), &r.description);
}
