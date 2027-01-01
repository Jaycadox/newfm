//! Local fast path. Transfer the *already decoded*, file-backed columns
//! through the service socket. Only another process running the same binary
//! as the same user may participate. Nothing from a named cache file is ever
//! treated as a trusted in-memory layout.
use super::*;
use rustix::{
    event::{PollFd, PollFlags, poll},
    net::{
        self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags,
    },
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::AsFd,
        unix::{
            fs::{FileExt, FileTypeExt, MetadataExt},
            net::{UnixListener, UnixStream},
        },
    },
    sync::{Arc, Mutex},
    time::SystemTime,
};

fn endpoint() -> PathBuf {
    crate::service::runtime().join("catalog-v3")
}
fn peer(stream: &UnixStream) -> Result<()> {
    let cred = net::sockopt::socket_peercred(stream)?;
    ensure!(cred.uid == rustix::process::geteuid());
    let client = fs::metadata(format!("/proc/{}/exe", cred.pid.as_raw_nonzero()))?;
    let me = fs::metadata("/proc/self/exe")?;
    ensure!(client.dev() == me.dev() && client.ino() == me.ino());
    Ok(())
}
fn generation(root: &Path, since: SystemTime) -> u64 {
    let mut h = DefaultHasher::new();
    root.hash(&mut h);
    since.hash(&mut h);
    cache::directory().hash(&mut h);
    h.finish()
}
struct Snapshot {
    header: [u64; 5],
    files: [fs::File; 3],
    _pin: Arc<Catalog>,
}
impl Snapshot {
    fn new(index: Arc<Catalog>, since: SystemTime, dir: &Path) -> Result<Self> {
        let mut sizes = tempfile::tempfile_in(dir)?;
        let mut output = std::io::BufWriter::new(&mut sizes);
        for &(logical, physical) in &index.large {
            output.write_all(&logical.to_ne_bytes())?;
            output.write_all(&physical.to_ne_bytes())?;
        }
        output.flush()?;
        drop(output);
        Ok(Self {
            header: [
                generation(&index.root, since),
                index.rows.len() as u64,
                index.names.len() as u64,
                index.large.len() as u64,
                index.skipped as u64,
            ],
            files: [
                index.rows.publish(dir)?,
                index.names.publish(dir)?,
                column::readonly(&sizes)?,
            ],
            _pin: index,
        })
    }
    fn send(&self, stream: &UnixStream) -> Result<()> {
        peer(stream)?;
        let fds = self.files.each_ref().map(AsFd::as_fd);
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        ensure!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
        let bytes = bytemuck::bytes_of(&self.header);
        ensure!(
            net::sendmsg(
                stream,
                &[IoSlice::new(bytes)],
                &mut ancillary,
                SendFlags::NOSIGNAL | SendFlags::DONTWAIT
            )? == bytes.len()
        );
        Ok(())
    }
}

pub(super) struct Server {
    current: Arc<Mutex<Snapshot>>,
    _stop: UnixStream,
}
impl Server {
    pub fn start(index: Arc<Catalog>, since: SystemTime) -> Result<Self> {
        let addr = endpoint();
        if let Ok(m) = fs::symlink_metadata(&addr) {
            ensure!(m.file_type().is_socket() && m.uid() == rustix::process::geteuid().as_raw());
            fs::remove_file(&addr)?;
        }
        let socket = UnixListener::bind(&addr)?;
        socket.set_nonblocking(true)?;
        let current = Arc::new(Mutex::new(Snapshot::new(
            index,
            since,
            &cache::directory(),
        )?));
        let serving = current.clone();
        let (stop, cancel) = UnixStream::pair()?;
        std::thread::Builder::new()
            .name("catalog-share".into())
            .spawn(move || {
                let mut events = [
                    PollFd::new(&socket, PollFlags::IN),
                    PollFd::new(&cancel, PollFlags::IN),
                ];
                loop {
                    match poll(&mut events, None) {
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(_) => break,
                        Ok(_) => {}
                    }
                    if !events[1].revents().is_empty()
                        || !events[0].revents().contains(PollFlags::IN)
                    {
                        break;
                    }
                    if let Ok((conn, _)) = socket.accept()
                        && let Ok(state) = serving.lock()
                    {
                        let _ = state.send(&conn);
                    }
                }
            })?;
        Ok(Self {
            current,
            _stop: stop,
        })
    }
    pub fn update(&self, index: Arc<Catalog>, since: SystemTime) -> Result<()> {
        let snapshot = Snapshot::new(index, since, &cache::directory())?;
        if let Ok(mut guard) = self.current.lock() {
            *guard = snapshot;
        }
        Ok(())
    }
}

