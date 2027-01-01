use super::*;
use crate::monitor::{Cpu, Traffic};
use std::collections::BTreeMap;
const MAX: usize = 90;
const CPU: u32 = 0x5aacf0;
const MEM: u32 = 0xbb87ec;
const IO: u32 = 0x50bf93;
const NET: u32 = 0xe2a251;
struct Tick {
    cpus: Vec<Cpu>,
    memory: f32,
    disks: BTreeMap<String, Traffic>,
    net: BTreeMap<String, Traffic>,
    gpu: Vec<f32>,
    disk_total: [u64; 2],
    net_total: [u64; 2],
}
fn total(rates: &BTreeMap<String, Traffic>) -> [u64; 2] {
    let mut total = [0u64; 2];
    for (name, v) in rates {
        if name != "lo" {
            total[0] = total[0].saturating_add(v.rx);
            total[1] = total[1].saturating_add(v.tx);
        }
    }
    total
}
#[derive(Default)]
pub(super) struct History(VecDeque<Tick>);
impl History {
    pub(super) fn push(&mut self, s: &Snapshot) {
        if self.0.len() == MAX {
            self.0.pop_front();
        }
        self.0.push_back(Tick {
            cpus: s.cpus.clone(),
            memory: s.memory.percent(),
            disk_total: total(&s.disks),
            net_total: total(&s.net),
            disks: s.disks.clone(),
            net: s.net.clone(),
            gpu: s
                .gpus
                .iter()
                .map(|g| g.percent.unwrap_or_default())
                .collect(),
        })
    }
    fn chart(
        &self,
        caption: String,
        detail: String,
        color: u32,
        height: f32,
        auto: bool,
        values: impl Fn(&Tick) -> (f32, f32),
    ) -> Div {
        let points = self.0.iter().map(values).collect::<Vec<_>>();
        Self::series(
            caption,
            detail,
            color,
            height,
            if auto { 1024. } else { 0. },
            points,
        )
    }
    fn series(
        caption: String,
        detail: String,
        color: u32,
        height: f32,
        minimum: f32,
        mut points: Vec<(f32, f32)>,
    ) -> Div {
        // Show the first measurement without fabricating past samples.
        if points.len() == 1 {
            points.push(points[0]);
        }
        let peak = if minimum > 0. {
            points
                .iter()
                .map(|(a, b)| a.max(*b))
                .fold(minimum, f32::max)
                * 1.1
        } else {
            100.
        };
        let guide = palette().line;
        let bg = palette().bar;
        let plot = canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                let wpx = f32::from(b.size.width);
                let hpx = f32::from(b.size.height);
                if wpx < 2. || hpx < 2. {
                    return;
                }
                let point_at =
                    |x: f32, y: f32| b.origin + point(px(x * wpx), px(y * (hpx - 2.) + 1.));
                let mut lines = PathBuilder::stroke(px(1.));
                for i in 1..if hpx > 44. { 4 } else { 1 } {
                    let y = i as f32 / 4.;
                    lines.move_to(point_at(0., y));
                    lines.line_to(point_at(1., y))
                }
                for i in 1..8 {
                    let x = i as f32 / 8.;
                    lines.move_to(point_at(x, 0.));
                    lines.line_to(point_at(x, 1.))
                }
                if let Ok(path) = lines.build() {
                    w.paint_path(path, rgb(guide).opacity(0.55))
                }
                for index in 0..2 {
                    if index == 1 && !points.iter().any(|(_, v)| *v > 0.) {
                        continue;
                    }
                    let mut curve = PathBuilder::stroke(px(if index == 0 { 1.65 } else { 1.1 }));
                    let mut area = PathBuilder::fill();
                    let count = (points.len().max(24) - 1) as f32;
                    for (i, (a, b)) in points.iter().enumerate() {
                        let val = if index == 0 { a } else { b };
                        let x = 1. - (points.len() - 1 - i) as f32 / count;
                        let at = point_at(x, 1. - (val / peak).clamp(0., 1.));
                        if i == 0 {
                            curve.move_to(at);
                            area.move_to(point_at(x, 1.))
                        } else {
                            curve.line_to(at)
                        }
                        area.line_to(at)
                    }
                    if points.len() > 1 {
                        area.line_to(point_at(1., 1.));
                        area.close();
                        if index == 0
                            && let Ok(path) = area.build()
                        {
                            w.paint_path(path, rgb(color).opacity(0.14))
                        }
                        if let Ok(path) = curve.build() {
                            w.paint_path(path, rgb(if index == 0 { color } else { 0xea7c79 }))
                        }
                    }
                }
            },
        )
        .w_full()
        .h(dp(height))
        .bg(rgb(bg));
        col()
            .min_w_0()
            .flex_1()
            .child(
                row()
                    .h(dp(24.))
                    .gap_1()
                    .child(div().flex_1().truncate().child(caption))
                    .child(small(detail).text_color(rgb(color))),
            )
            .child(plot)
    }
    pub(super) fn io(&self, name: &str, disk: bool, t: &Traffic) -> Div {
        let label = if disk {
            format!("/dev/{name}  ·  {:.0}% busy", t.busy)
        } else {
            name.to_string()
        };
        self.chart(
            label,
            format!("↓ {}/s  ↑ {}/s", bytes(t.rx), bytes(t.tx)),
            if disk { IO } else { NET },
            72.,
            true,
            |p| {
                let v = if disk {
                    p.disks.get(name)
                } else {
                    p.net.get(name)
                };
                v.map(|v| (v.rx as f32, v.tx as f32)).unwrap_or_default()
            },
        )
    }
}
pub(super) fn grid(items: Vec<Div>, count: usize) -> Div {
    let mut wrap = col().gap_2().flex_shrink_0();
    let mut it = items.into_iter();
    while it.len() > 0 {
        let mut line = row().gap_2().items_start().flex_shrink_0();
        for _ in 0..count.max(1) {
            line = line.child(it.next().unwrap_or_else(|| div().flex_1()))
        }
        wrap = wrap.child(line)
    }
    wrap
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
                format!(
                    "{:.1}%",
                    last.cpus.first().copied().unwrap_or_default().busy
                ),
                CPU,
                29.,
                false,
                |t| (t.cpus.first().copied().unwrap_or_default().busy, 0.),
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
                false,
                |t| (t.memory, 0.),
            ),
        );
        if width >= 606. {
            add(
                "history-disk",
                View::Storage,
                hist.chart("Disk".into(), label(last.disk_total), IO, 29., true, |t| {
                    (t.disk_total[0] as f32, t.disk_total[1] as f32)
                }),
            );
            add(
                "history-net",
                View::Network,
                hist.chart(
                    "Network".into(),
                    label(last.net_total),
                    NET,
                    29.,
                    true,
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
                false,
                |t| {
                    t.cpus
                        .first()
                        .map(|c| (c.busy, c.system))
                        .unwrap_or_default()
                },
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
                false,
                |t| (t.memory, 0.),
            ))
        }
        if !charts.is_empty() {
            body = body.child(grid(charts, cols))
        }
        if v.core_grid {
            let tiles = snap
                .cpus
                .iter()
                .enumerate()
                .skip(1)
                .take(256)
                .filter_map(|(i, c)| {
                    let label = format!("CPU {}", i - 1);
                    if !matches(&label) {
                        return None;
                    }
                    Some(
                        hist.chart(label, format!("{:.0}%", c.busy), CPU, 58., false, |t| {
                            t.cpus
                                .get(i)
                                .map(|v| (v.busy, v.system))
                                .unwrap_or_default()
                        }),
                    )
                })
                .collect::<Vec<_>>();
            if !tiles.is_empty() {
                body = body.child(grid(tiles, ((width / 148.) as usize).clamp(1, 12)))
            }
        }
        let gpus = snap
            .gpus
            .iter()
            .enumerate()
            .filter(|(_, g)| matches(&format!("GPU {}", g.name)))
            .map(|(i, g)| {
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
                            false,
                            |t| (t.gpu.get(i).copied().unwrap_or(0.), 0.),
                        ),
                    )
                    .child(small(info.trim_start_matches("  ·  ").to_string()))
            })
            .collect::<Vec<_>>();
        if !gpus.is_empty() {
            body = body.child(grid(gpus, cols))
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
        row = row.child(History::series(
            "CPU".into(),
            format!("{:.1}%", last.cpu),
            CPU,
            height,
            100.,
            self.points.iter().map(|v| (v.cpu, 0.)).collect(),
        ));
        row = row.child(History::series(
            "Resident".into(),
            bytes(last.rss),
            MEM,
            height,
            1024.,
            self.points.iter().map(|v| (v.rss as f32, 0.)).collect(),
        ));
        if let Some(io) = last.io
            && width >= 610.
        {
            let detail = if width > 790. {
                format!("↓ {}  ↑ {}/s", bytes(io.rx), bytes(io.tx))
            } else {
                format!("{}/s", bytes(io.rx.saturating_add(io.tx)))
            };
            row = row.child(History::series(
                "Disk".into(),
                detail,
                IO,
                height,
                1024.,
                self.points
                    .iter()
                    .map(|v| v.io.map(|t| (t.rx as f32, t.tx as f32)).unwrap_or_default())
                    .collect(),
            ));
        }
        row
    }
}
