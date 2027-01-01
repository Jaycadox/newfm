//! Short-lived helpers can outlive the window that submitted a job. The
//! worker owns its lock and durable state. Reopening the app only observes it.
use anyhow::Result;
use std::{
    ffi::OsStr,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

pub(crate) fn detached(mode: &str, id: impl AsRef<OsStr>) -> Result<()> {
    let mut child = spawn(mode, id, Stdio::null())?;
    std::thread::Builder::new()
        .name("job-wait".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

pub(crate) fn spawn(
    mode: &str,
    id: impl AsRef<OsStr>,
    input: Stdio,
) -> Result<std::process::Child> {
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg(mode)
        .arg(id)
        .current_dir("/")
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    independent(&mut cmd);
    Ok(cmd.spawn()?)
}

/// Do not let a one-line installer, terminal, or another launcher's session
/// keep a running window tied to its terminal or inherited descriptors.
pub(crate) fn independent(cmd: &mut Command) {
    // SAFETY: only async-signal-safe syscalls between fork and exec. Keep
    // Rust's exec failure pipe operational until exec closes it.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            );
            Ok(())
        });
    }
}
