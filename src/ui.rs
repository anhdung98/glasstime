//! The settings window. The wallpaper itself is the live preview; this window adds a small
//! draggable copy of it and a gallery of ready-made thumbnails.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame as Card, Layout as Dir, Margin, RichText,
    Sense, Stroke, StrokeKind, TextureId, Ui, Vec2, pos2, vec2,
};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::app::pace;
use crate::config::*;
use crate::gpu::{Frame, Gpu, Output, Ready, Stage};
use crate::surface::{Surface, Watch};

const ACCENT: Color32 = Color32::from_rgb(94, 170, 255);
/// All styles side by side, made with `glasstime render --gallery`.
const GALLERY: &[u8] = include_bytes!("../assets/gallery.webp");
pub const GALLERY_COLUMNS: usize = 4;
/// The preview is only a preview; the wallpaper itself runs at full speed.
const PREVIEW_FPS: f64 = 30.0;
/// Mouse movements alone must not redraw more often than this.
const MAX_FPS: f64 = 60.0;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Style,
    Clock,
    Look,
    Background,
    System,
}

pub enum Action {
    PickFile,
    PickFolder,
    PickFont,
    NextPicture,
    OpenConfig,
    Autostart(bool),
    Quit,
}

struct Offscreen {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: TextureId,
    output: Output,
}

pub struct Settings {
    pub window: Arc<Window>,
    surface: Surface,
    ctx: egui::Context,
    input: egui_winit::State,
    painter: egui_wgpu::Renderer,
    tab: Tab,
    preview: Option<Offscreen>,
    gallery: Option<egui::TextureHandle>,
    pub next: f64,
    drawn: f64,
    /// Windows are created hidden and shown once the first frame is ready.
    shown: bool,
    minimized: bool,
    frames: usize,
    capture: Option<PathBuf>,
}

/// What the rest of the app lends to the settings window for one frame.
pub struct Scene<'a> {
    pub stage: &'a Stage,
    pub screen: [u32; 2],
    pub wall_clock: NaiveDateTime,
    pub now: f64,
    pub caption: &'a Result<String, String>,
    /// The system wallpaper cannot be read and shows through the window instead.
    pub shows_through: bool,
}

impl Settings {
    pub fn new(event_loop: &ActiveEventLoop, gpu: &Gpu) -> Result<Self> {
        let attributes = Window::default_attributes()
            .with_title("Glasstime")
            .with_inner_size(winit::dpi::LogicalSize::new(1040.0, 780.0))
            .with_min_inner_size(winit::dpi::LogicalSize::new(820.0, 600.0))
            .with_window_icon(window_icon())
            .with_visible(false);
        let window = Arc::new(event_loop.create_window(attributes)?);
        let surface = Surface::new(gpu, window.clone(), false)?;
        let ctx = egui::Context::default();
        style(&ctx);
        let input = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        let painter =
            egui_wgpu::Renderer::new(&gpu.device, surface.config.format, Default::default());
        Ok(Self {
            window,
            surface,
            ctx,
            input,
            painter,
            tab: Tab::Style,
            preview: None,
            gallery: None,
            next: 0.0,
            drawn: 0.0,
            shown: false,
            minimized: false,
            frames: 0,
            capture: None,
        })
    }

