//! «Служби й фонова робота»: telemetry, Delivery Optimization's sharing and background
//! services a weak PC is better without — each row with what it costs, the recommended ones
//! in one UAC run, everything back as it was (`services_page.rs`).

use super::*;
use crate::services_page::{self as services, RowState, Tier, ITEMS};

#[derive(Clone, Default)]
pub(in crate::ui) struct ServicesState {
    pub snap: Option<services::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum ServicesCmd {
    Refresh,
    /// Rows off (`true`) / back (`false`).
    Apply(Vec<(&'static str, bool)>),
    Console,
}

impl ShellApp {
    pub(in crate::ui) fn services_reload(&mut self) {
        if self.services_state.loading {
            return;
        }
        self.services_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = services::snapshot();
            let _ = proxy.send_event(UserEvent::ServicesLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_services_loaded(&mut self, snap: services::Snapshot, event_loop: &ActiveEventLoop) {
        self.services_state.snap = Some(snap);
        self.services_state.loading = false;
        if std::mem::take(&mut self.services_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_services_done(&mut self, result: Result<String, String>) {
        self.services_state.busy = false;
        self.services_state.message = match result {
            Ok(text) => text,
            Err(err) => loc::owned(format!("Частково не застосовано: {err}"), format!("Partly not applied: {err}")),
        };
        self.services_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn apply_services_cmd(&mut self, cmd: ServicesCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            ServicesCmd::Refresh => {
                self.services_state.message.clear();
                self.services_reload();
            }
            ServicesCmd::Apply(changes) => {
                if changes.is_empty() || self.services_state.busy {
                    return;
                }
                // An optional row asks first: its cost is real.
                let costly: Vec<&str> = changes
                    .iter()
                    .filter(|(id, off)| *off && services::item(id).is_some_and(|i| i.tier == Tier::Optional))
                    .filter_map(|(id, _)| services::item(id).map(|i| i.title()))
                    .collect();
                if !costly.is_empty()
                    && !crate::shell_ops::confirm_owned(
                        owner,
                        &loc::owned(
                            format!("Вимкнути «{}»? Що перестане працювати — написано під рядком. Повернути можна тут же.", costly.join("», «")),
                            format!("Turn off «{}»? What stops working is written under the row. It can be put back here.", costly.join("», «")),
                        ),
                        loc::t("Служби", "Services"),
                    )
                {
                    return;
                }
                self.services_state.busy = true;
                self.services_state.message = loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.").into();
                let proxy = self.proxy.clone();
                let n = changes.len();
                std::thread::spawn(move || {
                    let result = services::apply_admin(&changes).map(|_| loc::owned(format!("Застосовано: {n}."), format!("Applied: {n}.")));
                    let _ = proxy.send_event(UserEvent::ServicesDone(result));
                });
            }
            ServicesCmd::Console => services::open_console(),
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn state_text(r: &services::Row) -> (String, Color32) {
    let (text, color) = match r.state {
        RowState::Off => (loc::t("вимкнено", "off"), chrome::selected()),
        RowState::On => (loc::t("як у Windows", "as in Windows"), chrome::text()),
        RowState::Partial => (loc::t("частково", "partly"), Color32::from_rgb(0xF2, 0xB8, 0x4B)),
        RowState::Absent => (loc::t("немає в цій Windows", "not in this Windows"), chrome::muted()),
    };
    let mut text = text.to_string();
    if r.running > 0 {
        text = loc::owned(format!("{text} · працює"), format!("{text} · running"));
    }
    (text, color)
}

pub(in crate::ui) fn paint_services(ui: &mut egui::Ui, state: &ServicesState) -> Option<ServicesCmd> {
    let mut cmd: Option<ServicesCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання служб…", "Reading services…"));
        return cmd;
    };
    let idle = !state.busy;
    let row_of = |id: &str| s.rows.iter().find(|r| r.id == id);
    let pending_safe: Vec<(&'static str, bool)> = ITEMS
        .iter()
        .filter(|i| i.tier == Tier::Safe)
        .filter(|i| row_of(i.id).is_some_and(|r| matches!(r.state, RowState::On | RowState::Partial)))
        .map(|i| (i.id, true))
        .collect();
    // Only what LiteShell changed goes back (a task Windows disabled itself stays so).
    let changed: Vec<(&'static str, bool)> = ITEMS.iter().filter(|i| row_of(i.id).is_some_and(|r| r.journaled)).map(|i| (i.id, false)).collect();
    ui.label(
        RichText::new(loc::t(
            "Фонова робота, яка найбільше гальмує слабкий ПК і без якої Windows працює далі. Під кожним рядком — що перестане працювати. Зміни потребують прав адміністратора; усе повертається як було.",
            "Background work that slows a weak PC most and that Windows runs on without. Under each row — what stops working. Changes need administrator rights; everything goes back as it was.",
        ))
        .color(chrome::muted())
        .size(12.0),
    );
    ui.horizontal_wrapped(|ui| {
        if pill(ui, idle && !pending_safe.is_empty(), &loc::owned(format!("Застосувати рекомендоване ({}) — UAC", pending_safe.len()), format!("Apply the recommended ({}) — UAC", pending_safe.len())), true) {
            cmd = Some(ServicesCmd::Apply(pending_safe.clone()));
        }
        if pill(ui, idle && !changed.is_empty(), loc::t("Повернути все як було — UAC", "Put everything back — UAC"), false) {
            cmd = Some(ServicesCmd::Apply(changed.clone()));
        }
        if pill(ui, true, loc::t("Консоль «Служби»…", "Services console…"), false) {
            cmd = Some(ServicesCmd::Console);
        }
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(ServicesCmd::Refresh);
        }
    });
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-services").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        let mut last_group = "";
        for item in ITEMS {
            let Some(r) = row_of(item.id) else { continue };
            if item.group() != last_group {
                last_group = item.group();
                personalize_caption(ui, last_group);
            }
            personalize_card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(Vec2::new(360.0, 22.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(360.0);
                        ui.label(RichText::new(item.title()).color(chrome::text()).size(13.0).strong());
                    });
                    let (text, color) = state_text(r);
                    ui.allocate_ui_with_layout(Vec2::new(200.0, 22.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(200.0);
                        ui.label(RichText::new(text).color(color).size(12.0));
                    });
                    match r.state {
                        RowState::On | RowState::Partial => {
                            if pill(ui, idle, loc::t("Вимкнути", "Turn off"), false) {
                                cmd = Some(ServicesCmd::Apply(vec![(item.id, true)]));
                            }
                        }
                        _ => {}
                    }
                    if r.journaled && pill(ui, idle, loc::t("Повернути", "Put back"), false) {
                        cmd = Some(ServicesCmd::Apply(vec![(item.id, false)]));
                    }
                });
                ui.label(RichText::new(item.note()).color(chrome::muted()).size(11.0));
            });
        }
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if let Some(err) = &s.error {
        ui.label(RichText::new(err).color(chrome::muted()).size(12.0));
    }
    cmd
}
