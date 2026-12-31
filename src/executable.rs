//! Demand-driven ELF checks for visible rows. No file reads in layout or scrolling.
use super::*;
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

type Key = (PathBuf, i64);

pub struct Probes {
    ready: RefCell<lru::LruCache<Key, bool>>,
    pending: RefCell<HashSet<Key>>,
    queue: async_channel::Sender<Key>,
}

fn header(path: &Path) -> Result<(fs::File, [u8; 4])> {
    use rustix::fs::OFlags;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "Not a regular file");
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    Ok((file, bytes))
}

fn candidate(e: &Entry) -> bool {
    e.regular
        && !e.link
        && e.size >= 4
        && e.mode & 0o6111 == 0
        && matches!(
            e.ext.as_str(),
            "" | "appimage" | "run" | "bin" | "elf" | "x86_64" | "amd64" | "aarch64"
        )
}

fn set_execute(path: &Path, stamp: i64, enable: bool) -> Result<i64> {
    ensure!(prefetch::local(path), "File is no longer on a local SSD");
    let (file, magic) = header(path)?;
    let meta = file.metadata()?;
    ensure!(
        magic == *b"\x7fELF" && files::stamp(&meta) == stamp,
        "File changed. Refresh and retry."
    );
    let mode = meta.permissions().mode();
    ensure!(
        mode & 0o6111 == if enable { 0 } else { 0o100 },
        "Permissions changed"
    );
    file.set_permissions(fs::Permissions::from_mode(mode ^ 0o100))?;
    Ok(files::stamp(&file.metadata()?))
}

impl Probes {
    pub fn new(cx: &mut Context<Browser>) -> Self {
        let (queue, jobs) = async_channel::bounded::<Key>(96);
        let (tx, rx) = async_channel::bounded(96);
        std::thread::spawn(move || {
            while let Ok(key) = jobs.recv_blocking() {
                let elf =
                    prefetch::local(&key.0) && header(&key.0).is_ok_and(|(_, m)| m == *b"\x7fELF");
                if tx.send_blocking((key, elf)).is_err() {
                    break;
                }
            }
        });
        cx.spawn(async move |view, cx| {
            while let Ok(result) = rx.recv().await {
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
                if view
                    .update(cx, |s, cx| {
                        for (key, elf) in
                            std::iter::once(result).chain(std::iter::from_fn(|| rx.try_recv().ok()))
                        {
                            s.probes.pending.get_mut().remove(&key);
                            s.probes.ready.get_mut().put(key, elf);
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
        Self {
            ready: RefCell::new(lru::LruCache::new(4096.try_into().unwrap())),
            pending: Default::default(),
            queue,
        }
    }
    pub fn toggle(&self, e: &Entry) -> Option<bool> {
        let probe = candidate(e);
        if !probe && (!e.regular || e.mode & 0o111 != 0o100) {
            return None;
        }
        let key = (e.path.clone(), e.stamp);
        if let Some(elf) = self.ready.borrow_mut().get(&key) {
            return elf.then_some(!probe);
        }
        let mut pending = self.pending.borrow_mut();
        if probe && !pending.contains(&key) && self.queue.try_send(key.clone()).is_ok() {
            pending.insert(key);
        }
        None
    }
}

impl Browser {
    pub fn change_execute(
        &mut self,
        path: PathBuf,
        stamp: i64,
        enable: bool,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_executor().spawn(async move {
            let result = set_execute(&path, stamp, enable);
            (path, result)
        });
        cx.spawn(async move |view, cx| {
            let (path, result) = task.await;
            let _ = view.update(cx, |s, cx| {
                match result {
                    Ok(stamp) => {
                        s.probes.ready.get_mut().put((path.clone(), stamp), true);
                        s.message = if enable {
                            "Executable enabled"
                        } else {
                            "Execute permission removed"
                        }
                        .into();
                    }
                    Err(err) => s.message = err.to_string(),
                }
                for i in 0..s.panes.len() {
                    if path.parent() == Some(s.panes[i].tab().path.as_path()) {
                        s.load(i, true, cx)
                    }
                }
                if s.folder_preview
                    .as_ref()
                    .is_some_and(|t| path.parent() == Some(t.path.as_path()))
                {
                    s.load_target(None, true, cx)
                }
                cx.notify()
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, candidate, fs, header};
    #[test]
    fn only_probe_candidate_files() {
        let dir = tempfile::tempdir().unwrap();
        for (name, want) in [
            ("tool", true),
            ("portable.AppImage", true),
            ("example.txt", false),
        ] {
            let p = dir.path().join(name);
            fs::write(&p, b"\x7fELF").unwrap();
            assert_eq!(candidate(&Entry::read(p.clone())), want);
            assert_eq!(header(&p).unwrap().1, *b"\x7fELF");
        }
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("tool", &link).unwrap();
        assert!(!candidate(&Entry::read(link.clone())));
        assert!(header(&link).is_err());
    }
}
