//! Optional app-menu entries share the ordinary tool views, shortcuts and
//! update handoff. A dedicated window has its own lifetime and taskbar ID.
use super::*;
use crate::{
    activation::{self, Mode, Tool},
    layout::Side,
    update::shortcuts,
};
use std::{io::Write, os::unix::net::UnixListener, process::Stdio};

#[derive(Default)]
pub(crate) struct Applications {
    pub standalone: Option<Tool>,
    pub initial_folder_deferred: bool,
    listener: Option<Task<()>>,
    inventory: shortcuts::Inventory,
    loaded: bool,
    expanded: bool,
    changing: Option<Tool>,
    generation: u64,
}

impl Browser {
    pub(crate) fn set_application(&mut self, k: Tool, w: &mut Window) {
        self.applications.standalone = Some(k);
        w.set_app_id(&k.app_id());
        w.set_window_title(&format!("{} (NewFM)", k.app_name()));
    }
    pub(crate) fn app_window(&self, w: &Window) -> Option<Tool> {
        self.applications
            .standalone
            .filter(|_| self.workspace.main == w.window_handle().window_id())
    }

    // Only explicit links are routed here. A normal launch still opens a
    // separate window. The address includes this binary, login and display.
    // The reactor waits without a polling timer or per-window OS thread.
    pub(crate) fn connect_windows(&mut self, w: &Window, cx: &mut Context<Self>) {
        let Some(address) = standby::initial_endpoint() else {
            return;
        };
        let app = self.applications.standalone;
        let window = w.window_handle();
        let bind = cx.background_executor().spawn(async move {
            let address = activation::peer(address, app)?;
            let server = UnixListener::bind_addr(&address).ok()?;
            async_io::Async::new(server).ok()
        });
        self.applications.listener = Some(cx.spawn(async move |view, cx| {
            let Some(listener) = bind.await else { return };
            while let Ok((stream, _)) = listener.accept().await {
                let read = cx.background_executor().spawn(async move {
                    let stream = stream.into_inner().ok()?;
                    stream.set_nonblocking(false).ok()?;
                    let req = standby::receive(&stream).ok()?;
                    match (app, req.mode) {
                        (None, Mode::Workspace | Mode::Reveal) => {}
                        (Some(k), Mode::Standalone) if req.tool == Some(k) => {}
                        _ => return None,
                    }
                    Some((stream, req))
                });
                let Some((mut stream, req)) = read.await else {
                    continue;
                };
                let result = window.update(cx, |_, w, cx| {
                    view.update(cx, |s, cx| {
                        if s.updates.switching {
                            return;
                        }
                        let busy = s.dialog.is_some()
                            || s.tools.has_sheet()
                            || s.code.is_some()
                            || s.editor.is_some();
                        // An active command palette or unsaved editor must never
                        // be dismissed by a link sent from another process.
                        if app.is_none() && (busy || s.full) {
                            return;
                        }
                        if stream.write_all(&[1]).is_err() {
                            return;
                        }
                        if !busy && !s.full {
                            if let Some(k) = req.tool {
                                s.open_tool(k, Side::Tab, None, w, cx);
                            } else if let Some(path) = req.paths.into_iter().next() {
                                let target = if req.mode == Mode::Reveal {
                                    path.parent().unwrap_or(&path).to_owned()
                                } else {
                                    path.clone()
                                };
                                s.active = s.local_pane(w);
                                s.new_tab(target, cx);
                                if req.mode == Mode::Reveal {
                                    s.tab_mut().created = Some(path);
                                }
                                s.layout_select(Item::Files(s.active), w, cx);
                            }
                        }
                        w.activate_window();
                        cx.notify()
                    })
                });
                if result.is_err() {
                    break;
                }
            }
        }));
    }
    fn send_application(
        &self,
        mode: &'static str,
        target: std::ffi::OsString,
        cx: &mut Context<Self>,
    ) {
        let work = cx.background_executor().spawn(async move {
            let exe = service::executable()?;
            let mut cmd = service::host_command(&exe);
            cmd.arg(mode)
                .arg(target)
                .current_dir("/")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            worker::independent(&mut cmd);
            let mut child = cmd.spawn()?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok::<_, anyhow::Error>(())
        });
        cx.spawn(async move |view, cx| {
            if let Err(err) = work.await {
                let _ = view.update(cx, |s, cx| {
                    s.message = err.to_string();
                    cx.notify()
                });
            }
        })
        .detach()
    }
    pub(super) fn app_reveal(&self, path: PathBuf, dir: bool, cx: &mut Context<Self>) {
        self.send_application(
            if dir { "--in-newfm" } else { "--reveal" },
            path.into_os_string(),
            cx,
        )
    }

