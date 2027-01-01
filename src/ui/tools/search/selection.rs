//! Selection is relative to the displayed result order. A live index can
//! insert rows anywhere, so preserve identities through the old snapshot.
use super::*;
use std::collections::BTreeSet;
const MAX_BATCH: usize = 10_000;

#[derive(Default)]
pub(super) struct Selection {
    rows: BTreeSet<usize>,
    anchor: Option<usize>,
}
impl Selection {
    pub fn count(&self) -> usize {
        self.rows.len()
    }
    pub fn includes(&self, i: usize) -> bool {
        self.rows.contains(&i)
    }
    pub fn clear(&mut self) {
        self.rows.clear();
        self.anchor = None
    }
    pub fn pick(
        &mut self,
        previous: Option<usize>,
        next: usize,
        ctrl: bool,
        shift: bool,
    ) -> Option<usize> {
        let anchor = self.anchor.or(previous).unwrap_or(next);
        let mut cursor = next;
        if shift {
            if anchor.abs_diff(next) >= MAX_BATCH {
                return None;
            }
            let range = anchor.min(next)..=anchor.max(next);
            if !ctrl {
                self.rows.clear()
            } else if self.rows.len() + range.clone().filter(|i| !self.includes(*i)).count()
                > MAX_BATCH
            {
                return None;
            }
            self.rows.extend(range);
            self.anchor = Some(anchor);
        } else if ctrl {
            if self.rows.is_empty()
                && let Some(old) = previous
            {
                self.rows.insert(old);
            }
            if self.rows.remove(&next) {
                cursor = self
                    .rows
                    .range(next..)
                    .next()
                    .or_else(|| self.rows.last())
                    .copied()
                    .unwrap_or(next);
            } else {
                if self.count() == MAX_BATCH {
                    return None;
                }
                self.rows.insert(next);
            }
            self.anchor = Some(cursor);
        } else {
            self.clear();
            self.anchor = Some(next);
        }
        // A single selection is already represented by the page cursor.
        if self.rows.len() < 2 {
            self.rows.clear();
        }
        Some(cursor)
    }
    pub fn remember(
        &self,
        index: &Option<Arc<Catalog>>,
        data: &Rows,
        cursor: usize,
    ) -> Option<Remembered> {
        if self.rows.is_empty() {
            return None;
        }
        Some(Remembered {
            index: index.clone()?,
            ids: self.rows.iter().filter_map(|&i| data.get(i)).collect(),
            cursor: data.get(cursor)?,
            anchor: data.get(self.anchor.unwrap_or(cursor))?,
        })
    }
}
pub(super) struct Remembered {
    index: Arc<Catalog>,
    ids: Vec<u32>,
    cursor: u32,
    anchor: u32,
}
impl Remembered {
    pub fn restore(self, index: &Catalog, data: &Rows) -> (Option<usize>, Selection) {
        let remap = index.relocate(&self.index, &self.ids);
        let mut needed: HashSet<u32> = self
            .ids
            .iter()
            .filter_map(|id| remap.get(id).copied())
            .collect();
        let mut selection = Selection::default();
        let mut cursor = None;
        if data.first_range() {
            selection
                .rows
                .extend(needed.iter().filter_map(|&id| data.position(id)));
            cursor = remap.get(&self.cursor).and_then(|&id| data.position(id));
            selection.anchor = remap.get(&self.anchor).and_then(|&id| data.position(id));
            if selection.rows.len() < 2 {
                selection.clear();
            }
            return (cursor, selection);
        }
        for (i, id) in data.ids().enumerate() {
            let id = &id;
            if needed.remove(id) {
                if remap.get(&self.cursor) == Some(id) {
                    cursor = Some(i);
                }
                if remap.get(&self.anchor) == Some(id) {
                    selection.anchor = Some(i);
                }
                selection.rows.insert(i);
                if needed.is_empty() {
                    break;
                }
            }
        }
        let cursor = cursor.or_else(|| selection.rows.first().copied());
        if selection.rows.len() < 2 {
            selection.clear();
        }
        (cursor, selection)
    }
}

impl Page {
    pub(super) fn pick_result(&mut self, next: usize, ctrl: bool, shift: bool) {
        let r = &mut self.report;
        if next >= r.data.len() {
            return;
        }
        let previous = (r.engaged || shift).then_some(self.selected);
        if let Some(cursor) = r.selection.pick(previous, next, ctrl, shift) {
            r.engaged = true;
            self.selected = cursor;
            r.action = Default::default();
            r.notice.clear();
        } else {
            r.notice = "Narrow the selection to 10,000 results or fewer".into();
        }
    }
    pub(super) fn select_results(&mut self) {
        let n = self.report.data.len();
        if n > MAX_BATCH {
            self.report.notice = "Narrow the results to 10,000 or fewer to select all".into();
        } else if n > 0 {
            // Keep the cursor and the start of the next Shift range in view.
            let cursor = self.selected.min(n - 1);
            self.pick_result(cursor, false, false);
            if n > 1 {
                self.report.selection.rows.extend(0..n);
            }
        }
    }
}

