import re

p = 'src/ui.rs'
s = open(p, encoding='utf-8').read()


def rep(old, new, count=1):
    global s
    assert s.count(old) == count, (s.count(old), old[:80])
    s = s.replace(old, new)


# Every PopoutId list gets Update after Display.
s = re.sub(r'(?m)^(\s*)PopoutId::Display,\n', lambda m: m.group(0) + m.group(1) + 'PopoutId::Update,\n', s)
rep('''                | PopoutId::Display
''', '''                | PopoutId::Display
                | PopoutId::Update
''')
rep('''            PopoutId::Display => self.display.as_ref(),
''', '''            PopoutId::Display => self.display.as_ref(),
            PopoutId::Update => self.update_win.as_ref(),
''')
rep('''            PopoutId::Display => self.display.as_mut(),
''', '''            PopoutId::Display => self.display.as_mut(),
            PopoutId::Update => self.update_win.as_mut(),
''')
rep('''                    PopoutId::Display => self.display = None,
''', '''                    PopoutId::Display => self.display = None,
                    PopoutId::Update => self.update_win = None,
''')
rep('''                                    PopoutId::Display => paint_display_panel(ui, &display),
''', '''                                    PopoutId::Display => paint_display_panel(ui, &display),
                                    PopoutId::Update => paint_update_panel(ui, &update),
''')
rep('''            PopoutId::Display => (
                DISPLAY_WIDTH_DIP,
                240.0,
                DISPLAY_WIDTH_DIP,
                DISPLAY_HEIGHT_DIP,
            ),
''', '''            PopoutId::Display => (
                DISPLAY_WIDTH_DIP,
                240.0,
                DISPLAY_WIDTH_DIP,
                DISPLAY_HEIGHT_DIP,
            ),
            PopoutId::Update => (
                UPDATE_WIDTH_DIP,
                200.0,
                UPDATE_WIDTH_DIP,
                UPDATE_HEIGHT_DIP,
            ),
''')
rep('''        let display = if id == PopoutId::Display {
            self.display_state.clone()
        } else {
            DisplayState::default()
        };
''', '''        let display = if id == PopoutId::Display {
            self.display_state.clone()
        } else {
            DisplayState::default()
        };
        let update = if id == PopoutId::Update {
            self.update_state.clone()
        } else {
            UpdateState::default()
        };
''')
rep('''const DISPLAY_HEIGHT_DIP: f32 = 660.0;
''', '''const DISPLAY_HEIGHT_DIP: f32 = 660.0;
const UPDATE_WIDTH_DIP: f32 = 420.0;
const UPDATE_HEIGHT_DIP: f32 = 340.0;
''')
rep('''    Display,
    Run,
    Switcher,
    DesksOverview,
}
''', '''    Display,
    Update,
    Run,
    Switcher,
    DesksOverview,
}
''')
rep('''    DisplayDone(DisplayOutcome),
''', '''    DisplayDone(DisplayOutcome),
    /// CPL «Оновлення Windows» / `ms-settings:windowsupdate*`.
    OpenUpdate,
    /// A Windows Update worker (status / scan / Settings) finished.
    UpdateDone(UpdateOutcome),
''')
rep('''    Kept(Result<(), String>),
    Reverted,
}
''', '''    Kept(Result<(), String>),
    Reverted,
}

#[derive(Clone, Debug)]
pub enum UpdateOutcome {
    Status(windows_update::Status),
    /// `Err` — UsoClient did not start.
    Scanned(Result<windows_update::Status, String>),
    /// «Системні оновлення»: whether any Settings route opened.
    System(bool),
}
''')
rep('''/// What the Personalize popout shows of the system background (H4).''', '''/// What the Update window shows; `status` is `None` until the first wuapi read lands.
#[derive(Clone, Default)]
struct UpdateState {
    status: Option<windows_update::Status>,
    message: String,
    /// `UsoClient StartScan` + the last-search watch are running.
    scanning: bool,
    /// The Settings chain for `ms-settings:windowsupdate` is running.
    opening_system: bool,
}

enum UpdateCmd {
    Close,
    Drag,
    Check,
    OpenSystem,
}

/// What the Personalize popout shows of the system background (H4).''')
rep('''    Display(DisplayCmd),
''', '''    Display(DisplayCmd),
    Update(UpdateCmd),
''')
rep('''    display: Option<PopoutWin>,
    display_state: DisplayState,
''', '''    display: Option<PopoutWin>,
    display_state: DisplayState,
    update_win: Option<PopoutWin>,
    update_state: UpdateState,
''')
rep('''            display: None,
            display_state: DisplayState::default(),
''', '''            display: None,
            display_state: DisplayState::default(),
            update_win: None,
            update_state: UpdateState::default(),
''')
rep('''            DISPLAY_HEIGHT_DIP,
            PopoutAnchor::Free,
        );
''', '''            DISPLAY_HEIGHT_DIP,
            PopoutAnchor::Free,
        );
        self.update_win = self.make_popout(
            event_loop,
            "LiteShellUpdate",
            UPDATE_WIDTH_DIP,
            UPDATE_HEIGHT_DIP,
            PopoutAnchor::Free,
        );
''')
rep('''    display_settings::set_opener(move || {
        let _ = display_proxy.send_event(UserEvent::OpenDisplay);
    });
''', '''    display_settings::set_opener(move || {
        let _ = display_proxy.send_event(UserEvent::OpenDisplay);
    });
    let update_proxy = proxy.clone();
    windows_update::set_opener(move || {
        let _ = update_proxy.send_event(UserEvent::OpenUpdate);
    });
''')
rep('''            cpl::CplUiRequest::OpenDisplay => self.open_display(event_loop),
''', '''            cpl::CplUiRequest::OpenDisplay => self.open_display(event_loop),
            cpl::CplUiRequest::OpenWindowsUpdate => self.open_update(event_loop),
''')
rep('''            BarCmd::Display(cmd) => self.apply_display_cmd(event_loop, cmd),
''', '''            BarCmd::Display(cmd) => self.apply_display_cmd(event_loop, cmd),
            BarCmd::Update(cmd) => self.apply_update_cmd(event_loop, cmd),
''')
rep('''            UserEvent::DisplayDone(outcome) => self.on_display_done(outcome),
''', '''            UserEvent::DisplayDone(outcome) => self.on_display_done(outcome),
            UserEvent::OpenUpdate => {
                self.task_nav = None;
                self.open_update(event_loop);
            }
            UserEvent::UpdateDone(outcome) => self.on_update_done(outcome),
''')
rep('''    fn tick_display_confirm(&mut self) {''', '''    /// Thin Windows Update window: the wuapi dates are read off the UI thread each open.
    fn open_update(&mut self, event_loop: &ActiveEventLoop) {
        if self.bar.is_none() {
            logutil::info("update ignored: windows not created yet");
            return;
        }
        logutil::info("ui windows update window");
        if self.popout_visible(PopoutId::Update) {
            self.activate_popout_foreground(PopoutId::Update);
            return;
        }
        if !self.update_state.scanning && !self.update_state.opening_system {
            self.update_state.message.clear();
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let status = windows_update::read_status();
            let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::Status(status)));
        });
        self.show_popout(PopoutId::Update, event_loop);
    }

    fn request_update_redraw(&self) {
        if let Some(pop) = self.popout(PopoutId::Update) {
            if pop.visible {
                pop.surface.window().request_redraw();
            }
        }
    }

    fn apply_update_cmd(&mut self, event_loop: &ActiveEventLoop, cmd: UpdateCmd) {
        let state = &mut self.update_state;
        match cmd {
            UpdateCmd::Close => {
                self.hide_popout(PopoutId::Update, event_loop);
                return;
            }
            UpdateCmd::Drag => {
                self.start_popout_drag(PopoutId::Update);
                return;
            }
            UpdateCmd::Check if !state.scanning => {
                state.scanning = true;
                state.message = loc::t(
                    "Пошук оновлень… Це може тривати кілька хвилин.",
                    "Checking for updates… This can take a few minutes.",
                )
                .to_string();
                let before = state.status.as_ref().and_then(|s| s.last_search.clone());
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let result = windows_update::start_scan(before);
                    let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::Scanned(result)));
                });
            }
            UpdateCmd::OpenSystem if !state.opening_system => {
                state.opening_system = true;
                state.message.clear();
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let opened = crate::shell_ops::try_open_system_windows_update();
                    let _ = proxy.send_event(UserEvent::UpdateDone(UpdateOutcome::System(opened)));
                });
            }
            _ => {}
        }
        self.request_update_redraw();
    }

    fn on_update_done(&mut self, outcome: UpdateOutcome) {
        let state = &mut self.update_state;
        match outcome {
            UpdateOutcome::Status(status) => state.status = Some(status),
            UpdateOutcome::Scanned(Ok(status)) => {
                let before = state.status.as_ref().and_then(|s| s.last_search.clone());
                state.message = if status.unavailable {
                    loc::t(
                        "Служба Windows Update недоступна.",
                        "The Windows Update service is unavailable.",
                    )
                    .to_string()
                } else if status.last_search != before {
                    loc::t("Перевірку завершено.", "Check finished.").to_string()
                } else {
                    loc::t(
                        "Перевірку запущено; Windows Update завершить її у фоні.",
                        "Check started; Windows Update finishes it in the background.",
                    )
                    .to_string()
                };
                state.status = Some(status);
                state.scanning = false;
            }
            UpdateOutcome::Scanned(Err(err)) => {
                state.message = err;
                state.scanning = false;
            }
            UpdateOutcome::System(opened) => {
                state.opening_system = false;
                state.message = if opened {
                    String::new()
                } else {
                    loc::t(
                        "Системна сторінка оновлень недоступна в режимі єдиної оболонки — скористайтеся «Перевірити».",
                        "The system update page is unavailable in sole-shell mode — use «Check».",
                    )
                    .to_string()
                };
            }
        }
        self.request_update_redraw();
    }

    fn tick_display_confirm(&mut self) {''')
