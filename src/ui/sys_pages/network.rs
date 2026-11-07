//! «Мережеві підключення» (`ncpa.cpl`): the connections, their details, enable / disable,
//! rename, IPv4 and DNS settings (`network_page.rs` reads and changes them).

use super::*;
use crate::network_page::{self as net, Connection, DnsConfig, Ipv4Config, Media, NetOp, State};

#[derive(Clone, Default)]
pub(in crate::ui) struct NetState {
    pub snap: Option<net::Snapshot>,
    pub loading: bool,
    /// An elevated change (UAC) is running.
    pub busy: bool,
    pub show_when_loaded: bool,
    pub message: String,
    /// The connection shown open (its details and actions).
    pub selected: Option<GUID>,
    /// The connection whose IP settings form is open.
    pub editing_ip: Option<GUID>,
}

#[derive(Clone, Debug)]
pub(in crate::ui) enum NetCmd {
    Refresh,
    Select(GUID),
    Admin(Vec<NetOp>),
    Rename(GUID),
    Dial(String),
    HangUp(String),
    Copy(GUID),
    EditIp(Option<GUID>),
    /// The form had an error to show.
    Message(String),
}

/// The IP settings form, kept in egui's temp data while open.
#[derive(Clone, Default)]
struct IpForm {
    ipv4_dhcp: bool,
    address: String,
    mask: String,
    gateway: String,
    dns_dhcp: bool,
    dns1: String,
    dns2: String,
}

impl IpForm {
    fn of(c: &Connection) -> IpForm {
        let d = c.details.clone().unwrap_or_default();
        let (address, mask) = d
            .ipv4
            .first()
            .and_then(|a| a.split_once('/'))
            .map(|(ip, p)| (ip.to_string(), p.parse::<u8>().map(|p| net::prefix_mask(p).to_string()).unwrap_or_default()))
            .unwrap_or_default();
        let dns: Vec<&String> = d.dns.iter().filter(|s| !s.contains(':')).collect();
        IpForm {
            ipv4_dhcp: d.dhcp,
            address,
            mask,
            gateway: d.gateways.iter().find(|g| !g.contains(':')).cloned().unwrap_or_default(),
            // netsh / DHCP don't say where DNS came from: «auto» with DHCP on is the usual case.
            dns_dhcp: d.dhcp,
            dns1: dns.first().map(|s| s.to_string()).unwrap_or_default(),
            dns2: dns.get(1).map(|s| s.to_string()).unwrap_or_default(),
        }
    }

    fn ops(&self, index: u32) -> Result<Vec<NetOp>, String> {
        let ipv4 = if self.ipv4_dhcp { Ipv4Config::Dhcp } else { net::parse_ipv4_form(&self.address, &self.mask, &self.gateway)? };
        // Manual IPv4 without DHCP has no DNS from it: the servers must be given.
        let dns = if self.dns_dhcp && self.ipv4_dhcp { DnsConfig::Dhcp } else { net::parse_dns_form(&[&self.dns1, &self.dns2])? };
        Ok(vec![NetOp::Ipv4(index, ipv4), NetOp::Dns(index, dns)])
    }
}

