use super::*;

const DIR: u8 = 0x80;
const EXTRA: u8 = 0x40;
const LINKS: u8 = 0x20;
fn take<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut buf = [0; N];
    input.read_exact(&mut buf)?;
    Ok(buf)
}

// This cache is opt-in, private to the user and versioned independently of
// settings. Paths are untrusted even on readback. Never use them for writes.
fn cache() -> PathBuf {
    xdg("XDG_CACHE_HOME", ".cache").join("home-index.v2.zst")
}
pub(super) fn available() -> bool {
    home() != Path::new("/") && crate::prefetch::local_destination(&cache())
}
pub(super) fn enabled() -> bool {
    fs::read(config())
        .ok()
        .and_then(|v| serde_json::from_slice::<crate::files::Settings>(&v).ok())
        .is_some_and(|s| s.index_home)
}
fn remove_old() {
    let _ = fs::remove_file(cache().with_file_name("home-index.v1.zst"));
}
pub fn forget() {
    if !crate::prefetch::local_destination(cache().parent().unwrap()) {
        return;
    }
    let _ = fs::remove_file(cache());
    remove_old();
}
pub fn age() -> Option<Duration> {
    if !available() {
        return None;
    }
    let meta = fs::symlink_metadata(cache()).ok()?;
    meta.is_file().then_some(())?;
    meta.modified().ok()?.elapsed().ok()
}
impl Catalog {
    pub fn save(&self) -> Result<()> {
        if self.root != home() || !enabled() {
            return Ok(());
        }
        ensure!(available(), "Choose a local SSD for the cache");
        let path = cache();
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        self.write(file.as_file_mut())?;
        if enabled() {
            file.persist(&path)?;
            remove_old();
            if !enabled() {
                forget()
            }
        }
        Ok(())
    }
    pub(super) fn write(&self, out: impl Write) -> Result<()> {
        let mut stream = zstd::stream::Encoder::new(out, 2)?;
        stream.include_checksum(true)?;
        let mut w = std::io::BufWriter::new(&mut stream);
        w.write_all(b"NFM2")?;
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
    pub fn load() -> Result<Self> {
        ensure!(available());
        let fd = rfs::openat2(
            rfs::CWD,
            cache(),
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?;
        let file = fs::File::from(fd);
        ensure!(file.metadata()?.is_file());
        Self::read(file, &home())
    }
    pub(super) fn read(input: impl Read, root: &Path) -> Result<Self> {
        let mut stream = zstd::stream::Decoder::new(input)?;
        stream.window_log_max(25)?;
        let mut r = std::io::BufReader::new(stream);
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        ensure!(&magic == b"NFM2");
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
            rows.push(row);
            start += length;
        }
        ensure!(start == bytes);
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
        large.shrink_to_fit();
        Ok(Self {
            rows,
            names,
            large,
            root: root.to_owned(),
            skipped,
            truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
