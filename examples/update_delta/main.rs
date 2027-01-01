//! CI-only packer. Keep alignment tables and the SquashFS parser out of
//! the update path. Independently replay every new patch before publishing.
#[path = "../../src/update/blocks.rs"]
mod blocks;
mod diff;
use anyhow::{Context, Result, bail, ensure};
use blocks::{Header, Layout, State};
use std::{
    fs::{self, File},
    io::{BufReader, Cursor, Read, Write},
    path::Path,
};

fn native(dir: &Path) -> Result<State> {
    let a = File::open(dir.join("newfm"))?;
    let b = File::open(dir.join("newfm-launch"))?;
    let sizes = (a.metadata()?.len(), b.metadata()?.len());
    State::native(a, sizes.0, b, sizes.1)
}
// Treat old releases as data. Never extract or run their contents.
fn native_archive(path: &Path) -> Result<State> {
    let mut decoder = zstd::Decoder::new(File::open(path)?)?;
    decoder.window_log_max(27)?;
    let mut archive = tar::Archive::new(decoder.take(blocks::LIMIT as u64));
    let mut main = None;
    let mut launcher = None;
    for file in archive.entries()?.raw(true) {
        let mut entry = file?;
        ensure!(entry.header().entry_type().is_file());
        let slot = match &*entry.path_bytes() {
            b"newfm" => &mut main,
            b"newfm-launch" => &mut launcher,
            _ => bail!("Unexpected archive member"),
        };
        ensure!(slot.is_none());
        let mut data = vec![];
        entry.read_to_end(&mut data)?;
        *slot = Some(data);
    }
    let a = main.context("Missing main binary")?;
    let b = launcher.context("Missing launcher")?;
    State::native(a.as_slice(), a.len() as u64, b.as_slice(), b.len() as u64)
}

fn image(path: &Path) -> Result<State> {
    let file = File::open(path)?;
    let len = file.metadata()?.len() as usize;
    ensure!(len <= blocks::LIMIT);
    let mut prefix = vec![];
    (&file).take(4 << 20).read_to_end(&mut prefix)?;
    let start = prefix
        .windows(32)
        .position(|p| {
            &p[..4] == b"hsqs"
                && p[28..32] == [4, 0, 0, 0]
                && u32::from_le_bytes(p[12..16].try_into().unwrap()) as usize == blocks::BLOCK
        })
        .context("No Zstandard SquashFS payload")?;
    let fs =
        backhand::FilesystemReader::from_reader_with_offset(BufReader::new(file), start as u64)?;
    let node = fs
        .files()
        .find(|n| n.fullpath == Path::new("/usr/bin/newfm"))
        .context("Missing AppImage executable")?;
    let backhand::InnerNode::File(main) = &node.inner else {
        bail!("Missing AppImage executable")
    };
    ensure!(
        main.block_sizes()
            .iter()
            .all(|b| !b.uncompressed() && b.size() != 0)
    );
    let offset = start + main.blocks_start() as usize;
    let packed: usize = main.block_sizes().iter().map(|n| n.size() as usize).sum();
    ensure!(offset + packed <= len);
    let plain = main.file_len();
    let layout = Layout {
        offset,
        packed,
        plain,
        total: len - packed + plain,
    };
    State::image(File::open(path)?, layout)
}
fn load(path: &Path) -> Result<State> {
    if path.is_dir() {
        native(path)
    } else if path.extension().is_some_and(|x| x == "zst") {
        native_archive(path)
    } else {
        image(path)
    }
}