    /// Returns false when the window should close.
    pub fn on_event(&mut self, gpu: &Gpu, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::CloseRequested => return false,
            WindowEvent::Resized(size) => {
                self.minimized = size.width == 0 || size.height == 0;
                self.surface.resize(gpu, [size.width, size.height]);
            }
            WindowEvent::Occluded(hidden) => self.minimized = *hidden,
            _ => {}
        }
        let _ = self.input.on_window_event(&self.window, event);
        self.redraw_soon();
        true
    }

    /// Reacts to something new instead of waiting for the next animation frame.
    pub fn redraw_soon(&mut self) {
        self.next = self.next.min(self.drawn + 1.0 / MAX_FPS);
    }

    fn offscreen(&mut self, gpu: &Gpu, size: [u32; 2]) -> Offscreen {
        // The same format as the wallpaper, so that both share one pipeline.
        let texture = gpu.offscreen(size, self.surface.config.format);
        let view = texture.create_view(&Default::default());
        let id = self.painter.register_native_texture(&gpu.device, &view, wgpu::FilterMode::Linear);
        Offscreen { texture, view, id, output: gpu.output() }
    }

    pub fn draw(&mut self, gpu: &mut Gpu, cfg: &mut Config, scene: &Scene) -> Result<Vec<Action>> {
        self.drawn = scene.now;
        if self.minimized {
            self.next = scene.now + 0.5;
            return Ok(Vec::new());
        }
        let scale = self.window.scale_factor() as f32;
        let width = (620.0 * scale) as u32;
        let height = (width as f32 * scene.screen[1] as f32 / scene.screen[0] as f32) as u32;
        let size = [width, height.clamp(16, width * 2)];
        let stale = |p: &Offscreen| p.texture.width() != size[0] || p.texture.height() != size[1];
        if self.preview.as_ref().is_none_or(stale) {
            if let Some(old) = self.preview.take() {
                self.painter.free_texture(&old.id);
            }
            self.preview = Some(self.offscreen(gpu, size));
        }
        if self.tab == Tab::Style && self.gallery.is_none() {
            self.gallery = Some(load_gallery(&self.ctx)?);
        }

        let mut watch = Watch::start();
        let mut actions = Vec::new();
        let input = self.input.take_egui_input(&self.window);
        let (tab, preview) = (&mut self.tab, self.preview.as_ref().map(|p| p.id));
        let gallery = self.gallery.as_ref();
        let output = self.ctx.clone().run_ui(input, |ui| {
            layout(ui, cfg, tab, preview, gallery, size, scene, &mut actions);
        });
        self.input.handle_platform_output(&self.window, output.platform_output);
        // Sleep until egui, the clock in the preview or an event needs another frame.
        let delay = output.viewport_output.values().map(|v| v.repaint_delay).min();
        self.next = scene.now + delay.map_or(f64::INFINITY, |d| d.as_secs_f64());

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        if let Some(preview) = &mut self.preview
            && gpu.prepare(self.surface.config.format, &mut preview.output, cfg) != Ready::Nothing
        {
            if cfg.background.source == Source::Animated {
                gpu.draw_effect(&mut encoder, &cfg.background, scene.now);
            }
            let mut frame = Frame {
                cfg,
                stage: &mut scene.stage.clone(),
                size,
                wall_clock: scene.wall_clock,
                now: scene.now,
                transparent: false,
            };
            let format = self.surface.config.format;
            let moving =
                gpu.draw(&mut encoder, &preview.view, format, &mut preview.output, &mut frame);
            let pace = pace(cfg, scene.wall_clock, moving, PREVIEW_FPS);
            self.next = self.next.min(scene.now + pace.step.min(pace.tick));
        }

        watch.step("settings layout and preview");
        let jobs = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        for (id, delta) in &output.textures_delta.set {
            self.painter.update_texture(&gpu.device, &gpu.queue, *id, delta);
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: self.surface.size(),
            pixels_per_point: output.pixels_per_point,
        };
        let extra =
            self.painter.update_buffers(&gpu.device, &gpu.queue, &mut encoder, &jobs, &screen);
        let mut paint = |view: &wgpu::TextureView| {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("settings"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.painter.render(&mut pass, &jobs, &screen);
        };
        if let Some(path) = self.capture.take() {
            let [width, height] = self.surface.size();
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("capture"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.surface.config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            paint(&texture.create_view(&Default::default()));
            gpu.queue.submit(extra);
            let mut image = gpu.read_back(encoder, &texture)?;
            if self.surface.config.format == wgpu::TextureFormat::Bgra8Unorm {
                image.pixels_mut().for_each(|p| p.0.swap(0, 2));
            }
            image.save(path)?;
        } else {
            watch.step("settings upload");
            let target = self.surface.acquire(gpu);
            watch.step("settings acquire");
            if let Some(target) = &target {
                paint(&target.texture.create_view(&Default::default()));
            }
            gpu.queue.submit(extra.into_iter().chain([encoder.finish()]));
            watch.step("settings submit");
            if let Some(target) = target {
                target.present();
            }
            watch.step("settings present");
            // Input still redraws at once; only the animation slows down.
            self.next += self.surface.rest();
        }
        for id in &output.textures_delta.free {
            self.painter.free_texture(id);
        }
        if !self.shown {
            self.shown = true;
            self.window.set_visible(true);
            self.window.focus_window();
        }
        Ok(actions)
    }
}

impl Settings {
    /// Steps through the tabs, saving each one. Returns true when done.
    pub fn capture(
        &mut self,
        gpu: &mut Gpu,
        cfg: &mut Config,
        scene: &Scene,
        folder: &std::path::Path,
    ) -> Result<bool> {
        const TABS: [(Tab, &str); 5] = [
            (Tab::Style, "style"),
            (Tab::Clock, "clock"),
            (Tab::Look, "look"),
            (Tab::Background, "background"),
            (Tab::System, "system"),
        ];
        // Loading the wallpaper and building the first pipelines takes a moment.
        const WARM_UP: usize = 90;
        const PER_TAB: usize = 8;
        let step = self.frames.saturating_sub(WARM_UP);
        self.frames += 1;
        let Some((tab, name)) = TABS.get(step / PER_TAB) else { return Ok(true) };
        self.tab = *tab;
        if step % PER_TAB == PER_TAB - 1 {
            std::fs::create_dir_all(folder)?;
            self.capture = Some(folder.join(format!("settings-{name}.png")));
        }
        self.draw(gpu, cfg, scene)?;
        Ok(false)
    }
}

fn load_gallery(ctx: &egui::Context) -> Result<egui::TextureHandle> {
    let image = image::load_from_memory(GALLERY)?.into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Ok(ctx.load_texture("gallery", image, egui::TextureOptions::LINEAR))
}

pub fn window_icon() -> Option<winit::window::Icon> {
    let image =
        image::load_from_memory(include_bytes!("../assets/icon-256.png")).ok()?.into_rgba8();
    let (w, h) = image.dimensions();
    winit::window::Icon::from_rgba(image.into_raw(), w, h).ok()
}

fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // Inter covers Vietnamese, which the default egui font does not.
    let inter = egui::FontData::from_static(crate::font::inter_bytes());
    fonts.font_data.insert("inter".into(), inter.into());
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "inter".into());
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(10.0, 10.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.slider_width = 260.0;
        s.spacing.interact_size.y = 28.0;
        for font in s.text_styles.values_mut() {
            font.size += 1.0;
        }
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_rgb(18, 19, 24);
        v.window_fill = Color32::from_rgb(28, 30, 37);
        v.extreme_bg_color = Color32::from_rgb(10, 11, 14);
        v.selection.bg_fill = Color32::from_rgb(42, 98, 170);
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.slider_trailing_fill = true;
        let radius = CornerRadius::same(8);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = radius;
        }
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(40, 43, 53);
        v.widgets.inactive.bg_fill = Color32::from_rgb(52, 56, 68);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(54, 58, 71);
        v.widgets.inactive.fg_stroke.color = Color32::from_gray(225);
        v.widgets.noninteractive.fg_stroke.color = Color32::from_gray(205);
    });
}

