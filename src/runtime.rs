//! Live release upgrades. Only the installer can propose a replacement,
//! using the verified transaction's own file. The UI never searches for
//! libraries by name, follows an update URL or uses a saved plugin path.
//! Only a different GPUI core, standard library or contract between the two
//! sides goes through the normal new-process handoff. The window keeps the
//! renderer and bundled tools it opened with until then.
mod bundle;
use crate::{activation, update};
use anyhow::{Context, Result, ensure};
pub(crate) use bundle::Host;
use std::{
    fs::{self, File},
    io::Read,
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::Duration,
};

static HOST: OnceLock<Host> = OnceLock::new();
// /proc/self/exe continues to refer to the display owner. Pin the current
// payload's *real* executable for worker launches and future transactions.
static PROGRAM: OnceLock<File> = OnceLock::new();

pub fn init(host: &Host) {
    let _ = HOST.set(*host);
}
pub(crate) fn share_pages() {
    if let Some(host) = HOST.get() {
        (host.publish)(-1, -1);
    }
}
/// The first page fault in a compressed AppImage block can stall a frame
/// on FUSE. Let the kernel fetch code in parallel with GPU initialization.
/// These are reclaimable cache pages. No private copy or retained mapping.
pub(crate) fn warm_image() {
    let Some(image) = activation::image_file() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("image-warm".into())
        .spawn(move || {
            use rustix::fs::{Advice, fadvise};
            use std::num::NonZeroU64;
            if !crate::prefetch::local_volume(&image) {
                return;
            }
            let Ok(bin) = std::env::current_exe() else {
                return;
            };
            let Some(usr) = bin.parent().and_then(Path::parent) else {
                return;
            };
            // Extract-and-run writes these files into the page cache already.
            if !rustix::fs::statfs(&bin).is_ok_and(|fs| fs.f_type == libc::FUSE_SUPER_MAGIC) {
                return;
            }
            let dir = usr.join("lib/newfm");
            // Linux caps each WILLNEED request. Match the SquashFS block
            // size so faults do not have to repeatedly decompress a block.
            const BLOCK: u64 = 1 << 20;
            for name in ["app.so", "display.so", "std.so"] {
                let Ok(file) = File::open(dir.join(name)) else {
                    continue;
                };
                let Ok(meta) = file.metadata() else { continue };
                if !meta.is_file() || meta.len() > 160 << 20 {
                    continue;
                }
                for offset in (0..meta.len()).step_by(BLOCK as usize) {
                    if fadvise(&file, offset, NonZeroU64::new(BLOCK), Advice::WillNeed).is_err() {
                        break;
                    }
                }
            }
        });
}

pub(crate) fn compatibility() -> Option<[u8; 32]> {
    HOST.get().map(|h| h.compatibility)
}
/// A renderer or I/O callback may still have a return address in an older
/// module, so none is ever unmapped. Unused code costs address space and a few
/// MB of relocated data. A native build also holds its code in the sealed
/// memory it shares with later windows, so it stops sooner.
pub fn available() -> bool {
    let limit = if activation::image_file().is_some() {
        24
    } else {
        6
    };
    HOST.get().is_some() && newfm_display::replacements() < limit
}

pub fn program() -> Option<PathBuf> {
    PROGRAM
        .get()
        .map(|f| format!("/proc/self/fd/{}", f.as_raw_fd()).into())
}

pub fn on_close() {
    newfm_display::on_close(crate::close_browser);
}

