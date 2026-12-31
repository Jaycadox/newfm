//! Real workspace items with their own keyboard focus, scroll state and lifetime.
use super::*;
use crate::layout::Side;
use std::collections::HashMap;
mod search;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Search,
    Usage,
}
use Kind::*;
impl Kind {
    pub const ALL: &'static [Self] = &[Search, Usage];
    pub fn command(self) -> Cmd {
        match self {
            Search => SystemSearch,
            Usage => DiskUsage,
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
        }
    }
}
#[derive(Default)]
pub struct Tools {
    pages: HashMap<Kind, Page>,
}
struct Page {
    input: Entity<InputState>,
    text: String,
    scroll: UniformListScrollHandle,
    selected: usize,
    report: search::Report,
}
impl Tools {
    pub fn close(&mut self, k: Kind) {
        self.pages.remove(&k);
    }
    pub fn focused(&self, w: &Window, cx: &App) -> Option<Kind> {
        self.pages
            .iter()
            .find(|(_, p)| p.input.read(cx).focus_handle(cx).is_focused(w))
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
        let m = e.keystroke.modifiers;
        let key = e.keystroke.key.as_str();
        match key {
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
            "escape" if !self.tools.pages[&k].text.is_empty() => self.tools.pages[&k]
                .input
                .update(cx, |i, cx| i.set_value("", w, cx)),
            _ => {
                let used = match k {
                    Search | Usage => self.index_key(k, key, m, w, cx),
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
        };
        div()
            .size_full()
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(move |s, _, w, cx| s.tools.focus(k, w, cx)))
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
