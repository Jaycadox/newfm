//! Static entry point for the release AppImage. A matching parked renderer
//! already owns a mount. All other invocations go through the original
//! Type 2 runtime embedded by packaging/launcher.
use std::{
    env, fs,
    io::{self, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::Command,
};

fn ordinary_launch(image: &Path) -> bool {
    // Let Type 2 interpret its own flags, overrides and portable profiles.
    // Never deliver a portable-home request to a renderer from the real HOME.
    !env::args_os()
        .skip(1)
        .any(|s| s.as_encoded_bytes().starts_with(b"--appimage-"))
        && env::var_os("TARGET_APPIMAGE").is_none()
        && env::var_os("APPIMAGE_EXTRACT_AND_RUN").is_none()
        && ["home", "config"].iter().all(|suffix| {
            fs::symlink_metadata(image.with_added_extension(suffix))
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        })
}

pub(super) fn run() -> io::Result<()> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    let image = env::current_exe()?;
    if ordinary_launch(&image) && super::try_activate(&image) {
        if env::var_os("NEWFM_TIMING").is_some() {
            eprintln!("NewFM AppImage direct activation");
        }
        return Ok(());
    }

    // Execute the build-time SHA-256 checked runtime without leaving a
    // helper on disk. Linux before 6.3 does not recognize MFD_EXEC.
    const TYPE2: &[u8] = include_bytes!(env!("NEWFM_TYPE2_RUNTIME"));
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
    let mem = match memfd_create(c"NewFM Type 2", flags | MemfdFlags::EXEC) {
        Err(rustix::io::Errno::INVAL) => memfd_create(c"NewFM Type 2", flags),
        result => result,
    }?;
    let mut file = fs::File::from(mem);
    file.write_all(TYPE2)?;
    fcntl_add_seals(
        &file,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )?;
    let mut cmd = Command::new(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let mut args = env::args_os();
    cmd.arg0(
        args.next()
            .unwrap_or_else(|| image.clone().into_os_string()),
    )
    .args(args);
    if env::var_os("TARGET_APPIMAGE").is_none() {
        // The upstream help and portable directory commands call readlink
        // on the image. Give just those commands a procfs symlink.
        if env::args_os().skip(1).any(|s| {
            matches!(
                s.to_str(),
                Some("--appimage-help" | "--appimage-portable-home" | "--appimage-portable-config")
            )
        }) {
            let outer = fs::File::open("/proc/self/exe")?;
            rustix::io::fcntl_setfd(&outer, rustix::io::FdFlags::empty())?;
            cmd.env(
                "TARGET_APPIMAGE",
                format!("/proc/self/fd/{}", outer.as_raw_fd()),
            );
            return Err(cmd.exec());
        }
        cmd.env("TARGET_APPIMAGE", &image);
    }
    Err(cmd.exec())
}
