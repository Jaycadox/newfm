//! Freedesktop Trash. Keep the on-disk payload path as the row identity so
//! previews, copies and duplicate original names work without a GVfs daemon.
use crate::files::{self, Entry, Snapshot};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::Read,
    os::unix::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
};

pub fn place() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        files::xdg("XDG_DATA_HOME", ".local/share")
            .with_file_name("Trash")
            .join("files")
    })
}

fn owned(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.uid() == rustix::process::getuid().as_raw())
}

// Maps each payload directory to the base of relative Path= entries.
fn bins() -> HashMap<PathBuf, PathBuf> {
    let mut bins = HashMap::new();
    let mut add = |base: PathBuf, top: &Path| {
        if owned(&base) && owned(&base.join("files")) && owned(&base.join("info")) {
            bins.insert(base.join("files"), top.to_owned());
        }
    };
    add(place().parent().unwrap().to_owned(), Path::new(""));
    let uid = rustix::process::getuid().as_raw();
    for line in fs::read_to_string("/proc/self/mountinfo")
        .unwrap_or_default()
        .lines()
    {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut parts = right.split_whitespace();
        let kind = parts.next().unwrap_or_default();
        let source = parts.next().unwrap_or_default();
        if !(source.starts_with("/dev/") || matches!(kind, "zfs" | "btrfs" | "fuseblk"))
            || matches!(kind, "squashfs" | "iso9660")
        {
            continue;
        }
        let Some(top) = left.split_whitespace().nth(4) else {
            continue;
        };
        let top = PathBuf::from(crate::storage::decoded(top));
        let shared = top.join(".Trash");
        if shared
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0)
        {
            add(shared.join(uid.to_string()), &top);
        }
        add(top.join(format!(".Trash-{uid}")), &top);
    }
    bins
}
fn info(path: &Path) -> Result<PathBuf> {
    let mut name = path.file_name().context("Missing trash name")?.to_owned();
    name.push(".trashinfo");
    Ok(path
        .parent()
        .and_then(Path::parent)
        .context("Invalid trash path")?
        .join("info")
        .join(name))
}
fn original(path: &Path, top: &Path) -> Result<PathBuf> {
    let f = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(info(path)?)?;
    ensure!(f.metadata()?.is_file(), "Invalid trash record");
    let mut text = String::new();
    f.take(65536).read_to_string(&mut text)?;
    let mut lines = text.lines();
    ensure!(lines.next() == Some("[Trash Info]"), "Invalid trash record");
    let value = lines
        .find_map(|l| l.strip_prefix("Path="))
        .context("Missing original path")?;
    let bytes = percent_encoding::percent_decode_str(value).collect::<Vec<_>>();
    let dest = PathBuf::from(OsString::from_vec(bytes));
    ensure!(
        dest.file_name().is_some() && !dest.components().any(|c| c == Component::ParentDir),
        "Invalid original path"
    );
    ensure!(
        !top.as_os_str().is_empty() || dest.is_absolute(),
        "Expected absolute trash path"
    );
    let dest = top.join(dest);
    ensure!(
        top.as_os_str().is_empty() || dest.starts_with(top),
        "Original path is outside its volume"
    );
    Ok(dest)
}
fn list(roots: &HashMap<PathBuf, PathBuf>, live: impl Fn() -> bool) -> Result<Vec<Entry>> {
    let mut entries = vec![];
    for (files, top) in roots {
        for item in fs::read_dir(files)? {
            ensure!(live(), "Scan superseded");
            let path = item?.path();
            // Never include unrelated files manually placed in the payload directory.
            if !info(&path)?.symlink_metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            let mut e = Entry::read(path);
            if let Ok(dest) = original(&e.path, top) {
                e.name = files::label(&dest);
                e.lower = e.name.to_lowercase();
                e.ext = dest
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase();
            }
            entries.push(e);
        }
    }
    Ok(entries)
}
pub fn scan(live: impl Fn() -> bool) -> Result<Snapshot> {
    Ok(Arc::new(list(&bins(), live)?))
}
pub fn restore(paths: &[PathBuf]) -> Result<()> {
    restore_from(paths, &bins())
}
fn restore_from(paths: &[PathBuf], roots: &HashMap<PathBuf, PathBuf>) -> Result<()> {
    for path in paths {
        let top = roots
            .get(path.parent().context("Missing trash folder")?)
            .context("Trash location is no longer available")?;
        let dest = original(path, top)?;
        files::move_new(path, &dest)
            .with_context(|| format!("Cannot restore to {}", dest.display()))?;
        fs::remove_file(info(path)?)?;
    }
    Ok(())
}

type Identity = (u64, u64, i64);
fn identity(path: &Path) -> Result<Identity> {
    let m = path
        .symlink_metadata()
        .with_context(|| format!("Cannot inspect {}", path.display()))?;
    Ok((m.dev(), m.ino(), files::stamp(&m)))
}

