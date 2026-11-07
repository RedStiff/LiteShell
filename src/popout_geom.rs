//! Floating windows (Files, Personalize, Display): title-bar / resize hit testing (M1) and
//! the sizes the user gave the resizable ones (M2).
//! File: `%LOCALAPPDATA%\LiteShell\popouts.json`.

use serde::{Deserialize, Serialize};

use crate::logutil;

const FILE_NAME: &str = "popouts.json";

/// Title bar of a floating window: the whole top band moves the window.
pub const CAPTION_DIP: f32 = 48.0;
/// Right end of the title bar left to the client — the close (X) button lives there.
pub const CLOSE_ZONE_DIP: f32 = 48.0;
/// Sizing grip along the edges, and how far a corner grip reaches along its two edges.
const RESIZE_BORDER_DIP: f32 = 6.0;
const RESIZE_CORNER_DIP: f32 = 16.0;

/// What a point of a floating window is to the system (`WM_NCHITTEST`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameHit {
    Client,
    Caption,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    /// A window the user sizes: the minimise / maximise buttons left of close — the system's
    /// own (`HTMINBUTTON` / `HTMAXBUTTON`), so hovering maximise shows the snap layouts.
    Minimize,
    Maximize,
}

/// Hit test of `(x, y)` — physical px from the window's top-left — in a `width`×`height`
/// floating window at `scale`. Edges and corners size the window when `resizable`; the top
/// band is the title bar except its right end, where the close button is (and, when
/// `resizable`, maximise and minimise left of it, a zone each).
pub fn frame_hit(x: i32, y: i32, width: i32, height: i32, scale: f32, resizable: bool) -> FrameHit {
    if x < 0 || y < 0 || x >= width || y >= height {
        return FrameHit::Client;
    }
    let px = |dip: f32| ((dip * scale).round() as i32).max(1);
    if resizable {
        let (border, corner) = (px(RESIZE_BORDER_DIP), px(RESIZE_CORNER_DIP));
        let near = |distance: i32, reach: i32| distance < reach;
        let (left, right) = (x, width - 1 - x);
        let (top, bottom) = (y, height - 1 - y);
        // A corner: on one edge's grip, within corner reach of the other edge.
        let at = |a: i32, b: i32| {
            (near(a, border) && near(b, corner)) || (near(b, border) && near(a, corner))
        };
        if at(left, top) {
            return FrameHit::TopLeft;
        }
        if at(right, top) {
            return FrameHit::TopRight;
        }
        if at(left, bottom) {
            return FrameHit::BottomLeft;
        }
        if at(right, bottom) {
            return FrameHit::BottomRight;
        }
        if near(left, border) {
            return FrameHit::Left;
        }
        if near(right, border) {
            return FrameHit::Right;
        }
        if near(top, border) {
            return FrameHit::Top;
        }
        if near(bottom, border) {
            return FrameHit::Bottom;
        }
    }
    if y < px(CAPTION_DIP) {
        let zone = px(CLOSE_ZONE_DIP);
        let from_right = width - x;
        if from_right <= zone {
            return FrameHit::Client;
        }
        if resizable && from_right <= 2 * zone {
            return FrameHit::Maximize;
        }
        if resizable && from_right <= 3 * zone {
            return FrameHit::Minimize;
        }
        return FrameHit::Caption;
    }
    FrameHit::Client
}

/// Sizes (DIP) of the user-resizable floating windows; `None` = never resized, use the default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PopoutSizes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_size: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personalize_size: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpl_size: Option<[f32; 2]>,
    /// LiteShell's own Control Panel pages (`ui/sys_pages.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sys_page_size: Option<[f32; 2]>,
}

/// Size to open a window with: the saved one inside `limits` (`min_w, min_h, max_w, max_h`),
/// or `default` when nothing usable was saved.
pub fn fitted(
    saved: Option<[f32; 2]>,
    default: (f32, f32),
    limits: (f32, f32, f32, f32),
) -> (f32, f32) {
    let (min_w, min_h, max_w, max_h) = limits;
    match saved {
        Some([w, h]) if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => (
            w.clamp(min_w.min(max_w), max_w.max(min_w)).round(),
            h.clamp(min_h.min(max_h), max_h.max(min_h)).round(),
        ),
        _ => default,
    }
}

fn path() -> std::path::PathBuf {
    logutil::app_dir().join(FILE_NAME)
}

pub fn load() -> PopoutSizes {
    let Ok(bytes) = std::fs::read(path()) else {
        return PopoutSizes::default();
    };
    match serde_json::from_slice::<PopoutSizes>(&bytes) {
        Ok(sizes) => sizes,
        Err(err) => {
            logutil::info(&format!("popouts.json parse: {err}"));
            PopoutSizes::default()
        }
    }
}

