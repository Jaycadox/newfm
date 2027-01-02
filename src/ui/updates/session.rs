//! Transfer navigation, terminal state and the current editor directly
//! between windows. Authentication and operation plans never travel.
use super::*;
use crate::layout::{Item, Node};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{os::unix::ffi::OsStringExt, path::Path};

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Name {
    Text(String),
    Raw(Vec<u8>),
}
impl Name {
    fn new(path: &Path) -> Self {
        match path.to_str() {
            Some(s) => Self::Text(s.to_owned()),
            None => Self::Raw(path.as_os_str().as_encoded_bytes().to_vec()),
        }
    }
    fn path(&self) -> PathBuf {
        match self {
            Self::Text(s) => s.into(),
            Self::Raw(s) => std::ffi::OsString::from_vec(s.clone()).into(),
        }
    }
}
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Geometry {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    full: bool,
    max: bool,
}
impl Geometry {
    fn new(w: &Window) -> Self {
        let b = w.window_bounds().get_bounds();
        Self {
            x: b.origin.x.into(),
            y: b.origin.y.into(),
            width: b.size.width.into(),
            height: b.size.height.into(),
            full: w.is_fullscreen(),
            max: w.is_maximized(),
        }
    }
    fn bounds(self) -> WindowBounds {
        let b = Bounds::new(
            point(px(self.x), px(self.y)),
            size(
                px(self.width.clamp(280., 16384.)),
                px(self.height.clamp(180., 16384.)),
            ),
        );
        if self.full {
            WindowBounds::Fullscreen(b)
        } else if self.max {
            WindowBounds::Maximized(b)
        } else {
            WindowBounds::Windowed(b)
        }
    }
}
pub(in crate::ui) fn offset(handle: &UniformListScrollHandle) -> f32 {
    handle.0.borrow().base_handle.offset().y.into()
}
pub(in crate::ui) fn scroll(handle: &UniformListScrollHandle, y: f32) {
    handle
        .0
        .borrow()
        .base_handle
        .set_offset(point(px(0.), px(y.min(0.))));
}
#[derive(Serialize, Deserialize)]
struct Location {
    path: Name,
    scroll: [f32; 3],
}
impl Location {
    fn new(v: &Visit) -> Self {
        Self {
            path: Name::new(&v.path),
            scroll: [
                offset(&v.scroll),
                offset(&v.pin_scroll),
                offset(&v.file_scroll),
            ],
        }
    }
    fn visit(&self) -> Visit {
        let v = Visit {
            path: self.path.path(),
            scroll: UniformListScrollHandle::new(),
            pin_scroll: UniformListScrollHandle::new(),
            file_scroll: UniformListScrollHandle::new(),
        };
        scroll(&v.scroll, self.scroll[0]);
        scroll(&v.pin_scroll, self.scroll[1]);
        scroll(&v.file_scroll, self.scroll[2]);
        v
    }
}

pub(crate) struct Position {
    cursor: Option<PathBuf>,
    anchor: usize,
    scroll: [f32; 3],
}
impl Position {
    pub(crate) fn apply(&self, t: &mut Tab) {
        t.cursor = self
            .cursor
            .as_ref()
            .and_then(|p| t.ids.iter().position(|i| t.data[*i].path == *p));
        t.anchor = self.anchor.min(t.ids.len().saturating_sub(1));
        scroll(&t.scroll, self.scroll[0]);
        scroll(&t.pin_scroll, self.scroll[1]);
        scroll(&t.file_scroll, self.scroll[2]);
    }
}
#[derive(Serialize, Deserialize)]
struct Folder {
    at: Location,
    back: Vec<Location>,
    forward: Vec<Location>,
    selection: Vec<Name>,
    cursor: Option<Name>,
    anchor: usize,
    grid: bool,
    zoom: [f32; 2],
    filter: String,
    columns: f32,
    rows: f32,
}
impl Folder {
    fn capture(t: &Tab) -> Self {
        Self {
            at: Location::new(&t.visit()),
            back: t.back.iter().map(Location::new).collect(),
            forward: t.forward.iter().map(Location::new).collect(),
            selection: t.selection.iter().map(|p| Name::new(p)).collect(),
            cursor: t
                .cursor
                .filter(|&i| i < t.ids.len())
                .map(|i| Name::new(&t.entry(i).path)),
            anchor: t.anchor,
            grid: t.grid,
            zoom: t.zoom,
            filter: t.filter.clone(),
            columns: t.folder_share,
            rows: t.folder_height,
        }
    }
    fn tab(self) -> Tab {
        let mut t = Tab::new(self.at.path.path(), self.grid);
        t.back = self.back.iter().map(Location::visit).collect();
        t.forward = self.forward.iter().map(Location::visit).collect();
        t.selection = self.selection.iter().map(Name::path).collect();
        t.filter = self.filter;
        t.zoom = self.zoom.map(|z| z.clamp(0.1, 10.));
        t.folder_share = self.columns.clamp(0., 1.);
        t.folder_height = self.rows.clamp(0., 1.);
        t.entering = false;
        t.resuming = Some(Box::new(Position {
            cursor: self.cursor.as_ref().map(Name::path),
            anchor: self.anchor,
            scroll: self.at.scroll,
        }));
        t
    }
}
#[derive(Serialize, Deserialize)]
struct Group {
    tabs: Vec<Folder>,
    current: usize,
    strip: f32,
}

