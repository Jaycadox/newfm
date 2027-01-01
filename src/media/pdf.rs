//! One inspector document stays open across metadata, scrolling and prefetch.
//! Keep each renderer in a disposable child. The UI never waits for it.
use image::RgbaImage;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{LazyLock, mpsc},
    time::{Duration, Instant},
};

struct Session {
    key: (PathBuf, i64),
    child: Child,
    native: bool,
    pages: u32,
    aspect: f32,
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn receive(child: &mut Child, mut bytes: &mut [u8]) -> Option<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let pipe = child.stdout.as_mut()?;
    while !bytes.is_empty() {
        crate::helper::ready(pipe, deadline).ok()?;
        let n = pipe.read(bytes).ok()?;
        if n == 0 {
            return None;
        }
        bytes = &mut bytes[n..];
    }
    Some(())
}
impl Session {
    fn open(key: (PathBuf, i64)) -> Option<Self> {
        Self::start(key.clone(), true).or_else(|| Self::start(key, false))
    }
    fn start(key: (PathBuf, i64), native: bool) -> Option<Self> {
        let mut command = Command::new(std::env::current_exe().ok()?);
        crate::helper::limits(&mut command, 1024 << 20, None, Some(0));
        let child = command
            .arg(if native {
                "--newfm-pdf"
            } else {
                "--newfm-pdf-poppler"
            })
            .arg(&key.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut session = Self {
            key,
            child,
            native,
            pages: 0,
            aspect: 0.,
        };
        let mut header = [0; 8];
        receive(&mut session.child, &mut header)?;
        session.pages = u32::from_le_bytes(header[..4].try_into().ok()?);
        session.aspect = f32::from_le_bytes(header[4..].try_into().ok()?);
        (session.pages > 0 && session.pages <= 10_000_000 && (0.3..=3.).contains(&session.aspect))
            .then_some(session)
    }
    fn render(&mut self, page: u32, edge: u32) -> Option<RgbaImage> {
        if let Some(im) = self.read_page(page, edge) {
            return Some(im);
        }
        if !self.native {
            return None;
        }
        *self = Self::start(self.key.clone(), false)?;
        self.read_page(page, edge)
    }
    fn read_page(&mut self, page: u32, edge: u32) -> Option<RgbaImage> {
        let input = self.child.stdin.as_mut()?;
        input.write_all(&page.to_le_bytes()).ok()?;
        input.write_all(&edge.to_le_bytes()).ok()?;
        let mut dims = [0; 8];
        receive(&mut self.child, &mut dims)?;
        let w = u32::from_le_bytes(dims[..4].try_into().ok()?);
        let h = u32::from_le_bytes(dims[4..].try_into().ok()?);
        if w.max(h) > edge || w.min(h) == 0 {
            return None;
        }
        let mut im = RgbaImage::new(w, h);
        receive(&mut self.child, &mut im)?;
        Some(im)
    }
}
// An export pins a single decoder across all its pages. Scrolling another
// document in the inspector must not evict it or fill its request queue.
pub(crate) struct Document(Session);
impl Document {
    pub(crate) fn open(path: &Path) -> Option<Self> {
        let key = (path.to_owned(), crate::files::stamp(&path.metadata().ok()?));
        Some(Self(Session::open(key)?))
    }
    pub(crate) fn pages(&self) -> u32 {
        self.0.pages
    }
    pub(crate) fn render(&mut self, page: u32, edge: u32) -> Option<RgbaImage> {
        if !(1..=self.0.pages).contains(&page) || !(1..=4096).contains(&edge) {
            return None;
        }
        self.0.render(page, edge)
    }
}
type ResultData = (u32, f32, Option<RgbaImage>);
struct Request {
    key: (PathBuf, i64),
    page: Option<(u32, u32)>,
    reply: mpsc::Sender<ResultData>,
}
static QUEUE: LazyLock<mpsc::SyncSender<Request>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel::<Request>(4);
    std::thread::spawn(move || {
        let mut session = None::<Session>;
        loop {
            let job = match rx.recv_timeout(Duration::from_secs(15)) {
                Ok(job) => job,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    session = None;
                    continue;
                }
                Err(_) => break,
            };
            if session.as_ref().is_none_or(|s| s.key != job.key) {
                drop(session.take());
                session = Session::open(job.key);
            }
            let Some(doc) = session.as_mut() else {
                continue;
            };
            let image = if let Some((page, edge)) = job.page {
                if page == 0 || page > doc.pages {
                    continue;
                }
                let Some(im) = doc.render(page, edge) else {
                    session = None;
                    continue;
                };
                Some(im)
            } else {
                None
            };
            let _ = job.reply.send((doc.pages, doc.aspect, image));
        }
    });
    tx
});
fn request(path: &Path, page: Option<(u32, u32)>) -> Option<ResultData> {
    let (reply, rx) = mpsc::channel();
    let key = (path.to_owned(), crate::files::stamp(&path.metadata().ok()?));
    QUEUE.try_send(Request { key, page, reply }).ok()?;
    rx.recv_timeout(Duration::from_secs(12)).ok()
}
pub fn info(path: &Path) -> Option<(u32, f32)> {
    let (pages, aspect, _) = request(path, None)?;
    Some((pages, aspect))
}
pub fn render(path: &Path, page: u32, edge: u32) -> Option<RgbaImage> {
    if edge <= 320 {
        let key = (path.to_owned(), crate::files::stamp(&path.metadata().ok()?));
        return Session::open(key)?.render(page, edge);
    }
    request(path, Some((page, edge)))?.2
}

