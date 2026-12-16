//! The event loop: one wallpaper window per display, the settings window and the tray icon.

use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{Local, NaiveDateTime, Timelike};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::monitor::MonitorHandle;
use winit::window::{Window, WindowId};

use crate::config::{Config, FontChoice, Monitors, Paths, Precision, Source};
use crate::feed::{self, Feed, Request};
use crate::gpu::{Frame, Gpu, Output, Ready, Stage};
use crate::picture::Picture;
use crate::surface::{Surface, Watch};
use crate::tray::{self, Tray};
use crate::ui::{self, Settings};
use crate::{font, platform};

pub enum Wake {
    Menu(tray_icon::menu::MenuId),
    Feed(feed::Event),
    /// A pipeline or font that was missing has been built.
    Built,
}

#[derive(Default)]
pub struct Options {
    pub config: Option<PathBuf>,
    pub settings: bool,
    /// Write a picture of every settings tab into this folder, then quit.
    pub capture: Option<PathBuf>,
    /// Quit after this many seconds; used by the automated tests.
    pub exit_after: Option<f64>,
}

struct Wall {
    window: Arc<Window>,
    monitor: MonitorHandle,
    surface: Surface,
    output: Output,
    stage: Stage,
    /// The display's picture is known; otherwise the real wallpaper may have to show through.
    has_picture: bool,
    transparent: bool,
    occluded: bool,
    covered: bool,
    next: f64,
    /// Minute drawn last, to notice clock changes and wake-ups from sleep.
    minute: u32,
    frames: u64,
}

struct App {
    options: Options,
    paths: Paths,
    start: Instant,
    cfg: Config,
    /// When the changed configuration should be written, in app time.
    save_at: Option<f64>,
    first_run: bool,
    gpu: Option<Gpu>,
    proxy: EventLoopProxy<Wake>,
    feed: Feed,
    walls: Vec<Wall>,
    settings: Option<Settings>,
    tray: Option<Tray>,
    caption: Result<String, String>,
    paused: bool,
    next_check: f64,
    checks: u64,
    /// When to hand memory back after a burst of allocations.
    tidy_at: Option<f64>,
    failure: Option<anyhow::Error>,
}

