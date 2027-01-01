//! Preview material is never extracted into a user's directory. A grid may
//! issue many concurrent requests. Share one directory per ZIP and one
//! bounded spool per small sequential archive, never one rescan per tile.
use super::*;
use std::{
    io::{Seek, SeekFrom},
    os::unix::fs::FileExt,
    sync::{LazyLock, Mutex, OnceLock},
    time::Instant,
};

const THUMB: u64 = 32 << 20;
const PREVIEW: u64 = 128 << 20;
const SPOOL: u64 = 24 << 20;
const ZIP_DIRECTORY: u64 = 8 << 20;
const ZIP_ENTRIES: usize = 32_768;
pub(super) const HOVER_ENTRIES: usize = 12_000;
const HOVER_BUDGET: Duration = Duration::from_millis(110);

// Only redirects for active private previews. A similar-looking filename
// supplied by an archive or an ordinary directory cannot redirect writes.
static PRIVATE: LazyLock<Mutex<HashMap<PathBuf, PathBuf>>> = LazyLock::new(Default::default);
pub fn private_cache(path: &Path) -> Option<PathBuf> {
    if !path
        .parent()?
        .file_name()?
        .as_encoded_bytes()
        .starts_with(b".newfm-preview-")
    {
        return None;
    }
    PRIVATE.lock().ok()?.get(path).cloned()
}

pub struct Preview {
    _dir: tempfile::TempDir,
    pub entry: Entry,
}
impl Drop for Preview {
    fn drop(&mut self) {
        if let Ok(mut entries) = PRIVATE.lock() {
            entries.remove(&self.entry.path);
        }
    }
}

#[derive(Default)]
pub(super) struct Readers {
    method: OnceLock<Method>,
    spool: OnceLock<Option<Spool>>,
    local: OnceLock<bool>,
}
type Spool = HashMap<PathBuf, Zeroizing<Vec<u8>>>;
enum Method {
    Zip(zip::ZipArchive<Offset>),
    Tar(File, HashMap<PathBuf, (u64, u64)>),
    Sequential,
}

