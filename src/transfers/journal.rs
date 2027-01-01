//! Only bounded UI state is persisted. Plans and terminal input never go into
//! the journal. A lock, rather than a PID, distinguishes a live job from a
//! stale record after a worker crash. Observing a job never starts a command.
use super::*;
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub(super) fn valid(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}
pub(super) fn nonce() -> Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|v| format!("{v:02x}")).collect())
}
fn private(path: &Path) -> bool {
    path.is_absolute()
        && path.symlink_metadata().is_ok_and(|m| {
            m.is_dir() && m.mode() & 0o077 == 0 && m.uid() == rustix::process::geteuid().as_raw()
        })
}
pub(crate) fn directory() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| private(p))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let home = blake3::hash(crate::files::home().as_os_str().as_encoded_bytes()).to_hex();
    let path = base.join(format!(
        "newfm-jobs-{}-{}",
        rustix::process::geteuid().as_raw(),
        &home[..16]
    ));
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    ensure!(private(&path), "Job folder is not private");
    Ok(path)
}
fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer(file.as_file_mut(), value)?;
    file.persist(path)?;
    Ok(())
}
fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.len() > 32 * 1024
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return None;
    }
    let mut bytes = vec![];
    (&mut file).take(32 * 1024).read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}
fn lock_file(path: &Path, exclusive: bool) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .create_new(exclusive)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(path)?;
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.uid() == rustix::process::geteuid().as_raw() && m.nlink() == 1,
        "Invalid job lock"
    );
    Ok(f)
}

