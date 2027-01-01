//! Cancellable searches over the compact preorder array. Cheap exclusions
//! run before matching, Unicode conversion and path assembly.
use super::{Catalog, LIMIT, mask};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use rayon::prelude::*;
use std::{
    cmp::Reverse, collections::BinaryHeap, ffi::OsStr, os::unix::ffi::OsStrExt, sync::OnceLock,
};
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Sort {
    #[default]
    Relevance,
    Largest,
    Smallest,
    Name,
}
#[derive(Default)]
pub struct Results {
    pub ids: Vec<u32>,
    pub(super) first: Option<u32>,
    pub total: usize,
    pub(super) sorted_bytes: Option<u64>,
}
impl Results {
    pub fn first_range(&self) -> bool {
        self.first.is_some()
    }
    pub fn len(&self) -> usize {
        if self.first.is_some() {
            self.total
        } else {
            self.ids.len()
        }
    }
    pub fn get(&self, row: usize) -> Option<u32> {
        match self.first {
            Some(first) => (row < self.total).then(|| first + row as u32),
            None => self.ids.get(row).copied(),
        }
    }
    pub fn position(&self, id: u32) -> Option<usize> {
        if let Some(first) = self.first {
            return id
                .checked_sub(first)
                .map(|n| n as usize)
                .filter(|&i| i < self.total);
        }
        self.ids.iter().position(|&i| i == id)
    }
}
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Query {
    pub text: String,
    pub parent: usize,
    pub recursive: bool,
    pub files_only: bool,
    pub disk: bool,
    pub sort: Sort,
}
mod filters;
mod postings;
mod sorting;
mod typing;
pub(crate) use filters::words;
pub(super) use postings::Postings;
pub(super) use typing::Recents;

struct Plan<'a> {
    q: &'a Query,
    kind: Option<bool>,
    ext: Vec<Vec<u8>>,
    range: Option<(u64, u64)>,
    extra: filters::Extra,
    check_names: bool,
    required: u32,
    pattern: Pattern,
    exact: String,
    rank: bool,
}

// A filter that matches an ancestor accepts the whole subtree. Even when it
// doesn't, only the tail of the path can contain a match spanning a separator.
struct PathFilter<'a> {
    needle: memchr::memmem::Finder<'a>,
    parent: u32,
    hit: bool,
    tail: Vec<u8>,
    slash: bool,
}
impl<'a> PathFilter<'a> {
    fn new(part: &'a str) -> Self {
        Self {
            needle: memchr::memmem::Finder::new(part.as_bytes()),
            parent: u32::MAX,
            hit: false,
            tail: vec![],
            slash: part.contains('/'),
        }
    }
    fn matches(&mut self, index: &Catalog, parent: u32, name: &OsStr) -> bool {
        if parent != self.parent {
            self.parent = parent;
            let path = index.path(parent as usize);
            let mut prefix = path.to_string_lossy().to_lowercase();
            self.hit = self.needle.find(prefix.as_bytes()).is_some();
            self.tail.clear();
            if !self.hit && self.slash {
                if !prefix.ends_with('/') {
                    prefix.push('/');
                }
                let from = prefix.len().saturating_sub(self.needle.needle().len());
                self.tail.extend_from_slice(&prefix.as_bytes()[from..]);
            }
        }
        if self.hit {
            return true;
        }
        let offset = self.tail.len();
        if name.as_bytes().is_ascii() {
            self.tail.extend_from_slice(name.as_bytes());
            self.tail[offset..].make_ascii_lowercase();
        } else {
            self.tail
                .extend_from_slice(name.to_string_lossy().to_lowercase().as_bytes());
        }
        let hit = self.needle.find(&self.tail).is_some();
        self.tail.truncate(offset);
        hit
    }
}
type Ranked = (u32, Reverse<u32>, Reverse<u32>);
#[derive(Default)]
struct Matches {
    ids: Vec<u32>,
    best: BinaryHeap<Reverse<Ranked>>,
    total: usize,
}

