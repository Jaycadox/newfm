//! Helpers used only by preview workers. Do not launch external tools from render().
use super::*;
use std::{io::Read, path::Path, process::Stdio};

pub fn audio(ext: &str) -> bool {
    matches!(
        ext,
        "mp3"
            | "wav"
            | "flac"
            | "ogg"
            | "oga"
            | "opus"
            | "m4a"
            | "m4b"
            | "aac"
            | "aif"
            | "aiff"
            | "aifc"
            | "wma"
            | "alac"
            | "ape"
            | "wv"
            | "ac3"
            | "dts"
            | "mka"
            | "au"
            | "caf"
            | "amr"
            | "tta"
    )
}
pub fn office(ext: &str) -> bool {
    matches!(
        ext,
        "doc"
            | "docx"
            | "docm"
            | "dotx"
            | "rtf"
            | "odt"
            | "ott"
            | "odg"
            | "odp"
            | "ods"
            | "ots"
            | "otp"
            | "xls"
            | "xlsx"
            | "xlsm"
            | "xlsb"
            | "xltx"
            | "ppt"
            | "pptx"
            | "pptm"
            | "pps"
            | "ppsx"
            | "potx"
            | "fodt"
            | "fods"
            | "fodp"
    )
}
pub fn paged(ext: &str) -> bool {
    ext == "pdf" || office(ext)
}

pub fn output(cmd: &mut Command, limit: usize) -> Option<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut buf = vec![];
    let read = child
        .stdout
        .take()?
        .take(limit as u64 + 1)
        .read_to_end(&mut buf);
    if read.is_err() || buf.len() > limit {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    child.wait().ok()?.success().then_some(buf)
}
pub fn extract(path: &Path, member: &str, max: usize) -> Option<Vec<u8>> {
    output(
        Command::new("timeout")
            .args(["5s", "bsdtar", "-xOf"])
            .arg(path)
            .arg("--")
            .arg(member),
        max,
    )
}

// Rectify before resampling so high frequencies still contribute to the
// envelope. Store hundreds of values per second rather than full-rate PCM.
pub fn waveform(path: &Path, dst: &Path) -> Option<()> {
    let pcm = output(
        Command::new("timeout")
            .args([
                "10s",
                "ffmpeg",
                "-v",
                "error",
                "-nostdin",
                "-threads",
                "1",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(path)
            .args([
                "-vn",
                "-filter_threads",
                "1",
                "-af",
                "aformat=channel_layouts=mono,aeval=abs(val(0)),aresample=600",
                "-f",
                "s16le",
                "-",
            ]),
        20 << 20,
    )?;
    let samples = pcm
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
        .collect::<Vec<_>>();
    let peak = f32::from((*samples.iter().max()?).max(32));
    let mut im = image::RgbaImage::new(960, 288);
    for i in 0..240 {
        let a = samples.len() * i / 240;
        let b = (samples.len() * (i + 1) / 240).max(a + 1);
        let level = f32::from(*samples[a..b].iter().max()?) / peak;
        let h = 2 + (level.sqrt() * 137.) as u32;
        for y in (144 - h)..(144 + h) {
            let t = i as f32 / 240.;
            let c = image::Rgba([
                (77. + 109. * t) as u8,
                (212. - 62. * t) as u8,
                239,
                if y < 144 { 255 } else { 190 },
            ]);
            for x in 0..3 {
                im.put_pixel((i * 4) as u32 + x, y, c);
            }
        }
    }
    im.save(dst).ok()
}

#[derive(Default)]
pub struct Inspector {
    key: Option<(PathBuf, i64)>,
    pub page: u32,
    pub pages: u32,
    pub detail: String,
    pub duration: f64,
    pub failed: bool,
    token: Arc<()>,
}
impl Inspector {
    pub fn turn(&mut self, next: bool) {
        self.page = if next {
            self.page.saturating_add(1)
        } else {
            self.page.saturating_sub(1)
        }
        .clamp(1, self.pages.max(1));
    }
    pub fn sync(&mut self, entry: Option<&Entry>, cx: &mut Context<Browser>) {
        let key = entry
            .filter(|e| e.regular && (audio(&e.ext) || paged(&e.ext)))
            .map(|e| (e.path.clone(), e.stamp));
        if key == self.key {
            return;
        }
        *self = Self {
            key,
            page: 1,
            ..Default::default()
        };
        let Some((path, stamp)) = self.key.clone() else {
            return;
        };
        let ext = entry.unwrap().ext.clone();
        let token = Arc::downgrade(&self.token);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(65))
                .await;
            if token.strong_count() == 0 {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                if audio(&ext) {
                    audio_info(&path)
                } else {
                    let pdf = document(&path, stamp, &ext)?;
                    let data = output(
                        Command::new("timeout")
                            .env("LC_ALL", "C")
                            .args(["5s", "pdfinfo"])
                            .arg(pdf),
                        256 << 10,
                    )?;
                    let n = std::str::from_utf8(&data)
                        .ok()?
                        .lines()
                        .find_map(|s| s.strip_prefix("Pages:"))?
                        .trim()
                        .parse::<u32>()
                        .ok()?;
                    Some((n, String::new(), 0.))
                }
            });
            let result = task.await;
            if token.strong_count() != 0 {
                let _ = this.update(cx, |s, cx| {
                    if let Some((pages, detail, duration)) = result {
                        s.media.pages = pages;
                        s.media.detail = detail;
                        s.media.duration = duration;
                    } else {
                        s.media.failed = true;
                    }
                    cx.notify()
                });
            }
        })
        .detach();
    }
}