#[allow(clippy::too_many_arguments)]
fn layout(
    ui: &mut Ui,
    cfg: &mut Config,
    tab: &mut Tab,
    preview: Option<TextureId>,
    gallery: Option<&egui::TextureHandle>,
    preview_size: [u32; 2],
    scene: &Scene,
    actions: &mut Vec<Action>,
) {
    let lang = cfg.system.language;
    let t = |en: &'static str, vi: &'static str| if lang == Lang::Vi { vi } else { en };
    let side =
        Card::new().fill(Color32::from_rgb(24, 26, 32)).inner_margin(Margin::symmetric(14, 18));
    egui::Panel::left("tabs").exact_size(190.0).resizable(false).frame(side).show(ui, |ui| {
        ui.label(RichText::new("Glasstime").size(22.0).strong().color(Color32::WHITE));
        ui.add_space(10.0);
        for (value, label) in [
            (Tab::Style, t("Style", "Kiểu")),
            (Tab::Clock, t("Clock & date", "Đồng hồ & ngày")),
            (Tab::Look, t("Colours & glass", "Màu & kính")),
            (Tab::Background, t("Background", "Hình nền")),
            (Tab::System, t("System", "Hệ thống")),
        ] {
            if nav_button(ui, *tab == value, label) {
                *tab = value;
            }
        }
        ui.with_layout(Dir::bottom_up(Align::Min), |ui| {
            if ui.button(t("Quit Glasstime", "Thoát Glasstime")).clicked() {
                actions.push(Action::Quit);
            }
            ui.label(
                RichText::new(t(
                    "Closing this window keeps the clock running.",
                    "Đóng cửa sổ này thì đồng hồ vẫn chạy.",
                ))
                .small()
                .weak(),
            );
        });
    });
    let frame = Card::new().fill(ui.visuals().panel_fill).inner_margin(Margin::symmetric(22, 18));
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        if let Some(id) = preview {
            show_preview(ui, cfg, id, preview_size, t);
        }
        ui.add_space(2.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match tab {
            Tab::Style => style_tab(ui, cfg, gallery, lang),
            Tab::Clock => clock_tab(ui, cfg, lang, actions),
            Tab::Look => look_tab(ui, cfg, lang),
            Tab::Background => background_tab(ui, cfg, lang, scene, actions),
            Tab::System => system_tab(ui, cfg, lang, actions),
        });
    });
}

