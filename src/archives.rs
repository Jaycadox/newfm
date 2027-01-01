//! Archive paths stay virtual. Never hand untrusted archive paths to an unpacker.
mod codec;
mod planning;
mod preview;
pub use preview::{Preview, candidate, private_cache};
mod seven;
pub use planning::{Estimate, Options, estimate};
fn visit(
    path: &Path,
    fmt: Option<Format>,
    key: &str,
    list: bool,
    mut callback: impl FnMut(Member, &mut dyn Read) -> Result<bool>,
) -> Result<()> {
    if fmt == Some(Format::Seven) {
        return seven::visit(path, key, list, callback);
    }
    let mut reader = Reader::open(path, key)?;
    while let Some(m) = reader.next()? {
        if !callback(m, &mut reader)? {
            break;
        }
    }
    Ok(())
}
use crate::{
    files::{Entry, Snapshot, label, stamp},
    transfer::Progress,
};
use anyhow::{Context, Result, ensure};
use codec::{Reader, Writer};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Seven,
    Gzip,
    Zstd,
    Xz,
    Bzip,
    Tar,
}
pub const FORMATS: [Format; 7] = [
    Format::Zip,
    Format::Seven,
    Format::Gzip,
    Format::Zstd,
    Format::Xz,
    Format::Bzip,
    Format::Tar,
];
impl Format {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Seven => "7z",
            Self::Gzip => "tar.gz",
            Self::Zstd => "tar.zst",
            Self::Xz => "tar.xz",
            Self::Bzip => "tar.bz2",
            Self::Tar => "tar",
        }
    }
    pub fn detect(path: &Path) -> Option<Self> {
        let name = label(path).to_lowercase();
        FORMATS
            .into_iter()
            .find(|f| name.ends_with(&format!(".{}", f.suffix())))
            .or_else(|| match name.rsplit('.').next()? {
                "tgz" => Some(Self::Gzip),
                "txz" => Some(Self::Xz),
                "tbz" | "tbz2" => Some(Self::Bzip),
                "tzst" => Some(Self::Zstd),
                _ => None,
            })
    }
}
// Only general-purpose archives participate in folder sorting and activation.
// A container format alone doesn't tell us how users want to open a file.
pub fn folder_format(e: &Entry) -> bool {
    e.regular
        && !e.dir
        && match e.ext.as_str() {
            "zip" | "7z" | "rar" | "tar" | "tgz" | "txz" | "tbz" | "tbz2" | "tzst" | "cab"
            | "cpio" | "xar" | "ar" => true,
            "gz" | "bz2" | "xz" | "zst" | "lz4" | "lzma" => e
                .lower
                .rsplit_once('.')
                .is_some_and(|(stem, _)| stem.ends_with(".tar")),
            _ => false,
        }
}
pub fn supported(e: &Entry) -> bool {
    folder_format(e)
        || (e.regular
            && !e.dir
            && matches!(
                e.ext.as_str(),
                "iso"
                    | "jar"
                    | "war"
                    | "ear"
                    | "apk"
                    | "whl"
                    | "deb"
                    | "cbz"
                    | "cbr"
                    | "cb7"
                    | "cbt"
                    | "aab"
                    | "ipa"
                    | "vsix"
                    | "epub"
                    | "xpi"
                    | "aar"
            ))
}
fn safe_path(name: &str) -> Result<PathBuf> {
    ensure!(
        name.len() <= 4096
            && !name.contains(['\\', '\0'])
            && !name.starts_with('/')
            && name.as_bytes().get(1) != Some(&b':'),
        "Unsafe archive path"
    );
    let mut clean = PathBuf::new();
    for (depth, c) in Path::new(name).components().enumerate() {
        ensure!(depth < 128, "Archive nesting limit exceeded");
        match c {
            Component::Normal(v) => clean.push(v),
            Component::CurDir => (),
            _ => anyhow::bail!("Unsafe archive path"),
        }
    }
    ensure!(!clean.as_os_str().is_empty(), "Empty archive name");
    Ok(clean)
}
#[derive(Clone)]
struct Member {
    path: PathBuf,
    dir: bool,
    special: bool,
    size: u64,
    mtime: i64,
    mode: u32,
    encrypted: bool,
}
#[derive(Clone, Copy, PartialEq)]
struct Version(u64, u64, i64, u64);
fn version(path: &Path) -> Result<Version> {
    let m = path.symlink_metadata()?;
    ensure!(m.is_file(), "Expected a regular archive");
    Ok(Version(m.dev(), m.ino(), stamp(&m), m.len()))
}
pub struct Index {
    pub root: PathBuf,
    // The browser always uses the virtual path, even for a nested archive.
    nested: Option<(tempfile::TempDir, PathBuf)>,
    version: Version,
    members: Vec<Member>,
    folders: HashMap<PathBuf, Snapshot>,
    key: Zeroizing<String>,
    readers: std::sync::Mutex<Option<Arc<preview::Readers>>>,
}
impl Index {
    pub fn refresh(&self) -> Result<Self> {
        Self::read(self.root.clone(), self.key.clone(), &Progress::default())
    }

