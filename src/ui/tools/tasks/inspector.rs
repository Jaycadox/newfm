//! Live process details. Actions and graphs follow the kernel start time as
//! well as the PID, including while the table is re-sorting itself.
use super::*;

impl Browser {
    pub(super) fn process_inspector(
        &self,
        p: &monitor::Process,
        width: f32,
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
        let mut links = bar().px_1().h(dp(34.)).gap_0().child(pill(
            "process-threads",
            format!("Threads · {}", p.threads),
            cx,
            move |s, w, cx| s.task_threads(id, w, cx),
        ));
        if accessible {
            links = links
                .child(pill(
                    "process-open-files",
                    "Open files",
                    cx,
                    move |s, w, cx| s.inspect_files(monitor::open_files::Scope::Process(id), w, cx),
                ))
                .child(pill(
                    "process-sockets",
                    "Connections",
                    cx,
                    move |s, w, cx| s.process_connections(id, w, cx),
                ));
        }
        body = body.child(links).child(
            v.activity
                .graphs(width, 63., id)
                .px_2()
                .py_1()
                .flex_shrink_0(),
        );
        let mut details = col().px_2().py_1().flex_shrink_0();
        if let Some(parent) = snap
            .processes
            .get(&p.parent)
            .filter(|p| p.id.start <= id.start)
        {
            let owner = parent.id;
            let label = format!("{}  ·  {}", parent.name, owner.pid);
            details = details.child(
                info_pair("Parent", label)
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
            for (field, name, value) in [
                (
                    "uptime",
                    "Running for",
                    monitor::elapsed(snap.uptime.saturating_sub(d.started)),
                ),
                ("cpu-time", "CPU time", monitor::elapsed(d.cpu_time)),
                ("nice", "Nice", p.nice.to_string()),
                ("peak", "Peak memory", bytes(d.peak)),
                ("swap", "Swap", bytes(d.swap)),
                (
                    "handles",
                    "Handles",
                    d.fds.map_or_else(|| "—".into(), |n| n.to_string()),
                ),
            ] {
                details = details.child(copyable(field, name.into(), value, cx).h(dp(22.)))
            }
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
                ("working-dir", "Working folder", d.cwd.as_deref(), true),
            ] {
                let Some(path) = path else { continue };
                let reveal = path.to_owned();
                let text = path.display().to_string();
                let tooltip = text.clone();
                let mut line = row()
                    .h(dp(30.))
                    .gap_1()
                    .flex_shrink_0()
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
