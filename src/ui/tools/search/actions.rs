use super::*;

impl Tools {
    pub(in crate::ui) fn result_position(&self) -> Option<(usize, usize)> {
        let (k, _) = self.inspect.as_ref()?;
        let p = self.pages.get(k)?;
        let count = if *k == Software {
            self.manifest_count()
        } else {
            p.report.data.len()
        };
        Some((p.selected, count))
    }
    pub(in crate::ui) fn result_entry(&self, i: usize) -> Option<Entry> {
        let (k, inspected) = self.inspect.as_ref()?;
        let p = self.pages.get(k)?;
        if *k == Software {
            let item = self.manifest_entry(i)?;
            return Some(if item.path == inspected.path {
                inspected.clone()
            } else {
                item
            });
        }
        let id = p.report.data.get(i)? as usize;
        let index = p.report.index.as_ref()?;
        let path = index.path(id);
        if path == inspected.path {
            return Some(inspected.clone());
        }
        let mut item = Entry::draft(
            path.parent()?,
            &index.name(id).to_string_lossy(),
            index.record(id).dir(),
        );
        item.path = path;
        Some(item)
    }
}
impl Browser {
    pub(in crate::ui) fn show_result(&mut self, j: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some((k, e)) = &self.tools.inspect else {
            return;
        };
        let k = *k;
        let Some(item) = self.tools.result_entry(j) else {
            return;
        };
        if item.path == e.path {
            return;
        }
        if k == Software {
            self.preview_manifest(j, w, cx);
            return;
        }
        self.tools
            .pages
            .get_mut(&k)
            .unwrap()
            .pick_result(j, false, false);
        self.scroll_tool_to(k, j);
        self.index_action(k, item.path, Info, w, cx)
    }
    /// Resolve only an explicit action or preview. Scrolling a result list
    /// never stats a file. Keep the target path across live result reordering.
    pub fn index_action(
        &mut self,
        k: Kind,
        path: PathBuf,
        cmd: Cmd,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.index_action_format(k, path, cmd, None, w, cx)
    }
    pub fn index_action_format(
        &mut self,
        k: Kind,
        path: PathBuf,
        cmd: Cmd,
        format: Option<&'static str>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.tools.pages.get_mut(&k) else {
            return;
        };
        let r = &mut p.report;
        r.action = Arc::new(());
        let ticket = Arc::downgrade(&r.action);
        if cmd == CopyPath {
            cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
            return;
        }
        let root = if k == Software {
            let Some(parent) = path.parent() else { return };
            parent.to_owned()
        } else {
            r.root.clone()
        };
        let index = r.index.clone();
        let pos = w.mouse_position();
        let handle = w.window_handle();
        let job = cx.background_executor().spawn(async move {
            if let Some(index) = index {
                index.resolve_item(path)
            } else {
                Catalog::resolve(&root, path)
            }
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() == 0
                        || s.dialog.is_some()
                        || !(s.workspace.active_here(w, Item::Tool(k))
                            || cmd == Info
                                && s.tools
                                    .inspect
                                    .as_ref()
                                    .is_some_and(|(origin, _)| *origin == k))
                    {
                        return;
                    }
                    match result {
                        Ok(entry) => s.perform_index_action(k, entry, cmd, format, pos, w, cx),
                        Err(e) => {
                            if let Some(p) = s.tools.pages.get_mut(&k) {
                                p.report.status = if k == Software {
                                    format!("Could not open the installed file. {e}")
                                } else {
                                    format!("{e}. Press F5 to refresh.")
                                };
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach()
    }
    fn perform_index_action(
        &mut self,
        k: Kind,
        entry: Entry,
        cmd: Cmd,
        format: Option<&'static str>,
        pos: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = &entry.path;
        let note = |s: &mut Self, message: String| {
            if let Some(p) = s.tools.pages.get_mut(&k) {
                p.report.status = message;
            }
        };
        match cmd {
            Palette => self.result_context(pos, k, entry, w, cx),
            Copy => {
                self.clipboard = Some((vec![entry.path.clone()], false));
                note(self, format!("Copied {}", entry.name))
            }
            DiskUsage if entry.dir => self.open_tool(Usage, Side::Tab, Some(entry.path), w, cx),
            PackageOwner => self.package_owner(entry.path, w, cx),
            FileUsers => self.file_users(entry.path, w, cx),
            Properties => self.show_properties(vec![entry.path], w, cx),
            Other => self.reveal_path(entry.path, false, w, cx),
            Location if entry.dir => self.reveal_path(entry.path, true, w, cx),
            OpenTab | OpenWindow | OpenPane => {
                let dir = if entry.dir {
                    path.as_path()
                } else {
                    path.parent().unwrap_or(path)
                };
                let side = if cmd != OpenPane {
                    Side::Tab
                } else if self.settings.split_below {
                    Side::Bottom
                } else {
                    Side::Right
                };
                let old = self.active;
                self.layout_file(Item::Tool(k), dir.to_owned(), side, cx);
                if !entry.dir {
                    self.tab_mut().created = Some(entry.path);
                }
                let item = Item::Files(self.active);
                if cmd == OpenWindow {
                    self.active = old;
                    self.workspace.select(Item::Tool(k));
                    self.detach_tile(item, cx);
                } else {
                    self.remember_result(k);
                    self.layout_select(item, w, cx);
                }
            }
            _ if !entry.regular && !entry.dir => note(
                self,
                "Reveal this link or device in its folder first".into(),
            ),
            Info | PinPreview => {
                if self.code.is_some() {
                    self.layout_select(Item::Preview, w, cx);
                    return;
                }
                let same = self
                    .tools
                    .inspect
                    .as_ref()
                    .is_some_and(|(source, e)| *source == k && e.path == entry.path);
                if same && cmd == Info {
                    self.close_preview(w, cx);
                    return;
                }
                self.workspace.follow = None;
                self.peek = None;
                self.inspector_dir = Some(self.tab().path.clone());
                if cmd == PinPreview {
                    self.tools.inspect = None;
                    self.pinned = Some(entry);
                } else {
                    self.pinned = None;
                    self.tools.inspect = Some((k, entry));
                }
                if self.workspace.owner(Item::Preview).is_none() {
                    self.workspace
                        .add(Item::Tool(k), Item::Preview, self.settings.preview_side)
                }
                self.workspace.select(Item::Preview);
                if self.full {
                    return;
                }
                if self.workspace.active_here(w, Item::Tool(k)) {
                    self.tools.focus(k, w, cx);
                } else if self.workspace.active_here(w, Item::Preview) {
                    self.preview_focus.focus(w, cx);
                }
            }
            Open if entry.dir => self.reveal_path(entry.path, true, w, cx),
            Open => self.open_entry(entry, w, cx),
            ConvertFiles if convert::supported(&entry) => {
                self.convert_to(vec![entry.path], format, w, cx)
            }
            DllOptions if runner::overrides::supported(&entry) => {
                self.mod_options(entry.path, w, cx)
            }
            WindowsOptions if runner::windows(&entry) => {
                self.open_tool(Windows, Side::Tab, Some(entry.path), w, cx)
            }
            BootMedia if flash::supported(path) => {
                self.open_tool(Media, Side::Tab, Some(entry.path), w, cx)
            }
            InstallLocal if distribution::local_backend(path).is_some() => {
                self.open_tool(Software, Side::Tab, Some(entry.path), w, cx)
            }
            OpenArchive | ExtractFolderTo if archives::supported(&entry) => self.archive_start(
                if cmd == OpenArchive { Open } else { cmd },
                vec![entry.path],
                w,
                cx,
            ),
            _ => note(
                self,
                "The selected item changed. Press F5 to refresh.".into(),
            ),
        }
    }
}
