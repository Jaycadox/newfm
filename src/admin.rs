//! Explicit, operation-scoped retries via the desktop's GVfs admin backend.
//! NewFM stays unprivileged. No password, privileged subprocess or mounted path
//! is passed to the file opener, terminal, watchers or speculative workers.
use crate::{
    files::{Entry, Operation, Snapshot},
    safety::Review,
    storage::Mounts,
};
use anyhow::{Context, Result, ensure};
use gio::{
    Cancellable, File, FileCopyFlags, FileQueryInfoFlags, FileType, IOErrorEnum, prelude::*,
};
use std::{
    io::{self, Write},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    #[default]
    Normal,
    Locked,
    Requesting,
    Listing,
}

pub fn denied(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
            || cause
                .downcast_ref::<gio::glib::Error>()
                .is_some_and(|e| e.matches(IOErrorEnum::PermissionDenied))
    })
}
pub fn local(path: &Path, mounts: &Mounts) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && !["/proc", "/sys", "/dev"]
            .iter()
            .any(|p| path.starts_with(p))
        && !path
            .ancestors()
            .find_map(|p| mounts.get(p))
            .is_some_and(|v| v.network || v.gvfs)
}

fn admin_file(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "An absolute path is required");
    // GIO escapes raw Unix filename bytes, including literal %, #, ? and newlines.
    let uri = File::for_path(path).uri();
    let rest = uri.strip_prefix("file:").context("Expected a local path")?;
    Ok(File::for_uri(&format!("admin:{rest}")))
}
pub(crate) fn authorize(path: &Path) -> Result<File> {
    let file = admin_file(path)?;
    ensure!(
        file.has_uri_scheme("admin"),
        "Administrator access requires GVfs and a Polkit agent"
    );
    let context = gio::glib::MainContext::new();
    let mount = context.block_on(async {
        file.mount_enclosing_volume_future(gio::MountMountFlags::NONE, gio::MountOperation::NONE)
            .await
    });
    if let Err(e) = mount
        && !e.matches(IOErrorEnum::AlreadyMounted)
    {
        if e.matches(IOErrorEnum::Cancelled) || e.matches(IOErrorEnum::FailedHandled) {
            anyhow::bail!("Authorization cancelled")
        }
        if e.matches(IOErrorEnum::NotSupported) {
            anyhow::bail!("Administrator access requires GVfs and a running Polkit agent")
        }
        return Err(e).context("Administrator access was not granted");
    }
    Ok(file)
}

pub fn scan(path: &Path, live: impl Fn() -> bool) -> Result<Snapshot> {
    ensure!(live(), "Scan superseded");
    let file = authorize(path)?;
    enumerate(&file, path, live)
}
fn enumerate(file: &File, path: &Path, live: impl Fn() -> bool) -> Result<Snapshot> {
    let list = file.enumerate_children(
        concat!(
            "standard::name,standard::type,standard::is-symlink,standard::size,",
            "unix::mode,time::modified,time::changed,time::changed-usec"
        ),
        FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Cancellable::NONE,
    )?;
    let mut entries = Vec::new();
    loop {
        ensure!(live(), "Scan superseded");
        let Some(info) = list.next_file(Cancellable::NONE)? else {
            break;
        };
        let name = info.name();
        ensure!(
            name.file_name() == Some(name.as_os_str()),
            "Invalid directory entry"
        );
        let mut e = Entry::draft(
            path,
            &name.to_string_lossy(),
            info.file_type() == FileType::Directory,
        );
        e.path = path.join(name);
        e.regular = info.file_type() == FileType::Regular;
        e.link = info.is_symlink() || info.file_type() == FileType::SymbolicLink;
        e.mode = info.attribute_uint32("unix::mode");
        e.size = info.size().max(0) as u64;
        e.modified = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(info.attribute_uint64("time::modified")));
        e.stamp = (info.attribute_uint64("time::changed") as i64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(info.attribute_uint32("time::changed-usec") as i64 * 1000);
        entries.push(e);
    }
    Ok(Arc::new(entries))
}

pub fn affects(op: &Operation, dir: &Path) -> bool {
    let child = |p: &std::path::PathBuf| p.parent() == Some(dir);
    match op {
        Operation::Create(p, _, base) => child(p) || base == dir,
        Operation::Rename(a, b) => child(a) || child(b),
        Operation::Paste(paths, dst, cut) => dst == dir || (*cut && paths.iter().any(child)),
        Operation::Trash(paths) => paths.iter().any(child),
        Operation::Remove(r) => r.paths.iter().any(child),
        Operation::Restore(_) => true,
        Operation::Batch(pairs) => pairs.iter().any(|(a, b)| child(a) || child(b)),
    }
}

