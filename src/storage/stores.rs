//! Saved connections are names and validated locations only. An entry is
//! online only while its mount is in the kernel or GVfs inventory. Reading
//! this file never opens a remote directory or launches a connection.
mod address;
mod connect;
mod discovery;
pub(crate) mod remote;
use super::Volume;
use crate::{catalog, files::xdg};
pub(crate) use address::{Address, Protocol};
use anyhow::{Context, Result, ensure};
pub(crate) use connect::connect;
pub(crate) use discovery::{Suggestion, advertised, local};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, PartialEq, Eq, Debug, Deserialize, Serialize)]
pub struct Store {
    pub label: String,
    pub uri: String,
    #[serde(default)]
    pub read_only: bool,
    // Only a path below the desktop's GVfs bridge, never an absolute path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bridge: Option<PathBuf>,
}

pub fn runtime() -> Result<PathBuf> {
    let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("No desktop session")?);
    ensure!(
        path.is_absolute() && path != Path::new("/"),
        "Invalid desktop session"
    );
    Ok(path)
}
fn direct(runtime: &Path, key: &str) -> PathBuf {
    runtime.join("newfm").join("stores").join(key)
}
impl Store {
    pub fn new(a: &Address, label: &str, read_only: bool) -> Result<Self> {
        let label = label.trim();
        let s = Self {
            label: if label.is_empty() {
                a.name()
            } else {
                label.to_owned()
            },
            uri: a.uri.clone(),
            read_only: read_only && a.protocol.managed(),
            bridge: None,
        };
        s.address()?;
        Ok(s)
    }
    pub fn address(&self) -> Result<Address> {
        let a = Address::read(&self.uri, Protocol::Ssh)?;
        ensure!(a.uri == self.uri, "Invalid saved address");
        ensure!(
            !self.label.is_empty()
                && self.label.chars().count() <= 100
                && !self.label.chars().any(char::is_control),
            "Choose a name under 100 characters"
        );
        ensure!(
            !self.read_only || a.protocol.managed(),
            "Use SSH or a cloud remote for read-only mounts"
        );
        if let Some(b) = &self.bridge {
            ensure!(
                !a.protocol.managed()
                    && !b.as_os_str().is_empty()
                    && b.as_os_str().len() <= 4096
                    && b.components().all(|c| matches!(c, Component::Normal(_))),
                "Invalid desktop mount"
            );
        }
        Ok(a)
    }
    pub fn key(&self) -> String {
        blake3::hash(self.uri.as_bytes()).to_hex()[..32].to_owned()
    }
    pub fn ssh(&self) -> bool {
        self.uri.starts_with("ssh://") || self.uri.starts_with("sftp://")
    }
    pub fn destination(&self, run: &Path) -> Option<(PathBuf, PathBuf)> {
        if let Some(bridge) = &self.bridge {
            let base = run.join("gvfs");
            let name = bridge.components().next()?;
            Some((base.join(name), base.join(bridge)))
        } else if self.address().ok()?.protocol.managed() {
            let path = direct(run, &self.key());
            Some((path.clone(), path))
        } else {
            None
        }
    }
    pub fn edited(&self, mut new: Self) -> Self {
        if self.uri == new.uri {
            new.bridge = self.bridge.clone()
        }
        new
    }
}

