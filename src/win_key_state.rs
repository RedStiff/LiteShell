//! Pure Left-Win state machine. No HWND, no SendInput — safe to unit-test.
//! Virtual-key 0x5B is VK_LWIN (winuser.h).

pub const VK_LWIN: u16 = 0x5B;
const VK_0: u16 = 0x30;
const VK_1: u16 = 0x31;
const VK_9: u16 = 0x39;
const VK_NUMPAD0: u16 = 0x60;
const VK_NUMPAD1: u16 = 0x61;
const VK_NUMPAD9: u16 = 0x69;
const VK_SHIFT: u16 = 0x10;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;
const VK_CONTROL: u16 = 0x11;
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_MENU: u16 = 0x12;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;
const VK_T: u16 = 0x54;
const VK_S: u16 = 0x53;
const VK_A: u16 = 0x41;
#[cfg_attr(not(test), allow(dead_code))]
const VK_N: u16 = 0x4E;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
const VK_RETURN: u16 = 0x0D;
const VK_ESCAPE: u16 = 0x1B;
const VK_APPS: u16 = 0x5D;
const VK_F10: u16 = 0x79;
const VK_TAB: u16 = 0x09;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Keyboard focus on the task buttons. Win+T starts it; arrows move; Enter opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskNav {
    Advance,
    Move(i8),
    Activate,
    Cancel,
    Menu,
}

