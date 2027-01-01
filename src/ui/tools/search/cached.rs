//! The default views need a range (Search) or just the root's direct
//! children (Usage). No second query, file probes or recursive sort on click.
use super::*;

type Tree = (Results, Vec<catalog::Area>);
pub(in crate::ui::tools) struct Cached {
    snapshot: Snapshot,
    tree: Option<Tree>,
    at: Instant,
}
impl Cached {
    pub(in crate::ui::tools) fn load() -> Option<Self> {
        // Never create a new index, resume a cleared one, or inspect a
        // slow drive just because the user opened a regular file window.
        let root = catalog::system_root();
        if !prefetch::local_volume(&root) || catalog::saved_size() == 0 {
            return None;
        }
        let generation = catalog::Generation::begin(false).ok()??;
        let (index, since) = Catalog::load().ok()?;
        let query = Query {
            disk: true,
            sort: Order::Largest,
            ..Default::default()
        };
        let tree = index.usage(&query, &Default::default(), || true);
        Some(Self {
            snapshot: Snapshot {
                index: Arc::new(index),
                status: "Saved index".into(),
                watch_since: Some(since),
                writer: None,
                generation: Some(generation),
            },
            tree: Some(tree),
            at: Instant::now(),
        })
    }
    pub(super) fn usable(&self, save: bool) -> bool {
        (self.snapshot.generation.is_none() || save)
            && self.snapshot.index.root == catalog::system_root()
    }
    pub(super) fn since(&self) -> Option<std::time::SystemTime> {
        self.snapshot.watch_since
    }
    pub(super) fn generation(&self) -> Option<catalog::Generation> {
        self.snapshot.generation
    }
    pub(super) fn snapshot(self) -> Snapshot {
        self.snapshot
    }
    pub(super) fn index(&self) -> Arc<Catalog> {
        self.snapshot.index.clone()
    }
    pub(super) fn tree(&mut self) -> Option<Tree> {
        self.tree.take()
    }
    pub(super) fn status(&self) -> String {
        if std::env::var_os("NEWFM_TIMING").is_some() {
            eprintln!("NewFM cached index ready age={:?}", self.at.elapsed())
        }
        self.snapshot.status.clone()
    }
}
impl Report {
    pub(in crate::ui::tools) fn park(self) -> Option<Cached> {
        if self.root != catalog::system_root() || self.warning || self.progress.is_some() {
            return None;
        }
        let index = self.next.or(self.index)?.system_tree();
        let status = if self.since.is_none() {
            "Snapshot".into()
        } else {
            self.status
        };
        Some(Cached {
            snapshot: Snapshot {
                index,
                status,
                watch_since: self.since,
                generation: self.generation,
                writer: None,
            },
            tree: None,
            at: Instant::now(),
        })
    }
    pub(super) fn initial_rows(&mut self, k: Kind, tree: Option<Tree>) -> bool {
        if self.requested.is_some()
            || !self.q.text.is_empty()
            || self.q.files_only
            || self.content.is_some()
            || !self.expanded.is_empty()
            || self.duplicates.is_some()
        {
            return false;
        }
        let Some(index) = self.next.as_ref().or(self.index.as_ref()) else {
            return false;
        };
        if self.q.parent >= index.len() {
            return false;
        }
        if k == Search && self.q.recursive && self.q.sort == Order::Relevance {
            self.data = index.display(&self.q, || true).into();
        } else if k == Usage && !self.q.recursive {
            if let Some((data, areas)) =
                tree.filter(|_| self.q.parent == 0 && self.q.disk && self.q.sort == Order::Largest)
            {
                self.data = data.into();
                self.areas = areas;
            } else {
                // Bound work even with hundreds of thousands of loose files
                // in one folder. No visit to any grandchildren.
                let mut id = self.q.parent + 1;
                let end = id + index.record(self.q.parent).count(self.q.parent);
                for _ in 0..512 {
                    if id >= end {
                        break;
                    }
                    id += 1 + index.record(id).count(id);
                }
                if id < end {
                    return false;
                }
                let (data, areas) = index.usage(&self.q, &self.expanded, || true);
                self.data = data.into();
                self.areas = areas;
            }
        } else {
            return false;
        }
        self.index = Some(index.clone());
        self.pending = false;
        true
    }
}

impl Tools {
    // This accessor must never initiate a scan, promote a pending job or
    // synchronously read the cache. One-time remote indexes stay in Search.
    pub(crate) fn browse_index(&mut self) -> Option<Arc<Catalog>> {
        let root = catalog::system_root();
        for kind in [Search, Usage] {
            if let Some(page) = self.pages.get(&kind) {
                let r = &page.report;
                if r.root == root
                    && !r.warning
                    && let Some(index) = r.next.as_ref().or(r.index.as_ref())
                {
                    return Some(index.system_tree());
                }
            }
        }
        self.warm
            .index
            .ready()
            .map(Cached::index)
            .filter(|index| index.root == root)
    }
}