impl ShellApp {
    pub(in crate::ui) fn net_reload(&mut self) {
        if self.net_state.loading {
            return;
        }
        self.net_state.loading = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let snap = net::snapshot();
            let _ = proxy.send_event(UserEvent::NetLoaded(snap));
        });
    }

    pub(in crate::ui) fn on_net_loaded(&mut self, snap: net::Snapshot, event_loop: &ActiveEventLoop) {
        if self.net_state.selected.is_none() {
            self.net_state.selected = snap.connections.first().map(|c| c.guid);
        }
        self.net_state.snap = Some(snap);
        self.net_state.loading = false;
        if std::mem::take(&mut self.net_state.show_when_loaded) {
            self.show_popout(PopoutId::SysPage, event_loop);
            return;
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }

    /// An interface changed (cable, Wi-Fi, an adapter switched): re-read if the page shows.
    pub(in crate::ui) fn on_net_changed(&mut self) {
        if self.sys_page == SysPage::Network && self.popout_visible(PopoutId::SysPage) {
            self.net_reload();
        }
    }

    pub(in crate::ui) fn on_net_admin_done(&mut self, result: Result<(), String>) {
        self.net_state.busy = false;
        self.net_state.message = match result {
            Ok(()) => loc::t("Застосовано.", "Applied.").into(),
            Err(err) => loc::owned(format!("Не застосовано: {err}"), format!("Not applied: {err}")),
        };
        if self.net_state.message.starts_with(loc::t("Застосовано", "Applied")) {
            self.net_state.editing_ip = None;
        }
        self.net_reload();
        self.request_popout_redraw(PopoutId::SysPage);
    }

    fn net_connection(&self, guid: GUID) -> Option<Connection> {
        self.net_state.snap.as_ref()?.connections.iter().find(|c| c.guid == guid).cloned()
    }

    fn net_admin(&mut self, ops: Vec<NetOp>) {
        if self.net_state.busy || ops.is_empty() {
            return;
        }
        self.net_state.busy = true;
        self.net_state.message =
            loc::t("Потрібні права адміністратора — підтвердьте запит.", "Administrator rights needed — confirm the prompt.").into();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let result = net::apply_admin(&ops);
            let _ = proxy.send_event(UserEvent::NetAdminDone(result));
        });
    }

    pub(in crate::ui) fn apply_net_cmd(&mut self, _event_loop: &ActiveEventLoop, cmd: NetCmd) {
        let owner = self.popout(PopoutId::SysPage).and_then(PopoutWin::hwnd);
        match cmd {
            NetCmd::Refresh => {
                self.net_state.message.clear();
                self.net_reload();
            }
            NetCmd::Select(guid) => {
                self.net_state.selected = Some(guid);
                if self.net_state.editing_ip != Some(guid) {
                    self.net_state.editing_ip = None;
                }
            }
            NetCmd::Admin(ops) => self.net_admin(ops),
            NetCmd::Rename(guid) => {
                let Some(c) = self.net_connection(guid) else { return };
                let Some(name) = crate::shell_ops::prompt_text_owned(
                    owner,
                    loc::t("Нова назва підключення:", "New connection name:"),
                    loc::t("Перейменувати підключення", "Rename connection"),
                    &c.name,
                ) else {
                    return;
                };
                let name = name.trim().to_string();
                if !name.is_empty() && name != c.name {
                    self.net_admin(vec![NetOp::Rename(guid, name)]);
                }
            }
            NetCmd::Dial(name) => net::dial(&name),
            NetCmd::HangUp(name) => {
                net::hang_up(&name);
                self.net_reload();
            }
            NetCmd::Copy(guid) => {
                if let Some(c) = self.net_connection(guid) {
                    self.net_state.message = if crate::clip_history::set_text(&net::details_text(&c)) {
                        loc::t("Відомості скопійовано.", "Details copied.").into()
                    } else {
                        loc::t("Не вдалося скопіювати.", "Could not copy.").into()
                    };
                }
            }
            NetCmd::EditIp(guid) => {
                self.net_state.editing_ip = guid;
                self.net_state.message.clear();
            }
            NetCmd::Message(text) => self.net_state.message = text,
        }
        self.request_popout_redraw(PopoutId::SysPage);
    }
}

fn state_color(state: State) -> Color32 {
    match state {
        State::Connected => chrome::selected(),
        State::Disabled | State::Problem => chrome::muted(),
        _ => chrome::text(),
    }
}

pub(in crate::ui) fn paint_network(ui: &mut egui::Ui, state: &NetState) -> Option<NetCmd> {
    let mut cmd: Option<NetCmd> = None;
    let Some(snap) = state.snap.as_ref() else {
        ui.colored_label(chrome::muted(), loc::t("Читання підключень…", "Reading connections…"));
        return cmd;
    };
    let body = (ui.available_height() - FOOTER_DIP).max(160.0);
    if ui.available_width() >= TWO_PANE_DIP {
        paint_network_panes(ui, state, snap, body, &mut cmd);
    } else {
        egui::ScrollArea::vertical()
            .id_salt("liteshell-network")
            .max_height(body)
            .min_scrolled_height(body)
            .auto_shrink([false, true])
            .show(ui, |ui| paint_network_body(ui, state, snap, &mut cmd));
    }
    if !state.message.is_empty() {
        ui.label(RichText::new(&state.message).color(chrome::text()).size(12.0));
    } else if state.loading {
        ui.label(RichText::new(loc::t("Оновлення…", "Refreshing…")).color(chrome::muted()).size(12.0));
    }
    cmd
}

