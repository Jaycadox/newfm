//! Stream composited frames and keep at most one previous output canvas
//! for lossless tile comparisons, independent of animation length.
use super::*;
use image::{AnimationDecoder, ImageDecoder, RgbaImage};
use std::io::{BufReader, BufWriter, SeekFrom};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Original,
    Forever,
    Once,
    First,
}

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub count: u32,
    pub plays: u32, // zero is infinite
    pub width: u32,
    pub height: u32,
}

pub fn candidate(path: &Path) -> bool {
    matches!(extension(path).as_str(), "png" | "apng" | "gif" | "webp")
}

pub fn output_format(format: &str) -> bool {
    matches!(format, "gif" | "png" | "webp")
}

fn inspect(input: &Path, progress: &Progress) -> Result<Option<Info>> {
    if !candidate(input) {
        return Ok(None);
    }
    let file = fs::File::open(input)?;
    let mut reader = BufReader::new(file);
    let info = match extension(input).as_str() {
        "gif" => {
            let mut options = gif::DecodeOptions::new();
            options.skip_frame_decoding(true);
            options.check_frame_consistency(true);
            let mut gif = options.read_info(reader)?;
            let mut count = 0;
            while gif.next_frame_info()?.is_some() {
                progress.check()?;
                count += 1;
                ensure!(count <= 100_000, "Animation exceeds 100,000 frames");
            }
            let plays = match gif.repeat() {
                gif::Repeat::Infinite => 0,
                gif::Repeat::Finite(repeats) => u32::from(repeats) + 1,
            };
            Info {
                count,
                plays,
                width: gif.width().into(),
                height: gif.height().into(),
            }
        }
        "png" | "apng" => {
            let mut decoder = png::Decoder::new(&mut reader);
            decoder.set_ignore_text_chunk(true);
            decoder.set_ignore_iccp_chunk(true);
            let png = decoder.read_info()?;
            let Some(actl) = png.info().animation_control() else {
                return Ok(None);
            };
            Info {
                count: actl.num_frames,
                plays: actl.num_plays,
                width: png.info().width,
                height: png.info().height,
            }
        }
        "webp" => {
            let web = image_webp::WebPDecoder::new(reader)?;
            if !web.is_animated() {
                return Ok(None);
            }
            let plays = match web.loop_count() {
                image_webp::LoopCount::Forever => 0,
                image_webp::LoopCount::Times(n) => n.get().into(),
            };
            let (width, height) = web.dimensions();
            Info {
                count: web.num_frames(),
                plays,
                width,
                height,
            }
        }
        _ => return Ok(None),
    };
    Ok((info.count > 1).then_some(info))
}

pub fn info(input: &Path) -> Option<Info> {
    if !candidate(input) || input.symlink_metadata().ok()?.len() > 64 << 20 {
        return None;
    }
    inspect(input, &Progress::default()).ok().flatten()
}

fn frames(input: &Path) -> Result<image::Frames<'static>> {
    let read = BufReader::new(fs::File::open(input)?);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(256 << 20);
    Ok(match extension(input).as_str() {
        "gif" => {
            let mut decoder = image::codecs::gif::GifDecoder::new(read)?;
            decoder.set_limits(limits)?;
            decoder.into_frames()
        }
        "webp" => {
            let mut decoder = image::codecs::webp::WebPDecoder::new(read)?;
            decoder.set_limits(limits)?;
            decoder.into_frames()
        }
        _ => image::codecs::png::PngDecoder::with_limits(read, limits)?
            .apng()?
            .into_frames(),
    })
}

fn check_size(w: u32, h: u32, count: u32) -> Result<()> {
    let area = u64::from(w) * u64::from(h);
    ensure!(
        (1..=16_000_000).contains(&area),
        "Animation frames must fit in 16 MP"
    );
    ensure!(
        (2..=100_000).contains(&count) && area * u64::from(count) <= 2_000_000_000,
        "Animation too large. Choose First frame or reduce dimensions."
    );
    Ok(())
}