fn nav_button(ui: &mut Ui, selected: bool, label: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
    let fill = match (selected, response.hovered()) {
        (true, _) => Color32::from_rgb(42, 98, 170),
        (false, true) => Color32::from_rgb(40, 43, 53),
        _ => Color32::TRANSPARENT,
    };
    ui.painter().rect_filled(rect, 9.0, fill);
    let color = if selected { Color32::WHITE } else { Color32::from_gray(200) };
    let at = rect.left_center() + vec2(12.0, 0.0);
    ui.painter().text(at, Align2::LEFT_CENTER, label, FontId::proportional(15.0), color);
    response.clicked()
}

fn show_preview(
    ui: &mut Ui,
    cfg: &mut Config,
    id: TextureId,
    size: [u32; 2],
    t: impl Fn(&'static str, &'static str) -> &'static str,
) {
    let aspect = size[0] as f32 / size[1] as f32;
    let height = (ui.available_height() * 0.42).clamp(180.0, 330.0);
    let shown = vec2(height * aspect, height);
    ui.vertical_centered(|ui| {
        let image = egui::Image::new((id, shown)).corner_radius(12.0).sense(Sense::drag());
        let response = ui.add(image).on_hover_cursor(egui::CursorIcon::Grab);
        if response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let delta = response.drag_delta() / shown;
            cfg.clock.x = (cfg.clock.x + delta.x).clamp(0.0, 1.0);
            cfg.clock.y = (cfg.clock.y + delta.y).clamp(0.0, 1.0);
        }
        if response.drag_stopped() {
            // Settle on the centre lines when released close to them.
            for v in [&mut cfg.clock.x, &mut cfg.clock.y] {
                if (*v - 0.5).abs() < 0.015 {
                    *v = 0.5;
                }
            }
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                cfg.clock.size = (cfg.clock.size * (scroll * 0.003).exp()).clamp(0.02, 0.9);
            }
        }
        ui.painter().rect_stroke(
            response.rect,
            12.0,
            Stroke::new(1.0, Color32::from_white_alpha(28)),
            StrokeKind::Inside,
        );
        ui.label(
            RichText::new(t(
                "Drag to move the clock, scroll to resize it",
                "Kéo để di chuyển đồng hồ, cuộn để đổi kích thước",
            ))
            .small()
            .weak(),
        );
    });
}

// ---------------------------------------------------------------- building blocks

fn section(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    ui.label(RichText::new(title).strong().size(15.0).color(Color32::WHITE));
    Card::new()
        .fill(Color32::from_rgb(26, 28, 35))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui);
        });
}

fn row<R>(ui: &mut Ui, label: &str, body: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(170.0, 28.0), Sense::hover());
        let color = ui.visuals().text_color();
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, label, font, color);
        body(ui)
    })
    .inner
}

fn percent(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>) {
    row(ui, label, |ui| {
        ui.add(
            egui::Slider::new(value, range)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                .custom_parser(|s| {
                    Some(s.trim_end_matches('%').trim().parse::<f64>().ok()? / 100.0)
                }),
        )
    });
}

/// A wrapped row of mutually exclusive buttons.
fn pick<T: Copy + PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    all: &[T],
    label: impl Fn(T) -> &'static str,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        for &item in all {
            let selected = *value == item;
            let text = RichText::new(label(item));
            let button =
                egui::Button::new(if selected { text.color(Color32::WHITE) } else { text }).fill(
                    if selected {
                        Color32::from_rgb(42, 98, 170)
                    } else {
                        Color32::from_rgb(40, 43, 53)
                    },
                );
            if ui.add(button).clicked() {
                *value = item;
            }
        }
    });
}

fn combo<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    value: &mut T,
    all: &[T],
    label: impl Fn(T) -> &'static str,
) {
    egui::ComboBox::from_id_salt(id).width(230.0).selected_text(label(*value)).show_ui(ui, |ui| {
        for &item in all {
            ui.selectable_value(value, item, label(item));
        }
    });
}

// ---------------------------------------------------------------- tabs

