//! One view of active work across all windows, with no timer when idle.
//! A fresh browser can answer a waiting installer without its original tab.
use super::*;
use crate::transfers::{self, Answer, Job, State};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

#[derive(Default)]
pub(super) struct Downloads {
    jobs: Vec<Job>,
    submitted: HashSet<String>,
    watch: Option<Task<()>>,
    refresh: Option<async_channel::Sender<()>>,
    pub(super) window: Option<WindowId>,
    scroll: ScrollHandle,
    error: String,
}
impl Downloads {
    pub(super) fn current(&self, k: Kind) -> Option<&Job> {
        self.jobs
            .iter()
            .find(|job| job.active() && !job.runtime && job.update.is_none() && job.origin == k)
    }
    fn wake(&self) {
        if let Some(tx) = &self.refresh {
            let _ = tx.try_send(());
        }
    }
}
fn listen(tx: async_channel::Sender<()>) -> Option<RecommendedWatcher> {
    let mut watch = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_err()
            || event.is_ok_and(|e| {
                !e.kind.is_access()
                    && e.paths
                        .iter()
                        .any(|p| p.extension().is_some_and(|x| x == "json"))
            })
        {
            let _ = tx.try_send(());
        }
    })
    .ok()?;
    watch
        .watch(&transfers::directory().ok()?, RecursiveMode::NonRecursive)
        .ok()?;
    Some(watch)
}
impl Browser {
    pub(crate) fn watch_transfers(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::bounded(1);
        self.tools.downloads.refresh = Some(tx.clone());
        self.tools.downloads.watch = Some(cx.spawn(async move |view, cx| {
            let changes = tx.clone();
            let observer = cx
                .background_executor()
                .spawn(async move { listen(changes) })
                .await;
            loop {
                let result = cx
                    .background_executor()
                    .spawn(async { transfers::list() })
                    .await;
                let active = result
                    .as_ref()
                    .is_ok_and(|jobs| jobs.iter().any(Job::active));
                if let Ok(jobs) = result
                    && view
                        .update(cx, |s, cx| s.downloads_changed(jobs, cx))
                        .is_err()
                {
                    break;
                }
                // Locks have no inotify close-on-crash event. Probe active jobs
                // at a low frequency as a fallback, including on watch failure.
                let tick = if active || observer.is_none() {
                    let tx = tx.clone();
                    let delay = cx
                        .background_executor()
                        .timer(Duration::from_millis(if active { 1600 } else { 5000 }));
                    Some(cx.background_executor().spawn(async move {
                        delay.await;
                        let _ = tx.try_send(());
                    }))
                } else {
                    None
                };
                if rx.recv().await.is_err() {
                    break;
                }
                drop(tick);
                cx.background_executor()
                    .timer(Duration::from_millis(36))
                    .await;
                while rx.try_recv().is_ok() {}
            }
        }))
    }
    fn downloads_changed(&mut self, mut jobs: Vec<Job>, cx: &mut Context<Self>) {
        jobs.retain(|j| j.update.as_ref().is_none_or(|r| r.for_this_copy()));
        self.observe_update_jobs(&jobs);
        let state = &mut self.tools.downloads;
        let mut finished = vec![];
        for job in &jobs {
            if job.active() || job.runtime || job.update.is_some() {
                continue;
            }
            let submitted = state.submitted.remove(&job.id);
            if submitted
                || state
                    .jobs
                    .iter()
                    .any(|old| old.id == job.id && old.active())
            {
                if job.origin != Remote || self.tools.remote.pending_job.as_ref() == Some(&job.id) {
                    finished.push((job.origin, job.stage.clone()));
                }
            }
        }
        if jobs != state.jobs || !finished.is_empty() {
            state.jobs = jobs;
            for (origin, summary) in finished {
                self.tool_complete(origin, summary, cx)
            }
            cx.notify()
        }
    }
    pub(in crate::ui) fn doctor_running(&self) -> bool {
        self.tools
            .downloads
            .jobs
            .iter()
            .any(|j| j.active() && j.origin == Software && j.title == "Doctor setup")
    }
    pub(in crate::ui) fn install_remedy(
        &mut self,
        review: doctor::Review,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.doctor_running() {
            return;
        }
        self.open_downloads(w, cx);
        self.start_reviewed(
            Software,
            move || {
                let plan = review.plan()?;
                transfers::submit_with_services(
                    Software,
                    "Doctor setup".into(),
                    plan,
                    None,
                    review.services,
                )
                .map(|(id, _)| id)
            },
            cx,
        );
    }
    pub(super) fn run_reviewed(
        &mut self,
        origin: Kind,
        title: String,
        plan: runner::Plan,
        cx: &mut Context<Self>,
    ) {
        self.start_reviewed(
            origin,
            move || transfers::submit(origin, title, plan, None).map(|(id, _)| id),
            cx,
        );
    }
    pub(super) fn start_reviewed(
        &mut self,
        origin: Kind,
        submit: impl FnOnce() -> anyhow::Result<String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_executor().spawn(async move { submit() });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                match result {
                    Ok(id) => {
                        if origin == Remote {
                            s.tools.remote.pending_job = Some(id.clone());
                        }
                        s.tools.downloads.submitted.insert(id);
                        s.tools.downloads.wake();
                    }
                    Err(e) => {
                        s.tools.downloads.error = format!("{e:#}");
                        s.tool_complete(origin, format!("Couldn’t start. {e:#}"), cx)
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn update_download(
        &mut self,
        id: String,
        answer: Option<(String, Answer)>,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_executor().spawn(async move {
            if let Some((nonce, value)) = answer {
                transfers::answer(&id, nonce, value)
            } else {
                transfers::dismiss(&id)
            }
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                s.tools.downloads.error = result.err().map(|e| e.to_string()).unwrap_or_default();
                s.tools.downloads.wake();
                cx.notify()
            });
        })
        .detach()
    }
    pub(crate) fn open_downloads(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.motion.stop();
        let state = &mut self.tools.downloads;
        state.window = Some(w.window_handle().window_id());
        state.error.clear();
        state.scroll = ScrollHandle::new();
        state.wake();
        self.focus.focus(w, cx);
        cx.notify()
    }
    pub(super) fn close_downloads(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.motion.stop();
        self.tools.downloads.window = None;
        self.focus.focus(w, cx);
        cx.notify()
    }
    pub(in crate::ui) fn download_tile(&self, cx: &Context<Self>) -> Option<Div> {
        let state = &self.tools.downloads;
        let j = state
            .jobs
            .iter()
            .find(|j| j.active())
            .or_else(|| state.jobs.iter().find(|j| j.failed()))?;
        let count = state.jobs.iter().filter(|v| v.active()).count();
        let color = if j.failed() || j.question.is_some() {
            if palette().light { 0xa76201 } else { 0xe4b063 }
        } else {
            self.accent()
        };
        let name = if count > 1 {
            format!("{count} active")
        } else {
            j.title.clone()
        };
        let text = if j.question.is_some() {
            "Review request".into()
        } else {
            progress_text(j)
        };
        Some(
            col()
                .px_2()
                .py_1()
                .gap_1()
                .border_t_1()
                .border_color(rgb(palette().line))
                .flex_shrink_0()
                .child(
                    col()
                        .px_1()
                        .py_1()
                        .gap_1()
                        .rounded(dp(4.))
                        .id("active-downloads")
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .child(
                            row()
                                .gap_1()
                                .child(icon(symbol(j), 15., color))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(text_dp(12.))
                                        .child(name),
                                )
                                .when_some(j.percent, |d, pct| d.child(small(format!("{pct}%")))),
                        )
                        .when_some(j.percent, |d, pct| {
                            d.child(meter(pct as f32 / 100., color, 3.))
                        })
                        .child(
                            row()
                                .gap_1()
                                .child(small(text).flex_1().truncate())
                                .child(icon("chevron-right", 12., palette().soft)),
                        )
                        .on_activate(cx.listener(|s, _, w, cx| s.open_downloads(w, cx))),
                ),
        )
    }
    pub(super) fn job_link(&self, k: Kind, cx: &Context<Self>) -> Option<Div> {
        let job = self.tools.downloads.current(k)?;
        let label = if job.question.is_some() {
            "Review request".into()
        } else {
            progress_text(job)
        };
        Some(
            row().px_2().flex_shrink_0().child(
                action(("manage-download", k as usize), label, true)
                    .gap_2()
                    .when_some(job.percent, |d, pct| d.child(small(format!("{pct}%"))))
                    .child(icon("chevron-right", 14., palette().soft))
                    .on_activate(cx.listener(|s, _, w, cx| s.open_downloads(w, cx))),
            ),
        )
    }
    pub(super) fn downloads_panel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let state = &self.tools.downloads;
        let mut rows = col();
        let mut height: f32 = 42.;
        if state.jobs.is_empty() {
            rows = rows.child(empty_note("No recent downloads or installs"));
            height += 55.;
        }
        for (i, j) in state.jobs.iter().enumerate() {
            let color = if j.failed() {
                0xe3836f
            } else if j.state == State::Completed {
                0x57b797
            } else {
                self.accent()
            };
            let id = j.id.clone();
            let brief = j.state == State::Completed
                && matches!(j.stage.as_str(), "Completed" | "Runtime ready");
            let mut job = col()
                .gap_1()
                .px_3()
                .py_2()
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgb(palette().line))
                .child(
                    row()
                        .gap_2()
                        .child(icon(symbol(j), 15., color))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(j.title.clone()),
                        )
                        .when_some(j.percent, |d, pct| d.child(small(format!("{pct}%"))))
                        .when(j.active() && j.update.is_some(), |d| {
                            let id = id.clone();
                            d.child(
                                glyph(("cancel-update", i), "x", "Cancel download").on_release(
                                    cx.listener(move |s, _, _, cx| s.cancel_update(id.clone(), cx)),
                                ),
                            )
                        })
                        .when(!j.active(), |d| {
                            d.child(glyph(("clear-job", i), "x", "Dismiss").on_activate(
                                cx.listener(move |s, _, _, cx| {
                                    s.update_download(id.clone(), None, cx)
                                }),
                            ))
                        }),
                )
                .when(!brief && j.question.is_none(), |d| {
                    d.child(small(progress_text(j)).text_color(rgb(if j.failed() {
                        color
                    } else {
                        palette().soft
                    })))
                })
                .when_some(j.percent, |d, pct| {
                    d.child(meter(pct as f32 / 100., color, 4.))
                });
            height += if j.active() {
                64.
            } else if brief {
                44.
            } else {
                71.
            };
            if let Some(q) = &j.question {
                use transfers::Kind as Question;
                let choose = |index: usize, label: String, answer, positive| {
                    let nonce = q.nonce.clone();
                    let id = j.id.clone();
                    action(("job-reply", i * 64 + index), label, positive).on_release(cx.listener(
                        move |s, _, _, cx| {
                            s.update_download(id.clone(), Some((nonce.clone(), answer)), cx)
                        },
                    ))
                };
                job = job.child(div().w_full().child(q.title.clone()));
                let mut options = row().flex_wrap().justify_end().gap_1().flex_shrink_0();
                if let Question::Select(_) = q.kind {
                    for (n, option) in q.detail.iter().enumerate() {
                        job = job.child(choose(
                            n,
                            option.clone(),
                            Answer::Choice(n as u16 + 1),
                            false,
                        ));
                        height += 30.;
                    }
                } else if !q.detail.is_empty() {
                    job = job.child(small(q.detail.join("     ")));
                    height += 21.;
                }
                options = match q.kind {
                    Question::Confirm | Question::LongConfirm => options
                        .child(choose(60, "Decline".into(), Answer::No, false))
                        .child(choose(61, "Approve".into(), Answer::Yes, true)),
                    Question::Configuration => options
                        .child(choose(60, "Replace".into(), Answer::Replace, false))
                        .child(choose(61, "Keep mine".into(), Answer::Keep, true)),
                    _ => options.child(choose(60, "Cancel request".into(), Answer::Abort, false)),
                };
                height += 41.;
                job = job.child(options);
            }
            rows = rows.child(job);
        }
        let h = &state.scroll;
        let contents = rows
            .id("downloads-body")
            .track_scroll(h)
            .size_full()
            .overflow_y_scroll();
        let body = col()
            .child(
                bar()
                    .h(dp(37.))
                    .child(icon("download", 16., palette().soft))
                    .child(div().flex_1().child("Downloads & activity"))
                    .child(
                        glyph("close-downloads", "x", "Close    Esc")
                            .on_activate(cx.listener(|s, _, w, cx| s.close_downloads(w, cx))),
                    ),
            )
            .when(!state.error.is_empty(), |d| {
                height += 36.;
                d.child(empty_note(state.error.clone()))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.viewport(Surface::Downloads, Some(h), contents, cx))
                    .child(Scrollbar::vertical(h).id("downloads-scroll")),
            );
        self.sheet_frame(w, cx, 532., height.min(500.), body)
    }
}
fn symbol(j: &Job) -> &'static str {
    if j.failed() || j.question.is_some() {
        "alert"
    } else if j.state == State::Completed {
        "check"
    } else if j.update.is_some() {
        "download"
    } else if j.origin == Services {
        "server"
    } else if j.origin == Software && !j.stage.starts_with("Downloading") {
        "layers"
    } else {
        "download"
    }
}
fn progress_text(j: &Job) -> String {
    if let Some(rate) = &j.rate {
        format!("{}    {rate}", j.stage)
    } else {
        j.stage.clone()
    }
}