// Never replay a partially completed batch, recursively copy a tree as root,
// or turn a failed trash operation into a permanent delete.
pub fn review(op: &Operation, mounts: &Mounts) -> Option<Review> {
    use Operation::*;
    let (action, source, target) = match op {
        Create(path, true, _) => ("Create folder", path, None),
        Create(path, false, _) => ("Create file", path, None),
        Rename(from, to) => ("Rename", from, Some(to.clone())),
        Paste(paths, dir, cut) if paths.len() == 1 => {
            let src = &paths[0];
            (
                if *cut { "Move" } else { "Copy" },
                src,
                Some(dir.join(src.file_name()?)),
            )
        }
        _ => return None,
    };
    if !local(source, mounts) || target.as_deref().is_some_and(|p| !local(p, mounts)) {
        return None;
    }
    // Run on the worker. A previous attempt may already have created the target.
    let destination = target.as_ref().unwrap_or(source);
    if destination.symlink_metadata().is_ok() {
        return None;
    }
    if matches!(op, Paste(_, _, false)) {
        match source.symlink_metadata() {
            Ok(m) if m.is_file() => (),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => (),
            _ => return None,
        }
    }
    Some(Review {
        action,
        source: source.clone(),
        target,
        count: 1,
        blocked: false,
        reason: "Administrator authorization is required for this operation.",
    })
}
const NO_FOLLOW: FileCopyFlags = FileCopyFlags::NOFOLLOW_SYMLINKS;
pub fn run(op: &Operation, progress: Option<&crate::transfer::Progress>) -> Result<()> {
    use Operation::*;
    match op {
        Create(path, folder, base) => {
            // Verify each component independently before authorizing a nested write.
            let mut parent = base.clone();
            for component in path
                .parent()
                .context("Missing parent")?
                .strip_prefix(base)?
                .components()
            {
                anyhow::ensure!(
                    matches!(component, std::path::Component::Normal(_)),
                    "Invalid folder"
                );
                parent.push(component);
                let dir = authorize(&parent)?;
                match dir.query_file_type(
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    Cancellable::NONE,
                ) {
                    FileType::Directory => (),
                    FileType::Unknown => dir.make_directory(Cancellable::NONE)?,
                    _ => anyhow::bail!("Expected a folder at {}", parent.display()),
                }
            }
            let file = authorize(path)?;
            if *folder {
                file.make_directory(Cancellable::NONE)?
            } else {
                file.create(gio::FileCreateFlags::NONE, Cancellable::NONE)?
                    .close(Cancellable::NONE)?;
            }
        }
        Rename(src, dst) => move_one(src, dst)?,
        Paste(paths, dir, cut) if paths.len() == 1 => {
            let src = &paths[0];
            let dst = dir.join(src.file_name().context("Missing name")?);
            if *cut {
                move_one(src, &dst)?;
            } else {
                let progress = progress.context("Missing copy progress")?;
                use rustix::fs::{Mode, OFlags, open};
                let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                match open(src, flags, Mode::empty()).map_err(io::Error::from) {
                    Ok(fd) => {
                        let input = std::fs::File::from(fd);
                        ensure!(
                            input.metadata()?.is_file(),
                            "Only regular files can be copied"
                        );
                        let out = authorize(&dst)?;
                        copy_in(input, &out, progress)?;
                    }
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                        copy_out(&authorize(src)?, &dst, progress)?;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        _ => anyhow::bail!("This operation cannot be retried as administrator"),
    }
    Ok(())
}
fn move_one(src: &Path, dst: &Path) -> Result<()> {
    let from = authorize(src)?;
    from.move_(
        &admin_file(dst)?,
        NO_FOLLOW | FileCopyFlags::NO_FALLBACK_FOR_MOVE,
        Cancellable::NONE,
        None,
    )?;
    Ok(())
}

fn copy_out(input: &File, dst: &Path, progress: &crate::transfer::Progress) -> Result<()> {
    let info = input.query_info(
        "standard::type,standard::size",
        FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Cancellable::NONE,
    )?;
    ensure!(
        info.file_type() == FileType::Regular,
        "Only regular files can be copied"
    );
    let mut reader = input.read(Cancellable::NONE)?.into_read();
    progress.copy_private(&mut reader, dst, info.size().try_into()?)
}

fn copy_in(
    mut input: std::fs::File,
    dst: &File,
    progress: &crate::transfer::Progress,
) -> Result<()> {
    let before = input.metadata()?;
    let parent = dst.parent().context("Missing destination")?;
    let stage = parent.child(format!(".newfm-{}", gio::glib::uuid_string_random()));
    let output = stage.create(gio::FileCreateFlags::PRIVATE, Cancellable::NONE)?;
    let result = (|| -> Result<()> {
        let mut writer = output.clone().into_write();
        progress.stream(&mut input, &mut writer, before.len())?;
        writer.flush()?;
        output.close(Cancellable::NONE)?;
        let after = input.metadata()?;
        ensure!(
            before.len() == after.len() && before.modified()? == after.modified()?,
            "Source changed while copying"
        );
        stage.move_(
            dst,
            NO_FOLLOW | FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            Cancellable::NONE,
            None,
        )?;
        progress.unconfirmed();
        Ok(())
    })();
    if result.is_err() {
        let _ = output.close(Cancellable::NONE);
        let _ = stage.delete(Cancellable::NONE);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::Progress;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn only_permission_errors_trigger_review() {
        for (kind, expected) in [
            (io::ErrorKind::PermissionDenied, true),
            (io::ErrorKind::NotFound, false),
            (io::ErrorKind::AlreadyExists, false),
        ] {
            let error = anyhow::Error::new(io::Error::from(kind)).context("outer");
            assert_eq!(denied(&error), expected);
        }
        assert!(denied(
            &gio::glib::Error::new(IOErrorEnum::PermissionDenied, "denied").into()
        ));
    }

    #[test]
    fn review_is_one_local_operation() {
        let mounts = Mounts::default();
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("out");
        fs::write(&src, "one").unwrap();
        fs::create_dir(&dst).unwrap();
        let copy = Operation::Paste(vec![src.clone()], dst.clone(), false);
        let mut remote = crate::storage::Volume::default();
        remote.network = true;
        let network = Arc::new(std::collections::HashMap::from([(dst.clone(), remote)]));
        assert!(review(&copy, &network).is_none());
        assert!(affects(&copy, &dst));
        assert!(!affects(&copy, dir.path()));
        let r = review(&copy, &mounts).unwrap();
        assert_eq!(r.source, src);
        assert_eq!(r.target.unwrap(), dst.join("source"));
        for op in [
            Operation::Paste(vec![src.clone(), src.clone()], dst.clone(), false),
            Operation::Paste(vec![dst.clone()], dst.clone(), false),
            Operation::Trash(vec![src.clone()]),
            Operation::Batch(vec![(src.clone(), dst.clone())]),
            Operation::Create("/proc/example".into(), false, "/".into()),
            Operation::Create("/tmp/../dev/example".into(), false, "/".into()),
        ] {
            assert!(review(&op, &mounts).is_none());
        }
        fs::write(dst.join("source"), "existing").unwrap();
        assert!(review(&copy, &mounts).is_none());
    }

    #[test]
    fn enumeration_keeps_names_and_links_and_can_stop() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let path = base.join("a %20 #?\n");
        fs::write(&path, "abc").unwrap();
        fs::create_dir(base.join("folder")).unwrap();
        symlink(&path, base.join("link")).unwrap();
        let file = File::for_path(base);
        assert!(enumerate(&file, base, || false).is_err());
        let entries = enumerate(&file, base, || true).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(
            entries
                .iter()
                .any(|e| e.path == path && e.regular && e.size == 3)
        );
        assert!(entries.iter().any(|e| e.link && !e.regular));
        assert!(entries.iter().any(|e| e.dir));
        let uri = admin_file(&path)
            .unwrap()
            .uri()
            .replacen("admin:", "file:", 1);
        assert_eq!(File::for_uri(&uri).path().unwrap(), path);
    }

    #[test]
    fn staged_transfers_are_private_and_no_clobber() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        let data = vec![42u8; 1024 * 1024 + 11];
        fs::write(&src, &data).unwrap();
        for inbound in [true, false] {
            let run = || {
                let progress = Progress::default();
                if inbound {
                    copy_in(
                        fs::File::open(&src).unwrap(),
                        &File::for_path(&dst),
                        &progress,
                    )
                } else {
                    copy_out(&File::for_path(&src), &dst, &progress)
                }
            };
            run().unwrap();
            assert_eq!(fs::read(&dst).unwrap(), data);
            assert_eq!(dst.metadata().unwrap().permissions().mode() & 0o077, 0);
            fs::write(&dst, "keep").unwrap();
            assert!(run().is_err());
            assert_eq!(fs::read(&dst).unwrap(), b"keep");
            fs::remove_file(&dst).unwrap();
            assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        }
        assert!(
            Progress::default()
                .copy_private(&mut &b"short"[..], &dst, 10)
                .is_err()
        );
        assert!(!dst.exists());
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }
}