    pub fn list(&self, dir: &Path) -> Option<Snapshot> {
        self.folders.get(dir).cloned()
    }
    pub fn read(root: PathBuf, key: Zeroizing<String>, p: &Progress) -> Result<Self> {
        Self::read_from(root, None, key, p)
    }
    pub fn read_nested(&self, root: PathBuf, key: Zeroizing<String>, p: &Progress) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        self.extract(temp.path(), false, std::slice::from_ref(&root), p)?;
        let file = temp
            .path()
            .join(root.file_name().context("Missing archive name")?);
        Self::read_from(root, Some((temp, file)), key, p)
    }
    pub fn is_nested(&self) -> bool {
        self.nested.is_some()
    }
    fn backing(&self) -> &Path {
        self.nested.as_ref().map_or(&self.root, |(_, file)| file)
    }
    fn read_from(
        root: PathBuf,
        nested: Option<(tempfile::TempDir, PathBuf)>,
        key: Zeroizing<String>,
        p: &Progress,
    ) -> Result<Self> {
        Self::build(root, nested, key, p, None)
    }
    fn build(
        root: PathBuf,
        nested: Option<(tempfile::TempDir, PathBuf)>,
        key: Zeroizing<String>,
        p: &Progress,
        speculative: Option<&dyn Fn() -> bool>,
    ) -> Result<Self> {
        let source = nested.as_ref().map_or(&root, |(_, file)| file);
        let initial = version(source)?;

        let mut members = vec![];
        let mut tree = BTreeMap::new();
        let mut checked = false;
        let mut budget = 0usize;
        visit(source, Format::detect(&root), &key, true, |m, reader| {
            p.check()?;
            if let Some(live) = speculative {
                ensure!(
                    live() && budget < 12 << 20 && tree.len() < preview::HOVER_ENTRIES,
                    "Stopped prefetch"
                );
            }
            if m.encrypted && !checked {
                ensure!(!key.is_empty(), "Password required");
                if !m.dir {
                    reader.read(&mut [0; 1])?;
                    checked = true;
                }
            }
            for parent in m
                .path
                .ancestors()
                .skip(1)
                .take_while(|p| !p.as_os_str().is_empty())
            {
                if let Some(is_dir) = tree.get(parent) {
                    ensure!(*is_dir, "Conflicting archive paths");
                    break;
                }
                tree.insert(parent.to_owned(), true);
                budget += parent.as_os_str().len() + root.as_os_str().len() + 256;
            }
            budget += m.path.as_os_str().len() + root.as_os_str().len() + 384;
            ensure!(
                budget < 128 << 20 && tree.len() < 300_000,
                "Archive directory is too large"
            );
            if let Some(prev) = tree.insert(m.path.clone(), m.dir) {
                ensure!(
                    prev && m.dir,
                    "Duplicate archive path: {}",
                    m.path.display()
                )
            }
            members.push(m);
            Ok(true)
        })?;
        ensure!(
            version(source)? == initial,
            "Archive changed during indexing"
        );
        let mut folders: HashMap<PathBuf, Snapshot> = HashMap::new();
        folders.insert(root.clone(), Arc::default());
        let info: HashMap<_, _> = members.iter().map(|m| (&m.path, m)).collect();
        for (rel, dir) in tree {
            if let Some(live) = speculative {
                ensure!(live(), "Stopped prefetch");
            }
            let full = root.join(&rel);
            if dir {
                folders.entry(full.clone()).or_default();
            }
            let parent = full.parent().unwrap();
            let mut e = Entry::draft(parent, &label(&full), dir);
            if let Some(m) = info.get(&rel) {
                e.size = m.size;
                e.stamp = initial.2;
                e.regular = !dir && !m.special;
                e.modified = UNIX_EPOCH.checked_add(Duration::from_secs(m.mtime.max(0) as u64));
            }
            Arc::make_mut(folders.entry(parent.to_owned()).or_default()).push(e);
        }
        Ok(Self {
            root,
            nested,
            version: initial,
            members,
            folders,
            key,
            readers: Default::default(),
        })
    }
    pub fn wrapper(&self, smart: bool) -> Option<String> {
        let roots = &self.folders[&self.root];
        if !smart || (roots.len() == 1 && roots[0].dir) {
            return None;
        }
        let name = label(&self.root);
        let stem = name.rsplit_once('.').map_or(name.as_str(), |x| x.0);
        let stem = if stem.to_lowercase().ends_with(".tar") {
            &stem[..stem.len() - 4]
        } else {
            stem
        };
        Some(if matches!(stem, "" | "." | "..") {
            "Archive".into()
        } else {
            stem.to_owned()
        })
    }
    pub fn roots(&self, smart: bool) -> Vec<(String, bool)> {
        if let Some(name) = self.wrapper(smart) {
            vec![(name, true)]
        } else {
            self.folders[&self.root]
                .iter()
                .map(|e| (e.name.clone(), e.dir))
                .collect()
        }
    }
    pub fn count(&self) -> usize {
        self.members.len()
    }
    pub fn size(&self) -> u64 {
        self.members
            .iter()
            .map(|m| m.size)
            .fold(0, u64::saturating_add)
    }
    fn current(&self) -> Result<()> {
        ensure!(
            version(self.backing())? == self.version,
            "Archive changed on disk. Reopen it to refresh."
        );
        Ok(())
    }
    pub fn extract(
        &self,
        dest: &Path,
        smart: bool,
        selection: &[PathBuf],
        p: &Progress,
    ) -> Result<()> {
        self.current()?;
        let wrapper = self.wrapper(smart);
        let mut plan = HashMap::new();
        let mut roots = std::collections::BTreeSet::new();
        let mut total = 0u64;
        for m in &self.members {
            let rel = if selection.is_empty() {
                wrapper
                    .as_ref()
                    .map_or_else(|| m.path.clone(), |w| Path::new(w).join(&m.path))
            } else {
                let full = self.root.join(&m.path);
                let Some(parent) = selection
                    .iter()
                    .find(|path| full.starts_with(path))
                    .and_then(|path| path.parent())
                else {
                    continue;
                };
                full.strip_prefix(parent)?.to_owned()
            };
            ensure!(
                !m.special,
                "Links and special files are not extracted: {}",
                m.path.display()
            );
            roots.insert(PathBuf::from(rel.components().next().unwrap().as_os_str()));
            total = total.checked_add(m.size).context("Archive is too large")?;
            plan.insert(&m.path, rel);
        }
        ensure!(!plan.is_empty(), "Nothing to extract");
        for item in &roots {
            vacant(&dest.join(item))?;
        }
        let space = rustix::fs::statvfs(dest)?;
        ensure!(
            total <= space.f_bavail.saturating_mul(space.f_frsize),
            "Not enough free space for extracted files"
        );
        p.prepare(total, plan.len());
        let staging = tempfile::Builder::new()
            .prefix(".newfm-")
            .tempdir_in(dest)?;
        let _hide = crate::transfer::Staging::register(staging.path());

        let mut buf = vec![0; 256 * 1024];
        visit(
            self.backing(),
            Format::detect(&self.root),
            &self.key,
            false,
            |m, reader| {
                p.check()?;
                let Some(out) = plan.remove(&m.path) else {
                    return Ok(true);
                };
                if !m.dir && crate::runner::overrides::loader(&out).is_some() {
                    p.loader(&dest.join(&out))
                }
                let path = staging.path().join(out);
                p.current(&m.path);
                if m.dir {
                    fs::create_dir_all(path)?;
                } else {
                    fs::create_dir_all(path.parent().unwrap())?;
                    let mut file = File::options()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&path)?;
                    stream(&m, reader, &mut buf, p, |data| Ok(file.write_all(data)?))?;
                    if m.mtime > 0
                        && let Some(time) =
                            UNIX_EPOCH.checked_add(Duration::from_secs(m.mtime as u64))
                    {
                        let _ = file.set_modified(time);
                    }
                    file.set_permissions(fs::Permissions::from_mode(0o600 | (m.mode & 0o155)))?;
                    file.sync_all()?;
                }
                p.item_done();
                Ok(!plan.is_empty())
            },
        )?;
        ensure!(plan.is_empty(), "Incomplete archive");
        self.current()?;
        p.check()?;
        for item in roots {
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                staging.path().join(&item),
                rustix::fs::CWD,
                dest.join(item),
                rustix::fs::RenameFlags::NOREPLACE,
            )?;
        }
        p.sync(&File::open(dest)?)
    }
}
fn vacant(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => anyhow::bail!("Already exists: {}", path.display()),
    }
}
fn stream(
    m: &Member,
    reader: &mut dyn Read,
    buf: &mut [u8],
    p: &Progress,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut remaining = m.size;
    while remaining > 0 {
        p.check()?;
        let take = remaining.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..take])?;
        ensure!(n > 0, "Incomplete file: {}", m.path.display());
        write(&buf[..n])?;
        p.advance(n);
        remaining -= n as u64;
    }
    ensure!(
        reader.read(&mut buf[..1])? == 0,
        "File size changed: {}",
        m.path.display()
    );
    Ok(())
}
fn gather(
    src: &Path,
    rel: &Path,
    items: &mut Vec<(PathBuf, Member)>,
    p: &Progress,
    opts: Options,
    estimate: Option<&crate::catalog::Catalog>,
) -> Result<()> {
    p.check()?;
    let meta = src.symlink_metadata()?;
    ensure!(
        meta.is_dir() || meta.is_file(),
        "Cannot pack links or devices: {}",
        src.display()
    );
    let path = safe_path(rel.to_str().context("Filename must be UTF-8")?)?;
    ensure!(items.len() < 300_000, "Too many files");
    items.push((
        src.to_owned(),
        Member {
            path,
            dir: meta.is_dir(),
            mode: meta.mode() & 0o777,
            special: false,
            encrypted: false,
            mtime: meta.mtime(),
            size: if meta.is_dir() { 0 } else { meta.len() },
        },
    ));
    if meta.is_dir() {
        if let Some(index) = estimate
            && let Some(rows) = index.listing(
                src,
                300_000,
                || p.check().is_ok(),
                |name, dir, mode, size, mtime, _| (name.to_owned(), dir, mode, size, mtime),
            )
        {
            for (name, dir, mode, size, mtime) in rows {
                if !opts.include(&name) {
                    continue;
                }
                p.check()?;
                let path = rel.join(&name);
                if dir {
                    gather(&src.join(name), &path, items, p, opts, estimate)?;
                } else {
                    ensure!(items.len() < 300_000, "Too many files");
                    let path = safe_path(path.to_str().context("Filename must be UTF-8")?)?;
                    let mtime = mtime
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |v| v.as_secs() as i64);
                    items.push((
                        src.join(name),
                        Member {
                            path,
                            dir,
                            mode: mode & 0o777,
                            special: false,
                            encrypted: false,
                            mtime,
                            size,
                        },
                    ));
                }
            }
            return Ok(());
        }
        for item in fs::read_dir(src)? {
            let item = item?;
            if opts.include(&item.file_name()) {
                gather(
                    &item.path(),
                    &rel.join(item.file_name()),
                    items,
                    p,
                    opts,
                    estimate,
                )?
            }
        }
    }
    Ok(())
}
pub fn pack(
    paths: &[PathBuf],
    out: &Path,
    format: Format,
    pass: &str,
    update: Option<(&Index, &Path)>,
    p: &Progress,
) -> Result<()> {
    create(paths, out, format, pass, update, p, Options::default())
}
pub fn create(
    paths: &[PathBuf],
    out: &Path,
    format: Format,
    pass: &str,
    update: Option<(&Index, &Path)>,
    p: &Progress,
    opts: Options,
) -> Result<()> {
    let parent = out.parent().context("Missing parent")?;
    let mut total = 0u64;
    let mut count = 0;
    let wrapper = label(out);
    let mut prefix = if opts.wrap {
        let (stem, _) = wrapper
            .split_at_checked(wrapper.len().saturating_sub(format.suffix().len() + 1))
            .context("Invalid archive name")?;
        ensure!(
            !stem.is_empty(),
            "Enter a folder name before the archive extension"
        );
        Path::new(stem)
    } else {
        Path::new("")
    };
    let mut key = pass;
    if let Some((old, dir)) = update {
        ensure!(!old.is_nested(), "Nested archives are read-only");
        old.current()?;
        ensure!(
            Format::detect(out) == Some(format),
            "Read-only archive format"
        );
        ensure!(
            old.members.iter().all(|m| !m.special),
            "Cannot rewrite archives containing links or devices"
        );
        ensure!(old.folders.contains_key(dir), "Unknown destination");
        prefix = dir.strip_prefix(&old.root)?;
        key = &old.key;
        total = old.size();
        count = old.count();
    } else {
        vacant(out)?;
    }
    let mut items = vec![];
    let mut names = std::collections::HashSet::new();
    for src in paths {
        ensure!(
            src != out && !out.starts_with(src),
            "Cannot include the archive in itself"
        );
        let name = src.file_name().context("Missing source name")?;
        ensure!(names.insert(name), "Duplicate name");
        if let Some((old, dir)) = update {
            ensure!(
                !old.folders[dir]
                    .iter()
                    .any(|e| e.path.file_name() == Some(name)),
                "Already exists: {}",
                label(src)
            );
        }
        gather(src, &prefix.join(name), &mut items, p, opts, None)?;
    }
    ensure!(!items.is_empty(), "Select files first");
    for (_, m) in &items {
        total = total.checked_add(m.size).context("Archive is too large")?;
    }
    p.prepare(total, count + items.len());
    let temp = tempfile::Builder::new()
        .prefix(".newfm-")
        .tempfile_in(parent)?;
    let _hide = crate::transfer::Staging::register(temp.path());
    let mut writer = Writer::new(temp.as_file(), format, key, opts)?;
    let mut buf = vec![0; 256 * 1024];
    if let Some((old, _)) = update {
        visit(out, Some(format), &old.key, false, |m, reader| {
            p.check()?;
            p.current(&m.path);
            writer.member(&m, reader, p, &mut buf)?;
            Ok(true)
        })?;
    }
    for (src, mut m) in items {
        if !opts.timestamps {
            m.mtime = 0;
        }
        if !opts.permissions {
            m.mode = if m.dir { 0o755 } else { 0o644 };
        }
        p.check()?;
        p.current(&m.path);
        if m.dir {
            writer.member(&m, &mut std::io::empty(), p, &mut buf)?;
        } else {
            let mut file = File::options()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                .open(&src)?;
            let before = version(&src)?;
            writer.member(&m, &mut file, p, &mut buf)?;
            ensure!(
                before == version(&src)?,
                "Source changed during compression"
            );
        }
    }
    writer.finish()?;
    if opts.verify {
        p.current(Path::new("Verifying archive"));
        visit(temp.path(), Some(format), key, false, |m, reader| {
            p.check()?;
            if !m.dir {
                let mut n = 0u64;
                loop {
                    p.check()?;
                    let read = reader.read(&mut buf)?;
                    if read == 0 {
                        break;
                    }
                    n += read as u64;
                }
                ensure!(n == m.size, "Integrity check failed");
            }
            Ok(true)
        })?;
    }
    if update.is_some() {
        temp.as_file()
            .set_permissions(out.metadata()?.permissions())?;
    }
    p.sync(temp.as_file())?;
    p.check()?;
    if let Some((old, _)) = update {
        old.current()?;
        temp.persist(out)?;
    } else {
        temp.persist_noclobber(out)?;
    }
    p.sync(&File::open(parent)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mod_notifications_reference_only_final_outputs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let src = dir.join("Plugins");
        fs::create_dir(&src)?;
        fs::write(src.join("DINPUT8.DLL"), "file")?;
        fs::write(src.join("other.dll"), "file")?;
        let zip = dir.join("mod.zip");
        pack(
            &[src.clone()],
            &zip,
            Format::Zip,
            "",
            None,
            &Progress::default(),
        )?;
        let index = Index::read(zip, Zeroizing::default(), &Progress::default())?;
        let out = dir.join("Out");
        fs::create_dir(&out)?;
        let progress = Progress::default();
        index.extract(&out, true, &[], &progress)?;
        assert_eq!(progress.loaders(), [out.join("Plugins/DINPUT8.DLL")]);
        let copy = dir.join("Copy");
        fs::create_dir(&copy)?;
        progress.run(&[src], &copy)?;
        assert_eq!(progress.loaders(), [copy.join("Plugins/DINPUT8.DLL")]);
        Ok(())
    }
    #[test]
    fn roundtrip_and_add() -> Result<()> {
        for format in FORMATS {
            for key in if matches!(format, Format::Zip | Format::Seven) {
                vec!["", "sample secret"]
            } else {
                vec![""]
            } {
                let tmp = tempfile::tempdir()?;
                let root = tmp.path();
                let src = root.join("photos");
                fs::create_dir(&src)?;
                fs::write(src.join("one"), b"first")?;
                let out = root.join(format!("new.{}", format.suffix()));
                pack(&[src], &out, format, key, None, &Progress::default())?;
                if !key.is_empty() {
                    assert!(
                        Index::read(out.clone(), Zeroizing::default(), &Progress::default())
                            .is_err()
                    );
                    assert!(
                        Index::read(
                            out.clone(),
                            Zeroizing::new("wrong".into()),
                            &Progress::default()
                        )
                        .is_err()
                    );
                }
                let read = || {
                    Index::read(
                        out.clone(),
                        Zeroizing::new(key.into()),
                        &Progress::default(),
                    )
                };
                let index = read()?;
                assert_eq!(index.wrapper(true), None);
                let extra = root.join("extra");
                fs::write(&extra, b"second")?;
                pack(
                    &[extra],
                    &out,
                    format,
                    "",
                    Some((&index, &out.join("photos"))),
                    &Progress::default(),
                )?;
                let index = read()?;
                let dest = root.join("dest");
                fs::create_dir(&dest)?;
                index.extract(&dest, true, &[], &Progress::default())?;
                assert_eq!(fs::read(dest.join("photos/extra"))?, b"second");
                assert_eq!(fs::read(dest.join("photos/one"))?, b"first");
                assert!(
                    index
                        .extract(&dest, true, &[], &Progress::default())
                        .is_err()
                );
                index.extract(
                    &dest,
                    false,
                    &[out.join("photos/extra")],
                    &Progress::default(),
                )?;
                assert_eq!(fs::read(dest.join("extra"))?, b"second");
            }
        }
        Ok(())
    }
    #[test]
    fn safe_roots_and_clobber_protection() -> Result<()> {
        for path in [
            "../oops",
            "/root",
            "./../x",
            "dir/../../out",
            "C:\\x",
            "a/../x",
        ] {
            assert!(safe_path(path).is_err());
        }
        let tmp = tempfile::tempdir()?;
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::write(&a, "1")?;
        fs::write(&b, "2")?;
        let out = tmp.path().join("batch.tar.gz");
        pack(&[a, b], &out, Format::Gzip, "", None, &Progress::default())?;
        let index = Index::read(out.clone(), Zeroizing::default(), &Progress::default())?;
        assert_eq!(index.wrapper(true).as_deref(), Some("batch"));
        index.extract(tmp.path(), true, &[], &Progress::default())?;
        assert_eq!(fs::read(tmp.path().join("batch/b"))?, b"2");
        assert!(
            index
                .extract(tmp.path(), false, &[], &Progress::default())
                .is_err()
        );
        Ok(())
    }
}

