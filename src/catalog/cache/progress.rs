//! All writers already hold an exclusive flock on "building". Its contents
//! double as a small status record. A crash releases the lock immediately,
//! so old counts can never look like an active scan on the next launch.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanProgress {
    pub items: u64,
    pub total: u64,
    pub elapsed_ms: u64,
    pub saving: bool,
}

impl ScanProgress {
    pub fn fraction(self) -> Option<f32> {
        if self.saving {
            return Some(1.);
        }
        (self.total > self.items).then(|| self.items as f32 / self.total as f32)
    }
    pub fn eta(self) -> Option<Duration> {
        // No ETA before the worker has a representative sample, or once
        // the actual scan has outgrown the previous snapshot.
        if self.saving || self.items < 512 || self.total <= self.items || self.elapsed_ms < 800 {
            return None;
        }
        let ms = (self.total - self.items).saturating_mul(self.elapsed_ms) / self.items;
        (ms < 7 * 86_400_000).then_some(Duration::from_millis(ms))
    }
    pub(super) fn write(self, file: &fs::File) {
        let mut record = [0u8; 32];
        for (chunk, n) in record.chunks_exact_mut(8).zip([
            self.items,
            self.total,
            self.elapsed_ms,
            u64::from(self.saving),
        ]) {
            chunk.copy_from_slice(&n.to_le_bytes());
        }
        let _ = file.write_all_at(&record, 0);
    }
    fn read(file: &fs::File) -> Option<Self> {
        if !matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)) {
            return None;
        }
        let mut record = [0u8; 32];
        file.read_exact_at(&mut record, 0).ok()?;
        let value = |i: usize| u64::from_le_bytes(record[i * 8..i * 8 + 8].try_into().unwrap());
        (value(0) <= MAX_ROWS as u64 && value(3) <= 1).then(|| Self {
            items: value(0),
            total: value(1),
            elapsed_ms: value(2),
            saving: value(3) == 1,
        })
    }
}

pub fn scan_progress() -> Option<ScanProgress> {
    if !available() || !directory().join("building").is_file() {
        return None;
    }
    ScanProgress::read(&private("building", OFlags::RDONLY).ok()?)
}

pub(super) fn expected(root: &Path) -> u64 {
    // A previous count is usually more accurate than used inodes, which
    // include inaccessible directories and can undercount hard links.
    let previous = || -> Option<u64> {
        let file = private("system-index.v3.zst", OFlags::RDONLY).ok()?;
        let mut decoder = zstd::Decoder::new(file).ok()?;
        decoder.window_log_max(25).ok()?;
        let header: [u8; 8] = take(&mut decoder).ok()?;
        if &header[..4] != b"NFM3" {
            return None;
        }
        let n = u32::from_le_bytes(header[4..].try_into().ok()?) as u64;
        (n > 1 && n <= MAX_ROWS as u64).then_some(n - 1)
    };
    if let Some(n) = previous() {
        return n;
    }
    if root != Path::new("/") {
        return 0;
    }
    Mounts::detect(root).used_inodes()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_only_exists_while_locked_and_does_not_invent_etas() -> Result<()> {
        let temp = tempfile::NamedTempFile::new()?;
        let client = temp.reopen()?;
        let writer = temp.reopen()?;
        writer.try_lock()?;
        let mut sample = ScanProgress {
            items: 2000,
            total: 10000,
            elapsed_ms: 4000,
            saving: false,
        };
        sample.write(&writer);
        let observed = ScanProgress::read(&client).unwrap();
        assert_eq!(observed, sample);
        assert_eq!(observed.eta(), Some(Duration::from_secs(16)));
        assert_eq!(observed.fraction(), Some(0.2));
        sample.items = 10001;
        sample.write(&writer);
        assert_eq!(ScanProgress::read(&client).unwrap().fraction(), None);
        assert_eq!(sample.eta(), None);
        sample.saving = true;
        assert_eq!(sample.fraction(), Some(1.));
        drop(writer);
        assert!(ScanProgress::read(&client).is_none());
        Ok(())
    }
}
