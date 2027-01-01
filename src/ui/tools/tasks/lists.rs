use super::performance::grid;
use super::*;
impl Browser {
    pub(super) fn task_information(&self, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let snap = &self.tools.tasks.sample;
        let mut items = vec![];
        for (i, (group, fields)) in snap.info.iter().enumerate() {
            let mut d = col()
                .flex_1()
                .min_w_0()
                .child(section(*group).bg(rgb(palette().bar)).px_2());
            let mut any = false;
            for (j, (name, value)) in fields.iter().enumerate() {
                if !format!("{group} {name} {value}").to_lowercase().contains(q) {
                    continue;
                }
                d = d
                    .child(copyable(("spec", i * 100 + j), name.clone(), value.clone(), cx).px_2());
                any = true;
            }
            if any {
                items.push(d)
            }
        }
        let body = col()
            .p_2()
            .child(grid(items, if width > 820. { 2 } else { 1 }));
        col().child(self.tool_scroll(Tasks, body, cx))
    }
    pub(super) fn task_disks(&self, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let charts = v
            .sample
            .disks
            .iter()
            .filter(|(k, _)| k.to_lowercase().contains(q))
            .map(|(name, counters)| {
                let wait = counters
                    .wait
                    .map_or_else(|| "—".into(), |n| format!("{n:.2} ms"));
                col()
                    .flex_1()
                    .min_w_0()
                    .child(v.history.io(name, Some(counters.busy), &counters.traffic))
                    .child(
                        row()
                            .gap_2()
                            .flex_wrap()
                            .child(div().child(format!("{:.0} IOPS", counters.iops)))
                            .child(small(format!("Latency {wait}")))
                            .child(small(format!("Avg queue {:.2}", counters.depth)))
                            .child(small(format!("{} in flight", counters.in_flight))),
                    )
                    .child(small(format!(
                        "Since boot  ·  {} read  ·  {} written",
                        bytes(counters.traffic.input),
                        bytes(counters.traffic.output)
                    )))
            })
            .collect::<Vec<_>>();
        let mut body = col()
            .px_3()
            .py_2()
            .gap_2()
            .child(grid(charts, if width > 750. { 2 } else { 1 }))
            .child(section("Mounted filesystems"));
        for (i, vol) in self.volumes.iter().enumerate() {
            let Some(dir) = vol
                .path
                .clone()
                .filter(|_| vol.application.is_none() && (!vol.secondary() || vol.total > 0))
            else {
                continue;
            };
            let title = format!("{}   {}", vol.name, dir.display());
            if !format!("{title} {} {}", vol.device, vol.fs)
                .to_lowercase()
                .contains(q)
            {
                continue;
            }
            let path = dir.clone();
            let mut line = row()
                .gap_2()
                .flex_shrink_0()
                .child(icon(vol.glyph(), 16., vol.icon_color()))
                .child(div().flex_1().truncate().child(title))
                .child(small(vol.capacity()));
            if width > 620. {
                line = line.child(small(vol.fs.clone()).w(dp(78.)))
            }
            let d = col()
                .flex_shrink_0()
                .child(
                    line.child(pill(("disk-usage", i), "Usage", cx, move |s, w, cx| {
                        s.open_tool(Usage, Side::Tab, Some(path.clone()), w, cx)
                    }))
                    .child(
                        glyph(("open-mount", i), "folder-open", "Open folder").on_click(
                            cx.listener(move |s, _, w, cx| s.reveal_path(dir.clone(), true, w, cx)),
                        ),
                    ),
                )
                .when_some(vol.fraction(), |d, f| d.child(meter(f, vol.color(), 3.)));
            body = body.child(d)
        }
        col().child(self.tool_scroll(Tasks, body, cx))
    }
    pub(super) fn task_startup(&self, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let items = &self.tools.tasks.sample.startups;
        let entries = items
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                format!("{} {} {}", e.name, e.description, e.path.display())
                    .to_lowercase()
                    .contains(q)
                    .then_some(i)
            })
            .collect::<Vec<_>>();
        if entries.is_empty() {
            return col().child(empty_note("No matching XDG startup entries"));
        }
        col().child(
            self.tool_list(Tasks, entries.len(), cx, move |s, i, _, cx| {
                let Some(entry) = entries
                    .get(i)
                    .and_then(|&j| s.tools.tasks.sample.startups.get(j))
                else {
                    return div().into_any_element();
                };
                let path = entry.path.clone();
                let picked = entry.clone();
                row()
                    .w(dp(width))
                    .h(dp(32.))
                    .px_2()
                    .gap_2()
                    .id(("startup-item", i))
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(
                        div()
                            .size(dp(6.))
                            .rounded_full()
                            .bg(rgb(status_tone(entry.enabled, false))),
                    )
                    .child(div().flex_1().truncate().child(entry.name.clone()))
                    .when(width >= 680., |d| {
                        d.child(small(entry.description.clone()).w(dp(width * 0.34)))
                    })
                    .when(width >= 485., |d| {
                        d.child(small(if entry.system { "System" } else { "User" }).w(dp(64.)))
                    })
                    .child(small(if entry.enabled { "Enabled" } else { "Disabled" }).w(dp(69.)))
                    .child(
                        glyph(("startup-location", i), "folder-open", "Show desktop entry")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.reveal_path(path.clone(), false, w, cx)
                            })),
                    )
                    .when(entry.editable, |d| {
                        d.child(
                            pill(
                                ("startup-toggle", i),
                                if entry.enabled { "Disable" } else { "Enable" },
                                cx,
                                move |s, _, cx| {
                                    s.tools.tasks.review = Some(Review::Startup(picked.clone()));
                                    cx.notify()
                                },
                            )
                            .w(dp(70.)),
                        )
                    })
                    .into_any_element()
            }),
        )
    }
    pub(super) fn task_network(&self, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let snap = &v.sample;
        let mut root = col();
        let mut tiles = vec![];
        let mut devices = snap
            .net
            .iter()
            .filter(|(name, _)| name.as_str() != "lo")
            .collect::<Vec<_>>();
        devices.sort_by_key(|(_, v)| std::cmp::Reverse(v.traffic.rx.saturating_add(v.traffic.tx)));
        for (name, t) in devices
            .iter()
            .filter(|(name, _)| q.is_empty() || name.to_lowercase().contains(q))
            .take(if width > 800. { 3 } else { 1 })
        {
            let mut info = format!(
                "{} packets/s  ·  ↓ {}  ↑ {}",
                t.packets_per_sec,
                bytes(t.traffic.input),
                bytes(t.traffic.output)
            );
            if t.errors != 0 || t.dropped != 0 {
                info.push_str(&format!(
                    "  ·  {} dropped  ·  {} errors",
                    t.dropped, t.errors
                ));
            }
            tiles.push(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(v.history.io(name, None, &t.traffic))
                    .child(small(info).truncate()),
            )
        }
        if !tiles.is_empty() {
            let n = tiles.len();
            root = root.child(grid(tiles, n).px_2().py_1())
        }
        let items = snap
            .connections
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                if q.is_empty() {
                    return true;
                }
                if let Some(pid) = q
                    .trim()
                    .strip_prefix("pid:")
                    .and_then(|p| p.parse::<u32>().ok())
                {
                    return s.pid == Some(pid);
                }
                let name = s
                    .pid
                    .and_then(|pid| snap.processes.get(&pid))
                    .map(|p| p.name.as_str())
                    .unwrap_or_default();
                format!(
                    "{name} {} {} {} {} {} {}",
                    s.pid.unwrap_or(0),
                    s.peer,
                    s.local,
                    s.protocol,
                    s.state,
                    snap.user(s.uid)
                )
                .to_lowercase()
                .contains(q)
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let header = row()
            .h(dp(27.))
            .flex_shrink_0()
            .gap_1()
            .px_2()
            .bg(rgb(palette().bar))
            .child(small("Type").w(dp(50.)))
            .child(small("Local").flex_1())
            .child(small("Remote").flex_1())
            .when(width > 580., |d| d.child(small("State").w(dp(95.))))
            .when(width > 820., |d| d.child(small("User").w(dp(102.))))
            .child(
                small(format!("{} sockets", items.len())).w(dp(if width > 620. {
                    202.
                } else {
                    95.
                })),
            );
        root.child(header)
            .child(self.tool_list(Tasks, items.len(), cx, move |s, i, _, cx| {
                let snap = &s.tools.tasks.sample;
                let Some(c) = items.get(i).and_then(|&j| snap.connections.get(j)) else {
                    return div().into_any_element();
                };
                let w = if width > 620. { 202. } else { 95. };
                row()
                    .w(dp(width))
                    .h(dp(27.))
                    .px_2()
                    .gap_1()
                    .id(("connection", i))
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(small(c.protocol).w(dp(50.)))
                    .child(div().flex_1().truncate().child(c.local.to_string()))
                    .child(div().flex_1().truncate().child(if c.peer.port() == 0 {
                        "—".to_string()
                    } else {
                        c.peer.to_string()
                    }))
                    .when(width > 580., |d| d.child(small(c.state).w(dp(95.))))
                    .when(width > 820., |d| {
                        d.child(small(snap.user(c.uid)).w(dp(102.)))
                    })
                    .child(
                        if let Some(pid) = c.pid
                            && let Some(proc) = snap.processes.get(&pid)
                        {
                            pill(
                                ("socket-task", i),
                                format!("{}  ·  {}", pid, proc.name),
                                cx,
                                move |s, w, cx| s.open_process(pid, w, cx),
                            )
                            .w(dp(w))
                            .truncate()
                            .into_any_element()
                        } else {
                            small("—").w(dp(w)).into_any_element()
                        },
                    )
                    .into_any_element()
            }))
    }
}