fn audio_info(path: &Path) -> Option<(u32, String, f64)> {
    let data = output(
        Command::new("timeout")
            .args([
                "4s",
                "ffprobe",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=codec_name,sample_rate,channels:format=duration:format_tags=artist,title",
                "-of",
                "json",
            ])
            .arg(path),
        128 << 10,
    )?;
    let value: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let f = &value["format"];
    let s = &value["streams"][0];
    let mut parts = vec![];
    for field in ["artist", "title"] {
        if let Some(v) = f["tags"][field].as_str() {
            parts.push(v.chars().take(100).collect());
        }
    }
    parts.push(s["codec_name"].as_str()?.to_uppercase());
    if let Some(rate) = s["sample_rate"]
        .as_str()
        .and_then(|s| s.parse::<f32>().ok())
    {
        parts.push(format!("{} kHz", rate / 1000.));
    }
    if let Some(ch) = s["channels"].as_u64() {
        parts.push(match ch {
            1 => "Mono".into(),
            2 => "Stereo".into(),
            _ => format!("{ch} ch"),
        })
    }
    Some((
        0,
        parts.join("  ·  "),
        f["duration"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.),
    ))
}

// Only expose the input and a scratch directory. The converter gets no home
// files, network, desktop session or persistent user profile.
pub fn sandbox(path: &Path, name: &str, out: &Path) -> Command {
    let mut cmd = Command::new("timeout");
    cmd.args([
        "-k",
        "1s",
        "18s",
        "bwrap",
        "--die-with-parent",
        "--unshare-all",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind-try",
        "/etc/fonts",
        "/etc/fonts",
        "--ro-bind-try",
        "/etc/ld.so.cache",
        "/etc/ld.so.cache",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--ro-bind",
    ])
    .arg(path)
    .arg(name)
    .arg("--bind")
    .arg(out)
    .arg("/out")
    .args([
        "--chdir",
        "/tmp",
        "prlimit",
        "--fsize=134217728",
        if name == "/input" {
            "--as=805306368"
        } else {
            "--as=3221225472"
        },
        "--",
    ]);
    cmd
}
pub fn document(path: &Path, stamp: i64, ext: &str) -> Option<PathBuf> {
    if ext == "pdf" {
        return Some(path.to_owned());
    }
    if !office(ext) {
        return None;
    }
    let root = xdg("XDG_CACHE_HOME", ".cache").join("thumbs-v1");
    let mut h = blake3::Hasher::new();
    h.update(path.as_os_str().as_encoded_bytes());
    h.update(&stamp.to_le_bytes());
    let result = root.join(format!("{}.pdf", h.finalize()));
    if result.is_file() {
        return Some(result);
    }
    static CONVERT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = CONVERT.lock().ok()?;
    if result.is_file() {
        return Some(result);
    }
    let dir = tempfile::tempdir_in(root).ok()?;
    let input = format!("/input.{ext}");
    let mut cmd = sandbox(path, &input, dir.path());
    cmd.args([
        "libreoffice",
        "-env:UserInstallation=file:///tmp/profile",
        "--headless",
        "--norestore",
        "--convert-to",
        "pdf",
        "--outdir",
        "/out",
        &input,
    ]);
    output(&mut cmd, 64 << 10)?;
    let rendered = dir.path().join("input.pdf");
    if !rendered.symlink_metadata().ok()?.is_file() {
        return None;
    }
    fs::rename(rendered, &result).ok()?;
    Some(result)
}

