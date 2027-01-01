//! Rename on the same mount. If the kernel returns EXDEV, keep the original
//! until the destination is synced, checked byte for byte and published.
//! Removing the source is always recoverable, even if it changed during I/O.
use super::*;
use crate::files::move_new;
use std::{collections::HashSet, os::unix::fs::MetadataExt};

fn check_tree(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    if meta.is_dir() {
        let root = path.canonicalize()?;
        let mounts = fs::read_to_string("/proc/self/mountinfo")?;
        ensure!(
            !mounts
                .lines()
                .filter_map(|l| l.split_ascii_whitespace().nth(4))
                .map(crate::storage::decoded)
                .any(|m| Path::new(&m).starts_with(&root)),
            "Cannot move a folder containing a mounted volume"
        );
    }
    Ok(())
}

fn unchanged(before: &fs::Metadata, path: &Path) -> Result<()> {
    ensure!(
        same_file(before, &path.symlink_metadata()?),
        "Item changed during transfer: {}",
        path.display()
    );
    Ok(())
}

impl Progress {
    pub fn relocate(&self, paths: &[PathBuf], dir: &Path) -> Result<String> {
        self.move_with(paths, dir, |src| {
            use gio::prelude::*;
            gio::File::for_path(src).trash(gio::Cancellable::NONE)?;
            Ok(())
        })
    }

    fn move_with(
        &self,
        paths: &[PathBuf],
        dir: &Path,
        recycle: impl Fn(&Path) -> Result<()>,
    ) -> Result<String> {
        let dest = dir.canonicalize()?;
        let mut seen = HashSet::new();
        let mut pairs = Vec::with_capacity(paths.len());
        for src in paths {
            self.check()?;
            let name = src.file_name().context("Missing name")?;
            ensure!(
                seen.insert(name),
                "Two items have the same destination: {}",
                src.display()
            );
            let dst = dest.join(name);
            match dst.symlink_metadata() {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
                Ok(_) => anyhow::bail!("Already exists: {}", dst.display()),
            }
            if src.symlink_metadata()?.is_dir() {
                ensure!(
                    !dest.starts_with(src.canonicalize()?),
                    "Cannot put a folder inside itself"
                );
            }
            pairs.push((src.as_path(), dst));
        }

        let mut across = Vec::new();
        for (src, dst) in pairs {
            self.check()?;
            if let Err(error) = move_new(src, &dst) {
                if error
                    .downcast_ref::<io::Error>()
                    .and_then(io::Error::raw_os_error)
                    != Some(libc::EXDEV)
                {
                    return Err(error).with_context(|| format!("Cannot move {}", src.display()));
                }
                check_tree(src)?;
                self.count(src)
                    .with_context(|| format!("Cannot scan {}", src.display()))?;
                across.push((src, dst));
            }
        }
        if across.is_empty() {
            return Ok("Moved".into());
        }
        self.ready.store(true, Relaxed);
        let dir_handle = File::open(&dest)?;
        let mut buf = vec![0; 1024 * 1024];
        let mut other = vec![0; buf.len()];
        for (src, dst) in across {
            self.check()?;
            let before = src.symlink_metadata()?;
            let tmp = tempfile::Builder::new()
                .prefix(".newfm-move-")
                .tempdir_in(&dest)?;
            let _stage = Staging::register(tmp.path());
            let staged = tmp.path().join("item");
            self.copy(src, &staged, &mut buf)
                .with_context(|| format!("Cannot copy {}. Original kept", src.display()))?;
            ensure!(
                !self.unsupported.load(Relaxed),
                "Destination cannot confirm writes. Original kept"
            );
            self.verifying.store(true, Relaxed);
            let verified = self.compare(src, &staged, &mut buf, &mut other);
            self.verifying.store(false, Relaxed);
            verified
                .with_context(|| format!("Could not verify {}. Original kept", src.display()))?;
            self.check()?;
            let saved = staged.symlink_metadata()?;
            move_new(&staged, &dst)?;
            self.sync(&dir_handle)?;
            ensure!(
                !self.unsupported.load(Relaxed),
                "Destination cannot confirm final write. Both copies kept"
            );
            self.check()?;
            check_tree(src)?;
            unchanged(&before, src)?;
            // A rename changes ctime. Check the published inode and mount as
            // well as its length before retiring the original.
            for p in self.loaders.lock().unwrap().iter_mut() {
                if let Ok(relative) = p.strip_prefix(&staged) {
                    *p = dst.join(relative)
                }
            }
            let published = dst.symlink_metadata()?;
            ensure!(
                (saved.dev(), saved.ino(), saved.len())
                    == (published.dev(), published.ino(), published.len()),
                "Destination changed. Original kept"
            );
            recycle(src).with_context(|| {
                format!(
                    "Copy verified. Could not move {} to Trash. Both copies kept",
                    src.display()
                )
            })?;
        }
        Ok(format!(
            "Moved and verified {}. Originals are in Trash.",
            bytes(self.written.load(Relaxed))
        ))
    }

