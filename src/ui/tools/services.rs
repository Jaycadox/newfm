use super::*;
use crate::units::{self, Action, Manager, Unit};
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
    visible: Vec<usize>,
    filter: Filter,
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
                match result {
                    Ok(entries) => {
                        v.entries = entries;
                        v.error.clear();
                    }
                    Err(e) => v.error = format!("{e:#}"),
                }
                let selected = v.selected.clone();
                s.units_project(false);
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
        if reset {
            self.reset_tool_position(Services)
        }
    }
    pub(super) fn units_filter(&mut self, cx: &mut Context<Self>) {
        self.units_project(true);
        self.close_unit();
        cx.notify()
    }
    fn close_unit(&mut self) {
        let v = &mut self.tools.services;
        v.detail = None;
        v.inspect = Arc::new(());
        v.selected = None;
        v.pending = None;
        v.logs = false;
        v.status.clear()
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
    fn unit_action(&mut self, a: Action, cx: &mut Context<Self>) {
        let v = &mut self.tools.services;
        let Some(u) = v.selected_unit().cloned() else {
            return;
        };
        let m = v.manager;
        let ticket = Arc::downgrade(&v.inspect);
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { units::plan(m, &u, a) })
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
    pub(super) fn clear_unit_review(&mut self, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.services;
        if v.pending.take().is_some() {
            cx.notify();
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
                    "down" => p.selected + 1,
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
                action(("service-source", m as usize), m.name(), v.manager == m).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if m == s.tools.services.manager {
                            return;
                        }
                        s.close_unit();
                        let v = &mut s.tools.services;
                        v.manager = m;
                        v.entries.clear();
                        v.visible.clear();
                        s.reset_tool_position(Services);
                        s.units_refresh(false, cx)
                    }),
                ),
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
        if let Some((a, plan)) = &v.pending {
            let name = v.selected.as_deref().unwrap_or_default();
            let target = if *a == Action::DaemonReload {
                v.manager.name()
            } else {
                name
            };
            root = root.child(command_review(
                plan,
                format!("{} · {target}", a.name()),
                |s, cx| {
                    s.tools.services.pending = None;
                    cx.notify()
                },
                |s, w, cx| {
                    if let Some((_, plan)) = s.tools.services.pending.take() {
                        s.tools.services.status = "Running in terminal…".into();
                        s.run_reviewed(Services, plan, w, cx)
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
        if left >= 340. {
            list = list.child(
                row()
                    .w_full()
                    .h(dp(26.))
                    .px_2()
                    .gap_1()
                    .bg(rgb(palette().bar))
                    .child(small("Service").flex_1())
                    .child(small("State").w(dp(77.)))
                    .when(left >= 420., |d| d.child(small("Startup").w(dp(86.))))
                    .when(left >= 680., |d| {
                        d.child(small("Description").w(dp(left * 0.34)))
                    }),
            )
        }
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
    fn unit_row(&self, i: usize, width: f32, cx: &Context<Self>) -> AnyElement {
        let v = &self.tools.services;
        let Some(unit) = v.visible.get(i).and_then(|&i| v.entries.get(i)) else {
            return div().into_any_element();
        };
        let name = unit.name.clone();
        let selected = v.selected.as_ref() == Some(&name);
        let tone = status_tone(unit.active(), unit.failed());
        row()
            .id(("unit", i))
            .h(dp(27.))
            .w(dp(width))
            .px_2()
            .gap_1()
            .cursor_pointer()
            .when(selected, |d| d.bg(self.tint()))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))))
            .child(div().size(dp(6.)).rounded_full().bg(rgb(tone)))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(name.trim_end_matches(".service").to_string()),
            )
            .child(
                small(unit.state.clone())
                    .w(dp(77.))
                    .truncate()
                    .text_color(rgb(tone)),
            )
            .when(width >= 420., |d| {
                d.child(small(unit.startup.clone()).w(dp(86.)).truncate())
            })
            .when(width >= 680., |d| {
                d.child(
                    small(unit.description.clone())
                        .w(dp(width * 0.34))
                        .truncate(),
                )
            })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.tools.pages.get_mut(&Services).unwrap().selected = i;
                s.inspect_service(name.clone(), true, cx)
            }))
            .into_any_element()
    }
}

impl Browser {
    fn unit_details(&self, unit: &Unit, cx: &Context<Self>) -> Div {
        let v = &self.tools.services;
        let mut view = col().min_h_0().min_w_0().overflow_hidden().child(
            bar()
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
        if !unit.description.is_empty() {
            body = body.child(small(unit.description.clone()))
        }
        body = body
            .child(info_pair("Status", format!("{}  {}", unit.state, unit.sub)))
            .child(info_pair("Startup", unit.startup.clone()));
        let mut actions = row().flex_wrap().gap_1().flex_shrink_0();
        for a in units::actions(v.manager, unit) {
            let name =
                if v.manager == Manager::OpenRc && matches!(a, Action::Enable | Action::Disable) {
                    format!("{} · default", a.name())
                } else {
                    a.name().to_owned()
                };
            actions = actions.child(
                pill(("service-action", a as usize), name, cx, move |s, _, cx| {
                    s.unit_action(a, cx)
                })
                .when(matches!(a, Action::Stop | Action::Mask), |d| {
                    d.text_color(rgb(0xef7b79))
                }),
            )
        }
        body = body.child(actions);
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
            for (i, (label, value)) in details.props.iter().enumerate() {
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
