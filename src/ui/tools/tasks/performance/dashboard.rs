//! Hardware, utilization and device throughput share one measured viewport.
//! Divide the remaining height by row weights after accounting for every
//! caption and gutter. Small tiles can scroll instead of crushing the plots.
use super::super::controls::Axis;
use super::*;

pub(super) const GPU: u32 = 0x4dcaae;
pub(super) const VRAM: u32 = 0x9b91f4;
const TITLE: f32 = 24.;
const GAP: f32 = 5.;
const COLUMN_GAP: f32 = 12.;
const PAD: f32 = 9.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui::tools::tasks) enum Focus {
    Cpu,
    Memory,
    Graphics(u32),
    Disk(Option<String>),
    Network(Option<String>),
    Pressure,
}
impl Focus {
    pub(super) fn title(&self) -> String {
        match self {
            Self::Cpu => "Processor".into(),
            Self::Memory => "Memory".into(),
            Self::Graphics(id) => format!("Graphics · card{id}"),
            Self::Disk(Some(d)) | Self::Network(Some(d)) => d.clone(),
            Self::Disk(None) => "Disks".into(),
            Self::Network(None) => "Network".into(),
            Self::Pressure => "Resource pressure".into(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Tile<'a> {
    Cpu,
    Memory,
    Core(usize),
    Graphics(&'a monitor::Gpu),
    Vram(&'a monitor::Gpu),
    Disk(&'a str, &'a monitor::Disk),
    Network(&'a str, &'a monitor::Interface),
    Stall(usize, Pressure),
}
struct Band<'a> {
    items: Vec<Tile<'a>>,
    weight: f32,
}
fn add<'a>(out: &mut Vec<Band<'a>>, items: Vec<Tile<'a>>, max: usize, weight: f32) {
    let mut iter = items.into_iter();
    for n in rows(iter.len(), max) {
        out.push(Band {
            items: iter.by_ref().take(n).collect(),
            weight,
        });
    }
}

fn plan<'a>(s: &'a Snapshot, width: f32, q: &str, cores: bool) -> Vec<Band<'a>> {
    let matches = |text: &str| q.is_empty() || text.to_lowercase().contains(q);
    let mut out = vec![];
    let mut charts = vec![];
    if matches("cpu processor package kernel load watts power") {
        charts.push(Tile::Cpu)
    }
    if matches("ram memory swap") {
        charts.push(Tile::Memory)
    }
    let mut graphics = vec![];
    for g in &s.gpus {
        if g.percent.is_none() && g.vram == 0 && g.power.is_none() {
            continue;
        }
        let name = format!("gpu graphics card{} {}", g.card, g.name);
        if (g.percent.is_some() || g.power.is_some()) && matches(&format!("{name} power watts")) {
            graphics.push(Tile::Graphics(g))
        }
        if g.vram > 0 && matches(&format!("{name} vram memory")) {
            graphics.push(Tile::Vram(g))
        }
    }
    let max = ((width / 301.) as usize).clamp(1, 5);
    if graphics.len() + charts.len() <= max || graphics.len() % 2 != 0 || charts.len() < 2 {
        charts.append(&mut graphics);
    }
    add(&mut out, charts, max, 1.65);
    add(
        &mut out,
        graphics,
        if max == 3 { 2 } else { max.min(4) },
        1.52,
    );
    if cores || !q.is_empty() {
        let tiles = s
            .cpus
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(i, c)| {
                let id = c.number?;
                (q.is_empty() || matches(&format!("cpu {id}")) || matches(&format!("core {id}")))
                    .then_some(Tile::Core(i))
            })
            .collect::<Vec<_>>();
        let cap = if tiles.len() <= 16 { 8 } else { 16 };
        add(
            &mut out,
            tiles,
            ((width / 96.) as usize).clamp(1, cap),
            0.85,
        );
    }
    let mut io = vec![];
    for (device, counters) in &s.disks {
        if q.is_empty() || matches(&format!("disk storage i/o /dev/{device}")) {
            io.push(Tile::Disk(device, counters))
        }
    }
    for (name, iface) in &s.net {
        if name == "lo" && q != "lo" {
            continue;
        }
        if q.is_empty() || matches(&format!("network interface {name}")) {
            io.push(Tile::Network(name, iface))
        }
    }
    add(&mut out, io, ((width / 235.) as usize).clamp(1, 5), 1.16);
    let stalls = ["CPU", "Memory", "I/O"]
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let pressure = s.pressure[i]?;
            (q.is_empty() || matches(&format!("resource pressure psi stalls {name}")))
                .then_some(Tile::Stall(i, pressure))
        })
        .collect();
    add(
        &mut out,
        stalls,
        ((width / 213.) as usize).clamp(1, 3),
        0.80,
    );
    out
}

