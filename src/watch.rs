//! Coalesce native events into bounded batches. Queue a wakeup, not one
//! channel message per operation. A full wakeup channel loses no filenames.
//! Native overflow, ambiguous events and large imports use the normal scan.
use super::*;
use notify::{
    Event, EventKind, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode, ModifyKind, RenameMode},
};
use std::{collections::HashMap, path::Path, sync::Mutex};

pub type Watch = std::sync::mpsc::Sender<(HashSet<PathBuf>, bool)>;
pub struct Changes {
    ready: async_channel::Receiver<()>,
    pending: Arc<Mutex<Batch>>,
}

type Paths = HashSet<PathBuf>;
const MAX_CHANGED: usize = 128;
#[derive(Default)]
struct Batch {
    dirs: HashMap<PathBuf, Option<Paths>>,
    loaders: Paths,
    lost: bool,
}
impl Batch {
    fn record(&mut self, event: notify::Result<Event>) -> bool {
        let Ok(event) = event else {
            self.lost = true;
            return true;
        };
        if event.need_rescan() {
            self.lost = true;
            return true;
        }
        let closed = matches!(
            event.kind,
            EventKind::Access(AccessKind::Close(AccessMode::Write))
        );
        if event.kind.is_access() && !closed {
            return false;
        }
        if event.paths.is_empty() {
            self.lost = true;
            return true;
        }
        let finished = closed
            || matches!(
                event.kind,
                EventKind::Create(_)
                    | EventKind::Modify(ModifyKind::Name(RenameMode::To | RenameMode::Both))
            );
        let mut dirty = false;
        for path in event.paths {
            if transfer::staging(&path) {
                continue;
            }
            dirty = true;
            if finished
                && self.loaders.len() < MAX_CHANGED
                && runner::overrides::loader(&path).is_some()
            {
                self.loaders.insert(path.clone());
            }
            if let Some(dir) = path.parent() {
                let set = self
                    .dirs
                    .entry(dir.to_owned())
                    .or_insert_with(|| Some(Paths::new()));
                if let Some(paths) = set {
                    paths.insert(path);
                    if paths.len() > MAX_CHANGED {
                        *set = None;
                    }
                }
            } else {
                self.lost = true;
            }
        }
        dirty
    }
    fn touched(&self, path: &Path) -> bool {
        self.lost
            || path
                .parent()
                .and_then(|p| self.dirs.get(p))
                .is_some_and(|set| set.as_ref().is_none_or(|s| s.contains(path)))
    }
    fn contains(&self, dir: &Path) -> bool {
        self.lost || self.dirs.contains_key(dir) || self.touched(dir)
    }
}
pub fn watch_dirs() -> (Watch, Changes) {
    let (tx, rx) = std::sync::mpsc::channel::<(HashSet<PathBuf>, bool)>();
    let (events, ready) = async_channel::bounded(1);
    let pending = Arc::new(Mutex::new(Batch::default()));
    let batch = pending.clone();
    std::thread::spawn(move || {
        let Ok(mut watcher) = notify::recommended_watcher(move |event| {
            let mut changes = batch.lock().unwrap();
            if changes.record(event) {
                let _ = events.try_send(());
            }
        }) else {
            return;
        };
        let mut paths = HashSet::new();
        let mut downloads = None;
        while let Ok((mut next, suggest)) = rx.recv() {
            if suggest {
                let paths = downloads.get_or_insert_with(runner::overrides::downloads);
                next.extend(paths.iter().cloned());
            } else {
                downloads = None
            }

            for p in paths.difference(&next) {
                let _ = watcher.unwatch(p);
            }
            for p in next.difference(&paths) {
                let _ = watcher.watch(p, RecursiveMode::NonRecursive);
            }
            paths = next;
        }
    });
    (tx, Changes { ready, pending })
}

