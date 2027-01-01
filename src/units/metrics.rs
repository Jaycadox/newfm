//! Read service counters separately from the inventory. A slow system bus
//! must not hold up the list or cause a helper to be spawned per service.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub pid: Option<u32>,
    pub tasks: Option<u64>,
    pub memory: Option<u64>,
    pub restarts: Option<u64>,
    pub active_for: Option<u64>,
}

fn uptime() -> Option<u64> {
    // systemd uses CLOCK_MONOTONIC for ActiveEnterTimestampMonotonic. Do
    // not include time spent in suspend, unlike /proc/uptime.
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } != 0 {
        return None;
    }
    Some(
        (ts.tv_sec as u64)
            .saturating_mul(1_000_000)
            .saturating_add(ts.tv_nsec as u64 / 1000),
    )
}

fn parse(data: &str, now: Option<u64>, out: &mut HashMap<String, Counters>) {
    for block in data.split("\n\n") {
        let mut name = None;
        let mut c = Counters::default();
        for line in block.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let number = || v.parse::<u64>().ok().filter(|&n| n != u64::MAX);
            match k {
                "Id" if service_name(v) => name = Some(v),
                "MainPID" => c.pid = v.parse().ok().filter(|&p| p > 0),
                "TasksCurrent" => c.tasks = number(),
                "MemoryCurrent" => c.memory = number(),
                "NRestarts" => c.restarts = number(),
                "ActiveEnterTimestampMonotonic" => {
                    c.active_for = number()
                        .filter(|n| *n > 0)
                        .and_then(|at| now?.checked_sub(at))
                        .map(|age| age / 1_000_000)
                }
                _ => {}
            }
        }
        if let Some(name) = name {
            out.insert(name.to_owned(), c);
        }
    }
}

pub fn counters(
    m: Manager,
    names: &[String],
    still_active: impl Fn() -> bool,
) -> HashMap<String, Counters> {
    let mut result = HashMap::new();
    if !matches!(m, Manager::System | Manager::User) {
        return result;
    }
    for chunk in names.chunks(128).take(32) {
        if !still_active() {
            break;
        }
        let mut args = vec![
            m.flag(),
            "show",
            "--no-pager",
            "--property",
            "Id,MainPID,MemoryCurrent,TasksCurrent,NRestarts,ActiveEnterTimestampMonotonic",
            "--",
        ];
        args.extend(chunk.iter().map(String::as_str).filter(|s| service_name(s)));
        if args.len() == 6 {
            continue;
        }
        let Ok(text) = system::query("systemctl", &args, 4, 1 << 20, &[0]) else {
            break;
        };
        parse(&text, uptime(), &mut result);
    }
    result
}

#[test]
fn property_groups_preserve_unknowns_and_monotonic_age() {
    let data = "Id=cron.service\nMainPID=108\nMemoryCurrent=1410\nTasksCurrent=6\nActiveEnterTimestampMonotonic=1000000\n\nMainPID=0\nTasksCurrent=18446744073709551615\nMemoryCurrent=[not set]\nId=dns.service\nNRestarts=2\n\nId=*.service\n";
    let mut map = HashMap::new();
    parse(data, Some(11_300_000), &mut map);
    assert_eq!(map.len(), 2);
    let c = &map["cron.service"];
    assert_eq!(
        (c.pid, c.tasks, c.memory, c.active_for),
        (Some(108), Some(6), Some(1410), Some(10))
    );
    let d = &map["dns.service"];
    assert_eq!(
        (d.pid, d.tasks, d.memory, d.restarts),
        (None, None, None, Some(2))
    );
}
