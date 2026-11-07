//! «Пристрої та принтери»: device and printer tiles, the selected one's actions
//! (`devices_page.rs`).

use super::*;
use crate::devices_page::{self as dev, Device, Printer, PrinterDialog};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Selected {
    Device(GUID),
    Printer(String),
}

#[derive(Clone, Default)]
pub(in crate::ui) struct DevicesState {
    pub snap: Option<dev::Snapshot>,
    pub loading: bool,
    pub show_when_loaded: bool,
    pub message: String,
    pub selected: Option<Selected>,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum DevicesCmd {
    Refresh,
    Select(Selected),
    DeviceProperties(String),
    DeviceManager,
    AddDevice,
    AddPrinter,
    SetDefault(String),
    Printer(PrinterDialog, String),
}

impl ShellApp {
    pub(in crate::ui) fn devices_reload(&mut self) {
        if self.devices_state.loading {
            return;
        }
        self.devices_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = dev::snapshot();
            let _ = proxy.send_event(UserEvent::DevicesLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_devices_loaded(&mut self, snap: dev::Snapshot, event_loop: &ActiveEventLoop) {
        self.devices_state.snap = Some(snap);
        self.devices_state.loading = false;
        if std::mem::take(&mut self.devices_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn printer(&self, name: &str) -> Option<Printer> {
        self.devices_state.snap.as_ref()?.printers.iter().find(|p| p.name == name).cloned()
    }

    pub(in crate::ui) fn apply_devices_cmd(&mut self, cmd: DevicesCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            DevicesCmd::Refresh => {
                self.devices_state.message.clear();
                self.devices_reload();
            }
            DevicesCmd::Select(s) => self.devices_state.selected = Some(s),
            DevicesCmd::DeviceProperties(id) => dev::open_properties(&id),
            DevicesCmd::DeviceManager => dev::open_device_manager(),
            DevicesCmd::AddDevice => dev::add_device(),
            DevicesCmd::AddPrinter => dev::add_printer(),
            DevicesCmd::SetDefault(name) => {
                self.devices_state.message = match dev::set_default(&name) {
                    Ok(()) => loc::owned(format!("«{name}» — типовий принтер."), format!("«{name}» is the default printer.")),
                    Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
                };
                self.devices_reload();
            }
            DevicesCmd::Printer(dialog, name) => {
                let Some(p) = self.printer(&name) else { return };
                if dialog == PrinterDialog::Remove
                    && !crate::shell_ops::confirm_owned(
                        owner,
                        &loc::owned(format!("Видалити принтер «{name}»?"), format!("Remove the printer «{name}»?")),
                        loc::t("Видалити принтер", "Remove printer"),
                    )
                {
                    return;
                }
                dev::open_printer_dialog(dialog, &p);
                if dialog == PrinterDialog::Remove {
                    self.devices_state.selected = None;
                    // The spooler takes a moment; the list is read again after it.
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        let _ = proxy.send_event(UserEvent::DevicesLoaded(dev::snapshot()));
                    });
                    self.devices_state.loading = true;
                }
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

const TILE_W_DIP: f32 = 220.0;
const TILE_H_DIP: f32 = 64.0;

/// One tile: icon, name, a muted line; `true` when clicked.
fn tile(ui: &mut egui::Ui, icon: PageIcon, name: &str, line: &str, line_color: Color32, selected: bool) -> egui::Response {
    let fill = if selected { chrome::elevated() } else { chrome::panel() };
    // A fixed size: the tiles line up in the grid whatever their names.
    ui.allocate_ui_with_layout(Vec2::new(TILE_W_DIP, TILE_H_DIP), Layout::left_to_right(Align::Center), |ui| {
    Frame::new()
        .fill(fill)
        .corner_radius(chrome::row_rounding())
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_size(Vec2::new(TILE_W_DIP - 20.0, TILE_H_DIP - 16.0));
            ui.set_max_size(Vec2::new(TILE_W_DIP - 20.0, TILE_H_DIP - 16.0));
            ui.horizontal(|ui| {
                let size = Vec2::splat(32.0);
                match crate::page_icons::atlas_icon(ui.ctx(), icon, size.x) {
                    Some(i) => {
                        ui.add(i.image(size));
                    }
                    None => {
                        ui.allocate_exact_size(size, egui::Sense::hover());
                    }
                }
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(name).color(chrome::text()).size(13.0)).truncate());
                    ui.add(egui::Label::new(RichText::new(line).color(line_color).size(11.0)).truncate());
                });
            });
        })
        .response
        .interact(egui::Sense::click())
    })
    .inner
}

