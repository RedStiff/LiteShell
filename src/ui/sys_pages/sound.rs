//! «Звук»: the playback and recording devices — the default one, levels, mute — and Windows'
//! own Sound dialog for the scheme and a device's advanced tabs (`sound_page.rs`).

use super::*;
use crate::sound_page::{self as sound, Device, State};

#[derive(Clone, Default)]
pub(in crate::ui) struct SoundState {
    pub snap: Option<sound::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum SoundCmd {
    Refresh,
    Default { id: String, comms: bool },
    /// A level being dragged (shown) and, on release, set.
    Level { id: String, percent: u8, commit: bool },
    Mute { id: String, muted: bool },
    Dialog(u32),
}

impl ShellApp {
    pub(in crate::ui) fn sound_reload(&mut self) {
        if self.sound_state.loading {
            return;
        }
        self.sound_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = sound::snapshot();
            let _ = proxy.send_event(UserEvent::SoundLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_sound_loaded(&mut self, snap: sound::Snapshot, event_loop: &ActiveEventLoop) {
        self.sound_state.snap = Some(snap);
        self.sound_state.loading = false;
        if std::mem::take(&mut self.sound_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_sound_done(&mut self, result: Result<String, String>) {
        self.sound_state.busy = false;
        self.sound_state.message = match result {
            Ok(text) => text,
            Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
        };
        self.sound_reload();
        self.request_bar_redraw();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    /// Off the UI thread: Core Audio calls can wait on the audio service.
    fn sound_job(&mut self, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        self.sound_state.busy = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = job();
            let _ = proxy.send_event(UserEvent::SoundDone(result));
        });
    }

    fn sound_device_mut(&mut self, id: &str) -> Option<&mut Device> {
        let s = self.sound_state.snap.as_mut()?;
        s.playback.iter_mut().chain(s.recording.iter_mut()).find(|d| d.id == id)
    }

    pub(in crate::ui) fn apply_sound_cmd(&mut self, cmd: SoundCmd) {
        match cmd {
            SoundCmd::Refresh => {
                self.sound_state.message.clear();
                self.sound_reload();
            }
            SoundCmd::Default { id, comms } => self.sound_job(move || {
                sound::set_default(&id, comms).map(|_| loc::t("Типовий пристрій змінено.", "The default device is changed.").to_string())
            }),
            SoundCmd::Level { id, percent, commit } => {
                if let Some(d) = self.sound_device_mut(&id) {
                    d.level = Some(percent);
                }
                if commit {
                    self.sound_job(move || sound::set_level(&id, percent).map(|_| String::new()));
                }
            }
            SoundCmd::Mute { id, muted } => {
                if let Some(d) = self.sound_device_mut(&id) {
                    d.muted = muted;
                }
                self.sound_job(move || sound::set_mute(&id, muted).map(|_| String::new()));
            }
            SoundCmd::Dialog(tab) => sound::open_dialog(tab),
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn device_rows(ui: &mut egui::Ui, devices: &[Device], idle: bool, cmd: &mut Option<SoundCmd>) {
    if devices.is_empty() {
        ui.label(RichText::new(loc::t("Пристроїв немає.", "No devices.")).color(chrome::muted()).size(13.0));
    }
    for (i, d) in devices.iter().enumerate() {
        if i > 0 {
            ui.separator();
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(330.0);
                let name = if d.name.is_empty() { loc::t("Пристрій", "Device") } else { d.name.as_str() };
                ui.add(egui::Label::new(RichText::new(name).color(chrome::text()).size(13.0).strong()).truncate());
                let mut sub = sound::state_label(d.state).to_string();
                if d.default {
                    sub = loc::owned(format!("{sub} · типовий"), format!("{sub} · default"));
                }
                if d.default_comms && !d.default {
                    sub = loc::owned(format!("{sub} · для дзвінків"), format!("{sub} · for calls"));
                }
                ui.label(RichText::new(sub).color(if d.default { chrome::selected() } else { chrome::muted() }).size(11.0));
            });
            if d.state != State::Active {
                return;
            }
            if let Some(level) = d.level {
                let mut v = level;
                let response = ui.add_enabled(!d.muted, egui::Slider::new(&mut v, 0..=100).show_value(true).suffix("%"));
                if response.changed() || response.drag_stopped() {
                    *cmd = Some(SoundCmd::Level { id: d.id.clone(), percent: v, commit: response.drag_stopped() || !response.dragged() });
                }
            }
            let mut muted = d.muted;
            if ui.add_enabled(idle, egui::Checkbox::new(&mut muted, loc::t("Вимк. звук", "Mute"))).changed() {
                *cmd = Some(SoundCmd::Mute { id: d.id.clone(), muted });
            }
            if !d.default && pill(ui, idle, loc::t("Зробити типовим", "Set as default"), false) {
                *cmd = Some(SoundCmd::Default { id: d.id.clone(), comms: false });
            }
            if !d.default_comms && pill(ui, idle, loc::t("Для дзвінків", "For calls"), false) {
                *cmd = Some(SoundCmd::Default { id: d.id.clone(), comms: true });
            }
        });
    }
}

pub(in crate::ui) fn paint_sound(ui: &mut egui::Ui, state: &SoundState) -> Option<SoundCmd> {
    let mut cmd: Option<SoundCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання пристроїв…", "Reading devices…"));
        return cmd;
    };
    let idle = !state.busy;
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-sound").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        personalize_caption(ui, loc::t("Відтворення", "Playback"));
        personalize_card(ui, |ui| device_rows(ui, &s.playback, idle, &mut cmd));
        personalize_caption(ui, loc::t("Запис", "Recording"));
        personalize_card(ui, |ui| device_rows(ui, &s.recording, idle, &mut cmd));
        personalize_caption(ui, loc::t("Ще", "More"));
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (2u32, loc::t("Звукова схема…", "Sound scheme…")),
                (0, loc::t("Додаткові параметри відтворення…", "Advanced playback settings…")),
                (1, loc::t("Додаткові параметри запису…", "Advanced recording settings…")),
                (3, loc::t("Зв'язок…", "Communications…")),
            ] {
                if pill(ui, true, label, false) {
                    cmd = Some(SoundCmd::Dialog(tab));
                }
            }
            if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
                cmd = Some(SoundCmd::Refresh);
            }
        });
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if let Some(err) = &s.error {
        ui.label(RichText::new(err).color(chrome::muted()).size(12.0));
    }
    cmd
}
