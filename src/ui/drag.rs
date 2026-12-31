//! Freeze the selection once, at drag start, for both GPUI and native drops.
use super::*;
use std::cell::OnceCell;

#[derive(Default)]
struct Dragged(OnceCell<FileDragPaths>);
struct Badge(String);

impl Render for Badge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(palette().bar))
            .border_1()
            .border_color(rgb(palette().line))
            .rounded_md()
            .px_3()
            .py_1()
            .gap_2()
            .child(icon("files", 14., palette().text))
            .child(small(self.0.clone()).max_w(dp(250.)))
    }
}

impl Tab {
    fn drag_files(&self, path: &std::path::Path, dir: bool) -> FileDragPaths {
        if self.selection.len() <= 1 || !self.selection.contains(path) {
            return FileDragPaths::new([(path.to_owned(), dir)]);
        }
        FileDragPaths::new(
            self.ids
                .iter()
                .map(|&id| &self.data[id])
                .filter(|e| self.selection.contains(&e.path))
                .map(|e| (e.path.clone(), e.dir)),
        )
    }
}

pub(super) fn source(
    d: Stateful<Div>,
    view: WeakEntity<Browser>,
    i: usize,
    path: PathBuf,
    dir: bool,
) -> Stateful<Div> {
    d.on_drag(Dragged::default(), move |drag, _, _, cx| {
        let files = drag.0.get_or_init(|| {
            if let Some(s) = view.upgrade() {
                let s = s.read(cx);
                let tab = if i == PREVIEW {
                    s.folder_preview.as_ref()
                } else {
                    s.panes.get(i).map(Pane::tab)
                };
                if let Some(t) = tab {
                    return t.drag_files(&path, dir);
                }
            }
            FileDragPaths::new([(path.clone(), dir)])
        });
        let title = match files.entries() {
            [(p, _)] => label(p),
            many => format!("{} items", many.len()),
        };
        cx.new(|_| Badge(title))
    })
    .external_drag_payload(|drag: &Dragged, _, _| {
        drag.0.get().cloned().map(ExternalDragPayload::Files)
    })
}

#[derive(Clone)]
pub(super) enum Destination {
    Folder(PathBuf),
    Pane(usize, PathBuf),
    Terminal(usize),
}

impl Destination {
    fn receive(
        &self,
        s: &mut Browser,
        mut paths: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Browser>,
    ) {
        if paths.is_empty() {
            return;
        }
        match self {
            Self::Terminal(id) => {
                s.dock.select(*id);
                if let Some(shell) = s.dock.current()
                    && shell.exit.is_none()
                {
                    match shell.insert_paths(&paths) {
                        Ok(()) => s.term_focus.focus(w, cx),
                        Err(err) => s.message = err.to_string(),
                    }
                    cx.notify();
                }
            }
            Self::Folder(dir) | Self::Pane(_, dir) => {
                if let Self::Pane(i, _) = self {
                    s.active = *i;
                }
                // Dropping on the original location is a no-op. Never infer a
                // destructive move from another application's URI list.
                paths.retain(|p| p.parent() != Some(dir.as_path()));
                if paths.is_empty() {
                    return;
                }
                if paths.iter().any(|p| dir.starts_with(p)) {
                    s.message = "Cannot drop a folder into itself".into();
                    cx.notify();
                    return;
                }
                s.operate(Operation::Paste(paths, dir.clone(), false), cx);
            }
        }
    }
}

pub(super) fn target<E: InteractiveElement>(
    element: E,
    view: WeakEntity<Browser>,
    dest: Destination,
    tint: Rgba,
) -> E {
    let external = view.clone();
    let other = dest.clone();
    element
        .drag_over::<Dragged>(move |d, _, _, _| d.bg(tint))
        .drag_over::<ExternalPaths>(move |d, _, _, _| d.bg(tint))
        .on_drop(move |drag: &Dragged, w, cx| {
            if let Some(files) = drag.0.get() {
                let paths = files.entries().iter().map(|(p, _)| p.clone()).collect();
                let _ = view.update(cx, |s, cx| dest.receive(s, paths, w, cx));
            }
        })
        .on_drop(move |drag: &ExternalPaths, w, cx| {
            let _ = external.update(cx, |s, cx| other.receive(s, drag.paths().to_vec(), w, cx));
        })
}

#[cfg(test)]
mod tests {
    use super::{Arc, Entry, Tab};