fn unit_height(plan: &[Band<'_>], height: f32) -> f32 {
    let room = height - 2. * GAP + GAP - (TITLE + GAP) * plan.len() as f32;
    let sum = plan.iter().map(|b| b.weight).sum::<f32>();
    (room / sum.max(0.1)).max(30.)
}

impl Tile<'_> {
    pub(super) fn render(self, s: &Snapshot, hist: &History, w: f32, h: f32) -> (Focus, Div) {
        match self {
            Self::Cpu => {
                let cpu = s.cpus.first().copied().unwrap_or_default();
                let detail = if w > 300. {
                    format!("{:.1}%  ·  Kernel {:.1}%", cpu.busy, cpu.system)
                } else {
                    format!("{:.1}%", cpu.busy)
                };
                let title = if w > 423. {
                    s.speeds
                        .iter()
                        .max()
                        .filter(|&&v| v > 0)
                        .map(|n| format!("CPU  ·  {:.2} GHz", *n as f32 / 1000.))
                        .unwrap_or("CPU".into())
                } else {
                    "CPU".into()
                };
                (Focus::Cpu, hist.power_chart(title, detail, CPU, h, None))
            }
            Self::Memory => {
                let m = s.memory;
                let n = format!("{:.1}%", m.percent());
                let used = bytes(m.total.saturating_sub(m.available));
                let detail = if w > 261. {
                    format!("{used} / {}  ·  {n}", bytes(m.total))
                } else {
                    n
                };
                (
                    Focus::Memory,
                    hist.chart("Memory".into(), detail, MEM, h, Metric::Percent, |t| {
                        (t.memory, 0.)
                    }),
                )
            }
            Self::Core(i) => {
                let c = s.cpus[i];
                let number = c.number.unwrap_or_default();
                let detail = if w >= 151.
                    && let Some(&mhz) = s.speeds.get(i - 1).filter(|&&v| v > 0)
                {
                    format!("{:.1} GHz  ·  {:.0}%", mhz as f32 / 1000., c.busy)
                } else {
                    format!("{:.0}%", c.busy)
                };
                (
                    Focus::Cpu,
                    hist.chart(format!("CPU {number}"), detail, CPU, h, Metric::Cpu, |t| {
                        t.core(i - 1, number)
                    }),
                )
            }
            Self::Graphics(g) => {
                let id = g.card;
                let name = if g.name.starts_with("card") {
                    format!(
                        "GPU {id}  ·  {}{}",
                        g.name.split(" · ").nth(1).unwrap_or("Graphics"),
                        if g.ppt && w >= 310. { "  ·  PPT" } else { "" }
                    )
                } else {
                    g.name.clone()
                };
                let draw = if let Some(p) = g.percent {
                    let mut detail = format!("{p:.0}%");
                    if w > 300.
                        && let Some(temp) = g.temp
                    {
                        detail = format!("{temp:.0} °C  ·  {detail}")
                    };
                    hist.power_chart(name, detail, GPU, h, Some(id))
                } else {
                    hist.chart(
                        name,
                        format!("{:.1} W", g.power.unwrap_or_default()),
                        plot::power_color(),
                        h,
                        Metric::Watts,
                        |t| Some((t.gpu(id)?.watts?, 0.)),
                    )
                };
                (Focus::Graphics(id), draw)
            }
            Self::Vram(g) => {
                let id = g.card;
                let title = if s.gpus.len() > 1 {
                    format!("VRAM  ·  GPU {id}")
                } else {
                    "VRAM".into()
                };
                let mut detail = format!("{} / {}", bytes(g.used), bytes(g.vram));
                if w > 318. {
                    detail.push_str(&format!(
                        "  ·  {:.1}%",
                        g.used as f64 * 100. / g.vram as f64
                    ))
                }
                (
                    Focus::Graphics(id),
                    hist.chart(title, detail, VRAM, h, Metric::Capacity(g.vram), |t| {
                        let (used, total) = t.gpu(id)?.used?;
                        (total == g.vram).then_some((used as f32, 0.))
                    }),
                )
            }
            Self::Disk(name, device) => {
                let title = if w >= 335. {
                    format!("{name}  ·  {:.0}% busy", device.busy)
                } else {
                    name.to_string()
                };
                (
                    Focus::Disk(Some(name.to_string())),
                    hist.chart(
                        title,
                        rate(&device.traffic, w),
                        IO,
                        h,
                        Metric::Throughput,
                        |t| t.disks.get(name).copied(),
                    ),
                )
            }
            Self::Network(name, iface) => (
                Focus::Network(Some(name.to_string())),
                hist.chart(
                    name.into(),
                    rate(&iface.traffic, w),
                    NET,
                    h,
                    Metric::Throughput,
                    |t| t.net.get(name).copied(),
                ),
            ),
            Self::Stall(i, p) => {
                let title = ["CPU pressure", "Memory pressure", "I/O pressure"][i];
                let detail = if let Some(full) = p.full
                    && w > 295.
                {
                    format!("{:.2}%  ·  Full {full:.2}%", p.some)
                } else {
                    format!("{:.2}%", p.some)
                };
                (
                    Focus::Pressure,
                    hist.chart(
                        title.into(),
                        detail,
                        [CPU, MEM, IO][i],
                        h,
                        Metric::Pressure,
                        |t| t.pressure[i].map(|p| (p.some, p.full.unwrap_or_default())),
                    ),
                )
            }
        }
    }
}

