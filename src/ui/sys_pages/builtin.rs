//! «Віджети й Copilot»: Windows' Widgets removed, Copilot turned off for good
//! (`builtin_apps.rs`).

use super::*;
use crate::builtin_apps::{self as builtin, MachineOp};

#[derive(Clone, Default)]
pub(in crate::ui) struct BuiltinState {
    pub snap: Option<builtin::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum BuiltinCmd {
    Refresh,
    RemoveWidgets,
    DisableCopilot,
    EnableCopilot,
    UninstallCopilot,
    PhoneLink(bool),
    GroupPolicy,
    /// The «quiet» user policies (Edge in the background, web search) on / off — one UAC run.
    QuietPolicies(bool),
}

impl ShellApp {
    pub(in crate::ui) fn builtin_reload(&mut self) {
        if self.builtin_state.loading {
            return;
        }
        self.builtin_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = builtin::snapshot();
            let _ = proxy.send_event(UserEvent::BuiltinLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_builtin_loaded(&mut self, snap: builtin::Snapshot, event_loop: &ActiveEventLoop) {
        self.builtin_state.snap = Some(snap);
        self.builtin_state.loading = false;
        if std::mem::take(&mut self.builtin_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    pub(in crate::ui) fn on_builtin_done(&mut self, result: Result<String, String>) {
        self.builtin_state.busy = false;
        self.builtin_state.message = match result {
            Ok(text) => text,
            Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
        };
        self.builtin_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    /// Run `job` off the UI thread; its outcome comes back as `BuiltinDone`.
    fn builtin_job(&mut self, waiting: &str, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.builtin_state.busy {
            return;
        }
        self.builtin_state.busy = true;
        self.builtin_state.message = waiting.to_string();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = job();
            let _ = proxy.send_event(UserEvent::BuiltinDone(result));
        });
    }

    pub(in crate::ui) fn apply_builtin_cmd(&mut self, cmd: BuiltinCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            BuiltinCmd::Refresh => {
                self.builtin_state.message.clear();
                self.builtin_reload();
            }
            BuiltinCmd::RemoveWidgets => {
                if !crate::shell_ops::confirm_owned(
                    owner,
                    loc::t(
                        "Видалити віджети Windows (пакет Windows Web Experience Pack) для вашого користувача і вимкнути їх політикою? Повернути можна з Microsoft Store.",
                        "Remove Windows Widgets (the Windows Web Experience Pack) for your user and turn them off by policy? The Microsoft Store brings them back.",
                    ),
                    loc::t("Видалити віджети", "Remove Widgets"),
                ) {
                    return;
                }
                self.builtin_job(loc::t("Видалення віджетів… (далі — запит UAC для всіх користувачів)", "Removing Widgets… (then a UAC prompt for all users)"), || {
                    builtin::remove_widgets()?;
                    match builtin::apply_machine_admin(&[MachineOp::WidgetsOff(true)]) {
                        Ok(()) => Ok(loc::t("Віджети видалено й вимкнено.", "Widgets removed and turned off.").to_string()),
                        Err(err) if err == builtin::WIDGETS_POLICY_PROTECTED => Ok(loc::t(
                            "Віджети видалено — без пакета вони не запускаються. Їхню політику Windows захищає від програм (драйвер UCPD); за бажанням задайте її в «Редакторі групової політики».",
                            "Widgets removed — without the package they do not start. Windows protects their policy from programs (the UCPD driver); set it in the Group Policy Editor if you like.",
                        )
                        .to_string()),
                        Err(err) => Ok(loc::owned(format!("Віджети видалено; політику не задано: {err}"), format!("Widgets removed; the policy is not set: {err}"))),
                    }
                });
            }
            BuiltinCmd::DisableCopilot => {
                self.builtin_job(loc::t("Вимкнення Copilot… (запит UAC — для всіх користувачів)", "Turning Copilot off… (a UAC prompt — for all users)"), || {
                    builtin::disable_copilot_user();
                    builtin::apply_machine_admin(&[MachineOp::CopilotOff(true)])
                        .map(|_| loc::t("Copilot вимкнено повністю.", "Copilot is turned off completely.").to_string())
                        .or_else(|err| Ok(loc::owned(format!("Copilot вимкнено для вас; для всіх — ні: {err}"), format!("Copilot turned off for you; not for all users: {err}"))))
                });
            }
            BuiltinCmd::EnableCopilot => {
                self.builtin_job(loc::t("Увімкнення Copilot… (запит UAC)", "Turning Copilot on… (a UAC prompt)"), || {
                    builtin::enable_copilot_user();
                    builtin::apply_machine_admin(&[MachineOp::CopilotOff(false)])
                        .map(|_| loc::t("Copilot знову дозволено.", "Copilot is allowed again.").to_string())
                });
            }
            BuiltinCmd::PhoneLink(off) => {
                self.builtin_job(loc::t("Зміна Phone Link…", "Changing Phone Link…"), move || {
                    if off {
                        crate::slim_hosts::apply_phone_link_off();
                        Ok(loc::t("Phone Link вимкнено.", "Phone Link is off.").to_string())
                    } else {
                        crate::slim_hosts::restore_phone_link();
                        Ok(loc::t("Phone Link знову дозволено.", "Phone Link is allowed again.").to_string())
                    }
                });
            }
            BuiltinCmd::GroupPolicy => crate::taskbar::open_uri("gpedit.msc"),
            BuiltinCmd::QuietPolicies(on) => {
                self.builtin_job(loc::t("Запис політик… (запит UAC)", "Writing the policies… (a UAC prompt)"), move || {
                    builtin::apply_machine_admin(&[MachineOp::QuietPolicies(on)]).map(|_| {
                        if on {
                            loc::t("Політики застосовано: Edge не працює у фоні, пошук без інтернету.", "Policies applied: no Edge in the background, no web in search.").to_string()
                        } else {
                            loc::t("Політики знято — як за замовчуванням Windows.", "Policies removed — Windows defaults.").to_string()
                        }
                    })
                });
            }
            BuiltinCmd::UninstallCopilot => {
                let Some(uninstall) = self.builtin_state.snap.as_ref().map(|s| s.copilot_uninstall.clone()).filter(|u| !u.is_empty()) else {
                    return;
                };
                if !crate::shell_ops::confirm_owned(
                    owner,
                    loc::t("Видалити застосунок Copilot з комп'ютера?", "Remove the Copilot app from this computer?"),
                    loc::t("Видалити Copilot", "Remove Copilot"),
                ) {
                    return;
                }
                self.builtin_state.message = match builtin::uninstall_copilot(&uninstall) {
                    Ok(()) => loc::t("Запущено деінсталятор Copilot.", "The Copilot uninstaller is running.").into(),
                    Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
                };
            }
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn status(ui: &mut egui::Ui, label: &str, ok: bool, yes: &str, no: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(260.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(260.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(13.0));
        });
        let (text, color) = if ok { (yes, chrome::selected()) } else { (no, chrome::text()) };
        ui.label(RichText::new(text).color(color).size(13.0));
    });
}

pub(in crate::ui) fn paint_builtin(ui: &mut egui::Ui, state: &BuiltinState) -> Option<BuiltinCmd> {
    let mut cmd: Option<BuiltinCmd> = None;
    let Some(s) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання стану…", "Reading the state…"));
        return cmd;
    };
    let idle = !state.busy;
    personalize_caption(ui, loc::t("Віджети Windows", "Windows Widgets"));
    personalize_card(ui, |ui| {
        ui.label(
            RichText::new(loc::t(
                "Дошка віджетів і її WebView. LiteShell має власні віджети стільниці — вбудовані не потрібні.",
                "The widgets board and its WebView. LiteShell has its own desktop widgets — the built-in ones are not needed.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        status(ui, loc::t("Пакет Windows Web Experience", "Windows Web Experience Pack"), s.widgets_package.is_none(), loc::t("видалено", "removed"), loc::t("встановлено", "installed"));
        status(ui, loc::t("Політика «Дозволити віджети»", "Policy «Allow widgets»"), s.widgets_policy_machine, loc::t("вимкнено", "off"), loc::t("не задано (захищена Windows)", "not set (Windows protects it)"));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if s.widgets_package.is_some() && pill(ui, idle, loc::t("Видалити віджети…", "Remove Widgets…"), true) {
                cmd = Some(BuiltinCmd::RemoveWidgets);
            }
            if !s.widgets_policy_machine && pill(ui, true, loc::t("Редактор групової політики…", "Group Policy Editor…"), false) {
                cmd = Some(BuiltinCmd::GroupPolicy);
            }
        });
        if !s.widgets_policy_machine {
            ui.label(
                RichText::new(loc::t(
                    "Політику віджетів Windows дозволяє змінити лише через групову політику: Конфігурація комп'ютера → Адміністративні шаблони → Компоненти Windows → Віджети → «Дозволити віджети» = Вимкнено. Без пакета віджети не запускаються й так.",
                    "Windows lets only Group Policy change the Widgets policy: Computer Configuration → Administrative Templates → Windows Components → Widgets → «Allow widgets» = Disabled. Without the package Widgets do not start anyway.",
                ))
                .color(chrome::muted())
                .size(11.0),
            );
        }
    });
    personalize_caption(ui, "Copilot");
    personalize_card(ui, |ui| {
        ui.label(
            RichText::new(loc::t(
                "Застосунок Copilot Windows. GitHub Copilot у редакторах коду не зачіпається.",
                "The Windows Copilot app. GitHub Copilot in code editors is not touched.",
            ))
            .color(chrome::muted())
            .size(12.0),
        );
        match &s.copilot_version {
            Some(v) => status(ui, loc::t("Застосунок", "App"), false, "", &loc::owned(format!("встановлено, {v}"), format!("installed, {v}"))),
            None => status(ui, loc::t("Застосунок", "App"), true, loc::t("не встановлено", "not installed"), ""),
        }
        status(ui, loc::t("Запущено", "Running"), s.copilot_running == 0, loc::t("ні", "no"), &s.copilot_running.to_string());
        status(ui, loc::t("Політика (ваш користувач)", "Policy (your user)"), s.copilot_policy_user, loc::t("вимкнено", "off"), loc::t("не задано", "not set"));
        status(ui, loc::t("Політика (усі користувачі)", "Policy (all users)"), s.copilot_policy_machine, loc::t("вимкнено", "off"), loc::t("не задано", "not set"));
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if s.copilot_off() {
                if pill(ui, idle, loc::t("Дозволити Copilot знову…", "Allow Copilot again…"), false) {
                    cmd = Some(BuiltinCmd::EnableCopilot);
                }
            } else if pill(ui, idle, loc::t("Вимкнути Copilot повністю…", "Turn Copilot off completely…"), true) {
                cmd = Some(BuiltinCmd::DisableCopilot);
            }
            if s.copilot_version.is_some() && !s.copilot_uninstall.is_empty() && pill(ui, idle, loc::t("Видалити застосунок Copilot…", "Remove the Copilot app…"), false) {
                cmd = Some(BuiltinCmd::UninstallCopilot);
            }
        });
        ui.label(
            RichText::new(loc::t(
                "Вимкнення: політика «Вимкнути Windows Copilot» для вас і (UAC) для всіх, без фонової роботи, запущений Copilot закривається, посилання ms-copilot: не відкриваються.",
                "Off: the «Turn off Windows Copilot» policy for you and (UAC) all users, no background run, a running Copilot is closed, ms-copilot: links are not opened.",
            ))
            .color(chrome::muted())
            .size(11.0),
        );
    });
    personalize_caption(ui, loc::t("Зв'язок із телефоном (Phone Link)", "Phone Link"));
    personalize_card(ui, |ui| {
        let mut off = s.phone_off;
        if ui
            .add_enabled(idle, egui::Checkbox::new(&mut off, loc::t("Вимкнути Phone Link і «Продовжити з телефона»", "Turn off Phone Link and «Resume from phone»")))
            .changed()
        {
            cmd = Some(BuiltinCmd::PhoneLink(off));
        }
        status(ui, loc::t("Його процеси", "Its processes"), s.phone_running == 0, loc::t("не запущені", "not running"), &loc::owned(format!("запущено: {}", s.phone_running), format!("running: {}", s.phone_running)));
        ui.label(
            RichText::new(loc::t(
                "Без фонової роботи, міжпристроїві функції вимкнено, процеси закриваються. Зняти прапорець — усе як було (для вашого користувача, без прав адміністратора).",
                "No background run, cross-device features off, its processes closed. Clear the box — all as it was (your user, no administrator).",
            ))
            .color(chrome::muted())
            .size(11.0),
        );
    });
    personalize_caption(ui, loc::t("Фонова робота Edge і вебпошук", "Edge in the background and web search"));
    personalize_card(ui, |ui| {
        let total = crate::slim_hosts::QUIET_POLICIES.len();
        let applied = total - s.quiet_pending.min(total);
        status(
            ui,
            loc::t("Політики вашого користувача", "Your user's policies"),
            s.quiet_pending == 0,
            loc::t("застосовано", "applied"),
            &loc::owned(format!("застосовано {applied} з {total}"), format!("{applied} of {total} applied")),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if s.quiet_pending > 0 && pill(ui, idle, loc::t("Застосувати (UAC)…", "Apply (UAC)…"), true) {
                cmd = Some(BuiltinCmd::QuietPolicies(true));
            }
            if applied > 0 && pill(ui, idle, loc::t("Зняти політики (UAC)…", "Remove the policies (UAC)…"), false) {
                cmd = Some(BuiltinCmd::QuietPolicies(false));
            }
        });
        ui.label(
            RichText::new(loc::t(
                "Edge без «Прискорення запуску» і без роботи у фоні після закриття; пошук Windows без вебрезультатів, хмари й Cortana. Це політики вашого користувача, але Windows дозволяє встановлювати їх лише з правами адміністратора.",
                "Edge without Startup Boost and without running in the background once closed; Windows search without web results, cloud and Cortana. These are your user's policies, but Windows lets only an administrator write them.",
            ))
            .color(chrome::muted())
            .size(11.0),
        );
    });
    ui.add_space(4.0);
    if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
        cmd = Some(BuiltinCmd::Refresh);
    }
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}
