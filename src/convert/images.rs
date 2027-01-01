use super::*;
use fast_image_resize::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, RgbaImage};
fn decode(input: &Path, width: Option<u32>) -> Result<RgbaImage> {
    let ext = extension(input);
    if let Some(fmt @ ("svg" | "psd" | "jp2")) = thumbs::format(&ext) {
        return thumbs::convert_source(input, fmt, width.unwrap_or(4096).min(8192))
            .context("Image could not be rasterized within preview limits");
    }
    if matches!(
        ext.as_str(),
        "avif"
            | "heif"
            | "heic"
            | "jxl"
            | "dng"
            | "cr2"
            | "cr3"
            | "arw"
            | "nef"
            | "raf"
            | "orf"
            | "rw2"
    ) {
        let mut cmd = std::process::Command::new("magick");
        cmd.args([
            "-limit", "memory", "256MiB", "-limit", "disk", "0", "-limit", "thread", "2",
        ])
        .arg(input)
        .args(["-auto-orient", "png:-"]);
        let bytes = crate::helper::output(&mut cmd, 35, 128 << 20)
            .context("ImageMagick could not decode this image")?;
        return read(image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?);
    }
    read(image::ImageReader::open(input)?.with_guessed_format()?)
}
fn read<R: std::io::BufRead + Seek>(mut reader: image::ImageReader<R>) -> Result<RgbaImage> {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(384 << 20);
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    ensure!(
        u64::from(w) * u64::from(h) <= 64_000_000,
        "Image exceeds 64 MP"
    );
    let orientation = decoder.orientation()?;
    let mut frame = DynamicImage::from_decoder(decoder)?;
    frame.apply_orientation(orientation);
    Ok(frame.into_rgba8())
}
/// JPEG has no alpha channel. Composite over white and pack forward in the
/// source allocation, avoiding another RGB buffer for full-resolution images.
fn flatten(im: RgbaImage) -> image::RgbImage {
    let (w, h) = im.dimensions();
    let mut raw = im.into_raw();
    let mut to = 0;
    for at in (0..raw.len()).step_by(4) {
        let a = u32::from(raw[at + 3]);
        for ch in 0..3 {
            let v = raw[at + ch];
            raw[to + ch] = if a == 255 {
                v
            } else {
                ((u32::from(v) * a + 255 * (255 - a) + 127) / 255) as u8
            };
        }
        to += 3;
    }
    raw.truncate(to);
    image::RgbImage::from_raw(w, h, raw).unwrap()
}
fn jpeg(img: &image::RgbImage, q: u8, path: &Path) -> Result<()> {
    let mut out = std::io::BufWriter::new(fs::File::create(path)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(img)?;
    out.flush()?;
    Ok(())
}
/// Count JPEG bytes while retaining small, usable encodes. Stop losing
/// candidates early. Only the lowest quality needs its full length for
/// estimating how much to resize. No trial writes reach the destination.
struct Trial<'a> {
    progress: &'a Progress,
    bytes: Vec<u8>,
    total: u64,
    limit: u64,
    measure: bool,
}
impl Write for Trial<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.progress.cancelled() {
            return Err(std::io::ErrorKind::Other.into());
        }
        self.total += data.len() as u64;
        if self.total > self.limit && !self.measure {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        if self.total <= self.limit.min(8 << 20) {
            self.bytes.extend_from_slice(data);
        } else {
            self.bytes.clear();
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Trial<'_> {
    fn encode(&mut self, rgb: &image::RgbImage, q: u8, measure: bool) -> Result<bool> {
        self.total = 0;
        self.measure = measure;
        self.bytes.clear();
        self.progress.check()?;
        let result = {
            let mut writer = std::io::BufWriter::with_capacity(32 << 10, &mut *self);
            let result = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, q)
                .encode_image(rgb)
                .and_then(|_| writer.flush().map_err(Into::into));
            // Do not retry the final partial buffer on a deliberate early stop.
            let _ = writer.into_parts();
            result
        };
        self.progress.check()?;
        if self.total > self.limit && !measure {
            return Ok(false);
        }
        result?;
        Ok(self.total <= self.limit)
    }
}
fn fit_jpeg(
    mut rgb: image::RgbImage,
    high: u8,
    limit: u64,
    out: &Path,
    progress: &Progress,
) -> Result<()> {
    const LOW: u8 = 16;
    let mut trial = Trial {
        progress,
        bytes: vec![],
        total: 0,
        limit,
        measure: false,
    };
    let mut best = vec![];
    for attempt in 0..7 {
        // Most requested targets fit at the selected quality. A tiny budget
        // relative to the image area benefits from measuring the floor first.
        let small = limit < rgb.width() as u64 * rgb.height() as u64 / 40;
        let fits = !small && trial.encode(&rgb, high, false)?;
        let q = if fits {
            best = trial.bytes;
            high
        } else if trial.encode(&rgb, LOW, true)? {
            let (mut lo, mut hi) = (LOW, if small { high + 1 } else { high });
            std::mem::swap(&mut best, &mut trial.bytes);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if trial.encode(&rgb, mid, false)? {
                    lo = mid;
                    std::mem::swap(&mut best, &mut trial.bytes);
                } else {
                    hi = mid;
                }
            }
            lo
        } else {
            let scale = ((limit as f64 / trial.total as f64).sqrt() * 0.92).clamp(0.1, 0.88);
            let width = ((rgb.width() as f64 * scale) as u32).max(1);
            let height = ((rgb.height() as f64 * scale) as u32).max(1);
            if rgb.dimensions() == (width, height) {
                break;
            }
            rgb = thumbs::resize_to(
                DynamicImage::ImageRgb8(rgb),
                width,
                height,
                FilterType::Bilinear,
            )
            .context("Resize failed")?
            .into_rgb8();
            progress.set("Fitting size", 0.42 + 0.07 * attempt as f32);
            continue;
        };
        progress.check()?;
        if !best.is_empty() {
            fs::write(out, best)?;
        } else {
            jpeg(&rgb, q, out)?;
        }
        return Ok(());
    }
    bail!("Image cannot fit the target")
}

