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
    let header = Header {
        old: old.layout,
        new: new.layout,
        before: old.digest(),
        after: new.digest(),
    };
    let data = serde_json::to_vec(&header)?;
    let mut output = zstd::Encoder::new(Vec::new(), 8)?;
    output.write_all(blocks::MAGIC)?;
    output.write_all(&(data.len() as u32).to_le_bytes())?;
    output.write_all(&data)?;
    output.write_all(&diff::encode(&old.bytes, &new.bytes))?;
    Ok(output.finish()?)
}
fn replay(old: &State, patch: &[u8]) -> Result<State> {
    let mut data = zstd::Decoder::new(Cursor::new(patch))?;
    data.window_log_max(25)?;
    let mut input = BufReader::new(data);
    let header = Header::read(&mut input)?;
    old.apply(&header, &mut input, || false)
}
fn confirm(new: &State, asset: &Path) -> Result<()> {
    let mut out = Vec::new();
    new.write(&mut out, |_, _| Ok(()))?;
    ensure!(
        out == fs::read(asset)?,
        "The updated file did not match {}",
        asset.display()
    );
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let args = args.iter().map(Path::new).collect::<Vec<_>>();
    match args.as_slice() {
        [mode, dir, out] if *mode == Path::new("native") => {
            native(dir)?.write(File::create(out)?, |_, _| Ok(()))
        }
        [mode, asset] if *mode == Path::new("check") => confirm(&load(asset)?, asset),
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
        _ => bail!("Expected native DIR DEST or diff BASE NEW RELEASE DEST"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(bytes: Vec<u8>) -> State {
        let n = bytes.len();
        State {
            layout: Layout {
                offset: 0,
                packed: 0,
                plain: n,
                total: n,
            },
            bytes,
        }
    }

    #[test]
    fn replays_insertions_relocations_and_truncation() -> Result<()> {
        let mut seed = 42u32;
        let source = sample(
            (0..250_000)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 24) as u8
                })
                .collect(),
        );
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
