//! An explicit, bounded snapshot of the caller's open paths. Read only
//! procfs metadata. Never open, stat or canonicalize a descriptor's target.
use super::*;
use rustix::fs::{Mode, OFlags, RawDir, open, readlinkat_raw};
use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};

#[derive(Clone, Debug)]
pub enum Scope {
    Process(Identity),
    Path(PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Handle {
    Folder,
    Executable,
    File(u32),
}
#[derive(Debug)]
pub struct OpenPath {
    pub owner: Identity,
    pub handle: Handle,
    pub access: &'static str,
    pub path: PathBuf,
    pub deleted: bool,
}

#[derive(Default)]
pub struct OpenFiles {
    pub items: Vec<OpenPath>,
    pub skipped: usize,
    pub truncated: bool,
}

fn access(info: &str) -> &'static str {
    let Some(flags) = info
        .lines()
        .find_map(|line| u32::from_str_radix(line.strip_prefix("flags:")?.trim(), 8).ok())
    else {
        return "Open";
    };
    let flags = OFlags::from_bits_retain(flags);
    if flags.contains(OFlags::PATH) {
        return "Path only";
    }
    match flags & OFlags::ACCMODE {
        OFlags::RDWR => "Read + write",
        OFlags::WRONLY if flags.contains(OFlags::APPEND) => "Append",
        OFlags::WRONLY => "Write",
        OFlags::RDONLY => "Read",
        _ => "Open",
    }
}

struct Scan<'a> {
    scope: &'a Scope,
    result: OpenFiles,
    bytes: usize,
    remaining: usize,
}
impl Scan<'_> {
    fn record(&mut self, owner: Identity, handle: Handle, name: &Path) {
        if !name.is_absolute() {
            return; // Sockets, pipes and anonymous inodes have no filesystem path.
        }
        let raw = name.as_os_str().as_bytes();
        let removed = raw.strip_suffix(b" (deleted)");
        let path = Path::new(std::ffi::OsStr::from_bytes(removed.unwrap_or(raw)));
        if let Scope::Path(root) = self.scope
            && !path.starts_with(root)
            && !name.starts_with(root)
        {
            return;
        }
        if self.result.items.len() >= 4096 || self.bytes + raw.len() > 4 << 20 {
            self.result.truncated = true;
            self.remaining = 0;
            return;
        }
        self.bytes += raw.len();
        let access = match handle {
            Handle::Folder => "Working folder",
            Handle::Executable => "Executable",
            Handle::File(number) => {
                let meta = format!("/proc/{}/fdinfo/{number}", owner.pid);
                access(&string(meta, 1024).unwrap_or_default())
            }
        };
        self.result.items.push(OpenPath {
            owner,
            handle,
            access,
            path: name.to_owned(),
            deleted: removed.is_some(),
        });
    }

    fn process(&mut self, owner: Identity) -> Result<()> {
        let pid = owner.pid;
        for (key, kind) in [("cwd", Handle::Folder), ("exe", Handle::Executable)] {
            if let Ok(path) = fs::read_link(format!("/proc/{pid}/{key}")) {
                self.record(owner, kind, &path)
            }
        }
        let dir = open(
            format!("/proc/{pid}/fd"),
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut buf = [std::mem::MaybeUninit::uninit(); 8192];
        let mut target = [0u8; 4096];
        let mut entries = RawDir::new(&dir, &mut buf);
        let mut count = 0;
        while let Some(entry) = entries.next() {
            let entry = entry?;
            let name = entry.file_name();
            let Some(number) = name.to_str().ok().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == std::process::id() && number == dir.as_raw_fd() as u32 {
                continue;
            }
            if self.remaining == 0 || count >= 8192 {
                self.result.truncated = true;
                break;
            }
            self.remaining -= 1;
            count += 1;
            let Ok(n) = readlinkat_raw(&dir, name, &mut target[..]) else {
                continue;
            };
            if n >= target.len() {
                self.result.truncated = true;
                continue;
            }
            if target[..n].starts_with(b"/memfd:") {
                continue;
            }
            let before = self.result.items.len();
            self.record(
                owner,
                Handle::File(number),
                Path::new(std::ffi::OsStr::from_bytes(&target[..n])),
            );
            if self.result.items.len() > before {
                // An FD number can be reused while reading its access flags.
                let saved = &self.result.items[before].path;
                if !matches!(readlinkat_raw(&dir,name,&mut target[..]),Ok(size) if &target[..size] == saved.as_os_str().as_bytes())
                {
                    self.result.items.pop();
                    self.bytes -= n;
                }
            }
        }
        Ok(())
    }
}
impl OpenFiles {
    pub fn read(scope: &Scope, processes: &HashMap<u32, Process>) -> Result<Self> {
        let uid = rustix::process::geteuid().as_raw();
        let mut owners = match scope {
            Scope::Process(id) => {
                let p = processes
                    .get(&id.pid)
                    .filter(|p| p.id == *id)
                    .context("Process ended")?;
                ensure!(p.uid == uid, "This process belongs to another user");
                vec![*id]
            }
            Scope::Path(path) => {
                ensure!(path.is_absolute(), "Choose an absolute path");
                processes
                    .values()
                    .filter_map(|p| (p.uid == uid).then_some(p.id))
                    .collect()
            }
        };
        owners.sort_unstable_by_key(|id| id.pid);
        let mut scan = Scan {
            scope,
            result: Self::default(),
            bytes: 0,
            remaining: 131072,
        };
        for owner in owners {
            if scan.remaining == 0 {
                scan.result.truncated = true;
                break;
            }
            let start = scan.result.items.len();
            let result = scan.process(owner);
            if start == scan.result.items.len() && result.is_ok() && matches!(scope, Scope::Path(_))
            {
                continue;
            }
            // Ignore a PID that disappeared or changed ownership during the read.
            if service_process(owner.pid).is_none_or(|p| p.id != owner || p.uid != uid) {
                scan.result.items.truncate(start);
                if matches!(scope, Scope::Process(_)) {
                    anyhow::bail!("Process ended")
                }
                continue;
            }
            if let Err(err) = result {
                if matches!(scope, Scope::Process(_)) {
                    return Err(err.context("Cannot read open files"));
                }
                scan.result.skipped += 1;
            }
        }
        Ok(scan.result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_only_matching_paths_and_preserves_deleted_names() {
        let scope = Scope::Path("/mnt/backup".into());
        let mut s = Scan {
            scope: &scope,
            result: OpenFiles::default(),
            bytes: 0,
            remaining: 8,
        };
        for name in [
            "/mnt/backup",
            "/mnt/backup-old",
            "/mnt/backup/project/file (deleted)",
            "socket:[123]",
        ] {
            s.record(Identity::default(), Handle::Folder, Path::new(name))
        }
        assert_eq!(s.result.items.len(), 2);
        assert!(s.result.items[1].deleted);
        assert_eq!(access("pos:\t0\nflags:\t0102001\n"), "Append");
        assert_eq!(access("flags:\t0100002\n"), "Read + write");
    }
    #[test]
    fn isolated_file_reference_disappears_on_close_and_rejects_reused_pid() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_owned();
        let process = service_process(std::process::id()).unwrap();
        let id = process.id;
        let tasks = HashMap::from([(id.pid, process)]);
        let check = || {
            OpenFiles::read(&Scope::Path(path.clone()), &tasks)
                .unwrap()
                .items
        };
        let rows = check();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].handle, Handle::File(file.as_raw_fd() as u32));
        assert_eq!(rows[0].access, "Read + write");
        assert!(
            OpenFiles::read(
                &Scope::Process(Identity {
                    start: id.start + 1,
                    ..id
                }),
                &tasks
            )
            .is_err()
        );
        drop(file);
        assert!(check().is_empty());
    }
}