pub(super) fn transform(mut im: RgbaImage, opts: &Options) -> Result<RgbaImage> {
    if let Some([x, y, w, h]) = opts.crop {
        ensure!(
            x.saturating_add(w) <= im.width() && y.saturating_add(h) <= im.height(),
            "Crop is outside the image"
        );
        im = image::imageops::crop_imm(&im, x, y, w, h).to_image()
    }
    let max = if opts.format == "ico" { 256 } else { 32768 };
    if let Some(w) = opts.width.filter(|v| *v != im.width()) {
        let h = ((im.height() as u64 * w as u64) / im.width().max(1) as u64).max(1);
        ensure!(h <= 32768 && w as u64 * h <= 64_000_000, "Output too large");
        im = thumbs::resize_to(
            DynamicImage::ImageRgba8(im),
            w,
            h as u32,
            FilterType::Lanczos3,
        )
        .context("Resize failed")?
        .into_rgba8()
    }
    if im.width().max(im.height()) > max {
        im = DynamicImage::ImageRgba8(im)
            .thumbnail(max, max)
            .into_rgba8()
    }
    Ok(im)
}

pub(super) fn export(
    input: &Path,
    out: &Path,
    opts: &Options,
    progress: &Progress,
    page: Option<RgbaImage>,
) -> Result<()> {
    let im = if let Some(page) = page {
        page
    } else {
        decode(input, opts.width)?
    };
    progress.check()?;
    let im = transform(im, opts)?;
    progress.set("Encoding image", 0.35);
    if opts.format == "jpg" {
        let rgb = flatten(im);
        let high = opts.quality.pick([58, 82, 93, 98]) as u8;
        let Some(limit) = opts.limit else {
            jpeg(&rgb, high, out)?;
            return Ok(());
        };
        return fit_jpeg(rgb, high, limit, out, progress);
    }
    let format = ImageFormat::from_extension(&opts.format).context("Unsupported image format")?;
    let mut frame = DynamicImage::ImageRgba8(im);
    for step in 0..7 {
        progress.check()?;
        let mut file = std::io::BufWriter::new(fs::File::create(out)?);
        if format == ImageFormat::Pnm {
            DynamicImage::ImageRgb8(frame.to_rgb8()).write_to(&mut file, format)?
        } else {
            frame.write_to(&mut file, format)?;
        }
        file.flush()?;
        let n = file.get_ref().metadata()?.len();
        let Some(limit) = opts.limit.filter(|b| n > *b) else {
            break;
        };
        let scale = ((limit as f64 / n as f64).sqrt() * 0.94).clamp(0.05, 0.9);
        let w = ((frame.width() as f64 * scale) as u32).max(1);
        let h = ((frame.height() as f64 * scale) as u32).max(1);
        frame = thumbs::resize_to(frame, w, h, FilterType::Lanczos3).context("Resize failed")?;
        progress.set("Fitting size", 0.4 + step as f32 * 0.07);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alpha_and_budget_fit_preserve_the_best_candidate() -> Result<()> {
        let im =
            RgbaImage::from_raw(3, 1, vec![1, 99, 206, 255, 0, 0, 0, 128, 255, 0, 32, 0]).unwrap();
        assert_eq!(
            flatten(im).into_raw(),
            [1, 99, 206, 127, 127, 127, 255, 255, 255]
        );
        let tmp = tempfile::tempdir()?;
        let dst = tmp.path().join("small.jpg");
        let sample = image::RgbImage::from_fn(540, 360, |x, y| {
            image::Rgb([(x ^ y) as u8, (x / 2) as u8, (x * y) as u8])
        });
        let progress = Progress::default();
        let mut ideal = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut ideal, 82).encode_image(&sample)?;
        fit_jpeg(sample.clone(), 82, ideal.len() as u64, &dst, &progress)?;
        assert_eq!(fs::read(&dst)?, ideal);
        fit_jpeg(sample, 82, 2000, &dst, &progress)?;
        assert!(fs::metadata(&dst)?.len() <= 2000);
        assert!(image::open(&dst)?.width() < 540);
        let mut counts = Trial {
            progress: &progress,
            bytes: vec![],
            total: 0,
            limit: 10 << 20,
            measure: false,
        };
        for _ in 0..300 {
            counts.write_all(&[3; 32768])?;
        }
        assert!(counts.bytes.is_empty());
        assert_eq!(counts.total, 300 * 32768);
        progress.cancel();
        assert!(counts.write_all(b"x").is_err());
        Ok(())
    }
    #[test]
    #[ignore = "release export benchmark using generated pixels"]
    fn image_export_cost() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dst = tmp.path().join("target.jpg");
        let image = RgbaImage::from_fn(2688, 1512, |x, y| {
            let noise = (x.wrapping_mul(52523) ^ y.wrapping_mul(92199))
                .wrapping_mul(1664525)
                .rotate_left(7);
            let v = (x / 3 + y / 4 + (noise & 31)) as u8;
            image::Rgba([
                v,
                v.wrapping_add((y / 14) as u8),
                v.wrapping_add((x / 21) as u8),
                255,
            ])
        });
        for (width, limit) in [
            (Some(804), None),
            (None, Some(5 << 20)),
            (Some(1100), Some(85_000)),
            (None, Some(35_000)),
        ] {
            let opts = Options {
                format: "jpg".into(),
                width,
                limit,
                ..Default::default()
            };
            let mut times = vec![];
            for _ in 0..3 {
                let page = image.clone();
                let start = std::time::Instant::now();
                export(
                    Path::new("synthetic.png"),
                    &dst,
                    &opts,
                    &Progress::default(),
                    Some(page),
                )?;
                times.push(start.elapsed());
            }
            times.sort();
            let size = fs::metadata(&dst)?.len();
            assert!(limit.is_none_or(|n| size <= n));
            eprintln!(
                "width {width:?} cap {limit:?} · {:?} · {size} bytes · median {:.2?}",
                image::image_dimensions(&dst)?,
                times[1]
            );
        }
        Ok(())
    }
}