pub(super) fn receive(root: &Path, since: SystemTime) -> Result<Catalog> {
    let conn = UnixStream::connect(endpoint())?;
    read(&conn, root, since)
}
fn read(conn: &UnixStream, root: &Path, since: SystemTime) -> Result<Catalog> {
    peer(conn)?;
    conn.set_read_timeout(Some(Duration::from_millis(65)))?;
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(3))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let mut header = [0u64; 5];
    let recv = net::recvmsg(
        conn,
        &mut [IoSliceMut::new(bytemuck::bytes_of_mut(&mut header))],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    ensure!(recv.bytes == size_of_val(&header) && header[0] == generation(root, since));
    let [_, count, bytes, large, skipped] = header.map(|v| v as usize);
    ensure!(count > 0 && count <= MAX_ROWS && bytes <= MAX_NAMES && large <= count);
    let Some(RecvAncillaryMessage::ScmRights(mut fds)) = ancillary.drain().next() else {
        anyhow::bail!("Missing index tables")
    };
    let mut file = || -> Result<fs::File> {
        let f = fs::File::from(fds.next().context("Missing table")?);
        let m = f.metadata()?;
        ensure!(m.is_file() && m.nlink() == 0 && m.uid() == rustix::process::geteuid().as_raw());
        ensure!(rfs::fcntl_getfl(&f)? & OFlags::ACCMODE == OFlags::RDONLY);
        Ok(f)
    };
    let (records, names, sizes) = (file()?, file()?, file()?);
    ensure!(sizes.metadata()?.len() == large as u64 * 16);
    let mut pairs = vec![[0_u64; 2]; large];
    sizes.read_exact_at(bytemuck::cast_slice_mut(&mut pairs), 0)?;
    // SAFETY: Snapshot::new pins the validated immutable catalog. The
    // private scratch files are unlinked, never resized after publication,
    // and only read-only descriptors leave the authenticated supervisor.
    let c = Catalog {
        root: root.to_owned(),
        mounts: Mounts::detect(root),
        rows: unsafe { Column::shared(records, count)? },
        names: unsafe { Column::shared(names, bytes)? },
        large: pairs.into_iter().map(|[a, b]| (a, b)).collect(),
        skipped,
        ..Default::default()
    };
    ensure!(c.rows[0].dir() && c.rows[0].end() == count);
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attach_preserves_data_without_writable_or_named_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = tempfile::tempdir()?;
        fs::File::create(root.path().join("large"))?.set_len(1 << 34)?;
        let c = Catalog::scan(root.path(), &AtomicUsize::default(), || true)?;
        let since = SystemTime::now();
        let publication = Snapshot::new(Arc::new(c), since, dir.path())?;
        let (a, b) = UnixStream::pair()?;
        publication.send(&a)?;
        assert!(read(&b, root.path(), since - Duration::from_secs(1)).is_err());
        publication.send(&a)?;
        let restored = read(&b, root.path(), since)?;
        drop(publication);
        assert_eq!(restored.bytes(1, false), 1 << 34);
        assert_eq!(restored.path(1), root.path().join("large"));
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
    pub(super) fn attach_sample(index: Arc<Catalog>) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let since = SystemTime::now();
        let published = Snapshot::new(index.clone(), since, dir.path())?;
        let mut samples = Vec::new();
        let (a, b) = UnixStream::pair()?;
        for _ in 0..15 {
            let t = Instant::now();
            published.send(&a)?;
            let restored = read(&b, &index.root, since)?;
            samples.push(t.elapsed());
            assert_eq!(
                restored.name(index.rows.len() - 1),
                index.name(index.rows.len() - 1)
            );
        }
        samples.sort();
        eprintln!("Attach median {:?}, p95 {:?}", samples[7], samples[14]);
        Ok(())
    }
}
#[cfg(test)]
pub(super) fn sample(index: Catalog) -> Result<()> {
    tests::attach_sample(Arc::new(index))
}
