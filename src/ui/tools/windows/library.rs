//! One virtualized inventory. Steam's own manifest reports size and dates.
//! Filtering and ordering reuse the folded search data across frames.
use super::*;
use crate::steam::{
    GameStats, Steam,
    table::{Column as Col, Table},
};
use std::cmp::Ordering;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Group {
    #[default]
    All,
    Steam,
    Profiles,
    Prefixes,
}

#[derive(Default)]
pub(super) struct View {
    data: Arc<Vec<Record>>,
    inventory: Option<(Arc<Steam>, Instant, Table)>,
    pending: Option<(Arc<Vec<Record>>, Arc<Steam>)>,
    order: Vec<usize>,
    group: Group,
    selected: Option<usize>,
    columns: bool,
    read: Arc<()>,
    filter: Arc<()>,
}
struct Record {
    group: Group,
    name: String,
    name_key: String,
    path: PathBuf,
    source: String,
    runner: String,
    app: u32,
    stats: GameStats,
    query: String,
}
impl Record {
    fn new(
        group: Group,
        name: String,
        path: PathBuf,
        source: String,
        runner: String,
        app: u32,
        stats: GameStats,
    ) -> Self {
        let name_key = name.to_lowercase();
        let query = format!(
            "{} {} {source} {runner} {} {}",
            name_key,
            path.display(),
            if app > 0 {
                app.to_string()
            } else {
                String::new()
            },
            stats.build
        )
        .to_lowercase();
        Self {
            group,
            name,
            name_key,
            path,
            source,
            runner,
            app,
            stats,
            query,
        }
    }
    fn collect(steam: &Steam, runs: &Runtimes) -> Vec<Self> {
        let mut records =
            Vec::with_capacity(steam.games.len() + runs.saved.len() + runs.prefixes.len());
        for g in steam.games.values() {
            let runtime = runs.steam_prefixes.get(&steam.prefix(g));
            let runner = match runtime {
                None => String::new(),
                Some(Some(path)) => label(path),
                Some(None) => "Proton".to_string(),
            };
            records.push(Self::new(
                Group::Steam,
                g.name.clone(),
                g.directory.clone(),
                steam.libraries[g.library].label.clone(),
                runner,
                g.id,
                g.stats,
            ));
        }
        for (path, engine) in &runs.saved {
            records.push(Self::new(
                Group::Profiles,
                label(path),
                path.clone(),
                "Profile".into(),
                engine.name(),
                0,
                Default::default(),
            ));
        }
        for path in &runs.prefixes {
            records.push(Self::new(
                Group::Prefixes,
                label(path),
                path.clone(),
                "Prefix".into(),
                "Wine".into(),
                0,
                Default::default(),
            ));
        }
        records
    }
    fn status(&self) -> String {
        if self.stats.remaining > 0 {
            return format!("{} left", bytes(self.stats.remaining));
        }
        let flags = self.stats.flags;
        if flags & 0x20 != 0 {
            "Missing files"
        } else if flags & 0x80 != 0 {
            "Needs repair"
        } else if flags & 2 != 0 {
            "Update required"
        } else if flags & 4 != 0 {
            "Installed"
        } else {
            ""
        }
        .to_owned()
    }
    fn date(seconds: i64) -> String {
        if seconds <= 0 {
            return String::new();
        }
        chrono::DateTime::from_timestamp(seconds, 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%d %b %Y")
                    .to_string()
            })
            .unwrap_or_default()
    }
    fn cell(&self, col: Col) -> String {
        match col {
            Col::Name => self.name.clone(),
            Col::Path => self.folder().to_string_lossy().into_owned(),
            Col::Library => self.source.clone(),
            Col::Runner => self.runner.clone(),
            Col::AppId if self.app > 0 => self.app.to_string(),
            Col::Build if self.stats.build > 0 => self.stats.build.to_string(),
            Col::Size => self.stats.bytes.map(bytes).unwrap_or_default(),
            Col::Played => Self::date(self.stats.played),
            Col::Updated => Self::date(self.stats.updated),
            Col::State => self.status(),
            _ => String::new(),
        }
    }
    fn folder(&self) -> &Path {
        if self.group == Group::Profiles {
            self.path.parent().unwrap_or(&self.path)
        } else {
            &self.path
        }
    }
    fn compare(&self, b: &Self, t: Table) -> Ordering {
        // Unknown sizes and dates sort last in either direction.
        fn cmp<T: Ord>(a: Option<T>, b: Option<T>, desc: bool) -> Ordering {
            match (a, b) {
                (Some(x), Some(y)) => {
                    if desc {
                        y.cmp(&x)
                    } else {
                        x.cmp(&y)
                    }
                }
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                _ => Ordering::Equal,
            }
        }
        let d = t.descending;
        let (x, y) = (&self.stats, &b.stats);
        match t.sort {
            Col::Name => cmp(Some(&self.name_key), Some(&b.name_key), d),
            Col::Size => cmp(x.bytes, y.bytes, d),
            Col::Played => cmp(
                (x.played > 0).then_some(x.played),
                (y.played > 0).then_some(y.played),
                d,
            ),
            Col::Updated => cmp(
                (x.updated > 0).then_some(x.updated),
                (y.updated > 0).then_some(y.updated),
                d,
            ),
            Col::AppId => cmp(
                (self.app > 0).then_some(self.app),
                (b.app > 0).then_some(b.app),
                d,
            ),
            Col::Build => cmp(
                (x.build > 0).then_some(x.build),
                (y.build > 0).then_some(y.build),
                d,
            ),
            Col::Library => cmp(Some(&self.source), Some(&b.source), d),
            Col::Runner => cmp(
                (!self.runner.is_empty()).then_some(&self.runner),
                (!b.runner.is_empty()).then_some(&b.runner),
                d,
            ),
            Col::Path => cmp(Some(self.folder()), Some(b.folder()), d),
            Col::State => cmp(
                (x.flags > 0).then_some((x.flags, x.remaining)),
                (y.flags > 0).then_some((y.flags, y.remaining)),
                d,
            ),
        }
        .then_with(|| self.name_key.cmp(&b.name_key))
        .then_with(|| self.path.cmp(&b.path))
    }
}
impl View {
    fn get(&self, pos: usize) -> Option<&Record> {
        self.data.get(*self.order.get(pos)?)
    }
}
impl Browser {
    pub(super) fn rebuild_library(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.tools.wine;
        state.library.read = Arc::new(());
        let ticket = Arc::downgrade(&state.library.read);
        let runs = state.detected.clone();
        let steam = self.steam.clone();
        let task = cx
            .background_executor()
            .spawn(async move { (Arc::new(Record::collect(&steam, &runs)), steam) });
        cx.spawn(async move |view, cx| {
            let (records, steam) = task.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                s.tools.wine.library.pending = Some((records, steam));
                s.order_library(true, cx)
            });
        })
        .detach();
    }
    pub(in crate::ui::tools) fn filter_library(&mut self, cx: &mut Context<Self>) {
        self.tools.wine.forget = None;
        self.order_library(false, cx)
    }
    fn order_library(&mut self, preserve: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.wine.library;
        let records = v.pending.as_ref().map(|p| &p.0).unwrap_or(&v.data).clone();
        let group = v.group;
        let prefs = self.settings.library;
        let query = self.tools.pages[&Windows].text.trim().to_lowercase();
        v.filter = Arc::new(());
        let ticket = Arc::downgrade(&v.filter);
        cx.spawn(async move |view, cx| {
            if !query.is_empty() && !preserve {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let task = cx.background_executor().spawn(async move {
                let ids = order(&records, group, &query, prefs);
                (records, ids)
            });
            let (records, ids) = task.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.wine.library;
                let selected = v
                    .selected
                    .filter(|_| preserve)
                    .and_then(|i| v.get(i))
                    .and_then(|r| {
                        ids.iter()
                            .position(|&j| records[j].group == r.group && records[j].path == r.path)
                    });
                v.data = records;
                if let Some((_, steam)) = v.pending.take() {
                    v.inventory = Some((steam, Instant::now(), prefs));
                } else if let Some((_, _, table)) = &mut v.inventory {
                    *table = prefs;
                }
                v.order = ids;
                v.selected = selected;
                if let Some(i) = selected {
                    s.scroll_tool_to(Windows, i)
                } else if !preserve {
                    s.reset_tool_position(Windows)
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[derive(Clone)]
struct Moving(Col);
impl Render for Moving {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(palette().bar))
            .px_3()
            .py_1()
            .text_color(rgb(palette().text))
            .child(self.0.title())
    }
}
fn movable(cell: Stateful<Div>, field: Col, cx: &Context<Browser>) -> Stateful<Div> {
    cell.on_drag(Moving(field), |drag, _, _, cx| cx.new(|_| drag.clone()))
        .drag_over::<Moving>(|d, _, _, _| d.bg(rgb(palette().accent).opacity(0.25)))
        .on_drop(cx.listener(move |s, source: &Moving, _, cx| {
            s.settings.library.reorder(source.0, field);
            s.persist(cx)
        }))
}
impl Browser {
    pub(in crate::ui::tools) fn library_back(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.tools.wine;
        if state.install.take().is_none() && state.forget.take().is_none() {
            if state.library.columns {
                state.library.columns = false
            } else if state.library.selected.take().is_none() {
                return false;
            }
        }
        cx.notify();
        true
    }
    pub(in crate::ui::tools) fn windows_key(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let v = &self.tools.wine.library;
        let n = v.order.len();
        match key {
            "f5" => self.windows_refresh(None, cx),
            "escape" => self.tool_back(Windows, w, cx),
            "up" | "down" | "pageup" | "pagedown" | "enter" if n > 0 => {
                let pos = v.selected.unwrap_or(0);
                let next = match key {
                    "up" => pos.saturating_sub(1),
                    "down" if v.selected.is_some() => pos + 1,
                    "pageup" => pos.saturating_sub(16),
                    "pagedown" => pos + 16,
                    "enter" if v.selected.is_some() => {
                        let Some(row) = v.get(pos) else { return true };
                        let path = row.path.clone();
                        if row.group == Group::Profiles {
                            self.open_tool(Windows, Side::Tab, Some(path), w, cx)
                        } else {
                            self.reveal_path(path, true, w, cx)
                        }
                        return true;
                    }
                    _ => pos,
                }
                .min(n - 1);
                self.library_select(next, cx);
            }
            "enter" if self.tools.pages[&Windows].text.is_empty() => {
                self.choose_input(Windows, w, cx)
            }
            _ => return false,
        }
        true
    }
    fn library_select(&mut self, pos: usize, cx: &mut Context<Self>) {
        let state = &mut self.tools.wine;
        state.forget = None;
        state.status.clear();
        state.library.selected = Some(pos);
        self.scroll_tool_to(Windows, pos);
        cx.notify()
    }
    fn library_tabs(&self, cx: &Context<Self>) -> Div {
        let v = &self.tools.wine.library;
        let mut tabs = row().items_end().flex_shrink_0().gap_1();
        for (group, title) in [
            (Group::All, "All"),
            (Group::Steam, "Steam"),
            (Group::Profiles, "Profiles"),
            (Group::Prefixes, "Prefixes"),
        ] {
            tabs = tabs.child(
                view_tab(("win-filter", group as usize), title, "", group == v.group).on_activate(
                    cx.listener(move |s, _, w, cx| {
                        s.tools.wine.library.group = group;
                        s.tools.focus(Windows, w, cx);
                        s.filter_library(cx);
                        cx.notify();
                    }),
                ),
            )
        }
        tabs
    }
    pub(in crate::ui::tools) fn windows_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.tools.wine;
        let page = &self.tools.pages[&Windows];
        let v = &state.library;
        let top = bar()
            .h(dp(36.))
            .py_0()
            .when(width >= 720., |d| d.child(self.library_tabs(cx).mt(dp(6.))))
            .child(panel_input(&page.input))
            .child(
                glyph(
                    "select-win",
                    "folder-open",
                    "Choose a Windows program    Ctrl+O",
                )
                .on_activate(cx.listener(|s, _, w, cx| s.choose_input(Windows, w, cx))),
            )
            .child(
                action("manage-proton", "Proton…", false)
                    .on_activate(cx.listener(|s, _, w, cx| s.manage_proton(w, cx))),
            )
            .when(width >= 620., |d| d.child(self.runtime_line(cx)))
            .child(
                glyph(
                    "detect-wine",
                    "refresh-cw",
                    "Refresh games and runners    F5",
                )
                .on_activate(cx.listener(|s, _, _, cx| s.windows_refresh(None, cx))),
            )
            .child(
                glyph("win-columns", "list", "Choose or rearrange columns")
                    .when(v.columns, |d| d.bg(self.tint()))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        let v = &mut s.tools.wine.library;
                        v.columns = !v.columns;
                        cx.notify()
                    })),
            );
        let mut root = col().child(top);
        if width < 720. {
            root = root.child(
                bar()
                    .h(dp(31.))
                    .py_0()
                    .child(self.library_tabs(cx))
                    .when((394.0..540.).contains(&width), |d| {
                        d.child(div().flex_1()).child(self.runtime_line(cx))
                    }),
            );
        }
        if state.target.is_none() {
            root = root.children(self.install_review(cx));
            if !state.status.is_empty() {
                root = root.child(empty_note(state.status.clone()))
            }
        }
        root = root.children(self.job_link(Windows, cx));
        if v.columns {
            root = root.child(self.choose_columns(cx))
        }
        let actions = if width > 432. { 98. } else { 36. };
        let columns = self.settings.library.layout(width - actions);
        root = root.child(self.library_head(&columns, cx));
        if v.order.is_empty() && !state.loading {
            let empty = v.data.is_empty() && page.text.is_empty();
            root = root.child(
                row()
                    .px_3()
                    .py_3()
                    .gap_2()
                    .child(small(if empty {
                        "No games or saved profiles"
                    } else {
                        "No matches"
                    }))
                    .when(empty, |d| {
                        d.child(
                            action("choose-first-win", "Open program…", true).on_activate(
                                cx.listener(|s, _, w, cx| s.choose_input(Windows, w, cx)),
                            ),
                        )
                    }),
            );
        }
        root = root.child(
            self.tool_list(Windows, v.order.len(), cx, move |s, i, _, cx| {
                s.library_row(i, width, &columns, cx)
                    .unwrap_or_else(|| div().into_any_element())
            }),
        );
        if let Some(r) = v.selected.and_then(|i| v.get(i)) {
            root = root.child(self.library_detail(r, width, cx))
        }
        root
    }
    fn library_head(&self, cols: &[(Col, f32)], cx: &Context<Self>) -> Div {
        let t = self.settings.library;
        let mut head = bar().h(dp(27.)).px_0().py_0().gap_0();
        for &(field, width) in cols {
            let sorted = field == t.sort;
            let cell = row()
                .id(("library-col", field as usize))
                .h_full()
                .w(dp(width))
                .flex_shrink_0()
                .overflow_hidden()
                .px_2()
                .gap_1()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette().hover)))
                .when(field.numeric(), |d| d.justify_end())
                .when(sorted, |d| {
                    d.child(icon(
                        if t.descending {
                            "arrow-down"
                        } else {
                            "arrow-up"
                        },
                        13.,
                        self.accent(),
                    ))
                })
                .child(small(field.title()).truncate())
                .tooltip(|w, cx| {
                    gpui::component::tooltip::Tooltip::new(
                        "Click to sort, drag to move or right-click to choose columns",
                    )
                    .build(w, cx)
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, _, _, cx| {
                        let v = &mut s.tools.wine.library;
                        v.columns = !v.columns;
                        cx.stop_propagation();
                        cx.notify()
                    }),
                )
                .on_click(cx.listener(move |s, ev: &ClickEvent, _, cx| {
                    if ev.is_right_click() {
                        return;
                    }
                    s.settings.library.sort_by(field);
                    s.order_library(true, cx);
                    s.persist(cx)
                }));
            head = head.child(movable(cell, field, cx));
        }
        head.child(
            small(self.tools.wine.library.order.len().to_string())
                .flex_1()
                .pr_3()
                .text_right(),
        )
    }
    fn choose_columns(&self, cx: &Context<Self>) -> Div {
        let t = self.settings.library;
        let mut line = bar().gap_1().flex_wrap();
        for field in t.order() {
            let shown = t.shown(field);
            let id = field as usize;
            let toggle = row()
                .id(("lib-choose", id))
                .px_1()
                .gap_1()
                .h(dp(25.))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(icon(
                    if field == Col::Name {
                        "drag"
                    } else if shown {
                        "eye"
                    } else {
                        "eye-off"
                    },
                    13.,
                    if shown { self.accent() } else { palette().soft },
                ))
                .child(small(field.title()))
                .on_activate(cx.listener(move |s, _, _, cx| {
                    s.settings.library.toggle(field);
                    s.order_library(true, cx);
                    s.persist(cx)
                }));
            let mut cell = row()
                .flex_shrink_0()
                .rounded(dp(4.))
                .bg(rgb(palette().bar))
                .child(movable(toggle, field, cx));
            if shown && field != Col::Name {
                for (name, step) in [("minus", -12), ("plus", 12)] {
                    cell = cell.child(
                        button((name, id))
                            .size(dp(21.))
                            .child(icon(name, 13., palette().soft))
                            .on_activate(cx.listener(move |s, _, _, cx| {
                                s.settings.library.resize(field, step);
                                s.persist(cx)
                            })),
                    );
                }
            }
            line = line.child(cell)
        }
        line.child(
            action("lib-reset", "Reset", false).on_activate(cx.listener(|s, _, _, cx| {
                s.settings.library = Table::default();
                s.order_library(true, cx);
                s.persist(cx)
            })),
        )
    }
}

