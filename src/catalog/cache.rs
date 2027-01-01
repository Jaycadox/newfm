use super::*;
mod progress;
mod retention;
pub use progress::{ScanProgress, scan_progress};
pub use retention::{Generation, forget, size};
use std::{
    os::unix::fs::{DirBuilderExt, FileExt, MetadataExt},
    time::SystemTime,
};

const DIR: u8 = 0x80;
const EXTRA: u8 = 0x40;
const LINKS: u8 = 0x20;
fn take<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut buf = [0; N];
    input.read_exact(&mut buf)?;
    Ok(buf)
}

// Keep private catalog traffic out of the indexed tree. The compressed
// snapshot is the checkpoint. A small file lock serializes cold starts
// across browsers, windows and the login service.
pub(super) const FOLDER: &str = "catalog";
pub(super) fn directory() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache").join(FOLDER)
}
pub(super) fn cache() -> PathBuf {
    directory().join("system-index.v3.zst")
}
pub(super) fn available() -> bool {
    home() != Path::new("/") && crate::prefetch::local_destination(&directory())
}
pub(super) fn enabled() -> bool {
    match fs::read(config()) {
        Ok(v) => serde_json::from_slice::<crate::files::Settings>(&v).is_ok_and(|s| s.system_index),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}
fn remove_old() {
    let old = xdg("XDG_CACHE_HOME", ".cache");
    for p in ["home-index.v1.zst", "home-index.v2.zst"] {
        let _ = fs::remove_file(old.join(p));
    }
}
fn fresh_since(meta: &fs::Metadata) -> Option<SystemTime> {
    let since = meta.modified().ok()?;
    (meta.is_file()
        && meta.mode() & 0o077 == 0
        && meta.uid() == rustix::process::geteuid().as_raw()
        && meta.nlink() == 1
        && since <= SystemTime::now())
    .then_some(since)
}
pub(super) fn private(name: &str, flags: OFlags) -> Result<fs::File> {
    let dir = directory();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let metadata = fs::symlink_metadata(&dir)?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == rustix::process::geteuid().as_raw()
            && metadata.mode() & 0o022 == 0,
        "Unsafe index directory"
    );
    let fd = rfs::openat2(
        rfs::CWD,
        dir.join(name),
        flags | OFlags::CLOEXEC | OFlags::NONBLOCK,
        if flags.contains(OFlags::CREATE) {
            Mode::RUSR | Mode::WUSR
        } else {
            Mode::empty()
        },
        ResolveFlags::NO_SYMLINKS,
    )?;
    let file = fs::File::from(fd);
    ensure!(
        fresh_since(&file.metadata()?).is_some(),
        "Unsafe index file"
    );
    Ok(file)
}

