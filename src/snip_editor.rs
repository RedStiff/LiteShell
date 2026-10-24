//! Screenshot editor — `liteshell.exe --snip-edit <png>`, opened from the «Знімок екрана»
//! banner. Its own process (like the Files host): a 4K shot plus its texture never sits in
//! the shell, and closing the editor gives all of it back.
//!
//! Pen, marker and arrow in six colours and three widths over the shot; Ctrl+Z / Ctrl+Y undo
//! and redo, Ctrl+C copies the result, Ctrl+S saves it (over the PNG in «Знімки екрана», or
//! there under a new name when the shot was only on the clipboard). Strokes are kept in image
//! pixels and drawn by egui on screen; saving rasterizes them into the pixels here (coverage
//! from the distance to each segment, so the edges are smooth).

use std::path::{Path, PathBuf};

use egui::{Color32, ColorImage, Pos2, Rect, RichText, Sense, Stroke as EStroke, TextureHandle, Vec2};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::{WindowAttributes, WindowId};

use crate::loc;
use crate::logutil;
use crate::snip_image::{self, Rgba};
use crate::ui::{GlowSurface, UserEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Pen,
    Marker,
    Arrow,
}

const COLORS: [Color32; 6] = [
    Color32::from_rgb(232, 17, 35),
    Color32::from_rgb(255, 196, 0),
    Color32::from_rgb(16, 160, 80),
    Color32::from_rgb(0, 120, 215),
    Color32::from_rgb(20, 20, 20),
    Color32::from_rgb(250, 250, 250),
];
/// Pen widths in image pixels; the marker is three times as wide and see-through.
const WIDTHS: [f32; 3] = [3.0, 6.0, 12.0];
const MARKER_ALPHA: u8 = 110;

#[derive(Clone, Debug, PartialEq)]
struct Stroke {
    tool: Tool,
    color: Color32,
    width: f32,
    /// Image pixels. An arrow has two: tail and tip.
    points: Vec<Pos2>,
}

impl Stroke {
    fn color(&self) -> Color32 {
        if self.tool == Tool::Marker {
            Color32::from_rgba_unmultiplied(self.color.r(), self.color.g(), self.color.b(), MARKER_ALPHA)
        } else {
            self.color
        }
    }

    fn width(&self) -> f32 {
        if self.tool == Tool::Marker { self.width * 3.0 } else { self.width }
    }
}

