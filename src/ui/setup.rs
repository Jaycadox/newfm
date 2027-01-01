use super::*;
mod install;
pub(crate) use install::Remedies;

impl Browser {
    // Replacing the task cancels the previous polling loop. Only the open
    // report needs fast updates. Once dismissed there is no polling at all.
    pub(crate) fn refresh_doctor(&mut self, cx: &mut Context<Self>) {
        let report = self.dialog == Some(Doctor);
        self.doctor_task = None;
        if !report && self.settings.setup_dismissed {
            return;
        }
        let delay = Duration::from_secs(if report { 2 } else { 20 });
        self.doctor_task = Some(cx.spawn(async move |this, cx| {
            if !report {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
            }
            loop {
                let (checks, source) = cx
                    .background_executor()
                    .spawn(async move { (doctor::scan(), report.then(doctor::native).flatten()) })
                    .await;
                if this
                    .update(cx, |s, cx| {
                        if s.doctor != checks || s.remedies.source != source {
                            s.remedies.source = source;
                            s.doctor = checks;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(delay).await;
            }
        }));
    }

    fn toggle_setup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings.setup_dismissed = !self.settings.setup_dismissed;
        if !self.settings.setup_dismissed {
            self.dismiss(w, cx);
            self.show_places(w, cx);
            self.watch_index_size(cx);
        }
        self.refresh_doctor(cx);
        self.persist(cx);
    }

    pub(super) fn score(&self) -> String {
        if self.doctor.is_empty() {
            return "…".into();
        }
        format!(
            "{}/{}",
            self.doctor
                .iter()
                .filter(|r| r.status == doctor::Status::Ready)
                .count(),
            self.doctor.len()
        )
    }

    pub(super) fn setup_tile(&self, cx: &Context<Self>) -> Div {
        let p = palette();
        let line = |id: &'static str| {
            row()
                .id(id)
                .h(dp(27.))
                .px_1()
                .gap_1()
                .rounded(dp(4.))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(p.hover)))
        };
        let mut tile = col()
            .mx_1()
            .mb_1()
            .p_1()
            .flex_shrink_0()
            .rounded(dp(7.))
            .border_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.bar))
            .text_size(text_dp(12.))
            .child(
                row()
                    .pl_1()
                    .h(dp(25.))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Quick setup"),
                    )
                    .child(
                        button("dismiss-setup")
                            .size(dp(23.))
                            .child(icon("x", 15., p.soft))
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Dismiss quick setup")
                                    .build(w, cx)
                            })
                            .on_activate(cx.listener(|s, _, w, cx| s.toggle_setup(w, cx))),
                    ),
            )
            .child(segment_group(self.preset_choices("setup-preset", cx).0).my(dp(2.)));
        if standby::available() {
            let enabled = self.prewarm.enabled;
            let error = self.prewarm.error.clone();
            let failed = error.is_some();
            let scan = (enabled && !failed).then(|| self.scan_meter()).flatten();
            let indexing = scan.is_some();
            tile = tile.child(
                line("setup-service")
                    .when(!indexing, |d| {
                        d.child(div().flex_1().truncate().child("Background service"))
                    })
                    .children(scan)
                    .when(failed, |d| {
                        d.child(small("Retry").text_color(rgb(if p.light {
                            0xb62020
                        } else {
                            0xff8982
                        })))
                    })
                    .when(enabled && !failed && !indexing, |d| {
                        d.child(icon("check", 15., p.soft))
                    })
                    .when(!enabled && !failed, |d| {
                        d.child(div().rounded(dp(4.)).px_1().bg(self.tint()).child("Enable"))
                    })
                    .when(self.prewarm.busy, |d| d.opacity(0.5))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(error.clone().unwrap_or_else(|| {
                            "Keep NewFM ready from login for faster startup".into()
                        }))
                        .build(w, cx)
                    })
                    .on_activate(cx.listener(|s, _, w, cx| {
                        if s.prewarm.enabled && s.prewarm.error.is_none() {
                            s.popup(Settings, "background service".into(), w, cx)
                        } else {
                            s.service_action(service::Action::Enable, cx)
                        }
                    })),
            );
        }
        if doctor::needs_attention(&self.doctor) {
            tile = tile.child(
                line("setup-doctor")
                    .child(icon("pulse", 15., p.soft))
                    .child(div().flex_1().truncate().child("Doctor"))
                    .child(small(self.score()).text_color(rgb(p.text)))
                    .child(icon("chevron-right", 12., p.soft))
                    .on_activate(cx.listener(|s, _, w, cx| s.run(Doctor, w, cx))),
            );
        }
        tile = tile.child(
            line("setup-theme")
                .child(icon("monitor", 15., p.soft))
                .child(div().flex_1().truncate().child("Theme"))
                .child(small(p.name))
                .child(icon("chevron-right", 12., p.soft))
                .on_activate(
                    cx.listener(|s, _, w, cx| s.popup(Settings, "ui theme".into(), w, cx)),
                ),
        );
        let mut swatches = [0, 1, 4, 5, 6, 7, 8, 9];
        if self.settings.accent < 12 && !swatches.contains(&self.settings.accent) {
            swatches[7] = self.settings.accent;
        }
        tile.child(
            row()
                .h(dp(28.))
                .px_1()
                .justify_between()
                .children(swatches.map(|i| self.accent_button("setup-accent", i, 15., cx))),
        )
    }

    pub(super) fn setup_setting(&self, cx: &Context<Self>) -> Stateful<Div> {
        row()
            .id("quick-setup")
            .h(dp(40.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(palette().hover)))
            .child(icon("check-check", 16., palette().soft))
            .child(self.setting_label(
                "Quick setup",
                self.settings.setup_dismissed,
                cx,
                |s, w, cx| s.toggle_setup(w, cx),
            ))
            .child(small(if self.settings.setup_dismissed {
                "Show"
            } else {
                "Dismiss"
            }))
            .on_activate(cx.listener(|s, _, w, cx| s.toggle_setup(w, cx)))
    }
    pub(super) fn doctor_setting(&self, cx: &Context<Self>) -> Stateful<Div> {
        row()
            .id("open-doctor")
            .h(dp(40.))
            .flex_shrink_0()
            .px_2()
            .gap_2()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(palette().hover)))
            .child(icon("pulse", 16., palette().soft))
            .child(div().flex_1().truncate().child("Doctor"))
            .child(icon("chevron-right", 15., palette().soft))
            .on_activate(cx.listener(|s, _, w, cx| s.run(Doctor, w, cx)))
    }

    pub(super) fn doctor_panel(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let p = palette();
        if self.remedies.reviewing() {
            return self.remedy_panel(w, cx);
        }
        let query = self.query.trim().to_lowercase();
        let mut body = col()
            .id("doctor-results")
            .track_scroll(&self.scrolls.settings)
            .p_2()
            .overflow_y_scroll()
            .max_h(px(
                (f32::from(content_bounds(w).size.height) - units(130.)).min(units(490.))
            ));
        let mut any = false;
        use doctor::Status::*;
        for (state, label) in [
            (Limited, "Limited"),
            (Missing, "Unavailable"),
            (Ready, "Available"),
        ] {
            let found = state == Ready;
            let matches: Vec<_> = self
                .doctor
                .iter()
                .filter(|r| r.status == state && r.matches(&query, label))
                .collect();
            if matches.is_empty() {
                continue;
            }
            any = true;
            let color = if found {
                p.soft
            } else if p.light {
                0x994300
            } else {
                0xe9ae6d
            };
            body = body.child(
                small(format!("{label}  {}", matches.len()))
                    .text_color(rgb(color))
                    .px_2()
                    .py_1()
                    .flex_shrink_0(),
            );
            for (index, r) in matches.into_iter().enumerate() {
                let feature = r.feature;
                let install = self.remedies.source.is_some_and(|source| r.fixable(source))
                    && !self.doctor_running();
                let copy = r.missing.clone();
                let hint = if found {
                    r.detail.clone()
                } else {
                    format!("{}. Click to copy missing requirements", r.detail)
                };
                let label = if found {
                    r.provider.clone()
                } else {
                    copy.clone()
                };
                let label = label.replace("/usr/bin/", "").replace("host ", "");
                body = body.child(
                    row()
                        .id(r.feature)
                        .rounded(dp(4.))
                        .hover(|d| d.bg(rgb(p.hover)))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                        })
                        .when(!found, |d| {
                            d.cursor_pointer().on_activate(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            })
                        })
                        .h(dp(29.))
                        .flex_shrink_0()
                        .gap_2()
                        .px_2()
                        .child(icon(
                            match state {
                                Ready => "check",
                                Limited => "alert",
                                Missing => "minus",
                            },
                            14.,
                            color,
                        ))
                        .child(div().flex_1().truncate().child(marked(
                            r.feature,
                            &self.query,
                            false,
                        )))
                        .child(
                            small(label)
                                .max_w(dp(if install { 168. } else { 245. }))
                                .truncate()
                                .text_color(rgb(if found { p.soft } else { p.text })),
                        )
                        .when(install, |d| {
                            d.child(
                                tools::action(
                                    (
                                        if state == Limited {
                                            "fix-limited"
                                        } else {
                                            "fix-missing"
                                        },
                                        index,
                                    ),
                                    "Set up",
                                    true,
                                )
                                .on_activate(cx.listener(
                                    move |s, _, w, cx| {
                                        cx.stop_propagation();
                                        s.review_remedy(Some(feature), w, cx)
                                    },
                                )),
                            )
                        }),
                );
            }
        }
        if !any {
            body = body.child(
                small(if self.doctor.is_empty() {
                    "Checking…"
                } else {
                    "No matching checks"
                })
                .p_2(),
            );
        }
        self.viewport(Surface::Settings, Some(&self.scrolls.settings), body, cx)
            .into_any_element()
    }
}
