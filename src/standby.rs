//! A single-use renderer for an unmapped window. The next compatible
//! invocation takes ownership of the process after a local handshake.
//! No browser or live filesystem monitors run in standby. Tool snapshots
//! are prepared once, then transferred without copying on activation.
use super::*;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    env,
    io::{self, Read, Write},
    os::linux::net::SocketAddrExt,
    os::unix::{
        ffi::OsStrExt,
        net::{SocketAddr, UnixListener, UnixStream},
    },
    process::Stdio,
};

pub(crate) const IDLE: Duration = Duration::from_secs(180);
fn endpoint() -> Option<SocketAddr> {
    let program = crate::worker::image_file().unwrap_or_else(crate::worker::running);
    activation::endpoint_for(&program)
}

pub(crate) fn receive(stream: &UnixStream) -> io::Result<activation::Request> {
    activation::check(stream)?;
    let mut bytes = Vec::new();
    stream.take(8194).read_to_end(&mut bytes)?;
    let Some(body) = bytes.strip_suffix(&[0]) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let mut fields = body
        .split(|&b| b == 0)
        .map(std::ffi::OsStr::from_bytes)
        .peekable();
    let mode = fields
        .peek()
        .map_or(activation::Mode::New, |s| activation::Mode::parse(s));
    if mode != activation::Mode::New {
        fields.next();
    }
    let tool = fields.peek().and_then(|s| activation::Tool::parse(s));
    if tool.is_some() {
        fields.next();
    }
    let paths: Vec<_> = fields.take(3).map(PathBuf::from).collect();
    if paths.len() > if tool.is_some() { 1 } else { 2 }
        || paths.iter().any(|p| !p.is_absolute())
        || bytes.len() > 8192
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let request = activation::Request { mode, paths, tool };
    if !request.valid() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(request)
}

