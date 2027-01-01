//! Local kernel socket table, sampled only on the Network page. Numeric
//! endpoints only, no DNS lookups or connections to the displayed addresses.
use super::*;
mod diag;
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
    cookie: u64,
    pub traffic: Option<Traffic>,
    pub sampled: bool,
    fd: Option<u32>,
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
    let state = status(
        u8::from_str_radix(columns.next()?, 16).ok()?,
        protocol.starts_with("UDP"),
    );
    let uid = columns.nth(3)?.parse().ok()?;
    let inode = columns.nth(1)?.parse().ok()?;
    Some(Socket {
        protocol,
        local,
        peer,
        state,
        uid,
        inode,
        cookie: 0,
        traffic: None,
        sampled: false,
        pid: None,
        fd: None,
    })
}
fn status(state: u8, udp: bool) -> &'static str {
    match state {
        1 => "Connected",
        2 => "Connecting",
        3 | 12 => "Handshake",
        4 | 5 | 11 => "Closing",
        6 => "Time wait",
        7 if udp => "Bound",
        7 => "Closed",
        8 => "Close wait",
        9 => "Last ACK",
        10 => "Listening",
        _ => "Other",
    }
}
fn socket_id(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

// A PID and a descriptor number can both be reused between samples. Only
// keep a link when the process start time *and* the kernel inode still match.
fn recheck(
    row: &Socket,
    before: &Snapshot,
    processes: &HashMap<u32, Process>,
) -> Option<(u32, u32)> {
    use rustix::fs::{CWD, readlinkat_raw};
    let (pid, fd) = (row.pid?, row.fd?);
    let task = processes.get(&pid)?;
    if task.id != before.processes.get(&pid)?.id || task.uid != rustix::process::geteuid().as_raw()
    {
        return None;
    }
    let mut buf = [0u8; 48];
    let count = readlinkat_raw(CWD, format!("/proc/{pid}/fd/{fd}"), &mut buf[..]).ok()?;
    (socket_id(std::str::from_utf8(&buf[..count]).ok()?)? == row.inode).then_some((pid, fd))
}

pub(super) fn read(
    processes: &HashMap<u32, Process>,
    previous: Option<&Snapshot>,
    seconds: f64,
    refresh: bool,
) -> Vec<Socket> {
    let mut rows = Vec::new();
    for (file, protocol) in [
        ("tcp", "TCP"),
        ("tcp6", "TCP6"),
        ("udp", "UDP"),
        ("udp6", "UDP6"),
    ] {
        if protocol.starts_with("TCP")
            && let Some(sockets) = diag::read(if file == "tcp" {
                libc::AF_INET
            } else {
                libc::AF_INET6
            })
        {
            rows.extend(sockets);
            continue;
        }
        if let Some(text) = string(format!("/proc/net/{file}"), 4 << 20) {
            rows.extend(
                text.lines()
                    .skip(1)
                    .take(20000)
                    .filter_map(|l| parse(l, protocol)),
            )
        }
    }
    let uid = rustix::process::geteuid().as_raw();
    let mut owners: HashMap<u64, Option<(u32, u32)>> = rows
        .iter()
        .filter(|r| r.inode != 0)
        .map(|r| (r.inode, None))
        .collect();
    // A table with tens of thousands of sockets can be cheaper to
    // enumerate in a single pass than to revalidate item by item.
    let earlier: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|s| s.connections.iter())
        .filter_map(|s| Some(((s.inode, s.cookie), (s, s.traffic?))))
        .collect();
    let previous = previous.filter(|s| !refresh && s.connections.len() < 4096);
    if let Some(old) = previous {
        for row in &old.connections {
            if let Some(owner) = owners.get_mut(&row.inode) {
                *owner = recheck(row, old, processes);
            }
        }
    }
    // A persistent system listener should not cause a scan through every
    // application's handles on every tick. Try other UIDs on initial/manual
    // discovery as sockets can be inherited from a different account.
    let thorough = previous.is_none_or(|s| s.connections.is_empty());
    let mut missing = rows
        .iter()
        .filter(|row| {
            row.inode != 0
                && (thorough || row.uid == uid)
                && owners.get(&row.inode).is_some_and(Option::is_none)
        })
        .map(|s| s.inode)
        .collect::<std::collections::HashSet<_>>();
    if !missing.is_empty() {
        super::fds::visit(processes, |id, fd, target| {
            if let Some(ino) = socket_id(target)
                && let Ok(fd) = fd.parse::<u32>()
                && let Some(owner) = owners.get_mut(&ino)
                && owner.is_none()
            {
                *owner = Some((id.pid, fd));
                missing.remove(&ino);
            }
            !missing.is_empty()
        });
    }
    for row in &mut rows {
        if let Some(&Some((pid, fd))) = owners.get(&row.inode) {
            row.pid = Some(pid);
            row.fd = Some(fd);
        }
        if let Some(traffic) = row.traffic.as_mut()
            && let Some((old, prior)) = earlier.get(&(row.inode, row.cookie))
            && old.local == row.local
            && old.peer == row.peer
            && row.uid == old.uid
            && row.pid == old.pid
            && traffic.input >= prior.input
            && traffic.output >= prior.output
            && seconds > 0.
            && seconds <= 10.
        {
            traffic.delta(Some(prior), seconds);
            row.sampled = true;
        }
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

#[test]
fn cached_attribution_rechecks_inode_and_owner() {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    let (a, b) = UnixStream::pair().unwrap();
    let pid = std::process::id();
    let fd = a.as_raw_fd() as u32;
    let inode = socket_id(&value_for_link(pid, fd)).unwrap();
    let mut row = parse(
        "0: 00000000:FF10 00000000:0000 0A 0:0 00:0 0 1000 0 12",
        "TCP",
    )
    .unwrap();
    row.inode = inode;
    row.pid = Some(pid);
    row.fd = Some(fd);
    let mut prev = Snapshot::default();
    let task = service_process(pid).unwrap();
    prev.processes.insert(pid, task);
    assert_eq!(recheck(&row, &prev, &prev.processes), Some((pid, fd)));
    let mut current = service_process(pid).unwrap();
    current.id.start += 1;
    assert!(recheck(&row, &prev, &HashMap::from([(pid, current)])).is_none());
    row.fd = Some(b.as_raw_fd() as u32);
    assert!(recheck(&row, &prev, &prev.processes).is_none());
    fn value_for_link(pid: u32, fd: u32) -> String {
        fs::read_link(format!("/proc/{pid}/fd/{fd}"))
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Owner {
    pub id: Option<Identity>,
    pub count: usize,
    pub transfer: Option<Traffic>,
    pub sampled: bool,
}

pub(super) fn owners(snapshot: &Snapshot) -> Vec<Owner> {
    let mut grouped = HashMap::new();
    for row in &snapshot.connections {
        let id = row
            .pid
            .and_then(|pid| snapshot.processes.get(&pid))
            .map(|p| p.id);
        let owner = grouped.entry(id).or_insert_with(|| Owner {
            id,
            ..Default::default()
        });
        owner.count += 1;
        if let Some(t) = row.traffic {
            let v = owner.transfer.get_or_insert_with(Traffic::default);
            v.input = v.input.saturating_add(t.input);
            v.output = v.output.saturating_add(t.output);
            v.rx = v.rx.saturating_add(t.rx);
            v.tx = v.tx.saturating_add(t.tx);
            owner.sampled |= row.sampled;
        }
    }
    let mut items = grouped.into_values().collect::<Vec<_>>();
    items.sort_unstable_by_key(|r| {
        let v = r.transfer.unwrap_or_default();
        (
            std::cmp::Reverse(v.rx.saturating_add(v.tx)),
            r.id.is_none(),
            std::cmp::Reverse(v.input.saturating_add(v.output)),
            r.id.map(|i| i.pid),
        )
    });
    items
}