/// `count` tiles in rows as wide as the page allows.
fn tile_grid(ui: &mut egui::Ui, count: usize, mut each: impl FnMut(&mut egui::Ui, usize)) {
    let gap = ui.spacing().item_spacing.x;
    let per_row = (((ui.available_width() + gap) / (TILE_W_DIP + gap)).floor() as usize).max(1);
    for start in (0..count).step_by(per_row) {
        ui.horizontal(|ui| {
            for i in start..(start + per_row).min(count) {
                each(ui, i);
            }
        });
    }
}

pub(in crate::ui) fn paint_devices(ui: &mut egui::Ui, state: &DevicesState) -> Option<DevicesCmd> {
    let mut cmd: Option<DevicesCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання пристроїв…", "Reading devices…"));
        return cmd;
    };
    ui.horizontal_wrapped(|ui| {
        if pill(ui, true, loc::t("Додати пристрій…", "Add a device…"), false) {
            cmd = Some(DevicesCmd::AddDevice);
        }
        if pill(ui, true, loc::t("Додати принтер…", "Add a printer…"), false) {
            cmd = Some(DevicesCmd::AddPrinter);
        }
        if pill(ui, true, loc::t("Диспетчер пристроїв", "Device Manager"), false) {
            cmd = Some(DevicesCmd::DeviceManager);
        }
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(DevicesCmd::Refresh);
        }
    });
    if let Some(err) = &snap.error {
        ui.label(RichText::new(err).color(chrome::muted()).size(12.0));
    }
    // The selected one's actions, over the tiles (as the folder's command bar).
    let selected_device = match &state.selected {
        Some(Selected::Device(g)) => snap.devices.iter().find(|d| &d.container == g),
        _ => None,
    };
    let selected_printer = match &state.selected {
        Some(Selected::Printer(n)) => snap.printers.iter().find(|p| &p.name == n),
        _ => None,
    };
    if let Some(d) = selected_device {
        personalize_card(ui, |ui| paint_device_details(ui, d, &mut cmd));
    } else if let Some(p) = selected_printer {
        personalize_card(ui, |ui| paint_printer_details(ui, p, &mut cmd));
    }
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical()
        .id_salt("liteshell-devices")
        .max_height(body)
        .min_scrolled_height(body)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            personalize_caption(ui, &loc::owned(format!("Пристрої ({})", snap.devices.len()), format!("Devices ({})", snap.devices.len())));
            tile_grid(ui, snap.devices.len(), |ui, i| {
                {
                    let d = &snap.devices[i];
                    let sel = matches!(&state.selected, Some(Selected::Device(g)) if g == &d.container);
                    let (line, color) = if d.this_computer || d.connected {
                        (d.kind().to_string(), chrome::muted())
                    } else {
                        (loc::owned(format!("{} · не підключено", d.kind()), format!("{} · not connected", d.kind())), chrome::muted())
                    };
                    let r = tile(ui, d.icon(), &d.name, &line, color, sel);
                    if r.clicked() && !sel {
                        cmd = Some(DevicesCmd::Select(Selected::Device(d.container)));
                    }
                    if r.double_clicked() {
                        if let Some(f) = d.main_function() {
                            cmd = Some(DevicesCmd::DeviceProperties(f.instance_id.clone()));
                        }
                    }
                }
            });
            ui.add_space(8.0);
            personalize_caption(ui, &loc::owned(format!("Принтери ({})", snap.printers.len()), format!("Printers ({})", snap.printers.len())));
            if snap.printers.is_empty() {
                ui.label(RichText::new(loc::t("Принтерів немає.", "No printers.")).color(chrome::muted()));
            }
            tile_grid(ui, snap.printers.len(), |ui, i| {
                {
                    let p = &snap.printers[i];
                    let sel = matches!(&state.selected, Some(Selected::Printer(n)) if n == &p.name);
                    let mut line = dev::status_label(p.status);
                    if p.jobs > 0 {
                        line = loc::owned(format!("{line} · у черзі {}", p.jobs), format!("{line} · {} queued", p.jobs));
                    }
                    if p.default {
                        line = loc::owned(format!("● типовий · {line}"), format!("● default · {line}"));
                    }
                    let color = if p.default { chrome::selected() } else { chrome::muted() };
                    let r = tile(ui, PageIcon::Printers, &p.name, &line, color, sel);
                    if r.clicked() && !sel {
                        cmd = Some(DevicesCmd::Select(Selected::Printer(p.name.clone())));
                    }
                    if r.double_clicked() {
                        cmd = Some(DevicesCmd::Printer(PrinterDialog::Queue, p.name.clone()));
                    }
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

fn detail(ui: &mut egui::Ui, label: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(130.0, 16.0), Layout::left_to_right(Align::Min), |ui| {
            ui.set_width(130.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(12.0));
        });
        ui.add(egui::Label::new(RichText::new(value).color(chrome::text()).size(12.0)).wrap());
    });
}

