//! One private, non-executable download per running copy. A partial file may be
//! resumed only against the same release. The verified flag is a UI hint.
//! The file is hashed again from an open descriptor before applying it.
mod incremental;
mod sections;
use super::*;
use crate::files::bytes;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Seek},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    time::Instant,
};

#[derive(Serialize, Deserialize)]
struct Record {
    release: Release,
    ready: bool,
}
struct Slot {
    dir: PathBuf,
    format: Format,
}
impl Slot {
    fn open(format: Format, create: bool) -> Result<Self> {
        let cache = crate::files::xdg("XDG_CACHE_HOME", ".cache").join("updates");
        ensure!(
            hex(target(), 32),
            "The application has moved. Reopen it first."
        );
        Self::at(cache.join(target()), format, create)
    }
    fn at(dir: PathBuf, format: Format, create: bool) -> Result<Self> {
        if create {
            fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&dir)?;
        }
        let m = fs::symlink_metadata(&dir)?;
        ensure!(
            dir.is_absolute()
                && m.is_dir()
                && m.uid() == rustix::process::geteuid().as_raw()
                && m.mode() & 0o077 == 0,
            "NewFM's update cache needs to be private"
        );
        Ok(Self { dir, format })
    }
    fn path(&self, suffix: &str) -> PathBuf {
        self.dir.join(format!("{}.{}", self.format.asset(), suffix))
    }
    fn state(&self) -> Option<Record> {
        let mut buf = Vec::new();
        self.file("json", false)
            .ok()?
            .take(4097)
            .read_to_end(&mut buf)
            .ok()?;
        if buf.len() > 4096 {
            return None;
        }
        let info: Record = serde_json::from_slice(&buf).ok()?;
        (info.release.for_this_copy() && info.release.format == self.format).then_some(info)
    }
    fn record(&self, item: &Release, ready: bool) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(
            &mut file,
            &Record {
                release: item.clone(),
                ready,
            },
        )?;
        file.as_file().sync_all()?;
        file.persist(self.path("json"))?;
        Ok(())
    }
    fn file(&self, suffix: &str, write: bool) -> Result<File> {
        let f = OpenOptions::new()
            .read(true)
            .write(write)
            .create(write)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(suffix))?;
        let m = f.metadata()?;
        ensure!(
            m.is_file()
                && m.nlink() == 1
                && m.uid() == rustix::process::geteuid().as_raw()
                && m.mode() & 0o177 == 0,
            "Invalid update cache file"
        );
        Ok(f)
    }
    fn clear(&self) {
        for ext in ["json", "part"] {
            let _ = fs::remove_file(self.path(ext));
        }
    }
}
pub fn cached(format: Format) -> Option<Release> {
    let slot = Slot::open(format, false).ok()?;
    let info = slot.state()?;
    (info.ready
        && info.release.revision != REVISION
        && slot.file("part", false).ok()?.metadata().ok()?.len() == info.release.size)
        .then_some(info.release)
}
pub(crate) fn encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn hash(file: &mut File, item: &Release) -> Result<()> {
    ensure!(item.valid(), "Invalid release");
    verify_file(file, item.size, &item.sha256)
}
fn verify_file(file: &mut File, size: u64, expected: &str) -> Result<()> {
    ensure!(
        file.metadata()?.len() == size,
        "Incomplete update. Download again."
    );
    verify_written(file, size, expected, [size])?;
    file.rewind()?;
    Ok(())
}

