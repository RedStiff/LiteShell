//! Start flyout on the DE compositor stack: winit EventLoop + egui_glow.
//! The loop never stops pumping. Hide uses `Window::set_visible(false)` with
//! `ControlFlow::Wait` so `EventLoopProxy` UserEvents still wake the UI.
//! Do not use eframe or `ViewportCommand::Visible(false)` (egui #5229).

use std::collections::HashMap;
use std::ffi::c_void;
use std::num::NonZeroU32;
use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;

use egui::{
    Color32, ColorImage, CornerRadius, Frame, Key, Margin, Sense, TextureHandle, TextureOptions, Vec2,
};
use glow::HasContext as _;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, SetForegroundWindow, SetWindowPos, HWND_TOPMOST, SWP_SHOWWINDOW, SW_SHOWNORMAL,
};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
use winit::window::{Window, WindowAttributes, WindowId, WindowLevel};

use crate::catalog::StartItem;
use crate::hotkey;
use crate::logutil;

const MENU_WIDTH_DIP: f32 = 480.0;
const MENU_HEIGHT_DIP: f32 = 640.0;
const ICON_UI_SIZE: f32 = 28.0;
const DEFAULT_DPI: u32 = 96;

const COLOR_BG: Color32 = Color32::from_rgb(32, 32, 36);
const COLOR_SEARCH: Color32 = Color32::from_rgb(45, 45, 50);
const COLOR_ROW_HOVER: Color32 = Color32::from_rgb(55, 55, 62);
const COLOR_ROW_SELECTED: Color32 = Color32::from_rgb(0, 103, 192);
const COLOR_TEXT: Color32 = Color32::from_rgb(242, 242, 242);
const COLOR_MUTED: Color32 = Color32::from_rgb(160, 160, 168);

#[derive(Clone, Debug)]
pub enum UserEvent {
    ToggleMenu,
    RequestRedraw,
}

enum FlyoutCmd {
    None,
    Hide,
    Launch(StartItem),
}

pub fn run(items: Vec<StartItem>) {
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            logutil::error(&format!("winit EventLoop build failed: {err}"));
            return;
        }
    };
    let proxy = event_loop.create_proxy();
    let wake_proxy = proxy.clone();
    hotkey::start(Arc::new(move || {
        let _ = wake_proxy.send_event(UserEvent::ToggleMenu);
    }));

    logutil::info("entering winit+egui event loop (ControlFlow::Wait, UserEvent toggle)");
    let mut app = ShellApp::new(items, proxy);
    if let Err(err) = event_loop.run_app(&mut app) {
        logutil::error(&format!("winit event loop exited: {err}"));
    }
}

struct ShellApp {
    items: Vec<StartItem>,
    proxy: EventLoopProxy<UserEvent>,
    gl_window: Option<GlutinWindowContext>,
    gl: Option<Arc<glow::Context>>,
    egui_glow: Option<egui_glow::EguiGlow>,
    textures: HashMap<String, TextureHandle>,
    query: String,
    selected: usize,
    visible: bool,
    saw_focus: bool,
    focus_search: bool,
    pending_toggle: bool,
    create_failed: bool,
}

