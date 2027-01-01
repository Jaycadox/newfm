//! Short-lived helpers can outlive the window that submitted a job. The
//! worker owns its lock and durable state. Reopening the app only observes it.
use anyhow::Result;
use std::{
    ffi::OsStr,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

/// After an in-place UI update the original process owns the display,
/// but new workers and install tickets must follow the active executable.
pub(crate) fn running() -> PathBuf {
    #[cfg(feature = "live-update")]
    if let Some(path) = crate::runtime::program() {
        return path;
    }
    PathBuf::from("/proc/self/exe")
}
pub(crate) fn current_exe() -> std::io::Result<PathBuf> {
    std::fs::read_link(running())
}
/// APPIMAGE and APPDIR describe the original, still-mounted resources.
/// An installation may have moved the active executable to a different
/// directory. Resolve its pinned outer file for service and update identity.
pub(crate) fn image_file() -> Option<PathBuf> {
    let image = crate::activation::image_file()?;
    #[cfg(feature = "live-update")]
    if crate::runtime::program().is_some() {
        return current_exe().ok();
    }
    Some(image)
}
pub(crate) fn command() -> Command {
    #[cfg(feature = "live-update")]
    if let Some(program) = crate::runtime::program()
        && crate::activation::image_file().is_some()
    {
        // Follow the pinned outer image even if some other window has
        // already replaced the file again.
        return crate::service::host_command(&program);
    }
    Command::new(running())
}

pub(crate) fn detached(mode: &str, id: impl AsRef<OsStr>) -> Result<()> {
    submit(mode, id, Stdio::null())
}

pub(crate) fn submit(mode: &str, id: impl AsRef<OsStr>, input: Stdio) -> Result<()> {
    let mut child = spawn(mode, id, input)?;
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
    let mut cmd = command();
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
