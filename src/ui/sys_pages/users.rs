//! «Облікові записи користувачів»: the local accounts, one's own password, and with UAC
//! adding, editing (name, full name, description, type, password options, groups), enabling
//! and deleting accounts (`users_page.rs`). Edits collect into a list applied in one UAC run.

use super::*;
use crate::users_page::{self as users, Account, PwFlag, UserOp};

/// The «add an account» form.
#[derive(Clone, Default)]
pub(in crate::ui) struct NewAccount {
    pub name: String,
    pub full_name: String,
    pub admin: bool,
    pub must_change: bool,
}

/// The edit boxes of the selected account (filled from it when it is selected).
#[derive(Clone, Default)]
pub(in crate::ui) struct AccountEdit {
    pub of: String,
    pub name: String,
    pub full_name: String,
    pub comment: String,
}

#[derive(Clone, Default)]
pub(in crate::ui) struct UsersState {
    pub snap: Option<users::Snapshot>,
    pub loading: bool,
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
    pub selected: Option<String>,
    /// `Some` while the add form is open.
    pub adding: Option<NewAccount>,
    pub edit: AccountEdit,
    /// Changes waiting for «Застосувати» (one UAC run).
    pub pending: Vec<UserOp>,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum UsersCmd {
    Refresh,
    Select(String),
    ChangeMyPassword,
    /// Open / close the add form.
    AddForm(bool),
    AddField(AddField),
    Create,
    /// An edit box of the selected account.
    Edit(EditField, String),
    /// Queue a change (replacing a queued one of the same kind).
    Queue(UserOp),
    Unqueue(usize),
    ApplyQueued,
    DropQueued,
    /// Right away (UAC, with a question where it matters).
    Admin(UserOp),
    OpenProfile(String),
    Netplwiz,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum AddField {
    Name(String),
    FullName(String),
    Admin(bool),
    MustChange(bool),
}

#[derive(Clone, Copy, Debug)]
pub(in crate::ui) enum EditField {
    Name,
    FullName,
    Comment,
}

/// The same kind of change to the same account (and group): the later one replaces it.
fn same_kind(a: &UserOp, b: &UserOp) -> bool {
    use UserOp::*;
    a.account() == b.account()
        && match (a, b) {
            (Rename(..), Rename(..)) | (SetFullName(..), SetFullName(..)) | (SetComment(..), SetComment(..)) | (SetAdmin(..), SetAdmin(..)) => true,
            (SetPwFlag(_, f, _), SetPwFlag(_, g, _)) => f == g,
            (Group(_, g, _), Group(_, h, _)) => g == h,
            _ => false,
        }
}

/// What the account shows with the queued changes on it.
fn with_pending(a: &Account, pending: &[UserOp]) -> Account {
    let mut out = a.clone();
    for op in pending.iter().filter(|o| o.account() == a.name) {
        match op {
            UserOp::SetAdmin(_, on) => out.admin = *on,
            UserOp::SetPwFlag(_, PwFlag::NeverExpires, on) => out.password_never_expires = *on,
            UserOp::SetPwFlag(_, PwFlag::CantChange, on) => out.password_cant_change = *on,
            UserOp::SetPwFlag(_, PwFlag::MustChange, on) => out.must_change = *on,
            UserOp::Group(_, g, on) => {
                out.groups.retain(|x| !x.eq_ignore_ascii_case(g));
                if *on {
                    out.groups.push(g.clone());
                }
            }
            _ => {}
        }
    }
    out
}

fn describe(op: &UserOp) -> String {
    let n = op.account();
    match op {
        UserOp::Rename(_, to) => loc::owned(format!("«{n}» → перейменувати на «{to}»"), format!("«{n}» → rename to «{to}»")),
        UserOp::SetFullName(_, v) => loc::owned(format!("«{n}»: повне ім'я «{v}»"), format!("«{n}»: full name «{v}»")),
        UserOp::SetComment(_, v) => loc::owned(format!("«{n}»: опис «{v}»"), format!("«{n}»: description «{v}»")),
        UserOp::SetAdmin(_, true) => loc::owned(format!("«{n}»: адміністратор"), format!("«{n}»: administrator")),
        UserOp::SetAdmin(_, false) => loc::owned(format!("«{n}»: стандартний користувач"), format!("«{n}»: standard user")),
        UserOp::SetPwFlag(_, f, on) => {
            let what = match f {
                PwFlag::NeverExpires => loc::t("пароль не закінчується", "password never expires"),
                PwFlag::CantChange => loc::t("не може змінювати пароль", "cannot change the password"),
                PwFlag::MustChange => loc::t("змінити пароль при вході", "change the password at sign-in"),
            };
            format!("«{n}»: {what} — {}", if *on { loc::t("так", "yes") } else { loc::t("ні", "no") })
        }
        UserOp::Group(_, g, on) => loc::owned(
            format!("«{n}»: {} групи «{g}»", if *on { "додати до" } else { "прибрати з" }),
            format!("«{n}»: {} the group «{g}»", if *on { "add to" } else { "remove from" }),
        ),
        _ => op.token(),
    }
}

impl ShellApp {
    pub(in crate::ui) fn users_reload(&mut self) {
        if self.users_state.loading {
            return;
        }
        self.users_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = users::snapshot();
            let _ = proxy.send_event(UserEvent::UsersLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_users_loaded(&mut self, snap: users::Snapshot, event_loop: &ActiveEventLoop) {
        let exists = |n: &String| snap.accounts.iter().any(|a| &a.name == n);
        if !self.users_state.selected.as_ref().is_some_and(exists) {
            self.users_state.selected = snap.accounts.iter().find(|a| a.current).map(|a| a.name.clone());
        }
        self.users_state.snap = Some(snap);
        self.users_state.loading = false;
        self.users_fill_edit(true);
        if std::mem::take(&mut self.users_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    /// The edit boxes from the selected account (`force` = also when they show it already).
    fn users_fill_edit(&mut self, force: bool) {
        let s = &mut self.users_state;
        let Some(a) = s.selected.as_ref().and_then(|n| s.snap.as_ref()?.accounts.iter().find(|a| &a.name == n)) else { return };
        if force || s.edit.of != a.name {
            s.edit = AccountEdit { of: a.name.clone(), name: a.name.clone(), full_name: a.full_name.clone(), comment: a.comment.clone() };
        }
    }

    pub(in crate::ui) fn on_users_done(&mut self, result: Result<String, String>) {
        self.users_state.busy = false;
        self.users_state.message = match result {
            Ok(text) => text,
            Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
        };
        self.users_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn users_job(&mut self, waiting: String, job: impl FnOnce() -> Result<String, String> + Send + 'static) {
        if self.users_state.busy {
            return;
        }
        self.users_state.busy = true;
        self.users_state.message = waiting;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = job();
            let _ = proxy.send_event(UserEvent::UsersDone(result));
        });
    }

    fn users_queue(&mut self, op: UserOp) {
        let s = &mut self.users_state;
        s.pending.retain(|q| !same_kind(q, &op));
        // Back to what the account has: nothing to do.
        let unchanged = s.snap.as_ref().and_then(|snap| snap.accounts.iter().find(|a| a.name == op.account())).is_some_and(|a| match &op {
            UserOp::Rename(_, to) => to == &a.name,
            UserOp::SetFullName(_, v) => v == &a.full_name,
            UserOp::SetComment(_, v) => v == &a.comment,
            UserOp::SetAdmin(_, on) => *on == a.admin,
            UserOp::SetPwFlag(_, PwFlag::NeverExpires, on) => *on == a.password_never_expires,
            UserOp::SetPwFlag(_, PwFlag::CantChange, on) => *on == a.password_cant_change,
            UserOp::SetPwFlag(_, PwFlag::MustChange, on) => *on == a.must_change,
            UserOp::Group(_, g, on) => *on == a.groups.iter().any(|x| x.eq_ignore_ascii_case(g)),
            _ => false,
        });
        if !unchanged {
            s.pending.push(op);
        }
    }

    pub(in crate::ui) fn apply_users_cmd(&mut self, cmd: UsersCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            UsersCmd::Refresh => {
                self.users_state.message.clear();
                self.users_reload();
            }
            UsersCmd::Select(name) => {
                self.users_state.selected = Some(name);
                self.users_fill_edit(false);
            }
            UsersCmd::ChangeMyPassword => {
                let title = loc::t("Змінити пароль", "Change password");
                let Some(old) = crate::shell_ops::prompt_password_owned(owner, loc::t("Поточний пароль:", "Current password:"), title) else { return };
                let Some(new) = crate::shell_ops::prompt_password_owned(owner, loc::t("Новий пароль:", "New password:"), title) else { return };
                let Some(again) = crate::shell_ops::prompt_password_owned(owner, loc::t("Ще раз новий пароль:", "The new password again:"), title) else { return };
                self.users_state.message = if new != again {
                    loc::t("Нові паролі не збігаються.", "The new passwords do not match.").into()
                } else {
                    match users::change_own_password(&old, &new) {
                        Ok(()) => loc::t("Пароль змінено.", "Password changed.").into(),
                        Err(err) => loc::owned(format!("Не вдалося: {err}"), format!("Failed: {err}")),
                    }
                };
            }
            UsersCmd::AddForm(open) => self.users_state.adding = open.then(NewAccount::default),
            UsersCmd::AddField(f) => {
                if let Some(n) = self.users_state.adding.as_mut() {
                    match f {
                        AddField::Name(v) => n.name = v,
                        AddField::FullName(v) => n.full_name = v,
                        AddField::Admin(v) => n.admin = v,
                        AddField::MustChange(v) => n.must_change = v,
                    }
                }
            }
            UsersCmd::Create => {
                let Some(form) = self.users_state.adding.clone() else { return };
                let name = form.name.trim().to_string();
                if !users::valid_name(&name) {
                    self.users_state.message = loc::t(
                        "Неприпустиме ім'я: до 20 символів, без \" / \\ [ ] : ; | = , + * ? < > @.",
                        "Invalid name: up to 20 characters, none of \" / \\ [ ] : ; | = , + * ? < > @.",
                    )
                    .into();
                } else if !users::valid_text(form.full_name.trim()) {
                    self.users_state.message = loc::t("Задовге повне ім'я.", "The full name is too long.").into();
                } else {
                    let op = UserOp::Create { name: name.clone(), full_name: form.full_name.trim().to_string(), admin: form.admin, must_change: form.must_change };
                    self.users_state.adding = None;
                    self.users_state.selected = Some(name.clone());
                    self.users_job(
                        loc::t("Потрібні права адміністратора — підтвердьте запит, потім двічі введіть пароль.", "Administrator rights needed — confirm the prompt, then type the password twice.").into(),
                        move || users::apply_admin(&op).map(|_| loc::owned(format!("Обліковий запис «{name}» створено."), format!("Account «{name}» created."))),
                    );
                }
            }
            UsersCmd::Edit(field, value) => match field {
                EditField::Name => self.users_state.edit.name = value,
                EditField::FullName => self.users_state.edit.full_name = value,
                EditField::Comment => self.users_state.edit.comment = value,
            },
            UsersCmd::Queue(op) => {
                if let UserOp::Rename(_, to) = &op {
                    if !users::valid_name(to) {
                        self.users_state.message = loc::t("Неприпустиме ім'я облікового запису.", "Invalid account name.").into();
                        return;
                    }
                }
                self.users_state.message.clear();
                self.users_queue(op);
            }
            UsersCmd::Unqueue(i) => {
                if i < self.users_state.pending.len() {
                    self.users_state.pending.remove(i);
                }
            }
            UsersCmd::DropQueued => {
                self.users_state.pending.clear();
                self.users_fill_edit(true);
            }
            UsersCmd::ApplyQueued => {
                let ops = std::mem::take(&mut self.users_state.pending);
                if ops.is_empty() {
                    return;
                }
                // The renamed account stays selected under its new name.
                if let Some(UserOp::Rename(from, to)) = ops.iter().find(|o| matches!(o, UserOp::Rename(..))) {
                    if self.users_state.selected.as_deref() == Some(from.as_str()) {
                        self.users_state.selected = Some(to.clone());
                    }
                }
                let n = ops.len();
                self.users_job(
                    loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.").into(),
                    move || users::apply_admin_all(&ops).map(|_| loc::owned(format!("Застосовано змін: {n}."), format!("Changes applied: {n}."))),
                );
            }
            UsersCmd::Admin(op) => {
                let question = match &op {
                    UserOp::Delete { name, keep_files: true } => Some(loc::owned(
                        format!("Видалити обліковий запис «{name}»? Його профіль (тека з файлами) лишиться на диску."),
                        format!("Delete the account «{name}»? Its profile (the folder with its files) stays on the disk."),
                    )),
                    UserOp::Delete { name, keep_files: false } => Some(loc::owned(
                        format!("Видалити обліковий запис «{name}» разом із його профілем — документами, робочим столом і налаштуваннями? Відновити їх буде неможливо."),
                        format!("Delete the account «{name}» with its profile — documents, desktop and settings? They cannot be brought back."),
                    )),
                    UserOp::SetEnabled(n, false) => Some(loc::owned(format!("Вимкнути обліковий запис «{n}»?"), format!("Disable the account «{n}»?"))),
                    _ => None,
                };
                if let Some(q) = question {
                    if !crate::shell_ops::confirm_owned(owner, &q, loc::t("Облікові записи", "Accounts")) {
                        return;
                    }
                }
                if matches!(op, UserOp::Delete { .. }) {
                    let gone = op.account().to_string();
                    self.users_state.pending.retain(|q| q.account() != gone);
                }
                let done = loc::t("Застосовано.", "Applied.").to_string();
                self.users_job(
                    loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.").into(),
                    move || users::apply_admin(&op).map(|_| done),
                );
            }
            UsersCmd::OpenProfile(path) => crate::files::open_path(std::path::Path::new(&path)),
            UsersCmd::Netplwiz => users::open_netplwiz(),
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn account_row(ui: &mut egui::Ui, a: &Account, selected: bool) -> egui::Response {
    let fill = if selected { chrome::elevated() } else { Color32::TRANSPARENT };
    Frame::new()
        .fill(fill)
        .corner_radius(chrome::row_rounding())
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let size = Vec2::splat(28.0);
                match crate::page_icons::atlas_icon(ui.ctx(), PageIcon::Users, size.x) {
                    Some(i) => {
                        ui.add(i.image(size).tint(if a.disabled { chrome::muted() } else { Color32::WHITE }));
                    }
                    None => {
                        ui.allocate_exact_size(size, egui::Sense::hover());
                    }
                }
                ui.vertical(|ui| {
                    let mut name = a.name.clone();
                    if !a.full_name.is_empty() {
                        name = format!("{name} ({})", a.full_name);
                    }
                    if a.current {
                        name.push_str(loc::t("  ● ви", "  ● you"));
                    }
                    ui.label(RichText::new(name).color(if a.disabled { chrome::muted() } else { chrome::text() }).size(13.0));
                    let kind = if a.admin { loc::t("Адміністратор", "Administrator") } else { loc::t("Стандартний користувач", "Standard user") };
                    let state = if a.disabled { loc::t(" · вимкнено", " · disabled") } else { "" };
                    ui.label(
                        RichText::new(loc::owned(
                            format!("{kind}{state} · останній вхід: {}", users::last_logon_label(a.last_logon)),
                            format!("{kind}{state} · last sign-in: {}", users::last_logon_label(a.last_logon)),
                        ))
                        .color(chrome::muted())
                        .size(11.0),
                    );
                });
            });
        })
        .response
        .interact(egui::Sense::click())
}

/// Built-in accounts Windows keeps disabled: shown apart.
fn builtin(a: &Account) -> bool {
    a.disabled && a.last_logon == 0 && !a.current
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(Vec2::new(170.0, 24.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(170.0);
        ui.label(RichText::new(text).color(chrome::muted()).size(13.0));
    });
}

/// A text box with «Змінити» when it differs from the account's value.
fn text_field(ui: &mut egui::Ui, label: &str, value: &str, current: &str, enabled: bool, field: EditField, make: impl Fn(String) -> UserOp, cmd: &mut Option<UsersCmd>) {
    ui.horizontal(|ui| {
        field_label(ui, label);
        let mut v = value.to_string();
        if ui.add_enabled(enabled, egui::TextEdit::singleline(&mut v).desired_width(280.0)).changed() {
            *cmd = Some(UsersCmd::Edit(field, v.clone()));
        }
        if value.trim() != current && pill(ui, enabled, loc::t("До змін", "Queue"), false) {
            *cmd = Some(UsersCmd::Queue(make(value.trim().to_string())));
        }
    });
}

fn paint_add_form(ui: &mut egui::Ui, form: &NewAccount, idle: bool, cmd: &mut Option<UsersCmd>) {
    personalize_caption(ui, loc::t("Новий обліковий запис", "New account"));
    personalize_card(ui, |ui| {
        ui.horizontal(|ui| {
            field_label(ui, loc::t("Ім'я для входу", "Sign-in name"));
            let mut v = form.name.clone();
            if ui.add(egui::TextEdit::singleline(&mut v).desired_width(220.0).hint_text(loc::t("до 20 символів", "up to 20 characters"))).changed() {
                *cmd = Some(UsersCmd::AddField(AddField::Name(v)));
            }
        });
        ui.horizontal(|ui| {
            field_label(ui, loc::t("Повне ім'я", "Full name"));
            let mut v = form.full_name.clone();
            if ui.add(egui::TextEdit::singleline(&mut v).desired_width(280.0).hint_text(loc::t("необов'язково", "optional"))).changed() {
                *cmd = Some(UsersCmd::AddField(AddField::FullName(v)));
            }
        });
        ui.horizontal(|ui| {
            field_label(ui, loc::t("Тип", "Type"));
            if ui.radio(!form.admin, loc::t("Стандартний користувач", "Standard user")).clicked() {
                *cmd = Some(UsersCmd::AddField(AddField::Admin(false)));
            }
            if ui.radio(form.admin, loc::t("Адміністратор", "Administrator")).clicked() {
                *cmd = Some(UsersCmd::AddField(AddField::Admin(true)));
            }
        });
        let mut must = form.must_change;
        if ui.checkbox(&mut must, loc::t("Змінити пароль при першому вході", "Change the password at first sign-in")).changed() {
            *cmd = Some(UsersCmd::AddField(AddField::MustChange(must)));
        }
        ui.label(
            RichText::new(loc::t(
                "Пароль запитає помічник з правами адміністратора — у захищеному полі, двічі. Порожній пароль Windows дозволяє, якщо цього не забороняє політика.",
                "The elevated helper asks for the password — in a masked box, twice. Windows allows an empty one unless a policy forbids it.",
            ))
            .color(chrome::muted())
            .size(11.0),
        );
        ui.horizontal(|ui| {
            if pill(ui, idle && !form.name.trim().is_empty(), loc::t("Створити (UAC)…", "Create (UAC)…"), true) {
                *cmd = Some(UsersCmd::Create);
            }
            if pill(ui, true, loc::t("Скасувати", "Cancel"), false) {
                *cmd = Some(UsersCmd::AddForm(false));
            }
        });
    });
}

fn paint_account(ui: &mut egui::Ui, state: &UsersState, snap: &users::Snapshot, raw: &Account, cmd: &mut Option<UsersCmd>) {
    let idle = !state.busy;
    let a = with_pending(raw, &state.pending);
    let admins = snap.accounts.iter().filter(|x| with_pending(x, &state.pending).admin && !x.disabled).count();
    // The last enabled administrator is never made standard or disabled; you are never
    // deleted or disabled from your own session.
    let last_admin = raw.admin && admins <= 1;
    personalize_caption(ui, &loc::owned(format!("Обліковий запис «{}»", raw.name), format!("Account «{}»", raw.name)));
    personalize_card(ui, |ui| {
        let edit = &state.edit;
        text_field(ui, loc::t("Ім'я для входу", "Sign-in name"), &edit.name, &raw.name, idle, EditField::Name, |v| UserOp::Rename(raw.name.clone(), v), cmd);
        text_field(ui, loc::t("Повне ім'я", "Full name"), &edit.full_name, &raw.full_name, idle, EditField::FullName, |v| UserOp::SetFullName(raw.name.clone(), v), cmd);
        text_field(ui, loc::t("Опис", "Description"), &edit.comment, &raw.comment, idle, EditField::Comment, |v| UserOp::SetComment(raw.name.clone(), v), cmd);
        ui.horizontal(|ui| {
            field_label(ui, loc::t("Тип", "Type"));
            if ui.add_enabled(idle, egui::RadioButton::new(!a.admin, loc::t("Стандартний користувач", "Standard user"))).clicked() && a.admin && !last_admin {
                *cmd = Some(UsersCmd::Queue(UserOp::SetAdmin(raw.name.clone(), false)));
            }
            if ui.add_enabled(idle, egui::RadioButton::new(a.admin, loc::t("Адміністратор", "Administrator"))).clicked() && !a.admin {
                *cmd = Some(UsersCmd::Queue(UserOp::SetAdmin(raw.name.clone(), true)));
            }
        });
        if last_admin {
            ui.label(RichText::new(loc::t("Єдиний увімкнений адміністратор — тип і стан не змінюються.", "The only enabled administrator — its type and state stay.")).color(chrome::muted()).size(11.0));
        }
        ui.horizontal(|ui| {
            field_label(ui, loc::t("Пароль", "Password"));
            if raw.current {
                if pill(ui, true, loc::t("Змінити мій пароль…", "Change my password…"), false) {
                    *cmd = Some(UsersCmd::ChangeMyPassword);
                }
            } else if pill(ui, idle, loc::t("Задати пароль (UAC)…", "Set password (UAC)…"), false) {
                *cmd = Some(UsersCmd::Admin(UserOp::ResetPassword(raw.name.clone())));
            }
        });
        for (flag, label, value) in [
            (PwFlag::NeverExpires, loc::t("Пароль не закінчується", "The password never expires"), a.password_never_expires),
            (PwFlag::CantChange, loc::t("Користувач не може змінити пароль", "The user cannot change the password"), a.password_cant_change),
            (PwFlag::MustChange, loc::t("Змінити пароль при наступному вході", "Change the password at next sign-in"), a.must_change),
        ] {
            let mut v = value;
            if ui.add_enabled(idle, egui::Checkbox::new(&mut v, label)).changed() {
                *cmd = Some(UsersCmd::Queue(UserOp::SetPwFlag(raw.name.clone(), flag, v)));
            }
        }
        // Groups (Administrators is the type above).
        let groups: Vec<&(String, String)> = snap.all_groups.iter().filter(|(g, _)| !g.eq_ignore_ascii_case(&snap.admin_group)).collect();
        if !groups.is_empty() {
            egui::CollapsingHeader::new(RichText::new(loc::owned(format!("Групи ({})", a.groups.len()), format!("Groups ({})", a.groups.len()))).color(chrome::text()).size(13.0))
                .id_salt(("liteshell-users-groups", raw.name.as_str()))
                .default_open(false)
                .show(ui, |ui| {
                    for (g, comment) in groups {
                        let member = a.groups.iter().any(|x| x.eq_ignore_ascii_case(g));
                        let mut v = member;
                        let r = ui.add_enabled(idle, egui::Checkbox::new(&mut v, g.as_str()));
                        let r = if comment.is_empty() { r } else { r.on_hover_text(comment) };
                        if r.changed() {
                            *cmd = Some(UsersCmd::Queue(UserOp::Group(raw.name.clone(), g.clone(), v)));
                        }
                    }
                });
        }
        if !raw.profile.is_empty() {
            ui.horizontal(|ui| {
                field_label(ui, loc::t("Профіль", "Profile"));
                ui.add(egui::Label::new(RichText::new(&raw.profile).color(chrome::text()).size(12.0)).truncate());
                if pill(ui, true, loc::t("Відкрити", "Open"), false) {
                    *cmd = Some(UsersCmd::OpenProfile(raw.profile.clone()));
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if raw.disabled {
                if pill(ui, idle, loc::t("Увімкнути (UAC)", "Enable (UAC)"), false) {
                    *cmd = Some(UsersCmd::Admin(UserOp::SetEnabled(raw.name.clone(), true)));
                }
            } else if !raw.current && !last_admin && pill(ui, idle, loc::t("Вимкнути (UAC)…", "Disable (UAC)…"), false) {
                *cmd = Some(UsersCmd::Admin(UserOp::SetEnabled(raw.name.clone(), false)));
            }
            if !raw.current && !last_admin {
                if pill(ui, idle, loc::t("Видалити, лишивши файли…", "Delete, keep files…"), false) {
                    *cmd = Some(UsersCmd::Admin(UserOp::Delete { name: raw.name.clone(), keep_files: true }));
                }
                if pill(ui, idle, loc::t("Видалити разом із файлами…", "Delete with files…"), false) {
                    *cmd = Some(UsersCmd::Admin(UserOp::Delete { name: raw.name.clone(), keep_files: false }));
                }
            }
        });
    });
}

pub(in crate::ui) fn paint_users(ui: &mut egui::Ui, state: &UsersState) -> Option<UsersCmd> {
    let mut cmd: Option<UsersCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання облікових записів…", "Reading accounts…"));
        return cmd;
    };
    let idle = !state.busy;
    ui.horizontal_wrapped(|ui| {
        if pill(ui, idle && state.adding.is_none(), loc::t("Додати обліковий запис…", "Add an account…"), true) {
            cmd = Some(UsersCmd::AddForm(true));
        }
        if pill(ui, true, loc::t("Змінити мій пароль…", "Change my password…"), false) {
            cmd = Some(UsersCmd::ChangeMyPassword);
        }
        if pill(ui, true, loc::t("Розширене керування (netplwiz)…", "Advanced (netplwiz)…"), false) {
            cmd = Some(UsersCmd::Netplwiz);
        }
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            cmd = Some(UsersCmd::Refresh);
        }
    });
    if let Some(err) = &snap.error {
        ui.label(RichText::new(err).color(chrome::text()));
    }
    // The queued changes, applied together.
    if !state.pending.is_empty() {
        personalize_card(ui, |ui| {
            ui.label(RichText::new(loc::owned(format!("Зміни до застосування: {}", state.pending.len()), format!("Changes to apply: {}", state.pending.len()))).color(chrome::text()).size(13.0).strong());
            for (i, op) in state.pending.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(describe(op)).color(chrome::text()).size(12.0));
                    if ui.small_button(loc::t("прибрати", "remove")).clicked() {
                        cmd = Some(UsersCmd::Unqueue(i));
                    }
                });
            }
            ui.horizontal(|ui| {
                if pill(ui, idle, loc::t("Застосувати (UAC)", "Apply (UAC)"), true) {
                    cmd = Some(UsersCmd::ApplyQueued);
                }
                if pill(ui, idle, loc::t("Скасувати зміни", "Discard changes"), false) {
                    cmd = Some(UsersCmd::DropQueued);
                }
            });
        });
    }
    let body = (ui.available_height() - FOOTER_DIP).max(140.0);
    egui::ScrollArea::vertical().id_salt("liteshell-users").max_height(body).min_scrolled_height(body).auto_shrink([false, true]).show(ui, |ui| {
        if let Some(form) = &state.adding {
            paint_add_form(ui, form, idle, &mut cmd);
        }
        if let Some(a) = state.selected.as_ref().and_then(|n| snap.accounts.iter().find(|a| &a.name == n)) {
            paint_account(ui, state, snap, a, &mut cmd);
        }
        personalize_caption(ui, loc::t("Облікові записи", "Accounts"));
        for a in snap.accounts.iter().filter(|a| !builtin(a)) {
            let sel = state.selected.as_deref() == Some(a.name.as_str());
            if account_row(ui, a, sel).clicked() && !sel {
                cmd = Some(UsersCmd::Select(a.name.clone()));
            }
        }
        let built_in: Vec<&Account> = snap.accounts.iter().filter(|a| builtin(a)).collect();
        if !built_in.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(RichText::new(loc::owned(format!("Вбудовані облікові записи Windows ({})", built_in.len()), format!("Windows' built-in accounts ({})", built_in.len()))).color(chrome::muted()).size(12.0))
                .id_salt("liteshell-users-builtin")
                .default_open(false)
                .show(ui, |ui| {
                    for a in built_in {
                        let sel = state.selected.as_deref() == Some(a.name.as_str());
                        if account_row(ui, a, sel).clicked() && !sel {
                            cmd = Some(UsersCmd::Select(a.name.clone()));
                        }
                    }
                });
        }
    });
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}
