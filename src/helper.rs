//! Short-lived worker commands. One monotonic deadline covers both pipe I/O
//! and process exit, including a grandchild which inherits a pipe.
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    process::{self, Pid, PidfdFlags, Resource, Rlimit, Signal},
};
use std::{
    io::{self, Read},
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

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}
pub(crate) fn ready(fd: &impl AsFd, deadline: Instant) -> io::Result<()> {
    loop {
        let wait = Timespec::try_from(remaining(deadline)?).unwrap();
        match poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&wait)) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
            Ok(_) => return Ok(()),
        }
    }
}
fn drain(mut pipe: impl Read + AsFd, limit: usize, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0; 16384];
    loop {
        ready(&pipe, deadline)?;
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) if n > limit - out.len() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Helper output exceeded limit",
                ));
            }
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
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
        let (data, errors) = match (child.stdout.take(), child.stderr.take()) {
            (Some(out), Some(err)) => std::thread::scope(|scope| -> io::Result<_> {
                let errors = scope.spawn(move || drain(err, 256 << 10, deadline));
                let data = drain(out, limit, deadline)?;
                Ok((
                    data,
                    errors
                        .join()
                        .map_err(|_| io::Error::other("failed to read diagnostics"))??,
                ))
            })?,
            (Some(pipe), None) => (drain(pipe, limit, deadline)?, vec![]),
            (None, Some(pipe)) => (drain(pipe, limit, deadline)?, vec![]),
            _ => Default::default(),
        };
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
    fn bounds_output_and_applies_limits_to_child_only() {
        assert!(output(Command::new("printf").arg("abcd"), 1, 3).is_none());
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "ulimit -t"]);
        limits(&mut cmd, 768 << 20, Some(12), None);
        assert_eq!(output(&mut cmd, 2, 10).unwrap(), b"12\n");
    }
}