/// Find the changed rectangle against the previous composited canvas.
/// Whole equal scanlines use a byte comparison. Once both edges differ,
/// interior rows cannot expand the horizontal bounds any further.
fn difference(before: &RgbaImage, after: &RgbaImage) -> (u32, u32, u32, u32) {
    let (w, h) = after.dimensions();
    let stride = w as usize * 4;
    let rows = before
        .as_raw()
        .chunks_exact(stride)
        .zip(after.as_raw().chunks_exact(stride));
    let Some(top) = rows.clone().position(|(a, b)| a != b) else {
        // Keep the frame and its individual delay.
        return (0, 0, 1, 1);
    };
    let end = h as usize - rows.clone().rev().position(|(a, b)| a != b).unwrap();
    let (mut left, mut right) = (w as usize, 0);
    for (a, b) in rows.skip(top).take(end - top) {
        if left > 0
            && let Some(x) = a[..4 * left]
                .chunks_exact(4)
                .zip(b[..4 * left].chunks_exact(4))
                .position(|(a, b)| a != b)
        {
            left = x;
        }
        if right < w as usize
            && let Some(x) = a[4 * right..]
                .rchunks_exact(4)
                .zip(b[4 * right..].rchunks_exact(4))
                .position(|(a, b)| a != b)
        {
            right = w as usize - x;
        }
        if left == 0 && right == w as usize {
            break;
        }
    }
    // WebP stores offsets in pairs of pixels. Including the preceding
    // unchanged row/column is also safe for APNG's source blend.
    let x = (left as u32) & !1;
    let y = (top as u32) & !1;
    (x, y, right as u32 - x, end as u32 - y)
}

type Sink = BufWriter<fs::File>;
enum Encoder {
    Gif(gif::Encoder<Sink>),
    Png(png::Writer<Sink>),
    Webp(Sink),
}

