//! Linux file properties. All metadata reads and permission changes run off the UI thread.
use super::{HashSet, PathBuf, bytes, config, fs, home, stamp, terminal};
use anyhow::{Context as _, Result, ensure};
use rustix::fs::{Mode, OFlags};
use std::{
    io::Read,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::Path,
};
use terminal::ProgramTerminal;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Launch {
    pub arguments: String,
    pub directory: String,
    pub terminal: Option<ProgramTerminal>,
}

impl Launch {
    pub fn args(&self) -> Result<Vec<String>> {
        ensure!(
            !self.arguments.contains('\0'),
            "Arguments cannot contain a null character"
        );
        shell_words::split(&self.arguments).context("Check the quotes in the launch arguments")
    }
    pub fn cwd(&self, path: &Path) -> Result<PathBuf> {
        let parent = path.parent().unwrap_or(Path::new("/"));
        let dir = match self.directory.as_str() {
            "" => parent.to_owned(),
            "~" => home(),
            s if s.starts_with("~/") => home().join(&s[2..]),
            s => parent.join(s),
        };
        ensure!(
            dir.is_dir(),
            "Working directory does not exist or is inaccessible"
        );
        Ok(dir)
    }
}

// Keep arguments out of the shared settings file and never inherit them from
// another file copied over this path. Tempfiles are private (0600).
fn profile_path(path: &Path) -> PathBuf {
    config().with_file_name("launch").join(
        blake3::hash(path.as_os_str().as_encoded_bytes())
            .to_hex()
            .as_str(),
    )
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Profile {
    dev: u64,
    ino: u64,
    launch: Launch,
}
pub fn profile(path: &Path, meta: &fs::Metadata) -> Result<Launch> {
    let data = match fs::read(profile_path(path)) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Launch::default()),
        Err(e) => return Err(e.into()),
    };
    let p: Profile = serde_json::from_slice(&data)?;
    Ok(if (p.dev, p.ino) == (meta.dev(), meta.ino()) {
        p.launch
    } else {
        Launch::default()
    })
}
fn save_profile(target: &Target, launch: &Launch) -> Result<()> {
    let path = profile_path(&target.path);
    if launch == &Launch::default() {
        match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => return Ok(()),
        }
    }
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(
        file.as_file(),
        &Profile {
            dev: target.meta.dev(),
            ino: target.meta.ino(),
            launch: launch.clone(),
        },
    )?;
    file.persist(path)?;
    Ok(())
}

