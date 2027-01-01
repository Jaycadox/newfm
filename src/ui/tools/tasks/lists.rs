use super::*;
impl Browser {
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
                            .on_activate(cx.listener(move |s, _, w, cx| {
                                s.reveal_path(path.clone(), false, w, cx)
                            })),
                    )
                    .when(entry.editable, |d| {
                        let stamp = s.tools.tasks.review.as_ref().and_then(|r| match &r.value {
                            Review::Startup(e)
                                if e.path == entry.path && e.enabled == entry.enabled =>
                            {
                                Some(r.stamp)
                            }
                            _ => None,
                        });
                        let op = if entry.enabled { "Disable" } else { "Enable" };
                        d.child(
                            confirm::button(
                                ("startup-toggle", i),
                                op,
                                format!("{op} {} at login", entry.name),
                                entry.enabled,
                                false,
                                stamp,
                                cx,
                                move |s, t, cx| {
                                    if let Some(t) = t {
                                        s.task_confirm(t, cx)
                                    } else {
                                        s.arm_task(Review::Startup(picked.clone()), cx)
                                    }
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
        let root = col();
        let source = v.connections_from.as_ref().map(|(id, _)| *id);
        if let Some(id) = source
            && snap.processes.get(&id.pid).is_none_or(|p| p.id != id)
            && q == format!("pid:{}", id.pid)
        {
            return root.child(empty_note("This process has ended"));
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
                            let id = proc.id;
                            pill(
                                ("socket-task", i),
                                format!("{}  ·  {}", pid, proc.name),
                                cx,
                                move |s, w, cx| {
                                    s.open_process(pid, w, cx);
                                    s.tools.tasks.wanted = Some((pid, Some(id.start)));
                                },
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