#[cfg(test)]
mod option_tests {
    use super::*;
    #[test]
    fn estimates_and_filtered_verified_archives() -> Result<()> {
        let d = tempfile::tempdir()?;
        let src = d.path().join("Résumé");
        fs::create_dir_all(src.join("node_modules"))?;
        fs::write(src.join("node_modules/bin"), "not included")?;
        fs::write(src.join(".private"), "not included")?;
        fs::write(src.join("文章.txt"), "text ".repeat(1024))?;
        let paths = [src];
        for fmt in FORMATS {
            let opts = Options {
                verify: true,
                clean: true,
                hidden: false,
                wrap: true,
                threads: 2,
                effort: if fmt == Format::Zip { 0 } else { 1 },
                ..Default::default()
            };
            let dest = d.path().join(format!("example.{}", fmt.suffix()));
            let plan = estimate(&paths, fmt, opts, &Progress::default(), None)
                .with_context(|| format!("Estimate {fmt:?}"))?;
            assert_eq!((plan.files, plan.folders, plan.input), (1, 1, 5120));
            let pass = if matches!(fmt, Format::Seven | Format::Zip) {
                "example"
            } else {
                ""
            };
            create(&paths, &dest, fmt, pass, None, &Progress::default(), opts)
                .with_context(|| format!("Create {fmt:?}"))?;
            let index = Index::read(
                dest.clone(),
                Zeroizing::new(pass.into()),
                &Progress::default(),
            )?;
            assert_eq!(
                index.list(&dest.join("example/Résumé")).unwrap()[0].name,
                "文章.txt"
            );
            assert_eq!(index.size(), 5120);
            let target = tempfile::tempdir()?;
            index.extract(target.path(), false, &[], &Progress::default())?;
            assert_eq!(
                fs::read_to_string(target.path().join("example/Résumé/文章.txt"))?,
                "text ".repeat(1024)
            );
        }
        Ok(())
    }
    #[test]
    fn nested_archive_keeps_virtual_paths_and_copies_out() -> Result<()> {
        let d = tempfile::tempdir()?;
        let src = d.path().join("note.txt");
        fs::write(&src, "nested")?;
        let inner = d.path().join("inner.tar.gz");
        let outer = d.path().join("outer.zip");
        let p = Progress::default();
        pack(&[src], &inner, Format::Gzip, "", None, &p)?;
        pack(&[inner], &outer, Format::Zip, "", None, &p)?;
        let index = Index::read(outer.clone(), Zeroizing::default(), &p)?;
        let path = outer.join("inner.tar.gz");
        let child = index.read_nested(path.clone(), Zeroizing::default(), &p)?;
        assert_eq!(child.list(&path).unwrap()[0].path, path.join("note.txt"));
        let dest = tempfile::tempdir()?;
        child.extract(dest.path(), false, &[path.join("note.txt")], &p)?;
        assert_eq!(fs::read_to_string(dest.path().join("note.txt"))?, "nested");
        Ok(())
    }
    #[test]
    fn small_estimates_include_empty_files_and_folders() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let src = temp.path().join("small");
        fs::create_dir_all(src.join("empty"))?;
        fs::write(src.join("empty.txt"), "")?;
        fs::write(src.join("text.txt"), "hello")?;
        let paths = [src];
        for fmt in FORMATS {
            let out = temp.path().join(format!("test.{}", fmt.suffix()));
            let plan = estimate(&paths, fmt, Options::default(), &Progress::default(), None)?;
            pack(&paths, &out, fmt, "", None, &Progress::default())?;
            assert_eq!(plan.output, out.metadata()?.len(), "{fmt:?}");
        }
        Ok(())
    }
    #[test]
    fn encrypted_interoperability() -> Result<()> {
        if std::process::Command::new("7z").arg("i").output().is_err() {
            return Ok(());
        }
        let d = tempfile::tempdir()?;
        let file = d.path().join("example.txt");
        fs::write(&file, "test payload")?;
        for fmt in [Format::Zip, Format::Seven] {
            let out = d.path().join(format!("test.{}", fmt.suffix()));
            pack(
                std::slice::from_ref(&file),
                &out,
                fmt,
                "example",
                None,
                &Progress::default(),
            )?;
            let read = |pass: &str| {
                std::process::Command::new("7z")
                    .args(["x", "-so", pass])
                    .arg(&out)
                    .output()
            };
            assert!(!read("-pwrong")?.status.success());
            let result = read("-pexample")?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(result.stdout, b"test payload");
        }
        Ok(())
    }
    #[test]
    fn cancelled_or_stale_update_preserves_original() -> Result<()> {
        let d = tempfile::tempdir()?;
        let file = d.path().join("x");
        fs::write(&file, "abc")?;
        let dest = d.path().join("example.zip");
        pack(&[file], &dest, Format::Zip, "", None, &Progress::default())?;
        let index = Index::read(dest.clone(), Zeroizing::default(), &Progress::default())?;
        let extra = d.path().join("new");
        fs::write(&extra, "extra")?;
        let before = fs::read(&dest)?;
        let paste = |p: &Progress| {
            pack(
                std::slice::from_ref(&extra),
                &dest,
                Format::Zip,
                "",
                Some((&index, &dest)),
                p,
            )
        };
        let p = Progress::default();
        p.cancel();
        assert!(paste(&p).is_err());
        assert_eq!(fs::read(&dest)?, before);
        fs::write(&dest, "changed")?;
        assert!(paste(&Progress::default()).is_err());
        assert_eq!(fs::read(&dest)?, b"changed");
        Ok(())
    }
}
