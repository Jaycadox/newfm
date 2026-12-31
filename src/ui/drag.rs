//! Freeze the selection once, at drag start, for both GPUI and native drops.
use super::*;
use std::cell::OnceCell;

#[derive(Default)]
struct Dragged(OnceCell<FileDragPaths>);
struct Badge(String);

impl Render for Badge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(BAR))
            .border_1()
            .border_color(rgb(LINE))
            .rounded_md()
            .px_3()
            .py_1()
            .gap_2()
            .child(icon("files", 14., TEXT))
            .child(small(self.0.clone()).max_w(px(250.)))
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
    pane: Option<usize>,
    path: PathBuf,
    dir: bool,
) -> Stateful<Div> {
    d.on_drag(Dragged::default(), move |drag, _, _, cx| {
        let files = drag.0.get_or_init(|| {
            if let Some(i) = pane
                && let Some(s) = view.upgrade()
            {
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
    Terminal,
}

impl Destination {
    fn receive(
        &self,
        s: &mut Browser,
        mut paths: Vec<PathBuf>,
        internal: bool,
        w: &mut Window,
        cx: &mut Context<Browser>,
    ) {
        if paths.is_empty() {
            return;
        }
        match self {
            Self::Terminal => {
                if let Some(shell) = s.dock.current() {
                    match shell.insert_paths(&paths) {
                        Ok(()) => s.term_focus.focus(w, cx),
                        Err(err) => s.message = err.to_string(),
                    }
                    cx.notify();
                }
            }
            Self::Folder(dir) => {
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
                let m = w.modifiers();
                s.operate(
                    Operation::Paste(paths, dir.clone(), internal && m.shift && !m.control),
                    cx,
                );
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
                let _ = view.update(cx, |s, cx| dest.receive(s, paths, true, w, cx));
            }
        })
        .on_drop(move |drag: &ExternalPaths, w, cx| {
            let _ = external.update(cx, |s, cx| {
                other.receive(s, drag.paths().to_vec(), false, w, cx)
            });
        })
}

#[cfg(test)]
mod tests {
    use super::{Arc, Entry, Tab};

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
