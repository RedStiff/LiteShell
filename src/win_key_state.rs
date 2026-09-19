//! Pure Left-Win state machine. No HWND, no SendInput — safe to unit-test.
//! Virtual-key 0x5B is VK_LWIN (winuser.h).

pub const VK_LWIN: u16 = 0x5B;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCmd {
    DummyCancelStart,
    ReplayChord { vk: u16 },
    ReplayChordWinUp,
    AllowForeground,
    ToggleMenu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyOutcome {
    pub swallow: bool,
    pub cmds: Vec<HostCmd>,
}

#[derive(Debug, Default)]
pub struct WinKeyMachine {
    lwin_held: bool,
    saw_combo: bool,
    win_replayed: bool,
    chord_queued: bool,
}

impl WinKeyMachine {
    pub fn new() -> Self {
        Self::default()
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
                let mut cmds = Vec::new();
                if !was_held {
                    self.saw_combo = false;
                    self.win_replayed = false;
                    self.chord_queued = false;
                    cmds.push(HostCmd::DummyCancelStart);
                }
                return KeyOutcome {
                    swallow: true,
                    cmds,
                };
            }
            if is_up {
                self.lwin_held = false;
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

        if is_down && self.lwin_held {
            self.saw_combo = true;
            if !self.win_replayed && !self.chord_queued {
                self.chord_queued = true;
                return KeyOutcome {
                    swallow: true,
                    cmds: vec![HostCmd::ReplayChord { vk }],
                };
            }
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

        let u = up(&mut m, VK_LWIN, false);
        assert!(u.swallow);
        assert!(u.cmds.contains(&HostCmd::DummyCancelStart));
        assert!(u.cmds.contains(&HostCmd::ToggleMenu));
        assert!(u.cmds.contains(&HostCmd::AllowForeground));
        assert!(!u.cmds.iter().any(|c| matches!(
            c,
            HostCmd::ReplayChord { .. } | HostCmd::ReplayChordWinUp
        )));
    }

    #[test]
    fn three_solo_presses_each_toggle() {
        let mut m = WinKeyMachine::new();
        for _ in 0..3 {
            assert!(down(&mut m, VK_LWIN, false).swallow);
            let u = up(&mut m, VK_LWIN, false);
            assert!(u.cmds.contains(&HostCmd::ToggleMenu));
            assert!(!u.cmds.iter().any(|c| matches!(c, HostCmd::ReplayChordWinUp)));
        }
    }

    #[test]
    fn win_e_is_chord_no_menu_toggle() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        let e = down(&mut m, 0x45, false);
        assert!(e.swallow);
        assert_eq!(e.cmds, vec![HostCmd::ReplayChord { vk: 0x45 }]);
        m.mark_chord_replayed();
        let u = up(&mut m, VK_LWIN, false);
        assert!(u.swallow);
        assert!(u.cmds.contains(&HostCmd::ReplayChordWinUp));
        assert!(!u.cmds.contains(&HostCmd::ToggleMenu));
    }

    #[test]
    fn chord_repeat_does_not_queue_second_replay() {
        let mut m = WinKeyMachine::new();
        down(&mut m, VK_LWIN, false);
        assert_eq!(
            down(&mut m, 0x52, false).cmds,
            vec![HostCmd::ReplayChord { vk: 0x52 }]
        );
        let second = down(&mut m, 0x52, false);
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
        assert!(repeat.cmds.is_empty());
        m.mark_chord_replayed();
        let u = up(&mut m, VK_LWIN, false);
        assert!(!u.cmds.contains(&HostCmd::ToggleMenu));
    }
}