pub(super) struct Journal {
    path: PathBuf,
    _owner: File,
    pub job: Job,
}
impl Journal {
    pub fn begin(
        id: &str,
        origin: Tool,
        title: &str,
        runtime: bool,
        update: Option<crate::update::Release>,
    ) -> Result<Self> {
        ensure!(valid(id), "Invalid job");
        let path = directory()?.join(format!("{id}.json"));
        let lock = lock_file(&path.with_extension("lock"), true)?;
        lock.try_lock()?;
        let mut record = Self {
            path,
            _owner: lock,
            job: Job {
                id: id.into(),
                origin,
                title: clean(title, 150),
                runtime,
                cancellable: false,
                update,
                started: now(),
                updated: now(),
                state: State::Active,
                stage: if runtime {
                    "Preparing runtime"
                } else {
                    "Starting"
                }
                .into(),
                percent: None,
                rate: None,
                question: None,
            },
        };
        record.publish()?;
        Ok(record)
    }
    pub fn queue(&mut self) -> Result<File> {
        let lock = lock_file(&self.path.with_file_name("packages.lock"), false)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                self.job.stage = "Waiting for other installs".into();
                self.publish()?;
                lock.lock()?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(lock)
    }
    pub fn publish(&mut self) -> Result<()> {
        self.job.updated = now();
        write_json(&self.path, &self.job)
    }
    pub fn reply(&self) -> Option<Answer> {
        let q = self.job.question.as_ref()?;
        let path = self.path.with_extension("reply");
        let reply = load::<Reply>(&path)?;
        let _ = fs::remove_file(path);
        (reply.nonce == q.nonce && q.kind.supports(reply.answer)).then_some(reply.answer)
    }
    pub fn finish(&mut self, outcome: State, detail: &str) {
        if self.job.state != State::Active {
            return;
        }
        self.job.state = outcome;
        self.job.question = None;
        self.job.stage = detail.to_owned();
        self.job.rate = None;
        self.job.percent = None;
        let _ = self.publish();
        let _ = fs::remove_file(self.path.with_extension("reply"));
    }
}
#[derive(Serialize, Deserialize)]
struct Reply {
    nonce: String,
    answer: Answer,
}
pub(crate) fn answer(id: &str, nonce: String, answer: Answer) -> Result<()> {
    ensure!(valid(id), "Invalid job");
    let path = directory()?.join(format!("{id}.json"));
    let job: Job = load(&path).context("This request has expired")?;
    ensure!(
        job.state == State::Active
            && job
                .question
                .as_ref()
                .is_some_and(|q| q.nonce == nonce && q.kind.supports(answer)),
        "The question changed"
    );
    write_json(&path.with_extension("reply"), &Reply { nonce, answer })
}
fn remove(path: &Path) {
    for ext in ["json", "reply", "lock", "cancel"] {
        let _ = fs::remove_file(path.with_extension(ext));
    }
}
pub(crate) fn dismiss(id: &str) -> Result<()> {
    ensure!(valid(id), "Invalid job");
    let path = directory()?.join(format!("{id}.json"));
    let lock = lock_file(&path.with_extension("lock"), false)?;
    lock.try_lock().context("This job is still active")?;
    remove(&path);
    Ok(())
}
fn read_job(path: &Path, id: &str, now: u64) -> Option<Job> {
    let mut job: Job = load(path)?;
    if job.id != id {
        return None;
    }
    if job.state == State::Active {
        let lock = lock_file(&path.with_extension("lock"), false).ok()?;
        if lock.try_lock().is_ok() {
            // Re-read under the lock. The worker may have finished between
            // the first read and acquiring the lock.
            job = load(path)?;
            if job.id != id {
                return None;
            }
            if job.state == State::Active {
                job.state = State::Interrupted;
                job.stage = if job.update.is_some() {
                    "Download interrupted. Retry in Settings."
                } else {
                    "Installation stopped. Check installed packages before retrying."
                }
                .into();
                job.question = None;
                job.percent = None;
                job.rate = None;
                job.updated = now;
                let _ = write_json(path, &job);
            }
        }
    }
    if job.state != State::Active && now.saturating_sub(job.updated) > 24 * 60 * 60 {
        remove(path);
        return None;
    }
    Some(job)
}
pub(crate) fn list() -> Result<Vec<Job>> {
    let dir = directory()?;
    let now = now();
    let mut jobs = vec![];
    for entry in fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json")
            && let Some(id) = path
                .file_stem()
                .and_then(|x| x.to_str())
                .filter(|id| valid(id))
            && let Some(job) = read_job(&path, id, now)
        {
            jobs.push(job)
        }
    }
    jobs.sort_by(|a, b| {
        (
            a.question.is_none(),
            a.state != State::Active,
            std::cmp::Reverse(a.started),
            &a.id,
        )
            .cmp(&(
                b.question.is_none(),
                b.state != State::Active,
                std::cmp::Reverse(b.started),
                &b.id,
            ))
    });
    let keep = jobs.iter().take_while(|j| j.state == State::Active).count() + 24;
    for old in jobs.drain(keep.min(jobs.len())..) {
        remove(&dir.join(format!("{}.json", old.id)));
    }
    Ok(jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lock_loss_is_interruption_never_automatic_retry() {
        let dir = tempfile::tempdir().unwrap();
        let id = nonce().unwrap();
        assert!(valid(&id));
        assert!(!valid("../../../state"));
        let path = dir.path().join(format!("{id}.json"));
        let f = lock_file(&path.with_extension("lock"), true).unwrap();
        f.try_lock().unwrap();
        let job = Job {
            id: id.clone(),
            origin: Tool::Software,
            title: "Upgrade".into(),
            runtime: false,
            cancellable: false,
            update: None,
            started: 1,
            updated: 1,
            state: State::Active,
            stage: "Installing".into(),
            percent: Some(45),
            rate: None,
            question: None,
        };
        write_json(&path, &job).unwrap();
        assert_eq!(read_job(&path, &id, 2), Some(job));
        drop(f);
        // A parallel test may have forked just before drop. Its inherited
        // descriptor is released at exec, as it is in a real worker exit.
        let start = std::time::Instant::now();
        let stale = loop {
            let observed = read_job(&path, &id, 3).unwrap();
            if observed.state != State::Active
                || start.elapsed() >= std::time::Duration::from_secs(1)
            {
                break observed;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        assert_eq!(stale.state, State::Interrupted);
        assert_eq!(stale.percent, None);
        assert_eq!(read_job(&path, &id, 4), Some(stale));
        assert!(read_job(&path, &id, 100000).is_none());
        assert!(!path.exists());
    }
}
