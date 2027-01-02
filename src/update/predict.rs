//! Patches for x86-64 ELF images that have moved.
//!
//! Most bytes that differ between two builds aren't edits. One function grows,
//! and every call, pointer and unwind entry that crosses it changes. The
//! alignment between the builds already says where each old address went, so
//! both sides can work out those fields and the patch only carries the rest.
//! A wrong prediction costs a few bytes and is corrected like any other edit.
//! The caller checks the digest of the result. Items marked as dead code are
//! for the release packer, which shares this file.
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use std::io::Read;

pub const MAGIC: &[u8] = b"NFMupd2\0";
const MAX_RUNS: usize = 1 << 21;
const SCAN: usize = 1 << 20;
const PIECE: usize = 256 << 10;

#[derive(Clone, Copy, Debug)]
struct Segment {
    at: u32,
    addr: u32,
    file: u32,
    mem: u32,
    code: bool,
}

/// One ELF file inside the plain bytes.
#[derive(Clone, Debug, Default)]
pub struct Image {
    pub start: usize,
    pub end: usize,
    segments: Vec<Segment>,
    unwind: u32,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

impl Image {
    pub fn parse(bytes: &[u8], start: usize) -> Option<Self> {
        let b = bytes.get(start..)?;
        if !b.starts_with(b"\x7fELF\x02\x01\x01") || u16_at(b, 18)? != 62 || u64_at(b, 32)? != 64 {
            return None;
        }
        let count = usize::from(u16_at(b, 56)?);
        if u16_at(b, 54)? != 56 || !(1..=32).contains(&count) {
            return None;
        }
        let mut image = Self {
            start,
            ..Self::default()
        };
        for h in 0..count {
            let h = b.get(64 + h * 56..120 + h * 56)?;
            let word = |at| u32::try_from(u64_at(h, at)?).ok();
            match u32_at(h, 0)? {
                1 => image.segments.push(Segment {
                    at: word(8)?,
                    addr: word(16)?,
                    file: word(32)?,
                    mem: word(40)?,
                    code: u32_at(h, 4)? & 1 != 0,
                }),
                0x6474e550 => image.unwind = word(16)?,
                _ => {}
            }
        }
        let size = image
            .segments
            .iter()
            .map(|s| u64::from(s.at) + u64::from(s.file))
            .max()?;
        image.end = start.checked_add(size as usize)?;
        (image.valid() && image.end <= bytes.len()).then_some(image)
    }
    fn valid(&self) -> bool {
        self.segments.iter().all(|s| {
            s.file <= s.mem
                && s.addr.checked_add(s.mem).is_some()
                && s.at.checked_add(s.file).is_some()
        }) && self
            .segments
            .windows(2)
            .all(|w| w[0].addr + w[0].mem <= w[1].addr)
    }
    fn limit(&self) -> u32 {
        self.segments.last().map_or(0, |s| s.addr + s.mem)
    }
    /// The address a byte of the file is loaded at.
    fn address(&self, at: usize) -> Option<u32> {
        let at = u32::try_from(at.checked_sub(self.start)?).ok()?;
        self.segments
            .iter()
            .find(|s| at >= s.at && at - s.at < s.file)
            .map(|s| s.addr + (at - s.at))
    }
    pub fn offset(&self, addr: u32) -> Option<usize> {
        self.segments
            .iter()
            .find(|s| addr >= s.addr && addr - s.addr < s.file)
            .map(|s| self.start + (s.at + (addr - s.addr)) as usize)
    }
    #[allow(dead_code)]
    pub fn write(&self, out: &mut Vec<u8>) {
        number(out, self.start);
        number(out, self.unwind as usize);
        number(out, self.segments.len());
        for s in &self.segments {
            for n in [s.at, s.addr, s.file, s.mem, s.code.into()] {
                number(out, n as usize);
            }
        }
    }
    /// Named sections, to show where a patch spends its bytes.
    #[allow(dead_code)]
    pub fn sections(&self, bytes: &[u8]) -> Vec<(String, std::ops::Range<usize>)> {
        let read = || {
            let b = &bytes[self.start..];
            let table = u64_at(b, 40)? as usize;
            let count = usize::from(u16_at(b, 60)?);
            let names = u64_at(b, table + usize::from(u16_at(b, 62)?) * 64 + 24)? as usize;
            (0..count)
                .map(|i| {
                    let at = table + i * 64;
                    let name = &b.get(names + u32_at(b, at)? as usize..)?;
                    let name = &name[..name.iter().position(|&c| c == 0)?];
                    let kind = u32_at(b, at + 4)?;
                    let start = self.start + u64_at(b, at + 24)? as usize;
                    let size = if kind == 8 {
                        0
                    } else {
                        u64_at(b, at + 32)? as usize
                    };
                    Some((String::from_utf8_lossy(name).into(), start..start + size))
                })
                .collect::<Option<Vec<_>>>()
        };
        read().unwrap_or_default()
    }
    fn read(input: &mut Cursor) -> Result<Self> {
        let mut image = Self {
            start: input.number()?,
            unwind: input.short()?,
            ..Self::default()
        };
        let count = input.number()?;
        ensure!((1..=32).contains(&count), "Invalid update image");
        for _ in 0..count {
            image.segments.push(Segment {
                at: input.short()?,
                addr: input.short()?,
                file: input.short()?,
                mem: input.short()?,
                code: input.number()? != 0,
            });
        }
        ensure!(image.valid(), "Invalid update image");
        Ok(image)
    }
}

// How a field refers to another address in the same image.
const CALL: u32 = 0; // i32 from the end of the field
const POINTER: u32 = 1; // u64
const NEAR: u32 = 2; // i32 from the field itself
const BACK: u32 = 3; // distance back from the field
const TABLE: u32 = 4; // i32 from .eh_frame_hdr

#[derive(Clone, Copy)]
pub struct Field(u32);
impl Field {
    fn new(at: usize, kind: u32) -> Self {
        Self((at as u32) << 3 | kind)
    }
    #[allow(dead_code)]
    fn moved(self, at: usize) -> Self {
        Self::new(at, self.kind())
    }
    pub fn at(self) -> usize {
        (self.0 >> 3) as usize
    }
    pub fn kind(self) -> u32 {
        self.0 & 7
    }
    pub fn len(self) -> usize {
        if self.kind() == POINTER { 8 } else { 4 }
    }
    pub fn target(self, image: &Image, bytes: &[u8]) -> Option<u32> {
        let at = self.at();
        if self.kind() == POINTER {
            return u64_at(bytes, at)?.try_into().ok();
        }
        let v = i64::from(u32_at(bytes, at)? as i32);
        let here = i64::from(image.address(at)?);
        u32::try_from(match self.kind() {
            CALL => here + 4 + v,
            NEAR => here + v,
            BACK => here - v,
            _ => i64::from(image.unwind) + v,
        })
        .ok()
    }
    fn encode(self, image: &Image, here: u32, target: u32) -> [u8; 8] {
        let (here, target) = (i64::from(here), i64::from(target));
        let value = match self.kind() {
            POINTER => return (target as u64).to_le_bytes(),
            CALL => target - here - 4,
            NEAR => target - here,
            BACK => here - target,
            _ => target - i64::from(image.unwind),
        };
        let mut out = [0; 8];
        out[..4].copy_from_slice(&(value as i32).to_le_bytes());
        out
    }
}

/// Every field in an image that looks like a reference, in file order. This
/// only has to be the same on both sides, not a faithful disassembly.
pub fn fields(bytes: &[u8], image: &Image) -> Vec<Field> {
    let limit = image.limit();
    let mut jobs = Vec::new();
    for s in &image.segments {
        let start = image.start + s.at as usize;
        let end = start + s.file as usize;
        jobs.extend(
            (start..end)
                .step_by(SCAN)
                .map(|at| (s, at, end.min(at + SCAN), end)),
        );
    }
    let unwind = unwind(bytes, image);
    let skip = unwind.as_ref().map_or(0..0, |u| u.1.clone());
    let mut all: Vec<Field> = jobs
        .into_par_iter()
        .flat_map_iter(|(s, start, stop, end)| {
            let base = image.start + s.at as usize;
            let mut out = Vec::new();
            if s.code {
                let (low, high) = (i64::from(s.addr), i64::from(s.addr + s.file));
                let mut i = start;
                while i < stop && i + 6 <= end {
                    let b = bytes[i];
                    let (at, code) = match b {
                        0xe8 | 0xe9 => (i + 1, true),
                        0x0f if bytes[i + 1] & 0xf0 == 0x80 => (i + 2, true),
                        _ if b & 0xc7 == 5 => (i + 1, false),
                        _ => {
                            i += 1;
                            continue;
                        }
                    };
                    let v = i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                    let target = low + (at + 4 - base) as i64 + i64::from(v);
                    if code && (low..high).contains(&target)
                        || !code && v != 0 && (0x200..i64::from(limit)).contains(&target)
                    {
                        out.push(Field::new(at, CALL));
                        i = at + 4;
                    } else {
                        i += 1;
                    }
                }
            } else {
                let lead = (s.addr as usize + (start - base)).wrapping_neg() % 8;
                let mut i = start + lead;
                while i < stop && i + 8 <= end {
                    if !skip.contains(&i) {
                        let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                        if (0x200..u64::from(limit)).contains(&v) {
                            out.push(Field::new(i, POINTER));
                        }
                    }
                    i += 8;
                }
            }
            out
        })
        .collect();
    // A field found at the end of one chunk can reach into the next.
    let mut end = 0;
    all.retain(|f| {
        let keep = f.at() >= end;
        if keep {
            end = f.at() + f.len();
        }
        keep
    });
    if let Some((more, _)) = unwind {
        all.extend(more);
        all.par_sort_unstable_by_key(|f| f.0);
    }
    all
}

/// The sorted unwind table, and the records it indexes.
fn unwind(bytes: &[u8], image: &Image) -> Option<(Vec<Field>, std::ops::Range<usize>)> {
    let head = image.offset(image.unwind).filter(|_| image.unwind != 0)?;
    if bytes.get(head..head + 4)? != [1, 0x1b, 3, 0x3b] {
        return None;
    }
    let segment = image
        .segments
        .iter()
        .find(|s| image.unwind >= s.addr && image.unwind - s.addr < s.file)?;
    let end = image.start + (segment.at + segment.file) as usize;
    let records = i64::from(image.unwind) + 4 + i64::from(u32_at(bytes, head + 4)? as i32);
    let mut at = image.offset(u32::try_from(records).ok()?)?;
    let count = u32_at(bytes, head + 8)? as usize;
    let table = head + 12;
    if count > 1 << 22 || table + count * 8 > end || at < table + count * 8 {
        return None;
    }
    let mut out = vec![Field::new(head + 4, NEAR)];
    out.extend((0..count * 2).map(|i| Field::new(table + i * 4, TABLE)));
    // FDEs follow the CIE they use. Only note whether that has an LSDA.
    let mut last = (usize::MAX, false);
    while at + 24 <= end {
        let size = u32_at(bytes, at)? as usize;
        if size < 12 || size > 1 << 20 || at + 4 + size > end {
            break;
        }
        let back = u32_at(bytes, at + 4)? as usize;
        if back != 0 {
            let cie = (at + 4).checked_sub(back)?;
            if last.0 != cie {
                last = (cie, bytes.get(cie + 9..cie + 13) == Some(b"zPLR"));
            }
            out.push(Field::new(at + 4, BACK));
            out.push(Field::new(at + 8, NEAR));
            if last.1 && size >= 21 && bytes[at + 16] >= 4 && u32_at(bytes, at + 17)? != 0 {
                out.push(Field::new(at + 17, NEAR));
            }
        }
        at += 4 + size;
    }
    Some((out, head..at))
}

/// A function as its unwind record describes it. Offsets are into the file.
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct Function {
    pub at: usize,
    pub len: usize,
    pub slot: usize,
    pub record: usize,
    pub size: usize,
    pub extra: Option<usize>,
}
#[allow(dead_code)]
pub fn functions(bytes: &[u8], image: &Image) -> Vec<Function> {
    let Some((_, range)) = unwind(bytes, image) else {
        return vec![];
    };
    let table = range.start + 12;
    let count = u32_at(bytes, range.start + 8).unwrap_or(0) as usize;
    let target = |at: usize, kind| image.offset(Field::new(at, kind).target(image, bytes)?);
    (0..count)
        .filter_map(|i| {
            let slot = table + i * 8;
            let (at, record) = (target(slot, TABLE)?, target(slot + 4, TABLE)?);
            let len = u32_at(bytes, record + 12)? as usize;
            let size = u32_at(bytes, record)? as usize + 4;
            let cie = (record + 4).checked_sub(u32_at(bytes, record + 4)? as usize)?;
            let extra = (bytes.get(cie + 9..cie + 13)? == b"zPLR"
                && u32_at(bytes, record + 17)? != 0)
                .then(|| target(record + 17, NEAR))
                .flatten();
            (at + len <= bytes.len()).then_some(Function {
                at,
                len,
                slot,
                record,
                size,
                extra,
            })
        })
        .collect()
}

pub struct Run {
    pub to: usize,
    pub len: usize,
    /// None for bytes carried in the patch.
    pub from: Option<usize>,
}

/// Where each part of an old image was loaded, and where it is now.
struct Map {
    parts: Vec<[u32; 3]>,
    index: Vec<u32>,
    // Destinations the alignment can't know, such as an import slot that
    // holds nothing until the program is loaded.
    exact: Vec<(u32, u32)>,
    marked: Vec<u64>,
}
const BLOCK: u32 = 5;
const BUCKET: u32 = 9;
impl Map {
    fn new(runs: &[Run], old: &Image, new: &Image, old_end: usize, new_end: usize) -> Self {
        let mut parts = Vec::new();
        for run in runs {
            let Some(from) = run.from else { continue };
            // A run can cross segments, which move independently.
            for a in &old.segments {
                for b in &new.segments {
                    let (sa, sb) = (old.start + a.at as usize, new.start + b.at as usize);
                    let shift = run.to as i64 - from as i64;
                    let low = (from.max(sa) as i64).max(run.to.max(sb) as i64 - shift);
                    let high = ((from + run.len).min(sa + a.file as usize).min(old_end) as i64)
                        .min(
                            (run.to + run.len).min(sb + b.file as usize).min(new_end) as i64
                                - shift,
                        );
                    if high > low {
                        parts.push([
                            a.addr + (low as usize - sa) as u32,
                            (high - low) as u32,
                            b.addr + ((low + shift) as usize - sb) as u32,
                        ]);
                    }
                }
            }
        }
        parts.sort_unstable();
        let mut index = Vec::with_capacity((old.limit() >> BUCKET) as usize + 2);
        let mut next = 0;
        for bucket in 0..=(old.limit() >> BUCKET) + 1 {
            while next < parts.len() && parts[next][0] >> BUCKET < bucket {
                next += 1;
            }
            index.push(next as u32);
        }
        Self {
            parts,
            index,
            exact: vec![],
            marked: vec![],
        }
    }
    fn set_exact(&mut self, exact: Vec<(u32, u32)>, limit: u32) {
        self.marked = vec![0; (limit >> (BLOCK + 6)) as usize + 1];
        for &(addr, _) in &exact {
            if let Some(word) = self.marked.get_mut((addr >> (BLOCK + 6)) as usize) {
                *word |= 1 << ((addr >> BLOCK) & 63);
            }
        }
        self.exact = exact;
    }
    fn find(&self, addr: u32) -> u32 {
        let word = self.marked.get((addr >> (BLOCK + 6)) as usize);
        if word.is_some_and(|w| w >> ((addr >> BLOCK) & 63) & 1 != 0)
            && let Ok(i) = self.exact.binary_search_by_key(&addr, |e| e.0)
        {
            return self.exact[i].1;
        }
        self.nearby(addr)
    }
    fn nearby(&self, addr: u32) -> u32 {
        let slot = ((addr >> BUCKET) + 1) as usize;
        let mut i = self
            .index
            .get(slot)
            .map_or(self.parts.len(), |&i| i as usize);
        while i > 0 && self.parts[i - 1][0] > addr {
            i -= 1;
        }
        // Prefer a part that holds the address over one that merely starts
        // nearer. Past the end of the file, .bss moves with what precedes it.
        let part = self.parts[i.saturating_sub(6)..i]
            .iter()
            .rev()
            .find(|p| addr - p[0] < p[1])
            .or_else(|| self.parts.get(i.checked_sub(1)?));
        part.map_or(addr, |p| addr.wrapping_sub(p[0]).wrapping_add(p[2]))
    }
}

pub struct Plan {
    pairs: Vec<(Image, Image, Map)>,
    runs: Vec<Run>,
    literal: Vec<u32>,
    fields: Vec<Field>,
    literals: Vec<u8>,
    fixes: Vec<[u32; 3]>,
    values: Vec<u8>,
    total: usize,
}

impl Plan {
    pub fn new(
        source: &[u8],
        images: Vec<(Image, Image)>,
        runs: Vec<Run>,
        literals: Vec<u8>,
        total: usize,
    ) -> Result<Self> {
        let mut literal = Vec::with_capacity(runs.len());
        let (mut to, mut used) = (0, 0);
        for run in &runs {
            ensure!(run.to == to && run.len != 0, "Invalid update range");
            to = to.checked_add(run.len).context("Invalid update range")?;
            literal.push(used as u32);
            match run.from {
                Some(from) => ensure!(
                    from.checked_add(run.len)
                        .is_some_and(|end| end <= source.len()),
                    "Invalid update offset"
                ),
                None => used += run.len,
            }
        }
        ensure!(
            to == total && used == literals.len(),
            "Incomplete update ranges"
        );
        ensure!(
            source.len() < 1 << 29 && images.windows(2).all(|w| w[0].0.end <= w[1].0.start),
            "Invalid update images"
        );
        let parts: Vec<_> = images
            .into_par_iter()
            .map(|(old, new)| {
                let (map, found) = rayon::join(
                    || Map::new(&runs, &old, &new, source.len(), total),
                    || fields(source, &old),
                );
                ((old, new, map), found)
            })
            .collect();
        let mut pairs = Vec::new();
        let mut all = Vec::new();
        for (pair, found) in parts {
            pairs.push(pair);
            all.extend(found);
        }
        Ok(Self {
            pairs,
            runs,
            literal,
            fields: all,
            literals,
            fixes: vec![],
            values: vec![],
            total,
        })
    }

