use super::*;
use image::{DynamicImage, ImageDecoder, ImageFormat, RgbaImage, imageops::FilterType};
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
fn jpeg(img: &image::RgbImage, q: u8, path: &Path) -> Result<u64> {
    let mut out = std::io::BufWriter::new(fs::File::create(path)?);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q).encode_image(img)?;
    out.flush()?;
    Ok(out.get_ref().metadata()?.len())
}
pub(super) fn export(
    input: &Path,
    out: &Path,
    opts: &Options,
    progress: &Progress,
    page: Option<RgbaImage>,
) -> Result<()> {
    let mut im = if let Some(page) = page {
        page
    } else {
        decode(input, opts.width)?
    };
    progress.check()?;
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
        im = image::imageops::resize(&im, w, h as u32, FilterType::Lanczos3)
    }
    if im.width().max(im.height()) > max {
        im = DynamicImage::ImageRgba8(im)
            .thumbnail(max, max)
            .into_rgba8()
    }
    progress.set("Encoding image", 0.35);
    if opts.format == "jpg" {
        for px in im.pixels_mut() {
            let a = u32::from(px[3]);
            if a != 255 {
                for c in &mut px.0[..3] {
                    *c = ((u32::from(*c) * a + 255 * (255 - a) + 127) / 255) as u8
                }
            }
        }
        let mut rgb = DynamicImage::ImageRgba8(im).into_rgb8();
        let high = opts.quality.pick([58, 82, 93, 98]) as u8;
        let Some(limit) = opts.limit else {
            jpeg(&rgb, high, out)?;
            return Ok(());
        };
        for attempt in 0..6 {
            progress.check()?;
            let (mut a, mut b) = (16, high);
            let mut best = None;
            while a <= b {
                let q = (a + b) / 2;
                let n = jpeg(&rgb, q, out)?;
                if n <= limit {
                    best = Some(q);
                    a = q + 1
                } else {
                    b = q - 1
                }
                progress.check()?
            }
            if let Some(q) = best {
                jpeg(&rgb, q, out)?;
                return Ok(());
            }
            let scale =
                ((limit as f64 / fs::metadata(out)?.len() as f64).sqrt() * 0.92).clamp(0.1, 0.88);
            rgb = image::imageops::resize(
                &rgb,
                ((rgb.width() as f64 * scale) as u32).max(1),
                ((rgb.height() as f64 * scale) as u32).max(1),
                FilterType::Triangle,
            );
            progress.set("Fitting size", 0.42 + 0.08 * attempt as f32);
        }
        bail!("Image cannot fit the target")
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
        frame = frame.resize(
            ((frame.width() as f64 * scale) as u32).max(1),
            ((frame.height() as f64 * scale) as u32).max(1),
            FilterType::Lanczos3,
        );
        progress.set("Fitting size", 0.4 + step as f32 * 0.07);
    }
    Ok(())
}
