//! A preorder tree. Each filename is stored once, and every subtree occupies
//! a single range. Directory totals and queries never need to touch the disk.
use crate::files::{config, home, xdg};
use anyhow::{Context, Result, ensure};
use rustix::fs::{self as rfs, FileType, Mode, OFlags, ResolveFlags};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    io::{Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

// Only on-disk format limits. Large tables move to reclaimable file-backed
// pages. Exhaustion must fail a rebuild, never replace a good tree with half.
const MAX_NAMES: usize = u32::MAX as usize;
const MAX_ROWS: usize = INDIRECT as usize - 1;

pub fn system_root() -> PathBuf {
    // Headless tests run entire product flows in an isolated synthetic home.
    // If a test override is invalid, fail closed instead of walking the host.
    match std::env::var_os("NEWFM_INDEX_ROOT") {
        None => PathBuf::from("/"),
        Some(p) if p == "@home" => home(),
        Some(p) => PathBuf::from(p),
    }
}

const DEPTH: usize = 256;
const LIMIT: usize = 10_000;
// A row number fits below the three flags in parent.
const LINKED: u32 = 1 << 31;
const DIRECTORY: u32 = 1 << 30;
const INDIRECT: u32 = 1 << 29;
const FLAGS: u32 = LINKED | DIRECTORY | INDIRECT;
const _: () = assert!(MAX_ROWS < INDIRECT as usize);
mod changes;
mod column;
mod enumerate;
mod journal;
mod listing;
pub mod manual;
mod mounts;
mod overlay;
use overlay::Overlay;
mod sharing;
use column::Column;
use mounts::Mounts;
pub mod live;
use changes::{Reuse, Visit};

#[repr(C)]
#[derive(Default, Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Record {
    parent: u32,
    start: u32,
    mask: u32,
    // Files use both words for sizes. Directories need one for the end of
    // their subtree. Large or nonstandard values use a pair of exact u64s.
    size: u32,
    extent: u32,
}
const DIR_BITS: u32 = 21;
const DIR_LIMIT: u64 = 1 << DIR_BITS;
const BLOCK: u64 = 4096;
impl Record {
    fn parent_id(&self) -> u32 {
        self.parent & !FLAGS
    }
    fn linked(&self) -> bool {
        self.parent & LINKED != 0
    }
    pub fn dir(&self) -> bool {
        self.parent & DIRECTORY != 0
    }
    fn end(&self) -> usize {
        if self.dir() { self.extent as usize } else { 0 }
    }
    pub fn count(&self, id: usize) -> usize {
        self.end().saturating_sub(id + 1)
    }
    fn store_size(&mut self, size: u64, disk: u64, large: &mut Vec<(u64, u64)>) {
        // During a scan a directory starts with its own allocation. Its
        // final totals replace those values after its children are visited.
        if self.parent & INDIRECT != 0 {
            large[self.size as usize] = (size, disk);
        } else if !self.dir() && size <= u32::MAX as u64 && disk <= u32::MAX as u64 {
            self.size = size as u32;
            self.extent = disk as u32;
        } else if self.dir()
            && size < DIR_LIMIT
            && disk.is_multiple_of(BLOCK)
            && disk / BLOCK < 1 << (32 - DIR_BITS)
        {
            self.size = size as u32 | ((disk / BLOCK) as u32) << DIR_BITS;
        } else {
            self.parent |= INDIRECT;
            self.size = large.len() as u32;
            large.push((size, disk));
        }
    }
    fn sizes(&self, large: &[(u64, u64)]) -> (u64, u64) {
        if self.parent & (DIRECTORY | INDIRECT) == 0 {
            (self.size as u64, self.extent as u64)
        } else if self.parent & INDIRECT != 0 {
            large[self.size as usize]
        } else {
            (
                self.size as u64 & (DIR_LIMIT - 1),
                (self.size >> DIR_BITS) as u64 * BLOCK,
            )
        }
    }
}
#[derive(Default)]
pub struct Catalog {
    pub root: PathBuf,
    mounts: Mounts,
    recents: query::Recents,
    postings: std::sync::OnceLock<query::Postings>,
    rows: Column<Record>,
    details: listing::Details,
    overlay: Option<Overlay>,
    volumes: Vec<(manual::Target, std::ops::Range<usize>)>,
    names: Column<u8>,
    large: Vec<(u64, u64)>,
    pub skipped: usize,
}
fn mask(name: &[u8]) -> u32 {
    if !name.is_ascii() {
        return u32::MAX;
    }
    // Letter bits are exact. Reserve five bits for digit pairs and
    // one for punctuation. Non-ASCII always takes the Unicode path.
    const BITS: [u32; 128] = {
        let mut bits = [1 << 31; 128];
        let mut i = 0;
        while i < 26 {
            bits[b'a' as usize + i] = 1 << i;
            bits[b'A' as usize + i] = 1 << i;
            i += 1;
        }
        let mut i = 0;
        while i < 10 {
            bits[b'0' as usize + i] = 1 << (26 + i / 2);
            i += 1;
        }
        bits
    };
    name.iter().fold(0, |m, b| m | BITS[(*b & 127) as usize])
}
impl Catalog {
    fn reserve(&mut self, rows: usize, names: usize) -> Result<()> {
        ensure!(
            rows <= MAX_ROWS - self.len() && names <= MAX_NAMES - self.names.len(),
            "Index exceeds the storage format"
        );
        self.rows.reserve(rows)?;
        self.names.reserve(names)
    }
    fn push(&mut self, parent: usize, name: &[u8], size: u64, disk: u64, dir: bool) -> usize {
        let i = self.len();
        let mut row = Record {
            size: 0,
            parent: parent as u32 | if dir { DIRECTORY } else { 0 },
            start: self.names.len() as u32,
            extent: if dir { (i + 1) as u32 } else { 0 },
            mask: mask(name),
        };
        row.store_size(size, disk, &mut self.large);
        self.rows.push(row);
        self.names.extend_from_slice(name);
        i
    }
    pub fn name(&self, id: usize) -> &OsStr {
        let (source, pos, _) = self.run(id);
        source.raw_name(pos)
    }
    fn raw_name(&self, id: usize) -> &OsStr {
        let start = self.rows[id].start as usize;
        let end = self
            .rows
            .get(id + 1)
            .map_or(self.names.len(), |r| r.start as usize);
        OsStr::from_bytes(&self.names[start..end])
    }
    pub fn path(&self, mut id: usize) -> PathBuf {
        let mut parts = vec![];
        while id != 0 {
            parts.push(self.name(id));
            id = self.parent(id);
        }
        let mut path = self.root.clone();
        for p in parts.into_iter().rev() {
            path.push(p)
        }
        path
    }
    pub fn parent(&self, id: usize) -> usize {
        self.record(id).parent_id() as usize
    }
    fn sizes(&self, id: usize) -> (u64, u64) {
        let (source, pos, _) = self.run(id);
        source.rows[pos].sizes(&source.large)
    }
    pub fn bytes(&self, id: usize, disk: bool) -> u64 {
        let (s, d) = self.sizes(id);
        if disk { d } else { s }
    }
    pub fn memory(&self) -> usize {
        self.overlay.as_ref().map_or(0, |o| {
            o.base.memory() + o.sources.iter().map(|c| c.memory()).sum::<usize>()
        }) + self.details.memory()
            + self.names.capacity()
            + self.rows.capacity() * std::mem::size_of::<Record>()
            + self.large.capacity() * std::mem::size_of::<(u64, u64)>()
    }
    fn open_root(root: &Path) -> Result<rustix::fd::OwnedFd> {
        ensure!(root.is_absolute(), "Choose an absolute path");
        let dir = rfs::openat2(
            rfs::CWD,
            root,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .context("Choose a real directory, outside symlinks")?;
        Ok(dir)
    }
    /// Pin before opening for reads. A changed path must never trigger
    /// device I/O or wait on a FIFO. Mounts and symlinks are boundaries.
    fn pin_file(
        &self,
        root: &rustix::fd::OwnedFd,
        id: u32,
        size: u64,
    ) -> Option<(fs::File, fs::Metadata)> {
        if self.on_manual_volume(id as usize) {
            return None;
        }
        let path = self.path(id as usize);
        let relative = path.strip_prefix(&self.root).ok()?;
        let fd = self
            .mounts
            .open(root, relative, OFlags::PATH | OFlags::CLOEXEC)
            .ok()?;
        let pin = fs::File::from(fd);
        let meta = pin.metadata().ok()?;
        (meta.is_file() && meta.len() == size).then_some((pin, meta))
    }
    fn read_pinned(pin: fs::File) -> Option<fs::File> {
        use std::os::fd::AsRawFd;
        let magic = format!("/proc/self/fd/{}", pin.as_raw_fd());
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = fs::File::from(
            rfs::open(&magic, flags | OFlags::NOATIME, Mode::empty())
                .or_else(|_| rfs::open(&magic, flags, Mode::empty()))
                .ok()?,
        );
        Some(file)
    }
    fn pin_ssd(&self) -> Result<rustix::fd::OwnedFd> {
        ensure!(
            crate::prefetch::local_volume(&self.root),
            "Reading file contents is limited to local SSDs"
        );
        let root = Self::open_root(&self.root)?;
        ensure!(
            crate::prefetch::local_volume(&self.root),
            "The local volume changed"
        );
        Ok(root)
    }
    /// Recheck the selected result underneath the original root. An old
    /// snapshot cannot turn a preview into a traversal through a new symlink,
    /// nested mount, or special device.
    pub fn resolve(root: &Path, path: PathBuf) -> Result<crate::Entry> {
        Self::resolve_in(root, &Self::open_root(root)?, path, &Mounts::detect(root))
    }
    fn resolve_in(
        root: &Path,
        dir: &impl std::os::fd::AsFd,
        path: PathBuf,
        mounts: &Mounts,
    ) -> Result<crate::Entry> {
        let relative = path.strip_prefix(root)?;
        let fd = mounts.open(
            dir,
            relative,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        )?;
        let meta = fs::File::from(fd).metadata()?;
        Ok(crate::Entry::from_metadata(path, Some(meta), false))
    }
    /// A batch must resolve under one pinned directory. Fail without
    /// replacing the clipboard if even one selected path is stale.
    pub fn resolve_many(&self, ids: &[u32], live: impl Fn() -> bool) -> Result<Vec<PathBuf>> {
        let dir = Self::open_root(&self.root)?;
        ids.iter()
            .map(|&id| {
                ensure!(live(), "Cancelled");
                let path = self.path(id as usize);
                let entry = self.resolve_under(&dir, path).with_context(|| {
                    format!(
                        "Could not resolve {}",
                        self.name(id as usize).to_string_lossy()
                    )
                })?;
                ensure!(
                    entry.dir == self.record(id as usize).dir(),
                    "{} changed",
                    entry.name
                );
                Ok(entry.path)
            })
            .collect()
    }
    pub fn scan(root: &Path, progress: &AtomicUsize, live: impl Fn() -> bool) -> Result<Self> {
        let workers = if root == system_root() && crate::prefetch::local_volume(root) {
            std::thread::available_parallelism().map_or(0, |n| n.get().saturating_sub(2).min(4))
        } else {
            0
        };
        Self::scan_with(root, progress, live, workers)
    }
    fn scan_with(
        root: &Path,
        progress: &AtomicUsize,
        live: impl Fn() -> bool,
        workers: usize,
    ) -> Result<Self> {
        let dir = Self::open_root(root)?;
        let meta = rfs::fstat(&dir)?;
        ensure!(live(), "Scan stopped");
        let mut scan = Scan {
            data: Catalog {
                root: root.to_owned(),
                mounts: Mounts::detect(root),
                ..Default::default()
            },
            hardlinks: HashSet::new(),
            link_change: false,
            queue: enumerate::Queue::new(workers),
            previous: Default::default(),
            progress,
            live: &live,
        };
        scan.data.push(0, b"", 0, meta.st_blocks as u64 * 512, true);
        scan.walk(&dir, &meta, 0, 0, None)?;
        if let Some(queue) = scan.queue.take() {
            queue.finish(&mut scan.data, &mut scan.hardlinks)?;
        }
        ensure!(live(), "Scan stopped");
        scan.data.details.finish();
        scan.data.rows.shrink_to_fit();
        scan.data.names.shrink_to_fit();
        scan.data.large.shrink_to_fit();
        Ok(scan.data)
    }
}

struct Scan<'a> {
    data: Catalog,
    hardlinks: HashSet<(u64, u64)>,
    link_change: bool,
    queue: Option<enumerate::Queue>,
    previous: listing::Reader,
    progress: &'a AtomicUsize,
    live: &'a dyn Fn() -> bool,
}
impl Scan<'_> {
    fn walk(
        &mut self,
        fd: &rustix::fd::OwnedFd,
        metadata: &rfs::Stat,
        parent: usize,
        depth: usize,
        mut reuse: Option<Reuse<'_>>,
    ) -> Result<()> {
        // One heap buffer per live ancestor. Neither arbitrary directory depth
        // nor a directory with millions of entries can grow the stack unbounded.
        let mut buf = vec![std::mem::MaybeUninit::uninit(); 8192];
        let mut iter = rfs::RawDir::new(fd, &mut buf);
        let (mut total, mut allocated) = self.data.sizes(parent);
        let mut processed = 0usize;
        let mut children = 0u32;
        while let Some(entry) = iter.next() {
            processed += 1;
            if processed & 255 == 1 {
                self.progress.store(self.data.len(), Ordering::Relaxed);
                ensure!((self.live)(), "Scan stopped");
            }
            let Ok(entry) = entry else {
                children = u32::MAX;
                self.data.skipped += 1;
                break;
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            children = children.saturating_add(1);
            #[cfg(feature = "ui-test")]
            if let Some(p) = std::env::var_os("NEWFM_TEST_MOUNT")
                && Path::new(&p).file_name() == Some(OsStr::from_bytes(name.to_bytes()))
                && self
                    .data
                    .path(parent)
                    .join(OsStr::from_bytes(name.to_bytes()))
                    == Path::new(&p)
            {
                continue;
            }
            // Resolve the directory with NO_XDEV *before* stat, even for bind
            // mounts on our own filesystem. Never follow symlinks or autofs.
            let kind = entry.file_type();
            // Do not feed index publications and change journals back into
            // the index or reveal the private scratch directory in results.
            if name.to_bytes() == cache::FOLDER.as_bytes()
                && self.data.path(parent).join(cache::FOLDER) == cache::directory()
            {
                continue;
            }

            let mut nested = None;
            if let Some(old) = &mut reuse {
                match old.visit(OsStr::from_bytes(name.to_bytes()), kind, self, parent)? {
                    Visit::Copied(id) => {
                        let (size, disk) = self.data.sizes(id);
                        total = total.saturating_add(size);
                        allocated = allocated.saturating_add(disk);
                        if self.data.record(id).linked() {
                            self.data.mark_linked(parent);
                        }
                        continue;
                    }
                    Visit::Read(next) => nested = next,
                }
            }
            let mut child = None;
            if matches!(kind, FileType::Directory | FileType::Unknown) {
                match rfs::openat2(
                    fd,
                    name,
                    OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
                    Mode::empty(),
                    ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
                ) {
                    Ok(d) => child = Some(d),
                    Err(rustix::io::Errno::NOTDIR) if kind == FileType::Unknown => {}
                    Err(rustix::io::Errno::XDEV) => {
                        let path = self
                            .data
                            .path(parent)
                            .join(OsStr::from_bytes(name.to_bytes()));
                        let opened = self.data.mounts.cross(fd, &path).and_then(|pin| {
                            rfs::openat(
                                pin,
                                ".",
                                OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
                                Mode::empty(),
                            )
                        });
                        let Ok(d) = opened else {
                            self.data.skipped += 1;
                            continue;
                        };
                        child = Some(d);
                    }
                    Err(_) => {
                        self.data.skipped += 1;
                        continue;
                    }
                }
            }
            if child.is_none()
                && let Some(queue) = self.queue.as_mut()
            {
                queue.push(fd, parent, name, &mut self.data, &mut self.hardlinks)?;
                continue;
            }
            let Ok(st) = (if let Some(d) = child.as_ref() {
                rfs::fstat(d)
            } else {
                // A bind mount may cover a regular file too. O_PATH asks
                // only for a reference to the entry, including a symlink
                // itself, and NO_XDEV rejects the mount before stat.
                rfs::openat2(
                    fd,
                    name,
                    OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                    ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
                )
                .and_then(rfs::fstat)
            }) else {
                self.data.skipped += 1;
                continue;
            };
            let dir = child.is_some();
            let duplicate = !dir
                && st.st_nlink > 1
                && !self.hardlinks.insert((st.st_dev as u64, st.st_ino as u64));
            let size = if dir { 0 } else { st.st_size.max(0) as u64 };
            let disk = if duplicate {
                0
            } else {
                (st.st_blocks as u64).saturating_mul(512)
            };
            self.data.reserve(1, name.to_bytes().len())?;
            let id = self.data.push(parent, name.to_bytes(), size, disk, dir);
            if !dir && st.st_nlink > 1 {
                self.data.mark_linked(id);
            }
            if let Some(child) = child {
                if depth < DEPTH && (self.live)() {
                    self.walk(&child, &st, id, depth + 1, nested)?
                } else {
                    self.data.skipped += 1;
                }
            } else {
                let pos = self.data.local_row(id);
                self.data.details.set(pos, listing::Attr::from_stat(&st, 0));
            }
            if self.queue.is_some() {
                continue;
            }
            if self.data.record(id).linked() {
                self.data.mark_linked(parent);
            }
            let (size, disk) = self.data.sizes(id);
            total = total.saturating_add(size);
            allocated = allocated.saturating_add(disk);
        }
        if reuse.is_some_and(|p| p.lost_links()) {
            self.link_change = true;
        }
        let parent = self.data.local_row(parent);
        self.data
            .details
            .set(parent, listing::Attr::from_stat(metadata, children));
        self.data.rows[parent].extent = self.data.len() as u32;
        self.data.rows[parent].store_size(total, allocated, &mut self.data.large);
        Ok(())
    }
}
mod query;
pub(crate) use query::pool as query_pool;
mod tree;
mod views;
pub(crate) use query::words;
pub use views::Rows;
pub mod content;
pub mod duplicates;
pub use query::{Query, Results, Sort};
pub use tree::Area;

