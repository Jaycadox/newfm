// Modified by Longbridge for gpui-fast.
mod cosmic_text_system;
mod lcd;
mod backdrop;
pub use backdrop::{backdrop, enable_backdrops};
pub use lcd::{lcd_override, set_lcd_override};
mod fast;
mod wgpu_atlas;
mod wgpu_context;
mod wgpu_renderer;

pub use cosmic_text_system::*;
pub use fast::dynamic_textures::WgpuDynamicTexture;
#[cfg(not(target_family = "wasm"))]
pub use fast::strips::{StripSurface, trace_moved};
#[cfg(not(target_family = "wasm"))]
pub use fast::wgpu_context::{release_gpu_context, wgpu_context};
pub use wgpu;
pub use wgpu_atlas::*;
pub use wgpu_context::*;
#[cfg(all(not(target_family = "wasm"), any(test, feature = "headless-renderer")))]
pub use wgpu_renderer::WgpuHeadlessRenderer;
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};

thread_local! {
    static PRESENTED: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

/// A one-shot notification after a real surface is submitted. The renderer
/// can skip a frame, for example while the compositor hides a window.
pub fn after_next_present(callback: Box<dyn FnOnce()>) {
    PRESENTED.set(Some(callback));
}
