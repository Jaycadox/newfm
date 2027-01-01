//! Read-only Linux SOCK_DIAG dump in the caller's network namespace. This
//! uses the same kernel ABI as ss. It needs no packet capture, elevated
//! privileges, process attachment, or connections to the listed endpoints.
use super::*;
use std::{
    os::fd::{FromRawFd, OwnedFd},
    time::Duration,
};

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const INET_DIAG_INFO: u16 = 2;
const HEAD: usize = 16;
const MSG: usize = 72;
const MAX: usize = 20_000;
fn short(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(b.get(off..off + 2)?.try_into().ok()?))
}
fn word(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(off..off + 4)?.try_into().ok()?))
}
fn long(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

fn counters(mut attrs: &[u8]) -> Option<Traffic> {
    while attrs.len() >= 4 {
        let n = short(attrs, 0)? as usize;
        let info = attrs.get(4..n)?;
        if short(attrs, 2)? & 0x3fff == INET_DIAG_INFO {
            // linux/tcp.h tcp_info is append-only. Older versions lack
            // tcpi_bytes_sent, but may still have tcpi_bytes_acked.
            return Some(Traffic {
                input: long(info, 128)?,
                output: long(info, 200).or_else(|| long(info, 120))?,
                ..Default::default()
            });
        }
        attrs = attrs.get(n.next_multiple_of(4)..)?;
    }
    None
}
fn parse_msg(b: &[u8]) -> Option<Socket> {
    let v6 = match *b.first()? as i32 {
        libc::AF_INET => false,
        libc::AF_INET6 => true,
        _ => return None,
    };
    let end = |ip: usize, port: usize| -> Option<SocketAddr> {
        let p = u16::from_be_bytes(b.get(port..port + 2)?.try_into().ok()?);
        let address = if v6 {
            IpAddr::V6(Ipv6Addr::from(
                <[u8; 16]>::try_from(b.get(ip..ip + 16)?).ok()?,
            ))
        } else {
            IpAddr::V4(Ipv4Addr::from(
                <[u8; 4]>::try_from(b.get(ip..ip + 4)?).ok()?,
            ))
        };
        Some(SocketAddr::new(address, p))
    };
    let state = *b.get(1)?;
    let attrs = b.get(MSG..)?;
    let traffic = if matches!(state, 1 | 4 | 5 | 8 | 9 | 11) {
        counters(attrs)
    } else {
        None
    };
    Some(Socket {
        protocol: if v6 { "TCP6" } else { "TCP" },
        local: end(8, 4)?,
        peer: end(24, 6)?,
        state: super::status(state, false),
        uid: word(b, 64)?,
        inode: word(b, 68)? as u64,
        cookie: long(b, 44)?,
        pid: None,
        fd: None,
        traffic,
        sampled: false,
    })
}

fn packet(mut data: &[u8], out: &mut Vec<Socket>) -> Option<bool> {
    while !data.is_empty() {
        let n = word(data, 0)? as usize;
        let body = data.get(HEAD..n)?;
        if word(data, 8)? != 1 || short(data, 6)? & 0x10 != 0 {
            return None;
        } // NLM_F_DUMP_INTR
        match short(data, 4)? {
            3 => return (body.is_empty() || word(body, 0)? == 0).then_some(true), // NLMSG_DONE
            SOCK_DIAG_BY_FAMILY => out.push(parse_msg(body)?),
            _ => return None,
        }
        if out.len() >= MAX {
            return Some(true);
        }
        data = data.get(n.next_multiple_of(4)..)?;
    }
    Some(false)
}
pub(super) fn read(family: i32) -> Option<Vec<Socket>> {
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_SOCK_DIAG,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: a successful socket() returned a fresh owned descriptor.
    let _socket = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut request = [0u8; HEAD + 56]; // nlmsghdr + inet_diag_req_v2
    let len = request.len();
    request[0..4].copy_from_slice(&(len as u32).to_ne_bytes());
    request[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    request[6..8].copy_from_slice(&0x301u16.to_ne_bytes()); // REQUEST | DUMP
    request[8..12].copy_from_slice(&1u32.to_ne_bytes());
    request[16] = family as u8;
    request[17] = libc::IPPROTO_TCP as u8;
    request[18] = 1 << (INET_DIAG_INFO - 1);
    request[20..24].fill(0xff);
    request[64..72].fill(0xff);
    // SAFETY: fully initialized netlink addresses and buffers with matching
    // lengths. PID 0 selects the kernel. Reject non-kernel datagrams.
    let mut peer: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    peer.nl_family = libc::AF_NETLINK as _;
    let size = std::mem::size_of_val(&peer) as libc::socklen_t;
    let sent = unsafe {
        libc::sendto(
            fd,
            request.as_ptr().cast(),
            len,
            0,
            (&raw const peer).cast(),
            size,
        )
    };
    if sent != len as isize {
        return None;
    }
    let mut buf = vec![0u8; 64 << 10];
    let mut out = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(125) {
        let mut wait = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut wait, 1, 35) } != 1 {
            return None;
        }
        let mut addrlen = size;
        let n = unsafe {
            libc::recvfrom(
                fd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_TRUNC,
                (&raw mut peer).cast(),
                &mut addrlen,
            )
        };
        if n <= 0 || addrlen != size || peer.nl_pid != 0 {
            return None;
        }
        if packet(buf.get(..n as usize)?, &mut out)? {
            return Some(out);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_dumps_and_short_tcp_info() {
        for size in 0..256 {
            let mut data = vec![0u8; size];
            if size > 4 {
                data[0..4].copy_from_slice(&(size as u32).to_ne_bytes());
            }
            assert!(packet(&data, &mut vec![]).is_none() || size == 0);
            assert!(counters(&data).is_none());
        }
        let mut data = vec![0u8; 212];
        data[0..2].copy_from_slice(&212u16.to_ne_bytes());
        data[2..4].copy_from_slice(&INET_DIAG_INFO.to_ne_bytes());
        data[132..140].copy_from_slice(&501u64.to_ne_bytes());
        data[204..212].copy_from_slice(&9000u64.to_ne_bytes());
        let t = counters(&data).unwrap();
        assert_eq!((t.input, t.output), (501, 9000));
    }

    #[test]
    fn local_tcp_payload_and_owner() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else {
            return;
        };
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut server, client_addr) = listener.accept().unwrap();
        let Some(rows) = read(libc::AF_INET) else {
            return;
        }; // e.g. seccomp
        let Some(before) = rows.iter().find(|r| r.local == client_addr) else {
            panic!("missing own TCP socket")
        };
        let Some(old) = before.traffic else { return }; // older kernels
        let payload = [0xa5; 16384];
        let mut bytes = [0; 16384];
        client.write_all(&payload).unwrap();
        server.read_exact(&mut bytes).unwrap();
        server.write_all(&payload).unwrap();
        client.read_exact(&mut bytes).unwrap();
        let rows = read(libc::AF_INET).unwrap();
        let now = rows.iter().find(|r| r.local == client_addr).unwrap();
        assert_eq!((now.cookie, now.inode), (before.cookie, before.inode));
        let traffic = now.traffic.unwrap();
        assert!(traffic.input >= old.input + 16384);
        assert!(traffic.output >= old.output + 16384);
        assert!(now.inode > 0);
    }
}
