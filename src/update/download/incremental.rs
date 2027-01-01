//! A chain is only a download optimization. Work in anonymous files and
//! private memory, keeping the normal release verification and installer.
use super::*;
use crate::update::blocks::{Header, State};
use std::{
    io::BufReader,
    ops::Range,
    os::unix::fs::FileExt,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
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
    ready: Vec<mpsc::Sender<File>>,
    stopped: &AtomicBool,
) -> Result<()> {
    let bundle = item.bundle.as_ref().context("Missing update bundle")?;
    let jobs = ranges(item.patches.iter().map(|p| p.size), true);
    let pending: Vec<_> = (0..item.patches.len())
        .map(|i| AtomicUsize::new(jobs.iter().filter(|(index, _)| *index == i).count()))
        .collect();
    let agent = client(60 * 10);
    let files: Vec<_> = item
        .patches
        .iter()
        .map(|_| tempfile::tempfile_in(&slot.dir))
        .collect::<io::Result<_>>()?;
    let next = AtomicUsize::new(0);
    let received = AtomicU64::new(0);
    let total = item.download_size();
    let start = Instant::now();
    let work = || -> Result<()> {
        let mut buffer = vec![0; 128 * 1024];
        while let Some((i, range)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
            if stopped.load(Ordering::Relaxed) || cancel.exists() {
                break;
            }
            let patch = &item.patches[*i];
            // The HTTP offset is relative to the whole bundle. Writes are
            // relative to this patch's private file, even for a split patch.
            let start = patch.offset + range.start;
            let end = patch.offset + range.end;
            let (mut input, origin) = open_range(
                &agent,
                patches::FILE,
                &bundle.sha256,
                bundle.size,
                start..end,
            )?;
            ensure!(origin == start, "Server ignored the update range");
            let mut pos = range.start;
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
            // The last range to finish releases the patch to the verifier.
            // Writes use pwrite, so the reader's cursor is independent.
            if pending[*i].fetch_sub(1, Ordering::AcqRel) == 1 {
                ready[*i]
                    .send(files[*i].try_clone()?)
                    .map_err(|_| anyhow::anyhow!("Update verification stopped"))?;
            }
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
    Ok(())
}

fn source(format: Format) -> Result<State> {
    let current = Source::detect()?;
    ensure!(current.format == format, "Different installation format");
    let app = install::regular(&current.path, MAX_ASSET)?;
    match format {
        Format::AppImage => State::appimage(app),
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

// Prepare and hash the local bytes during the HTTP handshake. Each link
// has its own one-shot channel: a slow earlier range never serializes the
// remaining downloads. A failed sender drops its channel and wakes replay.
fn replay(
    item: &Release,
    ready: Vec<mpsc::Receiver<File>>,
    cancel: &Path,
    mut state: State,
    completed: &AtomicUsize,
) -> Result<State> {
    ensure!(ready.len() == item.patches.len());
    for (i, (patch, receiver)) in item.patches.iter().zip(ready).enumerate() {
        let mut input = receiver.recv().context("Incomplete update")?;
        ensure!(!cancel.exists(), "Download cancelled");
        verify_file(&mut input, patch.size, &patch.sha256)?;
        let mut stream = zstd::Decoder::new(input)?;
        stream.window_log_max(25)?;
        let mut reader = BufReader::new(stream);
        let header = Header::read(&mut reader)?;
        state = state.apply(&header, &mut reader, || cancel.exists())?;
        completed.store(i + 1, Ordering::Relaxed);
    }
    Ok(state)
}

fn pipeline(
    item: &Release,
    cancel: &Path,
    report: &mut Report,
    base: impl FnOnce() -> Result<State> + Send,
    receive: impl FnOnce(Vec<mpsc::Sender<File>>, &AtomicBool, &mut Report) -> Result<()>,
) -> Result<State> {
    let (send, ready) = (0..item.patches.len()).map(|_| mpsc::channel()).unzip();
    let completed = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    thread::scope(|scope| {
        let done = &completed;
        let stop = &stopped;
        let builder = thread::Builder::new()
            .name("update-replay".into())
            .spawn_scoped(scope, move || {
                let result = base().and_then(|state| replay(item, ready, cancel, state, done));
                if result.is_err() {
                    stop.store(true, Ordering::Relaxed);
                }
                result
            })?;
        let network = receive(send, &stopped, report);
        if network.is_ok() && !cancel.exists() {
            let parts = item.patches.len();
            let next = (completed.load(Ordering::Relaxed) + 1).min(parts);
            report(format!("Checking update {next} of {parts}"), Some(83), None)?;
        }
        let state = builder
            .join()
            .map_err(|_| anyhow::anyhow!("Update verification stopped"))?;
        network?;
        state
    })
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
    let state = pipeline(
        item,
        cancel,
        report,
        || source(item.format),
        |send, stopped, report| fetch(slot, item, cancel, report, send, stopped),
    )?;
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
    use crate::update::blocks::MAGIC;

    fn state(text: &[u8]) -> Result<State> {
        State::native(text, text.len() as u64, &b"launcher"[..], 8)
    }

    fn hop(from: &State, to: &State, index: u8) -> Result<(patches::Patch, File)> {
        let header = serde_json::to_vec(&Header {
            old: from.layout,
            new: to.layout,
            before: from.digest(),
            after: to.digest(),
            reuse: vec![],
        })?;
        let mut out = zstd::Encoder::new(Vec::new(), 1)?;
        out.write_all(MAGIC)?;
        out.write_all(&(header.len() as u32).to_le_bytes())?;
        out.write_all(&header)?;
        out.write_all(&(to.bytes().len() as u32).to_le_bytes())?;
        out.write_all(&u32::MAX.to_le_bytes())?;
        out.write_all(to.bytes())?;
        let bytes = out.finish()?;
        let mut file = tempfile::tempfile()?;
        file.write_all(&bytes)?;
        Ok((
            patches::Patch {
                from: format!("{index:040x}"),
                to: format!("{:040x}", index + 1),
                offset: 0,
                size: bytes.len() as u64,
                sha256: encode(&Sha256::digest(&bytes)),
            },
            file,
        ))
    }

    #[test]
    fn pipeline_prepares_before_delivery_and_applies_hops_as_they_arrive() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cancel = dir.path().join("cancel");
        let (a, b, c) = (state(b"before")?, state(b"during")?, state(b"after")?);
        let (first, part1) = hop(&a, &b, 0)?;
        let (mut second, part2) = hop(&b, &c, 1)?;
        second.offset = first.size;
        let release = Release {
            format: Format::Native,
            target: target().to_owned(),
            revision: second.to.clone(),
            sha256: "a".repeat(64),
            size: 10000,
            bundle: Some(patches::Bundle {
                size: first.size + second.size,
                sha256: "b".repeat(64),
            }),
            patches: vec![first, second],
        };
        let mut report = |_: String, _: Option<u8>, _: Option<String>| Ok(());
        let (prepared, started) = mpsc::channel();
        let rebuilt = pipeline(
            &release,
            &cancel,
            &mut report,
            || {
                prepared.send(())?;
                Ok(a)
            },
            |send, _, _| {
                started.recv_timeout(Duration::from_secs(3))?;
                // Finish out of order, preserving application order.
                send[1].send(part2.try_clone()?)?;
                send[0].send(part1.try_clone()?)?;
                Ok(())
            },
        )?;
        assert_eq!(rebuilt.bytes(), c.bytes());
        let done = AtomicUsize::new(0);
        thread::scope(|scope| -> Result<()> {
            let (send1, rx1) = mpsc::channel();
            let (send2, rx2) = mpsc::channel();
            let task =
                scope.spawn(|| replay(&release, vec![rx1, rx2], &cancel, state(b"before")?, &done));
            send1.send(part1)?;
            let deadline = Instant::now() + Duration::from_secs(3);
            while done.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
                thread::park_timeout(Duration::from_millis(1));
            }
            assert_eq!(done.load(Ordering::Relaxed), 1);
            send2.send(part2)?;
            assert_eq!(task.join().unwrap()?.bytes(), c.bytes());
            Ok(())
        })?;
        // Losing a sender must not leave the verifier asleep on an empty channel.
        assert!(
            pipeline(
                &release,
                &cancel,
                &mut report,
                || state(b"before"),
                |_, _, _| bail!("Lost connection")
            )
            .is_err()
        );
        Ok(())
    }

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
