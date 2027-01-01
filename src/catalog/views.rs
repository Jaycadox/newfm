//! The visible order is independent of the underlying snapshot. Keep a
//! single packed permutation for both directions of a size sort. Opening
//! another view or reversing it never copies a million row IDs.
use super::*;
use std::sync::Arc;

#[derive(Clone, Default)]
pub struct Rows {
    pub base: Arc<Results>,
    reverse: bool,
}
impl From<Results> for Rows {
    fn from(data: Results) -> Self {
        Self {
            base: Arc::new(data),
            reverse: false,
        }
    }
}
impl Rows {
    pub fn list(ids: Vec<u32>) -> Self {
        Results {
            total: ids.len(),
            ids,
            ..Default::default()
        }
        .into()
    }
    pub fn take_ids(&mut self) -> Vec<u32> {
        let old = std::mem::take(self);
        if old.first_range() || old.reverse {
            return old.ids().collect();
        }
        Arc::try_unwrap(old.base)
            .map(|data| data.ids)
            .unwrap_or_else(|data| data.ids.clone())
    }
    pub fn len(&self) -> usize {
        self.base.len()
    }
    pub fn total(&self) -> usize {
        self.base.total
    }
    pub fn first_range(&self) -> bool {
        self.base.first_range()
    }
    pub fn reverse(&mut self) {
        self.reverse = !self.reverse;
    }
    fn row(&self, n: usize) -> usize {
        if self.reverse { self.len() - 1 - n } else { n }
    }
    pub fn get(&self, n: usize) -> Option<u32> {
        if n >= self.len() {
            return None;
        }
        self.base.get(self.row(n))
    }
    pub fn position(&self, id: u32) -> Option<usize> {
        self.base.position(id).map(|n| self.row(n))
    }
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.len()).map(move |n| self.base.get(self.row(n)).unwrap())
    }
    // The row and its tie breaker have the same order as the packed keys.
    // Tree expansion and best-match rankings aren't globally sorted.
    pub fn locate(&self, index: &Catalog, q: &Query, id: u32) -> Option<usize> {
        if q.sort == Sort::Relevance || !q.recursive || self.first_range() {
            return self.position(id);
        }
        let compare = |&n: &u32| {
            let primary = if q.sort == Sort::Name {
                index.name(n as usize).cmp(index.name(id as usize))
            } else {
                index
                    .bytes(n as usize, q.disk)
                    .cmp(&index.bytes(id as usize, q.disk))
            };
            let order = primary.then(n.cmp(&id));
            if self.reverse ^ (q.sort == Sort::Largest) {
                order.reverse()
            } else {
                order
            }
        };
        self.base
            .ids
            .binary_search_by(compare)
            .ok()
            .map(|n| self.row(n))
    }
}

impl Catalog {
    /// Reorder an existing hit set. When the fuzzy scorer retained only
    /// the best matches the caller must query for the full set first.
    pub fn reorder(&self, data: &Rows, q: &Query, live: impl Fn() -> bool + Sync) -> Results {
        if q.sort == Sort::Relevance || data.total() != data.len() {
            return self.display(q, live);
        }
        if !live() {
            return Results::default();
        }
        let mut ids = if data.first_range() {
            data.ids().collect()
        } else {
            data.base.ids.clone()
        };
        let pool = (ids.len() >= 100_000).then(query_pool).flatten();
        let sorted_bytes = if let Some(pool) = pool {
            pool.install(|| self.sort_keys(&mut ids, q, true))
        } else {
            self.sort_keys(&mut ids, q, false)
        };
        Results {
            total: ids.len(),
            ids,
            sorted_bytes,
            ..Default::default()
        }
    }
}
