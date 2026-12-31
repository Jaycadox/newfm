use super::*;
use crate::archives::{Format, Index};
use std::path::Path;
use zeroize::Zeroizing;

#[derive(Default)]
pub(crate) struct State {
    pub panel: Option<Panel>,
    pub indexes: std::collections::HashMap<PathBuf, Arc<Index>>,
    opened: Vec<tempfile::TempDir>,
    preview: Option<(PathBuf, i64, Option<(tempfile::TempDir, Entry)>)>,
}
impl State {
    pub fn find(&self, path: &Path) -> Option<&Arc<Index>> {
        if self.indexes.is_empty() {
            return None;
        }
        path.ancestors().find_map(|dir| self.indexes.get(dir))
    }
    pub fn member(&self, path: &Path) -> Option<&Arc<Index>> {
        self.find(path.parent()?)
    }
    pub fn mapped<'a>(&'a self, e: &'a Entry) -> Option<&'a Entry> {
        if e.dir || self.member(&e.path).is_none() {
            return Some(e);
        }
        self.preview
            .as_ref()
            .filter(|(p, stamp, _)| p == &e.path && *stamp == e.stamp)?
            .2
            .as_ref()
            .map(|(_, e)| e)
    }
}
struct Row {
    name: String,
    dir: bool,
    new: bool,
    collision: bool,
}
pub(crate) struct Panel {
    action: Cmd,
    paths: Vec<PathBuf>,
    dest: PathBuf,
    index: Option<Arc<Index>>,
    name: Entity<InputState>,
    key: Entity<InputState>,
    format: Format,
    options: archives::Options,
    estimate: Option<archives::Estimate>,
    estimating: bool,
    choosing: bool,
    contents: bool,
    plan_error: String,
    password: bool,
    waiting: bool,
    error: String,
    rows: Arc<Vec<Row>>,
    generation: u64,
    progress: Arc<transfer::Progress>,
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}
impl Panel {
    fn smart(&self) -> bool {
        matches!(self.action, ExtractFolderHere | ExtractFolderTo)
    }
    fn ready(&self) -> bool {
        !self.waiting
            && (self.password
                || self.action == Compress
                || (self.index.is_some() && self.error.is_empty()))
    }
}
impl Browser {
    pub fn archive_start(
        &mut self,
        action: Cmd,
        paths: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || paths.is_empty() {
            self.message = "Select files and wait for active transfers".into();
            cx.notify();
            return;
        }
        let dest = paths[0].parent().map(Path::to_owned).unwrap_or_else(home);
        let name = if paths.len() == 1 {
            label(&paths[0])
        } else {
            label(&dest)
        };
        self.popup(action, String::new(), w, cx);
        let title = cx.new(|cx| {
            let mut f = InputState::new(w, cx).context_menu(false);
            f.set_value(
                if name.is_empty() {
                    "Archive".to_owned()
                } else {
                    name
                },
                w,
                cx,
            );
            if action == Compress {
                f.select_all(w, cx);
                f.focus(w, cx)
            }
            f
        });
        let key = cx.new(|cx| {
            let mut f = InputState::new(w, cx).context_menu(false).masked(true);
            f.set_placeholder(
                if action == Compress {
                    "Password · optional, AES-256"
                } else {
                    "Archive password"
                },
                w,
                cx,
            );
            f
        });
        self.archives.panel = Some(Panel {
            action,
            paths,
            dest,
            index: None,
            name: title,
            key,
            format: Format::Zip,
            options: Default::default(),
            estimate: None,
            estimating: false,
            choosing: false,
            contents: false,
            plan_error: String::new(),
            password: false,
            waiting: false,
            error: String::new(),
            rows: Arc::default(),
            generation: 0,
            progress: Arc::default(),
        });
        if action != Compress {
            self.archive_index(w, cx)
        } else {
            self.estimate_archive(cx)
        }
    }
    fn archive_index(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.archives.panel else {
            return;
        };
        panel.waiting = true;
        panel.error.clear();
        let root = panel.paths[0].clone();
        let id = panel.name.entity_id();
        let pass = Zeroizing::new(panel.key.read(cx).value().to_string());
        let progress = panel.progress.clone();
        let window = w.window_handle();
        let parent = self.archives.member(&root).cloned();
        let task = cx.background_executor().spawn(async move {
            match parent {
                Some(parent) => parent.read_nested(root, pass, &progress),
                None => Index::read(root, pass, &progress),
            }
            .map(Arc::new)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = window.update(cx, |_, w, cx| {
                this.update(cx, |s, cx| {
                    let Some(panel) = s
                        .archives
                        .panel
                        .as_mut()
                        .filter(|p| p.name.entity_id() == id)
                    else {
                        return;
                    };
                    panel.waiting = false;
                    match result {
                        Err(e) => {
                            let error = format!("{e:#}");
                            let lower = error.to_lowercase();
                            panel.password = ["passphrase", "password", "encrypted", "encryption"]
                                .iter()
                                .any(|p| lower.contains(p));
                            if panel.password {
                                panel.key.update(cx, |v, cx| {
                                    v.set_value("", w, cx);
                                    v.focus(w, cx)
                                });
                            }
                            if error != "Password required" {
                                panel.error = error;
                            }
                            cx.notify()
                        }
                        Ok(index) => {
                            panel.password = false;
                            panel.index = Some(index.clone());
                            let action = panel.action;
                            let dest = panel.dest.clone();
                            if matches!(action, Open | OpenTab | OpenPane | OpenWindow) {
                                let path = index.root.clone();
                                s.archives.indexes.insert(path.clone(), index);
                                s.dismiss(w, cx);
                                match action {
                                    OpenTab => s.new_tab(path, cx),
                                    OpenPane => {
                                        s.customize(w);
                                        s.layout_file(
                                            Item::Files(s.active),
                                            path,
                                            layout::Side::Right,
                                            cx,
                                        )
                                    }
                                    OpenWindow => s.folder_window(path, w, cx),
                                    _ => s.go(path, true, cx),
                                }
                            } else if matches!(action, ExtractTo | ExtractFolderTo) {
                                s.archive_dir(dest, cx)
                            } else {
                                s.archive_submit(w, cx)
                            }
                        }
                    }
                })
            });
        })
        .detach();
        cx.notify();
    }
    fn archive_dir(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        let Some(panel) = self.archives.panel.as_mut() else {
            return;
        };
        let index = panel.index.clone();
        if panel.action == Compress {
            panel.choosing = true;
        }
        panel.dest = dest.clone();
        panel.generation += 1;
        panel.waiting = true;
        panel.error.clear();
        panel.rows = Arc::default();
        self.menu_scroll = UniformListScrollHandle::new();
        let token = (panel.name.entity_id(), panel.generation);
        let smart = panel.smart();
        let job = cx.background_executor().spawn(async move {
            let mut proposed: std::collections::BTreeMap<_, _> = index
                .map(|i| i.roots(smart))
                .unwrap_or_default()
                .into_iter()
                .collect();
            let mut existing = vec![];
            for entry in fs::read_dir(&dest)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let dir = entry.file_type()?.is_dir();
                existing.push(Row {
                    collision: proposed.remove(&name).is_some(),
                    name,
                    dir,
                    new: false,
                });
            }
            existing.sort_unstable_by(|a, b| {
                b.collision
                    .cmp(&a.collision)
                    .then(b.dir.cmp(&a.dir))
                    .then(a.name.cmp(&b.name))
            });
            let mut rows = proposed
                .into_iter()
                .map(|(name, dir)| Row {
                    name,
                    dir,
                    new: true,
                    collision: false,
                })
                .collect::<Vec<_>>();
            rows.extend(existing);
            Ok::<_, std::io::Error>(rows)
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |s, cx| {
                let Some(panel) = s
                    .archives
                    .panel
                    .as_mut()
                    .filter(|p| (p.name.entity_id(), p.generation) == token)
                else {
                    return;
                };
                panel.waiting = false;
                match result {
                    Ok(rows) => {
                        if rows.iter().any(|r| r.collision) {
                            panel.error = "Name conflict · choose a different destination".into();
                        }
                        panel.rows = Arc::new(rows);
                    }
                    Err(e) => panel.error = e.to_string(),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    pub fn archive_submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.archives.panel.as_mut() else {
            return;
        };
        if !panel.ready() || self.busy {
            return;
        }
        if panel.password {
            self.archive_index(w, cx);
            return;
        }
        let dir = panel.dest.clone();
        if panel.choosing {
            panel.choosing = false;
            panel.error.clear();
            cx.notify();
            return;
        }
        if panel.action == Compress {
            let fmt = panel.format;
            let name = panel.name.read(cx).value();
            let name = name.trim();
            if name.is_empty() || matches!(name, "." | "..") || name.contains('/') {
                panel.error = "Enter a single archive name".into();
                cx.notify();
                return;
            }
            let suffix = format!(".{}", fmt.suffix());
            let out = dir.join(if name.to_lowercase().ends_with(&suffix) {
                name.to_owned()
            } else {
                format!("{name}{suffix}")
            });
            let pass = Zeroizing::new(panel.key.read(cx).value().to_string());
            if !pass.is_empty() && !matches!(fmt, Format::Zip | Format::Seven) {
                panel.error = "Choose ZIP or 7z, or clear the password".into();
                cx.notify();
                return;
            }
            let opts = panel.options;
            let paths = panel.paths.clone();
            self.dismiss(w, cx);
            self.archive_job("Compressing", out.clone(), cx, move |p| {
                archives::create(&paths, &out, fmt, &pass, None, p, opts)?;
                Ok(Done::Reveal(out))
            })
        } else if let Some(index) = panel.index.clone() {
            let smart = panel.smart();
            self.dismiss(w, cx);
            self.archive_job("Extracting", dir.clone(), cx, move |p| {
                index.extract(&dir, smart, &[], p)?;
                Ok(Done::Reveal(dir.join(&index.roots(smart)[0].0)))
            })
        }
    }
    pub fn archive_paste(
        &mut self,
        paths: &[PathBuf],
        dest: &Path,
        cut: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let target = self.archives.find(dest).cloned();
        let source = paths.iter().find_map(|p| self.archives.member(p)).cloned();
        if target.is_none() && source.is_none() {
            return false;
        }
        if cut {
            self.message = "Use Copy to transfer archive items without removing originals".into();
            cx.notify();
            return true;
        }
        let paths = paths.to_vec();
        let dir = dest.to_owned();
        if let Some(target) = target {
            if target.is_nested() {
                self.message =
                    "Nested archives are read-only. Copy the archive out to modify it.".into();
                cx.notify();
                return true;
            }
            self.archive_job("Updating archive", target.root.clone(), cx, move |p| {
                let format = Format::detect(&target.root)
                    .ok_or_else(|| anyhow::anyhow!("This format is read-only"))?;
                let staging;
                let inputs = if let Some(source) = source {
                    staging = tempfile::tempdir()?;
                    source.extract(
                        staging.path(),
                        false,
                        &paths,
                        &transfer::Progress::default(),
                    )?;
                    paths
                        .iter()
                        .map(|p| staging.path().join(p.file_name().unwrap()))
                        .collect()
                } else {
                    paths
                };
                archives::pack(&inputs, &target.root, format, "", Some((&target, &dir)), p)?;
                Ok(Done::Refresh(Arc::new(target.refresh()?)))
            });
        } else if let Some(source) = source {
            self.archive_job("Extracting", dir.clone(), cx, move |p| {
                source.extract(&dir, false, &paths, p)?;
                Ok(Done::Reveal(dir.join(paths[0].file_name().unwrap())))
            })
        }
        true
    }
    pub fn archive_open_member(
        &mut self,
        index: Arc<Index>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.archive_job("Opening", path.clone(), cx, move |p| {
            let temp = tempfile::tempdir()?;
            index.extract(temp.path(), false, std::slice::from_ref(&path), p)?;
            let file = temp.path().join(path.file_name().unwrap());
            fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o400))?;
            Ok(Done::Open(temp, file))
        })
    }
    fn archive_job(
        &mut self,
        verb: &'static str,
        path: PathBuf,
        cx: &mut Context<Self>,
        job: impl FnOnce(&transfer::Progress) -> anyhow::Result<Done> + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.message.clear();
        let p = self.start_progress(verb, &path, cx);
        let task = cx.background_executor().spawn(async move { job(&p) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                s.busy = false;
                if let Err(e) = result {
                    s.message = format!("{e:#}");
                    if let Some(t) = &mut s.transfer {
                        t.outcome = Some((s.message.clone(), false));
                    }
                    cx.notify();
                    return;
                }
                s.transfer = None;
                match result.unwrap() {
                    Done::Open(temp, file) => {
                        s.archives.opened.push(temp);
                        s.external("xdg-open", file, cx);
                    }
                    Done::Refresh(index) => {
                        s.archives.indexes.insert(index.root.clone(), index);
                        s.message = "Archive updated".into();
                    }
                    Done::Reveal(path) => {
                        s.message = format!("Saved · {}", path.display());
                        for pane in &mut s.panes {
                            if Some(pane.tab().path.as_path()) == path.parent() {
                                pane.tab_mut().created = Some(path.clone());
                            }
                        }
                    }
                }
                for i in 0..s.panes.len() {
                    if s.panes[i].tab().access == admin::Access::Normal {
                        s.load(i, true, cx)
                    }
                }
                if s.folder_preview.is_some() {
                    s.load_target(None, true, cx)
                }
                let _ = s.storage_refresh.send(storage::Request::Refresh);
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
}
enum Done {
    Reveal(PathBuf),
    Refresh(Arc<Index>),
    Open(tempfile::TempDir, PathBuf),
}

impl Browser {
    pub(super) fn archive_panel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let Some(a) = self.archives.panel.as_ref() else {
            return div();
        };
        let p = palette();
        let create = a.action == Compress;
        let title = if create {
            format!("Create archive · {} selected", a.paths.len())
        } else {
            label(&a.paths[0])
        };
        let mut body = col()
            .w(dp(566.))
            .max_w(relative(0.95))
            .overflow_hidden()
            .rounded_lg()
            .shadow_lg()
            .bg(effects::menu(p.side))
            .border_1()
            .border_color(rgb(p.line))
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(
                row()
                    .px_3()
                    .gap_2()
                    .h(dp(41.))
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .child(icon("archive", 16., p.soft))
                    .child(div().flex_1().truncate().child(title))
                    .when_some(a.index.as_ref(), |d, i| {
                        d.child(small(format!(
                            "{} entries · {}",
                            i.count(),
                            bytes(i.size())
                        )))
                    })
                    .child(
                        button("arc-close")
                            .child(icon("x", 14., p.soft))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, w, cx| s.dismiss(w, cx)),
                            ),
                    ),
            );
        let mut action = "Extract";
        if create && !a.choosing {
            action = "Create";
            let f = a.format;
            body = body
                .child(
                    row()
                        .px_3()
                        .gap_1()
                        .h(dp(42.))
                        .child(div().flex_1().child(Input::new(&a.name).appearance(false)))
                        .child(small(format!(".{}", f.suffix()))),
                )
                .child(
                    row()
                        .px_2()
                        .h(dp(29.))
                        .gap_1()
                        .children(archives::FORMATS.map(|fmt| {
                            segment(fmt.suffix(), fmt.suffix())
                                .when(fmt == f, |d| d.bg(self.tint()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, _, _, cx| {
                                        if let Some(a) = s.archives.panel.as_mut() {
                                            if !matches!(fmt, Format::Zip | Format::Seven)
                                                && !a.key.read(cx).value().is_empty()
                                            {
                                                a.error =
                                                    "Clear the password to change format".into();
                                            } else {
                                                a.format = fmt;
                                                if fmt != Format::Zip && a.options.effort == 0 {
                                                    a.options.effort = 2;
                                                }
                                                a.error.clear();
                                                s.estimate_archive(cx);
                                            }
                                            cx.notify()
                                        }
                                    }),
                                )
                        })),
                );
        }
        if create && !a.choosing {
            body = body.child(self.pack_options(a, w, cx));
        }
        if a.password || create && !a.choosing && matches!(a.format, Format::Zip | Format::Seven) {
            if !create {
                action = "Unlock"
            }
            body = body.child(
                row()
                    .px_3()
                    .h(dp(42.))
                    .gap_2()
                    .child(icon("lock", 15., p.soft))
                    .child(Input::new(&a.key).appearance(false)),
            );
        }
        if a.choosing {
            action = "Choose folder";
        }
        if a.choosing || !create && a.index.is_some() {
            let mut nav = row()
                .gap_1()
                .px_2()
                .h(dp(37.))
                .border_b_1()
                .border_color(rgb(p.line));
            for (id, glyph, path) in [
                (
                    "arc-parent",
                    "arrow-up",
                    a.dest.parent().map(Path::to_owned),
                ),
                ("arc-home", "house", Some(home())),
                (
                    "arc-origin",
                    "folder",
                    a.paths[0].parent().map(Path::to_owned),
                ),
            ] {
                if let Some(path) = path {
                    nav = nav.child(button(id).child(icon(glyph, 15., p.soft)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| s.archive_dir(path.clone(), cx)),
                    ))
                }
            }
            body = body.child(
                nav.child(
                    div()
                        .flex_1()
                        .text_ellipsis_start()
                        .child(a.dest.display().to_string()),
                ),
            );
            let rows = a.rows.clone();
            let dest = a.dest.clone();
            let entity = cx.weak_entity();
            let accent = self.tint();
            let list = uniform_list("archive-destination", rows.len(), move |range, _, _| {
                range
                    .map(|i| {
                        let r = &rows[i];
                        let color = if r.collision {
                            0xe28b56
                        } else if r.new {
                            p.text
                        } else {
                            p.soft
                        };
                        let mut item = row()
                            .id(("arc-row", i))
                            .w_full()
                            .h(dp(28.))
                            .px_2()
                            .gap_2()
                            .rounded(dp(3.))
                            .when(r.new, |d| d.bg(accent))
                            .child(icon(if r.dir { "folder" } else { "file" }, 15., color))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(rgb(color))
                                    .child(r.name.clone()),
                            )
                            .when(r.new, |d| d.child(icon("plus", 15., p.text)))
                            .when(r.collision, |d| {
                                d.child(small("Already exists").text_color(rgb(color)))
                            });
                        if r.dir && !r.new {
                            let path = dest.join(&r.name);
                            let view = entity.clone();
                            item = item
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(p.hover)))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    let _ =
                                        view.update(cx, |s, cx| s.archive_dir(path.clone(), cx));
                                });
                        }
                        item
                    })
                    .collect()
            })
            .size_full()
            .track_scroll(&self.menu_scroll);
            body = body.child(
                div()
                    .relative()
                    .p_1()
                    .h(px((f32::from(content_bounds(w).size.height) - units(175.))
                        .clamp(units(66.), units(344.))))
                    .child(self.list_view(Surface::Picker, &self.menu_scroll, list, cx))
                    .child(Scrollbar::vertical(&self.menu_scroll)),
            );
        }
        let hint = if a.waiting {
            "Reading directory…".into()
        } else if !a.error.is_empty() {
            a.error.clone()
        } else if create {
            if a.choosing {
                "Select a destination".into()
            } else {
                a.dest.display().to_string()
            }
        } else if a.password {
            "Encrypted archive".into()
        } else {
            format!(
                "{} new top-level items",
                a.rows.iter().filter(|r| r.new).count()
            )
        };
        body = body.child(
            row()
                .h(dp(43.))
                .gap_2()
                .px_3()
                .border_t_1()
                .border_color(rgb(p.line))
                .child(
                    small(hint)
                        .flex_1()
                        .truncate()
                        .when(!a.error.is_empty(), |d| d.text_color(rgb(0xe28b56))),
                )
                .when(create && !a.choosing, |d| {
                    d.child(
                        button("archive-change-dest")
                            .child(icon("folder-open", 16., p.soft))
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Change destination")
                                    .build(w, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, _, cx| {
                                    if let Some(a) = &s.archives.panel {
                                        s.archive_dir(a.dest.clone(), cx)
                                    }
                                }),
                            ),
                    )
                })
                .when(a.ready(), |d| {
                    d.child(
                        button("arc-apply")
                            .w_auto()
                            .px_3()
                            .bg(self.tint())
                            .child(action)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, w, cx| s.archive_submit(w, cx)),
                            ),
                    )
                }),
        );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .map(|d| effects::overlay(d, 0x00000021))
            .flex()
            .items_center()
            .justify_center()
            .child(body)
    }
    pub(super) fn archive_preview(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self
            .inspector_dir
            .as_ref()
            .and_then(|_| self.preview_entry())
            .filter(|e| e.regular && e.size <= 128 << 20)
        else {
            self.archives.preview = None;
            return;
        };
        let Some(index) = self.archives.member(&e.path).cloned() else {
            self.archives.preview = None;
            return;
        };
        if self
            .archives
            .preview
            .as_ref()
            .is_some_and(|(p, t, _)| p == &e.path && *t == e.stamp)
        {
            return;
        }
        let path = e.path.clone();
        let stamp = e.stamp;
        self.archives.preview = Some((path.clone(), stamp, None));
        let task = cx.background_executor().spawn(async move {
            let temp = tempfile::tempdir()?;
            index.extract(
                temp.path(),
                false,
                std::slice::from_ref(&path),
                &transfer::Progress::default(),
            )?;
            let mut entry = Entry::read(temp.path().join(path.file_name().unwrap()));
            entry.mode = 0;
            Ok::<_, anyhow::Error>((path, temp, entry))
        });
        cx.spawn(async move |view, cx| {
            if let Ok((path, temp, entry)) = task.await {
                let _ = view.update(cx, |s, cx| {
                    if let Some((p, t, slot)) = &mut s.archives.preview
                        && *p == path
                        && *t == stamp
                    {
                        *slot = Some((temp, entry));
                        cx.notify();
                    }
                });
            }
        })
        .detach()
    }
}

