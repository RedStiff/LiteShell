//! LiteShell look for the Win32 prompt windows (rename, questions, the name-conflict
//! choice): the shell palette, owner-drawn buttons and check box, a rounded DWM outline in
//! the accent colour — instead of grey system buttons on a square black frame.

use std::cell::Cell;

use egui::Color32;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetStockObject, InvalidateRect, LineTo, MoveToEx, Polyline, RoundRect, ScreenToClient,
    SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, HGDIOBJ, NULL_BRUSH, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetDlgCtrlID, GetParent, GetWindowRect, GetWindowTextW, SendMessageW, MSG,
    WM_COMMAND, WM_GETFONT, WM_KEYDOWN, WM_MOUSEMOVE,
};

use crate::chrome;
use crate::drag_snap::colorref;

/// How an owner-drawn control of the prompt looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// The default answer (Enter): accent fill.
    Primary,
    Secondary,
    /// A check box; its state is [`ticked`].
    Check,
}

thread_local! {
    /// (COLORREF, HBRUSH) of the panel and the field fill; remade when the palette changes.
    static BRUSHES: [Cell<(u32, isize)>; 2] = const { [Cell::new((u32::MAX, 0)), Cell::new((u32::MAX, 0))] };
    /// The control under the cursor (hover fill).
    static HOT: Cell<isize> = const { Cell::new(0) };
    static TICKED: Cell<bool> = const { Cell::new(false) };
    /// No DWM rounding (Windows 10): the outline is painted in the client area.
    static OWN_BORDER: Cell<bool> = const { Cell::new(false) };
}

fn s(v: i32) -> i32 {
    v * unsafe { GetDpiForSystem() }.max(96) as i32 / 96
}

/// `a` moved `t` of the way to `b`.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// Text that reads on `fill`.
fn text_on(fill: Color32) -> Color32 {
    let luma = 0.299 * f32::from(fill.r()) + 0.587 * f32::from(fill.g()) + 0.114 * f32::from(fill.b());
    if luma > 150.0 { Color32::from_rgb(0x10, 0x10, 0x10) } else { Color32::WHITE }
}

fn brush(slot: usize, color: Color32) -> HBRUSH {
    let want = colorref(color).0;
    BRUSHES.with(|brushes| {
        let (have, handle) = brushes[slot].get();
        if have == want && handle != 0 {
            return HBRUSH(handle as *mut core::ffi::c_void);
        }
        unsafe {
            if handle != 0 {
                let _ = DeleteObject(HGDIOBJ(handle as *mut core::ffi::c_void));
            }
            let made = CreateSolidBrush(COLORREF(want));
            brushes[slot].set((want, made.0 as isize));
            made
        }
    })
}

fn panel_brush() -> HBRUSH {
    brush(0, chrome::panel())
}

fn field_brush() -> HBRUSH {
    brush(1, chrome::elevated())
}

/// New prompt window: rounded corners, the accent outline; check box and hover reset.
pub fn style_window(hwnd: HWND) {
    HOT.set(0);
    TICKED.set(false);
    unsafe {
        let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let rounded = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&corner) as u32,
        )
        .is_ok();
        let border = colorref(chrome::accent()).0;
        let outlined = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok();
        OWN_BORDER.set(!(rounded && outlined));
    }
}

/// `WM_ERASEBKGND`: the panel colour.
pub fn erase(hwnd: HWND, wparam: WPARAM) -> LRESULT {
    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
    unsafe {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        FillRect(hdc, &rc, panel_brush());
    }
    LRESULT(1)
}

/// `WM_CTLCOLOR*`: palette text on the panel; a text field on the field fill.
pub fn ctl_color(wparam: WPARAM, field: bool) -> LRESULT {
    let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
    let (fill, brush) = if field {
        (chrome::elevated(), field_brush())
    } else {
        (chrome::panel(), panel_brush())
    };
    unsafe {
        let _ = SetTextColor(hdc, colorref(chrome::text()));
        let _ = SetBkColor(hdc, colorref(fill));
        let _ = SetBkMode(hdc, TRANSPARENT);
    }
    LRESULT(brush.0 as isize)
}