fn style_tab(ui: &mut Ui, cfg: &mut Config, gallery: Option<&egui::TextureHandle>, lang: Lang) {
    let gap = 12.0;
    let columns = (ui.available_width() / 235.0).floor().max(2.0);
    let width = (ui.available_width() - gap * (columns - 1.0) - 4.0) / columns;
    let size = vec2(width, width * 9.0 / 16.0);
    egui::Grid::new("styles").spacing(Vec2::splat(gap)).show(ui, |ui| {
        for (i, &style) in Style::ALL.iter().enumerate() {
            let (rect, response) = ui.allocate_exact_size(size + vec2(0.0, 28.0), Sense::click());
            let picture = egui::Rect::from_min_size(rect.min, size);
            let selected = cfg.clock.style == style;
            if let Some(gallery) = gallery {
                let rows = Style::ALL.len().div_ceil(GALLERY_COLUMNS);
                let cell = vec2(1.0 / GALLERY_COLUMNS as f32, 1.0 / rows as f32);
                let at = vec2((i % GALLERY_COLUMNS) as f32, (i / GALLERY_COLUMNS) as f32) * cell;
                let uv = egui::Rect::from_min_size(at.to_pos2(), cell);
                egui::Image::new((gallery.id(), size))
                    .uv(uv)
                    .corner_radius(10.0)
                    .paint_at(ui, picture);
            }
            let stroke = match (selected, response.hovered()) {
                (true, _) => Stroke::new(2.5, ACCENT),
                (false, true) => Stroke::new(1.5, Color32::from_white_alpha(120)),
                _ => Stroke::new(1.0, Color32::from_white_alpha(24)),
            };
            ui.painter().rect_stroke(picture, 10.0, stroke, StrokeKind::Inside);
            ui.painter().text(
                pos2(rect.left() + 4.0, rect.bottom() - 12.0),
                Align2::LEFT_CENTER,
                style.label(lang),
                FontId::proportional(14.0),
                if selected { Color32::WHITE } else { Color32::from_gray(190) },
            );
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                style.apply_preset(&mut cfg.clock);
            }
            if (i + 1) % columns as usize == 0 {
                ui.end_row();
            }
        }
    });
}

fn clock_tab(ui: &mut Ui, cfg: &mut Config, lang: Lang, actions: &mut Vec<Action>) {
    let t = |en: &'static str, vi: &'static str| if lang == Lang::Vi { vi } else { en };
    let c = &mut cfg.clock;
    section(ui, t("Time", "Thời gian"), |ui| {
        row(ui, t("Show", "Hiển thị"), |ui| {
            pick(ui, &mut c.precision, Precision::ALL, |p| p.label(lang))
        });
        row(ui, t("Format", "Định dạng"), |ui| {
            pick(ui, &mut c.hour24, &[true, false], |h| if h { "24h" } else { "12h" });
            ui.checkbox(&mut c.leading_zero, t("Leading zero", "Số 0 ở đầu"));
            if !c.hour24 {
                ui.checkbox(&mut c.show_ampm, "AM/PM");
            }
        });
        row(ui, t("Layout", "Bố cục"), |ui| {
            pick(ui, &mut c.layout, Layout::ALL, |l| l.label(lang));
            ui.checkbox(&mut c.blink_colon, t("Pulsing colon", "Nhịp dấu hai chấm"));
        });
    });
    section(ui, t("Size & position", "Kích thước & vị trí"), |ui| {
        percent(ui, t("Size", "Kích thước"), &mut c.size, 0.02..=0.9);
        percent(ui, t("Horizontal", "Ngang"), &mut c.x, 0.0..=1.0);
        percent(ui, t("Vertical", "Dọc"), &mut c.y, 0.0..=1.0);
        row(ui, t("Snap to", "Căn nhanh"), |ui| {
            egui::Grid::new("anchors").spacing(Vec2::splat(4.0)).show(ui, |ui| {
                for (j, y) in [0.0, 0.5, 1.0].into_iter().enumerate() {
                    for (i, x) in [0.0, 0.5, 1.0].into_iter().enumerate() {
                        let at = [0.06 + x * 0.88, 0.08 + y * 0.84];
                        let near = (c.x - at[0]).abs() < 0.01 && (c.y - at[1]).abs() < 0.01;
                        let (rect, r) = ui.allocate_exact_size(vec2(34.0, 22.0), Sense::click());
                        let fill = match (near, r.hovered()) {
                            (true, _) => ACCENT,
                            (_, true) => Color32::from_rgb(70, 75, 92),
                            _ => Color32::from_rgb(44, 47, 58),
                        };
                        ui.painter().rect_filled(rect, 5.0, fill);
                        let dot =
                            rect.center() + vec2((i as f32 - 1.0) * 9.0, (j as f32 - 1.0) * 5.0);
                        ui.painter().circle_filled(dot, 2.2, Color32::from_white_alpha(200));
                        if r.clicked() {
                            (c.x, c.y) = (at[0], at[1]);
                        }
                    }
                    ui.end_row();
                }
            });
        });
        if c.precision.has_seconds() {
            percent(ui, t("Seconds size", "Cỡ giây"), &mut c.seconds_scale, 0.25..=1.0);
        }
        if c.precision.decimals() > 0 {
            percent(ui, t("Milliseconds size", "Cỡ mili giây"), &mut c.decimals_scale, 0.25..=1.0);
        }
    });
    section(ui, t("Typeface & motion", "Kiểu chữ & chuyển động"), |ui| {
        row(ui, t("Font", "Phông chữ"), |ui| {
            let before = c.font;
            combo(ui, "font", &mut c.font, FontChoice::ALL, |f| f.label(lang));
            let chosen = c.font == FontChoice::Custom;
            if chosen
                && (before != FontChoice::Custom && c.custom_font.is_none()
                    || ui.button(t("Choose…", "Chọn…")).clicked())
            {
                actions.push(Action::PickFont);
            }
            if let Some(name) =
                c.custom_font.as_ref().filter(|_| chosen).and_then(|p| p.file_name())
            {
                ui.label(RichText::new(name.to_string_lossy()).weak());
            }
        });
        row(ui, t("Weight", "Độ đậm"), |ui| {
            ui.add(egui::Slider::new(&mut c.weight, 100.0..=900.0).step_by(10.0))
        });
        percent(ui, t("Letter spacing", "Giãn chữ"), &mut c.spacing, -0.15..=0.5);
        row(ui, t("Digit animation", "Hiệu ứng số"), |ui| {
            pick(ui, &mut c.transition, Transition::ALL, |x| x.label(lang))
        });
        row(ui, t("Duration", "Thời lượng"), |ui| {
            ui.add(
                egui::Slider::new(&mut c.transition_ms, 100.0..=900.0).step_by(10.0).suffix(" ms"),
            )
        });
    });
    let d = &mut cfg.date;
    section(ui, t("Date", "Ngày"), |ui| {
        ui.checkbox(&mut d.show, t("Show the date", "Hiện ngày"));
        if d.show {
            row(ui, t("Format", "Định dạng"), |ui| {
                pick(ui, &mut d.format, DateFormat::ALL, |f| f.label(lang))
            });
            row(ui, t("Language", "Ngôn ngữ"), |ui| {
                pick(ui, &mut d.language, Lang::ALL, |l| l.label(lang))
            });
            percent(ui, t("Size", "Kích thước"), &mut d.size, 0.06..=0.5);
            row(ui, t("Position", "Vị trí"), |ui| {
                pick(ui, &mut d.above, &[true, false], |a| {
                    if a { t("Above", "Phía trên") } else { t("Below", "Phía dưới") }
                })
            });
        }
    });
}