#[derive(Default)]
pub struct Removal {
    pub paths: Vec<PathBuf>,
    pub clear: bool,
    pub trashed: bool,
    checks: Vec<(Identity, Option<Identity>)>,
}
impl Removal {
    pub fn new(paths: Vec<PathBuf>, clear: bool, trashed: bool) -> Self {
        Self {
            paths,
            clear,
            trashed: trashed || clear,
            checks: vec![],
        }
    }
    pub fn prepare(&mut self) -> Result<()> {
        self.snapshot(&if self.trashed { bins() } else { HashMap::new() })
    }
    fn snapshot(&mut self, roots: &HashMap<PathBuf, PathBuf>) -> Result<()> {
        if self.clear {
            self.paths = list(roots, || true)?.into_iter().map(|e| e.path).collect();
        }
        ensure!(!self.paths.is_empty(), "Trash is empty");
        for path in &self.paths {
            let record = if self.trashed {
                ensure!(
                    path.parent().is_some_and(|p| roots.contains_key(p)),
                    "Trash location changed"
                );
                Some(identity(&info(path)?)?)
            } else {
                None
            };
            self.checks.push((identity(path)?, record));
        }
        Ok(())
    }
    pub fn run(&self) -> Result<()> {
        ensure!(
            self.paths.len() == self.checks.len(),
            "Unconfirmed deletion"
        );
        let mounts: Vec<_> = fs::read_to_string("/proc/self/mountinfo")?
            .lines()
            .filter_map(|l| l.split_whitespace().nth(4))
            .map(crate::storage::decoded)
            .map(PathBuf::from)
            .collect();
        for (path, (expected, record)) in self.paths.iter().zip(&self.checks) {
            ensure!(
                identity(path)? == *expected,
                "Item changed since confirmation: {}",
                path.display()
            );
            if let Some(id) = record {
                ensure!(identity(&info(path)?)? == *id, "Trash record changed");
            }
            let meta = path.symlink_metadata()?;
            if meta.is_dir() {
                let real = path.canonicalize()?;
                ensure!(
                    !mounts.iter().any(|mount| mount.starts_with(&real)),
                    "Cannot delete a folder containing a mounted volume"
                );
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
            .with_context(|| format!("Cannot delete {}", path.display()))?;
            if record.is_some() {
                fs::remove_file(info(path)?)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn fixture(dir: &Path) -> Result<(PathBuf, HashMap<PathBuf, PathBuf>)> {
        let files = dir.join("Trash/files");
        fs::create_dir_all(&files)?;
        fs::create_dir_all(dir.join("Trash/info"))?;
        let path = files.join("old.2.txt");
        fs::write(&path, "old")?;
        fs::write(
            info(&path)?,
            "[Trash Info]\nPath=Old%20file.txt\nDeletionDate=2026-01-01T12:00:00\n",
        )?;
        Ok((path, HashMap::from([(files, dir.to_owned())])))
    }
    #[test]
    fn restore_honors_original_name_and_never_overwrites() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (path, roots) = fixture(temp.path())?;
        let dest = temp.path().join("Old file.txt");
        assert_eq!(list(&roots, || true)?[0].name, "Old file.txt");
        fs::write(&dest, "new")?;
        assert!(restore_from(std::slice::from_ref(&path), &roots).is_err());
        assert_eq!(fs::read_to_string(&dest)?, "new");
        assert!(info(&path)?.is_file());
        fs::remove_file(&dest)?;
        restore_from(std::slice::from_ref(&path), &roots)?;
        assert_eq!(fs::read_to_string(dest)?, "old");
        assert!(!info(&path)?.exists());
        Ok(())
    }
    #[test]
    fn clearing_only_removes_confirmed_entries_and_never_follows_links() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (path, roots) = fixture(temp.path())?;
        let dir = path.with_file_name("dir");
        fs::create_dir(&dir)?;
        let outside = temp.path().join("keep");
        fs::write(&outside, "keep")?;
        symlink(&outside, dir.join("link"))?;
        fs::copy(info(&path)?, info(&dir)?)?;
        let stray = path.with_file_name("untracked");
        fs::write(&stray, "unrelated")?;
        let mut clear = Removal::new(vec![], true, true);
        clear.snapshot(&roots)?;
        let late = path.with_file_name("later");
        fs::write(&late, "late")?;
        fs::copy(info(&path)?, info(&late)?)?;
        clear.run()?;
        assert!(outside.exists() && stray.exists() && late.exists() && info(&late)?.exists());
        assert!(!dir.exists() && !path.exists() && !info(&dir)?.exists() && !info(&path)?.exists());
        Ok(())
    }
    #[test]
    fn reject_traversal_and_replaced_targets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (path, roots) = fixture(temp.path())?;
        fs::write(info(&path)?, "[Trash Info]\nPath=%2E%2E/escape\n")?;
        assert!(restore_from(std::slice::from_ref(&path), &roots).is_err());
        let mut request = Removal::new(vec![path.clone()], false, true);
        request.snapshot(&roots)?;
        fs::rename(&path, path.with_file_name("moved"))?;
        fs::write(&path, "replacement")?;
        assert!(request.run().is_err());
        assert_eq!(fs::read_to_string(path)?, "replacement");
        Ok(())
    }
}
