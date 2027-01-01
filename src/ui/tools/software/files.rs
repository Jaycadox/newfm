use super::*;
use crate::distribution::files::{self, Manifest};
use std::path::Path;

pub(super) struct FileView {
    name: Box<str>,
    previous: String,
    position: usize,
    files: Arc<Manifest>,
    rows: Vec<u32>,
    error: String,
    loading: bool,
    filtering: bool,
    pending: Option<AnyWindowHandle>,
    read: Arc<()>,
    filter: Arc<()>,
}
impl FileView {
    fn path(&self, i: usize) -> Option<&str> {
        self.files.path(*self.rows.get(i)? as usize)
    }
}
impl Tools {
    pub(in crate::ui::tools) fn manifest_count(&self) -> usize {
        self.software.files.as_ref().map_or(0, |v| v.rows.len())
    }
    pub(in crate::ui::tools) fn manifest_entry(&self, i: usize) -> Option<Entry> {
        let path = self.software.files.as_ref()?.path(i)?;
        let file = Path::new(path);
        Some(Entry::draft(
            file.parent()?,
            file.file_name()?.to_str()?,
            path.ends_with('/'),
        ))
    }
}
impl Browser {
    pub fn package_owner(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.open_tool(Software, Side::Tab, None, w, cx);
        if self.tools.software.busy {
            return;
        }
        self.leave_manifest(w, cx);
        self.set_tool_input(Software, String::new(), w, cx);
        self.reset_tool_position(Software);
        let v = &mut self.tools.software;
        v.begin(true);
        v.mode = Mode::Installed;
        v.section = Section::All;
        v.owner = Some(path.clone());
        v.status.clear();
        let ticket = Arc::downgrade(&v.read);
        let cached = v.cache.clone();
        let job = cx.background_executor().spawn(async move {
            let sources = Source::detect();
            let found = (|| -> anyhow::Result<_> {
                let (source, names) = files::owner(&path, &sources)?;
                let inventory = if let Some((_, _, _, list)) = cached
                    .iter()
                    .find(|(s, m, _, _)| *s == source && *m == Mode::Installed)
                    && !files::owner_rows(source, &names, list).is_empty()
                {
                    list.clone()
                } else {
                    Arc::new(dist::load(source, Mode::Installed, "", false)?)
                };
                let matching = files::owner_rows(source, &names, &inventory);
                anyhow::ensure!(
                    !matching.is_empty(),
                    "{} has no installed record for {}",
                    source.name(),
                    names.join(", ")
                );
                let rows = matching
                    .into_iter()
                    .map(|id| inventory.rows[id].clone())
                    .collect();
                Ok((
                    source,
                    inventory,
                    Inventory {
                        rows,
                        ..Default::default()
                    },
                ))
            })();
            (sources, found, crate::apps::catalogue(false))
        });
        cx.spawn(async move |view, cx| {
            let (sources, result, apps) = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                v.loading = false;
                v.applications = apps;
                v.sources = sources;
                v.source = v.sources.first().copied().unwrap_or_default();
                match result {
                    Ok((source, all, found)) => {
                        v.source = source;
                        v.list = all;
                        v.cache();
                        v.checked = true;
                        v.visible = (0..found.rows.len()).collect();
                        v.list = Arc::new(found);
                        if s.tools.pages[&Software].text.is_empty() {
                            s.select_package(0, cx);
                        } else {
                            s.filter_packages(cx)
                        }
                    }
                    Err(e) => v.error = format!("{e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    fn selected_package(&self) -> Option<(Source, Package)> {
        let v = &self.tools.software;
        let index = v.selected?;
        Some((v.package_source(index), v.list.rows.get(index)?.clone()))
    }
    pub(super) fn package_folder(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((source, pkg)) = self.selected_package() else {
            return;
        };
        let ticket = Arc::downgrade(&self.tools.software.inspect);
        let handle = w.window_handle();
        let job = cx
            .background_executor()
            .spawn(async move { files::install_folder(source, &pkg) });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| match result {
                    Ok(path) => s.reveal_path(path, true, w, cx),
                    Err(e) => {
                        s.tools.software.status = format!("{e:#}");
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
    pub(super) fn open_manifest(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((source, pkg)) = self.selected_package() else {
            return;
        };
        let page = &self.tools.pages[&Software];
        let state = &mut self.tools.software;
        if state.files.is_none() {
            state.review = None;
            state.files = Some(FileView {
                name: pkg.name.clone(),
                previous: page.text.clone(),
                position: page.selected,
                files: Default::default(),
                rows: vec![],
                error: String::new(),
                loading: true,
                filtering: false,
                pending: None,
                read: Arc::new(()),
                filter: Arc::new(()),
            });
            page.input.update(cx, |i, cx| {
                i.set_placeholder("Filter installed paths…", w, cx)
            });
            self.set_tool_input(Software, String::new(), w, cx);
        }
        self.reset_tool_position(Software);
        self.tools.focus(Software, w, cx);
        let v = self.tools.software.files.as_mut().unwrap();
        v.loading = true;
        v.pending = None;
        v.error.clear();
        v.read = Arc::new(());
        v.filter = Arc::new(());
        let ticket = Arc::downgrade(&v.read);
        let job = cx
            .background_executor()
            .spawn(async move { Manifest::load(source, &pkg) });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let Some(f) = &mut s.tools.software.files else {
                    return;
                };
                f.loading = false;
                match result {
                    Ok(data) => {
                        f.files = Arc::new(data);
                        f.rows.clear();
                        s.filter_manifest(cx);
                    }
                    Err(e) => f.error = format!("{e:#}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(in crate::ui::tools) fn leave_manifest(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .tools
            .inspect
            .as_ref()
            .is_some_and(|(k, _)| *k == Software)
        {
            self.close_preview(w, cx);
            if self.code.is_some() {
                return true;
            }
        }
        let Some(v) = self.tools.software.files.take() else {
            return false;
        };
        let report = &mut self.tools.pages.get_mut(&Software).unwrap().report;
        report.action = Arc::new(());
        report.status.clear();
        self.tools.pages[&Software]
            .input
            .update(cx, |i, cx| i.set_placeholder(Software.placeholder(), w, cx));
        self.set_tool_input(Software, v.previous, w, cx);
        self.tools.focus(Software, w, cx);
        self.scroll_tool_to(Software, v.position);
        cx.notify();
        true
    }
    pub(super) fn filter_manifest(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.tools.software.files.as_mut() else {
            return;
        };
        if v.loading {
            return;
        }
        v.filtering = true;
        v.pending = None;
        let report = &mut self.tools.pages.get_mut(&Software).unwrap().report;
        report.action = Arc::new(());
        report.status.clear();
        v.filter = Arc::new(());
        let ticket = Arc::downgrade(&v.filter);
        let data = v.files.clone();
        let query = self.tools.pages[&Software].text.clone();
        cx.spawn(async move |view, cx| {
            if !query.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let alive = ticket.clone();
            let rows = cx
                .background_executor()
                .spawn(async move { data.filter(&query, || alive.strong_count() > 0) })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let pending = view.update(cx, |s, cx| {
                let v = s.tools.software.files.as_mut()?;
                v.rows = rows;
                v.filtering = false;
                let pending = v.pending.take();
                s.reset_tool_position(Software);
                cx.notify();
                pending
            });
            if let Ok(Some(handle)) = pending {
                let _ = handle.update(cx, |_, w, cx| {
                    let _ = view.update(cx, |s, cx| {
                        if ticket.strong_count() > 0
                            && s.workspace.active_here(w, Item::Tool(Software))
                        {
                            s.manifest_key("enter", w, cx);
                        }
                    });
                });
            }
        })
        .detach()
    }
    pub(super) fn manifest_key(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(v) = self.tools.software.files.as_ref() else {
            return false;
        };
        let index = self.tools.pages[&Software].selected;
        let n = v.rows.len();
        match key {
            "f5" => self.open_manifest(w, cx),
            "enter" if v.filtering => {
                self.tools.software.files.as_mut().unwrap().pending = Some(w.window_handle())
            }
            "enter" if v.loading => {}
            "enter" => {
                if let Some(path) = v.path(index) {
                    self.reveal_path(path.into(), false, w, cx)
                }
            }
            "up" | "down" | "pageup" | "pagedown" if n > 0 => {
                let count = if key.starts_with("page") { 16 } else { 1 };
                let i = if key.ends_with("up") {
                    index.saturating_sub(count)
                } else {
                    (index + count).min(n - 1)
                };
                let preview = self.tools.inspect.as_ref().is_some_and(|(origin, e)| {
                    *origin == Software && v.path(i).is_some_and(|path| Path::new(path) != e.path)
                });
                self.scroll_tool_to(Software, i);
                if preview {
                    self.preview_manifest(i, w, cx);
                }
                cx.notify();
            }
            _ => return false,
        }
        true
    }
    pub(in crate::ui::tools) fn preview_manifest(
        &mut self,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(v) = self.tools.software.files.as_ref() else {
            return false;
        };
        if let Some(path) = v.path(i).filter(|_| !v.filtering && !v.loading) {
            let path = PathBuf::from(path);
            let page = self.tools.pages.get_mut(&Software).unwrap();
            page.report.status.clear();
            self.scroll_tool_to(Software, i);
            self.index_action(Software, path, Info, w, cx);
        }
        true
    }
    pub(super) fn manifest_panel(&self, v: &FileView, width: f32, cx: &Context<Self>) -> Div {
        let page = &self.tools.pages[&Software];
        let total = v.files.len();
        let n = v.rows.len();
        let summary = if v.loading {
            "Reading package files…".to_owned()
        } else if v.files.truncated {
            format!("{n} of the first {total} paths")
        } else if n == total {
            format!("{n} installed paths")
        } else {
            format!("{n} of {total} paths")
        };
        let mut root = col().child(
            bar()
                .child(
                    glyph("manifest-back", "arrow-left", "Back to package    Escape").on_click(
                        cx.listener(|s, _, w, cx| {
                            s.leave_manifest(w, cx);
                        }),
                    ),
                )
                .child(
                    div()
                        .max_w(dp((width * 0.3).max(70.)))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(v.name.to_string()),
                )
                .child(panel_input(&page.input))
                .when(width > 550., |d| d.child(small(summary.clone())))
                .child(
                    glyph("refresh-manifest", "refresh-cw", "Refresh    F5")
                        .on_click(cx.listener(|s, _, w, cx| s.open_manifest(w, cx))),
                ),
        );
        if width <= 550. {
            root = root.child(bar().child(small(summary)))
        };
        if !v.error.is_empty() {
            root = root.child(empty_note(v.error.clone()))
        } else if !page.report.status.is_empty() {
            root = root.child(empty_note(page.report.status.clone()));
        }
        root.child(self.tool_list(Software, n, cx, move |s, i, _, cx| {
            let Some(path) = s.tools.software.files.as_ref().and_then(|f| f.path(i)) else {
                return div().into_any_element();
            };
            let file = Path::new(path);
            let selected = s.tools.pages[&Software].selected == i;
            let name = label(file);
            let entry = Entry::draft(
                file.parent().unwrap_or(Path::new("/")),
                &name,
                path.ends_with('/'),
            );
            let mut d = row()
                .id(("installed-path", i))
                .w(dp(width))
                .overflow_hidden()
                .h(dp(29.))
                .gap_2()
                .px_2()
                .when(selected, |d| d.bg(s.tint()))
                .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))))
                .cursor_pointer()
                .child(s.file_icon(&entry, 17.));
            if width >= 510. {
                d = d
                    .child(div().w(dp((width * 0.31).min(390.))).truncate().child(name))
                    .child(
                        small(file.parent().unwrap_or(file).display().to_string())
                            .flex_1()
                            .text_ellipsis_start(),
                    );
            } else {
                d = d.child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_ellipsis_start()
                        .child(path.to_owned()),
                );
            }
            let target = file.to_owned();
            let copy = path.to_owned();
            let tip = path.to_owned();
            d.child(
                glyph("manifest-preview", "panel-right", "Preview    Ctrl+Space").on_click(
                    cx.listener(move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.preview_manifest(i, w, cx);
                    }),
                ),
            )
            .child(
                glyph("manifest-copy", "copy", "Copy path").on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                }),
            )
            .child(
                glyph("manifest-show", "folder-open", "Show location").on_click(cx.listener(
                    move |s, _, w, cx| {
                        cx.stop_propagation();
                        s.reveal_path(target.clone(), false, w, cx)
                    },
                )),
            )
            .on_click(cx.listener(move |s, ev: &ClickEvent, w, cx| {
                s.scroll_tool_to(Software, i);
                if ev.click_count() == 2 {
                    s.manifest_key("enter", w, cx);
                }
                cx.notify()
            }))
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            .into_any_element()
        }))
    }
}
