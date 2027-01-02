//! Share the native bundle's sealed pages between its service, windows and
//! preview helpers. No named files survive on disk. A peer can only save a
//! copy: the bootstrap compares every byte to its *own executable* before
//! mapping a single executable page. AppImages already have a shared mount.
use super::handles;
use anyhow::{Result, ensure};
use std::{
    fs::File,
    os::{
        fd::OwnedFd,
        linux::net::SocketAddrExt,
        unix::{
            fs::MetadataExt,
            net::{SocketAddr, UnixStream},
        },
    },
    time::Duration,
};

fn address(program: &File) -> Result<String> {
    let m = program.metadata()?;
    Ok(format!(
        "newfm-pages-{:x}-{:x}-{:x}",
        rustix::process::geteuid().as_raw(),
        m.dev(),
        m.ino()
    ))
}
fn peer(stream: &UnixStream) -> Result<()> {
    ensure!(rustix::net::sockopt::socket_peercred(stream)?.uid == rustix::process::geteuid());
    Ok(())
}

pub(super) fn publish(program: &File, numbers: [i32; 3]) -> Result<()> {
    use std::os::unix::net::UnixListener;
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(address(program)?)?)?;
    let files = numbers
        .map(|n| File::open(format!("/proc/self/fd/{n}")).map(OwnedFd::from))
        .into_iter()
        .collect::<std::io::Result<Vec<_>>>()?;
    std::thread::Builder::new()
        .name("newfm-pages".into())
        .spawn(move || {
            for connection in listener.incoming() {
                let Ok(stream) = connection else { break };
                if peer(&stream).is_ok()
                    && stream
                        .set_write_timeout(Some(Duration::from_millis(75)))
                        .is_ok()
                {
                    let _ = handles::send(&stream, &files);
                }
            }
        })?;
    Ok(())
}

pub(super) fn receive(program: &File, bundle: &super::bundle::Bundle) -> Result<[File; 3]> {
    use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    // Failure to share is harmless. In particular, don't stall the next
    // window if a busy or suspended peer has a full accept queue.
    let fd = net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    net::connect(
        &fd,
        &SocketAddrUnix::new_abstract_name(address(program)?.as_bytes())?,
    )?;
    let socket = UnixStream::from(fd);
    peer(&socket)?;
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_millis(75)))?;
    verify(program, bundle, handles::receive(&socket, 3)?)
}

fn verify(
    program: &File,
    bundle: &super::bundle::Bundle,
    handles: Vec<OwnedFd>,
) -> Result<[File; 3]> {
    use memmap2::MmapOptions;
    ensure!(
        handles.len() == 3 && bundle.embedded(),
        "Unexpected runtime components"
    );
    let mut offset = bundle.offset;
    let mut files = Vec::with_capacity(3);
    for (fd, len) in handles.into_iter().zip(bundle.lengths) {
        let file = File::from(fd);
        ensure!(super::bundle::immutable(&file) && file.metadata()?.len() == len);
        // SAFETY: the first mapping is of /proc/self/exe (Linux excludes
        // writes to a running ELF). The peer file cannot be changed or
        // truncated because of the mandatory kernel seals above.
        let (source, shared) = unsafe {
            (
                MmapOptions::new()
                    .offset(offset)
                    .len(len as usize)
                    .populate()
                    .map(program)?,
                MmapOptions::new().len(len as usize).populate().map(&file)?,
            )
        };
        ensure!(*source == *shared, "Runtime contents changed");
        offset += len;
        files.push(file);
    }
    files
        .try_into()
        .map_err(|_| anyhow::anyhow!("Incomplete shared components"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{Bundle, immutable, sealed};
    use std::os::unix::fs::FileExt;

    fn footer(lengths: [u64; 3]) -> [u8; 64] {
        let mut data = [0x33; 64];
        data[..8].copy_from_slice(b"NFMwin1\0");
        for (slot, len) in data[8..32].chunks_exact_mut(8).zip(lengths) {
            slot.copy_from_slice(&len.to_le_bytes());
        }
        data
    }

    #[test]
    fn rejects_invalid_headers_before_mapping() -> Result<()> {
        assert!(Bundle::decode([0; 64], 12).is_err());
        assert!(Bundle::decode(footer([u64::MAX; 3]), 12).is_err());
        assert!(Bundle::decode(footer([0, 2, 1]), 12).is_err());
        assert!(Bundle::decode(footer([1, 2, 9]), 12).is_err());
        assert!(Bundle::decode(footer([3, 4, 6]), 12).is_err());
        assert!(!Bundle::decode(footer([0; 3]), 12)?.embedded());
        assert!(Bundle::read(&sealed(&mut &b"short"[..], 5)?).is_err());
        assert!(sealed(&mut &b"short"[..], 10).is_err());
        Ok(())
    }

    #[test]
    fn modules_on_disk_have_no_name_and_no_writer() -> Result<()> {
        use crate::bundle::{private, stored};
        // The target directory is on a real disk. /tmp often isn't.
        let dir = std::env::current_exe()?.parent().unwrap().to_owned();
        let file = stored(&mut &b"module"[..], 6, &dir)?;
        assert!(private(&file) || immutable(&file));
        assert!(file.set_len(0).is_err() && file.write_at(b"x", 0).is_err());
        let mut bytes = [0; 6];
        file.read_exact_at(&mut bytes, 0)?;
        assert_eq!(&bytes, b"module");
        assert!(stored(&mut &b"short"[..], 9, &dir).is_err());
        assert!(!private(&tempfile::tempfile()?));
        assert!(!private(&File::open(std::env::current_exe()?)?));
        Ok(())
    }

    #[test]
    fn only_exact_immutable_modules_can_be_shared() -> Result<()> {
        let bytes = [b"hoststdscreenapp".as_slice(), &footer([3, 6, 3])].concat();
        let program = sealed(&mut bytes.as_slice(), bytes.len() as u64)?;
        let bundle = Bundle::read(&program)?;
        assert_eq!(bundle.compatibility, [0x33; 32]);
        let files = || -> Result<Vec<OwnedFd>> {
            (0..3)
                .map(|i| Ok(bundle.open(&program, i)?.into()))
                .collect()
        };
        let valid = verify(&program, &bundle, files()?)?;
        for file in valid {
            assert!(immutable(&file));
            assert!(file.set_len(0).is_err());
            assert!(file.write_at(b"x", 0).is_err());
        }
        let mut incomplete = files()?;
        incomplete.pop();
        assert!(verify(&program, &bundle, incomplete).is_err());
        let mut swapped = files()?;
        swapped.swap(0, 2);
        assert!(verify(&program, &bundle, swapped).is_err());
        let mut short = files()?;
        short[1] = sealed(&mut &b"sc"[..], 2)?.into();
        assert!(verify(&program, &bundle, short).is_err());
        let mut writable = files()?;
        let temp = tempfile::tempfile()?;
        temp.write_all_at(b"app", 0)?;
        writable[2] = temp.into();
        assert!(verify(&program, &bundle, writable).is_err());
        Ok(())
    }
}
