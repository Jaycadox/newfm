//! Explicit, disposable content comparisons. Live indexing can continue
//! alongside a snapshot but it must never trigger another round of reads.
use super::*;
use crate::catalog::duplicates::{Candidates, Display, Matches, Meter};

const LEVELS: [(&str, u64); 4] = [
    ("All sizes", 1),
    ("64 KiB+", 64 << 10),
    ("1 MiB+", 1 << 20),
    ("100 MiB+", 100 << 20),
];
enum Phase {
    Planning,
    Ready(Candidates),
    Reading {
        meter: Arc<Meter>,
        count: usize,
        start: Instant,
    },
    Done {
        groups: Arc<Matches>,
        display: Display,
    },
    Error(String),
}
pub(super) struct View {
    previous: Query,
    level: usize,
    phase: Phase,
    scope: String,
}
pub(super) struct Saved {
    index: std::sync::Weak<Catalog>,
    view: Box<View>,
    text: String,
    rows: Rows,
}
impl Report {
    pub(super) fn leave_duplicates(&mut self) -> bool {
        let Some(view) = self.duplicates.take() else {
            return false;
        };
        self.query = Default::default();
        self.action = Default::default();
        let text = self.q.text.clone();
        self.q = view.previous.clone();
        let rows = std::mem::take(&mut self.data);
        if let Some(index) = &self.index
            && !self.pending
            && matches!(view.phase, Phase::Done { .. } | Phase::Ready(_))
        {
            self.recent_duplicates = Some(Box::new(Saved {
                index: Arc::downgrade(index),
                text,
                view,
                rows,
            }));
        }
        self.selection.clear();
        self.engaged = false;
        self.pending = false;
        self.notice.clear();
        true
    }
    pub(super) fn duplicate_group(&self, i: usize) -> Option<(usize, std::ops::Range<usize>)> {
        if let Phase::Done { display, .. } = &self.duplicates.as_ref()?.phase {
            let j = display.groups.partition_point(|range| range.end <= i);
            let group = display.groups.get(j)?;
            return Some((j, group.clone()));
        }
        None
    }
}

