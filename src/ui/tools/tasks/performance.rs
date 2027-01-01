use super::*;
mod dashboard;
mod facts;
mod plot;
use crate::monitor::{Pressure, Traffic};
pub(super) use dashboard::Focus;
use plot::Metric;
use std::collections::BTreeMap;
const MAX: usize = 90;
const CPU: u32 = 0x5aacf0;
const MEM: u32 = 0xbb87ec;
const IO: u32 = 0x50bf93;
const NET: u32 = 0xe2a251;
struct GpuPoint {
    id: u32,
    busy: Option<f32>,
    used: Option<(u64, u64)>,
    watts: Option<f32>,
}
struct Tick {
    at: Instant,
    cpu: (f32, f32),
    cores: Vec<(u32, f32, f32)>,
    pressure: [Option<Pressure>; 3],
    memory: f32,
    disks: Rates,
    net: Rates,
    gpu: Vec<GpuPoint>,
    watts: Option<f32>,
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
    fn gpu(&self, num: u32) -> Option<&GpuPoint> {
        self.gpu.iter().find(|p| p.id == num)
    }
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
            watts: s.power.watts,
            gpu: s
                .gpus
                .iter()
                .map(|g| GpuPoint {
                    id: g.card,
                    busy: g.percent,
                    used: (g.vram > 0).then_some((g.used, g.vram)),
                    watts: g.power,
                })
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
    fn power_chart(
        &self,
        caption: String,
        detail: String,
        color: u32,
        height: f32,
        card: Option<u32>,
    ) -> Div {
        let mut power = Vec::with_capacity(self.0.len());
        let mut points = Vec::with_capacity(self.0.len());
        for t in self.0.iter().rev() {
            if let Some(id) = card {
                let Some(g) = t.gpu(id) else { break };
                let Some(busy) = g.busy else { break };
                points.push((t.at, (busy, 0.)));
                power.push(g.watts);
            } else {
                points.push((t.at, t.cpu));
                power.push(t.watts);
            }
        }
        power.reverse();
        points.reverse();
        plot::series_power(
            caption,
            detail,
            color,
            height,
            if card.is_some() {
                Metric::Percent
            } else {
                Metric::Cpu
            },
            points,
            power,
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
    pub(super) fn task_overview(&self, width: f32, height: f32, cx: &Context<Self>) -> Div {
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
        let mut add = |key: &'static str, target: Option<Focus>, content: Div| {
            let tile = content
                .id(key)
                .cursor_pointer()
                .px_1()
                .hover(|d| d.bg(rgb(palette().hover)))
                .on_activate(cx.listener(move |s, _, w, cx| {
                    s.task_page(View::Performance, w, cx);
                    if let Some(f) = target.clone() {
                        s.tools.tasks.metric = Some(f);
                        s.tools.tasks.specs = true;
                    }
                }));
            charts.push(tile);
        };
        add(
            "history-cpu",
            None,
            hist.chart(
                "CPU".into(),
                format!("{:.1}%", last.cpu.0),
                CPU,
                height,
                Metric::Percent,
                |t| (t.cpu.0, 0.),
            ),
        );
        add(
            "history-ram",
            Some(Focus::Memory),
            hist.chart(
                "Memory".into(),
                format!("{:.1}%", last.memory),
                MEM,
                height,
                Metric::Percent,
                |t| (t.memory, 0.),
            ),
        );
        if width >= 606. {
            add(
                "history-disk",
                Some(Focus::Disk(None)),
                hist.chart(
                    "Disk".into(),
                    label(last.disk_total),
                    IO,
                    height,
                    Metric::Throughput,
                    |t| (t.disk_total[0] as f32, t.disk_total[1] as f32),
                ),
            );
            add(
                "history-net",
                Some(Focus::Network(None)),
                hist.chart(
                    "Network".into(),
                    label(last.net_total),
                    NET,
                    height,
                    Metric::Throughput,
                    |t| (t.net_total[0] as f32, t.net_total[1] as f32),
                ),
            );
        }
        row().px_1().flex_shrink_0().gap_1().children(charts)
    }
}

struct ProcessPoint {
    at: Instant,
    cpu: f32,
    rss: u64,
    io: Option<Traffic>,
    graphics: monitor::GpuUse,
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
            graphics: p.graphics,
        });
    }
    pub(super) fn graphs(&self, width: f32, height: f32, id: Identity) -> Div {
        let Some(last) = self.points.back().filter(|_| self.id == Some(id)) else {
            return div();
        };
        let mut tiles = row().gap_2().flex_shrink_0();
        tiles = tiles.child(plot::series(
            "CPU".into(),
            format!("{:.1}%", last.cpu),
            CPU,
            height,
            Metric::Process,
            self.points.iter().map(|v| (v.at, (v.cpu, 0.))).collect(),
        ));
        tiles = tiles.child(plot::series(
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
        let mut stack = col().flex_shrink_0().child(tiles);
        if let Some(io) = last.io {
            let detail = if width > 267. {
                format!("↓ {}  ↑ {}/s", bytes(io.rx), bytes(io.tx))
            } else {
                format!("{}/s", bytes(io.rx.saturating_add(io.tx)))
            };
            stack = stack.child(
                row().flex_shrink_0().child(plot::series(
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
                )),
            );
        }
        if last.graphics.busy.is_some() || last.graphics.vram.is_some() {
            let mut graphs = row().gap_2().flex_shrink_0();
            if let Some(p) = last.graphics.busy {
                graphs = graphs.child(plot::series(
                    "GPU".into(),
                    format!("{p:.1}%"),
                    IO,
                    height,
                    Metric::Process,
                    self.points
                        .iter()
                        .rev()
                        .map_while(|v| Some((v.at, (v.graphics.busy?, 0.))))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect(),
                ));
            }
            if let Some(mem) = last.graphics.vram {
                graphs = graphs.child(plot::series(
                    "VRAM".into(),
                    bytes(mem),
                    MEM,
                    height,
                    Metric::Bytes,
                    self.points
                        .iter()
                        .rev()
                        .map_while(|v| Some((v.at, (v.graphics.vram? as f32, 0.))))
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect(),
                ));
            }
            stack = stack.child(graphs);
        }
        stack
    }
}
