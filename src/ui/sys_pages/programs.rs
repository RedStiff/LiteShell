//! «Програми й засоби» (`appwiz.cpl`): installed programs with search and sort, uninstall /
//! change / repair by the program's own command (`programs_page.rs`).

use std::collections::HashSet;

use super::*;
use crate::programs_page::{self as apps, Action, Program};

#[derive(Clone, Default)]
pub(in crate::ui) struct ProgramsState {
    pub snap: Option<apps::Snapshot>,
    pub loading: bool,
    /// An uninstaller / setup is running (its program's name).
    pub running: Option<String>,
    pub show_when_loaded: bool,
    pub message: String,
    pub selected: Option<String>,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum ProgramsCmd {
    Refresh,
    Select(String),
    Run(String, Action),
    OpenLocation(String),
    OpenLink(String),
    Features,
}

impl ShellApp {
    pub(in crate::ui) fn programs_reload(&mut self) {
        if self.programs_state.loading {
            return;
        }
        self.programs_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = apps::snapshot();
            let _ = proxy.send_event(UserEvent::ProgramsLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_programs_loaded(&mut self, snap: apps::Snapshot, event_loop: &ActiveEventLoop) {
        self.programs_state.snap = Some(snap);
        self.programs_state.loading = false;
        if std::mem::take(&mut self.programs_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_programs_action_done(&mut self, result: Result<(), String>) {
        let name = self.programs_state.running.take().unwrap_or_default();
        self.programs_state.message = match result {
            Ok(()) => loc::owned(format!("«{name}»: програму установлення закрито."), format!("«{name}»: the setup program has closed.")),
            Err(err) => loc::owned(format!("«{name}»: {err}"), format!("«{name}»: {err}")),
        };
        self.programs_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn program(&self, id: &str) -> Option<Program> {
        self.programs_state.snap.as_ref()?.programs.iter().find(|p| p.id == id).cloned()
    }

    pub(in crate::ui) fn apply_programs_cmd(&mut self, _event_loop: &ActiveEventLoop, cmd: ProgramsCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            ProgramsCmd::Refresh => {
                self.programs_state.message.clear();
                self.programs_reload();
            }
            ProgramsCmd::Select(id) => self.programs_state.selected = Some(id),
            ProgramsCmd::Run(id, action) => {
                if self.programs_state.running.is_some() {
                    return;
                }
                let Some(p) = self.program(&id) else { return };
                if action == Action::Uninstall
                    && !crate::shell_ops::confirm_owned(
                        owner,
                        &loc::owned(format!("Видалити «{}»?", p.name), format!("Uninstall «{}»?", p.name)),
                        loc::t("Видалити програму", "Uninstall a program"),
                    )
                {
                    return;
                }
                self.programs_state.running = Some(p.name.clone());
                self.programs_state.message =
                    loc::owned(format!("«{}»: виконується програма установлення…", p.name), format!("«{}»: the setup program is running…", p.name));
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let result = apps::run(&p, action);
                    let _ = proxy.send_event(UserEvent::ProgramsActionDone(result));
                });
            }
            ProgramsCmd::OpenLocation(id) => {
                if let Some(path) = self.program(&id).as_ref().and_then(apps::location) {
                    crate::files_host::open(Some(&path));
                }
            }
            ProgramsCmd::OpenLink(url) => {
                if url.starts_with("http://") || url.starts_with("https://") {
                    taskbar::open_uri(&url);
                }
            }
            ProgramsCmd::Features => apps::open_optional_features(),
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Name,
    Publisher,
    Date,
    Size,
}

/// Icon locations that gave no icon (not tried again).
type Missing = std::sync::Arc<std::sync::Mutex<HashSet<(String, i32)>>>;

/// A program's icon in the shared atlas (`icon_atlas.rs` — one texture page for all, not a
/// texture each), loaded on demand: a few per frame, so a long list paints at once.
fn program_icon(ui: &egui::Ui, p: &Program, budget: &mut u32) -> Option<crate::icon_atlas::AtlasIcon> {
    let (file, index) = p.icon.clone()?;
    let ctx = ui.ctx();
    let atlas: crate::icon_atlas::SharedAtlas =
        ctx.data_mut(|d| d.get_temp_mut_or_default::<crate::icon_atlas::SharedAtlas>(egui::Id::new("liteshell-sys-icons")).clone());
    let missing: Missing = ctx.data_mut(|d| d.get_temp_mut_or_default::<Missing>(egui::Id::new("liteshell-programs-missing")).clone());
    let key = format!("program:{file},{index}");
    if let Some(icon) = atlas.lock().ok()?.get(&key) {
        return Some(icon);
    }
    if missing.lock().ok()?.contains(&(file.clone(), index)) {
        return None;
    }
    if *budget == 0 {
        ctx.request_repaint();
        return None;
    }
    *budget -= 1;
    const PX: usize = 32;
    let rgba = crate::icons::rgba_from_system_icon(&file, index, PX as i32).or_else(|| {
        (index == 0).then(|| crate::icons::rgba_from_path(std::path::Path::new(&crate::taskbar::expand_env_path(&file)), PX as i32)).flatten()
    });
    let Some(rgba) = rgba.filter(|r| r.len() == PX * PX * 4) else {
        missing.lock().ok()?.insert((file, index));
        return None;
    };
    let mut atlas = atlas.lock().ok()?;
    atlas.insert(ctx, key.clone(), &rgba, PX, PX).then(|| atlas.get(&key)).flatten()
}

/// Wide enough for the table (name, publisher, date, size columns).
const TABLE_DIP: f32 = 620.0;
const COL_PUBLISHER_DIP: f32 = 170.0;
const COL_VERSION_DIP: f32 = 110.0;
const COL_DATE_DIP: f32 = 84.0;
const COL_SIZE_DIP: f32 = 72.0;

/// A table cell: left-aligned, cut with «…» to its column.
fn cell_sized(ui: &mut egui::Ui, width: f32, text: RichText) {
    ui.allocate_ui_with_layout(Vec2::new(width, 20.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(width);
        ui.add(egui::Label::new(text).truncate());
    });
}

fn cell(ui: &mut egui::Ui, width: f32, text: &str, color: Color32) {
    cell_sized(ui, width, RichText::new(text).color(color).size(12.0));
}

fn table_header(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.add_space(6.0 + 24.0 + ui.spacing().item_spacing.x);
        let name_w = (ui.available_width() - COL_PUBLISHER_DIP - COL_VERSION_DIP - COL_DATE_DIP - COL_SIZE_DIP - 4.0 * ui.spacing().item_spacing.x - 6.0 - 16.0).max(120.0);
        cell(ui, name_w, loc::t("Назва", "Name"), chrome::muted());
        cell(ui, COL_PUBLISHER_DIP, loc::t("Видавець", "Publisher"), chrome::muted());
        cell(ui, COL_VERSION_DIP, loc::t("Версія", "Version"), chrome::muted());
        cell(ui, COL_DATE_DIP, loc::t("Установлено", "Installed on"), chrome::muted());
        cell(ui, COL_SIZE_DIP, loc::t("Розмір", "Size"), chrome::muted());
    });
}

fn paint_table_row(ui: &mut egui::Ui, state: &ProgramsState, p: &Program, budget: &mut u32, cmd: &mut Option<ProgramsCmd>) {
    let open = state.selected.as_deref() == Some(p.id.as_str());
    let fill = if open { chrome::elevated() } else { Color32::TRANSPARENT };
    let row = Frame::new()
        .fill(fill)
        .corner_radius(chrome::row_rounding())
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let size = Vec2::splat(24.0);
                match program_icon(ui, p, budget) {
                    Some(i) => {
                        ui.add(i.image(size));
                    }
                    None => {
                        ui.allocate_exact_size(size, egui::Sense::hover());
                    }
                }
                let name_w = (ui.available_width() - COL_PUBLISHER_DIP - COL_VERSION_DIP - COL_DATE_DIP - COL_SIZE_DIP - 4.0 * ui.spacing().item_spacing.x).max(120.0);
                cell_sized(ui, name_w, RichText::new(&p.name).color(chrome::text()).size(13.0));
                cell(ui, COL_PUBLISHER_DIP, &p.publisher, chrome::muted());
                cell(ui, COL_VERSION_DIP, &p.version, chrome::muted());
                cell(ui, COL_DATE_DIP, &apps::date_label(&p.install_date), chrome::muted());
                cell(ui, COL_SIZE_DIP, &apps::size_label(p.size_kb), chrome::muted());
            });
        })
        .response
        .interact(egui::Sense::click());
    if row.clicked() && !open {
        *cmd = Some(ProgramsCmd::Select(p.id.clone()));
    }
    if row.double_clicked() && p.can_uninstall() {
        *cmd = Some(ProgramsCmd::Run(p.id.clone(), Action::Uninstall));
    }
}

