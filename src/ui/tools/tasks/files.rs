use super::*;
use monitor::open_files::{Handle, OpenFiles, Scope};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Process,
    Pid,
    Descriptor,
    Mode,
    Path,
}

pub(super) struct FileView {
    pub scope: Scope,
    pub(super) previous: String,
    data: OpenFiles,
    rows: Vec<usize>,
    selected: Option<usize>,
    order: Column,
    reverse: bool,
    error: String,
}
impl FileView {
    pub fn update(&mut self, files: anyhow::Result<OpenFiles>, query: &str, sample: &Snapshot) {
        self.error.clear();
        self.data = files.unwrap_or_else(|err| {
            self.error = format!("{err:#}");
            OpenFiles::default()
        });
        self.filter(query, sample)
    }
    pub fn filter(&mut self, query: &str, sample: &Snapshot) {
        let q = query.trim().to_lowercase();
        self.rows.clear();
        self.selected = None;
        self.rows
            .extend(self.data.items.iter().enumerate().filter_map(|(i, row)| {
                let p = sample.processes.get(&row.owner.pid)?;
                (q.is_empty()
                    || p.id.pid.to_string() == q
                    || p.name.to_lowercase().contains(&q)
                    || row.access.to_lowercase().contains(&q)
                    || row.path.to_string_lossy().to_lowercase().contains(&q))
                .then_some(i)
            }));
        let data = &self.data.items;
        self.rows.sort_unstable_by(|&a, &b| {
            let (a, b) = (&data[a], &data[b]);
            let order = match self.order {
                Column::Process => sample.processes[&a.owner.pid]
                    .name
                    .cmp(&sample.processes[&b.owner.pid].name),
                Column::Pid => a.owner.pid.cmp(&b.owner.pid),
                Column::Descriptor => a.handle.cmp(&b.handle),
                Column::Mode => a.access.cmp(b.access),
                Column::Path => a.path.cmp(&b.path),
            };
            (if self.reverse { order.reverse() } else { order })
                .then(a.owner.pid.cmp(&b.owner.pid))
                .then(a.handle.cmp(&b.handle))
        });
    }
}

