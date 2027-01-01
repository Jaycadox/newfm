use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThreadColumn {
    Name,
    Tid,
    Cpu,
    Core,
    Time,
    State,
    Nice,
}

pub(super) struct ThreadView {
    pub owner: Identity,
    pub sample: Option<Arc<monitor::Threads>>,
    pub(super) previous: String,
    rows: Vec<usize>,
    cursor: Option<Identity>,
    order: ThreadColumn,
    desc: bool,
    error: String,
}
impl ThreadView {
    pub fn update(&mut self, next: anyhow::Result<monitor::Threads>, query: &str) {
        self.error.clear();
        match next {
            Ok(data) if data.owner == self.owner => self.sample = Some(Arc::new(data)),
            Err(e) => {
                self.error = format!("{e:#}");
                self.sample = None;
            }
            _ => return,
        }
        self.filter(query)
    }
    pub fn filter(&mut self, text: &str) {
        self.rows.clear();
        let Some(sample) = &self.sample else {
            return;
        };
        let q = text.trim().to_lowercase();
        self.rows
            .extend(sample.data.iter().enumerate().filter_map(|(i, t)| {
                (q.is_empty()
                    || t.name.to_lowercase().contains(&q)
                    || t.id.pid.to_string().contains(&q)
                    || t.state.to_lowercase().contains(&q))
                .then_some(i)
            }));
        use ThreadColumn::*;
        self.rows.sort_unstable_by(|&a, &b| {
            let (a, b) = (&sample.data[a], &sample.data[b]);
            let order = match self.order {
                Name => a.name.cmp(&b.name),
                Tid => a.id.pid.cmp(&b.id.pid),
                Cpu => a
                    .cpu
                    .unwrap_or_default()
                    .total_cmp(&b.cpu.unwrap_or_default()),
                Core => a.core.cmp(&b.core),
                State => a.state.cmp(b.state),
                Nice => a.nice.cmp(&b.nice),
                Time => a.elapsed.total_cmp(&b.elapsed),
            };
            (if self.desc { order.reverse() } else { order }).then(a.id.pid.cmp(&b.id.pid))
        });
        if self.position().is_none() {
            self.cursor = None
        }
    }
    fn position(&self) -> Option<usize> {
        let id = self.cursor?;
        let sample = self.sample.as_ref()?;
        self.rows.iter().position(|i| sample.data[*i].id == id)
    }
}
impl Browser {
    pub(super) fn task_threads(&mut self, id: Identity, w: &mut Window, cx: &mut Context<Self>) {
        let page = &self.tools.pages[&Tasks];
        let v = &mut self.tools.tasks;
        if v.selected != Some(id) {
            return;
        }
        v.drill = Some(ThreadView {
            owner: id,
            sample: None,
            previous: page.text.clone(),
            rows: vec![],
            cursor: None,
            order: ThreadColumn::Cpu,
            desc: true,
            error: String::new(),
        });
        v.request();
        page.input.update(cx, |input, cx| {
            input.set_placeholder("Filter threads, states or TIDs…", w, cx)
        });
        self.set_tool_input(Tasks, String::new(), w, cx);
        self.reset_tool_position(Tasks);
        self.tools.focus(Tasks, w, cx)
    }
    pub(super) fn leave_threads(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        let Some(drill) = v.drill.take() else { return };
        self.tools.pages[&Tasks].input.update(cx, |input, cx| {
            input.set_placeholder(Tasks.placeholder(), w, cx)
        });
        v.filter(&drill.previous, self.settings.task_groups());
        let selected = v.cursor().unwrap_or(0);
        v.request();
        self.set_tool_input(Tasks, drill.previous, w, cx);
        self.scroll_tool_to(Tasks, selected);
        self.tools.focus(Tasks, w, cx)
    }
    pub(super) fn thread_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.tasks;
        let Some(d) = &mut v.drill else { return false };
        let Some(sample) = &d.sample else {
            return false;
        };
        if d.rows.is_empty() {
            return false;
        }
        let curr = d.position();
        let i = match key {
            "up" => curr.unwrap_or(0).saturating_sub(1),
            "down" => curr.map_or(0, |n| n + 1),
            "pageup" => curr.unwrap_or(0).saturating_sub(12),
            "pagedown" => curr.unwrap_or(0) + 12,
            "enter" => curr.unwrap_or(0),
            _ => return false,
        }
        .min(d.rows.len() - 1);
        let id = sample.data[d.rows[i]].id;
        d.cursor = Some(id);
        if key == "enter" {
            cx.write_to_clipboard(ClipboardItem::new_string(id.pid.to_string()))
        }
        self.scroll_tool_to(Tasks, i);
        cx.notify();
        true
    }
    pub(super) fn thread_table(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let d = v.drill.as_ref().unwrap();
        let p = palette();
        let mut header = bar().child(
            glyph("thread-back", "arrow-left", "Processes    Escape")
                .on_activate(cx.listener(|s, _, w, cx| s.leave_threads(w, cx))),
        );
        if let Some(t) = v
            .sample
            .processes
            .get(&d.owner.pid)
            .filter(|t| t.id == d.owner)
        {
            header = header
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(t.name.clone()),
                )
                .child(small(format!("PID {}", d.owner.pid)));
        }
        if let Some(data) = &d.sample {
            let count = if data.truncated {
                format!("{} of first {} threads", d.rows.len(), data.data.len())
            } else {
                format!("{} / {} threads", d.rows.len(), data.data.len())
            };
            header = header.child(div().flex_1()).child(small(count));
        }
        let mut root = col().child(header);
        if !d.error.is_empty() {
            return root.child(empty_note(d.error.clone()));
        }
        if width >= 330. {
            root = root.child(v.activity.graphs(width, 63., d.owner));
        }
        if d.sample.is_none() {
            return root.child(empty_note("Reading thread counters…"));
        }
        use ThreadColumn::*;
        let mut columns = vec![(Name, "Name", 0.)];
        for (key, caption, size, min) in [
            (Tid, "TID", 85., 315.),
            (Cpu, "CPU", 83., 0.),
            (Core, "Core", 65., 410.),
            (Time, "CPU time", 112., 530.),
            (Nice, "Nice", 69., 625.),
            (State, "State", 125., 750.),
        ] {
            if width >= min {
                columns.push((key, caption, size))
            }
        }
        columns[0].2 = (width - columns.iter().map(|v| v.2).sum::<f32>() - 8.).max(65.);
        let mut titles = row().h(dp(27.)).flex_shrink_0().bg(rgb(p.bar));
        for &(key, caption, size) in &columns {
            let active = key == d.order;
            titles = titles.child(
                row()
                    .id(("thread-order", key as usize))
                    .px_2()
                    .w(dp(size))
                    .h_full()
                    .gap_1()
                    .flex_shrink_0()
                    .when(key != Name, |d| d.justify_end())
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(p.hover)))
                    .when(active, |r| {
                        r.child(icon(
                            if d.desc { "arrow-down" } else { "arrow-up" },
                            11.,
                            p.accent,
                        ))
                    })
                    .child(small(caption).when(active, |d| d.text_color(rgb(p.text))))
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let Some(d) = &mut s.tools.tasks.drill else {
                            return;
                        };
                        d.desc = if key == d.order {
                            !d.desc
                        } else {
                            matches!(key, Cpu | Time)
                        };
                        d.order = key;
                        d.filter(&s.tools.pages[&Tasks].text);
                        s.reset_tool_position(Tasks);
                        cx.notify();
                    })),
            );
        }
        root = root.child(titles);
        if d.rows.is_empty() {
            return root.child(empty_note("No matching threads"));
        }
        root.child(self.tool_list(Tasks, d.rows.len(), cx, move |s, i, _, cx| {
            let Some(d) = &s.tools.tasks.drill else {
                return div().into_any_element();
            };
            let Some(t) = d.sample.as_ref().and_then(|a| a.data.get(*d.rows.get(i)?)) else {
                return div().into_any_element();
            };
            let id = t.id;
            let mut r = row()
                .id(("thread-id", id.pid as usize))
                .w(dp(width))
                .h(dp(26.))
                .cursor_pointer()
                .when(d.cursor == Some(id), |r| r.bg(s.tint()))
                .when(d.cursor != Some(id), |r| r.hover(|d| d.bg(rgb(p.hover))));
            for &(key, _, size) in &columns {
                if key == Cpu {
                    r = r.child(super::process::heat(
                        size,
                        t.cpu.unwrap_or_default() / 100.,
                        0x519ee4,
                        t.cpu.map_or_else(|| "—".into(), |cpu| format!("{cpu:.1}%")),
                    ));
                    continue;
                }
                let value = match key {
                    Name => t.name.clone(),
                    Tid => t.id.pid.to_string(),
                    Core => t.core.map_or_else(|| "—".into(), |n| n.to_string()),
                    Time => format!("{:.2} s", t.elapsed),
                    Nice => t.nice.to_string(),
                    State => t.state.into(),
                    Cpu => unreachable!(),
                };
                r = r.child(
                    row()
                        .w(dp(size))
                        .px_2()
                        .flex_shrink_0()
                        .when(key != Name, |r| r.justify_end().text_color(rgb(p.soft)))
                        .child(div().truncate().child(value)),
                );
            }
            r.tooltip(|w, cx| {
                gpui::component::tooltip::Tooltip::new("Copy thread ID    Enter").build(w, cx)
            })
            .on_activate(cx.listener(move |s, _, _, cx| {
                if let Some(d) = &mut s.tools.tasks.drill {
                    d.cursor = Some(id);
                }
                cx.write_to_clipboard(ClipboardItem::new_string(id.pid.to_string()));
                cx.notify()
            }))
            .into_any_element()
        }))
    }
}