mod cache;
pub use cache::{Generation, ScanProgress, forget, scan_progress, size as saved_size};

// The supervisor owns the indexer, independently of parked GPU renderers.
// It remains cancellable when preferences change or the service exits.
#[derive(Default)]
pub struct Maintenance {
    generation: Option<Generation>,
    last: Option<Instant>,
    worker: Option<std::thread::JoinHandle<()>>,
    watcher: Option<std::sync::Arc<live::Subscription>>,
}
impl Maintenance {
    pub fn changed(&mut self) {
        // Closing the watcher wakes a blocked inotify poll immediately.
        // Reattach to the generation just published by an explicit rescan.
        self.watcher = None;
        self.worker = None;
        self.last = None;
    }
    pub fn tick(&mut self) {
        if self
            .last
            .is_some_and(|v| v.elapsed() < Duration::from_secs(15))
        {
            return;
        }
        self.last = Some(Instant::now());
        manual::restore();
        let generation = Generation::begin(false).ok().flatten();
        if generation != self.generation {
            self.watcher = None;
            self.generation = generation;
        }
        let Some(generation) = generation else { return };
        if self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        let Ok((watcher, cancel)) = live::channel() else {
            return;
        };
        let life = std::sync::Arc::downgrade(&watcher);
        self.watcher = Some(watcher);
        self.worker = std::thread::Builder::new()
            .name("catalog-idle".into())
            .spawn(move || {
                unsafe {
                    libc::nice(15);
                }
                let root = system_root();
                if !crate::prefetch::local_volume(&root) {
                    return;
                }
                let last = std::cell::Cell::new(Instant::now());
                let active = || {
                    if life.strong_count() == 0 {
                        return false;
                    }
                    if last.get().elapsed() < Duration::from_secs(1) {
                        return true;
                    }
                    last.set(Instant::now());
                    generation.current()
                };
                let Ok(snapshot) = Catalog::acquire(
                    &root,
                    &AtomicUsize::default(),
                    Some(generation),
                    false,
                    active,
                ) else {
                    return;
                };
                if let Some(_guard) = snapshot.writer
                    && !snapshot
                        .index
                        .save(snapshot.since, generation)
                        .unwrap_or(false)
                {
                    return;
                }
                let _ = live::maintenance(snapshot.index, snapshot.since, generation, life, cancel);
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};
    #[test]
    fn compact_rows_preserve_both_sizes_flags_and_subtree_boundaries() {
        assert_eq!(std::mem::size_of::<Record>(), 20);
        let max_file = u32::MAX as u64;
        let dir_disk_limit = BLOCK << (32 - DIR_BITS);
        for (dir, size, disk, indirect) in [
            (false, max_file, max_file, false),
            (false, max_file + 1, 0, true),
            (false, 0, max_file + 1, true),
            (true, DIR_LIMIT - 1, dir_disk_limit - BLOCK, false),
            (true, DIR_LIMIT, 0, true),
            (true, 0, dir_disk_limit, true),
            (true, 512, 512, true),
        ] {
            let mut c = Catalog::default();
            let id = c.push(MAX_ROWS - 1, b"fixture", size, disk, dir);
            let r = &mut c.rows[id];
            r.parent |= LINKED;
            assert_eq!(r.parent_id(), (MAX_ROWS - 1) as u32);
            assert_eq!(r.dir(), dir);
            assert_eq!(r.end(), usize::from(dir));
            assert_eq!(r.sizes(&c.large), (size, disk));
            assert_eq!(c.large.len(), usize::from(indirect));
            r.store_size(u64::MAX, u64::MAX - 1, &mut c.large);
            assert_eq!(r.sizes(&c.large), (u64::MAX, u64::MAX - 1));
            assert_eq!(c.large.len(), 1);
            assert_eq!(r.end(), usize::from(dir));
            assert!(r.linked());
            assert_eq!(r.parent_id(), (MAX_ROWS - 1) as u32);
        }
    }
    #[test]
    fn preorder_totals_filters_and_roundtrip() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        fs::create_dir(root.join("abc"))?;
        let file = root.join("abc/MyFantasticStory.md");
        fs::write(&file, vec![1; 5000])?;
        fs::hard_link(&file, root.join("copy"))?;
        symlink(root, root.join("loop"))?;
        fs::write(root.join(OsStr::from_bytes(b"weird\xff")), [])?;
        let catalog = Catalog::scan(root, &AtomicUsize::default(), || true)?;
        assert_eq!(catalog.rows.len(), 6);
        assert_eq!(
            catalog.bytes(0, true),
            512 * (root.metadata()?.blocks()
                + root.join("abc").metadata()?.blocks()
                + file.metadata()?.blocks()
                + root.join("loop").symlink_metadata()?.blocks())
        );
        let mut packed = vec![];
        catalog.write(&mut packed)?;
        let c = Catalog::read(&packed[..], root)?;
        let mut q = Query {
            recursive: true,
            text: "mfs ext:md size:>4k path:abc".into(),
            ..Default::default()
        };
        let a = c.query(&q, || true);
        assert_eq!(a.total, 1);
        assert_eq!(c.path(a.ids[0] as usize), file);
        q.text = "type:folder".into();
        let id = c.query(&q, || true).ids[0] as usize;
        assert_eq!(c.bytes(id, false), 5000);
        q.text.clear();
        q.recursive = false;
        assert_eq!(c.query(&q, || true).total, 4);
        assert!(Catalog::read(&packed[..packed.len() - 2], root).is_err());
        assert!(Catalog::read(&packed[..], Path::new("/")).is_err());
        assert!(Catalog::scan(root, &AtomicUsize::default(), || false).is_err());
        Ok(())
    }
    #[test]
    fn rejects_unsafe_cache_names() -> Result<()> {
        let mut index = Catalog {
            root: "/".into(),
            ..Default::default()
        };
        index.push(0, b"", 0, 0, true);
        index.push(0, b"../escape", 0, 0, false);
        index.rows[0].extent = 2;
        let mut bytes = vec![];
        index.write(&mut bytes)?;
        assert!(Catalog::read(&bytes[..], Path::new("/")).is_err());
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod bench;

#[test]
fn resolve_refuses_new_ancestor_symlinks_and_preserves_non_utf8() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let folder = root.join("tree");
    let file = folder.join(OsStr::from_bytes(b"data-\xff"));
    fs::create_dir(&folder)?;
    fs::write(&file, [1, 2, 3])?;
    let e = Catalog::resolve(root, file.clone())?;
    assert!(e.regular && e.path == file && e.size == 3);
    fs::rename(&folder, root.join("moved"))?;
    symlink("moved", &folder)?;
    assert!(Catalog::resolve(root, file).is_err());
    assert!(Catalog::resolve(root, root.join("../outside")).is_err());
    let link = Catalog::resolve(root, folder)?;
    assert!(link.link && !link.dir && !link.regular);
    Ok(())
}
