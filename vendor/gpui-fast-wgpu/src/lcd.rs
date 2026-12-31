//! Filter an outline sampled at physical stripe resolution, once per atlas miss.
//! The filter is symmetric and colour balanced (8 + 77 ≈ 86). The taps sum
//! to 256 so opaque interiors stay opaque. Uses FreeType's default LCD
//! weights before chroma reduction. The shader handles BGR output order.
use std::sync::atomic::{AtomicU8, Ordering};

// A process-wide preference, like GPUI's text rendering mode. Read once
// per frame. The atlas always stores logical RGB and survives order changes.
static ORDER: AtomicU8 = AtomicU8::new(0);

/// Override display detection. Some(true) selects BGR, Some(false) RGB.
pub fn set_lcd_override(bgr: Option<bool>) {
    ORDER.store(bgr.map_or(0, |b| 1 + b as u8), Ordering::Relaxed);
}

/// Return the user-selected LCD order, or None for display detection.
pub fn lcd_override() -> Option<bool> {
    match ORDER.load(Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

use swash::scale::image::{Content, Image};

pub(crate) fn filter(image: &mut Image) {
    let p = &mut image.placement;
    if p.width == 0 || p.height == 0 {
        return;
    }
    // x is in thirds of a device pixel. Include the two-tap halo on both
    // sides, rounding outwards even for negative bearings and italic swashes.
    let left = (p.left - 2).div_euclid(3);
    let start = (p.left - 3 * left) as usize;
    let stride = p.width as usize;
    let width = (start + stride + 2).div_ceil(3);
    let mut pixels = Vec::with_capacity(width * p.height as usize * 4);
    let mut line = vec![0u8; width * 3 + 4];
    for src in image.data.chunks_exact(stride) {
        line[start + 2..start + 2 + stride].copy_from_slice(src);
        for s in line.windows(7).step_by(3) {
            let sample = |i: usize| {
                let pair = |a: usize, b: usize| s[a] as u16 + s[b] as u16;
                ((8 * pair(i, i + 4) + 77 * pair(i + 1, i + 3) + 86 * s[i + 2] as u16 + 128) >> 8)
                    as u8
            };
            // Keep 5/8 of the stripe separation. Mix the rest towards
            // average coverage to tame colour fringes at high contrast.
            let [r, g, b] = [0, 1, 2].map(|i| sample(i) as u16);
            let sum = r + g + b + 4;
            let mix = |v: u16| ((5 * v + sum) >> 3) as u8;
            pixels.extend_from_slice(&[mix(r), mix(g), mix(b), 255]);
        }
    }
    p.width = width as u32;
    p.left = left;
    image.content = Content::SubpixelMask;
    image.data = pixels;
}