/// An arrow as its shaft (tail → base of the head) and the head triangle (tip first).
fn arrow_parts(tail: Pos2, tip: Pos2, width: f32) -> (Pos2, [Pos2; 3]) {
    let v = tip - tail;
    let len = v.length().max(0.001);
    let dir = v / len;
    let head = (width * 4.0).max(14.0).min(len);
    let half = head * 0.55;
    let base = tip - dir * head;
    let perp = Vec2::new(-dir.y, dir.x);
    // The shaft stops inside the head so its round end does not poke out of the point.
    (base + dir * (head * 0.3), [tip, base + perp * half, base - perp * half])
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    let t = if len2 <= f32::EPSILON { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
    (p - (a + ab * t)).length()
}

/// Signed distance inside triangle `t` (positive inside), for an anti-aliased edge.
fn inside_triangle(p: Pos2, t: &[Pos2; 3]) -> f32 {
    let area = (t[1] - t[0]).x * (t[2] - t[0]).y - (t[1] - t[0]).y * (t[2] - t[0]).x;
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let mut d = f32::MAX;
    for i in 0..3 {
        let (a, b) = (t[i], t[(i + 1) % 3]);
        let e = b - a;
        let len = e.length().max(0.001);
        // Distance to the edge's line, positive on the inner side.
        let cross = (e.x * (p - a).y - e.y * (p - a).x) / len * sign;
        d = d.min(cross);
    }
    d
}

/// Burn `stroke` into `img`: one coverage mask per stroke (so a marker does not darken where
/// its own segments overlap), then one blend.
fn rasterize(img: &mut Rgba, stroke: &Stroke) {
    if stroke.points.is_empty() {
        return;
    }
    let r = stroke.width() / 2.0;
    let mut segments: Vec<(Pos2, Pos2)> = Vec::new();
    let mut head: Option<[Pos2; 3]> = None;
    if stroke.tool == Tool::Arrow && stroke.points.len() >= 2 {
        let (shaft_end, tri) = arrow_parts(stroke.points[0], stroke.points[1], stroke.width());
        segments.push((stroke.points[0], shaft_end));
        head = Some(tri);
    } else if stroke.points.len() == 1 {
        segments.push((stroke.points[0], stroke.points[0]));
    } else {
        segments.extend(stroke.points.windows(2).map(|w| (w[0], w[1])));
    }
    let mut lo = Pos2::new(f32::MAX, f32::MAX);
    let mut hi = Pos2::new(f32::MIN, f32::MIN);
    for p in segments.iter().flat_map(|(a, b)| [*a, *b]).chain(head.iter().flatten().copied()) {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let (w, h) = (img.width as i32, img.height as i32);
    let x0 = ((lo.x - r - 1.0).floor() as i32).clamp(0, w);
    let y0 = ((lo.y - r - 1.0).floor() as i32).clamp(0, h);
    let x1 = ((hi.x + r + 2.0).ceil() as i32).clamp(0, w);
    let y1 = ((hi.y + r + 2.0).ceil() as i32).clamp(0, h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let bw = (x1 - x0) as usize;
    let mut mask = vec![0f32; bw * (y1 - y0) as usize];
    let mut cover = |px0: i32, py0: i32, px1: i32, py1: i32, f: &dyn Fn(Pos2) -> f32| {
        for y in py0.max(y0)..py1.min(y1) {
            for x in px0.max(x0)..px1.min(x1) {
                let c = f(Pos2::new(x as f32 + 0.5, y as f32 + 0.5));
                if c > 0.0 {
                    let m = &mut mask[(y - y0) as usize * bw + (x - x0) as usize];
                    *m = m.max(c.min(1.0));
                }
            }
        }
    };
    for (a, b) in &segments {
        let (a, b) = (*a, *b);
        cover(
            (a.x.min(b.x) - r - 1.0).floor() as i32,
            (a.y.min(b.y) - r - 1.0).floor() as i32,
            (a.x.max(b.x) + r + 2.0).ceil() as i32,
            (a.y.max(b.y) + r + 2.0).ceil() as i32,
            &|p| r - dist_to_segment(p, a, b) + 0.5,
        );
    }
    if let Some(tri) = head {
        let lo = tri[0].min(tri[1]).min(tri[2]);
        let hi = tri[0].max(tri[1]).max(tri[2]);
        cover(
            lo.x.floor() as i32 - 1,
            lo.y.floor() as i32 - 1,
            hi.x.ceil() as i32 + 2,
            hi.y.ceil() as i32 + 2,
            &|p| inside_triangle(p, &tri) + 0.5,
        );
    }
    let color = stroke.color();
    let alpha = f32::from(color.a()) / 255.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let m = mask[(y - y0) as usize * bw + (x - x0) as usize];
            if m <= 0.0 {
                continue;
            }
            let a = m * alpha;
            let i = (y as usize * img.width as usize + x as usize) * 4;
            let px = &mut img.px[i..i + 4];
            for (c, src) in px[..3].iter_mut().zip([color.r(), color.g(), color.b()]) {
                *c = (f32::from(*c) * (1.0 - a) + f32::from(src) * a).round() as u8;
            }
            px[3] = px[3].max((a * 255.0).round() as u8);
        }
    }
}

struct Editor {
    path: PathBuf,
    base: Rgba,
    texture: Option<TextureHandle>,
    strokes: Vec<Stroke>,
    redo: Vec<Stroke>,
    current: Option<Stroke>,
    tool: Tool,
    color: usize,
    width: usize,
    dirty: bool,
    status: String,
    confirm_close: bool,
    close: bool,
}

impl Editor {
    fn rendered(&self) -> Rgba {
        let mut img = self.base.clone();
        for s in &self.strokes {
            rasterize(&mut img, s);
        }
        img
    }

    fn copy(&mut self) {
        let ok = snip_image::to_clipboard(&self.rendered());
        self.status = if ok {
            loc::t("Скопійовано в буфер", "Copied to the clipboard").into()
        } else {
            loc::t("Не вдалося скопіювати", "Copy failed").into()
        };
    }

    /// Over the PNG in «Знімки екрана»; a temporary one (not saved) goes there under a new name.
    fn save(&mut self) -> bool {
        let temp = std::env::temp_dir().join("LiteShell");
        let target = if self.path.starts_with(&temp) {
            match crate::screenshot::screenshots_dir() {
                Some(dir) => crate::screenshot::unique_png_path(&dir),
                None => self.path.clone(),
            }
        } else {
            self.path.clone()
        };
        match snip_image::save_png(&self.rendered(), &target) {
            Ok(()) => {
                logutil::info(&format!("snip editor: saved {}", target.display()));
                self.status = format!(
                    "{} {}",
                    loc::t("Збережено:", "Saved:"),
                    target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                );
                self.path = target;
                self.dirty = false;
                true
            }
            Err(err) => {
                logutil::error(&format!("snip editor: save failed: {err}"));
                self.status = loc::t("Не вдалося зберегти", "Save failed").into();
                false
            }
        }
    }

    fn undo(&mut self) {
        if let Some(s) = self.strokes.pop() {
            self.redo.push(s);
            self.dirty = true;
        }
    }

    fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.strokes.push(s);
            self.dirty = true;
        }
    }

    fn request_close(&mut self) {
        if self.dirty {
            self.confirm_close = true;
        } else {
            self.close = true;
        }
    }

    fn ui(&mut self, ctx: &egui::Context) {
        let texture = self
            .texture
            .get_or_insert_with(|| {
                let image = ColorImage::from_rgba_unmultiplied(
                    [self.base.width as usize, self.base.height as usize],
                    &self.base.px,
                );
                ctx.load_texture("snip", image, egui::TextureOptions::LINEAR)
            })
            .clone();

        let (undo, redo, copy, save, esc, pen, marker, arrow) = ctx.input_mut(|i| {
            use egui::{Key, Modifiers};
            let ctrl = Modifiers::COMMAND;
            let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
            (
                i.consume_key(ctrl, Key::Z),
                i.consume_key(ctrl, Key::Y) || i.consume_key(ctrl_shift, Key::Z),
                i.consume_key(ctrl, Key::C),
                i.consume_key(ctrl, Key::S),
                i.consume_key(Modifiers::NONE, Key::Escape),
                i.consume_key(Modifiers::NONE, Key::P),
                i.consume_key(Modifiers::NONE, Key::M),
                i.consume_key(Modifiers::NONE, Key::A),
            )
        });
        if !self.confirm_close {
            if undo {
                self.undo();
            }
            if redo {
                self.redo();
            }
            if copy {
                self.copy();
            }
            if save {
                self.save();
            }
            if esc {
                self.request_close();
            }
            for (hit, tool) in [(pen, Tool::Pen), (marker, Tool::Marker), (arrow, Tool::Arrow)] {
                if hit {
                    self.tool = tool;
                }
            }
        }

        egui::TopBottomPanel::top("tools")
            .frame(egui::Frame::new().fill(crate::chrome::panel()).inner_margin(egui::Margin::symmetric(10, 8)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (tool, label, key) in [
                        (Tool::Pen, loc::t("Перо", "Pen"), "P"),
                        (Tool::Marker, loc::t("Маркер", "Marker"), "M"),
                        (Tool::Arrow, loc::t("Стрілка", "Arrow"), "A"),
                    ] {
                        if ui
                            .selectable_label(self.tool == tool, label)
                            .on_hover_text(key)
                            .clicked()
                        {
                            self.tool = tool;
                        }
                    }
                    ui.separator();
                    for (i, c) in COLORS.iter().enumerate() {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                        ui.painter().circle_filled(rect.center(), 8.0, *c);
                        let ring = if i == self.color { crate::chrome::accent() } else { crate::chrome::muted() };
                        ui.painter().circle_stroke(rect.center(), if i == self.color { 10.0 } else { 8.5 }, EStroke::new(if i == self.color { 2.0_f32 } else { 1.0 }, ring));
                        if resp.clicked() {
                            self.color = i;
                        }
                    }
                    ui.separator();
                    for (i, label) in ["S", "M", "L"].iter().enumerate() {
                        if ui.selectable_label(self.width == i, *label).clicked() {
                            self.width = i;
                        }
                    }
                    ui.separator();
                    if ui
                        .add_enabled(!self.strokes.is_empty(), egui::Button::new(loc::t("Скасувати", "Undo")))
                        .on_hover_text("Ctrl+Z")
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add_enabled(!self.redo.is_empty(), egui::Button::new(loc::t("Повторити", "Redo")))
                        .on_hover_text("Ctrl+Y")
                        .clicked()
                    {
                        self.redo();
                    }
                    if ui
                        .add_enabled(!self.strokes.is_empty(), egui::Button::new(loc::t("Очистити", "Clear")))
                        .clicked()
                    {
                        self.redo.extend(self.strokes.drain(..).rev());
                        self.dirty = true;
                    }
                    ui.separator();
                    if ui.button(loc::t("Копіювати", "Copy")).on_hover_text("Ctrl+C").clicked() {
                        self.copy();
                    }
                    if ui.button(loc::t("Зберегти", "Save")).on_hover_text("Ctrl+S").clicked() {
                        self.save();
                    }
                    if ui.button(loc::t("Теку", "Folder")).clicked() {
                        crate::taskbar::open_uri(&format!(
                            "{}",
                            self.path.parent().unwrap_or(Path::new(".")).display()
                        ));
                    }
                    if !self.status.is_empty() {
                        ui.separator();
                        ui.label(RichText::new(&self.status).color(crate::chrome::muted()));
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(crate::chrome::elevated()))
            .show(ctx, |ui| {
                let avail = ui.available_rect_before_wrap();
                let ppp = ctx.pixels_per_point();
                let size = Vec2::new(self.base.width as f32, self.base.height as f32) / ppp;
                // 1:1 with the screen pixels when it fits, scaled down to fit otherwise.
                let fit = ((avail.width() - 24.0) / size.x).min((avail.height() - 24.0) / size.y).min(1.0).max(0.05);
                let shown = Rect::from_center_size(avail.center(), size * fit);
                let response = ui.allocate_rect(shown, Sense::drag());
                let painter = ui.painter_at(avail);
                painter.image(
                    texture.id(),
                    shown,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
                // Image pixels ↔ screen points.
                let to_img = |p: Pos2| ((p - shown.min) / shown.width() * self.base.width as f32).to_pos2();
                let px_to_pt = shown.width() / self.base.width as f32;
                let to_screen = |p: Pos2| shown.min + p.to_vec2() * px_to_pt;

                if !self.confirm_close {
                    if response.drag_started() {
                        if let Some(p) = response.interact_pointer_pos() {
                            let p = to_img(p);
                            self.current = Some(Stroke {
                                tool: self.tool,
                                color: COLORS[self.color],
                                width: WIDTHS[self.width],
                                points: if self.tool == Tool::Arrow { vec![p, p] } else { vec![p] },
                            });
                        }
                    } else if response.dragged() {
                        if let (Some(s), Some(p)) = (self.current.as_mut(), response.interact_pointer_pos()) {
                            let p = to_img(p);
                            if s.tool == Tool::Arrow {
                                s.points[1] = p;
                            } else if s.points.last().is_none_or(|last| (*last - p).length() >= 0.75) {
                                s.points.push(p);
                            }
                        }
                    }
                    if response.drag_stopped() {
                        if let Some(s) = self.current.take() {
                            let tiny_arrow = s.tool == Tool::Arrow && (s.points[1] - s.points[0]).length() < 3.0;
                            if !tiny_arrow {
                                self.strokes.push(s);
                                self.redo.clear();
                                self.dirty = true;
                            }
                        }
                    }
                }
                for s in self.strokes.iter().chain(self.current.iter()) {
                    let width = (s.width() * px_to_pt).max(1.0);
                    let color = s.color();
                    match s.tool {
                        Tool::Arrow if s.points.len() >= 2 => {
                            let (shaft_end, tri) = arrow_parts(s.points[0], s.points[1], s.width());
                            painter.line_segment([to_screen(s.points[0]), to_screen(shaft_end)], EStroke::new(width, color));
                            painter.circle_filled(to_screen(s.points[0]), width / 2.0, color);
                            painter.add(egui::Shape::convex_polygon(
                                tri.iter().map(|p| to_screen(*p)).collect(),
                                color,
                                EStroke::NONE,
                            ));
                        }
                        _ if s.points.len() == 1 => {
                            painter.circle_filled(to_screen(s.points[0]), width / 2.0, color);
                        }
                        _ => {
                            let points: Vec<Pos2> = s.points.iter().map(|p| to_screen(*p)).collect();
                            painter.add(egui::Shape::line(points, EStroke::new(width, color)));
                        }
                    }
                }
                if response.hovered() {
                    ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                }
            });

        if self.confirm_close {
            egui::Modal::new(egui::Id::new("snip-close")).show(ctx, |ui| {
                ui.label(RichText::new(loc::t("Зберегти зміни?", "Save the changes?")).strong().size(15.0));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(loc::t("Зберегти", "Save")).clicked() && self.save() {
                        self.close = true;
                    }
                    if ui.button(loc::t("Не зберігати", "Don't save")).clicked() {
                        self.close = true;
                    }
                    if ui.button(loc::t("Скасувати", "Cancel")).clicked() {
                        self.confirm_close = false;
                    }
                });
            });
        }
    }
}

