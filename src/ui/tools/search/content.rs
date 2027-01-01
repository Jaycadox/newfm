//! Keep find-in-files explicitly separate from live name filtering. A
//! filesystem event can supply a newer index but cannot start another read.
use super::*;
use crate::catalog::content::{self, Hit, Options, Progress};

pub(super) struct View {
    input: Entity<InputState>,
    pub options: Options,
    pub bytes: u64,
    ids: Option<Arc<Vec<u32>>>,
    meter: Arc<Progress>,
    hits: HashMap<u32, Hit>,
    started: Instant,
    pub running: bool,
    pub requested: bool,
    ticket: Arc<()>,
    message: String,
}
impl View {
    fn new(input: Entity<InputState>) -> Self {
        Self {
            input,
            options: Default::default(),
            bytes: 0,
            ids: None,
            meter: Default::default(),
            hits: HashMap::new(),
            started: Instant::now(),
            running: false,
            requested: false,
            ticket: Arc::new(()),
            message: String::new(),
        }
    }
    pub fn reset(&mut self) {
        self.ticket = Arc::new(());
        self.running = false;
        self.hits = HashMap::new();
        self.ids = None;
        self.message.clear();
    }
    fn summary(&self, rows: usize, pending: bool) -> String {
        if pending {
            return "Filtering names…".into();
        }
        if !self.message.is_empty() {
            return self.message.clone();
        }
        let Some(ids) = &self.ids else {
            return content::validate(rows, self.bytes).err().map_or_else(
                || {
                    let noun = if rows == 1 { "candidate" } else { "candidates" };
                    format!(
                        "{rows} {noun}  ·  {}  ·  UTF-8 files up to 8 MiB",
                        bytes(self.bytes)
                    )
                },
                |e| e.to_string(),
            );
        };
        let done = self.meter.checked.load(Ordering::Relaxed);
        let skipped = self.meter.skipped.load(Ordering::Relaxed);
        let noun = if rows == 1 { "match" } else { "matches" };
        let mut text = format!("{rows} {noun}  ·  {done} of {} checked", ids.len());
        if skipped != 0 {
            text.push_str(&format!("  ·  {skipped} skipped"));
        }
        if self.meter.full() {
            text.push_str("  ·  Result limit");
        }
        text
    }
}

impl Report {
    pub(in crate::ui::tools) fn content_focus(&self, w: &Window, cx: &App) -> bool {
        self.content
            .as_ref()
            .is_some_and(|v| v.input.read(cx).focus_handle(cx).is_focused(w))
    }
    pub(super) fn content_snapshot(&self) -> bool {
        self.content.as_ref().is_some_and(|v| v.ids.is_some())
    }
    pub(super) fn content_hit(&self, id: u32) -> Option<&Hit> {
        self.content.as_ref()?.hits.get(&id)
    }
}
impl Page {
    fn collect_hits(&mut self, result: Option<anyhow::Result<()>>) {
        let r = &mut self.report;
        let Some(view) = &mut r.content else {
            return;
        };
        for hit in view.meter.drain() {
            r.data.ids.push(hit.id);
            view.hits.insert(hit.id, hit);
        }
        r.data.total = r.data.ids.len();
        r.elapsed = view.started.elapsed();
        if let Some(result) = result {
            view.running = false;
            if let Err(e) = result {
                view.message = format!("{e:#}");
            }
        }
    }
}

