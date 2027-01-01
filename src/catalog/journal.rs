//! A checkpoint never expires. Record only paths touched since its creation,
//! not file contents or search terms. Replay asks the kernel for current
//! metadata, so duplicate events are harmless and an old event cannot restore
//! a deleted file. A torn final batch is recovered by directory reconciliation.
use super::{changes::Changes, *};
use std::{
    io::{BufReader, BufWriter, Seek},
    time::SystemTime,
};

const MAX_LOG: u64 = 8 << 20;
const MAX_PATH: usize = 64 * 1024;

fn encode(changes: &Changes, out: &mut impl Write) -> Result<()> {
    changes.visit(Path::new(""), &mut |path, listing| {
        let bytes = path.as_os_str().as_bytes();
        ensure!(bytes.len() <= MAX_PATH);
        let size = (bytes.len() as u32) << 1 | u32::from(listing);
        out.write_all(&size.to_le_bytes())?;
        out.write_all(bytes)?;
        Ok(())
    })
}
fn decode(mut input: impl Read, edits: &mut Changes) -> Result<()> {
    let mut bytes = vec![];
    loop {
        let mut tag = [0; 4];
        if input.read(&mut tag[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut tag[1..])?;
        let flags = u32::from_le_bytes(tag);
        let len = (flags >> 1) as usize;
        ensure!(len <= MAX_PATH);
        bytes.resize(len, 0);
        input.read_exact(&mut bytes)?;
        let path = Path::new(OsStr::from_bytes(&bytes));
        ensure!(
            !bytes.contains(&0)
                && path
                    .components()
                    .all(|p| matches!(p, std::path::Component::Normal(_)))
                && path.components().count() <= DEPTH + 2,
            "Invalid change record"
        );
        edits.mark(path, flags & 1 != 0)
    }
}

fn file() -> Result<fs::File> {
    let f = cache::private("changes", OFlags::RDWR | OFlags::CREATE)?;
    f.lock()?;
    Ok(f)
}
pub(super) fn append(edits: &Changes, generation: Generation) -> Result<bool> {
    if !edits.any() {
        return Ok(false);
    }
    let Some(_guard) = generation.guard()? else {
        return Ok(false);
    };
    let mut log = file()?;
    let len = log.seek(std::io::SeekFrom::End(0))?;
    if len >= MAX_LOG {
        return Ok(true);
    }
    let mut w = BufWriter::new(&log);
    encode(edits, &mut w)?;
    w.flush()?;
    Ok(log.metadata()?.len() >= MAX_LOG / 2)
}
pub(super) fn replay(edits: &mut Changes, generation: Generation) -> Result<()> {
    let Some(guard) = generation.guard()? else {
        return Ok(());
    };
    let log = file()?;
    drop(guard);
    decode(BufReader::new(log.take(MAX_LOG + 1024 * 1024)), edits)
}

// Do not drop concurrent changes while the low-priority checkpoint is
// encoding. Keep all hints if the file grew in the meantime.
pub(super) fn checkpoint(
    index: &Catalog,
    since: SystemTime,
    seen: u64,
    generation: Generation,
) -> Result<()> {
    let writer = cache::private("building", OFlags::CREATE | OFlags::RDWR)?;
    writer.try_lock()?;
    // A checkpoint rewrites changed records without re-enumerating files.
    writer.set_len(0)?;
    if index.save(since, generation)?
        && let Some(_guard) = generation.guard()?
    {
        let log = file()?;
        if log.metadata()?.len() == seen {
            log.set_len(0)?;
        }
    }
    Ok(())
}
pub(super) fn length() -> u64 {
    fs::symlink_metadata(cache::directory().join("changes")).map_or(0, |m| m.len())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_are_binary_idempotent_and_cannot_escape() -> Result<()> {
        let mut edits = Changes::default();
        edits.mark(Path::new(OsStr::from_bytes(b"one/data-\xff")), false);
        edits.mark(Path::new("two"), true);
        edits.mark(Path::new("two/a"), false);
        let mut data = vec![];
        encode(&edits, &mut data)?;
        let mut read = Changes::default();
        decode(data.as_slice(), &mut read)?;
        decode(data.as_slice(), &mut read)?;
        let keys = |e: &Changes| -> Result<Vec<(PathBuf, bool)>> {
            let mut found = vec![];
            e.visit(Path::new(""), &mut |path, listing| {
                found.push((path.to_owned(), listing));
                Ok(())
            })?;
            found.sort();
            Ok(found)
        };
        assert_eq!(keys(&edits)?, keys(&read)?);
        assert!(decode(&data[..data.len() - 1], &mut read).is_err());
        for s in ["/outside", "../bad", "a/../../b", "a\0b"] {
            let mut bytes = ((s.len() as u32) << 1).to_le_bytes().to_vec();
            bytes.extend_from_slice(s.as_bytes());
            assert!(decode(&bytes[..], &mut read).is_err());
        }
        Ok(())
    }
}
