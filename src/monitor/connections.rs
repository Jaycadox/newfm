//! Local kernel socket table, sampled only on the Network page. Numeric
//! endpoints only, no DNS lookups or connections to the displayed addresses.
use super::*;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
#[derive(Debug)]
pub struct Socket {
    pub protocol: &'static str,
    pub local: SocketAddr,
    pub peer: SocketAddr,
    pub state: &'static str,
    pub pid: Option<u32>,
    pub uid: u32,
    inode: u64,
}
fn addr(v: &str) -> Option<SocketAddr> {
    let (ip, port) = v.split_once(':')?;
    let part = |n: &str| Some(u32::from_str_radix(n, 16).ok()?.to_ne_bytes());
    let ip = match ip.len() {
        8 => IpAddr::V4(Ipv4Addr::from(part(ip)?)),
        32 if ip.is_ascii() => {
            let mut bytes = [0; 16];
            for (i, dest) in bytes.chunks_exact_mut(4).enumerate() {
                dest.copy_from_slice(&part(&ip[i * 8..i * 8 + 8])?)
            }
            IpAddr::V6(Ipv6Addr::from(bytes))
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}
fn parse(line: &str, protocol: &'static str) -> Option<Socket> {
    let mut columns = line.split_ascii_whitespace().skip(1);
    let local = addr(columns.next()?)?;
    let peer = addr(columns.next()?)?;
    let state = match columns.next()? {
        "01" => "Connected",
        "02" => "Connecting",
        "03" => "Handshake",
        "04" | "05" => "Closing",
        "06" => "Time wait",
        "07" if protocol.starts_with("UDP") => "Bound",
        "07" => "Closed",
        "08" => "Close wait",
        "09" => "Last ACK",
        "0A" => "Listening",
        "0B" => "Closing",
        _ => "Other",
    };
    let uid = columns.nth(3)?.parse().ok()?;
    let inode = columns.nth(1)?.parse().ok()?;
    Some(Socket {
        protocol,
        local,
        peer,
        state,
        uid,
        inode,
        pid: None,
    })
}
pub fn read(processes: &HashMap<u32, Process>) -> Vec<Socket> {
    let mut rows = Vec::new();
    for (file, protocol) in [
        ("tcp", "TCP"),
        ("tcp6", "TCP6"),
        ("udp", "UDP"),
        ("udp6", "UDP6"),
    ] {
        if let Some(text) = string(format!("/proc/net/{file}"), 4 << 20) {
            rows.extend(
                text.lines()
                    .skip(1)
                    .take(20000)
                    .filter_map(|l| parse(l, protocol)),
            )
        }
    }
    let mut owners: HashMap<u64, Option<u32>> = rows
        .iter()
        .filter(|r| r.inode != 0)
        .map(|r| (r.inode, None))
        .collect();
    let mut missing = owners.len();
    if missing != 0 {
        super::fds::visit(processes, |id, _, target| {
            if let Some(ino) = target
                .strip_prefix("socket:[")
                .and_then(|v| v.strip_suffix(']'))
                .and_then(|v| v.parse::<u64>().ok())
                && let Some(owner) = owners.get_mut(&ino)
                && owner.is_none()
            {
                *owner = Some(id.pid);
                missing -= 1;
            }
            missing != 0
        });
    }
    for row in &mut rows {
        row.pid = owners.get(&row.inode).copied().flatten()
    }
    rows.sort_unstable_by_key(|r| (r.pid.is_none(), r.pid, r.local, r.peer));
    rows
}
#[test]
#[cfg(target_endian = "little")]
fn socket_rows() {
    let row = parse(
        "0: 0100007F:0BB8 00000000:0000 0A 0000:0000 00:0000 00000000 1000 0 54781",
        "TCP",
    )
    .unwrap();
    assert_eq!(row.local.to_string(), "127.0.0.1:3000");
    assert_eq!((row.inode, row.uid, row.state), (54781, 1000, "Listening"));
    assert_eq!(
        addr("00000000000000000000000001000000:0035")
            .unwrap()
            .to_string(),
        "[::1]:53"
    )
}
