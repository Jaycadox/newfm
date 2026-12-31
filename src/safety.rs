//! Classify the complete request before starting the first write. Resolve
//! parent aliases off the UI thread, but never follow a source symlink that
//! will itself be moved, copied or trashed.
use super::{Browser, Context, Operation, PathBuf, home, storage};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub struct Review {
    pub action: &'static str,
    pub reason: &'static str,
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub count: usize,
    pub blocked: bool,
}

pub struct Pending {
    pub review: Review,
    pub operation: Operation,
    pub authorize: bool,
}

struct Policy {
    home: PathBuf,
    favorites: HashSet<PathBuf>,
    mounts: storage::Mounts,
}

fn system_root(p: &Path) -> bool {
    matches!(
        p.to_str(),
        Some(
            "/bin"
                | "/boot"
                | "/dev"
                | "/efi"
                | "/etc"
                | "/home"
                | "/lib"
                | "/lib32"
                | "/lib64"
                | "/media"
                | "/mnt"
                | "/opt"
                | "/proc"
                | "/root"
                | "/run"
                | "/sbin"
                | "/srv"
                | "/sys"
                | "/tmp"
                | "/usr"
                | "/var"
                | "/lost+found"
        )
    )
}

fn sensitive(dir: &Path) -> bool {
    matches!(
        dir.to_str(),
        Some("/" | "/home" | "/root" | "/var" | "/lib32")
    ) || [
        "/etc", "/boot", "/efi", "/bin", "/sbin", "/lib", "/lib64", "/usr", "/dev", "/sys",
        "/proc", "/var/lib",
    ]
    .iter()
    .any(|p| dir.starts_with(p))
}

impl Policy {
    fn check(&self, op: &Operation) -> Option<Review> {
        use Operation::*;
        let (action, count) = match op {
            Paste(items, _, cut) => (if *cut { "Move" } else { "Copy" }, items.len()),
            Rename(..) => ("Rename", 1),
            Batch(pairs) => ("Rename", pairs.len()),
            Trash(items) => ("Move to trash", items.len()),
            Restore(_) => return None,
            Remove(r) => (
                if r.clear {
                    "Clear Trash"
                } else {
                    "Delete immediately"
                },
                r.paths.len(),
            ),
            Create(..) => ("Create", 1),
        };
        let personal = self
            .home
            .canonicalize()
            .unwrap_or_else(|_| self.home.clone());
        let mut dirs = HashMap::<PathBuf, PathBuf>::new();
        let mut resolve = |dir: &Path| {
            dirs.entry(dir.to_owned())
                .or_insert_with(|| dir.canonicalize().unwrap_or_else(|_| dir.to_owned()))
                .clone()
        };
        let mut review = None;
        let mut inspect = |src: &Path, target: Option<&Path>| {
            let parent = src.parent().map(&mut resolve).unwrap_or_default();
            let path = src
                .file_name()
                .map_or_else(|| resolve(src), |name| parent.join(name));
            let copy = matches!(op, Paste(_, _, false));
            let create = matches!(op, Create(..));
            let destination = target.map(|dst| {
                if matches!(op, Paste(..)) {
                    resolve(dst)
                } else {
                    resolve(dst.parent().unwrap_or(dst))
                }
            });
            let system = system_root(&path);
            let personal_root = personal.starts_with(&path) || self.home.starts_with(src);
            let mount = self.mounts.contains_key(&path);
            let (blocked, reason) = if !create && path == Path::new("/") {
                (
                    true,
                    "The filesystem root cannot be transferred or removed.",
                )
            } else if !create && !copy && personal_root {
                (true, "This would move or remove your home directory.")
            } else if !create && !copy && (system || mount) {
                (true, "This is a system folder or a mounted volume.")
            } else if !create && copy && (system || personal_root || mount) {
                (
                    false,
                    "This would copy an entire system folder, home directory or volume.",
                )
            } else if copy
                && (self.favorites.contains(src) || self.favorites.contains(&path))
                && destination
                    .as_ref()
                    .is_some_and(|dst| self.favorites.contains(dst))
            {
                (
                    false,
                    "This would copy a sidebar folder into another sidebar folder.",
                )
            } else if !copy
                && !create
                && (self.favorites.contains(src) || self.favorites.contains(&path))
            {
                (
                    false,
                    "This folder is a Place or bookmark. Its shortcut could stop working.",
                )
            } else if !copy
                && !create
                && (matches!(
                    path.file_name().and_then(|s| s.to_str()),
                    Some(".git" | ".ssh" | ".gnupg")
                ) || (parent == personal
                    && matches!(
                        path.file_name().and_then(|s| s.to_str()),
                        Some(".local" | ".config" | ".mozilla" | ".password-store")
                    )))
            {
                (
                    false,
                    "Applications or tools may depend on this hidden folder.",
                )
            } else if (!copy && sensitive(&parent)) || destination.as_deref().is_some_and(sensitive)
            {
                (false, "This changes a system location.")
            } else if matches!(op, Paste(_, _, true))
                && destination.as_deref().and_then(Path::parent) == Some(&parent)
                && src.symlink_metadata().is_ok_and(|m| m.is_dir())
            {
                (
                    false,
                    "This would nest a folder inside a neighboring folder.",
                )
            } else {
                return false;
            };
            if blocked || review.is_none() {
                review = Some(Review {
                    action,
                    reason,
                    source: src.into(),
                    target: target.map(Path::to_owned),
                    count,
                    blocked,
                });
            }
            blocked
        };
        match op {
            Paste(items, dir, _) => {
                items.iter().any(|p| inspect(p, Some(dir)));
            }
            Rename(src, dst) => {
                inspect(src, Some(dst));
            }
            Batch(pairs) => {
                pairs
                    .iter()
                    .any(|(src, dst)| src != dst && inspect(src, Some(dst)));
            }
            Restore(_) => unreachable!(),
            Remove(r) => {
                r.paths.iter().any(|p| inspect(p, None));
                if review.is_none() {
                    review = Some(Review {
                        action,
                        reason: if r.clear {
                            "Permanently delete all items in Trash? This cannot be undone."
                        } else {
                            "This permanently deletes the selection. It cannot be undone."
                        },
                        source: r.paths[0].clone(),
                        target: None,
                        count,
                        blocked: false,
                    });
                }
            }
            Trash(items) => {
                items.iter().any(|p| inspect(p, None));
            }
            Create(dst, _, _) => {
                inspect(dst, None);
            }
        }
        if review.is_none() && count >= 100 {
            let source = match op {
                Paste(paths, _, true) | Trash(paths) => paths.first(),
                Batch(pairs) => pairs.first().map(|(src, _)| src),
                _ => None,
            };
            if let Some(src) = source {
                review = Some(Review {
                    action,
                    reason: "This affects at least 100 items.",
                    source: src.parent().unwrap_or(src).to_owned(),
                    target: match op {
                        Paste(_, dst, _) => Some(dst.clone()),
                        _ => None,
                    },
                    count,
                    blocked: false,
                });
            }
        }
        review
    }
}

