//! Everything that touches wgpu: pipelines, textures and the scene pass.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use chrono::{NaiveDateTime, Timelike};

use crate::clock::{self, DIAL_RADIUS, Face, MAX_GLYPHS};
use crate::config::{Background, Config, FontChoice, Precision, Source, Style, Transition};
use crate::font::{self, Atlas, GLYPHS, LAYER};
use crate::picture::{Picture, Stats, hsv_to_rgb, rgb_to_hsv};

const EFFECT_SIZE: [u32; 2] = [640, 360];
const EFFECT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const OFFSCREEN: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct GlyphData {
    a: [f32; 4],
    b: [f32; 4],
}

/// Mirrors `Scene` in scene.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct SceneData {
    res: [f32; 4],
    clock: [f32; 4],
    color: [f32; 4],
    accent: [f32; 4],
    accent2: [f32; 4],
    glass: [f32; 4],
    glass2: [f32; 4],
    look: [f32; 4],
    hands: [f32; 4],
    date: [f32; 4],
    bg_a: [f32; 4],
    bg_b: [f32; 4],
    bg: [f32; 4],
    misc: [f32; 4],
    glyphs: [GlyphData; MAX_GLYPHS],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EffectData {
    a: [f32; 4],
    colors: [[f32; 4]; 4],
}

/// A picture on the GPU together with its colour statistics.
pub struct Backdrop {
    view: wgpu::TextureView,
    size: [f32; 2],
    stats: Arc<Stats>,
    /// Set for the animated effects, which are stretched instead of cropped.
    stretch: bool,
}

/// What a display currently shows behind the clock, including a running cross-fade.
#[derive(Clone)]
pub struct Stage {
    pub current: Rc<Backdrop>,
    pub previous: Option<(Rc<Backdrop>, f64)>,
}

const FADE_SECONDS: f64 = 1.6;

impl Stage {
    pub fn new(backdrop: Rc<Backdrop>) -> Self {
        Self { current: backdrop, previous: None }
    }

    pub fn show(&mut self, backdrop: Rc<Backdrop>, now: f64) {
        if !Rc::ptr_eq(&self.current, &backdrop) {
            let old = std::mem::replace(&mut self.current, backdrop);
            self.previous = Some((old, now));
        }
    }

    /// Progress of the cross-fade; drops the old picture once it is done.
    pub fn fade(&mut self, now: f64) -> f32 {
        let t = self.previous.as_ref().map_or(1.0, |(_, since)| (now - since) / FADE_SECONDS);
        if t >= 1.0 {
            self.previous = None;
            return 1.0;
        }
        let t = t.max(0.0) as f32;
        t * t * (3.0 - 2.0 * t)
    }
}

struct FontSet {
    atlas: Atlas,
    view: wgpu::TextureView,
    font: ab_glyph::FontArc,
}

struct DateTexture {
    key: (String, FontKey),
    view: wgpu::TextureView,
    extent: [f32; 2],
    ink_width: f32,
}

/// Per-output state: its uniform buffer, digit animation and date texture.
pub struct Output {
    uniforms: wgpu::Buffer,
    face: Face,
    date: Option<DateTexture>,
    /// The font in use; it stays until the one the settings ask for has been built.
    font: Option<(FontKey, Rc<FontSet>)>,
    /// A complete frame has been drawn, as opposed to just the background.
    complete: bool,
}

/// How much of a scene can be drawn right now; the rest is being built in the background.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ready {
    Nothing,
    Background,
    Everything,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Program {
    Background,
    Clock(Style),
    Effect,
}

type ProgramKey = (wgpu::TextureFormat, Program);

enum Job {
    Program(ProgramKey),
    Font(FontKey),
}

enum Built {
    Program(ProgramKey, wgpu::RenderPipeline),
    Font(FontKey, Box<FontSet>),
}

/// Builds pipelines and fonts. Compiling one of the shaders can take a second on Windows.
struct Builder {
    device: wgpu::Device,
    queue: wgpu::Queue,
    scene: (wgpu::PipelineLayout, wgpu::ShaderModule),
    effect: (wgpu::PipelineLayout, wgpu::ShaderModule),
}

