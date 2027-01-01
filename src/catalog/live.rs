//! A single, bounded Linux notification stream for all tools sharing a scan.
//! Its two poll sources are inotify and the last tab's lifetime. No timer or
//! filesystem poll is necessary while the filesystem is idle.
use super::{changes::Changes, *};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fd::{AsRawFd, OwnedFd},
    fs::inotify::{self, ReadFlags as R, WatchFlags as W},
    io::Errno,
};
use std::{
    collections::{HashMap, VecDeque},
    mem::MaybeUninit,
    os::unix::net::UnixStream,
    sync::{Arc, Weak},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Subscription {
    _stop: UnixStream,
}
pub struct Update {
    pub index: Arc<Catalog>,
    pub watched: usize,
    pub directories: usize,
}
type Feed = async_channel::Sender<Result<Update>>;

pub(super) fn channel() -> Result<(Arc<Subscription>, UnixStream)> {
    let (stop, cancel) = UnixStream::pair()?;
    Ok((Arc::new(Subscription { _stop: stop }), cancel))
}

pub fn follow(
    index: Arc<Catalog>,
    since: SystemTime,
    generation: Option<Generation>,
) -> Result<(Arc<Subscription>, async_channel::Receiver<Result<Update>>)> {
    let (tx, rx) = async_channel::bounded(1);
    let (subscription, cancel) = channel()?;
    let life = Arc::downgrade(&subscription);
    std::thread::Builder::new()
        .name("catalog-events".into())
        .spawn(move || {
            // User initiated scans run at normal priority. Maintenance yields to UI work.
            unsafe {
                libc::nice(8);
            }
            let result = watch(index, since, generation, life, cancel, &tx);
            if let Err(error) = result {
                let _ = tx.send_blocking(Err(error));
            }
        })?;
    Ok((subscription, rx))
}

struct Listener {
    fd: OwnedFd,
    root: OwnedFd,
    mounts: Mounts,
    paths: HashMap<i32, Arc<Path>>,
    known: HashSet<Arc<Path>>,
    limit: usize,
    total: usize,
}
fn priority(name: &OsStr) -> bool {
    let b = name.as_bytes();
    !b.starts_with(b".")
        && !matches!(
            b,
            b"node_modules" | b"target" | b"__pycache__" | b"CMakeFiles"
        )
}
impl Listener {
    fn new(index: &Catalog) -> Result<Self> {
        // Keep the bulk of the per-user allowance free for editors and other apps.
        let limit = fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
            .ok()
            .and_then(|n| n.trim().parse::<usize>().ok())
            .unwrap_or(8192);
        let flags = inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC;
        Ok(Self {
            fd: inotify::init(flags)?,
            root: Catalog::open_root(&index.root)?,
            mounts: Mounts::detect(&index.root),
            paths: HashMap::new(),
            known: HashSet::new(),
            limit: (limit / 8).min(65536),
            total: 0,
        })
    }
    fn attach(
        &mut self,
        relative: &Path,
        since: Option<SystemTime>,
        edits: &mut Changes,
    ) -> Result<()> {
        let name = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        // Resolve under a pinned root before registering the actual inode, so
        // a symlink swap, autofs entry or newly mounted share cannot redirect us.
        let dir = self.mounts.open(
            &self.root,
            name,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        )?;
        let id = inotify::add_watch(
            &self.fd,
            format!("/proc/self/fd/{}", dir.as_raw_fd()),
            W::ATTRIB
                | W::CLOSE_WRITE
                | W::CREATE
                | W::DELETE
                | W::DELETE_SELF
                | W::MOVE_SELF
                | W::MOVE
                | W::EXCL_UNLINK
                | W::ONLYDIR,
        )?;
        let path = Arc::<Path>::from(relative);
        if let Some(old) = self.paths.insert(id, path.clone()) {
            self.known.remove(&old);
        }
        self.known.insert(path);
        if let Some(since) = since {
            let st = rfs::fstat(&dir)?;
            let modified = Duration::new(st.st_mtime.max(0) as u64, st.st_mtime_nsec as u32);
            if modified > since.duration_since(UNIX_EPOCH).unwrap_or_default() {
                edits.mark(relative, true)
            }
        }
        Ok(())
    }
    fn register(
        &mut self,
        index: &Catalog,
        since: Option<SystemTime>,
        live: &dyn Fn() -> bool,
    ) -> Result<Changes> {
        let mut edits = Changes::default();
        self.total = index.directory_count();
        let mut queue = VecDeque::from([0]);
        // Look after the user's writable tree first. Register build outputs
        // and hidden locations with the remaining kernel allowance.
        if let Some(id) = index
            .locate(&home())
            .filter(|&id| id > 0 && index.record(id).dir())
        {
            queue.push_front(id);
        }
        let mut delayed = VecDeque::new();
        let mut visited = HashSet::new();
        let mut added = 0usize;
        while let Some(id) = queue.pop_front().or_else(|| delayed.pop_front()) {
            if !visited.insert(id) {
                continue;
            }
            if self.known.len() >= self.limit {
                break;
            }
            ensure!(live(), "Stopped");
            let path = index.path(id);
            let relative = path.strip_prefix(&index.root)?;
            if !self.known.contains(relative) {
                if let Err(reason) = self.attach(relative, since, &mut edits) {
                    if let Some(e) = reason.downcast_ref::<Errno>()
                        && matches!(
                            *e,
                            Errno::NOENT
                                | Errno::NOTDIR
                                | Errno::ACCESS
                                | Errno::XDEV
                                | Errno::LOOP
                        )
                    {
                        edits.mark(relative, false)
                    } else if reason.downcast_ref::<Errno>() == Some(&Errno::NOSPC) {
                        break;
                    }
                    continue;
                }
                added += 1;
                if added >= self.limit {
                    break;
                }
            }
            let mut child = id + 1;
            while child < index.record(id).end() && queue.len() < self.limit {
                if index.record(child).dir() {
                    if priority(index.name(child)) {
                        queue.push_back(child)
                    } else if delayed.len() < self.limit {
                        delayed.push_back(child)
                    }
                }
                child = index.after(child);
            }
        }
        ensure!(!self.paths.is_empty(), "No available inotify watches");
        Ok(edits)
    }
    fn detach(&mut self, gone: &HashSet<Arc<Path>>) {
        if gone.is_empty() {
            return;
        }
        // Removing a tree can invalidate thousands of watches at once. Walk
        // the watch list once, rather than once per invalidation.
        self.paths.retain(|&id, p| {
            if p.ancestors().any(|ancestor| gone.contains(ancestor)) {
                let _ = inotify::remove_watch(&self.fd, id);
                self.known.remove(p);
                false
            } else {
                true
            }
        })
    }
    fn ready(&self, cancel: &UnixStream, delay: Option<Duration>) -> Result<bool> {
        let timeout = delay.map(|d| Timespec {
            tv_sec: d.as_secs() as _,
            tv_nsec: d.subsec_nanos() as _,
        });
        let mut fds = [
            PollFd::new(&self.fd, PollFlags::IN),
            PollFd::new(cancel, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, timeout.as_ref()) {
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(n) => {
                    ensure!(fds[1].revents().is_empty(), "Stopped");
                    ensure!(
                        n == 0 || fds[0].revents().contains(PollFlags::IN),
                        "Filesystem watch lost"
                    );
                    return Ok(n != 0);
                }
            }
        }
    }
    fn batch(&mut self, cancel: &UnixStream, background: bool) -> Result<(Changes, bool)> {
        let mut edits = Changes::default();
        let mut topology = false;
        let mut buf = [MaybeUninit::uninit(); 16384];
        let mut received = 0;
        let mut until = background.then(|| Instant::now() + Duration::from_secs(60));
        let mut deadline = None;
        while self.ready(
            cancel,
            until.map(|t: Instant| t.saturating_duration_since(Instant::now())),
        )? {
            let mut events = inotify::Reader::new(&self.fd, &mut buf);
            let mut gone = HashSet::new();
            loop {
                let event = match events.next() {
                    Err(Errno::AGAIN) => break,
                    Err(Errno::INTR) => continue,
                    Err(e) => return Err(e.into()),
                    Ok(ev) => ev,
                };
                let flags = event.events();
                ensure!(
                    !flags.contains(R::QUEUE_OVERFLOW),
                    "Filesystem event queue overflow"
                );
                let Some(parent) = self.paths.get(&event.wd()) else {
                    continue;
                };
                if flags.intersects(R::MOVE_SELF | R::DELETE_SELF | R::IGNORED | R::UNMOUNT) {
                    ensure!(!parent.as_os_str().is_empty(), "Root moved or unmounted");
                    gone.insert(parent.clone());
                    topology = true;
                } else if let Some(name) = event.file_name() {
                    let relative = parent.join(OsStr::from_bytes(name.to_bytes()));
                    edits.mark(&relative, false);
                    topology |= flags.contains(R::ISDIR);
                } else {
                    continue;
                }
                received += 1;
                ensure!(received <= 8192, "Too many simultaneous changes");
            }
            self.detach(&gone);
            // Group editor save/rename sequences into one patch. A sustained
            // download or build has a hard cap on the number of redraws.
            let now = Instant::now();
            let end = *deadline.get_or_insert_with(|| {
                now + Duration::from_millis(if background { 3000 } else { 600 })
            });
            let quiet = if background {
                600
            } else if received > 32 {
                220
            } else {
                90
            };
            until = Some(end.min(now + Duration::from_millis(quiet)));
            if now >= end {
                break;
            }
        }
        Ok((edits, topology))
    }
}
fn watch(
    mut index: Arc<Catalog>,
    since: SystemTime,
    generation: Option<Generation>,
    life: Weak<Subscription>,
    cancel: UnixStream,
    tx: &Feed,
) -> Result<()> {
    let live = || life.strong_count() > 0;
    ensure!(crate::prefetch::local_volume(&index.root), "Drive changed");
    let mut listener = Listener::new(&index)?;
    let mut edits = listener.register(&index, Some(since), &live)?;
    if let Some(saved) = generation {
        let _ = journal::replay(&mut edits, saved);
    }
    let mut topology = edits.any();
    let mut last_rescan: Option<Instant> = None;
    let mut checkpoint = index.clone();
    let mut changed = Changes::default();
    let mut merged = Instant::now();
    loop {
        let mut follow_up = Changes::default();
        if edits.any() {
            let started = SystemTime::now();
            ensure!(live(), "Stopped");
            ensure!(crate::prefetch::local_volume(&index.root), "Drive changed");
            let root = Catalog::open_root(&index.root)?;
            let (old, new) = (rfs::fstat(&listener.root)?, rfs::fstat(&root)?);
            ensure!(
                old.st_dev == new.st_dev && old.st_ino == new.st_ino,
                "Root changed"
            );
            changed.merge(edits);
            // Consolidate occasionally. A sequence of live updates still has
            // only a single immutable backing tree, never a chain of copies.
            let compact = merged.elapsed() > Duration::from_secs(600);
            let updated = if compact {
                checkpoint.patch(&changed, &live)
            } else {
                checkpoint.edit(&changed, &live)
            };
            index = match updated {
                Ok(updated) => Arc::new(updated),
                Err(e)
                    if live()
                        && last_rescan.is_none_or(|s| s.elapsed() >= Duration::from_secs(60)) =>
                {
                    last_rescan = Some(Instant::now());
                    topology = true;
                    Arc::new(Catalog::scan(&index.root, &AtomicUsize::default(), live).context(e)?)
                }
                Err(e) => return Err(e),
            };
            if index.overlay.is_none() {
                checkpoint = index.clone();
                changed = Changes::default();
                merged = Instant::now();
            }
            if topology {
                follow_up = listener.register(&index, Some(started), &live)?;
            }
        }
        if !live()
            || tx
                .send_blocking(Ok(Update {
                    index: index.clone(),
                    watched: listener.paths.len(),
                    directories: listener.total,
                }))
                .is_err()
        {
            return Ok(());
        }
        (edits, topology) = if follow_up.any() {
            (follow_up, true)
        } else {
            let (edits, topology) = listener.batch(&cancel, false)?;
            if let Some(saved) = generation {
                let _ = journal::append(&edits, saved);
            }
            (edits, topology)
        };
    }
}

// The service records small dirty paths while no views are open. It doesn't
// copy or recompress millions of rows for every editor save. Checkpoint only
// after enough edits, or periodically while the disk has actually changed.
pub(super) fn maintenance(
    mut index: Arc<Catalog>,
    mut since: SystemTime,
    generation: Generation,
    life: Weak<Subscription>,
    cancel: UnixStream,
) -> Result<()> {
    let live = || life.strong_count() > 0;
    ensure!(generation.current(), "Indexing stopped");
    let server = sharing::Server::start(index.clone(), since).ok();
    let mut listener = Listener::new(&index)?;
    let mut edits = listener.register(&index, Some(since), &live)?;
    let mut pending = edits.any() || journal::length() > 0;
    let mut force = journal::append(&edits, generation)?;
    let mut check = Instant::now();
    let mut topology = false;
    let mut register = Instant::now();
    loop {
        ensure!(live() && generation.current(), "Indexing stopped");
        if pending && (force || check.elapsed() > Duration::from_secs(900)) {
            let started = SystemTime::now();
            let seen = journal::length();
            let _ = journal::replay(&mut edits, generation);
            if edits.any() {
                ensure!(crate::prefetch::local_volume(&index.root), "Drive changed");
                index = Arc::new(index.patch(&edits, &live)?);
                journal::checkpoint(&index, started, seen, generation)?;
                since = started;
                if let Some(server) = &server {
                    let _ = server.update(index.clone(), since);
                }
                topology = true;
            }
            edits = Changes::default();
            pending = false;
            force = false;
            check = Instant::now();
        }
        if topology && register.elapsed() > Duration::from_secs(60) {
            // Changes below a newly created directory are covered by its
            // replacement marker until the next checkpoint adds its watches.
            let update = listener.register(&index, Some(since), &live)?;
            force |= journal::append(&update, generation)?;
            pending |= update.any();
            edits.merge(update);
            topology = false;
            register = Instant::now();
        }
        let (batch, structure) = listener.batch(&cancel, true)?;
        topology |= structure;
        pending |= batch.any();
        force |= journal::append(&batch, generation)?;
        edits.merge(batch);
    }
}
