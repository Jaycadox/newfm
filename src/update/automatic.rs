//! Per-copy update preferences and scheduling. Only a visible browser, the
//! existing login service or a finishing download can start a short-lived
//! worker. No extra daemon, system timer or command is installed.
use super::*;
use chrono::{DateTime, Months, Utc};
use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    process::Stdio,
    sync::{Mutex, OnceLock},
};

const HOUR: u64 = 3600;
pub(crate) const IDLE: Duration = Duration::from_secs(24 * HOUR);
pub(crate) const ARG: &str = "--newfm-auto-update";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Never,
    Download,
    Apply,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Frequency {
    Hour,
    #[default]
    Day,
    ThreeDays,
    Week,
    Month,
}
impl Frequency {
    fn next(self, from: u64) -> u64 {
        let hours = match self {
            Self::Hour => 1,
            Self::Day => 24,
            Self::ThreeDays => 72,
            Self::Week => 168,
            Self::Month => {
                if let Ok(t) = i64::try_from(from)
                    && let Some(next) = DateTime::<Utc>::from_timestamp(t, 0)
                        .and_then(|d| d.checked_add_months(Months::new(1)))
                {
                    return next.timestamp() as u64;
                }
                30 * 24
            }
        };
        from.saturating_add(hours * HOUR)
    }
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Policy {
    pub mode: Mode,
    pub frequency: Frequency,
    pub inactive: bool,
}
impl Policy {
    pub fn may_restart(self, idle: Duration) -> bool {
        self.mode == Mode::Apply && self.inactive && idle >= IDLE
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Status {
    pub last_check: u64,
    pub last_error: String,
    retry_apply: u64,
}
impl Status {
    fn due(&self, policy: Policy, time: u64) -> bool {
        policy.mode != Mode::Never
            && (self.last_check == 0
                || self.last_check > time.saturating_add(300)
                || time >= policy.frequency.next(self.last_check))
    }
    fn can_apply(&self, time: u64) -> bool {
        self.retry_apply <= time || self.retry_apply > time.saturating_add(HOUR)
    }

    // Only a failed installation should hold back an already verified
    // download. A transient failure contacting GitHub is independent.
    fn apply(&mut self, item: Release, source: &Source) -> Result<bool> {
        match apply_closed(item, source) {
            Ok(true) => {
                self.retry_apply = 0;
                self.last_error.clear();
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(e) => {
                self.retry_apply = now().saturating_add(HOUR);
                Err(e)
            }
        }
    }
}

fn now() -> u64 {
    std::time::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs()
}

// A release changes its inode and revision. Consent persists for this path
// only, so enabling updates for the installed app never opts in a checkout.
fn key() -> Result<&'static str> {
    static LOCATION: OnceLock<Option<String>> = OnceLock::new();
    LOCATION
        .get_or_init(|| {
            let exe = crate::worker::image_file().or_else(|| crate::worker::current_exe().ok())?;
            let path = exe.canonicalize().ok()?;
            Some(blake3::hash(path.as_os_str().as_encoded_bytes()).to_hex()[..32].to_owned())
        })
        .as_deref()
        .context("Could not identify this copy of NewFM")
}

fn path(config: bool) -> Result<PathBuf> {
    let root = if config {
        crate::files::xdg("XDG_CONFIG_HOME", ".config")
    } else {
        crate::files::xdg("XDG_CACHE_HOME", ".cache")
    };
    Ok(root.join("updates").join(format!("{}.json", key()?)))
}

fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == rustix::process::geteuid().as_raw()
            && meta.mode() & 0o022 == 0
            && meta.len() <= 4096,
        "Invalid automatic update preferences"
    );
    let mut data = Vec::new();
    (&mut file).take(4097).read_to_end(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}

fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("Missing update directory")?;
    ensure!(
        parent.is_absolute(),
        "An absolute settings directory is required"
    );
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(tmp.as_file_mut(), value)?;
    tmp.persist(path)?;
    Ok(())
}
pub(crate) fn preferences() -> Result<Policy> {
    read(&path(true)?)
}
pub(crate) fn status() -> Status {
    path(false).and_then(|p| read(&p)).unwrap_or_default()
}
pub(crate) fn set(policy: Policy) -> Result<()> {
    write(&path(true)?, &policy)
}

fn guard(kind: &str) -> Result<File> {
    let path = crate::transfers::directory()?.join(format!("newfm-{kind}-{}.lock", key()?));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.uid() == rustix::process::geteuid().as_raw(),
        "Invalid update lock"
    );
    Ok(file)
}