#[derive(Serialize, Deserialize)]
struct Surface {
    bounds: Geometry,
    root: Option<Node>,
    settings: bool,
    #[serde(default)]
    preview_full: Option<bool>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Session {
    #[serde(default)]
    standalone: Option<tools::Kind>,
    #[serde(default)]
    pub(super) terminals: crate::terminal::Snapshot,
    #[serde(default)]
    draft: Option<code::Buffer>,
    windows: Vec<Surface>,
    panes: Vec<Group>,
    active: usize,
    split: f32,
    tools: Vec<tools::SavedTool>,
    return_to: Option<tools::Kind>,
    places_folded: bool,
    more_volumes: bool,
    #[serde(default)]
    apps_collapsed: Vec<crate::storage::Application>,
    follow: Option<usize>,
    inspector: Option<Name>,
    inspector_width: Option<f32>,
    pinned: Option<Name>,
    peek: Option<(usize, Name)>,
    tool_preview: Option<(tools::Kind, Name)>,
    query: String,
    settings_y: f32,
}
impl Session {
    #[cfg(feature = "live-update")]
    pub(crate) fn single_window(&self) -> bool {
        self.windows.len() == 1
    }
    pub(super) fn check_ready(b: &Browser) -> Result<()> {
        ensure!(
            !b.busy && b.transfer.is_none() && !b.tools.busy() && !b.prewarm.busy,
            "Wait for the current operation to finish"
        );
        ensure!(
            b.editor.is_none(),
            "Finish editing the image before switching versions"
        );
        ensure!(
            b.creation.is_none()
                && b.pending.is_none()
                && b.archives.panel.is_none()
                && b.store_panel.is_none()
                && !b.tools.has_sheet(),
            "Finish the open action before switching versions"
        );
        ensure!(
            !b.panes
                .iter()
                .flat_map(|p| &p.tabs)
                .any(|t| b.archives.find(&t.path).is_some()),
            "Leave open archives before switching versions"
        );
        Ok(())
    }
    pub(super) fn capture(b: &Browser, w: &Window, cx: &mut Context<Browser>) -> Result<Self> {
        Self::check_ready(b)?;
        let current = w.window_handle().window_id();
        let mut ids = vec![b.workspace.main];
        ids.extend(
            b.workspace
                .roots
                .keys()
                .copied()
                .filter(|id| *id != b.workspace.main),
        );
        let mut windows = Vec::with_capacity(ids.len());
        for id in ids {
            let bounds = if id == current {
                Geometry::new(w)
            } else {
                let handle = cx
                    .windows()
                    .into_iter()
                    .find(|h| h.window_id() == id)
                    .ok_or_else(|| anyhow::anyhow!("A window is closing. Try again."))?;
                handle.update(cx, |_, w, _| Geometry::new(w))?
            };
            windows.push(Surface {
                bounds,
                root: b.workspace.roots.get(&id).cloned(),
                settings: id == current && b.dialog == Some(Cmd::Settings),
                preview_full: (b.workspace.full_window == Some(id)).then_some(b.restore_full),
            });
        }
        let panes = b
            .panes
            .iter()
            .map(|p| Group {
                tabs: p.tabs.iter().map(Folder::capture).collect(),
                current: p.current,
                strip: p.tab_strip.offset().x.into(),
            })
            .collect();
        let session = Self {
            standalone: b.applications.standalone,
            draft: b.snapshot_code(cx)?,
            terminals: b.dock.snapshot()?,
            windows,
            panes,
            active: b.active,
            split: b.split,
            tools: b.tools.save_pages(),
            return_to: b.tools.return_to,
            places_folded: b.workspace.places_folded,
            more_volumes: b.more_volumes,
            apps_collapsed: b.apps_collapsed.iter().copied().collect(),
            follow: b.workspace.follow,
            inspector: b.inspector_dir.as_deref().map(Name::new),
            inspector_width: b.inspector_width,
            pinned: b.pinned.as_ref().map(|e| Name::new(&e.path)),
            peek: b.peek.as_ref().map(|(i, p)| (*i, Name::new(p))),
            tool_preview: b
                .tools
                .inspect
                .as_ref()
                .map(|(k, e)| (*k, Name::new(&e.path))),
            query: b.query.clone(),
            settings_y: b.scrolls.settings.offset().y.into(),
        };
        session.validate()?;
        Ok(session)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=128).contains(&self.panes.len())
                && self.active < self.panes.len()
                && (1..=32).contains(&self.windows.len())
                && self.follow.is_none_or(|i| i < self.panes.len()),
            "Invalid workspace size"
        );
        for pane in &self.panes {
            ensure!(
                pane.current < pane.tabs.len()
                    && pane.tabs.iter().all(|t| t.at.path.path().is_absolute()),
                "Invalid folder tab"
            );
        }
        if let Some(draft) = &self.draft {
            ensure!(
                self.pinned.as_ref().is_some_and(|n| n.path().is_absolute()),
                "Missing editor file"
            );
            draft.validate()?;
        }
        let mut seen = HashSet::new();
        let mut valid = |item: &Item| {
            seen.insert(*item)
                && match item {
                    Item::Shell(id) => self.terminals.contains(*id),
                    Item::Files(n) => *n < self.panes.len(),
                    Item::Tool(k) => self.tools.iter().any(|v| v.kind == *k),
                    _ => true,
                }
        };
        for window in &self.windows {
            let Some(root) = &window.root else {
                ensure!(self.windows.len() == 1 && self.panes.len() <= 2 && self.tools.is_empty());
                continue;
            };
            let mut nodes = vec![root];
            while let Some(node) = nodes.pop() {
                match node {
                    Node::Tabs(items, active, _) => ensure!(
                        items.contains(active) && items.iter().all(&mut valid),
                        "Invalid tab layout"
                    ),
                    Node::Split {
                        ratio,
                        children,
                        auto_places,
                        ..
                    } => {
                        ensure!((0.0..=1.).contains(ratio) && auto_places.is_none_or(|i| i < 2));
                        nodes.extend(children.iter());
                    }
                }
            }
        }
        ensure!(
            self.standalone
                .is_none_or(|k| k.application() && self.tools.iter().any(|t| t.kind == k))
                && self.tools.len() <= tools::Kind::ALL.len()
                && self
                    .tools
                    .iter()
                    .all(|t| t.kind == tools::Kind::Remote || tools::Kind::tabs().contains(&t.kind)),
            "Invalid tool"
        );
        Ok(())
    }
    pub(crate) fn decode(data: &[u8], handles: Vec<std::os::fd::OwnedFd>) -> Result<Self> {
        let mut session: Self = serde_json::from_slice(data)?;
        session.validate()?;
        session.terminals.receive(handles)?;
        Ok(session)
    }
    pub(crate) fn paths(&self) -> Vec<PathBuf> {
        self.panes
            .iter()
            .map(|p| p.tabs[p.current].at.path.path())
            .collect()
    }
    pub(crate) fn bounds(&self) -> WindowBounds {
        self.windows[0].bounds.bounds()
    }

    pub(crate) fn restore(mut self, b: &mut Browser, w: &mut Window, cx: &mut Context<Browser>) {
        if let Some(k) = self.standalone {
            b.set_application(k, w);
        }
        b.panes = self
            .panes
            .into_iter()
            .map(|g| {
                let p = Pane::with_tabs(g.tabs.into_iter().map(Folder::tab).collect(), g.current);
                p.tab_strip.set_offset(point(px(g.strip), px(0.)));
                p
            })
            .collect();
        b.active = self.active;
        b.split = self.split.clamp(0., 1.);
        b.workspace.places_folded = self.places_folded;
        b.workspace.follow = self.follow;
        b.more_volumes = self.more_volumes;
        b.apps_collapsed = self.apps_collapsed.into_iter().collect();
        b.inspector_dir = self.inspector.map(|n| n.path());
        b.inspector_width = self.inspector_width;
        b.peek = self.peek.map(|(i, n)| (i, n.path()));
        b.pinned = self.pinned.map(|n| Entry::read(n.path()));
        b.pinned_parent = b
            .pinned
            .as_ref()
            .and_then(|e| e.path.parent())
            .map(PathBuf::from);
        self.terminals.install(&mut b.dock, cx);
        b.restore_pages(self.tools, w, cx);
        b.tools.inspect = self.tool_preview.map(|(k, n)| (k, Entry::read(n.path())));
        b.active = self.active;
        let main = self.windows.remove(0);
        b.workspace.roots.clear();
        if let Some(was_windowed) = main.preview_full {
            b.full = true;
            b.workspace.full_window = Some(b.workspace.main);
            b.restore_full = was_windowed;
        }
        if let Some(root) = main.root {
            b.workspace.roots.insert(b.workspace.main, root);
        }
        if let Some(draft) = self.draft {
            let file = b.pinned.clone().expect("validated editor file");
            b.attach_code(file, draft, false, w, cx);
        }
        if main.settings {
            b.popup(Cmd::Settings, self.query.clone(), w, cx);
            b.tools.return_to = self.return_to;
            b.scrolls
                .settings
                .set_offset(point(px(0.), px(self.settings_y)));
        }
        for window in self.windows {
            let Some(root) = window.root else { continue };
            let entity = cx.entity();
            let query = self.query.clone();
            let y = self.settings_y;
            let back = self.return_to;
            let options = WindowOptions {
                window_decorations: Some(WindowDecorations::Client),
                window_background: b.settings.effects.window(),
                app_id: Some("newfm".into()),
                window_bounds: Some(window.bounds.bounds()),
                window_min_size: Some(size(dp(280.), dp(180.))),
                ..Default::default()
            };
            gpui::open_window(options, cx, move |w, cx| {
                w.set_window_title("NewFM");
                let weak = entity.downgrade();
                w.on_window_should_close(cx, move |w, cx| {
                    weak.update(cx, |b, cx| b.window_close(w, cx))
                        .unwrap_or(true)
                });
                entity.update(cx, |b, cx| {
                    b.workspace
                        .roots
                        .insert(w.window_handle().window_id(), root);
                    if let Some(was_windowed) = window.preview_full {
                        b.full = true;
                        b.workspace.full_window = Some(w.window_handle().window_id());
                        b.restore_full = was_windowed;
                    }
                    if window.settings {
                        b.popup(Cmd::Settings, query, w, cx);
                        b.tools.return_to = back;
                        b.scrolls.settings.set_offset(point(px(0.), px(y)));
                    }
                    cx.notify();
                });
                entity
            })
            .detach_and_log_err(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn restore_folder_with_history_and_non_utf8_names() {
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/old-\xff".to_vec()));
        let mut t = Tab::new(path.clone(), true);
        t.grid = true;
        t.selection.insert(path.join("file"));
        t.filter = "txt".into();
        t.back.push(Tab::new("/tmp".into(), false).visit());
        let data = serde_json::to_vec(&Folder::capture(&t)).unwrap();
        let copy = serde_json::from_slice::<Folder>(&data).unwrap().tab();
        assert_eq!(copy.path, path);
        assert_eq!(copy.selection, t.selection);
        assert!(copy.grid);
        assert_eq!(copy.filter, "txt");
        assert_eq!(copy.back[0].path, Path::new("/tmp"));
    }
}
