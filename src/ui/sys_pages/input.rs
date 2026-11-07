//! «Миша й клавіатура»: buttons, pointer speed and precision, double-click speed, the wheel,
//! keyboard repeat, the text cursor (`input_page.rs`).

use super::*;
use crate::input_page::{self as input, Change, WHEEL_PAGESCROLL};

#[derive(Clone, Default)]
pub(in crate::ui) struct InputState {
    pub snap: Option<input::Snapshot>,
    pub loading: bool,
    pub show_when_loaded: bool,
    pub message: String,
    /// The page's try-out box.
    pub test: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum InputCmd {
    /// A value shown while dragging; applied when `commit`.
    Change(Change, bool),
    MouseDialog(u32),
    KeyboardDialog,
    Test(String),
}

impl ShellApp {
    pub(in crate::ui) fn input_reload(&mut self) {
        if self.input_state.loading {
            return;
        }
        self.input_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = input::snapshot();
            let _ = proxy.send_event(UserEvent::InputLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_input_loaded(&mut self, snap: input::Snapshot, event_loop: &ActiveEventLoop) {
        self.input_state.snap = Some(snap);
        self.input_state.loading = false;
        if std::mem::take(&mut self.input_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_input_done(&mut self, result: Result<(), String>) {
        self.input_state.message = match result {
            Ok(()) => String::new(),
            Err(err) => loc::owned(format!("Не застосовано: {err}"), format!("Not applied: {err}")),
        };
        self.input_reload();
    }

    pub(in crate::ui) fn apply_input_cmd(&mut self, cmd: InputCmd) {
        match cmd {
            InputCmd::Change(change, commit) => {
                if let Some(s) = self.input_state.snap.as_mut() {
                    shown(s, change);
                }
                if commit {
                    // `SPIF_SENDCHANGE` waits on every window: off the UI thread.
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let result = input::apply(change);
                        let _ = proxy.send_event(UserEvent::InputDone(result));
                    });
                }
            }
            InputCmd::MouseDialog(tab) => input::open_mouse_dialog(tab),
            InputCmd::KeyboardDialog => input::open_keyboard_dialog(),
            InputCmd::Test(text) => self.input_state.test = text,
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

/// The change on the page at once (the system gets it when committed).
fn shown(s: &mut input::Snapshot, c: Change) {
    match c {
        Change::SwapButtons(v) => s.swap_buttons = v,
        Change::Speed(v) => s.speed = v,
        Change::Precision(v) => s.precision = v,
        Change::DoubleClick(v) => s.double_click_ms = v,
        Change::WheelLines(v) => s.wheel_lines = v,
        Change::WheelChars(v) => s.wheel_chars = v,
        Change::WheelInactive(v) => s.wheel_inactive = v,
        Change::SnapToDefault(v) => s.snap_to_default = v,
        Change::Trails(v) => s.trails = v,
        Change::HideTyping(v) => s.hide_typing = v,
        Change::RepeatDelay(v) => s.repeat_delay = v,
        Change::RepeatRate(v) => s.repeat_rate = v,
        Change::Blink(v) => s.blink_ms = v,
        Change::CaretWidth(v) => s.caret_width = v,
    }
}

fn label_cell(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(Vec2::new(260.0, 24.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(260.0);
        ui.label(RichText::new(text).color(chrome::muted()).size(13.0));
    });
}

/// A slider row: the value while dragging, applied on release (or a keyboard step).
fn slider_row(ui: &mut egui::Ui, label: &str, value: u32, range: std::ops::RangeInclusive<u32>, text: impl Fn(u32) -> String, make: impl Fn(u32) -> Change, cmd: &mut Option<InputCmd>) {
    ui.horizontal(|ui| {
        label_cell(ui, label);
        let mut v = value;
        let response = ui.add(egui::Slider::new(&mut v, range).show_value(false));
        ui.label(RichText::new(text(v)).color(chrome::text()).size(13.0));
        if response.changed() || response.drag_stopped() {
            *cmd = Some(InputCmd::Change(make(v), response.drag_stopped() || !response.dragged()));
        }
    });
}

fn check_row(ui: &mut egui::Ui, label: &str, value: bool, make: impl Fn(bool) -> Change, cmd: &mut Option<InputCmd>) {
    let mut v = value;
    if ui.checkbox(&mut v, label).changed() {
        *cmd = Some(InputCmd::Change(make(v), true));
    }
}

pub(in crate::ui) fn paint_input(ui: &mut egui::Ui, state: &InputState) -> Option<InputCmd> {
    let mut cmd: Option<InputCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання параметрів…", "Reading settings…"));
        return cmd;
    };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-input").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        personalize_caption(ui, loc::t("Миша", "Mouse"));
        personalize_card(ui, |ui| {
            check_row(ui, loc::t("Поміняти місцями ліву й праву кнопки", "Swap the left and right buttons"), s.swap_buttons, Change::SwapButtons, &mut cmd);
            slider_row(ui, loc::t("Швидкість вказівника", "Pointer speed"), s.speed, 1..=20, |v| v.to_string(), Change::Speed, &mut cmd);
            check_row(ui, loc::t("Підвищена точність вказівника", "Enhance pointer precision"), s.precision, Change::Precision, &mut cmd);
            slider_row(ui, loc::t("Швидкість подвійного клацання", "Double-click speed"), s.double_click_ms, 200..=900, |v| format!("{v} мс"), Change::DoubleClick, &mut cmd);
            // A double-click test: the area answers to the system's double-click time.
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Перевірка подвійного клацання", "Double-click test"));
                let r = ui.add(Button::new(loc::t("Клацніть двічі тут", "Double-click here")).min_size(Vec2::new(180.0, 26.0)));
                let key = egui::Id::new("liteshell-input-dbl");
                if r.double_clicked() {
                    ui.data_mut(|d| d.insert_temp(key, true));
                }
                if ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false) {
                    ui.label(RichText::new(loc::t("спрацювало", "works")).color(chrome::selected()).size(13.0));
                }
            });
            check_row(ui, loc::t("Ставити вказівник на типову кнопку діалогу", "Snap the pointer to the default button"), s.snap_to_default, Change::SnapToDefault, &mut cmd);
            check_row(ui, loc::t("Приховувати вказівник під час введення тексту", "Hide the pointer while typing"), s.hide_typing, Change::HideTyping, &mut cmd);
            slider_row(
                ui,
                loc::t("Слід вказівника", "Pointer trails"),
                s.trails.max(1),
                1..=7,
                |v| if v <= 1 { loc::t("немає", "none").into() } else { v.to_string() },
                Change::Trails,
                &mut cmd,
            );
        });
        personalize_caption(ui, loc::t("Коліщатко", "Wheel"));
        personalize_card(ui, |ui| {
            let page = s.wheel_lines == WHEEL_PAGESCROLL;
            let mut by_page = page;
            if ui.checkbox(&mut by_page, loc::t("Прокручувати на цілий екран", "Scroll a screen at a time")).changed() {
                cmd = Some(InputCmd::Change(Change::WheelLines(if by_page { WHEEL_PAGESCROLL } else { 3 }), true));
            }
            if !page {
                slider_row(ui, loc::t("Рядків за один крок", "Lines per notch"), s.wheel_lines.clamp(1, 100), 1..=30, |v| v.to_string(), Change::WheelLines, &mut cmd);
            }
            slider_row(ui, loc::t("Символів за крок (вбік)", "Characters per notch (sideways)"), s.wheel_chars.clamp(1, 100), 1..=30, |v| v.to_string(), Change::WheelChars, &mut cmd);
            check_row(ui, loc::t("Прокручувати неактивні вікна під вказівником", "Scroll inactive windows under the pointer"), s.wheel_inactive, Change::WheelInactive, &mut cmd);
        });
        personalize_caption(ui, loc::t("Клавіатура", "Keyboard"));
        personalize_card(ui, |ui| {
            slider_row(
                ui,
                loc::t("Затримка перед повтором", "Repeat delay"),
                3 - s.repeat_delay.min(3),
                0..=3,
                |v| ["1 с", "750 мс", "500 мс", "250 мс"][v.min(3) as usize].to_string(),
                |v| Change::RepeatDelay(3 - v.min(3)),
                &mut cmd,
            );
            slider_row(ui, loc::t("Швидкість повтору", "Repeat rate"), s.repeat_rate, 0..=31, input::repeat_rate_label, Change::RepeatRate, &mut cmd);
            let mut blink = s.blink_ms.is_some();
            if ui.checkbox(&mut blink, loc::t("Курсор у тексті блимає", "The text cursor blinks")).changed() {
                cmd = Some(InputCmd::Change(Change::Blink(blink.then_some(530)), true));
            }
            if let Some(ms) = s.blink_ms {
                // Faster to the right, like Windows' slider.
                slider_row(ui, loc::t("Частота блимання", "Blink rate"), 1300 - ms.clamp(100, 1200), 100..=1200, move |v| format!("{} мс", 1300 - v), |v| Change::Blink(Some(1300 - v)), &mut cmd);
            }
            slider_row(ui, loc::t("Товщина курсору в тексті", "Text cursor width"), s.caret_width, 1..=10, |v| format!("{v} px"), Change::CaretWidth, &mut cmd);
            ui.horizontal(|ui| {
                label_cell(ui, loc::t("Перевірка", "Try it"));
                let mut text = state.test.clone();
                if ui.add(egui::TextEdit::singleline(&mut text).hint_text(loc::t("утримуйте клавішу тут", "hold a key here")).desired_width(260.0)).changed() {
                    cmd = Some(InputCmd::Test(text));
                }
            });
        });
        personalize_caption(ui, loc::t("Ще", "More"));
        ui.horizontal_wrapped(|ui| {
            if pill(ui, true, loc::t("Вказівники…", "Pointers…"), false) {
                cmd = Some(InputCmd::MouseDialog(1));
            }
            if pill(ui, true, loc::t("Обладнання миші…", "Mouse hardware…"), false) {
                cmd = Some(InputCmd::MouseDialog(4));
            }
            if pill(ui, true, loc::t("Клавіатура (класичний діалог)…", "Keyboard (classic dialog)…"), false) {
                cmd = Some(InputCmd::KeyboardDialog);
            }
        });
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    }
    cmd
}