/// The selected program's actions (the toolbar of the table, the open row of the list).
fn paint_actions(ui: &mut egui::Ui, state: &ProgramsState, p: &Program, cmd: &mut Option<ProgramsCmd>) {
    let idle = state.running.is_none();
    ui.label(RichText::new(&p.name).color(chrome::text()).size(13.0).strong());
    if p.can_uninstall() && pill(ui, idle, loc::t("Видалити", "Uninstall"), true) {
        *cmd = Some(ProgramsCmd::Run(p.id.clone(), Action::Uninstall));
    }
    if p.can_modify() && pill(ui, idle, loc::t("Змінити", "Change"), false) {
        *cmd = Some(ProgramsCmd::Run(p.id.clone(), Action::Modify));
    }
    if p.can_repair() && pill(ui, idle, loc::t("Відновити", "Repair"), false) {
        *cmd = Some(ProgramsCmd::Run(p.id.clone(), Action::Repair));
    }
    if apps::location(p).is_some() && pill(ui, true, loc::t("Розташування", "Location"), false) {
        *cmd = Some(ProgramsCmd::OpenLocation(p.id.clone()));
    }
    let link = if p.about_link.is_empty() { &p.help_link } else { &p.about_link };
    if link.starts_with("http") && pill(ui, true, loc::t("Сайт", "Website"), false) {
        *cmd = Some(ProgramsCmd::OpenLink(link.clone()));
    }
    let scope = if p.for_all_users { loc::t("для всіх користувачів", "for all users") } else { loc::t("лише для вас", "for you only") };
    ui.label(RichText::new(scope).color(chrome::muted()).size(11.0));
}