impl Encoder {
    fn new(path: &Path, format: &str, (w, h): (u32, u32), info: Info) -> Result<Self> {
        check_size(w, h, info.count)?;
        let mut sink = BufWriter::new(fs::File::create(path)?);
        let plays = info.plays;
        Ok(match format {
            "gif" => {
                let mut gif = gif::Encoder::new(sink, w.try_into()?, h.try_into()?, &[])?;
                if plays == 0 {
                    gif.set_repeat(gif::Repeat::Infinite)?;
                } else if plays > 1 {
                    gif.set_repeat(gif::Repeat::Finite((plays - 1).try_into()?))?;
                }
                Self::Gif(gif)
            }
            "png" => {
                let mut png = png::Encoder::new(sink, w, h);
                png.set_color(png::ColorType::Rgba);
                png.set_depth(png::BitDepth::Eight);
                png.set_animated(info.count, plays)?;
                png.set_blend_op(png::BlendOp::Source)?;
                png.set_dispose_op(png::DisposeOp::None)?;
                png.validate_sequence(true);
                Self::Png(png.write_header()?)
            }
            "webp" => {
                ensure!(
                    w <= 16384 && h <= 16384,
                    "WebP frames must fit within 16384 × 16384"
                );
                // Extended RIFF with alpha and animation. The final length is
                // backpatched only after the last frame has been written.
                sink.write_all(b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x12\0\0\0")?;
                write24(&mut sink, w - 1)?;
                write24(&mut sink, h - 1)?;
                sink.write_all(b"ANIM\x06\0\0\0\0\0\0\0")?;
                sink.write_all(&u16::try_from(plays)?.to_le_bytes())?;
                Self::Webp(sink)
            }
            _ => bail!("Unsupported animation format"),
        })
    }

    fn push(
        &mut self,
        mut image: RgbaImage,
        ms: u32,
        previous: &mut Option<RgbaImage>,
    ) -> Result<()> {
        // Limit extra retained pixels to 32 MiB, independent of frame count.
        if matches!(self, Self::Gif(_)) || image.len() > 32 << 20 {
            return self.write_frame(&mut image, ms, 0, 0);
        }
        if let Some(old) = previous.take() {
            let (x, y, w, h) = difference(&old, &image);
            drop(old);
            if u64::from(w) * u64::from(h) * 5
                < u64::from(image.width()) * u64::from(image.height()) * 4
            {
                let mut tile = image::imageops::crop_imm(&image, x, y, w, h).to_image();
                self.write_frame(&mut tile, ms, x, y)?;
                *previous = Some(image);
                return Ok(());
            }
        }
        self.write_frame(&mut image, ms, 0, 0)?;
        *previous = Some(image);
        Ok(())
    }

    fn write_frame(&mut self, image: &mut RgbaImage, ms: u32, x: u32, y: u32) -> Result<()> {
        let (w, h) = image.dimensions();
        match self {
            Self::Gif(gif) => {
                let mut frame =
                    gif::Frame::from_rgba_speed(w.try_into()?, h.try_into()?, image.as_mut(), 10);
                frame.delay = ((ms + 5) / 10).max(1).try_into()?;
                frame.dispose = gif::DisposalMethod::Background;
                gif.write_frame(&frame)?;
            }
            Self::Png(png) => {
                let base: u16 = if ms <= 65535 {
                    1000
                } else if ms <= 655350 {
                    100
                } else if ms <= 6553500 {
                    10
                } else {
                    1
                };
                let delay = (u64::from(ms) * u64::from(base) + 500) / 1000;
                png.set_frame_delay(delay.try_into()?, base)?;
                png.reset_frame_position()?;
                png.set_frame_dimension(w, h)?;
                png.set_frame_position(x, y)?;
                png.write_image_data(image)?;
            }
            Self::Webp(sink) => {
                // Use the lossless encoder for the inner bitstream, including
                // its VP8L chunk header and word padding. No blending within
                // the tile, so clearing a pixel back to transparent works.
                let mut still = Vec::new();
                image::codecs::webp::WebPEncoder::new_lossless(&mut still).encode(
                    image,
                    w,
                    h,
                    image::ExtendedColorType::Rgba8,
                )?;
                ensure!(
                    still.get(12..16) == Some(b"VP8L"),
                    "Expected a lossless WebP frame"
                );
                let payload = &still[12..];
                sink.write_all(b"ANMF")?;
                sink.write_all(&u32::try_from(payload.len() + 16)?.to_le_bytes())?;
                write24(sink, x / 2)?;
                write24(sink, y / 2)?;
                write24(sink, w - 1)?;
                write24(sink, h - 1)?;
                write24(sink, ms)?;
                sink.write_all(&[2])?;
                sink.write_all(payload)?;
            }
        }
        Ok(())
    }
    fn finish(self) -> Result<()> {
        match self {
            Self::Gif(gif) => gif.into_inner()?.flush()?,
            Self::Png(png) => png.finish()?,
            Self::Webp(mut sink) => {
                let size =
                    u32::try_from(sink.stream_position()? - 8).context("WebP exceeds 4 GiB")?;
                sink.seek(SeekFrom::Start(4))?;
                sink.write_all(&size.to_le_bytes())?;
                sink.flush()?;
            }
        }
        Ok(())
    }
}
fn write24(sink: &mut Sink, v: u32) -> Result<()> {
    ensure!(v < 1 << 24, "Value exceeds WebP limits");
    sink.write_all(&v.to_le_bytes()[..3])?;
    Ok(())
}

/// Return false for a normal still, or when the user deliberately asks for one.
pub(super) fn export(
    input: &Path,
    out: &Path,
    options: &Options,
    progress: &Progress,
) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    if options.playback == Playback::First || !output_format(&options.format) || !candidate(input) {
        return Ok(false);
    }
    let identity = || -> Result<_> {
        let m = input.symlink_metadata()?;
        ensure!(m.is_file(), "Choose a regular image");
        Ok((m.dev(), m.ino(), m.len(), crate::files::stamp(&m)))
    };
    let original = identity()?;
    let Some(mut info) = inspect(input, progress)? else {
        return Ok(false);
    };
    check_size(info.width, info.height, info.count)?;
    info.plays = match options.playback {
        Playback::Forever => 0,
        Playback::Once => 1,
        _ => info.plays,
    };
    let mut opts = options.clone();
    let (w, h) = match options.crop {
        Some([x, y, w, h]) => {
            ensure!(
                w > 0
                    && h > 0
                    && x.saturating_add(w) <= info.width
                    && y.saturating_add(h) <= info.height,
                "Crop is outside the image"
            );
            (w, h)
        }
        None => (info.width, info.height),
    };
    let mut width = options.width.unwrap_or(w);
    for attempt in 0..6 {
        let height = (u64::from(h) * u64::from(width) / u64::from(w))
            .max(1)
            .try_into()?;
        check_size(width, height, info.count)?;
        opts.width = Some(width);
        progress.check()?;
        ensure!(identity()? == original, "Animation changed during export");
        let mut encoder = Encoder::new(out, &opts.format, (width, height), info)?;
        let mut count = 0;
        let mut previous = None;
        // Accumulate the source clock to avoid drifting on fractional delays.
        let mut elapsed = Duration::ZERO;
        let mut written = 0u64;
        let mut last = std::time::Instant::now();
        for frame in frames(input)? {
            progress.check()?;
            let frame = frame?;
            ensure!(
                frame.buffer().dimensions() == (info.width, info.height) && count < info.count,
                "Animation changed while reading"
            );
            let delay = frame.delay();
            let image = images::transform(frame.into_buffer(), &opts)?;
            ensure!(
                image.dimensions() == (width, height),
                "Unexpected frame size"
            );
            let ms = delay_ms(&mut elapsed, &mut written, delay, opts.format == "gif")?;
            encoder.push(image, ms, &mut previous)?;
            count += 1;
            if count == 1 || last.elapsed() >= Duration::from_millis(90) {
                let stage = if attempt == 0 {
                    "Frame"
                } else {
                    "Fitting size  ·  Frame"
                };
                progress.set(
                    format!("{stage} {count} of {}", info.count),
                    0.02 + 0.94 * count as f32 / info.count as f32,
                );
                last = std::time::Instant::now();
            }
        }
        ensure!(
            count == info.count && identity()? == original,
            "Incomplete or changed animation"
        );
        encoder.finish()?;
        let n = out.metadata()?.len();
        let Some(limit) = opts.limit.filter(|limit| n > *limit) else {
            return Ok(true);
        };
        let scale = ((limit as f64 / n as f64).sqrt() * 0.91).clamp(0.05, 0.86);
        let next = ((width as f64 * scale) as u32).max(1);
        if next == width {
            break;
        }
        width = next;
    }
    bail!("Animation cannot fit the target. Choose a larger size or First frame.")
}