fn location() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("stores-v1.json")
}
fn read(path: &Path) -> Result<Vec<Store>> {
    let file = match fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let info = file.metadata()?;
    ensure!(
        info.is_file()
            && info.len() <= 1 << 20
            && info.uid() == rustix::process::geteuid().as_raw()
            && info.mode() & 0o022 == 0,
        "Check the permissions of your connections file"
    );
    let list: Vec<Store> = serde_json::from_reader(std::io::Read::take(file, 1 << 20))
        .context("Cannot read saved connections")?;
    ensure!(list.len() <= 128);
    for s in &list {
        s.address()?;
    }
    Ok(list)
}
pub(crate) fn saved() -> Vec<Store> {
    read(&location()).unwrap_or_default()
}
pub(crate) fn save(previous: Option<&Store>, next: Option<&Store>) -> Result<()> {
    commit(&location(), previous, next)
}
fn commit(path: &Path, previous: Option<&Store>, next: Option<&Store>) -> Result<()> {
    let parent = path.parent().context("Invalid connection directory")?;
    fs::create_dir_all(parent)?;
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    // A second window may be finishing an unrelated edit. Wait on this
    // worker for its atomic publish, then validate against the latest list.
    let started = std::time::Instant::now();
    let mut delay = 1;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock)
                if started.elapsed() < std::time::Duration::from_secs(2) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delay));
                delay = (delay * 2).min(20)
            }
            Err(e) => return Err(e).context("Another window is saving connections. Try again."),
        }
    }
    let outcome = commit_locked(path, parent, previous, next);
    // Unlock explicitly even after a validation error. A concurrent fork
    // may still have the same file description until the following exec.
    lock.unlock()?;
    outcome
}
fn commit_locked(
    path: &Path,
    parent: &Path,
    previous: Option<&Store>,
    next: Option<&Store>,
) -> Result<()> {
    let mut list = read(path)?;
    let index = if let Some(old) = previous {
        let i = list
            .iter()
            .position(|s| s == old)
            .context("This connection changed in another window. Reopen it.")?;
        list.remove(i);
        i
    } else {
        list.len()
    };
    if let Some(new) = next {
        new.address()?;
        ensure!(list.len() < 128, "Too many saved connections");
        ensure!(
            list.iter().all(|p| p.uri != new.uri),
            "This address is already saved"
        );
        list.insert(index, new.clone());
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let bytes = serde_json::to_vec_pretty(&list)?;
    ensure!(bytes.len() <= 1 << 20);
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub(super) fn merge(list: &mut Vec<Volume>, table: &str) {
    let stores = saved();
    let run = runtime().ok();
    merge_at(list, table, &stores, run.as_deref())
}
fn merge_at(list: &mut Vec<Volume>, table: &str, stores: &[Store], run: Option<&Path>) {
    if stores.is_empty() {
        return;
    }
    let mut used = std::collections::HashSet::new();
    let mut additions = vec![];
    for profile in stores {
        let Ok(a) = profile.address() else { continue };
        let pair = run.and_then(|r| profile.destination(r));
        let bound = pair.as_ref().and_then(|(root, folder)| {
            list.iter()
                .enumerate()
                .find(|(_, v)| {
                    v.network
                        && v.path.as_ref() == Some(root)
                        && (if a.protocol.managed() {
                            v.device == format!("newfm-{}", a.key())
                                && v.fs
                                    == if a.protocol == Protocol::Ssh {
                                        "fuse.sshfs"
                                    } else {
                                        "fuse.rclone"
                                    }
                                && (!profile.read_only
                                    || table.lines().any(|line| {
                                        let mut fields = line.split_whitespace();
                                        fields.nth(4).is_some_and(|p| {
                                            Path::new(&crate::storage::decoded(p)) == root
                                        }) && fields
                                            .next()
                                            .is_some_and(|opts| opts.split(',').any(|v| v == "ro"))
                                    }))
                        } else {
                            v.gvfs
                        })
                })
                .map(|(i, v)| (i, v, folder))
        });
        let mut v = if let Some((i, original, folder)) = bound {
            used.insert(i);
            let mut v = original.clone();
            if Some(folder) != original.path.as_ref() {
                v.index_target = catalog::manual::Target::detect(folder, table).map(Arc::new);
                v.path = Some(folder.to_owned());
            }
            v
        } else {
            Volume {
                network: true,
                id: format!("saved:{}", profile.key()),
                ..Default::default()
            }
        };
        v.name = profile.label.clone();
        v.model = a.caption();
        v.fs = a.protocol.title().into();
        v.store = Some(Arc::new(profile.clone()));
        additions.push(v)
    }
    // Don't show a second raw FUSE or GVfs row below its saved name.
    let mut pos = 0;
    list.retain(|_| {
        pos += 1;
        !used.contains(&(pos - 1))
    });
    list.extend(additions);
    list.sort_by_key(Volume::rank);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Store {
        Store::new(
            &Address::read("user@home:/photos", Protocol::Ssh).unwrap(),
            "My Photos",
            true,
        )
        .unwrap()
    }
    #[test]
    fn concurrent_windows_keep_independent_connections() -> Result<()> {
        let t = tempfile::tempdir()?;
        let path = t.path().join("stores");
        let barrier = std::sync::Barrier::new(12);
        std::thread::scope(|scope| {
            for index in 0..12 {
                let (barrier, path) = (&barrier, &path);
                scope.spawn(move || {
                    let endpoint = Address::read(&format!("test-{index}"), Protocol::Ssh).unwrap();
                    let entry = Store::new(&endpoint, "", false).unwrap();
                    barrier.wait();
                    commit(path, None, Some(&entry)).unwrap()
                });
            }
        });
        assert_eq!(read(&path)?.len(), 12);
        Ok(())
    }
    #[test]
    fn private_atomic_profiles_preserve_unrelated_entries_and_edits() -> Result<()> {
        let t = tempfile::tempdir()?;
        let path = t.path().join("stores");
        let a = sample();
        commit(&path, None, Some(&a))?;
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o600);
        assert!(commit(&path, None, Some(&a)).is_err());
        let b = Store::new(&Address::read("other", Protocol::Ssh)?, "", false)?;
        commit(&path, None, Some(&b))?;
        let mut renamed = a.clone();
        renamed.label = "Renamed".into();
        commit(&path, Some(&a), Some(&renamed))?;
        assert!(commit(&path, Some(&a), None).is_err());
        assert_eq!(read(&path)?, vec![renamed.clone(), b.clone()]);
        commit(&path, Some(&renamed), None)?;
        assert_eq!(read(&path)?, vec![b]);
        fs::write(&path, "not a config")?;
        assert!(commit(&path, None, Some(&a)).is_err());
        assert_eq!(fs::read_to_string(&path)?, "not a config");
        Ok(())
    }
    #[test]
    fn a_stale_directory_or_a_different_mount_is_never_a_connection() {
        let a = sample();
        let run = Path::new("/run/user/123");
        let base = direct(run, &a.key());
        let mounted = Volume {
            path: Some(base.clone()),
            network: true,
            fs: "fuse.sshfs".into(),
            device: format!("newfm-{}", a.key()),
            ..Default::default()
        };
        for active in [true, false] {
            let mut raw = mounted.clone();
            if !active {
                raw.device = "some-other-device".into();
            }
            let mut v = vec![raw];
            let table = format!(
                "1 1 0:4 / {} ro - fuse.sshfs newfm-{} ro",
                base.display(),
                a.key()
            );
            merge_at(&mut v, &table, std::slice::from_ref(&a), Some(run));
            assert_eq!(v.len(), if active { 1 } else { 2 });
            let saved = v.iter().find(|v| v.store.is_some()).unwrap();
            assert_eq!(saved.path.is_some(), active);
            assert_eq!(saved.name, "My Photos");
        }
        let mut v = vec![];
        merge_at(&mut v, "", &[a], Some(run));
        assert!(v[0].path.is_none());
    }
}
