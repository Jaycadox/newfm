//! Real workspace items with their own keyboard focus, scroll state and lifetime.
use super::*;
use crate::layout::Side;
use std::collections::HashMap;
mod boot;
mod confirm;
mod impact;
use confirm::{Armed, Stamp};
mod downloads;
mod export;
mod navigation;
mod remote;
mod resume;
pub(super) use resume::SavedTool;
mod picker;
use navigation::Link;
mod search;
mod sheet;
use picker::Pick;
pub(crate) use search::Batch;
use sheet::primary_button;
mod services;
mod software;
mod tasks;
pub(crate) mod warm;
mod windows;

pub use crate::activation::Tool as Kind;
use Kind::*;
impl Kind {
    pub(super) fn tabs() -> Vec<Self> {
        Self::ALL
            .iter()
            .copied()
            .filter(|k| k.application())
            .collect()
    }
    pub fn command(self) -> Cmd {
        match self {
            Search => SystemSearch,
            Usage => DiskUsage,
            Windows => WindowsApps,
            Convert => ConvertFiles,
            Tasks => TaskManager,
            Services => ServiceManager,
            Software => PackageManager,
            Media => BootMedia,
            Remote => RemoteTasks,
        }
    }
    pub fn title(self) -> &'static str {
        if self == Remote {
            return "Remote host";
        }
        self.command().name()
    }
    pub fn icon(self) -> &'static str {
        self.command().icon()
    }
    fn placeholder(self) -> &'static str {
        match self {
            Remote => "Filter this host…",
            Search => "Search files and folders",
            Usage => "Filter items…",
            Tasks => "Filter processes, users or services…",
            Services => "Filter services…",
            Software => "Search packages…",
            Convert => "Convert to…",
            Media => "Choose a disk image",
            Windows => "Search games, profiles and prefixes…",
        }
    }
}
#[derive(Default)]
pub struct Tools {
    warm: warm::Warm,
    history: navigation::History,
    downloads: downloads::Downloads,
    retention: search::Storage,
    sheet: Option<sheet::Sheet>,
    minimized: Option<Kind>,
    picker: Option<picker::Picker>,
    pages: HashMap<Kind, Page>,
    pub return_to: Option<Kind>,
    pub inspect: Option<(Kind, Entry)>,
    wine: windows::Manager,
    export: export::Export,
    tasks: tasks::Monitor,
    services: services::ServicesView,
    timings: impact::Timings,
    software: software::Store,
    media: boot::Studio,
    remote: remote::Session,
}
struct Page {
    first_draw: std::cell::Cell<Option<Instant>>,
    interaction: u64,
    input: Entity<InputState>,
    text: String,
    scroll: UniformListScrollHandle,
    selected: usize,
    report: search::Report,
    fields: Vec<Entity<InputState>>,
    body: ScrollHandle,
}
impl Tools {
    pub(crate) fn needs_steam_games(&self) -> bool {
        self.pages.contains_key(&Windows)
    }
    pub(super) fn has_sheet(&self) -> bool {
        self.sheet.is_some()
    }
    pub fn running(&self, k: Kind) -> bool {
        k == Convert && self.export.running.is_some() || k == Media && self.media.running.is_some()
    }
    pub fn busy(&self) -> bool {
        Kind::ALL.iter().any(|&k| self.running(k))
    }
    pub fn close(&mut self, k: Kind, cx: &mut App) {
        if self.sheet.is_some_and(|s| s.kind == k) {
            self.sheet = None;
            self.picker = None;
        }
        if self.minimized == Some(k) {
            self.minimized = None;
        }
        if k == Convert {
            if let Some(im) = self.export.visual.frame.take() {
                cx.drop_image(im, None)
            }
            self.export = Default::default()
        }
        self.history.close(k);
        if let Some(page) = self.pages.remove(&k)
            && matches!(k, Search | Usage)
            && !self.pages.keys().any(|k| matches!(k, Search | Usage))
            && let Some(cached) = page.report.park()
        {
            self.warm.index.put(cached)
        }
        if k == Media {
            self.media = Default::default()
        }
        if k == Remote {
            self.remote = Default::default();
        }
        if k == Software {
            if let Some(prepared) = self.software.park() {
                self.warm.packages.put(prepared)
            }
            self.software = Default::default()
        }
        if k == Tasks {
            if let Some(sample) = self.tasks.park() {
                self.warm.processes.put(sample);
            }
            self.tasks = Default::default()
        }
        if k == Services {
            if let Some(data) = self.services.park() {
                self.warm.units.put(data);
            }
            self.services = Default::default()
        }
        if self.return_to == Some(k) {
            self.return_to = None
        }
        if k == Windows {
            if let Some(ready) = self.wine.park() {
                self.warm.wine.put(ready)
            }
            self.wine = Default::default();
        }
    }
    fn interact(&mut self, k: Kind) {
        if let Some(p) = self.pages.get_mut(&k) {
            p.interaction = p.interaction.wrapping_add(1);
        }
    }
    pub fn focused(&self, w: &Window, cx: &App) -> Option<Kind> {
        self.pages
            .iter()
            .find(|(_, p)| {
                p.input.read(cx).focus_handle(cx).is_focused(w)
                    || p.report.content_focus(w, cx)
                    || p.fields
                        .iter()
                        .any(|f| f.read(cx).focus_handle(cx).is_focused(w))
            })
            .map(|(&k, _)| k)
    }
    pub fn focus(&self, k: Kind, w: &mut Window, cx: &mut Context<Browser>) {
        if let Some(p) = self.pages.get(&k) {
            p.input.update(cx, |i, cx| i.focus(w, cx))
        }
    }
}
pub(super) fn action(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let p = palette();
    row()
        .id(id)
        .h(dp(25.))
        .px_2()
        .gap_1()
        .flex_shrink_0()
        .rounded(dp(4.))
        .cursor_pointer()
        .text_size(text_dp(12.))
        .text_color(rgb(if active { p.text } else { p.soft }))
        .when(active, |d| d.bg(rgb(p.accent).opacity(0.2)))
        .hover(|d| d.bg(rgb(p.hover)).text_color(rgb(p.text)))
        .child(title.into())
}
fn glyph(
    id: impl Into<ElementId>,
    symbol: &'static str,
    hint: impl Into<SharedString>,
) -> Stateful<Div> {
    let hint = hint.into();
    button(id)
        .size(dp(25.))
        .child(icon(symbol, 16., palette().soft))
        .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx))
}
fn bar() -> Div {
    row()
        .flex_shrink_0()
        .gap_1()
        .px_2()
        .py_1()
        .overflow_hidden()
        .border_b_1()
        .border_color(rgb(palette().line))
}
fn application_icon(
    key: Option<&crate::apps::Icon>,
    fallback: &'static str,
    color: u32,
    size: f32,
) -> AnyElement {
    use gpui::StyledImage;
    if let Some(key) = key {
        key.image()
            .size(dp(size))
            .flex_shrink_0()
            .with_fallback(move || icon(fallback, size, color).into_any_element())
            .with_loading(move || icon(fallback, size, color).into_any_element())
            .into_any_element()
    } else {
        icon(fallback, size, color).into_any_element()
    }
}
pub(super) fn panel_input(input: &Entity<InputState>) -> Div {
    row()
        .flex_1()
        .min_w_0()
        .h(dp(28.))
        .rounded(dp(4.))
        .bg(rgb(palette().bar))
        .px_1()
        .child(
            Input::new(input)
                .prefix(icon("search", 15., palette().soft))
                .appearance(false)
                .flex_1(),
        )
}
impl Browser {
    pub fn open_tool(
        &mut self,
        k: Kind,
        side: Side,
        path: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if k == Convert {
            let files = match path {
                Some(file) => vec![file],
                None if self.available(ConvertFiles) => self.selected(),
                None => vec![],
            };
            self.convert_files(files, w, cx);
            return;
        }
        let contextual = k == Media || k == Windows && path.is_some();
        let link = match (k, path.as_ref()) {
            (Search | Usage, Some(path)) => Link::Scope(path.clone()),
            (Software, Some(_)) if !self.tools.software.busy() => Link::Package { manifest: false },
            _ => Link::Tab,
        };
        let new = self.prepare_tool(k, side, contextual, link, w, cx);
        match k {
            Media => self.media_open(path, w, cx),
            Services if new => self.units_poll(cx),
            Software if new || path.is_some() => {
                self.leave_manifest(w, cx);
                self.software_open(path, cx)
            }
            Windows if new || path.is_some() => self.windows_load(path, w, cx),
            Search | Usage if new || path.is_some() => {
                let root = path.unwrap_or_else(crate::catalog::system_root);
                self.choose_scope(k, root, cx);
            }
            _ => {}
        }
    }
    fn prepare_tool(
        &mut self,
        k: Kind,
        side: Side,
        contextual: bool,
        link: Link,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dialog.is_some() {
            self.dismiss(w, cx);
        }
        if !contextual {
            self.customize(w);
        }
        let target = self
            .tools
            .focused(w, cx)
            .map(Item::Tool)
            .filter(|item| self.workspace.owner(*item) == Some(w.window_handle().window_id()))
            .unwrap_or_else(|| Item::Files(self.local_pane(w)));
        let item = Item::Tool(k);
        let new = !self.tools.pages.contains_key(&k);
        let timing = (!contextual && std::env::var_os("NEWFM_TIMING").is_some()).then(Instant::now);
        if !contextual && !(new && self.app_window(w) == Some(k)) {
            self.record_tool(k, link, new, w, cx);
        }
        if new && k == Tasks {
            self.application_mode();
            self.seed_processes();
        }
        if new {
            let input = cx.new(|cx| InputState::new(w, cx).placeholder(k.placeholder()));
            cx.subscribe(&input, move |s, i, ev, cx| {
                if !matches!(ev, EditEvent::Change) {
                    return;
                }
                let Some(p) = s.tools.pages.get_mut(&k) else {
                    return;
                };
                if p.input != i {
                    return;
                }
                let text = i.read(cx).value().to_string();
                if p.text == text {
                    return;
                }
                p.interaction = p.interaction.wrapping_add(1);
                p.text = text;
                p.selected = 0;
                match k {
                    Search | Usage => s.query_index(k, cx),
                    Windows => s.filter_library(cx),
                    Convert => p.scroll.scroll_to_item(0, ScrollStrategy::Top),
                    Media => s.media_edited(),
                    Tasks => s.task_filter(cx),
                    Services => s.units_filter(cx),
                    Software => s.filter_packages(cx),
                    Remote => s.remote_filter(),
                }
                cx.notify();
            })
            .detach();
            self.tools.pages.insert(
                k,
                Page {
                    first_draw: Default::default(),
                    interaction: 0,
                    input,
                    text: String::new(),
                    scroll: UniformListScrollHandle::new(),
                    selected: 0,
                    report: Default::default(),
                    fields: vec![],
                    body: Default::default(),
                },
            );
        }
        if contextual {
            self.start_sheet(k, w, cx);
            return new;
        }
        if new && k == Services {
            self.seed_services();
        }
        self.tools.pages[&k].first_draw.set(timing);
        if new {
            self.workspace.add(target, item, side);
        }
        if let Some(id) = self.workspace.owner(item)
            && id != w.window_handle().window_id()
        {
            self.workspace.select(item);
            self.focus_in_window(id, item, cx);
        } else {
            self.layout_select(item, w, cx);
        }
        new
    }
    pub fn tool_keys(
        &mut self,
        e: &KeystrokeEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dialog.is_some() || self.full {
            return false;
        }
        let Some(k) = self.tools.focused(w, cx) else {
            return false;
        };
        if !self.workspace.active_here(w, Item::Tool(k)) {
            return false;
        }
        let editing = self.tools.pages[&k]
            .fields
            .iter()
            .any(|f| f.read(cx).focus_handle(cx).is_focused(w));
        let m = e.keystroke.modifiers;
        let key = e.keystroke.key.as_str();
        if matches!(
            key,
            "up" | "down"
                | "pageup"
                | "pagedown"
                | "enter"
                | "left"
                | "right"
                | "space"
                | "backspace"
                | "f5"
        ) {
            self.tools.interact(k);
        }
        let in_contents = k == Search && self.tools.pages[&k].report.content_focus(w, cx);
        match key {
            "space"
                if k == Software
                    && m.control
                    && self.preview_manifest(self.tools.pages[&Software].selected, w, cx) => {}
            "g" if k == Search && m.control && !editing => self.open_contents(w, cx),
            "enter" if in_contents => self.read_contents(w, cx),
            _ if in_contents
                && key != "escape"
                && !(m.control && matches!(key, "w" | "l" | "f" | "p" | "tab")) =>
            {
                return true;
            }
            "l" if m.control && !m.shift && matches!(k, Search | Usage) => {
                self.edit_scope(k, true, w, cx)
            }
            "enter" if editing && matches!(k, Search | Usage) => self.end_scope(k, true, w, cx),
            "escape" if matches!(k, Search | Usage) && !self.tools.pages[&k].fields.is_empty() => {
                self.end_scope(k, false, w, cx)
            }
            "escape" if k == Media && self.media_escape(w, cx) => {}
            "escape" if editing => self.tools.focus(k, w, cx),
            "enter" if k == Software && m.control => self.package_online(cx),
            "enter" if k == Convert && m.control => {
                self.export_key(key, true, w, cx);
            }
            _ if editing => return true,
            "w" if m.control && self.app_window(w) == Some(k) => {
                if self.window_close(w, cx) {
                    w.remove_window()
                }
            }
            "w" if m.control && self.app_window(w).is_some() => self.tool_back(k, w, cx),
            "w" if m.control => self.layout_close(Item::Tool(k), w, cx),
            "tab" if m.control && self.app_window(w).is_some() => {}
            "o" if k == Windows && m.control => self.choose_input(k, w, cx),
            "tab" if m.control => self.layout_cycle(Item::Tool(k), m.shift, w, cx),
            "l" if m.control && m.shift => {
                self.workspace
                    .popup(Item::Tool(k), content_bounds(w).center(), w);
                cx.notify()
            }
            "p" if m.control => self.run(Palette, w, cx),
            "," if m.control => self.run(Settings, w, cx),
            "f" if m.control && m.shift => self.run(SystemSearch, w, cx),
            "f" if m.control => {
                if matches!(k, Search | Usage) {
                    self.edit_result_query(k, cx);
                }
                self.tools.focus(k, w, cx);
                self.tools.pages[&k]
                    .input
                    .update(cx, |i, cx| i.select_all(w, cx));
            }
            "escape"
                if self
                    .tools
                    .inspect
                    .as_ref()
                    .is_some_and(|(source, _)| *source == k) =>
            {
                self.close_preview(w, cx)
            }
            "escape" if matches!(k, Search | Usage) && self.clear_results(k, cx) => {}
            "escape" if matches!(k, Search | Usage) && self.close_index_filters(k, cx) => {}
            "escape" if k == Search && self.close_contents(w, cx) => {}
            "escape" if k == Usage && self.close_duplicates(w, cx) => {}
            "escape" if k == Remote && self.remote_escape(w, cx) => {}
            "escape" if self.linked_back(k, w, cx) => {}
            "escape" if k == Software && self.manifest_back(w, cx) => {}
            "escape" if k == Software && self.software_escape(cx) => {}
            "escape" if k == Services && self.clear_unit_review(w, cx) => {}
            "escape" if k == Windows && self.library_back(cx) => {}
            "escape" if k == Tasks && self.clear_task_review(w, cx) => {}
            "escape" if !self.tools.pages[&k].text.is_empty() => {
                self.set_tool_input(k, String::new(), w, cx);
                match k {
                    Search | Usage => self.query_index(k, cx),
                    Tasks => self.task_filter(cx),
                    Services => self.units_filter(cx),
                    Software => self.filter_packages(cx),
                    Remote => self.remote_filter(),
                    Windows => self.filter_library(cx),
                    Media => self.media_edited(),
                    _ => {}
                }
            }
            _ => {
                let used = match k {
                    Search | Usage => self.index_key(k, key, m, w, cx),
                    Windows => self.windows_key(key, w, cx),
                    Tasks => self.task_key(key, w, cx),
                    Services => self.service_key(key, w, cx),
                    Software => self.package_key(key, w, cx),
                    Media => self.media_key(key, m, w, cx),
                    Remote => self.remote_key(key, w, cx),
                    Convert => self.export_key(key, m.control, w, cx),
                };
                if !used {
                    return true;
                }
            }
        }
        cx.stop_propagation();
        w.prevent_default();
        true
    }
    fn tool_list(
        &self,
        k: Kind,
        n: usize,
        cx: &Context<Self>,
        render: impl Fn(&Self, usize, &mut Window, &mut Context<Self>) -> AnyElement + 'static,
    ) -> Div {
        let view = cx.weak_entity();
        let h = &self.tools.pages[&k].scroll;
        let list = uniform_list(("tool-list", k as usize), n, move |range, w, cx| {
            view.update(cx, |s, cx| {
                if !s.tools.pages.contains_key(&k) {
                    return vec![];
                }
                range.map(|i| render(s, i, w, cx)).collect::<Vec<_>>()
            })
            .unwrap_or_default()
        })
        .track_scroll(h)
        .size_full();
        div()
            .relative()
            .min_h_0()
            .flex_1()
            .overflow_hidden()
            .child(self.list_view(Surface::Tools(k), h, list, cx))
            .child(Scrollbar::vertical(h).id(("tools-scroll", k as usize)))
    }
    pub(super) fn tool_body(&self, k: Kind, width: f32, w: &Window, cx: &Context<Self>) -> Div {
        if !self.tools.pages.contains_key(&k) {
            return div();
        }
        let width = width / units(1.);
        let view = match k {
            Search | Usage => self.index_panel(k, width, w, cx),
            Windows => self.windows_panel(width, cx),
            Tasks => {
                let height = self
                    .workspace
                    .rect(w, Item::Tool(Tasks))
                    .map_or(500., |r| r.h / units(1.) - 35.);
                self.tasks_panel(width, height, cx)
            }
            Services => self.units_panel(width, cx),
            Software => self.software_panel(width, cx),
            Remote => self.remote_panel(width, cx),
            Media => self.boot_panel(width, cx),
            Convert => self.export_panel(width, cx),
        };
        self.trace_tool_draw(k);
        div()
            .size_full()
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(move |s, _, w, cx| {
                // Nested buttons can stop the event, even on mouse-down.
                // Record the actual source dock before those actions run.
                if s.dialog.is_none() && s.tools.sheet.is_none() {
                    s.tools.interact(k);
                    if s.tools.focused(w, cx) != Some(k) {
                        s.tools.focus(k, w, cx)
                    }
                }
            }))
            .on_any_mouse_down(cx.listener(move |s, _, w, cx| {
                // Allow child inputs to take focus first. A plain button should
                // keep tool shortcuts active instead of focusing the file list.
                if s.dialog.is_none() && !w.default_prevented() {
                    s.tools.focus(k, w, cx);
                    w.prevent_default();
                }
            }))
            .when(effects::translucent(), |d| {
                d.bg(Layer::Files.paint(palette().bg))
            })
            .child(view.size_full().overflow_hidden())
    }
    pub fn reveal_path(
        &mut self,
        path: PathBuf,
        dir: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.app_window(w).is_some() {
            self.app_reveal(path, dir, cx);
            return;
        }
        let target = if dir {
            path.clone()
        } else {
            path.parent().unwrap_or(&path).to_owned()
        };
        if let Some(k) = self.tools.focused(w, cx)
            && self.workspace.owner(Item::Tool(k)) == Some(w.window_handle().window_id())
        {
            self.layout_file(Item::Tool(k), target, Side::Tab, cx);
            self.remember_result(k);
            self.layout_select(Item::Files(self.active), w, cx);
        } else {
            self.active = self.local_pane(w);
            self.layout_select(Item::Files(self.active), w, cx);
            self.go(target, true, cx);
        }
        if !dir {
            self.tab_mut().created = Some(path)
        }
    }
}