pub fn run(options: Options) -> Result<()> {
    let paths = Paths::new(options.config.clone())?;
    // One instance only; starting the app again just brings up the settings.
    let lock = File::create(paths.data.join("lock"))?;
    if lock.try_lock().is_err() {
        std::fs::write(paths.data.join("show-settings"), b"")?;
        return Ok(());
    }
    let _ = std::fs::remove_file(paths.data.join("show-settings"));
    let (cfg, first_run) = Config::load(&paths.config);

    let mut builder = EventLoop::<Wake>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
    }
    let event_loop = builder.build()?;
    let proxy = event_loop.create_proxy();
    let menu = proxy.clone();
    tray_icon::menu::MenuEvent::set_event_handler(Some(move |e: tray_icon::menu::MenuEvent| {
        let _ = menu.send_event(Wake::Menu(e.id));
    }));
    let pictures = proxy.clone();
    let feed = Feed::spawn(paths.cache.clone(), move |event| {
        let _ = pictures.send_event(Wake::Feed(event));
    });
    let mut app = App {
        options,
        paths,
        start: Instant::now(),
        cfg,
        save_at: None,
        first_run,
        gpu: None,
        proxy,
        feed,
        walls: Vec::new(),
        settings: None,
        tray: None,
        caption: Ok(String::new()),
        paused: false,
        next_check: 0.0,
        checks: 0,
        tidy_at: Some(2.0),
        failure: None,
    };
    event_loop.run_app(&mut app)?;
    drop(lock);
    app.failure.map_or(Ok(()), Err)
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        if let Err(err) = self.launch(event_loop) {
            self.failure = Some(err);
            event_loop.exit();
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Menu(id) => {
                let before = self.cfg.clone();
                match tray::action(&id) {
                    Some(tray::Action::Settings) => self.open_settings(event_loop),
                    Some(tray::Action::NextPicture) => self.feed.next(),
                    Some(tray::Action::TogglePause) => self.paused = !self.paused,
                    Some(tray::Action::Style(style)) => style.apply_preset(&mut self.cfg.clock),
                    Some(tray::Action::Precision(p)) => self.cfg.clock.precision = p,
                    Some(tray::Action::Quit) => event_loop.exit(),
                    None => {}
                }
                self.config_changed(event_loop, &before);
            }
            Wake::Built => {
                self.tidy_at = Some(self.now() + 3.0);
                self.redraw();
            }
            Wake::Feed(feed::Event::Caption(caption)) => {
                self.caption = caption;
                self.redraw_settings();
            }
            Wake::Feed(feed::Event::Pictures(pictures)) => self.show_pictures(pictures),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let now = self.now();
        let Some(gpu) = &mut self.gpu else { return };
        if let Some(settings) = self.settings.as_mut().filter(|s| s.window.id() == id) {
            if !settings.on_event(gpu, &event) {
                self.settings = None;
                gpu.trim(&self.cfg);
                self.tidy_at = Some(now + 1.0);
                self.save();
                if self.tray.is_none() {
                    event_loop.exit(); // nothing else could bring the window back
                }
            }
            return;
        }
        if let Some(wall) = self.walls.iter_mut().find(|w| w.window.id() == id) {
            match event {
                WindowEvent::Resized(size) => {
                    wall.surface.resize(gpu, [size.width, size.height]);
                    wall.next = now;
                }
                WindowEvent::Occluded(hidden) => {
                    wall.occluded = hidden;
                    wall.next = now;
                }
                WindowEvent::RedrawRequested => wall.next = now,
                // Explorer restarted; the next check rebuilds the window.
                WindowEvent::Destroyed => self.next_check = now,
                _ => {}
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() {
            return;
        }
        let now = self.now();
        if self.options.exit_after.is_some_and(|limit| now > limit) {
            for (i, wall) in self.walls.iter().enumerate() {
                log::info!("display {i}: {} frames in {now:.1} s", wall.frames);
            }
            event_loop.exit();
            return;
        }
        if now >= self.next_check {
            self.next_check = now + 0.5;
            self.periodic(event_loop);
        }
        if self.save_at.is_some_and(|at| now >= at) {
            self.save();
        }
        for i in 0..self.walls.len() {
            if now >= self.walls[i].next && self.is_visible(i) {
                self.draw_wall(i);
            }
        }
        if self.settings.as_ref().is_some_and(|s| now >= s.next) {
            self.draw_settings(event_loop);
        }
        let mut wake = self.next_check;
        for (i, wall) in self.walls.iter().enumerate() {
            if self.is_visible(i) {
                wake = wake.min(wall.next);
            }
        }
        wake = self.settings.as_ref().map_or(wake, |s| wake.min(s.next));
        let wake = self.start + Duration::from_secs_f64(wake.max(0.0));
        event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.save();
        let had_walls = !self.walls.is_empty();
        self.settings = None;
        self.walls.clear();
        self.tray = None;
        if had_walls {
            platform::restore_desktop();
        }
    }
}

impl App {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn launch(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let proxy = self.proxy.clone();
        self.gpu = Some(Gpu::in_background(move || drop(proxy.send_event(Wake::Built)))?);
        self.build_walls(event_loop);
        match Tray::new(&self.cfg) {
            Ok(tray) => self.tray = Some(tray),
            Err(err) => log::warn!("no tray icon: {err:#}"),
        }
        if self.options.settings
            || self.options.capture.is_some()
            || self.first_run
            || self.tray.is_none()
        {
            self.open_settings(event_loop);
        }
        if self.first_run {
            self.save();
        }
        Ok(())
    }

    fn wanted_monitors(&self, event_loop: &ActiveEventLoop) -> Vec<MonitorHandle> {
        let mut all: Vec<_> = event_loop
            .available_monitors()
            .filter(|m| m.size().width > 0 && m.size().height > 0)
            .collect();
        if self.cfg.system.monitors == Monitors::Primary
            && let Some(primary) = event_loop.primary_monitor()
        {
            all.retain(|m| *m == primary);
        }
        all
    }

    fn build_walls(&mut self, event_loop: &ActiveEventLoop) {
        self.walls.clear();
        for monitor in self.wanted_monitors(event_loop) {
            match self.build_wall(event_loop, monitor) {
                Ok(wall) => self.walls.push(wall),
                Err(err) => log::error!("cannot attach to the desktop: {err:#}"),
            }
        }
        self.request_pictures();
        self.refresh_stages();
    }

    fn build_wall(&mut self, event_loop: &ActiveEventLoop, monitor: MonitorHandle) -> Result<Wall> {
        let gpu = self.gpu.as_ref().expect("created at launch");
        let mut attributes = Window::default_attributes()
            .with_title("Glasstime wallpaper")
            .with_decorations(false)
            .with_resizable(false)
            .with_active(false)
            .with_transparent(platform::CAN_SHOW_THROUGH)
            .with_position(monitor.position())
            .with_inner_size(monitor.size());
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes = attributes.with_skip_taskbar(true).with_undecorated_shadow(false);
        }
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attributes = attributes.with_has_shadow(false);
        }
        attributes.fullscreen = None;
        let window = Arc::new(event_loop.create_window(attributes)?);
        platform::attach(&window, &monitor)?;
        platform::set_transparent(&window, false);
        let mut surface = Surface::new(gpu, window.clone(), platform::CAN_SHOW_THROUGH)?;
        surface.resize(gpu, monitor.size().into());
        log::info!(
            "attached to {} at {:?}, {:?}",
            monitor.name().unwrap_or_default(),
            monitor.position(),
            monitor.size()
        );
        let [r, g, b] = self.cfg.background.solid;
        let blank = gpu.upload(&Picture::solid([r, g, b]));
        Ok(Wall {
            window,
            monitor,
            surface,
            output: gpu.output(),
            stage: Stage::new(blank),
            has_picture: false,
            transparent: false,
            occluded: false,
            covered: false,
            next: 0.0,
            minute: u32::MAX,
            frames: 0,
        })
    }

    /// Tells the worker what the current configuration needs.
    fn request_pictures(&mut self) {
        let system = match self.cfg.background.source {
            Source::System => {
                self.walls.iter().map(|w| platform::system_wallpaper(&w.monitor)).collect()
            }
            _ => Vec::new(),
        };
        log::debug!("system wallpaper: {system:?}");
        let cover = self.walls.iter().fold([1, 1], |[w, h], wall| {
            let size = wall.monitor.size();
            [size.width.max(w), size.height.max(h)]
        });
        // Only what decides which picture is shown; sliders must not trigger a reload.
        let mut background = crate::config::Background::default();
        let b = &self.cfg.background;
        background.source = b.source;
        match b.source {
            Source::File => background.file = b.file.clone(),
            Source::Folder => {
                background.folder = b.folder.clone();
                background.slideshow_minutes = b.slideshow_minutes;
                background.shuffle = b.shuffle;
            }
            Source::Bing | Source::Spotlight => background.market = b.market.clone(),
            _ => {}
        }
        self.feed.show(Request { background, system, size: cover });
    }

    fn show_pictures(&mut self, pictures: Vec<Option<Arc<Picture>>>) {
        let now = self.now();
        if matches!(self.cfg.background.source, Source::Animated | Source::Solid) {
            return; // the user moved on while it was loading
        }
        let Some(gpu) = &self.gpu else { return };
        let mut uploaded: Vec<(Arc<Picture>, _)> = Vec::new();
        for (i, wall) in self.walls.iter_mut().enumerate() {
            let picture =
                pictures.get(i).or(if pictures.len() == 1 { pictures.first() } else { None });
            let Some(Some(picture)) = picture else {
                wall.has_picture = false;
                continue;
            };
            let known = uploaded.iter().find(|(p, _)| Arc::ptr_eq(p, picture)).map(|(_, b)| b);
            let backdrop = match known {
                Some(backdrop) => std::rc::Rc::clone(backdrop),
                None => {
                    let mut watch = Watch::start();
                    let backdrop = gpu.upload(picture);
                    watch.step("upload");
                    uploaded.push((picture.clone(), backdrop.clone()));
                    backdrop
                }
            };
            wall.has_picture = true;
            wall.stage.show(backdrop, now);
        }
        // Wait for the cross-fade, which still needs the old picture.
        self.tidy_at = Some(now + 3.0);
        self.redraw();
    }

    /// Switches displays to backgrounds that need no loading.
    fn refresh_stages(&mut self) {
        let now = self.now();
        let Some(gpu) = &mut self.gpu else { return };
        let backdrop = match self.cfg.background.source {
            Source::Animated => gpu.effect_backdrop(&self.cfg.background),
            Source::Solid => gpu.upload(&Picture::solid(self.cfg.background.solid)),
            _ => return,
        };
        for wall in &mut self.walls {
            wall.has_picture = true;
            wall.stage.show(backdrop.clone(), now);
        }
    }

    fn redraw(&mut self) {
        for wall in &mut self.walls {
            wall.next = 0.0;
        }
        self.redraw_settings();
    }

    fn redraw_settings(&mut self) {
        if let Some(settings) = &mut self.settings {
            settings.redraw_soon();
        }
    }

    fn is_visible(&self, i: usize) -> bool {
        let wall = &self.walls[i];
        let covered = wall.covered && self.cfg.system.pause_when_covered;
        !(self.paused || wall.occluded || covered)
    }

    /// On macOS the real wallpaper shows through whenever we have nothing to add to it.
    fn wants_show_through(&self, wall: &Wall) -> bool {
        let b = &self.cfg.background;
        let untouched = b.dim == 0.0 && b.blur == 0.0 && b.saturation == 1.0 && !b.drift;
        platform::CAN_SHOW_THROUGH
            && b.source == Source::System
            && (!wall.has_picture || (untouched && !self.cfg.clock.style.is_glass()))
    }

    fn draw_wall(&mut self, i: usize) {
        let now = self.now();
        let transparent = self.wants_show_through(&self.walls[i]);
        let gpu = self.gpu.as_mut().expect("created at launch");
        let wall = &mut self.walls[i];
        if transparent != wall.transparent {
            wall.transparent = transparent;
            platform::set_transparent(&wall.window, transparent);
        }
        let mut watch = Watch::start();
        let format = wall.surface.config.format;
        if gpu.prepare(format, &mut wall.output, &self.cfg) == Ready::Nothing {
            wall.next = f64::INFINITY; // `Wake::Built` continues from here
            return;
        }
        watch.step("wall prepare");
        let Some(target) = wall.surface.acquire(gpu) else {
            wall.next = now + 0.25;
            return;
        };
        watch.step("wall acquire");
        let view = target.texture.create_view(&Default::default());
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let cfg = &self.cfg;
        if cfg.background.source == Source::Animated {
            gpu.draw_effect(&mut encoder, &cfg.background, now);
        }
        let wall_clock = Local::now().naive_local();
        let size = wall.surface.size();
        let mut frame = Frame { cfg, stage: &mut wall.stage, size, wall_clock, now, transparent };
        let animating = gpu.draw(&mut encoder, &view, format, &mut wall.output, &mut frame);
        watch.step("wall record");
        gpu.queue.submit([encoder.finish()]);
        watch.step("wall submit");
        target.present();
        watch.step("wall present");
        wall.minute = wall_clock.minute();
        wall.frames += 1;

        let pace = pace(cfg, wall_clock, animating, cfg.system.fps as f64);
        // Keep a steady cadence, but do not try to catch up after a stall.
        let paced =
            if now - wall.next < pace.step { wall.next + pace.step } else { now + pace.step };
        let rest = self.start.elapsed().as_secs_f64() + wall.surface.rest();
        wall.next = paced.max(now).min(now + pace.tick);
        if wall.surface.rest() > 0.0 {
            wall.next = wall.next.max(rest);
        }
    }

    /// Runs twice a second: everything the system does not notify us about.
    fn periodic(&mut self, event_loop: &ActiveEventLoop) {
        self.checks += 1;
        if self.tidy_at.is_some_and(|at| self.now() >= at) {
            self.tidy_at = None;
            if let Some(gpu) = &self.gpu {
                gpu.collect();
            }
            platform::release_free_memory();
        }
        let request = self.paths.data.join("show-settings");
        if request.exists() {
            let _ = std::fs::remove_file(request);
            self.open_settings(event_loop);
        }
        if self.checks.is_multiple_of(4) {
            let wanted = self.wanted_monitors(event_loop);
            let same = wanted.len() == self.walls.len()
                && wanted.iter().zip(&self.walls).all(|(m, w)| {
                    *m == w.monitor
                        && m.size() == winit::dpi::PhysicalSize::from(w.surface.size())
                        && platform::is_attached(&w.window)
                });
            if !same {
                log::info!("desktop changed, rebuilding");
                self.build_walls(event_loop);
            }
        }
        if self.checks.is_multiple_of(6) && self.cfg.background.source == Source::System {
            self.request_pictures();
        }
        let now = self.now();
        let minute = Local::now().minute();
        for wall in &mut self.walls {
            let covered = platform::is_covered(&wall.monitor);
            if covered != wall.covered || minute != wall.minute {
                wall.next = now;
            }
            wall.covered = covered;
        }
    }

    fn open_settings(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(settings) = &self.settings {
            settings.window.set_minimized(false);
            settings.window.focus_window();
            return;
        }
        let Some(gpu) = &self.gpu else { return };
        match Settings::new(event_loop, gpu) {
            Ok(settings) => self.settings = Some(settings),
            Err(err) => log::error!("settings window: {err:#}"),
        }
    }

    fn draw_settings(&mut self, event_loop: &ActiveEventLoop) {
        let now = self.now();
        let before = self.cfg.clone();
        let (Some(gpu), Some(settings)) = (&mut self.gpu, &mut self.settings) else { return };
        // Without a readable wallpaper the preview falls back to an animated one.
        let fallback;
        let (stage, screen) = match self.walls.first() {
            Some(wall) if wall.has_picture => (&wall.stage, wall.surface.size()),
            other => {
                fallback = Stage::new(gpu.effect_backdrop(&self.cfg.background));
                (&fallback, other.map_or([1920, 1080], |w| w.surface.size()))
            }
        };
        let scene = ui::Scene {
            stage,
            screen,
            wall_clock: Local::now().naive_local(),
            now,
            caption: &self.caption,
            shows_through: platform::CAN_SHOW_THROUGH
                && self.walls.first().is_some_and(|w| !w.has_picture),
        };
        if let Some(folder) = &self.options.capture {
            match settings.capture(gpu, &mut self.cfg, &scene, folder) {
                Ok(false) => {}
                Ok(true) => event_loop.exit(),
                Err(err) => {
                    self.failure = Some(err);
                    event_loop.exit();
                }
            }
            return;
        }
        match settings.draw(gpu, &mut self.cfg, &scene) {
            Ok(actions) => {
                for action in actions {
                    self.perform(event_loop, action);
                }
            }
            Err(err) => log::error!("settings window: {err:#}"),
        }
        self.config_changed(event_loop, &before);
    }

    fn perform(&mut self, event_loop: &ActiveEventLoop, action: ui::Action) {
        let dialog = || {
            let dialog = rfd::FileDialog::new();
            match &self.settings {
                Some(s) => dialog.set_parent(&s.window),
                None => dialog,
            }
        };
        match action {
            ui::Action::PickFile => {
                let mut kinds = vec!["jpg", "jpeg", "png", "webp", "bmp"];
                if cfg!(target_os = "macos") {
                    kinds.extend(["heic", "heif", "avif", "tif", "tiff"]);
                }
                if let Some(path) = dialog().add_filter("Pictures", &kinds).pick_file() {
                    self.cfg.background.file = Some(path);
                }
            }
            ui::Action::PickFolder => {
                if let Some(path) = dialog().pick_folder() {
                    self.cfg.background.folder = Some(path);
                }
            }
            ui::Action::PickFont => {
                let path = dialog().add_filter("Fonts", &["ttf", "otf"]).pick_file();
                match path.map(|p| font::load(FontChoice::Custom, Some(&p), 400.0).map(|_| p)) {
                    Some(Ok(path)) => self.cfg.clock.custom_font = Some(path),
                    Some(Err(err)) => self.caption = Err(format!("{err:#}")),
                    None if self.cfg.clock.custom_font.is_none() => {
                        self.cfg.clock.font = FontChoice::Inter;
                    }
                    None => {}
                }
            }
            ui::Action::NextPicture => self.feed.next(),
            ui::Action::OpenConfig => {
                self.save();
                if let Err(err) = ui::reveal(&self.paths.config) {
                    log::warn!("{err:#}");
                }
            }
            ui::Action::Autostart(on) => {
                if let Err(err) = set_autostart(on) {
                    log::error!("autostart: {err:#}");
                    self.cfg.system.autostart = !on;
                }
            }
            ui::Action::Quit => event_loop.exit(),
        }
    }

    fn config_changed(&mut self, event_loop: &ActiveEventLoop, before: &Config) {
        if let Some(tray) = &mut self.tray {
            tray.sync(&self.cfg, self.paused);
        }
        if self.cfg == *before {
            return;
        }
        self.cfg.sanitize();
        self.save_at = Some(self.now() + 0.5);
        if self.cfg.system.monitors != before.system.monitors {
            self.build_walls(event_loop);
        } else if self.cfg.background != before.background {
            self.request_pictures();
            self.refresh_stages();
        }
        self.redraw();
    }

    fn save(&mut self) {
        self.save_at = None;
        if let Err(err) = self.cfg.save(&self.paths.config) {
            log::error!("cannot save {}: {err:#}", self.paths.config.display());
        }
    }
}