fn rate(t: &Traffic, w: f32) -> String {
    if w > 230. {
        format!("↓ {}/s  ↑ {}/s", bytes(t.rx), bytes(t.tx))
    } else {
        format!("{}/s", bytes(t.rx.saturating_add(t.tx)))
    }
}

impl Browser {
    fn meter_access(&mut self, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        if !v.sample.power.restricted || v.power_request.is_some() {
            return;
        }
        let sample = v.sample.clone();
        let token = Arc::new(());
        let ticket = Arc::downgrade(&token);
        v.power_request = Some(token);
        v.message.clear();
        let result = cx
            .background_executor()
            .spawn(async move { sample.power.authorize() });
        cx.spawn(async move |view, cx| {
            let access = result.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.tasks;
                v.power_request = None;
                match access {
                    Ok(lease) => {
                        v.power = Some(lease);
                        v.request()
                    }
                    Err(e) => v.message = format!("CPU power · {e}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(in crate::ui::tools::tasks) fn machine_status(
        &self,
        width: f32,
        cx: &Context<Self>,
    ) -> Div {
        let v = &self.tools.tasks;
        let s = &v.sample;
        let mut labels = vec![];
        for (title, key) in [
            ("Operating system", "Computer"),
            ("Operating system", "Distribution"),
            ("Operating system", "Kernel"),
            ("Processor", "Model"),
        ] {
            if let Some((_, items)) = s.info.iter().find(|(k, _)| *k == title)
                && let Some((_, value)) = items.iter().find(|(k, _)| k == key)
            {
                labels.push(value.as_str())
            }
        }
        let uptime = monitor::elapsed(s.uptime);
        let tip = format!(
            "{}  ·  Load {}  ·  Up {uptime}",
            labels.join("  ·  "),
            s.load
        );
        let waiting = v.power_request.is_some();
        let protected = s.power.restricted || waiting;
        let show_caption = width >= 710.;
        // Budget fixed slots for the live readouts so neither the search field
        // nor the buttons jump when digits or authorization state change.
        let budget = (width - 386.).clamp(25., 828.);
        let work = budget >= 274.;
        let full = budget >= 518.;
        let fields = if budget >= 705. {
            4
        } else if full {
            3
        } else if budget >= 412. || (182.0..274.).contains(&budget) {
            2
        } else {
            1
        };
        labels.truncate(fields);
        let mut d = row().gap_1().flex_shrink_0().child(
            row()
                .id("task-machine")
                .h(dp(26.))
                .max_w(dp(budget))
                .min_w(dp(25.))
                .px_1()
                .rounded(dp(4.))
                .gap_1()
                .cursor_pointer()
                .when(v.specs, |d| d.bg(self.tint()))
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(icon("monitor", 16., palette().soft))
                .when(budget >= 91., |d| {
                    d.child(small(labels.join("  ·  ")).min_w_0().truncate())
                })
                .when(work, |d| {
                    let load = if full {
                        s.load.as_str()
                    } else {
                        s.load.split_ascii_whitespace().next().unwrap_or("")
                    };
                    let up = if full {
                        uptime.as_str()
                    } else {
                        uptime
                            .rsplit_once(':')
                            .map_or(uptime.as_str(), |(prefix, _)| prefix)
                    };
                    d.child(
                        small(format!("Load {load}"))
                            .w(dp(if full { 140. } else { 68. }))
                            .text_right()
                            .flex_shrink_0(),
                    )
                    .child(
                        small(format!("Up {up}"))
                            .w(dp(if full { 100. } else { 84. }))
                            .text_right()
                            .flex_shrink_0(),
                    )
                })
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(format!("System details\n{tip}"))
                        .build(w, cx)
                })
                .on_activate(cx.listener(|s, _, _, cx| s.metric_details(None, cx))),
        );
        if protected {
            d = d.child(
                row()
                    .id("cpu-energy")
                    .cursor_pointer()
                    .h(dp(25.))
                    .flex_shrink_0()
                    .gap_1()
                    .px_1()
                    .rounded_sm()
                    .child(icon(
                        if waiting { "timer-sand" } else { "shield-lock" },
                        15.,
                        palette().soft,
                    ))
                    .when(show_caption, |d| d.child(small("CPU power")))
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new(
                            "Authorize read-only access to CPU package energy for this view",
                        )
                        .build(w, cx)
                    })
                    .on_activate(cx.listener(|s, _, _, cx| s.meter_access(cx))),
            );
        }
        d
    }

