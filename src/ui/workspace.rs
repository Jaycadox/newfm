use super::*;
use crate::layout::{
    Divider, Group,
    Item::{self, *},
    Node, PLACES_WIDTH, RAIL_WIDTH, Rect, Side,
};
use std::collections::HashMap;

pub struct Workspace {
    pub main: WindowId,
    roots: HashMap<WindowId, Node>,
    groups: HashMap<WindowId, Vec<Group>>,
    strips: HashMap<WindowId, Vec<ScrollHandle>>,
    moving: Option<(Item, Point<Pixels>, bool)>,
    sizing: Option<Divider>,
    menu: Option<(WindowId, Item, Point<Pixels>)>,
    pub full_window: Option<WindowId>,
    pub input_window: Option<WindowId>,
    pub follow: Option<usize>,
    last_shell: Option<usize>,
    places_strip: ScrollHandle,
    preview_strip: ScrollHandle,
    places_folded: bool,
}
impl Workspace {
    pub fn new(w: &Window) -> Self {
        Self {
            main: w.window_handle().window_id(),
            roots: HashMap::new(),
            groups: HashMap::new(),
            strips: HashMap::new(),
            moving: None,
            sizing: None,
            menu: None,
            full_window: None,
            input_window: None,
            follow: None,
            last_shell: None,
            places_strip: ScrollHandle::new(),
            preview_strip: ScrollHandle::new(),
            places_folded: false,
        }
    }
    pub(super) fn places_width(&self) -> f32 {
        units(if self.places_folded {
            RAIL_WIDTH
        } else {
            PLACES_WIDTH
        })
        .round()
    }
    pub fn custom(&self) -> bool {
        !self.roots.is_empty()
    }
    pub fn rect(&self, w: &Window, item: Item) -> Option<Rect> {
        self.groups
            .get(&w.window_handle().window_id())?
            .iter()
            .find(|g| !g.collapsed && g.active == item)
            .map(|g| g.rect)
    }
    pub fn visible(&self, w: &Window, i: usize) -> bool {
        !self.custom()
            || self
                .rect(w, if i == PREVIEW { Preview } else { Files(i) })
                .is_some()
    }
    pub fn owner(&self, item: Item) -> Option<WindowId> {
        self.roots
            .iter()
            .find_map(|(&k, r)| r.contains(item).then_some(k))
    }
    pub fn add(&mut self, target: Item, item: Item, side: Side) {
        if let Some(id) = self.owner(target) {
            self.roots.get_mut(&id).unwrap().insert(target, item, side)
        }
    }
    pub fn select(&mut self, item: Item) {
        if let Some(id) = self.owner(item) {
            self.roots.get_mut(&id).unwrap().select(item)
        }
    }
    pub fn begin(&mut self, item: Item, p: Point<Pixels>) {
        self.moving = Some((item, p, false))
    }
    pub fn popup(&mut self, item: Item, p: Point<Pixels>, w: &Window) {
        self.moving = None;
        self.menu = Some((w.window_handle().window_id(), item, p));
    }
    pub fn cancel(&mut self) -> bool {
        let active = self.moving.is_some() || self.sizing.is_some() || self.menu.is_some();
        self.moving = None;
        self.sizing = None;
        self.menu = None;
        active
    }
    pub fn visible_anywhere(&self, item: Item) -> bool {
        self.groups.iter().any(|(id, groups)| {
            Some(*id) != self.full_window && groups.iter().any(|g| !g.collapsed && g.active == item)
        })
    }
    pub fn active_here(&self, w: &Window, item: Item) -> bool {
        !self.custom() || self.rect(w, item).is_some()
    }
    fn neighbor(&self, w: &Window, item: Item) -> Option<Item> {
        let groups = self.groups.get(&w.window_handle().window_id())?;
        let group = groups.iter().find(|g| !g.collapsed && g.active == item)?;
        let pos = group.tabs.iter().position(|&t| t == item)?;
        group
            .tabs
            .get(pos + 1)
            .or_else(|| pos.checked_sub(1).and_then(|i| group.tabs.get(i)))
            .copied()
            .or_else(|| {
                groups
                    .iter()
                    .map(|g| g.active)
                    .find(|&i| matches!(i, Files(_)) && i != item)
            })
            .or_else(|| groups.iter().map(|g| g.active).find(|&i| i != item))
    }
    fn discard(&mut self, keep: impl Fn(Item) -> bool, cx: &mut Context<Browser>) {
        let mut empty = vec![];
        self.roots.retain(|&k, n| {
            let ok = n.retain(&keep);
            if !ok {
                empty.push(k)
            }
            ok
        });
        for id in empty {
            self.groups.remove(&id);
            self.strips.remove(&id);
            if id != self.main {
                close_surface(id, cx)
            }
        }
    }
}
fn close_surface(id: WindowId, cx: &mut Context<Browser>) {
    cx.defer(move |cx| {
        if let Some(handle) = cx.windows().into_iter().find(|h| h.window_id() == id) {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
    })
}
#[derive(Clone, Copy)]
enum Action {
    ShowPlaces,
    AddFile(Side),
    AddShell(Side),
    Inspector,
    Float,
    Return,
    Send(WindowId),
    Reset,
    Follow,
    Close,
}
impl Browser {
    // Convert only when a panel actually moves. Existing tab state stays intact.
    pub fn customize(&mut self, w: &Window) {
        if self.workspace.custom() {
            return;
        }
        let mut nodes = vec![];
        for i in 0..self.panes.len() {
            let cur = self.panes[i].current;
            let mut tabs = std::mem::take(&mut self.panes[i].tabs);
            let current = tabs.remove(cur);
            self.panes[i] = Pane::with_tabs(vec![current], 0);
            let mut items = vec![];
            for tab in tabs {
                items.push(Files(self.panes.len()));
                self.panes.push(Pane::with_tabs(vec![tab], 0));
            }
            items.insert(cur, Files(i));
            nodes.push(Node::Tabs(items, Files(i), false));
        }
        let mut root = nodes.remove(0);
        for n in nodes {
            root.split(n, Side::Right, 1. - self.split)
        }
        if self.inspector_dir.is_some() {
            let share = self.inspect_width(w)
                / (f32::from(content_bounds(w).size.width) - self.side_width(w)).max(1.);
            root.split(Node::one(Preview), Side::Right, share.clamp(0.15, 0.75));
        }
        if self.dock.visible
            && let Some(&first) = self.dock.panes.first()
        {
            let tabs = self
                .dock
                .sessions
                .iter()
                .filter(|(id, s)| s.revealed && (!self.dock.panes.contains(id) || **id == first))
                .map(|(&id, _)| Shell(id))
                .collect();
            let mut term = Node::Tabs(tabs, Shell(first), false);
            if let Some(&second) = self.dock.panes.get(1) {
                term.split(
                    Node::one(Shell(second)),
                    Side::Right,
                    1. - self.dock.ratio.unwrap_or(0.5),
                )
            }
            root.split(
                term,
                Side::Bottom,
                self.dock.height(w) / f32::from(content_bounds(w).size.height),
            );
            self.workspace.last_shell = Some(self.dock.active);
        }
        if !self.settings.no_sidebar {
            root.split(Node::one(Places), Side::Left, 0.5);
            root.fold(
                Places,
                self.workspace.places_folded || self.side_width(w) == 0.,
            );
        }
        self.workspace.roots.insert(self.workspace.main, root);
        self.watch_visible();
    }
    pub fn layout_sync(&mut self, w: &Window, cx: &mut Context<Self>) {
        if !self.workspace.custom() {
            if (self.dock.visible && self.settings.terminal_side != Side::Bottom)
                || (self.inspector_dir.is_some() && self.settings.preview_side != Side::Right)
            {
                self.customize(w);
                for (item, side) in [
                    (Preview, self.settings.preview_side),
                    (Shell(self.dock.active), self.settings.terminal_side),
                ] {
                    if self.workspace.owner(item).is_some() {
                        self.workspace
                            .roots
                            .get_mut(&self.workspace.main)
                            .unwrap()
                            .relocate(item, Files(self.active), side, None)
                    }
                }
            } else {
                return;
            }
        }
        let ws = &mut self.workspace;
        ws.discard(
            |i| match i {
                Files(n) => n < self.panes.len(),
                Shell(id) => self.dock.sessions.contains_key(&id),
                Preview => self.inspector_dir.is_some(),
                Places => !self.settings.no_sidebar,
                Tool(_) => true,
            },
            cx,
        );
        if !ws.roots.contains_key(&ws.main) {
            // Keep a file target in the main window even if its last tile closed.
            let i = self.panes.len();
            let path = self.panes[self.active].tab().path.clone();
            self.panes
                .push(Pane::new(path.clone(), self.settings.grid_for(&path)));
            ws.roots.insert(ws.main, Node::one(Files(i)));
            self.load(i, true, cx);
        }
        let ws = &mut self.workspace;
        if !self.settings.no_sidebar && ws.owner(Places).is_none() {
            ws.roots
                .get_mut(&ws.main)
                .unwrap()
                .split(Node::one(Places), Side::Left, 0.5);
        }
        if self.inspector_dir.is_some() && ws.owner(Preview).is_none() {
            ws.add(Files(self.active), Preview, self.settings.preview_side);
        }
        if self.dock.visible {
            let mut anchor = ws.last_shell.map(Shell).filter(|&i| ws.owner(i).is_some());
            for (&id, sh) in &self.dock.sessions {
                if !sh.revealed || ws.owner(Shell(id)).is_some() {
                    continue;
                }
                if let Some(a) = anchor {
                    ws.add(a, Shell(id), Side::Tab)
                } else {
                    ws.add(Files(self.active), Shell(id), self.settings.terminal_side)
                }
                anchor = Some(Shell(id));
            }
            if ws.last_shell != Some(self.dock.active)
                || anchor.is_some_and(|a| a != Shell(self.dock.active))
            {
                ws.select(Shell(self.dock.active));
            }
            ws.last_shell = Some(self.dock.active);
        }
    }
    pub fn layout_file(&mut self, target: Item, path: PathBuf, side: Side, cx: &mut Context<Self>) {
        let i = self.panes.len();
        self.panes
            .push(Pane::new(path.clone(), self.settings.grid_for(&path)));
        self.workspace.add(target, Files(i), side);
        self.active = i;
        self.load(i, true, cx);
        cx.notify()
    }
    pub fn layout_select(&mut self, item: Item, w: &mut Window, cx: &mut Context<Self>) {
        self.workspace.select(item);
        match item {
            Files(i) => {
                if self.tools.inspect.is_some() {
                    self.close_preview(w, cx);
                }
                self.active = i;
                self.focus.focus(w, cx)
            }
            Shell(id) => {
                self.dock.select(id);
                self.workspace.last_shell = Some(id);
                self.term_focus.focus(w, cx)
            }
            Preview => self.preview_focus.focus(w, cx),
            Places => self.focus.focus(w, cx),
            Tool(k) => self.tools.focus(k, w, cx),
        }
        cx.notify()
    }
    pub fn layout_cycle(&mut self, from: Item, back: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.workspace.roots.get_mut(&w.window_handle().window_id()) else {
            return;
        };
        if let Some(Node::Tabs(t, a, _)) = root.group(from) {
            let i = t.iter().position(|x| x == a).unwrap_or(0);
            let next = t[(i + if back { t.len() - 1 } else { 1 }) % t.len()];
            self.layout_select(next, w, cx)
        }
    }
    pub fn layout_close(&mut self, item: Item, w: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.workspace.neighbor(w, item);
        match item {
            Shell(id) => self.close_terminal(id, w, cx),
            Preview => self.close_preview(w, cx),
            Tool(k) => {
                if self.tools.running(k) {
                    self.message = "Cancel the active job before closing this tab".into();
                    cx.notify();
                    return;
                }
                if self
                    .tools
                    .inspect
                    .as_ref()
                    .is_some_and(|(origin, _)| *origin == k)
                {
                    self.close_preview(w, cx);
                }
                self.tools.close(k, cx);
                self.workspace.discard(|t| t != item, cx);
                self.focus.focus(w, cx);
                cx.notify()
            }
            Places => {
                self.settings.no_sidebar = true;
                self.workspace.places_folded = false;
                self.persist(cx);
            }
            Files(i) if self.panes.len() > 1 => {
                self.workspace.discard(|v| v != item, cx);
                for root in self.workspace.roots.values_mut() {
                    root.shift_files(i)
                }
                self.panes.remove(i);
                if let Some(Files(j)) = &mut next
                    && *j > i
                {
                    *j -= 1
                }
                self.active =
                    (self.active - usize::from(self.active > i)).min(self.panes.len() - 1);
                self.workspace.follow = self
                    .workspace
                    .follow
                    .filter(|&j| j != i)
                    .map(|j| j - usize::from(j > i));
                self.grid_lock = None;
                self.pinch = None;
                self.watch_visible();
                self.focus.focus(w, cx);
            }
            Files(_) => {
                if self.window_close(w, cx) {
                    w.remove_window()
                }
            }
        }
        if self.dock.prompt.is_none()
            && let Some(next) = next
        {
            self.layout_select(next, w, cx)
        }
        cx.notify();
    }
    pub fn layout_shell(
        &mut self,
        target: Item,
        side: Side,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = self.dock.new_shell(self.tab().path.clone(), false, w, cx) {
            self.message = e.to_string();
            return;
        }
        let item = Shell(self.dock.active);
        self.workspace.add(target, item, side);
        self.layout_select(item, w, cx);
    }
    pub fn reset_layout(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.tools.busy() {
            self.message = "Wait for active jobs before resetting the layout".into();
            cx.notify();
            return;
        }
        let main = self.workspace.main;
        for &id in self.workspace.roots.keys() {
            if id != main {
                close_surface(id, cx)
            }
        }
        if !self.workspace.custom() {
            self.customize(w);
        }
        self.tools.close(tools::Kind::Convert, cx);
        self.tools = Default::default();
        self.workspace = Workspace {
            main,
            ..Workspace::new(w)
        };
        let tabs = std::mem::take(&mut self.panes)
            .into_iter()
            .flat_map(|p| p.tabs)
            .collect();
        self.panes = vec![Pane::with_tabs(tabs, self.active)];
        self.active = 0;
        self.split = 0.5;
        self.dock.ratio = None;
        self.dock.height = None;
        self.inspector_width = None;
        if self.dock.current().is_some() {
            self.dock.panes = vec![self.dock.active]
        }
        self.settings.terminal_side = Side::Bottom;
        self.settings.preview_side = Side::Right;
        self.settings.split_below = false;
        self.focus.focus(w, cx);
        self.watch_visible();
        self.persist(cx)
    }
    fn return_surface(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if id == self.workspace.main {
            return;
        }
        self.workspace.groups.remove(&id);
        self.workspace.strips.remove(&id);
        if let Some(n) = self.workspace.roots.remove(&id) {
            if let Some(root) = self.workspace.roots.get_mut(&self.workspace.main) {
                root.split(n, Side::Right, 0.4)
            } else {
                self.workspace.roots.insert(self.workspace.main, n);
            }
        }
        if self.workspace.full_window == Some(id) {
            self.full = false;
            self.workspace.full_window = None
        }
        if self.workspace.input_window == Some(id) {
            self.picker_history.clear();
            self.clear_font_preview(cx);
            if self.dialog.take() == Some(Doctor) {
                self.refresh_doctor(cx);
            }
            self.context_menu = None;
            self.workspace.input_window = None
        }
        self.workspace.cancel();
        cx.notify();
    }
    pub fn window_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let id = w.window_handle().window_id();
        if id == self.workspace.main {
            return self.can_close(cx);
        }
        self.leave_actions(w, cx);
        self.return_surface(id, cx);
        true
    }
    pub(super) fn focus_in_window(&self, id: WindowId, item: Item, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            if let Some(handle) = cx.windows().into_iter().find(|h| h.window_id() == id) {
                let _ = handle.update(cx, |_, w, cx| {
                    w.activate_window();
                    let _ = view.update(cx, |s, cx| s.layout_select(item, w, cx));
                });
            }
        });
    }
    pub fn route_window_keys(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.workspace.custom()
            || self.dialog.is_some()
            || self.workspace.full_window == Some(w.window_handle().window_id())
        {
            return;
        }
        let Some(groups) = self.workspace.groups.get(&w.window_handle().window_id()) else {
            return;
        };
        let target = if self.term_focus.is_focused(w) {
            if self.workspace.active_here(w, Shell(self.dock.active)) {
                return;
            }
            groups
                .iter()
                .find(|g| !g.collapsed && matches!(g.active, Shell(_)))
        } else if self.preview_focus.is_focused(w) {
            if self.workspace.active_here(w, Preview) {
                return;
            }
            None
        } else {
            if self.workspace.active_here(w, Files(self.active)) {
                return;
            }
            groups
                .iter()
                .find(|g| !g.collapsed && matches!(g.active, Files(_)))
        };
        if let Some(g) = target.or_else(|| groups.iter().find(|g| !g.collapsed)) {
            let item = g.active;
            self.layout_select(item, w, cx)
        }
    }
    pub fn folder_window(&mut self, path: PathBuf, w: &Window, cx: &mut Context<Self>) {
        self.customize(w);
        let source = self.active;
        self.layout_file(Files(source), path, Side::Tab, cx);
        let new_tab = Files(self.active);
        self.active = source;
        self.workspace.select(Files(source));
        self.detach_tile(new_tab, cx);
    }
    pub(super) fn detach_tile(&mut self, item: Item, cx: &mut Context<Self>) {
        let Some(owner) = self.workspace.owner(item) else {
            return;
        };
        let entity = cx.entity();
        let bounds = Bounds::centered(None, size(dp(820.), dp(610.)), cx);
        let task = gpui::open_window(
            WindowOptions {
                window_decorations: Some(WindowDecorations::Client),
                window_background: self.settings.effects.window(),
                app_id: Some("newfm".into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(dp(280.), dp(180.))),
                ..Default::default()
            },
            cx,
            move |w, cx| {
                w.set_window_title(match item {
                    Places => "NewFM — Places",
                    Tool(k) => k.title(),
                    Preview => "NewFM — Preview",
                    Shell(_) => "NewFM — Terminal",
                    _ => "NewFM — Files",
                });
                let weak = entity.downgrade();
                w.on_window_should_close(cx, move |w, cx| {
                    weak.update(cx, |s, cx| s.window_close(w, cx))
                        .unwrap_or(true)
                });
                entity.update(cx, |s, cx| {
                    if s.workspace.owner(item) != Some(owner) {
                        w.remove_window();
                        return;
                    }
                    s.workspace.discard(|v| v != item, cx);
                    s.workspace
                        .roots
                        .insert(w.window_handle().window_id(), Node::one(item));
                    s.layout_select(item, w, cx);
                });
                entity
            },
        );
        cx.spawn(async move |this, cx| {
            if let Err(err) = task.await {
                let _ = this.update(cx, |s, cx| {
                    s.message = err.to_string();
                    cx.notify()
                });
            }
        })
        .detach();
    }
}

