//! Shared chrome tokens — Chrome OS Flex shelf look.

use std::sync::{Arc, OnceLock, RwLock};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, RichText, Sense, Shadow, Stroke,
    Style, Ui, Vec2,
};

use crate::logutil;
use crate::settings::UiTheme;

/// Dark shelf strip (Chrome OS Flex / ash).
pub const COLOR_PANEL: Color32 = Color32::from_rgb(0x20, 0x21, 0x24);
/// Elevated fill (chips, search pill, rows).
pub const COLOR_ELEVATED: Color32 = Color32::from_rgb(0x3c, 0x40, 0x43);
/// Title bar of a floating window — between the panel and its elevated cards.
pub const COLOR_CAPTION: Color32 = Color32::from_rgb(0x2d, 0x2f, 0x33);
/// Rounded-row hover.
pub const COLOR_HOVER: Color32 = Color32::from_rgb(0x5f, 0x63, 0x68);
/// Selected / Google Blue accent fill.
pub const COLOR_SELECTED: Color32 = Color32::from_rgb(0x8a, 0xb4, 0xf8);
/// Primary text.
pub const COLOR_TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
/// Secondary caption text.
pub const COLOR_MUTED: Color32 = Color32::from_rgb(0x9a, 0xa0, 0xa6);
/// Hairline separators.
pub const COLOR_SEPARATOR: Color32 = Color32::from_rgb(0x5f, 0x63, 0x68);
pub const COLOR_SHADOW: Color32 = Color32::from_black_alpha(100);
/// Running / focus accent (same as selected).
#[allow(dead_code)]
pub const COLOR_ACCENT: Color32 = COLOR_SELECTED;

/// Light shelf (N2) — ash-inspired inverse of the dark strip.
const LIGHT_PANEL: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
const LIGHT_ELEVATED: Color32 = Color32::from_rgb(0xff, 0xff, 0xff);
const LIGHT_CAPTION: Color32 = Color32::from_rgb(0xf1, 0xf3, 0xf4);
const LIGHT_HOVER: Color32 = Color32::from_rgb(0xd2, 0xd5, 0xd9);
const LIGHT_TEXT: Color32 = Color32::from_rgb(0x20, 0x21, 0x24);
const LIGHT_MUTED: Color32 = Color32::from_rgb(0x5f, 0x63, 0x68);
const LIGHT_SEPARATOR: Color32 = Color32::from_rgb(0xda, 0xdc, 0xe0);
const LIGHT_SHADOW: Color32 = Color32::from_black_alpha(60);

#[derive(Clone, Copy)]
struct ThemeTokens {
    panel: Color32,
    elevated: Color32,
    caption: Color32,
    hover: Color32,
    selected: Color32,
    text: Color32,
    muted: Color32,
    separator: Color32,
    shadow: Color32,
    dark_chrome: bool,
}

impl ThemeTokens {
    const fn dark() -> Self {
        Self {
            panel: COLOR_PANEL,
            elevated: COLOR_ELEVATED,
            caption: COLOR_CAPTION,
            hover: COLOR_HOVER,
            selected: COLOR_SELECTED,
            text: COLOR_TEXT,
            muted: COLOR_MUTED,
            separator: COLOR_SEPARATOR,
            shadow: COLOR_SHADOW,
            dark_chrome: true,
        }
    }

    const fn light() -> Self {
        Self {
            panel: LIGHT_PANEL,
            elevated: LIGHT_ELEVATED,
            caption: LIGHT_CAPTION,
            hover: LIGHT_HOVER,
            selected: COLOR_SELECTED,
            text: LIGHT_TEXT,
            muted: LIGHT_MUTED,
            separator: LIGHT_SEPARATOR,
            shadow: LIGHT_SHADOW,
            dark_chrome: false,
        }
    }

    fn for_theme(theme: UiTheme) -> Self {
        match theme {
            UiTheme::Dark => Self::dark(),
            UiTheme::Light => Self::light(),
        }
    }
}

static TOKENS: RwLock<ThemeTokens> = RwLock::new(ThemeTokens::dark());

fn tokens() -> ThemeTokens {
    *TOKENS.read().unwrap_or_else(|e| e.into_inner())
}