    /// Where each reference in an image really went, as (pair, old, new).
    #[allow(dead_code)]
    pub fn moves(&self, source: &[u8], after: &[u8]) -> Vec<(u32, u32, u32)> {
        self.runs
            .par_iter()
            .filter_map(|run| Some((run, run.from?)))
            .flat_map_iter(|(run, from)| {
                let first = self.fields.partition_point(|f| f.at() < from);
                self.fields[first..]
                    .iter()
                    .take_while(move |f| f.at() + f.len() <= from + run.len)
                    .filter_map(move |f| {
                        let pair = self.pairs.iter().position(|p| f.at() < p.0.end)?;
                        let (old, new, _) = &self.pairs[pair];
                        let moved = f.moved(run.to + (f.at() - from));
                        Some((
                            pair as u32,
                            f.target(old, source)?,
                            moved.target(new, after)?,
                        ))
                    })
            })
            .collect()
    }
    #[allow(dead_code)]
    pub fn nearby(&self, pair: usize, addr: u32) -> u32 {
        self.pairs[pair].2.nearby(addr)
    }
    pub fn correct(&mut self, exact: Vec<Vec<(u32, u32)>>) {
        for ((old, _, map), exact) in self.pairs.iter_mut().zip(exact) {
            map.set_exact(exact, old.limit());
        }
    }
    #[allow(dead_code)]
    pub fn write_exact(&self, out: &mut Vec<u8>, exact: &[Vec<(u32, u32)>]) {
        for ((_, _, map), exact) in self.pairs.iter().zip(exact) {
            number(out, exact.len());
            let (mut last, mut shift) = (0, 0);
            for &(from, _) in exact {
                number(out, (from - last) as usize);
                last = from;
            }
            for &(from, to) in exact {
                let next = i64::from(to) - i64::from(map.nearby(from));
                signed(out, next - shift);
                shift = next;
            }
        }
    }

