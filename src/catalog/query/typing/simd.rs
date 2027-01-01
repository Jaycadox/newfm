//! Compare up to 64 filename bytes at a time. One mask per query character
//! gives both the earliest subsequence and *all* possible substring starts.
//! Longer names, mixed case queries and Unicode use the portable paths.
#[cfg(test)]
use super::*;
use std::arch::x86_64::*;

// SAFETY: caller has checked AVX2. Array references guarantee that both loads
// stay within the name table, even for the final row and a page boundary.
#[target_feature(enable = "avx2")]
pub(super) unsafe fn packed(bytes: &[u8; 64], len: usize, needle: &[u8]) -> u8 {
    if len < needle.len() {
        return 0;
    }
    let a = unsafe { _mm256_loadu_si256(bytes.as_ptr().cast()) };
    let b = unsafe { _mm256_loadu_si256(bytes.as_ptr().add(32).cast()) };
    let fold = _mm256_set1_epi8(32);
    let al = _mm256_or_si256(a, fold);
    let bl = _mm256_or_si256(b, fold);
    let valid = u64::MAX >> (64 - len);
    let mut contiguous = valid;
    let mut after = valid;
    let mut matched = 0u64;
    let mut prior = 0u8;
    let mut positions = 0u64;
    for (i, &ch) in needle.iter().enumerate() {
        if ch != prior {
            let (x, y) = if ch.is_ascii_lowercase() {
                (al, bl)
            } else {
                (a, b)
            };
            let query = _mm256_set1_epi8(ch as i8);
            let lo = _mm256_movemask_epi8(_mm256_cmpeq_epi8(x, query)) as u32;
            let hi = _mm256_movemask_epi8(_mm256_cmpeq_epi8(y, query)) as u32;
            positions = (lo as u64 | ((hi as u64) << 32)) & valid;
            prior = ch;
        }
        let hit = positions & after;
        if hit == 0 {
            return 0;
        }
        let bit = hit & hit.wrapping_neg();
        matched |= bit;
        after = !(bit | (bit - 1));
        contiguous &= positions >> i;
    }
    let penalty = ((len - needle.len()) / 2).min(23) as u8;
    if contiguous & 1 != 0 {
        return if len == needle.len() {
            255
        } else {
            250 - penalty
        };
    }
    if contiguous != 0 {
        let start = contiguous.trailing_zeros() as usize;
        if !bytes[start - 1].is_ascii_alphanumeric() {
            return 222 - penalty;
        }
        let greedy = matched.trailing_zeros() as usize;
        if start == greedy {
            for i in start..start + needle.len() {
                if !bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_lowercase()
                {
                    return 222 - penalty;
                }
            }
        }
        return 188 - penalty;
    }
    let consecutive = (matched & (matched >> 1)).count_ones() as usize;
    let head = matched.trailing_zeros() as usize;
    let gaps = 64 - matched.leading_zeros() as usize - head - needle.len();
    let mut words = 0;
    while matched != 0 {
        let at = matched.trailing_zeros() as usize;
        if at == 0
            || !bytes[at - 1].is_ascii_alphanumeric()
            || bytes[at].is_ascii_uppercase() && bytes[at - 1].is_ascii_lowercase()
        {
            words += 1;
        }
        matched &= matched - 1;
    }
    let benefit = if head == 0 { 20 } else { 0 } + words.min(4) * 10 + consecutive.min(5) * 6;
    (74 + benefit as u8)
        .saturating_sub(gaps.min(47) as u8 + penalty)
        .max(1)
}

#[test]
fn scores_match_scalar_even_across_avx_lanes() {
    if !is_x86_feature_detected!("avx2") {
        return;
    }
    let mut bytes = [0; 64];
    let mut state = 12u32;
    let alpha = b"_-AbaacBo00Qxx00B.11";
    for j in 0..10000 {
        for item in &mut bytes {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *item = alpha[(state >> 8) as usize % alpha.len()];
        }
        let len = 1 + j % 64;
        for needle in [
            "a", "ab", "abc", "000", "0q", "bax", "a-", "_.", "1.0", "aba", "abab", "bbabb", "-0_",
        ] {
            assert_eq!(
                unsafe { packed(&bytes, len, needle.as_bytes()) },
                score(&bytes[..len], needle.as_bytes()),
                "name {:?} search {needle}",
                OsStr::from_bytes(&bytes[..len])
            );
        }
    }
}