fn task_nav_direction(vk: u16) -> Option<TaskNav> {
    match vk {
        VK_LEFT | VK_UP => Some(TaskNav::Move(-1)),
        VK_RIGHT | VK_DOWN => Some(TaskNav::Move(1)),
        VK_RETURN => Some(TaskNav::Activate),
        VK_ESCAPE => Some(TaskNav::Cancel),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum ModKind {
    Shift,
    Ctrl,
    Alt,
}

fn mod_bit(vk: u16) -> Option<(ModKind, u8)> {
    match vk {
        VK_SHIFT => Some((ModKind::Shift, 0b001)),
        VK_LSHIFT => Some((ModKind::Shift, 0b010)),
        VK_RSHIFT => Some((ModKind::Shift, 0b100)),
        VK_CONTROL => Some((ModKind::Ctrl, 0b001)),
        VK_LCONTROL => Some((ModKind::Ctrl, 0b010)),
        VK_RCONTROL => Some((ModKind::Ctrl, 0b100)),
        VK_MENU => Some((ModKind::Alt, 0b001)),
        VK_LMENU => Some((ModKind::Alt, 0b010)),
        VK_RMENU => Some((ModKind::Alt, 0b100)),
        _ => None,
    }
}

/// Main row and numpad. `1` is the first taskbar button, `0` is the tenth.
pub fn task_slot_from_vk(vk: u16) -> Option<u8> {
    match vk {
        VK_1..=VK_9 => Some((vk - VK_1) as u8),
        VK_0 => Some(9),
        VK_NUMPAD1..=VK_NUMPAD9 => Some((vk - VK_NUMPAD1) as u8),
        VK_NUMPAD0 => Some(9),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCmd {
    DummyCancelStart,
    ReplayChord { vk: u16 },
    ReplayChordWinUp,
    AllowForeground,
    ToggleMenu,
    /// Win+S: open Start with the search box focused.
    OpenSearch,
    /// Win+R: LiteShell Run popout.
    OpenRun,
    /// Win+E: LiteShell Files browser (B4); thin explorer via «У Explorer».
    OpenExplorer,
    /// Win+A: toggle Quick Settings (volume / radios / brightness).
    ToggleQuickSettings,
    /// Win+N: system Notification Center (ReplayChord); calendar stays on clock click.
    #[allow(dead_code)]
    ToggleCalendar,
    /// Win+1 … Win+9, Win+0. Modifiers match the task-button clicks.
    ActivateTask { index: u8, mods: TaskMods },
    TaskNavigate(TaskNav),
    /// Win+Ctrl+Left/Right — previous / next LiteShell desk.
    DeskDelta { delta: i32 },
    /// Alt+Tab / Alt+Shift+Tab — open or step the window switcher.
    AltTabStep { backward: bool },
    /// Alt released while the switcher is open — activate selection.
    AltTabCommit,
    /// Esc while switcher open — dismiss without activating.
    AltTabCancel,
    /// Win+Tab — desks overview (replaces system Task View inject).
    OpenDesksOverview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyOutcome {
    pub swallow: bool,
    pub cmds: Vec<HostCmd>,
}

impl HostCmd {
    #[cfg(test)]
    pub fn injects_lwin(&self) -> bool {
        matches!(self, Self::ReplayChord { .. } | Self::ReplayChordWinUp)
    }
}

impl KeyOutcome {
    #[cfg(test)]
    pub fn would_inject_lwin(&self) -> bool {
        self.cmds.iter().any(HostCmd::injects_lwin)
    }
}

#[derive(Debug, Default)]
pub struct WinKeyMachine {
    lwin_held: bool,
    saw_combo: bool,
    win_replayed: bool,
    chord_queued: bool,
    /// Digit swallowed with Win, so its repeat and key-up stay swallowed.
    number_vk: Option<u16>,
    shift_bits: u8,
    ctrl_bits: u8,
    alt_bits: u8,
    task_nav: bool,
    nav_vk: Option<u16>,
    /// S swallowed with Win, so its repeat and key-up stay swallowed.
    search_vk: Option<u16>,
    /// E swallowed with Win for thin Explorer (B4).
    explorer_vk: Option<u16>,
    /// A swallowed with Win for Quick Settings.
    qs_vk: Option<u16>,
    /// N swallowed with Win for calendar.
    calendar_vk: Option<u16>,
    /// R swallowed with Win for the Run popout.
    run_vk: Option<u16>,
    /// Alt+Tab switcher session is live (Tab steps until Alt up / Esc).
    alt_tab: bool,
}

impl WinKeyMachine {
    pub fn new() -> Self {
        Self::default()
    }

    fn task_mods(&self) -> TaskMods {
        TaskMods {
            shift: self.shift_bits != 0,
            ctrl: self.ctrl_bits != 0,
            alt: self.alt_bits != 0,
        }
    }

    fn set_mod_bit(&mut self, kind: ModKind, bit: u8) {
        let bits = match kind {
            ModKind::Shift => &mut self.shift_bits,
            ModKind::Ctrl => &mut self.ctrl_bits,
            ModKind::Alt => &mut self.alt_bits,
        };
        *bits |= bit;
    }

    fn clear_mod_bit(&mut self, kind: ModKind, bit: u8) {
        let bits = match kind {
            ModKind::Shift => &mut self.shift_bits,
            ModKind::Ctrl => &mut self.ctrl_bits,
            ModKind::Alt => &mut self.alt_bits,
        };
        *bits &= !bit;
    }

    pub fn mark_chord_replayed(&mut self) {
        self.win_replayed = true;
        self.chord_queued = false;
    }

    /// `injected` must already include LLKHF_INJECTED / LOWER_IL / extraInfo magic.
    pub fn on_key(&mut self, vk: u16, is_down: bool, is_up: bool, injected: bool) -> KeyOutcome {
        if injected {
            return KeyOutcome {
                swallow: false,
                cmds: Vec::new(),
            };
        }

        if vk == VK_LWIN {
            if is_down {
                let was_held = self.lwin_held;
                self.lwin_held = true;
                let cmds = vec![HostCmd::DummyCancelStart];
                if !was_held {
                    self.saw_combo = false;
                    self.win_replayed = false;
                    self.chord_queued = false;
                    self.number_vk = None;
                    self.search_vk = None;
                    self.explorer_vk = None;
                    self.qs_vk = None;
                    self.calendar_vk = None;
                    self.run_vk = None;
                }
                return KeyOutcome {
                    swallow: true,
                    cmds,
                };
            }
            if is_up {
                self.lwin_held = false;
                self.number_vk = None;
                self.search_vk = None;
                self.explorer_vk = None;
                self.qs_vk = None;
                self.calendar_vk = None;
                self.run_vk = None;
                let was_chord = self.saw_combo;
                self.saw_combo = false;
                if was_chord {
                    let mut cmds = Vec::new();
                    if self.win_replayed {
                        self.win_replayed = false;
                        cmds.push(HostCmd::ReplayChordWinUp);
                    }
                    self.chord_queued = false;
                    return KeyOutcome {
                        swallow: true,
                        cmds,
                    };
                }
                self.win_replayed = false;
                self.chord_queued = false;
                return KeyOutcome {
                    swallow: true,
                    cmds: vec![
                        HostCmd::DummyCancelStart,
                        HostCmd::AllowForeground,
                        HostCmd::ToggleMenu,
                    ],
                };
            }
            return KeyOutcome {
                swallow: true,
                cmds: Vec::new(),
            };
        }

        if let Some((kind, bit)) = mod_bit(vk) {
            if is_down {
                self.set_mod_bit(kind, bit);
                if self.lwin_held {
                    self.saw_combo = true;
                }
            } else if is_up {
                self.clear_mod_bit(kind, bit);
                // Alt released while Alt+Tab switcher is open → commit.
                if matches!(kind, ModKind::Alt)
                    && self.alt_bits == 0
                    && self.alt_tab
                {
                    self.alt_tab = false;
                    return KeyOutcome {
                        swallow: true,
                        cmds: vec![HostCmd::AltTabCommit],
                    };
                }
            }
            return KeyOutcome {
                swallow: false,
                cmds: Vec::new(),
            };
        }

        // Alt+Tab / Alt+Shift+Tab — own switcher (swallow so OS Alt+Tab does not flash).
        if vk == VK_TAB
            && is_down
            && self.alt_bits != 0
            && self.lwin_held == false
            && self.ctrl_bits == 0
        {
            self.alt_tab = true;
            let backward = self.shift_bits != 0;
            return KeyOutcome {
                swallow: true,
                cmds: vec![HostCmd::AltTabStep { backward }],
            };
        }

        // Esc cancels an open Alt+Tab switcher.
        if vk == VK_ESCAPE && is_down && self.alt_tab {
            self.alt_tab = false;
            return KeyOutcome {
                swallow: true,
                cmds: vec![HostCmd::AltTabCancel],
            };
        }

        // Win+Tab — desks overview (not system Task View).
        if vk == VK_TAB
            && is_down
            && self.lwin_held
            && self.ctrl_bits == 0
            && self.alt_bits == 0
            && self.shift_bits == 0
        {
            self.saw_combo = true;
            return KeyOutcome {
                swallow: true,
                cmds: vec![HostCmd::OpenDesksOverview],
            };
        }

        if vk == VK_T && is_down && self.lwin_held {
            self.saw_combo = true;
            self.task_nav = true;
            let repeat = self.nav_vk == Some(VK_T);
            self.nav_vk = Some(VK_T);
            return KeyOutcome {
                swallow: true,
                cmds: if repeat {
                    Vec::new()
                } else {
                    vec![HostCmd::TaskNavigate(TaskNav::Advance)]
                },
            };
        }
        if vk == VK_T && is_up && self.nav_vk == Some(VK_T) {
            self.nav_vk = None;
            return KeyOutcome {
                swallow: true,
                cmds: Vec::new(),
            };
        }

        if vk == VK_S
            && is_down
            && self.lwin_held
            && self.shift_bits == 0
            && self.ctrl_bits == 0
            && self.alt_bits == 0
        {
            self.saw_combo = true;
            self.task_nav = false;
            let repeat = self.search_vk == Some(VK_S);
            self.search_vk = Some(VK_S);
            return KeyOutcome {
                swallow: true,
                cmds: if repeat {
                    Vec::new()
                } else {
                    vec![HostCmd::OpenSearch]
                },
            };
        }
        if vk == VK_S && is_up && self.search_vk == Some(VK_S) {
            self.search_vk = None;
            return KeyOutcome {
                swallow: true,
                cmds: Vec::new(),
            };
        }

        const VK_E: u16 = 0x45;
        if vk == VK_E
            && is_down
            && self.lwin_held
            && self.shift_bits == 0
            && self.ctrl_bits == 0
            && self.alt_bits == 0
        {
            self.saw_combo = true;
            let cancel_nav = self.task_nav;
            self.task_nav = false;
            let repeat = self.explorer_vk == Some(VK_E);
            self.explorer_vk = Some(VK_E);
            let mut cmds = Vec::new();
            if !repeat {
                if cancel_nav {
                    cmds.push(HostCmd::TaskNavigate(TaskNav::Cancel));
                }
                cmds.push(HostCmd::OpenExplorer);
            }
            return KeyOutcome {
                swallow: true,
                cmds,
            };
        }
        if vk == VK_E && is_up && self.explorer_vk == Some(VK_E) {
            self.explorer_vk = None;
            return KeyOutcome {
                swallow: true,
                cmds: Vec::new(),
            };
        }

        if vk == VK_A
            && is_down
            && self.lwin_held
            && self.shift_bits == 0
            && self.ctrl_bits == 0
            && self.alt_bits == 0
        {
            self.saw_combo = true;
            self.task_nav = false;
            let repeat = self.qs_vk == Some(VK_A);
            self.qs_vk = Some(VK_A);
            return KeyOutcome {
                swallow: true,
                cmds: if repeat {
                    Vec::new()
                } else {
                    vec![HostCmd::ToggleQuickSettings]
                },
            };
        }
        if vk == VK_A && is_up && self.qs_vk == Some(VK_A) {
            self.qs_vk = None;
            return KeyOutcome {
                swallow: true,
                cmds: Vec::new(),
            };
        }

        // Win+Ctrl+←/→ — virtual desks (before generic ReplayChord).
        const VK_LEFT: u16 = 0x25;
        const VK_RIGHT: u16 = 0x27;
        if is_down
            && self.lwin_held
            && self.ctrl_bits != 0
            && self.shift_bits == 0
            && self.alt_bits == 0
            && (vk == VK_LEFT || vk == VK_RIGHT)
        {
            self.saw_combo = true;
            let delta = if vk == VK_LEFT { -1 } else { 1 };
            return KeyOutcome {
                swallow: true,
                cmds: vec![HostCmd::DeskDelta { delta }],
            };
        }

        const VK_R: u16 = 0x52;
        if vk == VK_R
            && is_down
            && self.lwin_held
            && self.shift_bits == 0
            && self.ctrl_bits == 0
            && self.alt_bits == 0
        {
            self.saw_combo = true;
            let cancel_nav = self.task_nav;
            self.task_nav = false;
            let repeat = self.run_vk == Some(VK_R);
            self.run_vk = Some(VK_R);
            let mut cmds = Vec::new();
            if !repeat {
                if cancel_nav {
                    cmds.push(HostCmd::TaskNavigate(TaskNav::Cancel));
                }
                cmds.push(HostCmd::OpenRun);
            }
            return KeyOutcome {
                swallow: true,
                cmds,
            };
        }
        if vk == VK_R && is_up && self.run_vk == Some(VK_R) {
            self.run_vk = None;
            return KeyOutcome {
                swallow: true,
                cmds: Vec::new(),
            };
        }

        // Win+N falls through to ReplayChord → system Notification Center (Win11).
        // Calendar flyout: LMB / ПКМ on the clock chip.

        if let Some(index) = task_slot_from_vk(vk) {
            if is_down && self.lwin_held {
                self.task_nav = false;
                self.saw_combo = true;
                let repeat = self.number_vk == Some(vk);
                self.number_vk = Some(vk);
                let mods = self.task_mods();
                return KeyOutcome {
                    swallow: true,
                    cmds: if repeat {
                        Vec::new()
                    } else {
                        vec![HostCmd::ActivateTask { index, mods }]
                    },
                };
            }
            if is_up && self.number_vk == Some(vk) {
                self.number_vk = None;
                return KeyOutcome {
                    swallow: true,
                    cmds: Vec::new(),
                };
            }
        }

        let mut dropped_nav = false;
        if self.task_nav && is_down {
            let menu_key = vk == VK_APPS || (vk == VK_F10 && self.shift_bits != 0);
            if menu_key {
                self.task_nav = false;
                if self.lwin_held {
                    self.saw_combo = true;
                }
                return KeyOutcome {
                    swallow: true,
                    cmds: vec![HostCmd::TaskNavigate(TaskNav::Menu)],
                };
            }
            if let Some(nav) = task_nav_direction(vk) {
                if matches!(nav, TaskNav::Activate | TaskNav::Cancel) {
                    self.task_nav = false;
                }
                if self.lwin_held {
                    self.saw_combo = true;
                }
                return KeyOutcome {
                    swallow: true,
                    cmds: vec![HostCmd::TaskNavigate(nav)],
                };
            }
            self.task_nav = false;
            dropped_nav = true;
            if !self.lwin_held {
                return KeyOutcome {
                    swallow: false,
                    cmds: vec![HostCmd::TaskNavigate(TaskNav::Cancel)],
                };
            }
        }

        if is_down && self.lwin_held {
            self.saw_combo = true;
            if !self.win_replayed && !self.chord_queued {
                self.chord_queued = true;
                let mut cmds = Vec::new();
                if dropped_nav {
                    cmds.push(HostCmd::TaskNavigate(TaskNav::Cancel));
                }
                cmds.push(HostCmd::ReplayChord { vk });
                return KeyOutcome {
                    swallow: true,
                    cmds,
                };
            }
        }

        if dropped_nav {
            return KeyOutcome {
                swallow: false,
                cmds: vec![HostCmd::TaskNavigate(TaskNav::Cancel)],
            };
        }

        KeyOutcome {
            swallow: false,
            cmds: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(m: &mut WinKeyMachine, vk: u16, injected: bool) -> KeyOutcome {
        m.on_key(vk, true, false, injected)
    }

    fn up(m: &mut WinKeyMachine, vk: u16, injected: bool) -> KeyOutcome {
        m.on_key(vk, false, true, injected)
    }

    #[test]
    fn injected_events_are_ignored() {
        let mut m = WinKeyMachine::new();
        let o = down(&mut m, VK_LWIN, true);
        assert!(!o.swallow);
        assert!(o.cmds.is_empty());
    }

    #[test]
    fn solo_win_swallows_and_toggles_without_lwin_replay() {
        let mut m = WinKeyMachine::new();
        let d = down(&mut m, VK_LWIN, false);
        assert!(d.swallow);
        assert_eq!(d.cmds, vec![HostCmd::DummyCancelStart]);
        assert!(!d.would_inject_lwin());

        let u = up(&mut m, VK_LWIN, false);
        assert!(u.swallow);
        assert!(u.cmds.contains(&HostCmd::DummyCancelStart));
        assert!(u.cmds.contains(&HostCmd::ToggleMenu));
        assert!(u.cmds.contains(&HostCmd::AllowForeground));
        assert!(!u.would_inject_lwin());
    }

    #[test]
    fn three_solo_presses_each_toggle() {
        let mut m = WinKeyMachine::new();
        for _ in 0..3 {
            let d = down(&mut m, VK_LWIN, false);
            assert!(d.swallow);
            assert!(d.cmds.contains(&HostCmd::DummyCancelStart));
            assert!(!d.would_inject_lwin());
            let u = up(&mut m, VK_LWIN, false);
            assert!(u.swallow);
            assert!(u.cmds.contains(&HostCmd::ToggleMenu));
            assert!(u.cmds.contains(&HostCmd::DummyCancelStart));
            assert!(!u.would_inject_lwin());
        }
    }

    #[test]
    fn win_e_opens_explorer_without_menu_toggle() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let e = down(&mut m, 0x45, false);
        assert!(e.swallow);
        assert_eq!(e.cmds, vec![HostCmd::OpenExplorer]);
        assert!(!e.would_inject_lwin());
        let u = up(&mut m, VK_LWIN, false);
        assert!(u.swallow);
        assert!(!u.cmds.contains(&HostCmd::ToggleMenu));
        assert!(!u.cmds.contains(&HostCmd::ReplayChordWinUp));
        assert!(!u.would_inject_lwin());
    }

    #[test]
    fn two_consecutive_solo_ups_swallow_toggle_without_injecting_win() {
        let mut m = WinKeyMachine::new();
        for _ in 0..2 {
            let d = down(&mut m, VK_LWIN, false);
            assert!(d.swallow, "solo LWin down must always swallow");
            assert!(
                d.cmds.contains(&HostCmd::DummyCancelStart),
                "solo LWin down must queue Start-cancel dummy"
            );
            assert!(!d.would_inject_lwin(), "solo must never SendInput(VK_LWIN)");

            let u = up(&mut m, VK_LWIN, false);
            assert!(u.swallow, "solo LWin up must always swallow (hide included)");
            assert!(u.cmds.contains(&HostCmd::ToggleMenu));
            assert!(u.cmds.contains(&HostCmd::DummyCancelStart));
            assert!(!u.would_inject_lwin(), "solo up must not leak VK_LWIN");
        }
    }

    #[test]
    fn chord_repeat_does_not_queue_second_replay() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        assert_eq!(
            down(&mut m, 0x44, false).cmds,
            vec![HostCmd::ReplayChord { vk: 0x44 }]
        );
        let second = down(&mut m, 0x44, false);
        assert!(!second.swallow);
        assert!(second.cmds.is_empty());
    }

    #[test]
    fn win_repeat_keydown_does_not_reset_chord() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        down(&mut m, 0x44, false);
        let repeat = down(&mut m, VK_LWIN, false);
        assert!(repeat.swallow);
        assert!(repeat.cmds.contains(&HostCmd::DummyCancelStart));
        assert!(!repeat.would_inject_lwin());
        m.mark_chord_replayed();
        let u = up(&mut m, VK_LWIN, false);
        assert!(!u.cmds.contains(&HostCmd::ToggleMenu));
    }

    #[test]
    fn win_1_activates_first_slot_without_replay_or_menu() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let one = down(&mut m, VK_1, false);
        assert!(one.swallow);
        assert_eq!(
            one.cmds,
            vec![HostCmd::ActivateTask {
                index: 0,
                mods: TaskMods::default(),
            }]
        );
        assert!(!one.would_inject_lwin());
        let repeat = down(&mut m, VK_1, false);
        assert!(repeat.swallow);
        assert!(repeat.cmds.is_empty());
        let up_one = up(&mut m, VK_1, false);
        assert!(up_one.swallow);
        let win_up = up(&mut m, VK_LWIN, false);
        assert!(win_up.swallow);
        assert!(!win_up.cmds.contains(&HostCmd::ToggleMenu));
        assert!(!win_up.would_inject_lwin());
    }

    #[test]
    fn win_0_is_the_tenth_slot_and_a_bare_digit_is_ignored() {
        let mut m = WinKeyMachine::new();
        let bare = down(&mut m, VK_0, false);
        assert!(!bare.swallow);
        assert!(bare.cmds.is_empty());
        down(&mut m, VK_LWIN, false);
        assert_eq!(
            down(&mut m, VK_0, false).cmds,
            vec![HostCmd::ActivateTask {
                index: 9,
                mods: TaskMods::default(),
            }]
        );
        assert_eq!(
            down(&mut m, VK_NUMPAD1 + 1, false).cmds,
            vec![HostCmd::ActivateTask {
                index: 1,
                mods: TaskMods::default(),
            }]
        );
    }

    #[test]
    fn shift_win_1_is_new_instance_and_shift_is_not_the_chord() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let shift = down(&mut m, VK_LSHIFT, false);
        assert!(!shift.swallow);
        assert!(shift.cmds.is_empty());
        assert_eq!(
            down(&mut m, VK_1, false).cmds,
            vec![HostCmd::ActivateTask {
                index: 0,
                mods: TaskMods {
                    shift: true,
                    ..TaskMods::default()
                },
            }]
        );
        let win_up = up(&mut m, VK_LWIN, false);
        assert!(!win_up.cmds.contains(&HostCmd::ToggleMenu));
        assert!(!win_up.would_inject_lwin());
    }

    #[test]
    fn win_shift_e_still_replays_the_letter() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        assert!(down(&mut m, VK_LSHIFT, false).cmds.is_empty());
        assert_eq!(
            down(&mut m, 0x45, false).cmds,
            vec![HostCmd::ReplayChord { vk: 0x45 }]
        );
    }

    #[test]
    fn ctrl_shift_and_alt_reach_the_digit() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LCONTROL, false);
        down(&mut m, VK_LSHIFT, false);
        down(&mut m, VK_LWIN, false);
        assert_eq!(
            down(&mut m, VK_1, false).cmds,
            vec![HostCmd::ActivateTask {
                index: 0,
                mods: TaskMods {
                    shift: true,
                    ctrl: true,
                    alt: false,
                },
            }]
        );
        up(&mut m, VK_LWIN, false);
        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_LMENU, false);
        assert_eq!(
            down(&mut m, VK_0, false).cmds,
            vec![HostCmd::ActivateTask {
                index: 9,
                mods: TaskMods {
                    shift: true,
                    ctrl: true,
                    alt: true,
                },
            }]
        );
    }

    #[test]
    fn win_t_focuses_tasks_without_opening_start() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let first = down(&mut m, VK_T, false);
        assert!(first.swallow);
        assert_eq!(first.cmds, vec![HostCmd::TaskNavigate(TaskNav::Advance)]);
        assert!(!first.would_inject_lwin());
        let repeat = down(&mut m, VK_T, false);
        assert!(repeat.swallow);
        assert!(repeat.cmds.is_empty());
        assert!(up(&mut m, VK_T, false).swallow);
        let win_up = up(&mut m, VK_LWIN, false);
        assert!(!win_up.cmds.contains(&HostCmd::ToggleMenu));
        assert!(!win_up.would_inject_lwin());
        assert_eq!(
            down(&mut m, VK_RIGHT, false).cmds,
            vec![HostCmd::TaskNavigate(TaskNav::Move(1))]
        );
        assert!(down(&mut m, VK_RIGHT, false).swallow);
        assert_eq!(
            down(&mut m, VK_RETURN, false).cmds,
            vec![HostCmd::TaskNavigate(TaskNav::Activate)]
        );
        let letter = down(&mut m, 0x45, false);
        assert!(!letter.swallow);
        assert!(letter.cmds.is_empty());
    }

    #[test]
    fn escape_and_a_typed_letter_leave_task_nav() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_T, false);
        up(&mut m, VK_LWIN, false);
        assert_eq!(
            down(&mut m, VK_ESCAPE, false).cmds,
            vec![HostCmd::TaskNavigate(TaskNav::Cancel)]
        );
        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_T, false);
        up(&mut m, VK_LWIN, false);
        let letter = down(&mut m, 0x41, false);
        assert!(!letter.swallow);
        assert_eq!(letter.cmds, vec![HostCmd::TaskNavigate(TaskNav::Cancel)]);
    }

    #[test]
    fn apps_and_shift_f10_open_the_focused_task_menu() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_T, false);
        up(&mut m, VK_LWIN, false);
        let apps = down(&mut m, VK_APPS, false);
        assert!(apps.swallow);
        assert_eq!(apps.cmds, vec![HostCmd::TaskNavigate(TaskNav::Menu)]);
        let again = down(&mut m, VK_APPS, false);
        assert!(!again.swallow);

        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_T, false);
        up(&mut m, VK_LWIN, false);
        down(&mut m, VK_LSHIFT, false);
        assert_eq!(
            down(&mut m, VK_F10, false).cmds,
            vec![HostCmd::TaskNavigate(TaskNav::Menu)]
        );
    }

    #[test]
    fn win_t_then_win_e_cancels_nav_and_opens_explorer() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_T, false);
        up(&mut m, VK_T, false);
        up(&mut m, VK_LWIN, false);
        down(&mut m, VK_LWIN, false);
        assert_eq!(
            down(&mut m, 0x45, false).cmds,
            vec![
                HostCmd::TaskNavigate(TaskNav::Cancel),
                HostCmd::OpenExplorer,
            ]
        );
    }

    #[test]
    fn win_s_opens_search_without_menu_toggle() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let s = down(&mut m, VK_S, false);
        assert!(s.swallow);
        assert_eq!(s.cmds, vec![HostCmd::OpenSearch]);
        assert!(down(&mut m, VK_S, false).cmds.is_empty());
        let win_up = up(&mut m, VK_LWIN, false);
        assert!(!win_up.cmds.contains(&HostCmd::ToggleMenu));
        assert!(!win_up.cmds.contains(&HostCmd::OpenSearch));
    }

    #[test]
    fn win_shift_s_still_replays_as_chord() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        down(&mut m, VK_SHIFT, false);
        let s = down(&mut m, VK_S, false);
        assert!(s.swallow);
        assert_eq!(s.cmds, vec![HostCmd::ReplayChord { vk: VK_S }]);
    }

    #[test]
    fn win_a_toggles_quick_settings_without_menu() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let a = down(&mut m, VK_A, false);
        assert!(a.swallow);
        assert_eq!(a.cmds, vec![HostCmd::ToggleQuickSettings]);
        assert!(down(&mut m, VK_A, false).cmds.is_empty());
        let win_up = up(&mut m, VK_LWIN, false);
        assert!(!win_up.cmds.contains(&HostCmd::ToggleMenu));
    }

    #[test]
    fn win_n_replays_notification_center_chord() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let n = down(&mut m, VK_N, false);
        assert!(n.swallow);
        assert_eq!(n.cmds, vec![HostCmd::ReplayChord { vk: VK_N }]);
        let win_up = up(&mut m, VK_LWIN, false);
        assert!(!win_up.cmds.contains(&HostCmd::ToggleMenu));
    }

}