// Hash the staged contents from disk in order, independently of the
// builder. Positional reads leave the writer's file position untouched.
fn verify_written(
    file: &File,
    size: u64,
    expected: &str,
    written: impl IntoIterator<Item = u64>,
) -> Result<()> {
    use std::os::unix::fs::FileExt;
    let mut digest = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    let mut pos = 0;
    for end in written {
        ensure!((pos..=size).contains(&end), "Unexpected release size");
        while pos < end {
            let n = (end - pos).min(buf.len() as u64) as usize;
            file.read_exact_at(&mut buf[..n], pos)?;
            digest.update(&buf[..n]);
            pos += n as u64;
        }
    }
    ensure!(
        pos == size && file.metadata()?.len() == size,
        "Incomplete update. Download again."
    );
    ensure!(
        encode(&digest.finalize()) == expected,
        "SHA-256 mismatch. The download was discarded."
    );
    Ok(())
}
fn modified(file: &File) -> Result<(u64, i64, i64)> {
    let m = file.metadata()?;
    Ok((m.len(), m.ctime(), m.ctime_nsec()))
}
pub struct Verified {
    pub file: File,
    verified_stamp: (u64, i64, i64),
    slot: Slot,
    _lock: Exclusive,
}
impl Verified {
    pub fn check_unchanged(&self) -> Result<()> {
        if modified(&self.file)? != self.verified_stamp {
            self.slot.clear();
            bail!("The download changed during installation. Download it again.")
        }
        Ok(())
    }
    pub fn clear(self) {
        self.slot.clear()
    }
}
pub fn verified(item: &Release) -> Result<Verified> {
    ensure!(
        item.for_this_copy(),
        "This update belongs to another copy of NewFM"
    );
    let slot = Slot::open(item.format, false).context("Download the update again")?;
    let lock = Exclusive::acquire(slot.file("lock", true)?).context("An update is in progress")?;
    ensure!(
        slot.state()
            .is_some_and(|v| v.ready && v.release.same_file(item)),
        "The download changed. Check for updates again."
    );
    let mut file = slot.file("part", false)?;
    let verified_stamp = modified(&file)?;
    if let Err(e) = hash(&mut file, item) {
        slot.clear();
        return Err(e);
    }
    Ok(Verified {
        file,
        verified_stamp,
        slot,
        _lock: lock,
    })
}
fn cancellation(id: &str) -> Result<PathBuf> {
    ensure!(hex(id, 32), "Invalid download");
    Ok(crate::transfers::directory()?.join(format!("{id}.cancel")))
}
pub fn cancel(id: &str) -> Result<()> {
    match File::create_new(cancellation(id)?) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
fn open_asset(item: &Release, start: u64) -> Result<(Box<dyn Read>, u64)> {
    open_range(
        &client(60 * 40),
        item.format.asset(),
        &item.sha256,
        item.size,
        start..item.size,
    )
}

// Only callers which validated the revision grammar or selected one of
// the two fixed full-release names can construct a download path.
fn open_range(
    agent: &ureq::Agent,
    name: &str,
    digest: &str,
    size: u64,
    range: std::ops::Range<u64>,
) -> Result<(Box<dyn Read>, u64)> {
    let (start, end) = (range.start, range.end);
    ensure!(
        start < end && end <= size && size <= MAX_ASSET && hex(digest, 64),
        "Invalid release range"
    );
    #[cfg(feature = "ui-test")]
    if let Some(dir) = fixture() {
        let mut file = File::open(dir.join(name))?;
        ensure!(file.metadata()?.len() == size, "Fixture length mismatch");
        file.seek(io::SeekFrom::Start(start))?;
        return Ok((Box::new(file.take(end - start)), start));
    }
    // Use a separate CDN cache key for each build of a rolling filename.
    let url = format!("{ASSETS}/{name}?sha256={digest}");
    let partial = start > 0 || end != size;
    let request = || {
        let mut request = agent.get(&url).header("Accept-Encoding", "identity");
        if partial {
            request = request.header("Range", format!("bytes={start}-{}", end - 1));
        }
        request.call()
    };
    let mut reply = request();
    // Immutable patch names can fall back immediately. A stable name may
    // briefly return 404 while the publisher swaps two verified assets.
    if name == Format::Native.asset() || name == Format::AppImage.asset() {
        for millis in [250, 500, 1000, 2000] {
            if !matches!(reply, Err(ureq::Error::StatusCode(404))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(millis));
            reply = request();
        }
    }
    let reply = reply.map_err(|e| match e {
        ureq::Error::StatusCode(404) => {
            anyhow::anyhow!("This release changed. Check for updates again.")
        }
        _ => anyhow::anyhow!("Download interrupted ({e})"),
    })?;
    let offset = match reply.status().as_u16() {
        200 if end == size => 0,
        206 if partial => {
            let range = reply
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok());
            ensure!(
                range == Some(&format!("bytes {start}-{}/{size}", end - 1)),
                "The server returned a different file range"
            );
            start
        }
        _ => bail!("Unexpected response from GitHub"),
    };
    if let Some(length) = reply.headers().get("content-length") {
        ensure!(
            length.to_str()?.parse::<u64>()? == end - offset,
            "Release size changed. Check for updates again."
        );
    }
    Ok((Box::new(reply.into_body().into_reader()), offset))
}
type Report<'a> = dyn FnMut(String, Option<u8>, Option<String>) -> Result<()> + 'a;
pub fn download(
    item: &Release,
    id: &str,
    mut report: impl FnMut(String, Option<u8>, Option<String>) -> Result<()>,
) -> Result<bool> {
    ensure!(
        item.for_this_copy(),
        "The running copy has changed. Check for updates again."
    );
    let cancel = cancellation(id)?;
    let slot = Slot::open(item.format, true)?;
    let result = run(&slot, item, &cancel, &mut report, open_asset);
    let _ = fs::remove_file(cancel);
    result
}
fn run(
    slot: &Slot,
    item: &Release,
    cancel: &Path,
    report: &mut Report,
    open: impl FnOnce(&Release, u64) -> Result<(Box<dyn Read>, u64)>,
) -> Result<bool> {
    ensure!(item.valid(), "Invalid release");
    let _lock =
        Exclusive::acquire(slot.file("lock", true)?).context("Another NewFM download is active")?;
    if !slot.state().is_some_and(|v| v.release.same_file(item)) {
        slot.clear()
    }
    slot.record(item, false)?;
    let mut file = slot.file("part", true)?;
    let mut done = file.metadata()?.len();
    if done > item.size {
        file.set_len(0)?;
        done = 0;
    }
    report(
        "Connecting to GitHub…".into(),
        Some((100 * done / item.size) as u8),
        None,
    )?;
    if cancel.exists() {
        slot.clear();
        return Ok(false);
    }
    if done == 0 && !item.patches.is_empty() {
        let result = incremental::download(slot, item, cancel, report);
        if cancel.exists() {
            slot.clear();
            return Ok(false);
        }
        match result {
            Ok(()) => {
                slot.record(item, true)?;
                return Ok(true);
            }
            Err(error) => {
                // Patches never write to the resumable file until every
                // check passes. A full download is always an independent try.
                eprintln!("NewFM smaller update: {error:#}");
                report("Using full download…".into(), Some(0), None)?;
            }
        }
    }
    if done < item.size {
        let (mut reader, start) = open(item, done)?;
        ensure!(start == 0 || start == done);
        file.set_len(start)?;
        file.seek(io::SeekFrom::Start(start))?;
        done = start;
        let began = Instant::now();
        let mut last = None;
        let mut buf = vec![0u8; 128 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .context("Download interrupted. Retry to resume.")?;
            if n == 0 {
                break;
            }
            ensure!(
                n as u64 <= item.size - done,
                "Release exceeds the expected size"
            );
            file.write_all(&buf[..n])?;
            done += n as u64;
            let elapsed = began.elapsed();
            if last.is_none_or(|t| elapsed - t >= Duration::from_millis(105)) {
                if cancel.exists() {
                    slot.clear();
                    return Ok(false);
                }
                let speed = (elapsed.as_millis() > 90).then(|| {
                    format!(
                        "{}/s",
                        bytes(((done - start) as f64 / elapsed.as_secs_f64()) as u64)
                    )
                });
                report(
                    format!("{} / {}", bytes(done), bytes(item.size)),
                    Some((100 * done / item.size) as u8),
                    speed,
                )?;
                last = Some(elapsed);
            }
            #[cfg(feature = "ui-test")]
            if fixture().is_some() {
                std::thread::sleep(Duration::from_millis(6));
            }
        }
    }
    ensure!(done == item.size, "Download interrupted. Retry to resume.");
    report("Verifying SHA-256…".into(), Some(100), None)?;
    file.sync_all()?;
    if let Err(e) = hash(&mut file, item) {
        slot.clear();
        return Err(e);
    }
    if cancel.exists() {
        slot.clear();
        return Ok(false);
    }
    slot.record(item, true)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release(data: &[u8]) -> Release {
        Release {
            format: Format::Native,
            revision: "a".repeat(40),
            size: data.len() as u64,
            sha256: encode(&Sha256::digest(data)),
            target: target().to_owned(),
            patches: vec![],
            bundle: None,
        }
    }
    #[test]
    fn ten_links_fit_cache_and_are_independent_of_file_identity() -> Result<()> {
        let mut item = release(&[7; 128]);
        let plain = item.clone();
        let mut from = REVISION.to_owned();
        if !hex(&from, 40) {
            // A source archive without a Git revision cannot use patches.
            return Ok(());
        }
        item.bundle = Some(patches::Bundle {
            size: 90,
            prefixes: "d".repeat((patches::SEGMENTS - 1) * 64),
            sha256: "c".repeat(64),
        });
        for i in 1..=10 {
            let to = if i == 10 {
                item.revision.clone()
            } else {
                format!("{i:040x}")
            };
            item.patches.push(patches::Patch {
                offset: (i - 1) * 9,
                from,
                to: to.clone(),
                size: 9,
                sha256: "b".repeat(64),
            });
            from = to;
        }
        assert!(item.valid());
        let dir = tempfile::tempdir()?;
        let slot = Slot::at(dir.path().join("files"), Format::Native, true)?;
        slot.record(&item, true)?;
        assert!(slot.state().unwrap().release.same_file(&plain));
        item.sha256 = "c".repeat(64);
        assert!(!item.same_file(&plain));
        item.patches[2].offset = u64::MAX;
        assert!(!item.valid());
        item.patches[2].offset = 18;
        item.patches[2].size = u64::MAX;
        assert!(!item.valid());
        Ok(())
    }
    #[test]
    fn resumes_identical_files_and_checks_again_before_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let slot = Slot::at(dir.path().join("files"), Format::Native, true)?;
        let cancel = dir.path().join("cancel");
        let item = release(b"whole file");
        let mut report = |_: String, _: Option<u8>, _: Option<String>| Ok(());
        assert!(
            run(&slot, &item, &cancel, &mut report, |_, _| Ok((
                Box::new(&b"whole"[..]),
                0
            )))
            .is_err()
        );
        assert!(!slot.state().unwrap().ready);
        assert!(run(&slot, &item, &cancel, &mut report, |_, n| {
            assert_eq!(n, 5);
            Ok((Box::new(&b" file"[..]), n))
        })?);
        assert!(slot.state().unwrap().ready);
        let src = slot.path("part");
        let mut file = File::open(&src)?;
        hash(&mut file, &item)?;
        fs::write(src, b"wrong file")?;
        assert!(hash(&mut file, &item).is_err());
        assert!(run(&slot, &item, &cancel, &mut report, |_, _| unreachable!()).is_err());
        assert!(!slot.path("part").exists() && !slot.path("json").exists());
        Ok(())
    }
    #[test]
    fn changed_digest_restarts_and_cancelled_downloads_are_removed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let slot = Slot::at(dir.path().join("files"), Format::Native, true)?;
        let cancel = dir.path().join("cancel");
        let item = release(b"fresh");
        let mut report = |_: String, _: Option<u8>, _: Option<String>| Ok(());
        assert!(
            run(
                &slot,
                &release(b"original"),
                &cancel,
                &mut report,
                |_, _| Ok((Box::new(&b"orig"[..]), 0))
            )
            .is_err()
        );
        assert!(run(&slot, &item, &cancel, &mut report, |_, n| {
            assert_eq!(n, 0);
            Ok((Box::new(&b"fresh"[..]), 0))
        })?);
        fs::write(&cancel, [])?;
        assert!(!run(
            &slot,
            &item,
            &cancel,
            &mut report,
            |_, _| unreachable!()
        )?);
        assert!(!slot.path("part").exists() && !slot.path("json").exists());
        Ok(())
    }
}