// Only entered via --newfm-pdf-poppler. All symbols use the stable Poppler GLib 8
// and Cairo 2 ABIs. Process exit releases the document and library state.
pub fn worker(path: &Path) -> Option<()> {
    use std::ffi::{CString, c_char, c_void};
    use std::ptr::null_mut;
    type Ptr = *mut c_void;
    let uri = CString::new(url::Url::from_file_path(path).ok()?.as_str()).ok()?;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    unsafe {
        let lib = libloading::Library::new("libpoppler-glib.so.8").ok()?;
        macro_rules! symbol {
            ($name:literal,$ty:ty) => {
                *lib.get::<$ty>($name.as_bytes()).ok()?
            };
        }
        let open = symbol!(
            "poppler_document_new_from_file",
            unsafe extern "C" fn(*const c_char, *const c_char, *mut Ptr) -> Ptr
        );
        let pages = symbol!(
            "poppler_document_get_n_pages",
            unsafe extern "C" fn(Ptr) -> i32
        );
        let get = symbol!(
            "poppler_document_get_page",
            unsafe extern "C" fn(Ptr, i32) -> Ptr
        );
        let size = symbol!(
            "poppler_page_get_size",
            unsafe extern "C" fn(Ptr, *mut f64, *mut f64)
        );
        let draw = symbol!("poppler_page_render", unsafe extern "C" fn(Ptr, Ptr));
        let release = symbol!("g_object_unref", unsafe extern "C" fn(Ptr));
        let surface = symbol!(
            "cairo_image_surface_create_for_data",
            unsafe extern "C" fn(*mut u8, i32, i32, i32, i32) -> Ptr
        );
        let create = symbol!("cairo_create", unsafe extern "C" fn(Ptr) -> Ptr);
        let scale = symbol!("cairo_scale", unsafe extern "C" fn(Ptr, f64, f64));
        let status = symbol!("cairo_status", unsafe extern "C" fn(Ptr) -> i32);
        let destroy = symbol!("cairo_destroy", unsafe extern "C" fn(Ptr));
        let flush = symbol!("cairo_surface_flush", unsafe extern "C" fn(Ptr));
        let free = symbol!("cairo_surface_destroy", unsafe extern "C" fn(Ptr));
        let doc = open(uri.as_ptr(), null_mut(), null_mut());
        if doc.is_null() {
            return None;
        }
        let n = pages(doc);
        if n < 1 {
            return None;
        }
        let dimensions = |index| {
            let p = get(doc, index);
            if p.is_null() {
                return None;
            }
            let (mut w, mut h) = (0., 0.);
            size(p, &mut w, &mut h);
            if !w.is_finite() || !h.is_finite() || w.min(h) <= 0. {
                return None;
            }
            Some((p, w, h))
        };
        let (first, w, h) = dimensions(0)?;
        release(first);
        output.write_all(&n.to_le_bytes()).ok()?;
        output
            .write_all(&((h / w).clamp(0.3, 3.) as f32).to_le_bytes())
            .ok()?;
        output.flush().ok()?;
        let mut req = [0; 8];
        while input.read_exact(&mut req).is_ok() {
            let page = i32::from_le_bytes(req[..4].try_into().ok()?);
            let edge = i32::from_le_bytes(req[4..].try_into().ok()?);
            if !(1..=n).contains(&page) || !(1..=4096).contains(&edge) {
                return None;
            }
            let (p, w, h) = dimensions(page - 1)?;
            let ratio = edge as f64 / w.max(h);
            let width = ((w * ratio).round() as i32).clamp(1, edge);
            let height = ((h * ratio).round() as i32).clamp(1, edge);
            // RGB24 uses a native-endian 32-bit word per pixel. Keep its
            // backing allocation alive until Cairo releases the surface.
            let mut pixels = vec![255u8; (width * height * 4) as usize];
            let s = surface(pixels.as_mut_ptr(), 1, width, height, width * 4);
            let ctx = create(s);
            scale(ctx, ratio, ratio);
            draw(p, ctx);
            let ok = status(ctx) == 0;
            destroy(ctx);
            flush(s);
            free(s);
            release(p);
            if !ok {
                return None;
            }
            for color in pixels.chunks_exact_mut(4) {
                if cfg!(target_endian = "little") {
                    color.swap(0, 2)
                } else {
                    color.rotate_left(1)
                }
                color[3] = 255;
            }
            output.write_all(&width.to_le_bytes()).ok()?;
            output.write_all(&height.to_le_bytes()).ok()?;
            output.write_all(&pixels).ok()?;
            output.flush().ok()?;
        }
        release(doc);
        // Poppler registers static GTypes. Never unload them before exit.
        std::mem::forget(lib);
    }
    Some(())
}