fn look_tab(ui: &mut Ui, cfg: &mut Config, lang: Lang) {
    let t = |en: &'static str, vi: &'static str| if lang == Lang::Vi { vi } else { en };
    let l = &mut cfg.look;
    section(ui, t("Colours", "Màu sắc"), |ui| {
        row(ui, t("Text", "Chữ"), |ui| {
            ui.checkbox(&mut l.auto_color, t("Match the picture", "Theo hình nền"));
            if !l.auto_color {
                ui.color_edit_button_rgb(&mut l.color);
            }
        });
        row(ui, t("Accent", "Màu nhấn"), |ui| {
            ui.checkbox(&mut l.auto_accent, t("Match the picture", "Theo hình nền"));
            if !l.auto_accent {
                ui.color_edit_button_rgb(&mut l.accent);
            }
        });
        percent(ui, t("Opacity", "Độ đục"), &mut l.opacity, 0.05..=1.0);
        percent(ui, t("Shadow", "Đổ bóng"), &mut l.shadow, 0.0..=1.0);
        percent(ui, t("Glow", "Phát sáng"), &mut l.glow, 0.0..=1.5);
    });
    let g = &mut cfg.glass;
    section(ui, "Liquid Glass", |ui| {
        row(ui, t("Presets", "Mẫu"), |ui| {
            let base = Glass { shimmer: g.shimmer, ..Glass::default() };
            let presets = [
                (t("Regular", "Thường"), base.clone()),
                (
                    t("Crystal", "Pha lê"),
                    Glass {
                        refraction: 1.7,
                        bevel: 0.16,
                        dispersion: 0.9,
                        frost: 0.0,
                        tint: 0.03,
                        shine: 1.4,
                        ..base.clone()
                    },
                ),
                (
                    t("Frosted", "Mờ sương"),
                    Glass {
                        refraction: 0.8,
                        frost: 0.6,
                        tint: 0.26,
                        dispersion: 0.1,
                        ..base.clone()
                    },
                ),
                (
                    t("Droplet", "Giọt nước"),
                    Glass {
                        refraction: 1.4,
                        bevel: 0.22,
                        gooey: 0.18,
                        frost: 0.0,
                        tint: 0.05,
                        ..base
                    },
                ),
            ];
            for (name, preset) in presets {
                if ui.selectable_label(*g == preset, name).clicked() {
                    *g = preset;
                }
            }
        });
        percent(ui, t("Refraction", "Khúc xạ"), &mut g.refraction, 0.0..=2.5);
        row(ui, t("Edge roundness", "Độ bo mép"), |ui| {
            ui.add(egui::Slider::new(&mut g.bevel, 0.02..=0.25).show_value(false))
        });
        percent(ui, t("Colour fringes", "Tán sắc"), &mut g.dispersion, 0.0..=1.0);
        percent(ui, t("Frost", "Mờ sương"), &mut g.frost, 0.0..=1.0);
        percent(ui, t("Tint", "Phủ màu"), &mut g.tint, 0.0..=0.8);
        percent(ui, t("Highlights", "Viền sáng"), &mut g.shine, 0.0..=2.0);
        row(ui, t("Digits merge", "Độ dính số"), |ui| {
            ui.add(egui::Slider::new(&mut g.gooey, 0.0..=0.2).show_value(false))
        });
        percent(ui, t("Moving light", "Ánh sáng di chuyển"), &mut g.shimmer, 0.0..=2.0);
    });
}

