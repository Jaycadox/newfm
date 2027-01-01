//! A local, transactional breadth-first queue. Only the interrupted
//! directory's names are replayed. Linux directory offsets are not valid
//! resume tokens across SMB/NFS reconnects or remounts.
use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, Statx, StatxFlags},
    io::Errno,
};

#[derive(Debug)]
pub(super) struct Offline;
impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Volume unavailable")
    }
}
impl std::error::Error for Offline {}
fn source_error(e: Errno) -> anyhow::Error {
    match e.raw_os_error() {
        libc::EIO
        | libc::ENODEV
        | libc::ESTALE
        | libc::ETIMEDOUT
        | libc::ENOTCONN
        | libc::EHOSTDOWN
        | libc::EHOSTUNREACH
        | libc::ENETDOWN
        | libc::ENETUNREACH
        | libc::ECONNRESET
        | libc::ECONNREFUSED => Offline.into(),
        _ => e.into(),
    }
}
fn skipped(e: Errno) -> bool {
    matches!(
        e.raw_os_error(),
        libc::EACCES
            | libc::EPERM
            | libc::ENOENT
            | libc::ELOOP
            | libc::EXDEV
            | libc::ENOTDIR
            | libc::ENAMETOOLONG
    )
}
fn metadata(fd: &OwnedFd) -> rustix::io::Result<Statx> {
    // Prefer the attributes returned by the server's directory enumeration.
    let st = rfs::statx(
        fd,
        "",
        AtFlags::EMPTY_PATH | AtFlags::NO_AUTOMOUNT | AtFlags::STATX_DONT_SYNC,
        StatxFlags::BASIC_STATS,
    )?;
    if st.stx_mask & (StatxFlags::SIZE | StatxFlags::TYPE).bits()
        == (StatxFlags::SIZE | StatxFlags::TYPE).bits()
    {
        Ok(st)
    } else {
        rfs::statx(
            fd,
            "",
            AtFlags::EMPTY_PATH | AtFlags::NO_AUTOMOUNT,
            StatxFlags::BASIC_STATS,
        )
    }
}
const SAFE: ResolveFlags = ResolveFlags::NO_SYMLINKS
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::BENEATH);