    fn compare(&self, from: &Path, to: &Path, buf: &mut [u8], other: &mut [u8]) -> Result<()> {
        self.check()?;
        self.current(from);
        let a = from.symlink_metadata()?;
        let b = to.symlink_metadata()?;
        ensure!(a.file_type() == b.file_type(), "File type changed");
        if a.is_symlink() {
            ensure!(
                fs::read_link(from)? == fs::read_link(to)?,
                "Link target changed"
            );
        } else if a.is_dir() {
            let mut count = 0usize;
            for item in fs::read_dir(from)? {
                let item = item?;
                self.compare(&item.path(), &to.join(item.file_name()), buf, other)?;
                count += 1;
            }
            for entry in fs::read_dir(to)? {
                self.check()?;
                entry?;
                count = count.checked_sub(1).context("Directory contents changed")?;
            }
            ensure!(count == 0, "Directory contents changed");
        } else {
            ensure!(a.is_file() && a.len() == b.len(), "File length changed");
            let mut input = open_regular(from, &a)?;
            let mut output = open_regular(to, &b)?;
            let mut remaining = a.len();
            while remaining > 0 {
                self.check()?;
                let n = remaining.min(buf.len() as u64) as usize;
                input.read_exact(&mut buf[..n])?;
                output.read_exact(&mut other[..n])?;
                ensure!(buf[..n] == other[..n], "Written data differs");
                self.verified.fetch_add(n as u64, Relaxed);
                remaining -= n as u64;
            }
        }
        unchanged(&a, from)?;
        unchanged(&b, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_mount_commit_is_verified_and_recoverable() -> Result<()> {
        let src = tempfile::tempdir()?;
        let dest = tempfile::tempdir_in("/dev/shm")?;
        if src.path().metadata()?.dev() == dest.path().metadata()?.dev() {
            return Ok(());
        }
        let folder = src.path().join("Nested");
        fs::create_dir(&folder)?;
        let data = vec![71; 1_500_000];
        let file = folder.join("data.bin");
        fs::write(&file, &data)?;
        symlink("../missing", folder.join("link"))?;
        let complete = dest.path().join("Nested/data.bin");
        let progress = Progress::default();
        let trash = src.path().join("recoverable");
        progress.move_with(std::slice::from_ref(&folder), dest.path(), |p| {
            assert_eq!(fs::read(&complete)?, data);
            assert_eq!(progress.verified.load(Relaxed), data.len() as u64);
            assert_eq!(
                fs::read_link(dest.path().join("Nested/link"))?,
                Path::new("../missing")
            );
            fs::rename(p, &trash)?;
            Ok(())
        })?;
        assert!(!folder.exists());
        assert_eq!(fs::read(trash.join("data.bin"))?, data);
        Ok(())
    }

    #[test]
    fn interrupted_or_unrecyclable_move_keeps_originals() -> Result<()> {
        let src = tempfile::tempdir()?;
        let dest = tempfile::tempdir_in("/dev/shm")?;
        if src.path().metadata()?.dev() == dest.path().metadata()?.dev() {
            return Ok(());
        }
        let p = src.path().join("source");
        fs::write(&p, b"keep me")?;
        let paths = std::slice::from_ref(&p);
        for interrupted in [true, false] {
            let progress = Progress::default();
            if interrupted {
                progress.cancel();
            } else {
                progress.unconfirmed();
            }
            assert!(
                progress
                    .move_with(paths, dest.path(), |_| panic!())
                    .is_err()
            );
            assert!(p.is_file());
            assert_eq!(fs::read_dir(dest.path())?.count(), 0);
        }
        assert!(
            Progress::default()
                .move_with(paths, dest.path(), |_| anyhow::bail!("no trash"))
                .is_err()
        );
        assert_eq!(fs::read(&p)?, b"keep me");
        assert_eq!(fs::read(dest.path().join("source"))?, b"keep me");
        Ok(())
    }

    #[test]
    fn detect_content_changes_and_reject_batch_conflicts_before_moving() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dest = tmp.path().join("dest");
        fs::create_dir(&dest)?;
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::write(&a, b"aaaa")?;
        fs::write(&b, b"bbbb")?;
        symlink("missing", dest.join("b"))?;
        let p = Progress::default();
        assert!(p.compare(&a, &b, &mut [0; 2], &mut [0; 2]).is_err());
        assert!(
            p.move_with(&[a.clone(), b.clone()], &dest, |_| panic!())
                .is_err()
        );
        assert!(a.is_file() && b.is_file());
        Ok(())
    }
}
