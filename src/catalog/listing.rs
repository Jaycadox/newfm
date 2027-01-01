//! Optional, independently compressed pages for directory views. A list of
//! names alone can't reproduce the order of a Modified sort or tell a
//! regular file from a socket. Capture that information during the stat we
//! already do for disk usage. No second crawl and no permanent enlargement
//! of the hot search record.
use super::*;
use std::{
    os::unix::fs::FileExt,
    time::{SystemTime, UNIX_EPOCH},
};

const PAGE: usize = 512;
const RAW: usize = PAGE * size_of::<Attr>();
const TAG: &[u8; 8] = b"NFMdir01";
// A skippable Zstandard frame after the existing checkpoint keeps older
// clients compatible. The main stream remains independently decodable.
const SKIP: u32 = 0x184d2a59;

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Attr {
    stamp: i64,
    modified: i64,
    inode: u64,
    mode: u32,
    length: u32,
    children: u32,
    device: u32,
}
impl Attr {
    pub fn from_stat(meta: &rfs::Stat, children: u32) -> Self {
        let stamp = |s: i64, ns: i64| s.wrapping_mul(1_000_000_000).wrapping_add(ns);
        let dir = FileType::from_raw_mode(meta.st_mode) == FileType::Directory;
        Self {
            stamp: stamp(meta.st_ctime as i64, meta.st_ctime_nsec as i64),
            modified: stamp(meta.st_mtime as i64, meta.st_mtime_nsec as i64),
            mode: meta.st_mode as u32,
            children,
            length: if dir {
                u32::try_from(meta.st_size).unwrap_or(u32::MAX)
            } else {
                0
            },
            inode: if dir { meta.st_ino as u64 } else { 0 },
            device: if dir { meta.st_dev as u32 } else { 0 },
        }
    }
    fn time(self) -> Option<SystemTime> {
        let diff = Duration::from_nanos(self.modified.unsigned_abs());
        if self.modified < 0 {
            UNIX_EPOCH.checked_sub(diff)
        } else {
            UNIX_EPOCH.checked_add(diff)
        }
    }
    fn unchanged(self, stat: &rfs::Stat) -> bool {
        let current = Self::from_stat(stat, 0);
        self.mode == current.mode
            && self.inode == current.inode
            && self.device == current.device
            && self.stamp == current.stamp
            && self.modified == current.modified
    }
}

