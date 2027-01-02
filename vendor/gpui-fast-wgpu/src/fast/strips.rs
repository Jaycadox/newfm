//! NewFM: surfaces of a window that hold content the compositor moves.
//!
//! They are drawn with the window's own pipelines, device and sprite atlas.
//! Only what belongs to one surface, its tiles, depth and bind groups, is kept
//! apart, so starting a scroll creates a swapchain and nothing slower.

use crate::fast::frame::FrameState;
use crate::wgpu_renderer::{RendererState, SurfaceFormats, create_surface};
use crate::{WgpuRenderer, WgpuSurfaceConfig};
use anyhow::Context as _;
use gpui::{DevicePixels, Scene, Size};
use raw_window_handle::HasWindowHandle;

pub struct StripSurface {
    // Dropped before the swapchain it drew to.
    state: FrameState,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl WgpuRenderer {
    /// Creates a surface this renderer can draw strips on.
    pub fn create_strip<W: HasWindowHandle>(
        &self,
        window: &W,
        config: WgpuSurfaceConfig,
    ) -> anyhow::Result<StripSurface> {
        let handle = window
            .window_handle()
            .map_err(|e| anyhow::anyhow!("Failed to get window handle: {e}"))?;
        let context = self.context.as_ref().context("no shared GPU context")?;
        let context = context.borrow();
        let context = context.as_ref().context("the GPU context is gone")?;
        let RendererState::Ready { core, .. } = &self.state else {
            anyhow::bail!("the window has no surface");
        };
        let surface = create_surface(&context.instance, handle.as_raw())?;
        let modes = surface.get_capabilities(&context.adapter).present_modes;
        // Anything else waits for frames of a surface that, as a synchronized
        // one, shows none until its window does.
        anyhow::ensure!(
            modes.contains(&wgpu::PresentMode::Mailbox),
            "strips need mailbox presentation"
        );
        let config = wgpu::SurfaceConfiguration {
            width: config.size.width.0.max(1) as u32,
            height: config.size.height.0.max(1) as u32,
            present_mode: wgpu::PresentMode::Mailbox,
            // The window's pipelines leave premultiplied colour on a clear
            // target whichever way the window itself is blended.
            alpha_mode: self.transparent_alpha_mode,
            ..self.surface_config.clone()
        };
        crate::fast::surface_config::configure(&surface, &core.resources.device, &config)?;
        Ok(StripSurface {
            state: FrameState::default(),
            surface,
            config,
        })
    }

    /// Draws `scene` on `strip` and commits it. False if nothing was shown.
    pub fn draw_strip(
        &mut self,
        strip: &mut StripSurface,
        size: Size<DevicePixels>,
        scene: &Scene,
    ) -> bool {
        let RendererState::Ready { core, .. } = &mut self.state else {
            return false;
        };
        let (width, height) = (size.width.0.max(1) as u32, size.height.0.max(1) as u32);
        if width.max(height) > self.max_texture_size {
            return false;
        }
        let device = &core.resources.device;
        if (strip.config.width, strip.config.height) != (width, height) {
            (strip.config.width, strip.config.height) = (width, height);
            strip.surface.configure(device, &strip.config);
        }
        let mut frame = None;
        for _ in 0..2 {
            match strip.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(texture) => {
                    frame = Some(texture);
                    break;
                }
                wgpu::CurrentSurfaceTexture::Suboptimal(texture) => drop(texture),
                wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {}
                _ => return false,
            }
            strip.surface.configure(device, &strip.config);
        }
        let Some(frame) = frame else { return false };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(SurfaceFormats::of(&strip.config).view),
            ..Default::default()
        });
        std::mem::swap(&mut core.fast_frame, &mut strip.state);
        let drawn = core.render_frame(scene, &view, size, wgpu::Color::TRANSPARENT, None);
        std::mem::swap(&mut core.fast_frame, &mut strip.state);
        if let Err(error) = drawn {
            log::error!("drawing a strip: {error:#}");
            return false;
        }
        core.resources.queue.present(frame);
        true
    }
}

/// Notes a frame that only moved content, for tests and measurements.
pub fn trace_moved() {
    if let Some(at) = crate::wgpu_renderer::trace_clock() {
        eprint_line(format!("NewFM draw {} 0 0 0 0 0 0\n", at.as_micros()));
    }
}

/// One write for the whole line. `eprintln!` makes one for every part of it.
pub(crate) fn eprint_line(line: String) {
    use std::io::Write as _;
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}
