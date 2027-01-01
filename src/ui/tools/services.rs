use super::*;
mod menu;
mod table;
use crate::units::{self, Action, Manager, Unit};
use table::Field;
#[derive(Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Filter {
    #[default]
    All,
    Running,
    Failed,
    Enabled,
}
// Scope is part of service identity. Names alone can refer to both a
// per-user unit and a privileged system service on the same host.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Key {
    manager: Manager,
    name: String,
}
impl From<&Unit> for Key {
    fn from(unit: &Unit) -> Self {
        Self {
            manager: unit.manager,
            name: unit.name.clone(),
        }
    }
}
impl Key {
    fn is(&self, u: &Unit) -> bool {
        self.manager == u.manager && self.name == u.name
    }
}
struct Review {
    key: Key,
    op: Action,
    level: Option<String>,
    title: String,
    plan: runner::Plan,
}
#[derive(Default)]
pub(super) struct ServicesView {
    entries: Vec<Unit>,
    levels: Vec<String>,
    visible: Vec<usize>,
    filter: Filter,
    sort: Field,
    reverse: bool,
    trail: Vec<(Key, Filter, String)>,
    selected: Option<Key>,
    detail: Option<units::Detail>,
    logs: bool,
    pub(super) status: String,
    error: String,
    working: bool,
    live: bool,
    pub(super) timer: Timer,
    query: Arc<()>,
    inspect: Arc<()>,
    pending: Option<Armed<Review>>,
}
impl ServicesView {
    fn selected_unit(&self) -> Option<&Unit> {
        let key = self.selected.as_ref()?;
        self.find(key.manager, &key.name)
    }
    fn find(&self, manager: Manager, name: &str) -> Option<&Unit> {
        self.entries
            .binary_search_by(|u| (u.manager, u.name.as_str()).cmp(&(manager, name)))
            .ok()
            .map(|i| &self.entries[i])
    }
    fn replace_manager(&mut self, m: Manager, mut entries: Vec<Unit>) -> Vec<String> {
        let mut active = vec![];
        if matches!(m, Manager::User | Manager::System) {
            for unit in entries.iter_mut().filter(|u| u.active() || u.failed()) {
                active.push(unit.name.clone());
                if let Some(old) = self.find(m, &unit.name) {
                    unit.stats = old.stats;
                }
            }
        }
        // Each backend returns a name-ordered map. Keep identity lookups
        // independent of the user's chosen display order.
        let start = self.entries.partition_point(|u| u.manager < m);
        let end = self.entries.partition_point(|u| u.manager <= m);
        self.entries.splice(start..end, entries);
        active
    }
}
impl Browser {
    pub(super) fn poll_services(&mut self, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        if v.live && !v.working && v.pending.is_none() && v.timer.ready(Services, cx) {
            self.units_poll(cx)
        }
    }
    pub(super) fn open_service(
        &mut self,
        manager: Manager,
        name: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = self.prepare_tool(
            Services,
            Side::Tab,
            false,
            Link::Service(manager, name.clone()),
            w,
            cx,
        );
        self.close_unit();
        let key = Key { manager, name };
        self.tools.services.filter = Filter::All;
        self.tools.services.selected = Some(key.clone());
        self.set_tool_input(
            Services,
            format!(
                "scope:{} {}",
                key.manager.name().to_ascii_lowercase(),
                key.name
            ),
            w,
            cx,
        );
        self.units_project(true);
        if self.tools.services.selected_unit().is_some() {
            self.inspect_service(key, true, cx)
        }
        if new || (!self.tools.services.working && self.tools.services.selected_unit().is_none()) {
            self.units_poll(cx)
        }
    }
    pub(super) fn units_poll(&mut self, cx: &mut Context<Self>) {
        self.units_read(units::Inventory::Poll, cx)
    }
    pub(super) fn units_refresh(&mut self, cx: &mut Context<Self>) {
        self.units_read(units::Inventory::Refresh, cx)
    }
    pub(super) fn apply_timings(&mut self) {
        self.tools.timings.apply(&mut self.tools.services.entries);
        if self.tools.pages.contains_key(&Services) {
            self.units_project(false);
        }
    }
    fn units_read(&mut self, policy: units::Inventory, cx: &mut Context<Self>) {
        self.load_timings(policy == units::Inventory::Refresh, cx);
        let v = &mut self.tools.services;
        v.query = Arc::new(());
        v.working = true;
        // Never keep an approval for an old unit through a manual refresh.
        v.pending = None;
        let ticket = Arc::downgrade(&v.query);
        let managers = cx.background_executor().spawn(async { Manager::detect() });
        cx.spawn(async move |view, cx| {
            let managers = managers.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let (tx, rx) = async_channel::bounded(managers.len().max(1));
            for &manager in &managers {
                let tx = tx.clone();
                cx.background_executor()
                    .spawn(async move {
                        let result = units::list(manager, policy);
                        let _ = tx.send((manager, result)).await;
                    })
                    .detach();
            }
            drop(tx);
            let mut failures = vec![];
            // A slow system bus must not block usable user services, and a
            // partial refresh must never clear a different scope's rows.
            while let Ok((m, result)) = rx.recv().await {
                if ticket.strong_count() == 0 {
                    return;
                }
                match result {
                    Ok((mut entries, levels)) => {
                        let _ = view.update(cx, |s, cx| {
                            s.tools.timings.apply(&mut entries);
                            let v = &mut s.tools.services;
                            if m == Manager::OpenRc {
                                v.levels = levels;
                            }
                            let active = v.replace_manager(m, entries);
                            let selected = v.selected.clone().filter(|key| key.manager == m);
                            s.units_project(false);
                            if !active.is_empty() {
                                s.unit_counters(m, active, cx)
                            }
                            if let Some(key) = selected {
                                if s.tools.services.selected_unit().is_some() {
                                    s.inspect_service(key, false, cx)
                                } else {
                                    s.close_unit()
                                }
                            }
                            cx.notify()
                        });
                    }
                    Err(_) => failures.push(m),
                }
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.services;
                v.working = false;
                v.timer.reset();
                v.timer.due = Some(Instant::now() + Duration::from_secs(5));
                // A transient bus error is not evidence that the services
                // disappeared. Keep the last rows and mark that source unavailable.
                v.entries.retain(|u| managers.contains(&u.manager));
                v.error = if managers.is_empty() {
                    "No service managers detected".into()
                } else if !failures.is_empty() {
                    format!(
                        "Could not refresh {} services",
                        failures
                            .iter()
                            .map(|m| m.name())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    String::new()
                };
                if v.selected.is_some() && v.selected_unit().is_none() {
                    s.close_unit()
                }
                s.units_project(false);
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
                    if u.manager == m && (u.active() || u.failed()) {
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
            .and_then(|name| v.visible.iter().position(|&i| name.is(&v.entries[i])));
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
            let Some(here) = v.selected.clone() else {
                return;
            };
            let key = Key {
                manager: here.manager,
                name: target,
            };
            if v.find(key.manager, &key.name).is_none() {
                return;
            }
            if v.trail.len() >= 32 {
                v.trail.remove(0);
            }
            v.trail.push((here, v.filter, previous));
            (key, Filter::All, String::new())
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
    fn inspect_service(&mut self, name: Key, reset: bool, cx: &mut Context<Self>) {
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
                .spawn(async move { units::detail(&unit, logs) })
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
        self.prepare_service_action(u, a, level, Services, cx);
    }
    fn prepare_service_action(
        &mut self,
        u: Unit,
        a: Action,
        level: Option<String>,
        source: Kind,
        cx: &mut Context<Self>,
    ) {
        let key = Key::from(&u);
        let mut title = if a == Action::DaemonReload {
            format!("{} ({})", a.name(), u.manager.name())
        } else {
            format!("{} {} ({})", a.name(), u.name, u.manager.name())
        };
        if let Some(level) = &level {
            title.push_str(&format!(" in {level}"))
        }
        let selection = level.clone();
        let ticket = if source == Tasks {
            Arc::downgrade(&self.tools.tasks.timer.ticket)
        } else {
            Arc::downgrade(&self.tools.services.inspect)
        };
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { units::review_plan(&u, a, level.as_deref()) })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                if source == Tasks {
                    match result {
                        Ok(plan) => s.task_service_review(title, plan, cx),
                        Err(e) => s.service_message(format!("{e:#}"), cx),
                    }
                    return;
                }
                let v = &mut s.tools.services;
                match result {
                    Ok(plan) if v.selected.as_ref() == Some(&key) => Armed::set(
                        s,
                        Review {
                            key,
                            title,
                            plan,
                            op: a,
                            level: selection,
                        },
                        |s| &mut s.tools.services.pending,
                        cx,
                    ),
                    Ok(_) => return,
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
                let name = Key::from(&v.entries[v.visible[i]]);
                self.scroll_tool_to(Services, i);
                self.inspect_service(name, true, cx)
            }
            "f5" => self.units_refresh(cx),
            "escape" => self.tool_back(Services, w, cx),
            _ => return false,
        }
        true
    }
    pub(super) fn units_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.services;
        let page = &self.tools.pages[&Services];
        let mut top = bar().h(dp(36.)).py_0().gap_1();
        let filters = || {
            let mut filters = row().flex_shrink_0().gap_1().h_full().items_end();
            for (f, name) in [
                (Filter::All, "All"),
                (Filter::Running, "Running"),
                (Filter::Failed, "Failed"),
                (Filter::Enabled, "Enabled"),
            ] {
                filters = filters.child(
                    view_tab(("unit-filter", f as usize), name, "", v.filter == f).on_activate(
                        cx.listener(move |s, _, _, cx| {
                            s.tools.services.filter = f;
                            s.units_filter(cx)
                        }),
                    ),
                );
            }
            filters
        };
        if width >= 545. {
            top = top.child(filters());
        }
        top = top
            .child(panel_input(&page.input))
            .when(width >= 660., |d| {
                d.child(small(if v.working && v.entries.is_empty() {
                    "Reading…".to_owned()
                } else {
                    format!(
                        "{} service{}",
                        v.visible.len(),
                        if v.visible.len() == 1 { "" } else { "s" }
                    )
                }))
            })
            .when(!v.error.is_empty() && !v.entries.is_empty(), |d| {
                let hint = v.error.clone();
                d.child(glyph("unit-unavailable", "alert", hint))
            })
            .child(
                action("watch-units", "Live", v.live).on_activate(cx.listener(|s, _, _, cx| {
                    let v = &mut s.tools.services;
                    v.live = !v.live;
                    v.timer.reset();
                    cx.notify()
                })),
            )
            .child(
                glyph("unit-refresh", "refresh-cw", "Refresh services    F5")
                    .on_activate(cx.listener(|s, _, _, cx| s.units_refresh(cx))),
            );
        let mut root = col().child(top);
        if width < 545. {
            root = root.child(bar().py_0().h(dp(30.)).child(filters()));
        }
        if !v.status.is_empty() {
            root = root.child(empty_note(v.status.clone()))
        }
        root = root.children(self.job_link(Services, cx));
        let side = if v.selected.is_some() && width >= 770. {
            (width * 0.43).clamp(350., 580.)
        } else {
            0.
        };
        let left = (width - side).max(1.);
        let mut list = col().flex_1().min_w_0().min_h_0();
        if v.visible.is_empty() && !v.working {
            list = list.child(empty_note(if v.entries.is_empty() && !v.error.is_empty() {
                v.error.clone()
            } else {
                "No matching services".into()
            }))
        }
        list = list.child(self.unit_head(left, cx));
        list = list.child(self.tool_list(
            Services,
            v.visible.len(),
            cx,
            move |s, i, window, cx| s.unit_row(i, left, window, cx),
        ));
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
    fn unit_confirm(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        if let Some(review) = Armed::accept(&mut v.pending, stamp)
            && v.selected.as_ref() == Some(&review.key)
            && v.selected_unit().is_some_and(|u| {
                if let Some(level) = &review.level {
                    u.manager == Manager::OpenRc
                        && v.levels.contains(level)
                        && (review.op == Action::Disable) == u.runlevels.contains(level)
                } else {
                    units::actions(u).contains(&review.op)
                }
            })
        {
            v.status.clear();
            self.run_reviewed(Services, review.title, review.plan, cx);
        }
        cx.notify();
    }
    fn unit_details(&self, unit: &Unit, cx: &Context<Self>) -> Div {
        let v = &self.tools.services;
        let menu = Key::from(unit);
        let mut view = col().min_h_0().min_w_0().overflow_hidden().child(
            bar()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        s.service_menu(e.position, menu.clone(), w, cx);
                    }),
                )
                .when(!v.trail.is_empty(), |d| {
                    d.child(
                        glyph("unit-back", "arrow-left", "Back to previous service    Esc")
                            .on_activate(cx.listener(|s, _, w, cx| s.follow_unit(None, w, cx))),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(unit.name.clone()),
                )
                .child(small(unit.manager.name()))
                .child(
                    glyph("unit-close", "x", "Close details").on_activate(cx.listener(
                        |s, _, _, cx| {
                            s.close_unit();
                            cx.notify()
                        },
                    )),
                ),
        );
        let mut body = col().px_2().py_1().gap_1();
        if !unit.description.is_empty() && unit.manager != Manager::OpenRc {
            body = body.child(small(unit.description.clone()))
        }
        let status = if unit.stats.active_for.is_some()
            && matches!(unit.manager, Manager::OpenRc | Manager::Runit)
        {
            unit.state.clone()
        } else {
            format!("{}  {}", unit.state, unit.sub)
        };
        body = body.child(info_pair("Status", status)).child(
            info_pair("Startup", unit.startup.clone())
                .when_some(unit.activation, |d, us| d.child(impact::badge(us)))
                .id("activation-time")
                .when(unit.activation.is_some(), |d| {
                    d.tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new(impact::HINT).build(w, cx)
                    })
                }),
        );
        let pending = |op: Action, level: Option<&str>| {
            v.pending
                .as_ref()
                .filter(|r| {
                    r.value.key.is(unit) && r.value.op == op && r.value.level.as_deref() == level
                })
                .map(|r| r.stamp)
        };
        let mut actions = row().flex_wrap().gap_1().flex_shrink_0();
        for a in units::actions(unit) {
            let stamp = pending(a, None);
            actions = actions.child(
                confirm::button(
                    ("service-action", a as usize),
                    a.name(),
                    format!("{} {} ({})", a.name(), unit.name, unit.manager.name()),
                    matches!(a, Action::Stop | Action::Mask | Action::Disable),
                    false,
                    stamp,
                    cx,
                    move |s, t, cx| {
                        if let Some(t) = t {
                            s.unit_confirm(t, cx)
                        } else {
                            s.unit_action(a, None, cx)
                        }
                    },
                )
                .w(dp(if a.name().len() > 7 { 98. } else { 66. })),
            );
        }
        body = body.child(actions);
        if unit.manager == Manager::OpenRc {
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
                    confirm::button(
                        ("unit-level", i),
                        name.clone(),
                        format!("{} {} in {level}", op.name(), unit.name),
                        enabled,
                        enabled,
                        pending(op, Some(name)),
                        cx,
                        move |s, t, cx| {
                            if let Some(t) = t {
                                s.unit_confirm(t, cx)
                            } else {
                                s.unit_action(op, Some(level.clone()), cx)
                            }
                        },
                    )
                    .max_w_full()
                    .truncate(),
                );
            }
            body = body.child(levels);
        }
        if matches!(unit.manager, Manager::OpenRc | Manager::Runit) {
            if let Some(secs) = unit.stats.active_for {
                body = body.child(info_pair("Uptime", crate::monitor::elapsed(secs)));
            }
            if unit.manager == Manager::OpenRc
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
            let process = details.process;
            let service = crate::monitor::Service::new(unit.manager, &unit.name);
            links = links.child(pill(
                "unit-task",
                format!("Process {pid} ↗"),
                cx,
                move |s, w, cx| {
                    s.open_process(pid, w, cx);
                    if let Some(id) = process {
                        s.link_service(id, service.clone());
                    }
                },
            ));
        }
        if let Some(path) = details.file.clone() {
            let unit_name = unit.name.clone();
            let mut related = details.related.clone();
            related.insert(0, path.clone());
            let title = if distribution::files::package_location(&path) {
                "Installed files"
            } else {
                "Service files"
            };
            links = links.child(pill("unit-files", title, cx, move |s, w, cx| {
                s.service_files(unit_name.clone(), related.clone(), w, cx)
            }));
            links = links.child(pill("unit-file", "Show definition", cx, move |s, w, cx| {
                s.reveal_path(path.clone(), false, w, cx)
            }));
        }
        let name = Key::from(unit);
        links = links.child(
            action("unit-journal", "Logs", v.logs).on_activate(cx.listener(move |s, _, _, cx| {
                s.tools.services.logs = !s.tools.services.logs;
                s.inspect_service(name.clone(), false, cx)
            })),
        );
        body = body.child(links);
        if v.logs {
            let text = details.logs.clone();
            body = body.child(
                row()
                    .child(section("Recent log"))
                    .child(div().flex_1())
                    .child(glyph("copy-journal", "copy", "Copy logs").on_activate(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        },
                    )),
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
                            || v.find(unit.manager, name).is_none()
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

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Bookmark {
    selected: Option<Key>,
    filter: Filter,
    sort: Field,
    reverse: bool,
    logs: bool,
    trail: Vec<(Key, Filter, String)>,
}
impl ServicesView {
    pub(super) fn at_service(&self, manager: Manager, name: &str, query: &str) -> bool {
        self.pending.is_none()
            && self.trail.is_empty()
            && self
                .selected
                .as_ref()
                .is_none_or(|u| u.manager == manager && u.name == name)
            && query == format!("scope:{} {}", manager.name().to_ascii_lowercase(), name)
    }
    pub(super) fn bookmark(&mut self) -> Bookmark {
        let saved = self.saved();
        self.trail.clear();
        saved
    }
    pub(super) fn saved(&self) -> Bookmark {
        Bookmark {
            selected: self.selected.clone(),
            filter: self.filter,
            sort: self.sort,
            reverse: self.reverse,
            logs: self.logs,
            trail: self.trail.clone(),
        }
    }
}
impl Browser {
    pub(super) fn restore_services(
        &mut self,
        saved: Bookmark,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_unit();
        self.set_tool_input(Services, text, w, cx);
        let v = &mut self.tools.services;
        v.filter = saved.filter;
        v.sort = saved.sort;
        v.reverse = saved.reverse;
        v.trail = saved.trail;
        v.logs = saved.logs;
        if let Some(key) = saved.selected
            && (v.working || v.find(key.manager, &key.name).is_some())
        {
            self.inspect_service(key, false, cx)
        }
        self.units_project(false);
    }
}

pub(super) struct Prepared {
    units: Vec<Unit>,
    levels: Vec<String>,
}
impl Prepared {
    pub(super) fn load() -> Option<Self> {
        let mut units = Vec::new();
        let mut levels = Vec::new();
        for manager in Manager::detect() {
            let names: &[&str] = match manager {
                Manager::System | Manager::User => &["systemctl"],
                Manager::Runit => &["sv"],
                Manager::OpenRc => &["rc-service", "rc-update", "rc-status"],
            };
            if !names.iter().all(|n| warm::host_program(n)) {
                continue;
            }
            if let Ok((entries, runlevels)) = units::list(manager, units::Inventory::Prepare) {
                units.extend(entries);
                if manager == Manager::OpenRc {
                    levels = runlevels;
                }
            }
        }
        units.sort_unstable_by(|a, b| (a.manager, &a.name).cmp(&(b.manager, &b.name)));
        (!units.is_empty()).then_some(Self { units, levels })
    }
}
impl ServicesView {
    pub(super) fn visible_rows(&self) -> usize {
        self.visible.len()
    }
    pub(super) fn park(&mut self) -> Option<Prepared> {
        (!self.entries.is_empty()).then(|| Prepared {
            units: std::mem::take(&mut self.entries),
            levels: std::mem::take(&mut self.levels),
        })
    }
}
impl Browser {
    pub(super) fn seed_services(&mut self) {
        let Some(prepared) = self.tools.warm.units.take() else {
            return;
        };
        let v = &mut self.tools.services;
        v.entries = prepared.units;
        v.levels = prepared.levels;
        self.units_project(false);
    }
}