impl ShellApp {
    fn new(items: Vec<StartItem>, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            items,
            proxy,
            gl_window: None,
            gl: None,
            egui_glow: None,
            textures: HashMap::new(),
            query: String::new(),
            selected: 0,
            visible: false,
            saw_focus: false,
            focus_search: true,
            pending_toggle: false,
            create_failed: false,
        }
    }

    fn attach_display(&mut self, event_loop: &ActiveEventLoop) {
        if self.gl_window.is_some() || self.create_failed {
            return;
        }
        let (gl_window, gl) = match create_display(event_loop) {
            Ok(pair) => pair,
            Err(err) => {
                logutil::error(&format!("start flyout window create failed: {err}"));
                self.create_failed = true;
                return;
            }
        };
        gl_window.window().set_visible(false);
        let gl = Arc::new(gl);
        let egui_glow = egui_glow::EguiGlow::new(event_loop, Arc::clone(&gl), None, None, true);
        apply_shell_style(&egui_glow.egui_ctx);

        let event_loop_proxy = self.proxy.clone();
        egui_glow
            .egui_ctx
            .set_request_repaint_callback(move |info| {
                if info.delay.is_zero() {
                    let _ = event_loop_proxy.send_event(UserEvent::RequestRedraw);
                }
            });

        self.gl_window = Some(gl_window);
        self.gl = Some(gl);
        self.egui_glow = Some(egui_glow);
        self.preload_icons();
        match self.hwnd() {
            Some(hwnd) => logutil::info(&format!("ui winit hwnd={:?}", hwnd.0)),
            None => logutil::error("ui winit window has no Win32 HWND"),
        }
    }

    fn preload_icons(&mut self) {
        let Some(egui_glow) = self.egui_glow.as_ref() else {
            return;
        };
        let ctx = egui_glow.egui_ctx.clone();
        for item in &self.items {
            let key = item.lnk_path.to_string_lossy().into_owned();
            if self.textures.contains_key(&key) {
                continue;
            }
            if let Some(texture) = load_icon_texture(&ctx, item) {
                self.textures.insert(key, texture);
            }
        }
    }

    fn hwnd(&self) -> Option<HWND> {
        let window = self.gl_window.as_ref()?.window();
        let handle = window.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win) => Some(HWND(win.hwnd.get() as *mut c_void)),
            _ => None,
        }
    }

    fn toggle(&mut self, event_loop: &ActiveEventLoop) {
        if self.gl_window.is_none() {
            if self.create_failed {
                logutil::error("Win toggle ignored: flyout window was never created");
                return;
            }
            self.pending_toggle = !self.pending_toggle;
            logutil::info("Win toggle queued until winit resumed");
            return;
        }
        if self.visible {
            logutil::info("ui toggle take -> hide");
            self.hide_menu(event_loop);
        } else {
            logutil::info("ui toggle take -> show");
            self.show_menu();
        }
    }

    fn show_menu(&mut self) {
        let Some(gl_window) = self.gl_window.as_ref() else {
            logutil::error("show_menu: no winit window");
            return;
        };
        self.visible = true;
        self.saw_focus = false;
        self.focus_search = true;
        self.query.clear();
        self.selected = 0;

        let window = gl_window.window();
        if let Some((x, y, width, height, scale)) = menu_rect_bottom_left() {
            let _ = window.request_inner_size(PhysicalSize::new(width as u32, height as u32));
            window.set_outer_position(PhysicalPosition::new(x, y));
            window.set_window_level(WindowLevel::AlwaysOnTop);
            window.set_visible(true);
            if let Some(hwnd) = self.hwnd() {
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        x,
                        y,
                        width,
                        height,
                        SWP_SHOWWINDOW,
                    );
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            logutil::info(&format!(
                "ui show menu pos=({x},{y}) size={width}x{height} scale={scale:.2}"
            ));
        } else {
            window.set_visible(true);
            logutil::error("ui show menu: monitor rect failed, using default position");
        }
        window.focus_window();
        window.request_redraw();
    }

    fn hide_menu(&mut self, event_loop: &ActiveEventLoop) {
        self.visible = false;
        self.saw_focus = false;
        if let Some(gl_window) = self.gl_window.as_ref() {
            gl_window.window().set_visible(false);
        }
        event_loop.set_control_flow(ControlFlow::Wait);
        logutil::info("ui hide menu (winit set_visible false, loop still Wait)");
    }

    fn launch(&mut self, item: &StartItem, event_loop: &ActiveEventLoop) {
        let path = wide_null(&item.lnk_path.to_string_lossy());
        let verb = wide_null("open");
        unsafe {
            let _ = ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(path.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
        logutil::info(&format!("launch {}", item.lnk_path.display()));
        self.hide_menu(event_loop);
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        if !self.visible {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }

        let cmd = {
            let Some(egui_glow) = self.egui_glow.as_mut() else {
                return;
            };
            let window = match self.gl_window.as_ref() {
                Some(gl_window) => gl_window.window(),
                None => return,
            };
            let mut cmd = FlyoutCmd::None;
            let items = &self.items;
            let textures = &self.textures;
            let query = &mut self.query;
            let selected = &mut self.selected;
            let focus_search = &mut self.focus_search;
            egui_glow.run(window, |ctx| {
                cmd = paint_flyout(ctx, items, textures, query, selected, focus_search);
            });
            cmd
        };

        if let (Some(gl), Some(gl_window), Some(egui_glow)) = (
            self.gl.as_ref(),
            self.gl_window.as_ref(),
            self.egui_glow.as_mut(),
        ) {
            unsafe {
                gl.clear_color(0.125, 0.125, 0.141, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            egui_glow.paint(gl_window.window());
            if let Err(err) = gl_window.swap_buffers() {
                logutil::error(&format!("swap_buffers failed: {err}"));
            }
        }

        match cmd {
            FlyoutCmd::Hide => self.hide_menu(event_loop),
            FlyoutCmd::Launch(item) => self.launch(&item, event_loop),
            FlyoutCmd::None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

impl ApplicationHandler<UserEvent> for ShellApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::Wait);
        self.attach_display(event_loop);
        if self.pending_toggle {
            self.pending_toggle = false;
            self.toggle(event_loop);
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match &event {
            WindowEvent::CloseRequested => {
                self.hide_menu(event_loop);
                return;
            }
            WindowEvent::Destroyed => {
                logutil::error("flyout window destroyed unexpectedly");
                self.gl_window = None;
                self.egui_glow = None;
                self.gl = None;
                self.visible = false;
                return;
            }
            WindowEvent::Focused(focused) => {
                if *focused {
                    self.saw_focus = true;
                } else if self.saw_focus && self.visible {
                    self.hide_menu(event_loop);
                    return;
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw(event_loop);
                return;
            }
            WindowEvent::Resized(physical_size) => {
                if let Some(gl_window) = self.gl_window.as_mut() {
                    gl_window.resize(*physical_size);
                }
            }
            _ => {}
        }

        let Some(egui_glow) = self.egui_glow.as_mut() else {
            return;
        };
        let Some(gl_window) = self.gl_window.as_ref() else {
            return;
        };
        let response = egui_glow.on_window_event(gl_window.window(), &event);
        if response.repaint && self.visible {
            gl_window.window().request_redraw();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ToggleMenu => self.toggle(event_loop),
            UserEvent::RequestRedraw => {
                if self.visible {
                    if let Some(gl_window) = self.gl_window.as_ref() {
                        gl_window.window().request_redraw();
                    }
                }
            }
        }
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) && self.visible {
            if let Some(gl_window) = self.gl_window.as_ref() {
                gl_window.window().request_redraw();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.visible {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(egui_glow) = self.egui_glow.as_mut() {
            egui_glow.destroy();
        }
        logutil::error("winit event loop exiting");
    }
}

fn paint_flyout(
    ctx: &egui::Context,
    items: &[StartItem],
    textures: &HashMap<String, TextureHandle>,
    query: &mut String,
    selected: &mut usize,
    focus_search: &mut bool,
) -> FlyoutCmd {
    let filtered: Vec<&StartItem> = items
        .iter()
        .filter(|item| crate::catalog::name_matches_query(&item.name, query))
        .collect();
    if *selected >= filtered.len() {
        *selected = filtered.len().saturating_sub(1);
    }

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        return FlyoutCmd::Hide;
    }
    if ctx.input(|i| i.key_pressed(Key::ArrowDown)) && !filtered.is_empty() {
        *selected = (*selected + 1).min(filtered.len() - 1);
    }
    if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
        *selected = selected.saturating_sub(1);
    }
    if ctx.input(|i| i.key_pressed(Key::Enter)) && !filtered.is_empty() {
        let index = (*selected).min(filtered.len() - 1);
        return FlyoutCmd::Launch(filtered[index].clone());
    }

    let mut cmd = FlyoutCmd::None;
    egui::CentralPanel::default()
        .frame(
            Frame::new()
                .fill(COLOR_BG)
                .inner_margin(Margin::same(16))
                .corner_radius(CornerRadius::same(12)),
        )
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
            ui.colored_label(COLOR_MUTED, "LiteShell");
            ui.add_space(4.0);
            Frame::new()
                .fill(COLOR_SEARCH)
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    let search = ui.add(
                        egui::TextEdit::singleline(query)
                            .desired_width(f32::INFINITY)
                            .hint_text("Search apps")
                            .frame(false)
                            .text_color(COLOR_TEXT)
                            .id(egui::Id::new("liteshell-search")),
                    );
                    if *focus_search {
                        search.request_focus();
                        *focus_search = false;
                    }
                });
            ui.add_space(8.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, item) in filtered.iter().enumerate() {
                        let is_selected = index == *selected;
                        let fill = if is_selected {
                            COLOR_ROW_SELECTED
                        } else {
                            Color32::TRANSPARENT
                        };
                        let row = Frame::new()
                            .fill(fill)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let key = item.lnk_path.to_string_lossy().into_owned();
                                    if let Some(tex) = textures.get(&key) {
                                        ui.image((tex.id(), Vec2::splat(ICON_UI_SIZE)));
                                    } else {
                                        ui.allocate_exact_size(
                                            Vec2::splat(ICON_UI_SIZE),
                                            Sense::hover(),
                                        );
                                    }
                                    ui.add_space(8.0);
                                    ui.colored_label(COLOR_TEXT, &item.name);
                                });
                            });
                        let response = row.response.interact(Sense::click());
                        if response.hovered() && !is_selected {
                            ui.painter().rect_filled(
                                response.rect,
                                CornerRadius::same(8),
                                COLOR_ROW_HOVER,
                            );
                        }
                        if response.clicked() {
                            cmd = FlyoutCmd::Launch((*item).clone());
                        }
                    }
                });

            if filtered.is_empty() {
                ui.colored_label(COLOR_MUTED, "No matching shortcuts");
            }
        });
    cmd
}

