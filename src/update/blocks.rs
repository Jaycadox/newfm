//! Shared by the release builder and updater. Diff the program *before*
//! compression. Repack only the final hop, never the whole chain. An
//! AppImage keeps its exact runtime, other compressed files and metadata.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};

pub const LIMIT: usize = 160 << 20;
pub const BLOCK: usize = 1 << 20;
const NATIVE_LEVEL: i32 = 15;
// Match packaging/build. A different frame changes all following block offsets.
const IMAGE_LEVEL: i32 = 18;
pub const MAGIC: &[u8] = b"NFMupd1\0";
const MAX_RUNS: usize = 1 << 21;

// A zero offset means a native tar stream. For AppImages only the
// compressed extent of usr/bin/newfm changes representation.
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
}
impl Header {
    pub fn read(input: &mut impl Read) -> Result<Self> {
        let mut magic = [0; 8];
        input.read_exact(&mut magic)?;
        ensure!(magic == MAGIC, "Unsupported update format");
        let len = number(input)?;
        ensure!(len <= 2048, "Invalid update header");
        let mut info = vec![0; len];
        input.read_exact(&mut info)?;
        let header: Self = serde_json::from_slice(&info)?;
        ensure!(
            header.old.valid()
                && header.new.valid()
                && (header.old.offset == 0) == (header.new.offset == 0),
            "Invalid update layout"
        );
        Ok(header)
    }
}

fn number(input: &mut impl Read) -> Result<usize> {
    let mut n = [0; 4];
    input.read_exact(&mut n)?;
    Ok(u32::from_le_bytes(n) as usize)
}

pub struct State {
    pub layout: Layout,
    pub bytes: Vec<u8>,
}
impl State {
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.bytes).into()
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
            archive.append_data(&mut entry, name, file.take(size))?;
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
        Ok(Self { layout, bytes })
    }

    pub fn image(mut input: impl Read, layout: Layout) -> Result<Self> {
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
        let mut stream = zstd::Decoder::new((&mut input).take(packed as u64))?;
        stream.window_log_max(20)?;
        stream.read_exact(&mut bytes[offset..end])?;
        ensure!(stream.read(&mut [0])? == 0, "Unexpected AppImage frame");
        drop(stream);
        input.read_exact(&mut bytes[end..])?;
        ensure!(input.read(&mut [0])? == 0, "AppImage length changed");
        Ok(Self { layout, bytes })
    }

    /// Never seek or write into an installed program. A run is either a
    /// literal or a byte difference relative to a bounded source slice.
    pub fn apply(
        &self,
        header: &Header,
        input: &mut impl Read,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self> {
        ensure!(
            self.layout == header.old && self.digest() == header.before,
            "The installed files differ from this update"
        );
        let mut bytes = vec![0u8; header.new.total];
        let mut pos = 0;
        let mut runs = 0;
        let mut check = 0;
        while pos < bytes.len() {
            if pos >= check {
                ensure!(!cancelled(), "Update cancelled");
                check = pos + BLOCK;
            }
            let n = number(input)?;
            let at = number(input)?;
            runs += 1;
            ensure!(
                n != 0 && n <= bytes.len() - pos && runs <= MAX_RUNS,
                "Invalid update range"
            );
            let out = &mut bytes[pos..pos + n];
            input.read_exact(out)?;
            if at != u32::MAX as usize {
                let old = self
                    .bytes
                    .get(at..at + n)
                    .context("Invalid update offset")?;
                for (a, b) in out.iter_mut().zip(old) {
                    *a = a.wrapping_add(*b);
                }
            }
            pos += n;
        }
        ensure!(input.read(&mut [0])? == 0, "Trailing update data");
        let state = Self {
            layout: header.new,
            bytes,
        };
        ensure!(
            state.digest() == header.after,
            "Update step failed its integrity check"
        );
        Ok(state)
    }

    pub fn write(
        &self,
        mut out: impl Write,
        mut progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        use rayon::prelude::*;
        let Layout {
            offset,
            packed,
            plain,
            ..
        } = self.layout;
        let end = offset + plain;
        let (block, level) = if offset == 0 {
            (4 * BLOCK, NATIVE_LEVEL)
        } else {
            (BLOCK, IMAGE_LEVEL)
        };
        out.write_all(&self.bytes[..offset])?;
        let mut written = 0;
        // Bounded batches also bound cancellation latency and scratch memory
        // on machines with very high logical core counts.
        for (i, batch) in self.bytes[offset..end].chunks(3 * block).enumerate() {
            progress(i * 3 * block, plain)?;
            let frames: Vec<_> = batch
                .par_chunks(block)
                .map(|chunk| zstd::bulk::compress(chunk, level))
                .collect();
            for frame in frames {
                let frame = frame?;
                written += frame.len();
                out.write_all(&frame)?;
            }
        }
        ensure!(
            offset == 0 || packed == written,
            "Compression format changed"
        );
        out.write_all(&self.bytes[end..])?;
        progress(plain, plain)
    }
}