/// Extract only the replacement code, never the old window system. Keep
/// it independent of temporary FUSE mounts and inaccessible for writing.
fn image(program: &File, host: &Host) -> Result<File> {
    let fs = update::blocks::squashfs(program)?.1;
    let component = |name: &str| {
        fs.files().find_map(|node| {
            if node.fullpath == Path::new(name)
                && let backhand::InnerNode::File(f) = &node.inner
            {
                Some(f)
            } else {
                None
            }
        })
    };
    let entry = component("/usr/bin/newfm").context("Missing bootstrap")?;
    let mut bytes = Vec::new();
    ensure!((64..=4 << 20).contains(&entry.file_len()));
    fs.file(entry)
        .reader()
        .take(4 << 20)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() == entry.file_len());
    let at = bytes.len() - 64;
    let header = bundle::Bundle::decode(bytes[at..].try_into()?, at as u64)?;
    ensure!(
        !header.embedded() && header.compatibility == host.compatibility,
        "Display runtime changed"
    );
    let ui = component("/usr/lib/newfm/app.so").context("Missing UI")?;
    ensure!((1..=160 << 20).contains(&ui.file_len()));
    let mut data = fs.file(ui).reader();
    bundle::stored(
        &mut data,
        ui.file_len() as u64,
        &crate::files::xdg("XDG_CACHE_HOME", ".cache"),
    )
}

/// The installer opens the actual staged inode before activation. It
/// refuses unrelated paths and never accepts a component from the client.
pub(crate) fn proposal(program: File, format: update::Format) -> Result<[OwnedFd; 2]> {
    let host = HOST.get().context("No resident display")?;
    let module = match format {
        update::Format::Native => {
            let parts = bundle::Bundle::read(&program)?;
            ensure!(
                parts.embedded() && parts.compatibility == host.compatibility,
                "Display runtime changed"
            );
            parts.open(&program, 2)?
        }
        update::Format::AppImage => image(&program, host)?,
    };
    Ok([module.into(), program.into()])
}

type FirstFrame = mpsc::Receiver<()>;
type Decision = mpsc::Receiver<Option<FirstFrame>>;

/// Resolve imports and locate the versioned entry point while the old UI
/// is still accepting input. The installer sends only the verified staged
/// inode. Nothing can call attach until it also confirms the atomic switch.
pub(crate) struct Module {
    library: libloading::Library,
    file: File,
    program: File,
    entry: newfm_display::Attach,
    revision: String,
}

impl Module {
    pub(crate) fn load(files: Vec<OwnedFd>, revision: String) -> Result<Self> {
        let [file, program]: [OwnedFd; 2] = files
            .try_into()
            .map_err(|_| anyhow::anyhow!("Incomplete display handoff"))?;
        let file = File::from(file);
        ensure!(
            bundle::immutable(&file) || bundle::private(&file),
            "Application module could still change"
        );
        let library = bundle::load(&file)?;
        // SAFETY: the two sides matched the exact display runtime. Keep
        // the library and file alive for the lifetime of the entry point.
        let entry = unsafe { *library.get::<newfm_display::Attach>(b"newfm_attach_v1")? };
        Ok(Self {
            library,
            file,
            program: program.into(),
            entry,
            revision,
        })
    }

    pub(crate) fn deliver(
        self,
        sender: &async_channel::Sender<Swap>,
        workspace: Vec<u8>,
        terminals: Vec<OwnedFd>,
    ) -> Result<bool> {
        let (ready, claim) = mpsc::sync_channel(0);
        sender
            .send_blocking(Swap {
                module: self,
                workspace,
                terminals,
                ready,
            })
            .map_err(|_| anyhow::anyhow!("The window closed during the update"))?;
        // Rendezvous before mutating the window. A queued attach can
        // never race a fallback after the receiver has timed out. Once
        // claimed, only an explicit rejection may trigger a second UI.
        let reply = claim.recv_timeout(Duration::from_secs(10))?;
        let Some(frame) = reply.recv()? else {
            return Ok(false);
        };
        // A minimized/occluded surface may never receive a frame callback.
        // The new UI already owns it. Never roll back its executable or
        // start a second copy solely because the compositor paused drawing.
        let _ = frame.recv_timeout(Duration::from_millis(750));
        Ok(true)
    }
}

/// All Rust objects accessed by the two sides at once are owned by the
/// exact same loaded display library. Browser, editor and terminal state
/// always cross as the existing versioned workspace and OS descriptors.
pub(crate) struct Swap {
    module: Module,
    workspace: Vec<u8>,
    terminals: Vec<OwnedFd>,
    ready: mpsc::SyncSender<Decision>,
}

