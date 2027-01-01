//! Short-lived worker commands. One monotonic deadline covers both pipe I/O
//! and process exit, including a grandchild which inherits a pipe.
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{self, Pid, PidfdFlags, Resource, Rlimit, Signal},
};
use std::{
    io,
    os::{fd::AsFd, unix::process::CommandExt},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub fn limits(cmd: &mut Command, memory: u64, cpu: Option<u64>, file_size: Option<u64>) {
    // Only async-signal-safe resource syscalls between fork and exec. Keep
    // stricter limits inherited from a service manager or outer mesh worker.
    unsafe {
        cmd.pre_exec(move || {
            for (resource, cap) in [
                (Resource::As, Some(memory)),
                (Resource::Cpu, cpu),
                (Resource::Fsize, file_size),
            ] {
                if let Some(cap) = cap {
                    let old = process::getrlimit(resource);
                    let max = cap.min(old.maximum.unwrap_or(cap));
                    process::setrlimit(
                        resource,
                        Rlimit {
                            current: Some(max.min(old.current.unwrap_or(max))),
                            maximum: Some(max),
                        },
                    )?;
                }
            }
            Ok(())
        });
    }
}

/// Native release helpers normally share sealed modules. With no listener
/// (for example when a window exits during spawn) the loader must still
/// be able to populate its anonymous files. Drop the file-size limit to
/// zero before inspecting a preview path, including in this fallback.
pub(crate) fn preview(memory: u64, cpu: Option<u64>) -> Command {
    let mut command = crate::worker::command();
    let limit = Some(0);
    #[cfg(feature = "live-update")]
    let limit = if crate::runtime::compatibility().is_some() {
        command.env("NEWFM_RESTRICT_PREVIEW_IO", "1");
        None
    } else {
        limit
    };
    limits(&mut command, memory, cpu, limit);
    command
}
#[cfg(feature = "live-update")]
pub(crate) fn protect_preview() -> io::Result<()> {
    if std::env::var_os("NEWFM_RESTRICT_PREVIEW_IO").is_some() {
        process::setrlimit(
            Resource::Fsize,
            Rlimit {
                current: Some(0),
                maximum: Some(0),
            },
        )?;
    }
    Ok(())
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}
fn wait_for_input(pipes: &mut [PollFd<'_>], deadline: Instant) -> io::Result<()> {
    loop {
        let wait = Timespec::try_from(remaining(deadline)?).unwrap();
        match poll(pipes, Some(&wait)) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            Ok(_) => return Ok(()),
        }
    }
}

pub(crate) fn ready(fd: &impl AsFd, deadline: Instant) -> io::Result<()> {
    wait_for_input(&mut [PollFd::new(fd, PollFlags::IN)], deadline)
}

// Poll both pipes on the same worker. Either limit can then abort the whole
// group immediately, even if a descendant holds the other pipe open.
fn drain(child: &Child, limit: usize, deadline: Instant) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let out = child.stdout.as_ref().map(AsFd::as_fd);
    let err = child.stderr.as_ref().map(AsFd::as_fd);
    let Some(primary) = out.or(err) else {
        return Ok(Default::default());
    };
    // Diagnostics-only callers receive stderr in the first buffer.
    let mut pipes =
        [primary, err.unwrap_or(primary)].map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN));
    let mut active = if out.is_some() && err.is_some() {
        0..2
    } else {
        0..1
    };
    let mut data = [Vec::new(), Vec::new()];
    let limits = [limit, 256 << 10];
    let mut buf = [0; 16384];
    while !active.is_empty() {
        wait_for_input(&mut pipes[active.clone()], deadline)?;
        for i in active.clone() {
            if pipes[i].revents().is_empty() {
                continue;
            }
            // POLLHUP can arrive alongside the final bytes. Only EOF retires
            // the descriptor from the left or right end of the polling slice.
            match rustix::io::read(&pipes[i], &mut buf[..]) {
                Ok(0) if i == 0 => active.start = 1,
                Ok(0) => active.end = 1,
                Ok(n) if n > limits[i] - data[i].len() => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Helper output exceeded limit",
                    ));
                }
                Ok(n) => data[i].extend_from_slice(&buf[..n]),
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
    let [stdout, stderr] = data;
    Ok((stdout, stderr))
}

