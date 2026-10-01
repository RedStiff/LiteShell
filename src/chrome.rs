//! Shared chrome tokens. Themes: Mac Studio graphite and Chrome OS shelf.

use std::sync::atomic::{AtomicU8, Ordering};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, RichText, Sense, Shadow, Stroke,
    Style, Ui, Vec2,
};

use crate::logutil;
use crate::settings::ThemeId;

static THEME: AtomicU8 = AtomicU8::new(0);

/// Graphite panel — Mac Studio chassis.
pub const COLOR_PANEL: Color32 = Color32::from_rgb(0x1d, 0x1d, 0x1f);
/// Elevated fill (search pill, selected row).
pub const COLOR_ELEVATED: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x2e);
/// Rounded-row hover.
pub const COLOR_HOVER: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3c);
/// Selected row (not Windows blue).
pub const COLOR_SELECTED: Color32 = Color32::from_rgb(0x48, 0x48, 0x4a);
/// Primary silver/white text.
pub const COLOR_TEXT: Color32 = Color32::from_rgb(0xf5, 0xf5, 0xf7);
/// Secondary caption text.
pub const COLOR_MUTED: Color32 = Color32::from_rgb(0x86, 0x86, 0x8b);
/// Hairline separators.
pub const COLOR_SEPARATOR: Color32 = Color32::from_rgb(0x42, 0x42, 0x45);
pub const COLOR_SHADOW: Color32 = Color32::from_black_alpha(100);

pub const RADIUS_PANEL: u8 = 20;
pub const RADIUS_PILL: u8 = 18;
pub const RADIUS_ROW: u8 = 10;
pub const PAD_PANEL: i8 = 20;
pub const PAD_PILL: i8 = 10;
#[allow(dead_code)]
pub const PAD_ROW: i8 = 8;
pub const ICON_SIZE: f32 = 28.0;
/// Taskbar app / pin icons (DIP) inside compact tiles.
pub const BAR_ICON_SIZE: f32 = 22.0;
/// Icon-only tile on the bar (DIP). Native-like density, 32–40 range.
pub const TILE_SIZE_DIP: f32 = 36.0;
/// Persistent taskbar height (DIP). Full-width graphite strip, not a second flyout.
pub const BAR_HEIGHT_DIP: f32 = 48.0;
/// Scroll cap inside Wi-Fi / overflow popouts (bar stays 48 DIP).
pub const OVERFLOW_HEIGHT_DIP: f32 = 280.0;
/// Tray overflow: title + hint + separator before the icon grid.
pub const TRAY_OVERFLOW_HEADER_DIP: f32 = 78.0;
/// Fixed columns so flyout size matches the painted grid (no wrap thrash).
pub const TRAY_OVERFLOW_COLS: usize = 4;
/// Max height of Start-menu context / merge lists so they stay inside the flyout.
pub const LAUNCHER_MENU_MAX_DIP: f32 = 240.0;
/// Title + separator + item spacing above the "…" window list (measured vs n×tile).
pub const WINDOWS_OVERFLOW_HEADER_DIP: f32 = 60.0;
/// Grow the "…" list with windows, then scroll (same idea as Wi-Fi).
pub const WINDOWS_OVERFLOW_MAX_VISIBLE: usize = 10;

/// Segoe MDL2 / Fluent glyph family name installed in `apply`.
pub const GLYPH_FAMILY: &str = "shell-glyphs";
pub const GLYPH_WIFI: &str = "\u{E701}";
pub const GLYPH_VOLUME: &str = "\u{E767}";
pub const GLYPH_VOLUME_MUTE: &str = "\u{E74F}";
pub const GLYPH_BLUETOOTH: &str = "\u{E702}";
pub const GLYPH_BRIGHTNESS: &str = "\u{E706}";
pub const GLYPH_TASK_VIEW: &str = "\u{E7C4}";
pub const GLYPH_SEARCH: &str = "\u{E721}";
pub const GLYPH_MORE: &str = "\u{E712}";
/// Native taskbar "show hidden icons" chevron (up).
pub const GLYPH_CHEVRON_UP: &str = "\u{E70D}";
pub const GLYPH_SETTINGS: &str = "\u{E713}";
/// Horizontal inset for the Studio dock capsule.
#[allow(dead_code)]
pub const STUDIO_DOCK_INSET: f32 = 14.0;

pub fn panel_shadow() -> Shadow {
    Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: COLOR_SHADOW,
    }
}

pub fn set_current_theme(id: ThemeId) {
    THEME.store(
        match id {
            ThemeId::Studio => 0,
            ThemeId::Chromeos => 1,
        },
        Ordering::Relaxed,
    );
}

pub fn current_theme() -> ThemeId {
    match THEME.load(Ordering::Relaxed) {
        1 => ThemeId::Chromeos,
        _ => ThemeId::Studio,
    }
}

pub fn panel() -> Color32 {
    tokens(current_theme()).panel
}
pub fn elevated() -> Color32 {
    tokens(current_theme()).elevated
}
pub fn hover() -> Color32 {
    tokens(current_theme()).hover
}
pub fn selected() -> Color32 {
    tokens(current_theme()).selected
}
pub fn accent() -> Color32 {
    tokens(current_theme()).accent
}
pub fn text() -> Color32 {
    tokens(current_theme()).text
}
pub fn muted() -> Color32 {
    tokens(current_theme()).muted
}

pub fn panel_rounding() -> CornerRadius {
    CornerRadius::same(tokens(current_theme()).radius_panel)
}

pub fn pill_rounding() -> CornerRadius {
    CornerRadius::same(RADIUS_PILL)
}

