//! A lazy libmpv software renderer. All native handles live on the playback
//! thread. Only decoded frames and playback positions cross into GPUI.
use super::*;
use anyhow::{Result, ensure};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    ptr::null_mut,
    sync::mpsc,
    thread,
};
type Ptr = *mut c_void;
#[repr(C)]
struct Param(i32, Ptr);
#[derive(Clone, Copy)]
pub enum Control {
    Play,
    Mute,
    Seek(f64),
    Resize(u32),
    Stop,
}
#[derive(Default)]
pub struct Player {
    pub path: Option<PathBuf>,
    pub frame: Option<Arc<RenderImage>>,
    pub paused: bool,
    pub muted: bool,
    pub time: f64,
    pub duration: f64,
    pub error: Option<String>,
    width: u32,
    tx: Option<mpsc::Sender<Control>>,
    token: Arc<()>,
}
enum Update {
    Frame(Arc<RenderImage>, f64, f64),
    Position(f64, f64),
    End,
    Error(String),
}
impl Drop for Player {
    fn drop(&mut self) {
        self.send(Control::Stop)
    }
}
impl Player {
    fn send(&self, cmd: Control) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }
    pub fn sync(&mut self, e: Option<&Entry>, width: f32, cx: &mut Context<Browser>) {
        if self.path.is_some() && self.path.as_ref() != e.map(|e| &e.path) {
            if let Some(old) = self.frame.take() {
                cx.drop_image(old, None)
            }
            *self = Self::default();
        }
        let w = ((width.ceil() as u32).clamp(240, 1280) + 31) & !31;
        if self.width != w {
            self.width = w;
            self.send(Control::Resize(w))
        }
    }
    pub fn control(&mut self, path: PathBuf, cmd: Control, cx: &mut Context<Browser>) {
        if self.tx.is_none() && matches!(cmd, Control::Mute) {
            self.muted = !self.muted;
            cx.notify();
            return;
        }
        if self.tx.is_some() {
            match cmd {
                Control::Play => self.paused = !self.paused,
                Control::Mute => self.muted = !self.muted,
                _ => {}
            }
            self.send(cmd);
        } else {
            let (tx, rx) = mpsc::channel();
            self.tx = Some(tx);
            self.path = Some(path.clone());
            self.error = None;
            self.paused = false;
            let (out, updates) = async_channel::bounded(2);
            let width = self.width;
            let mute = self.muted;
            let start = if let Control::Seek(pos) = cmd {
                pos
            } else {
                0.
            };
            thread::spawn(move || {
                if let Err(err) = play(path, width, mute, start, rx, &out, None) {
                    let _ = out.send_blocking(Update::Error(err.to_string()));
                }
            });
            self.token = Arc::new(());
            let token = Arc::downgrade(&self.token);
            cx.spawn(async move |view, cx| {
                while let Ok(msg) = updates.recv().await {
                    if token.strong_count() == 0 {
                        break;
                    }
                    if view
                        .update(cx, |s, cx| {
                            let p = &mut s.player;
                            match msg {
                                Update::Frame(frame, pos, len) => {
                                    if let Some(old) = p.frame.replace(frame) {
                                        cx.drop_image(old, None)
                                    }
                                    p.time = pos;
                                    p.duration = len
                                }
                                Update::Position(pos, len) => {
                                    p.time = pos;
                                    p.duration = len;
                                }
                                Update::End => {
                                    p.tx = None;
                                    p.paused = true;
                                    p.time = p.duration
                                }
                                Update::Error(err) => {
                                    p.error = Some(err);
                                    p.tx = None;
                                    p.paused = true
                                }
                            }
                            cx.notify()
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.notify()
    }
}

// Keep the library loaded while mpv's internal threads shut down. The ABI
// below is the stable libmpv.so.2 client.h and render.h API.
fn play(
    path: PathBuf,
    mut width: u32,
    mute: bool,
    start: f64,
    rx: mpsc::Receiver<Control>,
    out: &async_channel::Sender<Update>,
    scrub: Option<std::sync::Weak<std::sync::atomic::AtomicU32>>,
) -> Result<()> {
    use libloading::Library;
    static LIB: std::sync::OnceLock<Option<Library>> = std::sync::OnceLock::new();
    let lib = LIB
        .get_or_init(|| unsafe { Library::new("libmpv.so.2").ok() })
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Install mpv for inline playback"))?;
    macro_rules! api {
        ($name:ident, $ty:ty) => {
            let $name = unsafe { *lib.get::<$ty>(stringify!($name).as_bytes())? };
        };
    }
    api!(mpv_create, unsafe extern "C" fn() -> Ptr);
    api!(mpv_initialize, unsafe extern "C" fn(Ptr) -> i32);
    api!(mpv_terminate_destroy, unsafe extern "C" fn(Ptr));
    api!(
        mpv_set_option_string,
        unsafe extern "C" fn(Ptr, *const c_char, *const c_char) -> i32
    );
    api!(
        mpv_command,
        unsafe extern "C" fn(Ptr, *const *const c_char) -> i32
    );
    api!(
        mpv_get_property,
        unsafe extern "C" fn(Ptr, *const c_char, i32, Ptr) -> i32
    );
    api!(mpv_wait_event, unsafe extern "C" fn(Ptr, f64) -> *const i32);
    api!(
        mpv_render_context_create,
        unsafe extern "C" fn(*mut Ptr, Ptr, *mut Param) -> i32
    );
    api!(mpv_render_context_free, unsafe extern "C" fn(Ptr));
    api!(mpv_render_context_update, unsafe extern "C" fn(Ptr) -> u64);
    api!(
        mpv_render_context_render,
        unsafe extern "C" fn(Ptr, *mut Param) -> i32
    );
    api!(
        mpv_render_context_set_update_callback,
        unsafe extern "C" fn(Ptr, extern "C" fn(Ptr), Ptr)
    );
    extern "C" fn wake(data: Ptr) {
        unsafe { &*data.cast::<thread::Thread>() }.unpark()
    }
    let worker = thread::current();
    let ctx = unsafe { mpv_create() };
    ensure!(!ctx.is_null(), "Cannot start mpv");
    let mut render = null_mut();
    // All pointers in parameter arrays and commands are borrowed only for
    // the duration of each call. Free the renderer before the player.
    let result = (|| unsafe {
        for (k, v) in [
            (c"vo", c"libmpv"),
            (c"config", c"no"),
            (c"load-scripts", c"no"),
            (c"audio-display", c"no"),
            (c"osc", c"no"),
            (c"ytdl", c"no"),
            (c"mute", if mute { c"yes" } else { c"no" }),
        ] {
            mpv_set_option_string(ctx, k.as_ptr(), v.as_ptr());
        }
        if scrub.is_some() {
            mpv_set_option_string(ctx, c"pause".as_ptr(), c"yes".as_ptr());
            mpv_set_option_string(ctx, c"audio".as_ptr(), c"no".as_ptr());
            mpv_set_option_string(ctx, c"sub".as_ptr(), c"no".as_ptr());
        }
        if start > 0. {
            let value = CString::new(start.to_string())?;
            mpv_set_option_string(ctx, c"start".as_ptr(), value.as_ptr());
        }
        ensure!(mpv_initialize(ctx) >= 0, "Cannot initialize mpv");
        let mut setup = [Param(1, c"sw".as_ptr() as Ptr), Param(0, null_mut())];
        ensure!(
            mpv_render_context_create(&mut render, ctx, setup.as_mut_ptr()) >= 0,
            "Cannot create video surface"
        );
        mpv_render_context_set_update_callback(
            render,
            wake,
            (&worker as *const thread::Thread) as Ptr,
        );
        let command = |args: &[&CStr]| {
            let mut argv = args.iter().map(|arg| arg.as_ptr()).collect::<Vec<_>>();
            argv.push(std::ptr::null());
            mpv_command(ctx, argv.as_ptr())
        };
        let number = |key: &CStr| {
            let mut value = 0f64;
            mpv_get_property(ctx, key.as_ptr(), 5, (&mut value as *mut f64).cast());
            value
        };
        let audio = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|s| media::audio(&s.to_lowercase()));
        let mut previous_time = -1.;
        let file = CString::new(path.as_os_str().as_encoded_bytes())?;
        ensure!(command(&[c"loadfile", &file]) >= 0, "Cannot open media");
        let mut decoded = false;
        let mut dirty = false;
        let mut previous = u32::MAX;
        let mut last = Instant::now() - Duration::from_secs(1);
        loop {
            if let Some(token) = &scrub {
                let Some(latest) = token.upgrade() else {
                    return Ok(());
                };
                let wanted = latest.load(std::sync::atomic::Ordering::Relaxed);
                if wanted != previous && last.elapsed() > Duration::from_millis(55) {
                    let duration = number(c"duration");
                    if duration > 0. {
                        let pos = CString::new(
                            (duration * want_fraction(wanted))
                                .min((duration - 0.07).max(0.))
                                .to_string(),
                        )?;
                        command(&[c"seek", &pos, c"absolute+exact"]);
                        previous = wanted;
                        last = Instant::now()
                    }
                }
            }
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    Control::Stop => return Ok(()),
                    Control::Play => {
                        command(&[c"cycle", c"pause"]);
                    }
                    Control::Mute => {
                        command(&[c"cycle", c"mute"]);
                    }
                    Control::Resize(w) => {
                        width = w;
                        dirty = true
                    }
                    Control::Seek(pos) => {
                        let p = CString::new(pos.to_string())?;
                        command(&[c"seek", &p, c"absolute+exact"]);
                    }
                }
            }
            loop {
                match *mpv_wait_event(ctx, 0.) {
                    0 => break,
                    7 | 1 => {
                        ensure!(decoded, "Media could not be decoded");
                        let _ = out.send_blocking(Update::End);
                        return Ok(());
                    }
                    _ => {}
                }
            }
            if audio {
                let pos = number(c"time-pos");
                let len = number(c"duration");
                if len > 0. && pos != previous_time {
                    decoded = true;
                    previous_time = pos;
                    let _ = out.try_send(Update::Position(pos, len));
                }
                thread::park_timeout(Duration::from_millis(40));
                continue;
            }
            if mpv_render_context_update(render) & 1 != 0 || dirty {
                let aspect = number(c"video-params/aspect");
                if aspect > 0. {
                    let h = (width as f64 / aspect).round().clamp(1., 1080.) as u32;
                    let w = (h as f64 * aspect).round().clamp(1., width as f64) as u32;
                    let mut size = [w as i32, h as i32];
                    let mut stride = w as usize * 4;
                    let mut data = vec![0u8; stride * h as usize];
                    let mut params = [
                        Param(17, size.as_mut_ptr().cast()),
                        Param(18, c"bgr0".as_ptr() as Ptr),
                        Param(19, (&mut stride as *mut usize).cast()),
                        Param(20, data.as_mut_ptr().cast()),
                        Param(0, null_mut()),
                    ];
                    ensure!(
                        mpv_render_context_render(render, params.as_mut_ptr()) >= 0,
                        "Video frame unavailable"
                    );
                    for alpha in data.iter_mut().skip(3).step_by(4) {
                        *alpha = 255
                    }
                    decoded = true;
                    dirty = false;
                    let rgba = image::RgbaImage::from_raw(w, h, data).unwrap();
                    let frame = Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]));
                    let _ = out.try_send(Update::Frame(
                        frame,
                        number(c"time-pos"),
                        number(c"duration"),
                    ));
                } else {
                    dirty = true
                }
            }
            thread::park_timeout(Duration::from_millis(30));
        }
    })();
    unsafe {
        if !render.is_null() {
            mpv_render_context_free(render)
        }
        mpv_terminate_destroy(ctx);
    }
    result
}

