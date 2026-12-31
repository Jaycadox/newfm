use super::*;
use terminal::CloseAction::{self, Ask, Detach, Terminate};

impl Browser {
    pub fn add_terminal(&mut self, split: bool, w: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self.dock.new_shell(self.tab().path.clone(), split, w, cx) {
            self.message = e.to_string();
        } else {
            self.term_focus.focus(w, cx);
        }
        cx.notify()
    }
    pub fn close_terminal(&mut self, id: usize, w: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self
            .dock
            .request_close(Some(id), self.settings.close_program)
        {
            self.message = e.to_string();
        }
        if !self.dock.visible {
            self.focus.focus(w, cx);
        }
        cx.notify()
    }
    pub(super) fn terminal_panel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let mut tabs = row()
            .id("terminal-tabs")
            .track_scroll(&self.dock.tabs)
            .h_full()
            .flex_1()
            .overflow_x_scroll()
            .gap_1();
        let dock = &self.dock;
        let split = dock.panes.len() > 1;
        let mut names = std::collections::HashMap::new();
        for (&id, sh) in &dock.sessions {
            if !sh.revealed {
                continue;
            }
            let mut title = sh.title();
            let count = names.entry(title.clone()).or_insert(0);
            *count += 1;
            if *count > 1 {
                title.push_str(&format!(" · {count}"));
            }
            let active = id == dock.active;
            let hint = sh.program.as_ref().unwrap_or(&sh.dir).display().to_string();
            let fg = match sh.exit {
                Some(0) => 0x73ceab,
                Some(_) => 0xff8888,
                None if sh.program.is_some() => 0x74c7ef,
                _ => palette().soft,
            };
            tabs = tabs.child(
                row()
                    .id(("shell-tab", id))
                    .flex_shrink_0()
                    .max_w(dp(242.))
                    .h(dp(25.))
                    .pl_2()
                    .gap_2()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .when(active, |d| d.bg(self.tint()))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            s.workspace.begin(Item::Shell(id), e.position);
                            s.dock.select(id);
                            s.term_focus.focus(w, cx);
                            cx.notify()
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            s.workspace.popup(Item::Shell(id), e.position, w);
                            cx.notify()
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |s, _, w, cx| s.close_terminal(id, w, cx)),
                    )
                    .child(icon(
                        if sh.program.is_some() {
                            "play-circle"
                        } else {
                            "terminal"
                        },
                        15.,
                        fg,
                    ))
                    .child(small(title).text_color(rgb(if active {
                        palette().text
                    } else {
                        palette().soft
                    })))
                    .child(
                        button(("close-shell", id))
                            .size(dp(22.))
                            .child(icon("x", 14., palette().soft))
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Close tab    Ctrl+Shift+W")
                                    .build(w, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.close_terminal(id, w, cx)
                                }),
                            ),
                    ),
            );
        }
        let bar = footer()
            .px_1()
            .gap_1()
            .child(self.viewport(Surface::TerminalTabs, Some(&self.dock.tabs), tabs, cx))
            .child(
                button("new-shell")
                    .child(icon("plus", 16., palette().text))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("New terminal    Ctrl+Shift+T")
                            .build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.add_terminal(false, w, cx)),
                    ),
            )
            .child(
                button("split-shell")
                    .when(split, |d| d.bg(self.tint()))
                    .child(icon("columns-2", 16., palette().text))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(if split {
                            "Unsplit    Ctrl+Shift+D"
                        } else {
                            "Split terminal    Ctrl+Shift+D"
                        })
                        .build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.add_terminal(true, w, cx)),
                    ),
            )
            .child(
                button("hide-shell")
                    .child(icon("chevron-down", 16., palette().text))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Hide terminal    Ctrl+`")
                            .build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.run(Dock, w, cx)),
                    ),
            );
        let mut panes = row().relative().w_full().items_stretch();
        let boundary = f32::from(content_bounds(w).size.width) * dock.ratio.unwrap_or(0.5);
        for (index, &id) in dock.panes.iter().enumerate() {
            let width = f32::from(content_bounds(w).size.width) * dock.share(id);
            panes = panes.child(
                self.terminal_body(id, width, dock.height(w) - units(29.), split, w, cx)
                    .when(split && index == 0, |d| d.w(px(boundary)).flex_shrink_0())
                    .when(!split || index > 0, |d| d.flex_1())
                    .when(index > 0, |d| {
                        d.border_l_1().border_color(rgb(palette().line))
                    }),
            );
        }
        if split {
            panes = panes.child(
                div()
                    .absolute()
                    .left(px(boundary - 3.))
                    .top_0()
                    .bottom_0()
                    .w(dp(6.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            s.dock.resizing = e.click_count == 1;
                            if !s.dock.resizing {
                                s.dock.ratio = None;
                            }
                            cx.notify();
                        }),
                    ),
            );
        }
        col()
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
                if s.dock.resizing {
                    s.dock.resizing = e.pressed_button == Some(MouseButton::Left);
                    if s.dock.resizing {
                        let bounds = content_bounds(w);
                        s.dock.ratio = Some(
                            (f32::from(e.position.x - bounds.origin.x)
                                / f32::from(bounds.size.width))
                            .clamp(0.2, 0.8),
                        );
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.dock.resizing = false),
            )
            .flex_shrink_0()
            .bg(rgb(0x101213))
            .track_focus(&self.term_focus)
            .child(bar)
            .h(px(dock.height(w)))
            .overflow_hidden()
            .relative()
            .child(panes.flex_1().min_h_0())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .w_full()
                    .h(dp(5.))
                    .id("resize-dock")
                    .cursor(CursorStyle::ResizeUpDown)
                    .hover(|d| d.bg(self.tint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, e: &MouseDownEvent, _, cx| {
                            s.dock.sizing_height = e.click_count == 1;
                            if !s.dock.sizing_height {
                                s.dock.height = None;
                            }
                            cx.stop_propagation();
                            cx.notify()
                        }),
                    ),
            )
    }
    pub(super) fn terminal_body(
        &self,
        id: usize,
        width: f32,
        height: f32,
        split: bool,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let dock = &self.dock;
        let Some(sh) = dock.sessions.get(&id) else {
            return div();
        };
        let active = dock.active == id;
        let line_height = dock.line();
        let lines = sh.lines(
            active && self.term_focus.is_focused(w) && sh.exit.is_none(),
            dock.fit(w, width, height),
        );
        col()
            .bg(rgb(0x101213))
            .min_w_0()
            .overflow_hidden()
            .relative()
            .when(active && split, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .h(px(2.))
                        .w_full()
                        .bg(rgb(self.accent())),
                )
            })
            .map(|d| drag::target(d, cx.weak_entity(), Destination::Terminal(id), self.tint()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    s.dock.select(id);
                    s.term_focus.focus(w, cx);
                    cx.notify()
                }),
            )
            .child(
                self.viewport(
                    Surface::Terminal(id),
                    None,
                    col()
                        .size_full()
                        .px(dp(10.))
                        .py(dp(5.))
                        .font_family(dock.font_family(w))
                        .text_size(dp(dock.font_size()))
                        .line_height(px(line_height))
                        .children(lines.into_iter().map(|line| {
                            div()
                                .h(px(line_height))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(line)
                        })),
                    cx,
                ),
            )
    }

    fn program_row(label: Div) -> Div {
        row()
            .h(dp(40.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .border_t_1()
            .border_color(rgb(palette().line))
            .child(icon("terminal", 16., palette().soft))
            .child(label)
    }
    pub(super) fn program_launch_setting(&self, cx: &Context<Self>) -> Div {
        use terminal::ProgramTerminal::*;
        Self::program_row(self.setting_label(
            "Terminal when launching programs",
            self.settings.program_terminal != Default::default(),
            cx,
            |s, _, cx| {
                s.settings.program_terminal = Default::default();
                s.persist(cx)
            },
        ))
        .children(
            [
                (OnOutput, "On output"),
                (Always, "Always"),
                (Never, "Don’t open"),
            ]
            .map(|(mode, name)| {
                button(name)
                    .w_auto()
                    .px_2()
                    .child(name)
                    .when(self.settings.program_terminal == mode, |d| {
                        d.bg(self.tint())
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.settings.program_terminal = mode;
                            s.persist(cx);
                        }),
                    )
            }),
        )
    }
    pub(super) fn program_setting(&self, cx: &Context<Self>) -> Div {
        dependent_setting(self.setting_label(
            "Closing a program tab",
            self.settings.close_program != Default::default(),
            cx,
            |s, _, cx| {
                s.settings.close_program = Default::default();
                s.persist(cx)
            },
        ))
        .children(
            [(Ask, "Ask"), (Detach, "Detach"), (Terminate, "Terminate")].map(|(action, name)| {
                button(name)
                    .w_auto()
                    .px_2()
                    .child(name)
                    .when(self.settings.close_program == action, |d| d.bg(self.tint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.settings.close_program = action;
                            s.persist(cx);
                        }),
                    )
            }),
        )
    }
    fn answer_program(&mut self, action: CloseAction, w: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.dock.prompt.take() else {
            return;
        };
        if action != Ask {
            match self.dock.request_close(prompt.id, action) {
                Ok(true) => {
                    if prompt.remember {
                        self.settings.close_program = action;
                        self.persist(cx);
                    }
                    if prompt.id.is_none() && self.can_close(cx) {
                        w.remove_window();
                    } else if !self.dock.visible {
                        self.focus.focus(w, cx);
                    }
                }
                Err(err) => self.message = err.to_string(),
                _ => {}
            }
        }
        cx.notify()
    }
    pub(super) fn with_program_prompt(&self, root: Div, cx: &Context<Self>) -> Div {
        let Some(p) = self.dock.prompt else {
            return root;
        };
        let title = p.id.and_then(|id| self.dock.sessions.get(&id)).map_or_else(
            || {
                let mut programs = self
                    .dock
                    .sessions
                    .values()
                    .filter(|sh| sh.program.is_some() && sh.exit.is_none());
                match (programs.next(), programs.next()) {
                    (Some(sh), None) => format!("{} is still running", sh.title()),
                    _ => "Programs are still running".to_owned(),
                }
            },
            |sh| format!("{} is still running", sh.title()),
        );
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000066))
                .child(
                    col()
                        .w(dp(434.))
                        .bg(rgb(palette().side))
                        .border_1()
                        .border_color(rgb(palette().line))
                        .rounded_md()
                        .shadow_lg()
                        .p_3()
                        .gap_3()
                        .child(
                            row()
                                .gap_2()
                                .child(icon("terminal", 17., palette().soft))
                                .child(div().truncate().child(title)),
                        )
                        .child(
                            row()
                                .id("remember-program")
                                .cursor_pointer()
                                .gap_2()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|s, _, _, cx| {
                                        if let Some(p) = s.dock.prompt.as_mut() {
                                            p.remember = !p.remember;
                                        }
                                        cx.notify()
                                    }),
                                )
                                .child(
                                    row()
                                        .size(dp(15.))
                                        .rounded_sm()
                                        .border_1()
                                        .border_color(rgb(palette().soft))
                                        .when(p.remember, |d| {
                                            d.bg(rgb(self.accent())).child(icon(
                                                "check",
                                                13.,
                                                palette().text,
                                            ))
                                        }),
                                )
                                .child(small("Remember my choice")),
                        )
                        .child(
                            row().justify_end().gap_2().children(
                                [
                                    (Ask, "Cancel"),
                                    (Detach, "Detach"),
                                    (Terminate, "Terminate"),
                                ]
                                .map(|(action, name)| {
                                    button(name)
                                        .w_auto()
                                        .px_3()
                                        .child(name)
                                        .when(action == Detach, |d| d.bg(rgb(self.accent())))
                                        .when(action == Terminate, |d| d.text_color(rgb(0xff9191)))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |s, _, w, cx| {
                                                cx.stop_propagation();
                                                s.answer_program(action, w, cx)
                                            }),
                                        )
                                }),
                            ),
                        ),
                ),
        )
    }
}
