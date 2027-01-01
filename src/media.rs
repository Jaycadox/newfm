//! Helpers used only by preview workers. Do not launch external tools from render().
mod office;
pub(crate) use office::extract as office_text;
mod archive;
mod audio;
pub(crate) mod pdf;
use super::*;
use crate::helper::output;
pub(crate) use archive::{cover, embedded, listing};
use std::path::Path;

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
    ext == "pdf" || office(ext) || book(ext)
}

// Rectify before resampling so high frequencies still contribute to the
// envelope. Store hundreds of values per second rather than full-rate PCM.
pub fn waveform(path: &Path, dst: &Path) -> Option<()> {
    waveform_image(path)?.save(dst).ok()
}
pub fn waveform_image(path: &Path) -> Option<image::RgbaImage> {
    let bars = audio::levels(path).or_else(|| fallback_levels(path))?;
    let mut im = image::RgbaImage::new(960, 288);
    for (i, level) in bars.into_iter().enumerate() {
        let h = 2 + (level * 120.) as u32;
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
    Some(im)
}

fn fallback_levels(path: &Path) -> Option<[f32; 240]> {
    let pcm = output(
        Command::new("ffmpeg")
            .args([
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
        10,
        20 << 20,
    )?;
    envelope(&pcm)
}
fn envelope(pcm: &[u8]) -> Option<[f32; 240]> {
    let samples = pcm.len() / 2;
    if samples == 0 {
        return None;
    }
    let mut bars = [0.; 240];
    for (i, bar) in bars.iter_mut().enumerate() {
        let a = samples * i / 240;
        let b = (samples * (i + 1) / 240).max(a + 1);
        let mut power = 0.;
        let mut peak = 0f32;
        for v in pcm[2 * a..2 * b].chunks_exact(2) {
            let x = i16::from_le_bytes([v[0], v[1]]).unsigned_abs() as f32;
            power += x * x;
            peak = peak.max(x);
        }
        *bar = 0.8 * (power / (b - a) as f32).sqrt() + 0.2 * peak;
    }
    let max = bars.iter().copied().fold(256f32, f32::max);
    Some(bars.map(|x| x / max))
}

#[derive(Default)]
pub struct Inspector {
    key: Option<(PathBuf, i64)>,
    pub scroll: UniformListScrollHandle,
    pub aspect: f32,
    pub pages: u32,
    pub detail: String,
    pub duration: f64,
    pub failed: bool,
    token: Arc<()>,
}
impl Inspector {
    pub fn page_at(&self, path: &Path) -> Option<u32> {
        self.key
            .as_ref()
            .filter(|(p, _)| p == path)
            .map(|_| self.page())
    }
    pub fn page(&self) -> u32 {
        let state = self.scroll.0.borrow();
        let Some(size) = state.last_item_size else {
            return 1;
        };
        let h = f32::from(size.item.height).max(1.);
        let handle = &state.base_handle;
        let y = -f32::from(handle.offset().y) + f32::from(handle.bounds().size.height).min(h) * 0.5;
        (1 + (y / h).floor() as u32).min(self.pages.max(1))
    }
    pub fn turn(&self, next: bool) {
        let page = self.page();
        let index = if next {
            page.min(self.pages.saturating_sub(1))
        } else {
            page.saturating_sub(2)
        };
        self.scroll
            .scroll_to_item_strict(index as usize, ScrollStrategy::Top);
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
            aspect: 1.414,
            ..Default::default()
        };
        let Some((path, stamp)) = self.key.clone() else {
            return;
        };
        let ext = entry.unwrap().ext.clone();
        let private = crate::archives::private_cache(&path);
        let token = Arc::downgrade(&self.token);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(if ext == "pdf" { 0 } else { 65 }))
                .await;
            if token.strong_count() == 0 {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                if audio(&ext) {
                    audio_info(&path).map(|info| (info, 1.))
                } else if book(&ext) {
                    Some((
                        (archive::page_count(&path, &ext)?, String::new(), 0.),
                        1.414,
                    ))
                } else {
                    let root = private
                        .unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache").join("thumbs-v1"));
                    let pdf = document(&path, stamp, &ext, &root)?;
                    if let Some((n, ratio)) = pdf::info(&pdf) {
                        return Some(((n, String::new(), 0.), ratio));
                    }
                    let data = output(
                        Command::new("pdfinfo").env("LC_ALL", "C").arg(pdf),
                        5,
                        256 << 10,
                    )?;
                    let n = std::str::from_utf8(&data)
                        .ok()?
                        .lines()
                        .find_map(|s| s.strip_prefix("Pages:"))?
                        .trim()
                        .parse::<u32>()
                        .ok()?;
                    let ratio = std::str::from_utf8(&data)
                        .ok()?
                        .lines()
                        .find_map(|line| {
                            let mut parts = line.strip_prefix("Page size:")?.split_whitespace();
                            let w = parts.next()?.parse::<f32>().ok()?;
                            parts.next()?;
                            let h = parts.next()?.parse::<f32>().ok()?;
                            (w > 0. && h > 0.).then(|| (h / w).clamp(0.3, 3.))
                        })
                        .unwrap_or(1.414);
                    Some(((n, String::new(), 0.), ratio))
                }
            });
            let result = task.await;
            if token.strong_count() != 0 {
                let _ = this.update(cx, |s, cx| {
                    if let Some(((pages, detail, duration), aspect)) = result {
                        s.media.aspect = aspect;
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
    if let Some(info) = audio::info(path) {
        return Some(info);
    }
    let data = output(
        Command::new("ffprobe")
            .args([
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
        4,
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
        parts.join("   "),
        f["duration"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.),
    ))
}

// Only expose the input and a scratch directory. The converter gets no home
// files, network, desktop session or persistent user profile.
pub fn sandbox(path: &Path, name: &str, out: &Path, memory_limit: u64) -> Command {
    sandbox_with_limit(Some(path), name, out, memory_limit, 134217728)
}
/// With no pathname, bind the reviewed descriptor supplied on standard
/// input. Bubblewrap closes it before running the converter.
pub fn sandbox_with_limit(
    path: Option<&Path>,
    name: &str,
    out: &Path,
    memory_limit: u64,
    file_limit: u64,
) -> Command {
    let mut cmd = Command::new("bwrap");
    crate::helper::limits(&mut cmd, memory_limit, None, Some(file_limit));
    cmd.args([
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
    ]);
    if let Some(path) = path {
        cmd.arg("--ro-bind").arg(path);
    } else {
        cmd.args(["--ro-bind-fd", "0"]);
    }
    cmd.arg(name)
        .arg("--bind")
        .arg(out)
        .arg("/out")
        .args(["--chdir", "/tmp"]);
    cmd
}
pub fn document(path: &Path, stamp: i64, ext: &str, root: &Path) -> Option<PathBuf> {
    if ext == "pdf" {
        return Some(path.to_owned());
    }
    if !office(ext) {
        return None;
    }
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
    let mut cmd = sandbox(path, &input, dir.path(), 3 << 30);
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
    output(&mut cmd, 18, 64 << 10)?;
    let rendered = dir.path().join("input.pdf");
    if !rendered.symlink_metadata().ok()?.is_file() {
        return None;
    }
    fs::rename(rendered, &result).ok()?;
    Some(result)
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

pub fn archive(ext: &str) -> bool {
    matches!(
        ext,
        "zip"
            | "tar"
            | "tgz"
            | "gz"
            | "xz"
            | "zst"
            | "bz2"
            | "rar"
            | "7z"
            | "jar"
            | "apk"
            | "war"
            | "whl"
            | "deb"
            | "rpm"
            | "aab"
            | "ipa"
            | "vsix"
            | "iso"
    )
}
pub fn book(ext: &str) -> bool {
    matches!(ext, "cbz" | "cbr" | "cb7" | "cbt" | "epub")
}
#[cfg(test)]
mod tests {
    #[test]
    fn short_peaks_do_not_flatten_the_waveform() {
        let mut samples = vec![0i16; 2400];
        samples[10] = i16::MAX;
        samples[20..30].fill(i16::MAX);
        let bytes = samples
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        let bars = super::envelope(&bytes).unwrap();
        assert_eq!(bars[0], 0.);
        assert!(bars[1] > 0. && bars[1] < 0.5);
        assert_eq!(bars[2], 1.);
        assert!(super::envelope(&[]).is_none());
    }
}
