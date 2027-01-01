//! A transposed name mask. Each word answers "which of the next 64
//! filenames contain this character?" Skip whole groups before touching
//! the row table or name bytes. Build only for a user-visible search.
use super::*;

#[derive(Default)]
pub(crate) struct Postings {
    planes: Vec<Vec<u64>>,
    first: Vec<u8>,
}
impl Postings {
    pub(super) fn build(rows: &[super::super::Record], names: &[u8]) -> Self {
        let mut planes = vec![Vec::new(); 32];
        for p in &mut planes {
            p.reserve_exact(rows.len().div_ceil(64));
        }
        let mut first = Vec::with_capacity(rows.len());
        for (block, chunk) in rows.chunks(64).enumerate() {
            let mut columns = [0u64; 32];
            for (i, row) in chunk.iter().enumerate() {
                let bit = 1u64 << i;
                let mut n = row.mask;
                while n != 0 {
                    columns[n.trailing_zeros() as usize] |= bit;
                    n &= n - 1;
                }
                let end = rows
                    .get(block * 64 + i + 1)
                    .map_or(names.len(), |r| r.start as usize);
                let start = row.start as usize;
                let len = end - start;
                let code = if row.mask != u32::MAX && len > 0 {
                    let initial = names[start].to_ascii_lowercase().wrapping_sub(b'a').min(26);
                    let size = match len {
                        1 => 0,
                        2..=4 => 1,
                        5..=8 => 2,
                        9..=12 => 3,
                        13..=16 => 4,
                        17..=24 => 5,
                        25..=32 => 6,
                        _ => 7,
                    };
                    (size << 5) | initial
                } else {
                    255
                };
                first.push(code);
            }
            for (target, word) in planes.iter_mut().zip(columns) {
                target.push(word);
            }
        }
        Self { planes, first }
    }
    #[inline]
    pub(super) fn possible(&self, block: usize, mut required: u32) -> u64 {
        let mut selected = u64::MAX;
        while required != 0 && selected != 0 {
            selected &= self.planes[required.trailing_zeros() as usize][block];
            required &= required - 1;
        }
        selected
    }
    #[inline]
    pub(super) fn at(&self, start: usize, required: u32) -> u64 {
        let block = start / 64;
        let shift = start % 64;
        let w = self.possible(block, required) >> shift;
        if shift == 0 || block + 1 >= self.planes[0].len() {
            return w;
        }
        w | (self.possible(block + 1, required) << (64 - shift))
    }
    #[inline]
    pub(super) fn initial(&self, id: usize, ch: u8) -> u8 {
        let key = self.first[id];
        if key == 255 {
            return 0;
        }
        let length = key >> 5;
        if length == 0 {
            return 255;
        }
        let initial = key & 31;
        if initial == ch - b'a' {
            250 - length * 3
        } else {
            184 - length * 3
        }
    }
}

impl Catalog {
    pub fn prepare(&self) {
        if let Some(o) = &self.overlay {
            for tree in &o.sources {
                tree.prepare();
            }
            return o.base.prepare();
        }
        // A bounded, optional accelerator. All entries stay searchable
        // above this budget or before the background job has completed.
        if !(100_000..=16_777_216).contains(&self.rows.len()) {
            return;
        }
        self.postings.get_or_init(|| {
            let rows = &self.rows[1..];
            let names = &self.names;
            if let Some(pool) = pool() {
                let step = rows
                    .len()
                    .div_ceil(pool.current_num_threads())
                    .next_multiple_of(64);
                let mut parts = pool.install(|| {
                    rows.par_chunks(step)
                        .enumerate()
                        .map(|(i, part)| {
                            let begin = i * step;
                            let end = rows
                                .get(begin + part.len())
                                .map_or(names.len(), |r| r.start as usize);
                            Postings::build(part, &names[..end])
                        })
                        .collect::<Vec<_>>()
                });
                let mut p = parts.remove(0);
                p.first.reserve_exact(rows.len() - p.first.len());
                for v in &mut p.planes {
                    v.reserve_exact(rows.len().div_ceil(64) - v.len());
                }
                for item in parts {
                    p.first.extend(item.first);
                    for (v, extra) in p.planes.iter_mut().zip(item.planes) {
                        v.extend(extra);
                    }
                }
                p
            } else {
                Postings::build(rows, names)
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transpose_matches_row_masks_with_uneven_tails() {
        let mut c = Catalog::default();
        c.push(0, b"", 0, 0, true);
        for i in 0..100_321 {
            let n = if i % 11 == 0 {
                "Å.txt".to_string()
            } else {
                format!("file_{i}.txt")
            };
            c.push(0, n.as_bytes(), 0, 0, false);
        }
        c.rows[0].extent = c.rows.len() as _;
        c.prepare();
        let p = c.postings.get().unwrap();
        for text in ["f", "le", "t", "4", "x2", "qqq", "n", "txt", "l_0"] {
            let m = mask(text.as_bytes());
            for (i, r) in c.rows[1..].iter().enumerate() {
                assert_eq!(
                    p.possible(i / 64, m) & (1 << (i % 64)) != 0,
                    r.mask & m == m
                );
            }
            let q = Query {
                text: text.to_string(),
                recursive: true,
                ..Default::default()
            };
            let accelerated = c.display(&q, || true);
            let general = c.query(&q, || true);
            assert_eq!(accelerated.total, general.total);
        }
    }
}
