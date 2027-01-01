// Draft listings are private to the editor. They never enter the directory
// cache, history, selection, preview or file-operation targets.
use super::*;
use anyhow::{Result, ensure};
use std::path::Path;

fn parse(base: &Path, input: &str, folder: bool) -> Result<(PathBuf, bool), &'static str> {
    let name = input.strip_suffix('/').unwrap_or(input);
    if input.starts_with('/') {
        return Err("Use a relative path");
    }
    for part in name.split('/') {
        if part.is_empty() || matches!(part, "." | "..") || part.contains('\0') {
            return Err("Invalid name");
        }
        if part.len() > 255 {
            return Err("Name too long");
        }
    }
    Ok((base.join(name), folder || input.ends_with('/')))
}

// Anchor writes to directory descriptors. A replaced parent cannot redirect
// the remaining components through a symlink, and the leaf is always exclusive.
pub fn commit(base: &Path, dst: &Path, folder: bool) -> Result<()> {
    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir = open(base, flags, Mode::empty()).map_err(std::io::Error::from)?;
    let relative = dst.strip_prefix(base)?;
    let leaf = relative
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Missing name"))?;
    for part in relative.parent().unwrap().components() {
        ensure!(
            matches!(part, std::path::Component::Normal(_)),
            "Invalid folder"
        );
        let name = part.as_os_str();
        let next = || openat(&dir, name, flags | OFlags::NOFOLLOW, Mode::empty());
        dir = match next() {
            Err(rustix::io::Errno::NOENT) => {
                match mkdirat(&dir, name, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => (),
                    Err(e) => return Err(std::io::Error::from(e).into()),
                }
                next()
            }
            other => other,
        }
        .map_err(std::io::Error::from)?;
    }
    if folder {
        mkdirat(&dir, leaf, Mode::from_raw_mode(0o777)).map_err(std::io::Error::from)?;
    } else {
        openat(
            &dir,
            leaf,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )
        .map_err(std::io::Error::from)?;
    }
    Ok(())
}

struct Listing {
    data: Snapshot,
    ids: Arc<Vec<usize>>,
    names: Vec<usize>,
    missing: Option<PathBuf>,
}
fn read(base: &Path, path: &Path, live: impl Fn() -> bool) -> Result<(Snapshot, Option<PathBuf>)> {
    let mut p = base.to_owned();
    for part in path.strip_prefix(base)?.components() {
        p.push(part);
        match p.symlink_metadata() {
            Ok(m) if m.is_symlink() => anyhow::bail!("Open the linked folder first"),
            Ok(m) if !m.is_dir() => anyhow::bail!("{} is a file", label(&p)),
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Arc::default(), Some(p)));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok((scan(path, live, |_| {})?, None))
}

pub struct Draft {
    pub pane: usize,
    pub base: PathBuf,
    pub tab: Tab,
    pub error: Option<String>,
    pub missing: Option<PathBuf>,
    pub row: Option<usize>,
    pub reveal: bool,
    pub confirm: bool,
    names: Vec<usize>,
    cache: VecDeque<TabState>,
}
struct TabState {
    tab: Tab,
    names: Vec<usize>,
    missing: Option<PathBuf>,
}

impl Draft {
    pub fn inside_existing(&self) -> bool {
        !self.tab.loading
            && self.missing.is_none()
            && self.error.is_none()
            && self
                .tab
                .draft
                .as_ref()
                .is_some_and(|e| e.dir && e.path == self.tab.path)
    }
    pub fn note(&self) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        if self.inside_existing() {
            return Some("Existing folder".into());
        }
        let first = self.missing.as_ref()?;
        let n = self.tab.path.strip_prefix(first).ok()?.components().count() + 1;
        Some(if n == 1 {
            "1 new folder".into()
        } else {
            format!("{n} new folders")
        })
    }
}

impl Browser {
    pub fn display_tab(&self, i: usize) -> &Tab {
        self.creation
            .as_ref()
            .filter(|d| d.pane == i)
            .map_or_else(|| self.view_tab(i), |d| &d.tab)
    }