/// Wide enough for the list beside the open connection.
const TWO_PANE_DIP: f32 = 620.0;
const LIST_PANE_DIP: f32 = 270.0;

/// Wide window: the connections on the left, the selected one's details on the right.
fn paint_network_panes(ui: &mut egui::Ui, state: &NetState, snap: &net::Snapshot, body: f32, cmd: &mut Option<NetCmd>) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(LIST_PANE_DIP, body), Layout::top_down(Align::Min), |ui| {
            ui.set_width(LIST_PANE_DIP);
            if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
                *cmd = Some(NetCmd::Refresh);
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("liteshell-network-list").max_height(body - 40.0).auto_shrink([false, true]).show(ui, |ui| {
                if let Some(err) = &snap.error {
                    ui.label(RichText::new(loc::owned(format!("Не вдалося прочитати: {err}"), format!("Could not read: {err}"))).color(chrome::text()));
                }
                for c in &snap.connections {
                    let open = state.selected == Some(c.guid);
                    let fill = if open { chrome::elevated() } else { Color32::TRANSPARENT };
                    let row = Frame::new()
                        .fill(fill)
                        .corner_radius(chrome::row_rounding())
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(egui::Label::new(RichText::new(&c.name).color(chrome::text()).size(13.0).strong()).truncate());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{} · {}", net::media_label(c.media), net::state_label(c.state)))
                                        .color(state_color(c.state))
                                        .size(11.0),
                                )
                                .truncate(),
                            );
                        })
                        .response
                        .interact(egui::Sense::click());
                    if row.clicked() && !open {
                        *cmd = Some(NetCmd::Select(c.guid));
                    }
                }
            });
        });
        ui.add_space(8.0);
        let width = ui.available_width();
        ui.allocate_ui_with_layout(Vec2::new(width, body), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            let Some(c) = snap.connections.iter().find(|c| state.selected == Some(c.guid)) else {
                ui.label(RichText::new(loc::t("Виберіть підключення.", "Select a connection.")).color(chrome::muted()));
                return;
            };
            egui::ScrollArea::vertical().id_salt("liteshell-network-open").max_height(body).auto_shrink([false, true]).show(ui, |ui| {
                personalize_card(ui, |ui| {
                    ui.label(RichText::new(&c.name).color(chrome::text()).size(16.0).strong());
                    ui.label(
                        RichText::new(format!("{} · {}", net::media_label(c.media), net::state_label(c.state)))
                            .color(state_color(c.state))
                            .size(12.0),
                    );
                    ui.label(RichText::new(&c.device).color(chrome::muted()).size(11.0));
                    ui.add_space(8.0);
                    paint_actions(ui, state, c, cmd);
                    ui.add_space(8.0);
                    paint_details(ui, c);
                });
                if state.editing_ip == Some(c.guid) {
                    if let Some(index) = c.details.as_ref().map(|d| d.if_index) {
                        ui.add_space(8.0);
                        personalize_card(ui, |ui| paint_ip_form(ui, state, c, index, cmd));
                    }
                }
            });
        });
    });
}

fn paint_network_body(ui: &mut egui::Ui, state: &NetState, snap: &net::Snapshot, cmd: &mut Option<NetCmd>) {
    ui.horizontal_wrapped(|ui| {
        if pill(ui, !state.loading, loc::t("Оновити", "Refresh"), false) {
            *cmd = Some(NetCmd::Refresh);
        }
    });
    if let Some(err) = &snap.error {
        ui.label(RichText::new(loc::owned(format!("Не вдалося прочитати: {err}"), format!("Could not read: {err}"))).color(chrome::text()));
    }
    if snap.connections.is_empty() && snap.error.is_none() {
        ui.label(RichText::new(loc::t("Підключень немає.", "No connections.")).color(chrome::muted()));
    }
    for c in &snap.connections {
        let open = state.selected == Some(c.guid);
        ui.add_space(6.0);
        personalize_card(ui, |ui| {
            let head = ui
                .horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&c.name).color(chrome::text()).size(14.0).strong());
                        ui.label(
                            RichText::new(format!("{} · {}", net::media_label(c.media), net::state_label(c.state)))
                                .color(state_color(c.state))
                                .size(12.0),
                        );
                        ui.label(RichText::new(&c.device).color(chrome::muted()).size(11.0));
                    });
                })
                .response
                .interact(egui::Sense::click());
            if head.clicked() && !open {
                *cmd = Some(NetCmd::Select(c.guid));
            }
            if open {
                ui.add_space(4.0);
                paint_details(ui, c);
                ui.add_space(4.0);
                paint_actions(ui, state, c, cmd);
                if state.editing_ip == Some(c.guid) {
                    if let Some(index) = c.details.as_ref().map(|d| d.if_index) {
                        ui.add_space(6.0);
                        paint_ip_form(ui, state, c, index, cmd);
                    }
                }
            }
        });
    }
}