impl Swap {
    pub(crate) fn attach(self, w: &mut gpui::Window, cx: &mut gpui::App) {
        let (reply, answer) = mpsc::channel();
        if self.ready.send(answer).is_err() {
            return;
        }
        let attached = self.try_attach(w, cx).unwrap_or_else(|err| {
            eprintln!("NewFM display handoff: {err:#}");
            false
        });
        if !attached {
            let _ = reply.send(None);
            return;
        }
        // A discarded task or asynchronous callback may still point into
        // either version. dlclose is unsafe here. A bounded number of
        // generations stays mapped until the process exits.
        std::mem::forget((self.module.library, self.module.file));
        update::automatic::release();
        newfm_display::replaced();
        let (presented, frame) = mpsc::channel();
        if let Some(renderer) = newfm_display::renderer() {
            (renderer.after_present)(Box::new(move || {
                if std::env::var_os("NEWFM_TIMING").is_some() {
                    eprintln!("NewFM update frame submitted");
                }
                let _ = presented.send(());
            }));
        }
        let _ = reply.send(Some(frame));
        w.refresh();
    }

    fn try_attach(&self, w: &mut gpui::Window, cx: &mut gpui::App) -> Result<bool> {
        let host = HOST.get().context("Missing host")?;
        // Application-defined GPUI globals may have different layouts in
        // a new build, even if their Rust type names are identical.
        crate::apps::Icon::release_cache(cx);
        Ok((self.module.entry)(&mut newfm_display::Display {
            window: w,
            app: cx,
            workspace: &self.workspace,
            terminals: &self.terminals,
            executable: &self.module.program,
            compatibility: host.compatibility,
            publish: host.publish,
            module: &self.module.file,
            revision: &self.module.revision,
            installing: self.module.revision == update::REVISION,
        }))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn newfm_attach_v1(display: &mut newfm_display::Display<'_>) -> bool {
    // A fault in the new build must not take the open window with it. The
    // installer then starts the same build in a process of its own.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| attach(display))) {
        Ok(Ok(())) => true,
        Ok(Err(err)) => {
            eprintln!("NewFM could not reuse the display: {err:#}");
            false
        }
        Err(_) => {
            eprintln!("NewFM could not reuse the display: the new build stopped");
            false
        }
    }
}

fn attach(display: &mut newfm_display::Display<'_>) -> Result<()> {
    use crate::{Browser, standby, startup, ui::updates::Session};
    use gpui::AppContext;
    ensure!(
        display.revision == update::REVISION,
        "Unexpected update revision"
    );
    ensure!(
        HOST.get().is_none() && PROGRAM.get().is_none(),
        "UI is already in use"
    );
    let handles = display
        .terminals
        .iter()
        .map(OwnedFd::try_clone)
        .collect::<std::io::Result<_>>()?;
    let session = Session::decode(display.workspace, handles)?;
    ensure!(
        session.single_window(),
        "Detached panels require a new process"
    );
    let program = display.executable.try_clone()?;
    let path = fs::read_link(format!("/proc/self/fd/{}", program.as_raw_fd()))?;
    ensure!(
        path.is_absolute()
            && update::same(
                &path,
                Path::new(&format!("/proc/self/fd/{}", program.as_raw_fd()))
            )
    );
    // No application state has changed before all fallible checks finish.
    init(&Host {
        compatibility: display.compatibility,
        publish: display.publish,
    });
    (display.publish)(program.as_raw_fd(), display.module.as_raw_fd());
    let _ = PROGRAM.set(program);
    update::target();
    let request = activation::Request {
        mode: activation::Mode::New,
        paths: session.paths(),
        tool: None,
    };
    let launch = startup::Launch::start(request, true);
    standby::rearm(launch.settings.fast_reopen);
    let w = &mut *display.window;
    let cx = &mut *display.app;
    let browser = cx.new(|cx| Browser::new(launch, Some(session), w, cx));
    let view = browser.downgrade();
    w.replace_root(cx, |w, cx| gpui::base::Root::new(browser, w, cx));
    crate::ui::updates::resumed(view.clone(), display.installing, cx);
    w.on_window_should_close(cx, move |_, cx| {
        view.update(cx, |b, cx| b.can_close(cx)).unwrap_or(true)
    });
    Ok(())
}