fn apply_shell_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = COLOR_BG;
    style.visuals.window_fill = COLOR_BG;
    style.visuals.window_corner_radius = CornerRadius::same(12);
    style.visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    style.visuals.widgets.hovered.bg_fill = COLOR_ROW_HOVER;
    style.visuals.selection.bg_fill = COLOR_ROW_SELECTED;
    style.visuals.override_text_color = Some(COLOR_TEXT);
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    ctx.set_style(style);
}

fn load_icon_texture(ctx: &egui::Context, item: &StartItem) -> Option<TextureHandle> {
    let bytes = std::fs::read(&item.icon_path).ok()?;
    let image = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(item.lnk_path.to_string_lossy(), color, TextureOptions::LINEAR))
}

fn menu_rect_bottom_left() -> Option<(i32, i32, i32, i32, f32)> {
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor).ok()?;
        let mut monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                logutil::error("GetMonitorInfoW failed for cursor and primary");
                return None;
            }
        }
        let mut dpi_x = DEFAULT_DPI;
        let mut dpi_y = DEFAULT_DPI;
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let scale = (dpi_x.max(1) as f32) / (DEFAULT_DPI as f32);
        let width = (MENU_WIDTH_DIP * scale).round() as i32;
        let height = (MENU_HEIGHT_DIP * scale).round() as i32;
        if width <= 0 || height <= 0 {
            logutil::error(&format!("menu size invalid {width}x{height} scale={scale}"));
            return None;
        }
        let work = info.rcWork;
        Some((work.left, work.bottom - height, width, height, scale))
    }
}

