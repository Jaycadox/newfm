//! Demand-driven local machine statistics. Read counters, never invoke a
//! monitor per metric. The UI holds one snapshot and a short graph history.
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};
mod processes;
pub use processes::{
    Control, Detail, Grouping, Identity, Process, ProcessOrder, Row, Threads, arrange, control,
    detail, service_process,
};
mod gpu;
mod hardware;
pub use gpu::GpuUse;
pub use hardware::{Info, hardware};
mod startup;
pub use startup::{Startup, autostart, change_startup};
mod connections;
mod fds;
pub use connections::Socket;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    #[default]
    Processes,
    Performance,
    Storage,
    Network,
    Startup,
    System,
}
impl Page {
    pub const ALL: &'static [Self] = &[
        Self::Processes,
        Self::Performance,
        Self::Storage,
        Self::Network,
        Self::Startup,
        Self::System,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
            Self::Storage => "Disks",
            Self::Network => "Network",
            Self::Startup => "Startup",
            Self::System => "System",
        }
    }
}
fn string(path: impl AsRef<Path>, limit: u64) -> Option<String> {
    let mut out = String::new();
    fs::File::open(path)
        .ok()?
        .take(limit)
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}
fn value(path: impl AsRef<Path>) -> String {
    string(path, 4096).unwrap_or_default().trim().to_string()
}
fn number(path: impl AsRef<Path>) -> Option<u64> {
    value(path).parse().ok()
}
fn names(path: impl AsRef<Path>) -> impl Iterator<Item = String> {
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
}
fn num(s: Option<&str>) -> u64 {
    s.and_then(|v| v.parse().ok()).unwrap_or(0)
}
pub fn elapsed(seconds: u64) -> String {
    let d = seconds / 86400;
    format!(
        "{}{:02}:{:02}:{:02}",
        if d == 0 {
            String::new()
        } else {
            format!("{d}d ")
        },
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Cpu {
    total: u64,
    idle: u64,
    kernel: u64,
    pub busy: f32,
    pub system: f32,
}
fn cpus(input: &str, prev: &[Cpu]) -> Vec<Cpu> {
    input
        .lines()
        .take_while(|l| l.starts_with("cpu"))
        .take(8193)
        .enumerate()
        .map(|(i, line)| {
            let mut fields = line.split_ascii_whitespace().skip(1);
            let mut times = [0u64; 8];
            for n in &mut times {
                *n = num(fields.next())
            }
            // Guest and guest_nice are already included in user and nice.
            let mut cpu = Cpu {
                total: times.iter().sum(),
                idle: times[3] + times[4],
                kernel: times[2] + times[5] + times[6],
                ..Default::default()
            };
            if let Some(last) = prev.get(i) {
                let delta = cpu.total.saturating_sub(last.total);
                if delta > 0 {
                    cpu.busy = 100.
                        * delta.saturating_sub(cpu.idle.saturating_sub(last.idle)) as f32
                        / delta as f32;
                    cpu.system = 100. * cpu.kernel.saturating_sub(last.kernel).min(delta) as f32
                        / delta as f32;
                }
            }
            cpu
        })
        .collect()
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub cached: u64,
    pub buffers: u64,
    pub dirty: u64,
    pub swap: u64,
    pub swap_free: u64,
    pub active: u64,
    pub slab: u64,
    pub anon: u64,
}
impl Memory {
    pub fn percent(&self) -> f32 {
        self.total.saturating_sub(self.available) as f32 * 100. / self.total.max(1) as f32
    }
    fn read(text: &str) -> Self {
        let mut m = Self::default();
        for line in text.lines() {
            let Some((label, t)) = line.split_once(':') else {
                continue;
            };
            let val = num(t.split_ascii_whitespace().next()).saturating_mul(1024);
            match label {
                "MemTotal" => m.total = val,
                "MemAvailable" => m.available = val,
                "Cached" => m.cached = val,
                "Buffers" => m.buffers = val,
                "Dirty" => m.dirty = val,
                "SwapTotal" => m.swap = val,
                "SwapFree" => m.swap_free = val,
                "Active" => m.active = val,
                "Slab" => m.slab = val,
                "AnonPages" => m.anon = val,
                _ => {}
            }
        }
        m
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub struct Traffic {
    pub input: u64,
    pub output: u64,
    pub rx: u64,
    pub tx: u64,
    pub busy: f32,
    ticks: u64,
}
impl Traffic {
    fn delta(&mut self, prior: Option<&Self>, seconds: f64) {
        if let Some(p) = prior {
            self.rx = (self.input.saturating_sub(p.input) as f64 / seconds) as u64;
            self.tx = (self.output.saturating_sub(p.output) as f64 / seconds) as u64;
            self.busy =
                (self.ticks.saturating_sub(p.ticks) as f32 / seconds as f32 / 10.).min(100.);
        }
    }
}
fn traffic(
    input: &str,
    network: bool,
    prev: Option<&BTreeMap<String, Traffic>>,
    seconds: f64,
) -> BTreeMap<String, Traffic> {
    let mut out = BTreeMap::new();
    for line in input.lines() {
        let mut t = Traffic::default();
        let name = if network {
            let Some((name, nums)) = line.split_once(':') else {
                continue;
            };
            let mut items = nums.split_ascii_whitespace();
            t.input = num(items.next());
            t.output = num(items.nth(7));
            name.trim()
        } else {
            let mut items = line.split_ascii_whitespace();
            let Some(name) = items.nth(2) else { continue };
            // Count whole devices only. Skip loops, partitions and device mapper aliases.
            if ["loop", "ram", "zram", "dm-", "md", "nbd", "rbd"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
                || !Path::new("/sys/block").join(name).exists()
            {
                continue;
            }
            t.input = num(items.nth(2)).saturating_mul(512);
            t.output = num(items.nth(3)).saturating_mul(512);
            t.ticks = num(items.nth(2));
            name
        };
        t.delta(prev.and_then(|v| v.get(name)), seconds);
        out.insert(name.to_string(), t);
    }
    out
}
#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub name: String,
    pub percent: Option<f32>,
    pub vram: u64,
    pub used: u64,
    pub temp: Option<f32>,
    pub power: Option<f32>,
}
#[derive(Default)]
pub struct Snapshot {
    pub applications: std::sync::Arc<crate::apps::Database>,
    pub at: Option<Instant>,
    pub cpus: Vec<Cpu>,
    pub memory: Memory,
    pub uptime: u64,
    pub load: String,
    pub disks: BTreeMap<String, Traffic>,
    pub net: BTreeMap<String, Traffic>,
    pub gpus: Vec<Gpu>,
    graphics: Option<gpu::Report>,
    pub sensors: Vec<(String, String)>,
    sensors_at: Option<Instant>,
    pub speeds: Vec<u64>,
    pub processes: HashMap<u32, Process>,
    pub users: HashMap<u32, String>,
    pub tasks: u64,
    pub connections: Vec<Socket>,
    pub info: Info,
    pub startups: Vec<Startup>,
    pub detail: Option<Detail>,
}
impl Snapshot {
    pub fn user(&self, uid: u32) -> String {
        self.users
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| uid.to_string())
    }
    pub fn read(
        last: Option<&Self>,
        page: Page,
        selected: Option<Identity>,
        refresh: bool,
    ) -> Self {
        let now = Instant::now();
        let seconds = last
            .and_then(|s| s.at)
            .map(|v| now.duration_since(v).as_secs_f64())
            .unwrap_or(1.)
            .max(0.001);
        let cpus = cpus(
            &string("/proc/stat", 2 << 20).unwrap_or_default(),
            last.map(|s| s.cpus.as_slice()).unwrap_or_default(),
        );
        let mut snap = Self {
            // Retain the shared launcher table across page changes. An open
            // Tasks/Packages tab owns it, the global weak cache does not.
            applications: if page == Page::Processes {
                crate::apps::catalogue(refresh)
            } else {
                last.map(|s| s.applications.clone()).unwrap_or_default()
            },
            at: Some(now),
            cpus,
            memory: Memory::read(&value("/proc/meminfo")),
            uptime: value("/proc/uptime")
                .split_whitespace()
                .next()
                .and_then(|t| t.split('.').next()?.parse().ok())
                .unwrap_or(0),
            load: value("/proc/loadavg")
                .split_ascii_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join("  "),
            disks: traffic(
                &string("/proc/diskstats", 2 << 20).unwrap_or_default(),
                false,
                last.map(|s| &s.disks),
                seconds,
            ),
            net: traffic(
                &string("/proc/net/dev", 1 << 20).unwrap_or_default(),
                true,
                last.map(|s| &s.net),
                seconds,
            ),
            ..Default::default()
        };
        match page {
            Page::Processes | Page::Network => {
                snap.users = last
                    .filter(|p| !refresh && !p.users.is_empty())
                    .map(|s| s.users.clone())
                    .unwrap_or_else(processes::users);
                snap.processes =
                    processes::scan(last, seconds, page == Page::Processes, &snap.applications);
                snap.tasks = snap.processes.values().map(|p| p.threads).sum();
                if page == Page::Network {
                    snap.connections = connections::read(&snap.processes)
                }
                if let Some(id) = selected {
                    snap.detail = detail(id).ok()
                }
            }
            Page::Performance => hardware::sensors(&mut snap, last, refresh),
            Page::System => snap.info = hardware(),
            Page::Startup => snap.startups = autostart(),
            Page::Storage => {}
        }
        snap
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counters_handle_guest_idle_resets_and_rates() {
        let a = cpus("cpu 1 0 0 100 10 0 0 0 0 0\nintr 0", &[]);
        let b = cpus("cpu 41 0 10 140 20 0 0 0 10 0", &a);
        assert_eq!(b[0].busy, 50.);
        assert_eq!(b[0].system, 10.);
        assert_eq!(cpus("cpu 0 0 0 0", &b)[0].busy, 0.);
        let a = traffic("eth0: 40 0 0 0 0 0 0 0 20", true, None, 1.);
        let b = traffic("eth0: 840 0 0 0 0 0 0 0 12", true, Some(&a), 2.);
        assert_eq!((b["eth0"].rx, b["eth0"].tx), (400, 0));
        let m = Memory::read("MemTotal:  400 kB\nMemAvailable:  150 kB\n");
        assert_eq!(m.percent(), 62.5);
    }
    #[test]
    fn actual_machine_snapshot() {
        let p = Snapshot::read(None, Page::Processes, None, true);
        assert!(
            p.memory.total > 0
                && !p.cpus.is_empty()
                && p.processes.contains_key(&std::process::id())
        );
        let id = p.processes[&std::process::id()].id;
        assert_eq!(detail(id).unwrap().id, id);
        assert!(control(id, Control::Pause).is_err());
        assert!(control(Identity { pid: 1, start: 0 }, Control::Pause).is_err())
    }
}

#[test]
#[ignore = "release timing sample"]
fn monitor_cost() {
    let mut previous = Snapshot::default();
    for page in [
        Page::Processes,
        Page::Performance,
        Page::Network,
        Page::Storage,
    ] {
        let mut times = vec![];
        for i in 0..17 {
            let start = Instant::now();
            previous = Snapshot::read(Some(&previous), page, None, i == 0);
            if page == Page::Processes {
                std::hint::black_box(arrange(
                    &previous,
                    "",
                    Grouping::Flat,
                    ProcessOrder::Cpu,
                    true,
                    &Default::default(),
                ));
            }
            if i > 0 {
                times.push(start.elapsed().as_micros())
            }
        }
        times.sort();
        eprintln!(
            "{:?}  median {} us   p94 {} us   {} processes   {} GPUs",
            page,
            times[8],
            times[14],
            previous.processes.len(),
            previous.gpus.len()
        );
        for gpu in &previous.gpus {
            eprintln!(
                "  {} · {:?}% · {} bytes VRAM",
                gpu.name, gpu.percent, gpu.vram
            )
        }
    }
}
