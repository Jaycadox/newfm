//! The first pass uses only the index. File contents are read exclusively
//! after the user reviews the candidates and explicitly starts a comparison.
use super::*;
use std::{
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, MetadataExt},
    },
    sync::atomic::AtomicU64,
};

const MAX_CANDIDATES: usize = 250_000;
const SAMPLE: u64 = 8192;
const CHUNK: usize = 256 << 10;

pub struct Candidates {
    ids: Vec<u32>,
    pub bytes: u64,
}
impl Candidates {
    pub fn len(&self) -> usize {
        self.ids.len()
    }
    pub fn rows(&self) -> Vec<u32> {
        self.ids.clone()
    }
}
#[derive(Default)]
pub struct Meter {
    pub read: AtomicU64,
    pub tested: AtomicUsize,
}
#[derive(Default)]
pub struct Matches {
    pub groups: Vec<Group>,
    pub skipped: usize,
    pub read: u64,
}
#[derive(Default)]
pub struct Display {
    pub ids: Vec<u32>,
    pub groups: Vec<std::ops::Range<usize>>,
    pub extra: u64,
}
impl Matches {
    // A filter matches entire groups. The user can still see and compare
    // all copies if only one name or parent contains the search term.
    pub fn visible(&self, index: &Catalog, q: &Query, live: impl Fn() -> bool + Sync) -> Display {
        let mut display = Display::default();
        let filter = if q.text.trim().is_empty() {
            None
        } else {
            let ids = self
                .groups
                .iter()
                .flat_map(|g| g.ids.iter().map(|i| *i as usize));
            Some(
                index
                    .filter_subset(q, ids, &live)
                    .into_iter()
                    .collect::<HashSet<_>>(),
            )
        };
        for g in &self.groups {
            if !live() {
                return Display::default();
            }
            if filter
                .as_ref()
                .is_some_and(|f| !g.ids.iter().any(|id| f.contains(id)))
            {
                continue;
            }
            let start = display.ids.len();
            display.ids.extend_from_slice(&g.ids);
            display.groups.push(start..display.ids.len());
            display.extra = display.extra.saturating_add(g.extra());
        }
        display
    }
}
pub struct Group {
    pub ids: Vec<u32>,
    pub size: u64,
}
impl Group {
    pub fn extra(&self) -> u64 {
        self.size.saturating_mul((self.ids.len() - 1) as u64)
    }
}

impl Catalog {
    pub fn candidates(
        &self,
        query: &Query,
        minimum: u64,
        live: impl Fn() -> bool + Sync,
    ) -> Result<Candidates> {
        let q = Query {
            files_only: true,
            recursive: true,
            disk: false,
            sort: Sort::Largest,
            ..query.clone()
        };
        let mut ids = self.query(&q, &live).ids;
        // Preserve the packed size ordering. No per-file path, inode or
        // hash table needs to survive the metadata phase.
        let mut at = 0;
        let mut keep = 0;
        let mut total = 0u64;
        while at < ids.len() {
            ensure!(live(), "Cancelled");
            let size = self.bytes(ids[at] as usize, false);
            if size < minimum.max(1) {
                break;
            }
            let start = keep;
            while at < ids.len() && self.bytes(ids[at] as usize, false) == size {
                if at & 4095 == 0 {
                    ensure!(live(), "Cancelled")
                }
                let id = ids[at] as usize;
                let disk = self.bytes(id, true);
                // Very sparse disk images can span terabytes of holes.
                if !self.rows[id].linked() && disk > 0 && (size < 64 << 20 || disk >= size / 128) {
                    ids[keep] = id as u32;
                    keep += 1;
                }
                at += 1;
            }
            let count = keep - start;
            if count < 2 {
                keep = start
            } else {
                total = total.saturating_add(size.saturating_mul(count as u64));
                ensure!(
                    keep <= MAX_CANDIDATES,
                    "Over 250,000 candidates. Choose a smaller folder or raise the minimum size."
                );
            }
        }
        ensure!(live(), "Cancelled");
        ids.truncate(keep);
        ids.shrink_to_fit();
        Ok(Candidates { ids, bytes: total })
    }