struct EditorApp {
    proxy: EventLoopProxy<UserEvent>,
    editor: Editor,
    surface: Option<GlowSurface>,
}

impl EditorApp {
    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let editor = &mut self.editor;
        if let Err(err) = surface.run_and_swap(|ctx| editor.ui(ctx)) {
            logutil::error(&format!("snip editor: paint failed: {err}"));
        }
        if self.editor.close {
            event_loop.exit();
        }
    }
}

impl ApplicationHandler<UserEvent> for EditorApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.surface.is_some() {
            return;
        }
        // Fit the shot (1:1 when it fits) in 85 % of the monitor, the toolbar on top.
        let (img_w, img_h) = (self.editor.base.width as f64, self.editor.base.height as f64);
        let (max_w, max_h, scale) = event_loop
            .primary_monitor()
            .map(|m| {
                let s = m.scale_factor();
                (m.size().width as f64 / s * 0.85, m.size().height as f64 / s * 0.85, s)
            })
            .unwrap_or((1600.0, 900.0, 1.0));
        let w = (img_w / scale + 24.0).clamp(1000.0, max_w.max(1000.0));
        let h = (img_h / scale + 24.0 + 52.0).clamp(420.0, max_h.max(420.0));
        let attrs = WindowAttributes::default()
            .with_title(format!(
                "{} — {}",
                loc::t("Знімок екрана", "Screenshot"),
                self.editor.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            ))
            .with_inner_size(LogicalSize::new(w, h))
            .with_min_inner_size(LogicalSize::new(640.0, 360.0));
        match GlowSurface::new(event_loop, attrs, self.proxy.clone()) {
            Ok(surface) => {
                surface.window().request_redraw();
                self.surface = Some(surface);
            }
            Err(err) => {
                logutil::error(&format!("snip editor: window failed: {err}"));
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        if let UserEvent::RequestRedraw(_) = event {
            if let Some(surface) = self.surface.as_ref() {
                surface.window().request_redraw();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::CloseRequested => {
                self.editor.request_close();
                if self.editor.close {
                    event_loop.exit();
                    return;
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw(event_loop);
                return;
            }
            WindowEvent::Resized(size) => {
                if let Some(surface) = self.surface.as_mut() {
                    surface.resize(*size);
                }
            }
            _ => {}
        }
        if let Some(surface) = self.surface.as_mut() {
            let _ = surface.on_window_event(&event);
            surface.window().request_redraw();
        }
    }
}

pub fn run(path: PathBuf) {
    let base = match snip_image::load_png(&path) {
        Ok(img) => img,
        Err(err) => {
            logutil::error(&format!("snip editor: {err}"));
            return;
        }
    };
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            logutil::error(&format!("snip editor: EventLoop build failed: {err}"));
            return;
        }
    };
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);
    logutil::info(&format!("snip editor: open {} {}x{}", path.display(), base.width, base.height));
    let mut app = EditorApp {
        proxy: event_loop.create_proxy(),
        editor: Editor {
            path,
            base,
            texture: None,
            strokes: Vec::new(),
            redo: Vec::new(),
            current: None,
            tool: Tool::Pen,
            color: 0,
            width: 1,
            dirty: false,
            status: String::new(),
            confirm_close: false,
            close: false,
        },
        surface: None,
    };
    if let Err(err) = event_loop.run_app(&mut app) {
        logutil::error(&format!("snip editor: event loop exited: {err}"));
    }
    logutil::info("snip editor: exit");
}

