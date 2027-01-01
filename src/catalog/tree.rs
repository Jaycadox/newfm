//! Disk usage queries keep one flat, virtualizable row order. The optional
//! map summarizes direct children only, never counts expanded rows twice.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub id: Option<u32>,
    // Display row of a selectable block, including expanded siblings.
    pub row: u32,
    pub bytes: u64,
}
const AREAS: usize = 24;
impl Catalog {
    pub fn areas(&self, q: &Query, data: &Results) -> Vec<Area> {
        let ids = &data.ids;
        if let Some(mut rest) = data.sorted_bytes {
            let mut areas = Vec::with_capacity(AREAS + 1);
            for i in 0..AREAS.min(ids.len()) {
                let row = if q.sort == Sort::Largest {
                    i
                } else {
                    ids.len() - 1 - i
                };
                let id = ids[row];
                let bytes = self.bytes(id as usize, q.disk);
                if bytes == 0 {
                    break;
                }
                rest -= bytes;
                areas.push(Area {
                    id: Some(id),
                    row: row as u32,
                    bytes,
                });
            }
            if rest > 0 {
                areas.push(Area {
                    id: None,
                    row: 0,
                    bytes: rest,
                })
            }
            return areas;
        }
        let mut top = std::collections::BinaryHeap::new();
        let mut other = 0u64;
        for (row, &id) in ids.iter().enumerate() {
            let bytes = self.bytes(id as usize, q.disk);
            if bytes == 0 {
                continue;
            }
            let key = (bytes, id, row as u32);
            if top.len() < AREAS {
                top.push(std::cmp::Reverse(key));
            } else if top.peek().is_some_and(|item| key > item.0) {
                let mut lowest = top.peek_mut().unwrap();
                other = other.saturating_add(lowest.0.0);
                *lowest = std::cmp::Reverse(key);
            } else {
                other = other.saturating_add(bytes)
            }
        }
        let mut areas: Vec<_> = top
            .into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((bytes, id, row))| Area {
                row,
                id: Some(id),
                bytes,
            })
            .collect();
        if other != 0 {
            areas.push(Area {
                id: None,
                row: 0,
                bytes: other,
            })
        }
        areas
    }
    pub fn usage(
        &self,
        q: &Query,
        expanded: &HashSet<PathBuf>,
        live: impl Fn() -> bool + Sync,
    ) -> (Results, Vec<Area>) {
        let mut data = self.query(q, &live);
        if !live() {
            return (Results::default(), vec![]);
        }
        let mut areas = self.areas(q, &data);
        if q.files_only || expanded.is_empty() || !q.text.trim().is_empty() {
            return (data, areas);
        }
        let open: HashSet<_> = expanded.iter().filter_map(|p| self.locate(p)).collect();
        let mut output = Vec::with_capacity(data.ids.len());
        // Only the top 24 entries need a row number. Track those while
        // expanding the tree, without a second pass over all the results.
        let mut mapped = areas
            .iter_mut()
            .filter(|a| a.id.is_some())
            .collect::<Vec<_>>();
        mapped.sort_unstable_by_key(|a| std::cmp::Reverse(a.row));
        let mut stack = vec![data.ids.into_iter()];
        while let Some(level) = stack.last_mut() {
            let Some(id) = level.next() else {
                stack.pop();
                continue;
            };
            if mapped.last().is_some_and(|a| a.id == Some(id)) {
                mapped.pop().unwrap().row = output.len() as u32;
            }
            output.push(id);
            if self.record(id as usize).dir() && open.contains(&(id as usize)) {
                if !live() {
                    return (Results::default(), vec![]);
                }
                let nested = Query {
                    parent: id as usize,
                    ..q.clone()
                };
                stack.push(self.query(&nested, &live).ids.into_iter());
            }
        }
        data.ids = output;
        (data, areas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_size_maps_match_the_full_heap_in_both_orders() {
        let mut c = Catalog::default();
        c.push(0, b"", 0, 0, true);
        for n in 0..40_000u64 {
            c.push(0, n.to_string().as_bytes(), n * n * n, n % 11 * 4096, false);
        }
        c.rows[0].extent = c.rows.len() as u32;
        for sort in [Sort::Largest, Sort::Smallest] {
            for disk in [false, true] {
                let q = Query {
                    sort,
                    disk,
                    ..Default::default()
                };
                let mut data = c.query(&q, || true);
                let quick = c.areas(&q, &data);
                assert!(data.sorted_bytes.take().is_some());
                assert_eq!(quick, c.areas(&q, &data));
            }
        }
    }
    #[test]
    fn map_and_tree_charge_each_visible_subtree_once() {
        let mut c = Catalog {
            root: "/a".into(),
            ..Default::default()
        };
        c.push(0, b"", 475, 0, true);
        c.push(0, b"media", 40, 0, true);
        c.push(1, b"image", 10, 0, false);
        c.push(1, b"clip", 30, 0, false);
        c.rows[1].extent = 4;
        for i in 0..30 {
            c.push(0, i.to_string().as_bytes(), i, 0, false);
        }
        c.rows[0].extent = c.rows.len() as u32;
        let q = Query {
            sort: Sort::Largest,
            ..Default::default()
        };
        let (tree, areas) = c.usage(&q, &HashSet::from(["/a/media".into()]), || true);
        assert_eq!(&tree.ids[..4], &[1, 3, 2, 33]);
        assert_eq!(tree.total, 31);
        assert_eq!(areas.len(), AREAS + 1);
        assert_eq!(areas.iter().map(|a| a.bytes).sum::<u64>(), 475);
        assert_eq!(areas[0].id, Some(1));
        assert_eq!(areas.last().unwrap().id, None);
        for area in areas.iter().filter(|a| a.id.is_some()) {
            assert_eq!(Some(tree.ids[area.row as usize]), area.id);
        }
    }
}