fn has_extension(name: &[u8], ext: &[u8]) -> bool {
    name.len() > ext.len() + 1
        && name[name.len() - ext.len() - 1] == b'.'
        && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
}

impl Catalog {
    fn collect(
        &self,
        plan: &Plan,
        live: &(impl Fn() -> bool + Sync),
        mut i: usize,
        end: usize,
    ) -> Matches {
        let recursive = plan.q.recursive;
        let indices = std::iter::from_fn(|| {
            if i >= end {
                return None;
            }
            let id = i;
            let row = &self.record(id);
            i = if !recursive && row.dir() {
                row.end()
            } else {
                id + 1
            };
            Some(id)
        });
        self.match_indices(plan, live, indices)
    }
    pub(super) fn filter_subset(
        &self,
        q: &Query,
        ids: impl Iterator<Item = usize>,
        live: impl Fn() -> bool + Sync,
    ) -> Vec<u32> {
        debug_assert!(q.sort != Sort::Relevance);
        self.match_indices(&Plan::new(q), &live, ids).ids
    }
    fn match_indices(
        &self,
        plan: &Plan,
        live: &(impl Fn() -> bool + Sync),
        indices: impl Iterator<Item = usize>,
    ) -> Matches {
        let q = plan.q;
        let mut matcher = (!plan.pattern.atoms.is_empty()).then(|| Matcher::new(Config::DEFAULT));
        let mut buf = vec![];
        let mut paths = plan
            .extra
            .paths
            .iter()
            .map(|(needle, neg)| (PathFilter::new(needle), *neg))
            .collect::<Vec<_>>();
        let mut scratch = String::new();
        let mut matches = Matches::default();
        let mut since = 0;
        for id in indices {
            since += 1;
            if since == 1024 {
                since = 0;
                if !live() {
                    return Matches::default();
                }
            }
            let row = &self.record(id);
            if (q.files_only && row.dir())
                || plan.kind.is_some_and(|d| d != row.dir())
                || row.mask & plan.required != plan.required
                || plan
                    .range
                    .is_some_and(|(lo, hi)| !(lo..=hi).contains(&self.bytes(id, q.disk)))
            {
                continue;
            }
            let name = self.name(id);
            let raw = name.as_bytes();
            if !plan.ext.is_empty() && !plan.ext.iter().any(|ext| has_extension(raw, ext)) {
                continue;
            }
            if plan.check_names && !plan.extra.matches(name, row.dir(), &mut scratch) {
                continue;
            }
            let score = if let Some(matcher) = &mut matcher {
                // Non-ASCII rows have a full mask, so the common case needs
                // neither UTF-8 validation nor a second ASCII scan.
                let decoded;
                let s = if row.mask != u32::MAX {
                    Utf32Str::Ascii(raw)
                } else {
                    decoded = name.to_string_lossy();
                    Utf32Str::new(&decoded, &mut buf)
                };
                let Some(score) = plan.pattern.score(s, matcher) else {
                    continue;
                };
                score.saturating_add(if raw.eq_ignore_ascii_case(plan.exact.as_bytes()) {
                    10_000
                } else {
                    0
                })
            } else {
                0
            };
            if paths
                .iter_mut()
                .any(|(filter, negative)| filter.matches(self, row.parent_id(), name) == *negative)
            {
                continue;
            }
            matches.total += 1;
            if plan.rank {
                let key = (score, Reverse(raw.len() as u32), Reverse(id as u32));
                if matches.best.len() < LIMIT {
                    matches.best.push(Reverse(key))
                } else if matches.best.peek().is_some_and(|v| v.0 < key) {
                    *matches.best.peek_mut().unwrap() = Reverse(key)
                }
            } else {
                matches.ids.push(id as u32)
            }
        }
        matches
    }