/// Seconds until the picture changes next; between those moments the GPU stays asleep.
pub struct Pace {
    /// For continuous motion, infinite if there is none.
    pub step: f64,
    /// Until the next second or minute.
    pub tick: f64,
}

pub fn pace(cfg: &Config, wall_clock: NaiveDateTime, animating: bool, fps: f64) -> Pace {
    let c = &cfg.clock;
    let b = &cfg.background;
    let fast = animating
        || c.blink_colon
        || c.precision.decimals() > 0
        || c.style.is_animated()
        || c.style == crate::config::Style::Water
        || (b.source == Source::Animated && b.speed > 0.0)
        || (b.drift && !matches!(b.source, Source::Animated | Source::Solid));
    let step = if fast {
        1.0 / fps
    } else if c.style.is_glass() && cfg.glass.shimmer > 0.0 {
        1.0 / fps.min(30.0) // the light drifts slowly
    } else {
        f64::INFINITY
    };
    let fraction = (wall_clock.nanosecond() % 1_000_000_000) as f64 / 1e9;
    let tick = match c.precision {
        Precision::Minutes => 60.0 - wall_clock.second() as f64 - fraction,
        _ => 1.0 - fraction,
    } + 0.001;
    Pace { step, tick }
}

fn set_autostart(on: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    let launcher = auto_launch::AutoLaunchBuilder::new()
        .set_app_name("Glasstime")
        .set_app_path(&exe.to_string_lossy())
        .set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent)
        .set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser)
        .build()?;
    if on {
        launcher.enable()?
    } else {
        launcher.disable()?
    }
    Ok(())
}