impl Browser {
    pub fn file_users(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.prepare_tool(Tasks, Side::Tab, false, Link::FileUsers, w, cx);
        self.task_page(View::Processes, w, cx);
        self.inspect_files(Scope::Path(path), w, cx)
    }
    pub(super) fn inspect_files(&mut self, scope: Scope, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        let p = &self.tools.pages[&Tasks];
        let order = if matches!(scope, Scope::Path(_)) {
            Column::Process
        } else {
            Column::Descriptor
        };
        v.files = Some(FileView {
            scope,
            previous: p.text.clone(),
            rows: vec![],
            selected: None,
            order,
            reverse: false,
            data: Default::default(),
            error: String::new(),
        });
        v.drill = None;
        v.fresh = true;
        v.request();
        p.input.update(cx, |i, cx| {
            i.set_placeholder("Filter paths, access or processes…", w, cx)
        });
        self.set_tool_input(Tasks, String::new(), w, cx);
        self.reset_tool_position(Tasks);
        self.tools.focus(Tasks, w, cx)
    }
    pub(super) fn leave_open_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.tasks;
        let Some(files) = v.files.take() else { return };
        self.tools.pages[&Tasks]
            .input
            .update(cx, |i, cx| i.set_placeholder(Tasks.placeholder(), w, cx));
        v.filter(&files.previous, self.settings.task_groups());
        let pos = v.cursor().unwrap_or(0);
        v.request();
        self.set_tool_input(Tasks, files.previous, w, cx);
        self.scroll_tool_to(Tasks, pos);
        self.tools.focus(Tasks, w, cx)
    }
    fn file_owner(&mut self, id: Identity, w: &mut Window, cx: &mut Context<Self>) {
        self.record_tool(Tasks, Link::Process(id.pid), false, w, cx);
        self.task_page(View::Processes, w, cx);
        self.tools.tasks.group = Grouping::Flat;
        self.tools.tasks.wanted = Some((id.pid, Some(id.start)));
        self.set_tool_input(Tasks, format!("pid:{}", id.pid), w, cx)
    }
    pub(super) fn open_files_key(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(f) = &mut self.tools.tasks.files else {
            return false;
        };
        if f.rows.is_empty() {
            return false;
        }
        let n = f.selected.unwrap_or(0);
        let i = match key {
            "up" => n.saturating_sub(1),
            "down" => f.selected.map_or(0, |n| n + 1),
            "pageup" => n.saturating_sub(15),
            "pagedown" => n + 15,
            "enter" => n,
            _ => return false,
        }
        .min(f.rows.len() - 1);
        f.selected = Some(i);
        if key == "enter" {
            let entry = &f.data.items[f.rows[i]];
            if let Scope::Path(_) = f.scope {
                let id = entry.owner;
                self.file_owner(id, w, cx);
            } else {
                cx.write_to_clipboard(ClipboardItem::new_string(entry.path.display().to_string()))
            }
        } else {
            self.scroll_tool_to(Tasks, i);
        }
        cx.notify();
        true
    }
    pub(super) fn open_files_table(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.tasks;
        let files = v.files.as_ref().unwrap();
        let (title, owners) = match &files.scope {
            Scope::Process(id) => (
                v.sample
                    .processes
                    .get(&id.pid)
                    .filter(|p| p.id == *id)
                    .map_or_else(
                        || format!("PID {}", id.pid),
                        |p| format!("{}  ·  {}", p.name, id.pid),
                    ),
                false,
            ),
            Scope::Path(path) => (detail::single_line(path.display().to_string()), true),
        };
        let total = files.data.items.len();
        let count = files.rows.len();
        let mut status = if count < total {
            format!("{count} / {total}")
        } else {
            format!("{total}")
        };
        if files.data.truncated {
            status.push_str(" · Limited")
        }
        if files.data.skipped > 0 {
            status.push_str(&format!(" · {} inaccessible", files.data.skipped))
        }
        let tip = "Your processes only. F5 refreshes the snapshot. Other users, aliases and mapped files can also keep a drive busy.";
        let summary = row()
            .id("files-snapshot")
            .px_1()
            .child(small(format!(
                "{status} {} · Snapshot",
                if total == 1 { "path" } else { "paths" }
            )))
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip).build(w, cx));
        let mut root = col().child(
            bar()
                .child(
                    glyph("files-back", "arrow-left", "Processes    Escape")
                        .on_activate(cx.listener(|s, _, w, cx| s.leave_open_files(w, cx))),
                )
                .child(div().font_weight(FontWeight::SEMIBOLD).child(if owners {
                    "In use"
                } else {
                    "Open files"
                }))
                .child(small(title).flex_1().text_ellipsis_start())
                .when(files.error.is_empty(), |d| d.child(summary)),
        );
        if !files.error.is_empty() {
            return root.child(empty_note(files.error.clone()));
        }
        if count == 0 {
            return root.child(empty_note(if total > 0 {
                "No matching paths"
            } else {
                "No visible open paths for your account"
            }));
        }
        let user_width = if owners {
            (width * 0.24).clamp(108., 231.)
        } else {
            0.
        };
        let pid_width = if owners && width >= 410. { 80. } else { 0. };
        let mode_width = if width >= 450. { 116. } else { 0. };
        let fd_width = if width >= 580. { 65. } else { 0. };
        let mut headers = row()
            .px_2()
            .h(dp(27.))
            .flex_shrink_0()
            .bg(rgb(palette().bar));
        for (key, label, size) in [
            (Column::Process, "Process", user_width),
            (Column::Pid, "PID", pid_width),
            (Column::Descriptor, "FD", fd_width),
            (Column::Mode, "Access", mode_width),
            (Column::Path, "Path", 1.),
        ] {
            if size == 0. {
                continue;
            }
            let active = key == files.order;
            headers = headers.child(
                row()
                    .id(("open-sort", key as usize))
                    .h_full()
                    .gap_1()
                    .when(key == Column::Path, |d| d.flex_1())
                    .when(key != Column::Path, |d| d.w(dp(size)).flex_shrink_0())
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(small(label))
                    .when(active, |d| {
                        d.child(icon(
                            if files.reverse {
                                "arrow-down"
                            } else {
                                "arrow-up"
                            },
                            11.,
                            self.accent(),
                        ))
                    })
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let v = &mut s.tools.tasks;
                        if let Some(f) = &mut v.files {
                            f.reverse = key == f.order && !f.reverse;
                            f.order = key;
                            f.filter(&s.tools.pages[&Tasks].text, &v.sample);
                            s.reset_tool_position(Tasks);
                            cx.notify()
                        }
                    })),
            )
        }
        root = root.child(headers);
        root.child(self.tool_list(Tasks, count, cx, move |s, i, _, cx| {
            let v = &s.tools.tasks;
            let Some(f) = &v.files else {
                return div().into_any_element();
            };
            let Some(entry) = f.rows.get(i).and_then(|&j| f.data.items.get(j)) else {
                return div().into_any_element();
            };
            let owner = entry.owner;
            let mut r = row()
                .id(("file-handle", i))
                .px_2()
                .w(dp(width))
                .h(dp(27.))
                .when(f.selected == Some(i), |d| d.bg(s.tint()))
                .hover(|d| d.bg(rgb(palette().hover)));
            if owners {
                let proc = &v.sample.processes[&owner.pid];
                let app = proc.app.and_then(|id| v.sample.applications.get(id));
                r = r.child(
                    row()
                        .gap_1()
                        .pr_2()
                        .w(dp(user_width))
                        .flex_shrink_0()
                        .child(application_icon(
                            app.and_then(|a| a.icon.as_ref()),
                            "application",
                            0x87b9ec,
                            15.,
                        ))
                        .child(div().flex_1().truncate().child(proc.name.clone()))
                        .when(pid_width == 0., |d| d.child(small(owner.pid.to_string()))),
                );
                if pid_width > 0. {
                    r = r.child(
                        small(owner.pid.to_string())
                            .w(dp(pid_width))
                            .flex_shrink_0(),
                    );
                }
            }
            if fd_width > 0. {
                r = r.child(
                    small(match entry.handle {
                        Handle::File(fd) => fd.to_string(),
                        Handle::Executable => "exe".into(),
                        Handle::Folder => "cwd".into(),
                    })
                    .w(dp(fd_width))
                    .flex_shrink_0(),
                )
            }
            if mode_width > 0. {
                r = r.child(small(entry.access).w(dp(mode_width)).flex_shrink_0())
            }
            let path = entry.path.clone();
            let copy = entry.path.display().to_string();
            let hint = detail::single_line(copy.clone());
            let dir = entry.handle == Handle::Folder;
            r.cursor_pointer()
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_ellipsis_start()
                        .child(hint.clone())
                        .when(entry.deleted, |d| d.text_color(rgb(0xe5ad57))),
                )
                .when(!entry.deleted, |d| {
                    d.child(
                        glyph("open-location", "folder-open", "Show location").on_activate(
                            cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                s.reveal_path(path.clone(), dir, w, cx)
                            }),
                        ),
                    )
                })
                .child(
                    glyph("copy-open", "copy", "Copy path").on_activate(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    }),
                )
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(format!(
                        "{}    ·    {hint}",
                        if owners { "Show process" } else { "Copy path" }
                    ))
                    .build(w, cx)
                })
                .on_activate(cx.listener(move |s, _, w, cx| {
                    if owners {
                        s.file_owner(owner, w, cx)
                    } else if let Some(f) = &mut s.tools.tasks.files {
                        f.selected = Some(i);
                        s.open_files_key("enter", w, cx);
                    }
                }))
                .into_any_element()
        }))
    }
}
