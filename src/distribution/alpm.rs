//! Fast path for the stock Arch local database. This is read-only. Custom
//! roots, database revisions, concurrent transactions or unusual records
//! always go back to the package manager. Never open files named by packages.
use super::*;
use memchr::memmem;
use rayon::prelude::*;
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, ResolveFlags};
use std::{fs::File, io::Read, os::unix::fs::MetadataExt};

struct Local {
    db: File,
    dir: File,
    before: (i64, i64, i64, i64),
}

fn stamp(db: &File, local: &File) -> Option<(i64, i64, i64, i64)> {
    // The parent timestamp changes even when a transaction starts and
    // finishes (creating and removing db.lck) during one read.
    let a = db.metadata().ok()?;
    let b = local.metadata().ok()?;
    if rfs::statat(db, "db.lck", AtFlags::SYMLINK_NOFOLLOW).err() != Some(rustix::io::Errno::NOENT)
    {
        return None;
    }
    Some((a.ctime(), a.ctime_nsec(), b.ctime(), b.ctime_nsec()))
}

fn below(root: &File, path: &str, flags: OFlags) -> Option<File> {
    rfs::openat2(
        root,
        path,
        flags | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .ok()
    .map(File::from)
}
fn default_config(conf: &str) -> bool {
    // Only recognize an ordinary Arch configuration with optional
    // repository mirror lists. Delegate all other syntax to pacman-conf.
    let mut options = false;
    let mut seen = false;
    for raw in conf.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return false;
            }
            options = line[1..line.len() - 1]
                .trim()
                .eq_ignore_ascii_case("options");
            seen |= options;
            continue;
        }
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let key = key.trim();
        if key.eq_ignore_ascii_case("RootDir")
            || key.eq_ignore_ascii_case("DBPath")
            || key.eq_ignore_ascii_case("Include")
                && (options || value.trim() != "/etc/pacman.d/mirrorlist")
        {
            return false;
        }
    }
    seen
}
fn stock_layout() -> bool {
    let policy = crate::prefetch::Metadata::snapshot();
    let Some(file) = policy.file(Path::new("/etc/pacman.conf")) else {
        return false;
    };
    let mut config = String::new();
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() < 256 << 10)
        || file.take(256 << 10).read_to_string(&mut config).is_err()
        || config.len() >= 256 << 10
        || !default_config(&config)
    {
        return false;
    }
    if !config.contains("/etc/pacman.d/mirrorlist") {
        return true;
    }
    // Don't assume an included file is just servers if it changes sections
    // or includes more configuration.
    let Some(file) = policy.file(Path::new("/etc/pacman.d/mirrorlist")) else {
        return false;
    };
    config.clear();
    file.metadata()
        .is_ok_and(|m| m.is_file() && m.len() < 256 << 10)
        && file.take(256 << 10).read_to_string(&mut config).is_ok()
        && config.len() < 256 << 10
        && config.lines().map(str::trim).all(|line| {
            line.is_empty()
                || line.starts_with('#')
                || line
                    .split_once('=')
                    .is_some_and(|(key, _)| matches!(key.trim(), "Server" | "CacheServer"))
        })
}