pub fn row_rounding() -> CornerRadius {
    CornerRadius::same(RADIUS_ROW)
}

pub fn separator_stroke() -> Stroke {
    Stroke::new(1.0_f32, tokens(current_theme()).separator)
}

pub fn glyph_family() -> FontFamily {
    FontFamily::Name(GLYPH_FAMILY.into())
}

pub fn glyph_text(glyph: &str) -> RichText {
    RichText::new(glyph)
        .family(glyph_family())
        .size(16.0)
        .color(text())
}

/// White rounded-square outline for the launcher mark (both themes).
pub const START_MARK_STROKE_DIP: f32 = 2.0;

/// Theme launcher mark (no «Пуск» / Start caption). Tooltip stays localized in UI.
pub fn paint_start_mark(ui: &mut Ui) -> egui::Response {
    let size = Vec2::splat(TILE_SIZE_DIP);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let mark = rect.shrink(7.0);
    ui.painter().rect_stroke(
        mark,
        6.0,
        Stroke::new(START_MARK_STROKE_DIP, Color32::WHITE),
        egui::StrokeKind::Outside,
    );
    response
}

pub fn tokens(theme: ThemeId) -> ThemeTokens {
    match theme {
        ThemeId::Studio => ThemeTokens {
            panel: COLOR_PANEL,
            elevated: COLOR_ELEVATED,
            hover: COLOR_HOVER,
            selected: COLOR_SELECTED,
            text: COLOR_TEXT,
            muted: COLOR_MUTED,
            separator: COLOR_SEPARATOR,
            accent: COLOR_SELECTED,
            radius_panel: RADIUS_PANEL,
            dark: true,
        },
        ThemeId::Chromeos => ThemeTokens {
            // Real Flex/Chromebook shelf is a dark strip, not light paper.
            panel: Color32::from_rgb(0x20, 0x21, 0x24),
            elevated: Color32::from_rgb(0x3c, 0x40, 0x43),
            hover: Color32::from_rgb(0x5f, 0x63, 0x68),
            selected: Color32::from_rgb(0x8a, 0xb4, 0xf8),
            text: Color32::from_rgb(0xe8, 0xea, 0xed),
            muted: Color32::from_rgb(0x9a, 0xa0, 0xa6),
            separator: Color32::from_rgb(0x5f, 0x63, 0x68),
            accent: Color32::from_rgb(0x8a, 0xb4, 0xf8),
            radius_panel: 16,
            dark: true,
        },
    }
}

#[derive(Clone, Copy)]
pub struct ThemeTokens {
    pub panel: Color32,
    pub elevated: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub separator: Color32,
    pub accent: Color32,
    pub radius_panel: u8,
    pub dark: bool,
}

pub fn apply_theme(ctx: &egui::Context, theme: ThemeId) {
    set_current_theme(theme);
    install_fonts(ctx);
    let t = tokens(theme);
    let mut style = Style {
        visuals: if t.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        },
        ..(*ctx.style()).clone()
    };
    style.visuals.panel_fill = t.panel;
    style.visuals.window_fill = t.panel;
    style.visuals.window_corner_radius = CornerRadius::same(t.radius_panel);
    style.visuals.window_shadow = panel_shadow();
    style.visuals.widgets.inactive.bg_fill = t.elevated;
    style.visuals.widgets.inactive.corner_radius = row_rounding();
    style.visuals.widgets.hovered.bg_fill = t.hover;
    style.visuals.widgets.hovered.corner_radius = row_rounding();
    style.visuals.selection.bg_fill = t.selected;
    style.visuals.hyperlink_color = t.accent;
    style.visuals.override_text_color = Some(t.text);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.muted);
    style.visuals.widgets.noninteractive.bg_stroke = separator_stroke();
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 8.0);
    style.animation_time = 0.18;
    style.interaction.selectable_labels = false;
    ctx.set_style(style);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let candidates = [
        r"C:\Windows\Fonts\Inter-Regular.ttf",
        r"C:\Windows\Fonts\Inter.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    let mut chosen: Option<(&str, Vec<u8>)> = None;
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            chosen = Some((path, bytes));
            break;
        }
    }
    let Some((path, bytes)) = chosen else {
        logutil::info("ui font: egui default (Inter/Segoe not found)");
        return;
    };
    fonts
        .font_data
        .insert("shell-ui".to_owned(), std::sync::Arc::new(FontData::from_owned(bytes)));
    if let Some(proportional) = fonts.families.get_mut(&FontFamily::Proportional) {
        proportional.insert(0, "shell-ui".to_owned());
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push("shell-ui".to_owned());
    }
    let glyph_candidates = [
        r"C:\Windows\Fonts\SegoeIcons.ttf",
        r"C:\Windows\Fonts\segmdl2.ttf",
    ];
    for glyph_path in glyph_candidates {
        if let Ok(bytes) = std::fs::read(glyph_path) {
            fonts.font_data.insert(
                GLYPH_FAMILY.to_owned(),
                std::sync::Arc::new(FontData::from_owned(bytes)),
            );
            fonts
                .families
                .insert(glyph_family(), vec![GLYPH_FAMILY.to_owned()]);
            logutil::info(&format!("ui glyph font {glyph_path}"));
            break;
        }
    }
    ctx.set_fonts(fonts);
    logutil::info(&format!("ui font {path}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_mark_is_white_outline() {
        assert!((START_MARK_STROKE_DIP - 2.0).abs() < f32::EPSILON);
        assert!(START_MARK_STROKE_DIP > 0.0);
        assert!(START_MARK_STROKE_DIP < TILE_SIZE_DIP);
    }
}