/// Rounded rectangle `r` (corner diameter `round`) filled `fill`, outlined `edge`.
unsafe fn round_rect(hdc: HDC, r: RECT, round: i32, fill: Option<Color32>, edge: Color32, width: i32) {
    unsafe {
        let brush = fill.map(|c| CreateSolidBrush(colorref(c)));
        let pen = CreatePen(PS_SOLID, width, colorref(edge));
        let old_brush = SelectObject(hdc, brush.map_or_else(|| GetStockObject(NULL_BRUSH), |b| HGDIOBJ(b.0)));
        let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, round, round);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        if let Some(b) = brush {
            let _ = DeleteObject(HGDIOBJ(b.0));
        }
    }
}

/// `WM_PAINT`: the line under the title strip (`caption` px at 96 DPI), a rounded frame
/// round the text field `field`, and the outline where DWM draws none.
pub fn paint(hwnd: HWND, caption: i32, field: Option<HWND>) -> LRESULT {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let line = CreatePen(PS_SOLID, 1, colorref(chrome::separator()));
        let old = SelectObject(hdc, HGDIOBJ(line.0));
        let y = s(caption) - 1;
        let _ = MoveToEx(hdc, rc.left, y, None);
        let _ = LineTo(hdc, rc.right, y);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(line.0));
        if let Some(edit) = field.filter(|h| !h.0.is_null()) {
            let mut r = RECT::default();
            let _ = GetWindowRect(edit, &mut r);
            let mut corners = [
                windows::Win32::Foundation::POINT { x: r.left, y: r.top },
                windows::Win32::Foundation::POINT { x: r.right, y: r.bottom },
            ];
            for p in &mut corners {
                let _ = ScreenToClient(hwnd, p);
            }
            let (dx, dy) = (s(8), s(6));
            let frame = RECT {
                left: corners[0].x - dx,
                top: corners[0].y - dy,
                right: corners[1].x + dx,
                bottom: corners[1].y + dy,
            };
            let focused = GetFocus() == edit;
            let edge = if focused { chrome::accent() } else { chrome::separator() };
            round_rect(hdc, frame, s(12), Some(chrome::elevated()), edge, 1);
        }
        if OWN_BORDER.get() {
            round_rect(hdc, rc, 0, None, chrome::accent(), 1);
        }
        let _ = EndPaint(hwnd, &ps);
    }
    LRESULT(0)
}

