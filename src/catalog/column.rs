//! Large builders grow in unlinked, private files. Linux can evict completed
//! pages under memory pressure even if the machine has no swap. No arbitrary
//! result limit, no extra copy of the whole table on every capacity doubling.
use super::*;
use bytemuck::Pod;
use memmap2::MmapMut;
use std::ops::{Deref, DerefMut};

const SLAB: usize = 8 * 1024 * 1024;
const SPILL: usize = 8 * SLAB;

pub struct Column<T: Pod> {
    heap: Vec<T>,
    pages: Option<Pages>,
}
struct Pages {
    file: fs::File,
    map: MmapMut,
    used: usize,
}
impl<T: Pod> Default for Column<T> {
    fn default() -> Self {
        Self {
            heap: Vec::new(),
            pages: None,
        }
    }
}

impl<T: Pod> Column<T> {
    #[inline]
    pub(super) fn capacity(&self) -> usize {
        self.pages
            .as_ref()
            .map_or_else(|| self.heap.capacity(), |p| p.map.len() / size_of::<T>())
    }
    // The caller holds the immutable catalog until all transfers complete.
    // Never send a writable file description to a client.
    pub(super) fn publish(&self, dir: &Path) -> Result<fs::File> {
        if let Some(pages) = &self.pages {
            return readonly(&pages.file);
        }
        let mut file = tempfile::tempfile_in(dir)?;
        file.write_all(bytemuck::cast_slice(&self.heap))?;
        readonly(&file)
    }
    // SAFETY: only for a private, immutable table published by our own
    // supervisor. Clients receive read-only descriptors and private mappings.
    pub(super) unsafe fn shared(file: fs::File, used: usize) -> Result<Self> {
        if used == 0 {
            return Ok(Self::default());
        }
        let bytes = used
            .checked_mul(size_of::<T>())
            .context("Invalid table length")?;
        ensure!(bytes as u64 <= file.metadata()?.len());
        let map = unsafe { memmap2::MmapOptions::new().len(bytes).map_copy(&file)? };
        Ok(Self {
            heap: Vec::new(),
            pages: Some(Pages { file, map, used }),
        })
    }
    pub(super) fn truncate(&mut self, n: usize) {
        if let Some(p) = &mut self.pages {
            p.used = p.used.min(n)
        } else {
            self.heap.truncate(n)
        }
    }
    pub(super) fn shrink_to_fit(&mut self) {
        self.heap.shrink_to_fit()
    }
    #[inline]
    pub(super) fn reserve(&mut self, add: usize) -> Result<()> {
        let len = self.len().checked_add(add).context("Index is too large")?;
        if len > self.capacity() {
            self.grow(len)?;
        }
        Ok(())
    }
    #[cold]
    fn grow(&mut self, len: usize) -> Result<()> {
        let bytes = len
            .checked_mul(size_of::<T>())
            .context("Index is too large")?;
        if bytes <= SPILL && self.pages.is_none() {
            self.heap.try_reserve_exact(
                len.max((2 * self.heap.capacity()).clamp(1024, SPILL / size_of::<T>()))
                    - self.len(),
            )?;
            return Ok(());
        }
        let dir = cache::directory();
        ensure!(
            self.pages.is_some() || crate::prefetch::local_destination(&dir),
            "A local SSD cache is needed for this index"
        );
        self.spill(&dir, bytes)
    }
    fn spill(&mut self, dir: &Path, bytes: usize) -> Result<()> {
        let bytes = bytes
            .checked_next_multiple_of(SLAB)
            .context("Index is too large")?;
        let (file, from) = if let Some(p) = &self.pages {
            (p.file.try_clone()?, p.map.len())
        } else {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
            (tempfile::tempfile_in(dir)?, 0)
        };
        ensure!(bytes > from && bytes >= self.len() * size_of::<T>());
        // Reserve blocks before mapping. A sparse ftruncate can otherwise
        // turn the next write into SIGBUS on a full filesystem.
        rfs::fallocate(
            &file,
            rfs::FallocateFlags::empty(),
            from as u64,
            (bytes - from) as u64,
        )
        .context("Not enough space for the search index")?;
        let used = self.len();
        self.pages = None;
        // SAFETY: freshly unlinked private file, never exposed or truncated.
        // Existing views can't outlive &mut self. The old mapping is dropped
        // first and no other thread or descriptor can write to the file.
        let mut map = unsafe { MmapMut::map_mut(&file)? };
        if from == 0 {
            map[..used * size_of::<T>()].copy_from_slice(bytemuck::cast_slice(&self.heap));
            self.heap = Vec::new();
        }
        self.pages = Some(Pages { file, map, used });
        Ok(())
    }
    #[inline]
    pub(super) fn push(&mut self, item: T) {
        if let Some(p) = &mut self.pages {
            let start = p.used * size_of::<T>();
            p.map[start..start + size_of::<T>()].copy_from_slice(bytemuck::bytes_of(&item));
            p.used += 1;
        } else {
            self.heap.push(item)
        }
    }
    pub(super) fn extend_from_slice(&mut self, items: &[T]) {
        if let Some(p) = &mut self.pages {
            let start = p.used * size_of::<T>();
            p.map[start..start + size_of_val(items)].copy_from_slice(bytemuck::cast_slice(items));
            p.used += items.len();
        } else {
            self.heap.extend_from_slice(items)
        }
    }
}
impl<T: Pod> Deref for Column<T> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        if let Some(p) = &self.pages {
            bytemuck::cast_slice(&p.map[..p.used * size_of::<T>()])
        } else {
            &self.heap
        }
    }
}
impl<T: Pod> DerefMut for Column<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        if let Some(p) = &mut self.pages {
            bytemuck::cast_slice_mut(&mut p.map[..p.used * size_of::<T>()])
        } else {
            &mut self.heap
        }
    }
}
impl Column<u8> {
    pub(super) fn read(input: &mut impl Read, len: usize) -> Result<Self> {
        let mut c = Column::default();
        // Never allocate the declared size of an untrusted snapshot up front.
        let mut buf = [0; 64 * 1024];
        while c.len() < len {
            let n = (len - c.len()).min(buf.len());
            input.read_exact(&mut buf[..n])?;
            c.reserve(n)?;
            c.extend_from_slice(&buf[..n]);
        }
        c.shrink_to_fit();
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn growth_across_mappings_preserves_exact_slices() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut rows = Column::default();
        rows.push(Record {
            start: 11,
            ..Record::default()
        });
        rows.spill(dir.path(), SLAB)?;
        rows[0].start = 37;
        rows.push(Record {
            size: 12,
            ..Record::default()
        });
        rows.spill(dir.path(), SLAB + 1)?;
        rows.extend_from_slice(&[Record::default(); 3]);
        assert_eq!((rows.len(), rows[0].start, rows[1].size), (5, 37, 12));
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}

pub(super) fn readonly(file: &fs::File) -> Result<fs::File> {
    use std::os::fd::AsRawFd;
    Ok(fs::File::open(format!(
        "/proc/self/fd/{}",
        file.as_raw_fd()
    ))?)
}
