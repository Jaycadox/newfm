use super::*;
use crate::catalog::manual::{Control, Phase};

impl Browser {
    pub(super) fn index_progress(&self, cx: &Context<Self>) -> Option<Div> {
        let (_, job, pending, error) = self.menu_index()?;
        if job.is_none() && error.is_empty() && !pending {
            return None;
        }
        let panel = col()
            .px_2()
            .py_1()
            .h(dp(76.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(palette().line))
            .justify_between();
        let Some(j) = job else {
            return Some(panel.justify_center().child(small(if error.is_empty() {
                "Starting index…".to_owned()
            } else {
                error.to_owned()
            })));
        };
        let phase = j.phase;
        let stats = j.stats;
        let (title, color) = match phase {
            Phase::Paused => ("Paused", palette().soft),
            Phase::Ready => ("Indexed", 0x4bb88d),
            Phase::Failed => ("Interrupted", 0xe88b60),
            Phase::Waiting => ("Waiting for volume", 0xe0ac60),
            Phase::Stopping => ("Stopping…", palette().soft),
            Phase::Stopped if j.published.is_some() => ("Previous index saved", palette().soft),
            Phase::Stopped => ("Stopped", palette().soft),
            Phase::Queued => ("Queued", palette().soft),
            Phase::Saving => ("Saving index", self.accent()),
            Phase::Reading => ("Indexing", self.accent()),
        };
        let caption = if !error.is_empty() {
            error.to_owned()
        } else if !j.message.is_empty() {
            j.message.clone()
        } else if phase == Phase::Ready || phase == Phase::Stopped && j.published.is_some() {
            let date = j
                .published
                .and_then(|s| chrono::DateTime::from_timestamp(s as i64, 0))
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%b %-d, %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            if stats.skipped > 0 {
                format!("{date} ({} skipped)", stats.skipped)
            } else {
                date
            }
        } else if phase == Phase::Reading && stats.rate > 0 {
            format!(
                "{}/s    {}/{} folders",
                stats.rate, stats.done, stats.folders
            )
        } else if phase == Phase::Stopped {
            "One-time index".into()
        } else {
            format!("{} of {} folders", stats.done, stats.folders)
        };
        let progress = if stats.done == 0 && phase == Phase::Reading {
            // A single large folder has no known file count. Indicate activity
            // without claiming that a fraction of the files has been visited.
            let offset = (stats.items % 1600) as f32 / 1600.;
            div()
                .w_full()
                .h(dp(3.))
                .bg(rgb(palette().meter))
                .rounded(dp(2.))
                .relative()
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .h_full()
                        .w(relative(0.22))
                        .left(relative(offset * 0.78))
                        .bg(rgb(color)),
                )
        } else {
            meter(stats.done as f32 / stats.folders.max(1) as f32, color, 3.)
        };
        let mut controls = row().h(dp(26.)).gap_1().child(
            small(caption.clone())
                .flex_1()
                .id("index-caption")
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(caption.clone()).build(w, cx)
                }),
        );
        if !pending && phase != Phase::Stopping {
            let button = |label: &'static str, cmd: Control| {
                tools::action(label, label, false)
                    .when(cmd == Control::Stop, |d| {
                        d.text_color(rgb(if palette().light { 0xac3e37 } else { 0xff9285 }))
                    })
                    .on_activate(cx.listener(move |s, _, _, cx| s.index_control(cmd, cx)))
            };
            controls = match phase {
                Phase::Stopped | Phase::Ready => controls
                    .when(j.published.is_some(), |d| {
                        d.child(button("Clear index", Control::Forget))
                    })
                    .child(if phase == Phase::Ready {
                        button("Refresh", Control::Start)
                    } else {
                        button("Start", Control::Start)
                    }),
                _ => controls
                    .child(if phase.running() {
                        button("Pause", Control::Pause)
                    } else {
                        button("Resume", Control::Resume)
                    })
                    .child(button("Stop", Control::Stop)),
            };
        }
        Some(
            panel
                .child(
                    row()
                        .h(dp(25.))
                        .gap_2()
                        .child(icon("search", 13., color))
                        .child(
                            div()
                                .text_size(text_dp(12.))
                                .flex_1()
                                .truncate()
                                .child(title),
                        )
                        .child(small(if stats.items == 1 {
                            "1 item".to_owned()
                        } else {
                            format!("{} items", stats.items)
                        })),
                )
                .child(progress)
                .child(controls),
        )
    }
}