fn delay_ms(
    elapsed: &mut Duration,
    written: &mut u64,
    delay: image::Delay,
    gif: bool,
) -> Result<u32> {
    *elapsed += Duration::from(delay);
    let quantum = if gif { 10 } else { 1 };
    let us = elapsed.as_micros() as u64;
    let target = (us + 500 * quantum) / (1000 * quantum) * quantum;
    let ms = target.saturating_sub(*written).max(quantum);
    *written += ms;
    Ok(ms.try_into()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    fn changing(i: u32) -> RgbaImage {
        RgbaImage::from_fn(389, 231, |x, y| {
            if (193..205).contains(&x) && (y == 113 || (i == 3 && y == 223)) {
                return if i % 2 == 0 {
                    Rgba([0, 0, 0, 0])
                } else {
                    Rgba([190, 21, 55, 255])
                };
            }
            let v = (x * 1315423 ^ y * 422313).wrapping_mul(134775813);
            Rgba([v as u8, (v >> 8) as u8, (v >> 16) as u8, 255])
        })
    }

    #[test]
    fn repeated_and_partial_frames_clear_pixels_in_both_lossless_formats() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for format in ["png", "webp"] {
            let path = tmp.path().join(format!("delta.{format}"));
            let info = Info {
                count: 6,
                plays: 0,
                width: 389,
                height: 231,
            };
            let mut writer = Encoder::new(&path, format, (389, 231), info)?;
            let mut previous = None;
            let ids = [0, 1, 1, 2, 3, 0];
            for i in ids {
                writer.push(changing(i), 70, &mut previous)?;
            }
            writer.finish()?;
            let mut frames = frames(&path)?;
            for i in ids {
                let got = frames.next().unwrap()?.into_buffer();
                let expected = changing(i);
                assert_eq!(got.dimensions(), expected.dimensions());
                assert!(got == expected, "{format} frame {i}");
            }
            assert!(frames.next().is_none());
            assert!(fs::metadata(&path)?.len() < 400_000);
        }
        Ok(())
    }
    #[test]
    #[ignore = "release lossless animation benchmark"]
    fn delta_cost() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for format in ["png", "webp"] {
            for diff in [false, true] {
                let path = tmp.path().join(format!("delta.{format}"));
                let info = Info {
                    count: 32,
                    plays: 0,
                    width: 389,
                    height: 231,
                };
                let mut writer = Encoder::new(&path, format, (389, 231), info)?;
                let mut previous = None;
                let start = std::time::Instant::now();
                for i in 0..info.count {
                    if !diff {
                        previous = None;
                    }
                    writer.push(changing(i % 4), 100, &mut previous)?;
                }
                writer.finish()?;
                eprintln!(
                    "{format} delta={diff} {:.2?} {} bytes",
                    start.elapsed(),
                    path.metadata()?.len()
                );
            }
        }
        Ok(())
    }
    fn pattern(dir: &Path, path: &str) -> Result<PathBuf> {
        let path = dir.join(path);
        let info = Info {
            count: 3,
            plays: 4,
            width: 72,
            height: 50,
        };
        let mut writer = Encoder::new(&path, "gif", (72, 50), info)?;
        for (i, ms) in [70, 130, 260].into_iter().enumerate() {
            let im = RgbaImage::from_fn(72, 50, |x, y| {
                let mut px = [0, 0, 0, 255];
                px[i] = 255;
                if x < 20 + i as u32 * 5 && y < 25 {
                    px = [0; 4];
                }
                Rgba(px)
            });
            writer.push(im, ms, &mut None)?;
        }
        writer.finish()?;
        Ok(path)
    }

    #[test]
    fn animation_roundtrip_preserves_frames_timing_transparency_crop_and_plays() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut input = pattern(d.path(), "source.gif")?;
        let progress = Progress::default();
        for (i, format) in ["webp", "png", "gif"].into_iter().enumerate() {
            let mut opts = Options {
                format: format.into(),
                ..Default::default()
            };
            if i == 0 {
                opts.crop = Some([4, 2, 60, 40]);
                opts.width = Some(30);
            }
            let output = d.path().join(format!("converted.{format}"));
            run(&input, &output, &opts, &progress)?;
            let meta = info(&output).unwrap();
            assert_eq!(
                (meta.width, meta.height, meta.count, meta.plays),
                (30, 20, 3, 4)
            );
            let frames = frames(&output)?.collect_frames()?;
            assert_eq!(frames.len(), 3);
            for (j, frame) in frames.iter().enumerate() {
                assert_eq!(frame.buffer().get_pixel(1, 1)[3], 0);
                assert!(frame.buffer().get_pixel(26, 14)[j] > 240);
                assert_eq!(Duration::from(frame.delay()).as_millis(), [70, 130, 260][j]);
            }
            input = output;
        }
        Ok(())
    }
    #[test]
    fn still_choice_and_loop_overrides_are_explicit() -> Result<()> {
        let d = tempfile::tempdir()?;
        let input = pattern(d.path(), "source.gif")?;
        for (i, playback) in [Playback::Once, Playback::Forever, Playback::First]
            .into_iter()
            .enumerate()
        {
            let opts = Options {
                format: "png".into(),
                playback,
                ..Default::default()
            };
            let path = d.path().join(format!("out{i}.png"));
            run(&input, &path, &opts, &Progress::default())?;
            assert_eq!(info(&path).map(|v| v.plays), [Some(1), Some(0), None][i]);
        }
        let bad = d.path().join("bad.gif");
        let data = fs::read(&input)?;
        fs::write(&bad, &data[..data.len() / 2])?;
        let out = d.path().join("bad.webp");
        let opts = Options {
            format: "webp".into(),
            ..Default::default()
        };
        assert!(run(&bad, &out, &opts, &Progress::default()).is_err());
        assert!(!out.exists());
        Ok(())
    }
}
