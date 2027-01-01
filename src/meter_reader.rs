//! The socket-activated reader runs as the requesting account. It cannot
//! choose which files systemd opens, never receives a command or filename,
//! and exits when no monitor has asked for a sample for a few seconds.
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    env,
    fs::File,
    io::{self, Write},
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::{fs::FileExt, net::UnixListener},
    },
    time::Duration,
};

pub const ARG: &str = "--newfm-meter";
pub const MAX: usize = 64;
pub const SOCKET: &str = "newfm-power";
pub fn valid_id(name: &str) -> bool {
    let Some((kind, id)) = name.split_once(':') else {
        return false;
    };
    matches!(kind, "intel-rapl" | "intel-rapl-mmio" | "amd-rapl")
        && (1..=5).contains(&id.len())
        && id.bytes().all(|c| c.is_ascii_digit())
}
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn inherited(n: usize) -> io::Result<OwnedFd> {
    // LISTEN_FDS can also be provided by an ordinary CLI invocation. Don't
    // construct an OwnedFd from an unverified, potentially closed number.
    let fd = unsafe { libc::fcntl(3 + n as i32, libc::F_DUPFD_CLOEXEC, 3 + MAX as i32 + 1) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fcntl just returned a new descriptor owned by this function.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
fn send(meters: &[(String, File)], mut stream: impl Write) -> io::Result<()> {
    let mut data = String::with_capacity(48 * meters.len());
    for (name, file) in meters {
        let mut buf = [0; 32];
        let n = file.read_at(&mut buf, 0)?;
        if n == buf.len() {
            return Err(invalid());
        }
        let value = std::str::from_utf8(&buf[..n])
            .map_err(|_| invalid())?
            .trim()
            .parse::<u64>()
            .map_err(|_| invalid())?;
        data.push_str(&format!("{name} {value}\n"));
    }
    stream.write_all(data.as_bytes())
}
pub fn run() -> io::Result<()> {
    if rustix::process::geteuid().is_root()
        || env::var("LISTEN_PID").ok().and_then(|v| v.parse().ok()) != Some(std::process::id())
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let count = env::var("LISTEN_FDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| (2..=MAX + 1).contains(v))
        .ok_or_else(invalid)?;
    let names = env::var("LISTEN_FDNAMES").map_err(|_| invalid())?;
    if names.split(':').count() != count {
        return Err(invalid());
    }
    let mut listener = None;
    let mut meters = Vec::new();
    for (i, key) in names.split(':').enumerate() {
        let fd = inherited(i)?;
        if key == SOCKET && listener.is_none() {
            use rustix::net::{AddressFamily, SocketType, sockopt};
            if sockopt::socket_type(&fd)? != SocketType::STREAM
                || sockopt::socket_domain(&fd)? != AddressFamily::UNIX
                || !sockopt::socket_acceptconn(&fd)?
            {
                return Err(invalid());
            }
            listener = Some(UnixListener::from(fd));
        } else {
            let id = key.replace('_', ":");
            if !valid_id(&id)
                || meters.iter().any(|(n, _)| *n == id)
                || rustix::fs::fcntl_getfl(&fd)? & rustix::fs::OFlags::ACCMODE
                    != rustix::fs::OFlags::RDONLY
            {
                return Err(invalid());
            }
            let file = File::from(fd);
            if !file.metadata()?.is_file() {
                return Err(invalid());
            }
            meters.push((id, file));
        }
    }
    let socket = listener.ok_or_else(invalid)?;
    socket.set_nonblocking(true)?;
    let timeout = Timespec::try_from(Duration::from_secs(12)).unwrap();
    loop {
        let mut events = [PollFd::new(&socket, PollFlags::IN)];
        match poll(&mut events, Some(&timeout)) {
            Ok(0) => return Ok(()),
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        match socket.accept() {
            Ok((stream, _)) => {
                if crate::activation::check(&stream).is_ok() {
                    let _ = send(&meters, stream);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allow_single_package_domains_only() {
        for id in ["intel-rapl:0", "intel-rapl-mmio:31", "amd-rapl:1"] {
            assert!(valid_id(id))
        }
        for id in [
            "intel-rapl:0:0",
            "intel-rapl:",
            "intel-rapl:123456",
            "foo:0",
            "../rapl:1",
            "intel-rapl:3%u",
            "intel-rapl:1\n",
        ] {
            assert!(!valid_id(id))
        }
    }
    #[test]
    fn fresh_numbers_only() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("energy_uj");
        std::fs::write(&path, "43\n")?;
        let meters = [("intel-rapl:0".into(), File::open(&path)?)];
        let mut out = Vec::new();
        send(&meters, &mut out)?;
        std::fs::write(&path, "124\n")?;
        send(&meters, &mut out)?;
        assert_eq!(out, b"intel-rapl:0 43\nintel-rapl:0 124\n");
        std::fs::write(&path, "different file")?;
        assert!(send(&meters, &mut out).is_err());
        Ok(())
    }
}
