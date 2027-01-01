use super::*;

#[derive(Default)]
pub(crate) struct Remedies {
    pub(super) source: Option<distribution::Source>,
    pub(super) page: Option<doctor::Review>,
    task: Option<Task<()>>,
    previous: Option<ScrollHandle>,
}
impl Remedies {
    pub(in crate::ui) fn reviewing(&self) -> bool {
        self.previous.is_some()
    }
}
impl Browser {
    pub(crate) fn cancel_remedy(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(previous) = self.remedies.previous.take() else {
            return false;
        };
        self.motion.stop();
        self.scrolls.settings = previous;
        self.remedies.task = None;
        self.remedies.page = None;
        self.input.update(cx, |field, cx| field.focus(w, cx));
        cx.notify();
        true
    }
    pub(in crate::ui) fn setup_controls(&self, top: Div, cx: &Context<Self>) -> Div {
        let top = top.child(small(self.score()));
        if self.doctor_running() {
            return top.child(
                tools::action("doctor-activity", "View progress", true).on_activate(cx.listener(
                    |s, _, w, cx| {
                        s.dismiss(w, cx);
                        s.open_downloads(w, cx)
                    },
                )),
            );
        }
        let Some(source) = self.remedies.source else {
            return top;
        };
        if !self.doctor.iter().any(|r| r.fixable(source)) {
            return top;
        }
        top.child(
            tools::action("doctor-all", "Set up all", true)
                .tooltip(|w, cx| {
                    gpui::component::tooltip::Tooltip::new(
                        "Review all missing packages and services",
                    )
                    .build(w, cx)
                })
                .on_activate(cx.listener(|s, _, w, cx| s.review_remedy(None, w, cx))),
        )
    }
    pub(super) fn review_remedy(
        &mut self,
        feature: Option<&'static str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.remedies.reviewing() || self.doctor_running() {
            return;
        }
        let Some(source) = self.remedies.source else {
            return;
        };
        let checks = self
            .doctor
            .iter()
            .filter(|r| feature.is_none_or(|f| f == r.feature))
            .cloned()
            .collect::<Vec<_>>();
        self.motion.stop();
        self.remedies.previous = Some(std::mem::take(&mut self.scrolls.settings));
        self.focus.focus(w, cx);
        let work = cx
            .background_executor()
            .spawn(async move { doctor::Review::prepare(source, checks) });
        self.remedies.task = Some(cx.spawn(async move |view, cx| {
            let ready = work.await;
            let _ = view.update(cx, |s, cx| {
                s.remedies.page = Some(ready);
                cx.notify();
            });
        }));
        cx.notify();
    }
    pub(super) fn remedy_panel(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let Some(plan) = &self.remedies.page else {
            return small("Checking package availability…")
                .p_3()
                .into_any_element();
        };
        let p = palette();
        let mut body = col()
            .id("doctor-review")
            .track_scroll(&self.scrolls.settings)
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .max_h(px((f32::from(content_bounds(w).size.height) - units(150.))
                .min(units(415.))
                .max(1.)));
        let group = |title: String, text: String| {
            col()
                .flex_shrink_0()
                .gap_1()
                .child(small(title))
                .child(div().w_full().child(text))
        };
        if !plan.features.is_empty() {
            body = body.child(group(
                format!("Features ({})", plan.features.len()),
                plan.features.join(", "),
            ));
        }
        if !plan.packages.is_empty() {
            body = body.child(group(
                format!(
                    "Install with {} ({})",
                    plan.source.name(),
                    plan.packages.len()
                ),
                plan.packages.join(", "),
            ));
            if plan.source == distribution::Source::Ostree {
                body = body
                    .child(div().child("These changes take effect after restarting the computer."));
            }
        }
        if !plan.services.is_empty() {
            body = body.child(group(
                "Enable or start".into(),
                plan.services
                    .iter()
                    .map(|s| s.label())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
        if !plan.skipped.is_empty() {
            body = body.child(group("Manual setup needed".into(), plan.skipped.join(", ")));
        }
        let can_submit = !plan.packages.is_empty() && !self.doctor_running();
        let label = if plan.services.is_empty() {
            "Install"
        } else {
            "Install and enable"
        };
        let controls = row()
            .px_2()
            .gap_2()
            .justify_end()
            .h(dp(42.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(p.line))
            .child(
                tools::action("cancel-doctor-install", "Back", false)
                    .on_activate(cx.listener(|s, _, w, cx| s.picker_back(w, cx))),
            )
            .when(can_submit, |d| {
                d.child(
                    tools::action("doctor-confirm", label, true).on_release(cx.listener(
                        |s, _, w, cx| {
                            if let Some(review) = s.remedies.page.take() {
                                s.dismiss(w, cx);
                                s.install_remedy(review, w, cx);
                            }
                        },
                    )),
                )
            });
        col()
            .child(self.viewport(Surface::Settings, Some(&self.scrolls.settings), body, cx))
            .child(controls)
            .into_any_element()
    }
}