impl Builder {
    fn build(&self, job: Job) -> Built {
        let started = std::time::Instant::now();
        match job {
            Job::Program(key) => {
                let pipeline = self.program(key);
                log::debug!("{:?} built in {:?}", key.1, started.elapsed());
                Built::Program(key, pipeline)
            }
            Job::Font(key) => {
                let set = self.font(&key);
                log::debug!("font {:?} {} built in {:?}", key.0, key.2, started.elapsed());
                Built::Font(key, Box::new(set))
            }
        }
    }

    fn program(&self, (format, program): ProgramKey) -> wgpu::RenderPipeline {
        let blend = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let ((layout, shader), entries, blend, style) = match program {
            Program::Background => (&self.scene, ["vs_full", "fs_background"], None, Some(0)),
            Program::Clock(s) => (&self.scene, ["vs_clock", "fs_clock"], blend, Some(s as u32)),
            Program::Effect => (&self.effect, ["vs_full", "fs_effect"], None, None),
        };
        let constants: Vec<_> = style.map(|s| ("STYLE", s as f64)).into_iter().collect();
        pipeline(&self.device, layout, shader, entries, format, blend, &constants)
    }

    fn font(&self, key: &FontKey) -> FontSet {
        let font = font::load(key.0, key.1.as_deref(), key.2 as f32).unwrap_or_else(|err| {
            log::warn!("falling back to Inter: {err:#}");
            font::load(FontChoice::Inter, None, key.2 as f32).expect("bundled font is valid")
        });
        let mut atlas = font::build_atlas(&font);
        let size = LAYER.map(|v| v as u32);
        let view = layered_view(&field_texture(
            &self.device,
            &self.queue,
            &atlas.texels,
            size,
            GLYPHS.len() as u32,
        ));
        atlas.texels = Vec::new(); // the GPU has its own copy now
        FontSet { atlas, view, font }
    }
}

/// Where jobs go: to a worker thread, or straight to the builder when drawing to files.
enum Workshop {
    Inline(Builder),
    Thread { jobs: Sender<Job>, done: Receiver<Built> },
}

type FontKey = (FontChoice, Option<PathBuf>, u32);

pub struct Frame<'a> {
    pub cfg: &'a Config,
    pub stage: &'a mut Stage,
    pub size: [u32; 2],
    pub wall_clock: NaiveDateTime,
    /// Monotonic seconds, drives all animation.
    pub now: f64,
    /// Leave the background out and keep the alpha channel.
    pub transparent: bool,
}

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    scene_bindings: wgpu::BindGroupLayout,
    workshop: Workshop,
    /// At most one job of each kind is under way, so fast clicks and drags do not pile up.
    program_pending: bool,
    font_pending: bool,
    programs: HashMap<ProgramKey, wgpu::RenderPipeline>,
    sampler: wgpu::Sampler,
    fonts: HashMap<FontKey, Rc<FontSet>>,
    no_date: wgpu::TextureView,
    no_font: wgpu::TextureView,
    effect_uniforms: wgpu::Buffer,
    effect_group: wgpu::BindGroup,
    effect_view: wgpu::TextureView,
    effect_backdrop: Option<(crate::config::Palette, Rc<Backdrop>)>,
}

impl Gpu {
    /// For drawing to files: everything is built on the spot.
    pub fn new() -> Result<Self> {
        pollster::block_on(Self::create(None))
    }

    /// For the desktop: building happens on a thread that calls `wake` after each job.
    pub fn in_background(wake: impl Fn() + Send + 'static) -> Result<Self> {
        pollster::block_on(Self::create(Some(Box::new(wake))))
    }