pub(crate) struct Batch {
    kind: Kind,
    index: Arc<Catalog>,
    ids: Vec<u32>,
    pub convertible: bool,
    pub format: Option<&'static str>,
}
impl Report {
    pub(super) fn batch(&self, kind: Kind, menu: bool) -> Option<Batch> {
        let index = self.index.clone()?;
        if self.selection.count() < 2 {
            return None;
        }
        let ids: Vec<_> = self
            .selection
            .rows
            .iter()
            .map(|&i| self.data.get(i))
            .collect::<Option<_>>()?;
        let family = |id: u32| {
            if index.record(id as usize).dir() {
                return None;
            }
            let name = std::path::Path::new(index.name(id as usize));
            convert::source(&convert::extension(name))
        };
        let convertible = menu
            && family(ids[0]).is_some_and(|first| ids.iter().all(|&i| family(i) == Some(first)));
        Some(Batch {
            kind,
            index,
            ids,
            convertible,
            format: None,
        })
    }
}
enum Prepared {
    Text(String),
    Paths(Vec<PathBuf>),
}

impl Batch {
    pub fn source(&self) -> Option<convert::Source> {
        let id = *self.ids.first()?;
        convert::source(&convert::extension(std::path::Path::new(
            self.index.name(id as usize),
        )))
    }
    fn prepare(mut self, cmd: Cmd, live: impl Fn() -> bool) -> anyhow::Result<Prepared> {
        if cmd == CopyPath {
            use std::fmt::Write;
            // Paths are display text, so copying them works even while the
            // original volume is offline. Avoid one allocation per row.
            let mut text = String::new();
            for &id in &self.ids {
                anyhow::ensure!(live(), "Cancelled");
                if !text.is_empty() {
                    text.push('\n');
                }
                write!(text, "{}", self.index.path(id as usize).display())?;
                anyhow::ensure!(
                    text.len() <= 32 * 1024 * 1024,
                    "Paths exceed the 32 MiB clipboard limit"
                );
            }
            return Ok(Prepared::Text(text));
        }
        if cmd == Copy {
            self.remove_contained();
        }
        self.index
            .resolve_many(&self.ids, live)
            .map(Prepared::Paths)
    }
    fn remove_contained(&mut self) {
        // Copying a directory already includes every selected descendant.
        let mut sorted = self.ids.clone();
        sorted.sort_unstable();
        let mut covered = 0;
        let mut skip = HashSet::new();
        for id in sorted {
            let pos = id as usize;
            if pos < covered {
                skip.insert(id);
            } else if self.index.record(pos).dir() {
                covered = pos + 1 + self.index.record(pos).count(pos)
            }
        }
        self.ids.retain(|id| !skip.contains(id))
    }
}

impl Browser {
    pub fn apply_result_batch(
        &mut self,
        batch: Batch,
        cmd: Cmd,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = batch.kind;
        let format = batch.format;
        let Some(page) = self.tools.pages.get_mut(&k) else {
            return;
        };
        let report = &mut page.report;
        report.action = Default::default();
        if !matches!(cmd, Copy | CopyPath | Properties | ConvertFiles) {
            return;
        }
        let count = batch.ids.len();
        let ticket = Arc::downgrade(&report.action);
        let active = ticket.clone();
        let handle = w.window_handle();
        report.notice = format!("Preparing {count} results…");
        let job = cx
            .background_executor()
            .spawn(async move { batch.prepare(cmd, || active.strong_count() != 0) });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    let Some(p) = s.tools.pages.get_mut(&k) else {
                        return;
                    };
                    if ticket.strong_count() == 0 {
                        return;
                    }
                    p.report.notice.clear();
                    match result {
                        Err(e) => p.report.notice = format!("{e}. Press F5 to refresh."),
                        Ok(Prepared::Text(text)) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            p.report.notice = format!("{count} paths copied");
                        }
                        Ok(Prepared::Paths(paths)) if cmd == Copy => {
                            p.report.notice = format!("Copied {}", items(paths.len()));
                            s.clipboard = Some((paths, false));
                        }
                        Ok(Prepared::Paths(paths))
                            if s.dialog.is_none() && s.workspace.active_here(w, Item::Tool(k)) =>
                        {
                            if cmd == Properties {
                                s.show_properties(paths, w, cx)
                            } else {
                                s.convert_to(paths, format, w, cx)
                            }
                        }
                        _ => {}
                    }
                    cx.notify()
                });
            });
        })
        .detach();
        cx.notify()
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_BATCH, Selection};
    #[test]
    fn copying_a_branch_omits_selected_descendants_but_keeps_display_order() -> anyhow::Result<()> {
        use super::{Arc, AtomicUsize, Batch, Catalog, Search};
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::create_dir_all(root.join("one/nested"))?;
        std::fs::write(root.join("one/nested/two"), b"2")?;
        std::fs::write(root.join("three"), b"3")?;
        let index = Arc::new(Catalog::scan(root, &AtomicUsize::default(), || true)?);
        let ids = ["one/nested", "three", "one/nested/two", "one"]
            .map(|p| index.locate(&root.join(p)).unwrap() as u32);
        let mut batch = Batch {
            kind: Search,
            index,
            ids: ids.to_vec(),
            convertible: false,
            format: None,
        };
        batch.remove_contained();
        assert_eq!(batch.ids, [ids[1], ids[3]]);
        Ok(())
    }
    #[test]
    fn toggle_range_contract_and_limit() {
        let mut s = Selection::default();
        assert_eq!(s.pick(None, 3, false, false), Some(3));
        s.pick(Some(3), 6, false, true);
        assert_eq!(s.count(), 4);
        s.pick(Some(6), 4, false, true);
        assert_eq!(s.count(), 2);
        assert_eq!(s.pick(Some(4), 3, true, false), Some(4));
        assert_eq!(s.count(), 0);
        s.pick(Some(4), 1, true, false);
        assert!(s.includes(1) && s.includes(4));
        assert_eq!(s.pick(Some(1), MAX_BATCH + 2, false, true), None);
        assert_eq!(s.count(), 2);
    }
}