pub fn embedded(path: &Path, ext: &str, dst: &Path, edge: u32) -> Option<()> {
    let members: &[&str] = match ext {
        "ora" | "kra" => &["mergedimage.png", "preview.png", "Thumbnails/thumbnail.png"],
        "fcstd" => &["thumbnails/Thumbnail.png", "Thumbnails/thumbnail.png"],
        _ => &[
            "Thumbnails/thumbnail.png",
            "docProps/thumbnail.jpeg",
            "docProps/thumbnail.png",
            "docProps/thumbnail.jpg",
        ],
    };
    for name in members {
        if let Some(buf) = extract(path, name, 16 << 20) {
            let mut decoder = image::ImageReader::new(std::io::Cursor::new(buf))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(128 << 20);
            decoder.limits(limits);
            if let Ok(im) = decoder.decode() {
                return im.thumbnail(edge, edge).save(dst).ok();
            }
        }
    }
    None
}

pub fn specimen(path: &Path, dst: &Path, edge: u32) -> Option<()> {
    use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
    if path.metadata().ok()?.len() > 24 << 20 {
        return None;
    }
    let font = FontVec::try_from_vec(fs::read(path).ok()?).ok()?;
    let mut im = image::RgbaImage::from_pixel(edge, edge, image::Rgba([236, 232, 219, 255]));
    for (sample, y, size) in [
        ("Aa", 0.53, 0.57),
        ("The quick brown fox", 0.71, 0.084),
        ("0123456789  &?!", 0.84, 0.09),
    ] {
        let scaled = font.as_scaled(PxScale::from(edge as f32 * size));
        let width = sample
            .chars()
            .map(|c| scaled.h_advance(scaled.glyph_id(c)))
            .sum::<f32>();
        let mut x = (edge as f32 - width) * 0.5;
        for c in sample.chars() {
            let id = scaled.glyph_id(c);
            if let Some(out) = font.outline_glyph(
                id.with_scale_and_position(scaled.scale(), point(x, y * edge as f32)),
            ) {
                let bounds = out.px_bounds();
                out.draw(|u, v, a| {
                    let u = bounds.min.x as i32 + u as i32;
                    let v = bounds.min.y as i32 + v as i32;
                    if let Some(p) = im.get_pixel_mut_checked(u as u32, v as u32) {
                        for ch in &mut p.0[..3] {
                            *ch = (*ch as f32 * (1. - a) + 30. * a) as u8;
                        }
                    }
                });
            }
            x += scaled.h_advance(id);
        }
    }
    im.save(dst).ok()
}
