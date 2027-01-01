use super::*;

fn matches_owner(snap: &Snapshot, pid: Option<u32>, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    if let Some(n) = q
        .trim()
        .strip_prefix("pid:")
        .and_then(|n| n.parse::<u32>().ok())
    {
        return pid == Some(n);
    }
    let Some(p) = pid.and_then(|id| snap.processes.get(&id)) else {
        return "unknown".contains(q);
    };
    p.name.to_lowercase().contains(q)
        || p.id.pid.to_string().contains(q)
        || snap.user(p.uid).to_lowercase().contains(q)
        || p.service
            .as_ref()
            .is_some_and(|s| s.name.to_lowercase().contains(q))
}

fn rates(i: usize, t: Option<monitor::Traffic>, sampled: bool, compact: bool) -> Stateful<Div> {
    let mut d = row()
        .id(("socket-rates", i))
        .h_full()
        .gap_1()
        .flex_shrink_0();
    let hint = if let Some(v) = t {
        format!(
            "Open TCP connections · {} received · {} sent",
            bytes(v.input),
            bytes(v.output)
        )
    } else {
        "No TCP byte counter for this socket".into()
    };
    let v = t.unwrap_or_default();
    let width = if compact { 65. } else { 87. };
    for (n, dark, light) in [(v.rx, 0x62d6ad, 0x137253), (v.tx, 0x6fbaff, 0x145e9e)] {
        let text = if sampled {
            if compact {
                bytes(n)
            } else {
                format!("{}/s", bytes(n))
            }
        } else {
            "—".into()
        };
        d = d.child(
            div()
                .w(dp(width))
                .pr_1()
                .truncate()
                .text_right()
                .text_size(text_dp(12.))
                .text_color(rgb(if !sampled || n == 0 {
                    palette().soft
                } else if palette().light {
                    light
                } else {
                    dark
                }))
                .child(text),
        );
    }
    d.tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx))
}
fn rate_head(compact: bool) -> Div {
    let size = if compact { 65. } else { 87. };
    row()
        .gap_1()
        .flex_shrink_0()
        .child(small("↓ Down/s").w(dp(size)).pr_1().text_right())
        .child(small("↑ Up/s").w(dp(size)).pr_1().text_right())
}
fn head() -> Div {
    row()
        .h(dp(27.))
        .flex_shrink_0()
        .gap_1()
        .px_2()
        .bg(rgb(palette().bar))
}

