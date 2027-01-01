//! Interactive plain-name searches. Preserve ALL candidate IDs across
//! keystrokes, including matches below the first page. An extension of
//! a query only needs to visit the intersection with the preceding hit set.
use super::*;
#[cfg(target_arch = "x86_64")]
mod simd;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(crate) struct Recents(Mutex<VecDeque<Arc<HitSet>>>);
struct HitSet {
    parent: usize,
    text: String,
    // Bit zero corresponds to the first descendant of the query parent.
    words: Vec<u64>,
    // Very broad queries should not pin another full copy of their results.
    result: Option<Vec<u32>>,
}
impl HitSet {
    fn bytes(&self) -> usize {
        8 * self.words.capacity() + self.result.as_ref().map_or(0, |r| 4 * r.capacity())
    }
}
impl Recents {
    fn best(&self, q: &Query) -> Option<Arc<HitSet>> {
        self.0
            .lock()
            .ok()?
            .iter()
            .filter(|set| set.parent == q.parent && q.text.starts_with(&set.text))
            .max_by_key(|set| set.text.len())
            .cloned()
    }
    fn add(&self, set: HitSet) {
        const BUDGET: usize = 12 << 20;
        if set.bytes() > BUDGET {
            return;
        }
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        entries.retain(|entry| entry.parent != set.parent || entry.text != set.text);
        entries.push_front(Arc::new(set));
        while entries.len() > 8 || entries.iter().map(|e| e.bytes()).sum::<usize>() > BUDGET {
            entries.pop_back();
        }
    }
}

// Higher is better. Exact, prefix and word-boundary matches outrank
// arbitrary gaps. Contiguous runs, camel case transitions and short names
// break ties without allocating a normalized copy of every name.
#[inline]
fn score(name: &[u8], needle: &[u8]) -> u8 {
    if name.len() < needle.len() {
        return 0;
    }
    let len_penalty = ((name.len() - needle.len()) / 2).min(23) as u8;
    if name[..needle.len()].eq_ignore_ascii_case(needle) {
        return if name.len() == needle.len() {
            255
        } else {
            250 - len_penalty
        };
    }
    let mut at = 0;
    let mut head = 0;
    let mut words = 0usize;
    let mut consecutive = 0;
    for (i, &ch) in needle.iter().enumerate() {
        let Some(skip) = memchr::memchr2(ch, ch.to_ascii_uppercase(), &name[at..]) else {
            return 0;
        };
        at += skip;
        if i == 0 {
            head = at
        }
        if at == 0
            || !name[at - 1].is_ascii_alphanumeric()
            || name[at].is_ascii_uppercase() && name[at - 1].is_ascii_lowercase()
        {
            words += 1;
        }
        if i > 0 && skip == 0 {
            consecutive += 1;
        }
        at += 1;
    }
    let gaps = at - head - needle.len();
    if gaps == 0 {
        return if words > 0 {
            222 - len_penalty
        } else {
            188 - len_penalty
        };
    }
    // Prefer contiguous matches even when an earlier letter would otherwise
    // cause a greedy subsequence to obscure the full word ("copy-core").
    if needle.len() >= 2
        && let Some(offset) = name[head + 1..]
            .windows(needle.len())
            .position(|w| w.eq_ignore_ascii_case(needle))
    {
        return if !name[head + offset].is_ascii_alphanumeric() {
            222 - len_penalty
        } else {
            188 - len_penalty
        };
    }
    let benefit = if head == 0 { 20 } else { 0 } + words.min(4) * 10 + consecutive.min(5) * 6;
    (74 + benefit as u8)
        .saturating_sub(gaps.min(47) as u8 + len_penalty)
        .max(1)
}

