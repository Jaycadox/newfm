//! A chain is only a download optimization. Work in anonymous files and
//! private memory, keeping the normal release verification and installer.
use super::*;
use crate::update::blocks::{Header, State};
use sections::{Inbox, Outbox};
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
    ready: Vec<Outbox>,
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
            let parts = &ready[*i];
            // Split requests always begin on eighths of the input. Each
            // checkpoint therefore has exactly one writer, including odd sizes.
            let mut section = 0;
            if parts.len() > 1 {
                section = (0..parts.len())
                    .find(|&n| sections::boundary(patch.size, n) == range.start)
                    .context("Unaligned update range")?;
            }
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
                while parts.len() > 1
                    && section < parts.len()
                    && sections::boundary(patch.size, section + 1) <= pos
                {
                    parts[section]
                        .send(files[*i].try_clone()?)
                        .map_err(|_| anyhow::anyhow!("Update verification stopped"))?;
                    section += 1;
                }
            }
            ensure!(
                input.read(&mut [0])? == 0,
                "Update exceeds the expected length"
            );
            // Without checkpoints only the last range can release the patch.
            // Writes use pwrite, so the reader's cursor is independent.
            if parts.len() == 1 && pending[*i].fetch_sub(1, Ordering::AcqRel) == 1 {
                parts[0]
                    .send(files[*i].try_clone()?)
                    .map_err(|_| anyhow::anyhow!("Update verification stopped"))?;
            }
        }
        Ok(())
    };
    thread::scope(|scope| -> Result<()> {
        let (sender, rx) = mpsc::channel();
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
// and each authenticated section has an independent channel. A failed
// sender drops its channel, waking replay even on a lost connection.
fn replay(
    item: &Release,
    ready: Vec<Inbox>,
    cancel: &Path,
    mut state: State,
    completed: &AtomicUsize,
    out: impl Write,
    progress: impl FnMut(usize, usize) -> Result<()>,
) -> Result<()> {
    ensure!(ready.len() == item.patches.len());
    let bundle = item.bundle.as_ref().context("Missing update bundle")?;
    for (i, (patch, receiver)) in item.patches.iter().zip(ready).enumerate() {
        ensure!(!cancel.exists(), "Download cancelled");
        let input = sections::open(receiver, patch, &bundle.prefixes)?;
        let mut stream = zstd::Decoder::new(input)?;
        stream.window_log_max(25)?;
        let mut reader = BufReader::new(stream);
        let header = Header::read(&mut reader)?;
        if i + 1 == item.patches.len() {
            return state.rebuild(&header, &mut reader, out, || cancel.exists(), progress);
        }
        state = state.apply(&header, &mut reader, || cancel.exists())?;
        completed.store(i + 1, Ordering::Relaxed);
    }
    bail!("Missing update patch")
}

#[cfg(feature = "ui-test")]
fn hold_for_cancel(cancel: &Path) -> Result<()> {
    // A rebuild can finish between two input frames. Only the explicit UI
    // cancellation fixture holds the first batch until the real click.
    if let Some(dir) = fixture() {
        let hold = dir.join("hold-rebuild");
        let start = Instant::now();
        while hold.exists() && !cancel.exists() {
            ensure!(
                start.elapsed() < Duration::from_secs(10),
                "Timed out waiting for Cancel"
            );
            thread::sleep(Duration::from_millis(10));
        }
        ensure!(!cancel.exists(), "Download cancelled");
    }
    Ok(())
}

fn pipeline(
    item: &Release,
    cancel: &Path,
    report: &mut Report,
    out: impl Write + Send,
    base: impl FnOnce() -> Result<State> + Send,
    receive: impl FnOnce(Vec<Outbox>, &AtomicBool, &mut Report) -> Result<()>,
) -> Result<()> {
    let checkpoints = item.bundle.as_ref().is_some_and(|b| !b.prefixes.is_empty());
    let (send, ready) = (0..item.patches.len())
        .map(|i| sections::pipe(checkpoints && i + 1 == item.patches.len()))
        .unzip();
    let completed = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let (tx, progress) = mpsc::channel();
    thread::scope(|scope| {
        let done = &completed;
        let stop = &stopped;
        let builder = thread::Builder::new()
            .name("update-replay".into())
            .spawn_scoped(scope, move || {
                let mut last = None;
                let notify = |n: usize, total: usize| {
                    let pct = (84 + n * 15 / total) as u8;
                    if last != Some(pct) {
                        tx.send(pct)?;
                        #[cfg(feature = "ui-test")]
                        if last.is_none() {
                            hold_for_cancel(cancel)?;
                        }
                        last = Some(pct);
                    }
                    Ok(())
                };
                let result =
                    base().and_then(|state| replay(item, ready, cancel, state, done, out, notify));
                if result.is_err() {
                    stop.store(true, Ordering::Relaxed);
                }
                result
            })?;
        let network = receive(send, &stopped, report);
        if network.is_ok() && !cancel.exists() {
            // The builder can already be partway through, or even finished.
            // Coalesce work done during transfer instead of animating a backlog.
            let parts = item.patches.len();
            let next = (completed.load(Ordering::Relaxed) + 1).min(parts);
            if let Ok(pct) = progress.try_recv() {
                report(
                    "Rebuilding release…".into(),
                    Some(progress.try_iter().last().unwrap_or(pct)),
                    None,
                )?;
            } else {
                report(format!("Checking update {next} of {parts}"), Some(83), None)?;
            }
            for pct in progress {
                report("Rebuilding release…".into(), Some(pct), None)?;
            }
        }
        let result = builder
            .join()
            .map_err(|_| anyhow::anyhow!("Update verification stopped"))?;
        network?;
        result
    })
}

// Send offsets, never copies of the output. At most one notification per
// MiB plus the final tail. The verifier reads back only completed writes.
struct Staging<'a> {
    file: &'a File,
    size: u64,
    pos: u64,
    sent: u64,
    ready: mpsc::Sender<u64>,
}
impl Write for Staging<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.size - self.pos {
            return Err(io::Error::other("Rebuilt update exceeds the expected size"));
        }
        let n = self.file.write(bytes)?;
        self.pos += n as u64;
        if self.pos - self.sent >= 1 << 20 || self.pos == self.size {
            self.ready
                .send(self.pos)
                .map_err(|_| io::Error::other("Update verification stopped"))?;
            self.sent = self.pos;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn stage(file: &File, item: &Release, build: impl FnOnce(Staging<'_>) -> Result<()>) -> Result<()> {
    let (ready, written) = mpsc::channel();
    thread::scope(|scope| {
        let verifier = thread::Builder::new()
            .name("update-sha256".into())
            .spawn_scoped(scope, move || {
                verify_written(file, item.size, &item.sha256, written)
            })?;
        build(Staging {
            file,
            size: item.size,
            pos: 0,
            sent: 0,
            ready,
        })?;
        file.sync_all()?;
        verifier
            .join()
            .map_err(|_| anyhow::anyhow!("Update verification stopped"))?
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
    let temp = tempfile::NamedTempFile::new_in(&slot.dir)?;
    stage(temp.as_file(), item, |out| {
        pipeline(
            item,
            cancel,
            report,
            out,
            || source(item.format),
            |send, stopped, report| fetch(slot, item, cancel, report, send, stopped),
        )?;
        report("Verifying SHA-256…".into(), Some(99), None)
    })?;
    ensure!(!cancel.exists(), "Download cancelled");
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

    #[test]
    fn staged_readback_checks_the_actual_file_and_every_tail_byte() -> Result<()> {
        let data = vec![73; (2 << 20) + 137];
        let item = Release {
            format: Format::Native,
            target: target().to_owned(),
            revision: "b".repeat(40),
            sha256: encode(&Sha256::digest(&data)),
            size: data.len() as u64,
            patches: vec![],
            bundle: None,
        };
        let save = |data: &[u8]| {
            let file = tempfile::tempfile()?;
            stage(&file, &item, |mut out| {
                for part in data.chunks(65_539) {
                    out.write_all(part)?;
                }
                Ok(())
            })
        };
        save(&data)?;
        assert!(save(&data[..data.len() - 1]).is_err());
        let mut changed = data;
        *changed.last_mut().unwrap() ^= 1;
        assert!(save(&changed).is_err());
        changed.push(0);
        assert!(save(&changed).is_err());
        // Write different bytes directly before notifying the reader.
        let file = tempfile::tempfile()?;
        let result = stage(&file, &item, |mut out| {
            out.write_all(&[73; 4])?;
            file.write_all_at(b"edit", 0)?;
            out.write_all(&vec![73; item.size as usize - 4])?;
            Ok(())
        });
        assert!(result.unwrap_err().to_string().contains("SHA-256"));
        Ok(())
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
                prefixes: String::new(),
                sha256: "b".repeat(64),
            }),
            patches: vec![first, second],
        };
        let mut report = |_: String, _: Option<u8>, _: Option<String>| Ok(());
        let (prepared, started) = mpsc::channel();
        let mut rebuilt = Vec::new();
        pipeline(
            &release,
            &cancel,
            &mut report,
            &mut rebuilt,
            || {
                prepared.send(())?;
                Ok(a)
            },
            |send, _, _| {
                started.recv_timeout(Duration::from_secs(3))?;
                // Finish out of order, preserving application order.
                send[1][0].send(part2.try_clone()?)?;
                send[0][0].send(part1.try_clone()?)?;
                Ok(())
            },
        )?;
        assert_eq!(zstd::decode_all(rebuilt.as_slice())?, c.bytes());
        let done = AtomicUsize::new(0);
        thread::scope(|scope| -> Result<()> {
            let (send1, rx1) = sections::pipe(false);
            let (send2, rx2) = sections::pipe(false);
            let mut bytes = Vec::new();
            let task = scope.spawn(|| {
                replay(
                    &release,
                    vec![rx1, rx2],
                    &cancel,
                    state(b"before")?,
                    &done,
                    &mut bytes,
                    |_, _| Ok(()),
                )?;
                Ok::<_, anyhow::Error>(bytes)
            });
            send1[0].send(part1)?;
            let deadline = Instant::now() + Duration::from_secs(3);
            while done.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
                thread::park_timeout(Duration::from_millis(1));
            }
            assert_eq!(done.load(Ordering::Relaxed), 1);
            send2[0].send(part2)?;
            assert_eq!(
                zstd::decode_all(task.join().unwrap()?.as_slice())?,
                c.bytes()
            );
            Ok(())
        })?;
        // Losing a sender must not leave the verifier asleep on an empty channel.
        assert!(
            pipeline(
                &release,
                &cancel,
                &mut report,
                io::sink(),
                || state(b"before"),
                |_, _, _| bail!("Lost connection")
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn writes_the_program_before_the_last_half_of_a_single_patch_arrives() -> Result<()> {
        use crate::update::blocks::{Layout, PROGRAM_LEVEL};
        // A tiny executable followed by incompressible libraries. Do not
        // release the second half until we see the program on disk.
        let prefix = b"runtime";
        let program = vec![0x71; 4096];
        let frame = zstd::bulk::compress(&program, PROGRAM_LEVEL)?;
        let mut bytes = [prefix.as_slice(), &program].concat();
        let mut seed = 827u32;
        for _ in 0..(1 << 20) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            bytes.push((seed >> 24) as u8);
        }
        let layout = Layout {
            offset: prefix.len(),
            packed: frame.len(),
            plain: program.len(),
            total: bytes.len(),
        };
        let before = State::new(layout, vec![0; layout.total], vec![]);
        let after = State::new(layout, bytes, vec![]);
        let (patch, file) = hop(&before, &after, 0)?;
        let mut input = vec![0; patch.size as usize];
        file.read_exact_at(&mut input, 0)?;
        let prefixes = (1..patches::SEGMENTS)
            .map(|i| {
                encode(&Sha256::digest(
                    &input[..sections::boundary(patch.size, i) as usize],
                ))
            })
            .collect();
        let release = Release {
            format: Format::AppImage,
            target: target().to_owned(),
            revision: patch.to.clone(),
            sha256: "a".repeat(64),
            size: layout.total as u64,
            bundle: Some(patches::Bundle {
                size: patch.size,
                prefixes,
                sha256: patch.sha256.clone(),
            }),
            patches: vec![patch],
        };
        let dir = tempfile::tempdir()?;
        let mut output = tempfile::tempfile()?;
        let seen = output.try_clone()?;
        let mut expected = [prefix.as_slice(), &frame].concat();
        pipeline(
            &release,
            &dir.path().join("cancel"),
            &mut |_, _, _| Ok(()),
            &mut output,
            || Ok(before),
            |send, _, _| {
                let (start, end) = send[0].split_at(patches::SEGMENTS / 2);
                for section in start.iter().rev() {
                    section.send(file.try_clone()?)?;
                }
                let deadline = Instant::now() + Duration::from_secs(3);
                while seen.metadata()?.len() < expected.len() as u64 && Instant::now() < deadline {
                    thread::park_timeout(Duration::from_millis(1));
                }
                let mut got = vec![0; expected.len()];
                seen.read_exact_at(&mut got, 0)?;
                assert_eq!(got, expected);
                for section in end.iter().rev() {
                    section.send(file.try_clone()?)?;
                }
                Ok(())
            },
        )?;
        expected.extend(&after.bytes()[prefix.len() + program.len()..]);
        output.rewind()?;
        let mut rebuilt = Vec::new();
        output.read_to_end(&mut rebuilt)?;
        assert_eq!(rebuilt.len(), expected.len());
        assert!(rebuilt == expected);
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
                    assert!(
                        (0..=patches::SEGMENTS)
                            .any(|j| sections::boundary(sizes[index], j) == part.start)
                    );
                    assert_eq!(seen[index], part.start);
                    assert!(!part.is_empty() && part.end <= sizes[index]);
                    seen[index] = part.end;
                }
                assert_eq!(seen, sizes);
            }
        }
    }
}
