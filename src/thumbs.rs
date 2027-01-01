//! Fixed worker count, bounded backlog and decoded cache. Only visible rows ask for work.
mod native;
pub(crate) use native::resize_to;
mod photoshop;
use crate::files::{Entry, xdg};
use crate::{media, model};
use async_channel::{Receiver, Sender};
use gpui::{App, RenderImage};
use lru::LruCache;
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Instant,
};
type Key = blake3::Hash;
type Thumb = Option<Arc<RenderImage>>;
type Cached = (Thumb, Option<model::Map>);
pub type ResultItem = (Key, Option<Cached>);
struct Job {
    key: Key,
    private: Option<PathBuf>,
    archive: Option<(std::sync::Weak<crate::archives::Index>, u64)>,
    path: PathBuf,
    format: &'static str,
    stamp: i64,
    page: u32,
    seen: Arc<Mutex<Instant>>,
}
pub struct Thumbs {
    edge: u32,
    ready: RefCell<LruCache<Key, Cached>>,
    pending: RefCell<HashMap<Key, Arc<Mutex<Instant>>>>,
    tx: Sender<Job>,
    slow: Sender<Job>,
}
pub fn video(ext: &str) -> bool {
    matches!(
        ext,
        "mkv"
            | "mp4"
            | "mov"
            | "webm"
            | "avi"
            | "m4v"
            | "mpg"
            | "mpeg"
            | "ogv"
            | "wmv"
            | "flv"
            | "mts"
            | "m2ts"
            | "3gp"
    )
}
pub fn format(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "jpg" | "jpeg" | "jpe" => "jpeg",
        "png" | "apng" => "png",
        "webp" => "webp",
        "gif" => "gif",
        "avif" => "avif",
        "heic" | "heif" => "heic",
        "bmp" => "bmp",
        "tiff" | "tif" => "tiff",
        v if video(v) => "video",
        v if model::supported(v) => "model",
        v if media::audio(v) => "audio",
        v if media::paged(v) => "document",
        "kra" | "ora" | "fcstd" => "embedded",
        "ttf" | "otf" | "ttc" => "font",
        "psd" | "psb" => "psd",
        "xcf" => "xcf",
        "jxl" => "jxl",
        "exr" => "exr",
        "hdr" => "hdr",
        "tga" => "tga",
        "dds" => "dds",
        "qoi" => "qoi",
        "ff" | "farbfeld" => "ff",
        "jp2" | "j2k" | "j2c" | "jpc" | "jpx" => "jp2",
        "ppm" | "pgm" | "pnm" | "pbm" => "pnm",
        "dng" | "nef" | "cr2" | "cr3" | "arw" | "orf" | "raf" | "rw2" => "dng",
        "svg" | "svgz" => "svg",
        "appimage" | "snap" | "flatpak" | "flatpakref" => "package",
        "exe" | "dll" => "pe",
        "ico" => "ico",
        _ => return None,
    })
}
impl Thumbs {
    pub fn new(
        edge: u32,
        capacity: usize,
        workers: usize,
        cx: &App,
    ) -> (Self, Receiver<ResultItem>) {
        let (tx, rx) = async_channel::bounded::<Job>(64);
        let (slow, heavy) = async_channel::bounded::<Job>(if edge == 320 { 5 } else { 4 });
        let (done, results) = async_channel::bounded(16);
        let root = xdg("XDG_CACHE_HOME", ".cache").join("thumbs-v1");
        if edge == 320 {
            let path = root.clone();
            let delay = cx
                .background_executor()
                .timer(std::time::Duration::from_secs(5));
            cx.background_executor()
                .spawn(async move {
                    delay.await;
                    prune(&path)
                })
                .detach();
        }
        // Keep document conversion and audio decoding off the fast image queue.
        for i in 0..=workers + usize::from(edge > 320) {
            let rx = if i >= workers {
                heavy.clone()
            } else {
                rx.clone()
            };
            let (done, root) = (done.clone(), root.clone());
            // An unopened inspector or a text-only folder needs no decoder
            // threads. Await the first job cheaply, then dedicate a worker to
            // the blocking codec so it cannot tie up the shared executor.
            cx.background_executor()
                .spawn(async move {
                    let Ok(first) = rx.recv().await else {
                        return;
                    };
                    std::thread::spawn(move || {
                        let _ = fs::DirBuilder::new()
                            .recursive(true)
                            .mode(0o700)
                            .create(&root);
                        for job in std::iter::once(first)
                            .chain(std::iter::from_fn(|| rx.recv_blocking().ok()))
                        {
                            // Discard queued work for rows that have scrolled away.
                            // A skipped item must never become a cached decoder failure.
                            if job.seen.lock().unwrap().elapsed().as_millis() > 650 {
                                if done.send_blocking((job.key, None)).is_err() {
                                    break;
                                }
                                continue;
                            }
                            let mut job = job;
                            let result = decode_job(&root, &mut job, edge).unwrap_or_default();
                            if done.send_blocking((job.key, Some(result))).is_err() {
                                break;
                            }
                        }
                    });
                })
                .detach();
        }
        (
            Self {
                edge,
                ready: RefCell::new(LruCache::new(capacity.try_into().unwrap())),
                pending: Default::default(),
                tx,
                slow,
            },
            results,
        )
    }
    pub fn get(&self, e: &Entry) -> Thumb {
        self.page(e, 1)
    }
    pub fn tile(&self, e: &Entry, index: Option<&Arc<crate::archives::Index>>) -> Thumb {
        let Some(index) = index else {
            return self.get(e);
        };
        if !e.regular || e.size == 0 || e.size > 32 << 20 {
            return None;
        }
        let format = format(&e.ext)?;
        self.request(e, format, 1, self.cache_key(e, 1), Some(index))
    }
    pub fn page(&self, e: &Entry, page: u32) -> Thumb {
        if !e.regular || e.size == 0 {
            return None;
        }
        let format = format(&e.ext)?;
        let key = self.cache_key(e, page);
        self.request(e, format, page, key, None)
    }
    pub fn failed(&self, e: &Entry, page: u32) -> bool {
        self.ready
            .borrow()
            .peek(&self.cache_key(e, page))
            .is_some_and(|pair| pair.0.is_none())
    }
    pub fn normals(&self, e: &Entry) -> Option<model::Map> {
        self.ready.borrow().peek(&self.cache_key(e, 1))?.1.clone()
    }
    fn cache_key(&self, e: &Entry, page: u32) -> Key {
        let mut h = blake3::Hasher::new();
        // A single envelope on disk serves the inspector and all grid sizes.
        let size = if media::audio(&e.ext) {
            960
        } else if format(&e.ext) == Some("package") {
            192
        } else {
            self.edge
        };
        h.update(&size.to_le_bytes());
        if media::audio(&e.ext) {
            h.update(b"rms-v3");
        }
        if e.ext == "3mf" {
            h.update(b"3mf-assembly-v2");
        }
        if page > 1 {
            h.update(&page.to_le_bytes());
        }
        h.update(e.path.as_os_str().as_encoded_bytes());
        h.update(&e.stamp.to_le_bytes());
        h.update(&e.size.to_le_bytes());
        h.finalize()
    }
    fn request(
        &self,
        e: &Entry,
        format: &'static str,
        page: u32,
        key: Key,
        archive: Option<&Arc<crate::archives::Index>>,
    ) -> Thumb {
        if let Some(t) = self.ready.borrow_mut().get(&key) {
            return t.0.clone();
        }
        let mut pending = self.pending.borrow_mut();
        let queue = if matches!(format, "audio" | "document" | "model" | "package") {
            &self.slow
        } else {
            &self.tx
        };
        if let Some(seen) = pending.get(&key) {
            *seen.lock().unwrap() = Instant::now();
            return None;
        }
        let seen = Arc::new(Mutex::new(Instant::now()));
        if queue
            .try_send(Job {
                key,
                // A queued preview may close before the worker runs. Capture
                // its cache destination while the temporary directory is live.
                private: crate::archives::private_cache(&e.path),
                archive: archive.map(|a| (Arc::downgrade(a), e.size)),
                seen: seen.clone(),
                path: e.path.clone(),
                format,
                stamp: e.stamp,
                page,
            })
            .is_ok()
        {
            pending.insert(key, seen);
        }
        None
    }
    pub fn finish(&self, (key, result): ResultItem, cx: &mut App) {
        self.pending.borrow_mut().remove(&key);
        let Some(result) = result else { return };
        if let Some((_, (Some(old), _))) = self.ready.borrow_mut().push(key, result) {
            cx.drop_image(old, None)
        }
    }
}
fn decode_job(root: &Path, job: &mut Job, edge: u32) -> Option<Cached> {
    // Decode the materialized path with the existing bounded codecs, but
    // publish under the original virtual path so normal maps and thumbnails
    // can be reused. The directory outlives this worker's decoder.
    let _private = if let Some((index, size)) = &job.archive {
        let file = index
            .upgrade()?
            .preview(&job.path, *size, true, &Default::default())
            .ok()?;
        job.path = file.entry.path.clone();
        job.stamp = file.entry.stamp;
        job.private = Some(crate::archives::private_cache(&job.path)?);
        Some(file)
    } else {
        None
    };
    let root = job.private.as_deref().unwrap_or(root);
    if job.format == "model" {
        let map = normal_map(root, job)?;
        Some((Some(model::initial(&map)), Some(Arc::new(map))))
    } else {
        Some((load(root, job, edge), None))
    }
}
fn normal_map(root: &Path, j: &Job) -> Option<image::RgbaImage> {
    let dst = root.join(format!("{}.png", j.key));
    if let Ok(im) = image::open(&dst) {
        return Some(im.into_rgba8());
    }
    let map = model::thumbnail(&j.path, j.stamp)?;
    let tmp = dst.with_extension(format!("{}.tmp.png", std::process::id()));
    if map.save(&tmp).is_ok() {
        let _ = fs::rename(&tmp, &dst);
    }
    Some(map)
}
// Decode disposal/blending and timing on a worker. Only the inspector keeps
// multiple frames. Reduce resolution progressively on long animations.
pub(crate) fn web_image(path: &Path, format: &str, edge: u32) -> Thumb {
    use image::{AnimationDecoder, Delay, Frame, ImageDecoder};
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 128 << 20 {
        return None;
    }
    let input = std::io::BufReader::new(file);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    limits.max_alloc = Some(192 << 20);
    let (size, frames) = if format == "png" {
        let decoder = image::codecs::png::PngDecoder::with_limits(input, limits).ok()?;
        if !decoder.is_apng().ok()? {
            return None;
        }
        (decoder.dimensions(), decoder.apng().ok()?.into_frames())
    } else if format == "gif" {
        let mut d = image::codecs::gif::GifDecoder::new(input).ok()?;
        d.set_limits(limits).ok()?;
        (d.dimensions(), d.into_frames())
    } else {
        let mut d = image::codecs::webp::WebPDecoder::new(input).ok()?;
        d.set_limits(limits).ok()?;
        if !d.has_animation() {
            let (w, h) = d.dimensions();
            if u64::from(w) * u64::from(h) > 24_000_000 {
                return None;
            }
            let orientation = d.orientation().ok();
            let mut im = image::DynamicImage::from_decoder(d).ok()?;
            if let Some(o) = orientation {
                im.apply_orientation(o);
            }
            return render(native::fit(im, edge)?);
        }
        (d.dimensions(), d.into_frames())
    };
    let pixels = u64::from(size.0) * u64::from(size.1);
    if pixels == 0 || pixels > 24_000_000 {
        return None;
    }
    let scale = (edge as f64 / size.0.max(size.1) as f64).min(1.);
    let mut w = (size.0 as f64 * scale).round().max(1.) as u32;
    let mut h = (size.1 as f64 * scale).round().max(1.) as u32;
    let mut out = Vec::<Frame>::new();
    let reduce = |frame: Frame, w, h| {
        let delay = frame.delay();
        let buf = resize_to(
            image::DynamicImage::ImageRgba8(frame.into_buffer()),
            w,
            h,
            fast_image_resize::FilterType::Bilinear,
        )?
        .into_rgba8();
        Some(Frame::from_parts(buf, 0, 0, delay))
    };
    let count = if edge == 320 {
        1
    } else {
        600.min(300_000_000 / pixels)
    };
    for frame in frames.take(count as usize) {
        let frame = frame.ok()?;
        while (out.len() + 1) * w as usize * h as usize > 8_388_608 {
            w = (w / 2).max(1);
            h = (h / 2).max(1);
            out = out
                .into_iter()
                .map(|f| reduce(f, w, h))
                .collect::<Option<_>>()?;
        }
        let frame = if (w, h) == size {
            frame
        } else {
            reduce(frame, w, h)?
        };
        let delay = if std::time::Duration::from(frame.delay()).as_millis() < 16 {
            Delay::from_numer_denom_ms(16, 1)
        } else {
            frame.delay()
        };
        let mut buf = frame.into_buffer();
        for p in buf.pixels_mut() {
            p.0.swap(0, 2)
        }
        out.push(Frame::from_parts(buf, 0, 0, delay));
    }
    (!out.is_empty()).then(|| Arc::new(RenderImage::new(out)))
}