impl Browser {
    pub(in crate::ui::tools) fn close_duplicates(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .tools
            .pages
            .get_mut(&Usage)
            .is_some_and(|p| p.report.leave_duplicates())
        {
            return false;
        }
        let text = self.tools.pages[&Usage].report.q.text.clone();
        self.set_tool_input(Usage, text, w, cx);
        self.query_index(Usage, cx);
        true
    }
    pub(super) fn show_duplicates(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.tools.pages.get_mut(&Usage) else {
            return;
        };
        let r = &mut page.report;
        if r.index.is_none() || r.progress.is_some() || r.duplicates.is_some() {
            return;
        }
        let previous = r.q.clone();
        r.q.disk = false;
        r.q.sort = Order::Largest;
        r.q.files_only = true;
        r.q.recursive = true;
        r.areas.clear();
        r.hot_area = None;
        r.action = Default::default();
        r.query = Default::default();
        r.engaged = false;
        r.selection.clear();
        r.notice.clear();
        r.pending = false;
        page.selected = 0;
        page.scroll.scroll_to_item(0, ScrollStrategy::Top);
        let index = r.index.as_ref().unwrap();
        if let Some(mut saved) = r.recent_duplicates.take()
            && saved.index.ptr_eq(&Arc::downgrade(index))
            && saved.view.previous.parent == previous.parent
            && saved.text == page.text
        {
            saved.view.previous = previous;
            r.data = saved.rows;
            r.duplicates = Some(saved.view);
            cx.notify();
            return;
        }
        if let Some(plan) = r.orders.candidates(index, &r.q) {
            r.data = Rows::list(plan.rows());
            r.duplicates = Some(Box::new(View {
                previous,
                phase: Phase::Ready(plan),
                level: 2,
                scope: String::new(),
            }));
            cx.notify();
            return;
        }
        r.duplicates = Some(Box::new(View {
            previous,
            phase: Phase::Planning,
            level: 2,
            scope: String::new(),
        }));
        self.duplicate_query(cx)
    }
    pub(super) fn duplicate_query(&mut self, cx: &mut Context<Self>) {
        let page = self.tools.pages.get_mut(&Usage).unwrap();
        let r = &mut page.report;
        let Some(index) = r.index.clone() else { return };
        let Some(v) = r.duplicates.as_mut() else {
            return;
        };
        if matches!(v.phase, Phase::Reading { .. }) {
            return;
        }
        r.q.text = page.text.clone();
        let q = r.q.clone();
        let matches = if let Phase::Done { groups, .. } = &v.phase {
            Some(groups.clone())
        } else {
            None
        };
        if matches.is_none() {
            v.phase = Phase::Planning;
            r.data = Default::default();
        }
        let min = LEVELS[v.level].1;
        r.notice.clear();
        r.selection.clear();
        r.engaged = false;
        r.action = Default::default();
        r.pending = true;
        r.query = Default::default();
        let ticket = Arc::downgrade(&r.query);
        let active = ticket.clone();
        let start = Instant::now();
        let job = cx.background_executor().spawn(async move {
            let live = || active.strong_count() > 0;
            if let Some(groups) = matches {
                let display = groups.visible(&index, &q, live);
                Phase::Done { groups, display }
            } else if !live() || !prefetch::local_volume(&index.root) {
                Phase::Error("Content comparison is available on local SSDs only".into())
            } else {
                match index.candidates(&q, min, live) {
                    Ok(set) => Phase::Ready(set),
                    Err(e) => Phase::Error(e.to_string()),
                }
            }
        });
        cx.spawn(async move |view, cx| {
            let mut phase = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let page = s.tools.pages.get_mut(&Usage).unwrap();
                let r = &mut page.report;
                let Some(v) = r.duplicates.as_mut() else {
                    return;
                };
                r.data = Rows::list(match &mut phase {
                    Phase::Ready(plan) => plan.rows(),
                    Phase::Done { display, .. } => std::mem::take(&mut display.ids),
                    _ => Vec::new(),
                });
                r.engaged = false;
                r.selection.clear();
                page.selected = 0;
                page.scroll.scroll_to_item(0, ScrollStrategy::Top);
                v.phase = phase;
                r.pending = false;
                r.elapsed = start.elapsed();
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn read_duplicates(&mut self, cx: &mut Context<Self>) {
        let page = self.tools.pages.get_mut(&Usage).unwrap();
        let r = &mut page.report;
        let Some(index) = r.index.clone() else { return };
        let Some(v) = r.duplicates.as_mut() else {
            return;
        };
        if !matches!(&v.phase,Phase::Ready(p) if p.len()>0) || page.text != r.q.text {
            return;
        }
        let Phase::Ready(plan) = std::mem::replace(&mut v.phase, Phase::Planning) else {
            return;
        };
        let meter = Arc::new(Meter::default());
        v.phase = Phase::Reading {
            meter: meter.clone(),
            count: plan.len(),
            start: Instant::now(),
        };
        r.notice.clear();
        r.engaged = false;
        r.selection.clear();
        r.action = Default::default();
        v.scope = r.q.text.clone();
        r.query = Default::default();
        r.pending = true;
        let ticket = Arc::downgrade(&r.query);
        let active = ticket.clone();
        let refresh = ticket.clone();
        let job = cx
            .background_executor()
            .spawn(async move { index.compare_files(plan, &meter, || active.strong_count() > 0) });
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(130))
                    .await;
                if refresh.strong_count() == 0 || view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let r = &mut s.tools.pages.get_mut(&Usage).unwrap().report;
                let Some(v) = r.duplicates.as_mut() else {
                    return;
                };
                r.query = Default::default();
                r.pending = false;
                match result {
                    Err(e) => v.phase = Phase::Error(format!("{e:#}")),
                    Ok(matches) => {
                        v.phase = Phase::Done {
                            groups: Arc::new(matches),
                            display: Display::default(),
                        };
                        s.duplicate_query(cx);
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn plan_duplicates(&mut self, level: usize, cx: &mut Context<Self>) {
        let Some(v) = self
            .tools
            .pages
            .get_mut(&Usage)
            .and_then(|p| p.report.duplicates.as_mut())
        else {
            return;
        };
        v.level = level;
        v.phase = Phase::Planning;
        v.scope.clear();
        self.duplicate_query(cx);
    }
    pub(super) fn duplicate_bar(&self, r: &Report, width: f32, cx: &Context<Self>) -> Div {
        let v = r.duplicates.as_ref().unwrap();
        let mut controls = bar().flex_wrap();
        if matches!(v.phase, Phase::Planning | Phase::Ready(_) | Phase::Error(_)) {
            for (level, (title, _)) in LEVELS.into_iter().enumerate() {
                controls = controls.child(
                    action(("duplicate-size", level), title, level == v.level)
                        .on_activate(cx.listener(move |s, _, _, cx| s.plan_duplicates(level, cx))),
                );
            }
        }
        match &v.phase {
            Phase::Planning => controls.child(small("Checking file sizes…")),
            Phase::Error(message) => controls.child(small(message.clone())),
            Phase::Ready(plan) => {
                if plan.len() == 0 {
                    return controls.child(small("No files of matching size"));
                }
                let hint = "Read the listed candidates to compare their contents. Hard links and very sparse images are skipped.";
                controls
                    .child(
                        small(format!("{} candidates ({})", plan.len(), bytes(plan.bytes))).ml_1(),
                    )
                    .child(div().flex_1())
                    .child(
                        action("check-matches", "Compare contents", true)
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                            })
                            .on_activate(cx.listener(|s, _, _, cx| s.read_duplicates(cx))),
                    )
            }
            Phase::Reading {
                meter: progress,
                count,
                start,
            } => {
                let n = progress.tested.load(Ordering::Relaxed);
                let read = progress.read.load(Ordering::Relaxed);
                let amount = bytes(read);
                let rate = bytes((read as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64);
                let level = v.level;
                controls
                    .child(small(format!(
                        "Compared {n} of {count} files, {amount} read at {rate}/s"
                    )))
                    .child(div().flex_1())
                    .child(
                        action("stop-compare", "Cancel", false).on_activate(
                            cx.listener(move |s, _, _, cx| s.plan_duplicates(level, cx)),
                        ),
                    )
            }
            Phase::Done { groups, display } => {
                let level = v.level;
                let n = display.groups.len();
                let summary = match n {
                    0 if groups.groups.is_empty() => "No duplicates found".into(),
                    0 => "No matching groups".into(),
                    _ => format!(
                        "{n} {} ({} files), {} recoverable",
                        if n == 1 { "group" } else { "groups" },
                        r.data.len(),
                        bytes(display.extra)
                    ),
                };
                let mut note = String::new();
                if groups.skipped != 0 {
                    note.push_str(&format!("{} skipped", groups.skipped))
                }
                if !v.scope.trim().is_empty() {
                    note.push_str(&format!("  Filtered by {}", v.scope))
                }
                controls
                    .child(small(summary).text_color(rgb(palette().text)))
                    .when(width > 610., |d| {
                        d.child(small(note).flex_1().truncate().ml_2())
                    })
                    .child(pill(
                        "duplicate-again",
                        "New comparison",
                        cx,
                        move |s, _, cx| s.plan_duplicates(level, cx),
                    ))
            }
        }
    }
}
