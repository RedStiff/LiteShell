//! Alt+Tab / Win+Tab data: ordered window lists for the current desk and all desks.

use crate::desks::{self, DESK_COUNT};
use crate::taskbar::{self, TaskEntry};

#[derive(Clone, Debug)]
pub struct SwitcherEntry {
    pub hwnd: isize,
    pub title: String,
    pub exe: String,
}

impl From<&TaskEntry> for SwitcherEntry {
    fn from(t: &TaskEntry) -> Self {
        Self {
            hwnd: t.hwnd,
            title: t.title.clone(),
            exe: t.exe_path.clone(),
        }
    }
}

/// Running windows on the current desk (newest / Z-order as taskbar lists them).
pub fn entries_current_desk(skip: &[isize]) -> Vec<SwitcherEntry> {
    taskbar::list_tasks(skip)
        .into_iter()
        .filter(|t| {
            desks::note_window(t.hwnd);
            desks::visible_on_current(t.hwnd)
        })
        .map(|t| SwitcherEntry::from(&t))
        .collect()
}

/// Per-desk window lists for the overview (length = DESK_COUNT).
pub fn entries_all_desks(skip: &[isize]) -> [Vec<SwitcherEntry>; DESK_COUNT] {
    let mut out: [Vec<SwitcherEntry>; DESK_COUNT] = Default::default();
    for t in taskbar::list_tasks(skip) {
        desks::note_window(t.hwnd);
        let desk = desks::desk_of(t.hwnd).unwrap_or_else(desks::current);
        if desk < DESK_COUNT {
            out[desk].push(SwitcherEntry::from(&t));
        }
    }
    out
}

pub fn step_index(len: usize, current: usize, backward: bool) -> usize {
    if len == 0 {
        return 0;
    }
    if backward {
        current.checked_sub(1).unwrap_or(len - 1)
    } else {
        (current + 1) % len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_wraps() {
        assert_eq!(step_index(3, 0, false), 1);
        assert_eq!(step_index(3, 2, false), 0);
        assert_eq!(step_index(3, 0, true), 2);
        assert_eq!(step_index(0, 0, false), 0);
    }
}
