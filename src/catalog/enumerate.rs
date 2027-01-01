//! Overlap getdents on one thread with mount-safe metadata reads on a few
//! low-priority workers. Each response is consumed in traversal order, so
//! hard-link allocation and equal-score ordering are stable across runs.
use super::*;
use rustix::fd::OwnedFd;
use std::{collections::VecDeque, ffi::CStr, sync::mpsc};

#[derive(Default)]
struct Work {
    id: usize,
    dir: usize,
    start: usize,
    length: usize,
    result: Option<(u64, u64, Option<(u64, u64)>, listing::Attr)>,
}
#[derive(Default)]
struct Batch {
    last: Option<usize>,
    dirs: Vec<OwnedFd>,
    names: Vec<u8>,
    work: Vec<Work>,
}
impl Batch {
    fn collect(&mut self) {
        for item in &mut self.work {
            let Ok(name) =
                CStr::from_bytes_with_nul(&self.names[item.start..item.start + item.length])
            else {
                continue;
            };
            if let Ok(meta) = rfs::openat2(
                &self.dirs[item.dir],
                name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            )
            .and_then(rfs::fstat)
                && FileType::from_raw_mode(meta.st_mode) != FileType::Directory
            {
                item.result = Some((
                    meta.st_size.max(0) as u64,
                    (meta.st_blocks as u64).saturating_mul(512),
                    (meta.st_nlink > 1).then_some((meta.st_dev as u64, meta.st_ino as u64)),
                    listing::Attr::from_stat(&meta, 0),
                ));
            }
        }
        self.dirs.clear();
        self.last = None;
        self.names.clear();
    }
}

type Task = (Batch, mpsc::SyncSender<Batch>);
pub(super) struct Queue {
    tasks: async_channel::Sender<Task>,
    current: Batch,
    pending: VecDeque<mpsc::Receiver<Batch>>,
    max_pending: usize,
}
impl Queue {
    pub fn new(n: usize) -> Option<Self> {
        if n == 0 {
            return None;
        }
        let limit = n * 2 + 1;
        let (tasks, rx) = async_channel::bounded::<Task>(limit);
        let mut running = 0;
        for i in 0..n {
            let rx = rx.clone();
            let result = std::thread::Builder::new()
                .name(format!("index-stat-{i}"))
                .spawn(move || {
                    // Inherit the idle-service priority. A foreground rebuild
                    // still leaves room for interactive applications.
                    unsafe {
                        libc::nice(3);
                    }
                    while let Ok((mut batch, reply)) = rx.recv_blocking() {
                        batch.collect();
                        if reply.send(batch).is_err() {
                            break;
                        }
                    }
                });
            if result.is_ok() {
                running += 1
            }
        }
        (running > 0).then(|| Self {
            tasks,
            current: Default::default(),
            pending: Default::default(),
            max_pending: limit,
        })
    }

