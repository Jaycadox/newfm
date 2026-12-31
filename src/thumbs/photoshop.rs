//! Read only the flattened composite. Skip layer data, profiles and resources.
use super::*;
use std::io::{BufReader, Read, Seek, SeekFrom};
fn number(r: &mut impl Read, len: usize) -> Option<u64> {
    let mut buf = [0; 8];
    r.read_exact(&mut buf[8 - len..]).ok()?;
    Some(u64::from_be_bytes(buf))
}
fn unpack(mut src: &[u8], mut out: &mut [u8]) -> Option<()> {
    while !out.is_empty() {
        let (&op, rest) = src.split_first()?;
        src = rest;
        match op {
            0..=127 => {
                let n = op as usize + 1;
                out.get_mut(..n)?.copy_from_slice(src.get(..n)?);
                src = &src[n..];
                out = &mut out[n..];
            }
            128 => continue,
            _ => {
                let n = 257 - op as usize;
                out.get_mut(..n)?.fill(*src.first()?);
                src = &src[1..];
                out = &mut out[n..];
            }
        }
    }
    Some(())
}
pub(super) fn composite(path: &Path, edge: u32) -> Option<image::RgbaImage> {
    let file = fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut r = BufReader::new(file);
    if number(&mut r, 4)? != 0x38425053 {
        return None;
    }
    let len = match number(&mut r, 2)? {
        1 => 4,
        2 => 8,
        _ => return None,
    };
    r.seek_relative(6).ok()?;
    let channels = number(&mut r, 2)? as usize;
    let h = number(&mut r, 4)? as usize;
    let w = number(&mut r, 4)? as usize;
    let bytes = match number(&mut r, 2)? {
        8 => 1,
        16 => 2,
        _ => return None,
    };
    let colors = match number(&mut r, 2)? {
        1 => 1,
        3 => 3,
        _ => return None,
    };
    if w.min(h) == 0
        || w.max(h) > 65536
        || w * h > 32_000_000
        || !(colors..=colors + 1).contains(&channels)
    {
        return None;
    }
    let _guard =
        super::native::Reservation::take((w * h * 4 + w * bytes * 4 + h * channels * 4) as u64)?;
    let mut alpha = false;
    for (idx, field) in [4, 4, len].into_iter().enumerate() {
        let skip = number(&mut r, field)?;
        let end = r.stream_position().ok()?.checked_add(skip)?;
        if end > size {
            return None;
        }
        if idx == 2 && skip >= len as u64 + 2 && number(&mut r, len)? >= 2 {
            // A negative layer count marks the extra plane as transparency.
            alpha = channels > colors && number(&mut r, 2)? > 32767;
        }
        r.seek(SeekFrom::Start(end)).ok()?;
    }
    let compression = number(&mut r, 2)?;
    let mut lengths = vec![];
    if compression == 1 {
        for _ in 0..h * channels {
            let n = number(&mut r, len / 2)? as usize;
            if n > w * bytes * 2 + 128 {
                return None;
            }
            lengths.push(n);
        }
    } else if compression != 0 {
        return None;
    }
    let mut row = vec![0; w * bytes];
    let mut packed = Vec::new();
    let mut im = image::RgbaImage::from_pixel(w as u32, h as u32, image::Rgba([255; 4]));
    for c in 0..colors + usize::from(alpha) {
        for (y, line) in im.rows_mut().enumerate() {
            if compression == 1 {
                packed.resize(lengths[c * h + y], 0);
                r.read_exact(&mut packed).ok()?;
                unpack(&packed, &mut row)?;
            } else {
                r.read_exact(&mut row).ok()?;
            }
            for (pixel, v) in line.zip(row.chunks_exact(bytes)) {
                if c == colors {
                    pixel[3] = v[0]
                } else if colors == 1 {
                    pixel.0[..3].fill(v[0])
                } else {
                    pixel[c] = v[0]
                }
            }
        }
    }
    super::native::fit(image::DynamicImage::ImageRgba8(im), edge)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packbits_checks_row_bounds() {
        let mut row = [0; 5];
        unpack(&[128, 1, 3, 4, 254, 9], &mut row).unwrap();
        assert_eq!(row, [3, 4, 9, 9, 9]);
        assert!(unpack(&[250, 9], &mut row).is_none());
        assert!(unpack(&[4, 3], &mut row).is_none());
    }
}
