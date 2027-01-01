//! Validate the whole compressed stream before unmounting anything. For a
//! regular output file the staging file is the final file, avoiding a second
//! image-sized write and leaving the destination untouched on failure.
use super::*;
use std::cell::Cell;

struct Counted<'a> {
    input: &'a File,
    count: &'a Cell<u64>,
}
impl Read for Counted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.input.read(buf)?;
        self.count.set(self.count.get() + n as u64);
        Ok(n)
    }
}

pub(super) fn decompress(
    source: &File,
    format: &str,
    out: &mut File,
    limit: u64,
    progress: &Progress,
    saving: bool,
) -> Result<(u64, blake3::Hash)> {
    use liblzma::stream::{CONCATENATED, Stream};
    ensure!(limit >= 512, "Not enough space to expand the image");
    let size = source.metadata()?.len();
    ensure!(size > 0, "Empty compressed image");
    let count = Cell::new(0);
    let input = Counted {
        input: source,
        count: &count,
    };
    let mut archive;
    let mut decoder: Box<dyn Read + '_> = match format {
        "gz" => Box::new(flate2::read::MultiGzDecoder::new(input)),
        "bz2" => Box::new(bzip2::read::MultiBzDecoder::new(input)),
        "xz" => {
            let stream = Stream::new_stream_decoder(128 << 20, CONCATENATED)?;
            Box::new(liblzma::read::XzDecoder::new_stream(input, stream))
        }
        "zst" => {
            let mut z = zstd::stream::read::Decoder::new(input)?;
            z.window_log_max(27)?;
            Box::new(z)
        }
        "zip" => {
            archive = zip::ZipArchive::new(source)?;
            ensure!(
                archive.len() <= 4096,
                "Too many ZIP members. Extract the disk image first."
            );
            let mut ids = archive
                .file_names()
                .enumerate()
                .filter(|(_, name)| matches!(kind(Path::new(name)), Some((_, None))))
                .map(|(id, _)| id);
            let id = ids.next().context("No disk image in ZIP")?;
            ensure!(
                ids.next().is_none(),
                "Multiple disk images in ZIP. Extract the one to write first."
            );
            drop(ids);
            let entry = archive.by_index(id)?;
            ensure!(
                entry.is_file() && !entry.is_symlink() && entry.size() <= limit,
                "Expected one ordinary image that fits on the target"
            );
            let len = entry.size();
            return pump(entry, out, limit, progress, saving, |n| {
                n as f32 / len.max(1) as f32
            })
            .and_then(|result| {
                ensure!(result.0 == len, "Incomplete ZIP member");
                Ok(result)
            });
        }
        _ => bail!("Unsupported compression"),
    };
    pump(&mut decoder, out, limit, progress, saving, |_| {
        count.get() as f32 / size as f32
    })
}
fn pump(
    mut input: impl Read,
    out: &mut File,
    limit: u64,
    progress: &Progress,
    saving: bool,
    fraction: impl Fn(u64) -> f32,
) -> Result<(u64, blake3::Hash)> {
    let mut buf = vec![0u8; 1 << 20];
    let mut digest = blake3::Hasher::new();
    let mut written = 0u64;
    let start = Instant::now();
    let mut last = None;
    let end = if saving { 0.7 } else { 0.18 };
    progress.set("Expanding disk image…", 0.);
    loop {
        progress.check()?;
        let n = input.read(&mut buf).context("Cannot decode disk image")?;
        if n == 0 {
            break;
        }
        written = written
            .checked_add(n as u64)
            .context("Invalid image length")?;
        ensure!(
            written <= limit,
            "Expanded image exceeds target capacity or available space"
        );
        if saving {
            digest.update(&buf[..n]);
        }
        out.write_all(&buf[..n])?;
        if last.is_none_or(|t: Instant| t.elapsed() > Duration::from_millis(100)) {
            let rate = written as f64 / start.elapsed().as_secs_f64().max(0.001);
            progress.set(
                format!(
                    "Expanding · {}  ·  {}/s",
                    bytes(written),
                    bytes(rate as u64)
                ),
                end * fraction(written).min(1.),
            );
            last = Some(Instant::now())
        }
    }
    ensure!(written >= 512, "Image has no complete sector");
    progress.check()?;
    Ok((written, digest.finalize()))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn bounded_native_decoders_and_container_selection() -> Result<()> {
        let data = vec![37; 2_345_678];
        let mut xz = liblzma::write::XzEncoder::new(Vec::new(), 1);
        xz.write_all(&data)?;
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(&data)?;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("README", zip::write::SimpleFileOptions::default())?;
        zip.write_all(b"fixture")?;
        zip.start_file("dir/os.img", zip::write::SimpleFileOptions::default())?;
        zip.write_all(&data)?;
        for (kind, src) in [
            ("xz", xz.finish()?),
            ("bz2", bz.finish()?),
            ("zst", zstd::encode_all(data.as_slice(), 1)?),
            ("zip", zip.finish()?.into_inner()),
        ] {
            let mut input = tempfile::tempfile()?;
            input.write_all(&src)?;
            let mut out = tempfile::tempfile()?;
            input.rewind()?;
            let p = Progress::default();
            let result = decompress(&input, kind, &mut out, 3 << 20, &p, true)?;
            assert_eq!(result, (data.len() as u64, blake3::hash(&data)));
            input.rewind()?;
            let mut small = tempfile::tempfile()?;
            assert!(decompress(&input, kind, &mut small, 3000, &p, true).is_err());
            assert!(small.metadata()?.len() <= 3000);
            input.rewind()?;
            p.cancel();
            assert!(decompress(&input, kind, &mut out, 3 << 20, &p, true).is_err());
            if kind != "zip" {
                input.rewind()?;
                input.set_len(src.len() as u64 - 10)?;
                assert!(
                    decompress(&input, kind, &mut out, 3 << 20, &Progress::default(), true)
                        .is_err(),
                    "short {kind}"
                );
            }
        }
        Ok(())
    }
}