    pub fn read(source: &[u8], total: usize, input: &mut impl Read) -> Result<Self> {
        let control = stream(input)?;
        let marks = stream(input)?;
        let values = stream(input)?;
        let literals = stream(input)?;
        let exact = stream(input)?;
        let mut input = Cursor(&control);
        let count = input.number()?;
        ensure!(count <= 16, "Invalid update images");
        let images = (0..count)
            .map(|_| {
                let old = Image::parse(source, input.number()?).context("Invalid update image")?;
                Ok((old, Image::read(&mut input)?))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut runs = Vec::new();
        let (mut to, mut from) = (0usize, 0i64);
        while !input.0.is_empty() {
            ensure!(runs.len() < MAX_RUNS, "Too many update ranges");
            let head = input.number()?;
            let len = head >> 1;
            let source = if head & 1 == 0 {
                None
            } else {
                from += input.signed()?;
                let at = usize::try_from(from).context("Invalid update offset")?;
                from += len as i64;
                Some(at)
            };
            runs.push(Run {
                to,
                len,
                from: source,
            });
            to = to.checked_add(len).context("Invalid update range")?;
        }
        let mut plan = Self::new(source, images, runs, literals, total)?;
        let mut input = Cursor(&exact);
        let mut exact = Vec::new();
        for (_, _, map) in &plan.pairs {
            let count = input.number()?;
            ensure!(count <= input.0.len(), "Invalid update destinations");
            let (mut last, mut shift) = (0u32, 0i64);
            let mut list = Vec::with_capacity(count);
            for _ in 0..count {
                last = last
                    .checked_add(input.short()?)
                    .context("Invalid update destination")?;
                list.push((last, 0));
            }
            for (from, to) in &mut list {
                shift = shift.wrapping_add(input.signed()?);
                *to = i64::from(map.nearby(*from)).wrapping_add(shift) as u32;
            }
            exact.push(list);
        }
        ensure!(input.0.is_empty(), "Trailing update destinations");
        plan.correct(exact);
        let mut input = Cursor(&marks);
        let (mut at, mut used) = (0usize, 0usize);
        while !input.0.is_empty() {
            at = at.saturating_add(input.number()?);
            let len = input.number()?;
            ensure!(
                len != 0
                    && at.saturating_add(len) <= total
                    && used.saturating_add(len) <= values.len(),
                "Invalid update correction"
            );
            plan.fixes.push([at as u32, len as u32, used as u32]);
            at += len;
            used += len;
        }
        ensure!(used == values.len(), "Incomplete update corrections");
        plan.values = values;
        Ok(plan)
    }

    /// Any range of the new bytes, in parallel.
    pub fn fill(&self, source: &[u8], pos: usize, dest: &mut [u8]) -> Result<()> {
        ensure!(pos + dest.len() <= self.total, "Invalid update range");
        dest.par_chunks_mut(PIECE)
            .enumerate()
            .for_each(|(i, piece)| self.piece(source, pos + i * PIECE, piece));
        Ok(())
    }

    fn piece(&self, source: &[u8], pos: usize, dest: &mut [u8]) {
        let end = pos + dest.len();
        let first = self.runs.partition_point(|r| r.to + r.len <= pos);
        for (run, &literal) in self.runs[first..].iter().zip(&self.literal[first..]) {
            if run.to >= end {
                break;
            }
            let (a, b) = (run.to.max(pos), (run.to + run.len).min(end));
            let out = &mut dest[a - pos..b - pos];
            let skip = a - run.to;
            let Some(from) = run.from else {
                out.copy_from_slice(&self.literals[literal as usize + skip..][..out.len()]);
                continue;
            };
            let start = from + skip;
            out.copy_from_slice(&source[start..start + out.len()]);
            self.predict(source, run, from, start, a, out);
        }
        let first = self
            .fixes
            .partition_point(|f| (f[0] + f[1]) as usize <= pos);
        for &[at, len, value] in &self.fixes[first..] {
            let (at, len) = (at as usize, len as usize);
            if at >= end {
                break;
            }
            let (a, b) = (at.max(pos), (at + len).min(end));
            dest[a - pos..b - pos]
                .copy_from_slice(&self.values[value as usize + a - at..][..b - a]);
        }
    }

    fn predict(
        &self,
        source: &[u8],
        run: &Run,
        from: usize,
        start: usize,
        to: usize,
        out: &mut [u8],
    ) {
        let stop = start + out.len();
        for (old, new, map) in &self.pairs {
            if old.end <= start || old.start >= stop {
                continue;
            }
            // Include a field that begins in the previous piece of this run.
            let low = start.saturating_sub(7).max(from).max(old.start);
            let first = self.fields.partition_point(|f| f.at() < low);
            for &field in &self.fields[first..] {
                let (at, len) = (field.at(), field.len());
                if at >= stop || at >= old.end {
                    break;
                }
                if at + len <= start || at + len > from + run.len {
                    continue;
                }
                let moved = run.to + (at - from);
                let (Some(target), Some(here)) = (field.target(old, source), new.address(moved))
                else {
                    continue;
                };
                let value = field.encode(new, here, map.find(target));
                // Clip to this piece.
                for (i, byte) in value[..len].iter().enumerate() {
                    if let Some(slot) = (moved + i).checked_sub(to).and_then(|i| out.get_mut(i)) {
                        *slot = *byte;
                    }
                }
            }
        }
    }
}

pub fn number(out: &mut Vec<u8>, mut n: usize) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}
pub fn signed(out: &mut Vec<u8>, n: i64) {
    number(out, ((n << 1) ^ (n >> 63)) as usize);
}

struct Cursor<'a>(&'a [u8]);
impl Cursor<'_> {
    fn number(&mut self) -> Result<usize> {
        let mut n = 0u64;
        for shift in (0..42).step_by(7) {
            let (&b, rest) = self.0.split_first().context("Truncated update")?;
            self.0 = rest;
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(n as usize);
            }
        }
        anyhow::bail!("Invalid update number")
    }
    fn short(&mut self) -> Result<u32> {
        Ok(self.number()?.try_into()?)
    }
    fn signed(&mut self) -> Result<i64> {
        let n = self.number()? as u64;
        Ok((n >> 1) as i64 ^ -((n & 1) as i64))
    }
}

fn stream(input: &mut impl Read) -> Result<Vec<u8>> {
    let mut sizes = [0; 8];
    input.read_exact(&mut sizes)?;
    let size = u32::from_le_bytes(sizes[..4].try_into().unwrap()) as usize;
    let packed = u32::from_le_bytes(sizes[4..].try_into().unwrap());
    ensure!(size <= super::LIMIT, "Update section too large");
    let mut bytes = Vec::new();
    if size != 0 {
        // The dictionary is never larger than the section.
        let codec = liblzma::stream::Stream::new_stream_decoder(256 << 20, 0)?;
        let mut section = input.take(packed.into());
        liblzma::read::XzDecoder::new_stream(&mut section, codec)
            .take(size as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(section.limit() == 0, "Invalid update section");
    }
    ensure!(bytes.len() == size, "Invalid update section");
    Ok(bytes)
}