    #[test]
    fn rectangle_delta_only_visits_changed_cells() {
        use super::Cells;
        let all = Cells {
            top: 2,
            bottom: 100_002,
            left: 1,
            right: 4,
        };
        let inner = Cells {
            top: 3,
            bottom: 100_001,
            ..all
        };
        let mut seen = vec![];
        all.except(inner, |r, c| seen.push((r, c)));
        assert_eq!(
            seen,
            [
                (2, 1),
                (2, 2),
                (2, 3),
                (100_001, 1),
                (100_001, 2),
                (100_001, 3)
            ]
        );
        let corner = Cells {
            top: 1,
            bottom: 4,
            left: 2,
            right: 5,
        };
        seen.clear();
        corner.except(all, |r, c| seen.push((r, c)));
        assert_eq!(seen, [(1, 2), (1, 3), (1, 4), (2, 4), (3, 4)]);
        inner.except(all, |_, _| panic!("no change"));
    }
    #[test]
    fn drag_in_view_order_ignores_filtered_items_and_preserves_types() {
        let mut t = Tab::new("/tmp".into(), false);
        t.data = Arc::new(
            ["one", "two", "three", "four"]
                .map(|name| Entry::draft(&t.path, name, name == "three"))
                .to_vec(),
        );
        t.ids = Arc::new(vec![2, 1, 0]);
        t.selection = [0, 2, 3]
            .map(|i| t.data[i].path.clone())
            .into_iter()
            .collect();
        let files = t.drag_files(&t.data[0].path, false);
        assert_eq!(
            files.entries(),
            &[
                (t.data[2].path.clone(), true),
                (t.data[0].path.clone(), false)
            ]
        );
        assert_eq!(
            t.drag_files(&t.data[1].path, false).entries(),
            &[(t.data[1].path.clone(), false)]
        );
    }
}

// GPUI promotes outgoing Wayland drags itself. On X11 keep GPUI's pointer
// grab and only offer the selection while the pointer is outside our window.
pub(super) fn platform(root: Div, w: &Window, cx: &Context<Browser>) -> Div {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(w) else {
        return root;
    };
    if !matches!(
        handle.as_raw(),
        RawWindowHandle::Xcb(_) | RawWindowHandle::Xlib(_)
    ) {
        return root;
    }
    root.capture_any_mouse_down(cx.listener(|s, _, _, _| s.xdnd = None))
        .on_drag_move(cx.listener(|s, e: &DragMoveEvent<Dragged>, w, cx| {
            if Bounds::new(Point::default(), w.viewport_size()).contains(&e.event.position) {
                s.xdnd = None;
            } else if let Some(files) = e.drag(cx).0.get() {
                s.xdnd
                    .get_or_insert_with(|| xdnd::Export::start(files.clone()))
                    .motion();
            }
        }))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|s, _, _, cx| {
                if let Some(export) = s.xdnd.take()
                    && cx.has_active_drag()
                {
                    export.release()
                }
            }),
        )
}

// The anchor lives in list coordinates. Moving the viewport during a drag
// must not move the first selected row.
#[derive(Clone, Copy, Default)]
struct Cells {
    top: usize,
    bottom: usize,
    left: usize,
    right: usize,
}
impl Cells {
    // Only visit the strips added or removed by this motion. A long
    // auto-scroll must not rehash thousands of unchanged paths per frame.
    fn except(self, old: Self, mut visit: impl FnMut(usize, usize)) {
        let mut strip = |rows: std::ops::Range<usize>, cols: std::ops::Range<usize>| {
            if cols.is_empty() {
                return;
            }
            for row in rows {
                for col in cols.clone() {
                    visit(row, col);
                }
            }
        };
        strip(self.top..self.bottom.min(old.top), self.left..self.right);
        strip(self.top.max(old.bottom)..self.bottom, self.left..self.right);
        let shared = self.top.max(old.top)..self.bottom.min(old.bottom);
        strip(shared.clone(), self.left..self.right.min(old.left));
        strip(shared, self.left.max(old.right)..self.right);
    }
}

