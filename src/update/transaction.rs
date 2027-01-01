//! Prepare each file on the destination filesystem. Keep old inodes alive
//! through the new window's first draw. No running executable is truncated.
use super::*;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs::{File, OpenOptions},
    io::{self, Seek},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    time: i64,
    nanos: i64,
    mode: u32,
}
fn identity(m: &fs::Metadata) -> Stamp {
    Stamp {
        dev: m.dev(),
        ino: m.ino(),
        size: m.len(),
        time: m.mtime(),
        nanos: m.mtime_nsec(),
        mode: m.mode(),
    }
}
pub(super) fn stamp(path: &Path) -> Result<Option<Stamp>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(
        (meta.is_file() || meta.is_symlink()) && meta.uid() == rustix::process::geteuid().as_raw(),
        "Not a user-owned file · {}",
        path.display()
    );
    Ok(Some(identity(&meta)))
}
/// Guard against an update made from a second window, an interrupted
/// install, or another program appearing in the chosen location.
fn unchanged(path: &Path, expected: Option<Stamp>) -> Result<()> {
    ensure!(
        stamp(path)? == expected,
        "File changed or already exists · {}",
        path.display()
    );
    Ok(())
}
fn rename(a: &Path, b: &Path, exchange: bool) -> Result<()> {
    let flags = if exchange {
        RenameFlags::EXCHANGE
    } else {
        RenameFlags::NOREPLACE
    };
    renameat_with(CWD, a, CWD, b, flags)
        .with_context(|| format!("Could not safely replace {}", b.display()))
}
struct Change {
    target: PathBuf,
    previous: Option<Stamp>,
    stage: tempfile::TempDir,
    next: Option<Stamp>,
    swapped: bool,
}
impl Change {
    fn create(target: &Path, previous: Option<Stamp>) -> Result<Self> {
        unchanged(target, previous)?;
        let dir = target.parent().context("Missing install directory")?;
        fs::create_dir_all(dir)?;
        let stage = tempfile::Builder::new()
            .prefix(".newfm-install-")
            .tempdir_in(dir)
            .with_context(|| format!("Cannot write to {}", dir.display()))?;
        Ok(Self {
            target: target.to_owned(),
            previous,
            stage,
            next: None,
            swapped: false,
        })
    }
    fn temp(&self) -> PathBuf {
        self.stage.path().join("payload")
    }
    fn switch(&mut self) -> Result<()> {
        let from = self.temp();
        unchanged(&self.target, self.previous)?;
        unchanged(&from, self.next)?;
        if self.next.is_some() {
            rename(&from, &self.target, self.previous.is_some())?;
        } else {
            rename(&self.target, &from, false)?;
        }
        self.swapped = true;
        // Check the exchanged inode as well. A concurrent change between
        // stat and rename must be put back, never silently discarded.
        unchanged(&from, self.previous)?;
        unchanged(&self.target, self.next)?;
        self.sync()
    }
    fn sync(&self) -> Result<()> {
        File::open(self.stage.path())?.sync_all()?;
        File::open(self.target.parent().unwrap())?.sync_all()?;
        Ok(())
    }
    fn undo(&mut self) -> Result<()> {
        if self.swapped {
            unchanged(&self.target, self.next)?;
            if self.previous.is_some() {
                rename(&self.temp(), &self.target, self.next.is_some())?;
            } else {
                rename(&self.target, &self.temp(), false)?;
            }
            self.swapped = false;
            self.sync()?;
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Transaction {
    changes: Vec<Change>,
    retained: Vec<(PathBuf, Stamp)>,
}
impl Transaction {
    #[cfg(feature = "live-update")]
    pub(super) fn staged(&self, target: &Path) -> Result<File> {
        let change = self
            .changes
            .iter()
            .find(|c| c.target == target)
            .context("Missing staged program")?;
        let file = File::open(change.temp())?;
        ensure!(
            Some(identity(&file.metadata()?)) == change.next,
            "Staged program changed"
        );
        Ok(file)
    }
    /// Leave matching desktop integration in place. A second window
    /// changing any of these files still invalidates the transaction.
    pub fn retain(&mut self, target: &Path, expected: Stamp) {
        self.retained.push((target.to_owned(), expected));
    }
    // Keep the raw File type here so std::io::copy can use Linux's
    // in-kernel copy path. A reflink also avoids rewriting the entire
    // AppImage on filesystems that support copy-on-write.
    pub fn whole_file(
        &mut self,
        target: &Path,
        expected: Option<Stamp>,
        input: &mut File,
        bytes: u64,
        mode: u32,
    ) -> Result<PathBuf> {
        self.stage(target, expected, bytes, mode, |out| {
            if rustix::fs::ioctl_ficlone(&*out, &*input).is_ok() {
                return Ok(out.metadata()?.len());
            }
            input.rewind()?;
            io::copy(&mut input.take(bytes + 1), out)
        })
    }
    pub fn copy(
        &mut self,
        target: &Path,
        expected: Option<Stamp>,
        data: impl Read,
        bytes: u64,
        mode: u32,
    ) -> Result<PathBuf> {
        self.stage(target, expected, bytes, mode, |out| {
            io::copy(&mut data.take(bytes + 1), out)
        })
    }
    fn stage(
        &mut self,
        target: &Path,
        expected: Option<Stamp>,
        bytes: u64,
        mode: u32,
        write: impl FnOnce(&mut File) -> io::Result<u64>,
    ) -> Result<PathBuf> {
        ensure!(bytes > 0 && bytes <= MAX_ASSET, "Invalid component size");
        let mut change = Change::create(target, expected)?;
        let temp = change.temp();
        let mut out = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)?;
        let copied = write(&mut out)?;
        ensure!(
            copied == bytes && out.metadata()?.len() == bytes,
            "Incomplete component · {}",
            target.display()
        );
        out.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        out.sync_all()?;
        change.next = Some(identity(&out.metadata()?));
        self.changes.push(change);
        Ok(temp)
    }
    pub fn bytes(&mut self, path: &Path, expected: Option<Stamp>, data: &[u8]) -> Result<()> {
        self.copy(path, expected, data, data.len() as u64, 0o644)
            .map(drop)
    }
    pub fn link(&mut self, path: &Path, expected: Option<Stamp>, target: &Path) -> Result<()> {
        let mut change = Change::create(path, expected)?;
        symlink(target, change.temp())?;
        change.next = stamp(&change.temp())?;
        self.changes.push(change);
        Ok(())
    }
    pub fn remove(&mut self, path: &Path, expected: Stamp) -> Result<()> {
        self.changes.push(Change::create(path, Some(expected))?);
        Ok(())
    }
    pub fn activate(&mut self) -> Result<()> {
        for (path, expected) in &self.retained {
            unchanged(path, Some(*expected))?;
        }
        for change in &mut self.changes {
            change.switch()?;
        }
        Ok(())
    }
    pub fn commit(mut self) {
        for action in &mut self.changes {
            action.swapped = false;
        }
    }
    pub fn rollback(&mut self) -> Result<()> {
        let mut kept = vec![];
        for mut change in self.changes.drain(..).rev() {
            if change.undo().is_err() {
                kept.push(change.stage.keep().display().to_string());
            }
        }
        ensure!(
            kept.is_empty(),
            "Could not restore every file. Backups remain in {}",
            kept.join(", ")
        );
        Ok(())
    }
}
impl Drop for Transaction {
    fn drop(&mut self) {
        if let Err(e) = self.rollback() {
            eprintln!("NewFM: {e:#}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeping_unchanged_files_still_guards_against_a_concurrent_edit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let app = dir.path().join("application");
        let entry = dir.path().join("entry");
        fs::write(&app, b"previous")?;
        fs::write(&entry, b"managed")?;
        let mut tx = Transaction::default();
        tx.retain(&entry, stamp(&entry)?.unwrap());
        tx.bytes(&app, stamp(&app)?, b"next")?;
        fs::write(&entry, b"customized")?;
        assert!(tx.activate().is_err());
        assert_eq!(fs::read(app)?, b"previous");
        assert_eq!(fs::read(entry)?, b"customized");
        Ok(())
    }
    #[test]
    fn whole_file_stage_is_independent_and_rejects_length_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("download");
        let dest = dir.path().join("installed");
        fs::write(&source, b"release")?;
        let mut tx = Transaction::default();
        let mut file = File::open(&source)?;
        for n in [6, 8] {
            assert!(tx.whole_file(&dest, None, &mut file, n, 0o700).is_err());
        }
        let staged = tx.whole_file(&dest, None, &mut file, 7, 0o700)?;
        assert!(!dest.exists());
        assert_ne!(fs::metadata(&staged)?.ino(), file.metadata()?.ino());
        fs::write(&source, b"changed")?;
        tx.activate()?;
        assert_eq!(fs::read(&dest)?, b"release");
        assert_eq!(fs::metadata(&dest)?.mode() & 0o777, 0o700);
        tx.rollback()?;
        assert!(!dest.exists());
        Ok(())
    }

    #[test]
    fn handoff_failure_restores_files_and_links_and_keeps_running_inode() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("app");
        let obsolete = dir.path().join("old");
        let link = dir.path().join("command");
        fs::write(&exe, "old binary")?;
        fs::write(&obsolete, "guard")?;
        let mut open = File::open(&exe)?;
        for apply in [false, true] {
            let mut tx = Transaction::default();
            tx.bytes(&exe, stamp(&exe)?, b"replacement")?;
            tx.link(&link, None, &exe)?;
            tx.remove(&obsolete, stamp(&obsolete)?.unwrap())?;
            tx.activate()?;
            assert_eq!(fs::read(&link)?, b"replacement");
            assert!(!obsolete.exists());
            if apply {
                tx.commit()
            } else {
                drop(tx);
                assert_eq!(fs::read(&exe)?, b"old binary");
                assert!(fs::symlink_metadata(&link).is_err());
                assert_eq!(fs::read(&obsolete)?, b"guard");
            }
        }
        let mut data = String::new();
        open.read_to_string(&mut data)?;
        assert_eq!(data, "old binary");
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }
    #[test]
    fn changes_during_staging_abort_and_restore_previous_operations() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, b"old")?;
        let mut tx = Transaction::default();
        tx.bytes(&a, stamp(&a)?, b"new")?;
        tx.bytes(&b, None, b"proposed")?;
        fs::write(&b, b"mine")?;
        assert!(tx.activate().is_err());
        drop(tx);
        assert_eq!(fs::read(a)?, b"old");
        assert_eq!(fs::read(b)?, b"mine");
        Ok(())
    }
}
