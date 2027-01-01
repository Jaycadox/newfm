//! Generate alignment runs for executables with relocated functions. A small
//! sampled index avoids sorting a suffix array of the entire AppImage.
use super::State;
use std::io::{self, BufWriter, Write};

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

// A regularly aligned probe would match every page header even when the
// contents of the pages have moved. Vary the offset within each page.
// Sampling chooses an encoding only. It never skips writing a changed byte.
fn aligned(a: &[u8], b: &[u8]) -> bool {
    const PAGE: usize = 8192;
    const SAMPLE: usize = 64;
    let pages = a.len().min(b.len()) / PAGE;
    if pages < 8 {
        return false;
    }
    let budget = pages / 100;
    (0..pages)
        .filter(|&i| {
            let at = i * PAGE + i * 5003 % (PAGE - SAMPLE + 1);
            a[at..at + SAMPLE] != b[at..at + SAMPLE]
        })
        .take(budget + 1)
        .count()
        <= budget
}

pub(super) fn encode(old: &State, new: &State, writer: impl Write) -> io::Result<()> {
    // SquashFS gives us exact boundaries. Its unchanged libraries may
    // shift by megabytes when the program grows. No need to discover
    // those offsets again, or to index compressed media as machine code.
    let split = |s: &State| {
        let at = s.layout.offset;
        [0, at, at + s.layout.plain, s.bytes().len()]
    };
    let (a, b) = (split(old), split(new));
    let mut out = Runs {
        output: BufWriter::with_capacity(128 << 10, writer),
        buffer: vec![0; 128 << 10],
    };
    for i in 0..3 {
        let before = &old.bytes()[a[i]..a[i + 1]];
        let after = &new.bytes()[b[i]..b[i + 1]];
        if after.is_empty() {
            continue;
        }
        let n = before.len().min(after.len());
        if n < PROBE || aligned(before, after) {
            out.emit(a[i], before, after)?;
        } else if i != 1
            && n > 1 << 20
            && (1..=12).all(|k| {
                let start = k * after.len() / 13;
                memchr::memmem::find(before, &after[start..start + 24]).is_none()
            })
        {
            // A change in the bundle compressor can replace all of the
            // already-compressed payload. Searching noise only makes it larger.
            out.emit(a[i], &[], after)?;
        } else {
            align(&mut out, a[i], before, after)?;
        }
    }
    // Drain the staging buffer without forcing a partial block in zstd.
    out.output.into_inner().map_err(|err| err.into_error())?;
    Ok(())
}

// Stream runs into zstd. A single unchanged extent may span almost the
// entire bundle, so keep only a small scratch block for the differences.
struct Runs<W: Write> {
    output: BufWriter<W>,
    buffer: Vec<u8>,
}

impl<W: Write> Runs<W> {
    fn emit(&mut self, offset: usize, old: &[u8], new: &[u8]) -> io::Result<()> {
        let n = old.len().min(new.len());
        if n != 0 {
            self.output.write_all(&(n as u32).to_le_bytes())?;
            self.output.write_all(&(offset as u32).to_le_bytes())?;
            let size = self.buffer.len();
            for (a, b) in old[..n].chunks(size).zip(new[..n].chunks(size)) {
                let diff = &mut self.buffer[..a.len()];
                for ((byte, &x), &y) in diff.iter_mut().zip(a).zip(b) {
                    *byte = y.wrapping_sub(x);
                }
                self.output.write_all(diff)?;
            }
        }
        if n < new.len() {
            self.output
                .write_all(&((new.len() - n) as u32).to_le_bytes())?;
            self.output.write_all(&EMPTY.to_le_bytes())?;
            self.output.write_all(&new[n..])?;
        }
        Ok(())
    }
}

fn align(out: &mut Runs<impl Write>, origin: usize, old: &[u8], new: &[u8]) -> io::Result<()> {
    let slots = old
        .len()
        .div_ceil(STEP)
        .next_power_of_two()
        .clamp(1024, SLOTS);
    let mut table = vec![[EMPTY; 2]; slots];
    for i in (0..=old.len() - PROBE).step_by(STEP) {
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
    for (r, &(pos, offset)) in runs.iter().enumerate() {
        let end = runs.get(r + 1).map_or(new.len(), |p| p.0);
        out.emit(origin + offset, &old[offset..], &new[pos..end])?;
    }
    Ok(())
}
