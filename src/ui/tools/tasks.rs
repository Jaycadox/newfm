use super::*;
use crate::monitor::{
    self, Control, Group, Grouping, Identity, Page as View, ProcessOrder as Order, Snapshot,
};
mod controls;
mod files;
mod hold;
mod inspector;
mod lists;
mod menu;
mod network;
pub(super) mod performance;
mod process;
mod threads;
use performance::History;
enum Review {
    Signal(Arc<[Identity]>, String, Control),
    Startup(monitor::Startup),
    Service(String, Box<runner::Plan>),
}
pub(super) struct Monitor {
    page: View,
    sample: Arc<Snapshot>,
    // Only previously displayed pages. A refresh replaces one Arc, and
    // returning from Performance never paints an empty process table.
    recent: [Option<Arc<Snapshot>>; View::ALL.len()],
    rows: Vec<monitor::Row>,
    hover: hold::Hold,
    matches: usize,
    history: History,
    activity: performance::Activity,
    resizing: Option<controls::Resize>,
    gpu_columns: (bool, bool),
    service: Option<(Identity, monitor::Service)>,
    power: Option<monitor::power::Access>,
    power_request: Option<Arc<()>>,
    specs: bool,
    facts: ScrollHandle,
    overview: ScrollHandle,
    metric: Option<performance::Focus>,
    connections_from: Option<(Identity, String)>,
    sockets: bool,
    owner_scope: Option<(Identity, String)>,
    drill: Option<threads::ThreadView>,
    files: Option<files::FileView>,
    sort: Order,
    reverse: bool,
    group: Grouping,
    branches: monitor::Branches,
    group_cursor: Option<Group>,
    selected: Option<Identity>,
    wanted: Option<(u32, Option<u64>)>,
    detail: Option<monitor::Detail>,
    details_ticket: Arc<()>,
    pause: bool,
    interval: u64,
    manual: bool,
    fresh: bool,
    pub(super) timer: Timer,
    review: Option<Armed<Review>>,
    message: String,
    core_grid: bool,
}
impl Default for Monitor {
    fn default() -> Self {
        Self {
            page: View::Processes,
            sample: Default::default(),
            recent: Default::default(),
            rows: vec![],
            hover: Default::default(),
            matches: 0,
            history: Default::default(),
            activity: Default::default(),
            resizing: None,
            gpu_columns: (false, false),
            service: None,
            power: None,
            power_request: None,
            specs: false,
            facts: Default::default(),
            overview: Default::default(),
            metric: None,
            connections_from: None,
            sockets: false,
            owner_scope: None,
            drill: None,
            files: None,
            sort: Order::Cpu,
            reverse: true,
            group: Grouping::Flat,
            branches: Default::default(),
            group_cursor: None,
            selected: None,
            wanted: None,
            detail: None,
            details_ticket: Default::default(),
            pause: false,
            interval: 1000,
            manual: true,
            fresh: true,
            timer: Default::default(),
            review: None,
            message: String::new(),
            core_grid: true,
        }
    }
}
impl Monitor {
    fn request(&mut self) {
        self.timer.reset();
        self.manual = true
    }
    fn filter(&mut self, q: &str, prefs: monitor::Categories) {
        self.update_rows(q, prefs, None)
    }
    fn update_rows(
        &mut self,
        q: &str,
        prefs: monitor::Categories,
        previous: Option<(&Snapshot, usize)>,
    ) {
        if self.page == View::Processes {
            let rows = monitor::arrange(
                &self.sample,
                q,
                self.group,
                self.sort,
                self.reverse,
                &self.branches,
                prefs,
            );
            self.matches = rows
                .iter()
                .filter(|r| !r.grouped() || !self.branches.open(r, &self.sample))
                .map(|r| r.count)
                .sum();
            self.rows = if let Some((last, end)) = previous {
                self.hover.update(
                    last,
                    std::mem::take(&mut self.rows),
                    &self.sample,
                    rows,
                    end,
                )
            } else {
                self.hover.clear();
                rows
            };
            if self.group_cursor.is_some()
                && self.cursor().is_none()
                && let Some(Group::App(id)) = self.group_cursor.take()
                && self
                    .sample
                    .processes
                    .get(&id.pid)
                    .is_some_and(|p| p.id == id)
                && self.rows.iter().any(|r| !r.grouped() && r.pid == id.pid)
            {
                self.selected = Some(id)
            }
        }
    }
    fn cursor(&self) -> Option<usize> {
        if let Some(group) = &self.group_cursor {
            return self
                .rows
                .iter()
                .position(|r| r.group.as_ref() == Some(group));
        }
        let id = self.selected?;
        self.rows
            .iter()
            .position(|r| r.pid == id.pid && !r.grouped() && self.sample.processes[&r.pid].id == id)
    }
}
impl Browser {
    pub(in crate::ui) fn application_mode(&mut self) {
        let v = &mut self.tools.tasks;
        v.group = if self.settings.group_by_application {
            Grouping::Apps
        } else {
            Grouping::Flat
        };
        v.group_cursor = None;
    }
    pub(in crate::ui) fn regroup_tasks(&mut self, cx: &mut Context<Self>) {
        let prefs = self.settings.task_groups();
        let v = &mut self.tools.tasks;
        if !prefs.kernel {
            v.branches.expanded.remove(&Group::Kernel);
        }
        if prefs.services == monitor::ServiceGroup::Off {
            v.branches.expanded.remove(&Group::Services);
        }
        if !prefs.workers {
            v.branches.expanded.retain(|g| !matches!(g, Group::Unit(_)));
        }
        if let Some(p) = v
            .selected
            .and_then(|id| v.sample.processes.get(&id.pid).filter(|p| p.id == id))
        {
            v.branches.reveal(p, prefs);
        }
        if let Some(page) = self.tools.pages.get_mut(&Tasks)
            && v.page == View::Processes
            && v.files.is_none()
            && v.drill.is_none()
        {
            v.filter(&page.text, prefs);
            page.selected = v.cursor().unwrap_or(0);
            page.scroll
                .scroll_to_item(page.selected, ScrollStrategy::Nearest);
        }
        self.persist(cx);
        cx.notify()
    }
    pub(super) fn poll_tasks(&mut self, cx: &mut Context<Self>) {
        if self.tools.tasks.page == View::Startup && self.tools.tasks.manual {
            self.load_timings(false, cx);
        }
        let v = &mut self.tools.tasks;
        let fixed = v.files.is_some() || v.page == View::Startup;
        if (!v.manual && (fixed || v.pause || v.review.is_some())) || !v.timer.ready(Tasks, cx) {
            return;
        }
        v.timer.pending = true;
        let last = v.sample.clone();
        let ticket = Arc::downgrade(&v.timer.ticket);
        let (page, selected, manual) = (v.page, v.selected, v.manual);
        let first = v.fresh;
        let scope = v.files.as_ref().map(|d| d.scope.clone());
        let graphics = page == View::Processes && v.drill.is_none() && scope.is_none();
        let energy = v.power.clone();
        let steam = self.steam.clone();
        let service = v.service.clone();
        let threads = v.drill.as_ref().map(|d| (d.owner, d.sample.clone()));
        v.manual = false;
        let result = cx.background_executor().spawn(async move {
            let mut sample = Snapshot::read(
                Some(&last),
                page,
                selected,
                manual && scope.is_none() && (!first || last.at.is_some()),
                energy.as_ref(),
                &steam,
            );
            if let Some((id, unit)) = service
                && let Some(p) = sample.processes.get_mut(&id.pid).filter(|p| p.id == id)
            {
                p.service = Some(unit);
            }
            if graphics {
                sample.gpu_processes(Some(&last));
            }
            let detail = sample.detail.take();
            let threads = threads.map(|(id, old)| monitor::Threads::read(id, old.as_deref()));
            let files =
                scope.map(|scope| monitor::open_files::OpenFiles::read(&scope, &sample.processes));
            (Arc::new(sample), detail, threads, files)
        });
        cx.spawn(async move |view, cx| {
            let (sample, detail, threads, files) = result.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let Some(page) = s.tools.pages.get_mut(&Tasks) else {
                    return;
                };
                let v = &mut s.tools.tasks;
                v.timer.pending = false;
                let interval = if v.page == View::Network {
                    v.interval.max(1000)
                } else {
                    v.interval
                };
                v.timer.due = Some(Instant::now() + Duration::from_millis(interval));
                if !manual && (v.pause || v.review.is_some()) {
                    return;
                }
                if graphics {
                    v.update_columns(&sample);
                    if (v.sort == Order::Gpu && !v.gpu_columns.0)
                        || (v.sort == Order::Vram && !v.gpu_columns.1)
                    {
                        v.sort = Order::Cpu;
                        v.reverse = true;
                    }
                }
                if sample.power.restricted && v.power.take().is_some() {
                    v.message =
                        "CPU power is unavailable. Reconnect the meter to try again.".into();
                }
                v.history.push(&sample);
                if v.files.is_none()
                    && v.drill.is_none()
                    && (v.page != View::Processes || v.service.is_none())
                {
                    v.recent[v.page as usize] = Some(sample.clone());
                }
                let previous = std::mem::replace(&mut v.sample, sample);
                v.fresh = false;
                if let Some((pid, start)) = v.wanted.take() {
                    v.selected = v
                        .sample
                        .processes
                        .get(&pid)
                        .map(|p| p.id)
                        .filter(|id| start.is_none_or(|value| id.start == value));
                    if v.selected.is_none() {
                        v.message = format!("Process {pid} has exited")
                    }
                }
                if let Some(id) = v.selected {
                    if v.sample.processes.get(&id.pid).is_none_or(|p| p.id != id) {
                        v.selected = None;
                        v.detail = None;
                        if !v.hover.active() {
                            v.message = format!("Process {} ended", id.pid)
                        }
                    } else if detail.as_ref().is_some_and(|d| d.id == id) {
                        v.detail = detail
                    }
                }
                if v.page == View::Processes {
                    v.branches.retain(&v.sample);
                }
                v.activity.observe(&v.sample, v.selected);
                if let Some(view) = &mut v.files {
                    if let Some(next) = files {
                        view.update(next, &page.text, &v.sample);
                    }
                    cx.notify();
                    return;
                }
                if let Some(drill) = &mut v.drill {
                    if let Some(next) = threads {
                        drill.update(next, &page.text);
                    }
                    cx.notify();
                    return;
                }
                let held =
                    (v.hover.menu_open() || v.hover.inside && !first && !manual).then(|| {
                        let h = page.scroll.0.borrow().base_handle.clone();
                        let end = (f32::from(h.bounds().size.height - h.offset().y) / units(26.))
                            .ceil() as usize;
                        (previous.as_ref(), end.saturating_add(1))
                    });
                v.update_rows(&page.text, s.settings.task_groups(), held);
                if let Some(i) = v.cursor() {
                    page.selected = i;
                    if manual {
                        page.scroll.scroll_to_item(i, ScrollStrategy::Nearest)
                    }
                    if let Some(id) = v.selected
                        && v.detail.is_none()
                    {
                        s.select_process(id, cx)
                    }
                }
                cx.notify()
            });
        })
        .detach()
    }
    fn task_page(&mut self, page: View, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        v.selected = None;
        v.group_cursor = None;
        v.wanted = None;
        v.detail = None;
        v.review = None;
        v.message.clear();
        if v.page != page || v.drill.is_some() || v.files.is_some() {
            v.service = None;
            if let Some(sample) = v.recent[page as usize].as_ref() {
                v.sample = sample.clone();
                v.fresh = false;
            } else {
                v.fresh = true;
            }
        }
        v.connections_from = None;
        v.owner_scope = None;
        v.resizing = None;
        if page != View::Performance {
            v.power = None;
            v.power_request = None;
        }
        v.metric = None;
        v.specs = false;
        v.facts.set_offset(Default::default());
        v.page = page;
        v.hover = Default::default();
        v.drill = None;
        v.files = None;
        v.activity = Default::default();
        v.filter("", self.settings.task_groups());
        v.request();
        self.tools.pages[&Tasks].input.update(cx, |i, cx| {
            i.set_placeholder(
                match page {
                    View::Processes => Tasks.placeholder(),
                    View::Performance => "Filter metrics…",
                    View::Network => "Filter connections or processes…",
                    View::Startup => "Filter startup entries…",
                },
                w,
                cx,
            )
        });
        self.set_tool_input(Tasks, String::new(), w, cx);
        self.reset_tool_position(Tasks);
        self.tools.focus(Tasks, w, cx);
        cx.notify()
    }
    pub(super) fn open_process(&mut self, pid: u32, w: &mut Window, cx: &mut Context<Self>) {
        self.prepare_tool(Tasks, Side::Tab, false, Link::Process(pid), w, cx);
        self.task_page(View::Processes, w, cx);
        let v = &mut self.tools.tasks;
        v.group = Grouping::Flat;
        v.wanted = Some((pid, None));
        let text = pid.to_string();
        v.filter(&text, self.settings.task_groups());
        v.selected = v.sample.processes.get(&pid).map(|p| p.id);
        self.set_tool_input(Tasks, text, w, cx)
    }
    pub(super) fn link_service(&mut self, id: Identity, service: monitor::Service) {
        let v = &mut self.tools.tasks;
        v.wanted = Some((id.pid, Some(id.start)));
        if v.selected != Some(id) {
            v.selected = None;
        }
        v.service = Some((id, service));
        // Cancel the first poll if it started while switching tabs.
        v.request();
    }
    fn process_connections(&mut self, id: Identity, w: &mut Window, cx: &mut Context<Self>) {
        let query = self.tools.pages[&Tasks].text.clone();
        self.task_page(View::Network, w, cx);
        self.tools.tasks.connections_from = Some((id, query));
        self.tools.tasks.sockets = true;
        self.set_tool_input(Tasks, format!("pid:{}", id.pid), w, cx);
    }
    fn connections_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((id, query)) = self.tools.tasks.connections_from.take() {
            self.task_page(View::Processes, w, cx);
            self.tools.tasks.wanted = Some((id.pid, Some(id.start)));
            self.set_tool_input(Tasks, query, w, cx)
        }
    }
    pub(super) fn task_filter(&mut self, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        if let Some(files) = &mut v.files {
            files.filter(&self.tools.pages[&Tasks].text, &v.sample);
            self.reset_tool_position(Tasks);
            cx.notify();
            return;
        }
        if let Some(view) = &mut v.drill {
            view.filter(&self.tools.pages[&Tasks].text);
            self.reset_tool_position(Tasks);
            cx.notify();
            return;
        }
        v.filter(&self.tools.pages[&Tasks].text, self.settings.task_groups());
        v.metric = None;
        v.facts.set_offset(Default::default());
        v.selected = None;
        v.group_cursor = None;
        v.wanted = None;
        v.detail = None;
        v.review = None;
        self.reset_tool_position(Tasks);
        cx.notify()
    }
    pub(super) fn clear_task_review(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tools.tasks.files.is_some() {
            self.leave_open_files(w, cx);
            return true;
        }
        if self.tools.tasks.drill.is_some() {
            self.leave_threads(w, cx);
            return true;
        }
        let v = &mut self.tools.tasks;
        if v.review.take().is_some() {
            cx.notify();
            return true;
        }
        if v.specs || v.metric.is_some() {
            v.specs = false;
            v.metric = None;
            cx.notify();
            return true;
        }
        if let Some((_, previous)) = v.owner_scope.take() {
            v.sockets = false;
            self.set_tool_input(Tasks, previous, w, cx);
            self.reset_tool_position(Tasks);
            return true;
        }
        if v.connections_from.is_some() {
            self.connections_back(w, cx);
            return true;
        }
        if v.selected.take().is_some() || v.group_cursor.take().is_some() {
            v.detail = None;
            cx.notify();
            return true;
        }
        false
    }
    pub(super) fn task_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.tasks;
        let len = v.rows.len();
        match key {
            "f5" => {
                v.request();
                if v.page == View::Startup {
                    self.load_timings(true, cx);
                }
            }
            _ if v.files.is_some() => return self.open_files_key(key, w, cx),
            _ if v.drill.is_some() => return self.thread_key(key, cx),
            "escape" => self.tool_back(Tasks, w, cx),
            "up" | "down" | "pageup" | "pagedown" | "enter" | "left" | "right"
                if v.page == View::Processes && !v.fresh && len > 0 && v.review.is_none() =>
            {
                let selected = v.cursor();
                let curr = selected.unwrap_or(0);
                let current = &v.rows[curr];
                let mut toggle = false;
                let i = match key {
                    "up" => curr.saturating_sub(1),
                    "down" if selected.is_some() => curr + 1,
                    "pageup" => curr.saturating_sub(15),
                    "pagedown" => curr + 15,
                    "left" | "right" => {
                        if selected.is_none()
                            || (v.group == Grouping::Flat && !current.branch && current.indent == 0)
                        {
                            return false;
                        }
                        if current.branch && v.branches.open(current, &v.sample) == (key == "left")
                        {
                            toggle = true;
                            curr
                        } else if key == "left" {
                            v.rows[..curr]
                                .iter()
                                .rposition(|r| r.indent < current.indent)
                                .unwrap_or(curr)
                        } else if v
                            .rows
                            .get(curr + 1)
                            .is_some_and(|r| r.indent > current.indent)
                        {
                            curr + 1
                        } else {
                            curr
                        }
                    }
                    "enter" => {
                        toggle = current.branch;
                        curr
                    }
                    _ => curr,
                }
                .min(len - 1);
                let i = if v.rows[i].pid == 0 {
                    let candidate = if matches!(key, "up" | "pageup" | "left") {
                        (0..i).rev().find(|&n| v.rows[n].pid != 0)
                    } else {
                        (i + 1..len).find(|&n| v.rows[n].pid != 0)
                    };
                    let Some(i) = candidate else { return true };
                    i
                } else {
                    i
                };
                self.point_process(i, toggle, cx);
                self.scroll_tool_to(Tasks, i);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn arm_task(&mut self, review: Review, cx: &mut Context<Self>) {
        Armed::set(self, review, |s| &mut s.tools.tasks.review, cx);
    }
    fn task_confirm(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        let Some(review) = Armed::accept(&mut self.tools.tasks.review, stamp) else {
            return;
        };
        if let Review::Service(title, plan) = review {
            self.run_reviewed(Services, title, *plan, cx);
            return;
        }
        let ticket = Arc::downgrade(&self.tools.tasks.timer.ticket);
        let job = cx.background_executor().spawn(async move {
            match review {
                Review::Signal(ids, _, action) => monitor::control(&ids, action),
                Review::Startup(entry) => monitor::change_startup(&entry),
                Review::Service(..) => unreachable!(),
            }
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.tasks;
                v.message = result.err().map(|e| format!("{e:#}")).unwrap_or_default();
                v.request();
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn tasks_panel(&self, width: f32, height: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let p = &self.tools.pages[&Tasks];
        let (controls, used) = self.task_controls(width, cx);
        let mut room = height - used;
        let mut root = col().child(controls);
        // Startup entries and individual processes own their confirmations.
        // Menu-only operations get a floating action, anchored over the header.
        let prompt = v.review.as_ref().and_then(|review| {
            let stamp = review.stamp;
            let (title, danger) = match &review.value {
                Review::Service(title, _) => (title.clone(), true),
                Review::Signal(ids, name, a) if ids.len() > 1 => (
                    format!("{} {} ({} processes)", a.title(), name, ids.len()),
                    matches!(a, Control::End | Control::Kill),
                ),
                _ => return None,
            };
            Some(
                bar()
                    .absolute()
                    .right_0()
                    .top(dp(used))
                    .max_w_full()
                    .occlude()
                    .bg(rgb(palette().bar))
                    .border_l_1()
                    .child(div().min_w_0().truncate().child(title.clone()))
                    .child(
                        glyph("task-back", "x", "Cancel    Esc").on_activate(cx.listener(
                            |s, _, w, cx| {
                                s.clear_task_review(w, cx);
                            },
                        )),
                    )
                    .child(confirm::button(
                        "task-apply",
                        "Confirm",
                        title,
                        danger,
                        false,
                        Some(stamp),
                        cx,
                        |s, t, cx| {
                            if let Some(t) = t {
                                s.task_confirm(t, cx)
                            }
                        },
                    )),
            )
        });
        if !v.message.is_empty() && v.files.is_none() && v.drill.is_none() {
            room -= 34.;
            root = root.child(bar().child(small(v.message.clone()).flex_1()).child(
                glyph("task-clear", "x", "Dismiss").on_activate(cx.listener(|s, _, _, cx| {
                    s.tools.tasks.message.clear();
                    cx.notify()
                })),
            ))
        }
        if v.fresh {
            return root;
        }
        let q = p.text.to_lowercase();
        let content = match v.page {
            View::Processes if v.files.is_some() => self.open_files_table(width, cx),
            View::Processes if v.drill.is_some() => self.thread_table(width, cx),
            View::Processes => self.task_processes(width, room, cx),
            View::Performance => self.task_performance(width, room, &q, cx),
            View::Network => self.task_network(width, room, &q, cx),
            View::Startup => self.task_startup(width, &q, cx),
        };
        root.relative()
            .child(content.flex_1().min_h_0().overflow_hidden())
            .children(prompt)
    }
}

pub(super) struct Bookmark {
    page: View,
    sort: Order,
    reverse: bool,
    group: Grouping,
    branches: monitor::Branches,
    group_cursor: Option<Group>,
    selected: Option<Identity>,
    wanted: Option<(u32, Option<u64>)>,
    service: Option<(Identity, monitor::Service)>,
    metric: Option<performance::Focus>,
    specs: bool,
    facts: ScrollHandle,
    connections: Option<(Identity, String)>,
    sockets: bool,
    owner_scope: Option<(Identity, String)>,
    files: Option<(monitor::open_files::Scope, String)>,
    threads: Option<(Identity, String)>,
}
impl Monitor {
    pub(super) fn at_process(&self, pid: u32, text: &str) -> bool {
        self.page == View::Processes
            && self.review.is_none()
            && self.files.is_none()
            && self.drill.is_none()
            && self.group_cursor.is_none()
            && self.selected.is_none_or(|id| id.pid == pid)
            && text.strip_prefix("pid:").unwrap_or(text).parse::<u32>() == Ok(pid)
    }
    pub(super) fn at_file_users(&self, text: &str) -> bool {
        self.review.is_none()
            && text.is_empty()
            && self
                .files
                .as_ref()
                .is_some_and(|f| matches!(f.scope, monitor::open_files::Scope::Path(_)))
    }
    pub(super) fn bookmark(&mut self) -> Bookmark {
        Bookmark {
            page: self.page,
            sort: self.sort,
            reverse: self.reverse,
            group: self.group,
            branches: std::mem::take(&mut self.branches),
            group_cursor: self.group_cursor.take(),
            selected: self.selected,
            wanted: self.wanted,
            service: self.service.take(),
            metric: self.metric.take(),
            specs: self.specs,
            facts: std::mem::take(&mut self.facts),
            connections: self.connections_from.take(),
            sockets: self.sockets,
            owner_scope: self.owner_scope.take(),
            files: self
                .files
                .as_ref()
                .map(|f| (f.scope.clone(), f.previous.clone())),
            threads: self.drill.as_ref().map(|f| (f.owner, f.previous.clone())),
        }
    }
}
impl Browser {
    pub(super) fn restore_tasks(
        &mut self,
        saved: Bookmark,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.task_page(saved.page, w, cx);
        let v = &mut self.tools.tasks;
        v.sort = saved.sort;
        v.reverse = saved.reverse;
        v.group = saved.group;
        v.branches = saved.branches;
        v.group_cursor = saved.group_cursor;
        v.service = saved.service;
        v.metric = saved.metric;
        v.specs = saved.specs;
        v.facts = saved.facts;
        v.connections_from = saved.connections;
        v.sockets = saved.sockets;
        v.owner_scope = saved.owner_scope;
        v.selected = saved
            .selected
            .filter(|id| v.sample.processes.get(&id.pid).is_some_and(|p| p.id == *id));
        // A PID on its own is not enough to restore an inspector.
        v.wanted = saved
            .wanted
            .or_else(|| saved.selected.map(|id| (id.pid, Some(id.start))));
        v.filter(&text, self.settings.task_groups());
        if let Some((scope, previous)) = saved.files {
            self.set_tool_input(Tasks, previous, w, cx);
            self.inspect_files(scope, w, cx);
        } else if let Some((owner, previous)) = saved.threads {
            self.set_tool_input(Tasks, previous, w, cx);
            self.task_threads(owner, w, cx);
        }
        self.set_tool_input(Tasks, text, w, cx);
    }
}

/// One process snapshot on activation. Never sample a closed tab on a timer.
pub(super) fn initial_sample() -> Option<Arc<Snapshot>> {
    let mut sample = Snapshot::read(
        None,
        View::Processes,
        None,
        false,
        None,
        &Default::default(),
    );
    sample.gpu_processes(None);
    (!sample.processes.is_empty()).then(|| Arc::new(sample))
}
impl Monitor {
    pub(super) fn visible_rows(&self) -> usize {
        if self.fresh { 0 } else { self.rows.len() }
    }
    pub(super) fn park(&self) -> Option<Arc<Snapshot>> {
        self.recent[View::Processes as usize]
            .clone()
            .filter(|v| !v.processes.is_empty())
    }
    fn update_columns(&mut self, sample: &Snapshot) {
        let (util, mem) = sample.gpu_columns();
        let has_devices = sample
            .gpus
            .iter()
            .any(|g| g.percent.is_some() || g.vram > 0 || g.power.is_some());
        self.gpu_columns = (
            util || (has_devices && self.gpu_columns.0),
            mem || (has_devices && self.gpu_columns.1),
        );
    }
}
impl Browser {
    pub(super) fn seed_processes(&mut self) {
        let Some(sample) = self.tools.warm.processes.take() else {
            return;
        };
        let v = &mut self.tools.tasks;
        v.fresh = false;
        v.manual = false;
        v.update_columns(&sample);
        v.history.push(&sample);
        v.recent[View::Processes as usize] = Some(sample.clone());
        v.sample = sample;
        v.filter("", self.settings.task_groups());
        // The next visible draw schedules a current sample immediately.
        // Its deltas use this snapshot rather than lifetime averages.
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Resume {
    page: View,
    sort: Order,
    reverse: bool,
    group: Grouping,
    selected: Option<Identity>,
    specs: bool,
    interval: u64,
    core_grid: bool,
}
impl Monitor {
    pub(super) fn saved(&self) -> Resume {
        Resume {
            page: self.page,
            sort: self.sort,
            reverse: self.reverse,
            group: self.group,
            selected: self.selected,
            specs: self.specs,
            interval: self.interval,
            core_grid: self.core_grid,
        }
    }
}
impl Browser {
    pub(super) fn resume_tasks(
        &mut self,
        pos: Resume,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.task_page(pos.page, w, cx);
        let v = &mut self.tools.tasks;
        v.group = pos.group;
        v.sort = pos.sort;
        v.reverse = pos.reverse;
        v.interval = pos.interval.clamp(100, 60000);
        v.core_grid = pos.core_grid;
        v.specs = pos.specs;
        v.wanted = pos.selected.map(|id| (id.pid, Some(id.start)));
        self.set_tool_input(Tasks, text, w, cx);
        self.task_filter(cx);
    }
}