pub struct Target {
    pub path: PathBuf,
    pub meta: fs::Metadata,
}
impl Target {
    pub fn mode(&self) -> u32 {
        self.meta.mode() & 0o7777
    }
    fn checked(&self) -> Result<fs::File> {
        // O_PATH works even for mode 000. Pin the inode and never chmod a symlink target.
        let file = fs::File::from(rustix::fs::open(
            &self.path,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let now = file.metadata()?;
        ensure!(
            (now.is_dir() || now.is_file())
                && now.dev() == self.meta.dev()
                && now.ino() == self.meta.ino()
                && stamp(&now) == stamp(&self.meta),
            "File changed. Reopen Properties and try again."
        );
        Ok(file)
    }
}

pub fn octal(text: &str) -> Option<u32> {
    let digits = if text.len() == 4 {
        text.strip_prefix('0')?
    } else {
        text
    };
    if digits.len() != 3 || !digits.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
        return None;
    }
    u32::from_str_radix(digits, 8).ok()
}

#[derive(Default, Clone, Copy)]
pub struct Changes {
    pub mask: u32,
    pub bits: u32,
}
impl Changes {
    pub fn apply(self, old: u32) -> u32 {
        (old & !self.mask) | (self.bits & self.mask)
    }
    pub fn set(&mut self, mask: u32, bits: u32) {
        self.mask |= mask;
        self.bits = (self.bits & !mask) | (bits & mask);
    }
}
pub struct Info {
    pub targets: Vec<Target>,
    pub all: u32,
    pub any: u32,
    pub editable: bool,
    pub folders: usize,
    pub launch: Option<Launch>,
    pub details: Vec<(&'static str, String)>,
    pub owner: String,
    pub group: String,
}
fn account(file: &str, id: u32) -> String {
    fs::read_to_string(file)
        .ok()
        .and_then(|s| {
            s.lines().find_map(|line| {
                let mut parts = line.split(':');
                let name = parts.next()?;
                (parts.nth(1)?.parse::<u32>().ok()? == id).then(|| name.to_owned())
            })
        })
        .unwrap_or_else(|| id.to_string())
}
fn date(t: std::io::Result<std::time::SystemTime>) -> String {
    t.map(|v| {
        chrono::DateTime::<chrono::Local>::from(v)
            .format("%d %b %Y  %H:%M:%S")
            .to_string()
    })
    .unwrap_or_else(|_| "—".into())
}
pub fn load(paths: Vec<PathBuf>) -> Result<Info> {
    ensure!(!paths.is_empty(), "Select an item first");
    let targets = paths
        .into_iter()
        .map(|path| {
            let meta = fs::symlink_metadata(&path).with_context(|| path.display().to_string())?;
            Ok(Target { path, meta })
        })
        .collect::<Result<Vec<_>>>()?;
    let first = &targets[0];
    let m = &first.meta;
    let mut all = 0o7777;
    let mut any = 0;
    let mut size = 0u64;
    let mut editable = true;
    let uid = rustix::process::geteuid().as_raw();
    for t in &targets {
        all &= t.mode();
        any |= t.mode();
        if t.meta.is_file() {
            size = size.saturating_add(t.meta.len());
        }
        editable &= (t.meta.is_file() || t.meta.is_dir()) && (uid == 0 || uid == t.meta.uid());
    }
    let owner = if targets.iter().all(|t| t.meta.uid() == m.uid()) {
        account("/etc/passwd", m.uid())
    } else {
        "Mixed".into()
    };
    let group = if targets.iter().all(|t| t.meta.gid() == m.gid()) {
        account("/etc/group", m.gid())
    } else {
        "Mixed".into()
    };
    let folders = targets.iter().filter(|t| t.meta.is_dir()).count();
    let mut launch = None;
    let mut details = vec![];
    if targets.len() == 1 {
        let path = &first.path;
        let mut kind = if m.is_dir() {
            "Folder"
        } else if m.is_symlink() {
            "Symbolic link"
        } else if m.is_file() {
            "File"
        } else {
            "Special file"
        };
        if m.is_symlink() {
            details.push(("Target", fs::read_link(path)?.display().to_string()));
        }
        if m.is_file() && m.len() >= 2 {
            let mut buf = [0; 4];
            if let Ok(fd) = rustix::fs::open(
                path,
                OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) && fs::File::from(fd).read(&mut buf).is_ok()
                && (buf == *b"\x7fELF" || buf.starts_with(b"#!"))
            {
                kind = if buf[0] == 127 {
                    "ELF binary"
                } else {
                    "Script"
                };
                launch = Some(profile(path, m)?);
            }
        }
        details.insert(0, ("Type", kind.into()));
        details.extend([
            ("Size", format!("{}  ·  {} bytes", bytes(m.len()), m.len())),
            ("On disk", bytes(m.blocks() * 512)),
            ("Modified", date(m.modified())),
            ("Created", date(m.created())),
            ("Accessed", date(m.accessed())),
            ("Owner", format!("{}  ·  UID {}", owner, m.uid())),
            ("Group", format!("{}  ·  GID {}", group, m.gid())),
            ("Inode", format!("{}  ·  {} links", m.ino(), m.nlink())),
        ]);
    } else {
        details.extend([
            ("Folders", folders.to_string()),
            (
                "Files",
                targets
                    .iter()
                    .filter(|t| t.meta.is_file())
                    .count()
                    .to_string(),
            ),
            ("Selected files", bytes(size)),
            ("Owner", owner.clone()),
            ("Group", group.clone()),
        ]);
    }
    Ok(Info {
        targets,
        all,
        any,
        editable,
        folders,
        launch,
        details,
        owner,
        group,
    })
}
pub fn apply(info: &Info, changes: Changes, launch: Option<Launch>) -> Result<()> {
    let save = launch != info.launch;
    if save && let Some(profile) = &launch {
        profile.args()?;
        profile.cwd(&info.targets[0].path)?;
    }
    let mut seen = HashSet::new();
    let pending = info
        .targets
        .iter()
        .filter(|t| {
            changes.apply(t.mode()) != t.mode() && seen.insert((t.meta.dev(), t.meta.ino()))
        })
        .collect::<Vec<_>>();
    ensure!(
        pending.is_empty() || info.editable,
        "Access cannot be changed for this selection"
    );
    for target in &pending {
        target
            .checked()
            .with_context(|| target.path.display().to_string())?;
    }
    if save {
        info.targets[0].checked()?;
    }
    for (i, t) in pending.iter().enumerate() {
        let mode = changes.apply(t.mode());
        let set = || -> Result<()> {
            let fd = t.checked()?;
            fs::set_permissions(
                format!("/proc/self/fd/{}", fd.as_raw_fd()),
                fs::Permissions::from_mode(mode),
            )?;
            ensure!(
                fd.metadata()?.mode() & 0o7777 == mode,
                "Filesystem did not accept these permissions"
            );
            Ok(())
        };
        set().with_context(|| format!("{} applied before failure on {}", i, t.path.display()))?;
    }
    if save && let Some(profile) = launch {
        save_profile(&info.targets[0], &profile).context("Could not save launch settings")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn set(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o7777
    }
    #[test]
    fn numeric_modes_preserve_special_bits() {
        assert_eq!(octal("0755"), Some(0o755));
        assert_eq!(octal("640"), Some(0o640));
        for invalid in ["", "+77", "77", "888", "4755"] {
            assert_eq!(octal(invalid), None);
        }
        let mut edits = Changes::default();
        edits.set(0o777, octal("750").unwrap());
        assert_eq!(edits.apply(0o2755), 0o2750);
    }
    #[test]
    fn batch_changes_only_touched_bits_and_skips_duplicate_inodes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let link = dir.path().join("alias");
        fs::write(&a, b"hello")?;
        fs::write(&b, b"world")?;
        fs::hard_link(&a, &link)?;
        set(&a, 0o000);
        set(&b, 0o751);
        let info = load(vec![a.clone(), b.clone(), link])?;
        assert_eq!(info.all, 0);
        assert_eq!(info.any, 0o751);
        let mut changes = Changes::default();
        changes.set(0o400, 0o400);
        changes.set(0o001, 0);
        apply(&info, changes, None)?;
        assert_eq!(mode(&a), 0o400);
        assert_eq!(mode(&b), 0o750);
        Ok(())
    }
    #[test]
    fn replacement_and_symbolic_links_are_never_modified() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        fs::write(&a, b"original")?;
        fs::write(&b, b"replacement")?;
        set(&b, 0o640);
        let info = load(vec![a.clone()])?;
        fs::remove_file(&a)?;
        symlink(&b, &a)?;
        let changes = Changes {
            mask: 0o777,
            bits: 0o700,
        };
        assert!(apply(&info, changes, None).is_err());
        let link = load(vec![a])?;
        assert!(!link.editable);
        assert!(apply(&link, changes, None).is_err());
        assert_eq!(mode(&b), 0o640);
        Ok(())
    }
    #[test]
    fn arguments_are_literal_and_invalid_settings_precede_chmod() -> Result<()> {
        let mut profile = Launch {
            arguments: r#"--label "two words" '$HOME' ';' "*""#.into(),
            ..Default::default()
        };
        assert_eq!(profile.args()?, ["--label", "two words", "$HOME", ";", "*"]);
        profile.arguments = "'unterminated".into();
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("tool");
        fs::write(&file, b"#!/bin/sh\n")?;
        set(&file, 0o600);
        let info = load(vec![file.clone()])?;
        assert!(info.launch.is_some());
        assert!(
            apply(
                &info,
                Changes {
                    mask: 0o100,
                    bits: 0o100
                },
                Some(profile)
            )
            .is_err()
        );
        assert_eq!(mode(&file), 0o600);
        Ok(())
    }
}