    // An empty recursive search already *is* the preorder array. The list
    // resolves IDs on demand, including selection, scrolling and previews.
    pub fn display(&self, q: &Query, live: impl Fn() -> bool + Sync) -> Results {
        if q.recursive
            && q.sort == Sort::Relevance
            && q.text.trim().is_empty()
            && !q.files_only
            && let Some(parent) = self.get(q.parent)
        {
            let first = q.parent + 1;
            return Results {
                first: Some(first as u32),
                total: parent.end().saturating_sub(first),
                ..Default::default()
            };
        }
        self.typed(q, &live).unwrap_or_else(|| self.query(q, live))
    }
    pub fn query(&self, q: &Query, live: impl Fn() -> bool + Sync) -> Results {
        self.query_minimum(q, 0, live)
    }
    pub(super) fn query_minimum(
        &self,
        q: &Query,
        minimum: u64,
        live: impl Fn() -> bool + Sync,
    ) -> Results {
        let Some(parent) = self.get(q.parent) else {
            return Results::default();
        };
        let end = parent.end();
        let first = q.parent + 1;
        if first >= end || !live() {
            return Results::default();
        }
        let mut plan = Plan::new(q);
        if minimum != 0 {
            let (lo, hi) = plan.range.unwrap_or((0, u64::MAX));
            plan.range = Some((lo.max(minimum), hi));
        }
        // Large recursive searches share a small, sleeping worker pool. Folder
        // navigation and short searches never initialize it or spawn a thread.
        let pool = if q.recursive && end - first >= 100_000 {
            pool()
        } else {
            None
        };
        if let Some(pool) = pool {
            let count = pool.current_num_threads();
            pool.install(|| {
                let step = (end - first).div_ceil(count);
                let parts: Vec<_> = (0..count)
                    .into_par_iter()
                    .map(|part| {
                        let start = first + part * step;
                        self.collect(&plan, &live, start, (start + step).min(end))
                    })
                    .collect();
                if !live() {
                    return Results::default();
                }
                self.finish(&plan, parts, true)
            })
        } else {
            let single = self.collect(&plan, &live, first, end);
            if !live() {
                return Results::default();
            }
            self.finish(&plan, vec![single], false)
        }
    }
    fn finish(&self, plan: &Plan, parts: Vec<Matches>, parallel: bool) -> Results {
        let q = plan.q;
        let total = parts.iter().map(|p| p.total).sum();
        if plan.rank {
            let mut best: Vec<_> = parts.into_iter().flat_map(|p| p.best.into_vec()).collect();
            if best.len() > LIMIT {
                best.select_nth_unstable(LIMIT);
                best.truncate(LIMIT);
            }
            best.sort_unstable();
            let ids = best
                .into_iter()
                .map(|Reverse((_, _, Reverse(id)))| id)
                .collect();
            return Results {
                ids,
                total,
                sorted_bytes: None,
                first: None,
            };
        }
        let mut parts = parts.into_iter();
        let mut ids = parts.next().unwrap().ids;
        ids.reserve_exact(total - ids.len());
        for part in parts {
            ids.extend(part.ids)
        }
        let sorted_bytes = if q.sort != Sort::Relevance {
            self.sort_keys(&mut ids, q, parallel)
        } else {
            None
        };
        Results {
            ids,
            total,
            sorted_bytes,
            first: None,
        }
    }
}
pub(crate) fn pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .ok()?
            .get()
            .saturating_sub(1)
            .min(8);
        if threads < 2 {
            return None;
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("catalog-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_boundary_case_unicode_and_extensions() {
        let mut c = Catalog {
            root: "/hÔme".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        c.push(0, b"photos", 0, 0, true);
        for name in ["café.png", "kitten.JPG", ".JPG", "dog.jpg.txt", "photojpeg"] {
            c.push(1, name.as_bytes(), 500, 4096, false);
        }
        c.rows[1].extent = c.rows.len() as u32;
        c.push(0, b"test.jpg", 200, 512, false);
        c.rows[0].extent = c.rows.len() as u32;
        let ids = |text: &str| {
            c.query(
                &Query {
                    text: text.into(),
                    recursive: true,
                    ..Default::default()
                },
                || true,
            )
            .ids
        };
        assert_eq!(ids("ext:jpg,png path:PHOTOS"), [2, 3]);
        assert_eq!(ids("ext:.jpg path:photos/KITTEN"), [3]);
        assert_eq!(ids("path:Ôme/photos/café"), [2]);
        assert_eq!(ids("path:/photos/"), [2, 3, 4, 5, 6]);
        assert_eq!(ids("path:jpg"), [3, 4, 5, 7]);
        assert_eq!(ids("ext:jpg path:home"), Vec::<u32>::new());
        assert_eq!(ids("type:file size:>100 size:<500"), [7]);
        assert!(c.query(&Query::default(), || false).ids.is_empty());
    }
    #[test]
    fn quotes_globs_exclusions_and_file_families() {
        let mut c = Catalog {
            root: "/fixture".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        c.push(0, b"Work stuff", 0, 0, true);
        for name in [
            "Spring concert.JPG",
            "spring contact.mp4",
            "Spring big Concert.jpg",
            "spring concert 2.PNG",
            "écho.wav",
            "sketch.3mf",
            "100%.txt",
            "name?.txt",
        ] {
            c.push(1, name.as_bytes(), 1536, 4096, false);
        }
        c.rows[1].extent = c.rows.len() as u32;
        c.push(0, b"spring concert.jpg", 0, 0, false);
        c.push(0, b"folder.jpg", 0, 0, true);
        c.push(0, b"broken\xff.JPG", 0, 0, false);
        c.rows[0].extent = c.rows.len() as u32;
        let ids = |text: &str| {
            let mut out = c
                .query(
                    &Query {
                        text: text.into(),
                        recursive: true,
                        ..Default::default()
                    },
                    || true,
                )
                .ids;
            out.sort();
            out
        };
        assert_eq!(ids(r#""spring concert" type:image"#), [2, 5, 10]);
        assert_eq!(ids(r#"type:image !path:"work stuff""#), [10, 12]);
        assert_eq!(
            ids(r#"path:"work stuff" !ext:png type:photo,video"#),
            [2, 3, 4]
        );
        assert_eq!(ids("type:image !type:video size:1.5kb..2k"), [2, 4, 5]);
        assert_eq!(ids("size:>=1536 size:<=1.5k type:audio"), [6]);
        assert_eq!(ids("size:0 type:file"), [10, 12]);
        assert_eq!(ids(r#""spring concert" !name:"concert 2""#), [2, 10]);
        assert_eq!(ids("*.jpg !*big* type:file"), [2, 10, 12]);
        assert_eq!(ids("gLoB:?cho.*"), [6]);
        assert_eq!(ids(r#""name?""#), [9]);
        assert_eq!(ids("type:model"), [7]);
        assert_eq!(ids("type:document !name:100"), [9]);
        assert_eq!(ids("path:work path:stuff ext:.wav"), [6]);
        assert_eq!(ids("!type:file"), [1, 11]);
        assert_eq!(ids(r#""spring concert"#), [2, 5, 10]);
        assert!(
            ids(r#"!"spring""#)
                .iter()
                .all(|i| ![2, 3, 4, 5, 10].contains(i))
        );
    }
    #[test]
    fn parallel_ranking_and_full_sort_match_serial() {
        let mut c = Catalog {
            root: "/example".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        for i in 0..101_101 {
            c.push(0, format!("cat-{i}.jpg").as_bytes(), i * 9876543, 0, false);
        }
        c.rows[0].extent = c.rows.len() as u32;
        for sort in [Sort::Relevance, Sort::Largest, Sort::Smallest, Sort::Name] {
            let mut q = Query {
                sort,
                text: "cat".into(),
                ..Default::default()
            };
            let serial = c.query(&q, || true);
            q.recursive = true;
            let parallel = c.query(&q, || true);
            assert_eq!(serial.total, 101101);
            assert_eq!(parallel.total, serial.total);
            assert_eq!(
                parallel.ids.len(),
                if sort == Sort::Relevance {
                    LIMIT
                } else {
                    101101
                }
            );
            assert!(parallel.ids == serial.ids, "{sort:?}");
        }
    }
}