fn patch(old: &State, new: &State) -> Result<Vec<u8>> {
    let mut reuse = vec![];
    for (index, pair) in old.frames.iter().zip(&new.frames).enumerate() {
        if let (Some(a), Some(b)) = pair
            && a.read()? == b.read()?
        {
            reuse.push(u8::try_from(index)?);
        }
    }
    let header = Header {
        old: old.layout,
        new: new.layout,
        before: old.digest(),
        after: new.digest(),
        reuse,
    };
    let data = serde_json::to_vec(&header)?;
    ensure!(data.len() <= 2048, "Update header too large");
    let mut output = zstd::Encoder::new(Vec::new(), 8)?;
    output.write_all(blocks::MAGIC)?;
    output.write_all(&(data.len() as u32).to_le_bytes())?;
    output.write_all(&data)?;
    diff::encode(old, new, &mut output)?;
    Ok(output.finish()?)
}
fn replay(old: &State, patch: &[u8]) -> Result<State> {
    let mut data = zstd::Decoder::new(Cursor::new(patch))?;
    data.window_log_max(25)?;
    let mut input = BufReader::new(data);
    let header = Header::read(&mut input)?;
    old.apply(&header, &mut input, || false)
}
// Compare the emitted stream without retaining two extra AppImages in CI.
struct Compare(File, Vec<u8>);
impl Write for Compare {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        for part in bytes.chunks(self.1.len()) {
            let buffer = &mut self.1[..part.len()];
            self.0.read_exact(buffer)?;
            if buffer != part {
                return Err(std::io::Error::other("The rebuilt release differs"));
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn confirm(new: &State, asset: &Path) -> Result<()> {
    let mut file = Compare(File::open(asset)?, vec![0; 128 << 10]);
    new.write(&mut file, |_, _| Ok(()))
        .with_context(|| format!("Verifying {}", asset.display()))?;
    ensure!(file.0.read(&mut [0])? == 0, "Incomplete rebuilt release");
    Ok(())
}

// Keep only reverse deltas in the CI cache. Each one authenticates the
// state it consumes and produces using the same bounded reader as NewFM.
// Older downloads and their programs are never executed.
fn history(base: &Path, asset: &Path, dest: &Path, reverse: &Path, pairs: &[&Path]) -> Result<()> {
    ensure!(pairs.len().is_multiple_of(2) && pairs.len() <= 18);
    let mut older = load(base)?;
    let new = load(asset)?;
    let latest = patch(&older, &new)?;
    let mut check = replay(&older, &latest)?;
    // Check the encoder once against the entire final artifact. Each
    // shortcut replays to that exact uncompressed state. Every frame reuse
    // hint is independently compared with the compressed target in patch().
    check.frames.clear();
    confirm(&check, asset)?;
    drop(check);
    fs::write(dest, &latest)?;

    let undo = patch(&new, &older)?;
    if undo.len() > 48 << 20 {
        return Ok(());
    }
    ensure!(
        replay(&new, &undo)?.bytes == older.bytes,
        "Invalid history step"
    );
    fs::write(reverse, undo)?;
    for pair in pairs.chunks_exact(2) {
        let (step, out) = (pair[0], pair[1]);
        let result = (|| -> Result<State> {
            ensure!(step.metadata()?.len() <= 48 << 20, "Cache entry too large");
            replay(&older, &fs::read(step)?)
        })();
        match result {
            Ok(base) => older = base,
            Err(err) => {
                eprintln!("Discarding unavailable older patch bases ({err})");
                break;
            }
        }
        let delta = patch(&older, &new)?;
        let rebuilt = replay(&older, &delta)?;
        ensure!(
            rebuilt.layout == new.layout && rebuilt.bytes == new.bytes,
            "An older update did not reconstruct this release"
        );
        fs::write(out, delta)?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let args = args.iter().map(Path::new).collect::<Vec<_>>();
    match args.as_slice() {
        [mode, base, asset, dest, reverse, pairs @ ..] if *mode == Path::new("history") => {
            history(base, asset, dest, reverse, pairs)
        }
        [mode, from, to, dest] if *mode == Path::new("reverse") => {
            let (from, to) = (load(from)?, load(to)?);
            let undo = patch(&from, &to)?;
            ensure!(undo.len() <= 48 << 20, "History step is too large");
            ensure!(
                replay(&from, &undo)?.bytes == to.bytes,
                "Invalid history step"
            );
            fs::write(dest, undo)?;
            Ok(())
        }
        [mode, dir, out] if *mode == Path::new("native") => {
            native(dir)?.write(File::create(out)?, |_, _| Ok(()))
        }
        [mode, asset] if *mode == Path::new("check") => {
            let mut state = load(asset)?;
            state.frames.clear();
            confirm(&state, asset)
        }
        [mode, base, asset, steps @ ..] if *mode == Path::new("verify") && !steps.is_empty() => {
            ensure!(steps.len() <= 10, "Too many update steps");
            let mut state = load(base)?;
            for step in steps {
                ensure!(step.metadata()?.len() <= 48 << 20, "Update too large");
                state = replay(&state, &fs::read(step)?)?;
            }
            confirm(&state, asset)
        }
        [mode, old, new, asset, dest] if *mode == Path::new("diff") => {
            let old = load(old)?;
            let new = load(new)?;
            let patch = patch(&old, &new)?;
            drop(new);
            let check = replay(&old, &patch)?;
            drop(old);
            confirm(&check, asset)?;
            eprintln!(
                "{} · {} bytes, full file {} bytes",
                dest.display(),
                patch.len(),
                asset.metadata()?.len()
            );
            fs::write(dest, &patch)?;
            Ok(())
        }
        _ => bail!(
            "Expected native DIR DEST, diff BASE NEW RELEASE DEST or verify BASE RELEASE PATCH..."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Seek;
    fn sample(bytes: Vec<u8>) -> State {
        let n = bytes.len();
        State {
            frames: vec![],
            layout: Layout {
                offset: 0,
                packed: 0,
                plain: n,
                total: n,
            },
            bytes,
        }
    }

    fn noise(len: usize, mut seed: u32) -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 24) as u8
            })
            .collect()
    }

    fn bundle(prefix: &[u8], program: &[u8], suffix: &[u8]) -> State {
        let mut state = sample([prefix, program, suffix].concat());
        state.layout.offset = prefix.len();
        state.layout.plain = program.len();
        state.layout.packed = program.len().div_ceil(2);
        state
    }

    #[test]
    fn moving_executable_keeps_the_shifted_bundle_small_in_both_directions() -> Result<()> {
        let prefix = noise(90_000, 12);
        let tail = noise((2 << 20) + 5, 23);
        let a = bundle(&prefix, b"tiny", &tail);
        let b = bundle(
            &prefix[..65_539],
            &vec![7; (3 << 20) + 1],
            &tail[..tail.len() - 2],
        );
        for (from, to) in [(&a, &b), (&b, &a)] {
            let delta = patch(from, to)?;
            assert!(delta.len() < 32 << 10);
            let rebuilt = replay(from, &delta)?;
            assert_eq!(rebuilt.layout, to.layout);
            assert!(rebuilt.bytes == to.bytes);
        }
        Ok(())
    }

    #[test]
    fn probes_cannot_hide_edits_or_mistake_page_headers_for_unchanged_content() -> Result<()> {
        let source = sample(noise(128 * 8192 + 7, 9));
        let mut changed = sample(source.bytes.clone());
        // Outside the first probe, at a scratch buffer boundary and in the final tail.
        for at in [91, (128 << 10) - 1, 128 << 10, source.bytes.len() - 1] {
            changed.bytes[at] ^= 7;
        }
        let delta = patch(&source, &changed)?;
        assert!(delta.len() < 1024);
        assert!(replay(&source, &delta)?.bytes == changed.bytes);
        for page in changed.bytes.chunks_exact_mut(8192) {
            page[64..].rotate_left(4096);
        }
        let delta = patch(&source, &changed)?;
        assert!(delta.len() < changed.bytes.len() / 10);
        assert!(replay(&source, &delta)?.bytes == changed.bytes);
        Ok(())
    }

    #[test]
    fn replaced_compressed_sections_and_empty_or_short_tails() -> Result<()> {
        let a = bundle(&noise((1 << 20) + 1, 10), b"abc", b"");
        let b = bundle(&noise((1 << 20) + 9, 11), b"defgh", b"x");
        for (from, to) in [(&a, &b), (&b, &a)] {
            let delta = patch(from, to)?;
            assert!(delta.len() < to.bytes.len() + 2048);
            assert!(replay(from, &delta)?.bytes == to.bytes);
        }
        // Propagate a failed writer, including failure at the final flush.
        assert!(diff::encode(&a, &b, &mut [0; 20][..]).is_err());
        let tiny = sample(vec![1]);
        assert!(diff::encode(&tiny, &tiny, &mut [0; 1][..]).is_err());
        Ok(())
    }

    fn picture(blocks: [u8; 3]) -> Result<(State, Vec<u8>)> {
        let mut bytes = b"runtime".to_vec();
        let offset = bytes.len();
        for value in blocks {
            bytes.extend(zstd::bulk::compress(&vec![value; blocks::BLOCK], 18)?);
        }
        let plain = blocks.len() * blocks::BLOCK;
        let layout = Layout {
            offset,
            packed: bytes.len() - offset,
            plain,
            total: offset + plain + 4,
        };
        bytes.extend(b"tail");
        let mut file = tempfile::tempfile()?;
        file.write_all(&bytes)?;
        file.rewind()?;
        Ok((State::image(file, layout)?, bytes))
    }

    #[test]
    fn retain_only_frames_preserved_by_every_hop() -> Result<()> {
        let (a, _) = picture([7, 2, 3])?;
        let (b, _) = picture([7, 5, 3])?;
        let (c, expected) = picture([7, 5, 4])?;
        let mid = replay(&a, &patch(&a, &b)?)?;
        assert!(mid.frames[0].is_some() && mid.frames[1].is_none() && mid.frames[2].is_some());
        let result = replay(&mid, &patch(&b, &c)?)?;
        assert!(result.frames[0].is_some() && result.frames[1..].iter().all(Option::is_none));
        let mut out = Vec::new();
        result.write(&mut out, |_, _| Ok(()))?;
        assert_eq!(out, expected);
        Ok(())
    }

    #[test]
    fn replays_insertions_relocations_and_truncation() -> Result<()> {
        let source = sample(noise(250_000, 42));
        let mut data = source.bytes.clone();
        data.splice(0..47, [1, 2, 3]);
        data.splice(8191..8195, vec![42; 8000]);
        data[25_000..60_000].rotate_left(11_111);
        data.truncate(240_000);
        let changed = sample(data);
        let delta = patch(&source, &changed)?;
        assert!(delta.len() < changed.bytes.len() / 10);
        assert_eq!(replay(&source, &delta)?.bytes, changed.bytes);
        assert!(replay(&changed, &delta).is_err());
        assert!(replay(&source, &delta[..delta.len() - 1]).is_err());
        let tiny = sample(vec![0; 3]);
        assert_eq!(
            replay(&tiny, &patch(&tiny, &changed)?)?.bytes,
            changed.bytes
        );
        assert_eq!(
            replay(&changed, &patch(&changed, &tiny)?)?.bytes,
            tiny.bytes
        );
        Ok(())
    }
}
