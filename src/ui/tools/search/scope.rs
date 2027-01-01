use super::*;

fn path_from_text(text: &str, current: &std::path::Path) -> Option<PathBuf> {
    use std::path::Component;
    if text.is_empty() || text.contains('\0') {
        return None;
    }
    let path = if text == "~" {
        home()
    } else if let Some(rest) = text.strip_prefix("~/") {
        home().join(rest.trim_start_matches('/'))
    } else {
        current.join(text)
    };
    // Resolve "." and ".." lexically. Opening the result still uses
    // openat2, without traversing symlinks or probing any mounted child.
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => (),
            _ => clean.push(part),
        }
    }
    clean.is_absolute().then_some(clean)
}
impl Report {
    pub(super) fn scope(&self) -> PathBuf {
        if let Some(path) = &self.requested {
            return path.clone();
        }
        self.index
            .as_ref()
            .map_or_else(|| self.root.clone(), |c| c.path(self.q.parent))
    }
}
impl Browser {
    pub(in crate::ui::tools) fn edit_scope(
        &mut self,
        k: Kind,
        select: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.tools.pages[&k].report.scope();
        let text = path.to_str().unwrap_or_default();
        self.form_fields(k, &[("Folder path", text)], w, cx);
        self.tools.pages[&k].fields[0].update(cx, |i, cx| {
            i.focus(w, cx);
            if select {
                i.select_all(w, cx)
            }
        });
        cx.notify()
    }
    pub(in crate::ui::tools) fn end_scope(
        &mut self,
        k: Kind,
        apply: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if apply {
            let field = self.form_value(k, 0, cx);
            let path = path_from_text(&field, &self.tools.pages[&k].report.scope());
            if let Some(root) = path {
                self.choose_scope(k, root, cx)
            }
        }
        self.tools.pages.get_mut(&k).unwrap().fields.clear();
        self.tools.focus(k, w, cx);
        cx.notify()
    }
    pub(in crate::ui::tools) fn choose_scope(
        &mut self,
        k: Kind,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) {
        // Reuse a ready ancestor, including the sibling tool's index. The
        // potentially linear directory lookup runs on the query worker.
        let base = [k, if k == Usage { Search } else { Usage }]
            .into_iter()
            .filter_map(|key| self.tools.pages.get(&key))
            .map(|p| &p.report)
            .filter(|r| {
                r.progress.is_none()
                    && (r.next.is_some() || r.index.is_some())
                    && root.starts_with(&r.root)
            })
            .map(|r| &r.root)
            .max_by_key(|path| path.as_os_str().len())
            .cloned();
        self.tools.pages.get_mut(&k).unwrap().fields.clear();
        match base {
            Some(base) if base != root => self.scan_at(k, base, false, false, Some(root), cx),
            _ => self.scan_index(k, root, false, false, cx),
        }
    }
    pub(super) fn scope_editor(&self, k: Kind, cx: &Context<Self>) -> Div {
        let page = &self.tools.pages[&k];
        let mut editor = col().flex_shrink_0().child(
            bar()
                .child(panel_input(&page.fields[0]))
                .child(
                    action("apply-root", "Go", true)
                        .on_click(cx.listener(move |s, _, w, cx| s.end_scope(k, true, w, cx))),
                )
                .child(
                    glyph("cancel-root", "x", "Cancel    Escape")
                        .on_click(cx.listener(move |s, _, w, cx| s.end_scope(k, false, w, cx))),
                ),
        );
        let mut paths = vec![
            ("Home".to_owned(), home(), "house"),
            ("Root".to_owned(), PathBuf::from("/"), "hard-drive"),
        ];
        paths.push(("Current".into(), self.tab().path.clone(), "folder"));
        for v in &self.volumes {
            if v.application.is_none()
                && !v.secondary()
                && let Some(path) = &v.path
            {
                paths.push((v.name.clone(), path.clone(), v.glyph()));
            }
        }
        for p in self.settings.bookmarks.iter().take(8) {
            paths.push((label(p), p.clone(), "pin"));
        }
        let mut seen = std::collections::HashSet::new();
        let mut choices = bar().flex_wrap();
        let here = page.report.scope();
        for (i, (name, path, icon_name)) in paths
            .into_iter()
            .filter(|(_, p, _)| seen.insert(p.clone()))
            .take(12)
            .enumerate()
        {
            let tip = path.display().to_string();
            choices = choices.child(
                action(("scope-root", i), "", path == here)
                    .child(icon(icon_name, 14., palette().soft))
                    .child(div().max_w(dp(150.)).truncate().child(name))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.choose_scope(k, path.clone(), cx);
                        s.tools.focus(k, w, cx)
                    })),
            );
        }
        editor = editor.child(choices);
        editor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn folder_input_resolves_without_io() {
        let base = std::path::Path::new("/a b/c");
        assert_eq!(
            path_from_text("../d/./z", base).unwrap(),
            std::path::Path::new("/a b/d/z")
        );
        assert_eq!(
            path_from_text("/../../d ", base).unwrap(),
            std::path::Path::new("/d ")
        );
        assert_eq!(
            path_from_text("~/Photos", base).unwrap(),
            home().join("Photos")
        );
        assert!(path_from_text("", base).is_none());
    }
}