impl Browser {
    pub(in crate::ui::tools) fn open_contents(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.tools.pages.get_mut(&Search) else {
            return;
        };
        if let Some(view) = &page.report.content {
            view.input.update(cx, |f, cx| {
                f.focus(w, cx);
                f.select_all(w, cx)
            });
            return;
        }
        let field = cx.new(|cx| InputState::new(w, cx).placeholder("Find text in files…"));
        cx.subscribe(&field, |s, field, ev, cx| {
            if !matches!(ev, EditEvent::Change) {
                return;
            }
            let Some(p) = s.tools.pages.get_mut(&Search) else {
                return;
            };
            let Some(v) = &mut p.report.content else {
                return;
            };
            if v.input != field {
                return;
            }
            v.requested = false;
            if v.ids.is_some() {
                s.query_index(Search, cx);
            }
            cx.notify();
        })
        .detach();
        page.report.content = Some(Box::new(View::new(field.clone())));
        field.update(cx, |f, cx| f.focus(w, cx));
        self.query_index(Search, cx);
        cx.notify();
    }
    pub(in crate::ui::tools) fn close_contents(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(page) = self.tools.pages.get_mut(&Search) else {
            return false;
        };
        if page.report.content.take().is_none() {
            return false;
        }
        self.tools.focus(Search, w, cx);
        self.query_index(Search, cx);
        true
    }
    pub(in crate::ui::tools) fn read_contents(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let page = self.tools.pages.get_mut(&Search).unwrap();
        let r = &mut page.report;
        let Some(v) = r.content.as_mut() else {
            return;
        };
        if v.running {
            self.query_index(Search, cx);
            return;
        }
        if v.input.read(cx).value().is_empty() {
            v.input.update(cx, |f, cx| f.focus(w, cx));
            return;
        }
        // A second explicit search consumes the newest inotify snapshot.
        // Wait for its candidate plan if the user pressed Enter mid-query.
        let newer = r.next.is_some();
        let ready = !r.pending && !newer && r.progress.is_none() && r.index.is_some();
        v.requested = true;
        self.tools.focus(Search, w, cx);
        if newer {
            self.query_index(Search, cx);
        } else if ready {
            self.run_requested_content(cx);
        }
    }
    pub(super) fn run_requested_content(&mut self, cx: &mut Context<Self>) {
        let page = self.tools.pages.get_mut(&Search).unwrap();
        let r = &mut page.report;
        let Some(v) = &mut r.content else {
            return;
        };
        if r.pending || r.progress.is_some() || !std::mem::take(&mut v.requested) {
            return;
        }
        let Some(index) = r.index.clone() else {
            return;
        };
        let term = v.input.read(cx).value().to_string();
        let count = v.ids.as_ref().map_or(r.data.ids.len(), |ids| ids.len());
        if let Err(e) = content::validate(count, v.bytes) {
            v.message = e.to_string();
            cx.notify();
            return;
        }
        let ids = v
            .ids
            .get_or_insert_with(|| Arc::new(std::mem::take(&mut r.data.ids)))
            .clone();
        r.data = Default::default();
        r.notice.clear();
        r.selection.clear();
        r.engaged = true;
        r.action = Default::default();
        page.selected = 0;
        page.scroll.scroll_to_item(0, ScrollStrategy::Top);
        v.started = Instant::now();
        v.running = true;
        v.hits.clear();
        v.message.clear();
        v.meter = Arc::default();
        v.ticket = Arc::default();
        let ticket = Arc::downgrade(&v.ticket);
        let live = ticket.clone();
        let meter = v.meter.clone();
        let options = v.options;
        let job = cx.background_executor().spawn(async move {
            index.search_text(&ids, &term, options, &meter, || live.strong_count() != 0)
        });
        let polling = ticket.clone();
        cx.spawn(async move |view, cx| {
            while polling.strong_count() != 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                if polling.strong_count() == 0
                    || !view
                        .update(cx, |s, cx| {
                            let Some(p) = s.tools.pages.get_mut(&Search) else {
                                return false;
                            };
                            if !p.report.content.as_ref().is_some_and(|v| v.running) {
                                return false;
                            }
                            p.collect_hits(None);
                            cx.notify();
                            true
                        })
                        .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() != 0 {
                let _ = view.update(cx, |s, cx| {
                    if let Some(p) = s.tools.pages.get_mut(&Search) {
                        p.collect_hits(Some(result));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify()
    }
    pub(super) fn content_bar(&self, r: &Report, width: f32, cx: &Context<Self>) -> Div {
        let v = r.content.as_ref().unwrap();
        let mut line = bar().child(panel_input(&v.input));
        let mut options = row().gap_1().flex_shrink_0();
        for (i, (title, hint, on)) in [
            ("Aa", "Match case", v.options.case),
            ("Word", "Match whole words", v.options.word),
            (".*", "Regular expression", v.options.regex),
            (
                "Caches",
                "Include .git, .cache, node_modules, target and other generated trees",
                v.options.caches,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            options = options.child(
                action(("content-opt", i), title, on)
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint).build(w, cx))
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        let Some(v) = &mut s.tools.pages.get_mut(&Search).unwrap().report.content
                        else {
                            return;
                        };
                        v.requested = false;
                        let o = &mut v.options;
                        match i {
                            0 => o.case = !o.case,
                            1 => o.word = !o.word,
                            2 => o.regex = !o.regex,
                            _ => o.caches = !o.caches,
                        }
                        v.input.update(cx, |f, cx| f.focus(w, cx));
                        if i == 3 || v.ids.is_some() {
                            s.query_index(Search, cx);
                        }
                        cx.notify()
                    })),
            );
        }
        let extra = if width >= 550. {
            line = line.child(options);
            None
        } else {
            Some(bar().child(options))
        };
        line = line
            .child(
                action(
                    "content-go",
                    if v.running { "Cancel" } else { "Search" },
                    true,
                )
                .on_activate(cx.listener(|s, _, w, cx| s.read_contents(w, cx))),
            )
            .child(
                glyph("close-contents", "x", "Close Find in files    Esc").on_activate(
                    cx.listener(|s, _, w, cx| {
                        s.close_contents(w, cx);
                    }),
                ),
            );
        let mut summary = v.summary(r.data.ids.len(), r.pending);
        if r.next.is_some() && v.ids.is_some() {
            summary.push_str("  ·  Files changed · F5 to refresh");
        }
        col()
            .flex_shrink_0()
            .child(line)
            .children(extra)
            .child(row().px_2().h(dp(24.)).child(small(summary).flex_1()))
    }
}

impl Tools {
    pub(in crate::ui) fn match_spot(&self, entry: &Entry) -> Option<content::Spot> {
        let (Search, source) = self.inspect.as_ref()? else {
            return None;
        };
        if source.path != entry.path {
            return None;
        }
        let page = self.pages.get(&Search)?;
        let r = &page.report;
        let id = *r.data.ids.get(page.selected)?;
        let hit = r.content_hit(id)?;
        (hit.stamp == entry.stamp && r.index.as_ref()?.path(id as usize) == entry.path)
            .then_some(hit.spot)
    }
}