    pub fn update_creation(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.creation {
            d.confirm = false;
        }
        let folder = self.dialog == Some(Cmd::Folder);
        let source = self.tab();
        let base = source.path.clone();
        let parsed = parse(&base, &self.query, folder);
        // A trailing slash previews the contents of the directory itself.
        let path = match &parsed {
            Ok((dst, _)) if self.query.ends_with('/') => dst.clone(),
            Ok((dst, _)) => dst.parent().unwrap().to_owned(),
            Err(_) => self
                .creation
                .as_ref()
                .map_or_else(|| base.clone(), |d| d.tab.path.clone()),
        };
        if self.creation.as_ref().is_some_and(|d| d.tab.path == path) {
            self.place_draft();
            return;
        }
        let grid = if path == base {
            source.grid
        } else {
            self.settings.grid_for(&path)
        };
        let mut tab = Tab::new(path.clone(), grid);
        tab.zoom = source.zoom;
        tab.folder_height = source.folder_height;
        tab.folder_share = source.folder_share;
        tab.pins = Arc::new(DirectoryPins::for_view(
            &path,
            "",
            &self.settings,
            &self.mounts,
        ));
        let origin = path == base;
        let existing = origin.then(|| {
            (
                source.data.clone(),
                source.filter.is_empty().then(|| source.ids.clone()),
            )
        });
        if origin && source.filter.is_empty() {
            tab.data = source.data.clone();
            tab.ids = source.ids.clone();
            tab.git = source.git.clone();
        }
        let mut cache = VecDeque::new();
        if let Some(mut old) = self.creation.take() {
            cache = old.cache;
            if !old.tab.loading && old.tab.error.is_none() {
                if let Some(row) = old.row {
                    Arc::make_mut(&mut old.tab.ids).remove(row);
                }
                old.tab.draft = None;
                cache.push_front(TabState {
                    tab: old.tab,
                    names: old.names,
                    missing: old.missing,
                });
                while cache.len() > 12
                    || cache.iter().map(|s| s.tab.data.len()).sum::<usize>() > 200_000
                {
                    cache.pop_back();
                }
            }
        }
        let cached = cache
            .iter()
            .position(|s| s.tab.path == path)
            .and_then(|i| cache.remove(i));
        // Once a parent is virtual, descendants need no filesystem probes.
        let missing = cache
            .iter()
            .filter_map(|s| s.missing.as_ref())
            .find(|first| path.starts_with(first))
            .cloned();
        if missing.is_some() {
            tab.loading = false;
        }
        let state = cached.unwrap_or(TabState {
            tab,
            names: vec![],
            missing,
        });
        let draft = Draft {
            pane: self.active,
            base: base.clone(),
            tab: state.tab,
            error: None,
            missing: state.missing,
            names: state.names,
            cache,
            row: None,
            reveal: true,
            confirm: false,
        };
        let loading = draft.tab.loading;
        self.creation = Some(draft);
        if loading {
            self.read_draft(existing, cx);
        } else {
            self.watch_visible();
        }
        self.place_draft();
    }

