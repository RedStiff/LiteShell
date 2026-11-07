//! «Миша й клавіатура» — what `main.cpl` (Mouse) and `control keyboard` set, read and written
//! here through `SystemParametersInfo` (saved to the profile, announced to every program):
//! buttons, pointer speed and precision, double-click speed, the wheel, keyboard repeat and
//! the text cursor. Pointer schemes stay in Windows' own dialog (`main.cpl`, no Explorer).

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::{logutil, sysutil};

// SPI codes (winuser.h).
const SPI_GETMOUSE: u32 = 0x0003;
const SPI_SETMOUSE: u32 = 0x0004;
const SPI_GETKEYBOARDSPEED: u32 = 0x000A;
const SPI_SETKEYBOARDSPEED: u32 = 0x000B;
const SPI_GETKEYBOARDDELAY: u32 = 0x0016;
const SPI_SETKEYBOARDDELAY: u32 = 0x0017;
const SPI_SETDOUBLECLICKTIME: u32 = 0x0020;
const SPI_SETMOUSEBUTTONSWAP: u32 = 0x0021;
const SPI_SETMOUSETRAILS: u32 = 0x005D;
const SPI_GETMOUSETRAILS: u32 = 0x005E;
const SPI_GETSNAPTODEFBUTTON: u32 = 0x005F;
const SPI_SETSNAPTODEFBUTTON: u32 = 0x0060;
const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
const SPI_SETWHEELSCROLLLINES: u32 = 0x0069;
const SPI_GETWHEELSCROLLCHARS: u32 = 0x006C;
const SPI_SETWHEELSCROLLCHARS: u32 = 0x006D;
const SPI_GETMOUSESPEED: u32 = 0x0070;
const SPI_SETMOUSESPEED: u32 = 0x0071;
const SPI_GETMOUSEVANISH: u32 = 0x1020;
const SPI_SETMOUSEVANISH: u32 = 0x1021;
const SPI_GETCARETWIDTH: u32 = 0x2006;
const SPI_SETCARETWIDTH: u32 = 0x2007;
const SPI_GETMOUSEWHEELROUTING: u32 = 0x201C;
const SPI_SETMOUSEWHEELROUTING: u32 = 0x201D;
/// «A screen at a time» for the wheel.
pub const WHEEL_PAGESCROLL: u32 = u32::MAX;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub swap_buttons: bool,
    /// 1 … 20 (10 = Windows' middle).
    pub speed: u32,
    /// «Підвищена точність вказівника» (acceleration).
    pub precision: bool,
    /// Milliseconds, 200 … 900.
    pub double_click_ms: u32,
    /// Lines per notch, or `WHEEL_PAGESCROLL`.
    pub wheel_lines: u32,
    pub wheel_chars: u32,
    /// The wheel scrolls the window under the pointer, not only the active one.
    pub wheel_inactive: bool,
    pub snap_to_default: bool,
    /// 0 / 1 = off, 2 … 7 = trail length.
    pub trails: u32,
    pub hide_typing: bool,
    /// 0 (250 ms) … 3 (1 s).
    pub repeat_delay: u32,
    /// 0 (~2.5 a second) … 31 (~30 a second).
    pub repeat_rate: u32,
    /// Milliseconds; `None` = the cursor does not blink.
    pub blink_ms: Option<u32>,
    /// Pixels, 1 … 20.
    pub caret_width: u32,
}

pub fn snapshot() -> Snapshot {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
    use windows::Win32::UI::WindowsAndMessaging::{GetCaretBlinkTime, GetSystemMetrics, SM_SWAPBUTTON};
    let get = |a| sysutil::spi_get_u32(a).unwrap_or(0);
    let mut accel = [0i32; 3];
    let _ = unsafe {
        windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_ACTION(SPI_GETMOUSE),
            0,
            Some(accel.as_mut_ptr().cast()),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let blink = unsafe { GetCaretBlinkTime() };
    Snapshot {
        swap_buttons: unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0,
        speed: get(SPI_GETMOUSESPEED).clamp(1, 20),
        precision: accel[2] != 0,
        double_click_ms: unsafe { GetDoubleClickTime() },
        wheel_lines: get(SPI_GETWHEELSCROLLLINES),
        wheel_chars: get(SPI_GETWHEELSCROLLCHARS),
        wheel_inactive: get(SPI_GETMOUSEWHEELROUTING) == 2,
        snap_to_default: get(SPI_GETSNAPTODEFBUTTON) != 0,
        trails: get(SPI_GETMOUSETRAILS),
        hide_typing: get(SPI_GETMOUSEVANISH) != 0,
        repeat_delay: get(SPI_GETKEYBOARDDELAY).min(3),
        repeat_rate: get(SPI_GETKEYBOARDSPEED).min(31),
        blink_ms: (blink != u32::MAX && blink != 0).then_some(blink),
        caret_width: get(SPI_GETCARETWIDTH).clamp(1, 20),
    }
}

/// One change of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    SwapButtons(bool),
    Speed(u32),
    Precision(bool),
    DoubleClick(u32),
    WheelLines(u32),
    WheelChars(u32),
    WheelInactive(bool),
    SnapToDefault(bool),
    Trails(u32),
    HideTyping(bool),
    RepeatDelay(u32),
    RepeatRate(u32),
    Blink(Option<u32>),
    CaretWidth(u32),
}

