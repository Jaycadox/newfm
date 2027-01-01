//! Decode ordinary stills in the existing thumbnail workers. The disk cache is
//! best-effort: a full queue or unwritable directory must not delay first paint.
use super::*;
use fast_image_resize as fir;
use image::{ImageDecoder, ImageEncoder, ImageFormat, RgbaImage};
use std::{
    io::Read,
    sync::{Condvar, OnceLock},
};

const BUDGET: u64 = 224 << 20;
static USED: Mutex<u64> = Mutex::new(0);
static FREE: Condvar = Condvar::new();
pub(super) struct Reservation(u64);
impl Reservation {
    pub(super) fn take(bytes: u64) -> Option<Self> {
        if bytes > BUDGET {
            return None;
        }
        let mut used = FREE
            .wait_while(USED.lock().ok()?, |n| *n + bytes > BUDGET)
            .ok()?;
        *used += bytes;
        Some(Self(bytes))
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        *USED.lock().unwrap() -= self.0;
        FREE.notify_all();
    }
}

pub(super) fn decode(path: &Path, fmt: &str, edge: u32) -> Option<RgbaImage> {
    let format = match fmt {
        "svg" => {
            let file = std::io::BufReader::new(fs::File::open(path).ok()?);
            return svg(file, edge);
        }
        "ff" => ImageFormat::Farbfeld,
        "psd" => return super::photoshop::composite(path, edge),
        "jp2" => {
            let mut bytes = Vec::new();
            fs::File::open(path)
                .ok()?
                .take((32 << 20) + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() > 32 << 20 {
                return None;
            }
            let jp2 = hayro_jpeg2000::Image::new(
                &bytes,
                &hayro_jpeg2000::DecodeSettings {
                    target_resolution: Some((edge, edge)),
                    ..Default::default()
                },
            )
            .ok()?;
            let (w, h) = jp2.dimensions();
            if w.min(h) == 0 || w.max(h) > 32768 {
                return None;
            }
            let _guard = Reservation::take(u64::from(w) * u64::from(h) * 20)?;
            return fit(image::DynamicImage::from_decoder(jp2).ok()?, edge);
        }
        "jpeg" => ImageFormat::Jpeg,
        "png" => ImageFormat::Png,
        "webp" => ImageFormat::WebP,
        "gif" => ImageFormat::Gif,
        "bmp" => ImageFormat::Bmp,
        "tiff" => ImageFormat::Tiff,
        "tga" => ImageFormat::Tga,
        "qoi" => ImageFormat::Qoi,
        "dds" => ImageFormat::Dds,
        "hdr" => ImageFormat::Hdr,
        "exr" => ImageFormat::OpenExr,
        "ico" => ImageFormat::Ico,
        "pnm" => ImageFormat::Pnm,
        _ => return None,
    };
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 128 << 20 {
        return None;
    }
    let mut reader = image::ImageReader::with_format(std::io::BufReader::new(file), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(160 << 20);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    let pixels = u64::from(w) * u64::from(h);
    if pixels == 0 || pixels > 48_000_000 {
        return None;
    }
    let _reservation = Reservation::take(decoder.total_bytes().checked_add(
        if matches!(
            decoder.color_type(),
            image::ColorType::Rgb8 | image::ColorType::Rgba8
        ) {
            0
        } else {
            pixels * 4
        },
    )?)?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    // Rotate the small result, not a multi-megapixel source.
    let mut result = if w.max(h) > edge {
        resize(decoded, edge)?
    } else {
        decoded
    };
    result.apply_orientation(orientation);
    Some(result.into_rgba8())
}

pub(super) fn fit(im: image::DynamicImage, edge: u32) -> Option<RgbaImage> {
    Some(
        if im.width().max(im.height()) > edge {
            resize(im, edge)?
        } else {
            im
        }
        .into_rgba8(),
    )
}

fn resize(im: image::DynamicImage, edge: u32) -> Option<image::DynamicImage> {
    let (w, h) = (im.width(), im.height());
    let scaled = |n: u32| ((n * edge + w.max(h) / 2) / w.max(h)).max(1);
    let (dw, dh) = (scaled(w), scaled(h));
    resize_to(im, dw, dh, fir::FilterType::Bilinear)
}

pub(crate) fn resize_to(
    im: image::DynamicImage,
    dw: u32,
    dh: u32,
    filter: fir::FilterType,
) -> Option<image::DynamicImage> {
    use fir::{PixelType, images::Image};
    use image::DynamicImage;
    let (w, h) = (im.width(), im.height());
    if w == 0 || h == 0 || dw == 0 || dh == 0 {
        return None;
    }
    let (bytes, kind) = match im {
        DynamicImage::ImageRgb8(v) => (v.into_raw(), PixelType::U8x3),
        other => (other.into_rgba8().into_raw(), PixelType::U8x4),
    };
    let src = Image::from_vec_u8(w, h, bytes, kind).ok()?;
    let mut dst = Image::new(dw, dh, kind);
    let options = fir::ResizeOptions::new().resize_alg(fir::ResizeAlg::Convolution(filter));
    thread_local! {static RESIZER:RefCell<fir::Resizer>=RefCell::new(fir::Resizer::new());}
    RESIZER.with_borrow_mut(|r| {
        // Dispatch only the pixel layouts we decode. The generic resize
        // entry point also links all the 16/32-bit and float kernels.
        let result = if kind == PixelType::U8x3 {
            r.resize_typed(
                &src.typed_image::<fir::pixels::U8x3>()?,
                &mut dst.typed_image_mut()?,
                &options,
            )
        } else {
            r.resize_typed(
                &src.typed_image::<fir::pixels::U8x4>()?,
                &mut dst.typed_image_mut()?,
                &options,
            )
        };
        if r.size_of_internal_buffers() > 8 << 20 {
            r.reset_internal_buffers();
        }
        result.ok()
    })?;
    Some(if kind == PixelType::U8x3 {
        DynamicImage::ImageRgb8(image::RgbImage::from_raw(dw, dh, dst.into_vec())?)
    } else {
        DynamicImage::ImageRgba8(RgbaImage::from_raw(dw, dh, dst.into_vec())?)
    })
}

fn svg(mut input: impl std::io::BufRead, edge: u32) -> Option<RgbaImage> {
    const MAX: u64 = 8 << 20;
    let mut data = String::new();
    if input.fill_buf().ok()?.starts_with(&[0x1f, 0x8b]) {
        flate2::bufread::GzDecoder::new(input)
            .take(MAX + 1)
            .read_to_string(&mut data)
            .ok()?;
    } else {
        input.take(MAX + 1).read_to_string(&mut data).ok()?;
    }
    if data.len() as u64 > MAX {
        return None;
    }
    crate::storage::appimage::raster_svg(&data, edge, false)
}

pub(super) fn cache(path: &Path, im: &RgbaImage) {
    static WRITER: OnceLock<Sender<(PathBuf, RgbaImage)>> = OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = async_channel::bounded::<(PathBuf, RgbaImage)>(3);
        std::thread::spawn(move || {
            while let Ok((dst, im)) = rx.recv_blocking() {
                let _ = write_png(&dst, &im);
            }
        });
        tx
    });
    if !tx.is_full() {
        let _ = tx.try_send((path.to_owned(), im.clone()));
    }
}
fn write_png(path: &Path, im: &RgbaImage) -> image::ImageResult<()> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    PngEncoder::new_with_quality(
        tmp.as_file_mut(),
        CompressionType::Fast,
        FilterType::NoFilter,
    )
    .write_image(im, im.width(), im.height(), image::ExtendedColorType::Rgba8)?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stills_preserve_aspect_alpha_and_cache_pixels() {
        let dir = tempfile::tempdir().unwrap();
        for fmt in ["png", "jpeg", "bmp", "tiff", "qoi", "tga"] {
            let path = dir.path().join(format!("image.{fmt}"));
            image::RgbImage::from_pixel(800, 400, image::Rgb([200, 32, 70]))
                .save(&path)
                .unwrap();
            let im = decode(&path, fmt, 320).unwrap();
            assert_eq!(im.dimensions(), (320, 160));
            assert!(im.get_pixel(12, 12)[0] > 190);
            let cache = dir.path().join("cache.png");
            write_png(&cache, &im).unwrap();
            assert_eq!(image::open(cache).unwrap().into_rgba8(), im);
        }
        let path = dir.path().join("a.png");
        RgbaImage::from_pixel(4, 3, image::Rgba([5, 4, 3, 120]))
            .save(&path)
            .unwrap();
        let im = decode(&path, "png", 320).unwrap();
        assert_eq!(im.dimensions(), (4, 3));
        assert_eq!(im[(0, 0)][3], 120);
    }
    #[test]
    fn vector_and_gzip_render_identically() {
        use std::io::Write;
        let data=br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="red" opacity=".5"/></svg>"#;
        let mut enc = flate2::write::GzEncoder::new(vec![], Default::default());
        enc.write_all(data).unwrap();
        let a = svg(&data[..], 320).unwrap();
        assert_eq!(a.dimensions(), (320, 160));
        assert_eq!(a[(4, 4)][0], 255);
        assert_eq!(a, svg(&enc.finish().unwrap()[..], 320).unwrap());
    }
}
