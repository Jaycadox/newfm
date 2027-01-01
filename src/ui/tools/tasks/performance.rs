use super::*;
mod plot;
use crate::monitor::{Pressure, Traffic};
use plot::Metric;
use std::collections::BTreeMap;
const MAX: usize = 90;
const CPU: u32 = 0x5aacf0;
const MEM: u32 = 0xbb87ec;
const IO: u32 = 0x50bf93;
const NET: u32 = 0xe2a251;
struct Tick {
    at: Instant,
    cpu: (f32, f32),
    cores: Vec<(u32, f32, f32)>,
    pressure: [Option<Pressure>; 3],
    memory: f32,
    disks: Rates,
    net: Rates,
    gpu: Vec<(u32, f32)>,
    disk_total: [u64; 2],
    net_total: [u64; 2],
}
// Only graph rates belong in history. The raw counters, queue data and
// cumulative totals stay in the latest Snapshot.
type Rates = BTreeMap<String, (f32, f32)>;
fn rates<'a>(values: impl Iterator<Item = (&'a String, &'a Traffic)>) -> (Rates, [u64; 2]) {
    let mut total = [0u64; 2];
    let series = values
        .map(|(name, v)| {
            if name != "lo" {
                total[0] = total[0].saturating_add(v.rx);
                total[1] = total[1].saturating_add(v.tx);
            }
            (name.clone(), (v.rx as f32, v.tx as f32))
        })
        .collect();
    (series, total)
}
impl Tick {
    fn core(&self, at: usize, number: u32) -> Option<(f32, f32)> {
        let item = self.cores.get(at).filter(|p| p.0 == number).or_else(|| {
            self.cores
                .binary_search_by_key(&number, |p| p.0)
                .ok()
                .map(|i| &self.cores[i])
        });
        item.map(|v| (v.1, v.2))
    }
}
#[derive(Default)]
pub(super) struct History(VecDeque<Tick>);
impl History {
    pub(super) fn push(&mut self, s: &Snapshot) {
        if self.0.len() == MAX {
            self.0.pop_front();
        }
        let (disks, disk_total) = rates(s.disks.iter().map(|(n, d)| (n, &d.traffic)));
        let (net, net_total) = rates(s.net.iter().map(|(n, d)| (n, &d.traffic)));
        let cpu = s.cpus.first().copied().unwrap_or_default();
        self.0.push_back(Tick {
            at: s.at.unwrap_or_else(Instant::now),
            cpu: (cpu.busy, cpu.system),
            cores: s
                .cpus
                .iter()
                .skip(1)
                .filter_map(|c| Some((c.number?, c.busy, c.system)))
                .collect(),
            pressure: s.pressure,
            memory: s.memory.percent(),
            disk_total,
            net_total,
            disks,
            net,
            gpu: s
                .gpus
                .iter()
                .filter_map(|g| Some((g.card, g.percent?)))
                .collect(),
        })
    }
    fn chart<V: Into<Option<(f32, f32)>>>(
        &self,
        caption: String,
        detail: String,
        color: u32,
        height: f32,
        metric: Metric,
        values: impl Fn(&Tick) -> V,
    ) -> Div {
        // An unsampled metric is unknown. Don't draw a fictitious drop to
        // zero when a card sleeps or when the user changes monitoring pages.
        let mut points = Vec::with_capacity(self.0.len());
        for t in self.0.iter().rev() {
            let Some(value) = values(t).into() else { break };
            points.push((t.at, value));
        }
        points.reverse();
        plot::series(caption, detail, color, height, metric, points)
    }
    pub(super) fn io(&self, name: &str, busy: Option<f32>, t: &Traffic) -> Div {
        let disk = busy.is_some();
        let label = busy
            .map(|busy| format!("/dev/{name}  ·  {busy:.0}% busy"))
            .unwrap_or_else(|| name.to_string());
        self.chart(
            label,
            format!("↓ {}/s  ↑ {}/s", bytes(t.rx), bytes(t.tx)),
            if disk { IO } else { NET },
            72.,
            Metric::Throughput,
            |p| {
                let v = if disk {
                    p.disks.get(name)
                } else {
                    p.net.get(name)
                };
                v.copied()
            },
        )
    }
}
// Prefer a regular grid, including when filtering or hotplugging CPUs.
// For prime counts, avoid degrading into one enormous vertical list.
// Every row always consumes the full width without placeholder elements.
fn rows(n: usize, available: usize) -> impl Iterator<Item = usize> {
    let max = available.min(n).max(1);
    let lines = (max.div_ceil(2).max(2)..=max)
        .rev()
        .find(|&cols| n.is_multiple_of(cols))
        .map_or_else(|| n.div_ceil(max), |cols| n / cols);
    (0..lines).map(move |i| n / lines + usize::from(i < n % lines))
}
pub(super) fn grid(items: Vec<Div>, count: usize) -> Div {
    let mut wrap = col().gap_2().flex_shrink_0();
    let mut it = items.into_iter();
    for n in rows(it.len(), count) {
        wrap = wrap.child(
            row()
                .gap_2()
                .items_start()
                .flex_shrink_0()
                .children(it.by_ref().take(n)),
        );
    }
    wrap
}
#[::core::prelude::v1::test]
fn layouts_cover_all_logical_cpus_without_empty_cells() {
    assert_eq!(rows(16, 10).collect::<Vec<_>>(), [8, 8]);
    assert_eq!(rows(16, 6).collect::<Vec<_>>(), [4, 4, 4, 4]);
    assert_eq!(rows(12, 8).collect::<Vec<_>>(), [6, 6]);
    assert_eq!(rows(13, 6).collect::<Vec<_>>(), [5, 4, 4]);
    for n in 0..=512 {
        for cap in 1..=18 {
            let layout = rows(n, cap).collect::<Vec<_>>();
            assert_eq!(layout.iter().sum::<usize>(), n);
            assert!(layout.iter().all(|k| (1..=cap).contains(k)));
            assert!(layout.windows(2).all(|pair| pair[0].abs_diff(pair[1]) <= 1));
        }
    }
}
impl Browser {
    pub(super) fn task_overview(&self, width: f32, cx: &Context<Self>) -> Div {
        let hist = &self.tools.tasks.history;
        let mut charts = Vec::with_capacity(4);
        let Some(last) = hist.0.back() else {
            return div();
        };
        let label = |n: [u64; 2]| {
            if width >= 860. {
                format!("↓ {}  ↑ {}/s", bytes(n[0]), bytes(n[1]))
            } else {
                format!("{}/s", bytes(n[0].saturating_add(n[1])))
            }
        };
        let mut add = |key: &'static str, target: View, content: Div| {
            let tile = content
                .id(key)
                .cursor_pointer()
                .px_1()
                .hover(|d| d.bg(rgb(palette().hover)))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.task_page(target, w, cx);
                    if key == "history-ram" {
                        s.set_tool_input(Tasks, "memory".into(), w, cx);
                    }
                }));
            charts.push(tile);
        };
        add(
            "history-cpu",
            View::Performance,
            hist.chart(
                "CPU".into(),
                format!("{:.1}%", last.cpu.0),
                CPU,
                29.,
                Metric::Percent,
                |t| (t.cpu.0, 0.),
            ),
        );
        add(
            "history-ram",
            View::Performance,
            hist.chart(
                "Memory".into(),
                format!("{:.1}%", last.memory),
                MEM,
                29.,
                Metric::Percent,
                |t| (t.memory, 0.),
            ),
        );
        if width >= 606. {
            add(
                "history-disk",
                View::Storage,
                hist.chart(
                    "Disk".into(),
                    label(last.disk_total),
                    IO,
                    29.,
                    Metric::Throughput,
                    |t| (t.disk_total[0] as f32, t.disk_total[1] as f32),
                ),
            );
            add(
                "history-net",
                View::Network,
                hist.chart(
                    "Network".into(),
                    label(last.net_total),
                    NET,
                    29.,
                    Metric::Throughput,
                    |t| (t.net_total[0] as f32, t.net_total[1] as f32),
                ),
            );
        }
        bar().gap_2().py_0().pb_1().children(charts)
    }
    pub(super) fn task_performance(&self, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let snap = &v.sample;
        let hist = &v.history;
        let mut root = col();
        let cpu = snap.cpus.first().copied().unwrap_or_default();
        let memory = snap.memory;
        let mut top = bar()
            .flex_wrap()
            .child(
                action("core-grid", "Logical CPUs", v.core_grid).on_click(cx.listener(
                    |s, _, _, cx| {
                        s.tools.tasks.core_grid = !s.tools.tasks.core_grid;
                        cx.notify()
                    },
                )),
            )
            .child(small(format!(
                "Load  {}  ·  Uptime {}",
                snap.load,
                monitor::elapsed(snap.uptime)
            )));
        if let Some(speed) = snap.speeds.iter().max().filter(|&&s| s > 0) {
            top = top.child(small(format!("  ·  Peak {speed} MHz")))
        }
        root = root.child(top);
        let cols = if width >= 620. { 2 } else { 1 };
        let mut body = col().px_3().py_2().gap_2();
        let matches = |title: &str| title.to_lowercase().contains(q);
        let mut charts = vec![];
        if matches("CPU processor kernel") {
            charts.push(hist.chart(
                "CPU".into(),
                format!("{:.1}%  ·  Kernel {:.1}%", cpu.busy, cpu.system),
                CPU,
                100.,
                Metric::Cpu,
                |t| t.cpu,
            ))
        }
        if matches("RAM memory swap") {
            charts.push(hist.chart(
                "Memory".into(),
                format!(
                    "{} / {}  ·  {:.1}%",
                    bytes(memory.total.saturating_sub(memory.available)),
                    bytes(memory.total),
                    memory.percent()
                ),
                MEM,
                100.,
                Metric::Percent,
                |t| (t.memory, 0.),
            ))
        }
        if !charts.is_empty() {
            body = body.child(grid(charts, cols))
        }
        if v.core_grid {
            let columns = ((width - 16.) / 139.).clamp(1., 16.) as usize;
            let tile_width = (width - 16.) / columns as f32;
            let tiles = snap
                .cpus
                .iter()
                .enumerate()
                .skip(1)
                .filter_map(|(i, c)| {
                    let number = c.number?;
                    let label = format!("CPU {number}");
                    if !matches(&label) {
                        return None;
                    }
                    let detail = if tile_width >= 164.
                        && let Some(&mhz) = snap.speeds.get(i - 1).filter(|&&v| v > 0)
                    {
                        format!("{:.1} GHz  ·  {:.0}%", mhz as f32 / 1000., c.busy)
                    } else {
                        format!("{:.0}%", c.busy)
                    };
                    Some(hist.chart(label, detail, CPU, 58., Metric::Cpu, |t| {
                        t.core(i - 1, number)
                    }))
                })
                .collect::<Vec<_>>();
            if !tiles.is_empty() {
                body = body.child(grid(tiles, columns))
            }
        }
        let gpus = snap
            .gpus
            .iter()
            .filter(|g| matches(&format!("GPU {}", g.name)))
            .map(|g| {
                let mut info = String::new();
                if let Some(n) = g.temp {
                    info.push_str(&format!("  ·  {n:.0} °C"))
                }
                if let Some(n) = g.power {
                    info.push_str(&format!("  ·  {n:.1} W"))
                }
                if g.vram > 0 {
                    info.push_str(&format!("  ·  VRAM {} / {}", bytes(g.used), bytes(g.vram)))
                }
                col()
                    .flex_1()
                    .child(
                        hist.chart(
                            g.name.clone(),
                            g.percent
                                .map(|n| format!("{n:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                            IO,
                            72.,
                            Metric::Percent,
                            |t| {
                                t.gpu
                                    .iter()
                                    .find(|(id, _)| *id == g.card)
                                    .map(|(_, v)| (*v, 0.))
                            },
                        ),
                    )
                    .child(small(info.trim_start_matches("  ·  ").to_string()))
            })
            .collect::<Vec<_>>();
        if !gpus.is_empty() {
            body = body.child(grid(gpus, cols))
        }
        let stalls = ["CPU", "Memory", "I/O"]
            .iter()
            .enumerate()
            .filter_map(|(i, name)| {
                let p = snap.pressure[i]?;
                if !matches(&format!("Resource pressure PSI stalls {name}")) {
                    return None;
                }
                let detail = if let Some(full) = p.full {
                    format!("{:.2}%  ·  Full {full:.2}%", p.some)
                } else {
                    format!("{:.2}%", p.some)
                };
                Some(hist.chart(
                    (*name).into(),
                    detail,
                    [CPU, MEM, IO][i],
                    58.,
                    Metric::Pressure,
                    |t| t.pressure[i].map(|p| (p.some, p.full.unwrap_or_default())),
                ))
            })
            .collect::<Vec<_>>();
        if !stalls.is_empty() {
            body = body
                .child(section(
                    "Resource pressure  ·  Stalled time over 10 seconds",
                ))
                .child(grid(stalls, if width >= 735. { 3 } else { 1 }));
        }
        if matches("RAM memory swap") {
            let cells = [
                ("Available", memory.available),
                ("Cached", memory.cached),
                ("Active", memory.active),
                ("Buffers", memory.buffers),
                ("Dirty", memory.dirty),
                ("Slab", memory.slab),
                ("Anonymous", memory.anon),
                ("Swap used", memory.swap.saturating_sub(memory.swap_free)),
                ("Swap total", memory.swap),
            ];
            body = body.child(section("Memory")).child(grid(
                cells
                    .into_iter()
                    .map(|(title, n)| info_pair(title, bytes(n)).flex_1())
                    .collect(),
                ((width / 255.) as usize).clamp(1, 5),
            ))
        }
        let sensors = snap
            .sensors
            .iter()
            .filter(|(k, _)| matches(k))
            .map(|(name, value)| info_pair(name.clone(), value.clone()).flex_1())
            .collect::<Vec<_>>();
        if !sensors.is_empty() {
            body = body
                .child(section("Sensors"))
                .child(grid(sensors, ((width / 262.) as usize).clamp(1, 5)))
        }
        root.child(self.tool_scroll(Tasks, body, cx))
    }
}

struct ProcessPoint {
    at: Instant,
    cpu: f32,
    rss: u64,
    io: Option<Traffic>,
}
#[derive(Default)]
pub(super) struct Activity {
    id: Option<Identity>,
    at: Option<Instant>,
    points: VecDeque<ProcessPoint>,
}
impl Activity {
    pub(super) fn observe(&mut self, s: &Snapshot, id: Option<Identity>) {
        let Some(p) = id.and_then(|id| s.processes.get(&id.pid).filter(|p| p.id == id)) else {
            *self = Self::default();
            return;
        };
        if self.id != id {
            self.id = id;
            self.at = None;
            self.points.clear();
        }
        if self.at == s.at {
            return;
        }
        self.at = s.at;
        if self.points.len() == MAX {
            self.points.pop_front();
        }
        self.points.push_back(ProcessPoint {
            at: s.at.unwrap_or_else(Instant::now),
            cpu: p.cpu,
            rss: p.mem,
            io: p.io,
        });
    }
    pub(super) fn graphs(&self, width: f32, height: f32, id: Identity) -> Div {
        let Some(last) = self.points.back().filter(|_| self.id == Some(id)) else {
            return div();
        };
        let mut row = row().px_2().gap_3().flex_shrink_0();
        row = row.child(plot::series(
            "CPU".into(),
            format!("{:.1}%", last.cpu),
            CPU,
            height,
            Metric::Process,
            self.points.iter().map(|v| (v.at, (v.cpu, 0.))).collect(),
        ));
        row = row.child(plot::series(
            "Resident".into(),
            bytes(last.rss),
            MEM,
            height,
            Metric::Bytes,
            self.points
                .iter()
                .map(|v| (v.at, (v.rss as f32, 0.)))
                .collect(),
        ));
        if let Some(io) = last.io
            && width >= 610.
        {
            let detail = if width > 790. {
                format!("↓ {}  ↑ {}/s", bytes(io.rx), bytes(io.tx))
            } else {
                format!("{}/s", bytes(io.rx.saturating_add(io.tx)))
            };
            row = row.child(plot::series(
                "Disk".into(),
                detail,
                IO,
                height,
                Metric::Throughput,
                self.points
                    .iter()
                    .map(|v| {
                        (
                            v.at,
                            v.io.map(|t| (t.rx as f32, t.tx as f32)).unwrap_or_default(),
                        )
                    })
                    .collect(),
            ));
        }
        row
    }
}