fn background_tab(
    ui: &mut Ui,
    cfg: &mut Config,
    lang: Lang,
    scene: &Scene,
    actions: &mut Vec<Action>,
) {
    let t = |en: &'static str, vi: &'static str| if lang == Lang::Vi { vi } else { en };
    let b = &mut cfg.background;
    section(ui, t("Picture", "Hình ảnh"), |ui| {
        pick(ui, &mut b.source, Source::ALL, |s| s.label(lang));
        let path_row = |ui: &mut Ui, path: &Option<PathBuf>| {
            if let Some(path) = path {
                ui.add(egui::Label::new(RichText::new(path.to_string_lossy()).weak()).truncate());
            }
        };
        match b.source {
            Source::System => {
                ui.label(
                    RichText::new(t(
                        "The clock sits on top of whatever the system shows, including Windows Spotlight and the Bing Wallpaper app.",
                        "Đồng hồ nằm trên hình nền máy đang dùng, kể cả Windows Spotlight và ứng dụng Bing Wallpaper.",
                    ))
                    .weak(),
                );
                if scene.shows_through {
                    ui.colored_label(
                        Color32::from_rgb(255, 205, 120),
                        t(
                            "macOS does not share this wallpaper with apps, so glass cannot bend it. Pick any other source to see the full effect.",
                            "macOS không cho ứng dụng đọc hình nền này nên kính không khúc xạ được. Hãy chọn nguồn khác để thấy trọn hiệu ứng.",
                        ),
                    );
                }
            }
            Source::File => {
                row(ui, t("File", "Tệp"), |ui| {
                    if ui.button(t("Choose…", "Chọn…")).clicked() {
                        actions.push(Action::PickFile);
                    }
                    path_row(ui, &b.file);
                });
            }
            Source::Folder => {
                row(ui, t("Folder", "Thư mục"), |ui| {
                    if ui.button(t("Choose…", "Chọn…")).clicked() {
                        actions.push(Action::PickFolder);
                    }
                    path_row(ui, &b.folder);
                });
                row(ui, t("Change every", "Đổi mỗi"), |ui| {
                    ui.add(
                        egui::Slider::new(&mut b.slideshow_minutes, 1..=1440)
                            .logarithmic(true)
                            .suffix(t(" min", " phút")),
                    );
                    ui.checkbox(&mut b.shuffle, t("Shuffle", "Ngẫu nhiên"));
                });
            }
            Source::Bing | Source::Spotlight => {
                row(ui, t("Region", "Khu vực"), |ui| {
                    let markets = [
                        "en-US", "en-GB", "vi-VN", "ja-JP", "zh-CN", "de-DE", "fr-FR", "es-ES",
                        "pt-BR", "en-AU", "en-IN",
                    ];
                    egui::ComboBox::from_id_salt("market").selected_text(b.market.clone()).show_ui(
                        ui,
                        |ui| {
                            for m in markets {
                                ui.selectable_value(&mut b.market, m.to_owned(), m);
                            }
                        },
                    );
                });
            }
            Source::Animated => {
                row(ui, t("Effect", "Hiệu ứng"), |ui| {
                    pick(ui, &mut b.effect, Effect::ALL, |e| e.label(lang))
                });
                row(ui, t("Palette", "Bảng màu"), |ui| {
                    for &p in Palette::ALL {
                        let (rect, r) = ui.allocate_exact_size(vec2(52.0, 28.0), Sense::click());
                        for (i, c) in p.colors().into_iter().enumerate() {
                            let [r, g, b] = c.map(|v| (v * 255.0) as u8);
                            let x = rect.left() + i as f32 * 13.0;
                            let radius = match i {
                                0 => CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 },
                                3 => CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 },
                                _ => CornerRadius::ZERO,
                            };
                            let part =
                                egui::Rect::from_min_size(pos2(x, rect.top()), vec2(13.0, 28.0));
                            ui.painter().rect_filled(part, radius, Color32::from_rgb(r, g, b));
                        }
                        if b.palette == p || r.hovered() {
                            let color = if b.palette == p { ACCENT } else { Color32::GRAY };
                            ui.painter().rect_stroke(
                                rect.expand(2.0),
                                8.0,
                                Stroke::new(2.0, color),
                                StrokeKind::Outside,
                            );
                        }
                        if r.on_hover_text(p.label(lang)).clicked() {
                            b.palette = p;
                        }
                    }
                });
                percent(ui, t("Speed", "Tốc độ"), &mut b.speed, 0.0..=3.0);
            }
            Source::Solid => {
                row(ui, t("Colour", "Màu"), |ui| ui.color_edit_button_rgb(&mut b.solid));
            }
        }
        if matches!(b.source, Source::Bing | Source::Spotlight | Source::Folder)
            && ui.button(t("Next picture", "Ảnh tiếp theo")).clicked()
        {
            actions.push(Action::NextPicture);
        }
        match scene.caption {
            Ok(text) if !text.is_empty() => {
                ui.label(RichText::new(text).weak());
            }
            Ok(_) => {}
            Err(text) => {
                ui.colored_label(Color32::from_rgb(255, 150, 120), text);
            }
        }
    });
    section(ui, t("Adjust", "Tinh chỉnh"), |ui| {
        percent(ui, t("Dim", "Làm tối"), &mut b.dim, 0.0..=0.9);
        percent(ui, t("Blur", "Làm mờ"), &mut b.blur, 0.0..=1.0);
        percent(ui, t("Saturation", "Độ bão hoà"), &mut b.saturation, 0.0..=2.0);
        if !matches!(b.source, Source::Animated | Source::Solid) {
            ui.checkbox(&mut b.drift, t("Slow pan & zoom", "Trôi và phóng chậm"));
        }
    });
}

