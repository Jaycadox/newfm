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

const MAX_NAMES: usize = 192 << 20;
const MAX_ROWS: usize = 5_000_000;
const DEPTH: usize = 256;
const LIMIT: usize = 10_000;
// All index IDs are below 2^31. This bit records hard links in the branch.
const LINKED: u32 = 1 << 31;
mod changes;
pub mod live;
use changes::{Reuse, Visit};

#[derive(Default, Clone, Copy, Debug)]
pub struct Record {
    // A packed pair for common sizes, or an index into the overflow vector.
    // Only a file or directory with a size >= 4 GiB needs another 16 bytes.
    size: u32,
    disk: u32,
    parent: u32,
    start: u32,
    end: u32,
    mask: u32,
}
impl Record {
    fn parent_id(&self) -> u32 {
        self.parent & !LINKED
    }
    fn linked(&self) -> bool {
        self.parent & LINKED != 0
    }
    pub fn dir(&self) -> bool {
        self.end != 0
    }
    pub fn count(&self, id: usize) -> usize {
        (self.end as usize).saturating_sub(id + 1)
    }
    fn store_size(&mut self, size: u64, disk: u64, large: &mut Vec<(u64, u64)>) {
        if size < u32::MAX as u64 && disk <= u32::MAX as u64 {
            self.size = size as u32;
            self.disk = disk as u32;
        } else {
            self.size = u32::MAX;
            self.disk = large.len() as u32;
            large.push((size, disk));
        }
    }
}
#[derive(Default)]
pub struct Catalog {
    pub root: PathBuf,
    pub rows: Vec<Record>,
    names: Vec<u8>,
    large: Vec<(u64, u64)>,
    pub skipped: usize,
    pub truncated: bool,
}
fn mask(name: &[u8]) -> u32 {
    if !name.is_ascii() {
        return u32::MAX;
    }
    name.iter().fold(0, |m, b| m | 1 << (b & 31))
}
impl Catalog {
    fn push(&mut self, parent: usize, name: &[u8], size: u64, disk: u64, dir: bool) -> usize {
        let i = self.rows.len();
        let mut row = Record {
            size: 0,
            disk: 0,
            parent: parent as u32,
            start: self.names.len() as u32,
            end: if dir { (i + 1) as u32 } else { 0 },
            mask: mask(name),
        };
        row.store_size(size, disk, &mut self.large);
        self.rows.push(row);
        self.names.extend_from_slice(name);
        i
    }
    pub fn name(&self, id: usize) -> &OsStr {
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
        self.rows[id].parent_id() as usize
    }
    fn sizes(&self, id: usize) -> (u64, u64) {
        let r = &self.rows[id];
        if r.size == u32::MAX {
            self.large[r.disk as usize]
        } else {
            (r.size as u64, r.disk as u64)
        }
    }
    pub fn bytes(&self, id: usize, disk: bool) -> u64 {
        let (s, d) = self.sizes(id);
        if disk { d } else { s }
    }
    pub fn memory(&self) -> usize {
        self.names.capacity()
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
    /// Recheck the selected result underneath the original root. An old
    /// snapshot cannot turn a preview into a traversal through a new symlink,
    /// nested mount, or special device.
    pub fn resolve(root: &Path, path: PathBuf) -> Result<crate::Entry> {
        let relative = path.strip_prefix(root)?;
        let dir = Self::open_root(root)?;
        let fd = rfs::openat2(
            &dir,
            relative,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )?;
        let meta = fs::File::from(fd).metadata()?;
        Ok(crate::Entry::from_metadata(path, Some(meta), false))
    }
    pub fn scan(root: &Path, progress: &AtomicUsize, live: impl Fn() -> bool) -> Result<Self> {
        let dir = Self::open_root(root)?;
        let meta = rfs::fstat(&dir)?;
        ensure!(live(), "Scan stopped");
        let mut scan = Scan {
            data: Catalog {
                root: root.to_owned(),
                ..Default::default()
            },
            hardlinks: HashSet::new(),
            link_change: false,
            progress,
            live: &live,
        };
        scan.data.push(0, b"", 0, meta.st_blocks as u64 * 512, true);
        scan.walk(&dir, 0, 0, None)?;
        ensure!(live(), "Scan stopped");
        scan.data.rows.shrink_to_fit();
        scan.data.names.shrink_to_fit();
        Ok(scan.data)
    }
}

struct Scan<'a> {
    data: Catalog,
    hardlinks: HashSet<(u64, u64)>,
    link_change: bool,
    progress: &'a AtomicUsize,
    live: &'a dyn Fn() -> bool,
}
impl Scan<'_> {
    fn walk(
        &mut self,
        fd: &rustix::fd::OwnedFd,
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
        while let Some(entry) = iter.next() {
            if self.data.truncated {
                break;
            }
            if self.data.rows.len() >= MAX_ROWS || self.data.names.len() >= MAX_NAMES {
                self.data.truncated = true;
                break;
            }
            processed += 1;
            if processed & 255 == 1 {
                self.progress.store(self.data.rows.len(), Ordering::Relaxed);
                ensure!((self.live)(), "Scan stopped");
            }
            let Ok(entry) = entry else {
                self.data.skipped += 1;
                break;
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            // Resolve the directory with NO_XDEV *before* stat, even for bind
            // mounts on our own filesystem. Never follow symlinks or autofs.
            let kind = entry.file_type();
            let mut nested = None;
            if let Some(old) = &mut reuse {
                match old.visit(OsStr::from_bytes(name.to_bytes()), kind, self, parent)? {
                    Visit::Copied(id) => {
                        let (size, disk) = self.data.sizes(id);
                        total = total.saturating_add(size);
                        allocated = allocated.saturating_add(disk);
                        if self.data.rows[id].linked() {
                            self.data.rows[parent].parent |= LINKED;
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
                    Err(_) => {
                        self.data.skipped += 1;
                        continue;
                    }
                }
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
            let id = self.data.push(parent, name.to_bytes(), size, disk, dir);
            if !dir && st.st_nlink > 1 {
                self.data.rows[id].parent |= LINKED;
            }
            if let Some(child) = child {
                if depth < DEPTH && (self.live)() {
                    self.walk(&child, id, depth + 1, nested)?
                } else {
                    self.data.skipped += 1;
                }
            }
            if self.data.rows[id].linked() {
                self.data.rows[parent].parent |= LINKED;
            }
            let (size, disk) = self.data.sizes(id);
            total = total.saturating_add(size);
            allocated = allocated.saturating_add(disk);
        }
        if reuse.is_some_and(|p| p.lost_links()) {
            self.link_change = true;
        }
        self.data.rows[parent].end = self.data.rows.len() as u32;
        self.data.rows[parent].store_size(total, allocated, &mut self.data.large);
        Ok(())
    }
}
mod query;
mod tree;
pub(crate) use query::words;
pub use query::{Query, Results, Sort};
pub use tree::Area;

mod cache;
use cache::enabled;
pub use cache::{age, forget};

// Called by the already running supervisor. Recheck preferences at most once
// per minute, coalesce requests and release every page once the snapshot lands.
#[derive(Default)]
pub struct Maintenance {
    last: Option<Instant>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Maintenance {
    pub fn tick(&mut self) {
        if self
            .last
            .is_some_and(|v| v.elapsed() < Duration::from_secs(60))
            || self.worker.as_ref().is_some_and(|w| !w.is_finished())
        {
            return;
        }
        self.last = Some(Instant::now());
        if !enabled()
            || !cache::available()
            || age().is_some_and(|d| d < Duration::from_secs(6 * 3600))
        {
            return;
        }
        self.worker = std::thread::Builder::new()
            .name("catalog-idle".into())
            .spawn(|| {
                // Linux nice applies to this thread only.
                unsafe {
                    libc::nice(15);
                }
                if !crate::prefetch::local_volume(&home()) {
                    return;
                }
                let last = Instant::now();
                let live = std::cell::Cell::new(last);
                let progress = AtomicUsize::default();
                if let Ok(c) = Catalog::scan(&home(), &progress, || {
                    let last = live.get();
                    if last.elapsed() < Duration::from_secs(1) {
                        return true;
                    }
                    live.set(Instant::now());
                    enabled()
                }) {
                    let _ = c.save();
                }
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};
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
        index.rows[0].end = 2;
        let mut bytes = vec![];
        index.write(&mut bytes)?;
        assert!(Catalog::read(&bytes[..], Path::new("/")).is_err());
        Ok(())
    }
}

#[cfg(test)]
mod bench;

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