fn paint_device_details(ui: &mut egui::Ui, d: &Device, cmd: &mut Option<DevicesCmd>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&d.name).color(chrome::text()).size(14.0).strong());
        if let Some(f) = d.main_function() {
            if pill(ui, true, loc::t("Властивості…", "Properties…"), true) {
                *cmd = Some(DevicesCmd::DeviceProperties(f.instance_id.clone()));
            }
        }
    });
    detail(ui, loc::t("Тип", "Kind"), d.kind());
    detail(ui, loc::t("Виробник", "Manufacturer"), &d.manufacturer);
    detail(ui, loc::t("Модель", "Model"), &d.model);
    if !d.this_computer {
        detail(ui, loc::t("Стан", "Status"), if d.connected { loc::t("підключено", "connected") } else { loc::t("не підключено", "not connected") });
    }
    let named: Vec<&str> = d.functions.iter().map(|f| f.name.as_str()).filter(|n| !n.is_empty()).collect();
    if !named.is_empty() {
        let mut list: Vec<&str> = named.clone();
        list.dedup();
        detail(ui, loc::t("Функції", "Functions"), &list.join(", "));
    }
}

fn paint_printer_details(ui: &mut egui::Ui, p: &Printer, cmd: &mut Option<DevicesCmd>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&p.name).color(chrome::text()).size(14.0).strong());
        if !p.default && pill(ui, true, loc::t("Зробити типовим", "Set as default"), true) {
            *cmd = Some(DevicesCmd::SetDefault(p.name.clone()));
        }
        for (dialog, label) in [
            (PrinterDialog::Queue, loc::t("Черга друку", "Print queue")),
            (PrinterDialog::Preferences, loc::t("Налаштування друку…", "Printing preferences…")),
            (PrinterDialog::Properties, loc::t("Властивості принтера…", "Printer properties…")),
            (PrinterDialog::TestPage, loc::t("Пробна сторінка", "Print a test page")),
            (PrinterDialog::Remove, loc::t("Видалити…", "Remove…")),
        ] {
            if pill(ui, true, label, false) {
                *cmd = Some(DevicesCmd::Printer(dialog, p.name.clone()));
            }
        }
    });
    detail(ui, loc::t("Стан", "Status"), &dev::status_label(p.status));
    detail(ui, loc::t("Документів у черзі", "Documents in queue"), &p.jobs.to_string());
    detail(ui, loc::t("Драйвер", "Driver"), &p.driver);
    detail(ui, loc::t("Порт", "Port"), &p.port);
    detail(ui, loc::t("Розташування", "Location"), &p.location);
    detail(ui, loc::t("Примітка", "Comment"), &p.comment);
    if p.shared {
        detail(ui, loc::t("Спільний доступ", "Sharing"), loc::t("так", "yes"));
    }
}