    fn consume(&mut self, data: &mut Catalog, links: &mut HashSet<(u64, u64)>) -> Result<Batch> {
        let mut batch = self
            .pending
            .pop_front()
            .context("Missing metadata batch")?
            .recv()?;
        for w in batch.work.drain(..) {
            let row = &mut data.rows[w.id];
            if let Some((size, mut disk, identity, attr)) = w.result {
                data.details.set(w.id, attr);
                if let Some(identity) = identity {
                    if !links.insert(identity) {
                        disk = 0
                    }
                    row.parent |= LINKED;
                }
                row.store_size(size, disk, &mut data.large);
            } else {
                // A file disappeared or became a mount during enumeration.
                row.parent = u32::MAX;
                data.skipped += 1;
            }
        }
        Ok(batch)
    }
    fn dispatch(&mut self, data: &mut Catalog, links: &mut HashSet<(u64, u64)>) -> Result<()> {
        if self.current.work.is_empty() {
            return Ok(());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let batch = std::mem::take(&mut self.current);
        self.tasks
            .send_blocking((batch, tx))
            .map_err(|_| anyhow::anyhow!("Index worker ended"))?;
        self.pending.push_back(rx);
        if self.pending.len() >= self.max_pending {
            self.current = self.consume(data, links)?;
        }
        Ok(())
    }
    pub fn push(
        &mut self,
        fd: &OwnedFd,
        parent: usize,
        name: &CStr,
        data: &mut Catalog,
        links: &mut HashSet<(u64, u64)>,
    ) -> Result<()> {
        if self.current.work.len() >= 256 || self.current.dirs.len() >= 12 {
            self.dispatch(data, links)?;
        }
        let job = &mut self.current;
        if job.last != Some(parent) {
            job.dirs.push(rustix::io::fcntl_dupfd_cloexec(fd, 0)?);
            job.last = Some(parent);
        }
        let name_bytes = name.to_bytes_with_nul();
        data.reserve(1, name_bytes.len() - 1)?;
        let id = data.push(parent, name.to_bytes(), 0, 0, false);
        job.work.push(Work {
            id,
            dir: job.dirs.len() - 1,
            start: job.names.len(),
            length: name_bytes.len(),
            result: None,
        });
        job.names.extend_from_slice(name_bytes);
        Ok(())
    }
    pub fn finish(mut self, data: &mut Catalog, links: &mut HashSet<(u64, u64)>) -> Result<()> {
        self.dispatch(data, links)?;
        while !self.pending.is_empty() {
            self.consume(data, links)?;
        }
        if data.skipped != 0 && data.rows.iter().any(|r| r.parent == u32::MAX) {
            data.remove_missing();
        }
        // At most two sequential visits per record, with no path building.
        for id in (0..data.rows.len()).rev() {
            let r = data.rows[id];
            if !r.dir() {
                continue;
            }
            let (mut logical, mut physical) = r.sizes(&data.large);
            let mut linked = 0;
            let mut child = id + 1;
            while child < r.end() {
                let item = data.rows[child];
                let (size, disk) = item.sizes(&data.large);
                logical = logical.saturating_add(size);
                physical = physical.saturating_add(disk);
                linked |= item.parent & LINKED;
                child = item.end().max(child + 1);
            }
            data.rows[id].parent |= linked;
            data.rows[id].store_size(logical, physical, &mut data.large);
        }
        Ok(())
    }
}
impl Catalog {
    fn remove_missing(&mut self) {
        let old = std::mem::take(&mut self.details);
        let mut previous = listing::Reader::default();
        let mut stack = Vec::<(usize, usize)>::new();
        let mut at = 0;
        let mut offset = 0;
        for id in 0..self.rows.len() {
            while let Some(&(dir, end)) = stack.last()
                && end <= id
            {
                self.rows[dir].extent = at as u32;
                stack.pop();
            }
            let mut r = self.rows[id];
            if r.parent == u32::MAX {
                continue;
            }
            let start = r.start as usize;
            let end = self
                .rows
                .get(id + 1)
                .map_or(self.names.len(), |n| n.start as usize);
            if offset != start {
                self.names.copy_within(start..end, offset);
            }
            r.start = offset as u32;
            r.parent = (r.parent & FLAGS) | stack.last().map_or(0, |&(dir, _)| dir as u32);
            if r.dir() {
                stack.push((at, r.end()));
            }
            if let Some(meta) = previous.get(&old, id) {
                self.details.set(at, meta);
            }
            self.rows[at] = r;
            at += 1;
            offset += end - start;
        }
        for (dir, _) in stack {
            self.rows[dir].extent = at as u32;
        }
        self.rows.truncate(at);
        self.names.truncate(offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_and_serial_enumeration_agree() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for i in 0..44 {
            let dir = root.join(format!("d-{i}"));
            fs::create_dir_all(&dir)?;
            for j in 0..if i == 7 { 301 } else { 8 } {
                fs::write(dir.join(format!("file-{j}")), vec![0; j * 7])?;
            }
            fs::hard_link(dir.join("file-2"), root.join(format!("link-{i}")))?;
            std::os::unix::fs::symlink(dir, root.join(format!("symlink-{i}")))?;
        }
        let progress = AtomicUsize::default();
        let a = Catalog::scan_with(root, &progress, || true, 0)?;
        let b = Catalog::scan_with(root, &progress, || true, 3)?;
        assert_eq!(a.len(), b.len());
        for i in 0..a.len() {
            assert_eq!(a.path(i), b.path(i));
            assert_eq!(a.sizes(i), b.sizes(i));
            assert_eq!(a.record(i).linked(), b.record(i).linked());
        }
        Ok(())
    }
    #[test]
    fn vanished_rows_compact_and_rebase_all_parents() {
        let mut c = Catalog::default();
        c.push(0, b"", 0, 0, true);
        c.push(0, b"gone", 0, 0, false);
        c.push(0, b"dir", 0, 0, true);
        c.push(2, b"one", 0, 0, false);
        c.push(2, b"gone2", 0, 0, false);
        c.push(0, b"two", 0, 0, false);
        c.rows[1].parent = u32::MAX;
        c.rows[4].parent = u32::MAX;
        c.rows[2].extent = 5;
        c.rows[0].extent = 6;
        c.remove_missing();
        assert_eq!(c.len(), 4);
        assert_eq!(c.rows[0].end(), 4);
        assert_eq!(c.rows[1].end(), 3);
        assert_eq!(c.path(2), Path::new("dir/one"));
        assert_eq!(c.path(3), Path::new("two"));
    }
}