pub fn save(sizes: &PopoutSizes) {
    if cfg!(test) {
        return;
    }
    match serde_json::to_string_pretty(sizes) {
        Ok(json) => {
            if let Err(err) = std::fs::write(path(), json) {
                logutil::info(&format!("popouts.json write: {err}"));
            }
        }
        Err(err) => logutil::info(&format!("popouts.json encode: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 540;
    const H: i32 = 820;

    #[test]
    fn whole_top_band_is_caption_except_close() {
        for x in [10, 20, 200, 300, W - 145] {
            for y in [8, 24, 47] {
                assert_eq!(frame_hit(x, y, W, H, 1.0, true), FrameHit::Caption, "{x},{y}");
            }
        }
        // A resizable window: maximise and minimise left of close; a fixed one has none.
        assert_eq!(frame_hit(W - 49, 24, W, H, 1.0, true), FrameHit::Maximize);
        assert_eq!(frame_hit(W - 96, 24, W, H, 1.0, true), FrameHit::Maximize);
        assert_eq!(frame_hit(W - 97, 24, W, H, 1.0, true), FrameHit::Minimize);
        assert_eq!(frame_hit(W - 144, 24, W, H, 1.0, true), FrameHit::Minimize);
        assert_eq!(frame_hit(W - 49, 24, W, H, 1.0, false), FrameHit::Caption);
        // The close button zone and everything below the band stay with egui.
        assert_eq!(frame_hit(W - 24, 24, W, H, 1.0, true), FrameHit::Client);
        assert_eq!(frame_hit(W - 47, 10, W, H, 1.0, true), FrameHit::Client);
        assert_eq!(frame_hit(200, 48, W, H, 1.0, true), FrameHit::Client);
        assert_eq!(frame_hit(200, 400, W, H, 1.0, true), FrameHit::Client);
    }

    #[test]
    fn edges_and_corners_size_a_resizable_window() {
        assert_eq!(frame_hit(0, 400, W, H, 1.0, true), FrameHit::Left);
        assert_eq!(frame_hit(W - 1, 400, W, H, 1.0, true), FrameHit::Right);
        assert_eq!(frame_hit(200, 0, W, H, 1.0, true), FrameHit::Top);
        assert_eq!(frame_hit(200, H - 1, W, H, 1.0, true), FrameHit::Bottom);
        assert_eq!(frame_hit(0, 0, W, H, 1.0, true), FrameHit::TopLeft);
        assert_eq!(frame_hit(12, 3, W, H, 1.0, true), FrameHit::TopLeft);
        assert_eq!(frame_hit(3, 12, W, H, 1.0, true), FrameHit::TopLeft);
        assert_eq!(frame_hit(W - 1, 0, W, H, 1.0, true), FrameHit::TopRight);
        assert_eq!(frame_hit(2, H - 10, W, H, 1.0, true), FrameHit::BottomLeft);
        assert_eq!(frame_hit(W - 10, H - 2, W, H, 1.0, true), FrameHit::BottomRight);
        // Just inside the grip: title bar on top, client elsewhere.
        assert_eq!(frame_hit(200, 6, W, H, 1.0, true), FrameHit::Caption);
        assert_eq!(frame_hit(6, 400, W, H, 1.0, true), FrameHit::Client);
        // The close button (32 DIP, centred in its zone) is clear of the grips.
        assert_eq!(frame_hit(W - 9, 9, W, H, 1.0, true), FrameHit::Client);
    }

    #[test]
    fn fixed_window_has_no_size_grips() {
        assert_eq!(frame_hit(0, 400, W, H, 1.0, false), FrameHit::Client);
        assert_eq!(frame_hit(200, H - 1, W, H, 1.0, false), FrameHit::Client);
        assert_eq!(frame_hit(0, 0, W, H, 1.0, false), FrameHit::Caption);
        assert_eq!(frame_hit(200, 0, W, H, 1.0, false), FrameHit::Caption);
        assert_eq!(frame_hit(W - 1, 0, W, H, 1.0, false), FrameHit::Client);
    }

    #[test]
    fn hit_zones_follow_the_scale() {
        // 150 %: band 72 px, close zone 72 px, grip 9 px.
        assert_eq!(frame_hit(300, 70, 810, 1230, 1.5, true), FrameHit::Caption);
        assert_eq!(frame_hit(300, 72, 810, 1230, 1.5, true), FrameHit::Client);
        assert_eq!(frame_hit(810 - 70, 30, 810, 1230, 1.5, true), FrameHit::Client);
        assert_eq!(frame_hit(810 - 73, 30, 810, 1230, 1.5, true), FrameHit::Maximize);
        assert_eq!(frame_hit(8, 600, 810, 1230, 1.5, true), FrameHit::Left);
        assert_eq!(frame_hit(9, 600, 810, 1230, 1.5, true), FrameHit::Client);
    }

    #[test]
    fn outside_points_are_client() {
        assert_eq!(frame_hit(-1, 10, W, H, 1.0, true), FrameHit::Client);
        assert_eq!(frame_hit(10, H, W, H, 1.0, true), FrameHit::Client);
    }

    #[test]
    fn saved_size_is_clamped_or_defaulted() {
        let limits = (420.0, 360.0, 1400.0, 1600.0);
        let default = (540.0, 820.0);
        assert_eq!(fitted(None, default, limits), default);
        assert_eq!(fitted(Some([700.4, 900.0]), default, limits), (700.0, 900.0));
        assert_eq!(fitted(Some([100.0, 5000.0]), default, limits), (420.0, 1600.0));
        assert_eq!(fitted(Some([f32::NAN, 900.0]), default, limits), default);
        assert_eq!(fitted(Some([0.0, 900.0]), default, limits), default);
    }

    #[test]
    fn sizes_roundtrip_and_tolerate_missing_fields() {
        let sizes = PopoutSizes {
            files_size: None,
            personalize_size: Some([640.0, 900.0]),
            cpl_size: None,
            sys_page_size: None,
        };
        let json = serde_json::to_string(&sizes).unwrap();
        assert!(!json.contains("files_size"));
        assert_eq!(serde_json::from_str::<PopoutSizes>(&json).unwrap(), sizes);
        assert_eq!(
            serde_json::from_str::<PopoutSizes>("{}").unwrap(),
            PopoutSizes::default()
        );
    }
}