impl Local {
    fn host() -> Option<Self> {
        if runner::executable("pacman")? != Path::new("/usr/bin/pacman") {
            return None;
        }
        let dir = Path::new("/var/lib/pacman");
        if !crate::prefetch::local_volume(dir) {
            return None;
        }
        if !stock_layout() {
            if runner::executable("pacman-conf")? != Path::new("/usr/bin/pacman-conf") {
                return None;
            }
            let config =
                system::query("pacman-conf", &["DBPath", "RootDir"], 2, 4096, &[0]).ok()?;
            if config.trim() != "DBPath = /var/lib/pacman/\nRootDir = /" {
                return None;
            }
        }
        Self::open(dir)
    }
    fn open(root: &Path) -> Option<Self> {
        let db = File::from(
            rfs::openat2(
                rfs::CWD,
                root,
                OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS,
            )
            .ok()?,
        );
        let dir = below(&db, "local", OFlags::DIRECTORY | OFlags::RDONLY)?;
        let before = stamp(&db, &dir)?;
        let s = Self { db, dir, before };
        let mut rev = vec![];
        s.read("ALPM_DB_VERSION", 64, &mut rev)?;
        matches!(&*rev, b"9\n" | b"9").then_some(s)
    }
    fn read(&self, path: &str, limit: usize, buf: &mut Vec<u8>) -> Option<()> {
        let file = below(&self.dir, path, OFlags::RDONLY)?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > limit as u64 {
            return None;
        }
        buf.clear();
        buf.reserve(meta.len() as usize + 1);
        file.take(limit as u64 + 1).read_to_end(buf).ok()?;
        (buf.len() as u64 == meta.len()).then_some(())
    }
    fn unchanged(&self) -> bool {
        stamp(&self.db, &self.dir) == Some(self.before)
    }
    fn paths(&self, field: &str) -> Option<Vec<String>> {
        let mut paths = Vec::new();
        let mut bytes = vec![std::mem::MaybeUninit::uninit(); 32 << 10];
        let mut entries = rfs::RawDir::new(&self.dir, &mut bytes);
        while let Some(entry) = entries.next() {
            let entry = entry.ok()?;
            let name = entry.file_name().to_str().ok()?;
            if matches!(name, "." | ".." | "ALPM_DB_VERSION") {
                continue;
            }
            if entry.file_type() != FileType::Directory || paths.len() >= 100_000 {
                return None;
            }
            paths.push(format!("{name}/{field}"));
        }
        Some(paths)
    }
    fn records<T: Send>(
        &self,
        paths: &[String],
        limit: usize,
        decode: impl Fn(&str, &[u8]) -> Option<T> + Sync,
    ) -> Option<Vec<T>> {
        let record = |buf: &mut Vec<u8>, path: &String| {
            self.read(path, limit, buf)?;
            decode(path.split_once('/')?.0, buf)
        };
        let rows: Vec<T> = if let Some(pool) = crate::catalog::query_pool() {
            pool.install(|| {
                paths
                    .par_iter()
                    .with_min_len(128)
                    .map_init(|| Vec::with_capacity(8192), record)
                    .collect::<Option<Vec<_>>>()
            })?
        } else {
            let mut buf = Vec::with_capacity(8192);
            paths
                .iter()
                .map(|path| record(&mut buf, path))
                .collect::<Option<_>>()?
        };
        self.unchanged().then_some(rows)
    }
    fn packages(&self) -> Option<Vec<Package>> {
        self.records(&self.paths("desc")?, 2 << 20, |dir, data| {
            let fields = std::str::from_utf8(data)
                .ok()?
                .split("\n\n")
                .filter_map(|s| s.split_once('\n'));
            let get = |key: &str| {
                fields
                    .clone()
                    .find_map(|(k, value)| (key == k).then_some(value))
            };
            let name = get("%NAME%")?;
            let version = get("%VERSION%")?;
            if !valid(Pacman, name) || dir.strip_prefix(name)?.strip_prefix('-')? != version {
                return None;
            }
            Some(Package::new(
                name,
                version,
                get("%DESC%").unwrap_or(""),
                "local",
                true,
            ))
        })
    }
    fn owners(&self, path: &str) -> Option<Vec<String>> {
        let path = path.strip_prefix('/')?.trim_end_matches('/');
        if path.is_empty() || path.contains(['\n', '\r']) {
            return None;
        }
        let needle = format!("\n{path}");
        let pattern = memmem::Finder::new(&needle);
        let paths = self.paths("files")?;
        // Like pacman -Qo, stop on an exact non-directory match. Look at
        // the most likely package first, particularly on a cold filesystem.
        // Never report a name unless its actual %FILES% record matches.
        let p = Path::new(path);
        let mut buf = Vec::new();
        let leaf = p.file_name()?.to_str()?;
        let stem = p.file_stem()?.to_str()?;
        for file in &paths {
            let dir = file.strip_suffix("/files")?;
            if !dir.starts_with(stem) {
                continue;
            }
            let Some(name) = dir.rsplitn(3, '-').nth(2) else {
                continue;
            };
            if (name == leaf
                || name == stem
                || matches!(name.strip_prefix(stem), Some("-git" | "-bin")))
                && valid(Pacman, name)
            {
                self.read(file, 32 << 20, &mut buf)?;
                if let Some(head) = buf.strip_prefix(b"%FILES%")
                    && pattern.find_iter(head).any(|pos| {
                        head[pos + needle.len()..].starts_with(b"\n")
                            && memmem::find(&head[..pos + 1], b"\n\n").is_none()
                    })
                {
                    return self.unchanged().then(|| vec![name.to_owned()]);
                }
            }
        }
        drop(buf);
        let records = self.records(&paths, 32 << 20, |dir, data| {
            if data.is_empty() {
                return Some(None);
            }
            let head = data.strip_prefix(b"%FILES%")?;
            if !head.starts_with(b"\n") {
                return None;
            }
            for pos in pattern.find_iter(head) {
                let rest = &head[pos + needle.len()..];
                if !(rest.starts_with(b"\n") || rest.starts_with(b"/\n")) {
                    continue;
                }
                if memmem::find(&head[..pos + 1], b"\n\n").is_some() {
                    break;
                }
                let name = dir.rsplitn(3, '-').nth(2)?;
                if !valid(Pacman, name) {
                    return None;
                }
                return Some(Some(name.to_owned()));
            }
            Some(None)
        })?;
        let mut names = records.into_iter().flatten().collect::<Vec<_>>();
        names.sort_unstable();
        names.dedup();
        Some(names)
    }
    fn manifest(&self, name: &str, version: &str) -> Option<files::Manifest> {
        if !valid(Pacman, name) || !system::safe_name(version) {
            return None;
        }
        let mut data = vec![];
        self.read(&format!("{name}-{version}/files"), 24 << 20, &mut data)?;
        if !self.unchanged() {
            return None;
        }
        if data.is_empty() {
            return Some(files::Manifest::default());
        }
        let list = std::str::from_utf8(&data)
            .ok()?
            .strip_prefix("%FILES%\n")?
            .split("\n\n")
            .next()?;
        Some(files::Manifest::relative(list))
    }
}
pub(super) fn packages() -> Option<Vec<Package>> {
    Local::host()?.packages()
}
pub(super) fn owners(path: &str) -> Option<Vec<String>> {
    Local::host()?
        .owners(path)
        .filter(|items| !items.is_empty())
}
pub(super) fn manifest(p: &Package) -> Option<files::Manifest> {
    Local::host()?.manifest(&p.name, &p.version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, time::Instant};

    #[test]
    fn custom_pacman_locations_are_not_assumed() {
        assert!(default_config(
            "[options]\n#DBPath = /tmp/x\n[core]\nInclude = /etc/pacman.d/mirrorlist"
        ));
        for option in [
            "RootDir=/other",
            "DBPath = /tmp/db",
            "Include = /tmp/other",
            "Include = /etc/pacman.d/mirrorlist",
        ] {
            assert!(!default_config(&format!("[options]\n{option}")));
        }
    }
    #[test]
    fn shared_directories_and_exact_file_owners() -> Result<()> {
        let t = tempfile::tempdir()?;
        let db = t.path().join("local");
        fs::create_dir(&db)?;
        fs::write(db.join("ALPM_DB_VERSION"), b"9\n")?;
        for (name, file) in [("code-app", "bin/code"), ("code-app-git", "bin/code-debug")] {
            let dir = db.join(format!("{name}-1.2-4"));
            fs::create_dir(&dir)?;
            fs::write(
                dir.join("desc"),
                format!("%NAME%\n{name}\n\n%VERSION%\n1.2-4\n\n%DESC%\nCode editor\n\n"),
            )?;
            fs::write(
                dir.join("files"),
                format!("%FILES%\nbin/\n{file}\n\n%BACKUP%\nbin/fake\n"),
            )?;
        }
        let open = || Local::open(t.path()).unwrap();
        assert_eq!(open().packages().unwrap().len(), 2);
        assert_eq!(
            open().owners("/bin/").unwrap(),
            ["code-app", "code-app-git"]
        );
        assert_eq!(open().owners("/bin/code").unwrap(), ["code-app"]);
        assert!(open().owners("/bin/fake").unwrap().is_empty());
        assert!(open().owners("/bin/cod").unwrap().is_empty());
        let list = open().manifest("code-app", "1.2-4").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list.path(0), Some("/bin/"));
        assert_eq!(list.path(1), Some("/bin/code"));
        let before = open();
        fs::write(t.path().join("db.lck"), b"")?;
        assert!(Local::open(t.path()).is_none());
        std::thread::sleep(std::time::Duration::from_millis(5));
        fs::remove_file(t.path().join("db.lck"))?;
        assert!(before.packages().is_none());
        let file = db.join("code-app-1.2-4/files");
        fs::remove_file(&file)?;
        symlink("../code-app-git-1.2-4/files", &file)?;
        assert!(open().owners("/bin/code").is_none());
        assert!(open().manifest("code-app", "1.2-4").is_none());
        fs::write(db.join("ALPM_DB_VERSION"), b"10\n")?;
        assert!(Local::open(t.path()).is_none());
        Ok(())
    }

    #[test]
    #[ignore = "compares with the read-only Arch host inventory"]
    fn alpm_cost() -> Result<()> {
        let io = || {
            let text = fs::read_to_string("/proc/self/io").unwrap_or_default();
            text.lines()
                .find_map(|line| line.strip_prefix("read_bytes: ")?.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let now = Instant::now();
        let mut rows = packages().context("Host database not supported")?;
        let listing = now.elapsed();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        let now = Instant::now();
        let mut cli = parse::arch(
            &system::query("pacman", &["-Qs", "--color", "never"], 12, 40 << 20, &[0])?,
            Page::Installed,
        );
        let cli_time = now.elapsed();
        cli.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(rows.len(), cli.len());
        for (a, b) in rows.iter().zip(&cli) {
            assert_eq!((&a.name, &a.version), (&b.name, &b.version));
        }
        eprintln!(
            "{} installed records · direct {listing:?} · pacman {cli_time:?}",
            rows.len()
        );
        for target in [
            "/usr/bin/pacman",
            "/usr/bin/bash",
            "/etc/pacman.conf",
            "/usr/bin/ls",
            "/usr/share/locale/",
            "/usr/bin/",
        ] {
            let now = Instant::now();
            let before = io();
            let got = owners(target).context("Host manifest unsupported")?;
            let direct = now.elapsed();
            eprintln!("read {} bytes from disk", io() - before);
            let now = Instant::now();
            let text = system::query("pacman", &["-Qoq", "--", target], 12, 8 << 20, &[0])?;
            let mut expected = text.lines().collect::<Vec<_>>();
            expected.sort_unstable();
            let cli = now.elapsed();
            eprintln!(
                "{target} · {} owners · direct {direct:?} · pacman {cli:?}",
                got.len()
            );
            assert_eq!(got.len(), expected.len());
            for (a, b) in got.iter().zip(expected) {
                assert_eq!(a, b)
            }
        }
        for name in ["pacman", "bash", "glibc"] {
            let Some(pkg) = rows.iter().find(|p| p.name.as_ref() == name) else {
                continue;
            };
            let now = Instant::now();
            let got = manifest(pkg).context("Missing manifest")?;
            let direct = now.elapsed();
            let now = Instant::now();
            let text = system::query("pacman", &["-Qlq", "--", name], 12, 24 << 20, &[0])?;
            let cli = now.elapsed();
            eprintln!(
                "{name} · {} files · direct {direct:?} · pacman {cli:?}",
                got.len()
            );
            assert_eq!(got.len(), text.lines().count());
            for (i, path) in text.lines().enumerate() {
                assert_eq!(got.path(i), Some(path))
            }
        }
        Ok(())
    }
}
