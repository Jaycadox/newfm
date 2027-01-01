//! For large result sets keep comparisons inside the sorted slice. Reading
//! size fields and name offsets in random order on every comparison quickly
//! overwhelms the cache once the index is larger than L3.
use super::*;

const OVERFLOW: u64 = (u32::MAX as u64) << 32;
fn key(s: &[u8], at: usize) -> u32 {
    let bytes = &s[at..];
    if let Some(four) = bytes.first_chunk::<4>() {
        u32::from_be_bytes(*four)
    } else {
        let mut data = [0; 4];
        data[..bytes.len()].copy_from_slice(bytes);
        u32::from_be_bytes(data)
    }
}
impl Catalog {
    pub(in crate::catalog) fn sort_keys(
        &self,
        ids: &mut [u32],
        q: &Query,
        parallel: bool,
    ) -> Option<u64> {
        let mut sum = None;
        let mut pairs: Vec<u64> = Vec::new();
        if ids.len() < 32_768 || pairs.try_reserve_exact(ids.len()).is_err() {
            match q.sort {
                Sort::Largest | Sort::Smallest => {
                    ids.sort_unstable_by_key(|&i| (self.bytes(i as usize, q.disk), i))
                }
                Sort::Name => ids.sort_unstable_by_key(|&i| (self.name(i as usize), i)),
                _ => return None,
            }
        } else {
            match q.sort {
                Sort::Largest | Sort::Smallest => {
                    // Remember the sum while accesses are still sequential.
                    // The treemap then needs only the 24 largest entries.
                    let mut total = 0_u64;
                    pairs.extend(ids.iter().map(|&i| {
                        let size = self.bytes(i as usize, q.disk);
                        total = total.saturating_add(size);
                        size.min(u32::MAX as u64) << 32 | i as u64
                    }));
                    sum = (total < u64::MAX).then_some(total);
                    if parallel {
                        pairs.par_sort_unstable()
                    } else {
                        pairs.sort_unstable()
                    }
                    let overflow = pairs.partition_point(|&p| p < OVERFLOW);
                    pairs[overflow..]
                        .sort_unstable_by_key(|&p| (self.bytes(p as u32 as usize, q.disk), p));
                }
                Sort::Name => {
                    pairs.extend(ids.iter().map(|&i| {
                        let prefix = key(self.name(i as usize).as_bytes(), 0);
                        (prefix as u64) << 32 | i as u64
                    }));
                    self.sort_names(&mut pairs, 0, parallel);
                }
                _ => return None,
            }
            for (out, pair) in ids.iter_mut().zip(pairs) {
                *out = pair as u32
            }
        }
        if q.sort == Sort::Largest {
            ids.reverse()
        }
        sum
    }

    fn sort_names(&self, keys: &mut [u64], at: usize, parallel: bool) {
        let by_prefix = |k: &u64| *k >> 32;
        let same = |a: &u64, b: &u64| by_prefix(a) == by_prefix(b);
        let refine = |bucket: &mut [u64]| {
            if bucket.len() <= 1 {
                return;
            }
            if (bucket[0] >> 32) as u8 == 0 {
                // Linux names can't contain a NUL. A padded prefix is the full suffix.
                bucket.sort_unstable();
            } else if bucket.len() < 48 || at >= 32 {
                bucket.sort_unstable_by_key(|&p| (self.name(p as u32 as usize), p));
            } else {
                for p in bucket.iter_mut() {
                    let i = *p as u32;
                    let part = key(self.name(i as usize).as_bytes(), at + 4);
                    *p = (part as u64) << 32 | i as u64;
                }
                self.sort_names(bucket, at + 4, parallel && bucket.len() > 32_768);
            }
        };
        if parallel {
            keys.par_sort_unstable_by_key(by_prefix);
            keys.par_chunk_by_mut(same).for_each(refine)
        } else {
            keys.sort_unstable_by_key(by_prefix);
            keys.chunk_by_mut(same).for_each(refine);
        }
    }
}

#[test]
fn packed_order_matches_raw_names_and_exact_sizes() {
    let mut c = Catalog::default();
    c.push(0, b"", 0, 0, true);
    for i in 0..102_411u32 {
        let n = i.wrapping_mul(1_397_379_021);
        let name = match n % 10 {
            0 => vec![0xff, 0xfe, 0xf0, (n % 253 + 1) as u8],
            1 => "écho".as_bytes().to_vec(),
            2 => b"x".to_vec(),
            3 => b"abcd".to_vec(),
            4 => b"abcde".to_vec(),
            5 => format!("many very long and almost the same names {n}.png").into_bytes(),
            _ => format!("duplicate-{:04}.txt", n % 518).into_bytes(),
        };
        let size = match i % 4 {
            0 => n as u64,
            1 => (n % 128) as u64 * 4096,
            2 => u32::MAX as u64,
            _ => u64::MAX - n as u64,
        };
        c.push(0, &name, size, size / 4096, false);
    }
    c.rows[0].extent = c.rows.len() as u32;
    for (sort, disk) in [
        (Sort::Name, false),
        (Sort::Largest, false),
        (Sort::Smallest, true),
    ] {
        let mut expected = (1..c.rows.len() as u32).collect::<Vec<_>>();
        match sort {
            Sort::Name => expected.sort_unstable_by_key(|&i| (c.name(i as usize), i)),
            _ => expected.sort_unstable_by_key(|&i| (c.bytes(i as usize, disk), i)),
        }
        if sort == Sort::Largest {
            expected.reverse()
        }
        for recursive in [false, true] {
            let result = c.query(
                &Query {
                    sort,
                    disk,
                    recursive,
                    ..Default::default()
                },
                || true,
            );
            assert!(result.ids == expected, "{sort:?}, recursive={recursive}");
        }
    }
}