// One shared lock per visible browser process (including its detached
// windows). Parked renderers and the service never count as open windows.
// The kernel releases the lock on a crash, without any PID reuse hazard.
static VISIBLE: Mutex<Option<File>> = Mutex::new(None);
pub(crate) fn opened() -> Result<()> {
    let file = guard("visible")?;
    file.lock_shared()?;
    *VISIBLE.lock().unwrap() = Some(file);
    Ok(())
}
pub(crate) fn sole_browser() -> bool {
    // Serialize the brief shared -> exclusive -> shared conversion with
    // silent application. flock may release a shared lock on failed upgrade.
    let Ok(_gate) = guard("apply").and_then(Exclusive::acquire) else {
        return false;
    };
    let slot = VISIBLE.lock().unwrap();
    let Some(file) = slot.as_ref() else {
        return false;
    };
    let alone = file.try_lock().is_ok();
    file.lock_shared().is_ok() && alone
}
pub(crate) fn release() -> bool {
    let Some(file) = VISIBLE.lock().unwrap().take() else {
        return false;
    };
    let _ = file.unlock();
    true
}
pub(crate) fn closed() {
    if release()
        && let Err(e) = wake(true)
    {
        eprintln!("NewFM update on close: {e:#}");
    }
}

fn check_needed(policy: Policy, state: &Status, time: u64, closed: bool) -> bool {
    state.due(policy, time)
        || (closed
            && policy.mode == Mode::Apply
            && state.can_apply(time)
            && cached(Format::current()).is_some())
}

/// Cheap local scheduling probe. Called off the UI thread except on final
/// close. The worker repeats the decision under a lock before any request.
pub(crate) fn wake(closed: bool) -> Result<()> {
    let policy = preferences()?;
    if policy.mode == Mode::Never || !check_needed(policy, &status(), now(), closed) {
        return Ok(());
    }
    if closed && !no_windows()? {
        return Ok(());
    }
    if !hex(target(), 32) {
        return Ok(());
    }
    crate::worker::detached(ARG, target())
}
fn no_windows() -> Result<bool> {
    // Closing a single file descriptor does not release flock while a
    // concurrent child holds the same open file description before exec.
    let visible = guard("visible")?;
    if visible.try_lock().is_err() {
        return Ok(false);
    }
    visible.unlock()?;
    Ok(true)
}

/// Apply without opening a window. The ordinary transaction checks the
/// original files and SHA-256 again. A short launch probe must identify both
/// the release and the expected executable before backups can be removed.
fn apply_closed(item: Release, source: &Source) -> Result<bool> {
    let Ok(_gate) = Exclusive::acquire(guard("apply")?) else {
        return Ok(false);
    };
    if !no_windows()? || preferences()?.mode != Mode::Apply {
        return Ok(false);
    }
    let mut files = install::stage(&Action::Apply(item), Some(&source.ticket))?;
    // Leave new launches free to open while we hash and stage. If any
    // appeared, discard the temporary staging and keep the verified cache.
    let Ok(_closed) = Exclusive::acquire(guard("visible")?) else {
        return Ok(false);
    };
    if preferences()?.mode != Mode::Apply {
        return Ok(false);
    }
    files.activate()?;
    let probe = (|| -> Result<()> {
        let (ok, output, _) = crate::helper::capture(
            crate::service::host_command(&files.executable)
                .arg("--version")
                .current_dir("/")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
            Duration::from_secs(15),
            4096,
        )?;
        let text = std::str::from_utf8(&output)?;
        ensure!(
            ok.success(),
            "The updated program did not pass its launch check"
        );
        if !text.starts_with("NewFM ")
            || text.split_ascii_whitespace().nth(2) != Some(&files.revision)
        {
            files.discard_download();
            bail!("The release changed. Check for updates again.");
        }
        Ok(())
    })();
    if let Err(e) = probe {
        files.rollback()?;
        return Err(e);
    }
    files.commit();
    Ok(true)
}

