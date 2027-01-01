//! Merge inotify batches into a new snapshot. Only open changed paths and
//! their ancestors. Unchanged subtrees copy as contiguous rows and names,
//! without a filesystem call, per-file string allocation or rehash.
use super::*;
use std::{collections::HashMap, ffi::OsString};

#[derive(Default)]
pub(super) struct Changes {
    children: HashMap<OsString, Changes>,
    listing: bool,
    replace: bool,
}
impl Changes {
    pub fn mark(&mut self, relative: &Path, listing: bool) {
        let mut change = self;
        for part in relative.iter() {
            change = change.children.entry(part.to_owned()).or_default();
        }
        if listing {
            change.listing = true
        } else {
            change.replace = true
        }
    }
    pub fn visit(
        &self,
        path: &Path,
        apply: &mut impl FnMut(&Path, bool) -> Result<()>,
    ) -> Result<()> {
        if self.replace && !path.as_os_str().is_empty() {
            return apply(path, false);
        }
        if self.listing {
            apply(path, true)?;
        }
        for (name, child) in &self.children {
            child.visit(&path.join(name), apply)?;
        }
        Ok(())
    }
    pub fn merge(&mut self, other: Changes) {
        self.listing |= other.listing;
        self.replace |= other.replace;
        for (name, edit) in other.children {
            self.children.entry(name).or_default().merge(edit);
        }
    }
    pub fn any(&self) -> bool {
        self.listing || self.replace || !self.children.is_empty()
    }
}

