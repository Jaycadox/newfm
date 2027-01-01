//! Live process details. Actions and graphs follow the kernel start time as
//! well as the PID, including while the table is re-sorting itself.
use super::*;

impl Browser {
    pub(super) fn process_inspector(
        &self,
        p: &monitor::Process,
        width: f32,
        height: f32,
        cx: &Context<Self>,
    ) -> Div {
        let v = &self.tools.tasks;
        let snap = &v.sample;
        let id = p.id;
        let detail = v.detail.as_ref().filter(|d| d.id == id);
        let icon_key = p.icon(snap);
        let title = if p.family.as_ref().is_some_and(|f| f.primary != p.id) {
            p.name.clone()
        } else {
            p.title(snap).to_string()
        };
        let own = p.ours();
        let accessible = own || id.pid == std::process::id();
        let sub = format!("{}  ·  {}", snap.user(p.uid), p.state_name());
        let header = bar()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.process_menu(e.position, id, None, w, cx);
                }),
            )
            .h(dp(54.))
            .gap_2()
            .child(application_icon(
                icon_key,
                if p.mem == 0 { "chip" } else { "terminal" },
                self.accent(),
                27.,
            ))
            .child(
                col()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(small(sub)),
            )
            .child(
                action("process-copy-pid", id.pid.to_string(), false)
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Copy process ID").build(w, cx)
                    })
                    .on_activate(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(id.pid.to_string()))
                    }),
            )
            .child(
                glyph("process-close", "x", "Close details    Esc").on_activate(cx.listener(
                    |s, _, _, cx| {
                        let v = &mut s.tools.tasks;
                        v.selected = None;
                        v.detail = None;
                        v.review = None;
                        cx.notify()
                    },
                )),
            );
        let mut root = col().child(header);
        if own {
            let mut controls = bar().gap_1().py_1();
            for a in p.controls() {
                let destructive = matches!(a, Control::End | Control::Kill);
                let stamp = v.review.as_ref().and_then(|r| match &r.value {
                    Review::Signal(ids, _, chosen) if *chosen == a && ids.as_ref() == [id] => {
                        Some(r.stamp)
                    }
                    _ => None,
                });
                let warning = if destructive {
                    " · Unsaved work can be lost"
                } else {
                    ""
                };
                let hint = format!("{} · {} ({}){}", a.title(), p.name, id.pid, warning);
                controls = controls.child(
                    confirm::button(
                        ("task-signal", a as usize),
                        a.title(),
                        hint,
                        destructive,
                        false,
                        stamp,
                        cx,
                        move |s, t, cx| {
                            if s.tools.tasks.selected != Some(id) {
                                return;
                            }
                            if let Some(t) = t {
                                s.task_confirm(t, cx)
                            } else {
                                s.signal_review(id, a, cx)
                            }
                        },
                    )
                    .flex_1()
                    .when(stamp.is_none() && a == Control::End, |d| {
                        d.bg(rgb(0xdf524c).opacity(0.14))
                    }),
                );
            }
            root = root.child(controls);
        }
        let mut body = col();
        if let Some(ref service) = p.service {
            let unit = service.clone();
            let menu = unit.clone();
            body = body.child(
                bar()
                    .h(dp(35.))
                    .cursor_pointer()
                    .gap_2()
                    .id("task-service")
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            s.process_service_menu(e.position, menu.clone(), vec![], w, cx);
                        }),
                    )
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(icon("server", 16., self.accent()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(self.accent()))
                            .child(unit.name.to_string()),
                    )
                    .child(small(unit.manager.name()))
                    .child(icon("chevron-right", 14., palette().soft))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Open in Service manager")
                            .build(w, cx)
                    })
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        s.open_service(unit.manager, unit.name.to_string(), w, cx)
                    })),
            )
        }
        let link = |key, symbol, title: String| {
            row()
                .id(key)
                .flex_1()
                .min_w_0()
                .h(dp(26.))
                .rounded(dp(4.))
                .cursor_pointer()
                .gap_1()
                .justify_center()
                .hover(|d| d.bg(rgb(palette().hover)))
                .when(width >= 314., |d| d.child(icon(symbol, 14., self.accent())))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(text_dp(12.))
                        .child(title),
                )
        };
        let mut links = bar().px_1().h(dp(34.)).gap_0().child(
            link(
                "process-threads",
                "layers",
                format!("Threads · {}", p.threads),
            )
            .on_activate(cx.listener(move |s, _, w, cx| s.task_threads(id, w, cx))),
        );
        if accessible {
            links = links
                .child(
                    link("process-open-files", "files", "Open files".into()).on_activate(
                        cx.listener(move |s, _, w, cx| {
                            s.inspect_files(monitor::open_files::Scope::Process(id), w, cx)
                        }),
                    ),
                )
                .child(
                    link("process-sockets", "link", "Connections".into()).on_activate(
                        cx.listener(move |s, _, w, cx| s.process_connections(id, w, cx)),
                    ),
                );
        }
        let room =
            height - 386. - if own { 34. } else { 0. } - if p.service.is_some() { 35. } else { 0. };
        let e = p.energy;
        let hint = if e.watts.is_some() {
            format!(
                "{} · Estimated from active time. Idle power is excluded. {:.2} mWh in {} of samples.",
                e.source(),
                e.mwh,
                monitor::elapsed(e.seconds as u64)
            )
        } else {
            "Relative impact from CPU time and available GPU activity. No power meter is available for this process.".into()
        };
        let mut energy = row()
            .id("process-energy")
            .gap_1()
            .h(dp(27.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(palette().line))
            .mx_2()
            .child(small(if e.watts.is_some() {
                "Est. energy"
            } else {
                "Energy impact"
            }))
            .child(
                div()
                    .text_size(text_dp(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if palette().light { 0x93510b } else { 0xffbc67 }))
                    .child(if e.seconds > 0. {
                        if e.mwh > 1000. {
                            format!("{:.2} Wh", e.mwh / 1000.)
                        } else {
                            format!("{:.2} mWh", e.mwh)
                        }
                    } else {
                        e.rating().into()
                    }),
            )
            .child(div().flex_1())
            .tooltip(move |w, cx| {
                gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
            });
        if let Some((w, total)) = e.watts.zip(snap.battery.discharge).filter(|(w, d)| w <= d) {
            energy = energy.child(small(format!("~{:.1}% of drain", 100. * w / total)));
        } else if e.seconds > 0. {
            energy = energy.child(small(monitor::elapsed(e.seconds as u64)));
        }
        body = body
            .child(links)
            .child(
                v.activity
                    .graphs(width, room, id)
                    .px_2()
                    .py_1()
                    .flex_shrink_0(),
            )
            .child(energy);
        let mut details = col().px_2().py_1().flex_shrink_0();
        if let Some(d) = detail {
            let facts = [
                (
                    "uptime",
                    "Uptime",
                    monitor::elapsed(snap.uptime.saturating_sub(d.started)),
                ),
                ("cpu-time", "CPU time", monitor::elapsed(d.cpu_time)),
                ("peak", "Peak RAM", bytes(d.peak)),
                ("swap", "Swap", bytes(d.swap)),
                (
                    "handles",
                    "Handles",
                    d.fds.map_or_else(|| "—".into(), |n| n.to_string()),
                ),
                ("nice", "Nice", p.nice.to_string()),
            ];
            let wide = width > 475.;
            for line in facts.chunks(if wide { 3 } else { 2 }) {
                let mut cells = row().h(dp(25.)).gap_2().flex_shrink_0();
                for (key, field, value) in line {
                    let copy = value.clone();
                    let hint = format!("{field} · {value} · Click to copy");
                    cells = cells.child(
                        row()
                            .id(*key)
                            .min_w_0()
                            .flex_1()
                            .h_full()
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .gap_1()
                            .hover(|d| d.bg(rgb(palette().hover)))
                            .child(small(*field).min_w_0().flex_1().truncate())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(text_dp(12.))
                                    .child(copy.clone()),
                            )
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                            })
                            .on_activate(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            }),
                    );
                }
                details = details.child(cells);
            }
        }
        details = details.child(div().h(px(1.)).my_1().bg(rgb(palette().line)));
        if let Some(parent) = snap
            .processes
            .get(&p.parent)
            .filter(|p| p.id.start <= id.start)
        {
            let owner = parent.id;
            let label = format!("{}  ·  {}", parent.name, owner.pid);
            details = details.child(
                row()
                    .h(dp(26.))
                    .gap_1()
                    .child(icon("source-branch", 15., palette().soft))
                    .child(small("Parent"))
                    .child(div().flex_1().truncate().child(label))
                    .id("task-parent")
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(icon("chevron-right", 14., palette().soft))
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        s.open_process(owner.pid, w, cx);
                        s.tools.tasks.wanted = Some((owner.pid, Some(owner.start)));
                    })),
            );
        }
        if let Some(d) = detail {
            for (i, title, path, dir) in [
                (
                    "win-program",
                    "Windows app",
                    p.windows().and_then(|w| w.program.as_deref()),
                    false,
                ),
                (
                    "win-prefix",
                    "Prefix",
                    p.windows().map(|w| w.prefix.as_ref()),
                    true,
                ),
                ("executable", "Executable", d.exe.as_deref(), false),
                ("working-dir", "Folder", d.cwd.as_deref(), true),
            ] {
                let Some(path) = path else { continue };
                let reveal = path.to_owned();
                let text = path.display().to_string();
                let tooltip = text.clone();
                let mut line = row()
                    .h(dp(30.))
                    .gap_1()
                    .flex_shrink_0()
                    .child(icon(
                        if dir { "folder" } else { "file-text" },
                        15.,
                        palette().soft,
                    ))
                    .child(small(title).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis_start()
                            .overflow_hidden()
                            .child(text.clone())
                            .id(i)
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(palette().hover)))
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx)
                            })
                            .on_activate(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                            }),
                    );
                if i == "executable" && distribution::files::package_location(path) {
                    let bin = path.to_owned();
                    line = line.child(
                        glyph(
                            "task-package",
                            "package-variant-closed",
                            "Show owning package",
                        )
                        .on_activate(
                            cx.listener(move |s, _, w, cx| s.package_owner(bin.clone(), w, cx)),
                        ),
                    );
                }
                let name = match i {
                    "win-program" => "task-windows-executable",
                    "win-prefix" => "task-wine-prefix",
                    "working-dir" => "task-folder",
                    _ => "task-bin",
                };
                details = details.child(line.child(
                    glyph(name, "folder-open", "Show in Files").on_activate(
                        cx.listener(move |s, _, w, cx| s.reveal_path(reveal.clone(), dir, w, cx)),
                    ),
                ));
            }
        }
        root.child(self.tool_scroll(Tasks, body.child(details), cx))
    }
}