impl Browser {
    pub(super) fn task_network(&self, width: f32, height: f32, q: &str, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let snap = &v.sample;
        let pid = q
            .trim()
            .strip_prefix("pid:")
            .and_then(|n| n.parse::<u32>().ok());
        let selected = pid.and_then(|pid| snap.processes.get(&pid)).map(|p| p.id);
        if let Some((source, _)) = v.owner_scope.as_ref().or(v.connections_from.as_ref())
            && pid == Some(source.pid)
            && selected != Some(*source)
        {
            return col().child(empty_note("This process has ended"));
        }
        let mut top = bar().h(dp(33.)).py_0().items_end();
        for (sockets, name, symbol) in [(false, "Processes", "layers"), (true, "Sockets", "link")] {
            top = top.child(
                view_tab(
                    ("traffic-kind", sockets as usize),
                    name,
                    if width >= 480. { symbol } else { "" },
                    v.sockets == sockets,
                )
                .on_activate(cx.listener(move |s, _, _, cx| {
                    s.tools.tasks.sockets = sockets;
                    s.reset_tool_position(Tasks);
                    cx.notify();
                })),
            );
        }
        top = top.child(div().flex_1());
        if width > 410. {
            let totals = selected.map_or_else(
                || {
                    format!(
                        "{} sockets · {} owners",
                        snap.connections.len(),
                        snap.owners.iter().filter(|o| o.id.is_some()).count()
                    )
                },
                |id| snap.processes[&id.pid].name.clone(),
            );
            top = top.child(small(totals).min_w_0().truncate().mb_1());
        }
        top=top.child(glyph("net-info","info","Graphs show interface totals excluding loopback. Filter by PID for that process’s TCP graph. Rows show live TCP connections only where Linux supplies byte counters.").mb_1());
        let mut root = col().child(top);
        if height > 194. && (pid.is_none() || selected.is_some()) {
            root = root.child(v.history.network_graphs(width, height, selected));
        }
        if v.sockets {
            self.socket_list(root, width, q, cx)
        } else {
            self.traffic_list(root, width, q, cx)
        }
    }
    fn network_service(
        &self,
        p: Option<&monitor::Process>,
        i: usize,
        width: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(unit) = p.and_then(|p| p.service.as_ref()) else {
            return div().w(dp(width)).into_any_element();
        };
        let manager = unit.manager;
        let name = unit.name.clone();
        let hint = format!("{} · {} · Open service", manager.name(), name);
        row()
            .w(dp(width))
            .id(("connection-service", i))
            .min_w_0()
            .h(dp(24.))
            .cursor_pointer()
            .rounded_sm()
            .gap_1()
            .hover(|d| d.bg(rgb(palette().line)))
            .child(icon("server", 14., self.accent()))
            .child(small(name.trim_end_matches(".service").to_owned()).truncate())
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx))
            .on_activate(
                cx.listener(move |s, _, w, cx| s.open_service(manager, name.to_string(), w, cx)),
            )
            .into_any_element()
    }
    fn network_process(
        &self,
        p: Option<&monitor::Process>,
        i: usize,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(p) = p else {
            return small("Unknown").truncate().into_any_element();
        };
        let id = p.id;
        let label = p.name.clone();
        let hint = format!("{} · PID {} · Inspect process", label, id.pid);
        row()
            .id(("connection-owner", i))
            .min_w_0()
            .flex_1()
            .h_full()
            .gap_1()
            .cursor_pointer()
            .child(div().truncate().text_color(rgb(self.accent())).child(label))
            .child(small(id.pid.to_string()).truncate())
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx))
            .on_activate(cx.listener(move |s, _, w, cx| {
                s.open_process(id.pid, w, cx);
                s.tools.tasks.wanted = Some((id.pid, Some(id.start)));
            }))
            .into_any_element()
    }
    fn traffic_list(&self, root: Div, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let snap = &self.tools.tasks.sample;
        let compact = width < 565.;
        let services = width > 670.;
        let graph = width > 523.;
        let entries = snap
            .owners
            .iter()
            .enumerate()
            .filter(|(_, r)| matches_owner(snap, r.id.map(|id| id.pid), q))
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let header = head()
            .child(small("Process").flex_1())
            .when(width >= 990., |d| d.child(small("User").w(dp(95.))))
            .when(services, |d| d.child(small("Service").w(dp(145.))))
            .when(graph, |d| d.child(small("Activity").w(dp(100.))))
            .child(rate_head(compact))
            .when(width > 396., |d| {
                d.child(small("Sockets").text_right().w(dp(72.)))
            });
        let root = root.child(header);
        if entries.is_empty() {
            return root.child(empty_note("No matching connections"));
        }
        root.child(
            self.tool_list(Tasks, entries.len(), cx, move |s, i, _, cx| {
                let v = &s.tools.tasks;
                let snap = &v.sample;
                let Some(owner) = entries.get(i).and_then(|&j| snap.owners.get(j)) else {
                    return div().into_any_element();
                };
                let p = owner.id.and_then(|id| snap.processes.get(&id.pid));
                let mut line = row()
                    .id(("traffic-row", i))
                    .w(dp(width))
                    .h(dp(30.))
                    .gap_1()
                    .px_2()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(s.network_process(p, i, cx)),
                    )
                    .when(width >= 990., |d| {
                        d.child(
                            small(p.map(|p| snap.user(p.uid)).unwrap_or_default())
                                .truncate()
                                .w(dp(95.)),
                        )
                    })
                    .when(services, |d| d.child(s.network_service(p, i, 145., cx)))
                    .when(graph, |d| d.child(v.history.spark(owner.id)))
                    .child(rates(i, owner.transfer, owner.sampled, compact));
                if width > 396. {
                    line = line.child(if let Some(id) = owner.id {
                        pill(
                            ("traffic-sockets", i),
                            owner.count.to_string(),
                            cx,
                            move |s, w, cx| {
                                s.tools.tasks.sockets = true;
                                s.tools.tasks.owner_scope =
                                    Some((id, s.tools.pages[&Tasks].text.clone()));
                                s.set_tool_input(Tasks, format!("pid:{}", id.pid), w, cx);
                            },
                        )
                        .w(dp(72.))
                        .justify_end()
                        .child(icon("chevron-right", 13., s.accent()))
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("View sockets for this process")
                                .build(w, cx)
                        })
                        .into_any_element()
                    } else {
                        small(owner.count.to_string())
                            .text_right()
                            .w(dp(72.))
                            .into_any_element()
                    });
                }
                line.into_any_element()
            }),
        )
    }
    fn socket_list(&self, root: Div, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let snap = &self.tools.tasks.sample;
        let compact = width < 850.;
        let local = width >= 625.;
        let service = width >= 990.;
        let state = width > 780.;
        let owner = (width * 0.18).clamp(80., 199.);
        let items = snap
            .connections
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                matches_owner(snap, c.pid, q)
                    || (!q.starts_with("pid:")
                        && format!(
                            "{} {} {} {} {}",
                            c.local,
                            c.peer,
                            c.protocol,
                            c.state,
                            snap.user(c.uid)
                        )
                        .to_lowercase()
                        .contains(q))
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let header = head()
            .child(small("Type").w(dp(40.)))
            .when(local, |d| d.child(small("Local").flex_1()))
            .child(small("Remote").flex_1())
            .when(state, |d| d.child(small("State").w(dp(84.))))
            .child(small("Process").w(dp(owner)))
            .when(service, |d| d.child(small("Service").w(dp(137.))))
            .when(width > 1150., |d| d.child(small("User").w(dp(84.))))
            .child(rate_head(compact));
        let root = root.child(header);
        if items.is_empty() {
            return root.child(empty_note("No matching sockets"));
        }
        root.child(self.tool_list(Tasks, items.len(), cx, move |s, i, _, cx| {
            let snap = &s.tools.tasks.sample;
            let Some(c) = items.get(i).and_then(|&j| snap.connections.get(j)) else {
                return div().into_any_element();
            };
            let p = c.pid.and_then(|pid| snap.processes.get(&pid));
            let hint = format!(
                "{} · {} → {} · {} · {}",
                c.protocol,
                c.local,
                c.peer,
                c.state,
                snap.user(c.uid)
            );
            row()
                .id(("connection", i))
                .w(dp(width))
                .h(dp(28.))
                .px_2()
                .gap_1()
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(small(c.protocol).w(dp(40.)))
                .when(local, |d| {
                    d.child(div().flex_1().truncate().child(c.local.to_string()))
                })
                .child(div().flex_1().truncate().child(if c.peer.port() == 0 {
                    if local {
                        "—".into()
                    } else {
                        c.local.to_string()
                    }
                } else {
                    c.peer.to_string()
                }))
                .when(state, |d| d.child(small(c.state).w(dp(84.))))
                .child(
                    row()
                        .h_full()
                        .w(dp(owner))
                        .overflow_hidden()
                        .child(s.network_process(p, i, cx)),
                )
                .when(service, |d| d.child(s.network_service(p, i, 137., cx)))
                .when(width > 1150., |d| {
                    d.child(small(snap.user(c.uid)).w(dp(84.)).truncate())
                })
                .child(rates(i, c.traffic, c.sampled, compact))
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                })
                .into_any_element()
        }))
    }
}