    async fn create(wake: Option<Box<dyn Fn() + Send>>) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12 | wgpu::Backends::METAL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        // A wallpaper runs all day, so prefer the integrated GPU; fall back to software.
        let mut options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        };
        let adapter = match instance.request_adapter(&options).await {
            Ok(adapter) => adapter,
            Err(_) => {
                options.force_fallback_adapter = true;
                instance.request_adapter(&options).await.context("no usable GPU")?
            }
        };
        log::info!("GPU: {:?}", adapter.get_info());
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("glasstime"),
                required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            })
            .await
            .context("opening the GPU")?;

        let scene_shader = device.create_shader_module(wgpu::include_wgsl!("shaders/scene.wgsl"));
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let texture = |binding, dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: fragment,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: dimension,
                multisampled: false,
            },
            count: None,
        };
        let scene_bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene"),
            entries: &[
                uniform_entry(both),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: fragment,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture(2, wgpu::TextureViewDimension::D2),
                texture(3, wgpu::TextureViewDimension::D2),
                texture(4, wgpu::TextureViewDimension::D2Array),
                texture(5, wgpu::TextureViewDimension::D2),
            ],
        });
        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene"),
            bind_group_layouts: &[Some(&scene_bindings)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let no_date = field_texture(&device, &queue, &[4.0], [1, 1], 1)
            .create_view(&wgpu::TextureViewDescriptor::default());
        let no_font = layered_view(&field_texture(&device, &queue, &[4.0], [1, 1], 1));

        let effect_shader =
            device.create_shader_module(wgpu::include_wgsl!("shaders/effects.wgsl"));
        let effect_bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effect"),
            entries: &[uniform_entry(fragment)],
        });
        let effect_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effect"),
            bind_group_layouts: &[Some(&effect_bindings)],
            immediate_size: 0,
        });
        let effect_uniforms = uniform_buffer::<EffectData>(&device, "effect");
        let effect_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("effect"),
            layout: &effect_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: effect_uniforms.as_entire_binding(),
            }],
        });
        let effect_view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("effect"),
                size: extent(EFFECT_SIZE, 1),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: EFFECT_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default());

        let builder = Builder {
            device: device.clone(),
            queue: queue.clone(),
            scene: (scene_layout, scene_shader),
            effect: (effect_layout, effect_shader),
        };
        let workshop = match wake {
            None => Workshop::Inline(builder),
            Some(wake) => {
                let (jobs, inbox) = channel();
                let (outbox, done) = channel();
                std::thread::Builder::new().name("builder".into()).spawn(move || {
                    crate::platform::yield_to_others();
                    for job in inbox {
                        if outbox.send(builder.build(job)).is_err() {
                            return;
                        }
                        wake();
                    }
                })?;
                Workshop::Thread { jobs, done }
            }
        };
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            scene_bindings,
            workshop,
            program_pending: false,
            font_pending: false,
            programs: HashMap::new(),
            sampler,
            fonts: HashMap::new(),
            no_date,
            no_font,
            effect_uniforms,
            effect_group,
            effect_view,
            effect_backdrop: None,
        })
    }

    pub fn output(&self) -> Output {
        Output {
            uniforms: uniform_buffer::<SceneData>(&self.device, "scene"),
            face: Face::default(),
            date: None,
            font: None,
            complete: false,
        }
    }

    pub fn upload(&self, picture: &Picture) -> Rc<Backdrop> {
        let (w, h) = picture.mips[0].dimensions();
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: extent([w, h], 1),
            mip_level_count: picture.mips.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, mip) in picture.mips.iter().enumerate() {
            let (w, h) = mip.dimensions();
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { mip_level: level as u32, ..texture.as_image_copy() },
                mip.as_raw(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: None,
                },
                extent([w, h], 1),
            );
        }
        Rc::new(Backdrop {
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            size: [w as f32, h as f32],
            stats: picture.stats.clone(),
            stretch: false,
        })
    }

    /// The shared backdrop of the animated effects; `draw_effect` refreshes its contents.
    pub fn effect_backdrop(&mut self, bg: &Background) -> Rc<Backdrop> {
        if let Some((palette, backdrop)) = &self.effect_backdrop
            && *palette == bg.palette
        {
            return backdrop.clone();
        }
        // Colour statistics come from the palette, weighted towards its darker half.
        let colors = bg.palette.colors();
        let image = image::RgbaImage::from_fn(8, 1, |x, _| {
            let c = colors[[0, 0, 1, 1, 1, 2, 2, 3][x as usize]].map(|v| (v * 255.0) as u8);
            image::Rgba([c[0], c[1], c[2], 255])
        });
        let backdrop = Rc::new(Backdrop {
            view: self.effect_view.clone(),
            size: EFFECT_SIZE.map(|v| v as f32),
            stats: Picture::new(image).stats,
            stretch: true,
        });
        self.effect_backdrop = Some((bg.palette, backdrop.clone()));
        backdrop
    }

    /// Does nothing until `prepare` has brought in the pipeline.
    pub fn draw_effect(&self, encoder: &mut wgpu::CommandEncoder, bg: &Background, now: f64) {
        let Some(program) = self.programs.get(&(EFFECT_FORMAT, Program::Effect)) else { return };
        let data = EffectData {
            a: [(now * bg.speed as f64) as f32, bg.effect as u32 as f32, 16.0 / 9.0, 0.0],
            colors: bg.palette.colors().map(|[r, g, b]| [r, g, b, 1.0]),
        };
        self.queue.write_buffer(&self.effect_uniforms, 0, bytemuck::bytes_of(&data));
        let mut pass = begin_pass(encoder, &self.effect_view);
        pass.set_pipeline(program);
        pass.set_bind_group(0, &self.effect_group, &[]);
        pass.draw(0..3, 0..1);
    }

    fn submit(&mut self, job: Job) {
        let pending = match &job {
            Job::Program(_) => &mut self.program_pending,
            Job::Font(_) => &mut self.font_pending,
        };
        if std::mem::replace(pending, true) {
            return; // asked again once the current one is done
        }
        match &self.workshop {
            Workshop::Inline(builder) => {
                let built = builder.build(job);
                self.receive(built);
            }
            Workshop::Thread { jobs, .. } => drop(jobs.send(job)),
        }
    }

    fn receive(&mut self, built: Built) {
        match built {
            Built::Program(key, pipeline) => {
                self.program_pending = false;
                self.programs.insert(key, pipeline);
            }
            Built::Font(key, set) => {
                self.font_pending = false;
                // Outputs hold on to the one they use; the rest are leftovers of a slider drag.
                if self.fonts.len() >= 3 {
                    self.fonts.clear();
                }
                self.fonts.insert(key, Rc::from(set));
            }
        }
    }

    fn has_program(&mut self, key: ProgramKey) -> bool {
        if !self.programs.contains_key(&key) {
            self.submit(Job::Program(key));
        }
        self.programs.contains_key(&key)
    }

    /// Finds out what can be drawn and orders whatever is missing.
    pub fn prepare(
        &mut self,
        format: wgpu::TextureFormat,
        output: &mut Output,
        cfg: &Config,
    ) -> Ready {
        if let Workshop::Thread { done, .. } = &self.workshop {
            for built in done.try_iter().collect::<Vec<_>>() {
                self.receive(built);
            }
        }
        let key = font_key(cfg);
        if output.font.as_ref().is_none_or(|(k, _)| *k != key) {
            if !self.fonts.contains_key(&key) {
                self.submit(Job::Font(key.clone()));
            }
            if let Some(set) = self.fonts.get(&key) {
                output.font = Some((key, set.clone()));
            }
        }
        let background = self.has_program((format, Program::Background))
            && (cfg.background.source != Source::Animated
                || self.has_program((EFFECT_FORMAT, Program::Effect)));
        let clock = self.has_program((format, Program::Clock(cfg.clock.style)));
        match (background, clock && output.font.is_some()) {
            (true, true) => Ready::Everything,
            // Better a still clock than one that vanishes while its new style is compiled.
            (true, false) if !output.complete => Ready::Background,
            _ => Ready::Nothing,
        }
    }

    /// Frees what only earlier settings needed.
    pub fn trim(&mut self, cfg: &Config) {
        let key = font_key(cfg);
        self.fonts.retain(|k, _| *k == key);
        self.programs.retain(|(_, program), _| match program {
            Program::Background => true,
            Program::Clock(style) => *style == cfg.clock.style,
            Program::Effect => cfg.background.source == Source::Animated,
        });
    }

    /// Lets go of upload buffers, which otherwise live until the next frame is finished.
    pub fn collect(&self) {
        self.queue.submit([]);
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    fn refresh_date(&self, output: &mut Output, frame: &Frame, key: &FontKey, set: &FontSet) {
        let Some(text) = clock::date_text(frame.cfg, frame.wall_clock) else {
            output.date = None;
            return;
        };
        let key = (text, key.clone());
        if output.date.as_ref().is_some_and(|d| d.key == key) {
            return;
        }
        // Decorative fonts may lack accented letters; Inter has them all.
        let missing = |f: &ab_glyph::FontArc| {
            use ab_glyph::Font;
            key.0.chars().any(|c| f.glyph_id(c).0 == 0)
        };
        let fallback = (key.1.2 as f32).clamp(350.0, 600.0);
        let inter;
        let font = if missing(&set.font) {
            inter = font::load(FontChoice::Inter, None, fallback).expect("bundled font is valid");
            &inter
        } else {
            &set.font
        };
        let field = font::build_text(font, &key.0);
        let size = field.size.map(|v| v as u32);
        output.date = Some(DateTexture {
            key,
            view: field_texture(&self.device, &self.queue, &field.texels, size, 1)
                .create_view(&wgpu::TextureViewDescriptor::default()),
            extent: field.extent,
            ink_width: field.ink_width,
        });
    }

    /// Records the scene into `view`, as far as `prepare` said it is ready. Returns true while a
    /// transition still needs frames.
    pub fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        output: &mut Output,
        frame: &mut Frame,
    ) -> bool {
        let cfg = frame.cfg;
        let clock = self.programs.get(&(format, Program::Clock(cfg.clock.style)));
        let clock = clock.zip(output.font.clone());
        let fade = frame.stage.fade(frame.now);
        let (data, animating) = match &clock {
            Some((_, (key, set))) => {
                self.refresh_date(output, frame, key, set);
                scene_data(output, frame, &set.atlas, fade)
            }
            None => scene_data(output, frame, &Atlas::empty(), fade),
        };
        self.queue.write_buffer(&output.uniforms, 0, bytemuck::bytes_of(&data));

        let previous = frame.stage.previous.as_ref().map_or(&frame.stage.current, |(b, _)| b);
        let date = output.date.as_ref().map_or(&self.no_date, |d| &d.view);
        let view_entry = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene"),
            layout: &self.scene_bindings,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: output.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                view_entry(2, &frame.stage.current.view),
                view_entry(3, &previous.view),
                view_entry(4, clock.as_ref().map_or(&self.no_font, |(_, (_, set))| &set.view)),
                view_entry(5, date),
            ],
        });
        let mut pass = begin_pass(encoder, view);
        pass.set_bind_group(0, &group, &[]);
        if !frame.transparent
            && let Some(background) = self.programs.get(&(format, Program::Background))
        {
            pass.set_pipeline(background);
            pass.draw(0..3, 0..1);
        }
        if let Some((program, _)) = clock {
            pass.set_pipeline(program);
            pass.draw(0..4, 0..1);
            output.complete = true;
        }
        animating || fade < 1.0
    }

    /// Creates a texture the scene can be drawn into and later shown or read back.
    pub fn offscreen(&self, size: [u32; 2], format: wgpu::TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: extent(size, 1),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// Draws one frame and reads it back.
    pub fn snapshot(&mut self, output: &mut Output, frame: &mut Frame) -> Result<image::RgbaImage> {
        while self.prepare(OFFSCREEN, output, frame.cfg) != Ready::Everything {}
        let texture = self.offscreen(frame.size, OFFSCREEN);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if frame.cfg.background.source == Source::Animated {
            self.draw_effect(&mut encoder, &frame.cfg.background, frame.now);
        }
        self.draw(&mut encoder, &view, OFFSCREEN, output, frame);
        self.read_back(encoder, &texture)
    }

    /// Submits the encoder, then copies an RGBA texture back to memory.
    pub fn read_back(
        &self,
        mut encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> Result<image::RgbaImage> {
        let (w, h) = (texture.width(), texture.height());
        let stride = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: stride as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            extent([w, h], 1),
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| drop(tx.send(r)));
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        let data = buffer.slice(..).get_mapped_range();
        let pixels = data.chunks(stride as usize).flat_map(|row| &row[..w as usize * 4]);
        image::RgbaImage::from_raw(w, h, pixels.copied().collect()).context("short readback")
    }
}