pub struct Acquired {
    pub index: std::sync::Arc<Catalog>,
    pub since: SystemTime,
    pub cached: bool,
    pub writer: Option<fs::File>,
}
impl Acquired {
    fn cached() -> Result<Self> {
        let (c, since) = Catalog::load()?;
        Ok(Self {
            index: std::sync::Arc::new(c),
            since,
            cached: true,
            writer: None,
        })
    }
}
impl Catalog {
    pub fn acquire(
        root: &Path,
        progress: &AtomicUsize,
        generation: Option<Generation>,
        refresh: bool,
        live: impl Fn() -> bool,
    ) -> Result<Acquired> {
        // Never let a fixture/test process walk a parent of its declared scope.
        ensure!(root.starts_with(system_root()), "Outside the search root");
        let mut writer = None;
        if let Some(epoch) = generation
            && root == system_root()
            && epoch.current()
        {
            let mut waited = false;
            if !refresh && let Ok(hit) = Acquired::cached() {
                return Ok(hit);
            }
            if let Ok(lock) = private("building", OFlags::RDWR | OFlags::CREATE) {
                loop {
                    match lock.try_lock() {
                        Ok(()) => break,
                        Err(fs::TryLockError::WouldBlock) => {
                            ensure!(live(), "Stopped");
                            let mut n = [0; 8];
                            if lock.read_exact_at(&mut n, 0).is_ok() {
                                progress.store(u64::from_le_bytes(n) as _, Ordering::Relaxed);
                            }
                            waited = true;
                            std::thread::sleep(Duration::from_millis(90));
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                if (waited || !refresh)
                    && cache().is_file()
                    && let Ok(hit) = Acquired::cached()
                {
                    return Ok(hit);
                }
                let _ = lock.write_all_at(&[0; 8], 0);
                writer = Some(lock);
            }
        }
        let started = Instant::now();
        let total = writer.as_ref().map_or(0, |_| progress::expected(root));
        let publish = |items, saving| {
            if let Some(lock) = &writer {
                ScanProgress {
                    items,
                    total,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    saving,
                }
                .write(lock);
            }
        };
        publish(0, false);
        let last = std::cell::Cell::new(Instant::now());
        let since = SystemTime::now();
        let c = Self::scan(root, progress, || {
            if writer.is_some() && last.get().elapsed() > Duration::from_millis(300) {
                last.set(Instant::now());
                publish(
                    (progress.load(Ordering::Relaxed) as u64).saturating_sub(1),
                    false,
                );
            }
            live()
        })?;
        progress.store(c.len() - 1, Ordering::Relaxed);
        publish((c.len() - 1) as u64, true);
        Ok(Acquired {
            index: std::sync::Arc::new(c),
            since,
            cached: false,
            writer,
        })
    }

    pub fn save(&self, started: SystemTime, generation: Generation) -> Result<bool> {
        if self.root != system_root() || !generation.current() {
            return Ok(false);
        }
        ensure!(available(), "Choose a local SSD for the cache");
        let path = cache();
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        self.write(file.as_file_mut())?;
        self.details.append(file.as_file_mut(), self.rows.len())?;
        // Watchers need to reconcile changes *during* a long scan, so the
        // file timestamp represents when enumeration began, not publication.
        file.as_file().set_modified(started)?;
        let Some(_guard) = generation.guard()? else {
            return Ok(false);
        };
        // A slower scan from the background service may finish last.
        if fs::symlink_metadata(&path)
            .ok()
            .and_then(|m| fresh_since(&m))
            .is_some_and(|current| current > started)
        {
            return Ok(false);
        }
        file.persist(&path)?;
        remove_old();
        Ok(true)
    }
    pub(super) fn write(&self, out: impl Write) -> Result<()> {
        ensure!(self.overlay.is_none());
        let mut stream = zstd::stream::Encoder::new(out, 2)?;
        stream.include_checksum(true)?;
        let mut w = std::io::BufWriter::new(&mut stream);
        w.write_all(b"NFM3")?;
        for n in [
            self.rows.len(),
            self.names.len(),
            self.skipped,
            0,
            self.root.as_os_str().len(),
        ] {
            w.write_all(&(n as u32).to_le_bytes())?
        }
        w.write_all(self.root.as_os_str().as_bytes())?;
        // Parent and start are implied by preorder, filename lengths and
        // directory spans. The usual file needs just 2 bytes + its significant
        // size bytes. Atypical block counts and sparse files round-trip exactly.
        for (i, r) in self.rows.iter().enumerate() {
            let length = self.name(i).len();
            ensure!(length <= 4096);
            let (size, disk) = self.sizes(i);
            let n = 8 - size.leading_zeros() as u8 / 8;
            let explicit = size.checked_next_multiple_of(4096) != Some(disk);
            let flags = n
                | if r.linked() { LINKS } else { 0 }
                | if explicit { EXTRA } else { 0 }
                | if r.dir() { DIR } else { 0 };
            w.write_all(&[length.min(255) as u8, flags])?;
            if length >= 255 {
                w.write_all(&(length as u16).to_le_bytes())?
            }
            w.write_all(&size.to_le_bytes()[..n as usize])?;
            if explicit {
                w.write_all(&disk.to_le_bytes())?
            }
            if r.dir() {
                w.write_all(&r.extent.to_le_bytes())?
            }
        }
        w.write_all(&self.names)?;
        w.flush()?;
        drop(w);
        stream.finish()?;
        Ok(())
    }
    pub fn load() -> Result<(Self, SystemTime)> {
        ensure!(available());
        let fd = rfs::openat2(
            rfs::CWD,
            cache(),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?;
        let file = fs::File::from(fd);
        let since = fresh_since(&file.metadata()?).context("Invalid search index")?;
        let extra = listing::Details::load(&file).ok();
        let mut c = if let Ok(c) = sharing::receive(&system_root(), since) {
            if std::env::var_os("NEWFM_TIMING").is_some() {
                eprintln!("NewFM attached shared index ({} entries)", c.rows.len() - 1);
            }
            c
        } else {
            let main = extra.as_ref().map_or(u64::MAX, |(_, size, _)| *size);
            Self::read(file.take(main), &system_root())?
        };
        if let Some((details, _, count)) = extra
            && c.rows.len() == count
        {
            c.details = details;
        }
        Ok((c, since))
    }
    pub(super) fn read(input: impl Read, root: &Path) -> Result<Self> {
        let mut stream = zstd::stream::Decoder::new(input)?;
        stream.window_log_max(25)?;
        let mut r = std::io::BufReader::new(stream);
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        ensure!(&magic == b"NFM3");
        let mut u = || -> Result<usize> {
            let mut a = [0; 4];
            r.read_exact(&mut a)?;
            Ok(u32::from_le_bytes(a) as usize)
        };
        let (count, bytes, skipped, truncated, path_len) = (u()?, u()?, u()?, u()? != 0, u()?);
        ensure!(
            count > 0
                && count <= MAX_ROWS
                && !truncated
                && bytes <= MAX_NAMES
                && path_len == root.as_os_str().len()
        );
        let mut path = vec![0; path_len];
        r.read_exact(&mut path)?;
        ensure!(path == root.as_os_str().as_bytes());
        let mut rows = Column::default();
        let mut large = Vec::new();
        let mut stack = vec![];
        let mut start = 0;
        for id in 0..count {
            let [length, flags] = take(&mut r)?;
            let length = if length == 255 {
                u16::from_le_bytes(take(&mut r)?) as usize
            } else {
                length as usize
            };
            ensure!(length <= 4096 && (id == 0) == (length == 0) && start + length <= bytes);
            let n = (flags & !(DIR | EXTRA | LINKS)) as usize;
            ensure!(n <= 8);
            let mut a = [0; 8];
            r.read_exact(&mut a[..n])?;
            let size = u64::from_le_bytes(a);
            let disk = if flags & EXTRA != 0 {
                u64::from_le_bytes(take(&mut r)?)
            } else {
                size.checked_next_multiple_of(4096)
                    .context("Invalid allocation size")?
            };
            let end = if flags & DIR != 0 {
                u32::from_le_bytes(take(&mut r)?)
            } else {
                0
            };
            while stack.last().is_some_and(|&(_, stop)| stop <= id) {
                stack.pop();
            }
            let (parent, limit) = stack.last().copied().unwrap_or((0, count));
            ensure!(id == 0 && end as usize == count || !stack.is_empty());
            if flags & DIR != 0 {
                ensure!(end as usize > id && end as usize <= limit && stack.len() <= DEPTH + 1);
                stack.push((id as u32, end as usize));
            }
            let mut row = Record {
                parent: parent
                    | if flags & LINKS != 0 { LINKED } else { 0 }
                    | if flags & DIR != 0 { DIRECTORY } else { 0 },
                start: start as u32,
                extent: end,
                ..Default::default()
            };
            row.store_size(size, disk, &mut large);
            rows.reserve(1)?;
            rows.push(row);
            start += length;
        }
        ensure!(start == bytes);
        rows.shrink_to_fit();
        let names = Column::read(&mut r, bytes)?;
        ensure!(r.read(&mut [0])? == 0);
        // Lengths, offsets and the empty root have already been validated.
        // Scan separators once using memchr's vector path, even for non-UTF-8.
        ensure!(
            memchr::memchr2(b'/', 0, &names).is_none(),
            "Invalid path component"
        );
        if count >= 64 * 1024
            && let Some(pool) = query::pool()
        {
            pool.install(|| index_names(&mut rows[1..], &names, bytes, true))?;
        } else {
            index_names(&mut rows[1..], &names, bytes, false)?;
        }
        large.shrink_to_fit();
        Ok(Self {
            rows,
            names,
            large,
            root: root.to_owned(),
            mounts: Mounts::detect(root),
            recents: Default::default(),
            overlay: None,
            volumes: vec![],
            postings: Default::default(),
            details: Default::default(),
            skipped,
        })
    }
}

// Walk backwards so each chunk needs only its end offset. Small snapshots
// run inline and never initialize the query pool.
fn index_names(rows: &mut [Record], names: &[u8], mut end: usize, parallel: bool) -> Result<()> {
    if parallel && rows.len() > 32 * 1024 {
        let (a, b) = rows.split_at_mut(rows.len() / 2);
        let mid = b[0].start as usize;
        let (left, right) = rayon::join(
            || index_names(a, names, mid, true),
            || index_names(b, names, end, true),
        );
        left?;
        return right;
    }
    for row in rows.iter_mut().rev() {
        let start = row.start as usize;
        let name = &names[start..end];
        ensure!(!matches!(name, b"." | b".."), "Invalid path component");
        row.mask = mask(name);
        end = start;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_checkpoints_do_not_expire_or_trigger_rebuilds() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::NamedTempFile::new()?;
        let file = temp.as_file();
        let now = SystemTime::now();
        file.set_modified(now - Duration::from_secs(6 * 3600))?;
        assert!(fresh_since(&file.metadata()?).is_some());
        file.set_modified(now - Duration::from_secs(60))?;
        assert!(fresh_since(&file.metadata()?).is_some());
        file.set_permissions(fs::Permissions::from_mode(0o644))?;
        assert!(fresh_since(&file.metadata()?).is_none());
        assert!(fresh_since(&tempfile::tempdir()?.path().metadata()?).is_none());
        Ok(())
    }
    #[test]
    fn validate_names_on_both_sides_of_parallel_boundaries() -> Result<()> {
        let mut c = Catalog {
            root: "/names".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        for i in 0..65_536 {
            let name = if i % 17 == 0 { b"\xffz" } else { b"xY" };
            c.push(0, name, 0, 0, false);
        }
        c.rows[0].extent = c.rows.len() as u32;
        let roundtrip = |c: &Catalog| -> Result<Catalog> {
            let mut encoded = vec![];
            c.write(&mut encoded)?;
            Catalog::read(&encoded[..], &c.root)
        };
        let decoded = roundtrip(&c)?;
        assert!(
            c.rows
                .iter()
                .zip(decoded.rows.iter())
                .all(|(x, y)| x.mask == y.mask)
        );
        for (i, invalid) in [
            (0, b".."),
            (32_767, b"\xff/"),
            (32_768, b".."),
            (65_535, b"\x00a"),
        ] {
            let part = 2 * i..2 * i + 2;
            c.names[part.clone()].copy_from_slice(invalid);
            assert!(roundtrip(&c).is_err());
            c.names[part].copy_from_slice(b"ok");
        }
        Ok(())
    }

    #[test]
    fn exact_sizes_invalid_spans_and_long_names() -> Result<()> {
        let mut c = Catalog {
            root: "/example".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 4096, true);
        let d = c.push(0, b"data", 0, 0, true);
        for (i, n) in [
            0,
            1,
            128,
            255,
            256,
            65535,
            1 << 24,
            u32::MAX as u64,
            1 << 36,
            u64::MAX,
        ]
        .into_iter()
        .enumerate()
        {
            c.push(
                d,
                &vec![b'x'; 255 + i],
                n,
                if i % 2 == 0 { 0 } else { u64::MAX },
                false,
            );
        }
        c.rows[d].extent = c.rows.len() as u32;
        c.rows[0].extent = c.rows[d].extent;
        let packed = |c: &Catalog| -> Result<Vec<u8>> {
            let mut out = vec![];
            c.write(&mut out)?;
            Ok(out)
        };
        let data = packed(&c)?;
        let decoded = Catalog::read(&data[..], &c.root)?;
        for i in 0..c.rows.len() {
            assert_eq!(decoded.sizes(i), c.sizes(i));
            assert_eq!(decoded.path(i), c.path(i));
        }
        c.rows[d].extent += 1;
        assert!(Catalog::read(&packed(&c)?[..], &c.root).is_err());
        c.rows[d].extent = d as u32;
        assert!(Catalog::read(&packed(&c)?[..], &c.root).is_err());
        Ok(())
    }
}
