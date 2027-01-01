//! Optional process attribution. NVML provides device-wide client lists.
//! Open DRM nodes are recognized by their procfs links. Read counters from
//! fdinfo only for a node belonging to an already active card.
use super::*;

#[derive(Default, Clone, Copy, Debug)]
pub struct GpuUse {
    pub vram: Option<u64>,
    pub busy: Option<f32>,
}
impl GpuUse {
    pub fn merge(&mut self, other: Self) {
        if let Some(bytes) = other.vram {
            self.vram = Some(self.vram.unwrap_or(0).saturating_add(bytes));
        }
        if let Some(n) = other.busy {
            self.busy = Some(self.busy.unwrap_or(0.) + n);
        }
    }
}

#[derive(Hash, PartialEq, Eq)]
struct Key {
    owner: Identity,
    client: u64,
    device: String,
}
#[derive(Default)]
pub(super) struct Report {
    handles: super::fds::GraphicsIndex,
    nodes: HashMap<String, PathBuf>,
    engines: HashMap<Key, Vec<(String, u64)>>,
    usage: HashMap<u32, GpuUse>,
    rates: HashMap<(u32, u32), f32>,
}
impl Report {
    pub(super) fn register(&mut self, path: &Path) {
        for node in names(path.join("drm")) {
            if ["card", "renderD"].iter().any(|prefix| {
                node.strip_prefix(prefix)
                    .is_some_and(|n| n.parse::<u32>().is_ok())
            }) {
                self.nodes
                    .insert(format!("/dev/dri/{node}"), path.to_owned());
            }
        }
    }
    pub(super) fn add(
        &mut self,
        card: Option<u32>,
        pid: u32,
        vram: Option<u64>,
        busy: Option<f32>,
    ) {
        if let (Some(card), Some(rate)) = (card, busy) {
            *self.rates.entry((card, pid)).or_default() += rate;
        }
        self.usage
            .entry(pid)
            .or_default()
            .merge(GpuUse { vram, busy })
    }
    fn record(
        &mut self,
        id: Identity,
        device: &str,
        info: &str,
        last: Option<&Report>,
        seconds: f64,
    ) {
        let mut client = None;
        let mut engines = Vec::new();
        let mut total = None;
        let mut resident = None;
        let mut pci = device;
        for line in info.lines() {
            let Some((field, raw)) = line.split_once(':') else {
                continue;
            };
            if field == "drm-pdev" {
                pci = raw.trim();
                continue;
            }
            let mut parts = raw.split_ascii_whitespace();
            let Some(n) = parts.next().and_then(|n| n.parse::<u64>().ok()) else {
                continue;
            };
            let unit = parts.next().unwrap_or_default();
            let size = || match unit {
                "KiB" => Some(n.saturating_mul(1024)),
                "MiB" => Some(n.saturating_mul(1048576)),
                "B" | "bytes" | "" => Some(n),
                _ => None,
            };
            match field {
                "drm-client-id" => client = Some(n),
                "drm-memory-vram" | "drm-total-vram" | "drm-total-local0" => total = size(),
                "drm-resident-vram" | "drm-resident-local0" => resident = size(),
                s if s.starts_with("drm-engine-") && unit == "ns" => {
                    engines.push((s.to_string(), n))
                }
                _ => {}
            }
        }
        let Some(client) = client else { return };
        let key = Key {
            owner: id,
            device: pci.to_owned(),
            client,
        };
        if self.engines.contains_key(&key) {
            return;
        }
        let old = last.and_then(|r| r.engines.get(&key));
        // Independent engines may run simultaneously. Use the busiest
        // reported engine for one DRM client rather than adding their times.
        let mut busy = None;
        if let Some(old) = old {
            for (engine, ns) in &engines {
                if let Some((_, begin)) = old.iter().find(|(k, _)| k == engine)
                    && ns >= begin
                {
                    let n =
                        ((*ns - *begin) as f64 / (seconds * 10_000_000.)).clamp(0., 100.) as f32;
                    busy = Some(n.max(busy.unwrap_or(0.)));
                }
            }
        }
        self.engines.insert(key, engines);
        let card = self.nodes.get(device).and_then(|path| {
            path.parent()?
                .file_name()?
                .to_str()?
                .strip_prefix("card")?
                .parse()
                .ok()
        });
        self.add(card, id.pid, resident.or(total), busy)
    }
}

