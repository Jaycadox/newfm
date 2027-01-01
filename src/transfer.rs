use crate::{Browser, Context, Operation, bytes, label};
use anyhow::{Context as _, Result, ensure};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

mod relocate;

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.len() == b.len()
        && (a.ctime(), a.ctime_nsec()) == (b.ctime(), b.ctime_nsec())
        && (a.mtime(), a.mtime_nsec()) == (b.mtime(), b.mtime_nsec())
}

fn open_regular(path: &Path, expected: &fs::Metadata) -> Result<File> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(
        expected.is_file() && same_file(expected, &f.metadata()?),
        "Source changed before copying"
    );
    Ok(f)
}

// Only suppress our own live temporary files. Never hide unrelated dotfiles.
static STAGING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
pub(crate) struct Staging(PathBuf);
impl Staging {
    pub(crate) fn register(path: &Path) -> Self {
        STAGING.lock().unwrap().push(path.to_owned());
        Self(path.to_owned())
    }
}
impl Drop for Staging {
    fn drop(&mut self) {
        STAGING.lock().unwrap().retain(|p| p != &self.0)
    }
}
pub fn staging(p: &Path) -> bool {
    p.file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b".newfm-"))
        && STAGING.lock().unwrap().iter().any(|v| v == p)
}
#[derive(Default)]
pub struct Progress {
    loaders: Mutex<Vec<PathBuf>>,
    total: AtomicU64,
    written: AtomicU64,
    verified: AtomicU64,
    verifying: AtomicBool,
    scanned: AtomicU64,
    done: AtomicU64,
    ready: AtomicBool,
    syncing: AtomicBool,
    cancel: AtomicBool,
    current: Mutex<String>,
    unsupported: AtomicBool,
}
impl Progress {
    pub fn loader(&self, path: &Path) {
        if crate::runner::overrides::loader(path).is_some() {
            let mut loaders = self.loaders.lock().unwrap();
            if loaders.len() < 32 {
                loaders.push(path.to_owned())
            }
        }
    }
    pub fn loaders(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *self.loaders.lock().unwrap())
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
    pub fn prepare(&self, bytes: u64, items: usize) {
        self.total.store(bytes, Relaxed);
        self.scanned.store(items as u64, Relaxed);
        self.ready.store(true, Relaxed);
    }
    pub fn current(&self, path: &Path) {
        *self.current.lock().unwrap() = label(path);
    }
    pub fn item_done(&self) {
        self.done.fetch_add(1, Relaxed);
    }
    pub fn advance(&self, n: usize) {
        self.written.fetch_add(n as u64, Relaxed);
    }