    pub(super) fn application_title(
        &self,
        home: Tool,
        k: Tool,
        left: f32,
        right: f32,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let p = palette();
        row()
            .h(dp(35.))
            .flex_shrink_0()
            .gap_2()
            .pl(px(left) + dp(8.))
            .pr(px(right) + dp(4.))
            .border_b_1()
            .border_color(rgb(p.line))
            .when(home != k, |d| {
                d.child(
                    button("app-back")
                        .child(icon("arrow-left", 16., p.soft))
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("Back    Esc").build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, w, cx| s.tool_back(k, w, cx))),
                )
            })
            .child(icon(k.icon(), 17., p.accent))
            .child(chrome::drag_area(
                row()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(text_dp(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(k.app_name()),
                w,
                cx,
            ))
            .child(
                button("app-workspace")
                    .child(icon("folder-open", 16., p.soft))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Open in NewFM").build(w, cx)
                    })
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        s.send_application("--in-newfm", k.flag().into(), cx)
                    })),
            )
    }
    pub(crate) fn inspect_applications(&mut self, cx: &mut Context<Self>) {
        if self.applications.changing.is_none() {
            self.application_job(None, cx)
        }
    }
    fn application_job(&mut self, change: Option<(Tool, bool)>, cx: &mut Context<Self>) {
        if self.applications.changing.is_some() {
            return;
        }
        self.applications.changing = change.map(|v| v.0);
        self.applications.generation += 1;
        let generation = self.applications.generation;
        let job = cx.background_executor().spawn(async move {
            let err = change.and_then(|(k, on)| shortcuts::set(k, on).err());
            let mut list = shortcuts::inspect();
            if let Some(e) = err {
                list.error = Some(format!("{e:#}"))
            }
            list
        });
        cx.spawn(async move |view, cx| {
            let list = job.await;
            let _ = view.update(cx, |s, cx| {
                if s.applications.generation == generation {
                    s.applications.inventory = list;
                    s.applications.loaded = true;
                    s.applications.changing = None;
                    cx.notify()
                }
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn application_controls(&self, filter: &str, cx: &Context<Self>) -> Option<Div> {
        let a = &self.applications;
        let p = palette();
        let tools = Tool::tabs();
        let all="tool applications standalone desktop launcher shortcuts start menu application entries dedicated windows".contains(filter);
        if !all
            && !tools
                .iter()
                .any(|k| k.app_name().to_lowercase().contains(filter))
        {
            return None;
        }
        let list = &a.inventory;
        let expanded = a.expanded || !filter.is_empty();
        let tip = list
            .target
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let mut body = col().flex_shrink_0().child(
            row()
                .id("tool-applications")
                .h(dp(40.))
                .px_2()
                .gap_2()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(p.hover)))
                .child(icon("application", 16., p.soft))
                .child(
                    div()
                        .flex_1()
                        .child(marked("Tool applications", &self.query, false)),
                )
                .when(a.loaded && !list.tools.is_empty(), |d| {
                    d.child(small(format!("{} added", list.tools.len())))
                })
                .child(icon(
                    if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    15.,
                    p.soft,
                ))
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(format!(
                        "Add tools to your desktop’s application menu\n{tip}"
                    ))
                    .build(w, cx)
                })
                .on_activate(cx.listener(|s, _, _, cx| {
                    s.applications.expanded = !s.applications.expanded;
                    if s.applications.expanded {
                        s.inspect_applications(cx)
                    }
                    cx.notify()
                })),
        );
        if expanded {
            for k in tools
                .into_iter()
                .filter(|k| all || k.app_name().to_lowercase().contains(filter))
            {
                let installed = list.tools.contains(&k);
                let repair = list.repair.contains(&k);
                let ready = a.loaded && a.changing.is_none();
                let control = |id: &'static str, text: &'static str| {
                    button((id, k as usize))
                        .w_auto()
                        .min_w(dp(76.))
                        .px_2()
                        .text_size(text_dp(12.))
                        .child(text)
                };
                body = body.child(
                    row()
                        .h(dp(35.))
                        .gap_2()
                        .pl(dp(30.))
                        .pr_2()
                        .child(icon(
                            k.icon(),
                            15.,
                            if installed { p.accent } else { p.soft },
                        ))
                        .child(div().flex_1().text_size(text_dp(13.)).child(k.app_name()))
                        .child(
                            button(("app-launch", k as usize))
                                .child(icon("window-restore", 15., p.soft))
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new(
                                        "Open in a dedicated window",
                                    )
                                    .build(w, cx)
                                })
                                .on_activate(cx.listener(move |s, _, _, cx| {
                                    s.send_application("--standalone", k.flag().into(), cx)
                                })),
                        )
                        .when(repair, |d| {
                            d.child(control("app-repair", "Repair").when(ready, |d| {
                                d.on_activate(cx.listener(move |s, _, _, cx| {
                                    s.application_job(Some((k, true)), cx)
                                }))
                            }))
                        })
                        .child(
                            control(
                                "app-toggle",
                                if a.changing == Some(k) {
                                    "…"
                                } else if installed {
                                    "Remove"
                                } else {
                                    "Add"
                                },
                            )
                            .when(!installed, |d| d.bg(self.tint()))
                            .when(!ready, |d| d.opacity(0.5))
                            .when(ready, |d| {
                                d.on_activate(cx.listener(move |s, _, _, cx| {
                                    s.application_job(Some((k, !installed)), cx)
                                }))
                            }),
                        ),
                );
            }
            if let Some(err) = &list.error {
                body = body.child(small(err.clone()).px_2().py_1().text_color(rgb(if p.light {
                    0xa8201e
                } else {
                    0xff928f
                })))
            }
        }
        Some(body)
    }
}