pub(in crate::ui) fn paint_programs(ui: &mut egui::Ui, state: &ProgramsState) -> Option<ProgramsCmd> {
    let mut cmd: Option<ProgramsCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання списку програм…", "Reading the program list…"));
        return cmd;
    };
    // Search and sort live in egui's memory (the page's state, not the shell's).
    let search_id = egui::Id::new("liteshell-programs-search");
    let sort_id = egui::Id::new("liteshell-programs-sort");
    let mut search: String = ui.data(|d| d.get_temp(search_id)).unwrap_or_default();
    let mut sort: Sort = ui.data(|d| d.get_temp(sort_id)).unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        let edit = ui.add(egui::TextEdit::singleline(&mut search).hint_text(loc::t("Пошук програм", "Search programs")).min_size(Vec2::new(0.0, 28.0)).vertical_align(Align::Center).desired_width((ui.available_width() - 420.0).clamp(200.0, 420.0)));
        if edit.changed() {
            ui.data_mut(|d| d.insert_temp(search_id, search.clone()));
        }
        egui::ComboBox::from_id_salt("liteshell-programs-sort-box")
            .selected_text(match sort {
                Sort::Name => loc::t("За назвою", "By name"),
                Sort::Publisher => loc::t("За видавцем", "By publisher"),
                Sort::Date => loc::t("За датою", "By date"),
                Sort::Size => loc::t("За розміром", "By size"),
            })
            .show_ui(ui, |ui| {
                for (s, label) in [
                    (Sort::Name, loc::t("За назвою", "By name")),
                    (Sort::Publisher, loc::t("За видавцем", "By publisher")),
                    (Sort::Date, loc::t("За датою встановлення", "By install date")),
                    (Sort::Size, loc::t("За розміром", "By size")),
                ] {
                    if ui.selectable_label(sort == s, label).clicked() {
                        sort = s;
                        ui.data_mut(|d| d.insert_temp(sort_id, s));
                    }
                }
            });
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(ProgramsCmd::Refresh);
        }
        if pill(ui, true, loc::t("Компоненти Windows…", "Windows features…"), false) {
            cmd = Some(ProgramsCmd::Features);
        }
    });
    let needle = search.trim().to_lowercase();
    let mut shown: Vec<&Program> = snap
        .programs
        .iter()
        .filter(|p| needle.is_empty() || p.name.to_lowercase().contains(&needle) || p.publisher.to_lowercase().contains(&needle))
        .collect();
    match sort {
        Sort::Name => {}
        Sort::Publisher => shown.sort_by_key(|p| (p.publisher.is_empty(), p.publisher.to_lowercase())),
        Sort::Date => shown.sort_by(|a, b| b.install_date.cmp(&a.install_date)),
        Sort::Size => shown.sort_by(|a, b| b.size_kb.cmp(&a.size_kb)),
    }
    let total_kb: u64 = shown.iter().map(|p| p.size_kb).sum();
    ui.label(
        RichText::new(loc::owned(
            format!("Програм: {} · разом {}", shown.len(), apps::size_label(total_kb)),
            format!("Programs: {} · total {}", shown.len(), apps::size_label(total_kb)),
        ))
        .color(chrome::muted())
        .size(12.0),
    );
    let wide = ui.available_width() >= TABLE_DIP;
    if wide {
        // The classic layout: actions for the selected program over a table.
        let selected = state.selected.as_ref().and_then(|id| snap.programs.iter().find(|p| &p.id == id));
        ui.horizontal_wrapped(|ui| match selected {
            Some(p) => paint_actions(ui, state, p, &mut cmd),
            None => {
                ui.label(RichText::new(loc::t("Виберіть програму, щоб видалити або змінити її.", "Select a program to uninstall or change it.")).color(chrome::muted()).size(12.0));
            }
        });
        table_header(ui);
    }
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    let mut budget = 8u32;
    egui::ScrollArea::vertical()
        .id_salt("liteshell-programs")
        .max_height(body)
        .min_scrolled_height(body)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for p in shown {
                if wide {
                    paint_table_row(ui, state, p, &mut budget, &mut cmd);
                } else {
                    paint_program(ui, state, p, &mut budget, &mut cmd);
                }
            }
        });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}

