//! Shared by the release builder and updater. Diff the program *before*
//! compression. Repack only the final hop, never the whole chain. An
//! AppImage keeps its exact runtime, other compressed files and metadata.
#[path = "predict.rs"]
pub mod predict;
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, Write},
    os::unix::fs::FileExt,
    path::Path,
    sync::{Arc, OnceLock},
};

pub const LIMIT: usize = 160 << 20;
pub const BLOCK: usize = 1 << 20;
// Only the executable is rebuilt. Match packaging/compressor, which keeps
// the rest of the AppImage at high compression for the initial download.
pub const PROGRAM_LEVEL: i32 = 3;
pub const MAGIC: &[u8] = b"NFMupd1\0";
const MAX_RUNS: usize = 1 << 21;

// A zero offset means a native tar stream. For AppImages only the
// compressed extent of the application changes representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub offset: usize,
    pub packed: usize,
    pub plain: usize,
    pub total: usize,
}

impl Layout {
    fn valid(self) -> bool {
        (1..=LIMIT).contains(&self.total)
            && (1..=self.total).contains(&self.plain)
            && self.offset <= self.total - self.plain
            && if self.offset == 0 {
                self.packed == 0 && self.plain == self.total
            } else {
                (1..=self.plain).contains(&self.packed)
            }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Header {
    pub old: Layout,
    pub new: Layout,
    pub before: [u8; 32],
    pub after: [u8; 32],
    // Positions of byte-identical compressed frames. Older readers ignore
    // the hint and older patches still rebuild entirely from plain bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reuse: Vec<u8>,
    // Carried by the magic number.
    #[serde(skip)]
    pub predicted: bool,
}
impl Header {
    pub fn read(input: &mut impl Read) -> Result<Self> {
        let mut magic = [0; 8];
        input.read_exact(&mut magic)?;
        let predicted = magic == predict::MAGIC;
        ensure!(predicted || magic == MAGIC, "Unsupported update format");
        let len = number(input)?;
        ensure!(len <= 2048, "Invalid update header");
        let mut info = vec![0; len];
        input.read_exact(&mut info)?;
        let mut header: Self = serde_json::from_slice(&info)?;
        header.predicted = predicted;
        ensure!(
            header.old.valid()
                && header.new.valid()
                && (header.old.offset == 0) == (header.new.offset == 0),
            "Invalid update layout"
        );
        ensure!(
            header.reuse.is_empty()
                || (header.old.offset != 0
                    && header.reuse.is_sorted()
                    && header.reuse.windows(2).all(|w| w[0] != w[1])
                    && header.reuse.iter().all(|&i| {
                        (i as usize) < header.old.plain.min(header.new.plain).div_ceil(BLOCK)
                    })),
            "Invalid update frame list"
        );
        Ok(header)
    }
}

fn number(input: &mut impl Read) -> Result<usize> {
    let mut n = [0; 4];
    input.read_exact(&mut n)?;
    Ok(u32::from_le_bytes(n) as usize)
}

#[derive(Clone)]
pub struct Frame {
    file: Arc<File>,
    at: u64,
    len: usize,
}
impl Frame {
    pub fn read(&self) -> std::io::Result<Vec<u8>> {
        let mut bytes = vec![0; self.len];
        self.file.read_exact_at(&mut bytes, self.at)?;
        Ok(bytes)
    }
}

pub enum Sum {
    Sha(Sha256),
    Blake(Box<blake3::Hasher>),
}
impl Sum {
    fn new(predicted: bool) -> Self {
        if predicted {
            Self::Blake(Default::default())
        } else {
            Self::Sha(Sha256::new())
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha(sum) => sum.update(bytes),
            Self::Blake(sum) => {
                sum.update_rayon(bytes);
            }
        }
    }
    fn finish(self) -> [u8; 32] {
        match self {
            Self::Sha(sum) => sum.finalize().into(),
            Self::Blake(sum) => sum.finalize().into(),
        }
    }
}

pub struct State {
    pub layout: Layout,
    bytes: Vec<u8>,
    digests: [OnceLock<[u8; 32]>; 2],
    pub frames: Vec<Option<Frame>>,
}
pub(crate) fn squashfs(file: &File) -> Result<(usize, backhand::FilesystemReader<'static>)> {
    let mut prefix = vec![];
    file.take(4 << 20).read_to_end(&mut prefix)?;
    let start = prefix
        .windows(32)
        .position(|p| {
            &p[..4] == b"hsqs"
                && p[28..32] == [4, 0, 0, 0]
                && u32::from_le_bytes(p[12..16].try_into().unwrap()) as usize == BLOCK
        })
        .context("No Zstandard SquashFS payload")?;
    let fs = backhand::FilesystemReader::from_reader_with_offset(
        BufReader::new(file.try_clone()?),
        start as u64,
    )?;
    Ok((start, fs))
}

impl State {
    // Hash the immutable bytes once. A completed step is checked with the
    // same digest the next step asks for.
    pub(super) fn new(layout: Layout, bytes: Vec<u8>, frames: Vec<Option<Frame>>) -> Self {
        Self {
            layout,
            bytes,
            frames,
            digests: Default::default(),
        }
    }
    /// Predicted patches use BLAKE3, which can hash one file on every core.
    /// Either way the finished release still has to match its SHA-256.
    pub fn digest(&self, predicted: bool) -> [u8; 32] {
        *self.digests[usize::from(predicted)].get_or_init(|| {
            let mut sum = Sum::new(predicted);
            sum.update(&self.bytes);
            sum.finish()
        })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn native(
        mut app: impl Read,
        len: u64,
        mut launcher: impl Read,
        small: u64,
    ) -> Result<Self> {
        ensure!(
            (1..=128 << 20).contains(&len) && (1..=8 << 20).contains(&small),
            "Unexpected native binary size"
        );
        let mut archive = tar::Builder::new(Vec::with_capacity((len + small) as usize + 3072));
        let mut add = |name: &str, size: u64, file: &mut dyn Read| -> Result<()> {
            let mut entry = tar::Header::new_ustar();
            entry.set_mode(0o755);
            entry.set_size(size);
            entry.set_mtime(0);
            entry.set_uid(0);
            entry.set_gid(0);
            let mut capped = file.take(size);
            archive.append_data(&mut entry, name, &mut capped)?;
            ensure!(capped.limit() == 0, "Native binary truncated");
            Ok(())
        };
        add("newfm", len, &mut app)?;
        add("newfm-launch", small, &mut launcher)?;
        let bytes = archive.into_inner()?;
        let layout = Layout {
            offset: 0,
            packed: 0,
            plain: bytes.len(),
            total: bytes.len(),
        };
        Ok(Self::new(layout, bytes, vec![]))
    }

    /// Locate the installed ELF before the first patch arrives. Only read the
    /// current installation or a digest-verified CI artifact here.
    pub fn appimage(mut file: File) -> Result<Self> {
        let len = file.metadata()?.len() as usize;
        ensure!(len <= LIMIT);
        let (start, fs) = squashfs(&file)?;
        let node = fs
            .files()
            .find(|n| n.fullpath == Path::new("/usr/lib/newfm/app.so"))
            .or_else(|| {
                fs.files()
                    .find(|n| n.fullpath == Path::new("/usr/bin/newfm"))
            })
            .context("Missing AppImage executable")?;
        let backhand::InnerNode::File(main) = &node.inner else {
            bail!("Missing AppImage executable")
        };
        ensure!(
            main.block_sizes()
                .iter()
                .all(|b| !b.uncompressed() && b.size() != 0)
        );
        let offset = start
            .checked_add(main.blocks_start() as usize)
            .context("Invalid SquashFS offset")?;
        let packed: usize = main.block_sizes().iter().map(|n| n.size() as usize).sum();
        ensure!(offset <= len && packed <= len - offset);
        let plain = main.file_len();
        ensure!(plain <= LIMIT);
        let layout = Layout {
            offset,
            packed,
            plain,
            total: len - packed + plain,
        };
        drop(fs);
        file.rewind()?;
        Self::image(file, layout)
    }

    pub fn image(mut input: File, layout: Layout) -> Result<Self> {
        let Layout {
            offset,
            packed,
            plain,
            total,
        } = layout;
        ensure!(layout.valid() && offset != 0, "Invalid AppImage range");
        let mut bytes = vec![0; total];
        input.read_exact(&mut bytes[..offset])?;
        let end = offset + plain;
        let file = Arc::new(input.try_clone()?);
        let mut program = vec![0; packed];
        input.read_exact(&mut program)?;
        let mut frames = Vec::with_capacity(plain.div_ceil(BLOCK));
        let mut consumed = 0;
        while consumed < packed && frames.len() < plain.div_ceil(BLOCK) {
            let len = zstd::zstd_safe::find_frame_compressed_size(&program[consumed..])
                .ok()
                .filter(|&n| n != 0 && n <= BLOCK && n <= packed - consumed)
                .context("Invalid AppImage frame")?;
            frames.push(Some(Frame {
                file: file.clone(),
                at: (offset + consumed) as u64,
                len,
            }));
            consumed += len;
        }
        ensure!(consumed == packed, "Unexpected AppImage frame");
        ensure!(
            frames.len() == plain.div_ceil(BLOCK),
            "Incomplete AppImage program"
        );
        bytes[offset..end]
            .par_chunks_mut(BLOCK)
            .zip(&frames)
            .try_for_each_init(
                || zstd::bulk::Decompressor::new(),
                |codec, (chunk, frame)| -> Result<()> {
                    let Some(frame) = frame else {
                        bail!("Missing AppImage frame")
                    };
                    let codec = codec.as_mut().map_err(|_| anyhow::anyhow!("No decoder"))?;
                    let at = frame.at as usize - offset;
                    let n = codec.decompress_to_buffer(&program[at..at + frame.len], chunk)?;
                    ensure!(n == chunk.len(), "Incomplete AppImage frame");
                    Ok(())
                },
            )?;
        drop(program);
        input.read_exact(&mut bytes[end..])?;
        ensure!(input.read(&mut [0])? == 0, "AppImage length changed");
        Ok(Self::new(layout, bytes, frames))
    }

    fn reusable(&self, header: &Header) -> Vec<Option<Frame>> {
        // A frame is reusable only when every step preserved it.
        let mut frames = Vec::new();
        if !header.reuse.is_empty() {
            frames.resize(header.new.plain.div_ceil(BLOCK), None);
        }
        for &i in &header.reuse {
            let i = i as usize;
            frames[i] = self.frames.get(i).cloned().flatten();
        }
        frames
    }

    /// Intermediate links need random access to the previous step. Only
    /// these links materialize a second, complete uncompressed image.
    pub fn apply(
        &self,
        header: &Header,
        input: &mut impl Read,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self> {
        let mut patch = Steps::new(self, header, input)?;
        let mut bytes = vec![0u8; header.new.total];
        patch.fill(&mut bytes, cancelled)?;
        patch.finish()?;
        let state = Self::new(header.new, bytes, self.reusable(header));
        ensure!(
            state.digest(header.predicted) == header.after,
            "Update step failed its integrity check"
        );
        Ok(state)
    }

    /// Final link. Repack directly from authenticated sections, hashing the
    /// reconstructed plain bytes alongside compression. The destination is
    /// private and disposable until the independent release hash also passes.
    pub fn rebuild(
        &self,
        header: &Header,
        input: &mut impl Read,
        out: impl Write,
        cancelled: impl Fn() -> bool,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        let mut patch = Steps::new(self, header, input)?;
        let mut sum = Sum::new(header.predicted);
        header.new.pack(
            &self.reusable(header),
            |batch| patch.fill(batch, &cancelled),
            out,
            Some(&mut sum),
            progress,
        )?;
        patch.finish()?;
        ensure!(
            sum.finish() == header.after,
            "Update step failed its integrity check"
        );
        Ok(())
    }
}

enum Steps<'a, R> {
    Additive(Runs<'a, R>),
    Predicted {
        source: &'a [u8],
        plan: Box<predict::Plan>,
        pos: usize,
        input: &'a mut R,
    },
}
impl<'a, R: Read> Steps<'a, R> {
    fn new(base: &'a State, header: &Header, input: &'a mut R) -> Result<Self> {
        ensure!(
            base.layout == header.old && base.digest(header.predicted) == header.before,
            "The installed files differ from this update"
        );
        Ok(if header.predicted {
            Self::Predicted {
                source: base.bytes(),
                plan: predict::Plan::read(base.bytes(), header.new.total, input)?.into(),
                pos: 0,
                input,
            }
        } else {
            Self::Additive(Runs::new(base, header, input))
        })
    }
    fn fill(&mut self, dest: &mut [u8], cancelled: impl Fn() -> bool) -> Result<()> {
        match self {
            Self::Additive(runs) => runs.fill(dest, cancelled),
            Self::Predicted {
                source, plan, pos, ..
            } => {
                for chunk in dest.chunks_mut(16 * BLOCK) {
                    ensure!(!cancelled(), "Update cancelled");
                    plan.fill(source, *pos, chunk)?;
                    *pos += chunk.len();
                }
                Ok(())
            }
        }
    }
    fn finish(self) -> Result<()> {
        match self {
            Self::Additive(runs) => runs.finish(),
            Self::Predicted { input, .. } => {
                ensure!(input.read(&mut [0])? == 0, "Trailing update data");
                Ok(())
            }
        }
    }
}

/// Carry a partial run across buffer, frame and SquashFS boundaries.
/// Both intermediate and final steps use this same bounded decoder.
struct Runs<'a, R> {
    source: &'a [u8],
    input: &'a mut R,
    remaining: usize,
    old: Option<&'a [u8]>,
    left: usize,
    runs: usize,
}

impl<'a, R: Read> Runs<'a, R> {
    fn new(base: &'a State, header: &Header, input: &'a mut R) -> Self {
        Self {
            source: base.bytes(),
            input,
            remaining: header.new.total,
            old: None,
            left: 0,
            runs: 0,
        }
    }

    fn fill(&mut self, dest: &mut [u8], cancelled: impl Fn() -> bool) -> Result<()> {
        for mut chunk in dest.chunks_mut(BLOCK) {
            ensure!(!cancelled(), "Update cancelled");
            while !chunk.is_empty() {
                if self.left == 0 {
                    let n = number(self.input)?;
                    let at = number(self.input)?;
                    self.runs += 1;
                    ensure!(
                        n != 0 && n <= self.remaining && self.runs <= MAX_RUNS,
                        "Invalid update range"
                    );
                    self.old = if at == u32::MAX as usize {
                        None
                    } else {
                        Some(
                            self.source
                                .get(at..)
                                .and_then(|s| s.get(..n))
                                .context("Invalid update offset")?,
                        )
                    };
                    self.left = n;
                }
                let n = self.left.min(chunk.len());
                let (out, tail) = chunk.split_at_mut(n);
                self.input.read_exact(out)?;
                if let Some(source) = self.old {
                    let (diff, rest) = source.split_at(n);
                    for (a, b) in out.iter_mut().zip(diff) {
                        *a = a.wrapping_add(*b);
                    }
                    self.old = Some(rest);
                }
                chunk = tail;
                self.left -= n;
                self.remaining -= n;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        ensure!(
            self.remaining == 0 && self.input.read(&mut [0])? == 0,
            "Trailing or incomplete update data"
        );
        Ok(())
    }
}

impl Layout {
    // Both CI and the client must write exactly the same zstd frames.
    pub fn pack(
        self,
        reusable: &[Option<Frame>],
        mut fill: impl FnMut(&mut [u8]) -> Result<()>,
        mut out: impl Write,
        mut sum: Option<&mut Sum>,
        mut progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        let Layout {
            offset,
            plain,
            packed,
            total,
        } = self;
        let block = if offset == 0 { 4 * BLOCK } else { BLOCK };
        // Enough to keep every core busy without holding much of the release.
        let lanes = rayon::current_num_threads().clamp(4, 16);
        let mut buffer = vec![0; total.min(lanes * block)];
        let mut codecs: Vec<_> = (0..lanes).map(|_| None).collect();
        let mut written = 0;
        // Keep compressed libraries, the runtime and filesystem metadata
        // verbatim. Only the middle region contains program frames.
        let mut pos = 0;
        for end in [offset, offset + plain, total] {
            while pos < end {
                progress(pos, total)?;
                let n = (end - pos).min(buffer.len());
                let batch = &mut buffer[..n];
                fill(batch)?;
                if pos < offset || pos >= offset + plain {
                    if let Some(hash) = sum.as_deref_mut() {
                        hash.update(&*batch);
                    }
                    out.write_all(batch)?;
                } else {
                    let index = (pos - offset) / block;
                    let batch: &[u8] = batch;
                    let (frames, ()) = rayon::join(
                        || {
                            batch
                                .par_chunks(block)
                                .zip(codecs.par_iter_mut())
                                .enumerate()
                                .map(|(j, (chunk, codec))| match reusable.get(index + j) {
                                    Some(Some(frame)) => frame.read(),
                                    _ => match codec {
                                        Some(c) => c,
                                        None => codec
                                            .insert(zstd::bulk::Compressor::new(PROGRAM_LEVEL)?),
                                    }
                                    .compress(chunk),
                                })
                                .collect::<Vec<_>>()
                        },
                        || {
                            if let Some(hash) = sum.as_deref_mut() {
                                hash.update(batch);
                            }
                        },
                    );
                    for frame in frames {
                        let frame = frame?;
                        written += frame.len();
                        out.write_all(&frame)?;
                    }
                }
                pos += n;
            }
        }
        ensure!(
            offset == 0 || packed == written,
            "Compression format changed"
        );
        progress(total, total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn sample(n: usize) -> (State, Header) {
        let layout = Layout {
            offset: 0,
            packed: 0,
            plain: n,
            total: n,
        };
        let state = State::new(layout, vec![42; n], vec![]);
        let header = Header {
            old: layout,
            new: layout,
            before: state.digest(false),
            after: state.digest(false),
            reuse: vec![],
            predicted: false,
        };
        (state, header)
    }

    fn run(n: u32, at: u32, data: &[u8]) -> Vec<u8> {
        [n.to_le_bytes().as_slice(), &at.to_le_bytes(), data].concat()
    }

    #[test]
    fn reject_invalid_ranges_incomplete_runs_and_changed_bytes() {
        let (base, header) = sample(3);
        let apply = |data: &[u8]| base.apply(&header, &mut &data[..], || false);
        assert!(apply(&run(3, 0, &[0; 3])).is_ok());
        assert!(apply(&run(3, u32::MAX, &[42; 3])).is_ok());
        for bad in [
            run(0, 0, &[]),
            run(4, 0, &[0; 4]),
            run(3, 1, &[0; 3]),
            run(3, u32::MAX - 1, &[0; 3]),
            run(3, u32::MAX, &[42; 2]),
            run(3, 0, &[0; 4]),
            run(3, 0, &[0, 1, 0]),
        ] {
            assert!(apply(&bad).is_err());
            assert!(
                base.rebuild(
                    &header,
                    &mut bad.as_slice(),
                    std::io::sink(),
                    || false,
                    |_, _| Ok(())
                )
                .is_err()
            );
        }
        assert!(State::native(&b"file"[..], 7, &b"app"[..], 3).is_err());
        assert!(
            !Layout {
                offset: usize::MAX,
                packed: 1,
                plain: 1,
                total: 4
            }
            .valid()
        );
    }

    #[test]
    fn cancel_in_the_middle_of_a_single_large_run() {
        let (base, header) = sample(BLOCK + 1);
        let data = run((BLOCK + 1) as u32, 0, &vec![0; BLOCK + 1]);
        let mut input = data.as_slice();
        let stop = Cell::new(false);
        let result = base.apply(&header, &mut input, || stop.replace(true));
        assert!(result.is_err());
        assert_eq!(input.len(), 1);
    }

    #[test]
    fn validate_all_frame_indices_before_replay() {
        let (_, mut header) = sample(BLOCK + 3);
        let read = |header: &Header| {
            let data = serde_json::to_vec(header).unwrap();
            let encoded = [MAGIC, &(data.len() as u32).to_le_bytes(), &data].concat();
            Header::read(&mut encoded.as_slice())
        };
        assert!(read(&header).unwrap().reuse.is_empty());
        header.reuse = vec![0];
        assert!(read(&header).is_err());
        let layout = Layout {
            offset: 2,
            packed: 44,
            plain: BLOCK + 1,
            total: BLOCK + 3,
        };
        header.new = layout;
        header.old = layout;
        header.reuse = vec![0, 1];
        assert!(read(&header).is_ok());
        for bad in [vec![0, 0], vec![1, 0], vec![2], vec![255]] {
            header.reuse = bad;
            assert!(read(&header).is_err());
        }
    }
}
