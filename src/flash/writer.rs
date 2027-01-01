use super::*;
use std::os::{
    fd::AsRawFd,
    unix::fs::{FileExt, FileTypeExt},
};
const CHUNK: usize = 4 << 20;
fn report(progress: &Progress, label: &str, start: Instant, n: u64, len: u64, from: f32, to: f32) {
    let rate = n as f64 / start.elapsed().as_secs_f64().max(0.001);
    let seconds = ((len - n) as f64 / rate.max(1.)).ceil() as u64;
    progress.set(
        format!(
            "{label}   {} / {}    {}/s    {}:{:02}",
            bytes(n),
            bytes(len),
            bytes(rate as u64),
            seconds / 60,
            seconds % 60
        ),
        from + (to - from) * n as f32 / len as f32,
    );
}
fn aligned(buf: &mut [u8]) -> &mut [u8] {
    let off = buf.as_ptr().align_offset(4096);
    &mut buf[off..off + CHUNK]
}
// Check the device itself where O_DIRECT is available. On other filesystems
// discard clean pages after fsync and re-read the whole image through the fd.
fn cold(file: &File) -> bool {
    let fd = file.as_raw_fd();
    // SAFETY: valid borrowed descriptor, F_GETFL takes no varargs and
    // F_SETFL takes a single int. The descriptor belongs solely to this job.
    unsafe {
        libc::posix_fadvise(fd, 0, 0, libc::POSIX_FADV_DONTNEED);
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_DIRECT) == 0
    }
}
pub(super) fn digest(
    file: &mut File,
    len: u64,
    sector: u64,
    progress: &Progress,
    verify: bool,
) -> Result<blake3::Hash> {
    file.rewind()?;
    if verify {
        if sector > 1 {
            cold(file);
        } else {
            // SAFETY: valid fd, request eviction of the already synced file.
            unsafe {
                libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
            }
        }
    }
    let mut store = vec![0u8; CHUNK + 4096];
    let buf = aligned(&mut store);
    let start = Instant::now();
    let mut hash = blake3::Hasher::new();
    let mut n = 0;
    while n < len {
        progress.check()?;
        let count = (len - n).min(CHUNK as u64);
        let padded = count.next_multiple_of(sector) as usize;
        file.read_exact(&mut buf[..padded])
            .context("Readback failed")?;
        ensure!(
            buf[count as usize..padded].iter().all(|b| *b == 0),
            "Final sector differs"
        );
        hash.update(&buf[..count as usize]);
        n += count;
        if verify {
            report(progress, "Verifying", start, n, len, 0.75, 0.995)
        } else {
            report(progress, "Checking source", start, n, len, 0.0, 0.18)
        }
    }
    Ok(hash.finalize())
}
pub(super) fn copy(
    file: &mut File,
    output: &mut File,
    len: u64,
    sector: u64,
    progress: &Progress,
) -> Result<blake3::Hash> {
    ensure!(
        matches!(sector, 1 | 512 | 4096) && len > 0,
        "Invalid disk geometry"
    );
    progress.check()?;
    output.rewind()?;
    // A stale secondary GPT at the very end of a larger disk can otherwise
    // resurrect an old partition table on some systems.
    let stale = if output.metadata()?.file_type().is_block_device() {
        let end = output.seek(SeekFrom::End(0))?;
        ensure!(end >= len.next_multiple_of(sector), "Target too small");
        output.rewind()?;
        let mut magic = [0u8; 8];
        if end - len.next_multiple_of(sector) >= sector {
            output.read_exact_at(&mut magic, end - sector)?;
        }
        (magic == *b"EFI PART").then_some(end - sector)
    } else {
        None
    };
    let write = (|| -> Result<_> {
        let mut buf = vec![0u8; CHUNK];
        let mut n = 0;
        let mut hash = blake3::Hasher::new();
        let start = Instant::now();
        while n < len {
            progress.check()?;
            let count = (len - n).min(CHUNK as u64);
            file.read_exact(&mut buf[..count as usize])
                .context("Cannot read the complete source image")?;
            hash.update(&buf[..count as usize]);
            let padded = count.next_multiple_of(sector) as usize;
            buf[count as usize..padded].fill(0);
            output
                .write_all(&buf[..padded])
                .context("Cannot write image")?;
            n += count;
            report(progress, "Writing", start, n, len, 0.2, 0.7)
        }
        if let Some(offset) = stale {
            output.write_all_at(&vec![0; sector as usize], offset)?
        }
        Ok(hash.finalize())
    })();
    progress.set("Finishing writes. Keep the drive connected.", 0.72);
    // Cancellation and partial failures must wait for the kernel too.
    output
        .sync_all()
        .context("Drive could not flush all writes")?;
    let expected = write?;
    ensure!(
        digest(output, len, sector, progress, true)? == expected,
        "Readback differs from the original"
    );
    output.sync_all()?;
    Ok(expected)
}
pub(super) fn burn(
    file: &mut File,
    device: &Device,
    ready: &Stamp,
    progress: &Progress,
) -> Result<blake3::Hash> {
    let len = ready.size;
    ensure!(
        device.optical && len.is_multiple_of(2048),
        "Expected an ISO with complete 2048-byte sectors"
    );
    let expected = digest(file, len, 1, progress, false)?;
    file.rewind()?;
    let mut cmd = trusted("xorriso")?;
    cmd.args([
        "-no_rc",
        "-as",
        "cdrecord",
        "-v",
        &format!("dev={}", device.path()),
        &format!("tsize={}s", len / 2048),
        "-data",
        "-",
    ])
    .stdin(file.try_clone()?);
    device.recheck()?;
    ensure!(stamp(file)? == *ready, "Source changed before recording");
    progress.check()?;
    // libburn checks available capacity and closes the session. Interrupting
    // it can leave a write-once disc unusable. Never pass blank/format options.
    progress.set("Finalizing the disc. Keep the drive connected.", 0.32);
    process(
        &mut cmd,
        &Progress::default(),
        Duration::from_secs(14400),
        "Could not finalize disc",
    )?;
    let mut disc = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(device.path())?;
    device.check_disc(&disc)?;
    ensure!(
        stamp(file)? == *ready,
        "Source changed during recording. Check the disc before use."
    );
    ensure!(
        digest(&mut disc, len, 2048, progress, true)? == expected,
        "Disc readback differs"
    );
    Ok(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exercise_sectors_sync_and_corruption() -> Result<()> {
        for sector in [512, 4096] {
            let p = Progress::default();
            let mut src = tempfile::tempfile()?;
            let mut out = tempfile::tempfile()?;
            let data = vec![0x65; CHUNK + 7];
            src.write_all(&data)?;
            src.rewind()?;
            let n = data.len() as u64;
            let expected = copy(&mut src, &mut out, n, sector, &p)?;
            assert_eq!(expected, blake3::hash(&data));
            assert_eq!(out.metadata()?.len(), n.next_multiple_of(sector));
            let bad = vec![0u8; 8192];
            let start = bad.as_ptr().align_offset(4096);
            out.write_all_at(&bad[start..start + 4096], 0)?;
            out.sync_all()?;
            assert_ne!(digest(&mut out, n, sector, &p, true)?, expected);
            p.cancel();
            assert!(copy(&mut src, &mut out, n, sector, &p).is_err());
        }
        Ok(())
    }
}
