use super::controls::Axis;
use super::*;
fn columns(width: f32, graphics: (bool, bool), sort: Order) -> Vec<(Order, f32)> {
    use Order::*;
    let all = [
        (Unit, 161., 4),
        (Pid, 68., 2),
        (User, 94., 7),
        (Cpu, 70., 0),
        (Memory, 94., 1),
        (Gpu, 66., 3),
        (Power, 89., 3),
        (Vram, 86., 5),
        (Read, 85., 6),
        (Write, 85., 8),
        (Threads, 76., 10),
        (Nice, 59., 11),
        (State, 92., 9),
    ];
    let mut slots = all
        .into_iter()
        .filter(|(o, _, _)| match o {
            Gpu => graphics.0,
            Vram => graphics.1,
            _ => true,
        })
        .collect::<Vec<_>>();
    let mut space = width - 3. - slots.iter().map(|v| v.1).sum::<f32>();
    while space < 164. && slots.len() > 1 {
        let i = slots
            .iter()
            .enumerate()
            .max_by_key(|(_, t)| if t.0 == sort { 0 } else { t.2 + 1 })
            .unwrap()
            .0;
        space += slots.remove(i).1;
    }
    std::iter::once((Name, space.max(52.)))
        .chain(slots.into_iter().map(|(o, w, _)| (o, w)))
        .collect()
}
fn chart_space(width: f32, height: f32, inspecting: bool) -> (f32, bool) {
    let room = width - if inspecting { 298. } else { 0. };
    (room, room >= 470. && height >= 176.)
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
    pub(super) fn click_process(
        &mut self,
        id: Identity,
        group: Option<&Group>,
        toggle: bool,
        cx: &mut Context<Self>,
    ) {
        let v = &self.tools.tasks;
        if let Some(i) = v.rows.iter().position(|r| {
            r.group.as_ref() == group
                && (group.is_some() || (id.pid == r.pid && v.sample.processes[&r.pid].id == id))
        }) {
            self.point_process(i, toggle, cx)
        }
    }
    pub(super) fn point_process(&mut self, i: usize, toggle: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        let Some(row) = v.rows.get(i).filter(|r| r.pid != 0) else {
            return;
        };
        let id = v.sample.processes[&row.pid].id;
        let group = row.group.clone();
        self.tools.pages.get_mut(&Tasks).unwrap().selected = i;
        if toggle && row.branch {
            v.branches.toggle(row, &v.sample);
            v.filter(&self.tools.pages[&Tasks].text, self.settings.task_groups());
        }
        if group.is_some() {
            v.selected = None;
            v.group_cursor = group;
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
            self.tools.pages[&Tasks].body.set_offset(Default::default());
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
    pub(super) fn task_processes(&self, width: f32, height: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let visible = v
            .selected
            .and_then(|id| v.sample.processes.get(&id.pid).filter(|p| p.id == id));
        // Reserve room for the process names first. Keep charts anchored
        // to the outside edge as the user opens and closes the inspector.
        let (chart_room, charts) = chart_space(width, height, visible.is_some());
        let charts = charts && !self.settings.task_graphs_hidden;
        let chart_width = Axis::Graph.size(self, chart_room);
        let room = width - if charts { chart_width + 6. } else { 0. };
        let inspector = Axis::Inspector.size(self, room);
        let drawer = room < 570.;
        let avail = if visible.is_some() && !drawer {
            room - inspector - 6.
        } else {
            room
        };
        let mut content = row()
            .relative()
            .items_stretch()
            .min_h_0()
            .flex_1()
            .child(self.process_table(avail, cx).flex_1().overflow_hidden());
        if let Some(p) = visible {
            let size = inspector.min(room);
            let aside = self
                .process_inspector(p, size, height, cx)
                .w(dp(size))
                .flex_shrink_0()
                .bg(rgb(palette().side))
                .overflow_hidden();
            if drawer {
                content = content.child(
                    aside
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .occlude()
                        .border_l_1()
                        .border_color(rgb(palette().line)),
                );
            } else {
                content = content
                    .child(self.task_handle(Axis::Inspector, room, cx))
                    .child(aside);
            }
        }
        if charts {
            content = content
                .child(self.task_handle(Axis::Graph, chart_room, cx))
                .child(
                    self.task_overview(chart_width, height, cx)
                        .w(dp(chart_width))
                        .flex_shrink_0(),
                );
        }
        content
    }
    fn process_table(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let snap = &v.sample;
        let cols = columns(width, v.gpu_columns, v.sort);
        let has_service = cols.iter().any(|&(o, _)| o == Order::Unit);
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
                    .when(!matches!(key, Order::Name | Order::Unit), |d| {
                        d.justify_end()
                    })
                    .when(sorted, |d| {
                        d.child(icon(
                            if v.reverse { "arrow-down" } else { "arrow-up" },
                            11.,
                            self.accent(),
                        ))
                    })
                    .when(key==Order::Power, |d|d.tooltip(|w,cx|
                        gpui::component::tooltip::Tooltip::new("Estimated active CPU and GPU power. Relative activity when watts are unavailable.").build(w,cx)))
                    .child(small(key.name()).when(sorted, |d| d.text_color(rgb(palette().text))))
                    .when(key == Order::Name && w > 159., |d| {
                        let counts = if !self.tools.pages[&Tasks].text.is_empty() {
                            format!("{} of {}", v.matches, snap.processes.len())
                        } else if w > 247. {
                            format!(
                                "{} processes · {} threads",
                                snap.processes.len(),
                                snap.tasks
                            )
                        } else {
                            format!("{} processes", snap.processes.len())
                        };
                        d.child(div().flex_1()).child(small(counts))
                    })
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let v = &mut s.tools.tasks;
                        v.reverse = if v.sort == key {
                            !v.reverse
                        } else {
                            !matches!(
                                key,
                                Order::Pid | Order::Name | Order::State | Order::User | Order::Unit
                            )
                        };
                        v.sort = key;
                        v.filter(&s.tools.pages[&Tasks].text, s.settings.task_groups());
                        s.reset_tool_position(Tasks);
                        cx.notify()
                    })),
            );
        }
        let mut root = col().child(head);
        if v.rows.is_empty() {
            root = root.child(empty_note("No matching processes"))
        }
        root =
            root.child(
                self.tool_list(Tasks, v.rows.len(), cx, move |s, i, _, cx| {
                    let v = &s.tools.tasks;
                    let Some(r) = v.rows.get(i) else {
                        return div().into_any_element();
                    };
                    let snap = &v.sample;
                    if r.pid == 0 {
                        return row()
                            .h(dp(26.))
                            .w(dp(width))
                            .pl(dp(8. + (r.indent as f32 * 11.).min(width * 0.3)))
                            .child(small(v.hover.missing.get(&i).cloned().unwrap_or_default()))
                            .into_any_element();
                    }
                    let p = &snap.processes[&r.pid];
                    let id = p.id;
                    let group = r.group.clone();
                    let grouped = group.is_some();
                    let unit_group = matches!(group, Some(Group::Unit(_)));
                    let kernel_group = group == Some(Group::Kernel);
                    let selected = if grouped {
                        v.group_cursor == group
                    } else {
                        v.selected == Some(id)
                    };
                    let mut d = row()
                        .id((
                            match group {
                                Some(Group::Kernel) => "process-kernel",
                                Some(Group::Services) => "process-services",
                                Some(Group::Unit(_)) => "process-unit-group",
                                Some(Group::App(_)) => "process-app",
                                None => "process-row",
                            },
                            id.pid as usize,
                        ))
                        .h(dp(26.))
                        .w(dp(width))
                        .overflow_hidden()
                        .cursor_pointer()
                        .when(selected, |d| d.bg(s.tint()))
                        .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))));
                    if matches!(group, Some(Group::App(_)))
                        && let Some(info) = p.windows()
                    {
                        let prefix = info.prefix.clone();
                        let engine = if info.proton { "Proton" } else { "Wine" };
                        d = d.tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(format!(
                                "{engine} · {}",
                                prefix.display()
                            ))
                            .build(w, cx)
                        });
                    }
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
                                    let target = group.clone();
                                    name = name.child(
                                        row()
                                            .id(("task-fold", id.pid as usize))
                                            .w(dp(17.))
                                            .h(dp(22.))
                                            .justify_center()
                                            .rounded_sm()
                                            .hover(|d| d.bg(rgb(palette().line)))
                                            .on_activate(cx.listener(move |s, _, _, cx| {
                                                cx.stop_propagation();
                                                s.click_process(id, target.as_ref(), true, cx)
                                            }))
                                            .child(icon(
                                                if v.branches.open(r, snap) {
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
                                let color = status_tone(p.state == 'R', p.state == 'Z');
                                let label = r.label(p).to_owned();
                                let symbol = if kernel_group {
                                    icon("linux", 17., palette().text).into_any_element()
                                } else if group == Some(Group::Services) {
                                    icon("settings", 16., palette().text).into_any_element()
                                } else if unit_group {
                                    icon("layers", 16., s.accent()).into_any_element()
                                } else if let Some(key) = p.icon(snap) {
                                    application_icon(Some(key), "application", 0x87b9ec, 16.)
                                } else if p.kernel {
                                    icon("chip", 14., color).into_any_element()
                                } else {
                                    icon("terminal", 14., color).into_any_element()
                                };
                                name.pr_1()
                                    .overflow_hidden()
                                    .child(symbol)
                                    .child(div().min_w_0().truncate().child(label))
                                    .when(!has_service && (!grouped || unit_group), |d| {
                                        d.when_some(p.service.as_ref(), |d, service| {
                                            d.child(div().flex_1()).child(s.service_link(
                                                id,
                                                service,
                                                unit_group,
                                                if w > 256. { 113. } else { 24. },
                                                cx,
                                            ))
                                        })
                                    })
                                    .when(grouped, |d| d.child(small(format!("({})", r.count))))
                            }
                            Unit => row()
                                .w(dp(w))
                                .h_full()
                                .flex_shrink_0()
                                .overflow_hidden()
                                .when(!grouped || unit_group, |d| {
                                    d.when_some(p.service.as_ref(), |d, service| {
                                        d.child(s.service_link(id, service, unit_group, w, cx))
                                    })
                                }),
                            Cpu => heat(w, r.cpu / 100., 0x519ee4, format!("{:.1}%", r.cpu)),
                            Power => heat(
                                w,
                                r.energy.watts.map_or(r.energy.activity / 100., |w| w / 15.),
                                0xf4b351,
                                r.energy.display(),
                            ),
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
                                // RSS cannot account for kernel allocations.
                                if p.kernel {
                                    "—".into()
                                } else {
                                    bytes(r.memory)
                                },
                            ),
                            Read | Write => {
                                let n = if key == Read { r.read } else { r.write };
                                heat(
                                    w,
                                    if n > 0 { (n as f32).log2() / 30. } else { 0. },
                                    0x4ccfa2,
                                    if p.io.is_some() || (grouped && !kernel_group) {
                                        speed(n)
                                    } else {
                                        "—".into()
                                    },
                                )
                            }
                            _ => {
                                let text = match key {
                                    Pid if grouped => "".into(),
                                    Pid => r.pid.to_string(),
                                    User if group == Some(Group::Services) || unit_group => {
                                        String::new()
                                    }
                                    User => snap.user(p.uid),
                                    State if grouped => String::new(),
                                    State => p.state_name().into(),
                                    Threads => r.threads.to_string(),
                                    Nice if !grouped => p.nice.to_string(),
                                    _ => String::new(),
                                };
                                row()
                                    .w(dp(w))
                                    .justify_end()
                                    .pr_2()
                                    .flex_shrink_0()
                                    .child(small(text).min_w_0().truncate())
                            }
                        })
                    }
                    let menu = group.clone();
                    d.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            s.process_menu(e.position, id, menu.as_ref(), w, cx);
                        }),
                    )
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        s.click_process(id, group.as_ref(), grouped, cx)
                    }))
                    .into_any_element()
                })
                .id("process-table")
                .on_hover(cx.listener(|s, inside: &bool, w, cx| {
                    if s.task_pointer(w, *inside) {
                        cx.notify()
                    }
                })),
            );
        root
    }

    // An overlay can take GPUI hover even though the pointer is still
    // physically above the table. Hand the hold back before the menu's
    // ticket is dropped, including on Escape between two samples.
    pub(in crate::ui::tools) fn task_pointer(&mut self, w: &Window, entered: bool) -> bool {
        let Some(p) = self.tools.pages.get_mut(&Tasks) else {
            return false;
        };
        let v = &mut self.tools.tasks;
        if v.page != View::Processes || v.files.is_some() || v.drill.is_some() {
            return false;
        }
        let bounds = p.scroll.0.borrow().base_handle.bounds();
        v.hover.inside = entered || w.is_window_hovered() && bounds.contains(&w.mouse_position());
        if v.hover.active() || !v.hover.pending {
            return false;
        }
        v.filter(&p.text, self.settings.task_groups());
        if let Some(i) = v.cursor() {
            p.selected = i;
        }
        true
    }

    fn service_link(
        &self,
        id: Identity,
        service: &monitor::Service,
        scope: bool,
        w: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let unit = service.clone();
        let menu = unit.clone();
        let hint = format!("{} · {} · Open in Services", unit.manager.name(), unit.name);
        let accent = self.accent();
        row()
            .h(dp(23.))
            .w(dp(w))
            .px_1()
            .rounded(dp(4.))
            .gap_1()
            .flex_shrink_0()
            .id(("process-unit", id.pid as usize))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.process_service_menu(e.position, menu.clone(), vec![], w, cx);
                }),
            )
            .cursor_pointer()
            .hover(|d| d.bg(rgb(accent).opacity(0.12)))
            .child(icon("server", 14., accent))
            .when(w > 28., |d| {
                d.child(
                    small(
                        if scope {
                            service.manager.name()
                        } else {
                            service.label()
                        }
                        .to_string(),
                    )
                    .min_w_0()
                    .text_color(rgb(accent)),
                )
            })
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx))
            .on_activate(cx.listener(move |s, _, w, cx| {
                cx.stop_propagation();
                if s.tools
                    .tasks
                    .sample
                    .processes
                    .get(&id.pid)
                    .is_some_and(|p| p.id == id && p.service.as_ref() == Some(&unit))
                {
                    s.open_service(unit.manager, unit.name.to_string(), w, cx)
                }
            }))
    }
}

#[::core::prelude::v1::test]
fn column_layout_keeps_the_order_visible_and_fits_the_pane() {
    for w in (176..1600).step_by(9) {
        for g in [(true, true), (false, false), (false, true), (true, false)] {
            let fields = columns(w as f32, g, Order::Memory);
            assert!(fields.iter().any(|e| e.0 == Order::Memory));
            assert_eq!(fields[0].0, Order::Name);
            assert!(fields.iter().map(|v| v.1).sum::<f32>() <= w as f32);
            assert!(g.0 || !fields.iter().any(|e| e.0 == Order::Gpu));
            assert!(g.1 || !fields.iter().any(|e| e.0 == Order::Vram));
        }
    }
}
