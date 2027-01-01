use super::*;
mod table;
use crate::units::{self, Action, Manager, Unit};
use table::Field;
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Running,
    Failed,
    Enabled,
}
#[derive(Default)]
pub(super) struct ServicesView {
    managers: Vec<Manager>,
    manager: Manager,
    entries: Vec<Unit>,
    levels: Vec<String>,
    visible: Vec<usize>,
    filter: Filter,
    sort: Field,
    reverse: bool,
    trail: Vec<(String, Filter, String)>,
    selected: Option<String>,
    detail: Option<units::Detail>,
    logs: bool,
    pub(super) status: String,
    error: String,
    working: bool,
    live: bool,
    pub(super) timer: Timer,
    query: Arc<()>,
    inspect: Arc<()>,
    pending: Option<(Action, runner::Plan)>,
}
impl ServicesView {
    fn selected_unit(&self) -> Option<&Unit> {
        let name = self.selected.as_deref()?;
        self.entries.iter().find(|u| u.name == name)
    }
}
impl Browser {
    pub(super) fn poll_services(&mut self, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        if v.live && !v.working && v.pending.is_none() && v.timer.ready(Services, cx) {
            self.units_refresh(false, cx)
        }
    }
    pub(super) fn open_service(
        &mut self,
        user: bool,
        name: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_tool(Services, Side::Tab, None, w, cx);
        let v = &mut self.tools.services;
        v.manager = if user { Manager::User } else { Manager::System };
        v.filter = Filter::All;
        v.trail.clear();
        v.inspect = Default::default();
        v.pending = None;
        v.detail = None;
        v.selected = Some(name.clone());
        v.entries.clear();
        v.visible.clear();
        v.status.clear();
        self.set_tool_input(Services, name, w, cx);
        self.units_refresh(false, cx)
    }
    pub(super) fn units_refresh(&mut self, auto: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        v.query = Arc::new(());
        v.working = true;
        let ticket = Arc::downgrade(&v.query);
        let current = v.manager;
        let result = cx.background_executor().spawn(async move {
            let choices = Manager::detect();
            let m = if auto {
                choices.first().copied().unwrap_or_default()
            } else {
                current
            };
            let list = if choices.contains(&m) {
                units::list(m)
            } else {
                Err(anyhow::anyhow!("No {} service manager available", m.name()))
            };
            (choices, m, list)
        });
        cx.spawn(async move |view, cx| {
            let (choices, m, result) = result.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.services;
                v.working = false;
                v.managers = choices;
                v.manager = m;
                v.timer.reset();
                v.timer.due = Some(Instant::now() + Duration::from_secs(5));
                let mut active = Vec::new();
                match result {
                    Ok((mut entries, levels)) => {
                        v.levels = levels;
                        if matches!(m, Manager::System | Manager::User) {
                            for unit in &mut entries {
                                if unit.active() || unit.failed() {
                                    active.push(unit.name.clone());
                                    if let Ok(old) =
                                        v.entries.binary_search_by(|e| e.name.cmp(&unit.name))
                                    {
                                        unit.stats = v.entries[old].stats;
                                    }
                                }
                            }
                        }
                        v.entries = entries;
                        v.error.clear();
                    }
                    Err(e) => v.error = format!("{e:#}"),
                }
                let selected = v.selected.clone();
                s.units_project(false);
                if !active.is_empty() {
                    s.unit_counters(m, active, cx);
                }
                if let Some(name) = selected {
                    if s.tools.services.selected_unit().is_some() {
                        s.inspect_service(name, false, cx)
                    } else {
                        s.tools.services.selected = None;
                        s.tools.services.detail = None;
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn unit_counters(&mut self, m: Manager, names: Vec<String>, cx: &mut Context<Self>) {
        let ticket = Arc::downgrade(&self.tools.services.query);
        let check = ticket.clone();
        let job = cx
            .background_executor()
            .spawn(async move { units::counters(m, &names, || check.strong_count() != 0) });
        cx.spawn(async move |view, cx| {
            let mut stats = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.services;
                for u in &mut v.entries {
                    if u.active() || u.failed() {
                        u.stats = stats.remove(&u.name).unwrap_or_default();
                    }
                }
                s.units_project(false);
                cx.notify()
            });
        })
        .detach();
    }
    fn units_project(&mut self, reset: bool) {
        let q = self.tools.pages[&Services].text.trim().to_lowercase();
        let v = &mut self.tools.services;
        v.visible = v
            .entries
            .iter()
            .enumerate()
            .filter(|(_, u)| {
                u.matches(&q)
                    && match v.filter {
                        Filter::All => true,
                        Filter::Running => u.active(),
                        Filter::Failed => u.failed(),
                        Filter::Enabled => u.enabled(),
                    }
            })
            .map(|(i, _)| i)
            .collect();
        v.visible
            .sort_unstable_by(|&a, &b| v.sort.cmp(&v.entries[a], &v.entries[b], v.reverse));
        let pos = v
            .selected
            .as_ref()
            .and_then(|name| v.visible.iter().position(|&i| &v.entries[i].name == name));
        if reset {
            self.reset_tool_position(Services);
        }
        if let Some(i) = pos {
            if reset {
                self.scroll_tool_to(Services, i)
            } else {
                self.tools.pages.get_mut(&Services).unwrap().selected = i;
            }
        }
    }
    pub(super) fn units_filter(&mut self, cx: &mut Context<Self>) {
        self.close_unit();
        self.units_project(true);
        cx.notify()
    }
    fn close_unit(&mut self) {
        let v = &mut self.tools.services;
        v.detail = None;
        v.inspect = Arc::new(());
        v.trail.clear();
        v.selected = None;
        v.pending = None;
        v.logs = false;
        v.status.clear()
    }
    fn follow_unit(&mut self, name: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        let previous = self.tools.pages[&Services].text.clone();
        let (name, filter, q) = if let Some(target) = name {
            if let Some(here) = v.selected.clone() {
                if v.trail.len() >= 32 {
                    v.trail.remove(0);
                }
                v.trail.push((here, v.filter, previous))
            }
            (target, Filter::All, String::new())
        } else if let Some(item) = v.trail.pop() {
            item
        } else {
            return;
        };
        v.filter = filter;
        v.selected = Some(name.clone());
        self.set_tool_input(Services, q, w, cx);
        self.units_project(true);
        self.inspect_service(name, true, cx);
    }
    fn inspect_service(&mut self, name: String, reset: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        if reset {
            v.pending = None;
            v.detail = None;
            v.status.clear();
            v.logs = false;
            self.tools.pages[&Services]
                .body
                .set_offset(Default::default());
        }
        v.selected = Some(name);
        let Some(unit) = v.selected_unit().cloned() else {
            return;
        };
        let m = v.manager;
        let logs = v.logs;
        v.inspect = Arc::new(());
        let ticket = Arc::downgrade(&v.inspect);
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(75))
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let outcome = cx
                .background_executor()
                .spawn(async move { units::detail(m, &unit, logs) })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.services;
                match outcome {
                    Ok(detail) => v.detail = Some(detail),
                    Err(e) => v.status = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn unit_action(&mut self, a: Action, level: Option<String>, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        let Some(u) = v.selected_unit().cloned() else {
            return;
        };
        let m = v.manager;
        let ticket = Arc::downgrade(&v.inspect);
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { units::plan(m, &u, a, level.as_deref()) })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.services;
                match result {
                    Ok(p) => v.pending = Some((a, p)),
                    Err(e) => v.status = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach();
    }
    pub(super) fn clear_unit_review(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.services;
        if v.pending.take().is_some() {
            cx.notify();
            return true;
        }
        if !v.trail.is_empty() {
            self.follow_unit(None, w, cx);
            return true;
        }
        if v.selected.is_some() {
            self.close_unit();
            cx.notify();
            return true;
        }
        false
    }
    pub(super) fn service_key(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let p = &self.tools.pages[&Services];
        let v = &self.tools.services;
        let len = v.visible.len();
        match key {
            "up" | "down" | "pageup" | "pagedown" | "enter" if len > 0 => {
                let i = match key {
                    "up" => p.selected.saturating_sub(1),
                    "down" if v.selected.is_some() => p.selected + 1,
                    "pageup" => p.selected.saturating_sub(15),
                    "pagedown" => p.selected + 15,
                    _ => p.selected,
                }
                .min(len - 1);
                let name = v.entries[v.visible[i]].name.clone();
                self.scroll_tool_to(Services, i);
                self.inspect_service(name, true, cx)
            }
            "f5" => self.units_refresh(false, cx),
            "escape" => self.layout_close(Item::Tool(Services), w, cx),
            _ => return false,
        }
        true
    }
    pub(super) fn units_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.services;
        let page = &self.tools.pages[&Services];
        let mut top = bar();
        for &m in &v.managers {
            top = top.child(
                view_tab(
                    ("service-source", m as usize),
                    m.name(),
                    "server",
                    v.manager == m,
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if m == s.tools.services.manager {
                        return;
                    }
                    s.close_unit();
                    let v = &mut s.tools.services;
                    v.manager = m;
                    v.sort = Field::Name;
                    v.reverse = false;
                    v.levels.clear();
                    v.entries.clear();
                    v.visible.clear();
                    s.reset_tool_position(Services);
                    s.units_refresh(false, cx)
                })),
            );
        }
        top = top
            .child(panel_input(&page.input))
            .child(
                action("watch-units", "Live", v.live).on_click(cx.listener(|s, _, _, cx| {
                    let v = &mut s.tools.services;
                    v.live = !v.live;
                    v.timer.reset();
                    cx.notify()
                })),
            )
            .child(
                glyph("unit-refresh", "refresh-cw", "Refresh services    F5")
                    .on_click(cx.listener(|s, _, _, cx| s.units_refresh(false, cx))),
            );
        let mut filters = bar().flex_wrap();
        for (f, name) in [
            (Filter::All, "All"),
            (Filter::Running, "Running"),
            (Filter::Failed, "Failed"),
            (Filter::Enabled, "Enabled"),
        ] {
            filters = filters.child(
                action(("unit-filter", f as usize), name, v.filter == f).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.tools.services.filter = f;
                        s.units_filter(cx)
                    },
                )),
            );
        }
        let mut root = col()
            .child(top)
            .child(filters.child(div().flex_1()).child(small(if v.working {
                "Reading…".into()
            } else {
                format!(
                    "{} service{}",
                    v.visible.len(),
                    if v.visible.len() == 1 { "" } else { "s" }
                )
            })));
        for message in [&v.status, &v.error] {
            if !message.is_empty() {
                root = root.child(empty_note(message.clone()))
            }
        }
        root = root.children(self.job_link(Services, cx));
        if let Some((a, _)) = &v.pending {
            let name = v.selected.as_deref().unwrap_or_default();
            let target = if *a == Action::DaemonReload {
                v.manager.name()
            } else {
                name
            };
            let title = format!("{} · {target} · {}", a.name(), v.manager.name());
            root = root.child(command_review(
                title.clone(),
                |s, cx| {
                    s.tools.services.pending = None;
                    cx.notify()
                },
                move |s, _, cx| {
                    if let Some((_, plan)) = s.tools.services.pending.take() {
                        s.tools.services.status.clear();
                        s.run_reviewed(Services, title.clone(), plan, cx)
                    }
                },
                cx,
            ))
        }
        let side = if v.selected.is_some() && width >= 770. {
            (width * 0.43).clamp(350., 580.)
        } else {
            0.
        };
        let left = (width - side).max(1.);
        let mut list = col().flex_1().min_w_0().min_h_0();
        if v.visible.is_empty() && !v.working {
            list = list.child(empty_note("No matching services"))
        }
        list = list.child(self.unit_head(left, cx));
        list = list.child(
            self.tool_list(Services, v.visible.len(), cx, move |s, i, _, cx| {
                s.unit_row(i, left, cx)
            }),
        );
        if let Some(unit) = v.selected_unit() {
            let detail = self.unit_details(unit, cx);
            if side > 0. {
                root.child(
                    row().flex_1().min_h_0().items_stretch().child(list).child(
                        detail
                            .w(dp(side))
                            .border_l_1()
                            .border_color(rgb(palette().line)),
                    ),
                )
            } else {
                root.child(list).child(
                    detail
                        .h(relative(0.48))
                        .border_t_1()
                        .border_color(rgb(palette().line)),
                )
            }
        } else {
            root.child(list)
        }
    }
}