fn detail_row(ui: &mut egui::Ui, label: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    // Label column, then the value in the rest of the width (several lines stay beside it).
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(130.0, 16.0), Layout::left_to_right(Align::Min), |ui| {
            ui.set_width(130.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(12.0));
        });
        ui.vertical(|ui| {
            ui.add(egui::Label::new(RichText::new(value).color(chrome::text()).size(12.0)).wrap());
        });
    });
}

fn paint_details(ui: &mut egui::Ui, c: &Connection) {
    let Some(d) = &c.details else {
        ui.label(
            RichText::new(loc::t("Адаптер вимкнено — відомостей немає.", "The adapter is disabled — no details."))
                .color(chrome::muted())
                .size(12.0),
        );
        return;
    };
    if d.speed > 0 && c.state == State::Connected {
        detail_row(ui, loc::t("Швидкість", "Speed"), &net::speed_label(d.speed));
    }
    detail_row(ui, "IPv4", &d.ipv4.join(", "));
    detail_row(ui, "IPv6", &d.ipv6.join("\n"));
    detail_row(ui, loc::t("Шлюз", "Gateway"), &d.gateways.join(", "));
    detail_row(ui, "DNS", &d.dns.join(", "));
    let dhcp = if d.dhcp {
        d.dhcp_server.as_ref().map_or_else(|| loc::t("увімкнено", "enabled").to_string(), |s| loc::owned(format!("увімкнено ({s})"), format!("enabled ({s})")))
    } else {
        loc::t("вимкнено", "disabled").into()
    };
    detail_row(ui, "DHCP", &dhcp);
    detail_row(ui, loc::t("DNS-суфікс", "DNS suffix"), &d.dns_suffix);
    detail_row(ui, loc::t("Фізична адреса", "Physical address"), &d.mac);
    if d.mtu > 0 && d.mtu != u32::MAX {
        detail_row(ui, "MTU", &d.mtu.to_string());
    }
    if d.sent > 0 || d.received > 0 {
        detail_row(
            ui,
            loc::t("Трафік", "Traffic"),
            &loc::owned(
                format!("надіслано {} · отримано {}", net::bytes_label(d.sent), net::bytes_label(d.received)),
                format!("sent {} · received {}", net::bytes_label(d.sent), net::bytes_label(d.received)),
            ),
        );
    }
}

fn paint_actions(ui: &mut egui::Ui, state: &NetState, c: &Connection, cmd: &mut Option<NetCmd>) {
    let idle = !state.busy;
    ui.horizontal_wrapped(|ui| {
        if c.is_adapter() {
            if c.state == State::Disabled {
                if pill(ui, idle, loc::t("Увімкнути", "Enable"), true) {
                    *cmd = Some(NetCmd::Admin(vec![NetOp::Enable(c.guid)]));
                }
            } else if pill(ui, idle, loc::t("Вимкнути", "Disable"), false) {
                *cmd = Some(NetCmd::Admin(vec![NetOp::Disable(c.guid)]));
            }
        } else if matches!(c.media, Media::Tunnel | Media::Dialup) {
            if c.state == State::Connected {
                if pill(ui, true, loc::t("Відключити", "Disconnect"), false) {
                    *cmd = Some(NetCmd::HangUp(c.name.clone()));
                }
            } else if pill(ui, true, loc::t("Підключити…", "Connect…"), true) {
                *cmd = Some(NetCmd::Dial(c.name.clone()));
            }
        }
        if pill(ui, idle, loc::t("Перейменувати…", "Rename…"), false) {
            *cmd = Some(NetCmd::Rename(c.guid));
        }
        if c.details.is_some() {
            let editing = state.editing_ip == Some(c.guid);
            let label = if editing { loc::t("Сховати налаштування IP", "Hide IP settings") } else { loc::t("Налаштування IP…", "IP settings…") };
            if pill(ui, idle, label, false) {
                // Opened afresh: the form starts from what the adapter has now.
                ui.data_mut(|d| d.remove::<IpForm>(ip_form_id(c.guid)));
                *cmd = Some(NetCmd::EditIp((!editing).then_some(c.guid)));
            }
        }
        if pill(ui, true, loc::t("Копіювати відомості", "Copy details"), false) {
            *cmd = Some(NetCmd::Copy(c.guid));
        }
    });
}