impl Browser {
    fn estimate_archive(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.archives.panel.as_mut() else {
            return;
        };
        a.progress.cancel();
        a.progress = Arc::default();
        let token = a.progress.clone();
        let paths = a.paths.clone();
        let opts = a.options;
        let fmt = a.format;
        a.estimating = true;
        a.plan_error.clear();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(145))
                .await;
            if token.check().is_err() {
                return;
            }
            let p = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move { archives::estimate(&paths, fmt, opts, &p) })
                .await;
            let _ = view.update(cx, |s, cx| {
                if let Some(a) = s
                    .archives
                    .panel
                    .as_mut()
                    .filter(|a| Arc::ptr_eq(&a.progress, &token))
                {
                    a.estimating = false;
                    match result {
                        Ok(info) => a.estimate = Some(info),
                        Err(e) => {
                            a.estimate = None;
                            a.plan_error = e.to_string();
                        }
                    }
                    cx.notify()
                }
            });
        })
        .detach();
        cx.notify()
    }
    fn pack_options(&self, a: &Panel, w: &Window, cx: &Context<Self>) -> impl IntoElement {
        use archives::Options;
        let o = a.options;
        let f = a.format;
        let p = palette();
        let mut controls = col().px_2().py_1().gap_1();
        let choice = |name: &'static str,
                      items: Vec<(&'static str, usize)>,
                      selected: usize,
                      set: fn(&mut Options, usize)| {
            row()
                .h(dp(29.))
                .gap_1()
                .child(small(name).w(dp(112.)).pl_1())
                .children(items.into_iter().map(|(label, value)| {
                    segment((name, value), label)
                        .when(selected == value, |d| d.bg(self.tint()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, cx| {
                                if let Some(a) = s.archives.panel.as_mut() {
                                    set(&mut a.options, value);
                                    s.estimate_archive(cx)
                                }
                            }),
                        )
                }))
        };
        if f != Format::Tar {
            let mut effort = vec![("Fast", 1), ("Balanced", 2), ("Maximum", 3)];
            if f == Format::Zip {
                effort.insert(0, ("Store", 0))
            }
            controls = controls.child(choice("Compression", effort, o.effort, |o, n| o.effort = n));
        }
        if f == Format::Seven {
            controls = controls.child(choice(
                "Dictionary",
                vec![("1 MiB", 1), ("4 MiB", 4), ("16 MiB", 16), ("32 MiB", 32)],
                o.dictionary as usize,
                |o, n| o.dictionary = n as u32,
            ));
        }
        if matches!(f, Format::Xz | Format::Zstd) {
            controls = controls.child(choice(
                "Threads",
                vec![("1", 1), ("2", 2), ("4", 4)],
                o.threads as usize,
                |o, n| o.threads = n as u32,
            ));
        }
        type Toggle = (&'static str, &'static str, fn(&mut Options) -> &mut bool);
        let mut toggles: Vec<Toggle> = vec![
            (
                "Include hidden",
                "Include hidden items within selected folders",
                |o| &mut o.hidden,
            ),
            (
                "Skip build files",
                "Exclude .git, .hg, .svn, .DS_Store, Thumbs.db, __MACOSX, __pycache__, node_modules and target",
                |o| &mut o.clean,
            ),
            (
                "Wrap in folder",
                "Place the selection under a folder named after the archive",
                |o| &mut o.wrap,
            ),
            ("Keep timestamps", "Preserve modification times", |o| {
                &mut o.timestamps
            }),
            (
                "Keep permissions",
                "Preserve Unix permissions when supported by the format",
                |o| &mut o.permissions,
            ),
            (
                "Verify after writing",
                "Read back and check the archive before publishing it",
                |o| &mut o.verify,
            ),
        ];
        if f == Format::Seven {
            toggles.push((
                "Encrypt filenames",
                "Encrypt the 7z header when a password is provided",
                |o| &mut o.hide_names,
            ));
        }
        for group in toggles.chunks(3) {
            let mut line = row().gap_1().h(dp(28.));
            for &(name, hint, field) in group {
                let mut current = o;
                let on = *field(&mut current);
                line = line.child(
                    row()
                        .id(name)
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px_1()
                        .gap_1()
                        .rounded(dp(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(p.hover)))
                        .child(
                            row()
                                .size(dp(14.))
                                .justify_center()
                                .rounded(dp(3.))
                                .border_1()
                                .border_color(rgb(p.soft))
                                .when(on, |d| {
                                    d.bg(rgb(p.accent))
                                        .border_color(rgb(p.accent))
                                        .child(icon("check", 12., 0xffffff))
                                }),
                        )
                        .child(div().truncate().text_size(text_dp(12.)).child(name))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, cx| {
                                if let Some(a) = s.archives.panel.as_mut() {
                                    *field(&mut a.options) = !on;
                                    if a.options.hidden != o.hidden || a.options.clean != o.clean {
                                        s.estimate_archive(cx)
                                    }
                                    cx.notify()
                                }
                            }),
                        ),
                );
            }
            controls = controls.child(line);
        }
        let mut info = row()
            .id("estimate")
            .px_1()
            .h(dp(32.))
            .border_t_1()
            .border_color(rgb(p.line))
            .gap_2();
        if let Some(e) = &a.estimate {
            let ratio = e.output as f64 / e.input.max(1) as f64;
            let saved = if e.output < e.input {
                format!("  ·  {:.0}% smaller", (1. - ratio) * 100.)
            } else {
                String::new()
            };
            let hint = if e.sampled == 0 {
                "Based on input size and format overhead".into()
            } else {
                format!(
                    "Estimate from {} of sample data · excludes encryption overhead",
                    bytes(e.sampled)
                )
            };
            info = info
                .cursor_pointer()
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(hint.clone()).build(w, cx)
                })
                .child(icon(
                    if a.contents {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.,
                    p.soft,
                ))
                .child(
                    small(format!("{} files · {} folders", e.files, e.folders))
                        .flex_1()
                        .truncate(),
                )
                .child(div().truncate().child(if a.estimating {
                    "Estimating…".into()
                } else {
                    format!("{}  →  ≈ {}{}", bytes(e.input), bytes(e.output), saved)
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        if let Some(a) = &mut s.archives.panel {
                            a.contents = !a.contents;
                            cx.notify()
                        }
                    }),
                );
            controls = controls.child(info);
            if a.contents {
                let root = if o.wrap {
                    format!("{}/", a.name.read(cx).value())
                } else {
                    String::new()
                };
                controls = controls.children(
                    e.names
                        .iter()
                        .map(|n| small(format!("{root}{n}")).truncate().pl_2()),
                );
                if e.files + e.folders > e.names.len() {
                    controls = controls.child(small(format!(
                        "… and {} more",
                        e.files + e.folders - e.names.len()
                    )));
                }
            }
        } else {
            controls = controls.child(
                info.child(
                    small(if a.estimating {
                        "Estimating…".into()
                    } else {
                        a.plan_error.clone()
                    })
                    .truncate(),
                ),
            );
        }
        let scroll = &self.scrolls.settings;
        self.viewport(
            Surface::Settings,
            Some(scroll),
            controls
                .id("archive-controls")
                .track_scroll(scroll)
                .overflow_y_scroll()
                .max_h(px((f32::from(content_bounds(w).size.height) - units(235.))
                    .max(units(65.))
                    .min(units(370.)))),
            cx,
        )
    }
}