// Only a process that actually displayed a browser can prime its successor.
// In particular, an expired or duplicate standby must never respawn itself.
static REARM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn rearm(enabled: bool) {
    REARM.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

pub fn prepare() {
    if cfg!(feature = "ui-test") || !available() {
        return;
    }
    let subscribed = service::active();
    if !subscribed && !REARM.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Ok(exe) = service::executable() {
        if subscribed && service::serves(&exe) {
            return;
        }
        let _ = service::host_command(&exe)
            .arg(if persistent() {
                "--prewarm"
            } else {
                "--standby"
            })
            // Do not hold a directory on a removable drive open after exit.
            .current_dir("/")
            .env_remove("DESKTOP_STARTUP_ID")
            .env_remove("XDG_ACTIVATION_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

// Warm only the sizes used by the sidebar, file rows and window chrome.
// Each size is a separate rasterization and GPU upload.
#[rustfmt::skip]
const WARM_ICONS: &[(f32, &[&str])] = &[
    (10., &["house"]),
    (12., &["hard-drive", "bookmark", "chevron-right"]),
    (13., &["x", "pin", "file", "folder", "chevron-right", "window-minimize", "window-maximize", "window-restore"]),
    (14., &["x", "plus", "folder", "chevron-right", "chevron-left", "arrow-down", "arrow-up", "panels-top-left", "window-close", "check"]),
    (15., &["x", "tools", "bookmark", "eject", "drag", "hard-drive", "monitor"]),
    (16., &["panels-top-left", "layers", "command", "folder-plus"]),
    (18., &["chevron-left", "folder", "file", "file-document", "hard-drive", "folder-network"]),
    (19., &["trash-2", "hard-drive", "folder-network"]),
];

pub struct Slot {
    browser: Option<Entity<Browser>>,
    font: gpui::Font,
    setup: bool,
}
impl Render for Slot {
    fn render(&mut self, w: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if let Some(browser) = &self.browser {
            return browser.clone().into_any_element();
        }
        // Fill the real window's glyph atlas. This scene is replaced in the
        // activation callback, before GPUI presents anything.
        let glyphs = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789 .,:/-_ ()…→";
        let scale = w.scale_factor();
        div()
            .bg(rgb(0x171717))
            .rounded(px(4.))
            .font(self.font.clone())
            .flex()
            .flex_col()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        // The window keeps the previous frame's line layouts.
                        // Warm static labels without reading any directory or retaining paths.
                        let style = w.text_style();
                        let prime = |label: &'static str, size| {
                            w.text_system().layout_line(
                                label,
                                ui::appearance::text_dp(size),
                                &[style.to_run(label.len())],
                                None,
                            );
                        };
                        for label in STANDARD_PLACES
                            .iter()
                            .map(|p| p.0)
                            .chain(activation::Tool::ALL.iter().map(|t| t.title()))
                            .chain(["Root", "Trash", "Places"])
                        {
                            prime(label, 12.5);
                        }
                        for label in [
                            "Storage",
                            "Bookmarks",
                            "Tools",
                            "Folder",
                            "More volumes",
                            "File system",
                        ] {
                            prime(label, 12.);
                        }
                        for (row, size) in [11., 12., 12.5, 13.].into_iter().enumerate() {
                            let line = w.text_system().shape_line(
                                glyphs.into(),
                                ui::appearance::text_dp(size),
                                &[w.text_style().to_run(glyphs.len())],
                                None,
                            );
                            // Flex layout snaps padding to whole pixels. Paint at
                            // each physical subpixel origin directly instead.
                            for step in 0..4 {
                                let pos = bounds.origin
                                    + point(px(step as f32 / (4. * scale)), px(row as f32 * 24.));
                                let _ = line.paint(pos, px(24.), TextAlign::Left, None, w, cx);
                            }
                        }
                    },
                )
                .w_full()
                .h(px(100.)),
            )
            .child(
                div()
                    .text_size(ui::appearance::text_dp(12.5))
                    .font_weight(FontWeight::BOLD)
                    .child(glyphs),
            )
            .child(
                div().flex().flex_wrap().children(
                    [
                        Cmd::Back,
                        Cmd::Forward,
                        Cmd::Up,
                        Cmd::Split,
                        Cmd::Grid,
                        Cmd::List,
                        Cmd::Pin,
                        Cmd::Dock,
                        Cmd::Info,
                        Cmd::Settings,
                        Cmd::Refresh,
                        Cmd::NewTab,
                    ]
                    .map(|cmd| ui::icon(cmd.icon(), 16., 0xffffff)),
                ),
            )
            // Inter has a separate semibold face. Resolve and rasterize it
            // here when the setup card will be visible on the first frame.
            .when(self.setup, |d| {
                d.child(
                    div()
                        .text_size(ui::appearance::text_dp(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Quick setup"),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .children(
                        activation::Tool::ALL
                            .iter()
                            .map(|k| ui::icon(k.icon(), 17., 0xffffff)),
                    )
                    .children(STANDARD_PLACES.into_iter().flat_map(|(_, glyph)| {
                        let name = if glyph == "files" { "file-text" } else { glyph };
                        [11., 12.].map(|size| ui::icon(name, size, 0xffffff))
                    }))
                    .children(WARM_ICONS.iter().flat_map(|&(size, names)| {
                        names
                            .iter()
                            .map(move |&name| ui::icon(name, size, 0xffffff))
                    })),
            )
            .into_any_element()
    }
}

pub fn available() -> bool {
    initial_endpoint().is_some()
}

// Resolve before GPUI and the driver have a chance to change the environment.
pub(crate) fn initial_endpoint() -> Option<&'static SocketAddr> {
    static ADDRESS: std::sync::OnceLock<Option<SocketAddr>> = std::sync::OnceLock::new();
    ADDRESS.get_or_init(endpoint).as_ref()
}

pub fn park(w: &mut Window, cx: &mut App) -> Entity<Slot> {
    // Match the saved UI scale when warming the atlas. Re-read settings
    // on activation, since the user can still change them while we wait.
    let mut table = Default::default();
    let mut setup = true;
    let font = if let Ok(bytes) = fs::read(config())
        && let Ok(mut settings) = serde_json::from_slice::<Settings>(&bytes)
    {
        settings.ui_scale = settings.ui_scale.clamp(75, 175);
        settings.fonts.clamp_sizes();
        w.set_background_appearance(settings.effects.window());
        ui::appearance::apply(&settings, cx);
        table = settings.library;
        setup = !settings.setup_dismissed;
        settings.fonts.ui_font()
    } else {
        typefaces::Fonts::default().ui_font()
    };
    let slot = cx.new(|_| Slot {
        browser: None,
        font,
        setup,
    });
    let view = slot.downgrade();
    w.on_window_should_close(cx, move |_, cx| {
        let browser = view.upgrade().and_then(|v| v.read(cx).browser.clone());
        browser.is_none_or(|v| v.update(cx, |s, cx| s.can_close(cx)))
    });
    let root = slot.clone();
    let handle = w.window_handle();
    // The backend paints the first scene to a private texture. The async
    // continuation runs after that callback has returned to the event loop.
    w.on_next_frame(move |_, cx| {
        ui::tools::warm::Warm::standby(table, cx);
        // After the tool snapshots above have been prepared.
        memory::settle(Duration::from_millis(1500), cx);
        cx.spawn(async move |cx| {
            let request = cx
                .background_executor()
                .spawn(async { wait_for_launch() })
                .await;
            let Some((mut stream, launch, activated)) = request else {
                cx.update(|cx| cx.quit());
                return;
            };
            let _ = handle.update(cx, |_, w, cx| {
                let browser = cx.new(|cx| Browser::new(launch, None, w, cx));
                if env::var_os("NEWFM_TIMING").is_some() {
                    let b = browser.read(cx);
                    let ready = b.panes.iter().all(|p| !p.tab().loading);
                    let rows: usize = b.panes.iter().map(|p| p.tab().ids.len()).sum();
                    eprintln!(
                        "NewFM warm activation: {:?} ready={ready} rows={rows}",
                        activated.elapsed()
                    );
                }
                if stream.write_all(&[1]).is_err() {
                    cx.quit();
                    return;
                }
                rearm(browser.read(cx).settings.fast_reopen);
                root.update(cx, |s, cx| {
                    s.browser = Some(browser);
                    cx.notify()
                });
                w.refresh();
                w.activate_window();
            });
        })
        .detach();
    });
    slot
}

pub fn managed() -> bool {
    env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--managed-standby")
}

pub fn persistent() -> bool {
    env::args_os().nth(1).is_some_and(|arg| arg == "--prewarm")
}

fn wait_for_launch() -> Option<(UnixStream, startup::Launch, Instant)> {
    let address = initial_endpoint()?;
    let listener = UnixListener::bind_addr(address).ok()?;
    let start = Instant::now();
    let session = persistent() || managed();
    let owner = std::io::stdin();
    let count = if managed() { 2 } else { 1 };
    if env::var_os("NEWFM_TIMING").is_some() {
        eprintln!("NewFM standby ready");
    }
    loop {
        let left = if session {
            IDLE
        } else {
            IDLE.checked_sub(start.elapsed())?
        };
        let timeout = Timespec::try_from(left).ok()?;
        // Only the parked renderer observes the controller's lifetime pipe.
        // After handoff, stopping the service cannot terminate a live browser.
        let mut fds = [
            PollFd::new(&listener, PollFlags::IN),
            PollFd::new(&owner, PollFlags::IN),
        ];
        match poll(&mut fds[..count], Some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            // Drop an obsolete session renderer after a binary or display replacement.
            Ok(0) if session && endpoint()?.as_abstract_name() == address.as_abstract_name() => {
                continue;
            }
            Ok(0) | Err(_) => return None,
            Ok(_) if !fds[1].revents().is_empty() => return None,
            Ok(_) => {}
        }
        let (stream, _) = listener.accept().ok()?;
        if let Ok(request) = receive(&stream) {
            drop(listener);
            let activated = Instant::now();
            if env::var_os("NEWFM_TIMING").is_some() {
                eprintln!("NewFM launch accepted");
            }
            return Some((stream, startup::Launch::start(request, true), activated));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::receive;
    use std::{
        io::Write,
        os::unix::{ffi::OsStrExt, net::UnixStream},
    };

    fn decode(bytes: &[u8]) -> std::io::Result<crate::activation::Request> {
        let (mut sender, receiver) = UnixStream::pair()?;
        sender.write_all(bytes)?;
        drop(sender);
        receive(&receiver)
    }

    #[test]
    fn handoff_preserves_both_paths_including_non_utf8() {
        let paths = decode(b"/a b\0/\xff\0").unwrap().paths;
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].as_os_str().as_bytes(), b"/a b");
        assert_eq!(paths[1].as_os_str().as_bytes(), b"/\xff");
    }

    #[test]
    fn only_known_tabs_accept_optional_targets() {
        use crate::activation::{Request, Tool};
        for &tool in Tool::ALL {
            for paths in [vec![], vec![std::path::PathBuf::from("/some dir")]] {
                let request = Request {
                    mode: crate::activation::Mode::New,
                    tool: Some(tool),
                    paths,
                };
                let decoded = decode(&request.encode()).unwrap();
                assert_eq!(decoded.tool, Some(tool));
                assert_eq!(decoded.paths, request.paths);
            }
        }
    }

    #[test]
    fn reject_malformed_handoffs() {
        for request in [
            b"".as_slice(),
            b"/abc",
            b"abc\0",
            b"--allow-fixed-disks\0",
            b"--newfm-apply\0/foo\0",
            b"--standalone\0--boot-media\0",
            b"--standalone\0--tasks\0/file\0",
            b"--in-newfm\0--convert\0",
            b"--reveal\0--disk-usage\0",
            b"--search\0abc\0",
            b"--search\0/a\0/b\0",
            b"--boot-media\0--allow-fixed-disks\0",
            b"/a\0\0",
            b"/a\0/b\0/c\0",
        ] {
            assert!(decode(request).is_err());
        }
        let mut long = vec![b'/'; 8192];
        long.push(0);
        assert!(decode(&long).is_err());
    }
}
