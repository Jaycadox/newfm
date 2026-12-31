//! A preorder tree. Each filename is stored once, and every subtree occupies
//! a single range. Directory totals and queries never need to touch the disk.
use crate::files::{config, home, xdg};
use anyhow::{Context, Result, ensure};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, ResolveFlags};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashSet},
    ffi::OsStr,
    fs,
    io::{Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_NAMES: usize = 192 << 20;
const MAX_ROWS: usize = 5_000_000;
const DEPTH: usize = 256;
const LIMIT: usize = 10_000;

#[derive(Default, Clone, Copy, Debug)]
pub struct Record {
    pub size: u64,
    pub disk: u64,
    parent: u32,
    start: u32,
    end: u32,
    mask: u32,
}
impl Record {
    pub fn dir(&self) -> bool {
        self.end != 0
    }
    pub fn count(&self, id: usize) -> usize {
        (self.end as usize).saturating_sub(id + 1)
    }
    pub fn bytes(&self, disk: bool) -> u64 {
        if disk { self.disk } else { self.size }
    }
}
#[derive(Default)]
pub struct Catalog {
    pub root: PathBuf,
    pub rows: Vec<Record>,
    names: Vec<u8>,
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
        self.rows.push(Record {
            size,
            disk,
            parent: parent as u32,
            start: self.names.len() as u32,
            end: if dir { (i + 1) as u32 } else { 0 },
            mask: mask(name),
        });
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
        self.rows[id].parent as usize
    }
    pub fn memory(&self) -> usize {
        self.names.capacity() + self.rows.capacity() * std::mem::size_of::<Record>()
    }
    pub fn scan(root: &Path, progress: &AtomicUsize, live: impl Fn() -> bool) -> Result<Self> {
        ensure!(root.is_absolute(), "Choose an absolute path");
        let dir = rfs::openat2(
            rfs::CWD,
            root,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .context("Choose a real directory, outside symlinks")?;
        let meta = rfs::fstat(&dir)?;
        let mut scan = Scan {
            data: Catalog {
                root: root.to_owned(),
                ..Default::default()
            },
            hardlinks: HashSet::new(),
            progress,
            live: &live,
        };
        scan.data.push(0, b"", 0, meta.st_blocks as u64 * 512, true);
        scan.walk(&dir, 0, 0)?;
        ensure!(live(), "Scan stopped");
        scan.data.rows.shrink_to_fit();
        scan.data.names.shrink_to_fit();
        Ok(scan.data)
    }
}

struct Scan<'a> {
    data: Catalog,
    hardlinks: HashSet<(u64, u64)>,
    progress: &'a AtomicUsize,
    live: &'a dyn Fn() -> bool,
}
impl Scan<'_> {
    fn walk(&mut self, fd: &rustix::fd::OwnedFd, parent: usize, depth: usize) -> Result<()> {
        // One heap buffer per live ancestor. Neither arbitrary directory depth
        // nor a directory with millions of entries can grow the stack unbounded.
        let mut buf = vec![std::mem::MaybeUninit::uninit(); 8192];
        let mut iter = rfs::RawDir::new(fd, &mut buf);
        while let Some(entry) = iter.next() {
            if self.data.truncated {
                break;
            }
            if self.data.rows.len() >= MAX_ROWS || self.data.names.len() >= MAX_NAMES {
                self.data.truncated = true;
                break;
            }
            if self.data.rows.len() & 255 == 0 {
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
                rfs::statat(fd, name, AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT)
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
            if let Some(child) = child {
                if depth < DEPTH && (self.live)() {
                    self.walk(&child, id, depth + 1)?
                } else {
                    self.data.skipped += 1;
                }
            }
            let row = self.data.rows[id];
            let p = &mut self.data.rows[parent];
            p.size = p.size.saturating_add(row.size);
            p.disk = p.disk.saturating_add(row.disk);
        }
        self.data.rows[parent].end = self.data.rows.len() as u32;
        Ok(())
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    #[default]
    Relevance,
    Largest,
    Smallest,
    Name,
}
#[derive(Default)]
pub struct Results {
    pub ids: Vec<usize>,
    pub total: usize,
}
#[derive(Clone, Default)]
pub struct Query {
    pub text: String,
    pub parent: usize,
    pub recursive: bool,
    pub files_only: bool,
    pub disk: bool,
    pub sort: Sort,
}
fn parse_size(s: &str) -> Option<u64> {
    let at = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let power = match s[at..].to_ascii_lowercase().as_str() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        _ => return None,
    };
    s[..at]
        .parse::<u64>()
        .ok()?
        .checked_mul(1u64 << (10 * power))
}
impl Catalog {
    pub fn query(&self, q: &Query, live: impl Fn() -> bool) -> Results {
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buf = vec![];
        let mut terms = Vec::new();
        let (mut kind, mut ext, mut min, mut max, mut within) = (None, None, None, None, None);
        for word in q.text.split_whitespace() {
            match word {
                "type:file" => kind = Some(false),
                "type:folder" | "type:dir" => kind = Some(true),
                _ if word.starts_with("ext:") => ext = Some(&word[4..]),
                _ if word.starts_with("path:") => within = Some(word[5..].to_lowercase()),
                _ if word.starts_with("size:>") => min = parse_size(&word[6..]),
                _ if word.starts_with("size:<") => max = parse_size(&word[6..]),
                _ => terms.push(word),
            }
        }
        let pattern = terms.join(" ");
        let mask = if pattern
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b' ')
        {
            mask(pattern.replace(' ', "").as_bytes())
        } else {
            0
        };
        let pat = Pattern::parse(&pattern, CaseMatching::Smart, Normalization::Smart);
        let mut total = 0;
        let mut best = BinaryHeap::new();
        let mut ids = Vec::new();
        let end = self.rows[q.parent].end as usize;
        let mut i = q.parent + 1;
        let rank = q.sort == Sort::Relevance && !pattern.is_empty();
        let mut since = 0;
        while i < end {
            since += 1;
            if since == 1024 {
                since = 0;
                if !live() {
                    return Results::default();
                }
            }
            let id = i;
            let row = self.rows[i];
            i = if !q.recursive && row.dir() {
                row.end as usize
            } else {
                i + 1
            };
            let size = row.bytes(q.disk);
            if (q.files_only && row.dir())
                || kind.is_some_and(|d| d != row.dir())
                || row.mask & mask != mask
                || min.is_some_and(|n| size <= n)
                || max.is_some_and(|n| size >= n)
            {
                continue;
            }
            let name = self.name(id);
            if ext.is_some_and(|ext| {
                !Path::new(name)
                    .extension()
                    .is_some_and(|e| e.as_bytes().eq_ignore_ascii_case(ext.as_bytes()))
            }) {
                continue;
            }
            let score = if pattern.is_empty() {
                0
            } else {
                let s = name.to_string_lossy();
                let Some(score) = pat.score(Utf32Str::new(&s, &mut buf), &mut matcher) else {
                    continue;
                };
                score
                    + if s.eq_ignore_ascii_case(&pattern) {
                        10000
                    } else {
                        0
                    }
            };
            if within.as_ref().is_some_and(|part| {
                !self
                    .path(id)
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(part)
            }) {
                continue;
            }
            total += 1;
            if rank {
                let key = (score, Reverse(name.len()), Reverse(id));
                if best.len() < LIMIT {
                    best.push(Reverse(key))
                } else if best.peek().is_some_and(|v| v.0 < key) {
                    *best.peek_mut().unwrap() = Reverse(key)
                }
            } else {
                ids.push(id)
            }
        }
        if rank {
            ids = best
                .into_sorted_vec()
                .into_iter()
                .map(|Reverse((_, _, Reverse(id)))| id)
                .collect()
        } else {
            match q.sort {
                Sort::Largest => ids.sort_unstable_by_key(|&i| Reverse(self.rows[i].bytes(q.disk))),
                Sort::Smallest => ids.sort_unstable_by_key(|&i| self.rows[i].bytes(q.disk)),
                Sort::Name => ids.sort_unstable_by(|&i, &j| self.name(i).cmp(self.name(j))),
                _ => {}
            }
        }
        Results { ids, total }
    }
}

