//! «Шрифти»: families with a preview in their own face, search, the selected family's styles
//! and files, install / remove for this user (`fonts_page.rs`).

use super::*;
use crate::fonts_page::{self as fonts, Family};

#[derive(Clone, Default)]
pub(in crate::ui) struct FontsState {
    pub snap: Option<fonts::Snapshot>,
    pub loading: bool,
    pub show_when_loaded: bool,
    pub message: String,
    pub selected: Option<String>,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum FontsCmd {
    Refresh,
    Select(String),
    Install,
    Remove(String),
    ShowFile(std::path::PathBuf),
}

/// The previews' own atlas (egui memory of the window): dropped when the page is left, so
/// hundreds of drawn names do not stay in GPU memory.
pub(in crate::ui) const PREVIEW_ATLAS: &str = "liteshell-font-previews";

impl ShellApp {
    pub(in crate::ui) fn fonts_reload(&mut self) {
        if self.fonts_state.loading {
            return;
        }
        self.fonts_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = fonts::snapshot();
            let _ = proxy.send_event(UserEvent::FontsLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_fonts_loaded(&mut self, snap: fonts::Snapshot, event_loop: &ActiveEventLoop) {
        self.fonts_state.snap = Some(snap);
        self.fonts_state.loading = false;
        if std::mem::take(&mut self.fonts_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    /// Leaving the page: its previews go (`PREVIEW_ATLAS`).
    pub(in crate::ui) fn fonts_drop_previews(&self) {
        if let Some(pop) = self.popout(PopoutId::SysPage) {
            pop.surface.egui_glow.egui_ctx.data_mut(|d| d.remove::<crate::icon_atlas::SharedAtlas>(egui::Id::new(PREVIEW_ATLAS)));
        }
    }

    pub(in crate::ui) fn apply_fonts_cmd(&mut self, cmd: FontsCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            FontsCmd::Refresh => {
                self.fonts_state.message.clear();
                self.fonts_reload();
            }
            FontsCmd::Select(name) => self.fonts_state.selected = Some(name),
            FontsCmd::Install => {
                let files = fonts::pick_files(owner);
                if files.is_empty() {
                    return;
                }
                self.fonts_state.message = match fonts::install(&files) {
                    Ok(n) => loc::owned(format!("Встановлено файлів: {n}."), format!("Files installed: {n}.")),
                    Err(err) => loc::owned(format!("Не все встановлено: {err}"), format!("Not all installed: {err}")),
                };
                self.fonts_drop_previews();
                self.fonts_reload();
            }
            FontsCmd::Remove(name) => {
                let Some(family) = self.fonts_state.snap.as_ref().and_then(|s| s.families.iter().find(|f| f.name == name)).cloned() else {
                    return;
                };
                if !crate::shell_ops::confirm_owned(
                    owner,
                    &loc::owned(format!("Видалити шрифт «{name}»?"), format!("Delete the font «{name}»?")),
                    loc::t("Видалити шрифт", "Delete font"),
                ) {
                    return;
                }
                self.fonts_state.message = match fonts::remove_user(&family) {
                    Ok(()) => loc::owned(format!("«{name}» видалено."), format!("«{name}» deleted.")),
                    Err(err) => loc::owned(format!("Не все видалено: {err}"), format!("Not all deleted: {err}")),
                };
                self.fonts_state.selected = None;
                self.fonts_reload();
            }
            FontsCmd::ShowFile(path) => {
                if let Some(dir) = path.parent() {
                    crate::files_host::open(Some(dir));
                }
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

/// The family's name in its own face, from the previews' atlas (drawn on demand, a few per
/// frame). Keyed by family and pixel height.
fn preview(ui: &egui::Ui, family: &str, text: &str, size_dip: f32, max_dip: f32, budget: &mut u32) -> Option<crate::icon_atlas::AtlasIcon> {
    let ctx = ui.ctx();
    let px = (size_dip * ctx.pixels_per_point()).round() as i32;
    let max_px = (max_dip * ctx.pixels_per_point()) as i32;
    let atlas: crate::icon_atlas::SharedAtlas =
        ctx.data_mut(|d| d.get_temp_mut_or_default::<crate::icon_atlas::SharedAtlas>(egui::Id::new(PREVIEW_ATLAS)).clone());
    let key = format!("{family}\u{1}{text}\u{1}{px}");
    let mut atlas = atlas.lock().ok()?;
    if let Some(i) = atlas.get(&key) {
        return Some(i);
    }
    if *budget == 0 {
        ctx.request_repaint();
        return None;
    }
    *budget -= 1;
    let (w, h, rgba) = fonts::render_sample(family, text, px, max_px.min(1024))?;
    atlas.insert(ctx, key.clone(), &rgba, w, h).then(|| atlas.get(&key)).flatten()
}

fn draw_preview(ui: &mut egui::Ui, icon: Option<crate::icon_atlas::AtlasIcon>, height_dip: f32) {
    let ppp = ui.ctx().pixels_per_point();
    match icon {
        Some(i) => {
            let size = i.size() / ppp;
            ui.add(i.image(size).tint(chrome::text()));
        }
        None => {
            ui.allocate_exact_size(Vec2::new(10.0, height_dip), egui::Sense::hover());
        }
    }
}

const SAMPLE: &str = "Щастям б'єш жук їх глицю в фон й ґедзь пріч. The quick brown fox jumps over the lazy dog. 0123456789";

pub(in crate::ui) fn paint_fonts(ui: &mut egui::Ui, state: &FontsState) -> Option<FontsCmd> {
    let mut cmd: Option<FontsCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання шрифтів…", "Reading fonts…"));
        return cmd;
    };
    let search_id = egui::Id::new("liteshell-fonts-search");
    let mine_id = egui::Id::new("liteshell-fonts-mine");
    let mut search: String = ui.data(|d| d.get_temp(search_id)).unwrap_or_default();
    let mut mine: bool = ui.data(|d| d.get_temp(mine_id)).unwrap_or(false);
    ui.horizontal_wrapped(|ui| {
        if ui
            .add(
                egui::TextEdit::singleline(&mut search)
                    .hint_text(loc::t("Пошук шрифтів", "Search fonts"))
                    .min_size(Vec2::new(0.0, 28.0))
                    .vertical_align(Align::Center)
                    .desired_width((ui.available_width() - 420.0).clamp(200.0, 420.0)),
            )
            .changed()
        {
            ui.data_mut(|d| d.insert_temp(search_id, search.clone()));
        }
        if ui.checkbox(&mut mine, loc::t("Лише встановлені мною", "Installed by me only")).changed() {
            ui.data_mut(|d| d.insert_temp(mine_id, mine));
        }
        if pill(ui, true, loc::t("Встановити шрифти…", "Install fonts…"), true) {
            cmd = Some(FontsCmd::Install);
        }
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(FontsCmd::Refresh);
        }
    });
    let needle = search.trim().to_lowercase();
    let shown: Vec<&Family> = snap
        .families
        .iter()
        .filter(|f| needle.is_empty() || f.name.to_lowercase().contains(&needle))
        .filter(|f| !mine || f.user_installed())
        .collect();
    ui.label(
        RichText::new(loc::owned(format!("Шрифтів: {} з {}", shown.len(), snap.families.len()), format!("Fonts: {} of {}", shown.len(), snap.families.len())))
            .color(chrome::muted())
            .size(12.0),
    );
    let mut budget = 6u32;
    if let Some(f) = state.selected.as_ref().and_then(|n| snap.families.iter().find(|f| &f.name == n)) {
        personalize_card(ui, |ui| paint_family(ui, f, &mut budget, &mut cmd));
    }
    const ROW_DIP: f32 = 46.0;
    let body = (ui.available_height() - FOOTER_DIP).max(140.0);
    let width = ui.available_width();
    egui::ScrollArea::vertical()
        .id_salt("liteshell-fonts")
        .max_height(body)
        .min_scrolled_height(body)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_DIP, shown.len(), |ui, range| {
            for f in &shown[range] {
                let open = state.selected.as_deref() == Some(f.name.as_str());
                let fill = if open { chrome::elevated() } else { Color32::TRANSPARENT };
                let row = Frame::new()
                    .fill(fill)
                    .corner_radius(chrome::row_rounding())
                    .inner_margin(egui::Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(ROW_DIP - 6.0);
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(Vec2::new(240.0, ROW_DIP - 6.0), Layout::top_down(Align::Min), |ui| {
                                ui.set_width(240.0);
                                ui.add(egui::Label::new(RichText::new(&f.name).color(chrome::text()).size(13.0)).truncate());
                                let mut line = f.styles();
                                if f.user_installed() {
                                    line = loc::owned(format!("мій · {line}"), format!("mine · {line}"));
                                }
                                ui.add(egui::Label::new(RichText::new(line).color(chrome::muted()).size(11.0)).truncate());
                            });
                            let text = if f.symbol { "ABCabc123" } else { f.name.as_str() };
                            draw_preview(ui, preview(ui, &f.name, text, 22.0, (width - 280.0).max(100.0), &mut budget), 24.0);
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if row.clicked() && !open {
                    cmd = Some(FontsCmd::Select(f.name.clone()));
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

fn paint_family(ui: &mut egui::Ui, f: &Family, budget: &mut u32, cmd: &mut Option<FontsCmd>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&f.name).color(chrome::text()).size(14.0).strong());
        if f.user_installed() && pill(ui, true, loc::t("Видалити…", "Delete…"), false) {
            *cmd = Some(FontsCmd::Remove(f.name.clone()));
        }
        if let Some(file) = f.files.first() {
            if pill(ui, true, loc::t("Показати файл", "Show file"), false) {
                *cmd = Some(FontsCmd::ShowFile(file.path.clone()));
            }
        }
    });
    let width = ui.available_width();
    for size in [16.0, 24.0, 36.0] {
        draw_preview(ui, preview(ui, &f.name, SAMPLE, size, width, budget), size);
    }
    ui.add_space(4.0);
    if f.files.is_empty() {
        ui.label(RichText::new(loc::t("Файлів у реєстрі шрифтів немає (вбудований або змінний шрифт).", "No files in the font registry (built-in or variable font).")).color(chrome::muted()).size(12.0));
    }
    for file in &f.files {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(Vec2::new(220.0, 16.0), Layout::left_to_right(Align::Center), |ui| {
                ui.set_width(220.0);
                ui.add(egui::Label::new(RichText::new(fonts::style_of(&file.name, &f.name)).color(chrome::muted()).size(12.0)).truncate());
            });
            ui.add(egui::Label::new(RichText::new(file.path.to_string_lossy()).color(chrome::text()).size(12.0)).truncate());
        });
    }
    if !f.user_installed() && !f.files.is_empty() {
        ui.label(RichText::new(loc::t("Системний шрифт — його видаляє лише адміністратор.", "A system font — only an administrator removes it.")).color(chrome::muted()).size(11.0));
    }
}