fn paint_program(ui: &mut egui::Ui, state: &ProgramsState, p: &Program, budget: &mut u32, cmd: &mut Option<ProgramsCmd>) {
    let open = state.selected.as_deref() == Some(p.id.as_str());
    let fill = if open { chrome::elevated() } else { Color32::TRANSPARENT };
    Frame::new().fill(fill).corner_radius(chrome::row_rounding()).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let row = ui
            .horizontal(|ui| {
                let size = Vec2::splat(24.0);
                match program_icon(ui, p, budget) {
                    Some(i) => {
                        ui.add(i.image(size));
                    }
                    None => {
                        ui.allocate_exact_size(size, egui::Sense::hover());
                    }
                }
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(&p.name).color(chrome::text()).size(13.0)).truncate());
                    let mut meta: Vec<String> = Vec::new();
                    if !p.publisher.is_empty() {
                        meta.push(p.publisher.clone());
                    }
                    if !p.version.is_empty() {
                        meta.push(p.version.clone());
                    }
                    if !p.install_date.is_empty() {
                        meta.push(apps::date_label(&p.install_date));
                    }
                    let size = apps::size_label(p.size_kb);
                    if !size.is_empty() {
                        meta.push(size);
                    }
                    ui.add(egui::Label::new(RichText::new(meta.join(" · ")).color(chrome::muted()).size(11.0)).truncate());
                });
            })
            .response
            .interact(egui::Sense::click());
        if row.clicked() && !open {
            *cmd = Some(ProgramsCmd::Select(p.id.clone()));
        }
        if row.double_clicked() && p.can_uninstall() {
            *cmd = Some(ProgramsCmd::Run(p.id.clone(), Action::Uninstall));
        }
        if open {
            ui.horizontal_wrapped(|ui| paint_actions(ui, state, p, cmd));
        }
    });
}