impl Browser {
    fn unit_details(&self, unit: &Unit, cx: &Context<Self>) -> Div {
        let v = &self.tools.services;
        let mut view = col().min_h_0().min_w_0().overflow_hidden().child(
            bar()
                .when(!v.trail.is_empty(), |d| {
                    d.child(
                        glyph("unit-back", "arrow-left", "Back to previous service    Esc")
                            .on_click(cx.listener(|s, _, w, cx| s.follow_unit(None, w, cx))),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(unit.name.clone()),
                )
                .child(
                    glyph("unit-close", "x", "Close details").on_click(cx.listener(
                        |s, _, _, cx| {
                            s.close_unit();
                            cx.notify()
                        },
                    )),
                ),
        );
        let mut body = col().px_2().py_1().gap_1();
        if !unit.description.is_empty() && v.manager != Manager::OpenRc {
            body = body.child(small(unit.description.clone()))
        }
        let status = if unit.stats.active_for.is_some()
            && matches!(v.manager, Manager::OpenRc | Manager::Runit)
        {
            unit.state.clone()
        } else {
            format!("{}  {}", unit.state, unit.sub)
        };
        body = body
            .child(info_pair("Status", status))
            .child(info_pair("Startup", unit.startup.clone()));
        let mut actions = row().flex_wrap().gap_1().flex_shrink_0();
        for a in units::actions(v.manager, unit) {
            actions = actions.child(
                pill(
                    ("service-action", a as usize),
                    a.name(),
                    cx,
                    move |s, _, cx| s.unit_action(a, None, cx),
                )
                .when(matches!(a, Action::Stop | Action::Mask), |d| {
                    d.text_color(rgb(0xef7b79))
                }),
            )
        }
        body = body.child(actions);
        if v.manager == Manager::OpenRc {
            let mut levels = row()
                .gap_1()
                .flex_wrap()
                .flex_shrink_0()
                .child(small("Runlevels"));
            for (i, name) in v.levels.iter().enumerate() {
                let enabled = unit.runlevels.contains(name);
                let op = if enabled {
                    Action::Disable
                } else {
                    Action::Enable
                };
                let level = name.clone();
                levels = levels.child(
                    action(("unit-level", i), name.clone(), enabled)
                        .max_w_full()
                        .truncate()
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.unit_action(op, Some(level.clone()), cx)
                        })),
                );
            }
            body = body.child(levels);
        }
        if matches!(v.manager, Manager::OpenRc | Manager::Runit) {
            if let Some(secs) = unit.stats.active_for {
                body = body.child(info_pair("Uptime", crate::monitor::elapsed(secs)));
            }
            if v.manager == Manager::OpenRc
                && let Some(count) = unit
                    .sub
                    .rsplit_once(" (")
                    .and_then(|(_, n)| n.strip_suffix(')')?.parse::<u64>().ok())
            {
                body = body.child(info_pair("Starts", count.to_string()));
            }
            if let Some(rss) = unit.stats.memory {
                body = body.child(info_pair("Process RSS", bytes(rss)));
            }
            if let Some(n) = unit.stats.tasks {
                body = body.child(info_pair("Threads", n.to_string()));
            }
        }
        let Some(details) = &v.detail else {
            return view.child(self.tool_scroll(Services, body, cx));
        };
        let mut links = row().flex_wrap().gap_1().flex_shrink_0();
        if let Some(pid) = details.pid {
            links = links.child(pill(
                "unit-task",
                format!("Process {pid} ↗"),
                cx,
                move |s, w, cx| s.open_process(pid, w, cx),
            ));
        }
        if let Some(path) = details.file.clone() {
            if distribution::files::package_location(&path) {
                let target = path.clone();
                links = links.child(pill("unit-package", "Package ↗", cx, move |s, w, cx| {
                    s.package_owner(target.clone(), w, cx)
                }));
            }
            links = links.child(pill("unit-file", "Show definition", cx, move |s, w, cx| {
                s.reveal_path(path.clone(), false, w, cx)
            }));
        }
        let name = unit.name.clone();
        links = links.child(action("unit-journal", "Logs", v.logs).on_click(cx.listener(
            move |s, _, _, cx| {
                s.tools.services.logs = !s.tools.services.logs;
                s.inspect_service(name.clone(), false, cx)
            },
        )));
        body = body.child(links);
        if v.logs {
            let text = details.logs.clone();
            body = body.child(
                row()
                    .child(section("Recent log"))
                    .child(div().flex_1())
                    .child(
                        glyph("copy-journal", "copy", "Copy logs").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        }),
                    ),
            );
            if details.logs.is_empty() {
                body = body.child(small("No log entries available"))
            }
            for line in details.logs.lines().rev().take(120) {
                body = body.child(
                    div()
                        .flex_shrink_0()
                        .text_size(text_dp(11.5))
                        .child(line.chars().take(1024).collect::<String>()),
                )
            }
        } else {
            if let Some(p) = &details.file {
                body = body.child(copyable(
                    "service-path",
                    "Definition".into(),
                    p.display().to_string(),
                    cx,
                ))
            }
            let mut remaining_links = 32;
            for (i, (label, value)) in details.props.iter().enumerate() {
                if remaining_links > 0
                    && matches!(
                        label.as_str(),
                        "After"
                            | "Before"
                            | "Wants"
                            | "WantedBy"
                            | "Requires"
                            | "RequiredBy"
                            | "PartOf"
                    )
                {
                    let mut line = row()
                        .gap_1()
                        .flex_wrap()
                        .flex_shrink_0()
                        .child(small(label.clone()).w(dp(116.)));
                    let mut shown = 0;
                    let mut total = 0;
                    for name in value.split_ascii_whitespace() {
                        total += 1;
                        if remaining_links == 0
                            || shown >= 8
                            || v.entries
                                .binary_search_by(|u| u.name.as_str().cmp(name))
                                .is_err()
                        {
                            continue;
                        }
                        let name = name.to_owned();
                        line = line.child(
                            pill(
                                ("unit-related", remaining_links as usize),
                                format!("{} ↗", name.trim_end_matches(".service")),
                                cx,
                                move |s, w, cx| s.follow_unit(Some(name.clone()), w, cx),
                            )
                            .max_w_full()
                            .truncate(),
                        );
                        shown += 1;
                        remaining_links -= 1;
                    }
                    if shown > 0 {
                        body = body.child(line);
                        if shown == total {
                            continue;
                        }
                    }
                }
                body = body.child(copyable(
                    ("service-property", i),
                    label.clone(),
                    value.clone(),
                    cx,
                ))
            }
        }
        view = view.child(self.tool_scroll(Services, body, cx));
        view
    }
}