    pub fn unconfirmed(&self) {
        self.unsupported.store(true, Relaxed);
    }
    pub fn stream(&self, reader: &mut impl Read, writer: &mut impl Write, len: u64) -> Result<()> {
        self.total.store(len, Relaxed);
        self.scanned.store(1, Relaxed);
        self.ready.store(true, Relaxed);
        let mut buf = vec![0; 1024 * 1024];
        let mut remaining = len;
        while remaining > 0 {
            self.check()?;
            let take = remaining.min(buf.len() as u64) as usize;
            reader.read_exact(&mut buf[..take])?;
            writer.write_all(&buf[..take])?;
            self.written.fetch_add(take as u64, Relaxed);
            remaining -= take as u64;
        }
        ensure!(
            reader.read(&mut buf[..1])? == 0,
            "Source changed while copying"
        );
        self.check()
    }
    pub fn copy_private(&self, reader: &mut impl Read, dst: &Path, len: u64) -> Result<()> {
        let parent = dst.parent().context("Missing destination")?;
        let folder = File::open(parent)?;
        let mut temp = tempfile::Builder::new()
            .prefix(".newfm-")
            .tempfile_in(parent)?;
        let _stage = Staging::register(temp.path());
        self.stream(reader, &mut temp, len)?;
        self.sync(temp.as_file())?;
        self.check()?;
        temp.persist_noclobber(dst)?;
        self.sync(&folder)
    }
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            !self.cancel.load(Relaxed),
            "Transfer stopped. Completed items were kept."
        );
        Ok(())
    }
    fn count(&self, p: &Path) -> Result<()> {
        self.check()?;
        let m = p.symlink_metadata()?;
        self.scanned.fetch_add(1, Relaxed);
        if m.is_dir() {
            for f in fs::read_dir(p)? {
                self.count(&f?.path())?
            }
        } else if m.is_file() {
            self.total.fetch_add(m.len(), Relaxed);
        } else {
            ensure!(m.is_symlink(), "Cannot copy special file {}", p.display())
        }
        Ok(())
    }
    pub(crate) fn sync(&self, f: &File) -> Result<()> {
        self.syncing.store(true, Relaxed);
        #[cfg(feature = "ui-test")]
        if std::env::var_os("NEWFM_SLOW_COPY").is_some() {
            std::thread::sleep(Duration::from_millis(500))
        }
        match f.sync_all() {
            Err(e) if e.kind() == io::ErrorKind::Unsupported || e.raw_os_error() == Some(22) => {
                self.unsupported.store(true, Relaxed)
            }
            other => other.context("Could not flush destination writes")?,
        }
        self.syncing.store(false, Relaxed);
        Ok(())
    }
    pub(crate) fn copy(&self, src: &Path, dst: &Path, buf: &mut [u8]) -> Result<()> {
        self.check()?;
        let m = src.symlink_metadata()?;
        *self.current.lock().unwrap() = label(src);
        if m.is_symlink() {
            symlink(fs::read_link(src)?, dst)?
        } else if m.is_dir() {
            fs::create_dir(dst)?;
            let folder = File::open(dst)?;
            for item in fs::read_dir(src)? {
                let item = item?;
                self.copy(&item.path(), &dst.join(item.file_name()), buf)?
            }
            folder.set_permissions(fs::Permissions::from_mode(m.permissions().mode() & 0o777))?;
            if let Ok(modified) = m.modified() {
                let _ = folder.set_modified(modified);
            }
            self.sync(&folder)?;
        } else {
            ensure!(m.is_file(), "Cannot copy special file");
            let mut input = open_regular(src, &m)?;
            let mut temp = tempfile::Builder::new()
                .prefix(".newfm-")
                .tempfile_in(dst.parent().context("Missing destination")?)?;
            let _stage = Staging::register(temp.path());
            let mut remaining = m.len();
            while remaining > 0 {
                self.check()?;
                let take = remaining.min(buf.len() as u64) as usize;
                let n = input.read(&mut buf[..take])?;
                ensure!(n > 0, "Source shortened while copying");
                temp.write_all(&buf[..n])?;
                remaining -= n as u64;
                self.written.fetch_add(n as u64, Relaxed);
                #[cfg(feature = "ui-test")]
                if std::env::var_os("NEWFM_SLOW_COPY").is_some() {
                    std::thread::sleep(Duration::from_millis(45))
                }
            }
            let after = input.metadata()?;
            ensure!(same_file(&m, &after), "Source changed while copying");
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(m.permissions().mode() & 0o777))?;
            if let Ok(modified) = m.modified() {
                // Preserve the date used by the default folder sort whenever supported.
                let _ = temp.as_file().set_modified(modified);
            }
            self.sync(temp.as_file())?;
            self.check()?;
            temp.persist_noclobber(dst)?;
            self.loader(dst);
        }
        self.done.fetch_add(1, Relaxed);
        Ok(())
    }
    pub fn run(&self, paths: &[PathBuf], dir: &Path) -> Result<()> {
        let dest = dir.canonicalize()?;
        let folder = File::open(&dest)?;
        let mut targets = Vec::new();
        for p in paths {
            let dst = dest.join(p.file_name().context("Missing name")?);
            ensure!(!dst.try_exists()?, "Already exists: {}", dst.display());
            if p.symlink_metadata()?.is_dir() {
                ensure!(
                    !dest.starts_with(p.canonicalize()?),
                    "Cannot copy a folder inside itself"
                )
            }
            self.count(p)
                .with_context(|| format!("Cannot scan {}", p.display()))?;
            targets.push(dst);
        }
        self.ready.store(true, Relaxed);
        let mut buf = vec![0; 1024 * 1024];
        for (src, dst) in paths.iter().zip(targets) {
            self.copy(src, &dst, &mut buf)
                .with_context(|| format!("Cannot copy {}", src.display()))?;
        }
        self.sync(&folder)
    }
    pub fn message(&self) -> String {
        if self.unsupported.load(Relaxed) {
            "Copied. The filesystem could not confirm all writes.".into()
        } else {
            format!("Copied and synced {}", bytes(self.written.load(Relaxed)))
        }
    }
}
pub struct Transfer {
    started: Instant,
    pub action: &'static str,
    progress: Arc<Progress>,
    pub destination: String,
    pub rates: VecDeque<f32>,
    last: Instant,
    previous: u64,
    pub collapsed: bool,
    pub outcome: Option<(String, bool)>,
}
impl Transfer {
    pub fn visible(&self) -> bool {
        // An ordinary same-mount rename normally finishes before the first frame.
        self.action != "Moving"
            || self.outcome.is_some()
            || self.started.elapsed() >= Duration::from_millis(100)
    }
    pub fn sample(&mut self) {
        let written = self
            .progress
            .written
            .load(Relaxed)
            .saturating_add(self.progress.verified.load(Relaxed));
        let elapsed = self.last.elapsed().as_secs_f32();
        if elapsed < 0.1 {
            return;
        }
        let speed = written.saturating_sub(self.previous) as f32 / elapsed;
        self.last = Instant::now();
        self.previous = written;
        if self.rates.len() == 80 {
            self.rates.pop_front();
        }
        self.rates.push_back(speed);
    }
    pub fn cancel(&self) {
        self.progress.cancel.store(true, Relaxed)
    }
    pub fn status(&self) -> (String, String, f32) {
        let p = &self.progress;
        let total = p.total.load(Relaxed);
        let written = p.written.load(Relaxed);
        let items = p.scanned.load(Relaxed);
        let done = p.done.load(Relaxed);
        let ratio = if total == 0 {
            done as f32 / items.max(1) as f32
        } else if self.action == "Moving" {
            (written as f32 + p.verified.load(Relaxed) as f32) / (total as f32 * 2.)
        } else {
            written as f32 / total as f32
        };
        let filename = p.current.lock().unwrap().clone();
        if let Some((ref msg, ok)) = self.outcome {
            return (
                msg.clone(),
                self.destination.clone(),
                if ok { 1. } else { ratio.min(0.99) },
            );
        }
        if !p.ready.load(Relaxed) {
            return (
                format!("{}…", self.action),
                format!("{items} items ({})", bytes(total)),
                0.,
            );
        }
        let ratio = ratio.min(0.99);
        let rate =
            self.rates.iter().rev().take(5).sum::<f32>() / self.rates.len().clamp(1, 5) as f32;
        let title = if p.cancel.load(Relaxed) {
            "Stopping…".into()
        } else if p.verifying.load(Relaxed) {
            format!("Verifying {filename} ({}%)", (ratio * 100.) as u32)
        } else if p.syncing.load(Relaxed) || (total > 0 && written >= total) {
            "Syncing writes…".into()
        } else {
            format!("{} {filename} ({}%)", self.action, (ratio * 100.) as u32)
        };
        (
            title,
            format!(
                "{} / {}    {done}/{items} items    {}/s",
                bytes(written),
                bytes(total),
                bytes(rate as u64)
            ),
            ratio,
        )
    }
}
impl Browser {
    pub fn begin_transfer(
        &mut self,
        op: &Operation,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Progress>> {
        let Operation::Paste(_, dir, cut) = op else {
            return None;
        };
        Some(self.start_progress(if *cut { "Moving" } else { "Copying" }, dir, cx))
    }
    pub fn start_progress(
        &mut self,
        action: &'static str,
        dir: &Path,
        cx: &mut Context<Self>,
    ) -> Arc<Progress> {
        let progress = Arc::new(Progress::default());
        self.transfer = Some(Transfer {
            started: Instant::now(),
            action,
            progress: progress.clone(),
            destination: dir.display().to_string(),
            rates: VecDeque::new(),
            last: Instant::now(),
            previous: 0,
            collapsed: false,
            outcome: None,
        });
        let ticket = Arc::downgrade(&progress);
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if ticket.strong_count() == 0 {
                    break;
                }
                let active = view.update(cx, |s, cx| {
                    let Some(t) = &mut s.transfer else {
                        return false;
                    };
                    if t.outcome.is_some() {
                        return false;
                    }
                    t.sample();
                    cx.notify();
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        progress
    }
}
#[cfg(test)]
mod tests {
    use super::Progress;
    use std::{fs, sync::atomic::Ordering::Relaxed};
    #[test]
    fn nested_copy_counts_and_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("target");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("data"), vec![42; 2100000]).unwrap();
        let p = Progress::default();
        p.cancel.store(true, Relaxed);
        assert!(p.run(std::slice::from_ref(&src), &dst).is_err());
        assert!(!dst.join("src").exists());
        let p = Progress::default();
        p.run(&[src], &dst).unwrap();
        assert_eq!(p.total.load(Relaxed), 2100000);
        assert_eq!(p.written.load(Relaxed), 2100000);
        assert_eq!(p.done.load(Relaxed), 2);
        assert_eq!(fs::read(dst.join("src/data")).unwrap(), vec![42; 2100000]);
    }
}
