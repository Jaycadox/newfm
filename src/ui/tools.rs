//! Real workspace items with their own keyboard focus, scroll state and lifetime.
use super::*;
use crate::layout::Side;
use std::collections::HashMap;
mod export;
mod search;
mod windows;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Search,
    Usage,
    Windows,
    Convert,
}
use Kind::*;
impl Kind {
    pub const ALL: &'static [Self] = &[Search, Usage, Windows, Convert];
    pub fn command(self) -> Cmd {
        match self {
            Search => SystemSearch,
            Usage => DiskUsage,
            Windows => WindowsApps,
            Convert => ConvertFiles,
        }
    }
    pub fn title(self) -> &'static str {
        self.command().name()
    }
    pub fn icon(self) -> &'static str {
        self.command().icon()
    }
    fn placeholder(self) -> &'static str {
        match self {
            Search => "Search names · ext:pdf  size:>1m  path:work",
            Usage => "Filter items…",
            Convert => "Source file path…",
            Windows => "Executable path or search Steam games…",
        }
    }
}
#[derive(Default)]
pub struct Tools {
    pages: HashMap<Kind, Page>,
    pub return_to: Option<Kind>,
    wine: windows::Manager,
    export: export::Export,
}
struct Page {
    input: Entity<InputState>,
    text: String,
    scroll: UniformListScrollHandle,
    selected: usize,
    report: search::Report,
    fields: Vec<Entity<InputState>>,
    body: ScrollHandle,
}
impl Tools {
    pub fn running(&self, k: Kind) -> bool {
        k == Convert && self.export.running.is_some()
    }
    pub fn busy(&self) -> bool {
        Kind::ALL.iter().any(|&k| self.running(k))
    }
    pub fn close(&mut self, k: Kind, cx: &mut App) {
        if k == Convert {
            if let Some(im) = self.export.visual.frame.take() {
                cx.drop_image(im, None)
            }
            self.export = Default::default()
        }
        self.pages.remove(&k);
        if k == Windows {
            self.wine = Default::default();
        }
    }
    pub fn focused(&self, w: &Window, cx: &App) -> Option<Kind> {
        self.pages
            .iter()
            .find(|(_, p)| {
                p.input.read(cx).focus_handle(cx).is_focused(w)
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
fn action(id: impl Into<ElementId>, title: impl Into<SharedString>, active: bool) -> Stateful<Div> {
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
fn panel_input(input: &Entity<InputState>) -> Div {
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
        self.dismiss(w, cx);
        self.customize(w);
        let target = Item::Files(self.local_pane(w));
        let item = Item::Tool(k);
        let new = self.workspace.owner(item).is_none();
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
                p.text = text;
                p.selected = 0;
                match k {
                    Search | Usage => s.query_index(k, cx),
                    Windows | Convert => {}
                }
                cx.notify();
            })
            .detach();
            self.tools.pages.insert(
                k,
                Page {
                    input,
                    text: String::new(),
                    scroll: UniformListScrollHandle::new(),
                    selected: 0,
                    report: Default::default(),
                    fields: vec![],
                    body: Default::default(),
                },
            );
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
        match k {
            Convert if new || path.is_some() => {
                let mut files = if let Some(path) = path {
                    vec![path]
                } else if self.available(ConvertFiles) {
                    self.selected()
                } else {
                    vec![]
                };
                files.sort();
                self.export_load(files, w, cx)
            }
            Windows if new || path.is_some() => self.windows_load(path, w, cx),
            Search | Usage if new || path.is_some() => {
                let root = path.unwrap_or_else(|| {
                    if k == Search {
                        home()
                    } else {
                        self.tab().path.clone()
                    }
                });
                self.scan_index(k, root, false, false, cx);
            }
            _ => {}
        }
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
        match key {
            "escape" if editing => self.tools.focus(k, w, cx),
            "enter" if k == Convert && m.control => {
                self.export_key(key, true, w, cx);
            }
            _ if editing => return true,
            "w" if m.control => self.layout_close(Item::Tool(k), w, cx),
            "tab" if m.control => self.layout_cycle(Item::Tool(k), m.shift, w, cx),
            "l" if m.control && m.shift => {
                self.workspace
                    .popup(Item::Tool(k), content_bounds(w).center(), w);
                cx.notify()
            }
            "p" if m.control => self.run(Palette, w, cx),
            "," if m.control => self.run(Settings, w, cx),
            "f" if m.control && m.shift => self.run(SystemSearch, w, cx),
            "f" if m.control => self.tools.pages[&k]
                .input
                .update(cx, |i, cx| i.select_all(w, cx)),
            "escape" if !self.tools.pages[&k].text.is_empty() => {
                self.set_tool_input(k, String::new(), w, cx);
                if matches!(k, Search | Usage) {
                    self.query_index(k, cx)
                }
            }
            _ => {
                let used = match k {
                    Search | Usage => self.index_key(k, key, m, w, cx),
                    Windows => self.windows_key(key, w, cx),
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
        let _ = w;
        let view = match k {
            Search | Usage => self.index_panel(k, width, cx),
            Windows => self.windows_panel(width, cx),
            Convert => self.export_panel(width, cx),
        };
        div()
            .size_full()
            .overflow_hidden()
            .on_any_mouse_down(cx.listener(move |s, _, w, cx| {
                // Allow child inputs to take focus first. A plain button should
                // keep tool shortcuts active instead of focusing the file list.
                if !w.default_prevented() {
                    s.tools.focus(k, w, cx);
                    w.prevent_default();
                }
            }))
            .child(view.size_full().overflow_hidden())
    }
    pub fn reveal_path(
        &mut self,
        path: PathBuf,
        dir: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if dir {
            path.clone()
        } else {
            path.parent().unwrap_or(&path).to_owned()
        };
        self.active = self.local_pane(w);
        self.layout_select(Item::Files(self.active), w, cx);
        self.go(target, true, cx);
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
            .child(self.viewport(Surface::Tools(k), Some(h), contents, cx))
            .child(Scrollbar::vertical(h).id(("tools-scroll", k as usize)))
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
