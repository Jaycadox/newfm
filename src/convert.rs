//! Local exports. Staging stays on the destination filesystem. Nothing is
//! published before conversion, size validation, cancellation and sync finish.
use crate::{
    files::{Entry, bytes},
    job::Progress,
    media, thumbs,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};
pub mod animation;
mod av;
pub mod batch;
mod images;
pub mod pdf;
pub use av::{Codec, probe};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Image,
    Video,
    Audio,
    Office,
    Sheet,
    Slides,
    Pdf,
    Data,
    Sqlite,
}
use Source::*;
pub fn source(ext: &str) -> Option<Source> {
    Some(match ext {
        "pdf" => Pdf,
        e if crate::database::extension(e) => Sqlite,
        "csv" | "tsv" | "json" | "jsonl" | "ndjson" | "toml" => Data,
        "ods" | "fods" | "xls" | "xlsx" | "xlsm" | "xlsb" | "xltx" | "ots" => Sheet,
        "ppt" | "pptx" | "odp" | "pptm" | "pps" | "ppsx" | "otp" | "fodp" => Slides,
        "txt" | "html" | "htm" => Office,
        e if media::office(e) => Office,
        e if thumbs::video(e) => Video,
        e if media::audio(e) => Audio,
        e if matches!(
            thumbs::format(e),
            Some(
                "jpeg"
                    | "bmp"
                    | "tiff"
                    | "gif"
                    | "png"
                    | "webp"
                    | "ico"
                    | "svg"
                    | "psd"
                    | "qoi"
                    | "tga"
                    | "jp2"
                    | "pnm"
                    | "dds"
                    | "exr"
                    | "hdr"
                    | "avif"
                    | "heic"
                    | "jxl"
                    | "dng"
                    | "ff"
            )
        ) =>
        {
            Image
        }
        _ => return None,
    })
}
pub fn supported(e: &Entry) -> bool {
    e.regular && !e.link && source(&e.ext).is_some()
}
pub fn extension(p: &Path) -> String {
    p.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
impl Source {
    /// The context menu and the in-dialog chooser have identical aliases,
    /// even for operations that change category (e.g. video to audio).
    pub fn choices(self, query: &str) -> Vec<&'static str> {
        let text = query.trim().trim_start_matches('.').to_ascii_lowercase();
        let mut choices = self
            .formats()
            .iter()
            .copied()
            .filter(|&ext| {
                let hint = self.hint(ext).to_ascii_lowercase();
                text.split_ascii_whitespace()
                    .all(|term| ext.contains(term) || hint.contains(term))
            })
            .collect::<Vec<_>>();
        choices.sort_by_key(|ext| (!ext.starts_with(&text), *ext != text));
        choices
    }
    pub fn hint(self, ext: &str) -> &'static str {
        match ext {
            "jpg" if self == Video => "Still frame · JPEG",
            "png" if self == Video => "Still frame · PNG",
            "gif" | "webp" if self == Video => "Animation",
            _ if self == Video && media::audio(ext) => "Extract audio",
            "jpg" => "JPEG image",
            "png" => "Lossless image",
            "tiff" => "TIFF image",
            "qoi" => "Quite OK Image",
            "webp" => "Web image",
            "bmp" => "Bitmap",
            "ico" => "Windows icon",
            "gif" => "Indexed image",
            "tga" => "Targa image",
            "ppm" => "Portable pixmap",
            "pdf" => "PDF document",
            "odt" => "OpenDocument text",
            "ods" => "OpenDocument spreadsheet",
            "odp" => "OpenDocument slides",
            "txt" => "Plain text",
            "html" => "Web page",
            "rtf" => "Rich text",
            "doc" | "docx" => "Word document",
            "xls" | "xlsx" => "Excel spreadsheet",
            "ppt" | "pptx" => "PowerPoint slides",
            "csv" => "Comma-separated values",
            "tsv" => "Tab-separated values",
            "json" => "JSON data",
            "jsonl" => "JSON Lines · NDJSON",
            "toml" => "TOML configuration",
            "mkv" => "Matroska video",
            "mp4" => "MPEG-4 video",
            "mov" => "QuickTime video",
            "webm" => "Web video",
            "avi" => "AVI video",
            "wav" | "aiff" => "PCM audio",
            "flac" => "Lossless audio",
            "m4a" => "MPEG-4 audio",
            "ogg" => "Vorbis audio",
            "wma" => "Windows Media Audio",
            _ => "Audio",
        }
    }
    pub fn formats(self) -> &'static [&'static str] {
        match self {
            Image => &[
                "png", "jpg", "webp", "bmp", "tiff", "qoi", "ico", "gif", "tga", "ppm",
            ],
            Audio => &[
                "mp3", "opus", "flac", "m4a", "wav", "ogg", "aac", "aiff", "wma",
            ],
            Video => &[
                "mp4", "webm", "mkv", "mov", "avi", "gif", "mp3", "opus", "flac", "m4a", "wav",
                "ogg", "aac", "png", "jpg", "webp", "aiff", "wma",
            ],
            Pdf => &["png", "jpg", "webp", "tiff", "txt"],
            Office => &["pdf", "docx", "odt", "rtf", "txt", "html", "doc"],
            Slides => &["pdf", "pptx", "odp", "ppt"],
            Sheet => &["pdf", "xlsx", "ods", "csv", "xls"],
            Data => &["json", "jsonl", "csv", "tsv", "toml"],
            Sqlite => &["csv", "tsv", "json", "jsonl"],
        }
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Quality {
    Small,
    #[default]
    Balanced,
    High,
    Maximum,
}
impl Quality {
    fn pick(self, choices: [u32; 4]) -> u32 {
        choices[self as usize]
    }
}
#[derive(Clone, Default, Debug)]
pub struct Options {
    pub format: String,
    pub quality: Quality,
    pub playback: animation::Playback,
    pub limit: Option<u64>,
    pub width: Option<u32>,
    pub crop: Option<[u32; 4]>,
    pub start: f64,
    pub end: Option<f64>,
    pub mute: bool,
    pub mono: bool,
    pub pages: String,
    pub page_folder: bool,
    pub fps: Option<u32>,
    pub codec: Option<Codec>,
    pub track: usize,
    pub normalize: bool,
    pub sample_rate: Option<u32>,
    pub table: String,
    pub filter: String,
}
pub fn seconds(value: &str) -> Result<f64> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(0.);
    }
    let mut sum = 0.;
    for (i, v) in value.split(':').enumerate() {
        let n = v.parse::<f64>().context("Enter seconds or hh:mm:ss")?;
        ensure!(
            n.is_finite() && n >= 0. && i < 3 && (i == 0 || n < 60.),
            "Invalid time"
        );
        sum = sum * 60. + n;
    }
    ensure!(sum < 31_536_000., "Time out of range");
    Ok(sum)
}
pub fn limit(input: &str) -> Result<Option<u64>> {
    let input = input.trim().to_lowercase();
    if input.is_empty() {
        return Ok(None);
    }
    let at = input
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(input.len());
    let n = input[..at]
        .parse::<f64>()
        .context("Enter a target size in MiB")?;
    let scale = match input[at..].trim() {
        "k" | "kb" | "kib" => 1024.,
        "m" | "mb" | "mib" | "" => 1048576.,
        "g" | "gb" | "gib" => 1073741824.,
        _ => bail!("Use KB, MB or GB"),
    };
    let b = (n * scale) as u64;
    ensure!(
        (1024..=1 << 40).contains(&b),
        "Choose a size between 1 KiB and 1 TiB"
    );
    Ok(Some(b))
}
pub fn crop(text: &str) -> Result<Option<[u32; 4]>> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let nums = text
        .split([',', ' ', ':', 'x', '×'])
        .filter(|s| !s.is_empty())
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [x, y, w, h] = nums[..] else {
        bail!("Crop needs x, y, width, height")
    };
    ensure!(
        w > 0 && h > 0 && x.saturating_add(w) <= 65536 && y.saturating_add(h) <= 65536,
        "Invalid crop"
    );
    Ok(Some([x, y, w, h]))
}
pub fn destination(input: &Path, ext: &str) -> PathBuf {
    let mut name = input.file_stem().unwrap_or_default().to_owned();
    if extension(input) == ext {
        name.push(" (converted)")
    }
    name.push(".");
    name.push(ext);
    input.with_file_name(name)
}
pub fn run(input: &Path, output: &Path, opts: &Options, progress: &Progress) -> Result<u64> {
    progress.check()?;
    let ext = extension(input);
    let kind = source(&ext).context("Unsupported source type")?;
    let page_folder = kind == Pdf && opts.format != "txt" && opts.page_folder;
    ensure!(
        kind.formats().contains(&opts.format.as_str())
            && (page_folder || extension(output) == opts.format),
        "Choose a supported output format"
    );
    ensure!(
        input.is_absolute() && output.is_absolute() && input.symlink_metadata()?.is_file(),
        "Choose a regular file and absolute output path"
    );
    ensure!(
        matches!(output.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
        "Destination exists or is inaccessible. Choose another name."
    );
    ensure!(
        opts.width.is_none_or(|w| (1..=16384).contains(&w)),
        "Width must be from 1 to 16384 pixels"
    );
    ensure!(
        opts.fps.is_none_or(|n| (1..=240).contains(&n)),
        "Frame rate must be between 1 and 240"
    );
    let dir = output.parent().context("Missing output folder")?;
    let staging = tempfile::Builder::new()
        .prefix(".newfm-export-")
        .tempdir_in(dir)?;
    let temp = staging.path().join(format!("output.{}", opts.format));
    let mut rendered = None;
    progress.set("Preparing", 0.01);
    match kind {
        Video | Audio => av::encode(input, &temp, opts, progress)?,
        Image => {
            if !animation::export(input, &temp, opts, progress)? {
                images::export(input, &temp, opts, progress, None)?;
            }
        }
        Pdf if opts.format == "txt" => {
            let mut c = std::process::Command::new("pdftotext");
            c.arg(input).arg(&temp);
            ensure!(
                crate::helper::status(&mut c, 45),
                "PDF text extraction failed. Install Poppler utilities for pdftotext."
            );
        }
        Pdf => rendered = Some(pdf::images(input, &temp, opts, progress)?),
        Office | Sheet | Slides => {
            let name = format!("/input.{ext}");
            let format = match opts.format.as_str() {
                "txt" => "txt:Text (encoded):UTF8",
                v => v,
            };
            let mut cmd = media::sandbox(input, &name, staging.path(), 3 << 30);
            cmd.args([
                "libreoffice",
                "-env:UserInstallation=file:///tmp/profile",
                "--headless",
                "--norestore",
                "--convert-to",
                format,
                "--outdir",
                "/out",
                &name,
            ]);
            progress.set("Converting in LibreOffice", 0.2);
            ensure!(
                crate::helper::status(&mut cmd, 75),
                "Conversion failed. LibreOffice and bubblewrap are required."
            );
            fs::rename(staging.path().join(format!("input.{}", opts.format)), &temp)
                .context("LibreOffice produced no export for this format")?;
            if opts.format == "html" {
                ensure!(
                    fs::read_dir(staging.path())?.count() == 1,
                    "This HTML export requires extra resources. Choose PDF to preserve them."
                )
            }
        }
        Data => data(input, &temp, &ext, &opts.format)?,
        Sqlite => crate::database::export(
            input,
            &temp,
            &opts.table,
            &opts.filter,
            &opts.format,
            progress,
        )?,
    }
    progress.check()?;
    let meta = fs::symlink_metadata(&temp)?;
    ensure!(
        (page_folder && meta.is_dir())
            || (meta.is_file() && (meta.len() > 0 || kind == Sqlite && opts.format == "jsonl")),
        "The converter produced no output"
    );
    if !page_folder && let Some(limit) = opts.limit {
        ensure!(
            meta.len() <= limit,
            "Could not fit into {}. Try a larger target or smaller dimensions.",
            bytes(limit)
        )
    }
    progress.set("Flushing to disk", 0.98);
    fs::File::open(&temp)?.sync_all()?;
    progress.check()?;
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        &temp,
        rustix::fs::CWD,
        output,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .context("Could not publish output without overwriting an existing file")?;
    let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    progress.set("Complete", 1.);
    Ok(rendered.unwrap_or_else(|| meta.len()))
}

fn data(path: &Path, out: &Path, src: &str, dst: &str) -> Result<()> {
    use serde_json::Value;
    let string = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let delim = |e: &str| if e == "tsv" { b'\t' } else { b',' };
    let mut bytes = vec![];
    fs::File::open(path)?
        .take((16 << 20) + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 16 << 20, "Structured data exceeds 16 MiB");
    let value: Value = match src {
        "csv" | "tsv" => {
            let mut r = csv::ReaderBuilder::new()
                .delimiter(delim(src))
                .from_reader(&bytes[..]);
            let headers = r.headers()?.clone();
            ensure!(
                headers.len() <= 4096
                    && headers
                        .iter()
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        == headers.len(),
                "Too many or duplicate columns"
            );
            let mut rows = vec![];
            for row in r.records() {
                let row = row?;
                ensure!(
                    (rows.len() + 1).saturating_mul(headers.len()) < 1_000_000,
                    "Table exceeds one million cells"
                );
                rows.push(Value::Object(
                    headers
                        .iter()
                        .zip(row.iter())
                        .map(|(k, v)| (k.to_string(), Value::String(v.into())))
                        .collect(),
                ));
            }
            Value::Array(rows)
        }
        "jsonl" | "ndjson" => Value::Array(
            std::str::from_utf8(&bytes)?
                .lines()
                .filter(|s| !s.trim().is_empty())
                .map(serde_json::from_str)
                .collect::<serde_json::Result<_>>()?,
        ),
        "toml" => toml::from_str(std::str::from_utf8(&bytes)?)?,
        _ => serde_json::from_slice(&bytes)?,
    };
    let mut f = std::io::BufWriter::new(fs::File::create(out)?);
    match dst {
        "csv" | "tsv" => {
            let rows = value
                .as_array()
                .context("CSV needs a JSON array of objects")?;
            let mut headers = std::collections::BTreeSet::new();
            for row in rows {
                headers.extend(
                    row.as_object()
                        .context("Each row needs named columns")?
                        .keys(),
                );
            }
            ensure!(
                rows.len().saturating_mul(headers.len()) <= 1_000_000,
                "Output exceeds one million cells"
            );
            let mut w = csv::WriterBuilder::new()
                .delimiter(delim(dst))
                .from_writer(f);
            w.write_record(headers.iter().copied())?;
            for row in rows {
                w.write_record(headers.iter().map(|&k| string(&row[k])))?
            }
            w.flush()?;
            return Ok(());
        }
        "jsonl" => {
            for row in value.as_array().context("Expected an array")? {
                serde_json::to_writer(&mut f, row)?;
                writeln!(f)?
            }
        }
        "toml" => f.write_all(toml::to_string_pretty(&value)?.as_bytes())?,
        _ => serde_json::to_writer_pretty(&mut f, &value)?,
    }
    f.flush()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn media_fields_and_bounds() -> Result<()> {
        assert_eq!(seconds("1:02:03.25")?, 3723.25);
        for s in ["nan", "1:60", "-2", "1:2:3:4"] {
            assert!(seconds(s).is_err())
        }
        assert_eq!(crop("10, 20, 30x40")?, Some([10, 20, 30, 40]));
        assert!(crop("2;3;4;5").is_err());
        assert_eq!(limit("1.25 MB")?, Some(1310720));
        Ok(())
    }
    #[test]
    fn output_is_transactional_and_size_checked() -> Result<()> {
        let d = tempfile::tempdir()?;
        let input = d.path().join("test.png");
        image::RgbaImage::from_fn(320, 240, |x, y| {
            image::Rgba([(x * y) as u8, x as u8, y as u8, 255])
        })
        .save(&input)?;
        let opts = Options {
            format: "jpg".into(),
            limit: Some(8500),
            width: Some(260),
            ..Default::default()
        };
        let out = destination(&input, &opts.format);
        let progress = Progress::default();
        assert!(run(&input, &out, &opts, &progress)? <= 8500);
        let old = fs::read(&out)?;
        assert!(run(&input, &out, &opts, &progress).is_err());
        assert_eq!(old, fs::read(&out)?);
        progress.cancel();
        assert!(run(&input, &d.path().join("cancel.jpg"), &opts, &progress).is_err());
        assert_eq!(fs::read_dir(d.path())?.count(), 2);
        Ok(())
    }
    #[test]
    fn table_quoting_and_unicode() -> Result<()> {
        let d = tempfile::tempdir()?;
        let input = d.path().join("a.csv");
        let out = d.path().join("a.json");
        fs::write(&input, "name,city\n\"a,b\",東京\n")?;
        data(&input, &out, "csv", "json")?;
        let table: serde_json::Value = serde_json::from_slice(&fs::read(out)?)?;
        assert_eq!(table[0]["city"], "東京");
        assert_eq!(table[0]["name"], "a,b");
        Ok(())
    }
    #[test]
    fn ffmpeg_crop_trim_two_pass_and_extract() -> Result<()> {
        if crate::runner::executable("ffmpeg").is_none()
            || crate::runner::executable("ffprobe").is_none()
        {
            return Ok(());
        }
        let d = tempfile::tempdir()?;
        let input = d.path().join("v.mp4");
        let built = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=24:d=3",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=stereo:d=3",
                "-c:v",
                "libx264",
                "-threads",
                "1",
                "-c:a",
                "aac",
            ])
            .arg(&input)
            .status()?;
        ensure!(built.success());
        let mut o = Options {
            format: "mp4".into(),
            start: 0.5,
            end: Some(2.0),
            crop: Some([10, 12, 230, 120]),
            limit: Some(80 * 1024),
            ..Default::default()
        };
        let out = destination(&input, "mp4");
        let progress = Progress::default();
        let size = run(&input, &out, &o, &progress)?;
        assert!(size <= 80 * 1024);
        let p = probe(&out)?;
        assert_eq!((p.w, p.h), (230, 120));
        assert!((p.duration - 1.5).abs() < 0.15);
        o.format = "mp3".into();
        let mp3 = destination(&input, "mp3");
        run(&input, &mp3, &o, &progress)?;
        assert!(probe(&mp3)?.has_audio);
        Ok(())
    }
}
