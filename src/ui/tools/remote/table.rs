use super::*;
use std::cmp::Ordering;
#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Column {
    #[default]
    Name,
    Pid,
    Cpu,
    Memory,
    State,
    Owner,
    Detail,
    Version,
}
impl Column {
    fn title(self, view: View) -> &'static str {
        match self {
            Self::Name => match view {
                View::Processes => "Process",
                View::Services => "Service",
                View::Packages => "Package",
            },
            Self::State => "Status",
            Self::Pid => "PID",
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Owner => match view {
                View::Processes => "User",
                View::Packages => "Source",
                View::Services => "Scope",
            },
            Self::Detail if view == View::Processes => "Service",
            Self::Detail => "Description",
            Self::Version if view == View::Services => "Startup",
            Self::Version => "Version",
        }
    }
    fn value(self, r: &Record) -> String {
        match self {
            Self::Name => r.name.clone(),
            Self::Pid => r.pid().to_string(),
            Self::Cpu => format!("{:.1}%", r.cpu),
            Self::Memory => bytes(r.rss),
            Self::State => r.state.clone(),
            Self::Owner => r.owner.clone(),
            Self::Detail => r.detail.clone(),
            Self::Version => r.version.clone(),
        }
    }
    fn order(self, a: &Record, b: &Record) -> Ordering {
        match self {
            Self::Name => a.name.cmp(&b.name),
            Self::Pid => a.pid().cmp(&b.pid()),
            Self::Cpu => a.cpu.total_cmp(&b.cpu),
            Self::Memory => a.rss.cmp(&b.rss),
            Self::State => a.state.cmp(&b.state),
            Self::Owner => a.owner.cmp(&b.owner),
            Self::Detail => a.detail.cmp(&b.detail),
            Self::Version => a.version.cmp(&b.version),
        }
    }
    fn numeric(self) -> bool {
        matches!(self, Self::Pid | Self::Cpu | Self::Memory)
    }
}
#[derive(Default)]
pub(super) struct Screen {
    pub data: Snapshot,
    pub additional: Vec<Record>,
    pub order: Vec<usize>,
    pub selected: Option<Subject>,
    pub held: Option<(usize, Subject)>,
    pub updated: Option<Instant>,
    pub next: Option<Instant>,
    pub pending: Option<Arc<()>>,
    pub lookup: Option<String>,
    pub query: String,
    sort: Option<(Column, bool)>,
}
impl Screen {
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.data.records.iter().chain(&self.additional)
    }
    pub fn record(&self, id: usize) -> Option<&Record> {
        self.data.records.get(id).or_else(|| {
            self.additional
                .get(id.checked_sub(self.data.records.len())?)
        })
    }
    pub fn row(&self, index: usize) -> Option<&Record> {
        self.record(*self.order.get(index)?)
    }
    fn sort(&self) -> (Column, bool) {
        self.sort.unwrap_or_else(|| {
            if !self.data.boot.is_empty() {
                (Column::Cpu, true)
            } else {
                (Column::Name, false)
            }
        })
    }
    pub fn rebuild(&mut self, query: &str) {
        let filter = query.trim().to_lowercase();
        let mut order = std::mem::take(&mut self.order);
        order.clear();
        order.extend(
            self.records()
                .enumerate()
                .filter_map(|(i, r)| r.matches(&filter).then_some(i)),
        );
        let (sort, reverse) = self.sort();
        order.sort_unstable_by(|&i, &j| {
            let (a, b) = (self.record(i).unwrap(), self.record(j).unwrap());
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| {
                    if reverse {
                        sort.order(b, a)
                    } else {
                        sort.order(a, b)
                    }
                })
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.pid().cmp(&b.pid()))
                .then_with(|| i.cmp(&j))
        });
        if let Some((row, subject)) = &self.held
            && *row < order.len()
            && let Some(pos) = order
                .iter()
                .position(|&i| self.record(i).is_some_and(|r| r.target == *subject))
            && pos != *row
        {
            let item = order.remove(pos);
            order.insert(*row, item);
        }
        if let Some(active) = &self.selected
            && !order
                .iter()
                .any(|&i| self.record(i).is_some_and(|r| r.target == *active))
        {
            self.selected = None;
        }
        self.order = order;
    }
}
fn columns(view: View, width: f32) -> Vec<(Column, f32)> {
    use self::Column::*;
    let mut items = vec![];
    let mut available = (width - 32.).max(1.);
    let mut push = |key, w: f32| {
        if available >= w + 98. {
            items.push((key, w));
            available -= w + 5.
        }
    };
    match view {
        View::Processes => {
            push(Cpu, 65.);
            push(Memory, 89.);
            push(Owner, 104.);
            push(Pid, 68.);
            push(State, 95.);
        }
        View::Services => {
            push(State, 106.);
            push(Owner, 92.);
            push(Version, 110.);
        }
        View::Packages => {
            push(State, 95.);
            push(Owner, 116.);
            push(Version, 170.);
        }
    }
    let name = if available > 368. {
        (available * 0.44).min(400.)
    } else {
        available
    };
    items.insert(0, (Name, name));
    if available - name > 110. {
        items.push((Detail, available - name - 6.))
    }
    items
}
impl Browser {
    pub(super) fn remote_header(&self, width: f32, cx: &Context<Self>) -> Div {
        let remote = &self.tools.remote;
        let (sort, desc) = remote.screen().sort();
        let mut heading = row()
            .h(dp(27.))
            .w_full()
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .overflow_hidden()
            .bg(rgb(palette().bar));
        for (k, w) in columns(remote.view, width) {
            let active = sort == k;
            heading = heading.child(
                row()
                    .id(("host-field", k as usize))
                    .w(dp(w))
                    .h_full()
                    .flex_shrink_0()
                    .gap_1()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .when(k.numeric(), |d| d.justify_end())
                    .when(active, |d| {
                        d.child(icon(
                            if desc { "arrow-down" } else { "arrow-up" },
                            11.,
                            palette().accent,
                        ))
                    })
                    .child(
                        small(k.title(remote.view))
                            .truncate()
                            .when(active, |d| d.text_color(rgb(palette().text))),
                    )
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let screen = s.tools.remote.screen_mut();
                        screen.sort = Some((
                            k,
                            if active {
                                !desc
                            } else {
                                matches!(k, Column::Cpu | Column::Memory)
                            },
                        ));
                        screen.held = None;
                        screen.rebuild(&s.tools.pages[&Remote].text);
                        s.reset_tool_position(Remote);
                        cx.notify()
                    })),
            );
        }
        heading
    }
    pub(super) fn remote_row(&self, index: usize, width: f32, cx: &Context<Self>) -> AnyElement {
        let remote = &self.tools.remote;
        let screen = remote.screen();
        let Some(r) = screen.row(index) else {
            return div().into_any_element();
        };
        let target = r.target.clone();
        let selected = screen.selected.as_ref() == Some(&target);
        let mut line = row()
            .id(("ssh-row", index))
            .h(dp(28.))
            .w_full()
            .overflow_hidden()
            .cursor_pointer()
            .px_2()
            .gap_1()
            .map(|d| priority_row(d, r.pinned, selected));
        let p = palette();
        for (column, w) in columns(remote.view, width) {
            let label = column.value(r);
            let mut field = row()
                .w(dp(w))
                .flex_shrink_0()
                .overflow_hidden()
                .gap_1()
                .when(column.numeric(), |d| d.justify_end());
            if column == Column::Name {
                field = field.child(icon(
                    match remote.view {
                        View::Processes => "application",
                        View::Services => "server",
                        View::Packages => "layers",
                    },
                    14.,
                    if r.pinned { p.accent } else { p.soft },
                ))
            }
            let fg = if selected || column == Column::Name {
                p.text
            } else if column == Column::State
                && matches!(
                    label.as_str(),
                    "running" | "Running" | "Update" | "run" | "started"
                )
            {
                if p.light { 0x08734d } else { 0x63d7a6 }
            } else if column == Column::State && label == "failed" {
                if p.light { 0xb32830 } else { 0xff9393 }
            } else {
                p.soft
            };
            line = line.child(
                field.child(
                    div()
                        .truncate()
                        .text_size(text_dp(12.))
                        .text_color(rgb(fg))
                        .when(column == Column::Name && r.pinned, |d| {
                            d.font_weight(FontWeight::BOLD)
                        })
                        .child(label),
                ),
            );
        }
        line.on_hover(cx.listener(move |s, on: &bool, _, _| {
            let screen = s.tools.remote.screen_mut();
            if *on {
                screen.held = screen.row(index).map(|r| (index, r.target.clone()))
            } else if screen.held.as_ref().is_some_and(|(i, _)| *i == index) {
                screen.held = None
            }
        }))
        .on_activate(cx.listener(move |s, _, _, cx| {
            if s.tools
                .remote
                .screen()
                .row(index)
                .is_some_and(|r| r.target == target)
            {
                s.remote_choose(index, cx)
            }
        }))
        .into_any_element()
    }
}
