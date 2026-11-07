//! «Система»: the device's and Windows' specifications, Windows' System Properties dialogs
//! (`system_page.rs`).

use super::*;
use crate::system_page::{self as sys, Dialog};

#[derive(Clone, Default)]
pub(in crate::ui) struct SystemState {
    pub snap: Option<sys::Snapshot>,
    pub loading: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum SystemCmd {
    Dialog(Dialog),
    DeviceManager,
    Copy,
}

impl ShellApp {
    pub(in crate::ui) fn system_reload(&mut self) {
        if self.system_state.loading {
            return;
        }
        self.system_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = sys::snapshot();
            let _ = proxy.send_event(UserEvent::SystemLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_system_loaded(&mut self, snap: sys::Snapshot, event_loop: &ActiveEventLoop) {
        self.system_state.snap = Some(snap);
        self.system_state.loading = false;
        if std::mem::take(&mut self.system_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn apply_system_cmd(&mut self, cmd: SystemCmd) {
        match cmd {
            SystemCmd::Dialog(d) => sys::open_dialog(d),
            SystemCmd::DeviceManager => crate::devices_page::open_device_manager(),
            SystemCmd::Copy => {
                if let Some(s) = &self.system_state.snap {
                    self.system_state.message = if crate::clip_history::set_text(&sys::details_text(s)) {
                        loc::t("Відомості скопійовано.", "Details copied.").into()
                    } else {
                        loc::t("Не вдалося скопіювати.", "Could not copy.").into()
                    };
                }
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn row(ui: &mut egui::Ui, label: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(190.0, 18.0), Layout::left_to_right(Align::Min), |ui| {
            ui.set_width(190.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
        });
        ui.add(egui::Label::new(RichText::new(value).color(chrome::text()).size(13.0)).wrap());
    });
}

pub(in crate::ui) fn paint_system(ui: &mut egui::Ui, state: &SystemState) -> Option<SystemCmd> {
    let mut cmd: Option<SystemCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання відомостей…", "Reading details…"));
        return cmd;
    };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-system").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        ui.label(RichText::new(&s.computer_name).color(chrome::text()).size(20.0).strong());
        let model = [s.manufacturer.as_str(), s.model.as_str()].iter().filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("System manufacturer") && !x.eq_ignore_ascii_case("System Product Name")).copied().collect::<Vec<_>>().join(" ");
        if !model.is_empty() {
            ui.label(RichText::new(model).color(chrome::muted()).size(13.0));
        }
        ui.add_space(6.0);
        personalize_caption(ui, loc::t("Характеристики пристрою", "Device specifications"));
        personalize_card(ui, |ui| {
            row(ui, loc::t("Ім'я пристрою", "Device name"), &s.computer_name);
            row(ui, loc::t("Процесор", "Processor"), &format!("{} ({})", s.processor, s.cores));
            row(
                ui,
                loc::t("Встановлена пам'ять", "Installed RAM"),
                &loc::owned(
                    format!("{} ({} доступно)", crate::network_page::bytes_label(s.memory_installed), crate::network_page::bytes_label(s.memory_usable)),
                    format!("{} ({} usable)", crate::network_page::bytes_label(s.memory_installed), crate::network_page::bytes_label(s.memory_usable)),
                ),
            );
            row(ui, loc::t("Відеоадаптери", "Graphics"), &s.graphics.join(", "));
            row(ui, loc::t("Тип системи", "System type"), &s.system_type);
            row(ui, loc::t("Код пристрою", "Device ID"), &s.device_id);
            row(ui, loc::t("Код продукту", "Product ID"), &s.product_id);
            row(ui, loc::t("Працює без перерви", "Up time"), &sys::uptime_label(s.uptime_secs));
        });
        personalize_caption(ui, loc::t("Характеристики Windows", "Windows specifications"));
        personalize_card(ui, |ui| {
            row(ui, loc::t("Випуск", "Edition"), &s.edition);
            row(ui, loc::t("Версія", "Version"), &s.version);
            row(ui, loc::t("Збірка ОС", "OS build"), &s.build);
            row(ui, loc::t("Дата встановлення", "Installed on"), &s.installed);
            row(ui, loc::t("Зареєстрований власник", "Registered owner"), &s.owner);
        });
        personalize_caption(ui, loc::t("Пов'язані параметри", "Related settings"));
        ui.horizontal_wrapped(|ui| {
            for (d, label) in [
                (Dialog::ComputerName, loc::t("Ім'я комп'ютера й домен…", "Computer name and domain…")),
                (Dialog::Advanced, loc::t("Додаткові параметри системи…", "Advanced system settings…")),
                (Dialog::Performance, loc::t("Швидкодія…", "Performance…")),
                (Dialog::Protection, loc::t("Захист системи…", "System protection…")),
                (Dialog::Remote, loc::t("Віддалений доступ…", "Remote settings…")),
            ] {
                if pill(ui, true, label, false) {
                    cmd = Some(SystemCmd::Dialog(d));
                }
            }
            if pill(ui, true, loc::t("Диспетчер пристроїв", "Device Manager"), false) {
                cmd = Some(SystemCmd::DeviceManager);
            }
            if pill(ui, true, loc::t("Копіювати відомості", "Copy details"), true) {
                cmd = Some(SystemCmd::Copy);
            }
        });
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    }
    cmd
}
