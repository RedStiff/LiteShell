//! «Властивості кошика»: each drive's bin — its size limit or «delete right away» — and the
//! confirmation before deleting (`recycle.rs`, Windows' own settings).

use super::*;
use crate::recycle::{self, BinSettings};

#[derive(Clone, Default)]
pub(in crate::ui) struct BinState {
    pub snap: Option<BinSettings>,
    pub loading: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum BinCmd {
    /// A drive: its limit in MB (shown while dragging; written when `commit`) and «nuke».
    Volume { guid: String, max_mb: u32, nuke: bool, commit: bool },
    Confirm(bool),
    OpenBin,
    Empty,
}

impl ShellApp {
    pub(in crate::ui) fn bin_reload(&mut self) {
        if self.bin_state.loading {
            return;
        }
        self.bin_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = recycle::bin_settings();
            let _ = proxy.send_event(UserEvent::BinLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_bin_loaded(&mut self, snap: BinSettings, event_loop: &ActiveEventLoop) {
        self.bin_state.snap = Some(snap);
        self.bin_state.loading = false;
        if std::mem::take(&mut self.bin_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn apply_bin_cmd(&mut self, cmd: BinCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            BinCmd::Volume { guid, max_mb, nuke, commit } => {
                if let Some(v) = self.bin_state.snap.as_mut().and_then(|s| s.volumes.iter_mut().find(|v| v.guid == guid)) {
                    v.max_mb = Some(max_mb);
                    v.nuke = nuke;
                }
                if commit {
                    self.bin_state.message = match recycle::set_volume_bin(&guid, max_mb, nuke) {
                        Ok(()) => loc::t("Збережено.", "Saved.").into(),
                        Err(err) => loc::owned(format!("Не збережено: {err}"), format!("Not saved: {err}")),
                    };
                }
            }
            BinCmd::Confirm(on) => {
                recycle::set_confirm_recycle(on);
                if let Some(s) = self.bin_state.snap.as_mut() {
                    s.confirm = recycle::confirm_recycle();
                }
            }
            BinCmd::OpenBin => crate::files::open_path(std::path::Path::new(recycle::BIN)),
            BinCmd::Empty => {
                if crate::shell_ops::confirm_owned(
                    owner,
                    loc::t("Остаточно видалити все з Кошика? Відновити буде неможливо.", "Delete everything in the Recycle Bin for good? It cannot be undone."),
                    loc::t("Очистити Кошик", "Empty the Recycle Bin"),
                ) {
                    let ok = recycle::empty(owner.unwrap_or_default());
                    self.bin_state.message = if ok { loc::t("Кошик очищено.", "The Recycle Bin is empty.").into() } else { loc::t("Кошик не очищено.", "The Recycle Bin was not emptied.").into() };
                    self.bin_reload();
                }
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

pub(in crate::ui) fn paint_bin(ui: &mut egui::Ui, state: &BinState) -> Option<BinCmd> {
    let mut cmd: Option<BinCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання дисків…", "Reading drives…"));
        return cmd;
    };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    egui::ScrollArea::vertical().id_salt("liteshell-bin").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        let (items, used) = s.volumes.iter().fold((0u64, 0u64), |(n, b), v| (n + v.items, b + v.used_bytes));
        ui.label(
            RichText::new(loc::owned(
                format!("У Кошику {items} елементів, {}.", crate::network_page::bytes_label(used)),
                format!("{items} items in the Recycle Bin, {}.", crate::network_page::bytes_label(used)),
            ))
            .color(chrome::text())
            .size(14.0),
        );
        for v in &s.volumes {
            let title = if v.label.is_empty() { v.root.clone() } else { format!("{} ({})", v.label, v.root.trim_end_matches('\\')) };
            personalize_caption(ui, &title);
            personalize_card(ui, |ui| {
                ui.label(
                    RichText::new(loc::owned(
                        format!("Диск {}, у кошику {}", crate::network_page::bytes_label(v.total_bytes), crate::network_page::bytes_label(v.used_bytes)),
                        format!("Drive {}, {} in the bin", crate::network_page::bytes_label(v.total_bytes), crate::network_page::bytes_label(v.used_bytes)),
                    ))
                    .color(chrome::muted())
                    .size(12.0),
                );
                let total_mb = (v.total_bytes / (1024 * 1024)).max(1) as u32;
                // Windows' own default when nothing is set: about 5 % of the drive.
                let current = v.max_mb.unwrap_or((total_mb / 20).max(1));
                let mut nuke = v.nuke;
                if ui.checkbox(&mut nuke, loc::t("Не переміщувати файли до Кошика — видаляти одразу", "Do not move files to the Recycle Bin — delete right away")).changed() {
                    cmd = Some(BinCmd::Volume { guid: v.guid.clone(), max_mb: current, nuke, commit: true });
                }
                if !v.nuke {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(loc::t("Максимальний розмір", "Maximum size")).color(chrome::muted()).size(13.0));
                        let mut mb = current.min(total_mb);
                        let r = ui.add(egui::Slider::new(&mut mb, 1..=total_mb).logarithmic(true).show_value(false));
                        let pct = f64::from(mb) * 100.0 / f64::from(total_mb);
                        ui.label(RichText::new(format!("{} ({pct:.1} %)", crate::network_page::bytes_label(u64::from(mb) * 1024 * 1024))).color(chrome::text()).size(13.0));
                        if v.max_mb.is_none() {
                            ui.label(RichText::new(loc::t("(типово Windows)", "(Windows' default)")).color(chrome::muted()).size(11.0));
                        }
                        if r.changed() || r.drag_stopped() {
                            cmd = Some(BinCmd::Volume { guid: v.guid.clone(), max_mb: mb, nuke: false, commit: r.drag_stopped() || !r.dragged() });
                        }
                    });
                }
            });
        }
        personalize_caption(ui, loc::t("Видалення", "Deleting"));
        personalize_card(ui, |ui| {
            let mut confirm = s.confirm;
            if ui.checkbox(&mut confirm, loc::t("Питати підтвердження перед переміщенням до Кошика", "Ask before moving to the Recycle Bin")).changed() {
                cmd = Some(BinCmd::Confirm(confirm));
            }
            ui.label(RichText::new(loc::t("Остаточне видалення (Shift+Delete) підтверджується завжди.", "Deleting for good (Shift+Delete) always asks.")).color(chrome::muted()).size(11.0));
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if pill(ui, true, loc::t("Відкрити Кошик", "Open the Recycle Bin"), false) {
                cmd = Some(BinCmd::OpenBin);
            }
            if items > 0 && pill(ui, true, loc::t("Очистити Кошик…", "Empty the Recycle Bin…"), false) {
                cmd = Some(BinCmd::Empty);
            }
        });
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    }
    cmd
}
