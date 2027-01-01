//! Details share the Performance page. The graphs and the optional facts
//! pane have independent scroll handles, including in very short splits.
use super::*;
fn title(group: &str, icon_name: &'static str) -> Div {
    row()
        .flex_shrink_0()
        .h(dp(27.))
        .gap_2()
        .px_2()
        .border_b_1()
        .border_color(rgb(palette().line))
        .child(icon(icon_name, 14., palette().soft))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(group.to_string()),
        )
}
fn block(group: &str, icon_name: &'static str) -> Div {
    col().flex_shrink_0().pb_1().child(title(group, icon_name))
}

impl Browser {
    pub(super) fn system_facts(&self, width: f32, q: &str, only: bool, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let s = &v.sample;
        let metric = v.metric.as_ref();
        let selected = |f: Focus| metric.is_none_or(|selected| *selected == f);
        let matches = |text: &str| q.is_empty() || text.to_lowercase().contains(q);
        let mut groups = vec![];
        let mut field = 0;
        let mut cell = |name: &str, value: String| {
            field += 1usize;
            copyable(("spec", field), name.to_string(), value, cx)
                .h(dp(21.))
                .px_2()
        };
        for (group, fields) in s.info.iter() {
            let (glyph, visible) = match *group {
                "Operating system" => ("monitor", metric.is_none()),
                "Processor" => ("chip", selected(Focus::Cpu)),
                "System" => ("server", metric.is_none()),
                "Storage" => (
                    "hard-drive",
                    match metric {
                        Some(Focus::Disk(Some(dev))) => fields
                            .iter()
                            .any(|(k, v)| k == "Device" && v == &format!("/dev/{dev}")),
                        Some(Focus::Disk(None)) | None => true,
                        _ => false,
                    },
                ),
                "Graphics" => (
                    "layers",
                    match metric {
                        Some(Focus::Graphics(id)) => fields
                            .iter()
                            .any(|(k, v)| k == "Device" && v == &format!("card{id}")),
                        None => true,
                        _ => false,
                    },
                ),
                "Battery" => ("flash", metric.is_none()),
                _ => ("settings", metric.is_none()),
            };
            if !visible {
                continue;
            }
            let mut group_body = block(group, glyph);
            let mut any = false;
            for (k, val) in fields {
                if matches(&format!("{group} {k} {val}")) || metric.is_some() {
                    group_body = group_body.child(cell(k, val.clone()));
                    any = true;
                }
            }
            if any {
                groups.push(group_body)
            }
        }
        if selected(Focus::Cpu) && matches("cpu package power processor load uptime") {
            let mut cpu = block("CPU activity", "pulse")
                .child(cell("Load", s.load.clone()))
                .child(cell("Up", monitor::elapsed(s.uptime)))
                .child(cell(
                    "Logical CPUs",
                    s.cpus.len().saturating_sub(1).to_string(),
                ));
            if let Some(speed) = s.speeds.iter().max().filter(|v| **v > 0) {
                cpu = cpu.child(cell("Peak clock", format!("{speed} MHz")))
            }
            if let Some(power) = s.power.watts {
                cpu = cpu.child(cell("Package power", format!("{power:.2} W")))
            }
            groups.push(cpu)
        }
        if selected(Focus::Memory) {
            let m = s.memory;
            let mut ram = block("Memory", "layers");
            let mut count = 0;
            for (name, val) in [
                ("Available", m.available),
                ("Cached", m.cached),
                ("Active", m.active),
                ("Buffers", m.buffers),
                ("Dirty", m.dirty),
                ("Slab", m.slab),
                ("Anonymous", m.anon),
                ("Swap used", m.swap.saturating_sub(m.swap_free)),
                ("Swap total", m.swap),
            ] {
                if matches(&format!("ram memory {name}")) || metric.is_some() {
                    count += 1;
                    ram = ram.child(cell(name, bytes(val)))
                }
            }
            if count > 0 {
                groups.push(ram)
            }
        }
        for g in &s.gpus {
            if !selected(Focus::Graphics(g.card))
                || (metric.is_none() && !matches(&format!("GPU VRAM power graphics {}", g.name)))
            {
                continue;
            }
            let mut gpu = block(&g.name, "chip");
            if let Some(busy) = g.percent {
                gpu = gpu.child(cell("Utilization", format!("{busy:.1}%")))
            }
            if let Some(temp) = g.temp {
                gpu = gpu.child(cell("Temperature", format!("{temp:.1} °C")))
            }
            if let Some(power) = g.power {
                gpu = gpu.child(cell(
                    if g.ppt { "PPT (package)" } else { "Power" },
                    format!("{power:.2} W"),
                ))
            }
            if g.vram > 0 {
                gpu = gpu.child(cell(
                    "VRAM",
                    format!("{} / {}", bytes(g.used), bytes(g.vram)),
                ))
            }
            groups.push(gpu);
        }
        if metric.is_none() || matches!(metric, Some(Focus::Graphics(_) | Focus::Cpu)) {
            let mut sensors = block("Sensors", "pulse");
            let mut n = 0;
            for (name, value) in &s.sensors {
                if matches(&format!("sensors {name} {value}")) {
                    n += 1;
                    sensors = sensors.child(cell(name, value.clone()));
                }
            }
            if n > 0 {
                groups.push(sensors)
            }
        }
        if matches!(metric, None | Some(Focus::Disk(_))) {
            for (device, disk) in &s.disks {
                if matches!(metric,Some(Focus::Disk(Some(name))) if name!=device)
                    || !matches(&format!("disk storage latency iops /dev/{device}"))
                        && metric.is_none()
                {
                    continue;
                }
                groups.push(
                    block(&format!("/dev/{device}"), "hard-drive")
                        .child(cell("Busy", format!("{:.1}%", disk.busy)))
                        .child(cell("IOPS", format!("{:.0}", disk.iops)))
                        .child(cell(
                            "Request time",
                            disk.wait.map_or("—".into(), |n| format!("{n:.2} ms")),
                        ))
                        .child(cell("Queue depth", format!("{:.2}", disk.depth)))
                        .child(cell("In flight", disk.in_flight.to_string()))
                        .child(cell("Read", bytes(disk.traffic.input)))
                        .child(cell("Written", bytes(disk.traffic.output))),
                );
            }
            let mut drives = block("Mounts", "hard-drive");
            let mut n = 0;
            for (i, vol) in self.volumes.iter().enumerate() {
                let Some(dir) = vol
                    .path
                    .clone()
                    .filter(|_| vol.application.is_none() && (!vol.secondary() || vol.total > 0))
                else {
                    continue;
                };
                if !matches(&format!(
                    "mount disk storage {} {} {} {}",
                    vol.name,
                    vol.device,
                    dir.display(),
                    vol.fs
                )) && metric.is_none()
                {
                    continue;
                }
                n += 1;
                let path = dir.clone();
                let text = dir.display().to_string();
                drives = drives.child(
                    col()
                        .px_2()
                        .pb_1()
                        .flex_shrink_0()
                        .child(
                            row()
                                .h(dp(26.))
                                .gap_1()
                                .child(icon(vol.glyph(), 15., vol.icon_color()))
                                .child(div().min_w_0().flex_1().truncate().child(text))
                                .child(small(vol.fs.clone()))
                                .child(glyph(("usage", i), "pulse", "Open Disk usage").on_activate(
                                    cx.listener(move |s, _, w, cx| {
                                        s.open_tool(Usage, Side::Tab, Some(path.clone()), w, cx)
                                    }),
                                ))
                                .child(
                                    glyph(("mount", i), "folder-open", "Show in Files")
                                        .on_activate(cx.listener(move |s, _, w, cx| {
                                            s.reveal_path(dir.clone(), true, w, cx)
                                        })),
                                ),
                        )
                        .child(small(vol.capacity()))
                        .when_some(vol.fraction(), |d, f| d.child(meter(f, vol.color(), 3.))),
                );
            }
            if n > 0 {
                groups.push(drives)
            }
        }
        if matches!(metric, None | Some(Focus::Network(_))) {
            for (name, iface) in &s.net {
                if matches!(metric,Some(Focus::Network(Some(n))) if name!=n)
                    || !matches(&format!("network {name} packets drops errors")) && metric.is_none()
                {
                    continue;
                }
                groups.push(
                    block(name, "folder-network")
                        .child(cell("Packets/s", iface.packets_per_sec.to_string()))
                        .child(cell("Received", bytes(iface.traffic.input)))
                        .child(cell("Sent", bytes(iface.traffic.output)))
                        .child(cell("Dropped", iface.dropped.to_string()))
                        .child(cell("Errors", iface.errors.to_string())),
                );
            }
        }
        if selected(Focus::Pressure) && matches("resource pressure psi stalls") {
            let mut pressure = block("Stalled time · last 10 s", "timer-sand");
            let mut n = 0;
            for (i, p) in s.pressure.iter().enumerate() {
                if let Some(p) = p {
                    n += 1;
                    pressure = pressure.child(cell(
                        ["CPU", "Memory", "I/O"][i],
                        format!(
                            "{:.2}%{}",
                            p.some,
                            p.full
                                .map_or(String::new(), |f| format!("  ·  Full {f:.2}%"))
                        ),
                    ));
                }
            }
            if n > 0 {
                groups.push(pressure)
            }
        }
        let columns = ((width / 317.) as usize)
            .clamp(1, 4)
            .min(groups.len().max(1));
        let empty = groups.is_empty();
        let mut lanes = (0..columns)
            .map(|_| col().flex_1().min_w_0())
            .collect::<Vec<_>>();
        for (i, item) in groups.into_iter().enumerate() {
            let d = &mut lanes[i % columns];
            *d = std::mem::replace(d, col()).child(item);
        }
        let mut body = col().flex_shrink_0();
        if empty {
            body = body.child(empty_note("No matching system details"))
        }
        body = body.child(row().flex_shrink_0().items_start().gap_2().children(lanes));
        let mut root = col().overflow_hidden();
        if !only {
            let title = metric.map_or_else(|| "System".into(), Focus::title);
            root = root.child(
                bar()
                    .h(dp(31.))
                    .py_0()
                    .when(metric.is_some(), |d| {
                        d.child(
                            glyph("all-facts", "arrow-left", "All system details")
                                .on_activate(cx.listener(|s, _, _, cx| s.metric_details(None, cx))),
                        )
                    })
                    .child(
                        div()
                            .truncate()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        glyph("facts-close", "x", "Close details    Esc").on_activate(cx.listener(
                            |s, _, _, cx| {
                                s.tools.tasks.specs = false;
                                s.tools.tasks.metric = None;
                                cx.notify()
                            },
                        )),
                    ),
            );
        }
        let handle = &v.facts;
        let contents = body
            .id("system-details")
            .track_scroll(handle)
            .size_full()
            .overflow_y_scroll();
        root.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(self.viewport(Surface::TaskFacts, Some(handle), contents, cx))
                .child(Scrollbar::vertical(handle).id("facts-scroll")),
        )
    }
}
