//! One sorted directory index per open path picker. Keystrokes only move the
//! bounds of the visible slice, even when a prefix matches thousands of rows.
use super::*;

#[derive(Clone, Default)]
pub struct Suggestions {
    folder: Option<Arc<PathBuf>>,
    prefix: String,
    index: Option<Arc<Vec<(String, PathBuf)>>>,
    visible: std::ops::Range<usize>,
}

impl Suggestions {
    pub fn pending(&self) -> bool {
        self.index.is_none()
    }
    pub fn len(&self) -> usize {
        self.visible.len()
    }
    pub fn get(&self, i: usize) -> Option<&PathBuf> {
        let rows = self.index.as_ref()?;
        rows[self.visible.clone()].get(i).map(|(_, path)| path)
    }

    fn filter(&mut self, hidden: bool) {
        let Some(rows) = &self.index else { return };
        let prefix = self.prefix.as_str();
        // Explicit dot prefixes include hidden folders even with Show Hidden off.
        if prefix.is_empty() {
            self.visible = 0..if hidden {
                rows.len()
            } else {
                rows.partition_point(|(name, _)| !name.starts_with('.'))
            };
            return;
        }
        let key = sort_key(prefix, hidden);
        let start = rows.partition_point(|(name, _)| sort_key(name, hidden) < key);
        let count = rows[start..].partition_point(|(name, _)| name.starts_with(prefix));
        self.visible = start..start + count;
    }
}

fn sort_key(name: &str, hidden: bool) -> (bool, &str) {
    (!hidden && name.starts_with('.'), name)
}

fn sort_rows(rows: &mut [(String, PathBuf)], hidden: bool) {
    rows.sort_unstable_by(|a, b| {
        sort_key(&a.0, hidden)
            .cmp(&sort_key(&b.0, hidden))
            .then_with(|| a.1.cmp(&b.1))
    });
}

fn target(dir: &std::path::Path, query: &str) -> (PathBuf, String) {
    if query == "~" {
        return (home(), String::new());
    }
    let (base, rest) = match query.strip_prefix("~/") {
        Some(rest) => (home(), rest),
        None => (dir.to_owned(), query),
    };
    let split = rest.rfind('/').map_or(0, |i| i + 1);
    (base.join(&rest[..split]), rest[split..].to_lowercase())
}

impl Browser {
    pub fn suggest(&mut self, cx: &mut Context<Self>) {
        self.highlight = 0;
        self.menu_scroll.scroll_to_item(0, ScrollStrategy::Top);
        let (folder, prefix) = target(&self.tab().path, &self.query);
        let hidden = self.settings.hidden;
        if self.suggestions.folder.as_deref() == Some(&folder) {
            self.suggestions.prefix = prefix;
            self.suggestions.filter(hidden);
            return;
        }
        let tab = self.tab();
        let snapshot =
            (tab.path == folder && !tab.scanning && tab.error.is_none()).then(|| tab.data.clone());
        let index = snapshot
            .is_none()
            .then(|| self.tools.browse_index())
            .flatten();
        let folder = Arc::new(folder);
        self.suggestions = Suggestions {
            folder: Some(folder.clone()),
            prefix,
            ..Default::default()
        };
        let request = Arc::downgrade(&folder);
        let task = cx.background_executor().spawn(async move {
            let mut rows = Vec::new();
            if let Some(entries) = snapshot {
                rows.extend(
                    entries
                        .iter()
                        .filter(|e| e.dir)
                        .map(|e| (e.lower.clone(), e.path.clone())),
                );
            } else if let Some(dirs) = index.and_then(|table| {
                table.listing(
                    folder.as_path(),
                    usize::MAX,
                    || Arc::strong_count(&folder) > 1,
                    |name, dir, _, _, _, _| {
                        dir.then(|| (name.to_string_lossy().to_lowercase(), folder.join(name)))
                    },
                )
            }) {
                rows.extend(dirs.into_iter().flatten());
            } else if let Ok(entries) = fs::read_dir(folder.as_path()) {
                for e in entries.flatten() {
                    if Arc::strong_count(&folder) == 1 {
                        return None;
                    }
                    if e.file_type()
                        .is_ok_and(|f| f.is_dir() || f.is_symlink() && e.path().is_dir())
                    {
                        rows.push((e.file_name().to_string_lossy().to_lowercase(), e.path()));
                    }
                }
            }
            sort_rows(&mut rows, hidden);
            Some(rows)
        });
        cx.spawn(async move |this, cx| {
            let Some(rows) = task.await else { return };
            let _ = this.update(cx, |s, cx| {
                if s.dialog == Some(Cmd::Location)
                    && s.suggestions
                        .folder
                        .as_ref()
                        .is_some_and(|folder| request.ptr_eq(&Arc::downgrade(folder)))
                {
                    let picker = &mut s.suggestions;
                    picker.index = Some(Arc::new(rows));
                    picker.filter(hidden);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, PathBuf, Suggestions, home, sort_rows, target};

    #[test]
    fn typing_and_backspacing_reuse_the_index() {
        for hidden in [true, false] {
            let mut rows = [
                "Downloads",
                ".dot",
                "Docs",
                "Documents",
                "!first",
                "Desktop",
            ]
            .map(|name| (name.to_lowercase(), PathBuf::from(name)))
            .to_vec();
            sort_rows(&mut rows, hidden);
            let mut picker = Suggestions {
                index: Some(Arc::new(rows)),
                ..Default::default()
            };
            for (prefix, expected) in [
                ("d", 4),
                ("do", 3),
                ("doc", 2),
                ("docx", 0),
                ("doc", 2),
                ("", if hidden { 6 } else { 5 }),
                (".", 1),
                (".d", 1),
            ] {
                picker.prefix = prefix.into();
                picker.filter(hidden);
                assert_eq!(picker.len(), expected, "{prefix}");
                assert!(!picker.pending());
                assert!(picker.get(expected).is_none());
                if prefix == "doc" {
                    assert_eq!(picker.get(0).unwrap().to_str(), Some("Docs"));
                }
            }
        }
    }

    #[test]
    fn folder_changes_only_at_a_separator() {
        let dir = std::path::Path::new("/tmp");
        assert_eq!(target(dir, "Doc"), (dir.into(), "doc".into()));
        assert_eq!(target(dir, "/tmp/."), (dir.into(), ".".into()));
        assert_eq!(target(dir, "/tmp/Docs/"), (dir.join("Docs"), String::new()));
        assert_eq!(target(dir, "~/Ü"), (home(), "ü".into()));
    }
}