#[derive(Default)]
enum Page {
    #[default]
    Missing,
    Building(Box<[Attr]>, usize),
    Packed(Vec<u8>),
    Saved(u64, u32),
}
impl Page {
    fn pack(&mut self) {
        if let Self::Building(rows, _) = self {
            let packed = zstd::bulk::Compressor::new(1).and_then(|mut encoder| {
                encoder.set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(true))?;
                encoder.compress(bytemuck::cast_slice(rows))
            });
            *self = packed
                .map(|mut v| {
                    // zstd reserves its worst case. Do not keep that capacity
                    // for thousands of small pages with repeated timestamps.
                    v.shrink_to_fit();
                    Self::Packed(v)
                })
                .unwrap_or_default()
        }
    }
}
#[derive(Default)]
pub(super) struct Details {
    pages: Vec<Page>,
    file: Option<fs::File>,
    bytes: usize,
}
impl Details {
    pub fn set(&mut self, id: usize, attr: Attr) {
        let n = id / PAGE;
        if self.pages.len() <= n {
            self.pages.resize_with(n + 1, Page::default)
        }
        let page = &mut self.pages[n];
        if matches!(page, Page::Missing) {
            *page = Page::Building(vec![Attr::default(); PAGE].into_boxed_slice(), 0)
        }
        if let Page::Building(rows, count) = page {
            rows[id % PAGE] = attr;
            *count += 1;
            if *count == PAGE {
                page.pack()
            }
        }
    }
    pub fn finish(&mut self) {
        self.bytes = 0;
        for page in &mut self.pages {
            page.pack();
            if let Page::Packed(v) = page {
                self.bytes += v.capacity();
            }
        }
    }
    pub fn memory(&self) -> usize {
        self.pages.capacity() * size_of::<Page>() + self.bytes
    }
    pub fn append(&self, file: &mut fs::File, count: usize) -> Result<()> {
        if self.pages.len() != count.div_ceil(PAGE) || self.pages.is_empty() {
            return Ok(());
        }
        let mut sizes = Vec::with_capacity(self.pages.len() * 4);
        let mut length = 16 + self.pages.len() as u64 * 4;
        for p in &self.pages {
            let Page::Packed(bytes) = p else {
                return Ok(());
            };
            sizes.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            length += bytes.len() as u64;
        }
        let Ok(len) = u32::try_from(length) else {
            return Ok(());
        };
        let mut output = std::io::BufWriter::new(file);
        output.write_all(&SKIP.to_le_bytes())?;
        output.write_all(&len.to_le_bytes())?;
        for p in &self.pages {
            if let Page::Packed(bytes) = p {
                output.write_all(bytes)?;
            }
        }
        output.write_all(&sizes)?;
        output.write_all(&(count as u32).to_le_bytes())?;
        output.write_all(&len.to_le_bytes())?;
        output.write_all(TAG)?;
        output.flush()?;
        Ok(())
    }
    pub fn load(file: &fs::File) -> Result<(Self, u64, usize)> {
        let end = file.metadata()?.len();
        ensure!(end >= 25);
        let mut footer = [0; 16];
        file.read_exact_at(&mut footer, end - 16)?;
        ensure!(&footer[8..] == TAG);
        let count = u32::from_le_bytes(footer[..4].try_into()?) as usize;
        let len = u32::from_le_bytes(footer[4..8].try_into()?);
        let n = count.div_ceil(PAGE);
        ensure!(
            count > 0
                && count <= MAX_ROWS
                && u64::from(len) + 8 < end
                && len as usize >= n * 4 + 16
        );
        let first = end - u64::from(len) - 8;
        let mut head = [0; 8];
        file.read_exact_at(&mut head, first)?;
        ensure!(head[..4] == SKIP.to_le_bytes() && head[4..] == len.to_le_bytes());
        let mut sizes = vec![0; n * 4];
        let stop = end - 16 - sizes.len() as u64;
        file.read_exact_at(&mut sizes, stop)?;
        let mut offset = first + 8;
        let mut pages = Vec::with_capacity(n);
        for bytes in sizes.chunks_exact(4) {
            let size = u32::from_le_bytes(bytes.try_into()?);
            ensure!(size > 0 && size as usize <= RAW + 512);
            pages.push(Page::Saved(offset, size));
            offset += u64::from(size);
        }
        ensure!(offset == stop);
        Ok((
            Self {
                pages,
                file: Some(file.try_clone()?),
                bytes: 0,
            },
            first,
            count,
        ))
    }
}
#[derive(Default)]
pub(super) struct Reader {
    current: Option<(usize, usize)>,
    rows: Vec<Attr>,
    packed: Vec<u8>,
}
impl Reader {
    pub fn get(&mut self, data: &Details, id: usize) -> Option<Attr> {
        let key = (std::ptr::from_ref(data) as usize, id / PAGE);
        if self.current != Some(key) {
            self.current = None;
            let bytes = match data.pages.get(id / PAGE)? {
                Page::Building(rows, _) => return Some(rows[id % PAGE]),
                Page::Missing => return None,
                Page::Packed(bytes) => bytes.as_slice(),
                &Page::Saved(offset, len) => {
                    self.packed.resize(len as usize, 0);
                    data.file
                        .as_ref()?
                        .read_exact_at(&mut self.packed, offset)
                        .ok()?;
                    self.packed.as_slice()
                }
            };
            self.rows.resize(PAGE, Attr::default());
            let mut decoder = zstd::bulk::Decompressor::new().ok()?;
            decoder
                .set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(16))
                .ok()?;
            if decoder
                .decompress_to_buffer(bytes, bytemuck::cast_slice_mut::<_, u8>(&mut self.rows))
                .ok()?
                != RAW
            {
                return None;
            }
            self.current = Some(key);
        }
        Some(self.rows[id % PAGE])
    }
    fn read(&mut self, index: &Catalog, id: usize) -> Option<Attr> {
        let (source, local, _) = index.run(id);
        self.get(&source.details, local)
    }
}
impl Catalog {
    // Only serve complete, readable, local directories. A missing mount,
    // dropped event, skipped child, symlink, special file or old v3 cache
    // falls back to the ordinary directory reader.
    pub fn listing<T>(
        &self,
        path: &Path,
        limit: usize,
        live: impl Fn() -> bool,
        mut build: impl FnMut(&OsStr, bool, u32, u64, Option<SystemTime>, i64) -> T,
    ) -> Option<Vec<T>> {
        if !live() || !self.volumes.is_empty() {
            return None;
        }
        let id = self.locate(path)?;
        if !self.record(id).dir() {
            return None;
        }
        let mut reader = Reader::default();
        let attr = reader.read(self, id)?;
        if attr.children as usize > limit || attr.children == u32::MAX || attr.mode == 0 {
            return None;
        }
        let root = Self::open_root(&self.root).ok()?;
        let relative = path.strip_prefix(&self.root).ok()?;
        let fd = if relative.as_os_str().is_empty() {
            root
        } else {
            self.mounts
                .open(
                    &root,
                    relative,
                    OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
                )
                .ok()?
        };
        // A mount crossing can return an O_PATH descriptor. Require the
        // same read permission as an ordinary directory enumeration.
        let fd = rfs::openat(
            &fd,
            ".",
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        if !attr.unchanged(&rfs::fstat(&fd).ok()?) {
            return None;
        }
        let mut at = id + 1;
        let end = self.record(id).end();
        let mut output = Vec::with_capacity((attr.children as usize).min(4096));
        while at < end {
            if output.len() % 128 == 0 && !live() {
                return None;
            }
            let stat = reader.read(self, at)?;
            let dir = self.record(at).dir();
            if !matches!(
                (FileType::from_raw_mode(stat.mode as _), dir),
                (FileType::Directory, true) | (FileType::RegularFile, false)
            ) {
                return None;
            }
            let name = self.name(at);
            let size = if dir {
                stat.length as u64
            } else {
                self.bytes(at, false)
            };
            output.push(build(name, dir, stat.mode, size, stat.time(), stat.stamp));
            at = self.after(at);
        }
        if output.len() != attr.children as usize || !attr.unchanged(&rfs::fstat(&fd).ok()?) {
            return None;
        }
        if std::env::var_os("NEWFM_TIMING").is_some() {
            eprintln!("NewFM indexed listing rows={}", output.len())
        }
        Some(output)
    }
    pub fn entries(
        &self,
        path: &Path,
        limit: usize,
        live: impl Fn() -> bool,
    ) -> Option<Vec<crate::Entry>> {
        let mut entries = self.listing(
            path,
            limit,
            live,
            |name, dir, mode, size, modified, stamp| {
                let mut e = crate::Entry::draft(path, &name.to_string_lossy(), dir);
                if name.to_str().is_none() {
                    e.path = path.join(name);
                }
                e.mode = mode;
                e.regular = !dir;
                e.size = size;
                e.modified = modified;
                e.stamp = stamp;
                e
            },
        )?;
        entries.retain(|e| !crate::transfer::staging(&e.path));
        Some(entries)
    }
}

impl Catalog {
    pub fn validate_listing(
        &self,
        path: &Path,
        data: &[crate::Entry],
        live: impl Fn() -> bool,
    ) -> bool {
        use std::os::unix::fs::MetadataExt;
        let Some(parent) = self.locate(path) else {
            return false;
        };
        let Some(attr) = Reader::default().read(self, parent) else {
            return false;
        };
        for (n, e) in data.iter().enumerate() {
            if n % 128 == 0 && !live() {
                return false;
            }
            let Ok(current) = e.path.symlink_metadata() else {
                return false;
            };
            if crate::files::stamp(&current) != e.stamp
                || current.mode() != e.mode
                || current.len() != e.size
                || current.modified().ok() != e.modified
            {
                return false;
            }
        }
        live()
            && Self::open_root(path)
                .and_then(|fd| Ok(rfs::fstat(&fd)?))
                .is_ok_and(|m| attr.unchanged(&m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Seek, SeekFrom},
        os::unix::fs::{PermissionsExt, symlink},
        sync::Arc,
    };
    #[test]
    fn optional_directory_pages_survive_updates_and_old_readers() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let folder = dir.join("folder");
        fs::create_dir(&folder)?;
        for i in 0..1300 {
            fs::write(folder.join(format!("a-{i}.txt")), i.to_string())?;
        }
        let binary = folder.join("application");
        fs::write(&binary, "example")?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
        let index = Catalog::scan_with(dir, &AtomicUsize::default(), || true, 3)?;
        let mut f = tempfile::tempfile()?;
        index.write(&mut f)?;
        let size = f.metadata()?.len();
        index.details.append(&mut f, index.len())?;
        f.seek(SeekFrom::Start(0))?;
        // Simulate a v3 decoder that knows nothing about the extra section.
        let mut decoded = Catalog::read(&f, dir)?;
        assert_eq!(decoded.len(), index.len());
        assert!(decoded.entries(&folder, 1500, || true).is_none());
        let (data, first, count) = Details::load(&f)?;
        assert_eq!((first, count), (size, index.len()));
        decoded.details = data;
        let index = Arc::new(decoded);
        let entries = index
            .entries(&folder, 1500, || true)
            .expect("complete folder");
        assert_eq!(entries.len(), 1301);
        assert!(index.validate_listing(&folder, &entries, || true));
        assert!(index.entries(&folder, 1024, || true).is_none());
        assert!(index.entries(&folder, 1500, || false).is_none());
        let exec = entries.iter().find(|e| e.path == binary).unwrap();
        assert_eq!(exec.mode & 0o777, 0o755);
        fs::write(&binary, b"new data in same directory")?;
        assert!(!index.validate_listing(&folder, &entries, || true));
        let mut changed = changes::Changes::default();
        changed.mark(Path::new("folder/application"), false);
        for refreshed in [
            index.edit(&changed, &|| true)?,
            index.patch(&changed, &|| true)?,
        ] {
            let result = refreshed.entries(&folder, 1500, || true).unwrap();
            assert!(refreshed.validate_listing(&folder, &result, || true));
        }
        fs::write(folder.join("added"), "x")?;
        assert!(index.entries(&folder, 1500, || true).is_none());
        // Damage one page. The main index is still independently usable.
        f.write_all_at(&[0; 6], first + 8)?;
        assert!(index.entries(dir, 12, || true).is_none());
        f.seek(SeekFrom::Start(0))?;
        assert_eq!(Catalog::read(f, dir)?.len(), index.len());
        Ok(())
    }
    #[test]
    fn drive_or_link_boundaries_cannot_be_replayed_as_regular_folders() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("child");
        fs::create_dir(&folder)?;
        symlink("child", dir.path().join("alias"))?;
        let c = Catalog::scan(dir.path(), &AtomicUsize::default(), || true)?;
        assert!(c.entries(dir.path(), 8, || true).is_none());
        assert!(c.entries(&dir.path().join("alias"), 8, || true).is_none());
        assert!(c.entries(&folder, 8, || true).is_some());
        fs::rename(&folder, dir.path().join("previous"))?;
        symlink("previous", folder.clone())?;
        assert!(c.entries(&folder, 8, || true).is_none());
        Ok(())
    }
    #[test]
    #[ignore = "large local listing timing sample"]
    fn listing_cost() -> Result<()> {
        let dir = tempfile::tempdir_in(".")?;
        let root = fs::canonicalize(dir.path())?;
        for i in 0..20_000 {
            fs::File::create(root.join(format!("Sample photograph {i}.jpg")))?;
        }
        let table = Catalog::scan_with(&root, &AtomicUsize::default(), || true, 3)?;
        for indexed in [false, true] {
            let mut times = Vec::new();
            for _ in 0..11 {
                let start = Instant::now();
                let entries = if indexed {
                    Arc::new(table.entries(&root, 25_000, || true).unwrap())
                } else {
                    crate::files::scan(&root, || true, |_| {})?
                };
                assert_eq!(entries.len(), 20_000);
                times.push(start.elapsed());
            }
            times.sort_unstable();
            eprintln!(
                "Listing 20,000 files indexed={indexed} median={:?} metadata={} bytes",
                times[5],
                table.details.memory()
            );
        }
        Ok(())
    }
}
