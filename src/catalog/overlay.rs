//! Live edits share immutable runs of the checkpoint. Local rows store only
//! re-read entries and their ancestors. A new snapshot always points straight
//! at the checkpoint and never retains a chain of previous live snapshots.
use super::*;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct Span {
    first: usize,
    end: usize,
    source: usize,
    origin: usize,
    parent: usize,
    cumulative: usize,
}
pub(super) struct Overlay {
    pub base: Arc<Catalog>,
    pub sources: Vec<Arc<Catalog>>,
    spans: Vec<Span>,
    reused: usize,
}
impl Overlay {
    pub fn new(base: Arc<Catalog>) -> Self {
        Self {
            base,
            sources: vec![],
            spans: vec![],
            reused: 0,
        }
    }
    pub fn borrow(&mut self, at: usize, source: usize, n: usize, parent: usize) -> Result<()> {
        self.from_tree(0, at, source, n, parent)
    }
    fn origin(&self, span: Span) -> &Catalog {
        if span.origin == 0 {
            &self.base
        } else {
            &self.sources[span.origin - 1]
        }
    }
    pub fn from_tree(
        &mut self,
        origin: usize,
        at: usize,
        source: usize,
        n: usize,
        parent: usize,
    ) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        ensure!(at + n <= MAX_ROWS);
        self.reused += n;
        if let Some(last) = self.spans.last_mut()
            && last.end == at
            && last.origin == origin
            && last.source + last.end - last.first == source
            && parent == last.parent
        {
            last.end += n;
            last.cumulative = self.reused;
        } else {
            self.spans.push(Span {
                first: at,
                end: at + n,
                source,
                origin,
                parent,
                cumulative: self.reused,
            });
        }
        Ok(())
    }
    fn locate(&self, id: usize) -> (Option<Span>, usize, usize) {
        let n = self.spans.partition_point(|s| s.first <= id);
        let prev = self.spans.get(n.wrapping_sub(1));
        if let Some(s) = prev
            && id < s.end
        {
            return (Some(*s), s.source + id - s.first, s.end);
        }
        (
            None,
            id - prev.map_or(0, |s| s.cumulative),
            self.spans.get(n).map_or(usize::MAX, |s| s.first),
        )
    }
}
impl Catalog {
    #[inline]
    pub fn len(&self) -> usize {
        self.rows.len() + self.overlay.as_ref().map_or(0, |o| o.reused)
    }
    #[inline]
    pub(super) fn run(&self, id: usize) -> (&Self, usize, usize) {
        if let Some(o) = &self.overlay {
            let (s, offset, end) = o.locate(id);
            if let Some(span) = s {
                let tree = o.origin(span);
                if tree.overlay.is_some() {
                    let (source, raw, limit) = tree.run(offset);
                    return (source, raw, end.min(id + limit - offset));
                }
                (tree, offset, end)
            } else {
                (self, offset, end.min(self.len()))
            }
        } else {
            (self, id, self.rows.len())
        }
    }
    pub(super) fn local_row(&self, id: usize) -> usize {
        let Some(o) = self.overlay.as_ref() else {
            return id;
        };
        let (span, offset, _) = o.locate(id);
        assert!(span.is_none());
        offset
    }
    #[inline]
    pub fn record(&self, id: usize) -> Record {
        let Some(o) = &self.overlay else {
            return self.rows[id];
        };
        let (s, offset, _) = o.locate(id);
        let Some(s) = s else { return self.rows[offset] };
        let mut row = o.origin(s).record(offset);
        let p = row.parent_id() as usize;
        let parent = if p < s.source {
            s.parent
        } else {
            s.first + p - s.source
        };
        row.parent = (row.parent & FLAGS) | parent as u32;
        if row.dir() {
            row.extent = (s.first + row.end() - s.source) as u32;
        }
        row
    }
    pub fn get(&self, id: usize) -> Option<Record> {
        (id < self.len()).then(|| self.record(id))
    }
    pub(super) fn mark_linked(&mut self, id: usize) {
        let local = self.local_row(id);
        self.rows[local].parent |= LINKED;
    }
    pub(super) fn directory_count(&self) -> usize {
        self.rows.iter().filter(|r| r.dir()).count()
            + self.overlay.as_ref().map_or(0, |o| {
                o.spans
                    .iter()
                    .map(|s| {
                        let tree = o.origin(*s);
                        (s.source..s.source + s.end - s.first)
                            .filter(|&i| tree.record(i).dir())
                            .count()
                    })
                    .sum()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::changes::Changes;
    use super::*;
    #[test]
    fn unchanged_siblings_retain_storage_across_deep_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for parent in ["x/current", "y/second", "z/last"] {
            fs::create_dir_all(root.join(parent))?;
            for i in 0..74 {
                fs::write(
                    root.join(parent).join(format!("file-{i}.txt")),
                    format!("file number {i}"),
                )?;
            }
        }
        let before = Arc::new(Catalog::scan(root, &AtomicUsize::default(), || true)?);
        let mut dirty = Changes::default();
        fs::remove_file(root.join("x/current/file-4.txt"))?;
        fs::rename(root.join("y/second/file-6.txt"), root.join("x/moved.txt"))?;
        fs::create_dir_all(root.join("x/added/nested"))?;
        fs::File::create(root.join("x/added/nested/item"))?.set_len(1 << 36)?;
        for name in [
            "x/current/file-4.txt",
            "y/second/file-6.txt",
            "x/moved.txt",
            "x/added",
        ] {
            dirty.mark(Path::new(name), false)
        }
        let edited = before.edit(&dirty, &|| true)?;
        assert!(edited.rows.len() < 12);
        let exact = Catalog::scan(root, &AtomicUsize::default(), || true)?;
        assert_eq!(edited.len(), exact.len());
        for i in 0..exact.len() {
            assert_eq!(edited.name(i), exact.name(i));
            assert_eq!(edited.path(i), exact.path(i));
            assert_eq!(edited.record(i).count(i), exact.record(i).count(i));
            assert_eq!(edited.sizes(i), exact.sizes(i));
            assert_eq!(edited.locate(&exact.path(i)), Some(i));
        }
        for text in [
            "moved", "f", "file-1", "file-70", "path:y", "size:>1g", "ext:txt", "",
        ] {
            for sort in [Sort::Largest, Sort::Name, Sort::Relevance] {
                let q = Query {
                    text: text.into(),
                    recursive: true,
                    sort,
                    ..Default::default()
                };
                let a = exact.display(&q, || true);
                let b = edited.display(&q, || true);
                assert_eq!(a.ids, b.ids, "{text:?} {sort:?}");
                assert_eq!(a.len(), b.len());
            }
        }
        Ok(())
    }
    #[test]
    fn query_accelerator_stays_aligned_when_large_borrowed_ranges_shift() {
        let mut origin = Catalog::default();
        origin.push(0, b"", 0, 0, true);
        for i in 0..150071 {
            origin.push(0, format!("Document-{i}.abc").as_bytes(), i, 512, false);
        }
        origin.rows[0].extent = origin.len() as u32;
        origin.prepare();
        let origin = Arc::new(origin);
        let mut c = Catalog {
            overlay: Some(Overlay::new(origin.clone())),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        c.push(0, b"added-file", 4, 512, false);
        c.overlay.as_mut().unwrap().borrow(2, 1, 80000, 0).unwrap();
        c.push(0, b"File.abc", 3, 512, false);
        c.overlay
            .as_mut()
            .unwrap()
            .borrow(80003, 80002, 70070, 0)
            .unwrap();
        c.rows[0].extent = c.len() as u32;
        for text in [
            "abc",
            "-8",
            "file",
            "7.abc",
            "added",
            "d",
            "document-80000.",
            "document-80001.",
        ] {
            let q = Query {
                text: text.into(),
                recursive: true,
                ..Default::default()
            };
            let hits = c.display(&q, || true);
            let general = c.query(&q, || true);
            assert_eq!(hits.len(), general.total, "{text}");
        }
    }
}