fn system_tab(ui: &mut Ui, cfg: &mut Config, lang: Lang, actions: &mut Vec<Action>) {
    let t = |en: &'static str, vi: &'static str| if lang == Lang::Vi { vi } else { en };
    let s = &mut cfg.system;
    section(ui, t("General", "Chung"), |ui| {
        row(ui, t("Language", "Ngôn ngữ"), |ui| {
            pick(ui, &mut s.language, Lang::ALL, |l| l.label(lang))
        });
        row(ui, t("Displays", "Màn hình"), |ui| {
            pick(ui, &mut s.monitors, Monitors::ALL, |m| m.label(lang))
        });
        if ui
            .checkbox(&mut s.autostart, t("Start when I sign in", "Tự chạy khi đăng nhập"))
            .changed()
        {
            actions.push(Action::Autostart(s.autostart));
        }
    });
    section(ui, t("Performance", "Hiệu năng"), |ui| {
        row(ui, t("Frame rate limit", "Giới hạn khung hình"), |ui| {
            pick(ui, &mut s.fps, &[30, 60, 120, 240], |f| match f {
                30 => "30",
                60 => "60",
                120 => "120",
                _ => "240",
            })
        });
        ui.checkbox(
            &mut s.pause_when_covered,
            t(
                "Pause behind full-screen and maximised windows",
                "Tạm dừng khi bị cửa sổ toàn màn hình che",
            ),
        );
        ui.label(
            RichText::new(t(
                "The clock only draws when something moves. For the lowest power use, hide sub-second digits and set “Moving light” to 0.",
                "Đồng hồ chỉ vẽ khi có chuyển động. Để tiết kiệm điện nhất, hãy tắt mili giây và đặt “Ánh sáng di chuyển” về 0.",
            ))
            .weak(),
        );
    });
    section(ui, t("About", "Giới thiệu"), |ui| {
        ui.label(concat!("Glasstime ", env!("CARGO_PKG_VERSION")));
        ui.horizontal(|ui| {
            ui.hyperlink_to("GitHub", env!("CARGO_PKG_REPOSITORY"));
            if ui.button(t("Show settings file", "Mở thư mục cấu hình")).clicked() {
                actions.push(Action::OpenConfig);
            }
            if ui.button(t("Reset everything", "Đặt lại tất cả")).clicked() {
                let (language, autostart) = (cfg.system.language, cfg.system.autostart);
                *cfg = Config::default();
                (cfg.system.language, cfg.system.autostart) = (language, autostart);
            }
        });
    });
}

/// Opens the folder that holds `path` in the file manager.
pub fn reveal(path: &std::path::Path) -> Result<()> {
    let folder = path.parent().context("no parent folder")?;
    let program = if cfg!(windows) { "explorer" } else { "open" };
    std::process::Command::new(program).arg(folder).spawn()?;
    Ok(())
}