rep('''    cmd.map_or(BarCmd::None, BarCmd::Display)
}
''', '''    cmd.map_or(BarCmd::None, BarCmd::Display)
}

/// Thin «Оновлення Windows» (see `docs/windows-update-access.md`): wuapi dates, a scan via
/// `UsoClient StartScan`, and the system Settings page when it can open. No install / restart.
fn paint_update_panel(ui: &mut egui::Ui, state: &UpdateState) -> BarCmd {
    let mut cmd: Option<UpdateCmd> = None;
    ui.set_width(ui.available_width());
    match floating_header(ui, loc::t("Оновлення Windows", "Windows Update")) {
        FloatingHeader::Close => cmd = Some(UpdateCmd::Close),
        FloatingHeader::Drag => cmd = Some(UpdateCmd::Drag),
        FloatingHeader::None => {}
    }

    personalize_caption(ui, loc::t("Стан", "Status"));
    personalize_card(ui, |ui| {
        let never = loc::t("ще не було", "never");
        match &state.status {
            None => {
                ui.colored_label(chrome::muted(), loc::t("Читання стану…", "Reading status…"));
            }
            Some(status) if status.unavailable => {
                ui.colored_label(
                    chrome::muted(),
                    loc::t(
                        "Служба Windows Update недоступна.",
                        "The Windows Update service is unavailable.",
                    ),
                );
            }
            Some(status) => {
                let row = |ui: &mut egui::Ui, label: &str, value: Option<&str>| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
                        ui.label(RichText::new(value.unwrap_or(never)).color(chrome::text()));
                    });
                };
                row(
                    ui,
                    loc::t("Остання перевірка:", "Last checked:"),
                    status.last_search.as_deref(),
                );
                row(
                    ui,
                    loc::t("Останнє встановлення:", "Last installed:"),
                    status.last_install.as_deref(),
                );
            }
        }
    });

    ui.add_space(4.0);
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(13.0));
    }
    ui.horizontal(|ui| {
        let pill = |ui: &mut egui::Ui, enabled: bool, label: &str, accent: bool| {
            let (fill, text) = if accent {
                (chrome::selected(), chrome::panel())
            } else {
                (chrome::elevated(), chrome::text())
            };
            ui.add_enabled(
                enabled,
                Button::new(RichText::new(label).color(text))
                    .fill(fill)
                    .corner_radius(chrome::pill_rounding())
                    .min_size(Vec2::new(104.0, 30.0)),
            )
            .clicked()
        };
        if pill(ui, !state.scanning, loc::t("Перевірити", "Check"), true) {
            cmd = Some(UpdateCmd::Check);
        }
        if pill(
            ui,
            !state.opening_system,
            loc::t("Системні оновлення", "System updates"),
            false,
        ) {
            cmd = Some(UpdateCmd::OpenSystem);
        }
    });
    cmd.map_or(BarCmd::None, BarCmd::Update)
}
''')
open(p, 'w', encoding='utf-8', newline='\r\n').write(s)
print('ok')
