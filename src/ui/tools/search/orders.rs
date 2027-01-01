//! Cache permutations on the report, never on the service's long-lived
//! checkpoint. A new snapshot, scope or filter replaces the slots. In-flight
//! workers hold weak references and cannot publish into a newer generation.
use super::*;
use std::{
    collections::HashSet,
    sync::{Mutex, Weak},
};

#[derive(Clone, Default)]
pub(super) struct View {
    pub data: Rows,
    pub areas: Vec<catalog::Area>,
}
impl View {
    fn reverse(mut self) -> Self {
        self.data.reverse();
        for area in &mut self.areas {
            if area.id.is_some() {
                area.row = (self.data.len() - 1 - area.row as usize) as u32;
            }
        }
        self
    }
}
#[derive(Default)]
struct Slots {
    views: Vec<(Query, View)>,
    candidates: Option<catalog::duplicates::Candidates>,
}
impl Slots {
    fn get(&self, q: &Query) -> Option<View> {
        self.views.iter().find_map(|(prior, v)| {
            if prior == q {
                return Some(v.clone());
            }
            if q.recursive
                && q.files_only == prior.files_only
                && prior.recursive
                && matches!(
                    (prior.sort, q.sort),
                    (Order::Smallest, Order::Largest) | (Order::Largest, Order::Smallest)
                )
            {
                return Some(v.clone().reverse());
            }
            None
        })
    }
    fn add(&mut self, q: Query, view: View) {
        if self.get(&q).is_none() {
            self.views.push((q, view));
        }
    }
}
#[derive(Default)]
pub(super) struct Orders {
    index: Weak<Catalog>,
    query: Query,
    expanded: Arc<HashSet<PathBuf>>,
    slots: Arc<Mutex<Slots>>,
}
impl Orders {
    fn matches(&self, index: &Arc<Catalog>, q: &Query, expanded: &HashSet<PathBuf>) -> bool {
        self.index.ptr_eq(&Arc::downgrade(index))
            && self.query.parent == q.parent
            && self.query.text == q.text
            && self.query.disk == q.disk
            && self.expanded.as_ref() == expanded
    }
    pub(super) fn get(
        &self,
        index: &Arc<Catalog>,
        q: &Query,
        expanded: &HashSet<PathBuf>,
    ) -> Option<View> {
        if !self.matches(index, q, expanded) {
            return None;
        }
        self.slots.lock().ok()?.get(q)
    }
    pub(super) fn candidates(
        &self,
        index: &Arc<Catalog>,
        q: &Query,
    ) -> Option<catalog::duplicates::Candidates> {
        if !self.index.ptr_eq(&Arc::downgrade(index))
            || self.query.parent != q.parent
            || self.query.text != q.text
        {
            return None;
        }
        self.slots.lock().ok()?.candidates.take()
    }
}
impl Report {
    pub(super) fn remember_order(&mut self, k: Kind, cx: &App) {
        let Some(index) = &self.index else { return };
        if self.content.is_some() || self.duplicates.is_some() {
            return;
        }
        let view = View {
            data: self.data.clone(),
            areas: self.areas.clone(),
        };
        if self.orders.matches(index, &self.q, &self.expanded) {
            if let Ok(mut slot) = self.orders.slots.lock() {
                slot.add(self.q.clone(), view);
            }
            return;
        }
        let mut slots = Slots::default();
        slots.add(self.q.clone(), view);
        self.orders = Orders {
            index: Arc::downgrade(index),
            query: self.q.clone(),
            expanded: Arc::new(self.expanded.clone()),
            slots: Arc::new(Mutex::new(slots)),
        };
        let cache = &self.orders;
        let table = cache.index.clone();
        let weak = Arc::downgrade(&cache.slots);
        let q = self.q.clone();
        let expanded = cache.expanded.clone();
        let wait = cx
            .background_executor()
            .timer(Duration::from_millis(if q.text.is_empty() {
                35
            } else {
                115
            }));
        cx.background_executor()
            .spawn(async move {
                wait.await;
                let active = || weak.strong_count() != 0;
                if !active() {
                    return;
                }
                let Some(index) = table.upgrade() else { return };
                let alternatives = if k == Search {
                    vec![
                        (false, Order::Largest),
                        (false, Order::Name),
                        (false, Order::Relevance),
                    ]
                } else {
                    vec![(true, Order::Largest), (false, q.sort), (true, Order::Name)]
                };
                for (files_only, sort) in alternatives {
                    let target = Query {
                        files_only,
                        recursive: k == Search || files_only,
                        sort,
                        ..q.clone()
                    };
                    let base = {
                        let Some(cache) = weak.upgrade() else { return };
                        let Ok(slot) = cache.lock() else { return };
                        if slot.get(&target).is_some() {
                            continue;
                        }
                        slot.views
                            .iter()
                            .find(|(query, v)| {
                                query.recursive
                                    && target.recursive
                                    && query.files_only == files_only
                                    && v.data.len() == v.data.total()
                            })
                            .map(|(_, v)| v.data.clone())
                    };
                    let (data, areas) = if let Some(base) = base {
                        let data = index.reorder(&base, &target, active);
                        let areas = if k == Usage && active() {
                            index.areas(&target, &data)
                        } else {
                            vec![]
                        };
                        (data, areas)
                    } else if k == Usage {
                        index.usage(&target, &expanded, active)
                    } else {
                        (index.display(&target, active), vec![])
                    };
                    let Some(cache) = weak.upgrade() else { return };
                    if let Ok(mut slot) = cache.lock() {
                        slot.add(
                            target,
                            View {
                                data: data.into(),
                                areas,
                            },
                        );
                    }
                }
                // Only prepare the metadata plan. Reading file contents requires
                // an explicit comparison, even if this tab is already visible.
                if k == Usage
                    && active()
                    && prefetch::local_volume(&index.root)
                    && let Ok(plan) = index.candidates(&q, 1 << 20, active)
                    && let Some(cache) = weak.upgrade()
                    && let Ok(mut slot) = cache.lock()
                {
                    slot.candidates = Some(plan);
                }
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, AtomicUsize, Catalog, HashSet, Instant, Order, Orders, Query, Rows, Search, Usage,
        View, catalog,
    };
    #[test]
    fn switching_reuses_sorted_ids_and_rejects_a_stale_snapshot() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for n in 0..317 {
            std::fs::write(dir.path().join(format!("file-{n}")), vec![1; n % 17])?;
        }
        let index = Arc::new(Catalog::scan(dir.path(), &AtomicUsize::default(), || true)?);
        let mut q = Query {
            recursive: true,
            ..Default::default()
        };
        let all = Rows::from(index.display(&q, || true));
        let cache = Orders {
            index: Arc::downgrade(&index),
            query: q.clone(),
            ..Default::default()
        };
        for sort in [Order::Name, Order::Largest] {
            q.sort = sort;
            let data = index.reorder(&all, &q, || true);
            let areas = index.areas(&q, &data);
            cache.slots.lock().unwrap().add(
                q.clone(),
                View {
                    data: data.into(),
                    areas,
                },
            );
        }
        let expanded = HashSet::default();
        let largest = cache.get(&index, &q, &expanded).unwrap();
        for sort in [Order::Smallest, Order::Name, Order::Largest] {
            q.sort = sort;
            let view = cache.get(&index, &q, &expanded).unwrap();
            let expected = index.query(&q, || true);
            assert!(expected.ids.iter().copied().eq(view.data.ids()));
            for (row, id) in expected.ids.iter().enumerate() {
                assert_eq!(view.data.locate(&index, &q, *id), Some(row));
            }
            if sort == Order::Smallest {
                assert!(Arc::ptr_eq(&largest.data.base, &view.data.base));
            }
            for area in view.areas.iter().filter(|a| a.id.is_some()) {
                assert_eq!(view.data.get(area.row as usize), area.id);
            }
        }
        std::fs::write(dir.path().join("new"), [17])?;
        let fresh = Arc::new(Catalog::scan(dir.path(), &AtomicUsize::default(), || true)?);
        assert!(cache.get(&fresh, &q, &expanded).is_none());
        q.text = "file-1".into();
        assert!(cache.get(&index, &q, &expanded).is_none());
        Ok(())
    }

    #[test]
    #[ignore = "million-file release timing sample"]
    fn view_switch_cost() {
        let index = Arc::new(catalog::bench::fixture());
        for k in [Search, Usage] {
            let expanded = HashSet::default();
            let mut q = Query {
                recursive: k == Search,
                disk: k == Usage,
                sort: if k == Usage {
                    Order::Largest
                } else {
                    Order::Relevance
                },
                ..Default::default()
            };
            let cache = Orders {
                index: Arc::downgrade(&index),
                query: q.clone(),
                ..Default::default()
            };
            for (recursive, sort) in if k == Search {
                [
                    (true, Order::Relevance),
                    (true, Order::Name),
                    (true, Order::Largest),
                ]
            } else {
                [
                    (false, Order::Largest),
                    (true, Order::Largest),
                    (true, Order::Name),
                ]
            } {
                q.recursive = recursive;
                q.files_only = recursive && k == Usage;
                q.sort = sort;
                let prepare = Instant::now();
                let (data, areas) = if k == Usage {
                    index.usage(&q, &expanded, || true)
                } else {
                    (index.display(&q, || true), vec![])
                };
                let build = prepare.elapsed();
                let id = data.get(data.len() / 2).unwrap();
                cache.slots.lock().unwrap().add(
                    q.clone(),
                    View {
                        data: data.into(),
                        areas,
                    },
                );
                let mut times = Vec::with_capacity(2048);
                for _ in 0..2048 {
                    let start = Instant::now();
                    let cached = cache
                        .get(&index, std::hint::black_box(&q), &expanded)
                        .unwrap();
                    let row = cached
                        .data
                        .locate(&index, &q, std::hint::black_box(id))
                        .unwrap();
                    std::hint::black_box(&cached.areas);
                    assert_eq!(cached.data.get(row), Some(id));
                    times.push(start.elapsed());
                }
                times.sort_unstable();
                eprintln!(
                    "view {k:?} recursive={recursive} {sort:?} initial={build:?}, prepared p50={:?} p99={:?}",
                    times[1024], times[2027]
                );
            }
        }
    }
}