fn cycle(state: &mut Status) -> Result<()> {
    let policy = preferences()?;
    let time = now();
    if !check_needed(policy, state, time, true) {
        return Ok(());
    }
    let due = state.due(policy, time);
    if due {
        // Also rate-limit failures detecting an unavailable or read-only
        // copy. Closing the last window may still apply a cached download.
        state.last_check = time;
        state.last_error.clear();
        write(&path(false)?, state)?;
    }
    let source = Source::detect()?;
    ensure!(
        source.writable,
        "This copy needs to be updated by its package manager"
    );
    let ready = cached(source.format);
    if policy.mode == Mode::Apply
        && let Some(item) = ready.clone()
        && state.can_apply(time)
        && state.apply(item, &source)?
    {
        return Ok(());
    }
    if !due {
        return Ok(());
    }
    let Some(item) = check(source.format)? else {
        return Ok(());
    };
    if preferences()?.mode == Mode::Never {
        return Ok(());
    }
    if !ready.is_some_and(|cached| cached.same_file(&item)) {
        if !crate::transfers::automatic_update(&item)? {
            return Ok(());
        }
        state.retry_apply = 0;
    }
    if preferences()?.mode == Mode::Apply && state.can_apply(now()) {
        state.apply(item, &source)?;
    }
    Ok(())
}

pub(crate) fn worker(id: &str) -> Result<()> {
    ensure!(
        hex(id, 32) && id == target(),
        "The running application changed"
    );
    let lock = guard("schedule")?;
    // If the last window closed just after a finishing worker observed it,
    // take its place and recheck under the lock. Only a verified, pending
    // install needs this handshake. Ordinary probes never queue.
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock)
            if preferences()?.mode == Mode::Apply
                && cached(Format::current()).is_some()
                && no_windows()? =>
        {
            lock.lock()?;
        }
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    let _lock = Exclusive(lock);
    let mut state = status();
    let result = cycle(&mut state);
    if let Err(e) = &result {
        state.last_error = format!("{e:#}").chars().take(384).collect();
    }
    write(&path(false)?, &state)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_and_frequency_are_independent_of_apply_permission() {
        let absent: Policy = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.mode, Mode::Never);
        assert_eq!(absent.frequency, Frequency::Day);
        assert!(!absent.inactive);
        let mut status = Status::default();
        assert!(!status.due(absent, 4 * HOUR));
        let mut policy = Policy {
            mode: Mode::Download,
            inactive: true,
            ..absent
        };
        assert!(status.due(policy, 4 * HOUR));
        assert!(!policy.may_restart(IDLE * 2));
        policy.mode = Mode::Apply;
        assert!(!policy.may_restart(IDLE - Duration::from_secs(1)));
        assert!(policy.may_restart(IDLE));
        policy.inactive = false;
        assert!(!policy.may_restart(IDLE * 2));
        status.last_check = 100 * HOUR;
        for (frequency, hours) in [
            (Frequency::Hour, 1),
            (Frequency::Day, 24),
            (Frequency::ThreeDays, 72),
            (Frequency::Week, 168),
        ] {
            policy.frequency = frequency;
            let at = status.last_check + hours * HOUR;
            assert!(!status.due(policy, at - 1));
            assert!(status.due(policy, at));
        }
        assert!(status.due(policy, 99 * HOUR), "recover from a clock reset");
        let date = |s: &str| s.parse::<DateTime<Utc>>().unwrap().timestamp() as u64;
        assert_eq!(
            Frequency::Month.next(date("2028-01-31T05:02:01Z")),
            date("2028-02-29T05:02:01Z")
        );
    }

    #[test]
    fn policy_changes_are_atomic_and_unknown_settings_do_not_enable_updates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("preferences.json");
        assert_eq!(read::<Policy>(&path)?, Policy::default());
        let policy = Policy {
            mode: Mode::Apply,
            inactive: false,
            frequency: Frequency::Week,
        };
        write(&path, &policy)?;
        assert_eq!(read::<Policy>(&path)?, policy);
        fs::write(&path, br#"{"mode":"future"}"#)?;
        assert!(read::<Policy>(&path).is_err());
        fs::remove_file(&path)?;
        let other = dir.path().join("other");
        write(&other, &policy)?;
        std::os::unix::fs::symlink(&other, &path)?;
        assert!(read::<Policy>(&path).is_err());
        Ok(())
    }

    #[test]
    fn every_visible_instance_blocks_unattended_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("windows");
        let a = File::create(&path)?;
        let b = File::open(&path)?;
        let installer = File::open(&path)?;
        a.lock_shared()?;
        b.lock_shared()?;
        assert!(installer.try_lock().is_err());
        assert!(a.try_lock().is_err());
        a.lock_shared()?;
        b.unlock()?;
        assert!(installer.try_lock().is_err());
        a.try_lock()?;
        a.lock_shared()?;
        assert!(installer.try_lock().is_err());
        a.unlock()?;
        installer.try_lock()?;
        assert!(File::open(&path)?.try_lock_shared().is_err());
        Ok(())
    }
}
