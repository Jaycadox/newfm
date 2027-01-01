//! A chain is only a download optimization. Work in anonymous files and
//! private memory, keeping the normal release verification and installer.
use super::*;
use crate::update::blocks::{Header, State};
use std::{
    io::BufReader,
    ops::Range,
    os::unix::fs::FileExt,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    thread,
};

const PARALLEL: usize = 4;
const SPLIT: u64 = 2 << 20;

fn ranges(sizes: impl Iterator<Item = u64>, split: bool) -> Vec<(usize, Range<u64>)> {
    let mut parts: Vec<_> = sizes.enumerate().map(|(i, n)| (i, 0..n)).collect();
    // Usually one request per link. Split a large single update as well,
    // without making additional requests for tiny files.
    while split && parts.len() < PARALLEL {
        let Some((i, _)) = parts
            .iter()
            .enumerate()
            .filter(|(_, (_, r))| r.end - r.start >= SPLIT)
            .max_by_key(|(_, (_, r))| r.end - r.start)
        else {
            break;
        };
        let (index, r) = &mut parts[i];
        let right = (r.start + r.end) / 2..r.end;
        r.end = right.start;
        let id = *index;
        parts.push((id, right));
    }
    parts
}

fn fetch(
    slot: &Slot,
    item: &Release,
    cancel: &Path,
    report: &mut Report,
    split: bool,
) -> Result<Vec<File>> {
    let jobs = ranges(item.patches.iter().map(|p| p.size), split);
    let agent = client(60 * 10);
    let files: Vec<_> = item
        .patches
        .iter()
        .map(|_| tempfile::tempfile_in(&slot.dir))
        .collect::<io::Result<_>>()?;
    let next = AtomicUsize::new(0);
    let received = AtomicU64::new(0);
    let stopped = AtomicBool::new(false);
    let total = item.download_size();
    let start = Instant::now();
    let work = || -> Result<()> {
        let mut buffer = vec![0; 128 * 1024];
        while let Some((i, range)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
            if stopped.load(Ordering::Relaxed) || cancel.exists() {
                break;
            }
            let patch = &item.patches[*i];
            let name = patch.name(item.format);
            let (mut input, mut pos) =
                open_range(&agent, &name, &patch.sha256, patch.size, range.clone())?;
            ensure!(pos == range.start, "Server ignored the update range");
            while pos < range.end {
                if stopped.load(Ordering::Relaxed) || cancel.exists() {
                    return Ok(());
                }
                let cap = buffer.len().min((range.end - pos) as usize);
                let n = input.read(&mut buffer[..cap])?;
                ensure!(n > 0, "Incomplete update patch");
                files[*i].write_all_at(&buffer[..n], pos)?;
                pos += n as u64;
                received.fetch_add(n as u64, Ordering::Relaxed);
            }
            ensure!(
                input.read(&mut [0])? == 0,
                "Update exceeds the expected length"
            );
        }
        Ok(())
    };
    thread::scope(|scope| -> Result<()> {
        let (sender, rx) = std::sync::mpsc::channel();
        for _ in 0..jobs.len().min(PARALLEL) {
            let tx = sender.clone();
            let task = &work;
            thread::Builder::new()
                .name("update-range".into())
                .spawn_scoped(scope, move || {
                    let _ = tx.send(task());
                })?;
        }
        drop(sender);
        let mut result = Ok(());
        loop {
            use std::sync::mpsc::RecvTimeoutError;
            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(Err(err)) => {
                    result = Err(err);
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => break,
                _ => {}
            }
            if cancel.exists() {
                break;
            }
            let n = received.load(Ordering::Relaxed);
            let elapsed = start.elapsed();
            let speed = (elapsed.as_millis() > 90)
                .then(|| format!("{}/s", bytes((n as f64 / elapsed.as_secs_f64()) as u64)));
            result = report(
                format!("Update · {} / {}", bytes(n), bytes(total)),
                Some((n * 82 / total) as u8),
                speed,
            );
            if result.is_err() {
                break;
            }
        }
        stopped.store(true, Ordering::Relaxed);
        result
    })?;
    ensure!(
        !cancel.exists() && received.load(Ordering::Relaxed) == total,
        "Download stopped"
    );
    Ok(files)
}

