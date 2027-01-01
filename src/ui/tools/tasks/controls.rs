use super::*;
const BAR: f32 = 36.;
const MIN_GRAPH: f32 = 25.;
const MIN_INSPECTOR: f32 = 292.;

#[derive(Clone, Copy)]
pub(super) enum Axis {
    Graph,
    Inspector,
}
#[derive(Clone, Copy)]
pub(super) struct Resize {
    axis: Axis,
    window: WindowId,
    start: Point<Pixels>,
    value: f32,
    limit: f32,
}
impl Axis {
    fn min(self) -> f32 {
        match self {
            Self::Graph => MIN_GRAPH,
            Self::Inspector => MIN_INSPECTOR,
        }
    }
    pub(super) fn limit(self, total: f32) -> f32 {
        match self {
            Self::Graph => (total - 142.).clamp(MIN_GRAPH, 800.),
            Self::Inspector => (total - 257.).clamp(MIN_INSPECTOR, 960.),
        }
    }
    fn value(self, s: &Browser) -> u16 {
        match self {
            Self::Graph => s.settings.task_graph_height,
            Self::Inspector => s.settings.task_inspector_width,
        }
    }
    fn set(self, s: &mut Browser, value: u16) {
        match self {
            Self::Graph => s.settings.task_graph_height = value,
            Self::Inspector => s.settings.task_inspector_width = value,
        }
    }
    pub(super) fn size(self, s: &Browser, room: f32) -> f32 {
        (self.value(s) as f32).clamp(self.min(), self.limit(room))
    }
}
impl Browser {
    pub(super) fn task_handle(&self, axis: Axis, room: f32, cx: &Context<Self>) -> Stateful<Div> {
        let graph = matches!(axis, Axis::Graph);
        let (id, style, hint) = if graph {
            (
                "graph-height",
                CursorStyle::ResizeUpDown,
                "Resize charts · Double-click to reset",
            )
        } else {
            (
                "task-width",
                CursorStyle::ResizeLeftRight,
                "Resize details · Double-click to reset",
            )
        };
        div()
            .id(id)
            .relative()
            .flex_shrink_0()
            .cursor(style)
            .when(graph, |r| r.w_full().h(dp(6.)))
            .when(!graph, |r| r.w(dp(6.)).h_full())
            .hover(|d| d.bg(self.tint()))
            .child(
                div()
                    .absolute()
                    .bg(rgb(palette().line))
                    .when(graph, |d| d.top(dp(3.)).h(px(1.)).w_full())
                    .when(!graph, |d| d.left(dp(3.)).w(px(1.)).h_full()),
            )
            .when(graph, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(dp(2.))
                        .left(relative(0.48))
                        .w(relative(0.04))
                        .h(dp(3.))
                        .rounded_full()
                        .bg(rgb(palette().soft).opacity(0.66)),
                )
            })
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint).build(w, cx))
            .capture_any_mouse_up(cx.listener(|s, e: &MouseUpEvent, w, cx| {
                if e.button == MouseButton::Left {
                    s.size_tasks(e.position, false, w, cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, e: &MouseUpEvent, w, cx| {
                    s.size_tasks(e.position, false, w, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    if e.click_count == 2 {
                        s.tools.tasks.resizing = None;
                        axis.set(
                            s,
                            if graph {
                                setting_defaults().task_graph_height
                            } else {
                                setting_defaults().task_inspector_width
                            },
                        );
                        s.persist(cx)
                    } else {
                        s.tools.tasks.resizing = Some(Resize {
                            axis,
                            window: w.window_handle().window_id(),
                            start: e.position,
                            value: axis.size(s, room),
                            limit: axis.limit(room),
                        });
                    }
                }),
            )
    }
    pub(in crate::ui) fn size_tasks(
        &mut self,
        at: Point<Pixels>,
        held: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(resize) = self.tools.tasks.resizing else {
            return false;
        };
        if resize.window != w.window_handle().window_id() {
            return false;
        }
        let axis = resize.axis;
        let delta = match axis {
            Axis::Graph => at.y - resize.start.y,
            Axis::Inspector => resize.start.x - at.x,
        };
        let value = (resize.value + f32::from(delta) / units(1.))
            .round()
            .clamp(axis.min(), resize.limit) as u16;
        if held && value != axis.value(self) {
            axis.set(self, value);
            cx.notify()
        }
        if !held {
            self.tools.tasks.resizing = None;
            self.persist(cx)
        }
        true
    }
    fn task_buttons(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let fixed = v.files.is_some() || v.page == View::Startup;
        let mut d = row().gap_1().min_w_0().flex_1();
        if v.connections_from.is_some() {
            d = d.child(
                glyph("socket-return", "arrow-left", "Back to process    Esc")
                    .on_activate(cx.listener(|s, _, w, cx| s.connections_back(w, cx))),
            )
        }
        d = d.child(panel_input(&self.tools.pages[&Tasks].input));
        if v.page == View::Processes && v.files.is_none() && v.drill.is_none() {
            let mut modes = row().flex_shrink_0().rounded(dp(5.)).bg(rgb(palette().bar));
            for (m, symbol, title) in [
                (Grouping::Flat, "list", "All processes"),
                (Grouping::Apps, "layers", "Group by application"),
                (Grouping::Tree, "source-branch", "Process tree"),
            ] {
                modes = modes.child(
                    glyph(("process-mode", m as usize), symbol, title)
                        .when(m == v.group, |d| d.bg(self.tint()))
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            if s.tools.tasks.group != m {
                                s.tools.tasks.group = m;
                                s.task_filter(cx)
                            }
                        })),
                );
            }
            d = d.child(modes).child(
                glyph(
                    "task-graphs",
                    "pulse",
                    if self.settings.task_graphs_hidden {
                        "Show graphs"
                    } else {
                        "Hide graphs"
                    },
                )
                .on_activate(cx.listener(|s, _, _, cx| {
                    s.settings.task_graphs_hidden = !s.settings.task_graphs_hidden;
                    s.persist(cx)
                })),
            );
        }
        if v.page == View::Performance {
            d = d
                .child(
                    glyph(
                        "core-grid",
                        "grid-2x2",
                        if v.core_grid {
                            "Hide logical CPUs"
                        } else {
                            "Show logical CPUs"
                        },
                    )
                    .when(v.core_grid, |d| d.bg(self.tint()))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        s.tools.tasks.core_grid = !s.tools.tasks.core_grid;
                        cx.notify()
                    })),
                )
                .child(
                    glyph(
                        "spec-list",
                        "panel-right",
                        if v.specs {
                            "Close system details"
                        } else {
                            "System details"
                        },
                    )
                    .when(v.specs, |d| d.bg(self.tint()))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        let v = &mut s.tools.tasks;
                        v.specs = !v.specs;
                        v.metric = None;
                        v.facts.set_offset(Default::default());
                        cx.notify()
                    })),
                );
        }
        if !fixed {
            if width >= 413. {
                let min = if v.page == View::Network { 2000 } else { 500 };
                d = d.child(
                    action(
                        "task-interval",
                        format!("{:.1} s", v.interval.max(min) as f32 / 1000.),
                        false,
                    )
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Change sample interval")
                            .build(w, cx)
                    })
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let v = &mut s.tools.tasks;
                        v.interval = match v.interval.max(min) {
                            500 => 1000,
                            1000 => 2000,
                            2000 => 5000,
                            _ => min,
                        };
                        v.request();
                        cx.notify()
                    })),
                );
            }
            d = d.child(
                glyph(
                    "task-pause",
                    if v.pause { "play" } else { "pause" },
                    if v.pause {
                        "Resume sampling"
                    } else {
                        "Pause sampling"
                    },
                )
                .when(v.pause, |d| d.bg(rgb(0xe2a251).opacity(0.22)))
                .on_activate(cx.listener(|s, _, _, cx| {
                    let v = &mut s.tools.tasks;
                    v.pause = !v.pause;
                    if !v.pause {
                        v.request()
                    }
                    cx.notify()
                })),
            );
        }
        d = d.child(
            glyph("task-refresh", "refresh-cw", "Sample now    F5").on_activate(cx.listener(
                |s, _, _, cx| {
                    s.tools.tasks.request();
                    cx.notify()
                },
            )),
        );
        if width >= 472. {
            d = d.child(
                glyph("see-services", "server", "Service manager")
                    .on_activate(cx.listener(|s, _, w, cx| s.run(ServiceManager, w, cx))),
            )
        }
        d
    }
    pub(super) fn task_controls(&self, width: f32, cx: &Context<Self>) -> (Div, f32) {
        let v = &self.tools.tasks;
        let mut tabs = row().items_end().gap_1().h_full().pb_0().flex_shrink_0();
        for &page in View::ALL {
            let icon = match page {
                View::Processes => "layers",
                View::Performance => "pulse",
                View::Network => "folder-network",
                View::Startup => "rocket-launch",
            };
            let name = if width < 339. { "" } else { page.name() };
            tabs = tabs.child(
                view_tab(
                    ("task-page", page as usize),
                    name,
                    if width < 339. || width > 926. {
                        icon
                    } else {
                        ""
                    },
                    page == v.page,
                )
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(page.name()).build(w, cx)
                })
                .on_activate(cx.listener(move |s, _, w, cx| {
                    if page != s.tools.tasks.page
                        || s.tools.tasks.files.is_some()
                        || s.tools.tasks.drill.is_some()
                    {
                        s.task_page(page, w, cx)
                    }
                })),
            );
        }
        let line = || bar().py_0().h(dp(BAR));
        let mut top = line().child(tabs);
        let mut used = BAR;
        let mut root = col().flex_shrink_0();
        if width >= 790. {
            top = top.child(self.task_buttons(width - 365., cx));
        } else {
            root = root.child(top);
            top = line().child(self.task_buttons(width, cx));
            used += BAR;
        }
        (root.child(top), used)
    }
}
