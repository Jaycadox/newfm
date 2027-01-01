//! Read the existing kernel counters once per sample. Disk and network
//! details stay out of the much larger per-process table.
use super::*;

#[derive(Default, Debug, Clone, Copy)]
pub struct Traffic {
    pub input: u64,
    pub output: u64,
    pub rx: u64,
    pub tx: u64,
}
impl Traffic {
    pub(super) fn delta(&mut self, prior: Option<&Self>, seconds: f64) {
        if let Some(p) = prior {
            self.rx = (self.input.saturating_sub(p.input) as f64 / seconds) as u64;
            self.tx = (self.output.saturating_sub(p.output) as f64 / seconds) as u64;
        }
    }
}

#[derive(Default)]
pub struct Disk {
    pub traffic: Traffic,
    pub in_flight: u64,
    pub busy: f32,
    pub iops: f64,
    pub wait: Option<f64>,
    pub depth: f64,
    completed: u64,
    elapsed: u64,
    busy_ms: u64,
    weighted_ms: u64,
}
impl Disk {
    // Linux diskstats counts 512-byte sectors, including on 4K devices.
    // Request time includes time in the queue. It can exceed wall time for
    // concurrent operations and must not be used as utilization.
    fn parse(
        fields: &mut dyn Iterator<Item = &str>,
        old: Option<&Self>,
        seconds: f64,
    ) -> Option<Self> {
        let mut counters = [0u64; 11];
        for item in &mut counters {
            *item = fields.next()?.parse().ok()?;
        }
        let [
            reads,
            _,
            sectors_in,
            read_ms,
            writes,
            _,
            sectors_out,
            write_ms,
            in_flight,
            busy_ms,
            weighted_ms,
        ] = counters;
        let mut d = Self {
            traffic: Traffic {
                input: sectors_in.saturating_mul(512),
                output: sectors_out.saturating_mul(512),
                ..Default::default()
            },
            completed: reads.saturating_add(writes),
            elapsed: read_ms.saturating_add(write_ms),
            in_flight,
            busy_ms,
            weighted_ms,
            ..Default::default()
        };
        if let Some(p) = old {
            d.traffic.delta(Some(&p.traffic), seconds);
            let done = d.completed.saturating_sub(p.completed);
            d.iops = done as f64 / seconds;
            if done > 0 && d.elapsed >= p.elapsed {
                d.wait = Some((d.elapsed - p.elapsed) as f64 / done as f64)
            }
            let ms = seconds * 1000.;
            d.depth = d.weighted_ms.saturating_sub(p.weighted_ms) as f64 / ms;
            d.busy = (100. * d.busy_ms.saturating_sub(p.busy_ms) as f64 / ms).min(100.) as f32;
        }
        Some(d)
    }
}
pub(super) fn disks(input: &str, prev: Option<&Snapshot>, seconds: f64) -> BTreeMap<String, Disk> {
    let mut out = BTreeMap::new();
    for line in input.lines() {
        let mut fields = line.split_ascii_whitespace();
        let Some(name) = fields.nth(2) else { continue };
        // Skip loops, partitions and device mapper aliases.
        if ["loop", "ram", "zram", "dm-", "md", "nbd", "rbd"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            || !Path::new("/sys/block").join(name).exists()
        {
            continue;
        }
        if let Some(d) = Disk::parse(&mut fields, prev.and_then(|s| s.disks.get(name)), seconds) {
            out.insert(name.to_string(), d);
        }
    }
    out
}

#[derive(Default)]
pub struct Interface {
    pub traffic: Traffic,
    pub dropped: u64,
    pub errors: u64,
    pub packets_per_sec: u64,
    packets: u64,
}
pub(super) fn network(
    input: &str,
    prev: Option<&Snapshot>,
    seconds: f64,
) -> BTreeMap<String, Interface> {
    let mut out = BTreeMap::new();
    for line in input.lines() {
        let Some((name, nums)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let mut fields = nums.split_ascii_whitespace();
        let mut counters = [0u64; 12];
        for c in &mut counters {
            *c = num(fields.next())
        }
        let mut iface = Interface {
            traffic: Traffic {
                input: counters[0],
                output: counters[8],
                ..Default::default()
            },
            packets: counters[1].saturating_add(counters[9]),
            errors: counters[2].saturating_add(counters[10]),
            dropped: counters[3].saturating_add(counters[11]),
            ..Default::default()
        };
        if let Some(p) = prev.and_then(|s| s.net.get(name)) {
            iface.traffic.delta(Some(&p.traffic), seconds);
            iface.packets_per_sec =
                (iface.packets.saturating_sub(p.packets) as f64 / seconds) as u64;
        }
        out.insert(name.to_string(), iface);
    }
    out
}

/// PSI reports time during which some tasks, or all runnable non-idle
/// tasks, were stalled. It is independent of throughput and utilization.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pressure {
    pub some: f32,
    pub full: Option<f32>,
}
impl Pressure {
    fn parse(text: &str) -> Option<Self> {
        let avg = |label: &str| {
            let line = text.lines().find_map(|line| line.strip_prefix(label))?;
            let value: f32 = line
                .split_ascii_whitespace()
                .find_map(|v| v.strip_prefix("avg10="))?
                .parse()
                .ok()?;
            (0.0..=100.0).contains(&value).then_some(value)
        };
        Some(Self {
            some: avg("some ")?,
            full: avg("full "),
        })
    }
    pub(super) fn read() -> [Option<Self>; 3] {
        ["cpu", "memory", "io"].map(|name| {
            let mut p = Self::parse(&value(format!("/proc/pressure/{name}")))?;
            // Linux reports a constant zero for system-wide CPU "full".
            if name == "cpu" {
                p.full = None;
            }
            Some(p)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_throughput_wait_and_queue_use_distinct_counters() {
        let read = |s: &str, old| Disk::parse(&mut s.split_ascii_whitespace(), old, 2.).unwrap();
        let a = read("5 0 200 50 5 0 70 30 0 50 80", None);
        assert_eq!(a.wait, None);
        let b = read("25 0 600 350 35 0 270 230 2 550 3080 0 0 0", Some(&a));
        assert_eq!((b.traffic.rx, b.traffic.tx), (102_400, 51_200));
        assert_eq!((b.iops, b.in_flight, b.busy), (25., 2, 25.));
        assert_eq!((b.wait, b.depth), (Some(10.), 1.5));
        let reset = read("0 0 1 1 1 1 1 1 1 1 1", Some(&b));
        assert_eq!((reset.wait, reset.busy, reset.depth), (None, 0., 0.));
    }
    #[test]
    fn interface_counters_include_receive_and_transmit() {
        let a = Snapshot {
            net: network("eth0: 40 2 0 0 0 0 0 0 20", None, 1.),
            ..Default::default()
        };
        let n = network("eth0: 840 10 1 3 0 0 0 0 12 4 2 4", Some(&a), 2.);
        let b = &n["eth0"];
        assert_eq!((b.traffic.rx, b.traffic.tx), (400, 0));
        assert_eq!((b.packets_per_sec, b.errors, b.dropped), (6, 3, 7));
    }
    #[test]
    fn pressure_handles_missing_fields_and_older_kernels() {
        let text = "some avg10=3.25 avg60=8.50 total=1\nfull avg10=1.50 avg60=2.1 total=1";
        let p = Pressure::parse(text).unwrap();
        assert_eq!((p.some, p.full), (3.25, Some(1.50)));
        assert_eq!(Pressure::parse("some avg10=12.5").unwrap().full, None);
        for invalid in ["some avg10=nan", "full avg10=1", "", "some avg10=500"] {
            assert!(Pressure::parse(invalid).is_none());
        }
    }
}