    pub(in crate::ui::tools::tasks) fn metric_details(
        &mut self,
        f: Option<Focus>,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.tools.tasks;
        v.specs = !v.specs || v.metric != f;
        v.metric = f.filter(|_| v.specs);
        v.facts.set_offset(Default::default());
        cx.notify()
    }
    pub(in crate::ui::tools::tasks) fn task_performance(
        &self,
        width: f32,
        height: f32,
        q: &str,
        cx: &Context<Self>,
    ) -> Div {
        let v = &self.tools.tasks;
        let s = &v.sample;
        let facts = Axis::Inspector.size(self, width).min(width);
        let overlay = width < 655.;
        let w = width - 2. * PAD - if v.specs && !overlay { facts + 6. } else { 0. };
        let plan = plan(s, w, q, v.core_grid);
        let h = unit_height(&plan, height);
        let mut body = col().px(dp(PAD)).py(dp(GAP)).gap(dp(GAP));
        let mut idx = 0;
        for band in &plan {
            let size = (w + COLUMN_GAP) / band.items.len() as f32 - COLUMN_GAP;
            let height = h * band.weight;
            let mut line = row()
                .gap(dp(COLUMN_GAP))
                .flex_shrink_0()
                .h(dp(height + TITLE));
            for tile in &band.items {
                let (target, plot) = tile.render(s, &v.history, size, height);
                let active = v.metric.as_ref() == Some(&target) && !matches!(tile, Tile::Core(_));
                line = line.child(
                    plot.id(("chart", idx))
                        .cursor_pointer()
                        .when(active, |d| d.bg(self.tint()))
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            s.metric_details(Some(target.clone()), cx)
                        })),
                );
                idx += 1usize;
            }
            body = body.child(line)
        }
        let only_facts = plan.is_empty();
        let mut content = row().relative().flex_1().min_h_0().items_stretch();
        if !only_facts {
            content = content.child(self.tool_scroll(Tasks, body, cx));
        }
        if v.specs || only_facts {
            let pane = self
                .system_facts(if only_facts { width } else { facts }, q, only_facts, cx)
                .bg(rgb(palette().side));
            if only_facts {
                content = content.child(pane.flex_1())
            } else if overlay {
                content = content.child(
                    pane.absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .w(dp(facts))
                        .occlude()
                        .border_l_1()
                        .border_color(rgb(palette().line)),
                )
            } else {
                content = content
                    .child(self.task_handle(Axis::Inspector, width, cx))
                    .child(pane.w(dp(facts)).flex_shrink_0())
            }
        }
        content
    }
}

#[::core::prelude::v1::test]
fn plot_rows_fill_the_pane_or_scroll_at_a_readable_minimum() {
    let plan = vec![
        Band {
            weight: 1.65,
            items: vec![Tile::Cpu, Tile::Memory],
        },
        Band {
            weight: 0.85,
            items: vec![Tile::Core(1)],
        },
    ];
    let h = unit_height(&plan, 702.);
    assert!((h * 2.5 + TITLE * 2. + GAP * 3. - 702.).abs() < 0.01);
    assert_eq!(unit_height(&plan, 90.), 30.);
}
