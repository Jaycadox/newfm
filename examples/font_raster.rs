//! Measure atlas misses only, leaving system font discovery and shaping out.
use gpui::{PlatformTextSystem, RenderGlyphParams, font, point, px};
use gpui_renderer_wgpu::CosmicTextSystem;
use std::time::Instant;
fn main() {
    let system = CosmicTextSystem::new("sans-serif");
    let family = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "DejaVu Sans".into());
    let font_id = system.font_id(&font(family)).unwrap();
    for lcd in [false, true] {
        let mut params = vec![];
        for ch in '!'..='~' {
            let glyph_id = system.glyph_for_char(font_id, ch).unwrap();
            for phase in 0..4 {
                params.push(RenderGlyphParams {
                    font_id,
                    glyph_id,
                    font_size: px(12.5),
                    subpixel_variant: point(phase, 0),
                    scale_factor: 1.,
                    is_emoji: false,
                    subpixel_rendering: lcd,
                    dilation: 0,
                });
            }
        }
        let mut times = vec![];
        let mut bytes = 0;
        for _ in 0..41 {
            bytes = 0;
            let start = Instant::now();
            for p in &params {
                let bounds = system.glyph_raster_bounds(p).unwrap();
                let (_, data) = system.rasterize_glyph(p, bounds).unwrap();
                bytes += std::hint::black_box(data).len();
            }
            times.push(start.elapsed());
        }
        times.sort();
        println!(
            "LCD {lcd}, {} misses, median {:?}, {bytes} atlas bytes",
            params.len(),
            times[20]
        );
    }
}
