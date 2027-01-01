//! Short-lived helpers can outlive the window that submitted a job. The
//! worker owns its lock and durable state. Reopening the app only observes it.
use anyhow::Result;
use std::{
    ffi::OsStr,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

pub(crate) fn detached(mode: &str, id: impl AsRef<OsStr>) -> Result<()> {
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg(mode)
        .arg(id)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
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
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("job-wait".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}
