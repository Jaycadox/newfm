use super::*;
fn columns(width: f32, graphics: bool) -> Vec<(Order, f32)> {
    use Order::*;
    let mut fields = vec![(Name, 0.)];
    let mut room = width - 118.;
    let mut all = vec![
        (Pid, 69., 2),
        (User, 99., 5),
        (Cpu, 73., 0),
        (Memory, 96., 1),
        (Read, 89., 3),
        (Write, 89., 4),
        (Threads, 73., 7),
        (Nice, 57., 8),
        (State, 94., 6),
    ];
    if graphics {
        for entry in &mut all {
            if entry.2 >= 2 {
                entry.2 += 2;
            }
        }
        all.insert(4, (Gpu, 68., 2));
        all.insert(5, (Vram, 87., 3));
    }
    let mut left = room;
    let mut n = 0;
    for rank in 0..all.len() {
        let w = all.iter().find(|t| t.2 == rank).unwrap().1;
        if left < w && n > 0 {
            break;
        }
        left -= w;
        n += 1
    }
    for (k, w, rank) in all {
        if rank < n {
            fields.push((k, w));
            room -= w
        }
    }
    fields[0].1 = (room + 115.).max(65.);
    fields
}
fn speed(n: u64) -> String {
    if n == 0 { "·".into() } else { bytes(n) }
}
pub(super) fn heat(width: f32, fraction: f32, color: u32, text: String) -> Div {
    let strength = fraction.clamp(0., 1.);
    row()
        .relative()
        .w(dp(width))
        .h_full()
        .flex_shrink_0()
        .justify_end()
        .pr_2()
        .when(strength > 0., |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .w(relative(strength.max(0.025)))
                    .bg(rgb(color).opacity(0.12 + 0.15 * strength)),
            )
        })
        .child(div().truncate().child(text))
}
impl Browser {
    // A refresh can change the sort order between mouse-down and click.
    // Select only the process (or group) that was actually drawn.
    fn click_process(&mut self, id: Identity, grouped: bool, toggle: bool, cx: &mut Context<Self>) {
        let v = &self.tools.tasks;
        if v.sample.processes.get(&id.pid).is_some_and(|p| p.id == id)
            && let Some(i) = v
                .rows
                .iter()
                .position(|r| r.pid == id.pid && (r.count > 1) == grouped)
        {
            self.point_process(i, toggle, cx)
        }
    }
    pub(super) fn point_process(&mut self, i: usize, toggle: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        let Some(row) = v.rows.get(i) else { return };
        let id = v.sample.processes[&row.pid].id;
        let group = row.count > 1;
        self.tools.pages.get_mut(&Tasks).unwrap().selected = i;
        if toggle && row.branch {
            let set = if group {
                &mut v.expanded
            } else {
                &mut v.folded
            };
            if !set.remove(&id) {
                set.insert(id);
            }
            v.filter(&self.tools.pages[&Tasks].text);
        }
        if group {
            v.selected = None;
            v.group_cursor = Some(id);
            v.detail = None;
            v.review = None;
            v.message.clear();
            cx.notify()
        } else {
            self.select_process(id, cx)
        }
    }
    pub(super) fn select_process(&mut self, id: Identity, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        if v.selected != Some(id) {
            v.detail = None;
            v.message.clear()
        }
        v.group_cursor = None;
        v.selected = Some(id);
        v.activity.observe(&v.sample, v.selected);
        v.details_ticket = Default::default();
        v.review = None;
        let ticket = Arc::downgrade(&v.details_ticket);
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(55))
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let d = cx
                .background_executor()
                .spawn(async move { monitor::detail(id).ok() })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                if s.tools.tasks.selected == Some(id) {
                    s.tools.tasks.detail = d;
                    cx.notify()
                }
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn task_processes(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let snap = &v.sample;
        let mut modes = bar().flex_wrap();
        for (m, name) in [
            (Grouping::Flat, "All"),
            (Grouping::Apps, "Apps"),
            (Grouping::Tree, "Tree"),
        ] {
            modes = modes.child(
                action(("process-mode", m as usize), name, m == v.group).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.tools.tasks.group = m;
                        s.task_filter(cx)
                    },
                )),
            );
        }
        let show_graphs = v.graphs && width >= 330.;
        if width >= 330. {
            modes = modes.child(action("process-graphs", "Graphs", v.graphs).on_click(
                cx.listener(|s, _, _, cx| {
                    s.tools.tasks.graphs = !s.tools.tasks.graphs;
                    cx.notify()
                }),
            ));
        }
        if width >= 405. {
            modes = modes.child(action("process-gpu","GPU",v.graphics)
                .tooltip(|w,cx|gpui::component::tooltip::Tooltip::new("Sample process GPU and VRAM counters on active cards. Availability depends on the driver.").build(w,cx))
                .on_click(cx.listener(|s,_,_,cx|{
                    let t=&mut s.tools.tasks;
                    t.graphics=!t.graphics;
                    if !t.graphics && matches!(t.sort,Order::Gpu|Order::Vram){
                        t.sort=Order::Cpu;
                        t.reverse=true;
                    }
                    t.request();
                    cx.notify();
                })));
        }
        modes = modes.child(div().flex_1());
        if width >= 482. {
            modes = modes.child(small(format!(
                "{} processes  ·  {} threads",
                snap.processes.len(),
                snap.tasks
            )))
        }
        if !show_graphs && width >= 619. {
            let cpu = snap.cpus.first().copied().unwrap_or_default();
            modes = modes.child(pill(
                "tasks-stats",
                format!("CPU {:.1}%   RAM {:.1}%", cpu.busy, snap.memory.percent()),
                cx,
                |s, w, cx| s.task_page(View::Performance, w, cx),
            ));
        }
        let cols = columns(width, v.graphics);
        let gpu_memory = snap.gpus.iter().map(|g| g.vram).sum::<u64>() as f32;
        let mut head = row()
            .bg(rgb(palette().bar))
            .h(dp(27.))
            .flex_shrink_0()
            .overflow_hidden();
        for &(key, w) in &cols {
            let sorted = key == v.sort;
            head = head.child(
                row()
                    .id(("task-heading", key as usize))
                    .w(dp(w))
                    .flex_shrink_0()
                    .h_full()
                    .gap_1()
                    .px_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .when(key != Order::Name, |d| d.justify_end())
                    .when(sorted, |d| {
                        d.child(icon(
                            if v.reverse { "arrow-down" } else { "arrow-up" },
                            11.,
                            self.accent(),
                        ))
                    })
                    .child(small(key.name()).when(sorted, |d| d.text_color(rgb(palette().text))))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let v = &mut s.tools.tasks;
                        v.reverse = if v.sort == key {
                            !v.reverse
                        } else {
                            !matches!(key, Order::Pid | Order::Name | Order::State | Order::User)
                        };
                        v.sort = key;
                        v.filter(&s.tools.pages[&Tasks].text);
                        s.reset_tool_position(Tasks);
                        cx.notify()
                    })),
            );
        }
        let mut root = col()
            .child(modes)
            .when(show_graphs, |d| d.child(self.task_overview(width, cx)))
            .child(head);
        if v.rows.is_empty() {
            root = root.child(empty_note("No matching processes"))
        }
        root = root.child(self.tool_list(Tasks, v.rows.len(), cx, move |s, i, _, cx| {
            let v = &s.tools.tasks;
            let Some(r) = v.rows.get(i) else {
                return div().into_any_element();
            };
            let snap = &v.sample;
            let p = &snap.processes[&r.pid];
            let id = p.id;
            let grouped = r.count > 1;
            let selected = if grouped {
                v.group_cursor == Some(id)
            } else {
                v.selected == Some(id)
            };
            let mut d = row()
                .id((
                    if r.count > 1 {
                        "process-group"
                    } else {
                        "process-row"
                    },
                    id.pid as usize,
                ))
                .h(dp(26.))
                .w(dp(width))
                .overflow_hidden()
                .cursor_pointer()
                .when(selected, |d| d.bg(s.tint()))
                .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))));
            for &(key, w) in &cols {
                use Order::*;
                d = d.child(match key {
                    Name => {
                        let mut name = row()
                            .w(dp(w))
                            .pl(dp(8. + (r.indent as f32 * 11.).min(w * 0.4)))
                            .gap_1()
                            .flex_shrink_0();
                        if r.branch {
                            name = name.child(
                                row()
                                    .id(("task-fold", id.pid as usize))
                                    .w(dp(17.))
                                    .h(dp(22.))
                                    .justify_center()
                                    .rounded_sm()
                                    .hover(|d| d.bg(rgb(palette().line)))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        cx.stop_propagation();
                                        s.click_process(id, grouped, true, cx)
                                    }))
                                    .child(icon(
                                        if v.is_open(id) {
                                            "arrow-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        13.,
                                        palette().soft,
                                    )),
                            )
                        } else if v.group != Grouping::Flat {
                            name = name.child(div().w(dp(17.)))
                        }
                        let app = p.app.and_then(|i| snap.applications.get(i));
                        let color = status_tone(p.state == 'R', p.state == 'Z');
                        let label = if v.group == Grouping::Apps && r.indent == 0 {
                            app.map_or_else(|| p.name.clone(), |a| a.name.to_string())
                        } else {
                            p.name.clone()
                        };
                        let symbol = if p.id.pid == std::process::id() {
                            application_icon(
                                Some(&crate::apps::Icon::NewFM),
                                "application",
                                s.accent(),
                                16.,
                            )
                        } else if let Some(app) = app {
                            application_icon(app.icon.as_ref(), "application", 0x87b9ec, 16.)
                        } else if p.mem == 0 {
                            icon("chip", 14., color).into_any_element()
                        } else {
                            icon("terminal", 14., color).into_any_element()
                        };
                        name.child(symbol)
                            .child(div().min_w_0().truncate().child(label))
                            .when(r.count > 1, |d| d.child(small(format!("({})", r.count))))
                    }
                    Cpu => heat(w, r.cpu / 100., 0x519ee4, format!("{:.1}%", r.cpu)),
                    Gpu => heat(
                        w,
                        r.graphics.busy.unwrap_or_default() / 100.,
                        0x61c5c6,
                        r.graphics
                            .busy
                            .map_or_else(|| "—".into(), |n| format!("{n:.1}%")),
                    ),
                    Vram => heat(
                        w,
                        if gpu_memory > 0. {
                            r.graphics.vram.unwrap_or(0) as f32 / gpu_memory * 4.
                        } else {
                            0.
                        },
                        0x74cdb4,
                        r.graphics.vram.map_or_else(|| "—".into(), bytes),
                    ),
                    Memory => heat(
                        w,
                        r.memory as f32 / snap.memory.total.max(1) as f32 * 8.,
                        0xb98af4,
                        bytes(r.memory),
                    ),
                    Read | Write => {
                        let n = if key == Read { r.read } else { r.write };
                        heat(
                            w,
                            if n > 0 { (n as f32).log2() / 30. } else { 0. },
                            0x4ccfa2,
                            if p.io.is_some() || r.count > 1 {
                                speed(n)
                            } else {
                                "—".into()
                            },
                        )
                    }
                    _ => {
                        let text = match key {
                            Pid if r.count > 1 => "".into(),
                            Pid => r.pid.to_string(),
                            User => snap.user(p.uid),
                            State if r.count > 1 => String::new(),
                            State => p.state_name().into(),
                            Threads => r.threads.to_string(),
                            Nice if r.count == 1 => p.nice.to_string(),
                            _ => String::new(),
                        };
                        row()
                            .w(dp(w))
                            .justify_end()
                            .pr_2()
                            .flex_shrink_0()
                            .child(small(text))
                    }
                })
            }
            d.on_click(cx.listener(move |s, _, _, cx| s.click_process(id, grouped, grouped, cx)))
                .into_any_element()
        }));
        if let Some(id) = v.selected
            && let Some(p) = snap.processes.get(&id.pid).filter(|p| p.id == id)
        {
            let mut actions = bar()
                .flex_wrap()
                .border_t_1()
                .border_color(rgb(palette().line))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{}  ·  {}", p.name, id.pid)),
                )
                .child(small(format!(
                    "{}  ·  {}  ·  {}",
                    snap.user(p.uid),
                    p.state_name(),
                    bytes(p.mem)
                )))
                .child(div().flex_1());
            if let Some(d) = &v.detail {
                if let Some((user, unit)) = d.service.clone() {
                    actions = actions.child(pill(
                        "task-unit",
                        format!("{} ↗", unit.trim_end_matches(".service")),
                        cx,
                        move |s, w, cx| s.open_service(user, unit.clone(), w, cx),
                    ))
                }
                if let Some(bin) = d.exe.clone() {
                    if distribution::files::package_location(&bin) {
                        let target = bin.clone();
                        actions = actions.child(pill(
                            "task-package",
                            "Package ↗",
                            cx,
                            move |s, w, cx| s.package_owner(target.clone(), w, cx),
                        ))
                    }
                    actions = actions.child(pill("task-bin", "Executable", cx, move |s, w, cx| {
                        s.reveal_path(bin.clone(), false, w, cx)
                    }))
                }
                if let Some(cwd) = d.cwd.clone() {
                    actions = actions.child(pill("task-folder", "Folder", cx, move |s, w, cx| {
                        s.reveal_path(cwd.clone(), true, w, cx)
                    }))
                }
            }
            if p.ours() || p.id.pid == std::process::id() {
                actions =
                    actions.child(pill("task-sockets", "Connections", cx, move |s, w, cx| {
                        s.task_page(View::Network, w, cx);
                        s.set_tool_input(Tasks, format!("pid:{}", id.pid), w, cx);
                    }));
            }
            if p.ours() {
                for a in [
                    if matches!(p.state, 'T' | 't') {
                        Control::Resume
                    } else {
                        Control::Pause
                    },
                    Control::End,
                    Control::Kill,
                ] {
                    let name = p.name.clone();
                    actions = actions.child(
                        pill(
                            ("task-signal", a as usize),
                            a.title(),
                            cx,
                            move |s, _, cx| {
                                s.tools.tasks.review = Some(Review::Signal(id, name.clone(), a));
                                cx.notify()
                            },
                        )
                        .when(matches!(a, Control::Kill), |d| d.text_color(rgb(0xe67c71))),
                    );
                }
            }
            root = root.child(actions.child(
                glyph("task-deselect", "x", "Close details").on_click(cx.listener(
                    |s, _, _, cx| {
                        s.tools.tasks.selected = None;
                        cx.notify()
                    },
                )),
            ));
            if let Some(d) = &v.detail {
                let parent = p.parent;
                let controls = bar()
                    .flex_wrap()
                    .child(pill(
                        "task-parent",
                        format!("Parent {parent}"),
                        cx,
                        move |s, w, cx| s.open_process(parent, w, cx),
                    ))
                    .child(small(format!(
                        "Up {}  ·  CPU time {}  ·  Peak {}  ·  Swap {}  ·  {} handles",
                        monitor::elapsed(snap.uptime.saturating_sub(d.started)),
                        monitor::elapsed(d.cpu_time),
                        bytes(d.peak),
                        bytes(d.swap),
                        d.fds.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
                    )));
                let controls = controls
                    .child(div().flex_1())
                    .when(p.ours() || id.pid == std::process::id(), |r| {
                        r.child(pill(
                            "process-open-files",
                            "Open files",
                            cx,
                            move |s, w, cx| {
                                s.inspect_files(monitor::open_files::Scope::Process(id), w, cx)
                            },
                        ))
                    })
                    .when(width >= 330., |r| {
                        r.child(
                            action("process-activity", "Activity", v.show_activity).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.tools.tasks.show_activity = !s.tools.tasks.show_activity;
                                    cx.notify();
                                }),
                            ),
                        )
                    })
                    .child(
                        action("process-threads", format!("Threads · {}", p.threads), false)
                            .on_click(cx.listener(move |s, _, w, cx| s.task_threads(id, w, cx))),
                    );
                root = root.child(controls);
                if v.show_activity && width >= 330. {
                    root = root.child(v.activity.graphs(width, 53., id).pb_2());
                }
            }
        }
        root
    }
}