// Keep parser, interpreter and glyph caches inside the resource-limited
// worker. Files beyond the in-memory budget go to Poppler's file reader.
pub fn native(path: &Path) -> Option<()> {
    use hayro::{PixmapSettings, RenderCache, hayro_syntax::Pdf, render};
    let file = std::fs::File::open(path).ok()?;
    const MAX: u64 = 96 << 20;
    if file.metadata().ok()?.len() > MAX {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX {
        return None;
    }
    let pdf = Pdf::new(bytes).ok()?;
    let pages = pdf.pages();
    let n = u32::try_from(pages.len()).ok()?;
    let (w, h) = pages.first()?.render_dimensions();
    if !w.is_finite() || !h.is_finite() || w.min(h) <= 0. {
        return None;
    }
    let mut output = std::io::stdout().lock();
    output.write_all(&n.to_le_bytes()).ok()?;
    output
        .write_all(&(h / w).clamp(0.3, 3.).to_le_bytes())
        .ok()?;
    output.flush().ok()?;
    let mut input = std::io::stdin().lock();
    let mut request = [0; 8];
    let cache = RenderCache::new();
    let interpreter = Default::default();
    let settings = Default::default();
    while input.read_exact(&mut request).is_ok() {
        let index = u32::from_le_bytes(request[..4].try_into().ok()?).checked_sub(1)?;
        let edge = u32::from_le_bytes(request[4..].try_into().ok()?);
        if !(1..=4096).contains(&edge) {
            return None;
        }
        let page = pages.get(index as usize)?;
        let (w, h) = page.render_dimensions();
        let scale = edge as f32 / w.max(h);
        if !scale.is_finite() || !w.is_finite() || !h.is_finite() || w.min(h) * scale < 1. {
            return None;
        }
        let pixmap = render(
            page,
            &cache,
            &interpreter,
            &settings,
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: hayro::vello_cpu::color::palette::css::WHITE,
            },
        );
        output
            .write_all(&u32::from(pixmap.width()).to_le_bytes())
            .ok()?;
        output
            .write_all(&u32::from(pixmap.height()).to_le_bytes())
            .ok()?;
        output.write_all(pixmap.data_as_u8_slice()).ok()?;
        output.flush().ok()?;
    }
    Some(())
}
