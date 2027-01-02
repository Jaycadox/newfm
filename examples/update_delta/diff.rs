//! Generate alignment runs for executables with relocated functions. A small
//! sampled index avoids sorting a suffix array of the entire AppImage.
use super::{State, blocks::predict};
use predict::{Field, Function, Image, Plan, Run, number, signed};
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
    let runs = alignment(old, new, &[]);
    for (r, &(pos, offset)) in runs.iter().enumerate() {
        let end = runs.get(r + 1).map_or(new.len(), |p| p.0);
        out.emit(origin + offset, &old[offset..], &new[pos..end])?;
    }
    Ok(())
}

// Every sampled position, grouped by hash and in file order. Builds contain
// many near-identical functions, so the nearest candidate is usually the right
// one, and choosing it keeps the address map in order.
struct Index {
    starts: Vec<u32>,
    places: Vec<u32>,
    slots: usize,
}
impl Index {
    fn new(old: &[u8]) -> Self {
        let slots = old
            .len()
            .div_ceil(STEP)
            .next_power_of_two()
            .clamp(1024, SLOTS);
        let spots = || (0..=old.len() - PROBE).step_by(STEP);
        let mut starts = vec![0u32; slots + 1];
        for i in spots() {
            starts[hash(&old[i..], slots) + 1] += 1;
        }
        for i in 0..slots {
            starts[i + 1] += starts[i];
        }
        let mut next = starts.clone();
        let mut places = vec![0u32; starts[slots] as usize];
        for i in spots() {
            let slot = &mut next[hash(&old[i..], slots)];
            places[*slot as usize] = i as u32;
            *slot += 1;
        }
        Self {
            starts,
            places,
            slots,
        }
    }
    fn near(&self, bytes: &[u8], at: usize) -> impl Iterator<Item = usize> {
        const SIDE: usize = 12;
        let slot = hash(bytes, self.slots);
        let all = &self.places[self.starts[slot] as usize..self.starts[slot + 1] as usize];
        let mid = all.partition_point(|&p| (p as usize) < at);
        all[mid.saturating_sub(SIDE)..(mid + SIDE).min(all.len())]
            .iter()
            .map(|&p| p as usize)
    }
}