/// Switch runtime palette (Personalize → theme / panel colour): theme preset + optional
/// custom panel RGB + selection accent. Call `apply` on each egui ctx after.
pub fn set_appearance(theme: UiTheme, panel_rgb: Option<[u8; 3]>, accent_rgb: Color32) {
    if let Ok(mut guard) = TOKENS.write() {
        let mut t = ThemeTokens::for_theme(theme);
        if let Some([r, g, b]) = panel_rgb {
            t.panel = Color32::from_rgb(r, g, b);
            // Derive elevated/caption from the custom panel so chips still read.
            t.elevated = mix_rgb(t.panel, if t.dark_chrome { Color32::WHITE } else { Color32::BLACK }, 0.12);
            t.caption = mix_rgb(t.panel, if t.dark_chrome { Color32::WHITE } else { Color32::BLACK }, 0.06);
            t.hover = mix_rgb(t.panel, if t.dark_chrome { Color32::WHITE } else { Color32::BLACK }, 0.22);
        }
        t.selected = accent_rgb;
        *guard = t;
    }
}

fn mix_rgb(base: Color32, tint: Color32, amount: f32) -> Color32 {
    let a = amount.clamp(0.0, 1.0);
    let blend = |c: u8, t: u8| -> u8 {
        ((c as f32) * (1.0 - a) + (t as f32) * a).round() as u8
    };
    Color32::from_rgb(
        blend(base.r(), tint.r()),
        blend(base.g(), tint.g()),
        blend(base.b(), tint.b()),
    )
}

pub fn is_dark() -> bool {
    tokens().dark_chrome
}

/// Bar body fill with alpha (icons painted opaque on top — «висіння у повітрі»).
pub fn bar_body(opacity: f32) -> Color32 {
    let p = tokens().panel;
    let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(p.r(), p.g(), p.b(), a)
}

pub fn color_from_rgb(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

pub const RADIUS_PANEL: u8 = 16;
/// DWM's own corner radius of a `DWMWCP_ROUND` window (DIP): what a transparent window's
/// body and title bar must round to so they meet the DWM accent border.
pub const RADIUS_DWM: u8 = 8;
pub const RADIUS_PILL: u8 = 18;
pub const RADIUS_ROW: u8 = 10;
pub const PAD_PANEL: i8 = 20;
pub const PAD_PILL: i8 = 10;
#[allow(dead_code)]
pub const PAD_ROW: i8 = 8;
/// Icon size for list-style rows (reserved; launcher uses grid DIP from bar_logic).
#[allow(dead_code)]
pub const ICON_SIZE: f32 = 28.0;
/// Taskbar app / pin / tray icons (DIP) inside compact tiles.
/// Sized to fill most of `TILE_SIZE_DIP` (was 22 — looked undersized vs shelf chips).
pub const BAR_ICON_SIZE: f32 = 28.0;
/// Small glyph nudge toward the bar interior on top of the hotseat inset (DIP). The inset
/// already puts tiles on the strip midline, so keep this subtle.
pub const BAR_ICON_OPTICAL_NUDGE: f32 = 1.0;
/// Thin PowerToys-style accent line on the inward edge of the bar (DIP).
pub const EDGE_ACCENT_THICK_DIP: f32 = 2.0;
/// Icon-only tile on the bar (DIP). Native-like density, 32–40 range.
pub const TILE_SIZE_DIP: f32 = 36.0;
/// Persistent taskbar height (DIP). Full-width shelf, not a second flyout.
pub const BAR_HEIGHT_DIP: f32 = 48.0;

/// `Settings::bar_scale` (0.75 … 1.5): bar height, tiles and their icons scale with it.
static BAR_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3F80_0000);

/// «Плаваючий острів»: the bar stands this far (DIP) off the screen edges, rounded; 0 = a
/// full-width shelf (`Settings::bar_island`).
static BAR_ISLAND: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub const BAR_ISLAND_MARGIN_DIP: f32 = 8.0;
pub const BAR_ISLAND_RADIUS: u8 = 12;