impl Browser {
    fn library_row(
        &self,
        pos: usize,
        width: f32,
        cols: &[(Col, f32)],
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let v = &self.tools.wine.library;
        let r = v.get(pos)?;
        let selected = v.selected == Some(pos);
        let mut line = row()
            .id(("library-row", pos))
            .h(dp(29.))
            .w(dp(width))
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |d| d.bg(self.tint()))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))));
        let game = self.steam.games.get(&r.path).filter(|g| g.id == r.app);
        for &(field, space) in cols {
            let mut cell = row()
                .w(dp(space))
                .px_2()
                .gap_2()
                .min_w_0()
                .flex_shrink_0()
                .overflow_hidden();
            if field == Col::Name {
                if let Some(game) = game {
                    cell = cell.child(self.steam.icon(game, 18.))
                } else if r.group == Group::Profiles {
                    cell =
                        cell.child(self.file_icon(&Entry::draft(r.folder(), &r.name, false), 17.));
                } else {
                    cell = cell.child(icon("folder", 17., 0xeab968))
                }
                cell = cell.child(div().min_w_0().truncate().child(r.name.clone()));
            } else {
                cell = cell.child(
                    small(r.cell(field))
                        .flex_1()
                        .truncate()
                        .when(field.numeric(), |d| d.text_right())
                        .when(field == Col::Path, |d| d.text_ellipsis_start()),
                );
            }
            line = line.child(cell)
        }
        let path = r.path.clone();
        let tip = path.to_string_lossy().into_owned();
        let folder = r.group != Group::Profiles;
        let inspect = path.clone();
        let kind = r.group;
        line = line
            .on_activate(cx.listener(move |s, e: &ClickEvent, w, cx| {
                if e.is_right_click() {
                    return;
                }
                if !s
                    .tools
                    .wine
                    .library
                    .get(pos)
                    .is_some_and(|rec| rec.path == inspect && rec.group == kind)
                {
                    return;
                }
                if e.click_count() == 2 {
                    if folder {
                        s.reveal_path(inspect.clone(), true, w, cx)
                    } else {
                        s.open_tool(Windows, Side::Tab, Some(inspect.clone()), w, cx)
                    }
                } else {
                    s.library_select(pos, cx)
                }
            }))
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx));
        let mut buttons = row().flex_1().pr_2().justify_end().gap_1();
        if width > 432. {
            if kind == Group::Profiles {
                let edit = path.clone();
                buttons = buttons.child(
                    glyph(("win-edit", pos), "pencil", "Edit launch options").on_activate(
                        cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.open_tool(Windows, Side::Tab, Some(edit.clone()), w, cx)
                        }),
                    ),
                );
            } else {
                buttons = buttons.child(
                    glyph(("win-prefix", pos), "settings", "Prefix options").on_activate(
                        cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            if selected {
                                s.tools.wine.library.selected = None;
                                cx.notify()
                            } else {
                                s.library_select(pos, cx)
                            }
                        }),
                    ),
                );
            }
            let reveal = path.clone();
            buttons = buttons.child(
                glyph(("win-file", pos), "folder-open", "Show in Files").on_activate(cx.listener(
                    move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.reveal_path(reveal.clone(), folder, w, cx)
                    },
                )),
            );
        }
        if let Some(plan) = game.and_then(|g| self.tools.wine.detected.steam_bin(&self.steam, g)) {
            let title = r.name.clone();
            buttons = buttons.child(
                glyph(("win-play", pos), "play-circle", "Launch with Steam").on_activate(
                    cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.launch_plan(
                            plan.clone(),
                            title.clone().into(),
                            s.settings.program_terminal,
                            w,
                            cx,
                        )
                    }),
                ),
            );
        } else if kind == Group::Profiles {
            buttons = buttons.child(
                glyph(("start-win", pos), "play-circle", "Run program").on_activate(cx.listener(
                    move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.launch_windows(path.clone(), w, cx)
                    },
                )),
            );
        } else {
            buttons = buttons.child(div().w(dp(25.)));
        }
        Some(line.child(buttons).into_any_element())
    }
    fn library_detail(&self, r: &Record, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.wine;
        let path = r.path.clone();
        let copy = path.display().to_string();
        let mut head = row()
            .h(dp(31.))
            .px_2()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(r.name.clone()),
            )
            .child(small(copy.clone()).flex_1().min_w_0().text_ellipsis_start())
            .child(
                glyph("library-copy", "copy", "Copy path").on_activate(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                }),
            );
        let mut body = row().px_2().gap_2().flex_wrap().flex_shrink_0();
        match r.group {
            Group::Profiles => {
                let edit = path.clone();
                let forget = path.clone();
                let confirming = v.forget.as_ref() == Some(&path);
                body = body
                    .child(
                        action("win-edit-profile", "Launch options…", false).on_activate(
                            cx.listener(move |s, _, w, cx| {
                                s.open_tool(Windows, Side::Tab, Some(edit.clone()), w, cx)
                            }),
                        ),
                    )
                    .child(
                        action(
                            "win-forget",
                            if confirming {
                                "Confirm removal"
                            } else {
                                "Forget profile"
                            },
                            false,
                        )
                        .when(confirming, |d| d.text_color(rgb(0xea8c76)))
                        .on_activate(
                            cx.listener(move |s, _, _, cx| s.forget_profile(forget.clone(), cx)),
                        ),
                    )
                    .child(action("win-open-profile", "Run", true).on_activate(
                        cx.listener(move |s, _, w, cx| s.launch_windows(path.clone(), w, cx)),
                    ));
            }
            Group::Steam | Group::Prefixes => {
                let steam = r.group == Group::Steam;
                let prefix = if steam {
                    let Some(game) = self.steam.games.get(&path).filter(|g| g.id == r.app) else {
                        return col().child(head);
                    };
                    self.steam.prefix(game)
                } else {
                    path.clone()
                };
                let available = if steam {
                    v.detected.steam_prefixes.contains_key(&prefix)
                } else {
                    v.detected.wine.is_some()
                };
                if steam {
                    let game = path.clone();
                    body = body.child(
                        action("steam-options", "Launch options…", false).on_activate(
                            cx.listener(move |s, _, w, cx| s.steam_options(game.clone(), w, cx)),
                        ),
                    );
                    let mut info = vec![format!("App {}", r.app)];
                    if r.stats.build > 0 {
                        info.push(format!("Build {}", r.stats.build))
                    }
                    if let Some(size) = r.stats.bytes {
                        info.push(bytes(size))
                    }
                    if !r.status().is_empty() {
                        info.push(r.status())
                    }
                    if width > 580. {
                        head = head.child(small(info.join("    ")))
                    } else {
                        body = body.child(small(info.join("    ")))
                    }
                }
                if available {
                    for (exe, title) in [("winecfg", "Configure"), ("uninstaller", "Programs")] {
                        let dir = prefix.clone();
                        body = body.child(action(exe, title, false).on_activate(cx.listener(
                            move |s, _, w, cx| {
                                if steam {
                                    s.prefix_tool(dir.clone(), exe, w, cx)
                                } else {
                                    s.wine_helper(&dir, exe, w, cx)
                                }
                            },
                        )));
                    }
                }
                if steam && !available {
                    let check = prefix.clone();
                    let hint = if v.checked.as_ref() == Some(&prefix) {
                        "Start the game with Proton to create its prefix"
                    } else {
                        "No local prefix detected"
                    };
                    body = body.child(small(hint)).child(
                        action("prefix-check", "Check folder", false).on_activate(
                            cx.listener(move |s, _, _, cx| s.check_steam_prefix(check.clone(), cx)),
                        ),
                    );
                } else {
                    body = body.child(action("prefix-open", "Open prefix", false).on_activate(
                        cx.listener(move |s, _, w, cx| s.reveal_path(prefix.clone(), true, w, cx)),
                    ));
                }
                if steam {
                    body = body.child(action("prefix-game", "Game files", false).on_activate(
                        cx.listener(move |s, _, w, cx| s.reveal_path(path.clone(), true, w, cx)),
                    ));
                }
            }
            Group::All => {}
        }
        col()
            .border_t_1()
            .border_color(rgb(palette().line))
            .py_1()
            .flex_shrink_0()
            .bg(rgb(palette().side))
            .child(head.child(
                glyph("library-close", "x", "Close details    Esc").on_activate(cx.listener(
                    |s, _, _, cx| {
                        s.tools.wine.library.selected = None;
                        s.tools.wine.forget = None;
                        cx.notify()
                    },
                )),
            ))
            .child(body)
    }
}

