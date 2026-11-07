//! «Програми за замовчуванням»: what opens each common kind of file; «Змінити…» is LiteShell's
//! own picker (`defaults_page.rs`).

use super::*;
use crate::defaults_page::{self as defaults, GROUPS};

#[derive(Clone, Default)]
pub(in crate::ui) struct DefaultsState {
    pub snap: Option<defaults::Snapshot>,
    pub loading: bool,
    pub show_when_loaded: bool,
    pub message: String,
    /// The «інший тип» box.
    pub custom: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum DefaultsCmd {
    Refresh,
    Change { ext: String, label: String },
    Forget(String),
    Settings,
    CustomText(String),
    LookUp,
}

impl ShellApp {
    pub(in crate::ui) fn defaults_reload(&mut self) {
        if self.defaults_state.loading {
            return;
        }
        self.defaults_state.loading = true;
        let custom = defaults::normalize_ext(&self.defaults_state.custom);
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = defaults::snapshot(custom);
            let _ = proxy.send_event(UserEvent::DefaultsLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_defaults_loaded(&mut self, snap: defaults::Snapshot, event_loop: &ActiveEventLoop) {
        self.defaults_state.snap = Some(snap);
        self.defaults_state.loading = false;
        if std::mem::take(&mut self.defaults_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn apply_defaults_cmd(&mut self, cmd: DefaultsCmd) {
        match cmd {
            DefaultsCmd::Refresh => {
                self.defaults_state.message.clear();
                self.defaults_reload();
            }
            DefaultsCmd::Change { ext, label } => {
                self.defaults_state.message.clear();
                defaults::change(&ext, &label);
            }
            DefaultsCmd::Forget(ext) => {
                self.defaults_state.message = if crate::open_with::forget_choice(&ext) {
                    loc::owned(format!("Для {ext} знову діє вибір Windows."), format!("Windows' choice applies to {ext} again."))
                } else {
                    String::new()
                };
                self.defaults_reload();
            }
            DefaultsCmd::Settings => defaults::open_settings(),
            DefaultsCmd::CustomText(text) => self.defaults_state.custom = text,
            DefaultsCmd::LookUp => {
                if defaults::normalize_ext(&self.defaults_state.custom).is_none() {
                    self.defaults_state.message = loc::t("Введіть розширення, наприклад .log", "Type an extension, like .log").into();
                } else {
                    self.defaults_state.message.clear();
                    self.defaults_reload();
                }
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

/// One type: its name, the program, «Змінити…» (and «Скинути» for LiteShell's own choice).
fn type_row(ui: &mut egui::Ui, label: &str, row: Option<&defaults::Row>, scheme: bool, ext: &str, cmd: &mut Option<DefaultsCmd>) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(220.0, 28.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(220.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
        });
        let (text, color) = match row.filter(|r| !r.program.is_empty()) {
            Some(r) if r.own => (loc::owned(format!("{} (LiteShell)", r.program), format!("{} (LiteShell)", r.program)), chrome::text()),
            Some(r) => (r.program.clone(), chrome::text()),
            None => (loc::t("не вибрано", "not set").to_string(), chrome::muted()),
        };
        ui.allocate_ui_with_layout(Vec2::new(300.0, 28.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(300.0);
            ui.add(egui::Label::new(RichText::new(text).color(color).size(13.0)).truncate());
        });
        if scheme {
            if pill(ui, true, loc::t("У Параметрах Windows…", "In Windows Settings…"), false) {
                *cmd = Some(DefaultsCmd::Settings);
            }
        } else {
            if pill(ui, true, loc::t("Змінити…", "Change…"), false) {
                *cmd = Some(DefaultsCmd::Change { ext: ext.to_string(), label: label.to_string() });
            }
            if row.is_some_and(|r| r.own) && pill(ui, true, loc::t("Скинути", "Reset"), false) {
                *cmd = Some(DefaultsCmd::Forget(ext.to_string()));
            }
        }
    });
}

pub(in crate::ui) fn paint_defaults(ui: &mut egui::Ui, state: &DefaultsState) -> Option<DefaultsCmd> {
    let mut cmd: Option<DefaultsCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання асоціацій…", "Reading associations…"));
        return cmd;
    };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-defaults").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        ui.label(
            RichText::new(loc::t(
                "Програма, якою відкриваються файли кожного типу. «Змінити…» — вибір LiteShell, він же стає типовим і для Windows. Програму для веб-посилань і пошти Windows дозволяє вибрати лише у своїх Параметрах.",
                "The program each kind of file opens with. «Change…» is LiteShell's picker; the choice becomes Windows' default too. Windows lets only its own Settings change web links and e-mail.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        for (uk, en, kinds) in GROUPS {
            personalize_caption(ui, loc::t(uk, en));
            personalize_card(ui, |ui| {
                for k in kinds.iter() {
                    let row = s.rows.iter().find(|r| r.ext == k.ext);
                    type_row(ui, k.label(), row, k.scheme(), k.ext, &mut cmd);
                }
            });
        }
        personalize_caption(ui, loc::t("Інший тип файлу", "Another file type"));
        personalize_card(ui, |ui| {
            ui.horizontal(|ui| {
                let mut text = state.custom.clone();
                let edit = ui.add(egui::TextEdit::singleline(&mut text).hint_text(".log").desired_width(160.0));
                if edit.changed() {
                    cmd = Some(DefaultsCmd::CustomText(text));
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if pill(ui, !state.loading, loc::t("Показати", "Show"), false) || enter {
                    cmd = Some(DefaultsCmd::LookUp);
                }
            });
            if let Some(r) = &s.custom {
                type_row(ui, &r.ext, Some(r), false, &r.ext, &mut cmd);
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
                cmd = Some(DefaultsCmd::Refresh);
            }
            if pill(ui, true, loc::t("Параметри Windows: програми за замовчуванням…", "Windows Settings: default apps…"), false) {
                cmd = Some(DefaultsCmd::Settings);
            }
        });
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}