fn ip_form_id(guid: GUID) -> egui::Id {
    egui::Id::new(("liteshell-net-ip-form", guid))
}

fn text_field(ui: &mut egui::Ui, label: &str, value: &mut String, enabled: bool) -> bool {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(Vec2::new(150.0, 24.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(150.0);
            ui.label(RichText::new(label).color(chrome::muted()).size(12.0));
        });
        ui.add_enabled(enabled, egui::TextEdit::singleline(value).desired_width(220.0)).changed()
    })
    .inner
}

fn paint_ip_form(ui: &mut egui::Ui, state: &NetState, c: &Connection, index: u32, cmd: &mut Option<NetCmd>) {
    let id = ip_form_id(c.guid);
    let mut form: IpForm = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| IpForm::of(c));
    let before = (form.ipv4_dhcp, form.dns_dhcp);
    ui.label(RichText::new(loc::t("Протокол IPv4", "Internet Protocol Version 4")).color(chrome::text()).size(13.0).strong());
    ui.radio_value(&mut form.ipv4_dhcp, true, loc::t("Отримувати IP-адресу автоматично (DHCP)", "Obtain an IP address automatically (DHCP)"));
    ui.radio_value(&mut form.ipv4_dhcp, false, loc::t("Використовувати таку IP-адресу:", "Use the following IP address:"));
    let manual = !form.ipv4_dhcp;
    let mut changed = false;
    changed |= text_field(ui, loc::t("IP-адреса", "IP address"), &mut form.address, manual);
    changed |= text_field(ui, loc::t("Маска підмережі", "Subnet mask"), &mut form.mask, manual);
    changed |= text_field(ui, loc::t("Основний шлюз", "Default gateway"), &mut form.gateway, manual);
    ui.add_space(4.0);
    // Manual IPv4 means manual DNS (no DHCP to give it), as the classic dialog enforces.
    if manual {
        form.dns_dhcp = false;
    }
    ui.add_enabled_ui(!manual, |ui| {
        ui.radio_value(&mut form.dns_dhcp, true, loc::t("Отримувати адресу DNS-сервера автоматично", "Obtain DNS server address automatically"));
    });
    ui.radio_value(&mut form.dns_dhcp, false, loc::t("Використовувати такі DNS-сервери:", "Use the following DNS servers:"));
    let manual_dns = !form.dns_dhcp;
    changed |= text_field(ui, loc::t("Основний DNS", "Preferred DNS"), &mut form.dns1, manual_dns);
    changed |= text_field(ui, loc::t("Додатковий DNS", "Alternate DNS"), &mut form.dns2, manual_dns);
    if changed || before != (form.ipv4_dhcp, form.dns_dhcp) || ui.data(|d| d.get_temp::<IpForm>(id)).is_none() {
        ui.data_mut(|d| d.insert_temp(id, form.clone()));
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if pill(ui, !state.busy, loc::t("Застосувати", "Apply"), true) {
            *cmd = Some(match form.ops(index) {
                Ok(ops) => NetCmd::Admin(ops),
                Err(err) => NetCmd::Message(err),
            });
        }
        if pill(ui, true, loc::t("Скасувати", "Cancel"), false) {
            ui.data_mut(|d| d.remove::<IpForm>(id));
            *cmd = Some(NetCmd::EditIp(None));
        }
    });
}