pub(super) struct Reuse<'a> {
    before: &'a Catalog,
    edits: &'a Changes,
    cursor: usize,
    end: usize,
    // Usually empty. Only entries crossed by a reorder need a lookup.
    displaced: HashMap<&'a OsStr, usize>,
}
impl<'a> Reuse<'a> {
    pub fn new(before: &'a Catalog, parent: usize, edits: &'a Changes) -> Self {
        Self {
            before,
            edits,
            cursor: parent + 1,
            end: before.rows[parent].end(),
            displaced: HashMap::new(),
        }
    }
    #[inline]
    fn take(&mut self, name: &OsStr, replacing: bool) -> Option<usize> {
        let i = self.cursor;
        if i < self.end && self.before.name(i) == name {
            self.cursor = self.before.after(i);
            return Some(i);
        }
        self.out_of_order(name, replacing)
    }
    #[cold]
    fn out_of_order(&mut self, name: &OsStr, replacing: bool) -> Option<usize> {
        if let Some(id) = self.displaced.remove(name) {
            return Some(id);
        }
        if self.cursor >= self.end || replacing {
            // An insertion has no previous row. If it was an out-of-order
            // replacement its old record remains unconsumed, so lost_links
            // will still force re-accounting for any removed hard links.
            return None;
        }
        // Keep a small window for a deletion, rename, or adjacent reordering.
        // If an entire directory was reshuffled this falls back to a single
        // linear indexing pass over just its remaining siblings.
        let mut next = self.before.after(self.cursor);
        for _ in 0..12 {
            if next >= self.end || self.before.name(next) == name {
                break;
            }
            next = self.before.after(next);
        }
        let stop = if next < self.end && self.before.name(next) == name {
            next
        } else {
            self.end
        };
        while self.cursor < stop {
            let i = self.cursor;
            self.displaced.insert(self.before.name(i), i);
            self.cursor = self.before.after(i)
        }
        if stop < self.end {
            self.cursor = self.before.after(stop);
            Some(stop)
        } else {
            self.displaced.remove(name)
        }
    }
    pub fn visit(
        &mut self,
        name: &OsStr,
        kind: FileType,
        scan: &mut Scan<'_>,
        parent: usize,
    ) -> Result<Visit<'a>> {
        let change = match self.edits.children.len() {
            0 => None,
            1 => self
                .edits
                .children
                .iter()
                .next()
                .and_then(|(k, v)| (k == name).then_some(v)),
            _ => self.edits.children.get(name),
        };
        let replace = change.is_some_and(|c| c.replace);
        let Some(id) = self.take(name, replace) else {
            return Ok(Visit::Read(None));
        };
        let row = &self.before.rows[id];
        let replaced =
            replace || kind != FileType::Unknown && row.dir() != (kind == FileType::Directory);
        if replaced || self.edits.listing && !row.dir() {
            if row.linked() {
                scan.link_change = true
            }
            return Ok(Visit::Read(None));
        }
        if let Some(edit) = change.filter(|_| row.dir()) {
            return Ok(Visit::Read(Some(Self::new(self.before, id, edit))));
        }
        let at = scan.copy_branch(self.before, id, parent)?;
        Ok(Visit::Copied(at))
    }
    pub fn lost_links(&self) -> bool {
        let mut i = self.cursor;
        while i < self.end {
            if self.before.rows[i].linked() {
                return true;
            }
            i = self.before.after(i)
        }
        self.displaced
            .values()
            .any(|&i| self.before.rows[i].linked())
    }
}
pub(super) enum Visit<'a> {
    Copied(usize),
    Read(Option<Reuse<'a>>),
}
impl Catalog {
    pub(super) fn after(&self, id: usize) -> usize {
        self.record(id).end().max(id + 1)
    }
    /// Match selected paths across live snapshots. Only walk sibling lists
    /// on the selected branches. Calling locate once per result is quadratic
    /// in a large, flat directory.
    pub fn relocate(&self, old: &Self, ids: &[u32]) -> HashMap<u32, u32> {
        let mut found = HashMap::with_capacity(ids.len());
        if self.root != old.root || self.rows.is_empty() {
            return found;
        }
        if std::ptr::eq(self, old) {
            found.extend(ids.iter().map(|&id| (id, id)));
            return found;
        }
        let mut needed: HashMap<u32, HashMap<&OsStr, u32>> = HashMap::new();
        for &id in ids {
            let mut child = id;
            while child != 0 {
                let parent = old.record(child as usize).parent_id();
                if needed
                    .entry(parent)
                    .or_default()
                    .insert(old.name(child as usize), child)
                    .is_some()
                {
                    break;
                }
                child = parent;
            }
        }
        let mut stack = vec![(0, 0)];
        while let Some((before, now)) = stack.pop() {
            let Some(mut names) = needed.remove(&before) else {
                continue;
            };
            let mut next = now + 1;
            while next < self.record(now).end() && !names.is_empty() {
                if let Some(prev) = names.remove(self.name(next))
                    && self.record(next).dir() == old.record(prev as usize).dir()
                {
                    found.insert(prev, next as u32);
                    if needed.contains_key(&prev) {
                        stack.push((prev, next))
                    }
                }
                next = self.after(next);
            }
        }
        found
    }