// Poppler writes RGB directly into a bounded pipe. Don't encode a PNG in
// Poppler and then open and decode it again before the first paint.
fn pdf_page(pdf: &Path, page: u32, edge: u32, dst: &Path) -> Thumb {
    // One-shot grid jobs should not evict an open inspector document.
    let rgba = media::pdf::render(pdf, page, edge).or_else(|| pdf_once(pdf, page, edge))?;
    native::cache(dst, &rgba);
    render(rgba)
}
fn pdf_once(pdf: &Path, page: u32, edge: u32) -> Option<image::RgbaImage> {
    let data = crate::helper::output(
        Command::new("pdftoppm")
            .args([
                "-f",
                &page.to_string(),
                "-singlefile",
                "-scale-to",
                &edge.to_string(),
            ])
            .arg(pdf),
        10,
        (edge as usize + 1).pow(2) * 3 + 512,
    )?;
    let rgb = image::load_from_memory_with_format(&data, image::ImageFormat::Pnm)
        .ok()?
        .into_rgb8();
    Some(image::DynamicImage::ImageRgb8(rgb).into_rgba8())
}

fn load(root: &Path, j: &Job, edge: u32) -> Thumb {
    if (matches!(j.format, "gif" | "webp") || j.format == "png" && edge > 320)
        && let Some(im) = web_image(&j.path, j.format, edge)
    {
        return Some(im);
    }
    let size = edge.to_string();
    let dst = root.join(format!("{}.png", j.key));
    if !dst.exists()
        && let Some(im) = native::decode(&j.path, j.format, edge)
    {
        native::cache(&dst, &im);
        return render(im);
    }
    // Coalesce simultaneous waveform requests without blocking other tracks.
    static WAVES: [Mutex<()>; 16] = [const { Mutex::new(()) }; 16];
    let guard = (matches!(j.format, "audio" | "package") && !dst.exists())
        .then(|| WAVES[j.key.as_bytes()[0] as usize % 16].lock().unwrap());
    if !dst.exists() {
        let tmp = dst.with_extension(format!("{}.tmp.png", std::process::id()));
        let ext = j.path.extension()?.to_str()?.to_lowercase();
        let embedded = match j.format {
            "document" if media::book(&ext) => Some(media::cover(&j.path, &ext, j.page, edge)?),
            "embedded" => Some(media::embedded(&j.path, &ext, edge)?),
            "document" if edge == 320 && media::office(&ext) => {
                media::embedded(&j.path, &ext, edge)
            }
            _ => None,
        };
        if let Some(im) = embedded {
            native::cache(&dst, &im);
            return render(im);
        }
        let custom = match j.format {
            "audio" => Some(media::waveform(&j.path, &tmp)),
            "font" => Some(media::specimen(&j.path, &tmp, edge)),
            "package" => {
                Some(crate::packages::icon(&j.path, &ext).and_then(|im| im.save(&tmp).ok()))
            }
            "pe" => Some(windows_icon(&j.path).and_then(|im| im.save(&tmp).ok())),
            _ => None,
        };
        if let Some(done) = custom {
            done?;
            fs::rename(&tmp, &dst).ok()?;
        } else {
            let mut cmd;
            match j.format {
                "video" => {
                    cmd = Command::new("ffmpegthumbnailer");
                    cmd.stdin(Stdio::null())
                        .args(["-s", &size, "-t", "15%", "-i"])
                        .arg(&j.path)
                        .arg("-o")
                        .arg(&tmp);
                }
                "svg" => return None,
                "document" => {
                    let pdf = media::document(&j.path, j.stamp, &ext, root)?;
                    return pdf_page(&pdf, j.page, edge, &dst);
                }
                fmt => {
                    cmd = Command::new("magick");
                    cmd.args([
                        "-limit",
                        "thread",
                        "1",
                        "-limit",
                        "memory",
                        "96MiB",
                        "-limit",
                        "disk",
                        "0",
                        &format!("{fmt}:-[0]"),
                        "-auto-orient",
                        "-thumbnail",
                        &format!("{edge}x{edge}>"),
                        "-strip",
                        "-depth",
                        "8",
                    ])
                    .arg(&tmp)
                    .stdin(fs::File::open(&j.path).ok()?);
                }
            }
            let mut ok = crate::helper::status(&mut cmd, 12);
            // Short clips and unseekable containers can fail percentage seeks.
            if !ok && j.format == "video" {
                ok = crate::helper::status(
                    Command::new("ffmpeg")
                        .stdin(Stdio::null())
                        .args([
                            "-nostdin",
                            "-loglevel",
                            "error",
                            "-threads",
                            "1",
                            "-protocol_whitelist",
                            "file",
                            "-i",
                        ])
                        .arg(&j.path)
                        .args([
                            "-an",
                            "-frames:v",
                            "1",
                            "-vf",
                            &format!("scale={edge}:{edge}:force_original_aspect_ratio=decrease"),
                            "-threads",
                            "1",
                            "-y",
                        ])
                        .arg(&tmp),
                    10,
                );
            }
            if !ok || fs::rename(&tmp, &dst).is_err() {
                let _ = fs::remove_file(tmp);
                return None;
            }
        }
    }
    drop(guard);
    let rgba = match image::open(&dst) {
        Ok(im) if j.format == "audio" && edge == 320 => im.thumbnail(320, 96).into_rgba8(),
        Ok(im) => im.into_rgba8(),
        Err(_) => {
            let _ = fs::remove_file(dst);
            return None;
        }
    };
    render(rgba)
}
pub(crate) fn render(mut rgba: image::RgbaImage) -> Thumb {
    for p in rgba.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}