fn order(records: &[Record], group: Group, query: &str, prefs: Table) -> Vec<usize> {
    let words = query.split_whitespace().collect::<Vec<_>>();
    let mut ids = records
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            ((group == Group::All || group == r.group) && words.iter().all(|q| r.query.contains(q)))
                .then_some(i)
        })
        .collect::<Vec<_>>();
    ids.sort_unstable_by(|&a, &b| records[a].compare(&records[b], prefs));

    ids
}

/// This is only a display snapshot. Executable launches still read the
/// program and current profile and resolve the requested runner.
pub(in crate::ui::tools) struct Prepared {
    steam: Arc<Steam>,
    detected: Arc<Runtimes>,
    data: Arc<Vec<Record>>,
    order: Vec<usize>,
    prefs: Table,
    at: Instant,
}
impl Prepared {
    pub(in crate::ui::tools) fn load(prefs: Table) -> Option<Self> {
        let policy = crate::prefetch::Metadata::snapshot();
        if !policy.directory(&home()) {
            return None;
        }
        Some(Self::read(prefs, true))
    }
    fn read(prefs: Table, speculative: bool) -> Self {
        let steam = Arc::new(crate::steam::discover(&[], true));
        let detected = Arc::new(if speculative {
            Runtimes::cached_inventory(&steam)
        } else {
            Runtimes::detect(&steam, None)
        });
        let data = Arc::new(Record::collect(&steam, &detected));
        let order = order(&data, Group::All, "", prefs);
        Self {
            steam,
            detected,
            data,
            order,
            prefs,
            at: Instant::now(),
        }
    }
}
impl Manager {
    pub(in crate::ui::tools) fn visible_rows(&self) -> usize {
        self.library.order.len()
    }
    pub(in crate::ui::tools) fn park(&mut self) -> Option<Prepared> {
        let v = &mut self.library;
        let (steam, at, prefs) = v.inventory.take()?;
        Some(Prepared {
            steam,
            detected: self.detected.clone(),
            data: v.data.clone(),
            order: std::mem::take(&mut v.order),
            prefs,
            at,
        })
    }
}
impl Browser {
    fn publish_library(&mut self, ready: Prepared, cx: &mut Context<Self>) {
        self.steam_ticket = Arc::new(());
        self.steam_places = None;
        self.steam = ready.steam.clone();
        let state = &mut self.tools.wine;
        state.loading = false;
        state.detected = ready.detected;
        let v = &mut state.library;
        if v.group == Group::All
            && self.tools.pages[&Windows].text.is_empty()
            && v.selected.is_none()
        {
            v.read = Arc::new(());
            v.filter = Arc::new(());
            v.pending = None;
            v.inventory = Some((ready.steam, ready.at, self.settings.library));
            v.data = ready.data;
            v.order = if ready.prefs == self.settings.library && ready.order.len() == v.data.len() {
                ready.order
            } else {
                order(&v.data, Group::All, "", self.settings.library)
            };
        } else {
            v.pending = Some((ready.data, ready.steam));
            self.order_library(true, cx);
        }
        cx.notify()
    }
    pub(super) fn open_library(&mut self, cx: &mut Context<Self>) {
        self.tools.wine.start(None);
        let mut flight = self.tools.warm.wine.join();
        if let Some(ready) = flight.as_ref().and_then(|rx| rx.try_recv().ok()) {
            let fresh = ready.at.elapsed() < Duration::from_secs(3);
            self.publish_library(ready, cx);
            if fresh {
                return;
            }
            flight = None;
        }
        // Keep visible rows during revalidation. A fast click joins the
        // single in-flight read instead of starting another manifest scan.
        self.steam_ticket = Arc::new(());
        let ticket = Arc::downgrade(&self.tools.wine.refresh);
        let prefs = self.settings.library;
        cx.spawn(async move |view, cx| {
            let ready = if let Some(rx) = flight {
                rx.recv().await.ok()
            } else {
                None
            };
            if ticket.strong_count() == 0 {
                return;
            }
            let ready = if let Some(ready) = ready {
                ready
            } else {
                cx.background_executor()
                    .spawn(async move { Prepared::read(prefs, false) })
                    .await
            };
            if ticket.strong_count() > 0 {
                let _ = view.update(cx, |s, cx| s.publish_library(ready, cx));
            }
        })
        .detach()
    }
}