fn source(header: &Header, format: Format) -> Result<State> {
    let current = Source::detect()?;
    ensure!(current.format == format, "Different installation format");
    let app = install::regular(&current.path, MAX_ASSET)?;
    match format {
        Format::AppImage => State::image(app, header.old),
        Format::Native => {
            let small = install::regular(
                current
                    .companion
                    .as_deref()
                    .context("Missing release launcher")?,
                8 << 20,
            )?;
            let (n, m) = (app.metadata()?.len(), small.metadata()?.len());
            State::native(app, n, small, m)
        }
    }
}

fn replay(
    item: &Release,
    files: Vec<File>,
    cancel: &Path,
    report: &mut Report,
    base: impl Fn(&Header, Format) -> Result<State>,
) -> Result<State> {
    let mut current = None;
    let parts = item.patches.len();
    ensure!(files.len() == parts);
    for (i, (patch, mut input)) in item.patches.iter().zip(files).enumerate() {
        ensure!(!cancel.exists(), "Download cancelled");
        report(
            format!("Checking update {} of {}", i + 1, parts),
            Some((82 + 6 * i / parts) as u8),
            None,
        )?;
        verify_file(&mut input, patch.size, &patch.sha256)?;
        let mut stream = zstd::Decoder::new(input)?;
        stream.window_log_max(25)?;
        let mut reader = BufReader::new(stream);
        let header = Header::read(&mut reader)?;
        let state = match current.take() {
            None => base(&header, item.format)?,
            Some(state) => state,
        };
        current = Some(state.apply(&header, &mut reader, || cancel.exists())?);
    }
    current.context("No update path")
}

pub(super) fn download(
    slot: &Slot,
    item: &Release,
    cancel: &Path,
    report: &mut Report,
) -> Result<()> {
    let count = item.patches.len();
    let label = if count == 1 {
        "Fetching smaller update".to_owned()
    } else {
        format!("Fetching {count} updates")
    };
    report(
        format!("{label} · {}", bytes(item.download_size())),
        Some(0),
        None,
    )?;
    let split = count < PARALLEL && item.patches.iter().any(|p| p.size >= SPLIT);
    let files = match fetch(slot, item, cancel, report, split) {
        Ok(files) => files,
        Err(_) if split && !cancel.exists() => fetch(slot, item, cancel, report, false)?,
        Err(err) => return Err(err),
    };
    let state = replay(item, files, cancel, report, source)?;
    let mut temp = tempfile::NamedTempFile::new_in(&slot.dir)?;
    let mut last = None;
    state.write(temp.as_file_mut(), |n, total| {
        ensure!(!cancel.exists(), "Download cancelled");
        let pct = (88 + n * 11 / total) as u8;
        if last != Some(pct) {
            report("Rebuilding release…".into(), Some(pct), None)?;
            last = Some(pct);
        }
        Ok(())
    })?;
    report("Verifying SHA-256…".into(), Some(99), None)?;
    hash(temp.as_file_mut(), item)?;
    ensure!(!cancel.exists(), "Download cancelled");
    temp.as_file().sync_all()?;
    temp.persist(slot.path("part"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges_cover_each_asset_once_and_only_split_large_transfers() {
        for sizes in [
            vec![1],
            vec![SPLIT - 1],
            vec![SPLIT],
            vec![SPLIT * 4 + 1],
            vec![1, SPLIT * 3 + 7, 57],
            vec![SPLIT * 2; 10],
        ] {
            for split in [true, false] {
                let mut work = ranges(sizes.iter().copied(), split);
                assert!(work.len() <= sizes.len().max(PARALLEL));
                if !split || sizes.iter().all(|&n| n < SPLIT) {
                    assert_eq!(work.len(), sizes.len());
                } else if sizes.len() < PARALLEL {
                    assert!(work.len() > sizes.len());
                }
                work.sort_by_key(|(index, r)| (*index, r.start));
                let mut seen = vec![0; sizes.len()];
                for (index, part) in work {
                    assert_eq!(seen[index], part.start);
                    assert!(!part.is_empty() && part.end <= sizes[index]);
                    seen[index] = part.end;
                }
                assert_eq!(seen, sizes);
            }
        }
    }
}