fn prune(root: &Path) {
    let Ok(items) = fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<_> = items
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let path = e.path();
            if path.file_stem()?.len() != 64
                || !matches!(path.extension()?.to_str()?, "png" | "pdf")
            {
                return None;
            }
            Some((m.modified().ok()?, m.len(), path))
        })
        .collect();
    files.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    let mut total = 0;
    for (_, len, path) in files {
        total += len;
        if total > 512 * 1024 * 1024 {
            let _ = fs::remove_file(path);
        }
    }
}

// Executables can be several GB. Read just the PE headers and a bounded
// resource tree. Fetch the selected group and pixel data by RVA, even when
// .rsrc comes after a very large .text or contains other large assets.
fn windows_icon(path: &Path) -> Option<image::DynamicImage> {
    windows_icon_file(&fs::File::open(path).ok()?)
}
pub(crate) fn windows_icon_file(file: &fs::File) -> Option<image::DynamicImage> {
    use pelite::resources::{Name, Resources, group::GroupIcon};
    use std::os::unix::fs::FileExt;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let bytes = |offset: u64, len: u32| {
        if len == 0 || offset.checked_add(u64::from(len))? > meta.len() {
            return None;
        }
        let mut data = vec![0u8; len as usize];
        file.read_exact_at(&mut data, offset).ok()?;
        Some(data)
    };
    let mut headers = bytes(0, meta.len().min(8192) as u32)?;
    if !headers.starts_with(b"MZ") {
        return None;
    }
    if pelite::PeFile::from_bytes(&headers).is_err() && meta.len() > 8192 {
        headers = bytes(0, meta.len().min(256 << 10) as u32)?;
    }
    let pe = pelite::PeFile::from_bytes(&headers).ok()?;
    let dir = pe
        .data_directory()
        .get(pelite::image::IMAGE_DIRECTORY_ENTRY_RESOURCE)?;
    let read = |addr: u32, size: u32, cap: u32| {
        if addr == 0 || size > cap {
            return None;
        }
        pe.section_headers().iter().find_map(|section| {
            let delta = addr.checked_sub(section.VirtualAddress)?;
            if delta.checked_add(size)? > section.SizeOfRawData {
                return None;
            }
            bytes(u64::from(section.PointerToRawData) + u64::from(delta), size)
        })
    };
    // The tree normally fits on one page. Fall back to a larger directory
    // window only for programs with unusually many resources.
    let mut scanned = 0;
    let mut budget = 8u32 << 20;
    for cap in [32768, 1 << 20] {
        let length = dir.Size.min(cap);
        if length == scanned {
            break;
        }
        scanned = length;
        let tree = read(dir.VirtualAddress, length, cap)?;
        let resources = Resources::new(&tree, dir);
        let Ok(root) = resources.root() else {
            continue;
        };
        let (Ok(groups), Ok(icons)) = (
            root.get_dir(Name::GROUP_ICON),
            root.get_dir(pelite::resources::group::ResourceType::Icon.into()),
        ) else {
            continue;
        };
        for entry in groups.entries().take(8) {
            let Some(record) = entry
                .entry()
                .ok()
                .and_then(|e| e.dir())
                .and_then(|d| d.first_data().ok())
            else {
                continue;
            };
            let record = record.image();
            let Some(header) = read(record.OffsetToData, record.Size, 64 << 10) else {
                continue;
            };
            let Ok(group) = GroupIcon::new(resources, &header) else {
                continue;
            };
            let mut entries = group.entries().iter().take(64).collect::<Vec<_>>();
            entries.sort_by_key(|e| {
                std::cmp::Reverse((
                    if e.bWidth == 0 {
                        256
                    } else {
                        u16::from(e.bWidth)
                    },
                    e.wBitCount,
                ))
            });
            for e in entries {
                let Ok(record) = icons.get_dir(e.nId.into()).and_then(|d| d.first_data()) else {
                    continue;
                };
                let record = record.image();
                let Some(raw) = read(record.OffsetToData, record.Size, budget.min(4 << 20)) else {
                    continue;
                };
                budget -= record.Size;
                // Rebuild just one ICO entry, so a malformed resolution cannot
                // invalidate other images in the same group.
                let mut data = vec![0, 0, 1, 0, 1, 0, e.bWidth, e.bHeight, e.bColorCount, 0];
                data.extend(e.wPlanes.to_le_bytes());
                data.extend(e.wBitCount.to_le_bytes());
                data.extend((raw.len() as u32).to_le_bytes());
                data.extend(22u32.to_le_bytes());
                data.extend_from_slice(&raw);
                let mut decoder = image::ImageReader::with_format(
                    std::io::Cursor::new(data),
                    image::ImageFormat::Ico,
                );
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(512);
                limits.max_image_height = Some(512);
                limits.max_alloc = Some(8 << 20);
                decoder.limits(limits);
                if let Ok(icon) = decoder.decode() {
                    return Some(icon);
                }
            }
        }
    }
    None
}
#[test]
fn embedded_windows_icon() {
    if std::process::Command::new("x86_64-w64-mingw32-windres")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let path = d.path();
    image::RgbaImage::from_pixel(64, 64, image::Rgba([40, 150, 220, 255]))
        .save(path.join("test.ico"))
        .unwrap();
    fs::write(path.join("test.rc"), "1 ICON \"test.ico\"\n").unwrap();
    fs::write(path.join("test.c"), "int main(){return 0;}").unwrap();
    assert!(
        Command::new("x86_64-w64-mingw32-windres")
            .current_dir(path)
            .args(["test.rc", "test.o"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("x86_64-w64-mingw32-gcc")
            .current_dir(path)
            .args(["test.c", "test.o", "-o", "app.exe"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        windows_icon(&path.join("app.exe"))
            .unwrap()
            .to_rgba8()
            .get_pixel(0, 0)
            .0,
        [40, 150, 220, 255]
    );
    // Move .rsrc after a sparse gap without linking or reading a huge binary.
    use std::os::unix::fs::FileExt;
    let mut source = fs::read(path.join("app.exe")).unwrap();
    let read = |off: usize| u32::from_le_bytes(source[off..off + 4].try_into().unwrap()) as usize;
    let nt = read(0x3c);
    let section = nt + 24 + (read(nt + 20) & 0xffff);
    let slot = (0..(read(nt + 6) & 0xffff))
        .map(|i| section + 40 * i)
        .find(|&i| source[i..].starts_with(b".rsrc\0"))
        .unwrap();
    let (start, size) = (read(slot + 20), read(slot + 16));
    let offset = 128u32 << 20;
    source[slot + 20..slot + 24].copy_from_slice(&offset.to_le_bytes());
    let sparse = fs::File::create_new(path.join("large.exe")).unwrap();
    sparse.write_all_at(&source, 0).unwrap();
    sparse
        .write_all_at(&source[start..start + size], offset.into())
        .unwrap();
    assert_eq!(
        windows_icon_file(&sparse)
            .unwrap()
            .to_rgba8()
            .get_pixel(0, 0)
            .0,
        [40, 150, 220, 255]
    );
    sparse.set_len(u64::from(offset) + 32).unwrap();
    assert!(windows_icon_file(&sparse).is_none());
}

#[test]
fn web_preview_timing_and_grid_still() {
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};
    let dir = tempfile::tempdir().unwrap();
    let gif = dir.path().join("motion.gif");
    let mut encoder = GifEncoder::new(fs::File::create(&gif).unwrap());
    for (color, delay) in [([255, 0, 0, 255], 80), ([0, 0, 255, 255], 200)] {
        encoder
            .encode_frame(Frame::from_parts(
                RgbaImage::from_pixel(5, 4, Rgba(color)),
                0,
                0,
                Delay::from_numer_denom_ms(delay, 1),
            ))
            .unwrap();
    }
    drop(encoder);
    let preview = web_image(&gif, "gif", 1280).unwrap();
    assert_eq!(preview.frame_count(), 2);
    assert_eq!(preview.delay(1).numer_denom_ms(), (200, 1));
    assert_eq!(&preview.as_bytes(0).unwrap()[..4], &[0, 0, 255, 255]);
    assert_eq!(web_image(&gif, "gif", 320).unwrap().frame_count(), 1);
    let webp = dir.path().join("image.webp");
    RgbaImage::from_pixel(4, 2, Rgba([16, 32, 64, 128]))
        .save(&webp)
        .unwrap();
    let preview = web_image(&webp, "webp", 1280).unwrap();
    assert_eq!(&preview.as_bytes(0).unwrap()[..4], &[64, 32, 16, 128]);
}
pub(crate) fn convert_source(path: &Path, fmt: &str, edge: u32) -> Option<image::RgbaImage> {
    native::decode(path, fmt, edge)
}
