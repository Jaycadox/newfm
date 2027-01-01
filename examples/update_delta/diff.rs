//! Generate alignment runs for executables with relocated functions. A small
//! sampled index avoids sorting a suffix array of the entire AppImage.
const STEP: usize = 8;
const PROBE: usize = 8;
const SLOTS: usize = 1 << 23;
const EMPTY: u32 = u32::MAX;

fn hash(bytes: &[u8], slots: usize) -> usize {
    let word = u64::from_le_bytes(bytes[..PROBE].try_into().unwrap());
    (word.wrapping_mul(0x9e3779b185ebca87) >> (64 - slots.trailing_zeros())) as usize
}

// Score the surrounding code, including changes to individual operands.
fn score(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take(72).filter(|(x, y)| x == y).count()
}

pub(super) fn encode(old: &[u8], new: &[u8]) -> Vec<u8> {
    let slots = old
        .len()
        .div_ceil(STEP)
        .next_power_of_two()
        .clamp(1024, SLOTS);
    let mut table = vec![[EMPTY; 2]; slots];
    for i in (0..=old.len().saturating_sub(PROBE)).step_by(STEP) {
        if old.len() < PROBE {
            break;
        }
        let slot = &mut table[hash(&old[i..], slots)];
        if slot[0] != EMPTY && old[slot[0] as usize..].starts_with(&old[i..i + PROBE]) {
            continue;
        }
        slot[1] = slot[0];
        slot[0] = i as u32;
    }
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0;
    let mut base = 0;
    while cursor < new.len() {
        let mut matched = false;
        while cursor + 32 <= new.len() && base + 32 <= old.len() {
            let (a, b) = (&old[base..base + 32], &new[cursor..cursor + 32]);
            if a != b && score(a, b) < 16 {
                break;
            }
            matched = true;
            cursor += 32;
            base += 32;
        }
        if matched && runs.is_empty() {
            runs.push((0, 0))
        }
        if cursor == new.len() {
            break;
        }
        let mut best = 0;
        let mut at = cursor;
        let mut source = 0;
        for next in cursor..(cursor + 96).min(new.len().saturating_sub(PROBE - 1)) {
            for hit in table[hash(&new[next..], slots)] {
                let pos = hit as usize;
                if hit == EMPTY || old[pos..pos + PROBE] != new[next..next + PROBE] {
                    continue;
                }
                let s = score(&old[pos..], &new[next..]);
                if s > best {
                    at = next;
                    source = pos;
                    best = s;
                }
            }
            if best >= 56 || best > 32 && next - at > 20 {
                break;
            }
        }
        if best < 12 {
            let step = 64.min(new.len() - cursor);
            if runs.is_empty() {
                runs.push((0, 0))
            }
            cursor += step;
            base = base.saturating_add(step);
            continue;
        }
        // Extend a newly aligned run backwards through the last changed
        // instructions, choosing the best transition from the previous run.
        let prev = runs.last().map(|(p, o)| (*p, *o));
        let lo = prev
            .map(|p| p.0)
            .unwrap_or(0)
            .max(at.saturating_sub(source))
            .max(cursor.saturating_sub(64));
        let mut gain = 0;
        let mut max = 0;
        let mut change = at;
        for i in (lo..at).rev() {
            if new[i] == old[source - (at - i)] {
                gain += 1
            }
            if let Some((p, o)) = prev
                && old.get(o + i - p) == Some(&new[i])
            {
                gain -= 1
            }
            if gain > max {
                max = gain;
                change = i;
            }
        }
        if runs.is_empty() && change > 0 {
            runs.push((0, 0))
        }
        let offset = source - (at - change);
        if runs.last().is_none_or(|(p, o)| *o + change - *p != offset) {
            if runs.last().is_some_and(|p| p.0 == change) {
                runs.pop();
            }
            runs.push((change, offset));
        }
        cursor = at + PROBE;
        base = source + PROBE;
    }
    let mut out = Vec::with_capacity(new.len() + 8 * runs.len());
    for (r, &(pos, offset)) in runs.iter().enumerate() {
        let end = runs.get(r + 1).map_or(new.len(), |p| p.0);
        let len = end - pos;
        let n = len.min(old.len().saturating_sub(offset));
        if n != 0 {
            out.extend_from_slice(&(n as u32).to_le_bytes());
            out.extend_from_slice(&(offset as u32).to_le_bytes());
            out.extend(
                new[pos..pos + n]
                    .iter()
                    .zip(&old[offset..offset + n])
                    .map(|(x, y)| x.wrapping_sub(*y)),
            );
        }
        if len > n {
            out.extend_from_slice(&((len - n) as u32).to_le_bytes());
            out.extend_from_slice(&EMPTY.to_le_bytes());
            out.extend_from_slice(&new[pos + n..end]);
        }
    }
    out
}