// This cache is opt-in, private to the user and versioned independently of
// settings. Paths are untrusted even on readback. Never use them for writes.
fn cache() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache").join("home-index.v1.zst")
}
pub fn enabled() -> bool {
    fs::read(config())
        .ok()
        .and_then(|v| serde_json::from_slice::<crate::files::Settings>(&v).ok())
        .is_some_and(|s| s.index_home)
}
pub fn forget() {
    let _ = fs::remove_file(cache());
}
pub fn age() -> Option<Duration> {
    fs::metadata(cache()).ok()?.modified().ok()?.elapsed().ok()
}
impl Catalog {
    pub fn save(&self) -> Result<()> {
        if self.root != home() || !enabled() {
            return Ok(());
        }
        let path = cache();
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        self.write(file.as_file_mut())?;
        if enabled() {
            file.persist(&path)?;
            if !enabled() {
                forget()
            }
        }
        Ok(())
    }
    fn write(&self, out: impl Write) -> Result<()> {
        let mut stream = zstd::stream::Encoder::new(out, 2)?;
        stream.include_checksum(true)?;
        let mut w = std::io::BufWriter::new(&mut stream);
        w.write_all(b"NFM1")?;
        for n in [
            self.rows.len(),
            self.names.len(),
            self.skipped,
            self.truncated as usize,
            self.root.as_os_str().len(),
        ] {
            w.write_all(&(n as u32).to_le_bytes())?
        }
        w.write_all(self.root.as_os_str().as_bytes())?;
        for r in &self.rows {
            for n in [r.parent, r.start, r.end] {
                w.write_all(&n.to_le_bytes())?
            }
            w.write_all(&r.size.to_le_bytes())?;
            w.write_all(&r.disk.to_le_bytes())?;
        }
        w.write_all(&self.names)?;
        w.flush()?;
        drop(w);
        stream.finish()?;
        Ok(())
    }
    pub fn load() -> Result<Self> {
        Self::read(fs::File::open(cache())?, &home())
    }
    fn read(input: impl Read, root: &Path) -> Result<Self> {
        let mut stream = zstd::stream::Decoder::new(input)?;
        stream.window_log_max(25)?;
        let mut r = std::io::BufReader::new(stream);
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        ensure!(&magic == b"NFM1");
        let mut u = || -> Result<usize> {
            let mut a = [0; 4];
            r.read_exact(&mut a)?;
            Ok(u32::from_le_bytes(a) as usize)
        };
        let (count, bytes, skipped, truncated, path_len) = (u()?, u()?, u()?, u()? != 0, u()?);
        ensure!(
            count > 0
                && count <= MAX_ROWS
                && bytes <= MAX_NAMES + 4096
                && path_len == root.as_os_str().len()
        );
        let mut path = vec![0; path_len];
        r.read_exact(&mut path)?;
        ensure!(path == root.as_os_str().as_bytes());
        let mut rows = Vec::with_capacity(count);
        let mut stack = vec![];
        for id in 0..count {
            let mut a = [0; 28];
            r.read_exact(&mut a)?;
            let n = |i| u32::from_le_bytes(a[i..i + 4].try_into().unwrap());
            let (parent, start, end) = (n(0), n(4), n(8));
            while stack.last().is_some_and(|&(_, stop)| stop <= id) {
                stack.pop();
            }
            ensure!(
                start as usize <= bytes
                    && (id == 0 && start == 0 && parent == 0 && end as usize == count
                        || stack
                            .last()
                            .is_some_and(|&(p, stop)| p == parent && end as usize <= stop))
            );
            if end != 0 {
                ensure!(end as usize > id && stack.len() <= DEPTH + 1);
                stack.push((id as u32, end as usize));
            }
            rows.push(Record {
                parent,
                start,
                end,
                mask: 0,
                size: u64::from_le_bytes(a[12..20].try_into().unwrap()),
                disk: u64::from_le_bytes(a[20..].try_into().unwrap()),
            });
        }
        let mut names = vec![0; bytes];
        r.read_exact(&mut names)?;
        ensure!(r.read(&mut [0])? == 0);
        for i in 0..count {
            let name = names
                .get(rows[i].start as usize..rows.get(i + 1).map_or(bytes, |r| r.start as usize))
                .context("Invalid name")?;
            ensure!(if i == 0 {
                name.is_empty()
            } else {
                !name.is_empty()
                    && !matches!(name, b"." | b"..")
                    && !name.iter().any(|&b| b == 0 || b == b'/')
            });
            rows[i].mask = mask(name);
        }
        Ok(Self {
            rows,
            names,
            root: root.to_owned(),
            skipped,
            truncated,
        })
    }
}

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
        if !enabled() || age().is_some_and(|d| d < Duration::from_secs(6 * 3600)) {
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
                let progress = Arc::new(AtomicUsize::default());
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
            catalog.rows[0].disk,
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
        assert_eq!(c.path(a.ids[0]), file);
        q.text = "type:folder".into();
        let id = c.query(&q, || true).ids[0];
        assert_eq!(c.rows[id].size, 5000);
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
