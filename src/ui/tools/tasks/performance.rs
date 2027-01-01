use super::*;
mod dashboard;
mod facts;
mod plot;
mod traffic;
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
    owners: HashMap<Identity, [u64; 2]>,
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
            owners: s
                .owners
                .iter()
                .filter(|o| o.sampled)
                .take(128)
                .filter_map(|o| {
                    let t = o.transfer?;
                    Some((o.id?, [t.rx, t.tx]))
                })
                .collect(),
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
        let v = &self.tools.tasks;
        let hist = &v.history;
        let Some(last) = hist.0.back() else {
            return div();
        };
        // Preserve card identity when utilization crosses over, and never
        // represent missing readings from a sleeping card as zero load.
        let devices = last
            .gpu
            .iter()
            .filter(|g| g.busy.is_some() || g.used.is_some() || g.watts.is_some());
        let n = devices.clone().count();
        let count = (n + 4) as f32;
        let gap = 4.;
        let h = ((height - gap) / count - gap - 24.).max(37.);
        let label = |n: [u64; 2]| {
            if width >= 238. {
                format!("↓ {}  ↑ {}/s", bytes(n[0]), bytes(n[1]))
            } else {
                format!("{}/s", bytes(n[0].saturating_add(n[1])))
            }
        };
        let mut charts = Vec::with_capacity(4 + n);
        let mut add = |target: Focus, content: Div| {
            let tile = content
                .id(("history", charts.len()))
                .cursor_pointer()
                .flex_none()
                .h(dp(24. + h))
                .px_1()
                .hover(|d| d.bg(rgb(palette().hover)))
                .on_activate(cx.listener(move |s, _, w, cx| {
                    s.task_page(View::Performance, w, cx);
                    s.metric_details(Some(target.clone()), cx);
                }));
            charts.push(tile);
        };
        for tile in [dashboard::Tile::Cpu, dashboard::Tile::Memory] {
            let (focus, plot) = tile.render(&v.sample, hist, width - 16., h);
            add(focus, plot);
        }
        for g in devices {
            let id = g.id;
            let mut caption = if n == 1 {
                "GPU".into()
            } else {
                format!("GPU {id}")
            };
            if width >= 248.
                && let Some(card) = v.sample.gpus.iter().find(|card| card.card == id)
            {
                let vendor = card.name.split_once(" · ").map_or_else(
                    || card.name.split_ascii_whitespace().next().unwrap_or(""),
                    |(_, name)| name,
                );
                if matches!(vendor, "NVIDIA" | "AMD" | "Intel") {
                    caption.push_str(" · ");
                    caption.push_str(vendor);
                }
            }
            let chart = if let Some(p) = g.busy {
                let mut detail = format!("{p:.0}%");
                if width >= 250.
                    && let Some((used, _)) = g.used
                {
                    detail = format!("{}  ·  {detail}", bytes(used));
                }
                hist.power_chart(caption, detail, dashboard::GPU, h, Some(id))
            } else if let Some((used, total)) = g.used {
                hist.chart(
                    format!("{caption} VRAM"),
                    bytes(used),
                    dashboard::VRAM,
                    h,
                    Metric::Capacity(total),
                    |t| {
                        let (used, capacity) = t.gpu(id)?.used?;
                        (total == capacity).then_some((used as f32, 0.))
                    },
                )
            } else {
                hist.chart(
                    caption,
                    format!("{:.1} W", g.watts.unwrap_or_default()),
                    plot::power_color(),
                    h,
                    Metric::Watts,
                    |t| Some((t.gpu(id)?.watts?, 0.)),
                )
            };
            add(Focus::Graphics(id), chart)
        }
        add(
            Focus::Disk(None),
            hist.chart(
                "Disk".into(),
                label(last.disk_total),
                IO,
                h,
                Metric::Throughput,
                |t| (t.disk_total[0] as f32, t.disk_total[1] as f32),
            ),
        );
        add(
            Focus::Network(None),
            hist.chart(
                "Network".into(),
                label(last.net_total),
                NET,
                h,
                Metric::Throughput,
                |t| (t.net_total[0] as f32, t.net_total[1] as f32),
            ),
        );
        let body = col()
            .id("task-overview")
            .size_full()
            .px_1()
            .pb(dp(gap))
            .gap(dp(gap))
            .children(charts)
            .track_scroll(&v.overview)
            .overflow_y_scroll();
        div()
            .relative()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(self.viewport(Surface::TaskOverview, Some(&v.overview), body, cx))
            .child(Scrollbar::vertical(&v.overview).id("task-overview-scroll"))
    }
}

struct ProcessPoint {
    at: Instant,
    cpu: f32,
    rss: u64,
    watts: Option<f32>,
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
            watts: p.energy.watts,
            io: p.io,
            graphics: p.graphics,
        });
    }
    pub(super) fn graphs(&self, width: f32, room: f32, id: Identity) -> Div {
        let Some(last) = self.points.back().filter(|_| self.id == Some(id)) else {
            return div();
        };
        let gpu = last.graphics.busy.is_some() || last.graphics.vram.is_some();
        let has_power = last.watts.is_some();
        let short = width < 344.;
        let rows = 1 + usize::from(last.io.is_some() || has_power) + usize::from(gpu);
        let height = ((room - 18.) / rows as f32 - 28.).clamp(62., 135.);
        let panel = || row().gap(dp(5.)).flex_shrink_0();
        let tiles = panel()
            .child(plot::series(
                "CPU".into(),
                format!("{:.1}%", last.cpu),
                CPU,
                height,
                Metric::Process,
                self.points.iter().map(|v| (v.at, (v.cpu, 0.))).collect(),
            ))
            .child(plot::series(
                (if short { "RAM" } else { "Memory" }).into(),
                bytes(last.rss),
                MEM,
                height,
                Metric::Bytes,
                self.points
                    .iter()
                    .map(|v| (v.at, (v.rss as f32, 0.)))
                    .collect(),
            ));
        let mut stack = col().gap(dp(5.)).flex_shrink_0().child(tiles);
        if last.io.is_some() || has_power {
            let mut lower = panel();
            if let Some(io) = last.io {
                if has_power {
                    lower = lower.child(plot::series(
                        "Disk".into(),
                        format!("{}/s", bytes(io.rx.saturating_add(io.tx))),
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
                } else {
                    for (name, rate, color, read) in
                        [("Read", io.rx, IO, true), ("Write", io.tx, 0xf1887d, false)]
                    {
                        lower = lower.child(plot::series(
                            name.into(),
                            format!("{}/s", bytes(rate)),
                            color,
                            height,
                            Metric::Throughput,
                            self.points
                                .iter()
                                .map(|v| {
                                    let t = v.io.unwrap_or_default();
                                    (v.at, ((if read { t.rx } else { t.tx }) as f32, 0.))
                                })
                                .collect(),
                        ));
                    }
                }
            }
            if let Some(power) = last.watts {
                let readings = self
                    .points
                    .iter()
                    .rev()
                    .map_while(|v| Some((v.at, (v.watts?, 0.))))
                    .collect::<Vec<_>>();
                lower = lower.child(plot::series(
                    (if short { "Est. W" } else { "Est. power" }).into(),
                    format!("{power:.2} W"),
                    plot::power_color(),
                    height,
                    Metric::Watts,
                    readings.into_iter().rev().collect(),
                ));
            }
            stack = stack.child(lower);
        }
        if gpu {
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
