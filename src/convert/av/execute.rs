//! Read FFmpeg's progress and diagnostics on the export worker. A helper
//! inheriting a pipe must not keep an export or cancellation alive.
use super::*;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{self, Pid, Signal},
};
use std::os::unix::process::CommandExt;

pub(super) fn execute(
    mut cmd: Command,
    label: String,
    total: f64,
    progress: &Progress,
    base: f32,
    weight: f32,
) -> Result<()> {
    progress.check()?;
    let mut child = cmd
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Install FFmpeg with the desired encoders")?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut msg = Vec::new();
    let mut line = Vec::with_capacity(128);
    let mut buf = [0u8; 8192];
    progress.set(&label, base);
    let status = (|| -> Result<_> {
        loop {
            progress.check()?;
            let mut fds = Vec::with_capacity(2);
            if let Some(pipe) = &stdout {
                fds.push(PollFd::new(pipe, PollFlags::IN));
            }
            if let Some(pipe) = &stderr {
                fds.push(PollFd::new(pipe, PollFlags::IN));
            }
            let timeout = Timespec::try_from(Duration::from_millis(70))?;
            match poll(&mut fds, Some(&timeout)) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            let read_out = stdout.is_some() && !fds[0].revents().is_empty();
            let read_err = stderr.is_some() && !fds.last().unwrap().revents().is_empty();
            drop(fds);
            if read_out {
                let n = stdout.as_mut().unwrap().read(&mut buf)?;
                if n == 0 {
                    stdout = None
                }
                for &b in &buf[..n] {
                    if b == b'\n' {
                        if let Some(value) = line.strip_prefix(b"out_time_us=")
                            && let Ok(seconds) = std::str::from_utf8(value)
                            && let Ok(micros) = seconds.trim().parse::<u64>()
                        {
                            let seconds = micros as f64 / 1e6;
                            let fraction = if total > 0. {
                                (seconds / total).clamp(0., 1.) as f32
                            } else {
                                0.
                            };
                            progress.set(
                                format!("{label} · {seconds:.1} s"),
                                base + fraction * weight,
                            )
                        }
                        line.clear();
                    } else if line.len() < 512 {
                        line.push(b);
                    }
                }
            }
            if read_err {
                let n = stderr.as_mut().unwrap().read(&mut buf)?;
                if n == 0 {
                    stderr = None
                }
                msg.extend_from_slice(&buf[..n.min(4096 - msg.len())]);
            }
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
        }
    })();
    if status.is_err() {
        // The process has not been reaped. Its process group still belongs
        // to this export, even if the encoder itself has just exited.
        if let Some(pid) = Pid::from_raw(child.id() as i32) {
            let _ = process::kill_process_group(pid, Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = status?;
    progress.check()?;
    if !status.success() {
        let diagnostic = String::from_utf8_lossy(&msg);
        let reason = diagnostic.trim();
        if reason.is_empty() {
            bail!("FFmpeg exited with {status}")
        }
        bail!("FFmpeg · {reason}")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn piping_handles_fragmentation_exit_and_cancellation() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "printf out_time_; sleep .04; printf 'us=500000\\n'; sleep .04",
        ]);
        let p = Progress::default();
        execute(cmd, "Testing".into(), 1., &p, 0., 1.).unwrap();
        assert_eq!(p.status().1, 0.5);
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'bad format' >&2; exit 7"]);
        assert!(
            execute(cmd, "Testing".into(), 0., &p, 0., 1.)
                .unwrap_err()
                .to_string()
                .contains("bad format")
        );
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 10 & wait"]);
        let cancel = p.clone();
        let t = std::time::Instant::now();
        let signal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(90));
            cancel.cancel();
        });
        assert!(execute(cmd, "Testing".into(), 0., &p, 0., 1.).is_err());
        signal.join().unwrap();
        assert!(t.elapsed() < Duration::from_secs(2));
    }
}