impl Changes {
    pub fn observe(self, cx: &mut Context<Browser>) {
        cx.spawn(async move |this, cx| {
            while self.ready.recv().await.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(85))
                    .await;
                let mut changed = {
                    let mut pending = self.pending.lock().unwrap();
                    let _ = self.ready.try_recv();
                    std::mem::take(&mut *pending)
                };
                for path in changed.dirs.keys() {
                    git::invalidate(path);
                }
                if this
                    .update(cx, |s, cx| {
                        if !changed.loaders.is_empty() {
                            s.mod_candidates(
                                std::mem::take(&mut changed.loaders).into_iter().collect(),
                                cx,
                            );
                        }
                        if let Some(entry) = &s.pinned
                            && changed.touched(&entry.path)
                        {
                            let path = entry.path.clone();
                            s.pin_request = Arc::new(());
                            let ticket = Arc::downgrade(&s.pin_request);
                            let job = cx
                                .background_executor()
                                .spawn(async move { Entry::read(path) });
                            cx.spawn(async move |view, cx| {
                                let updated = job.await;
                                let _ = view.update(cx, |s, cx| {
                                    if ticket.strong_count() > 0
                                        && s.pinned.as_ref().is_some_and(|e| {
                                            e.path == updated.path && e.stamp != updated.stamp
                                        })
                                    {
                                        s.pinned = Some(updated);
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                        if let Some(d) = &s.creation
                            && let Some(changed) = changed
                                .dirs
                                .keys()
                                .find(|p| **p != d.base && d.tab.path.starts_with(p))
                        {
                            s.refresh_creation(changed, cx);
                        }

                        if s.folder_preview.is_some() {
                            s.refresh_changes(None, &changed, cx);
                        }
                        for i in 0..s.panes.len() {
                            s.refresh_changes(Some(i), &changed, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}
// Prepare the permutation on a worker. The GUI only moves the rows which
// changed (swap_remove in descending order followed by append). No deep
// copy of the snapshot and no syscall or full list sort in the draw loop.
struct Patch {
    remove: Vec<usize>,
    add: Vec<Entry>,
    ids: Vec<usize>,
    removed: Vec<PathBuf>,
    positions: Vec<usize>,
}
impl Patch {
    fn prepare(
        parent: &Path,
        changes: Paths,
        data: &[Entry],
        ids: &[usize],
        pins: &DirectoryPins,
        order: (bool, Sort, bool),
    ) -> std::io::Result<Option<Self>> {
        use std::{io, os::unix::fs::MetadataExt};
        let (hidden, sort, reverse) = order;
        // Read access could have been revoked since the original scan.
        drop(fs::read_dir(parent)?);
        let mut edits = HashMap::with_capacity(changes.len());
        for path in changes {
            let update = match path.symlink_metadata() {
                Ok(meta) => {
                    if meta.is_file() && meta.nlink() > 1 {
                        // One write can affect several names.
                        return Err(io::ErrorKind::Unsupported.into());
                    }
                    Some(Entry::from_metadata(path.clone(), Some(meta), true))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            edits.insert(path.into_os_string(), update);
        }
        let mut remove = Vec::new();
        let mut add = Vec::new();
        let mut removed = Vec::new();
        let mut replaced = Vec::new();
        for (id, previous) in data.iter().enumerate() {
            if edits.is_empty() {
                break;
            }
            if let Some(update) = edits.remove(previous.path.as_os_str()) {
                if update.as_ref() == Some(previous) {
                    continue;
                }
                remove.push(id);
                if let Some(entry) = update {
                    replaced.push((id, add.len()));
                    add.push(entry);
                } else {
                    removed.push(previous.path.clone());
                }
            }
        }
        add.extend(edits.into_values().flatten());
        if remove.is_empty() && add.is_empty() {
            return Ok(None);
        }
        // source maps a new row to its old slot. positions tracks old slots
        // through the same swaps for selection and the projected view.
        let mut source = (0..data.len()).collect::<Vec<_>>();
        for &id in remove.iter().rev() {
            source.swap_remove(id);
        }
        let mut positions = vec![usize::MAX; data.len()];
        for (to, &from) in source.iter().enumerate() {
            positions[from] = to;
        }
        let mut visible = Vec::with_capacity(ids.len() + add.len());
        visible.extend(
            ids.iter()
                .map(|&i| positions[i])
                .filter(|&i| i != usize::MAX),
        );
        for (i, entry) in add.iter().enumerate() {
            if !hidden && entry.name.starts_with('.') {
                continue;
            }
            let pos = visible.partition_point(|&id| {
                let other = if id < source.len() {
                    &data[source[id]]
                } else {
                    &add[id - source.len()]
                };
                pins.precedes(other, entry, sort, reverse)
            });
            visible.insert(pos, source.len() + i);
        }
        for (from, offset) in replaced {
            positions[from] = source.len() + offset;
        }
        Ok(Some(Self {
            remove,
            add,
            ids: visible,
            removed,
            positions,
        }))
    }
    fn apply(self, t: &mut Tab) -> bool {
        let Some(data) = Arc::get_mut(&mut t.data) else {
            return false;
        };
        for id in self.remove.into_iter().rev() {
            data.swap_remove(id);
        }
        data.extend(self.add);
        for path in self.removed {
            t.selection.remove(&path);
        }
        let locate = |pos: usize| {
            let dest = self.positions[*t.ids.get(pos)?];
            self.ids.iter().position(|&id| id == dest)
        };
        t.cursor = t.cursor.and_then(locate);
        t.anchor = locate(t.anchor).or(t.cursor).unwrap_or_default();
        t.ids = Arc::new(self.ids);
        true
    }
}

impl Browser {
    fn refresh_changes(&mut self, target: Option<usize>, changes: &Batch, cx: &mut Context<Self>) {
        let i = target.unwrap_or(PREVIEW);
        let t = self.view_tab(i);
        let repo = t.git.as_ref().is_some_and(|g| changes.contains(&g.git_dir));
        if !changes.contains(&t.path) {
            if repo {
                self.refresh_git(i, self.dialog == Some(Cmd::Git) && i == self.active, cx)
            }
            return;
        }
        let Some(paths) = changes
            .dirs
            .get(&t.path)
            .and_then(Option::as_ref)
            .filter(|_| {
                !changes.touched(&t.path)
                    && !t.loading
                    && !t.scanning
                    && t.error.is_none()
                    && t.filter.is_empty()
                    && t.draft.is_none()
                    && t.access == admin::Access::Normal
                    && t.path != recycle::place()
                    && self.archives.find(&t.path).is_none()
                    && admin::local(&t.path, &self.mounts)
            })
        else {
            self.load_target(target, true, cx);
            return;
        };
        let paths = paths.clone();
        let dir = t.path.clone();
        let data = t.data.clone();
        let ids = t.ids.clone();
        let request = t.request;
        let pins = t.pins.clone();
        let s = &self.settings;
        let order = (s.hidden, s.sort, s.reverse);
        if t.git.is_some() || paths.contains(&dir.join(".git")) {
            self.refresh_git(i, self.dialog == Some(Cmd::Git) && i == self.active, cx)
        }
        // If a filter, manual refresh or a second batch supersedes this
        // job, it will read the full directory including these changes.
        self.view_tab_mut(i).unwrap().scanning = true;
        let job = cx
            .background_executor()
            .spawn(async move { Patch::prepare(&dir, paths, &data, &ids, &pins, order) });
        cx.spawn(async move |this, cx| {
            let patch = job.await;
            let _ = this.update(cx, |s, cx| {
                // A pane may have changed position during the metadata read.
                let target = match target {
                    Some(_) => match s.panes.iter().position(|p| p.tab().request == request) {
                        Some(position) => Some(position),
                        None => return,
                    },
                    None => None,
                };
                let i = target.unwrap_or(PREVIEW);
                let Some(t) = s.view_tab_mut(i).filter(|t| t.request == request) else {
                    return;
                };
                t.scanning = false;
                let patch = match patch {
                    Ok(Some(p)) => p,
                    Ok(None) => return,
                    Err(_) => return s.load_target(target, true, cx),
                };
                let path = t.path.clone();
                s.warm.folders.retain(|c| c.path != path);
                s.cache.retain(|c| c.path != path);
                let t = s.view_tab_mut(i).unwrap();
                if !patch.apply(t) {
                    // A rename dialog or another snapshot reader is active.
                    return s.load_target(target, true, cx);
                }
                if t.data.len() <= 150_000 {
                    let cached = CachedDirectory {
                        path: path.clone(),
                        data: t.data.clone(),
                        ids: t.ids.clone(),
                        options: (order.0, order.1, order.2, String::new(), t.pins.clone()),
                    };
                    CachedDirectory::remember(&mut s.cache, cached);
                }
                if i == s.active && s.creation.is_some() {
                    s.refresh_creation(&path, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::{Batch, MAX_CHANGED, Patch, Paths};
    use crate::Tab;
    use crate::files::{DirectoryPins, Entry, Sort, project_view, scan};
    use notify::{
        Event, EventKind,
        event::{AccessKind, AccessMode, Flag},
    };
    use std::{fs, path::Path, sync::Arc};

    #[test]
    fn bursts_coalesce_and_overflow_is_never_silently_dropped() {
        let mut b = Batch::default();
        let dir = Path::new("/example");
        let p = dir.join("dsound.dll");
        assert!(!b.record(Ok(
            Event::new(EventKind::Access(AccessKind::Read)).add_path(p.clone())
        )));
        for _ in 0..200 {
            assert!(
                b.record(Ok(Event::new(EventKind::Access(AccessKind::Close(
                    AccessMode::Write
                )))
                .add_path(p.clone())))
            );
        }
        assert_eq!(b.loaders.len(), 1);
        assert_eq!(b.dirs[dir].as_ref().unwrap().len(), 1);
        assert!(b.touched(&p) && !b.touched(&dir.join("another")));
        for n in 0..MAX_CHANGED {
            b.record(Ok(
                Event::new(EventKind::Any).add_path(dir.join(n.to_string()))
            ));
        }
        assert!(b.dirs[dir].is_none() && !b.lost);
        assert!(b.record(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan))));
        assert!(b.lost && b.contains(Path::new("/some/other/folder")));
    }

    #[test]
    fn patches_match_full_projection_in_every_sort_and_keep_selection() -> anyhow::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir()?;
        let base = root.path();
        for n in 0..36 {
            fs::write(base.join(format!("file{n}.txt")), vec![3; n])?;
        }
        fs::create_dir(base.join("pinned"))?;
        fs::create_dir(base.join("ordinary"))?;
        let invalid = base.join(std::ffi::OsStr::from_bytes(b"x\xff"));
        fs::write(&invalid, b"one")?;
        let before = scan(base, || true, |_| {})?;
        let mut changed = Paths::new();
        for name in [
            "file35.txt",
            "file0.txt",
            "file7.txt",
            "file30.txt",
            "file12.txt",
            "file22.txt",
        ] {
            let path = base.join(name);
            fs::remove_file(&path)?;
            changed.insert(path);
        }
        fs::create_dir(base.join("file30.txt"))?;
        for name in ["file5.txt", ".hidden", "bundle.zip", "added.rs"] {
            let path = base.join(name);
            fs::write(&path, vec![5; 82])?;
            changed.insert(path);
        }
        fs::write(&invalid, b"replacement")?;
        changed.insert(invalid);
        let old = base.join("file11.txt");
        let new = base.join("moved.mp4");
        fs::rename(&old, &new)?;
        changed.extend([old, new]);
        fs::create_dir(base.join("new-pin"))?;
        changed.insert(base.join("new-pin"));
        let after = scan(base, || true, |_| {})?;
        for archives in [false, true] {
            let mut pins = DirectoryPins::for_path(
                base,
                Path::new("/unused"),
                &[base.join("new-pin"), base.join("pinned")],
                "",
            );
            pins.archives = archives;
            for order in [Sort::Name, Sort::Size, Sort::Modified, Sort::Kind] {
                for hidden in [false, true] {
                    for reverse in [false, true] {
                        let project = |data: &[Entry]| {
                            let mut ids = project_view(archives, data, hidden, "", order, reverse);
                            pins.arrange(data, &mut ids);
                            ids
                        };
                        let mut t = Tab::new(base.into(), false);
                        t.data = Arc::new(before.as_ref().clone());
                        t.ids = Arc::new(project(&before));
                        t.cursor = t.ids.iter().position(|&i| t.data[i].name == "file5.txt");
                        t.anchor = t
                            .ids
                            .iter()
                            .position(|&i| t.data[i].name == "file13.txt")
                            .unwrap();
                        let keep = base.join("file5.txt");
                        t.selection.extend([keep.clone(), base.join("file7.txt")]);
                        let patch = Patch::prepare(
                            base,
                            changed.clone(),
                            &before,
                            &t.ids,
                            &pins,
                            (hidden, order, reverse),
                        )?
                        .unwrap();
                        assert!(patch.apply(&mut t));
                        assert_eq!(t.selection, Paths::from([keep.clone()]));
                        assert_eq!(t.entry(t.cursor.unwrap()).path, keep);
                        assert_eq!(t.entry(t.anchor).name, "file13.txt");
                        assert_eq!(t.data.len(), after.len());
                        let expected = project(&after);
                        assert!(
                            t.ids
                                .iter()
                                .map(|&i| &t.data[i])
                                .eq(expected.iter().map(|&i| &after[i])),
                            "{archives} {order:?} {hidden} {reverse}"
                        );
                        assert!(
                            Patch::prepare(
                                base,
                                changed.clone(),
                                &t.data,
                                &t.ids,
                                &pins,
                                (hidden, order, reverse)
                            )?
                            .is_none()
                        );
                    }
                }
            }
        }
        Ok(())
    }
}