struct Queue {
    db: Connection,
    stats: Stats,
    last: Instant,
    uncommitted: usize,
}
impl Queue {
    fn open(path: &Path, root_disk: u64) -> Result<Self> {
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
             PRAGMA cache_size=-4096;
             PRAGMA temp_store=MEMORY;
             PRAGMA journal_mode=DELETE;
             PRAGMA synchronous=FULL;
             BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS files(
                parent INTEGER, name BLOB, id INTEGER, folder INTEGER, size INTEGER, disk INTEGER, link INTEGER,
                PRIMARY KEY(parent,name)
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS todo(id INTEGER PRIMARY KEY, relative BLOB, depth INTEGER);
             CREATE TABLE IF NOT EXISTS progress(id INTEGER PRIMARY KEY, items INTEGER, folders INTEGER, done INTEGER, skipped INTEGER, blocks INTEGER);
             INSERT OR IGNORE INTO todo SELECT 0,x'',0 WHERE NOT EXISTS(SELECT 1 FROM progress);"
        )?;
        db.execute(
            "INSERT OR IGNORE INTO progress VALUES(1,0,1,0,0,?1)",
            [root_disk as i64],
        )?;
        db.execute_batch("COMMIT; BEGIN IMMEDIATE")?;
        let stats = db.query_row(
            "SELECT items,folders,done,skipped FROM progress WHERE id=1",
            [],
            |r| {
                Ok(Stats {
                    items: r.get::<_, i64>(0)? as u64,
                    folders: r.get::<_, i64>(1)? as u64,
                    done: r.get::<_, i64>(2)? as u64,
                    skipped: r.get::<_, i64>(3)? as u64,
                    rate: 0,
                })
            },
        )?;
        Ok(Self {
            db,
            stats,
            last: Instant::now(),
            uncommitted: 0,
        })
    }
    fn checkpoint(&mut self) -> Result<()> {
        self.db.execute(
            "UPDATE progress SET items=?1, folders=?2, done=?3, skipped=?4 WHERE id=1",
            params![
                self.stats.items as i64,
                self.stats.folders as i64,
                self.stats.done as i64,
                self.stats.skipped as i64
            ],
        )?;
        self.db.execute_batch("COMMIT; BEGIN IMMEDIATE")?;
        self.last = Instant::now();
        self.uncommitted = 0;
        Ok(())
    }
    fn check(&mut self, active: &mut impl FnMut(Stats) -> Result<bool>) -> Result<bool> {
        self.uncommitted += 1;
        let running = active(self.stats)?;
        if !running || self.uncommitted >= 2048 || self.last.elapsed() >= Duration::from_millis(750)
        {
            self.checkpoint()?;
        }
        Ok(running)
    }
    fn walk(
        &mut self,
        root: &OwnedFd,
        network: bool,
        mut active: impl FnMut(Stats) -> Result<bool>,
    ) -> Result<bool> {
        let mut pace = pace::Pace::new(network);
        let mut buffer = vec![std::mem::MaybeUninit::uninit(); 65536];
        loop {
            if !self.check(&mut active)? {
                return Ok(false);
            }
            let next: Option<(i64, Vec<u8>, i64)> = self
                .db
                .prepare_cached("SELECT id,relative,depth FROM todo ORDER BY id LIMIT 1")?
                .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()?;
            let Some((parent, raw, depth)) = next else {
                self.checkpoint()?;
                return Ok(true);
            };
            let path = if raw.is_empty() {
                Path::new(".")
            } else {
                Path::new(OsStr::from_bytes(&raw))
            };
            let start = Instant::now();
            let dir = rfs::openat2(
                root,
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                SAFE,
            );
            pace.account(start.elapsed());
            match dir {
                Ok(ref fd) => {
                    let mut list = rfs::RawDir::new(fd, &mut buffer);
                    let repeated = self
                        .db
                        .prepare_cached("SELECT 1 FROM files WHERE parent=?1 LIMIT 1")?
                        .exists([parent])?;
                    loop {
                        let begin = Instant::now();
                        let Some(e) = list.next() else {
                            break;
                        };
                        let e = e.map_err(source_error)?;
                        let name = e.file_name();
                        let bytes = name.to_bytes();
                        if matches!(bytes, b"." | b"..") {
                            continue;
                        }
                        if !self.check(&mut active)? {
                            return Ok(false);
                        }
                        if repeated
                            && self
                                .db
                                .prepare_cached("SELECT 1 FROM files WHERE parent=?1 AND name=?2")?
                                .exists(params![parent, bytes])?
                        {
                            // The server can redeliver a very large directory
                            // after reconnect. Pace its listing traffic too.
                            if begin.elapsed() > Duration::from_micros(100) {
                                pace.account(begin.elapsed());
                            }
                            continue;
                        }
                        let before = Instant::now();
                        let result = rfs::openat2(
                            fd,
                            name,
                            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                            Mode::empty(),
                            SAFE,
                        )
                        .and_then(|pin| metadata(&pin));
                        pace.account(
                            before.elapsed()
                                + before.duration_since(begin).min(Duration::from_millis(100)),
                        );
                        let st = match result {
                            Ok(st) => st,
                            Err(e) if skipped(e) => {
                                self.stats.skipped += 1;
                                continue;
                            }
                            Err(e) => return Err(source_error(e)),
                        };
                        let folder =
                            FileType::from_raw_mode(st.stx_mode as _) == FileType::Directory;
                        let size = if folder {
                            0
                        } else {
                            st.stx_size.min(i64::MAX as u64)
                        };
                        let disk = st.stx_blocks.saturating_mul(512).min(i64::MAX as u64);
                        let linked = (!folder && st.stx_nlink > 1 && st.stx_ino != 0)
                            .then_some(st.stx_ino as i64);
                        let id = self.stats.items + 1;
                        ensure!(id < MAX_ROWS as u64, "Index exceeds the storage format");
                        if self
                            .db
                            .prepare_cached(
                                "INSERT OR IGNORE INTO files VALUES(?1,?2,?3,?4,?5,?6,?7)",
                            )?
                            .execute(params![
                                parent,
                                bytes,
                                id as i64,
                                folder,
                                size as i64,
                                disk as i64,
                                linked
                            ])?
                            == 0
                        {
                            continue;
                        }
                        self.stats.items = id;
                        if folder {
                            if depth >= DEPTH as i64 - 1 {
                                self.stats.skipped += 1;
                                continue;
                            }
                            let mut rel = raw.clone();
                            if !rel.is_empty() {
                                rel.push(b'/');
                            }
                            rel.extend_from_slice(bytes);
                            self.db
                                .prepare_cached("INSERT INTO todo VALUES(?1,?2,?3)")?
                                .execute(params![id as i64, rel, depth + 1])?;
                            self.stats.folders += 1;
                        }
                    }
                }
                Err(e) if parent != 0 && skipped(e) => self.stats.skipped += 1,
                Err(e) => return Err(source_error(e)),
            }
            self.db
                .prepare_cached("DELETE FROM todo WHERE id=?1")?
                .execute([parent])?;
            self.stats.done += 1;
        }
    }
    fn finish(
        &self,
        root: &Path,
        active: &mut dyn FnMut() -> Result<bool>,
    ) -> Result<Option<Catalog>> {
        let disk = self
            .db
            .query_row("SELECT blocks FROM progress WHERE id=1", [], |r| {
                r.get::<_, i64>(0)
            })?;
        let mut out = Catalog {
            root: root.to_owned(),
            skipped: self.stats.skipped as _,
            ..Default::default()
        };
        out.push(0, b"", 0, disk as u64, true);
        let mut builder = Builder {
            db: &self.db,
            out,
            links: HashSet::new(),
            active,
        };
        if !builder.branch(0, 0, 0)? {
            return Ok(None);
        }
        ensure!(
            builder.out.len() as u64 == self.stats.items + 1,
            "Index checkpoint is inconsistent"
        );
        Ok(Some(builder.out))
    }
}