struct Part {
    words: Vec<u64>,
    bands: Vec<Vec<u32>>,
    total: usize,
}
impl Catalog {
    pub(super) fn typed(&self, q: &Query, live: &(impl Fn() -> bool + Sync)) -> Option<Results> {
        let needle = q.text.as_bytes();
        if !q.recursive
            || q.files_only
            || q.sort != Sort::Relevance
            || needle.is_empty()
            || needle.len() > 96
            || !needle
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(b))
        {
            return None;
        }
        let end = self.get(q.parent)?.end();
        let first = q.parent + 1;
        if first >= end {
            return Some(Results::default());
        }
        let previous = self.recents.best(q);
        if let Some(h) = &previous
            && h.text == q.text
            && let Some(result) = &h.result
        {
            return Some(Results {
                ids: result.clone(),
                total: result.len(),
                ..Default::default()
            });
        }
        let pattern = Pattern::parse(&q.text, CaseMatching::Smart, Normalization::Smart);
        let required = mask(needle);
        let by_first = needle.len() == 1 && needle[0].is_ascii_lowercase();
        let nwords = (end - first).div_ceil(64);
        #[cfg(target_arch = "x86_64")]
        let vectorized = is_x86_feature_detected!("avx2");
        let collect = |start: usize, stop: usize| {
            let mut part = Part {
                words: Vec::with_capacity(stop - start),
                bands: vec![vec![]; 256],
                total: 0,
            };
            let mut unicode = None;
            let mut buf = vec![];

            for block in start..stop {
                if block % 32 == 0 && !live() {
                    break;
                }
                let base = first + block * 64;
                let mut selected = 0u64;
                let mut possible = previous.as_ref().map_or(u64::MAX, |h| h.words[block]);
                if possible == 0 {
                    part.words.push(0);
                    continue;
                }
                let (source, offset, limit) = self.run(base);
                let fast = source
                    .postings
                    .get()
                    .filter(|_| offset > 0 && limit >= end.min(base + 64));
                if let Some(fast) = fast {
                    possible &= fast.at(offset - 1, required);
                }
                while possible != 0 {
                    let bit = possible.trailing_zeros();
                    possible &= possible - 1;
                    let id = base + bit as usize;
                    if id >= end {
                        break;
                    }
                    if by_first && let Some(quick) = fast {
                        let band = quick.initial(offset + bit as usize - 1, needle[0]);
                        if band != 0 {
                            selected |= 1 << bit;
                            part.total += 1;
                            part.bands[band as usize].push(id as u32);
                            continue;
                        }
                    }
                    let (origin, physical) = if id < limit {
                        (source, offset + bit as usize)
                    } else {
                        let (origin, physical, _) = self.run(id);
                        (origin, physical)
                    };
                    let rows = &origin.rows[..];
                    let names = &origin.names[..];
                    let row = &rows[physical];
                    if row.mask & required != required {
                        continue;
                    }
                    let raw = &names[row.start as usize
                        ..rows
                            .get(physical + 1)
                            .map_or(names.len(), |r| r.start as usize)];
                    let band = if row.mask != u32::MAX {
                        #[cfg(target_arch = "x86_64")]
                        if vectorized
                            && raw.len() <= 64
                            && let Some(tile) = names[row.start as usize..].first_chunk::<64>()
                        {
                            // SAFETY: runtime dispatch above, name width is in 1..=64.
                            unsafe { simd::packed(tile, raw.len(), needle) }
                        } else {
                            score(raw, needle)
                        }
                        #[cfg(not(target_arch = "x86_64"))]
                        score(raw, needle)
                    } else {
                        // Preserve Unicode normalization and support undecodable
                        // bytes using the general matcher, including diacritics.
                        let lossy = OsStr::from_bytes(raw).to_string_lossy();
                        let text = Utf32Str::new(&lossy, &mut buf);
                        let engine = unicode.get_or_insert_with(|| Matcher::new(Config::DEFAULT));
                        let Some(m) = pattern.score(text, engine) else {
                            continue;
                        };
                        if raw.is_ascii() {
                            score(raw, needle)
                        } else if raw
                            .get(..needle.len())
                            .is_some_and(|n| n.eq_ignore_ascii_case(needle))
                        {
                            235
                        } else {
                            (m / needle.len() as u32).clamp(1, 60) as u8 * 3
                        }
                    };
                    if band == 0 {
                        continue;
                    }
                    selected |= 1 << bit;
                    part.total += 1;
                    part.bands[band as usize].push(id as u32)
                }
                part.words.push(selected)
            }
            part
        };
        let parts = if nwords > 1024
            && let Some(pool) = pool()
        {
            let tasks = pool.current_num_threads();
            let chunk = nwords.div_ceil(tasks);
            pool.install(|| {
                (0..tasks)
                    .into_par_iter()
                    .map(|i| {
                        let start = chunk * i;
                        collect(start, (start + chunk).min(nwords))
                    })
                    .collect::<Vec<_>>()
            })
        } else {
            vec![collect(0, nwords)]
        };
        if !live() {
            return Some(Results::default());
        }
        // Counting sort the bounded score vocabulary, with preorder as a
        // deterministic tie breaker. No per-hit heap operations or top-K cut.
        let total = parts.iter().map(|p| p.total).sum();
        let mut ids = Vec::with_capacity(total);
        for band in (1..256).rev() {
            for part in &parts {
                ids.extend_from_slice(&part.bands[band]);
            }
        }
        let mut words = Vec::with_capacity(nwords);
        for part in parts {
            words.extend(part.words)
        }
        self.recents.add(HitSet {
            parent: q.parent,
            text: q.text.clone(),
            words,
            result: (total <= 500_000).then(|| ids.clone()),
        });
        Some(Results {
            ids,
            total,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_search_never_prunes_late_candidates_or_irregular_names() {
        let mut c = Catalog {
            root: "/fixture".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        for i in 0..100_012 {
            c.push(0, format!("cart-{i}.png").as_bytes(), 1, 0, false);
        }
        c.push(0, b"carbon.txt", 0, 0, false);
        c.push(0, "Café.png".as_bytes(), 0, 0, false);
        c.push(0, b"cache\xffzip", 0, 0, false);
        c.rows[0].extent = c.rows.len() as u32;
        let run = |text: &str| {
            c.display(
                &Query {
                    text: text.to_owned(),
                    recursive: true,
                    ..Default::default()
                },
                || true,
            )
        };
        let empty = run("");
        assert_eq!(empty.len(), 100015);
        assert_eq!(empty.get(100013), Some(100014));
        assert!(empty.ids.is_empty());
        let many = run("ca");
        assert_eq!(many.len(), empty.len());
        assert_eq!(run("car").len(), 100013);
        assert_eq!(run("carbon").ids, [100013]);
        assert_eq!(run("ca").ids, many.ids);
        assert_eq!(run("cafe").ids, [100014]);
        assert_eq!(run("cachezip").ids, [100015]);
        assert_eq!(run("c.p").len(), 100013);
        assert_eq!(run("car-").len(), 100012);
        assert_eq!(run("Nothing").len(), 0);
    }

    #[test]
    fn plain_name_acceptance_matches_general_fuzzy_queries() {
        let mut c = Catalog {
            root: "/fixture".into(),
            ..Default::default()
        };
        c.push(0, b"", 0, 0, true);
        for i in 0..500 {
            for stem in [
                "café",
                "Résumé",
                "data item",
                "readme",
                "GO",
                "copy-core",
                "dotted.a.b",
                "item_name",
                "hôtel",
                "part-abc",
                "archive",
                "CatPicture",
            ] {
                c.push(0, format!("{stem}-{i}.txt").as_bytes(), 0, 0, false);
            }
        }
        c.rows[0].extent = c.rows.len() as u32;
        for text in [
            "c", "co", "core", "a", "a.t", "arch", "e", "l", "cp", "go", "cfe", "txt", "_", "0",
            "01", "1.tx", "-12", "d.b", "notfound", "item_", "resume",
        ] {
            let q = Query {
                text: text.to_owned(),
                recursive: true,
                ..Default::default()
            };
            let mut general = c.query(&q, || true).ids;
            let mut fast = c.display(&q, || true).ids;
            general.sort_unstable();
            fast.sort_unstable();
            assert!(
                fast == general,
                "{text}: {} vs {}",
                fast.len(),
                general.len()
            );
        }
    }
}