pub fn apply(change: Change) -> Result<(), String> {
    logutil::info(&format!("input: {change:?}"));
    match change {
        Change::SwapButtons(on) => sysutil::spi_set_ui(SPI_SETMOUSEBUTTONSWAP, on as u32),
        Change::Speed(v) => sysutil::spi_set_pv(SPI_SETMOUSESPEED, v.clamp(1, 20)),
        Change::Precision(on) => {
            // Windows' own values for «on»: thresholds 6 / 10, acceleration 1.
            let mut accel: [i32; 3] = if on { [6, 10, 1] } else { [0, 0, 0] };
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
                    windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_ACTION(SPI_SETMOUSE),
                    0,
                    Some(accel.as_mut_ptr().cast()),
                    windows::Win32::UI::WindowsAndMessaging::SPIF_UPDATEINIFILE | windows::Win32::UI::WindowsAndMessaging::SPIF_SENDCHANGE,
                )
            }
            .map_err(|e| e.to_string())
        }
        Change::DoubleClick(ms) => sysutil::spi_set_ui(SPI_SETDOUBLECLICKTIME, ms.clamp(200, 900)),
        Change::WheelLines(v) => sysutil::spi_set_ui(SPI_SETWHEELSCROLLLINES, v),
        Change::WheelChars(v) => sysutil::spi_set_ui(SPI_SETWHEELSCROLLCHARS, v.clamp(1, 100)),
        Change::WheelInactive(on) => sysutil::spi_set_pv(SPI_SETMOUSEWHEELROUTING, if on { 2 } else { 0 }),
        Change::SnapToDefault(on) => sysutil::spi_set_ui(SPI_SETSNAPTODEFBUTTON, on as u32),
        Change::Trails(v) => sysutil::spi_set_ui(SPI_SETMOUSETRAILS, v.min(7)),
        Change::HideTyping(on) => sysutil::spi_set_pv(SPI_SETMOUSEVANISH, on as u32),
        Change::RepeatDelay(v) => sysutil::spi_set_ui(SPI_SETKEYBOARDDELAY, v.min(3)),
        Change::RepeatRate(v) => sysutil::spi_set_ui(SPI_SETKEYBOARDSPEED, v.min(31)),
        Change::Blink(ms) => {
            // `SetCaretBlinkTime` lasts for the session; the profile keeps `CursorBlinkRate`.
            let value = ms.map_or(-1i64, |m| i64::from(m.clamp(100, 1200)));
            let session = if value < 0 { u32::MAX } else { value as u32 };
            unsafe { windows::Win32::UI::WindowsAndMessaging::SetCaretBlinkTime(session) }.map_err(|e| e.to_string())?;
            sysutil::write_sz(HKEY_CURRENT_USER, r"Control Panel\Desktop", "CursorBlinkRate", &value.to_string())
        }
        Change::CaretWidth(v) => sysutil::spi_set_pv(SPI_SETCARETWIDTH, v.clamp(1, 20)),
    }
}

/// Windows' own Mouse dialog (pointer schemes, the hardware tab): `main.cpl`, no Explorer.
pub fn open_mouse_dialog(tab: u32) {
    sysutil::system_cmd("rundll32.exe", &format!("shell32.dll,Control_RunDLL main.cpl,,{tab}"));
}

/// Windows' own Keyboard dialog.
pub fn open_keyboard_dialog() {
    sysutil::system_cmd("rundll32.exe", "shell32.dll,Control_RunDLL main.cpl @1");
}

/// The repeat rate as Windows' slider means it: about 2.5 … 30 characters a second.
pub fn repeat_rate_label(v: u32) -> String {
    let per_sec = 2.5 + f64::from(v.min(31)) * (27.5 / 31.0);
    format!("≈{per_sec:.0}/с")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_label_ends() {
        assert_eq!(repeat_rate_label(0), "≈2/с");
        assert_eq!(repeat_rate_label(31), "≈30/с");
    }

    /// Live: read everything (no change).
    #[test]
    #[ignore]
    fn live_snapshot() {
        let s = snapshot();
        assert!((1..=20).contains(&s.speed));
        assert!(s.double_click_ms >= 100);
    }
}