struct Builder<'a> {
    db: &'a Connection,
    out: Catalog,
    links: HashSet<i64>,
    active: &'a mut dyn FnMut() -> Result<bool>,
}
impl Builder<'_> {
    fn branch(&mut self, id: i64, parent: usize, depth: usize) -> Result<bool> {
        ensure!(depth <= DEPTH, "Invalid folder depth");
        let mut query = self.db.prepare_cached(
            "SELECT name,id,folder,size,disk,link FROM files WHERE parent=?1 ORDER BY name",
        )?;
        let mut children = query.query([id])?;
        let (mut size, mut disk) = self.out.sizes(parent);
        while let Some(r) = children.next()? {
            if self.out.len().is_multiple_of(512) && !(self.active)()? {
                return Ok(false);
            }
            let name = r.get_ref(0)?.as_blob()?;
            ensure!(
                !name.is_empty()
                    && !name.contains(&0)
                    && !name.contains(&b'/')
                    && !matches!(name, b"." | b".."),
                "Invalid index name"
            );
            let dir: bool = r.get(2)?;
            let link: Option<i64> = r.get(5)?;
            let charge = if link.is_some_and(|k| !self.links.insert(k)) {
                0
            } else {
                r.get::<_, i64>(4)? as u64
            };
            self.out.reserve(1, name.len())?;
            let child = self
                .out
                .push(parent, name, r.get::<_, i64>(3)? as u64, charge, dir);
            if link.is_some() {
                self.out.mark_linked(child);
            }
            if dir && !self.branch(r.get(1)?, child, depth + 1)? {
                return Ok(false);
            }
            let (s, d) = self.out.sizes(child);
            size = size.saturating_add(s);
            disk = disk.saturating_add(d);
            if self.out.record(child).linked() {
                self.out.mark_linked(parent);
            }
        }
        self.out.rows[parent].extent = self.out.len() as u32;
        self.out.rows[parent].store_size(size, disk, &mut self.out.large);
        Ok(true)
    }
}
pub(super) fn run(target: &Target, writer: &mut Writer<'_>) -> Result<Option<(Catalog, Stats)>> {
    let root = target.pin()?;
    let st = metadata(&root).map_err(source_error)?;
    let check = cache::private(&name(&target.key, "db"), OFlags::RDWR | OFlags::CREATE)?;
    drop(check);
    let mut queue = Queue::open(&path(&target.key, "db"), st.stx_blocks.saturating_mul(512))?;
    if !writer.update(Phase::Reading, queue.stats, true)? {
        return Ok(None);
    }
    let mut checked = Instant::now();
    if !queue.walk(&root, target.network, |stats| {
        if checked.elapsed() > Duration::from_secs(3) {
            if target.current().is_none() {
                return Err(Offline.into());
            }
            checked = Instant::now();
        }
        writer.update(Phase::Reading, stats, false)
    })? {
        return Ok(None);
    }
    drop(root);
    let stats = queue.stats;
    if !writer.update(Phase::Saving, stats, true)? {
        return Ok(None);
    }
    Ok(queue
        .finish(&target.root, &mut || {
            writer.update(Phase::Saving, stats, false)
        })?
        .map(|index| (index, stats)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn resumes_inside_large_directories_and_never_follows_links() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("disk");
        fs::create_dir_all(root.join("Docs/More"))?;
        fs::write(root.join("Docs/More/year"), [1; 4321])?;
        for n in 0..410 {
            fs::write(root.join(format!("scan-{n}")), b"test")?;
        }
        fs::hard_link(root.join("Docs/More/year"), root.join("backup"))?;
        fs::write(root.join(OsStr::from_bytes(b"invalid\xfe")), [9])?;
        symlink(temp.path(), root.join("link"))?;
        let db = temp.path().join("pass.db");
        fs::File::create(&db)?;
        let pin = Catalog::open_root(&root)?;
        let blocks = rfs::fstat(&pin)?.st_blocks as u64 * 512;
        for limit in [100, 315, 414] {
            let mut q = Queue::open(&db, blocks)?;
            assert!(q.stats.items < limit);
            assert!(!q.walk(&pin, false, |s| Ok(s.items < limit))?);
            assert_eq!(q.stats.items, limit);
        }
        let mut q = Queue::open(&db, blocks)?;
        assert!(q.walk(&pin, false, |_| Ok(true))?);
        assert_eq!(q.stats.done, q.stats.folders);
        let c = q.finish(&root, &mut || Ok(true))?.unwrap();
        let full = Catalog::scan(&root, &AtomicUsize::default(), || true)?;
        assert_eq!(full.len(), c.len());
        assert_eq!(c.sizes(0), full.sizes(0));
        for i in 1..c.len() {
            assert!(full.locate(&c.path(i)).is_some());
        }
        assert_eq!(c.record(c.locate(&root.join("link")).unwrap()).count(0), 0);
        assert!(c.locate(&root.join("link/pass.db")).is_none());
        Ok(())
    }
}