    pub fn locate(&self, path: &Path) -> Option<usize> {
        let mut parent = 0;
        for component in path.strip_prefix(&self.root).ok()?.iter() {
            let mut i = parent + 1;
            let end = self.record(parent).end();
            while i < end && self.name(i) != component {
                i = self.after(i)
            }
            if i >= end {
                return None;
            }
            parent = i;
        }
        Some(parent)
    }
    pub(super) fn patch(&self, edits: &Changes, live: &dyn Fn() -> bool) -> Result<Self> {
        self.build_patch(edits, live, None)
    }
    pub(super) fn edit(
        self: &std::sync::Arc<Self>,
        edits: &Changes,
        live: &dyn Fn() -> bool,
    ) -> Result<Self> {
        self.build_patch(edits, live, Some(Overlay::new(self.clone())))
    }
    fn build_patch(
        &self,
        edits: &Changes,
        live: &dyn Fn() -> bool,
        overlay: Option<Overlay>,
    ) -> Result<Self> {
        ensure!(self.overlay.is_none());
        let dir = Self::open_root(&self.root)?;
        let metadata = rfs::fstat(&dir)?;
        let progress = AtomicUsize::default();
        let mut scan = Scan {
            data: Self {
                root: self.root.clone(),
                mounts: Mounts::detect(&self.root),
                overlay,

                skipped: self.skipped,
                ..Default::default()
            },
            hardlinks: HashSet::new(),
            link_change: false,
            queue: None,
            previous: Default::default(),
            progress: &progress,
            live,
        };
        if scan.data.overlay.is_none() {
            scan.data.reserve(self.rows.len(), self.names.len())?;
        }
        scan.data.push(
            0,
            b"",
            0,
            (metadata.st_blocks as u64).saturating_mul(512),
            true,
        );
        scan.walk(&dir, &metadata, 0, 0, Some(Reuse::new(self, 0, edits)))?;
        ensure!(live(), "Stopped");
        // A hard-link charge can move to an unrelated directory on deletion.
        // Never publish a partially re-accounted total.
        ensure!(
            !scan.link_change && scan.hardlinks.is_empty(),
            "Hard links changed"
        );
        scan.data.details.finish();
        scan.data.rows.shrink_to_fit();
        scan.data.names.shrink_to_fit();
        scan.data.large.shrink_to_fit();
        Ok(scan.data)
    }
}
impl Scan<'_> {
    fn copy_branch(&mut self, old: &Catalog, id: usize, parent: usize) -> Result<usize> {
        let at = self.data.len();
        let end = old.after(id);
        if let Some(o) = &mut self.data.overlay {
            o.borrow(at, id, end - id, parent)?;
            return Ok(at);
        }
        let offset = old.rows[id].start;
        let last = old
            .rows
            .get(end)
            .map_or(old.names.len(), |r| r.start as usize);
        let names = &old.names[offset as usize..last];
        let base = self.data.names.len() as u32;
        self.data.reserve(end - id, names.len())?;
        self.data.names.extend_from_slice(names);
        // Rebase all offset fields. The first row alone has an external parent.
        let shift = (at as u32).wrapping_sub(id as u32);
        for (i, r) in old.rows[id..end].iter().enumerate() {
            let mut next = *r;
            next.start = base + (r.start - offset);
            let p = if i == 0 {
                parent as u32
            } else {
                r.parent_id().wrapping_add(shift)
            };
            next.parent = p | (r.parent & FLAGS);
            if r.dir() {
                next.extent = r.extent.wrapping_add(shift)
            }
            if r.parent & INDIRECT != 0 {
                next.size = self.data.large.len() as u32;
                self.data.large.push(old.large[r.size as usize]);
            }
            if let Some(meta) = self.previous.get(&old.details, id + i) {
                self.data.details.set(at + i, meta);
            }
            self.data.rows.push(next);
        }
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn scan(root: &Path) -> Result<Catalog> {
        Catalog::scan(root, &AtomicUsize::default(), || true)
    }
    #[test]
    fn matching_streams_stable_siblings_and_keeps_unmatched_links() {
        let mut before = Catalog::default();
        before.push(0, b"", 0, 0, true);
        for i in 0..100 {
            before.push(0, format!("item-{i}").as_bytes(), 1, 0, false);
        }
        before.rows[0].extent = 101;
        before.rows[61].parent |= LINKED;
        let changes = Changes::default();
        let mut reader = Reuse::new(&before, 0, &changes);
        for i in 1..60 {
            assert_eq!(reader.take(before.name(i), false), Some(i))
        }
        assert_eq!(reader.take(OsStr::new("new"), true), None);
        assert_eq!(reader.displaced.capacity(), 0);
        assert_eq!(reader.take(before.name(62), false), Some(62));
        assert_eq!(reader.displaced.len(), 2);
        assert!(reader.lost_links());
        assert_eq!(reader.take(before.name(92), false), Some(92));
        assert_eq!(reader.take(before.name(61), false), Some(61));
        assert_eq!(reader.take(before.name(61), false), None);
        assert!(!reader.lost_links());
    }
    #[test]
    fn result_groups_preserve_full_paths_drop_removed_entries_and_refuse_stale_copies() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for folder in ["a", "b", "c"] {
            fs::create_dir(root.join(folder))?;
            fs::write(root.join(folder).join("notes"), folder)?;
        }
        let before = scan(root)?;
        let paths = ["b/notes", "c/notes", "a", "a/notes"].map(|p| root.join(p));
        let ids = paths.each_ref().map(|p| before.locate(p).unwrap() as u32);
        assert_eq!(before.resolve_many(&ids, || true)?, paths);
        assert!(before.resolve_many(&ids, || false).is_err());
        fs::remove_file(&paths[1])?;
        fs::create_dir(&paths[1])?;
        fs::write(root.join("a/extra"), "insert")?;
        fs::remove_file(&paths[0])?;
        assert!(before.resolve_many(&ids[1..], || true).is_err());
        assert!(before.resolve_many(&ids, || true).is_err());
        let after = scan(root)?;
        let changed = after.relocate(&before, &ids);
        assert!(!changed.contains_key(&ids[0]));
        assert!(!changed.contains_key(&ids[1]));
        for i in [2, 3] {
            assert_eq!(after.path(changed[&ids[i]] as usize), paths[i]);
        }
        Ok(())
    }
    #[test]
    fn refresh_rebases_insertions_removals_and_preserves_other_branches() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for d in ["projects/documents", "cold/code/locale", "other", "archive"] {
            fs::create_dir_all(root.join(d))?;
        }
        for name in [
            "projects/documents/doc",
            "cold/code/locale/zh",
            "archive/binary",
            "other/deleted",
        ] {
            fs::write(root.join(name), [42; 4000])?;
        }
        fs::File::create(root.join("cold/huge"))?.set_len(1 << 37)?;
        let before = scan(root)?;
        fs::write(root.join("projects/documents/doc"), b"changed")?;
        fs::remove_file(root.join("other/deleted"))?;
        fs::rename(root.join("archive"), root.join("other/renamed"))?;
        symlink(root, root.join("cycle"))?;
        let mut edits = Changes::default();
        for name in [
            "projects/documents/doc",
            "other/deleted",
            "archive",
            "other/renamed",
            "cycle",
        ] {
            edits.mark(Path::new(name), false);
        }
        let after = before.patch(&edits, &|| true)?;
        let fresh = scan(root)?;
        assert_eq!(fresh.rows.len(), after.rows.len());
        for i in 0..fresh.rows.len() {
            let path = fresh.path(i);
            let id = after.locate(&path).unwrap();
            assert_eq!(after.path(id), path);
            assert_eq!(after.rows[id].count(id), fresh.rows[i].count(i));
            assert_eq!(after.sizes(id), fresh.sizes(i));
        }
        // Changes outside the batch must not cause any sibling file reads.
        fs::write(root.join("cold/code/locale/zh"), b"hidden from this update")?;
        fs::write(root.join("other/added"), [3; 8000])?;
        let mut edits = Changes::default();
        edits.mark(Path::new("other"), true);
        let next = after.patch(&edits, &|| true)?;
        assert_eq!(
            next.bytes(
                next.locate(&root.join("cold/code/locale/zh")).unwrap(),
                false
            ),
            4000
        );
        assert!(next.locate(&root.join("other/added")).is_some());
        assert!(next.patch(&edits, &|| false).is_err());
        Ok(())
    }
    #[test]
    fn never_double_count_new_or_removed_hard_links() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::create_dir(root.join("d"))?;
        fs::write(root.join("f"), [12; 8000])?;
        let mut edits = Changes::default();
        edits.mark(Path::new("d/g"), false);
        let c = scan(root)?;
        fs::hard_link(root.join("f"), root.join("d/g"))?;
        assert!(c.patch(&edits, &|| true).is_err());
        let linked = scan(root)?;
        let mut out = vec![];
        linked.write(&mut out)?;
        let restored = Catalog::read(&out[..], root)?;
        fs::remove_file(root.join("d/g"))?;
        assert!(restored.patch(&edits, &|| true).is_err());
        Ok(())
    }
}