fn want_fraction(v: u32) -> f64 {
    v as f64 / 256.
}
#[derive(Default)]
pub struct Scrub {
    pub path: Option<PathBuf>,
    pub frame: Option<Arc<RenderImage>>,
    pub pos: f32,
    pub seconds: f64,
    target: Arc<std::sync::atomic::AtomicU32>,
}
impl Scrub {
    pub fn clear(&mut self, cx: &mut Context<Browser>) {
        if let Some(frame) = self.frame.take() {
            cx.drop_image(frame, None);
            cx.notify()
        }
        *self = Self::default();
    }
    pub fn hover(&mut self, path: &PathBuf, pos: f32, cx: &mut Context<Browser>) {
        use std::sync::atomic::Ordering;
        if self.path.as_ref() == Some(path) {
            self.pos = pos;
            self.target
                .store((pos * 256.).round() as u32, Ordering::Relaxed);
            if self.frame.is_some() {
                cx.notify()
            }
            return;
        }
        self.clear(cx);
        self.path = Some(path.clone());
        self.pos = pos;
        self.target
            .store((pos * 256.).round() as u32, Ordering::Relaxed);
        let token = Arc::downgrade(&self.target);
        let file = path.clone();
        let check = token.clone();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            if token.strong_count() == 0 {
                return;
            }
            let (out, updates) = async_channel::bounded(2);
            thread::spawn(move || {
                if check.strong_count() == 0 || !prefetch::local(&file) {
                    return;
                }
                let (_tx, rx) = mpsc::channel();
                let _ = play(file, 384, true, 0., rx, &out, Some(check));
            });
            while let Ok(Update::Frame(frame, seconds, _)) = updates.recv().await {
                if token.strong_count() == 0 {
                    break;
                }
                if view
                    .update(cx, |s, cx| {
                        if let Some(old) = s.scrub.frame.replace(frame) {
                            cx.drop_image(old, None)
                        }
                        s.scrub.seconds = seconds;
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}