// Cloning a ZipArchive shares its parsed directory. Give each worker an
// independent cursor. File::try_clone alone would share the seek position.
#[derive(Clone)]
struct Offset {
    file: Arc<File>,
    len: u64,
    pos: u64,
}
impl Read for Offset {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read_at(out, self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for Offset {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.pos = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        }
        .ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}
// The last ZIP record bounds work before a speculative parser allocates
// anything. Leave multi-volume, ZIP64 and self-extracting files to the full
// reader. Both readers validate member paths and sizes independently.
fn zip_directory(file: &File, len: u64) -> Option<usize> {
    let mut tail = vec![0u8; len.min(65535 + 22) as usize];
    let start = len - tail.len() as u64;
    file.read_exact_at(&mut tail, start).ok()?;
    let i = tail.windows(4).rposition(|v| v == b"PK\x05\x06")?;
    let e = tail.get(i..i + 22)?;
    let short = |p: usize| u16::from_le_bytes([e[p], e[p + 1]]) as usize;
    let long = |p: usize| u32::from_le_bytes(e[p..p + 4].try_into().unwrap()) as u64;
    let n = short(10);
    let size = long(12);
    if short(4) != 0
        || short(6) != 0
        || short(8) != n
        || n > ZIP_ENTRIES
        || size > ZIP_DIRECTORY
        || size < (46 * n) as u64
        || short(20) + i + 22 != tail.len()
        || long(16) + size + 22 + short(20) as u64 != len
    {
        return None;
    }
    if n > 0 {
        let mut sig = [0u8; 4];
        file.read_exact_at(&mut sig, long(16)).ok()?;
        if sig != *b"PK\x01\x02" {
            return None;
        }
    }
    Some(n)
}

fn tar_header(file: &File) -> bool {
    let mut magic = [0; 5];
    file.read_exact_at(&mut magic, 257).is_ok() && &magic == b"ustar"
}
fn open(path: &Path) -> std::io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

pub fn candidate(e: &Entry) -> bool {
    e.regular
        && !e.dir
        && !e.link
        && match e.ext.as_str() {
            "zip" | "cbz" | "epub" | "jar" | "whl" | "apk" => {
                e.size >= 22 && e.size <= u32::MAX as u64
            }
            "tar" | "cbt" => e.size <= 64 << 20,
            "7z" => e.size <= 64 << 20,
            _ => false,
        }
}
impl Index {
    pub fn speculate(e: &Entry, alive: impl Fn() -> bool) -> Option<Self> {
        if !candidate(e) || !alive() || !crate::prefetch::local(&e.path) {
            return None;
        }
        let ver = version(&e.path).ok()?;
        if ver.2 != e.stamp || ver.3 != e.size {
            return None;
        }
        let file = open(&e.path).ok()?;
        match e.ext.as_str() {
            "tar" | "cbt" if tar_header(&file) => {}
            "7z" if small_seven(&file, e.size) => {}
            _ if zip_directory(&file, e.size)? <= HOVER_ENTRIES => {}
            _ => return None,
        }
        if !alive() {
            return None;
        }
        let start = Instant::now();
        let allowed = || alive() && start.elapsed() < HOVER_BUDGET;
        let index = Self::build(
            e.path.clone(),
            None,
            Zeroizing::default(),
            &Progress::default(),
            Some(&allowed),
        )
        .ok()?;
        (index.version == ver && alive()).then_some(index)
    }
    pub fn reusable(&self) -> bool {
        !self.is_nested() && self.key.is_empty() && self.current().is_ok()
    }
    fn direct(&self) -> Option<Method> {
        if !self.key.is_empty() || self.members.len() > ZIP_ENTRIES {
            return None;
        }
        let file = open(self.backing()).ok()?;
        let len = self.version.3;
        if zip_directory(&file, len).is_some_and(|n| n == self.members.len()) {
            let archive = zip::ZipArchive::new(Offset {
                file: Arc::new(file),
                len,
                pos: 0,
            })
            .ok()?;
            return (archive.len() == self.members.len()).then_some(Method::Zip(archive));
        }
        if tar_header(&file) {
            let mut archive = tar::Archive::new(&file);
            let mut items = HashMap::new();
            for item in archive.entries_with_seek().ok()? {
                let item = item.ok()?;
                if !item.header().entry_type().is_file() {
                    continue;
                }
                let path = item.path().ok()?;
                let path = safe_path(path.to_str()?).ok()?;
                let (pos, size) = (item.raw_file_position(), item.size());
                if pos.checked_add(size)? > len || items.insert(path, (pos, size)).is_some() {
                    return None;
                }
            }
            return Some(Method::Tar(file, items));
        }
        None
    }
    fn spool(&self) -> Result<Spool> {
        ensure!(
            self.members.len() <= 4096 && self.version.3 <= SPOOL && self.size() <= SPOOL,
            "Archive needs sequential reading"
        );
        let mut items = Spool::new();
        let mut remaining = SPOOL;
        let started = Instant::now();
        visit(
            self.backing(),
            Format::detect(&self.root),
            &self.key,
            false,
            |m, r| {
                ensure!(
                    started.elapsed() < Duration::from_secs(3),
                    "Thumbnail scan took too long"
                );
                remaining = remaining
                    .checked_sub(m.size)
                    .context("Archive expanded beyond preview budget")?;
                if m.dir || m.special || m.size == 0 || items.len() >= 256 {
                    return Ok(true);
                }
                let Some(ext) = m.path.extension().and_then(|s| s.to_str()) else {
                    return Ok(true);
                };
                if crate::thumbs::format(&ext.to_ascii_lowercase()).is_none() {
                    return Ok(true);
                }
                let mut bytes = Zeroizing::new(Vec::with_capacity(m.size as usize));
                r.take(m.size + 1).read_to_end(&mut bytes)?;
                ensure!(m.size == bytes.len() as u64, "Incorrect member length");
                items.insert(m.path, bytes);
                Ok(true)
            },
        )?;
        self.current()?;
        Ok(items)
    }
}
fn small_seven(file: &File, len: u64) -> bool {
    let mut start = [0u8; 32];
    if file.read_exact_at(&mut start, 0).is_err() || start[..6] != *b"7z\xbc\xaf\x27\x1c" {
        return false;
    }
    let offset = u64::from_le_bytes(start[12..20].try_into().unwrap());
    let size = u64::from_le_bytes(start[20..28].try_into().unwrap());
    size <= 512 << 10 && offset.saturating_add(size).saturating_add(32) <= len
}

impl Index {
    // Back/forward history keeps directory names but never needs to pin
    // open files, parsed ZIP directories or decoded solid archive streams.
    pub fn release_readers(&self) -> Option<impl Send + 'static> {
        self.readers.lock().ok()?.take()
    }
    pub fn preview(&self, path: &Path, size: u64, tile: bool, p: &Progress) -> Result<Preview> {
        ensure!(
            size <= if tile { THUMB } else { PREVIEW },
            "Member is too large to preview"
        );
        let rel = path.strip_prefix(&self.root)?;
        let folder = self
            .folders
            .get(path.parent().context("Missing folder")?)
            .context("Unknown folder")?;
        let idx = folder
            .binary_search_by(|e| e.path.as_path().cmp(path))
            .ok()
            .context("No such archive member")?;
        let source = &folder[idx];
        ensure!(
            source.regular && source.size == size && !source.dir,
            "Not a regular archive member"
        );
        let readers = self
            .readers
            .lock()
            .unwrap()
            .get_or_insert_with(Arc::default)
            .clone();
        if tile {
            ensure!(
                *readers.local.get_or_init(|| self.is_nested()
                    || crate::prefetch::local_volume(self.backing())
                    || rustix::fs::statfs(self.backing())
                        .is_ok_and(|v| v.f_type == libc::TMPFS_MAGIC)),
                "Automatic previews need a fast local drive"
            );
        }
        p.check()?;
        self.current()?;
        let tmp = tempfile::Builder::new()
            .prefix(".newfm-preview-")
            .tempdir()?;
        let dst = tmp.path().join(path.file_name().context("Missing name")?);
        let mut out = File::options()
            .create_new(true)
            .write(true)
            .mode(0o400)
            .open(&dst)?;
        let method = readers
            .method
            .get_or_init(|| self.direct().unwrap_or(Method::Sequential));
        let mut copied = false;
        match method {
            Method::Zip(archive) => {
                let mut archive = archive.clone();
                if let Ok(mut src) = archive.by_name(rel.to_str().context("Invalid member name")?) {
                    ensure!(
                        src.size() == size && src.is_file() && safe_path(src.name())? == rel,
                        "Member changed"
                    );
                    copy(&mut src, size, p, &mut out)?;
                    copied = true;
                }
            }
            Method::Tar(input, items) => {
                if let Some(&(pos, n)) = items.get(rel) {
                    ensure!(n == size, "Member changed");
                    let mut src = Offset {
                        file: Arc::new(input.try_clone()?),
                        pos,
                        len: self.version.3,
                    }
                    .take(size);
                    copy(&mut src, size, p, &mut out)?;
                    copied = true;
                }
            }
            Method::Sequential => {}
        }
        if !copied {
            // A single bounded pass serves the grid for compressed TAR,
            // protected entries, small solid 7z and other sequential formats.
            if tile {
                readers.spool.get_or_init(|| self.spool().ok());
            }
            if let Some(bytes) = readers.spool.get().and_then(|v| v.as_ref()?.get(rel)) {
                ensure!(bytes.len() as u64 == size, "Member changed");
                out.write_all(bytes)?;
            } else {
                ensure!(!tile, "No inexpensive thumbnail available");
                let started = Instant::now();
                let mut skipped = 0u64;
                let seekable =
                    matches!(Format::detect(&self.root), Some(Format::Zip | Format::Tar));
                visit(
                    self.backing(),
                    Format::detect(&self.root),
                    &self.key,
                    false,
                    |m, r| {
                        p.check()?;
                        ensure!(
                            started.elapsed() < Duration::from_secs(8),
                            "Archive preview timed out"
                        );
                        if m.path != rel {
                            skipped = skipped.saturating_add(m.size);
                            ensure!(
                                seekable || skipped <= 512 << 20,
                                "Preview would decompress too much data"
                            );
                            return Ok(true);
                        }
                        ensure!(!m.dir && !m.special && m.size == size, "Member changed");
                        copy(r, size, p, &mut out)?;
                        copied = true;
                        Ok(false)
                    },
                )?;
                ensure!(copied, "Missing member");
            }
        }
        p.check()?;
        self.current()?;
        drop(out);
        let mut entry = Entry::read(dst);
        ensure!(entry.regular && entry.size == size, "Incomplete preview");
        entry.mode = 0;
        entry.modified = source.modified;
        let cache = tmp.path().join(if entry.name == "cache" {
            "derived"
        } else {
            "cache"
        });
        fs::create_dir(&cache)?;
        PRIVATE.lock().unwrap().insert(entry.path.clone(), cache);
        Ok(Preview { _dir: tmp, entry })
    }
}

