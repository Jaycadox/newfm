use super::*;
use crate::convert::batch::{self, Conflict, Plan, State};

const PAGE: usize = 12;

#[derive(Default)]
pub(super) struct Review {
    pub conflict: Conflict,
    pub ticket: Arc<()>,
    page: usize,
    plan: Option<Result<Plan>>,
}

impl Export {
    pub(super) fn finish_batch(&mut self, plan: Plan, cancelled: bool) {
        let mut summary = vec![format!("{} of {} exported", plan.saved, plan.rows.len())];
        if plan.skipped > 0 {
            summary.push(format!("{} skipped", plan.skipped));
        }
        if plan.failed > 0 {
            summary.push(format!("{} failed", plan.failed));
        }
        if cancelled {
            summary.push("Cancelled".to_string());
        }
        if plan.bytes > 0 {
            summary.push(bytes(plan.bytes));
        }
        self.note = summary.join("  ·  ");
        self.done = plan
            .rows
            .iter()
            .rev()
            .find(|r| r.state == State::Saved)
            .map(|r| r.path.clone());
        self.batch.page = plan
            .rows
            .iter()
            .position(|r| matches!(r.state, State::Failed(_)))
            .unwrap_or(0)
            / PAGE;
        self.batch.plan = Some(Ok(plan));
    }
}

impl Browser {
    pub(super) fn export_plan(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.tools.export;
        if state.paths.len() < 2 || state.kind.is_none() || state.running.is_some() {
            return;
        }
        state.note.clear();
        state.done = None;
        state.batch = Review {
            conflict: state.batch.conflict,
            ..Default::default()
        };
        let ticket = Arc::downgrade(&state.batch.ticket);
        let input = state.paths.clone();
        let conflict = state.batch.conflict;
        let opts = Options {
            format: state.format.clone(),
            page_folder: state.page_folder(),
            ..Default::default()
        };
        let dir = PathBuf::from(self.form_value(Convert, 0, cx));
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(140))
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    let local = input.len() <= 10_000 && crate::prefetch::local(&dir);
                    let result = batch::plan(&input, &dir, &opts, conflict, local, || {
                        ticket.strong_count() == 0
                    });
                    (ticket, result)
                })
                .await;
            let (ticket, plan) = result;
            if ticket.strong_count() != 0 {
                let _ = view.update(cx, |s, cx| {
                    s.tools.export.batch.plan = Some(plan);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify()
    }

    pub(super) fn export_names(&self, cx: &Context<Self>) -> Div {
        let state = &self.tools.export;
        let review = &state.batch;
        let mut controls = row()
            .gap_1()
            .flex_wrap()
            .flex_shrink_0()
            .child(small("If name exists").w(dp(87.)));
        for (id, name, conflict) in [
            ("export-number", "Number copies", Conflict::Number),
            ("export-skip", "Skip", Conflict::Skip),
        ] {
            controls = controls.child(action(id, name, review.conflict == conflict).on_activate(
                cx.listener(move |s, _, _, cx| {
                    s.tools.export.batch.conflict = conflict;
                    s.export_plan(cx);
                }),
            ));
        }
        let mut body = col().gap_1().flex_shrink_0().child(controls);
        let plan = match &review.plan {
            None => return body.child(small("Checking names…")),
            Some(Err(e)) => return body.child(small(format!("{e:#}")).text_color(rgb(0xef7878))),
            Some(Ok(plan)) => plan,
        };
        let first = review.page * PAGE;
        let end = (first + PAGE).min(plan.rows.len());
        let mut info = vec![format!("{}–{end} of {}", first + 1, plan.rows.len())];
        if !plan.checked {
            info.push("Existing files checked at export".into());
        }
        if plan.numbered > 0 {
            info.push(format!("{} numbered", plan.numbered));
        }
        if plan.skipped > 0 {
            info.push(format!("{} skipped", plan.skipped));
        }
        let mut summary = row()
            .gap_1()
            .h(dp(25.))
            .child(small(info.join("  ·  ")).flex_1());
        for (show, next, id, icon, tip) in [
            (
                first > 0,
                review.page.saturating_sub(1),
                "prev-names",
                "chevron-left",
                "Previous names",
            ),
            (
                end < plan.rows.len(),
                review.page + 1,
                "next-names",
                "chevron-right",
                "Next names",
            ),
        ] {
            if show {
                summary = summary.child(glyph(id, icon, tip).on_activate(cx.listener(
                    move |s, _, _, cx| {
                        s.tools.export.batch.page = next;
                        cx.notify()
                    },
                )));
            }
        }
        body = body.child(summary);
        for i in first..end {
            let src = &state.paths[i];
            let entry = &plan.rows[i];
            let path = &entry.path;
            let (text, color) = match &entry.state {
                State::Skipped => ("Skip", palette().soft),
                State::Saved => ("Saved", self.accent()),
                State::Numbered => ("Numbered", self.accent()),
                State::Failed(error) => (error.as_str(), 0xef7878),
                State::Ready => ("", palette().soft),
            };
            let detail = format!("{}\n{}\n{}", src.display(), path.display(), text);
            let parent = src.parent().map(label).unwrap_or_default();
            let item = row()
                .id(("export-path", i))
                .min_w_0()
                .gap_2()
                .h(dp(22.))
                .flex_shrink_0()
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(detail.clone()).build(w, cx)
                })
                .child(small(format!("{parent}/{}", label(src))).min_w_0().flex_1())
                .child(icon("arrow-right", 13., palette().soft))
                .child(
                    small(label(path))
                        .min_w_0()
                        .flex_1()
                        .text_color(rgb(palette().text)),
                )
                .child(
                    small(text.to_owned())
                        .text_color(rgb(color))
                        .w(relative(0.26)),
                );
            body = body.child(item);
        }
        body
    }
}