impl Browser {
    pub fn source_tab(&self) -> &Tab {
        self.workspace
            .follow
            .and_then(|n| self.panes.get(n))
            .map(Pane::tab)
            .unwrap_or_else(|| self.tab())
    }
    pub fn tiled(&self, w: &Window) -> bool {
        self.workspace.custom() && self.workspace.full_window != Some(w.window_handle().window_id())
    }
    pub(super) fn arrange(&mut self, w: &Window) -> Vec<Divider> {
        let id = w.window_handle().window_id();
        let b = content_bounds(w);
        let mut groups = vec![];
        let mut divs = vec![];
        if let Some(root) = self.workspace.roots.get(&id) {
            let mut projected;
            let root = if !self.dock.visible && !self.dock.sessions.is_empty() {
                projected = root.clone();
                if projected.retain(&|i| !matches!(i, Shell(_))) {
                    &projected
                } else {
                    // An independent terminal window has no other content to reveal.
                    root
                }
            } else {
                root
            };
            root.arrange(
                Rect {
                    x: 0.,
                    y: 0.,
                    w: f32::from(b.size.width).max(1.),
                    h: f32::from(b.size.height).max(1.),
                },
                &mut vec![],
                &mut groups,
                &mut divs,
            );
            let strips = self.workspace.strips.entry(id).or_default();
            strips.resize_with(groups.len(), ScrollHandle::new);
            for (k, g) in groups.iter().enumerate() {
                let old = self.workspace.groups.get(&id).and_then(|a| a.get(k));
                if !old.is_some_and(|o| {
                    o.active == g.active && o.tabs == g.tabs && o.rect.w == g.rect.w
                }) {
                    if let Some(j) = g.tabs.iter().position(|&item| item == g.active) {
                        strips[k].scroll_to_item(j)
                    }
                }
            }
            self.workspace.groups.insert(id, groups);
        }
        divs
    }
    fn tile_name(&self, item: Item) -> String {
        match item {
            Places => "Places".into(),
            Tool(k) => k.title().into(),
            Files(i) => self.folder_label(&self.panes[i].tab().path),
            Shell(id) => self
                .dock
                .sessions
                .get(&id)
                .map(|sh| sh.title())
                .unwrap_or_default(),
            Preview => self
                .preview_entry()
                .map(|e| e.name.to_string())
                .unwrap_or_else(|| "Preview".into()),
        }
    }
    // Active folder tabs retain their clickable path. Selection never changes the reserved slot.
    fn tab_content(
        &self,
        tab: Item,
        active: bool,
        merged: bool,
        room: f32,
        cx: &Context<Self>,
    ) -> (f32, AnyElement) {
        let name = self.tile_name(tab);
        let (width, content) = match tab {
            Files(i) if active && merged => {
                let width = room;
                (
                    width,
                    self.breadcrumb(i, width - 56., cx).into_any_element(),
                )
            }
            Preview if active && self.settings.combine_toolbar => {
                let width = room;
                let mut path = row().min_w_0().flex_1().overflow_hidden();
                if let Some(parent) = self.preview_entry().and_then(|e| e.path.parent()) {
                    let prefix = format!("{}/", parent.display().to_string().trim_end_matches('/'));
                    path = path.child(small(prefix).min_w_0().text_ellipsis_start());
                }
                (
                    width,
                    path.child(
                        div()
                            .truncate()
                            .text_ellipsis_middle()
                            .flex_shrink_0()
                            .max_w(dp((width - 65.).max(20.)))
                            .child(name),
                    )
                    .into_any_element(),
                )
            }
            _ => {
                let width = room;
                (
                    width,
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(rgb(if active {
                            palette().text
                        } else {
                            palette().soft
                        }))
                        .child(name)
                        .into_any_element(),
                )
            }
        };
        (width, content)
    }
    fn tile_tabs(&self, g: &Group, k: usize, w: &Window, cx: &Context<Self>) -> Div {
        let item = g.active;
        let merged = matches!(item,Files(i) if self.combined(i,w));
        let right = if g.rect.y == 0.
            && g.rect.x + g.rect.w >= f32::from(content_bounds(w).size.width) - 1.
        {
            chrome::space(w, cx, false)
        } else {
            0.
        };
        let left = if g.rect.x == 0. && g.rect.y == 0. {
            chrome::space(w, cx, true)
        } else {
            0.
        };
        let space = (g.rect.w - right - left) / units(1.) - if g.side.is_some() { 27. } else { 0. };
        let strip_handle = if self.tiled(w) {
            &self.workspace.strips[&w.window_handle().window_id()][k]
        } else if item == Preview {
            &self.workspace.preview_strip
        } else {
            &self.workspace.places_strip
        };
        let preview = (item == Preview).then(|| self.preview_entry()).flatten();
        let edit = preview.is_none_or(|e| self.archives.member(&e.path).is_none())
            && space > 265.
            && self.code.is_none()
            && preview.is_some_and(|e| {
                editor::supported(e)
                    || (self.text.document().is_some()
                        && e.regular
                        && !e.link
                        && !media::archive(&e.ext)
                        && !media::office(&e.ext))
            });
        let convert = space > if edit { 300. } else { 265. }
            && self.code.is_none()
            && preview
                .is_some_and(|e| convert::supported(e) && self.archives.member(&e.path).is_none());
        let controls = match item {
            Files(_) if space > 380. => 108.,
            Files(_) if space > 305. => 81.,
            Files(_) if space > 215. => 27.,
            Shell(_) if space > 210. => 27.,
            Preview if edit => 81.,
            Preview if space > 230. => 54.,
            _ => 0.,
        } + if convert { 27. } else { 0. };
        let meta_room = if self.settings.combine_toolbar && preview.is_some() && self.code.is_none()
        {
            (space - controls - 54. - 196.).clamp(0., 270.)
        } else {
            0.
        };
        // Give the path any space saved by hiding the timestamp.
        let meta_room = if meta_room >= 235. {
            meta_room
        } else if meta_room >= 76. {
            meta_room.min(140.)
        } else {
            0.
        };
        // Budget by group composition. Reserving the same slot for each
        // inactive label avoids moving close targets under the pointer.
        let path_tabs = g
            .tabs
            .iter()
            .filter(|tab| matches!(tab, Files(_) | Preview))
            .count();
        let path_mode = self.settings.combine_toolbar && space >= 840.;
        let regular = |tab: Item| match tab {
            Tool(kind) => (70. + kind.title().chars().count() as f32 * 7.2).clamp(122., 193.),
            Shell(_) => 171.,
            Places => 116.,
            _ => 152.,
        };
        let paths = if g.tabs.len() == 1 {
            (space - controls - meta_room - 54. - if merged { 450. } else { 0. }).max(86.)
        } else {
            let other: f32 = g
                .tabs
                .iter()
                .filter(|t| !matches!(t, Files(_) | Preview))
                .map(|&t| regular(t))
                .sum();
            ((space - other - 86. - if path_mode { 510. } else { 0. } - g.tabs.len() as f32 * 2.)
                / path_tabs.max(1) as f32)
                .clamp(
                    if path_mode { 185. } else { 111. },
                    if path_mode { 380. } else { 180. },
                )
        };
        let mut tabs = row()
            .id(("tile-tabs", k))
            .track_scroll(strip_handle)
            .h_full()
            .flex_1()
            .overflow_x_scroll()
            .gap(px(2.));
        for (j, &tab) in g.tabs.iter().enumerate() {
            let glyph = match tab {
                Files(i) => folder_for(&self.places, &self.mounts, &self.panes[i].tab().path, 15.),
                Shell(id) => {
                    let sh = &self.dock.sessions[&id];
                    let glyph = if sh.program.is_some() {
                        "play-circle"
                    } else {
                        "terminal"
                    };
                    let color = match sh.exit {
                        Some(0) => 0x73ceab,
                        Some(_) => 0xff8888,
                        None => 0x74c7ef,
                    };
                    icon(glyph, 16., color).into_any_element()
                }
                Tool(k) => icon(k.icon(), 16., self.accent()).into_any_element(),
                Places => icon("panels-top-left", 16., palette().soft).into_any_element(),
                Preview => icon("eye", 16., 0x73ceab).into_any_element(),
            };
            let active = tab == item;
            let focused = match tab {
                Files(i) => {
                    i == self.active
                        && !self.term_focus.is_focused(w)
                        && !self.preview_focus.is_focused(w)
                }
                Shell(id) => self.dock.active == id && self.term_focus.is_focused(w),
                Preview => self.preview_focus.is_focused(w),
                Places => false,
                Tool(k) => self.tools.focused(w, cx) == Some(k),
            };
            let budget = match tab {
                Files(_) => paths.min(if path_mode { 540. } else { 170. }),
                Preview => paths.min(if self.settings.combine_toolbar {
                    680.
                } else {
                    290.
                }),
                _ => regular(tab).min((space - 54.).max(86.)),
            };
            let (width, content) = self.tab_content(tab, active, merged, budget, cx);
            let name = self.tile_name(tab);
            let hint = match tab {
                Files(i) => self.panes[i].tab().path.display().to_string(),
                Preview => {
                    let path = self
                        .preview_entry()
                        .map(|e| {
                            if self.settings.combine_toolbar && meta_room == 0. {
                                format!(
                                    "{}  ·  {}",
                                    e.path.display(),
                                    self.preview_fields(e).join("  ·  ")
                                )
                            } else {
                                e.path.display().to_string()
                            }
                        })
                        .unwrap_or(name);
                    if self.pinned.is_some() {
                        format!("{path} · Pinned")
                    } else if let Some(i) = self.workspace.follow {
                        format!("{path} · Following {}", self.panes[i].tab().path.display())
                    } else {
                        format!("{path} · Following active file tab")
                    }
                }
                _ => name.clone(),
            };
            let mut button_tab = row()
                .id(("workspace-tab", k * 100000 + j))
                .w(dp(width))
                .flex_shrink_0()
                .h(dp(29.))
                .rounded_t_md()
                .gap_1()
                .pl_2()
                .pr_1()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette().hover)))
                .when(active, |d| {
                    d.bg(effects::active_tab())
                        .border_t_2()
                        .border_color(rgb(if focused {
                            self.accent()
                        } else {
                            palette().line
                        }))
                })
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .cursor(CursorStyle::OpenHand)
                        .child(glyph),
                )
                .child(content)
                .child(
                    button(("tile-close", k * 100000 + j))
                        .size(dp(20.))
                        .child(icon("x", 13., palette().soft))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                s.layout_close(tab, w, cx)
                            }),
                        ),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        s.layout_select(tab, w, cx);
                        s.workspace.begin(tab, e.position)
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |s, _, w, cx| s.layout_close(tab, w, cx)),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                        s.workspace.popup(tab, e.position, w);
                        cx.notify()
                    }),
                );
            let dest = match tab {
                Files(i) => Some(Destination::Folder(self.panes[i].tab().path.clone())),
                Shell(id) => Some(Destination::Terminal(id)),
                Preview | Places | Tool(_) => None,
            };
            if let Some(dest) = dest {
                button_tab = drag::target(button_tab, cx.weak_entity(), dest, self.tint())
            }
            tabs = tabs.child(button_tab);
        }
        let mut bar = strip()
            .pt(dp(4.))
            .pl(px(units(4.) + left))
            .pr(px(units(4.) + right));
        let mixed = g.tabs.iter().any(|t| !matches!(t, Files(_)));
        if let Files(i) = item
            && merged
            && !mixed
        {
            bar = bar
                .child(self.tool(Back, i, cx))
                .child(self.tool(Forward, i, cx))
                .child(self.tool(Up, i, cx));
        }
        bar = bar
            .child(self.viewport(Surface::Tabs(k), Some(strip_handle), tabs, cx))
            .child(chrome::drag_area(div().w(dp(16.)).flex_shrink_0(), w, cx));
        match item {
            Files(i) => {
                if merged {
                    if mixed {
                        bar = bar
                            .child(self.tool(Back, i, cx))
                            .child(self.tool(Forward, i, cx))
                            .child(self.tool(Up, i, cx));
                    }
                    bar = self.toolbar_end(bar, i, space - 390., cx);
                    if self.searching(i) {
                        return bar;
                    }
                }
                if space > 215. {
                    bar = bar.child(self.tool(NewTab, i, cx))
                }
                if space > 305. {
                    bar = bar
                        .child(self.tool(Palette, i, cx))
                        .child(self.tool(Info, i, cx))
                }
                if space > 380. {
                    bar = bar.child(self.tool(Settings, i, cx))
                }
            }
            Shell(_) => {
                if space > 210. {
                    bar = bar.child(
                        button(("tile-add-shell", k))
                            .child(icon("plus", 16., palette().text))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, w, cx| {
                                    s.layout_shell(item, Side::Tab, w, cx)
                                }),
                            ),
                    );
                }
            }
            Places | Tool(_) => {}
            Preview => {
                if let Some(e) = preview {
                    if meta_room > 0. {
                        bar = bar.child(self.preview_meta(e, meta_room));
                    }
                    if convert {
                        let path = e.path.clone();
                        bar = bar.child(
                            button("preview-convert")
                                .child(icon("arrow-left-right", 16., palette().text))
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new("Convert file…")
                                        .build(w, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, _, w, cx| {
                                        cx.stop_propagation();
                                        s.convert_files(vec![path.clone()], w, cx)
                                    }),
                                ),
                        );
                    }
                    if edit {
                        bar = bar.child(if editor::supported(e) {
                            self.tool(EditImage, self.active, cx)
                        } else {
                            button("code-edit")
                                .child(icon("pencil", 16., palette().text))
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new("Edit text    Ctrl+E")
                                        .build(w, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|s, _, w, cx| s.start_code(w, cx)),
                                )
                        });
                    }
                }
                if space > 230. {
                    bar = bar
                        .child(
                            button("tile-pin")
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new(
                                        "Pin preview    Shift+Space",
                                    )
                                    .build(w, cx)
                                })
                                .child(icon("pin", 15., palette().text))
                                .when(self.pinned.is_some(), |d| d.bg(self.tint()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|s, _, _, cx| {
                                        if s.code.is_some() {
                                            return;
                                        }
                                        if s.pinned.take().is_none() {
                                            s.pinned =
                                                s.tools.inspect.take().map(|(_, e)| e).or_else(
                                                    || s.source_tab().previewed(&s.peek).cloned(),
                                                )
                                        }
                                        cx.notify()
                                    }),
                                ),
                        )
                        .child(
                            button("tile-full")
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new(
                                        "Fullscreen preview    F11",
                                    )
                                    .build(w, cx)
                                })
                                .child(icon(
                                    if self.full {
                                        "fullscreen-exit"
                                    } else {
                                        "fullscreen"
                                    },
                                    16.,
                                    palette().text,
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|s, _, w, cx| s.toggle_full(w, cx)),
                                ),
                        );
                }
            }
        }
        if let Some(side) = g.side {
            bar = bar.child(self.fold_button(g.active, k, side, !g.collapsed, cx));
        }
        bar.child(self.layout_button(item, k, cx))
    }
    pub(super) fn show_places(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings.no_sidebar = false;
        self.workspace.places_folded = false;
        self.layout_sync(w, cx);
        self.workspace.select(Places);
        if let Some(id) = self.workspace.owner(Places)
            && id != w.window_handle().window_id()
        {
            self.focus_in_window(id, Places, cx);
        }
    }
    pub fn toggle_places(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.settings.no_sidebar {
            self.settings.no_sidebar = false;
            self.workspace.places_folded = false;
            self.persist(cx);
        } else if !self.workspace.custom() {
            self.workspace.places_folded = !self.workspace.places_folded;
        } else if let Some(id) = self.workspace.owner(Places) {
            if id != w.window_handle().window_id() {
                self.focus_in_window(id, Places, cx);
            } else if let Some(g) = self
                .workspace
                .groups
                .get(&id)
                .and_then(|v| v.iter().find(|g| g.tabs.contains(&Places)))
            {
                if g.side.is_some() {
                    self.set_folded(g.active, !g.collapsed, w, cx);
                } else if g.active != Places {
                    self.layout_select(Places, w, cx);
                } else {
                    self.layout_close(Places, w, cx);
                }
            }
        }
        cx.notify();
    }
    fn set_folded(&mut self, item: Item, fold: bool, w: &mut Window, cx: &mut Context<Self>) {
        if item != Places && !self.workspace.custom() {
            self.customize(w);
        }
        if let Some(root) = self.workspace.roots.get_mut(&w.window_handle().window_id()) {
            root.fold(item, fold);
        } else {
            self.workspace.places_folded = fold;
        }
        if fold {
            let next = self
                .workspace
                .groups
                .get(&w.window_handle().window_id())
                .and_then(|groups| {
                    groups
                        .iter()
                        .find(|g| !g.collapsed && g.active != item && matches!(g.active, Files(_)))
                })
                .map(|g| g.active);
            if let Some(next) = next {
                self.layout_select(next, w, cx);
            } else {
                self.focus.focus(w, cx);
            }
        } else {
            self.layout_select(item, w, cx);
        }
        cx.notify();
    }
    pub(super) fn fold_button(
        &self,
        item: Item,
        k: usize,
        side: Side,
        fold: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let glyph = if (side == Side::Left) == fold {
            "chevron-left"
        } else {
            "chevron-right"
        };
        button(("fold-panel", k))
            .child(icon(glyph, 18., palette().soft))
            .tooltip(move |w, cx| {
                gpui::component::tooltip::Tooltip::new(if fold {
                    "Collapse tab group"
                } else {
                    "Expand tab group"
                })
                .build(w, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.set_folded(item, fold, w, cx);
                }),
            )
    }
    fn rail(&self, g: &Group, k: usize, w: &Window, cx: &Context<Self>) -> Div {
        let side = g.side.unwrap();
        let mut rail = col()
            .items_center()
            .bg(Layer::Bars.paint(palette().bar))
            .overflow_hidden()
            .when(side == Side::Left, |d| d.border_r_1())
            .when(side == Side::Right, |d| d.border_l_1())
            .border_color(rgb(palette().line));
        if g.rect.y == 0.
            && (g.rect.x == 0. && chrome::space(w, cx, true) > 0.
                || g.rect.x + g.rect.w >= f32::from(content_bounds(w).size.width) - 1.
                    && chrome::space(w, cx, false) > 0.)
        {
            rail = rail.pt(dp(35.));
        }
        rail = rail.child(strip().w_full().justify_center().child(self.fold_button(
            g.active,
            k,
            side,
            !g.collapsed,
            cx,
        )));
        for (j, &tab) in g.tabs.iter().enumerate() {
            let label = self.tile_name(tab);
            let glyph = match tab {
                Places => "panels-top-left",
                Tool(k) => k.icon(),
                Files(_) => "folder",
                Shell(_) => "terminal",
                Preview => "eye",
            };
            rail = rail.child(
                button(("rail-tab", k * 100000 + j))
                    .child(icon(
                        glyph,
                        15.,
                        if tab == g.active {
                            palette().text
                        } else {
                            palette().soft
                        },
                    ))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(label.clone()).build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.workspace.places_folded = false;
                            s.layout_select(tab, w, cx)
                        }),
                    ),
            );
        }
        rail
    }
    pub(super) fn preview_tabs(&self, w: &Window, cx: &Context<Self>) -> Div {
        let width = self.inspect_width(w);
        let group = Group {
            rect: Rect {
                x: f32::from(content_bounds(w).size.width) - width,
                w: width,
                ..Default::default()
            },
            active: Preview,
            tabs: vec![Preview],
            side: (!self.full).then_some(Side::Right),
            collapsed: false,
        };
        self.tile_tabs(&group, 1000, w, cx)
    }
    pub(super) fn places_dock(&self, w: &Window, cx: &Context<Self>) -> Div {
        let width = self.side_width(w);
        let group = Group {
            rect: Rect {
                w: width,
                ..Default::default()
            },
            active: Places,
            tabs: vec![Places],
            side: Some(Side::Left),
            collapsed: self.workspace.places_folded,
        };
        if group.collapsed {
            return self
                .rail(&group, 0, w, cx)
                .w(px(width))
                .h_full()
                .flex_shrink_0();
        }
        col()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(rgb(palette().line))
            .child(self.tile_tabs(&group, 0, w, cx))
            .child(div().flex_1().min_h_0().child(self.sidebar(cx)))
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .w(dp(4.))
                    .h_full()
                    .occlude()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| {
                            cx.stop_propagation();
                            s.customize(w);
                            s.workspace.sizing = Some(Divider {
                                path: vec![],
                                horizontal: true,
                                at: s.workspace.places_width(),
                                bounds: Rect {
                                    w: f32::from(content_bounds(w).size.width),
                                    ..Default::default()
                                },
                            });
                            cx.notify();
                        }),
                    ),
            )
    }
    pub(super) fn layout_button(&self, item: Item, k: usize, cx: &Context<Self>) -> Stateful<Div> {
        button(("panel-layout", k))
            .child(icon("layers", 16., palette().soft))
            .tooltip(|w, cx| {
                gpui::component::tooltip::Tooltip::new("Panel layout · drag a tab to dock")
                    .build(w, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    s.workspace.popup(item, e.position, w);
                    cx.notify()
                }),
            )
    }
    fn drag_target(
        &self,
        item: Item,
        w: &Window,
        point: Point<Pixels>,
    ) -> Option<(Item, Side, Option<Item>, Rect)> {
        let p = point - content_bounds(w).origin;
        let (x, y) = (f32::from(p.x), f32::from(p.y));
        let id = w.window_handle().window_id();
        let (k, g) = self
            .workspace
            .groups
            .get(&id)?
            .iter()
            .enumerate()
            .find(|(_, g)| g.rect.contains(x, y))?;
        let r = g.rect;
        if g.collapsed {
            return Some((g.active, Side::Tab, None, r));
        }
        let side = r.zone(x, y);
        if y - r.y < units(35.) {
            let strip = &self.workspace.strips[&id][k];
            let offset = f32::from(strip.offset().x - content_bounds(w).origin.x);
            let mut before = None;
            let mut marker = r.x + 4.;
            for (j, &item) in g.tabs.iter().enumerate() {
                let bounds = strip.bounds_for_item(j)?;
                if x < f32::from(bounds.center().x) + offset {
                    before = Some(item);
                    marker = f32::from(bounds.left()) + offset;
                    break;
                }
                marker = f32::from(bounds.right()) + offset;
            }
            return Some((
                g.active,
                side,
                before,
                Rect {
                    x: marker.clamp(r.x, (r.x + r.w - 3.).max(r.x)),
                    y: r.y + 3.,
                    w: 3.,
                    h: units(30.),
                },
            ));
        }
        Some((g.active, side, None, r.drop_rect(side, item)))
    }
    pub(super) fn tiles(
        &self,
        mut root: Div,
        divs: Vec<Divider>,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let Some(groups) = self.workspace.groups.get(&w.window_handle().window_id()) else {
            return root;
        };
        for (k, g) in groups.iter().enumerate() {
            let r = g.rect;
            if g.collapsed {
                root = root.child(
                    self.rail(g, k, w, cx)
                        .absolute()
                        .left(px(r.x))
                        .top(px(r.y))
                        .w(px(r.w))
                        .h(px(r.h)),
                );
                continue;
            }
            let body = match g.active {
                Files(i) => self.pane(i, w, cx),
                Shell(id) => self
                    .terminal_body(id, r.w, r.h - units(35.), false, w, cx)
                    .size_full()
                    .track_focus(&self.term_focus),
                Places => div().size_full().child(self.sidebar(cx)),
                Tool(k) => self.tool_body(k, r.w, w, cx),
                Preview => self.inspect(w, cx),
            };
            root = root.child(
                col()
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .overflow_hidden()
                    .id(("tile", k))
                    .child(self.tile_tabs(g, k, w, cx))
                    .child(div().flex_1().min_h_0().overflow_hidden().child(body)),
            );
        }
        for (k, d) in divs.into_iter().enumerate() {
            let r = d.bounds;
            let (x, y, width, height, cursor) = if d.horizontal {
                (d.at - 3., r.y, 6., r.h, CursorStyle::ResizeLeftRight)
            } else {
                (r.x, d.at - 3., r.w, 6., CursorStyle::ResizeUpDown)
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(width))
                    .h(px(height))
                    .occlude()
                    .cursor(cursor)
                    .id(("tile-divider", k))
                    .hover(|d| d.bg(self.tint()))
                    .child(
                        div()
                            .absolute()
                            .bg(rgb(palette().line))
                            .when(d.horizontal, |a| a.left(dp(3.)).w(px(1.)).h_full())
                            .when(!d.horizontal, |a| a.top(dp(3.)).h(px(1.)).w_full()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            if e.click_count == 2 {
                                if let Some(root) =
                                    s.workspace.roots.get_mut(&w.window_handle().window_id())
                                {
                                    root.reset_size(&d.path)
                                }
                            } else {
                                s.workspace.sizing = Some(d.clone())
                            }
                            cx.notify();
                        }),
                    ),
            );
        }
        if let Some((item, _, true)) = self.workspace.moving
            && let Some((_, _, _, r)) = self.drag_target(item, w, w.mouse_position())
        {
            root = root.child(
                div()
                    .absolute()
                    .left(px(r.x))
                    .top(px(r.y))
                    .w(px(r.w))
                    .h(px(r.h))
                    .rounded_sm()
                    .bg(self.tint())
                    .border_2()
                    .border_color(rgb(self.accent())),
            )
        }
        root
    }
    pub(super) fn layout_events(&self, root: Div, cx: &Context<Self>) -> Div {
        root.on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, w, cx| {
            if e.pressed_button != Some(MouseButton::Left) {
                if s.workspace.moving.take().is_some_and(|m| m.2) {
                    cx.notify()
                }
                s.workspace.sizing = None;
                return;
            }
            if let Some(d) = &s.workspace.sizing {
                let p = e.position - content_bounds(w).origin;
                let r = d.bounds;
                let ratio = if d.horizontal {
                    (f32::from(p.x) - r.x) / r.w
                } else {
                    (f32::from(p.y) - r.y) / r.h
                };
                if let Some(root) = s.workspace.roots.get_mut(&w.window_handle().window_id()) {
                    root.resize(&d.path, ratio);
                    cx.notify()
                }
            } else if let Some((item, start, dragging)) = s.workspace.moving {
                if dragging
                    || (e.position.x - start.x).abs() + (e.position.y - start.y).abs() > dp(6.)
                {
                    s.customize(w);
                    s.workspace.moving = Some((item, start, true));
                    cx.notify();
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|s, e: &MouseUpEvent, w, cx| {
                s.workspace.sizing = None;
                if let Some((item, _, true)) = s.workspace.moving.take() {
                    let id = w.window_handle().window_id();
                    if s.workspace.owner(item) != Some(id) {
                        cx.notify();
                        return;
                    }
                    if let Some((target, side, before, _)) = s.drag_target(item, w, e.position) {
                        if let Some(root) = s.workspace.roots.get_mut(&id) {
                            root.relocate(item, target, side, before);
                            s.layout_select(item, w, cx)
                        }
                    } else if !content_bounds(w).contains(&e.position) {
                        s.detach_tile(item, cx)
                    }
                    cx.notify()
                }
            }),
        )
    }
}
impl Browser {
    pub fn layout_menu_key(&mut self, w: &Window, cx: &mut Context<Self>) {
        let item = if self.term_focus.is_focused(w) && self.dock.visible {
            Shell(self.dock.active)
        } else if self.preview_focus.is_focused(w) && self.inspector_dir.is_some() {
            Preview
        } else {
            Files(self.active)
        };
        self.workspace.popup(item, content_bounds(w).center(), w);
        cx.notify();
    }
    pub(super) fn layout_menu(&self, root: Div, w: &Window, cx: &Context<Self>) -> Div {
        let Some((id, item, pos)) = self.workspace.menu else {
            return root;
        };
        if id != w.window_handle().window_id() {
            return root;
        }
        let mut actions = vec![
            ("plus", "New folder tab", Action::AddFile(Side::Tab)),
            ("terminal", "New terminal tab", Action::AddShell(Side::Tab)),
            ("columns-2", "Split right", Action::AddFile(Side::Right)),
            ("arrow-down", "Split below", Action::AddFile(Side::Bottom)),
            (
                "terminal",
                "Terminal to the right",
                Action::AddShell(Side::Right),
            ),
            ("terminal", "Terminal below", Action::AddShell(Side::Bottom)),
        ];
        if item != Preview {
            actions.push(("eye", "Show preview", Action::Inspector))
        }
        if let Files(i) = item {
            actions.push((
                "pin",
                if self.workspace.follow == Some(i) {
                    "Follow active file tab"
                } else {
                    "Link preview to this tab"
                },
                Action::Follow,
            ))
        }
        if id == self.workspace.main
            || self
                .workspace
                .groups
                .get(&id)
                .is_some_and(|g| g.iter().map(|a| a.tabs.len()).sum::<usize>() > 1)
        {
            actions.push(("window-restore", "Move to new window", Action::Float))
        }
        if id != self.workspace.main {
            actions.push(("panels-top-left", "Dock window back", Action::Return))
        }
        if item == Preview && self.workspace.follow.is_some() {
            actions.push(("pin-off", "Follow active file tab", Action::Follow))
        }
        let mut others = self
            .workspace
            .roots
            .keys()
            .copied()
            .filter(|&wid| wid != id)
            .collect::<Vec<_>>();
        others.sort_by_key(|wid| wid.as_u64());
        for dest in others {
            actions.push(("arrow-left-right", "Move tab to", Action::Send(dest)));
        }
        if self.settings.no_sidebar {
            actions.push(("panel-left", "Show Places", Action::ShowPlaces));
        }
        if self.workspace.custom() {
            actions.push(("layers", "Reset layout", Action::Reset))
        }
        actions.push(("x", "Close tab", Action::Close));
        let b = content_bounds(w);
        let p = pos - b.origin;
        let height = units(actions.len() as f32 * 28. + 10.);
        let shell = col()
            .absolute()
            .w(dp(236.))
            .max_h(b.size.height - dp(8.))
            .left(px(f32::from(p.x)
                .min(f32::from(b.size.width) - units(241.))
                .max(4.)))
            .top(px(f32::from(p.y)
                .min(f32::from(b.size.height) - height - 4.)
                .max(4.)))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(palette().line))
            .shadow_lg()
            .bg(effects::menu(palette().side))
            .on_mouse_down_out(cx.listener(|s, _, _, cx| {
                s.workspace.menu = None;
                cx.notify()
            }));
        let mut menu = col()
            .max_h(b.size.height - dp(18.))
            .id("panels-menu")
            .track_scroll(&self.scrolls.panels)
            .overflow_y_scroll();
        for (index, (glyph, name, action)) in actions.into_iter().enumerate() {
            let title = if let Action::Send(dest) = action {
                if dest == self.workspace.main {
                    "Move tab to main window".into()
                } else {
                    format!(
                        "Move tab to {}",
                        self.tile_name(self.workspace.roots[&dest].first())
                    )
                }
            } else {
                name.to_owned()
            };
            menu = menu.child(
                row()
                    .id(("layout-option", index))
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(dp(28.))
                    .gap_2()
                    .px_2()
                    .rounded_sm()
                    .hover(|d| d.bg(rgb(self.accent())))
                    .child(icon(glyph, 15., palette().text))
                    .child(div().flex_1().truncate().child(title))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.workspace.menu = None;
                            if let Files(i) = item {
                                s.active = i
                            }
                            if !s.workspace.custom() && matches!(action, Action::Close) {
                                match item {
                                    Files(_) => s.run(Close, w, cx),
                                    _ => s.layout_close(item, w, cx),
                                }
                                return;
                            }
                            s.customize(w);
                            match action {
                                Action::ShowPlaces => s.toggle_places(w, cx),
                                Action::AddFile(side) => {
                                    s.layout_file(item, s.tab().path.clone(), side, cx);
                                    s.focus.focus(w, cx)
                                }
                                Action::AddShell(side) => s.layout_shell(item, side, w, cx),
                                Action::Close => s.layout_close(item, w, cx),
                                Action::Float => s.detach_tile(item, cx),
                                Action::Send(dest) => {
                                    if let Some(target) =
                                        s.workspace.roots.get(&dest).map(Node::first)
                                    {
                                        s.workspace.discard(|i| i != item, cx);
                                        s.workspace.add(target, item, Side::Tab);
                                        s.focus_in_window(dest, item, cx);
                                    }
                                }
                                Action::Return => {
                                    s.return_surface(id, cx);
                                    w.remove_window()
                                }
                                Action::Reset => s.reset_layout(w, cx),
                                Action::Inspector | Action::Follow => {
                                    if matches!(action, Action::Follow) {
                                        s.workspace.follow = match item {
                                            Files(i) if s.workspace.follow != Some(i) => Some(i),
                                            _ => None,
                                        }
                                    }
                                    if s.code.is_some() {
                                        return;
                                    }
                                    s.pinned = None;
                                    s.inspector_dir = Some(s.source_tab().path.clone());
                                    s.workspace.select(Preview);
                                }
                            }
                            cx.notify()
                        }),
                    ),
            )
        }
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .map(|d| effects::overlay(d, 0))
                .child(shell.child(self.viewport(
                    Surface::Panels,
                    Some(&self.scrolls.panels),
                    menu,
                    cx,
                ))),
        )
    }
    pub(super) fn side_setting(
        &self,
        preview: bool,
        groups: ChoiceLayout,
        cx: &Context<Self>,
    ) -> Div {
        let selected = if preview {
            self.settings.preview_side
        } else {
            self.settings.terminal_side
        };
        let title = if preview {
            "New previews"
        } else {
            "New terminals"
        };
        let defaults = setting_defaults();
        let default = if preview {
            defaults.preview_side
        } else {
            defaults.terminal_side
        };
        let label = self.setting_label(title, selected != default, cx, move |s, _, cx| {
            if preview {
                s.settings.preview_side = default
            } else {
                s.settings.terminal_side = default
            }
            s.persist(cx)
        });
        let choices = [Side::Left, Side::Right, Side::Top, Side::Bottom, Side::Tab].map(|side| {
            segment((side.name(), preview as usize), side.name())
                .when(side == selected, |d| d.bg(self.tint()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, _, cx| {
                        if preview {
                            s.settings.preview_side = side
                        } else {
                            s.settings.terminal_side = side
                        }
                        s.persist(cx)
                    }),
                )
        });
        groups.line(
            Some(if preview { "eye" } else { "terminal" }),
            label,
            choices,
        )
    }
}