fn copy(src: &mut dyn Read, len: u64, p: &Progress, out: &mut File) -> Result<()> {
    let mut remaining = len;
    let mut buf = [0u8; 64 << 10];
    while remaining > 0 {
        p.check()?;
        let end = remaining.min(buf.len() as u64) as usize;
        let n = src.read(&mut buf[..end])?;
        ensure!(n > 0, "Incomplete archive member");
        out.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    // Drive the decoder to EOF to check the ZIP CRC and exact size.
    ensure!(
        src.read(&mut [0])? == 0,
        "Member expanded past its declared size"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archives::Format::*;
    #[test]
    fn visible_members_use_direct_reads_or_one_bounded_pass() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let input = tmp.path().join("album");
        fs::create_dir(&input)?;
        fs::write(input.join("蓝.png"), [11; 12014])?;
        fs::write(input.join("red.png"), [22; 8101])?;
        let progress = Progress::default();
        for (i, (format, key)) in [
            (Zip, ""),
            (Tar, ""),
            (Gzip, ""),
            (Seven, ""),
            (Seven, "secret"),
            (Zip, "secret"),
        ]
        .into_iter()
        .enumerate()
        {
            let out = tmp.path().join(format!("set{i}.{}", format.suffix()));
            pack(
                std::slice::from_ref(&input),
                &out,
                format,
                key,
                None,
                &progress,
            )?;
            let index = Index::read(out.clone(), Zeroizing::new(key.into()), &progress)?;
            index
                .readers
                .lock()
                .unwrap()
                .get_or_insert_with(Arc::default)
                .local
                .set(true)
                .unwrap();
            std::thread::scope(|scope| {
                let mut tasks = vec![];
                for (name, n, value) in [("蓝.png", 12014, 11u8), ("red.png", 8101, 22u8)] {
                    let index = &index;
                    let path = out.join("album").join(name);
                    tasks.push(scope.spawn(move || -> Result<()> {
                        let file = index.preview(&path, n, true, &Progress::default())?;
                        let actual = file.entry.path.clone();
                        let cache = private_cache(&actual).unwrap();
                        assert!(cache.starts_with(actual.parent().unwrap()));
                        assert_eq!(fs::read(&actual)?, vec![value; n as usize]);
                        assert_eq!(actual.metadata()?.mode() & 0o777, 0o400);
                        drop(file);
                        assert!(!actual.exists() && !cache.exists());
                        assert!(private_cache(&actual).is_none());
                        Ok(())
                    }));
                }
                for job in tasks {
                    job.join().unwrap().with_context(|| format!("{format:?}"))?;
                }
                Ok::<_, anyhow::Error>(())
            })?;
            {
                let lock = index.readers.lock().unwrap();
                let r = lock.as_ref().unwrap();
                match (format, key) {
                    (Zip, "") => assert!(matches!(r.method.get(), Some(Method::Zip(_)))),
                    (Tar, "") => assert!(matches!(r.method.get(), Some(Method::Tar(..)))),
                    _ => assert_eq!(r.spool.get().unwrap().as_ref().unwrap().len(), 2),
                }
            }
            let path = out.join("album/red.png");
            assert!(index.release_readers().is_some());
            assert!(index.release_readers().is_none());
            let cancelled = Progress::default();
            cancelled.cancel();
            assert!(index.preview(&path, 8101, false, &cancelled).is_err());
            assert!(index.preview(&path, 8100, false, &progress).is_err());
            assert!(index.preview(&path, PREVIEW + 1, false, &progress).is_err());
            assert!(
                index
                    .preview(&out.join("../red.png"), 8101, false, &progress)
                    .is_err()
            );
            assert_eq!(
                fs::read(
                    index
                        .preview(&path, 8101, false, &progress)?
                        .entry
                        .path
                        .clone()
                )?,
                vec![22; 8101]
            );
            fs::write(&out, b"changed")?;
            assert!(index.preview(&path, 8101, false, &progress).is_err());
        }
        Ok(())
    }
    #[test]
    fn reject_incomplete_or_oversized_directory_before_hover() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        for n in [0, 1, 18, 21, 65536] {
            file.as_file().set_len(n)?;
            assert!(zip_directory(file.as_file(), n).is_none());
        }
        let mut record = [0u8; 22];
        record[..4].copy_from_slice(b"PK\x05\x06");
        record[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        file.as_file().write_all_at(&record, 0)?;
        assert!(zip_directory(file.as_file(), 22).is_none());
        Ok(())
    }
}