/// `WM_DRAWITEM` for a prompt button or check box.
pub fn draw_item(lparam: LPARAM, look: Look) -> LRESULT {
    let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
    let hdc = dis.hDC;
    let r = dis.rcItem;
    let pressed = dis.itemState.0 & ODS_SELECTED.0 != 0;
    let focused = dis.itemState.0 & ODS_FOCUS.0 != 0;
    let hot = HOT.get() == dis.hwndItem.0 as isize;
    let (panel, text, accent) = (chrome::panel(), chrome::text(), chrome::accent());
    unsafe {
        FillRect(hdc, &r, panel_brush());
        if look == Look::Check {
            let side = (r.bottom - r.top).min(r.right - r.left);
            let top = r.top + ((r.bottom - r.top) - side) / 2;
            let tick = RECT { left: r.left, top, right: r.left + side, bottom: top + side };
            let on = TICKED.get();
            let fill = if on {
                accent
            } else if hot {
                chrome::hover()
            } else {
                chrome::elevated()
            };
            let edge = if focused || on { accent } else { chrome::muted() };
            round_rect(hdc, tick, s(8), Some(fill), edge, 1);
            if on {
                let pen = CreatePen(PS_SOLID, s(2), colorref(text_on(accent)));
                let old = SelectObject(hdc, HGDIOBJ(pen.0));
                let at = |fx: f32, fy: f32| windows::Win32::Foundation::POINT {
                    x: tick.left + (side as f32 * fx) as i32,
                    y: tick.top + (side as f32 * fy) as i32,
                };
                let _ = Polyline(hdc, &[at(0.24, 0.52), at(0.42, 0.70), at(0.76, 0.32)]);
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
            return LRESULT(1);
        }
        let primary = look == Look::Primary;
        let base = if primary { accent } else { chrome::elevated() };
        let fill = match (pressed, hot) {
            (true, _) => mix(base, panel, 0.25),
            (false, true) if primary => mix(accent, Color32::WHITE, 0.14),
            (false, true) => chrome::hover(),
            _ => base,
        };
        let ink = if primary { text_on(fill) } else { text };
        // The keyboard target: a ring in the accent (on the accent button, in its text colour).
        let edge = match (focused, primary) {
            (true, true) => mix(accent, ink, 0.6),
            (true, false) => accent,
            (false, _) => fill,
        };
        round_rect(hdc, r, s(12), Some(fill), edge, if focused { s(2).max(1) } else { 1 });
        let mut label = [0u16; 256];
        let len = GetWindowTextW(dis.hwndItem, &mut label).max(0) as usize;
        let font = SendMessageW(dis.hwndItem, WM_GETFONT, None, None);
        let old = SelectObject(hdc, HGDIOBJ(HFONT(font.0 as *mut core::ffi::c_void).0));
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, colorref(ink));
        let mut area = RECT { left: r.left + s(8), right: r.right - s(8), ..r };
        DrawTextW(
            hdc,
            &mut label[..len],
            &mut area,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old);
    }
    LRESULT(1)
}

/// Whether the prompt's check box is ticked.
pub fn ticked() -> bool {
    TICKED.get()
}

/// Flip the check box `button`.
pub fn toggle(button: HWND) {
    TICKED.set(!TICKED.get());
    unsafe {
        let _ = InvalidateRect(Some(button), None, false);
    }
}

/// Before `IsDialogMessageW`, for a message of the prompt `prompt` whose owner-drawn controls
/// are those with `drawn(id)`, and push buttons `push(id)`:
/// - mouse moves keep the hover fill on the control under the cursor;
/// - Enter on a focused push button presses that button (the dialog manager would take
///   the first one: owner-drawn buttons are never its default).
///
/// `true` = handled, skip the dialog manager.
pub fn pre_translate(msg: &MSG, prompt: HWND, drawn: impl Fn(i32) -> bool, push: impl Fn(i32) -> bool) -> bool {
    unsafe {
        let ours = |h: HWND| !h.0.is_null() && GetParent(h).ok() == Some(prompt);
        match msg.message {
            WM_MOUSEMOVE => {
                let target = if ours(msg.hwnd) && drawn(GetDlgCtrlID(msg.hwnd)) {
                    msg.hwnd
                } else {
                    HWND::default()
                };
                set_hot(target);
            }
            WM_MOUSELEAVE if HOT.get() == msg.hwnd.0 as isize => set_hot(HWND::default()),
            WM_KEYDOWN if msg.wParam.0 == usize::from(VK_RETURN.0) => {
                let focus = GetFocus();
                let id = GetDlgCtrlID(focus);
                if ours(focus) && push(id) {
                    SendMessageW(prompt, WM_COMMAND, Some(WPARAM(id as u16 as usize)), Some(LPARAM(focus.0 as isize)));
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn set_hot(target: HWND) {
    let before = HOT.replace(target.0 as isize);
    if before == target.0 as isize {
        return;
    }
    unsafe {
        if before != 0 {
            let _ = InvalidateRect(Some(HWND(before as *mut core::ffi::c_void)), None, false);
        }
        if !target.0.is_null() {
            let _ = InvalidateRect(Some(target), None, false);
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: target,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut track);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_reads_on_the_fill() {
        assert_eq!(text_on(Color32::from_rgb(0x1a, 0x73, 0xe8)), Color32::WHITE);
        assert_eq!(text_on(Color32::from_rgb(0xf1, 0xf3, 0xf4)), Color32::from_rgb(0x10, 0x10, 0x10));
    }
}