/// Start the editor on `png` in its own process.
pub fn spawn(png: &Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    match std::process::Command::new(exe).arg("--snip-edit").arg(png).spawn() {
        Ok(_) => logutil::info(&format!("snip editor: spawned for {}", png.display())),
        Err(err) => logutil::error(&format!("snip editor: spawn failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(w: u32, h: u32) -> Rgba {
        Rgba { width: w, height: h, px: vec![255; (w * h * 4) as usize] }
    }

    #[test]
    fn pen_stroke_paints_its_line_and_nothing_far_from_it() {
        let mut img = blank(40, 20);
        let stroke = Stroke {
            tool: Tool::Pen,
            color: Color32::from_rgb(255, 0, 0),
            width: 4.0,
            points: vec![Pos2::new(5.0, 10.0), Pos2::new(35.0, 10.0)],
        };
        rasterize(&mut img, &stroke);
        let at = |x: usize, y: usize| &img.px[(y * 40 + x) * 4..(y * 40 + x) * 4 + 4];
        assert_eq!(at(20, 10), &[255, 0, 0, 255]);
        assert_eq!(at(20, 2), &[255, 255, 255, 255]);
    }

    #[test]
    fn arrow_head_covers_the_tip() {
        let mut img = blank(60, 40);
        let stroke = Stroke {
            tool: Tool::Arrow,
            color: Color32::from_rgb(0, 0, 255),
            width: 4.0,
            points: vec![Pos2::new(5.0, 20.0), Pos2::new(55.0, 20.0)],
        };
        rasterize(&mut img, &stroke);
        let at = |x: usize, y: usize| img.px[(y * 60 + x) * 4 + 2];
        // Blue near the tip and across the head's width, not above it.
        assert_eq!(img.px[(20 * 60 + 52) * 4], 0);
        assert_eq!(at(46, 24), 255);
        assert_eq!(img.px[(4 * 60 + 46) * 4], 255);
    }

    #[test]
    fn marker_is_see_through() {
        let mut img = blank(20, 20);
        let stroke = Stroke {
            tool: Tool::Marker,
            color: Color32::from_rgb(0, 0, 0),
            width: 3.0,
            points: vec![Pos2::new(2.0, 10.0), Pos2::new(18.0, 10.0)],
        };
        rasterize(&mut img, &stroke);
        let r = img.px[(10 * 20 + 10) * 4];
        assert!(r > 100 && r < 200, "marker over white: {r}");
    }
}
