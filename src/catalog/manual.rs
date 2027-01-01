//! Explicit, single-pass metadata snapshots for drives excluded from the live
//! SSD tree. A private resumable frontier lasts until atomic publication.
//! No polling the share, inotify on remote trees or implicit second pass.
use super::*;
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};
mod target;
pub(crate) use target::{Target, network};
mod frontier;
mod pace;
mod union;
pub use union::Library;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Queued,
    Reading,
    Saving,
    Waiting,
    Paused,
    Failed,
    Stopping,
    Stopped,
    Ready,
}
impl Phase {
    pub fn running(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Reading | Self::Saving | Self::Waiting
        )
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub items: u64,
    pub folders: u64,
    pub done: u64,
    pub skipped: u64,
    pub rate: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub target: Target,
    pub phase: Phase,
    pub stats: Stats,
    pub message: String,
    pub published: Option<u64>,
    #[serde(default)]
    saved: Stats,
    retry: u64,
    failures: u8,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Start,
    Pause,
    Resume,
    Stop,
    Forget,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn valid(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}
fn name(key: &str, ext: &str) -> String {
    format!("volume-{key}.{ext}")
}
fn path(key: &str, ext: &str) -> PathBuf {
    cache::directory().join(name(key, ext))
}
fn lock(key: &str, ext: &str) -> Result<fs::File> {
    ensure!(valid(key));
    Ok(cache::private(
        &name(key, ext),
        OFlags::CREATE | OFlags::RDWR,
    )?)
}
fn load(key: &str) -> Option<Job> {
    if !valid(key) {
        return None;
    }
    let job: Job = crate::storage::read_cache(&path(key, "json"))?;
    (job.target.key == key && job.target.root.starts_with(system_root())).then_some(job)
}
fn store(job: &Job, durable: bool) -> Result<()> {
    let dir = cache::directory();
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut tmp, job)?;
    if durable {
        tmp.as_file().sync_data()?;
    }
    tmp.persist(path(&job.target.key, "json"))?;
    if durable {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
fn clear_work(key: &str) -> Result<()> {
    for ext in ["db", "db-journal", "db-wal", "db-shm", "partial"] {
        remove(&path(key, ext))?;
    }
    Ok(())
}
fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
impl Job {
    fn empty(target: Target) -> Self {
        Self {
            target,
            phase: Phase::Stopped,
            stats: Stats::default(),
            message: String::new(),
            published: None,
            saved: Stats::default(),
            retry: 0,
            failures: 0,
        }
    }
    fn cancel(&mut self) -> Result<()> {
        clear_work(&self.target.key)?;
        self.phase = Phase::Stopped;
        self.stats = self.saved;
        self.message.clear();
        Ok(())
    }
    fn schedule(&mut self) -> Result<()> {
        if self.retry > now() || (!self.phase.running() && self.phase != Phase::Stopping) {
            return Ok(());
        }
        let key = &self.target.key;
        let worker = lock(key, "worker")?;
        if worker.try_lock().is_err() {
            return Ok(());
        }
        if self.phase == Phase::Stopping {
            self.cancel()?;
            return store(self, true);
        }
        if self.target.current().is_none() {
            if self.phase != Phase::Waiting {
                self.phase = Phase::Waiting;
                self.message = "Waiting for this volume".into();
                store(self, true)?;
            }
            return Ok(());
        }
        // Short launch lease covers relaunches in other windows until the
        // child has acquired its own worker lock.
        self.phase = Phase::Queued;
        self.retry = now() + 4;
        self.message.clear();
        store(self, true)?;
        drop(worker);
        if let Err(e) = crate::worker::detached("--newfm-index-volume", key) {
            self.phase = Phase::Failed;
            self.message = e.to_string();
            store(self, true)?;
            return Err(e);
        }
        Ok(())
    }
}
/// Hold the lease through unmount. A browser cannot race the ejection by
/// starting another pass after the worker has closed its directory fds.
pub(crate) fn before_unmount(target: &Target) -> Result<Option<fs::File>> {
    if !cache::available() || load(&target.key).is_none() {
        return Ok(None);
    }
    if load(&target.key).is_some_and(|j| j.phase.running()) {
        control(target.clone(), Control::Pause)?;
    }
    let lease = lock(&target.key, "worker")?;
    let start = Instant::now();
    while lease.try_lock().is_err() {
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "The index is paused. Waiting for the drive to finish its current request."
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    Ok(Some(lease))
}
pub fn control(target: Target, cmd: Control) -> Result<Option<Job>> {
    ensure!(cache::available(), "Choose a local SSD for the index cache");
    let key = target.key.clone();
    let guard = lock(&key, "change")?;
    guard.lock()?;
    let mut job = load(&key).unwrap_or_else(|| Job::empty(target.clone()));
    let mut hold = None;
    match cmd {
        Control::Start | Control::Forget => {
            ensure!(
                !job.phase.running() && job.phase != Phase::Stopping,
                "Index already active"
            );
            let busy = lock(&key, "worker")?;
            busy.try_lock().context("Finishing the last checkpoint")?;
            if cmd == Control::Forget {
                clear_work(&key)?;
                remove(&path(&key, "zst"))?;
                remove(&path(&key, "json"))?;
                return Ok(None);
            }
            ensure!(
                target.current().as_ref() == Some(&target),
                "Volume changed. Open the menu again."
            );
            clear_work(&key)?;
            job = Job {
                published: job.published,
                saved: job.saved,
                phase: Phase::Queued,
                ..Job::empty(target)
            };
            hold = Some(busy);
        }
        Control::Pause => {
            ensure!(job.phase.running(), "No active index");
            job.phase = Phase::Paused;
        }
        Control::Resume => {
            ensure!(
                matches!(job.phase, Phase::Paused | Phase::Failed),
                "No paused index"
            );
            job.phase = Phase::Queued;
            job.failures = 0;
        }
        Control::Stop => {
            ensure!(
                job.phase.running() || matches!(job.phase, Phase::Paused | Phase::Failed),
                "No index in progress"
            );
            job.phase = Phase::Stopping;
        }
    }
    job.message.clear();
    job.retry = 0;
    store(&job, true)?;
    drop(hold);
    job.schedule()?;
    Ok(Some(job))
}
/// Called off the render thread by the storage monitor and the login service.
/// Only local state and the mount table are consulted on a reconnect.
pub fn restore() -> Vec<Job> {
    if !cache::available() {
        return vec![];
    }
    let Ok(dir) = fs::read_dir(cache::directory()) else {
        return vec![];
    };
    let mut jobs = vec![];
    for entry in dir.flatten() {
        let filename = entry.file_name();
        let Some(key) = filename
            .to_str()
            .and_then(|s| s.strip_prefix("volume-")?.strip_suffix(".json"))
            .filter(|k| valid(k))
        else {
            continue;
        };
        let Some(mut job) = load(key) else { continue };
        if (job.phase.running() || job.phase == Phase::Stopping)
            && job.retry <= now()
            && let Ok(g) = lock(key, "change")
            && g.try_lock().is_ok()
            && let Some(current) = load(key)
        {
            job = current;
            if let Err(e) = job.schedule() {
                job.message = e.to_string();
            }
        }
        if job.published.is_some() && job.target.current().is_none() {
            job.published = None;
        }
        jobs.push(job);
    }
    jobs.sort_by(|a, b| {
        a.target
            .root
            .cmp(&b.target.root)
            .then_with(|| a.target.key.cmp(&b.target.key))
    });
    jobs
}
pub fn publications(jobs: &[Job]) -> impl Iterator<Item = (&str, u64)> {
    jobs.iter()
        .filter_map(|j| Some((j.target.key.as_str(), j.published?)))
}

/// Serialize control changes separately from the long worker lease. Pause
/// and stop always win against late progress or a race at publication.
struct Writer<'a> {
    key: &'a str,
    last: Instant,
    last_check: Instant,
    last_items: u64,
    rate: f64,
}
impl Writer<'_> {
    fn update(&mut self, phase: Phase, mut stats: Stats, force: bool) -> Result<bool> {
        if !force && self.last_check.elapsed() < Duration::from_millis(120) {
            return Ok(true);
        }
        self.last_check = Instant::now();
        let g = lock(self.key, "change")?;
        g.lock()?;
        let mut job = load(self.key).context("Index removed")?;
        if !job.phase.running() {
            return Ok(false);
        }
        if !force && self.last.elapsed() < Duration::from_millis(500) {
            return Ok(true);
        }
        let elapsed = self.last.elapsed().as_secs_f64();
        if elapsed > 0.25 {
            let recent = stats.items.saturating_sub(self.last_items) as f64 / elapsed;
            self.rate = if self.rate == 0. {
                recent
            } else {
                self.rate * 0.6 + recent * 0.4
            };
            self.last_items = stats.items;
            self.last = Instant::now();
        }
        stats.rate = self.rate as u64;
        job.phase = phase;
        job.stats = stats;
        job.retry = 0;
        job.message.clear();
        store(&job, false)?;
        Ok(true)
    }
}
pub(crate) fn worker(key: &str) -> Result<()> {
    ensure!(valid(key) && cache::available());
    let lease = lock(key, "worker")?;
    if lease.try_lock().is_err() {
        return Ok(());
    }
    let Some(job) = load(key).filter(|j| j.phase.running()) else {
        return Ok(());
    };
    let mut writer = Writer {
        key,
        last: Instant::now(),
        last_check: Instant::now(),
        last_items: job.stats.items,
        rate: 0.,
    };
    // Background I/O yields to interactive applications, including file
    // operations in other NewFM windows.
    unsafe {
        libc::nice(15);
        libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
    }
    let result = (|| -> Result<Option<Stats>> {
        let channel = cache::private(
            if job.target.network {
                "network-pass"
            } else {
                "disk-pass"
            },
            OFlags::CREATE | OFlags::RDWR,
        )?;
        loop {
            match channel.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) => {
                    if !writer.update(Phase::Queued, job.stats, false)? {
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(e) => return Err(e.into()),
            }
        }
        let Some((c, stats)) = frontier::run(&job.target, &mut writer)? else {
            return Ok(None);
        };
        drop(channel);
        if !writer.update(Phase::Saving, stats, true)? {
            return Ok(None);
        }
        let mut file = cache::private(&name(key, "partial"), OFlags::RDWR | OFlags::CREATE)?;
        file.set_len(0)?;
        c.write(&mut file)?;
        file.sync_all()?;
        ensure!(job.target.current().is_some(), "Volume disconnected");
        Ok(Some(stats))
    })();
    let g = lock(key, "change")?;
    g.lock()?;
    let Some(mut job) = load(key) else {
        return Ok(());
    };
    if job.phase == Phase::Stopping {
        job.cancel()?;
    } else if !job.phase.running() {
        remove(&path(key, "partial"))?;
        return Ok(());
    } else {
        match result {
            Ok(Some(stats)) => {
                fs::rename(path(key, "partial"), path(key, "zst"))?;
                job.phase = Phase::Ready;
                job.stats = stats;
                job.saved = stats;
                job.published =
                    Some(now().max(job.published.unwrap_or_default().saturating_add(1)));
                job.message.clear();
                store(&job, true)?;
                clear_work(key)?;
                return Ok(());
            }
            Ok(None) => {
                job.phase = Phase::Queued;
                job.retry = 0;
            }
            Err(e) => {
                if job.target.current().is_none() || e.is::<frontier::Offline>() {
                    job.phase = Phase::Waiting;
                    job.failures = job.failures.saturating_add(1);
                    job.retry = now() + (2u64 << job.failures.min(7));
                    job.message = "Waiting for the volume to respond".into();
                } else {
                    job.phase = Phase::Failed;
                    job.message = format!("{e:#}");
                    job.message.truncate(job.message.floor_char_boundary(512));
                }
            }
        }
    }
    store(&job, true)
}