fn finish(child: &mut Child, pid: Pid, deadline: Instant) -> io::Result<ExitStatus> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    if let Ok(fd) = process::pidfd_open(pid, PidfdFlags::empty()) {
        ready(&fd, deadline)?;
        return child.wait();
    }
    // Older kernels and containers can lack pidfd_open.
    loop {
        std::thread::sleep(remaining(deadline)?.min(Duration::from_millis(5)));
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
    }
}

pub(crate) fn capture(
    cmd: &mut Command,
    budget: Duration,
    limit: usize,
) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let deadline = Instant::now() + budget;
    let mut child = cmd.process_group(0).spawn()?;
    let pid = Pid::from_raw(child.id() as i32).unwrap();
    let result = (|| {
        let (data, errors) = drain(&child, limit, deadline)?;
        Ok((finish(&mut child, pid, deadline)?, data, errors))
    })();
    if result.is_err() {
        // Signal before reaping, while the child still owns the group ID.
        let _ = process::kill_process_group(pid, Signal::KILL);
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn run(cmd: &mut Command, budget: Duration, limit: usize) -> io::Result<(ExitStatus, Vec<u8>)> {
    capture(cmd, budget, limit).map(|(status, data, _)| (status, data))
}
pub fn output(cmd: &mut Command, seconds: u64, limit: usize) -> Option<Vec<u8>> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let (status, data) = run(cmd, Duration::from_secs(seconds), limit).ok()?;
    status.success().then_some(data)
}

pub fn status(cmd: &mut Command, seconds: u64) -> bool {
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    run(cmd, Duration::from_secs(seconds), 0).is_ok_and(|(s, _)| s.success())
}

pub fn diagnostics(cmd: &mut Command, seconds: u64) -> io::Result<(ExitStatus, Vec<u8>)> {
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    run(cmd, Duration::from_secs(seconds), 256 << 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deadline_includes_inherited_pipe_and_early_eof() {
        for script in ["sleep 5 & exit 0", "exec 1>&-; sleep 5"] {
            let start = Instant::now();
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script]).stdout(Stdio::piped());
            assert_eq!(
                run(&mut cmd, Duration::from_millis(100), 32)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::TimedOut
            );
            assert!(start.elapsed() < Duration::from_secs(2));
        }
    }
    #[test]
    fn either_output_limit_stops_a_worker_with_a_silent_sibling_pipe() {
        for script in [
            "printf abcd; sleep 6",
            "head -c 262145 /dev/zero >&2; sleep 6",
        ] {
            let start = Instant::now();
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            assert_eq!(
                capture(&mut cmd, Duration::from_secs(4), 3)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert!(start.elapsed() < Duration::from_secs(2));
        }
    }

    #[test]
    fn captures_full_pipes_through_hangup_and_handles_either_eof_first() {
        for script in [
            "head -c 262144 /dev/zero >&2 & head -c 524288 /dev/zero; wait",
            "head -c 262144 /dev/zero >&2; exec 2>&-; head -c 524288 /dev/zero",
            "head -c 524288 /dev/zero; exec 1>&-; head -c 262144 /dev/zero >&2",
        ] {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let (status, out, err) = capture(&mut cmd, Duration::from_secs(4), 524288).unwrap();
            assert!(status.success());
            assert_eq!((out.len(), err.len()), (524288, 262144));
            assert!(out.iter().chain(&err).all(|&v| v == 0));
        }
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo warning >&2; exit 7"]);
        let (status, err) = diagnostics(&mut cmd, 2).unwrap();
        assert_eq!(status.code(), Some(7));
        assert_eq!(err, b"warning\n");
    }

    #[test]
    fn bounds_output_and_applies_limits_to_child_only() {
        assert!(output(Command::new("printf").arg("abcd"), 1, 3).is_none());
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "ulimit -t"]);
        limits(&mut cmd, 768 << 20, Some(12), None);
        assert_eq!(output(&mut cmd, 2, 10).unwrap(), b"12\n");
    }
}