fn alignment(old: &[u8], new: &[u8], hints: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let index = Index::new(old);
    let mut hints = hints.iter().copied().peekable();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0;
    let mut base = 0;
    while cursor < new.len() {
        // A known function starts here. Follow it instead of searching.
        while let Some((_, from)) = hints.next_if(|h| h.0 <= cursor) {
            if hints.peek().is_none_or(|h| h.0 > cursor) {
                base = from;
                if runs.last().is_none_or(|(p, o)| o + cursor - p != base) {
                    if runs.last().is_some_and(|p| p.0 == cursor) {
                        runs.pop();
                    }
                    runs.push((cursor, base));
                }
            }
        }
        let stop = hints.peek().map_or(new.len(), |h| h.0.min(new.len()));
        let mut matched = false;
        while cursor < stop && base < old.len() {
            let n = 32.min(stop - cursor).min(old.len() - base);
            if n < 32 && stop == new.len() {
                break;
            }
            let (a, b) = (&old[base..base + n], &new[cursor..cursor + n]);
            if a != b && score(a, b) * 2 < n {
                break;
            }
            matched = true;
            cursor += n;
            base += n;
        }
        if matched && runs.is_empty() {
            runs.push((0, 0))
        }
        if cursor == new.len() {
            break;
        }
        if cursor == stop {
            continue;
        }
        let mut best = 0;
        let mut at = cursor;
        let mut source = 0usize;
        for next in cursor
            ..(cursor + 96)
                .min(stop)
                .min(new.len().saturating_sub(PROBE - 1))
        {
            let expected = base + (next - cursor);
            for pos in index.near(&new[next..], expected) {
                if old[pos..pos + PROBE] != new[next..next + PROBE] {
                    continue;
                }
                let s = score(&old[pos..], &new[next..]);
                let far = pos.abs_diff(expected);
                if s > best || s == best && far < source.abs_diff(base + (at - cursor)) {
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
            let step = 64.min(stop - cursor);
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
        // Never skip over the start of the next known function.
        let step = PROBE.min(stop - at);
        cursor = at + step;
        base = source + step;
    }
    runs
}

struct Calls<'a> {
    old: (&'a [u8], &'a Image, &'a [Field]),
    new: (&'a [u8], &'a Image, &'a [Field]),
}
type Votes = std::collections::HashMap<(usize, usize), u32>;

fn join(mut a: [Votes; 2], b: [Votes; 2]) -> [Votes; 2] {
    for (a, b) in a.iter_mut().zip(b) {
        for (pair, n) in b {
            *a.entry(pair).or_default() += n;
        }
    }
    a
}

impl Calls<'_> {
    /// Two copies of the same code refer to the same things in the same
    /// order. Returns what those references say about functions, then about
    /// everything else.
    fn compare(
        &self,
        old: &[Function],
        new: &[Function],
        to: &[Option<usize>],
        same: impl Fn(usize, usize) -> bool + Sync,
    ) -> [Votes; 2] {
        use rayon::prelude::*;
        let inside = |fields: &[Field], f: &Function| {
            let a = fields.partition_point(|x| x.at() < f.at);
            a..a + fields[a..].partition_point(|x| x.at() + x.len() <= f.at + f.len)
        };
        to.par_iter()
            .enumerate()
            .filter_map(|(j, i)| Some((j, (*i)?)))
            .filter(|&(j, i)| same(i, j))
            .fold(Default::default, |mut votes: [Votes; 2], (j, i)| {
                let (x, y) = (self.old.2, self.new.2);
                let (a, b) = (inside(x, &old[i]), inside(y, &new[j]));
                if a.len() != b.len() {
                    return votes;
                }
                for (f, g) in x[a].iter().zip(&y[b]) {
                    let at =
                        |s: &(&[u8], &Image, &[Field]), f: &Field| s.1.offset(f.target(s.1, s.0)?);
                    let (Some(f), Some(g)) = (at(&self.old, f), at(&self.new, g)) else {
                        continue;
                    };
                    match (
                        old.binary_search_by_key(&f, |x| x.at),
                        new.binary_search_by_key(&g, |x| x.at),
                    ) {
                        (Ok(f), Ok(g)) => *votes[0].entry((f, g)).or_default() += 1,
                        (Err(_), Err(_)) => *votes[1].entry((f, g)).or_default() += 1,
                        _ => {}
                    }
                }
                votes
            })
            .reduce(Default::default, join)
    }
}

// The strongest claims first, each side used once.
fn settle(votes: Votes) -> Vec<(usize, usize)> {
    use std::collections::HashSet;
    let mut all: Vec<_> = votes.into_iter().collect();
    all.sort_unstable_by_key(|&((i, j), n)| (std::cmp::Reverse(n), j, i));
    let (mut a, mut b) = (HashSet::new(), HashSet::new());
    all.retain(|((i, j), _)| {
        let free = !a.contains(i) && !b.contains(j);
        if free {
            a.insert(*i);
            b.insert(*j);
        }
        free
    });
    all.into_iter().map(|(pair, _)| pair).collect()
}

/// Which old function each new one came from, and the same for the constants
/// they use. Identical copies are told apart by their callers and their order.
struct Matches {
    to: Vec<Option<usize>>,
    from: Vec<Option<usize>>,
}
impl Matches {
    fn set(&mut self, i: usize, j: usize) {
        if let Some(other) = self.from[i].replace(j) {
            self.to[other] = None;
        }
        if let Some(other) = self.to[j].replace(i)
            && other != i
        {
            self.from[other] = None;
        }
    }
    fn open(&self, i: usize, j: usize) -> bool {
        self.from[i].is_none() && self.to[j].is_none()
    }
    // Grow along both lists from what is certain so far.
    fn extend(&mut self, alike: impl Fn(usize, usize) -> bool) {
        for j in 1..self.to.len() {
            if let Some(i) = self.to[j - 1]
                && i + 1 < self.from.len()
                && self.open(i + 1, j)
                && alike(i + 1, j)
            {
                self.set(i + 1, j);
            }
        }
        for j in (1..self.to.len()).rev() {
            if let Some(i) = self.to[j].and_then(|i| i.checked_sub(1))
                && self.open(i, j - 1)
                && alike(i, j - 1)
            {
                self.set(i, j - 1);
            }
        }
    }
}

fn same_functions(
    before: [&[u8]; 2],
    after: [&[u8]; 2],
    old: &[Function],
    new: &[Function],
    calls: &Calls,
) -> (Vec<Option<usize>>, Vec<(usize, usize)>) {
    use std::collections::HashMap;
    let digest = |bytes: &[u8], f: &Function| {
        let mut h = f.len as u64;
        for w in bytes[f.at..f.at + f.len].chunks(8) {
            let mut word = [0; 8];
            word[..w.len()].copy_from_slice(w);
            h = (h ^ u64::from_le_bytes(word))
                .wrapping_mul(0x9e3779b185ebca87)
                .rotate_left(27);
        }
        h
    };
    let keys = |bytes: [&[u8]; 2], f: &[Function]| {
        bytes.map(|bytes| f.iter().map(|f| digest(bytes, f)).collect::<Vec<_>>())
    };
    let (a, b) = (keys(before, old), keys(after, new));
    let mut found = Matches {
        to: vec![None; new.len()],
        from: vec![None; old.len()],
    };
    let similar = |i: usize, j: usize| {
        let (x, y) = (&old[i], &new[j]);
        let n = x.len.min(y.len).min(72);
        a[1][i] == b[1][j]
            || x.len.abs_diff(y.len) * 3 <= x.len.max(y.len)
                && score(&before[1][x.at..][..n], &after[1][y.at..][..n]) * 2 >= n
    };
    let same = |i: usize, j: usize| a[1][i] == b[1][j];
    let follow = |found: &mut Matches| {
        for _ in 0..8 {
            let [votes, _] = calls.compare(old, new, &found.to, same);
            let mut changed = 0;
            for (i, j) in settle(votes) {
                if found.to[j] != Some(i) && similar(i, j) {
                    found.set(i, j);
                    changed += 1;
                }
            }
            if changed * 2000 < new.len() {
                break;
            }
        }
    };
    for level in 0..2 {
        let mut groups = HashMap::<u64, [Vec<usize>; 2]>::new();
        for (i, k) in a[level].iter().enumerate() {
            if found.from[i].is_none() {
                groups.entry(*k).or_default()[0].push(i);
            }
        }
        for (j, k) in b[level].iter().enumerate() {
            if found.to[j].is_none() {
                groups.entry(*k).or_default()[1].push(j);
            }
        }
        for [x, y] in groups.values() {
            if let ([i], [j]) = (&x[..], &y[..]) {
                found.set(*i, *j);
            }
        }
        let alike = |i: usize, j: usize| a[level][i] == b[level][j];
        found.extend(alike);
        follow(&mut found);
        for [mut x, mut y] in groups.into_values() {
            x.retain(|&i| found.from[i].is_none());
            y.retain(|&j| found.to[j].is_none());
            for (i, j) in x.into_iter().zip(y) {
                found.set(i, j);
            }
        }
        found.extend(alike);
    }
    found.extend(similar);
    follow(&mut found);
    let [_, data] = calls.compare(old, new, &found.to, same);
    let data = settle(data).into_iter().map(|(f, g)| (g, f)).collect();
    (found.to, data)
}

fn images(bytes: &[u8]) -> Vec<Image> {
    let mut out: Vec<Image> = Vec::new();
    for at in memchr::memmem::find_iter(bytes, b"\x7fELF\x02\x01\x01") {
        if out.last().is_none_or(|last| at >= last.end)
            && let Some(image) = Image::parse(bytes, at)
        {
            out.push(image);
        }
    }
    out
}

// Replace every reference with a summary of what it points at. Two calls to
// the same function then look alike however far either of them has moved.
fn neutral(bytes: &[u8], images: &[Image]) -> ([Vec<u8>; 2], Vec<Vec<Field>>) {
    let mut plain = bytes.to_vec();
    let all: Vec<_> = images
        .iter()
        .map(|i| (i, predict::fields(bytes, i)))
        .collect();
    for f in all.iter().flat_map(|(_, f)| f) {
        plain[f.at()..f.at() + f.len()].fill(0);
    }
    let mut out = plain.clone();
    for (image, fields) in &all {
        for f in fields {
            let word = f
                .target(image, bytes)
                .and_then(|t| image.offset(t))
                .and_then(|at| plain.get(at..at + 24))
                .map_or(0, |b| {
                    b.chunks_exact(8).fold(1u64, |h, w| {
                        (h ^ u64::from_le_bytes(w.try_into().unwrap()))
                            .wrapping_mul(0x9e3779b185ebca87)
                            .rotate_left(29)
                    })
                });
            out[f.at()..f.at() + f.len()].copy_from_slice(&word.to_le_bytes()[..f.len()]);
        }
    }
    ([out, plain], all.into_iter().map(|a| a.1).collect())
}

fn section(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    use liblzma::stream::{Check, Filters, LzmaOptions, Stream};
    let mut packed = Vec::new();
    if !bytes.is_empty() {
        let mut options = LzmaOptions::new_preset(9 | 1 << 31)?;
        options.dict_size((bytes.len() as u32).max(4096).next_power_of_two());
        let mut filters = Filters::new();
        filters.lzma2(&options);
        let stream = Stream::new_stream_encoder(&filters, Check::None)?;
        let mut xz = liblzma::write::XzEncoder::new_stream(&mut packed, stream);
        xz.write_all(bytes)?;
        xz.finish()?;
    }
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(&(packed.len() as u32).to_le_bytes())?;
    out.write_all(&packed)
}

// Cells that barely resemble their source are cheaper to send whole.
const CELL: usize = 16;

fn carried(runs: &[Run], predicted: &[u8], new: &[u8]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut push = |to: usize, len: usize, from: Option<usize>| {
        if let Some(last) = out.last_mut()
            && match (last.from, from) {
                (None, None) => true,
                (Some(a), Some(b)) => a + last.len == b,
                _ => false,
            }
        {
            last.len += len;
        } else if len != 0 {
            out.push(Run { to, len, from });
        }
    };
    for run in runs {
        let Some(from) = run.from else {
            push(run.to, run.len, None);
            continue;
        };
        let differs = |at: usize| {
            let n = CELL.min(run.len - at);
            let (a, b) = (&predicted[run.to + at..][..n], &new[run.to + at..][..n]);
            a.iter().zip(b).filter(|(x, y)| x != y).count() * 2 > n
        };
        let cells: Vec<bool> = (0..run.len).step_by(CELL).map(differs).collect();
        for (i, &bad) in cells.iter().enumerate() {
            let at = i * CELL;
            let near = |j: Option<usize>| j.and_then(|j| cells.get(j)).copied().unwrap_or(false);
            let whole = bad && (near(i.checked_sub(1)) || near(Some(i + 1)) || run.len < 2 * CELL);
            push(
                run.to + at,
                CELL.min(run.len - at),
                (!whole).then_some(from + at),
            );
        }
    }
    out
}

/// The same alignment, with moved addresses worked out by both sides.
pub(super) fn encode_predicted(
    old: &State,
    new: &State,
    writer: &mut impl Write,
) -> anyhow::Result<()> {
    let (before, after) = (old.bytes(), new.bytes());
    let split = |s: &State| {
        let at = s.layout.offset;
        [0, at, at + s.layout.plain, s.bytes().len()]
    };
    let (a, b) = (split(old), split(new));
    let (x, y) = (images(&before[..a[2]]), images(&after[..b[2]]));
    let pairs: Vec<_> = if x.len() == y.len() {
        x.into_iter()
            .zip(y)
            .filter(|(x, y)| before[x.start..x.end] != after[y.start..y.end])
            .collect()
    } else {
        vec![]
    };
    let (x, y): (Vec<_>, Vec<_>) = pairs.iter().cloned().unzip();
    let (([plain, bare], left), ([target, bare_target], right)) =
        rayon::join(|| neutral(before, &x), || neutral(after, &y));
    let mut hints = Vec::new();
    for (i, (x, y)) in pairs.iter().enumerate() {
        let (f, g) = (predict::functions(before, x), predict::functions(after, y));
        let calls = Calls {
            old: (before, x, &left[i]),
            new: (after, y, &right[i]),
        };
        let (to, data) = same_functions([&plain, &bare], [&target, &bare_target], &f, &g, &calls);
        hints.extend(data);
        for (g, f) in g.iter().zip(to).filter_map(|(g, i)| Some((g, f[i?]))) {
            hints.extend([(g.at, f.at), (g.slot, f.slot), (g.record, f.record)]);
            hints.extend(g.extra.zip(f.extra));
        }
    }
    hints.sort_unstable();
    let mut runs = Vec::new();
    for i in 0..3 {
        let (from, to) = (&plain[a[i]..a[i + 1]], &target[b[i]..b[i + 1]]);
        if to.is_empty() {
            continue;
        }
        let found = if from.len() < 4 * PROBE || to.len() < 4 * PROBE || from == to {
            vec![(0, 0)]
        } else if i != 1
            && from.len().min(to.len()) > 1 << 20
            && !aligned(from, to)
            && (1..=12).all(|k| {
                let start = k * to.len() / 13;
                memchr::memmem::find(from, &to[start..start + 24]).is_none()
            })
        {
            runs.push(Run {
                to: b[i],
                len: to.len(),
                from: None,
            });
            continue;
        } else {
            let hints: Vec<_> = hints
                .iter()
                .filter(|h| (b[i]..b[i + 1]).contains(&h.0) && (a[i]..a[i + 1]).contains(&h.1))
                .map(|h| (h.0 - b[i], h.1 - a[i]))
                .collect();
            alignment(from, to, &hints)
        };
        for (r, &(pos, offset)) in found.iter().enumerate() {
            let len = found.get(r + 1).map_or(to.len(), |p| p.0) - pos;
            let copy = len.min(from.len().saturating_sub(offset));
            if copy != 0 {
                runs.push(Run {
                    to: b[i] + pos,
                    len: copy,
                    from: Some(a[i] + offset),
                });
            }
            if copy < len {
                runs.push(Run {
                    to: b[i] + pos + copy,
                    len: len - copy,
                    from: None,
                });
            }
        }
    }
    let literals = |runs: &[Run]| -> Vec<u8> {
        runs.iter()
            .filter(|r| r.from.is_none())
            .flat_map(|r| &after[r.to..r.to + r.len])
            .copied()
            .collect()
    };
    let mut guess = vec![0; after.len()];
    let build = |runs: &[Run], guess: &mut [u8]| -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
        let data = literals(runs);
        let mut plan = Plan::new(
            before,
            pairs.clone(),
            runs.iter().map(copy).collect(),
            data.clone(),
            after.len(),
        )?;
        let exact = destinations(&plan, pairs.len(), before, after);
        let mut list = Vec::new();
        plan.write_exact(&mut list, &exact);
        plan.correct(exact);
        plan.fill(before, 0, guess)?;
        Ok((data, list))
    };
    for _ in 0..2 {
        build(&runs, &mut guess)?;
        runs = carried(&runs, &guess, after);
    }
    let (data, exact) = build(&runs, &mut guess)?;

    let mut control = Vec::new();
    number(&mut control, pairs.len());
    for (x, y) in &pairs {
        number(&mut control, x.start);
        y.write(&mut control);
    }
    let mut at = 0i64;
    for run in &runs {
        number(&mut control, run.len << 1 | usize::from(run.from.is_some()));
        if let Some(from) = run.from {
            signed(&mut control, from as i64 - at);
            at = (from + run.len) as i64;
        }
    }
    let (mut marks, mut values) = (Vec::new(), Vec::new());
    let (mut last, mut i) = (0, 0);
    while i < after.len() {
        if guess[i] == after[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < after.len() && guess[i] != after[i] {
            i += 1;
        }
        number(&mut marks, start - last);
        number(&mut marks, i - start);
        values.extend(&after[start..i]);
        last = i;
    }
    if std::env::var_os("NEWFM_DELTA_STATS").is_some() {
        stats(
            &pairs,
            &runs,
            &guess,
            after,
            [&control, &marks, &values, &data, &exact],
        )?;
    }
    for bytes in [&control, &marks, &values, &data, &exact] {
        section(writer, bytes)?;
    }
    Ok(())
}

// One correction can repair every reference to the same place.
fn destinations(plan: &Plan, count: usize, before: &[u8], after: &[u8]) -> Vec<Vec<(u32, u32)>> {
    use rayon::prelude::*;
    let mut moves = plan.moves(before, after);
    moves.par_sort_unstable();
    let mut out = vec![Vec::new(); count];
    for same in moves.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
        let (pair, from, _) = same[0];
        let best = same
            .chunk_by(|a, b| a.2 == b.2)
            .max_by_key(|votes| votes.len())
            .unwrap();
        let now = plan.nearby(pair as usize, from);
        let kept = same.iter().filter(|m| m.2 == now).count();
        if best[0].2 != now && best.len() > kept + 1 {
            out[pair as usize].push((from, best[0].2));
        }
    }
    out
}

fn copy(run: &Run) -> Run {
    Run { ..*run }
}

fn stats(
    pairs: &[(Image, Image)],
    runs: &[Run],
    guess: &[u8],
    after: &[u8],
    streams: [&[u8]; 5],
) -> io::Result<()> {
    for (name, bytes) in ["control", "marks", "values", "literals", "destinations"]
        .iter()
        .zip(streams)
    {
        let mut out = Vec::new();
        section(&mut out, bytes)?;
        eprintln!("{name}: {} -> {}", bytes.len(), out.len());
    }
    eprintln!("{} runs, {} images", runs.len(), pairs.len());
    for (_, image) in pairs {
        for (name, range) in image.sections(after) {
            let wrong = range.clone().filter(|&i| guess[i] != after[i]).count();
            let whole: usize = runs
                .iter()
                .filter(|r| r.from.is_none())
                .map(|r| {
                    (r.to + r.len)
                        .min(range.end)
                        .saturating_sub(r.to.max(range.start))
                })
                .sum();
            if wrong + whole > 2000 {
                eprintln!(
                    "  {name:20} {:9} bytes, {wrong} corrected, {whole} literal",
                    range.len()
                );
            }
        }
    }
    Ok(())
}