pub(crate) struct Marquee {
    pane: usize,
    window: WindowId,
    request: u64,
    key: &'static str,
    scroll: ScrollHandle,
    start: usize,
    end: usize,
    columns: usize,
    height: f32,
    origin: Point<Pixels>,
    pointer: Point<Pixels>,
    initial: HashSet<PathBuf>,
    toggle: bool,
    cells: Cells,
    pub(super) active: bool,
    tick: Option<Instant>,
}
impl Marquee {
    fn local(&self) -> Point<Pixels> {
        let b = self.scroll.bounds();
        let p = self.pointer - b.origin;
        point(
            p.x.clamp(px(0.), b.size.width),
            p.y.clamp(px(0.), b.size.height),
        ) - self.scroll.offset()
    }
    fn cells(&self, to: Point<Pixels>) -> Cells {
        let col = |x: Pixels| {
            let width = (f32::from(self.scroll.bounds().size.width) - units(4.) - 1.).max(1.);
            (((f32::from(x) - units(2.)) * self.columns as f32 / width) as usize)
                .min(self.columns - 1)
        };
        let row = |y: Pixels| (f32::from(y) / self.height) as usize;
        let a = self.origin;
        Cells {
            top: row(a.y.min(to.y)),
            bottom: row(a.y.max(to.y)) + 1,
            left: col(a.x.min(to.x)),
            right: col(a.x.max(to.x)) + 1,
        }
    }
    pub(super) fn overlay(&self, i: usize, key: &str, accent: u32, w: &Window) -> Option<Div> {
        if !self.active
            || self.pane != i
            || self.key != key
            || self.window != w.window_handle().window_id()
        {
            return None;
        }
        let a = self.origin + self.scroll.offset();
        let b = self.local() + self.scroll.offset();
        Some(
            div()
                .absolute()
                .left(a.x.min(b.x))
                .top(a.y.min(b.y))
                .w((a.x - b.x).abs().max(px(1.)))
                .h((a.y - b.y).abs().max(px(1.)))
                .border_1()
                .border_color(rgb(accent))
                .bg(rgba((accent << 8) | 0x26)),
        )
    }
}
impl Browser {
    pub(super) fn arm_marquee(&mut self, i: usize, ev: &MouseDownEvent, w: &Window) {
        if self.creation.is_some() || self.dialog == Some(Rename) || ev.click_count != 1 {
            return;
        }
        let t = self.view_tab(i);
        let Some(section) = self.sections(i, w).0.into_iter().find(|s| {
            s.end > s.start
                && s.handle
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .contains(&ev.position)
        }) else {
            return;
        };
        let scroll = section.handle.0.borrow().base_handle.clone();
        let origin = ev.position - scroll.bounds().origin - scroll.offset();
        self.marquee = Some(Marquee {
            pane: i,
            window: w.window_handle().window_id(),
            request: t.request,
            key: section.key,
            start: section.start,
            end: section.end,
            scroll,
            origin,
            pointer: ev.position,
            columns: self.columns(w, i),
            height: self.row_height(i),
            initial: if ev.modifiers.control || ev.modifiers.shift {
                t.selection.clone()
            } else {
                HashSet::new()
            },
            toggle: ev.modifiers.control,
            cells: Cells::default(),
            active: false,
            tick: None,
        });
    }
    pub(super) fn move_marquee(
        &mut self,
        at: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.marquee.take() else {
            return;
        };
        if drag.window != w.window_handle().window_id() || cx.has_active_drag() {
            return;
        }
        let Some(t) = self.view_tab_mut(drag.pane) else {
            return;
        };
        if t.request != drag.request || t.ids.len() < drag.end {
            return;
        }
        if !drag.active && (at - drag.pointer).magnitude() < 4. {
            self.marquee = Some(drag);
            return;
        }
        if !drag.active {
            t.last_click = None;
            t.selection.clone_from(&drag.initial);
        }
        drag.active = true;
        drag.pointer = at;
        let b = drag.scroll.bounds();
        let y = f32::from(at.y - b.origin.y);
        let h = f32::from(b.size.height);
        let edge = units(24.).min(h / 4.);
        let speed = (y - edge).min(0.) + (y - h + edge).max(0.);
        let offset = drag.scroll.offset();
        let limit = drag.scroll.max_offset().y.max(px(0.));
        if (speed < 0. && offset.y < px(0.)) || (speed > 0. && offset.y > -limit) {
            if drag.tick.is_none() {
                drag.tick = Some(Instant::now());
                let view = cx.weak_entity();
                w.on_next_frame(move |w, cx| {
                    let _ = view.update(cx, |s, cx| {
                        let Some(m) = &mut s.marquee else {
                            return;
                        };
                        if m.window != w.window_handle().window_id() {
                            return;
                        }
                        let Some(time) = m.tick.take() else {
                            return;
                        };
                        let delta =
                            time.elapsed().as_secs_f32().min(0.05) * speed.clamp(-55., 55.) * 30.;
                        m.scroll.set_offset(point(
                            offset.x,
                            (offset.y - px(delta)).clamp(-limit, px(0.)),
                        ));
                        s.move_marquee(w.mouse_position(), w, cx);
                    });
                });
            }
        } else {
            drag.tick = None;
        }
        let to = drag.local();
        let cells = drag.cells(to);
        let mut change = |row: usize, col: usize, inside: bool| {
            let j = drag.start + row * drag.columns + col;
            if j >= drag.end {
                return;
            }
            let path = &t.data[t.ids[j]].path;
            let was = drag.initial.contains(path);
            let selected = if inside { !drag.toggle || !was } else { was };
            if selected {
                t.selection.insert(path.clone());
            } else {
                t.selection.remove(path);
            }
        };
        drag.cells.except(cells, |r, c| change(r, c, false));
        cells.except(drag.cells, |r, c| change(r, c, true));
        drag.cells = cells;
        let row = if to.y >= drag.origin.y {
            cells.bottom - 1
        } else {
            cells.top
        };
        let col = if to.x >= drag.origin.x {
            cells.right - 1
        } else {
            cells.left
        };
        let tip = (drag.start + row * drag.columns + col).min(drag.end - 1);
        t.cursor = t.selection.contains(&t.entry(tip).path).then_some(tip);
        if let Some(j) = t.cursor {
            t.anchor = j;
        }
        self.marquee = Some(drag);
        cx.notify();
    }
}