/// Uv transform that makes a picture cover the screen, with optional slow drift.
fn cover(b: &Backdrop, size: [f32; 2], drift: Option<f64>) -> [f32; 4] {
    let ratio = (b.size[0] / b.size[1]) / (size[0] / size[1]);
    let mut scale = if b.stretch || (b.size[0] == 1.0 && b.size[1] == 1.0) {
        [1.0, 1.0]
    } else if ratio > 1.0 {
        [1.0 / ratio, 1.0]
    } else {
        [1.0, ratio]
    };
    let mut shift = [0.0, 0.0];
    if let Some(t) = drift {
        let zoom = 1.08 + 0.05 * (t * 0.045).sin() as f32;
        scale = scale.map(|s| s / zoom);
        let room = (1.0 - 1.0 / zoom) * 0.5;
        shift = [(t * 0.031).sin() as f32 * room * 0.9, (t * 0.037).cos() as f32 * room * 0.9];
    }
    [scale[0], scale[1], (1.0 - scale[0]) * 0.5 + shift[0], (1.0 - scale[1]) * 0.5 + shift[1]]
}

fn scene_data(output: &mut Output, frame: &Frame, atlas: &Atlas, fade: f32) -> (SceneData, bool) {
    let cfg = frame.cfg;
    let (c, look, bg) = (&cfg.clock, &cfg.look, &cfg.background);
    let size = frame.size.map(|v| v as f32);

    let mut placed = clock::place(cfg, atlas, frame.wall_clock);
    let dial = c.style.is_dial();
    if c.style == Style::Rings {
        // Fit the digits inside the innermost ring.
        let room = if c.precision.has_seconds() { 1.02 } else { 1.16 };
        let zoom = (room / placed.half[0]).min(0.62 / placed.half[1]).min(0.62);
        for s in &mut placed.slots {
            (s.x, s.y, s.scale) = (s.x * zoom, s.y * zoom, s.scale * zoom);
        }
        placed.half = placed.half.map(|v| v * zoom);
    }

    // The date line: measured in capital heights, drawn at `cap` units per capital.
    let mut half = if dial { [DIAL_RADIUS; 2] } else { placed.half };
    let mut digits_y = 0.0;
    let mut date = [0.0; 4];
    let mut cap = 0.0;
    if let Some(text) = &output.date {
        cap = cfg.date.size * 0.72;
        let mut y = 0.0;
        if dial {
            // Dials have a fixed place for it: below the digits or in the lower half.
            let room = if c.style == Style::Rings { 1.5 } else { 1.3 };
            cap = (cap * 0.9).min(room / text.ink_width);
            y = if c.style == Style::Rings { placed.half[1] + 0.12 + cap } else { 0.62 };
            if c.style == Style::Rings && c.precision.has_seconds() {
                digits_y = -0.08;
            }
        } else {
            // Long dates must not stick out far beyond the digits.
            cap = cap.min((half[0] * 2.3).max(2.2) / text.ink_width);
            let gap = 0.16 + cap * 0.5 + if c.style == Style::Flip { 0.12 } else { 0.0 };
            let block = cap + gap;
            let sign = if cfg.date.above { -1.0 } else { 1.0 };
            digits_y = -sign * block * 0.5;
            half[1] += block * 0.5;
            half[0] = half[0].max(text.ink_width * cap * 0.5);
            y += sign * (half[1] - cap * 0.5);
        }
        date = [0.0, y, text.extent[0] * cap * 0.5, text.extent[1] * cap * 0.5];
    }

    let anims = output.face.update(cfg, &placed.slots, frame.now);
    let mut glyphs = [GlyphData::default(); MAX_GLYPHS];
    let count =
        if dial && c.style != Style::Rings { 0 } else { placed.slots.len().min(MAX_GLYPHS) };
    let blink = if c.blink_colon {
        let phase = frame.wall_clock.nanosecond() as f32 / 1e9 * std::f32::consts::TAU;
        (0.5 + 0.9 * phase.cos()).clamp(0.0, 1.0)
    } else {
        1.0
    };
    for ((out, slot), anim) in glyphs.iter_mut().zip(&placed.slots).zip(anims) {
        let opacity = if slot.glyph == font::COLON { blink } else { 1.0 };
        *out = GlyphData {
            a: [slot.x, slot.y + digits_y, slot.scale, anim.progress],
            b: [
                slot.glyph as f32,
                anim.previous as f32,
                atlas.half_width[slot.glyph as usize].max(atlas.half_width[anim.previous as usize]),
                opacity,
            ],
        };
    }

    // Keep the whole block on screen no matter what position and size were chosen.
    let frame_width = match c.style {
        Style::GlassPanel => 0.42,
        Style::DotMatrix | Style::Segment => 0.32,
        _ => 0.0,
    };
    let gap = size[0].min(size[1]) * 0.025;
    let fit = |i: usize| (size[i] * 0.5 - gap) / (half[i] + frame_width);
    let px = (c.size * size[1]).min(fit(0)).min(fit(1)).max(1.0);
    let place = |at: f32, half: f32, size: f32| {
        let margin = ((half + frame_width) * px + gap).min(size * 0.5);
        (at * size).clamp(margin, size - margin)
    };
    let center = [place(c.x, half[0], size[0]), place(c.y, half[1], size[1])];

    let drift = (bg.drift && bg.source != Source::Animated).then_some(frame.now);
    let current = &frame.stage.current;
    let previous = frame.stage.previous.as_ref().map_or(current, |(b, _)| b);
    let (xf_a, xf_b) = (cover(current, size, drift), cover(previous, size, drift));

    // Automatic colours follow the picture, gliding along with the cross-fade.
    let mix = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|i| b[i] + (a[i] - b[i]) * fade);
    let ink = |b: &Backdrop, xf: [f32; 4]| {
        let uv = |x: f32, y: f32| [x / size[0] * xf[0] + xf[2], y / size[1] * xf[1] + xf[3]];
        let min = uv(center[0] - half[0] * px, center[1] - half[1] * px);
        let max = uv(center[0] + half[0] * px, center[1] + half[1] * px);
        let light = b.stats.luminance(min, max) * (1.0 - bg.dim) > 0.66;
        if light && !frame.transparent { [0.07, 0.08, 0.10] } else { [1.0; 3] }
    };
    let color =
        if look.auto_color { mix(ink(current, xf_a), ink(previous, xf_b)) } else { look.color };
    let accent = if look.auto_accent {
        mix(current.stats.accent, previous.stats.accent)
    } else {
        look.accent
    };
    let (h, s, v) = rgb_to_hsv(accent);
    let accent2 = hsv_to_rgb(h + 0.14, s, v);

    let seconds = frame.wall_clock.second() as f32 + frame.wall_clock.nanosecond() as f32 / 1e9;
    let hands = clock::hands(frame.wall_clock, c.precision);
    let ticking = dial && c.precision == Precision::Seconds && seconds.fract() < 0.4;
    let glass = &cfg.glass;
    let transition = match c.transition {
        Transition::None => Transition::Morph,
        t => t,
    };
    let rgb = |c: [f32; 3]| [c[0], c[1], c[2], 1.0];
    let data = SceneData {
        // Wrapped so that single precision stays smooth after weeks of uptime.
        res: [size[0], size[1], (frame.now % 7200.0) as f32, px],
        clock: [center[0], center[1], half[0], half[1]],
        color: rgb(color),
        accent: rgb(accent),
        accent2: rgb(accent2),
        glass: [glass.refraction, glass.bevel, glass.dispersion, glass.frost],
        glass2: [glass.tint, glass.shine, glass.gooey, glass.shimmer],
        look: [look.opacity, look.shadow, look.glow, (seconds / 60.0).min(1.0)],
        hands,
        date,
        bg_a: xf_a,
        bg_b: xf_b,
        bg: [fade, bg.dim, bg.blur * bg.blur * size[1] * 0.08, bg.saturation],
        misc: [
            count as f32,
            transition as u32 as f32,
            if frame.transparent { 1.0 } else { 0.0 },
            cap,
        ],
        glyphs,
    };
    (data, output.face.animating || ticking)
}

