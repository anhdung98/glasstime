//! A window surface that survives resizes and lost devices.

use std::sync::Arc;

use anyhow::{Context, Result};
use winit::window::Window;

use crate::gpu::Gpu;

/// Logs steps that hold up the event loop, the thing users notice as stutter.
pub struct Watch(std::time::Instant);

impl Watch {
    pub fn start() -> Self {
        Self(std::time::Instant::now())
    }

    pub fn step(&mut self, name: &str) {
        let took = self.0.elapsed();
        if took.as_millis() >= 50 {
            log::debug!("slow: {name} took {took:?}");
        }
        self.0 = std::time::Instant::now();
    }
}

pub struct Surface {
    surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    /// How long the GPU kept us waiting for the last frame, in seconds.
    waited: f64,
}

impl Surface {
    pub fn new(gpu: &Gpu, window: Arc<Window>, transparent: bool) -> Result<Self> {
        let size = window.inner_size();
        let surface = gpu.instance.create_surface(window)?;
        let caps = surface.get_capabilities(&gpu.adapter);
        // All blending happens in gamma space, as design tools do, so avoid sRGB formats.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm)
            })
            .or(caps.formats.first().copied())
            .context("the GPU cannot draw to this window")?;
        // The app paces itself; Mailbox avoids stalling one display while waiting for another.
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let see_through =
            [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::PostMultiplied];
        let alpha_mode = see_through
            .into_iter()
            .find(|m| transparent && caps.alpha_modes.contains(m))
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&gpu.device, &config);
        Ok(Self { surface, config, waited: 0.0 })
    }

    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    pub fn resize(&mut self, gpu: &Gpu, size: [u32; 2]) {
        if size != self.size() && size[0] > 0 && size[1] > 0 {
            [self.config.width, self.config.height] = size;
            self.surface.configure(&gpu.device, &self.config);
        }
    }

    /// Extra rest before the next animation frame, so that a GPU which cannot keep up still has
    /// time for other programs. Waits of up to two refreshes are ordinary.
    pub fn rest(&self) -> f64 {
        if self.waited > 0.035 { (self.waited * 2.0).min(1.0) } else { 0.0 }
    }

    /// The next texture to draw into, or `None` if this frame should be skipped.
    pub fn acquire(&mut self, gpu: &Gpu) -> Option<wgpu::SurfaceTexture> {
        let started = std::time::Instant::now();
        let texture = self.next_texture(gpu);
        self.waited = started.elapsed().as_secs_f64();
        texture
    }

    fn next_texture(&mut self, gpu: &Gpu) -> Option<wgpu::SurfaceTexture> {
        use wgpu::CurrentSurfaceTexture as Current;
        for _ in 0..2 {
            match self.surface.get_current_texture() {
                Current::Success(texture) | Current::Suboptimal(texture) => return Some(texture),
                Current::Outdated | Current::Lost => {
                    self.surface.configure(&gpu.device, &self.config);
                }
                _ => return None,
            }
        }
        None
    }
}
