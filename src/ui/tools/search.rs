use super::*;
mod actions;
mod content;
mod duplicates;
mod filters;
mod scope;
mod selection;
pub(crate) use selection::Batch;
use selection::Selection;
mod space_map;
use crate::catalog::{self, Catalog, Query, Results, Sort as Order};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Snapshot {
    index: Arc<Catalog>,
    pub(super) status: String,
    watch_since: Option<std::time::SystemTime>,
    save: bool,
}

#[derive(Default)]
pub(super) struct Report {
    root: PathBuf,
    requested: Option<PathBuf>,
    index: Option<Arc<Catalog>>,
    next: Option<Arc<Catalog>>,
    watch: Option<Arc<catalog::live::Subscription>>,
    coverage: Option<(usize, usize)>,
    data: Results,
    duplicates: Option<Box<duplicates::View>>,
    content: Option<Box<content::View>>,
    areas: Vec<catalog::Area>,
    expanded: std::collections::HashSet<PathBuf>,
    keep_selection: bool,
    hide_map: bool,
    hot_area: Option<(usize, Option<usize>)>,
    filters: bool,
    q: Query,
    ticket: Arc<()>,
    pub(super) action: Arc<()>,
    engaged: bool,
    selection: Selection,
    notice: String,
    query: Arc<()>,
    progress: Option<Arc<AtomicUsize>>,
    warning: bool,
    pub(super) status: String,
    elapsed: Duration,
    pending: bool,
}
fn items(n: usize) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{n} items")
    }
}
impl Browser {
    pub(super) fn scan_index(
        &mut self,
        k: Kind,
        root: PathBuf,
        allow_slow: bool,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        self.scan_at(k, root, allow_slow, refresh, None, cx)
    }
    fn scan_at(
        &mut self,
        k: Kind,
        root: PathBuf,
        allow_slow: bool,
        refresh: bool,
        requested: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let r = &mut self.tools.pages.get_mut(&k).unwrap().report;
        r.leave_duplicates();
        if let Some(view) = &mut r.content {
            view.reset();
            view.requested = false;
        }
        if r.root != root {
            *r = Report {
                content: r.content.take(),
                root: root.clone(),
                q: Query {
                    sort: if k == Usage {
                        Order::Largest
                    } else {
                        Order::Relevance
                    },
                    disk: k == Usage,
                    recursive: k == Search,
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        r.requested = requested;
        r.warning = false;
        if !refresh {
            // Share a scan even when the second tab opens before the first
            // finishes. Closing either subscriber leaves the other one live.
            let other = if k == Search { Usage } else { Search };
            let shared = self
                .tools
                .pages
                .get(&other)
                .map(|p| &p.report)
                .filter(|r| {
                    r.root == root
                        && (r.progress.is_some() || r.index.is_some() || r.next.is_some())
                })
                .map(|r| {
                    (
                        r.ticket.clone(),
                        r.progress.clone(),
                        r.next.clone().or_else(|| r.index.clone()),
                        r.watch.clone(),
                        r.coverage,
                        r.status.clone(),
                    )
                });
            let r = &mut self.tools.pages.get_mut(&k).unwrap().report;
            if let Some((ticket, progress, index, watch, coverage, status)) = shared {
                r.ticket = ticket;
                r.progress = progress;
                r.next = index;
                r.watch = watch;
                r.coverage = coverage;
                r.status = status;
            }
            if r.index.is_some() || r.next.is_some() || r.progress.is_some() {
                r.q.parent = 0;
                r.areas.clear();
                r.data = Default::default();
                self.query_index(k, cx);
                cx.notify();
                return;
            }
        }
        let progress = Arc::new(AtomicUsize::default());
        let active = Arc::new(());
        for page in self
            .tools
            .pages
            .values_mut()
            .filter(|p| p.report.root == root)
        {
            let r = &mut page.report;
            r.ticket = active.clone();
            r.progress = Some(progress.clone());
            r.watch = None;
            r.coverage = None;
            r.warning = false;
            r.status.clear();
        }
        let ticket = Arc::downgrade(&active);
        let live = ticket.clone();
        let save = self.settings.index_home && root == home();
        let job = cx.background_executor().spawn(async move {
            let start = Instant::now();
            let now = std::time::SystemTime::now();
            let local = prefetch::local_volume(&root);
            if !local && !allow_slow {
                return Ok::<_, anyhow::Error>(None);
            }
            if save
                && local
                && !refresh
                && let Ok((c, since)) = Catalog::load()
            {
                let age = since.elapsed().unwrap_or_default();
                return Ok(Some(Snapshot {
                    index: Arc::new(c),
                    status: format!("Cached · {} min old", age.as_secs() / 60),
                    watch_since: Some(since),
                    save: false,
                }));
            }
            let index = Catalog::scan(&root, &progress, || live.strong_count() > 0)?;
            let status = format!("Scanned in {:.2} s", start.elapsed().as_secs_f32());
            Ok(Some(Snapshot {
                index: Arc::new(index),
                status,
                watch_since: local.then_some(now),
                save: local && save,
            }))
        });
        let poll = ticket.clone();
        cx.spawn(async move |this, cx| {
            while poll.strong_count() > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if !this
                    .update(cx, |s, cx| {
                        let pending = s.tools.pages.values().any(|p| {
                            p.report.progress.is_some()
                                && poll.ptr_eq(&Arc::downgrade(&p.report.ticket))
                        });
                        if pending {
                            cx.notify()
                        }
                        pending
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let Some(active) = ticket.upgrade() else {
                return;
            };
            let mut feed = None;
            let mut watch = None;
            if let Ok(Some(snapshot)) = &result
                && let Some(since) = snapshot.watch_since
                && !snapshot.index.truncated
                && let Ok((handle, rx)) = catalog::live::follow(snapshot.index.clone(), since)
            {
                watch = Some(handle);
                feed = Some(rx);
            }
            let _ = this.update(cx, |s, cx| {
                for key in [Search, Usage] {
                    let Some(r) = s.tools.pages.get_mut(&key).map(|p| &mut p.report) else {
                        continue;
                    };
                    if !Arc::ptr_eq(&active, &r.ticket) {
                        continue;
                    }
                    r.progress = None;
                    match &result {
                        Ok(Some(snapshot)) => {
                            r.status = snapshot.status.clone();
                            r.watch = watch.clone();
                            r.next = Some(snapshot.index.clone());
                            if r.duplicates.is_none() && !r.content_snapshot() {
                                s.query_index(key, cx);
                            }
                        }
                        Ok(None) => r.warning = true,
                        Err(e) => r.status = format!("{e:#}"),
                    }
                }
                cx.notify();
            });
            drop(watch);
            drop(active);
            // Publish the first query and attach watches before compressing
            // a potentially large snapshot. Never hold up live updates on I/O.
            if let Some(Snapshot {
                index,
                watch_since: Some(since),
                save: true,
                ..
            }) = result.ok().flatten()
            {
                let saving = ticket.clone();
                let target = this.clone();
                let job = cx
                    .background_executor()
                    .spawn(async move { index.save(since) });
                cx.spawn(async move |cx| {
                    if let Err(e) = job.await {
                        let _ = target.update(cx, |s, cx| {
                            for page in s.tools.pages.values_mut() {
                                if saving.ptr_eq(&Arc::downgrade(&page.report.ticket)) {
                                    page.report.status = format!("Cache unavailable · {e}");
                                }
                            }
                            cx.notify()
                        });
                    }
                })
                .detach();
            }
            let Some(rx) = feed else { return };
            while let Ok(availability) = rx.recv().await {
                let Some(active) = ticket.upgrade() else {
                    break;
                };
                if this
                    .update(cx, |s, cx| {
                        for key in [Search, Usage] {
                            let Some(r) = s.tools.pages.get_mut(&key).map(|p| &mut p.report) else {
                                continue;
                            };
                            if !Arc::ptr_eq(&active, &r.ticket) {
                                continue;
                            }
                            match &availability {
                                Ok(change) => {
                                    r.coverage = Some((change.watched, change.directories));
                                    if !r
                                        .next
                                        .as_ref()
                                        .or(r.index.as_ref())
                                        .is_some_and(|old| Arc::ptr_eq(old, &change.index))
                                    {
                                        r.next = Some(change.index.clone());
                                        if r.duplicates.is_none() && !r.content_snapshot() {
                                            s.query_index(key, cx);
                                        }
                                    }
                                }
                                Err(e) => {
                                    r.watch = None;
                                    r.coverage = None;
                                    r.status = format!("Snapshot · {e} · F5 to refresh");
                                }
                            }
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify()
    }
    pub(super) fn query_index(&mut self, k: Kind, cx: &mut Context<Self>) {
        let Some(p) = self.tools.pages.get_mut(&k) else {
            return;
        };
        let r = &mut p.report;
        if r.duplicates.is_some() {
            self.duplicate_query(cx);
            return;
        }
        let content = r.content.as_mut().map(|view| {
            view.reset();
            if p.text != r.q.text {
                view.requested = false;
            }
            view.options.caches
        });
        let preserve = (std::mem::take(&mut r.keep_selection)
            || r.next.is_some() && r.index.is_some() && r.q.text == p.text)
            && content.is_none();
        let expanded = r.expanded.clone();
        if !preserve {
            r.selection.clear();
            r.notice.clear();
            r.engaged = false;
            r.action = Default::default();
        }
        r.q.text = p.text.clone();
        r.query = Arc::new(());
        let Some(index) = r.next.clone().or_else(|| r.index.clone()) else {
            return;
        };
        let mut q = r.q.clone();
        if k == Search && q.text.trim().is_empty() {
            q.recursive = false
        }
        let requested = r.requested.clone();
        let parent = if r.next.is_some() && q.parent != 0 {
            r.index.as_ref().map(|c| c.path(q.parent))
        } else {
            None
        };
        let choice = Arc::downgrade(&r.action);
        let held = r.selection.remember(&r.index, &r.data, p.selected);
        let selected = if preserve && held.is_none() {
            r.data
                .ids
                .get(p.selected)
                .and_then(|&i| r.index.as_ref().map(|c| c.path(i as usize)))
        } else {
            None
        };
        r.pending = true;
        let ticket = Arc::downgrade(&r.query);
        cx.spawn(async move |this, cx| {
            if !q.text.is_empty() && !preserve {
                cx.background_executor()
                    .timer(Duration::from_millis(3))
                    .await;
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let live = ticket.clone();
            let (data, areas, index, parent, selection, marks, time, missing, content_bytes) = cx
                .background_executor()
                .spawn(async move {
                    if let Some(path) = requested {
                        let Some(id) = index.locate(&path).filter(|&i| index.rows[i].dir()) else {
                            return (
                                Results::default(),
                                vec![],
                                index,
                                0,
                                None,
                                Selection::default(),
                                Duration::ZERO,
                                Some(path),
                                0,
                            );
                        };
                        q.parent = id;
                    } else if let Some(path) = parent {
                        q.parent = path
                            .ancestors()
                            .find_map(|p| index.locate(p).filter(|&i| index.rows[i].dir()))
                            .unwrap_or(0)
                    }
                    let start = Instant::now();
                    let active = || live.strong_count() > 0;
                    let mut content_bytes = 0;
                    let (data, areas) = if let Some(caches) = content {
                        let (data, bytes) = index.content_plan(&q, caches, active);
                        content_bytes = bytes;
                        (data, vec![])
                    } else if k == Usage {
                        index.usage(&q, &expanded, active)
                    } else {
                        (index.query(&q, active), vec![])
                    };
                    let (selected, marks) = if let Some(held) = held {
                        held.restore(&index, &data)
                    } else {
                        let selected = selected
                            .and_then(|path| index.locate(&path))
                            .and_then(|id| data.ids.iter().position(|&i| i as usize == id));
                        (selected, Selection::default())
                    };
                    (
                        data,
                        areas,
                        index,
                        q.parent,
                        selected,
                        marks,
                        start.elapsed(),
                        None,
                        content_bytes,
                    )
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                if let Some(path) = missing {
                    // New, skipped, truncated or independently mounted. Start
                    // a separate scan with the usual slow-drive check.
                    s.scan_index(k, path, false, false, cx);
                    return;
                }
                let p = s.tools.pages.get_mut(&k).unwrap();
                let r = &mut p.report;
                // A click or a new range can race the old snapshot's remap.
                // Rebase that newer choice before replacing the visible rows.
                if preserve && choice.strong_count() == 0 {
                    r.keep_selection = true;
                    s.query_index(k, cx);
                    return;
                }
                r.requested = None;
                r.index = Some(index);
                r.next = None;
                r.q.parent = parent;
                if let Some(v) = &mut r.content {
                    v.bytes = content_bytes;
                }
                r.data = data;
                r.selection = marks;
                r.areas = areas;
                r.hot_area = None;
                r.pending = false;
                r.elapsed = time;
                if preserve {
                    p.selected = selection
                        .unwrap_or_else(|| p.selected.min(r.data.ids.len().saturating_sub(1)));
                } else {
                    p.selected = 0;
                    p.scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
                if k == Search && r.content.as_ref().is_some_and(|v| v.requested) {
                    s.run_requested_content(cx);
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }

    fn open_result(
        &mut self,
        k: Kind,
        id: usize,
        reveal: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.tools.pages.get_mut(&k) else {
            return;
        };
        let r = &mut p.report;
        let Some(index) = &r.index else { return };
        if id >= index.rows.len() {
            return;
        }
        let dir = index.rows[id].dir();
        if k == Usage && dir && !reveal {
            r.leave_duplicates();
            if let Some(view) = &mut r.content {
                view.reset();
            }
            r.q.parent = id;
            r.areas.clear();
            r.data = Default::default();
            p.input.update(cx, |i, cx| i.set_value("", w, cx));
            p.text.clear();
            self.query_index(k, cx);
            self.tools.focus(k, w, cx);
        } else {
            let path = index.path(id);
            self.index_action(
                k,
                path,
                if dir && !reveal { Location } else { Other },
                w,
                cx,
            );
        }
    }
    fn toggle_branch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let r = &mut self.tools.pages.get_mut(&Usage).unwrap().report;
        if !r.expanded.remove(&path) {
            r.expanded.insert(path);
        }
        r.keep_selection = true;
        self.query_index(Usage, cx);
    }
    pub(super) fn edit_result_query(&mut self, k: Kind, cx: &mut Context<Self>) {
        self.clear_results(k, cx);
        self.tools.pages.get_mut(&k).unwrap().report.engaged = false;
    }
    pub(super) fn clear_results(&mut self, k: Kind, cx: &mut Context<Self>) -> bool {
        let r = &mut self.tools.pages.get_mut(&k).unwrap().report;
        if r.selection.count() == 0 {
            return false;
        }
        r.selection.clear();
        r.notice.clear();
        r.action = Default::default();
        cx.notify();
        true
    }

    pub(super) fn index_key(
        &mut self,
        k: Kind,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let p = self.tools.pages.get_mut(&k).unwrap();
        let r = &mut p.report;
        let n = r.data.ids.len();
        p.selected = p.selected.min(n.saturating_sub(1));
        match key {
            "f11"
                if self
                    .tools
                    .inspect
                    .as_ref()
                    .is_some_and(|(origin, _)| *origin == k) =>
            {
                self.toggle_full(w, cx)
            }
            "a" if m.control && n > 0 && (r.engaged || p.text.is_empty()) && !r.pending => {
                p.select_results();
                cx.notify();
            }
            "a" if m.control => {
                r.engaged = false;
                return false;
            }
            "c" if m.control && r.selection.count() > 1 => {
                if let Some(batch) = r.batch(k, false) {
                    self.apply_result_batch(batch, if m.shift { CopyPath } else { Copy }, w, cx)
                }
            }
            "enter" if m.alt && r.selection.count() > 1 => {
                if let Some(batch) = r.batch(k, false) {
                    self.apply_result_batch(batch, Properties, w, cx)
                }
            }
            "up" | "down" | "pageup" | "pagedown" if n > 0 => {
                let next = match key {
                    "up" => p.selected.saturating_sub(1),
                    "pageup" => p.selected.saturating_sub(15),
                    "pagedown" => (p.selected + 15).min(n - 1),
                    _ => (p.selected + 1).min(n - 1),
                };
                p.pick_result(next, m.shift && m.control, m.shift);
                let r = &mut p.report;
                p.scroll.scroll_to_item(p.selected, ScrollStrategy::Nearest);
                if let Some((from, e)) = self.tools.inspect.as_ref()
                    && *from == k
                    && let Some(index) = &r.index
                {
                    let path = index.path(r.data.ids[p.selected] as usize);
                    if path != e.path {
                        self.index_action(k, path, Info, w, cx)
                    }
                }
                cx.notify()
            }
            "left" | "right"
                if k == Usage && !r.q.files_only && p.text.is_empty() && !r.pending && n > 0 =>
            {
                let index = r.index.as_ref().unwrap();
                let id = r.data.ids[p.selected.min(n - 1)] as usize;
                r.selection.clear();
                r.engaged = true;
                r.action = Default::default();
                r.notice.clear();
                cx.notify();
                let path = index.path(id);
                let right = key == "right";
                if index.rows[id].dir()
                    && index.rows[id].count(id) > 0
                    && r.expanded.contains(&path) != right
                {
                    self.toggle_branch(path, cx);
                } else if !right && index.parent(id) != r.q.parent {
                    if let Some(i) = r.data.ids[..p.selected]
                        .iter()
                        .rposition(|&n| n as usize == index.parent(id))
                    {
                        p.selected = i;
                        p.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                } else if right
                    && r.data
                        .ids
                        .get(p.selected + 1)
                        .is_some_and(|&i| index.parent(i as usize) == id)
                {
                    p.selected += 1;
                    p.scroll.scroll_to_item(p.selected, ScrollStrategy::Nearest);
                    cx.notify();
                }
            }
            "enter" if !r.pending && n > 0 => {
                let id = r.data.ids[p.selected.min(n - 1)] as usize;
                if m.alt || m.shift {
                    let path = r.index.as_ref().unwrap().path(id);
                    self.index_action(k, path, if m.alt { Properties } else { Open }, w, cx);
                } else {
                    self.open_result(k, id, m.control, w, cx)
                }
            }
            "space"
                if n > 0
                    && !r.pending
                    && (r.engaged || p.text.is_empty() || m.control || m.shift) =>
            {
                let path = r
                    .index
                    .as_ref()
                    .unwrap()
                    .path(r.data.ids[p.selected.min(n - 1)] as usize);
                self.index_action(k, path, if m.shift { PinPreview } else { Info }, w, cx);
            }
            "c" if m.control && !m.shift && n > 0 && (r.engaged || p.text.is_empty()) => {
                let path = r
                    .index
                    .as_ref()
                    .unwrap()
                    .path(r.data.ids[p.selected.min(n - 1)] as usize);
                self.index_action(k, path, Copy, w, cx);
            }
            "escape" | "backspace" if p.text.is_empty() && r.q.parent > 0 => {
                let id = r.index.as_ref().unwrap().parent(r.q.parent);
                if k == Search {
                    r.q.parent = id;
                    r.data = Default::default();
                    self.query_index(k, cx)
                } else {
                    self.open_result(k, id, false, w, cx)
                }
            }
            "escape" => self.layout_close(Item::Tool(k), w, cx),
            "f5" => {
                let root = r.root.clone();
                self.scan_index(k, root, false, true, cx)
            }
            "c" if m.control && m.shift && n > 0 => {
                let path = r
                    .index
                    .as_ref()
                    .unwrap()
                    .path(r.data.ids[p.selected.min(n - 1)] as usize);
                cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()))
            }
            _ => return false,
        }
        true
    }
    pub fn toggle_index(&mut self, cx: &mut Context<Self>) {
        self.settings.index_home = !self.settings.index_home;
        self.persist(cx);
        if !self.settings.index_home {
            cx.background_executor()
                .spawn(async { catalog::forget() })
                .detach();
        } else if let Some(key) = [Search, Usage].into_iter().find(|k| {
            self.tools
                .pages
                .get(k)
                .is_some_and(|p| p.report.root == home())
        }) {
            self.scan_index(key, home(), false, true, cx)
        }
    }
    pub(super) fn index_panel(&self, k: Kind, width: f32, w: &Window, cx: &Context<Self>) -> Div {
        let page = &self.tools.pages[&k];
        let r = &page.report;
        let palette = palette();
        let scope = r.scope();
        let progress = r.progress.is_some();
        let mut header = bar()
            .child(panel_input(&page.input).capture_any_mouse_down(
                cx.listener(move |s, _, _, cx| s.edit_result_query(k, cx)),
            ));
        if k == Search || width > 500. {
            header = header.child(
                action(("result-filters", k as usize), "Filters", r.filters).on_click(cx.listener(
                    move |s, _, w, cx| {
                        let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                        r.filters = !r.filters;
                        s.tools.focus(k, w, cx);
                        cx.notify();
                    },
                )),
            );
        }
        if width > 425. {
            for (i, (title, path)) in [
                ("Home", home()),
                ("Current", self.tab().path.clone()),
                ("Root", PathBuf::from("/")),
            ]
            .into_iter()
            .enumerate()
            {
                if i == 1 && (path == home() || path == std::path::Path::new("/")) {
                    continue;
                }
                header = header.child(
                    action(("scope", i), title, r.root == path && r.q.parent == 0).on_click(
                        cx.listener(move |s, _, w, cx| {
                            s.choose_scope(k, path.clone(), cx);
                            s.tools.focus(k, w, cx)
                        }),
                    ),
                );
            }
        }
        let root = r.root.clone();
        header = header.child(
            glyph(
                "refresh-index",
                if progress { "x" } else { "refresh-cw" },
                if progress {
                    "Stop scan"
                } else {
                    "Scan again    F5"
                },
            )
            .on_click(cx.listener(move |s, _, w, cx| {
                s.tools.focus(k, w, cx);
                if progress {
                    let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                    r.ticket = Arc::new(());
                    r.progress = None;
                    r.status = "Stopped".into();
                    cx.notify();
                } else {
                    s.scan_index(k, root.clone(), false, true, cx)
                }
            })),
        );
        let mut opts = bar();
        if k == Usage
            && r.q.parent != 0
            && let Some(index) = &r.index
        {
            let parent = index.parent(r.q.parent);
            opts =
                opts.child(glyph("up-dir", "arrow-up", "Parent folder").on_click(
                    cx.listener(move |s, _, w, cx| s.open_result(k, parent, false, w, cx)),
                ));
        }
        opts = opts.child(
            row()
                .id("edit-scope")
                .flex_1()
                .min_w_0()
                .h(dp(25.))
                .px_1()
                .gap_1()
                .cursor_text()
                .rounded(dp(4.))
                .hover(|d| d.bg(rgb(palette.hover)))
                .child(icon("folder-open", 14., palette.soft))
                .child(
                    small(scope.display().to_string())
                        .flex_1()
                        .text_ellipsis_start(),
                )
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new("Change folder    Ctrl+L").build(w, cx)
                })
                .on_click(cx.listener(move |s, _, w, cx| s.edit_scope(k, false, w, cx))),
        );
        if r.duplicates.is_some() {
            opts = opts.child(
                action("leave-duplicates", "Duplicates", true)
                    .child(icon("x", 13., palette.soft))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.close_duplicates(w, cx);
                    })),
            );
        } else if k == Usage {
            for (i, name) in ["Folders & files", "Largest files", "On disk"]
                .into_iter()
                .enumerate()
            {
                let on = match i {
                    0 => !r.q.files_only,
                    1 => r.q.files_only,
                    _ => r.q.disk,
                };
                opts = opts.child(action(("usage-options", i), name, on).on_click(cx.listener(
                    move |s, _, w, cx| {
                        s.tools.focus(k, w, cx);
                        let q = &mut s.tools.pages.get_mut(&k).unwrap().report.q;
                        if i == 2 {
                            q.disk = !on
                        } else {
                            q.files_only = i == 1;
                            q.recursive = i == 1;
                        }
                        s.query_index(k, cx)
                    },
                )));
            }
        } else {
            let enabled = self.settings.index_home;
            let label = match (enabled, self.prewarm.enabled) {
                (false, _) => "Keep Home index",
                (true, true) => "Home index · Background",
                (true, false) => "Home index · On demand",
            };
            opts=opts.child(action("cache",label,enabled).tooltip(move |w,cx|gpui::component::tooltip::Tooltip::new(if enabled{"Remove the saved Home index and stop scheduled scans"}else{"Save a private Home index on local SSDs. The background service refreshes it every six hours when enabled."}).build(w,cx)).on_click(cx.listener(|s,_,_,cx|s.toggle_index(cx))));
        }
        let mut main = col().child(header);
        if r.filters {
            main = main.child(self.index_filters(k, cx));
        }
        main = main.child(if page.fields.is_empty() {
            opts
        } else {
            self.scope_editor(k, cx)
        });
        if r.warning {
            let root = r.root.clone();
            main = main.child(
                bar()
                    .child(icon("alert", 16., 0xe9ad51))
                    .child(
                        div()
                            .flex_1()
                            .child("This may be a slow, remote or removable drive. Scan once?"),
                    )
                    .child(
                        action("allow-scan", "Scan once", true).on_click(cx.listener(
                            move |s, _, w, cx| {
                                s.scan_index(k, root.clone(), true, true, cx);
                                s.tools.focus(k, w, cx)
                            },
                        )),
                    ),
            );
        }
        let mut status = r.status.clone();
        if let Some((count, total)) = r.coverage {
            status.push_str(&format!(" · Live {count}/{total} folders"))
        } else if r.index.is_some() && r.watch.is_none() && !status.contains("Snapshot") {
            status.push_str(" · Snapshot")
        }
        if let Some(count) = &r.progress {
            status = format!("Scanning · {} items", count.load(Ordering::Relaxed))
        }
        if let Some(c) = &r.index {
            let total = c.bytes(r.q.parent, r.q.disk);
            let sort = r.q.sort;
            let height = self
                .workspace
                .rect(w, Item::Tool(k))
                .map_or(0., |r| r.h / units(1.));
            let room = height >= 410. && width >= 375.;
            if r.content.is_some() {
                main = main.child(self.content_bar(r, width, cx));
            } else if r.duplicates.is_some() {
                main = main.child(self.duplicate_bar(r, width, cx));
                status = if r.next.is_some() {
                    "Files changed · F5 to refresh".into()
                } else {
                    "Comparison snapshot · Hard links excluded".into()
                };
            } else {
                let mut titles =
                    bar().child(action("names", "Name", sort == Order::Name).on_click(
                        cx.listener(move |s, _, w, cx| {
                            s.tools.focus(k, w, cx);
                            let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                            r.q.sort = Order::Name;
                            r.keep_selection = r.engaged;
                            s.query_index(k, cx)
                        }),
                    ));
                if k == Usage && room {
                    titles = titles.child(action("usage-map", "Map", !r.hide_map).on_click(
                        cx.listener(|s, _, w, cx| {
                            let r = &mut s.tools.pages.get_mut(&Usage).unwrap().report;
                            r.hide_map = !r.hide_map;
                            s.tools.focus(Usage, w, cx);
                            cx.notify()
                        }),
                    ));
                }
                if k == Usage && !progress {
                    titles = titles.child(
                        action("duplicates", "Duplicates", false)
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new(
                                    "Find identical files on a local SSD",
                                )
                                .build(w, cx)
                            })
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.tools.focus(Usage, w, cx);
                                s.show_duplicates(cx);
                            })),
                    );
                }
                if k == Search {
                    titles = titles.child(
                        action("rank", "Best match", sort == Order::Relevance).on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.tools.focus(k, w, cx);
                                let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                                r.q.sort = Order::Relevance;
                                r.keep_selection = r.engaged;
                                s.query_index(k, cx)
                            }),
                        ),
                    );
                }
                if k == Search {
                    titles = titles.child(
                        action("find-in-files", "Contents", false)
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new(
                                    "Find text inside files    Ctrl+G",
                                )
                                .build(w, cx)
                            })
                            .on_click(cx.listener(|s, _, w, cx| s.open_contents(w, cx))),
                    );
                }
                titles = titles
                    .child(div().flex_1())
                    .child(small(items(r.data.total)));
                if k == Usage {
                    titles = titles.child(small(bytes(total)).ml_2())
                }
                main = main.child(
                    titles.child(
                        action(
                            "size-order",
                            match sort {
                                Order::Largest => "Size ↓",
                                Order::Smallest => "Size ↑",
                                _ => "Size",
                            },
                            matches!(sort, Order::Largest | Order::Smallest),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.tools.focus(k, w, cx);
                            let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                            r.keep_selection = r.engaged;
                            r.q.sort = if sort == Order::Largest {
                                Order::Smallest
                            } else {
                                Order::Largest
                            };
                            s.query_index(k, cx)
                        })),
                    ),
                );
            }
            if r.data.total > r.data.ids.len() {
                status.push_str(&format!(" · Best {}", r.data.ids.len()))
            }
            if c.skipped > 0 {
                status.push_str(&format!(" · {} skipped", c.skipped))
            }
            if c.truncated {
                status.push_str(" · Partial index (memory limit)")
            }
            let map = (k == Usage && room && !r.hide_map && !r.areas.is_empty())
                .then(|| self.usage_map(width, (height * 0.25).clamp(98., 235.), c, r, cx));
            let c = c.clone();
            let disk = r.q.disk;
            let list = self.tool_list(k, r.data.ids.len(), cx, move |s, i, _, cx| {
                let p = &s.tools.pages[&k];
                if p.report
                    .index
                    .as_ref()
                    .is_none_or(|next| !Arc::ptr_eq(&c, next))
                {
                    return div().into_any_element();
                }
                let Some(&id) = p.report.data.ids.get(i) else {
                    return div().into_any_element();
                };
                let id = id as usize;
                let Some(rec) = c.rows.get(id) else {
                    return div().into_any_element();
                };
                let dir = rec.dir();
                let size = c.bytes(id, disk);
                let path = c.path(id);
                let fraction = (size as f64 / total.max(1) as f64) as f32;
                let copy = path.clone();
                let tree = k == Usage && !p.report.q.files_only && p.text.is_empty();
                let name = detail::single_line(c.name(id).to_string_lossy().into_owned());
                let entry = Entry::draft(path.parent().unwrap_or(&path), &name, dir);
                let mut d =
                    row()
                        .id(("index-hit", i))
                        .w(dp(width))
                        .h(dp(29.))
                        .px_2()
                        .pr_3()
                        .gap_2()
                        .cursor_pointer()
                        .when(i == p.selected || p.report.selection.includes(i), |d| {
                            d.bg(s.tint())
                        })
                        .when(
                            k == Usage && !p.report.hide_map && !p.report.areas.is_empty(),
                            |d| {
                                let area = p.report.map_id(&c, id);
                                d.when(p.report.hot_area.map(|h| h.0) == Some(area), |d| {
                                    d.bg(rgb(palette.accent).opacity(0.23))
                                })
                                .on_hover(space_map::hover(cx.weak_entity(), area, Some(id)))
                            },
                        )
                        .hover(|d| d.bg(rgb(palette.hover)))
                        .when_some(p.report.duplicate_group(i), |d, (group, range)| {
                            let title = format!("#{}  ×{}", group + 1, range.len());
                            let prior = range.start;
                            let last = range.end - 1;
                            let tone = if group % 2 == 0 {
                                palette.accent
                            } else {
                                0x669e99
                            };
                            d.border_l_2().border_color(rgb(tone)).child(
                                action(("select-copy-group", i), title, false)
                                    .w(dp(73.))
                                    .justify_center()
                                    .tooltip(|w, cx| {
                                        gpui::component::tooltip::Tooltip::new(
                                            "Select this group of identical files",
                                        )
                                        .build(w, cx)
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |s, _, w, cx| {
                                            cx.stop_propagation();
                                            let Some(p) = s.tools.pages.get_mut(&Usage) else {
                                                return;
                                            };
                                            if p.report.duplicate_group(i).is_none_or(|(j, r)| {
                                                j != group || r.start != prior || r.end != last + 1
                                            }) {
                                                return;
                                            }
                                            p.pick_result(prior, false, false);
                                            p.pick_result(last, false, true);
                                            s.tools.focus(Usage, w, cx);
                                            cx.notify();
                                        }),
                                    ),
                            )
                        })
                        .when(tree, |d| {
                            let mut depth = 0;
                            let mut parent = c.parent(id);
                            while parent != p.report.q.parent && parent != 0 && depth < 10 {
                                depth += 1;
                                parent = c.parent(parent)
                            }
                            let d = d.pl(dp(6. + (depth as f32 * 15.).min(width * 0.2)));
                            if dir && rec.count(id) > 0 {
                                let target = path.clone();
                                let open = p.report.expanded.contains(&target);
                                d.child(
                                    button(("expand-tree", i))
                                        .size(dp(17.))
                                        .child(icon(
                                            if open {
                                                "chevron-down"
                                            } else {
                                                "chevron-right"
                                            },
                                            14.,
                                            palette.soft,
                                        ))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |s, _, w, cx| {
                                                cx.stop_propagation();
                                                s.tools
                                                    .pages
                                                    .get_mut(&Usage)
                                                    .unwrap()
                                                    .pick_result(i, false, false);
                                                s.tools.focus(Usage, w, cx);
                                                s.toggle_branch(target.clone(), cx)
                                            }),
                                        ),
                                )
                            } else {
                                d.child(div().w(dp(17.)).flex_shrink_0())
                            }
                        })
                        .map(|d| {
                            let target = path.clone();
                            let middle = path.clone();
                            d.on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |s, _, w, cx| {
                                    let p = s.tools.pages.get_mut(&k).unwrap();
                                    if p.report.data.ids.get(i) != Some(&(id as u32)) {
                                        return;
                                    }
                                    if p.report.selection.includes(i) {
                                        p.selected = i;
                                        if let Some(batch) = p.report.batch(k, true) {
                                            s.tools.focus(k, w, cx);
                                            s.batch_context(batch, w, cx);
                                            cx.stop_propagation();
                                            return;
                                        }
                                    }
                                    p.pick_result(i, false, false);
                                    s.tools.focus(k, w, cx);
                                    s.index_action(k, target.clone(), Palette, w, cx)
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |s, _, w, cx| {
                                    s.index_action(k, middle.clone(), OpenTab, w, cx)
                                }),
                            )
                        })
                        .child(s.file_icon(&entry, 16.))
                        .child(div().truncate().flex_1().child(name));
                if let Some(hit) = p.report.content_hit(id as u32) {
                    let mut highlight = gpui::HighlightStyle::default();
                    highlight.color = Some(rgb(palette.text).into());
                    highlight.background_color = Some(rgb(s.accent()).opacity(0.38).into());
                    let label = StyledText::new(hit.excerpt.clone())
                        .with_highlights([(hit.highlight.clone(), highlight)]);
                    if width > 830. {
                        d = d.child(
                            small(path.parent().unwrap_or(&path).display().to_string())
                                .w(relative(0.18))
                                .text_ellipsis_start(),
                        );
                    }
                    d = d
                        .child(small(format!("L{}", hit.line)).text_color(rgb(s.accent())))
                        .child(
                            div()
                                .w(relative(0.43))
                                .min_w_0()
                                .text_size(text_dp(12.))
                                .text_color(rgb(palette.soft))
                                .truncate()
                                .child(label),
                        );
                } else if width > 515. {
                    if k == Usage && !p.report.q.files_only {
                        d = d.child(
                            small(if dir {
                                items(rec.count(id))
                            } else {
                                String::new()
                            })
                            .w(dp(91.))
                            .text_right(),
                        )
                    } else {
                        d = d.child(
                            small(path.parent().unwrap_or(&path).display().to_string())
                                .flex_1()
                                .text_ellipsis_start(),
                        );
                    }
                }
                if k == Usage && width > 350. && p.report.duplicates.is_none() {
                    d = d
                        .child(div().w(dp(92.)).child(meter(fraction, s.accent(), 6.)))
                        .child(
                            small(format!("{:.1}%", fraction * 100.))
                                .w(dp(48.))
                                .text_right(),
                        );
                }
                let preview = path.clone();
                let target = path.clone();
                let reveal = path.clone();
                let rendered = Arc::downgrade(&c);
                d.child(div().text_right().w(dp(85.)).child(bytes(size)))
                    .when(width >= 488., |d| {
                        d.child(
                            glyph(("see", i), "eye", "Preview    Ctrl+Space").on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    let p = s.tools.pages.get_mut(&k).unwrap();
                                    p.pick_result(i, false, false);
                                    s.index_action(k, preview.clone(), Info, w, cx)
                                }),
                            ),
                        )
                    })
                    .child(glyph(("copy", i), "copy", "Copy path").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                copy.display().to_string(),
                            ))
                        }),
                    ))
                    .child(
                        glyph(("show", i), "folder-open", "Show in containing folder")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.index_action(k, reveal.clone(), Other, w, cx)
                                }),
                            ),
                    )
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(path.display().to_string())
                            .build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, ev: &MouseDownEvent, w, cx| {
                            let Some(p) = s.tools.pages.get_mut(&k) else {
                                return;
                            };
                            if p.report
                                .index
                                .as_ref()
                                .is_none_or(|index| !rendered.ptr_eq(&Arc::downgrade(index)))
                                || p.report.data.ids.get(i) != Some(&(id as u32))
                            {
                                return;
                            }
                            let m = ev.modifiers;
                            p.pick_result(i, m.control, m.shift);
                            s.tools.focus(k, w, cx);
                            if m.control || m.shift {
                                cx.notify();
                                return;
                            }
                            if ev.click_count == 2 && !dir {
                                s.index_action(k, target.clone(), Open, w, cx)
                            } else if dir && (k == Usage || ev.click_count == 2) {
                                s.open_result(k, id, false, w, cx)
                            } else if s
                                .tools
                                .inspect
                                .as_ref()
                                .is_some_and(|(from, e)| *from == k && e.path != target)
                            {
                                s.index_action(k, target.clone(), Info, w, cx)
                            }
                            cx.notify()
                        }),
                    )
                    .into_any_element()
            });
            if r.data.ids.is_empty()
                && !r.pending
                && r.duplicates.is_none()
                && !r.content.as_ref().is_some_and(|v| v.running)
            {
                main = main.child(small("No matching items").m_3())
            }
            main = main.child(list).when_some(map, |d, v| d.child(v));
        } else {
            main = main.child(div().flex_1())
        }
        if !r.notice.is_empty() {
            status = r.notice.clone();
        }
        let mut bottom = bar();
        if r.selection.count() > 1 {
            bottom = bottom.child(
                small(format!("{} selected", r.selection.count())).text_color(rgb(palette.text)),
            );
            for (cmd, title) in [
                (Copy, "Copy"),
                (CopyPath, "Copy paths"),
                (Properties, "Properties"),
            ] {
                if cmd != Copy && width < 510. {
                    continue;
                }
                bottom = bottom.child(pill(
                    ("chosen", cmd as usize),
                    title,
                    cx,
                    move |s, w, cx| {
                        if let Some(batch) = s.tools.pages[&k].report.batch(k, false) {
                            s.apply_result_batch(batch, cmd, w, cx)
                        }
                    },
                ))
            }
            bottom = bottom.child(
                glyph("clear-results", "x", "Clear selection    Escape").on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.clear_results(k, cx);
                    },
                )),
            );
        }
        main.child(
            bottom.child(small(status).truncate().flex_1()).when_some(
                r.index
                    .as_ref()
                    .filter(|_| r.selection.count() == 0 || width > 900.),
                |d, c| {
                    d.child(small(format!(
                        "{} indexed · {} · {:.1} ms",
                        c.rows.len() - 1,
                        bytes(c.memory() as u64),
                        r.elapsed.as_secs_f64() * 1000.
                    )))
                },
            ),
        )
    }
}