fn wide_null(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

struct GlutinWindowContext {
    window: Window,
    gl_context: glutin::context::PossiblyCurrentContext,
    gl_display: glutin::display::Display,
    gl_surface: glutin::surface::Surface<glutin::surface::WindowSurface>,
}

impl GlutinWindowContext {
    unsafe fn new(event_loop: &ActiveEventLoop) -> Result<Self, String> {
        use glutin::context::NotCurrentGlContext as _;
        use glutin::display::GetGlDisplay as _;
        use glutin::display::GlDisplay as _;
        use glutin::prelude::GlSurface as _;

        let winit_window_builder = WindowAttributes::default()
            .with_title("LiteShell")
            .with_inner_size(LogicalSize::new(MENU_WIDTH_DIP, MENU_HEIGHT_DIP))
            .with_resizable(false)
            .with_decorations(false)
            .with_visible(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_skip_taskbar(true)
            .with_corner_preference(CornerPreference::Round);

        let config_template_builder = glutin::config::ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(false);

        let (mut window, gl_config) = glutin_winit::DisplayBuilder::new()
            .with_preference(glutin_winit::ApiPreference::FallbackEgl)
            .with_window_attributes(Some(winit_window_builder.clone()))
            .build(event_loop, config_template_builder, |mut configs| {
                configs.next().expect("no matching GL config")
            })
            .map_err(|err| format!("glutin DisplayBuilder: {err}"))?;

        let gl_display = gl_config.display();
        let raw_window_handle = window.as_ref().and_then(|win| {
            win.window_handle()
                .ok()
                .map(|handle| handle.as_raw())
        });
        let context_attributes =
            glutin::context::ContextAttributesBuilder::new().build(raw_window_handle);
        let fallback_context_attributes = glutin::context::ContextAttributesBuilder::new()
            .with_context_api(glutin::context::ContextApi::Gles(None))
            .build(raw_window_handle);
        let not_current_gl_context = unsafe {
            gl_display
                .create_context(&gl_config, &context_attributes)
                .or_else(|_| {
                    gl_config
                        .display()
                        .create_context(&gl_config, &fallback_context_attributes)
                })
                .map_err(|err| format!("create GL context: {err}"))?
        };

        let window = match window.take() {
            Some(window) => window,
            None => glutin_winit::finalize_window(event_loop, winit_window_builder, &gl_config)
                .map_err(|err| format!("finalize_window: {err}"))?,
        };
        let (width, height): (u32, u32) = window.inner_size().into();
        let width = NonZeroU32::new(width).unwrap_or(NonZeroU32::MIN);
        let height = NonZeroU32::new(height).unwrap_or(NonZeroU32::MIN);
        let surface_attributes =
            glutin::surface::SurfaceAttributesBuilder::<glutin::surface::WindowSurface>::new()
                .build(
                    window
                        .window_handle()
                        .map_err(|err| format!("window_handle: {err}"))?
                        .as_raw(),
                    width,
                    height,
                );
        let gl_surface = unsafe {
            gl_display
                .create_window_surface(&gl_config, &surface_attributes)
                .map_err(|err| format!("create_window_surface: {err}"))?
        };
        let gl_context = not_current_gl_context
            .make_current(&gl_surface)
            .map_err(|err| format!("make_current: {err}"))?;
        let _ = gl_surface.set_swap_interval(
            &gl_context,
            glutin::surface::SwapInterval::Wait(NonZeroU32::MIN),
        );

        Ok(Self {
            window,
            gl_context,
            gl_display,
            gl_surface,
        })
    }

    fn window(&self) -> &Window {
        &self.window
    }

    fn resize(&self, physical_size: PhysicalSize<u32>) {
        let Some(width) = NonZeroU32::new(physical_size.width) else {
            return;
        };
        let Some(height) = NonZeroU32::new(physical_size.height) else {
            return;
        };
        use glutin::surface::GlSurface as _;
        self.gl_surface.resize(&self.gl_context, width, height);
    }

    fn swap_buffers(&self) -> glutin::error::Result<()> {
        use glutin::surface::GlSurface as _;
        self.gl_surface.swap_buffers(&self.gl_context)
    }

    fn get_proc_address(&self, addr: &std::ffi::CStr) -> *const c_void {
        use glutin::display::GlDisplay as _;
        self.gl_display.get_proc_address(addr)
    }
}

fn create_display(
    event_loop: &ActiveEventLoop,
) -> Result<(GlutinWindowContext, glow::Context), String> {
    let glutin_window = unsafe { GlutinWindowContext::new(event_loop)? };
    let gl = unsafe {
        glow::Context::from_loader_function(|symbol| {
            let Ok(cstr) = std::ffi::CString::new(symbol) else {
                return std::ptr::null();
            };
            glutin_window.get_proc_address(&cstr)
        })
    };
    Ok((glutin_window, gl))
}
