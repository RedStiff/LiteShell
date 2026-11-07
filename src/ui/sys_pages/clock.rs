//! «Годинник і регіон»: time zone, time sync and date, regional format, date / time formats,
//! first day of week, location, languages, non-Unicode language (`clock_page.rs`).

use super::*;
use crate::clock_page::{self as clock, ClockOp, Format};

#[derive(Clone, Default)]
pub(in crate::ui) struct ClockState {
    pub snap: Option<clock::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum ClockCmd {
    Refresh,
    Zone(String),
    Admin(ClockOp),
    SetTime,
    Locale(String),
    Format(Format, String),
    FirstDay(u32),
    Geo(i32),
    AddLanguage,
    RemoveLanguage(String),
    FirstLanguage(String),
    SystemLocale(String),
    Classic(&'static str),
}

impl ShellApp {
    pub(in crate::ui) fn clock_reload(&mut self) {
        if self.clock_state.loading {
            return;
        }
        self.clock_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = clock::snapshot();
            let _ = proxy.send_event(UserEvent::ClockLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_clock_loaded(&mut self, snap: clock::Snapshot, event_loop: &ActiveEventLoop) {
        self.clock_state.snap = Some(snap);
        self.clock_state.loading = false;
        if std::mem::take(&mut self.clock_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_clock_done(&mut self, result: Result<String, String>) {
        self.clock_state.busy = false;
        self.clock_state.message = match result {
            Ok(text) => text,
            Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
        };
        self.clock_reload();
        // The bar's clock follows the new zone / format at once.
        self.request_bar_redraw();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn clock_job(&mut self, waiting: &str, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.clock_state.busy {
            return;
        }
        self.clock_state.busy = true;
        self.clock_state.message = waiting.to_string();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = job();
            let _ = proxy.send_event(UserEvent::ClockDone(result));
        });
    }

    pub(in crate::ui) fn apply_clock_cmd(&mut self, cmd: ClockCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        let done = || loc::t("Застосовано.", "Applied.").to_string();
        let admin = loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.");
        match cmd {
            ClockCmd::Refresh => {
                self.clock_state.message.clear();
                self.clock_reload();
            }
            ClockCmd::Zone(key) => self.clock_job(loc::t("Зміна часового поясу…", "Changing the time zone…"), move || clock::set_time_zone(&key).map(|_| done())),
            ClockCmd::Admin(op) => self.clock_job(admin, move || clock::apply_admin(&op).map(|_| done())),
            ClockCmd::SetTime => {
                let now = clock::sample("yyyy-MM-dd", false) + " " + &clock::sample("HH:mm", true);
                let Some(text) = crate::shell_ops::prompt_text_owned(
                    owner,
                    loc::t("Дата й час (РРРР-ММ-ДД ГГ:ХХ):", "Date and time (YYYY-MM-DD HH:MM):"),
                    loc::t("Змінити дату й час", "Change date and time"),
                    &now,
                ) else {
                    return;
                };
                if clock::parse_local_time(&text).is_none() {
                    self.clock_state.message = loc::t("Неправильна дата чи час.", "Invalid date or time.").into();
                } else {
                    let op = ClockOp::SetTime(text.trim().replace(' ', "T"));
                    self.clock_job(admin, move || clock::apply_admin(&op).map(|_| done()));
                }
            }
            ClockCmd::Locale(name) => self.clock_job(loc::t("Зміна регіонального формату…", "Changing the regional format…"), move || clock::set_user_locale(&name).map(|_| done())),
            // Off the UI thread: the change is broadcast to every window (`WM_SETTINGCHANGE`),
            // a slow one held the page black.
            ClockCmd::Format(f, pattern) => self.clock_job(loc::t("Зміна формату…", "Changing the format…"), move || clock::set_format(f, &pattern).map(|_| done())),
            ClockCmd::FirstDay(day) => self.clock_job(loc::t("Зміна першого дня тижня…", "Changing the first day of week…"), move || clock::set_first_day(day).map(|_| done())),
            ClockCmd::Geo(id) => self.clock_job(loc::t("Зміна країни…", "Changing the country…"), move || clock::set_user_geo(id).map(|_| done())),
            ClockCmd::AddLanguage => {
                let Some(tag) = crate::shell_ops::prompt_text_owned(
                    owner,
                    loc::t("Код мови (напр. de-DE, pl-PL, ru-RU):", "Language code (e.g. de-DE, pl-PL, fr-FR):"),
                    loc::t("Додати мову", "Add a language"),
                    "",
                ) else {
                    return;
                };
                let tag = tag.trim().to_string();
                self.clock_job(loc::t("Додавання мови…", "Adding the language…"), move || clock::add_language(&tag).map(|_| done()));
            }
            ClockCmd::RemoveLanguage(tag) => {
                if crate::shell_ops::confirm_owned(owner, &loc::owned(format!("Прибрати мову «{tag}» і її розкладки?"), format!("Remove the language «{tag}» and its keyboards?")), loc::t("Мови", "Languages")) {
                    self.clock_job(loc::t("Зміна мов…", "Changing languages…"), move || clock::remove_language(&tag).map(|_| done()));
                }
            }
            ClockCmd::FirstLanguage(tag) => self.clock_job(loc::t("Зміна мов…", "Changing languages…"), move || {
                clock::make_first(&tag).map(|_| loc::t("Мову перенесено вгору. Мова інтерфейсу зміниться після повторного входу.", "The language is first now. The display language changes after signing in again.").to_string())
            }),
            ClockCmd::SystemLocale(tag) => {
                if crate::shell_ops::confirm_owned(
                    owner,
                    &loc::owned(format!("Змінити мову програм без підтримки Юнікоду на «{tag}»? Діє після перезавантаження."), format!("Set the language for non-Unicode programs to «{tag}»? Takes effect after a restart.")),
                    loc::t("Мова програм без Юнікоду", "Non-Unicode language"),
                ) {
                    let op = ClockOp::SystemLocale(tag);
                    self.clock_job(admin, move || {
                        clock::apply_admin(&op).map(|_| loc::t("Застосується після перезавантаження.", "Applies after a restart.").to_string())
                    });
                }
            }
            ClockCmd::Classic(applet) => clock::open_classic(applet),
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

/// A combo box over a long list with a filter field in its popup.
fn search_combo<T: Clone + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    width: f32,
    current: &str,
    items: &[(T, String)],
    selected: Option<&T>,
) -> Option<T> {
    let mut out = None;
    let filter_id = egui::Id::new((id, "filter"));
    let shown = egui::ComboBox::from_id_salt(id).selected_text(current).width(width).height(420.0).show_ui(ui, |ui| {
        let mut filter: String = ui.data(|d| d.get_temp(filter_id)).unwrap_or_default();
        let edit = ui.add(egui::TextEdit::singleline(&mut filter).hint_text(loc::t("Пошук…", "Search…")).desired_width(width - 16.0));
        if edit.changed() {
            ui.data_mut(|d| d.insert_temp(filter_id, filter.clone()));
        }
        edit.request_focus();
        let needle = filter.to_lowercase();
        let shown: Vec<&(T, String)> = items.iter().filter(|(_, l)| needle.is_empty() || l.to_lowercase().contains(&needle)).collect();
        // The popup keeps the height of the frame before: after a search with no match it
        // stayed one row tall. Its height follows the matches of this frame.
        ui.set_min_height((shown.len().min(14) as f32) * 22.0);
        for (value, label) in shown {
            if ui.selectable_label(selected == Some(value), label).clicked() && selected != Some(value) {
                out = Some(value.clone());
            }
        }
    });
    // A closed list (or a pick) starts the next search empty.
    if shown.inner.is_none() || out.is_some() {
        ui.data_mut(|d| d.remove::<String>(filter_id));
    }
    out
}

fn label_cell(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(Vec2::new(230.0, 24.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(230.0);
        ui.label(RichText::new(text).color(chrome::muted()).size(13.0));
    });
}

pub(in crate::ui) fn paint_clock(ui: &mut egui::Ui, state: &ClockState) -> Option<ClockCmd> {
    let mut cmd: Option<ClockCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання параметрів…", "Reading settings…"));
        return cmd;
    };
    let idle = !state.busy;
    // The clock on the page ticks while it is shown (only then).
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(1000));
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-clock").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        // ---- date and time ----
        ui.label(RichText::new(clock::sample(&clock::format_of(Format::LongTime), true)).color(chrome::text()).size(28.0).strong());
        ui.label(RichText::new(clock::sample(&clock::format_of(Format::LongDate), false)).color(chrome::muted()).size(14.0));
        personalize_caption(ui, loc::t("Дата й час", "Date and time"));
        personalize_card(ui, |ui| {
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Часовий пояс", "Time zone"));
                let items: Vec<(String, String)> = s.zones.iter().map(|z| (z.key.clone(), z.display.clone())).collect();
                let current = s.zones.iter().find(|z| z.key == s.zone).map_or(s.zone.clone(), |z| z.display.clone());
                ui.add_enabled_ui(idle && !s.auto_zone, |ui| {
                    if let Some(key) = search_combo(ui, "liteshell-clock-zone", 460.0, &current, &items, Some(&s.zone)) {
                        cmd = Some(ClockCmd::Zone(key));
                    }
                });
            });
            ui.add_enabled_ui(idle, |ui| {
                let mut auto_zone = s.auto_zone;
                if ui.checkbox(&mut auto_zone, loc::t("Визначати часовий пояс автоматично (UAC)", "Set the time zone automatically (UAC)")).changed() {
                    cmd = Some(ClockCmd::Admin(ClockOp::AutoTimeZone(auto_zone)));
                }
                let mut auto_time = s.auto_time;
                if ui
                    .checkbox(&mut auto_time, loc::owned(format!("Синхронізувати час з інтернетом ({}) (UAC)", s.ntp), format!("Sync the time from the internet ({}) (UAC)", s.ntp)))
                    .changed()
                {
                    cmd = Some(ClockCmd::Admin(ClockOp::AutoTime(auto_time)));
                }
            });
            ui.horizontal_wrapped(|ui| {
                if pill(ui, idle && s.auto_time, loc::t("Синхронізувати зараз", "Sync now"), true) {
                    cmd = Some(ClockCmd::Admin(ClockOp::SyncNow));
                }
                if pill(ui, idle && !s.auto_time, loc::t("Змінити дату й час…", "Change date and time…"), false) {
                    cmd = Some(ClockCmd::SetTime);
                }
                if pill(ui, true, loc::t("Класичний діалог…", "Classic dialog…"), false) {
                    cmd = Some(ClockCmd::Classic("timedate.cpl"));
                }
            });
        });
        // ---- region ----
        personalize_caption(ui, loc::t("Регіон і формати", "Region and formats"));
        personalize_card(ui, |ui| {
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Регіональний формат", "Regional format"));
                let items: Vec<(String, String)> = s.locales.iter().map(|l| (l.name.clone(), format!("{} ({})", l.display, l.name))).collect();
                let current = s.locales.iter().find(|l| l.name == s.locale).map_or(s.locale.clone(), |l| l.display.clone());
                ui.add_enabled_ui(idle, |ui| {
                    if let Some(name) = search_combo(ui, "liteshell-clock-locale", 460.0, &current, &items, Some(&s.locale)) {
                        cmd = Some(ClockCmd::Locale(name));
                    }
                });
            });
            for (f, value) in &s.formats {
                ui.horizontal(|ui| {
                    label_cell(ui, f.label());
                    let time = matches!(f, Format::ShortTime | Format::LongTime);
                    let mut presets: Vec<&str> = vec![value.as_str()];
                    presets.extend(f.presets().iter().filter(|p| **p != value.as_str()));
                    egui::ComboBox::from_id_salt(("liteshell-clock-format", *f as u8)).selected_text(clock::sample(value, time)).width(300.0).show_ui(ui, |ui| {
                        for p in presets {
                            let text = format!("{}   ({p})", clock::sample(p, time));
                            if ui.selectable_label(p == value, text).clicked() && p != value {
                                cmd = Some(ClockCmd::Format(*f, p.to_string()));
                            }
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Перший день тижня", "First day of week"));
                egui::ComboBox::from_id_salt("liteshell-clock-firstday").selected_text(clock::weekday_name(s.first_day)).width(300.0).show_ui(ui, |ui| {
                    for d in 0..7 {
                        if ui.selectable_label(d == s.first_day, clock::weekday_name(d)).clicked() && d != s.first_day {
                            cmd = Some(ClockCmd::FirstDay(d));
                        }
                    }
                });
            });
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Країна або регіон", "Country or region"));
                let items: Vec<(i32, String)> = s.nations.iter().map(|n| (n.id, n.name.clone())).collect();
                let current = s.nations.iter().find(|n| n.id == s.geo).map_or(String::new(), |n| n.name.clone());
                if let Some(id) = search_combo(ui, "liteshell-clock-geo", 300.0, &current, &items, Some(&s.geo)) {
                    cmd = Some(ClockCmd::Geo(id));
                }
            });
            if pill(ui, true, loc::t("Додаткові параметри (класичний діалог)…", "Additional settings (classic dialog)…"), false) {
                cmd = Some(ClockCmd::Classic("intl.cpl"));
            }
        });
        // ---- languages ----
        personalize_caption(ui, loc::t("Мови й розкладки клавіатури", "Languages and keyboards"));
        personalize_card(ui, |ui| {
            for (i, l) in s.languages.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(Vec2::new(300.0, 26.0), Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(300.0);
                        let name = if l.name.is_empty() { l.tag.clone() } else { format!("{} ({})", l.name, l.tag) };
                        ui.label(RichText::new(name).color(chrome::text()).size(13.0));
                        if i == 0 {
                            ui.label(RichText::new(loc::t("● основна", "● first")).color(chrome::selected()).size(11.0));
                        }
                    });
                    ui.label(RichText::new(loc::owned(format!("розкладок: {}", l.inputs.len()), format!("keyboards: {}", l.inputs.len()))).color(chrome::muted()).size(12.0));
                    if i > 0 && pill(ui, idle, loc::t("Зробити основною", "Make first"), false) {
                        cmd = Some(ClockCmd::FirstLanguage(l.tag.clone()));
                    }
                    if s.languages.len() > 1 && pill(ui, idle, loc::t("Прибрати…", "Remove…"), false) {
                        cmd = Some(ClockCmd::RemoveLanguage(l.tag.clone()));
                    }
                });
            }
            if pill(ui, idle, loc::t("Додати мову…", "Add a language…"), true) {
                cmd = Some(ClockCmd::AddLanguage);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Мова програм без Юнікоду", "Non-Unicode language"));
                let items: Vec<(String, String)> = s.locales.iter().map(|l| (l.name.clone(), format!("{} ({})", l.display, l.name))).collect();
                let current = s.locales.iter().find(|l| l.name == s.system_locale).map_or(s.system_locale.clone(), |l| l.display.clone());
                ui.add_enabled_ui(idle, |ui| {
                    if let Some(name) = search_combo(ui, "liteshell-clock-sysloc", 460.0, &current, &items, Some(&s.system_locale)) {
                        cmd = Some(ClockCmd::SystemLocale(name));
                    }
                });
            });
        });
        if let Some(err) = &s.error {
            ui.label(RichText::new(err).color(chrome::muted()).size(12.0));
        }
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(ClockCmd::Refresh);
        }
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}