    pub fn compare_files(
        &self,
        plan: Candidates,
        meter: &Meter,
        live: impl Fn() -> bool,
    ) -> Result<Matches> {
        ensure!(
            crate::prefetch::local_volume(&self.root),
            "Content comparison is limited to local SSDs"
        );
        let root = Self::open_root(&self.root)?;
        // Recheck once the root is pinned, in case the original volume left.
        ensure!(
            crate::prefetch::local_volume(&self.root),
            "The local volume changed"
        );
        self.compare_in(&root, plan, meter, live)
    }
    fn compare_in(
        &self,
        root: &rustix::fd::OwnedFd,
        plan: Candidates,
        meter: &Meter,
        live: impl Fn() -> bool,
    ) -> Result<Matches> {
        let mut result = Matches::default();
        let mut read = Reader {
            index: self,
            root,
            meter,
            live: &live,
            buffer: vec![0u8; CHUNK],
        };
        let mut probes = Vec::new();
        let mut complete = Vec::new();
        for same_size in plan
            .ids
            .chunk_by(|a, b| self.bytes(*a as usize, false) == self.bytes(*b as usize, false))
        {
            let size = self.bytes(same_size[0] as usize, false);
            probes.clear();
            for &id in same_size {
                ensure!(live(), "Cancelled");
                if let Some(item) = read.fingerprint(id, size, None) {
                    probes.push(item)
                } else {
                    result.skipped += 1
                }
                meter.tested.fetch_add(1, Ordering::Relaxed);
            }
            probes.sort_unstable_by_key(|p| p.hash);
            for batch in probes
                .chunk_by(|a, b| a.hash == b.hash)
                .filter(|b| b.len() > 1)
            {
                if size <= 3 * SAMPLE {
                    read.collect(batch, size, &mut result)?;
                    continue;
                }
                // A shared header/trailer is never evidence of equality.
                complete.clear();
                for p in batch {
                    ensure!(live(), "Cancelled");
                    if let Some(item) = read.fingerprint(p.id, size, Some(p.key)) {
                        complete.push(item)
                    } else {
                        result.skipped += 1
                    }
                }
                complete.sort_unstable_by_key(|p| p.hash);
                for exact in complete
                    .chunk_by(|a, b| a.hash == b.hash)
                    .filter(|b| b.len() > 1)
                {
                    read.collect(exact, size, &mut result)?;
                }
            }
        }
        ensure!(live(), "Cancelled");
        result.read = meter.read.load(Ordering::Relaxed);
        result
            .groups
            .sort_unstable_by_key(|g| (std::cmp::Reverse(g.extra()), g.ids[0]));
        Ok(result)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Key {
    dev: u64,
    ino: u64,
    stamp: i64,
}
struct Probe {
    id: u32,
    key: Key,
    hash: [u8; 32],
}
struct Reader<'a> {
    index: &'a Catalog,
    root: &'a rustix::fd::OwnedFd,
    meter: &'a Meter,
    live: &'a dyn Fn() -> bool,
    buffer: Vec<u8>,
}
impl Reader<'_> {
    fn pin(&self, id: u32, size: u64) -> Option<(fs::File, Key)> {
        let path = self.index.path(id as usize);
        let relative = path.strip_prefix(&self.index.root).ok()?;
        // O_PATH first, so a replaced path cannot trigger device I/O or
        // wait on a FIFO. Never follow symlinks, bind mounts or autofs.
        let fd = rfs::openat2(
            self.root,
            relative,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
        )
        .ok()?;
        let pin = fs::File::from(fd);
        let meta = pin.metadata().ok()?;
        if !meta.is_file() || meta.len() != size || meta.nlink() != 1 || meta.blocks() == 0 {
            return None;
        }
        Some((
            pin,
            Key {
                dev: meta.dev(),
                ino: meta.ino(),
                stamp: crate::files::stamp(&meta),
            },
        ))
    }
    fn fingerprint(&mut self, id: u32, size: u64, expected: Option<Key>) -> Option<Probe> {
        let (pin, key) = self.pin(id, size)?;
        if expected.is_some_and(|k| k != key) {
            return None;
        }
        let magic = format!("/proc/self/fd/{}", pin.as_raw_fd());
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = fs::File::from(
            rfs::open(&magic, flags | OFlags::NOATIME, Mode::empty())
                .or_else(|_| rfs::open(&magic, flags, Mode::empty()))
                .ok()?,
        );
        drop(pin);
        let mut hasher = blake3::Hasher::new();
        let mut hash_at = |offset: u64, amount: usize| -> Option<()> {
            if !(self.live)() {
                return None;
            }
            let buf = &mut self.buffer[..amount];
            file.read_exact_at(buf, offset).ok()?;
            hasher.update(buf);
            self.meter.read.fetch_add(amount as u64, Ordering::Relaxed);
            Some(())
        };
        if expected.is_none() && size > 3 * SAMPLE {
            for at in [0, (size - SAMPLE) / 2, size - SAMPLE] {
                hash_at(at, SAMPLE as usize)?;
            }
        } else {
            let mut at = 0;
            while at < size {
                let n = (size - at).min(CHUNK as u64);
                hash_at(at, n as usize)?;
                at += n;
            }
        }
        let end = file.metadata().ok()?;
        if end.len() != size || end.nlink() != 1 || crate::files::stamp(&end) != key.stamp {
            return None;
        }
        Some(Probe {
            id,
            key,
            hash: *hasher.finalize().as_bytes(),
        })
    }
    fn collect(&self, equal: &[Probe], size: u64, result: &mut Matches) -> Result<()> {
        let mut ids = Vec::with_capacity(equal.len());
        for p in equal {
            ensure!((self.live)(), "Cancelled");
            if self.pin(p.id, size).is_some_and(|(_, key)| p.key == key) {
                ids.push(p.id);
            } else {
                result.skipped += 1;
            }
        }
        if ids.len() > 1 {
            ids.sort_unstable();
            result.groups.push(Group { size, ids });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scan(path: &Path) -> Result<Catalog> {
        Catalog::scan(path, &AtomicUsize::default(), || true)
    }
    #[test]
    fn duplicate_samples_alone_cannot_match_and_links_do_not_inflate_size() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let n = 256 << 10;
        let mut data = vec![35u8; n];
        fs::create_dir(dir.join("nested"))?;
        for name in ["one", "nested/two", "linked"] {
            fs::write(dir.join(name), &data)?;
        }
        fs::hard_link(dir.join("linked"), dir.join("other-link"))?;
        data[n / 4] = 47;
        fs::write(dir.join("three"), &data)?;
        data[12] = 0;
        fs::write(dir.join("four"), &data)?;
        for f in ["a.txt", "b.txt", "c.txt"] {
            fs::write(dir.join(f), b"eight888")?;
        }
        fs::write(dir.join("different_size"), b"unique")?;
        let c = scan(dir)?;
        let root = Catalog::open_root(dir)?;
        let small = c.candidates(
            &Query {
                text: "ext:txt".into(),
                ..Default::default()
            },
            1,
            || true,
        )?;
        assert_eq!(small.len(), 3);
        assert_eq!(small.bytes, 24);
        let large = c.candidates(&Query::default(), 1024, || true)?;
        assert_eq!(large.len(), 4);
        assert!(
            c.compare_in(&root, large, &Meter::default(), || false)
                .is_err()
        );
        let all = c.candidates(&Query::default(), 1, || true)?;
        let report = c.compare_in(&root, all, &Meter::default(), || true)?;
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.groups[0].extra(), n as u64);
        assert_eq!(report.groups[1].extra(), 16);
        let q = Query {
            text: "path:nested".into(),
            files_only: true,
            recursive: true,
            sort: Sort::Largest,
            ..Default::default()
        };
        let group = report.visible(&c, &q, || true);
        assert_eq!(group.extra, n as u64);
        assert_eq!(group.groups, vec![0..2]);
        assert_eq!(group.ids, report.groups[0].ids);
        let paths = report.groups[0]
            .ids
            .iter()
            .map(|&id| c.path(id as usize))
            .collect::<HashSet<_>>();
        assert_eq!(
            paths,
            HashSet::from([dir.join("one"), dir.join("nested/two")])
        );
        // One distinct large file was rejected after sampling, and the
        // three small identical files were each read exactly once.
        assert_eq!(report.read, 4 * 3 * SAMPLE + 3 * n as u64 + 24);
        assert_eq!(report.skipped, 0);
        Ok(())
    }
    #[test]
    fn duplicate_comparison_rechecks_kind_length_and_path_identity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        for f in ["original", "replaced", "symbolic", "pipe", "gone"] {
            fs::write(dir.join(f), b"content")?;
        }
        let c = scan(dir)?;
        let root = Catalog::open_root(dir)?;
        let plan = c.candidates(&Query::default(), 1, || true)?;
        fs::write(dir.join("replaced"), b"larger than before")?;
        for f in ["pipe", "symbolic", "gone"] {
            fs::remove_file(dir.join(f))?
        }
        std::os::unix::fs::symlink("original", dir.join("symbolic"))?;
        rfs::mknodat(&root, "pipe", FileType::Fifo, Mode::RUSR, 0)?;
        let report = c.compare_in(&root, plan, &Meter::default(), || true)?;
        assert!(report.groups.is_empty());
        assert_eq!(report.skipped, 4);
        assert_eq!(report.read, 7);
        Ok(())
    }
}
