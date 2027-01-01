//! Mount changes signal POLLPRI on procfs. Removable devices can appear
//! without a mount, so also listen for udev block records and /dev nodes.
use super::*;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

pub(super) fn listen(
    reply: mpsc::Sender<Request>,
    updates: async_channel::Sender<Update>,
) -> Option<RecommendedWatcher> {
    let mounts = reply.clone();
    thread::spawn(move || {
        let Ok(file) = fs::File::open("/proc/self/mountinfo") else {
            return;
        };
        while !updates.is_closed() {
            let mut fds = [PollFd::new(&file, PollFlags::PRI)];
            match poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 30,
                    tv_nsec: 0,
                }),
            ) {
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) if fds[0].revents().contains(PollFlags::PRI) => {
                    if mounts.send(Request::Changed(false)).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let run = runtime.clone();
    let profiles = crate::files::xdg("XDG_CONFIG_HOME", ".config").join("stores-v1.json");
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if event.kind.is_access() {
            return;
        }
        for path in event.paths {
            let block = if path.starts_with("/run/udev/data") {
                path.file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b"b"))
            } else {
                path.starts_with("/dev") && (event.kind.is_create() || event.kind.is_remove())
            };
            if block
                || path == profiles
                || run.as_ref().is_some_and(|r| {
                    path.starts_with(r.join("gvfs")) || path.starts_with(r.join(".flatpak"))
                })
            {
                let _ = reply.send(Request::Changed(
                    block && path.starts_with("/run/udev/data"),
                ));
                break;
            }
        }
    })
    .ok()?;
    let _ = watcher.watch(
        &crate::files::xdg("XDG_CONFIG_HOME", ".config"),
        RecursiveMode::NonRecursive,
    );
    for path in ["/run/udev/data", "/dev"] {
        let _ = watcher.watch(Path::new(path), RecursiveMode::NonRecursive);
    }
    if let Some(run) = runtime {
        for path in [run.join(".flatpak"), run.join("gvfs"), run] {
            let _ = watcher.watch(&path, RecursiveMode::NonRecursive);
        }
    }
    Some(watcher)
}