impl Browser {
    pub(super) fn operate(&mut self, mut op: Operation, cx: &mut Context<Self>) {
        if self.busy || self.pending.is_some() {
            self.message = "Wait for the current operation to finish".into();
            cx.notify();
            return;
        }
        if let Operation::Paste(_, dir, _) = &op
            && dir == crate::recycle::place()
        {
            self.message = "Use Move to trash to recycle items".into();
            cx.notify();
            return;
        }
        if let Operation::Paste(paths, dir, cut) = &op
            && self.archive_paste(paths, dir, *cut, cx)
        {
            return;
        }
        if !self.settings.common_sense && !matches!(op, Operation::Remove(_)) {
            self.execute(op, cx);
            return;
        }
        let policy = Policy {
            home: home(),
            favorites: self
                .places
                .iter()
                .map(|(_, _, p)| p)
                .chain(&self.settings.bookmarks)
                .cloned()
                .collect(),
            mounts: self.mounts.clone(),
        };
        self.busy = true;
        let check = cx.background_executor().spawn(async move {
            if let Operation::Remove(request) = &mut op {
                request.prepare()?;
            }
            Ok::<_, anyhow::Error>((policy.check(&op), op))
        });
        cx.spawn(async move |view, cx| {
            let result = check.await;
            let _ = view.update(cx, |s, cx| {
                s.busy = false;
                let (review, operation) = match result {
                    Ok(value) => value,
                    Err(e) => {
                        s.message = format!("{e:#}");
                        cx.notify();
                        return;
                    }
                };
                if let Some(review) = review {
                    s.pending = Some(Pending {
                        review,
                        operation,
                        authorize: false,
                    });
                    cx.notify();
                } else {
                    s.execute(operation, cx)
                }
            });
        })
        .detach();
    }

    pub fn answer_review(&mut self, approve: bool, cx: &mut Context<Self>) {
        if let Some(p) = self.pending.take()
            && approve
            && !p.review.blocked
        {
            self.execute_access(p.operation, p.authorize, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    #[test]
    fn protect_roots_aliases_batches_and_pinned_paths() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let home = base.join("personal");
        let downloads = home.join("Downloads");
        let other = home.join("Other");
        let link = base.join("alias");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        symlink(&home, &link).unwrap();
        let policy = Policy {
            home: home.clone(),
            mounts: Default::default(),
            favorites: HashSet::from([downloads.clone()]),
        };
        use Operation::*;
        for p in [
            PathBuf::from("/"),
            PathBuf::from("/usr"),
            home.clone(),
            base.into(),
        ] {
            assert!(
                policy
                    .check(&Remove(crate::recycle::Removal::new(
                        vec![p.clone()],
                        false,
                        false
                    )))
                    .unwrap()
                    .blocked
            );
            assert!(policy.check(&Trash(vec![p])).unwrap().blocked)
        }
        assert!(
            policy
                .check(&Batch(vec![
                    (downloads.clone(), base.join("a")),
                    (home.clone(), base.join("b"))
                ]))
                .unwrap()
                .blocked
        );
        assert!(
            !policy
                .check(&Rename(link.join("Downloads"), link.join("Renamed")))
                .unwrap()
                .blocked
        );
        assert!(policy.check(&Trash(vec![link])).is_none());
        assert!(
            policy
                .check(&Paste(vec![other.clone()], downloads.clone(), true))
                .is_some()
        );
        assert!(
            policy
                .check(&Paste(vec![other.clone()], downloads.clone(), false))
                .is_none()
        );
        assert!(
            policy
                .check(&Paste(vec![other.join("a")], downloads, true))
                .is_none()
        );
        assert!(
            policy
                .check(&Create("/etc/example".into(), false, "/etc".into()))
                .is_some()
        );
        assert!(
            policy
                .check(&Paste(vec![other], "/".into(), false))
                .is_some()
        );
        assert!(
            serde_json::from_str::<crate::files::Settings>("{}")
                .unwrap()
                .common_sense
        );
    }
}