fn extent(size: [u32; 2], layers: u32) -> wgpu::Extent3d {
    wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: layers }
}

fn uniform_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform_buffer<T>(device: &wgpu::Device, label: &str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size_of::<T>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Uploads distances as half floats, the smallest format every GPU can filter.
fn field_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texels: &[f32],
    size: [u32; 2],
    layers: u32,
) -> wgpu::Texture {
    let halves: Vec<u16> = texels.iter().map(|&v| half::f16::from_f32(v).to_bits()).collect();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("distance field"),
        size: extent(size, layers),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&halves),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 2),
            rows_per_image: Some(size[1]),
        },
        extent(size, layers),
    );
    texture
}

fn layered_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn font_key(cfg: &Config) -> FontKey {
    let c = &cfg.clock;
    // Whole steps of ten are indistinguishable from finer ones and keep slider drags cheap.
    let custom = c.custom_font.clone().filter(|_| c.font == FontChoice::Custom);
    (c.font, custom, (c.weight / 10.0).round() as u32 * 10)
}

fn begin_pass(
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
) -> wgpu::RenderPass<'static> {
    encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        })
        .forget_lifetime()
}

fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    [vertex, fragment]: [&str; 2],
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    let options = wgpu::PipelineCompilationOptions { constants, ..Default::default() };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fragment),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vertex),
            compilation_options: options.clone(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: if blend.is_some() {
                wgpu::PrimitiveTopology::TriangleStrip
            } else {
                wgpu::PrimitiveTopology::TriangleList
            },
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: options,
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    /// Parses and validates both shaders without needing a GPU.
    #[test]
    fn shaders_are_valid() {
        for source in [include_str!("shaders/scene.wgsl"), include_str!("shaders/effects.wgsl")] {
            let module = wgpu::naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
            wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        }
    }
}