pub fn set_bar_island(on: bool) {
    let margin = if on { BAR_ISLAND_MARGIN_DIP } else { 0.0 };
    BAR_ISLAND.store(margin.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The island margin now (DIP; 0 = off).
pub fn bar_island_margin() -> f32 {
    f32::from_bits(BAR_ISLAND.load(std::sync::atomic::Ordering::Relaxed))
}

/// Dock mode: the bar's length along its edge (DIP) — what it holds; 0 = the whole edge.
static DOCK_LEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_dock_len(dip: f32) {
    DOCK_LEN.store(dip.max(0.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

pub fn dock_len() -> f32 {
    f32::from_bits(DOCK_LEN.load(std::sync::atomic::Ordering::Relaxed))
}

/// `Settings::task_indicator` as 0 line / 1 dot / 2 fill, for the button painter.
static TASK_INDICATOR: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_task_indicator(style: crate::settings::TaskIndicator) {
    use crate::settings::TaskIndicator as T;
    let v = match style {
        T::Line => 0,
        T::Dot => 1,
        T::Fill => 2,
    };
    TASK_INDICATOR.store(v, std::sync::atomic::Ordering::Relaxed);
}

pub fn task_indicator() -> crate::settings::TaskIndicator {
    use crate::settings::TaskIndicator as T;
    match TASK_INDICATOR.load(std::sync::atomic::Ordering::Relaxed) {
        1 => T::Dot,
        2 => T::Fill,
        _ => T::Line,
    }
}

pub fn set_bar_scale(scale: f32) {
    BAR_SCALE.store(scale.clamp(0.75, 1.5).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

pub fn bar_scale() -> f32 {
    f32::from_bits(BAR_SCALE.load(std::sync::atomic::Ordering::Relaxed))
}

/// The bar's thickness now (`BAR_HEIGHT_DIP` × scale).
pub fn bar_height() -> f32 {
    (BAR_HEIGHT_DIP * bar_scale()).round()
}

/// A bar tile now (`TILE_SIZE_DIP` × scale).
pub fn tile_size() -> f32 {
    (TILE_SIZE_DIP * bar_scale()).round()
}

/// An icon in a bar tile now (`BAR_ICON_SIZE` × scale).
pub fn bar_icon_size() -> f32 {
    (BAR_ICON_SIZE * bar_scale()).round()
}
/// Scroll cap inside Wi-Fi / overflow popouts (bar stays 48 DIP).
pub const OVERFLOW_HEIGHT_DIP: f32 = 280.0;
/// Tray overflow: title + hint + separator + spacing before the icon grid.
pub const TRAY_OVERFLOW_HEADER_DIP: f32 = 92.0;
/// Extra bottom padding so the last row is not clipped by the panel edge.
pub const TRAY_OVERFLOW_FOOTER_DIP: f32 = 16.0;
/// Columns in the tray chevron flyout (width follows grid + title min).
pub const TRAY_OVERFLOW_COLS: usize = 5;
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

pub fn panel_shadow() -> Shadow {
    Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: tokens().shadow,
    }
}

pub fn panel() -> Color32 {
    tokens().panel
}
thread_local! {
    /// «Видимість вікон» of the transparent window being painted on this thread (1 = opaque):
    /// its secondary surfaces (cards, buttons, title bar) fade with its background.
    static SURFACE_ALPHA: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// Paint `f` with the secondary surfaces at `alpha` (the transparent floating windows).
pub fn with_surface_alpha<R>(alpha: f32, f: impl FnOnce() -> R) -> R {
    let before = SURFACE_ALPHA.replace(alpha.clamp(0.0, 1.0));
    let result = f();
    SURFACE_ALPHA.set(before);
    result
}

fn faded(c: Color32) -> Color32 {
    let a = SURFACE_ALPHA.get();
    if a >= 1.0 {
        return c;
    }
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (f32::from(c.a()) * a).round() as u8)
}

pub fn elevated() -> Color32 {
    faded(tokens().elevated)
}
pub fn caption() -> Color32 {
    faded(tokens().caption)
}
pub fn hover() -> Color32 {
    faded(tokens().hover)
}
pub fn selected() -> Color32 {
    tokens().selected
}
pub fn accent() -> Color32 {
    tokens().selected
}
pub fn text() -> Color32 {
    tokens().text
}
pub fn muted() -> Color32 {
    tokens().muted
}

pub fn panel_rounding() -> CornerRadius {
    CornerRadius::same(RADIUS_PANEL)
}

pub fn pill_rounding() -> CornerRadius {
    CornerRadius::same(RADIUS_PILL)
}

pub fn row_rounding() -> CornerRadius {
    CornerRadius::same(RADIUS_ROW)
}

pub fn separator() -> Color32 {
    tokens().separator
}

pub fn separator_stroke() -> Stroke {
    Stroke::new(1.0_f32, tokens().separator)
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

/// `glyph_text` at the bar's scale (Personalize → «Панель» → «Розмір панелі»).
pub fn bar_glyph_text(glyph: &str) -> RichText {
    glyph_text(glyph).size(16.0 * bar_scale())
}

/// White rounded-square outline for the launcher mark.
pub const START_MARK_STROKE_DIP: f32 = 2.0;

/// Theme launcher mark (no «Пуск» / Start caption). Tooltip stays localized in UI.
pub fn paint_start_mark(ui: &mut Ui) -> egui::Response {
    let size = Vec2::splat(tile_size());
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let mark = rect.shrink(7.0);
    ui.painter().rect_stroke(
        mark,
        6.0,
        Stroke::new(START_MARK_STROKE_DIP, text()),
        egui::StrokeKind::Outside,
    );
    response
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    apply_style(ctx);
}

/// Palette only — a theme / panel colour change must not rebuild the font atlas
/// (that is a blank frame on every surface).
pub fn apply_style(ctx: &egui::Context) {
    let t = tokens();
    let mut style = Style {
        visuals: if t.dark_chrome {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        },
        ..(*ctx.style()).clone()
    };
    style.visuals.panel_fill = t.panel;
    style.visuals.window_fill = t.panel;
    style.visuals.extreme_bg_color = t.elevated;
    style.visuals.faint_bg_color = t.elevated;
    style.visuals.window_corner_radius = CornerRadius::same(RADIUS_PANEL);
    style.visuals.window_shadow = panel_shadow();
    style.visuals.widgets.inactive.bg_fill = t.elevated;
    style.visuals.widgets.inactive.corner_radius = row_rounding();
    style.visuals.widgets.hovered.bg_fill = t.hover;
    style.visuals.widgets.hovered.corner_radius = row_rounding();
    // Keep egui hover/active outline (expansion + bg_stroke from dark()/light()).
    // Bar bands must leave room for it — see BAR_HOVER_OUTLINE_PAD in ui.rs.
    style.visuals.selection.bg_fill = t.selected;
    style.visuals.hyperlink_color = t.selected;
    // Do not set override_text_color — it flattens TextEdit hint to the same
    // color as typed text / fill in some egui 0.32 paths.
    style.visuals.weak_text_color = Some(t.muted);
    style.visuals.text_cursor.stroke = Stroke::new(2.0_f32, t.text);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.muted);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, t.text);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, t.text);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, t.text);
    style.visuals.widgets.noninteractive.bg_stroke = separator_stroke();
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 8.0);
    style.animation_time = 0.18;
    style.interaction.selectable_labels = false;
    set_style_all(ctx, style, t.dark_chrome);
}

/// egui keeps a style per theme and follows the **system** theme by default: on a PC in
/// light mode the dark shell got egui's stock light style for every built-in widget
/// (checkbox / button text gray 60 on the dark panel — unreadable). Pin the theme and give
/// both slots LiteShell's style.
fn set_style_all(ctx: &egui::Context, style: Style, dark: bool) {
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    let style = std::sync::Arc::new(style);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

/// `apply_style` for a transparent floating window at «Видимість вікон» `alpha`: the widget
/// fills (buttons, fields) fade with the background; text and strokes stay.
pub fn apply_style_alpha(ctx: &egui::Context, alpha: f32) {
    apply_style(ctx);
    if alpha >= 1.0 {
        return;
    }
    let fade = |c: Color32| {
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (f32::from(c.a()) * alpha.clamp(0.0, 1.0)).round() as u8)
    };
    let mut style = (*ctx.style()).clone();
    let v = &mut style.visuals;
    v.extreme_bg_color = fade(v.extreme_bg_color);
    v.faint_bg_color = fade(v.faint_bg_color);
    v.code_bg_color = fade(v.code_bg_color);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.bg_fill = fade(w.bg_fill);
        w.weak_bg_fill = fade(w.weak_bg_fill);
    }
    set_style_all(ctx, style, tokens().dark_chrome);
}

/// Font bytes are read once per process and shared (`Arc<FontData>`) by every
/// egui context — ~20 surfaces used to each hold their own ~1.4 MB copy.
static SHARED_FONTS: OnceLock<Option<FontDefinitions>> = OnceLock::new();

fn install_fonts(ctx: &egui::Context) {
    if let Some(fonts) = SHARED_FONTS.get_or_init(load_font_definitions) {
        // FontDefinitions::clone only bumps the Arc refcounts of the font data.
        ctx.set_fonts(fonts.clone());
    }
}

fn load_font_definitions() -> Option<FontDefinitions> {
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
        return None;
    };
    fonts
        .font_data
        .insert("shell-ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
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
            fonts
                .font_data
                .insert(GLYPH_FAMILY.to_owned(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .insert(glyph_family(), vec![GLYPH_FAMILY.to_owned()]);
            logutil::info(&format!("ui glyph font {glyph_path}"));
            break;
        }
    }
    logutil::info(&format!("ui font {path} (loaded once, shared across contexts)"));
    Some(fonts)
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

    #[test]
    fn bar_body_fades_only_alpha() {
        assert_eq!(bar_body(0.0).a(), 0);
        assert_eq!(bar_body(1.0), panel());
        assert!(bar_body(0.5).a() > 100 && bar_body(0.5).a() < 155);
        assert_eq!(bar_body(-1.0).a(), 0);
    }
}