impl Snapshot {
    // DRM time counters need two observations. Reserve the columns as
    // soon as we see an engine so the first live rate doesn't move the list.
    pub fn gpu_columns(&self) -> (bool, bool) {
        let Some(report) = &self.graphics else {
            return (false, false);
        };
        (
            report.engines.values().any(|v| !v.is_empty())
                || report.usage.values().any(|v| v.busy.is_some()),
            report.usage.values().any(|v| v.vram.is_some()),
        )
    }
    pub fn gpu_processes(&mut self, last: Option<&Self>) {
        let mut report = Report::default();
        self.gpus = hardware::devices(Some(&mut report));
        if !report.nodes.is_empty() {
            let previous = last.and_then(|s| s.graphics.as_ref());
            let elapsed = last
                .and_then(|s| s.at)
                .zip(self.at)
                .map(|(a, b)| b.saturating_duration_since(a).as_secs_f64())
                .unwrap_or(1.)
                .max(0.001);
            report.handles = super::fds::graphics(
                &self.processes,
                previous.map(|s| &s.handles),
                |id, fd, target| {
                    if let Some(device) = report.nodes.get(target)
                        && !hardware::sleeping(device)
                        && let Some(text) = string(format!("/proc/{}/fdinfo/{fd}", id.pid), 16384)
                    {
                        report.record(id, target, &text, previous, elapsed);
                    }
                },
            );
        }
        for (pid, stats) in &report.usage {
            if let Some(proc) = self.processes.get_mut(pid) {
                proc.graphics = *stats;
            }
        }
        self.estimate_energy(last, &std::mem::take(&mut report.rates));
        self.graphics = Some(report)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn client_duplicates_and_reset() {
        let id = Identity { pid: 77, start: 2 };
        let mut first = Report::default();
        let mut second = Report::default();
        let meta = |n: u64| {
            format!(
                "drm-client-id:\t32\ndrm-pdev: 0000:03:00.0\ndrm-memory-vram: 2048 KiB\ndrm-resident-vram: 1000 KiB\ndrm-engine-gfx: {n} ns\ndrm-engine-compute: 0 ns"
            )
        };
        first.record(id, "card1", &meta(100), None, 1.);
        second.record(id, "card1", &meta(500_000_100), Some(&first), 1.);
        second.record(id, "renderD128", &meta(500_000_120), Some(&first), 1.);
        assert_eq!(second.usage[&77].vram, Some(1_024_000));
        assert_eq!(second.usage[&77].busy, Some(50.));
        let mut reused = Report::default();
        reused.record(
            Identity { pid: 77, start: 3 },
            "card1",
            &meta(500_000_100),
            Some(&first),
            1.,
        );
        assert_eq!(reused.usage[&77].busy, None);
    }
    #[test]
    #[ignore = "Local graphics counters while the task tab is visible"]
    fn graphics_cost() {
        let mut prev = Snapshot::default();
        let mut times = vec![];
        for _ in 0..9 {
            let mut next = Snapshot::read(
                Some(&prev),
                Page::Processes,
                None,
                false,
                None,
                &Default::default(),
            );
            let start = Instant::now();
            next.gpu_processes(Some(&prev));
            times.push(start.elapsed());
            prev = next;
        }
        times.sort();
        eprintln!(
            "Active graphics clients {} · cards {} · reported VRAM {} · median {:.2?}",
            prev.graphics.as_ref().unwrap().usage.len(),
            prev.gpus.len(),
            prev.processes
                .values()
                .filter_map(|p| p.graphics.vram)
                .sum::<u64>(),
            times[4]
        );
    }
}
