//! A user install owns an explicit set of files. Paths are derived from
//! XDG and HOME, never read back from the receipt. Portable updates touch
//! only the running application and its matching native launcher.
use super::transaction::{Stamp, Transaction, stamp};
use super::*;
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};
const ICON: &[u8] = include_bytes!("../../assets/icon.svg");
const LAUNCHER: &str = "newfm-launch";
const APP: &str = "newfm";
const IMAGE: &str = "NewFM.AppImage";
const RECEIPT: &str = "install-v1.json";

/// Compare the files seen by Settings with the worker's view under the
/// install lock. Simultaneous windows cannot silently replace one another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    target: String,
    launcher: Option<Stamp>,
    registration: Option<Stamp>,
}
#[derive(Clone, Debug)]
pub struct Source {
    pub ticket: Ticket,
    pub format: Format,
    pub installed: bool,
    pub registered: Option<PathBuf>,
    pub writable: bool,
    pub path: PathBuf,
    pub(super) companion: Option<PathBuf>,
    identity: Option<Stamp>,
    companion_id: Option<Stamp>,
}
pub(crate) fn same(a: &Path, b: &Path) -> bool {
    fs::metadata(a)
        .ok()
        .zip(fs::metadata(b).ok())
        .is_some_and(|(a, b)| a.ino() == b.ino() && a.dev() == b.dev())
}
pub(super) fn regular(path: &Path, limit: u64) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.len() > 0 && m.len() <= limit,
        "Unexpected file at {}",
        path.display()
    );
    Ok(file)
}
fn launcher(path: &Path) -> bool {
    let mut data = Vec::new();
    regular(path, 8 << 20).is_ok_and(|f| f.take(8 << 20).read_to_end(&mut data).is_ok())
        && data.starts_with(b"\x7fELF")
        && memchr::memmem::find(&data, b"NewFM launcher v1 ").is_some()
}
impl Source {
    pub fn detect() -> Result<Self> {
        let format = Format::current();
        let path = match crate::worker::image_file() {
            Some(p) => p.canonicalize()?,
            None => {
                let p = crate::worker::current_exe()?;
                ensure!(
                    same(&p, &crate::worker::running()),
                    "The application has moved or was updated. Reopen NewFM."
                );
                p
            }
        };
        ensure!(
            identity(&path)? == target(),
            "This copy of NewFM was replaced. Reopen it first."
        );
        let profile = Profile::new()?;
        let installed = same(&path, &profile.main(format))
            && profile.receipt()?.is_some_and(|s| s.format == format);
        let registered = registered_command();
        let small = path.with_file_name(LAUNCHER);
        let companion = (format == Format::Native
            && path.file_name().is_some_and(|n| n == APP)
            && launcher(&small))
        .then_some(small);
        let identity = stamp(&path).ok().flatten();
        let companion_id = companion.as_deref().and_then(|p| stamp(p).ok().flatten());
        let writable = identity.is_some()
            && (companion.is_none() || companion_id.is_some())
            && path.parent().is_some_and(|parent| {
                rustix::fs::access(parent, rustix::fs::Access::WRITE_OK).is_ok()
            })
            && ![
                "/usr",
                "/bin",
                "/sbin",
                "/nix/store",
                "/app",
                "/var/lib/flatpak",
            ]
            .iter()
            .any(|p| path.starts_with(p));
        Ok(Self {
            ticket: Ticket {
                target: target().to_owned(),
                launcher: companion_id,
                registration: stamp(&profile.root.join(RECEIPT))?,
            },
            format,
            installed,
            registered,
            writable,
            path,
            companion,
            identity,
            companion_id,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    format: Format,
    revision: String,
    files: BTreeMap<String, String>,
}
struct Profile {
    root: PathBuf,
    bin: PathBuf,
    icon: PathBuf,
    desktop: PathBuf,
}
impl Profile {
    fn new() -> Result<Self> {
        let home = crate::files::home();
        let data = crate::files::xdg("XDG_DATA_HOME", ".local/share");
        ensure!(
            home.is_absolute() && home != Path::new("/") && data.is_absolute(),
            "A user home directory is required"
        );
        Ok(Self::at(&home, data.parent().unwrap()))
    }
    fn at(home: &Path, data: &Path) -> Self {
        Self {
            root: data.join("newfm/application"),
            bin: home.join(".local/bin/newfm"),
            icon: data.join("icons/hicolor/scalable/apps/newfm.svg"),
            desktop: data.join("applications/newfm.desktop"),
        }
    }
    fn main(&self, format: Format) -> PathBuf {
        self.root
            .join(if format == Format::Native { APP } else { IMAGE })
    }
    fn receipt(&self) -> Result<Option<Receipt>> {
        let path = self.root.join(RECEIPT);
        if stamp(&path)?.is_none() {
            return Ok(None);
        }
        let f = regular(&path, 4096)?;
        let receipt: Receipt =
            serde_json::from_reader(f).context("Invalid NewFM installation receipt")?;
        Ok(Some(receipt))
    }
    fn desktop_entry(&self) -> Result<String> {
        let cmd = crate::service::quote(&self.bin, true)?;
        Ok(format!(
            "[Desktop Entry]
Type=Application
Name=NewFM
Comment=Browse files and folders
Exec={cmd} -- %F
Icon=newfm
Categories=System;FileTools;FileManager;
MimeType=inode/directory;
StartupWMClass=newfm
StartupNotify=true
Terminal=false
X-NewFM-Managed=true
"
        ))
    }
    fn command(&self, receipt: &Receipt) -> PathBuf {
        if receipt.files.contains_key(LAUNCHER) {
            self.root.join(LAUNCHER)
        } else {
            self.main(receipt.format)
        }
    }
}
/// Discover the installed copy without running it or hashing the application
/// on every launch. The receipt cannot supply executable paths. Both the
/// launcher and the application must still be ordinary files owned by us.
pub(crate) fn registered_command() -> Option<PathBuf> {
    Profile::new().ok()?.registered()
}
impl Profile {
    fn registered(&self) -> Option<PathBuf> {
        let receipt = self.receipt().ok()??;
        let program = self.main(receipt.format);
        let entry = self.command(&receipt);
        if receipt.format == Format::AppImage && entry != program {
            return None;
        }
        for file in [&program, &entry] {
            let name = file.file_name()?.to_str()?;
            if !hex(receipt.files.get(name)?, 64) {
                return None;
            }
            let m = fs::symlink_metadata(file).ok()?;
            if !m.is_file()
                || m.uid() != rustix::process::geteuid().as_raw()
                || m.mode() & 0o100 == 0
                || m.len() == 0
            {
                return None;
            }
        }
        Some(entry)
    }
}
fn fingerprint(path: &Path) -> Result<String> {
    let mut f = regular(path, MAX_ASSET)?;
    let mut digest = blake3::Hasher::new();
    io::copy(&mut f, &mut digest)?;
    Ok(digest.finalize().to_hex().to_string())
}
fn owned(path: &Path, receipt: Option<&Receipt>) -> Result<Option<Stamp>> {
    let Some(old) = stamp(path)? else {
        return Ok(None);
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid destination")?;
    let expected = receipt.and_then(|r| r.files.get(name));
    ensure!(
        expected.is_some() && Some(&fingerprint(path)?) == expected,
        "Won’t replace an unrelated or modified file ({})",
        path.display()
    );
    Ok(Some(old))
}
fn record(receipt: &mut Receipt, target: &Path, hash: String) {
    receipt.files.insert(
        target.file_name().unwrap().to_string_lossy().into_owned(),
        hash,
    );
}

// Read only the two regular files produced by packaging/native. Never
// unpack a release-provided name or restore archive modes or links.
fn native(
    file: impl Read,
    mut component: impl FnMut(&str, u64, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let mut input = zstd::Decoder::new(file)?;
    input.window_log_max(27)?;
    let mut archive = tar::Archive::new(input.take(MAX_ASSET));
    let mut app = false;
    let mut small = false;
    for item in archive.entries()?.raw(true) {
        let mut entry = item?;
        let name = entry.path_bytes();
        let (name, seen, limit) = match name.as_ref() {
            b"newfm" => (APP, &mut app, 256 << 20),
            b"newfm-launch" => (LAUNCHER, &mut small, 8 << 20),
            _ => bail!("Unexpected file in the native release"),
        };
        let size = entry.size();
        ensure!(
            !*seen && entry.header().entry_type().is_file() && (1..=limit).contains(&size),
            "Invalid native component ({name})"
        );
        *seen = true;
        component(name, size, &mut entry)?;
    }
    ensure!(app && small, "Native release is incomplete");
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub enum Action {
    Install,
    Apply(Release),
}
pub struct Pending {
    changes: Transaction,
    pub executable: PathBuf,
    pub revision: String,
    pub format: Format,
    integration: Option<Profile>,
    refresh_desktop: bool,
    _lock: Exclusive,
    download: Option<download::Verified>,
}
impl Pending {
    #[cfg(feature = "live-update")]
    pub(super) fn module(&self) -> Result<[std::os::fd::OwnedFd; 2]> {
        let program = if self
            .executable
            .file_name()
            .is_some_and(|name| name == LAUNCHER)
        {
            self.executable.with_file_name(APP)
        } else {
            self.executable.clone()
        };
        crate::runtime::proposal(self.changes.staged(&program)?, self.format)
    }
    /// Failure before the new process acknowledges its first frame rolls
    /// back all replacements, including desktop registration changes.
    pub fn activate(&mut self) -> Result<()> {
        self.changes.activate()
    }
    pub fn rollback(&mut self) -> Result<()> {
        self.changes.rollback()
    }
    pub fn discard_download(&mut self) {
        if let Some(download) = self.download.take() {
            download.clear();
        }
    }
    pub fn commit(self) {
        self.changes.commit();
        if let Some(data) = self.download {
            data.clear()
        }
        if let Some(p) = self.integration {
            if let Err(e) = crate::service::retarget(&self.executable) {
                // The files have committed. The next normal launch retries
                // registration independently of the installer.
                eprintln!("Could not refresh the NewFM login service: {e:#}");
            }
            // Directory monitors pick up launches immediately. Update MIME
            // lookups too, where desktop-file-utils is available.
            if self.refresh_desktop
                && let Some(bin) = crate::system::trusted("update-desktop-database")
            {
                let mut cmd = crate::service::host_command(&bin);
                cmd.arg(p.desktop.parent().unwrap())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                let _ = crate::helper::status(&mut cmd, 3);
            }
        } else if let Err(e) = crate::service::updated_portable(&self.executable) {
            // A manual update can run with standby disabled in the UI.
            // Refresh an existing subscription from the committed files.
            eprintln!("Could not refresh the NewFM background service: {e:#}");
        }
    }
}

fn lock() -> Result<Exclusive> {
    ensure!(
        !rustix::process::geteuid().is_root(),
        "Install NewFM as your regular user"
    );
    let dir = crate::transfers::directory()?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("newfm-install.lock"))?;
    Exclusive::acquire(file).context("Another window is installing NewFM")
}
pub fn stage(action: &Action, ticket: Option<&Ticket>) -> Result<Pending> {
    let guard = lock()?;
    let source = Source::detect()?;
    if let Some(ticket) = ticket {
        ensure!(
            ticket.target == source.ticket.target
                && ticket.launcher == source.ticket.launcher
                && (matches!(action, Action::Apply(_)) && !source.installed
                    || ticket.registration == source.ticket.registration),
            "The installation changed. Review the current copy and try again."
        );
    }
    let updating = matches!(action, Action::Apply(_));
    let profile = Profile::new()?;
    if let Action::Apply(release) = action {
        ensure!(source.writable, "Install a personal copy before updating");
        ensure!(
            release.for_this_copy()
                && release.format == source.format
                && release.revision != REVISION,
            "This update is for a different installation"
        );
    }
    let revision = match action {
        Action::Install => REVISION.to_owned(),
        Action::Apply(v) => v.revision.clone(),
    };
    let integrated = !updating || source.installed;
    let format = source.format;
    let main = if integrated {
        profile.main(format)
    } else {
        source.path.clone()
    };
    let wants_launcher =
        format == Format::Native && (source.companion.is_some() || integrated && updating);
    let small = main.with_file_name(LAUNCHER);
    let mut old = None;
    let mut old_record = None;
    if integrated {
        old_record = stamp(&profile.root.join(RECEIPT))?;
        old = profile.receipt()?;
    }
    // Both large reads are independent. Check the installed program against
    // its receipt while rechecking GitHub's SHA-256 on the downloaded file.
    // No replacement is staged until both checks have succeeded.
    let installed = || owned(&main, old.as_ref());
    let (mut download, current) = match action {
        Action::Install => (None, installed()?),
        Action::Apply(release) if !integrated => (Some(verified(release)?), source.identity),
        Action::Apply(release) => std::thread::scope(|scope| -> Result<_> {
            let check = std::thread::Builder::new()
                .name("install-check".into())
                .spawn_scoped(scope, installed)?;
            let download = verified(release)?;
            let current = check
                .join()
                .map_err(|_| anyhow::anyhow!("Could not check the installation"))??;
            Ok((Some(download), current))
        })?,
    };
    let existing = if wants_launcher && integrated {
        owned(&small, old.as_ref())?
    } else {
        source.companion_id
    };
    if updating {
        ensure!(
            source.identity == current,
            "NewFM has already changed. Reopen it before updating."
        );
    }
    let mut receipt = Receipt {
        format,
        revision: revision.clone(),
        files: BTreeMap::new(),
    };
    let mut tx = Transaction::default();
    enum Input<'a> {
        File(&'a mut File),
        Member(&'a mut dyn Read),
    }
    let mut copy = |name: &str, n: u64, input: Input<'_>| -> Result<()> {
        let (path, stamp) = if name == LAUNCHER {
            if !wants_launcher {
                return Ok(());
            }
            (&small, existing)
        } else {
            (&main, current)
        };
        let mode = if integrated {
            0o755
        } else {
            fs::metadata(path)?.mode() & 0o755 | 0o700
        };
        let stage = match input {
            Input::File(f) => tx.whole_file(path, stamp, f, n, mode)?,
            Input::Member(f) => tx.copy(path, stamp, f, n, mode)?,
        };
        let mut header = [0; 12];
        File::open(&stage)?.read_exact(&mut header)?;
        ensure!(&header[..4] == b"\x7fELF", "Invalid NewFM executable");
        if name == LAUNCHER {
            ensure!(launcher(&stage), "Wrong launcher in release")
        }
        if format == Format::AppImage {
            ensure!(&header[8..11] == b"AI\x02", "Invalid type 2 AppImage")
        }
        if integrated {
            record(&mut receipt, path, fingerprint(&stage)?);
        }
        Ok(())
    };
    if let Some(verified) = download.as_mut() {
        if format == Format::Native {
            native(&mut verified.file, |name, n, f| {
                copy(name, n, Input::Member(f))
            })?;
        } else {
            let len = verified.file.metadata()?.len();
            copy(IMAGE, len, Input::File(&mut verified.file))?;
        }
        verified.check_unchanged()?;
    } else {
        let mut file = regular(&source.path, MAX_ASSET)?;
        copy(APP, file.metadata()?.len(), Input::File(&mut file))?;
        if let Some(path) = &source.companion {
            let mut f = regular(path, 8 << 20)?;
            copy(LAUNCHER, f.metadata()?.len(), Input::File(&mut f))?;
        }
    }
    let executable = if wants_launcher { small } else { main };
    let refresh_desktop = integrated
        && integrate(
            &mut tx,
            &profile,
            &source,
            old.as_ref(),
            old_record,
            &mut receipt,
        )?;
    Ok(Pending {
        changes: tx,
        executable,
        revision,
        format,
        integration: integrated.then_some(profile),
        refresh_desktop,
        _lock: guard,
        download,
    })
}

fn integrate(
    tx: &mut Transaction,
    profile: &Profile,
    source: &Source,
    old: Option<&Receipt>,
    old_record: Option<Stamp>,
    receipt: &mut Receipt,
) -> Result<bool> {
    let entry = profile.desktop_entry()?;
    let mut refresh_desktop = super::shortcuts::integrate(tx, source, &profile.bin)?;
    for (file, data) in [(&profile.desktop, entry.as_bytes()), (&profile.icon, ICON)] {
        let before = owned(file, old)?;
        let digest = blake3::hash(data).to_hex().to_string();
        let name = file.file_name().unwrap().to_string_lossy();
        if let Some(previous) = before
            && old.and_then(|r| r.files.get(name.as_ref())) == Some(&digest)
        {
            tx.retain(file, previous);
        } else {
            tx.bytes(file, before, data)?;
            refresh_desktop |= file == &profile.desktop;
        }
        record(receipt, file, digest);
    }
    let alias = stamp(&profile.bin)?;
    let target = profile.command(receipt);
    if let Some(previous) = alias {
        let from = fs::read_link(&profile.bin).ok();
        let ours = old.is_some_and(|r| Some(profile.command(r)) == from);
        // A single portable executable may already be ~/.local/bin/newfm.
        // It has just been copied intact to the installation directory.
        let current = same(&profile.bin, &source.path)
            || source
                .companion
                .as_ref()
                .is_some_and(|p| same(&profile.bin, p));
        ensure!(
            ours || current,
            "A different command already exists at {}",
            profile.bin.display()
        );
        if from.as_ref() == Some(&target) {
            tx.retain(&profile.bin, previous);
        } else {
            tx.link(&profile.bin, alias, &target)?;
        }
    } else {
        tx.link(&profile.bin, None, &target)?;
    }
    // Switching package formats retires only components of the previous
    // installation, and only if they still match its recorded fingerprints.
    if let Some(old) = old {
        for name in [APP, IMAGE, LAUNCHER] {
            if old.files.contains_key(name) && !receipt.files.contains_key(name) {
                let path = profile.root.join(name);
                if let Some(existing) = owned(&path, Some(old))? {
                    tx.remove(&path, existing)?;
                }
            }
        }
    }
    tx.bytes(
        &profile.root.join(RECEIPT),
        old_record,
        &serde_json::to_vec(receipt)?,
    )?;
    Ok(refresh_desktop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn registered_owner_requires_a_complete_pair_and_never_follows_a_link() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = Profile::at(&dir.path().join("User space"), &dir.path().join("My data"));
        let mut receipt = Receipt {
            format: Format::Native,
            revision: "a".repeat(40),
            files: BTreeMap::new(),
        };
        fs::create_dir_all(&p.root)?;
        for name in [APP, LAUNCHER] {
            let path = p.root.join(name);
            fs::write(&path, b"binary")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            record(&mut receipt, &path, fingerprint(&path)?);
        }
        fs::write(p.root.join(RECEIPT), serde_json::to_vec(&receipt)?)?;
        assert_eq!(p.registered(), Some(p.root.join(LAUNCHER)));
        fs::remove_file(p.root.join(APP))?;
        assert!(p.registered().is_none());
        symlink(p.root.join(LAUNCHER), p.root.join(APP))?;
        assert!(p.registered().is_none());
        Ok(())
    }
    #[test]
    fn accept_only_the_two_published_native_components() -> Result<()> {
        use tar::EntryType::{Regular, Symlink};
        let entry = |items: &[(&str, tar::EntryType)]| -> Result<Vec<String>> {
            let out = zstd::Encoder::new(Vec::new(), 1)?;
            let mut tar = tar::Builder::new(out);
            for (name, kind) in items {
                let mut header = tar::Header::new_ustar();
                header.set_entry_type(*kind);
                header.set_size(4);
                header.set_cksum();
                tar.append_data(&mut header, name, &b"file"[..])?;
            }
            let data = tar.into_inner()?.finish()?;
            let mut observed = Vec::new();
            native(&data[..], |name, n, body| {
                let mut result = Vec::new();
                body.read_to_end(&mut result)?;
                assert_eq!(result, b"file");
                assert_eq!(n, 4);
                observed.push(name.to_owned());
                Ok(())
            })?;
            Ok(observed)
        };
        let main = (APP, Regular);
        let launcher = (LAUNCHER, Regular);
        assert_eq!(entry(&[main, launcher])?, [APP, LAUNCHER]);
        for invalid in [
            vec![],
            vec![main],
            vec![launcher],
            vec![main, main, launcher],
            vec![main, (LAUNCHER, Symlink)],
            vec![("subdir/newfm", Regular), launcher],
            vec![main, launcher, ("unexpected", Regular)],
        ] {
            assert!(entry(&invalid).is_err());
        }
        Ok(())
    }
    #[test]
    fn two_independent_copies_have_distinct_update_destinations() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("one");
        let b = dir.path().join("two");
        fs::write(&a, b"same build")?;
        fs::copy(&a, &b)?;
        let first = identity(&a)?;
        assert_ne!(first, identity(&b)?);
        fs::rename(b, &a)?;
        assert_ne!(first, identity(&a)?);
        Ok(())
    }
}