impl Browser {
    fn set_tool_input(&mut self, k: Kind, text: String, w: &mut Window, cx: &mut Context<Self>) {
        let p = self.tools.pages.get_mut(&k).unwrap();
        p.text = text.clone();
        p.selected = 0;
        p.input.update(cx, |i, cx| i.set_value(text, w, cx));
        cx.notify()
    }
    fn form_fields(
        &mut self,
        k: Kind,
        fields: &[(&str, &str)],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tools.pages.get_mut(&k).unwrap().fields = fields
            .iter()
            .map(|(placeholder, value)| {
                cx.new(|cx| {
                    let mut input = InputState::new(w, cx).context_menu(false);
                    input.set_placeholder(placeholder.to_string(), w, cx);
                    input.set_value(value.to_string(), w, cx);
                    input
                })
            })
            .collect()
    }
    fn form_value(&self, k: Kind, i: usize, cx: &App) -> String {
        self.tools.pages[&k]
            .fields
            .get(i)
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }
    fn form_field(&self, k: Kind, i: usize, title: &'static str) -> Div {
        let Some(input) = self.tools.pages[&k].fields.get(i) else {
            return div();
        };
        row()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(small(title).min_w(dp(83.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(dp(29.))
                    .bg(rgb(palette().bar))
                    .border_1()
                    .border_color(rgb(palette().line))
                    .rounded(dp(4.))
                    .px_1()
                    .child(Input::new(input).appearance(false)),
            )
    }
    fn tool_scroll(&self, k: Kind, body: Div, cx: &Context<Self>) -> Div {
        let h = &self.tools.pages[&k].body;
        let contents = body
            .id(("tool-scroll", k as usize))
            .track_scroll(h)
            .size_full()
            .overflow_y_scroll();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(self.viewport(Surface::ToolDetails(k), Some(h), contents, cx))
            .child(Scrollbar::vertical(h).id(("tool-details-scroll", k as usize)))
    }
}
fn section(title: impl Into<SharedString>) -> Div {
    row()
        .h(dp(27.))
        .flex_shrink_0()
        .gap_2()
        .child(small(title).font_weight(FontWeight::SEMIBOLD))
}
fn form_toggle(id: impl Into<ElementId>, title: &'static str, on: bool) -> Stateful<Div> {
    row()
        .id(id)
        .px_1()
        .gap_2()
        .h(dp(29.))
        .flex_shrink_0()
        .cursor_pointer()
        .rounded(dp(4.))
        .hover(|d| d.bg(rgb(palette().hover)))
        .child(
            row()
                .size(dp(15.))
                .rounded(dp(3.))
                .border_1()
                .border_color(rgb(if on { palette().accent } else { palette().soft }))
                .when(on, |d| {
                    d.bg(rgb(palette().accent))
                        .child(icon("check", 13., 0xffffff))
                }),
        )
        .child(div().truncate().child(title))
}

/// Schedule from a visible render only. A hidden tab can finish its current
/// read, then the next deadline expires without scheduling another sample.
#[derive(Default)]
struct Timer {
    pending: bool,
    due: Option<Instant>,
    ticket: Arc<()>,
}
impl Timer {
    fn reset(&mut self) {
        *self = Self::default()
    }
    fn ready(&mut self, k: Kind, cx: &mut Context<Browser>) -> bool {
        if self.pending {
            return false;
        }
        let Some(wait) = self
            .due
            .and_then(|v| v.checked_duration_since(Instant::now()))
        else {
            return true;
        };
        self.pending = true;
        let ticket = Arc::downgrade(&self.ticket);
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(wait).await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let timer = match k {
                    Tasks => &mut s.tools.tasks.timer,
                    Services => &mut s.tools.services.timer,
                    Media => &mut s.tools.media.timer,
                    Remote => &mut s.tools.remote.timer,
                    _ => return,
                };
                timer.pending = false;
                if s.workspace.visible_anywhere(Item::Tool(k))
                    || s.tools.sheet.is_some_and(|v| v.kind == k)
                {
                    cx.notify()
                }
            });
        })
        .detach();
        false
    }
}
impl Browser {
    pub(crate) fn dismiss_tool_menu(&mut self, w: &Window) {
        if self.workspace.rect(w, Item::Tool(Tasks)).is_some() {
            self.task_pointer(w, false);
        }
    }
    pub(super) fn live_tools(&mut self, w: &Window, cx: &mut Context<Self>) {
        if self
            .tools
            .sheet
            .is_some_and(|s| s.kind == Media && s.window == w.window_handle().window_id())
        {
            self.media_poll(cx)
        }
        if self.workspace.rect(w, Item::Tool(Tasks)).is_some() {
            self.task_pointer(w, false);
            self.poll_tasks(cx)
        }
        if self.workspace.rect(w, Item::Tool(Services)).is_some() {
            self.poll_services(cx)
        }
        if self.workspace.rect(w, Item::Tool(Remote)).is_some() {
            self.remote_poll(cx)
        }
    }
    fn tool_complete(&mut self, k: Kind, status: String, cx: &mut Context<Self>) {
        if matches!(k, Software | Windows) {
            self.tools.warm.wine.cancel();
            self.tools.warm.packages.cancel();
            self.refresh_doctor(cx);
            if k == Windows && self.tools.pages.contains_key(&Software) {
                self.package_finished(status.clone(), cx)
            }
            if k == Software && self.tools.pages.contains_key(&Windows) {
                self.windows_refresh(None, cx)
            }
        }
        if !self.tools.pages.contains_key(&k) {
            return;
        }
        match k {
            Software => self.package_finished(status, cx),
            Remote => self.remote_complete(status, cx),
            Windows => {
                self.windows_refresh(Some(status), cx);
                self.proton_changed(cx)
            }
            Services => {
                self.tools.services.status = status;
                self.units_refresh(cx)
            }
            _ => {}
        }
        cx.notify()
    }
    fn reset_tool_position(&mut self, k: Kind) {
        if let Some(p) = self.tools.pages.get_mut(&k) {
            p.selected = 0;
            p.scroll.scroll_to_item(0, ScrollStrategy::Top);
            p.body.set_offset(Default::default());
        }
    }
    fn scroll_tool_to(&mut self, k: Kind, n: usize) {
        let p = self.tools.pages.get_mut(&k).unwrap();
        p.selected = n;
        p.scroll.scroll_to_item(n, ScrollStrategy::Nearest)
    }
}
fn command_review(
    title: String,
    cancel: impl Fn(&mut Browser, &mut Context<Browser>) + 'static,
    run: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    cx: &Context<Browser>,
) -> Div {
    row()
        .gap_2()
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_y_1()
        .border_color(rgb(palette().line))
        .bg(rgb(palette().bar))
        .child(icon(
            "shield-account",
            16.,
            if palette().light { 0xad6d11 } else { 0xe6b65a },
        ))
        .child(div().flex_1().min_w_0().child(title))
        .child(
            action("cancel-plan", "Cancel", false)
                .on_activate(cx.listener(move |s, _, _, cx| cancel(s, cx))),
        )
        .child(
            primary_button("apply-plan", "Continue", true)
                .on_release(cx.listener(move |s, _, w, cx| run(s, w, cx))),
        )
}
fn pill(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cx: &Context<Browser>,
    f: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
) -> Stateful<Div> {
    action(id, text, false).on_activate(cx.listener(move |s, _, w, cx| f(s, w, cx)))
}
fn info_pair(title: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    row()
        .gap_1()
        .h(dp(24.))
        .flex_shrink_0()
        .min_w_0()
        .child(small(title).w(dp(122.)).truncate())
        .child(div().flex_1().truncate().child(value.into()))
}
fn copyable(
    id: impl Into<ElementId>,
    title: String,
    value: String,
    cx: &Context<Browser>,
) -> Stateful<Div> {
    let tip = value.clone();
    info_pair(title, value.clone())
        .id(id)
        .cursor_pointer()
        .hover(|d| d.bg(rgb(palette().hover)))
        .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
        .on_activate(cx.listener(move |_, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()))
        }))
}
fn empty_note(text: impl Into<SharedString>) -> Div {
    row().px_3().py_2().gap_1().child(small(text))
}
impl Browser {
    fn priority_name(
        &self,
        title: impl Into<SharedString>,
        priority: bool,
        window: &Window,
    ) -> Div {
        div()
            .min_w_0()
            .flex_1()
            .truncate()
            .when(priority, |d| {
                d.when(self.fonts().interface.is_empty(), |d| {
                    d.font_family(executable_font(window))
                })
                .font_weight(FontWeight::BOLD)
            })
            .child(title.into())
    }
}
// Keep locally installed software and per-user services visually distinct
// even when a custom accent is warm or the active color is monochrome.
fn priority_row(line: Stateful<Div>, priority: bool, selected: bool) -> Stateful<Div> {
    let p = palette();
    let blue = rgb(if p.light { 0x1c64cb } else { 0x277af1 });
    line.when(priority, |d| {
        d.bg(blue.opacity(if selected {
            0.32
        } else if p.light {
            0.09
        } else {
            0.135
        }))
        .when(!selected, |d| d.hover(move |d| d.bg(blue.opacity(0.23))))
    })
    .when(selected, |d| {
        d.relative().child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(dp(2.))
                .bg(rgb(p.accent)),
        )
    })
    .when(!priority, |d| {
        d.when(selected, |d| d.bg(rgb(p.accent).opacity(0.2)))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(p.hover))))
    })
}
fn status_tone(on: bool, bad: bool) -> u32 {
    if bad {
        0xf07575
    } else if on {
        0x49b993
    } else {
        palette().soft
    }
}
