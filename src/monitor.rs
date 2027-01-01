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
mod activity;
pub use activity::{Disk, Interface, Pressure, Traffic};
mod processes;
pub use processes::{
    Branches, Categories, Control, Detail, Group, Grouping, Identity, Process, ProcessOrder, Row,
    Service, ServiceGroup, Threads, arrange, control, detail, service_process,
};
mod energy;
mod gpu;
pub use energy::{Battery, Energy};
mod hardware;
pub mod power;
pub use gpu::GpuUse;
pub use hardware::{Info, hardware};
mod startup;
pub use startup::{Startup, autostart, change_startup};
mod connections;
mod fds;
pub mod open_files;
pub use connections::{Owner, Socket};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Page {
    #[default]
    Processes,
    Performance,
    Network,
    Startup,
}
impl Page {
    pub const ALL: &'static [Self] = &[
        Self::Processes,
        Self::Performance,
        Self::Network,
        Self::Startup,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Performance => "Performance",
            Self::Network => "Connections",
            Self::Startup => "Startup",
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
    pub number: Option<u32>,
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
            let mut fields = line.split_ascii_whitespace();
            let number = fields
                .next()
                .and_then(|id| id.strip_prefix("cpu")?.parse().ok());
            let mut times = [0u64; 8];
            for n in &mut times {
                *n = num(fields.next())
            }
            // Guest and guest_nice are already included in user and nice.
            let mut cpu = Cpu {
                number,
                total: times.iter().sum(),
                idle: times[3] + times[4],
                kernel: times[2] + times[5] + times[6],
                ..Default::default()
            };
            // Offline CPUs disappear from /proc/stat. Keep the hardware
            // number instead of comparing a shifted row against its neighbor.
            let last = prev.get(i).filter(|c| c.number == number).or_else(|| {
                prev.binary_search_by_key(&number, |c| c.number)
                    .ok()
                    .map(|at| &prev[at])
            });
            if let Some(last) = last {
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
#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub card: u32,
    pub vendor: &'static str,
    pub name: String,
    pub percent: Option<f32>,
    pub vram: u64,
    pub used: u64,
    pub temp: Option<f32>,
    pub power: Option<f32>,
    pub ppt: bool,
}
#[derive(Default)]
pub struct Snapshot {
    pub applications: std::sync::Arc<crate::apps::Database>,
    pub at: Option<Instant>,
    pub cpus: Vec<Cpu>,
    pub memory: Memory,
    pub uptime: u64,
    pub load: String,
    pub disks: BTreeMap<String, Disk>,
    pub net: BTreeMap<String, Interface>,
    pub pressure: [Option<Pressure>; 3],
    pub gpus: Vec<Gpu>,
    pub power: power::Power,
    pub battery: Battery,
    graphics: Option<gpu::Report>,
    pub sensors: Vec<(String, String)>,
    sensors_at: Option<Instant>,
    pub speeds: Vec<u64>,
    pub processes: HashMap<u32, Process>,
    pub users: HashMap<u32, String>,
    pub tasks: u64,
    pub connections: Vec<Socket>,
    pub owners: Vec<Owner>,
    pub info: std::sync::Arc<Info>,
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
        energy: Option<&power::Access>,
        steam: &crate::steam::Steam,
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
            disks: activity::disks(
                &string("/proc/diskstats", 2 << 20).unwrap_or_default(),
                last,
                seconds,
            ),
            net: activity::network(
                &string("/proc/net/dev", 1 << 20).unwrap_or_default(),
                last,
                seconds,
            ),
            info: last.map(|s| s.info.clone()).unwrap_or_default(),
            ..Default::default()
        };
        match page {
            Page::Processes | Page::Network => {
                snap.users = last
                    .filter(|p| !refresh && !p.users.is_empty())
                    .map(|s| s.users.clone())
                    .unwrap_or_else(processes::users);
                snap.processes = processes::scan(
                    last,
                    seconds,
                    page == Page::Processes,
                    refresh,
                    &snap.applications,
                    steam,
                );
                snap.tasks = snap.processes.values().map(|p| p.threads).sum();
                if page == Page::Processes {
                    snap.power = power::Power::sample(last.map(|s| &s.power), refresh, energy);
                }
                if page == Page::Network {
                    snap.connections = connections::read(&snap.processes, last, seconds, refresh);
                    snap.owners = connections::owners(&snap);
                }
                if let Some(id) = selected {
                    snap.detail = detail(id).ok()
                }
            }
            Page::Performance => {
                if refresh || snap.info.is_empty() {
                    snap.info = std::sync::Arc::new(hardware());
                }
                snap.pressure = Pressure::read();
                hardware::sensors(&mut snap, last, refresh);
                snap.power = power::Power::sample(last.map(|s| &s.power), refresh, energy);
            }
            Page::Startup => snap.startups = autostart(),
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
        let m = Memory::read("MemTotal:  400 kB\nMemAvailable:  150 kB\n");
        assert_eq!(m.percent(), 62.5);
    }
    #[test]
    fn offline_cpus_keep_their_original_number_and_history() {
        let first = cpus("cpu 0\ncpu0 500\ncpu2 15 0 0 60", &[]);
        let second = cpus("cpu 0\ncpu2 20 0 0 65", &first);
        assert_eq!(second[1].number, Some(2));
        assert_eq!(second[1].busy, 50.);
    }
    #[test]
    fn actual_machine_snapshot() {
        let p = Snapshot::read(None, Page::Processes, None, true, None, &Default::default());
        assert!(
            p.memory.total > 0
                && !p.cpus.is_empty()
                && p.processes.contains_key(&std::process::id())
        );
        let id = p.processes[&std::process::id()].id;
        assert_eq!(detail(id).unwrap().id, id);
        assert!(control(&[id], Control::Pause).is_err());
        assert!(control(&[Identity { pid: 1, start: 0 }], Control::Pause).is_err())
    }
}

#[test]
#[ignore = "release timing sample"]
fn monitor_cost() {
    let mut previous = Snapshot::default();
    for page in [Page::Processes, Page::Performance, Page::Network] {
        let mut times = vec![];
        let groups = crate::files::Settings::default().task_groups();
        for i in 0..17 {
            let start = Instant::now();
            let mut next = Snapshot::read(
                Some(&previous),
                page,
                None,
                i == 0,
                None,
                &Default::default(),
            );
            if page == Page::Processes {
                next.gpu_processes(Some(&previous));
            }
            previous = next;
            if page == Page::Processes {
                std::hint::black_box(arrange(
                    &previous,
                    "",
                    Grouping::Flat,
                    ProcessOrder::Cpu,
                    true,
                    &Branches::default(),
                    groups,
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