    pub fn refresh_creation(&mut self, changed: &Path, cx: &mut Context<Self>) {
        let Some(d) = self.creation.as_mut() else {
            return;
        };
        d.cache.retain(|s| !s.tab.path.starts_with(changed));
        if d.tab.path.starts_with(changed) && !d.confirm {
            let origin = d.tab.path == d.base;
            let t = self.tab();
            let existing =
                origin.then(|| (t.data.clone(), t.filter.is_empty().then(|| t.ids.clone())));
            self.read_draft(existing, cx);
        }
    }
    fn read_draft(
        &mut self,
        existing: Option<(Snapshot, Option<Arc<Vec<usize>>>)>,
        cx: &mut Context<Self>,
    ) {
        let draft = self.creation.as_mut().unwrap();
        let path = draft.tab.path.clone();
        let base = draft.base.clone();
        draft.tab.loading = true;
        draft.tab.token = Arc::new(());
        let pins = draft.tab.pins.clone();
        let token = Arc::downgrade(&draft.tab.token);
        let (hidden, sort, reverse) = (
            self.settings.hidden,
            self.settings.sort,
            self.settings.reverse,
        );
        let index = existing
            .is_none()
            .then(|| self.tools.browse_index())
            .flatten();
        let job = cx.background_executor().spawn(async move {
            let (data, missing, visible) = match existing {
                Some((data, visible)) => (data, None, visible),
                None => {
                    let active = || token.strong_count() > 0;
                    if let Some(rows) =
                        index.and_then(|table| table.entries(&path, 150_000, active))
                    {
                        (Arc::new(rows), None, None)
                    } else {
                        let (data, missing) = read(&base, &path, active)?;
                        (data, missing, None)
                    }
                }
            };
            let ids = visible.unwrap_or_else(|| {
                let mut ids = project_view(pins.archives, &data, hidden, "", sort, reverse);
                pins.arrange(&data, &mut ids);
                Arc::new(ids)
            });
            let mut names: Vec<_> = (0..data.len()).collect();
            names.sort_unstable_by(|&a, &b| data[a].name.cmp(&data[b].name));
            Ok::<_, anyhow::Error>(Listing {
                data,
                ids,
                names,
                missing,
            })
        });
        let request = Arc::downgrade(&draft.tab.token);
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if request.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let Some(d) = s.creation.as_mut() else { return };
                if let Some(old) = d.row.take() {
                    Arc::make_mut(&mut d.tab.ids).remove(old);
                }
                d.tab.error = None;
                d.tab.loading = false;
                match result {
                    Ok(list) => {
                        d.tab.data = list.data;
                        d.tab.ids = list.ids;
                        d.names = list.names;
                        d.missing = list.missing;
                    }
                    Err(err) => d.tab.error = Some(err.to_string()),
                }
                let confirm = d.confirm;
                s.place_draft();
                s.watch_visible();
                if confirm && let Some(id) = s.workspace.input_window {
                    let view = cx.weak_entity();
                    cx.defer(move |cx| {
                        if let Some(handle) = cx.windows().into_iter().find(|h| h.window_id() == id)
                        {
                            let _ = handle.update(cx, |_, w, cx| {
                                view.update(cx, |s, cx| {
                                    if s.creation.as_ref().is_some_and(|d| {
                                        d.confirm && request.ptr_eq(&Arc::downgrade(&d.tab.token))
                                    }) {
                                        s.creation.as_mut().unwrap().confirm = false;
                                        s.submit(w, cx);
                                    }
                                })
                            });
                        }
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn place_draft(&mut self) {
        let Some(d) = &mut self.creation else { return };
        let t = &mut d.tab;
        let trailing = self.query.ends_with('/');
        let folder = self.dialog == Some(Cmd::Folder);
        let parsed = parse(&d.base, &self.query, folder);
        let leaf = self
            .query
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("");
        let mut entry = Entry::draft(&t.path, leaf, folder || trailing);
        entry.modified = Some(std::time::SystemTime::now());
        if let Ok((path, _)) = &parsed {
            entry.path = path.clone();
        }
        d.error = if self.query.is_empty() {
            None
        } else if let Err(err) = parsed {
            Some(err.into())
        } else if t.error.is_some() {
            t.error.clone()
        } else if !t.loading
            && !trailing
            && d.names
                .binary_search_by(|&i| t.data[i].name.as_str().cmp(leaf))
                .is_ok()
        {
            Some("Already exists".into())
        } else {
            None
        };
        let ids = Arc::make_mut(&mut t.ids);
        // Binary-search around the old draft slot. Most keystrokes don't
        // change the sort position, so leave even very large lists in place.
        let before = |id: usize| {
            t.pins.precedes(
                &t.data[id],
                &entry,
                self.settings.sort,
                self.settings.reverse,
            )
        };
        let row = match d.row {
            Some(old) if old > 0 && !before(ids[old - 1]) => {
                ids[..old].partition_point(|&id| before(id))
            }
            Some(old) => old + ids[old + 1..].partition_point(|&id| before(id)),
            None => ids.partition_point(|&id| before(id)),
        };
        if d.row != Some(row) {
            if let Some(old) = d.row {
                ids.remove(old);
            }
            ids.insert(row, t.data.len());
        }
        t.draft = Some(entry);
        d.row = Some(row);
        d.reveal = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{Path, Result, commit, fs, parse, read};

    #[test]
    fn relative_names_and_folder_intent() {
        let base = Path::new("/project");
        for invalid in [
            "",
            "/",
            "/absolute",
            "./x",
            "..",
            "a/../x",
            "a//b",
            "a//",
            "bad\0name",
            &"a".repeat(256),
        ] {
            assert!(parse(base, invalid, false).is_err(), "{invalid:?}");
        }
        for (input, folder, name, expected) in [
            ("a/b/x.txt", false, "a/b/x.txt", false),
            ("a/b/", false, "a/b", true),
            ("a/b", true, "a/b", true),
            ("a/.env", false, "a/.env", false),
            ("目录/新 文档.md", false, "目录/新 文档.md", false),
        ] {
            assert_eq!(parse(base, input, folder), Ok((base.join(name), expected)));
        }
    }

    #[test]
    fn preview_is_read_only_and_commit_never_clobbers() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path();
        fs::create_dir(base.join("src"))?;
        fs::write(base.join("src/main.rs"), "original")?;
        let (real, missing) = read(base, &base.join("src"), || true)?;
        assert!(missing.is_none());
        assert_eq!(real[0].name, "main.rs");
        let dst = base.join("src/lib/a/test.rs");
        let (virtual_dir, missing) = read(base, dst.parent().unwrap(), || true)?;
        assert_eq!(missing, Some(base.join("src/lib")));
        assert!(virtual_dir.is_empty() && !base.join("src/lib").exists());
        commit(base, &dst, false)?;
        assert!(dst.is_file());
        assert!(commit(base, &base.join("src/main.rs"), false).is_err());
        assert_eq!(fs::read_to_string(base.join("src/main.rs"))?, "original");
        commit(base, &base.join("one/two"), true)?;
        assert!(base.join("one/two").is_dir());
        assert!(commit(base, &base.join("one/two"), true).is_err());
        Ok(())
    }

    #[test]
    fn rejects_blocking_files_and_replaced_parents() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path();
        let elsewhere = tempfile::tempdir()?;
        let parent = base.join("parent");
        read(base, &parent, || true)?;
        std::os::unix::fs::symlink(elsewhere.path(), &parent)?;
        assert!(read(base, &parent, || true).is_err());
        assert!(commit(base, &parent.join("child"), false).is_err());
        assert!(!elsewhere.path().join("child").exists());
        fs::write(base.join("file"), "")?;
        assert!(read(base, &base.join("file"), || true).is_err());
        assert!(commit(base, &base.join("file/child"), true).is_err());
        Ok(())
    }
}
