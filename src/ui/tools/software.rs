mod cached;
mod files;
pub(super) use cached::Prepared;
mod updates;
use super::*;
use crate::distribution::{
    self as dist, Action, Inventory, Package, Page as Mode, Section, Source,
};
struct Review {
    title: String,
    warning: &'static str,
    plan: runner::Plan,
}
#[derive(Default)]
pub(super) struct Store {
    applications: Arc<crate::apps::Database>,
    sources: Vec<Source>,
    all_sources: bool,
    checking: Option<usize>,
    source: Source,
    mode: Mode,
    section: Section,
    list: Arc<Inventory>,
    // Publish the new inventory and its filtered indices in the same frame.
    pending: Option<Arc<Inventory>>,
    visible: Arc<Vec<usize>>,
    catalogue: Option<Arc<Inventory>>,
    base: Option<Prepared>,
    upgrades: Option<Arc<Inventory>>,
    categories: bool,
    query: String,
    selected: Option<usize>,
    owner: Option<PathBuf>,
    files: Option<files::FileView>,
    details: String,
    loading: bool,
    filtering: bool,
    busy: bool,
    status: String,
    error: String,
    review: Option<Review>,
    read: Arc<()>,
    filter: Arc<()>,
    inspect: Arc<()>,
}
impl Store {
    fn package_name<'a>(&'a self, i: usize, p: &'a Package) -> &'a str {
        let card = self.list.cards.get(&i).map(|c| c.name.as_ref());
        if matches!(
            self.package_source(i),
            Source::Flatpak | Source::FlatpakUser
        ) && let Some(app) = self.applications.lookup(&p.name)
            && !app.name.is_empty()
            && app.name.as_ref() != p.name.as_ref()
        {
            return &app.name;
        }
        card.unwrap_or(&p.name)
    }
    fn reset_detail(&mut self) {
        self.inspect = Arc::new(());
        self.details.clear();
        self.selected = None;
        self.review = None;
    }
    fn begin(&mut self, clear: bool) {
        self.reset_detail();
        self.owner = None;
        self.files = None;
        self.read = Arc::new(());
        self.filter = Arc::new(());
        self.filtering = false;
        self.pending = None;
        self.error.clear();
        self.loading = true;
        self.all_sources = false;
        self.checking = None;
        if clear {
            self.visible = Arc::default();
            self.list = Default::default();
        }
    }
    fn invalidate(&mut self) {
        self.base = None;
        self.catalogue = None;
        self.upgrades = None;
        self.query.clear()
    }
}
impl Browser {
    pub(super) fn software_open(&mut self, local: Option<PathBuf>, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.busy {
            return;
        }
        if local.is_none() && self.open_prepared_packages(cx) {
            return;
        }
        self.read_package_sources(local, cx);
    }
    fn read_package_sources(&mut self, local: Option<PathBuf>, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        v.begin(true);
        let ticket = Arc::downgrade(&v.read);
        let job = cx.background_executor().spawn(async move {
            let sources = Source::detect();
            let install = local.map(|path| {
                dist::local_plan(&path).map(|(source, plan)| (source, label(&path), plan))
            });
            (sources, install, crate::apps::catalogue(false))
        });
        cx.spawn(async move |view, cx| {
            let (sources, install, applications) = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                v.sources = sources;
                v.applications = applications;
                v.loading = false;
                v.mode = Mode::Discover;
                v.section = Section::All;
                match install {
                    Some(Ok((source, name, plan))) => {
                        v.source = source;
                        v.review = Some(Review {
                            title: format!("Install {name}"),
                            warning: ". Only install packages you trust.",
                            plan,
                        });
                    }
                    Some(Err(e)) => v.error = format!("{e:#}"),
                    None => {
                        if let Some(source) = v.sources.first() {
                            v.source = *source;
                            s.packages_load(false, false, cx)
                        } else {
                            v.error = "No supported package manager found".into()
                        }
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn change_packages(&mut self, mode: Mode, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.mode == mode && v.owner.is_none() {
            return;
        }
        v.mode = mode;
        v.section = Section::All;
        v.categories = false;
        v.status.clear();
        v.all_sources = true;
        v.list = Arc::default();
        v.visible = Arc::default();
        self.set_tool_input(Software, String::new(), w, cx);
        self.tools.focus(Software, w, cx);
        self.packages_load(false, false, cx)
    }
    pub(super) fn filter_packages(&mut self, cx: &mut Context<Self>) {
        if self.tools.software.files.is_some() {
            self.filter_manifest(cx);
            return;
        }
        let v = &mut self.tools.software;
        v.reset_detail();
        v.filter = Arc::new(());
        let ticket = Arc::downgrade(&v.filter);
        let list = v.pending.as_ref().unwrap_or(&v.list).clone();
        let restrict = if v.all_sources {
            None
        } else {
            list.group(v.source).map(|g| g.rows.clone())
        };
        let mode = v.mode;
        let section = v.section;
        let applications = v.applications.clone();
        let text = self.tools.pages[&Software].text.clone();
        if let Some(base) = &v.base
            && Arc::ptr_eq(&list, &base.list)
            && mode == Mode::Discover
            && section == Section::All
            && text.is_empty()
            && (v.all_sources || v.sources.len() == 1)
        {
            v.visible = base.order.clone();
            v.list = list;
            v.pending = None;
            v.filtering = false;
            self.reset_tool_position(Software);
            cx.notify();
            return;
        }
        v.filtering = true;
        cx.spawn(async move |view, cx| {
            if !text.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let indices = cx
                .background_executor()
                .spawn(async move {
                    let mut indices = dist::filter_apps(
                        &list,
                        section,
                        &text,
                        mode == Mode::Discover,
                        &applications,
                    );
                    if let Some(ids) = restrict {
                        indices.retain(|n| ids.contains(n));
                    }
                    indices
                })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                v.filtering = false;
                if let Some(list) = v.pending.take() {
                    v.list = list;
                }
                v.visible = Arc::new(indices);
                s.reset_tool_position(Software);
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn select_package(&mut self, index: usize, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.loading || v.filtering {
            return;
        }
        let Some(&row) = v.visible.get(index) else {
            return;
        };
        let Some(pkg) = v.list.rows.get(row).cloned() else {
            return;
        };
        v.reset_detail();
        v.selected = Some(row);
        v.status.clear();
        self.tools.pages[&Software]
            .body
            .set_offset(Default::default());
        self.tools.pages.get_mut(&Software).unwrap().selected = index;
        let source = v.package_source(row);
        if v.all_sources {
            v.source = source;
        }
        let ticket = Arc::downgrade(&v.inspect);
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let text = cx
                .background_executor()
                .spawn(async move {
                    dist::details(source, &pkg)
                        .unwrap_or_else(|e| format!("{}\n\n{e:#}", pkg.information()))
                })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                s.tools.software.details = text;
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn package_action(&mut self, action: Action, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.busy || v.loading || v.filtering {
            return;
        }
        let multiple = matches!(action, Action::Refresh | Action::All);
        if multiple && v.all_sources {
            return;
        }
        let source = if multiple {
            v.source
        } else {
            let Some(i) = v.selected else { return };
            v.package_source(i)
        };
        let pkg = if multiple {
            None
        } else {
            v.selected.and_then(|i| v.list.rows.get(i).cloned())
        };
        let name = pkg
            .as_ref()
            .zip(v.selected)
            .map(|(p, i)| v.package_name(i, p))
            .unwrap_or_else(|| source.name());
        let mut title = format!("{} {name}", action.label());
        if !multiple {
            title.push_str(&format!(" ({})", source.name()))
        }
        let warning = if source == Source::Aur && action != Action::Remove {
            ". Review the PKGBUILD before running community scripts."
        } else if source == Source::Ostree {
            ". A restart may be required."
        } else {
            ""
        };
        let ticket = Arc::downgrade(&v.inspect);
        let job = cx
            .background_executor()
            .spawn(async move { dist::review_plan(source, action, pkg.as_ref()) });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                match result {
                    Ok(plan) => {
                        v.review = Some(Review {
                            title,
                            warning,
                            plan,
                        })
                    }
                    Err(e) => v.status = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub(super) fn package_finished(&mut self, status: String, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        v.busy = false;
        v.status = status;
        v.invalidate();
        v.mode = Mode::Discover;
        v.section = Section::All;
        self.packages_load(false, true, cx)
    }
    pub(super) fn software_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.software;
        if v.review.take().is_some() {
            if v.selected.is_none() && v.list.rows.is_empty() && v.list.groups.is_empty() {
                self.packages_load(false, false, cx)
            }
        } else if v.selected.is_some() {
            v.reset_detail()
        } else if v.owner.is_some() {
            self.packages_load(false, false, cx)
        } else {
            return false;
        }
        cx.notify();
        true
    }
    pub(super) fn package_online(&mut self, cx: &mut Context<Self>) {
        let v = &self.tools.software;
        if v.files.is_none()
            && v.owner.is_none()
            && v.review.is_none()
            && !v.loading
            && (v.mode == Mode::Updates || v.remote())
        {
            self.packages_load(true, true, cx)
        }
    }
    pub(super) fn package_key(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let v = &self.tools.software;
        if v.files.is_some() {
            return self.manifest_key(key, w, cx);
        }
        let page = &self.tools.pages[&Software];
        let len = v.visible.len();
        match key {
            "escape" => self.tool_back(Software, w, cx),
            "f5" if v.owner.is_some() => {
                let path = v.owner.clone().unwrap();
                self.tools.software.invalidate();
                self.package_owner(path, w, cx)
            }
            "f5" => self.packages_load(v.mode == Mode::Updates, true, cx),
            "enter"
                if v.mode == Mode::Discover
                    && v.remote()
                    && !v.filtering
                    && len == 0
                    && !v.loading
                    && page.text.trim().len() >= 2
                    && v.query != page.text.trim() =>
            {
                self.packages_load(true, true, cx)
            }
            "up" | "down" | "pageup" | "pagedown" | "enter" if len > 0 => {
                let pos = page.selected;
                let i = match key {
                    "up" => pos.saturating_sub(1),
                    "down" if v.selected.is_some() => pos + 1,
                    "pageup" => pos.saturating_sub(15),
                    "pagedown" => pos + 15,
                    _ => pos,
                }
                .min(len - 1);
                self.select_package(i, cx);
                self.scroll_tool_to(Software, i)
            }
            _ => return false,
        }
        true
    }
}

impl Browser {
    pub(super) fn software_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.software;
        if let Some(files) = v.files.as_ref() {
            return self.manifest_panel(files, width, cx);
        }
        let page = &self.tools.pages[&Software];
        let mut root = col();
        let updates = v.mode == Mode::Updates;
        let mut top = bar().py_0().min_h(dp(36.)).flex_wrap();
        for (mode, title) in [(Mode::Discover, "Packages"), (Mode::Updates, "Updates")] {
            top = top.child(
                view_tab(
                    ("packages-page", mode as usize),
                    title,
                    "",
                    updates == (mode == Mode::Updates),
                )
                .mt(dp(6.))
                .on_activate(cx.listener(move |s, _, w, cx| s.change_packages(mode, w, cx))),
            );
        }
        top = top.child(panel_input(&page.input).min_w(dp(126.)));
        if v.owner.is_none() {
            if !updates {
                top = top.child(
                    action(
                        "pkg-categories",
                        if v.section == Section::All {
                            "Categories"
                        } else {
                            v.section.name()
                        },
                        v.categories || v.section != Section::All,
                    )
                    .child(icon(
                        if v.categories {
                            "chevron-up"
                        } else {
                            "chevron-down"
                        },
                        14.,
                        palette().soft,
                    ))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        s.tools.software.categories = !s.tools.software.categories;
                        cx.notify()
                    })),
                );
            }
            if updates || v.remote() {
                let help = if updates {
                    "Check all configured package sources for updates"
                } else {
                    "Include remote sources for this search    Ctrl+Enter"
                };
                top = top.child(
                    action(
                        "package-online",
                        if updates {
                            "Check all sources"
                        } else {
                            "Search online"
                        },
                        false,
                    )
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(help).build(w, cx))
                    .on_activate(cx.listener(|s, _, _, cx| s.package_online(cx))),
                );
            }
        }
        top = top.child(
            glyph(
                "package-refresh",
                "refresh-cw",
                "Refresh package list    F5",
            )
            .on_activate(cx.listener(|s, _, w, cx| {
                s.package_key("f5", w, cx);
            })),
        );
        root = root.child(top);
        if v.owner.is_none() && !v.sources.is_empty() && (updates || v.sources.len() > 1) {
            root = root.child(self.package_sources(width, cx))
        }
        if let Some(path) = v.owner.as_ref() {
            let file = path.clone();
            root = root.child(
                bar()
                    .child(small("Package owners"))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_ellipsis_start()
                            .child(path.display().to_string()),
                    )
                    .child(
                        glyph("package-owner-show", "folder-open", "Reveal original file")
                            .on_activate(cx.listener(move |s, _, w, cx| {
                                s.reveal_path(file.clone(), false, w, cx)
                            })),
                    )
                    .child(
                        glyph("package-owner-close", "x", "Show all packages").on_activate(
                            cx.listener(|s, _, _, cx| s.packages_load(false, false, cx)),
                        ),
                    ),
            );
        }
        if v.mode == Mode::Discover && v.categories {
            let mut filters = bar().flex_wrap();
            for &section in Section::ALL {
                filters = filters.child(
                    action(
                        ("package-type", section as usize),
                        section.name(),
                        v.section == section,
                    )
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        s.tools.software.section = section;
                        s.filter_packages(cx)
                    })),
                );
            }
            root = root.child(filters)
        }
        let notice = if !v.error.is_empty() {
            v.error.as_str()
        } else if v.owner.is_none() {
            v.note()
        } else {
            ""
        };
        if !notice.is_empty() && (!v.all_sources || v.visible.is_empty()) {
            root = root.child(empty_note(notice.to_owned()));
        }
        if !v.status.is_empty() {
            root = root.child(empty_note(v.status.clone()))
        }
        root = root.children(self.job_link(Software, cx));
        if let Some(review) = &v.review {
            root = root.child(command_review(
                format!("{}{}", review.title, review.warning),
                |s, cx| {
                    s.software_escape(cx);
                },
                |s, _, cx| {
                    let v = &mut s.tools.software;
                    if let Some(review) = v.review.take() {
                        v.busy = true;
                        v.status.clear();
                        s.run_reviewed(Software, review.title, review.plan, cx)
                    }
                },
                cx,
            ))
        }
        let selected = v.selected.and_then(|i| v.list.rows.get(i));
        let side = if width >= 735. && selected.is_some() {
            (width * 0.43).clamp(350., 595.)
        } else {
            0.
        };
        let room = width - side;
        let mut list = col().flex_1().min_h_0().min_w_0();
        if v.visible.is_empty()
            && !v.filtering
            && !v.loading
            && notice.is_empty()
            && v.review.is_none()
        {
            list = list.child(empty_note(if updates {
                "No matching updates"
            } else {
                "No matching packages"
            }));
        }
        list = list.child(self.tool_list(
            Software,
            v.visible.len(),
            cx,
            move |s, i, window, cx| s.package_row(i, room, window, cx),
        ));
        if let Some(p) = selected {
            let detail = self.package_detail(p, cx);
            if side > 0. {
                root.child(
                    row().flex_1().items_stretch().min_h_0().child(list).child(
                        detail
                            .w(dp(side))
                            .border_l_1()
                            .border_color(rgb(palette().line)),
                    ),
                )
            } else {
                root.child(list).child(
                    detail
                        .h(relative(0.52))
                        .border_t_1()
                        .border_color(rgb(palette().line)),
                )
            }
        } else {
            root.child(list)
        }
    }
    fn package_row(&self, i: usize, width: f32, window: &Window, cx: &Context<Self>) -> AnyElement {
        let v = &self.tools.software;
        let Some(&idx) = v.visible.get(i) else {
            return div().into_any_element();
        };
        let Some(p) = v.list.rows.get(idx) else {
            return div().into_any_element();
        };
        let selected = Some(idx) == v.selected;
        let app = v.applications.lookup(&p.name);
        let card = v.list.cards.get(&idx).map(AsRef::as_ref);
        let section = dist::app_category(&p.name.to_ascii_lowercase(), app, card);
        let display_name = v.package_name(idx, p);
        let flatpak = matches!(v.package_source(idx), Source::Flatpak | Source::FlatpakUser);
        let summary = if flatpak {
            card.map(|c| c.summary.to_string()).unwrap_or_default()
        } else if let Some(c) = card {
            let description = if c.summary.is_empty() {
                &p.summary
            } else {
                &c.summary
            };
            description.to_string()
        } else {
            p.summary.to_string()
        };
        let color = match section {
            Section::Media => 0xda8fa8,
            Section::Office => 0x6aafed,
            Section::Utilities => 0xe2a251,
            Section::Games => 0x9595ed,
            Section::Development => 0x49be9a,
            Section::Internet => 0x54c2d0,
            Section::Graphics => 0xc888f8,
            _ => palette().soft,
        };
        let list = Arc::downgrade(&v.list);
        let source = v.package_source(idx);
        let pinned = p.installed && v.mode != Mode::Updates;
        let first = i > 0
            && v.visible.get(i - 1).is_some_and(|&prior| {
                v.package_source(prior) != source || v.list.rows[prior].installed != p.installed
            });
        row()
            .id(("pkg-row", i))
            .w(dp(width))
            .h(dp(29.))
            .overflow_hidden()
            .px_2()
            .gap_2()
            .cursor_pointer()
            .map(|d| priority_row(d, pinned, selected))
            .when(first, |d| {
                d.relative().child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(1.))
                        .bg(rgb(palette().line)),
                )
            })
            .child(application_icon(
                app.and_then(|a| a.icon.as_ref())
                    .or_else(|| card.and_then(|c| c.icon.as_ref())),
                section.icon(),
                color,
                17.,
            ))
            .child(
                row()
                    .w(dp((width * 0.31).clamp(92., 290.)))
                    .child(self.priority_name(display_name.to_owned(), pinned, window)),
            )
            .when(v.all_sources, |d| {
                d.child(
                    row()
                        .gap_1()
                        .w(dp(if width < 465. { 104. } else { 134. }))
                        .child(
                            div()
                                .w(dp(3.))
                                .h(dp(12.))
                                .rounded_full()
                                .bg(rgb(source_tone(source))),
                        )
                        .child(small(source.name()).truncate()),
                )
            })
            .when(width >= 535., |d| {
                d.child(small(summary).flex_1().min_w_0())
            })
            .when(width < 535., |d| d.child(div().flex_1()))
            .when(width >= 820. && v.mode == Mode::Discover, |d| {
                d.child(
                    small(if p.branch.is_empty() {
                        p.repo.to_string()
                    } else {
                        format!("{}/{}", p.repo, p.branch)
                    })
                    .w(dp(112.)),
                )
            })
            .when(width >= 375., |d| {
                d.child(
                    small(p.version_label())
                        .w(dp(if width > 670. {
                            200.
                        } else {
                            (width * 0.36).min(155.)
                        }))
                        .text_right(),
                )
            })
            .on_activate(cx.listener(move |s, _, _, cx| {
                let v = &s.tools.software;
                if list.ptr_eq(&Arc::downgrade(&v.list))
                    && let Some(pos) = v.visible.iter().position(|&id| id == idx)
                {
                    s.select_package(pos, cx)
                }
            }))
            .into_any_element()
    }
    fn package_detail(&self, p: &Package, cx: &Context<Self>) -> Div {
        let v = &self.tools.software;
        let name = p.name.to_string();
        let title = v
            .selected
            .map(|i| v.package_name(i, p))
            .unwrap_or(&p.name)
            .to_string();
        let mut detail = col().min_h_0().overflow_hidden().child(
            bar()
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    glyph("copy-package", "copy", "Copy package name").on_activate(
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
                        },
                    ),
                )
                .child(
                    glyph("close-package", "x", "Close details").on_activate(cx.listener(
                        |s, _, _, cx| {
                            s.tools.software.reset_detail();
                            cx.notify()
                        },
                    )),
                ),
        );
        let version = match (p.version_label(), p.branch.as_ref()) {
            (v, "" | "stable") => v,
            (v, b) if v.is_empty() => b.to_string(),
            (v, b) => format!("{v} ({b})"),
        };
        let mut actions = bar().flex_wrap().child(small(version).flex_1());
        let source = v.selected.map_or(v.source, |i| v.package_source(i));
        if v.all_sources {
            actions = actions.child(small(source.name()));
        }
        if p.installed && source.has_manifest() {
            actions = actions.child(pill("package-files", "Files", cx, |s, w, cx| {
                s.open_manifest(w, cx)
            }));
        } else if p.installed
            && matches!(source, Source::Flatpak | Source::FlatpakUser | Source::Snap)
        {
            actions = actions.child(pill("package-location", "Folder", cx, |s, w, cx| {
                s.package_folder(w, cx)
            }));
        }
        for a in p.actions(source, v.mode) {
            actions = actions.child(
                action(
                    ("package-action", a as usize),
                    a.label(),
                    matches!(a, Action::Install | Action::Upgrade),
                )
                .when(a == Action::Remove, |d| d.text_color(rgb(0xf17b6e)))
                .on_activate(cx.listener(move |s, _, _, cx| s.package_action(a, cx))),
            )
        }
        detail = detail.child(actions);
        let mut body = col().p_2().gap_1();
        let flatpak = matches!(source, Source::Flatpak | Source::FlatpakUser);
        if !flatpak && !p.summary.is_empty() {
            body = body.child(div().flex_shrink_0().child(p.summary.to_string()))
        }
        if flatpak {
            if let Some(card) = v.selected.and_then(|i| v.list.cards.get(&i))
                && !card.summary.is_empty()
            {
                body = body.child(div().flex_shrink_0().child(card.summary.to_string()));
            }
        } else if let Some(app) = v.applications.lookup(&p.name) {
            let file = app.desktop.clone();
            body = body.child(
                row()
                    .gap_2()
                    .flex_shrink_0()
                    .child(application_icon(
                        app.icon.as_ref(),
                        "application",
                        self.accent(),
                        25.,
                    ))
                    .child(div().flex_1().truncate().child(app.name.to_string()))
                    .child(
                        glyph("package-desktop", "folder-open", "Show desktop entry").on_activate(
                            cx.listener(move |s, _, w, cx| {
                                s.reveal_path(file.clone(), false, w, cx)
                            }),
                        ),
                    ),
            );
            if !app.comment.is_empty() && app.comment != p.summary {
                body = body.child(small(app.comment.to_string()))
            }
        } else if let Some(c) = v.selected.and_then(|i| v.list.cards.get(&i)) {
            body = body.child(
                row()
                    .gap_2()
                    .flex_shrink_0()
                    .child(application_icon(
                        c.icon.as_ref(),
                        c.section.icon(),
                        self.accent(),
                        25.,
                    ))
                    .child(div().flex_1().truncate().child(c.name.to_string()))
                    .child(small(c.section.name())),
            );
            if !c.summary.is_empty() && c.summary != p.summary {
                body = body.child(div().flex_shrink_0().child(c.summary.to_string()))
            }
        }
        let mut labels = HashSet::new();
        for (j, line) in v.details.lines().enumerate() {
            let text = line.trim();
            if flatpak
                && text.split_once(':').is_none_or(|(k, value)| {
                    value.trim().is_empty()
                        || matches!(
                            k,
                            "ID" | "Ref"
                                | "Application"
                                | "Subject"
                                | "Parent"
                                | "Commit"
                                | "Installation"
                                | "Version"
                        )
                })
            {
                continue;
            }
            if text.is_empty() || text == &*p.name || text == &*p.version || text == &*p.summary {
                continue;
            }
            if let Some((key, value)) = text.split_once(':')
                && key.len() < 30
                && !key.contains('/')
                && !value.trim().is_empty()
                && labels.insert(key)
            {
                body = body.child(copyable(
                    ("pkg-field", j),
                    key.trim().into(),
                    value.trim().into(),
                    cx,
                ))
            } else {
                body = body.child(
                    div()
                        .flex_shrink_0()
                        .text_size(text_dp(12.))
                        .text_color(rgb(palette().soft))
                        .child(text.to_string()),
                )
            }
        }
        if !v.details.is_empty() {
            let copy = v.details.clone();
            body = body.child(pill("copy-details", "Copy details", cx, move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
            }))
        }
        detail.child(self.tool_scroll(Software, body, cx))
    }
}

fn source_tone(source: Source) -> u32 {
    use Source::*;
    match source {
        Flatpak => 0x74b6ea,
        FlatpakUser => 0x50bea6,
        Aur => 0xdd9864,
        Snap => 0xa491e5,
        Brew | Portage | Nix | Guix => 0xce86aa,
        _ => palette().soft,
    }
}

pub(super) struct Bookmark {
    source: Source,
    all: bool,
    mode: Mode,
    section: Section,
    list: Arc<Inventory>,
    visible: Arc<Vec<usize>>,
    selected: Option<usize>,
    owner: Option<PathBuf>,
    details: String,
    reload: bool,
}
impl Store {
    pub(super) fn busy(&self) -> bool {
        self.busy
    }
    pub(super) fn at_owner(&self, manifest: bool, text: &str) -> bool {
        self.review.is_none()
            && self.owner.is_some()
            && text.is_empty()
            && self
                .files
                .as_ref()
                .is_none_or(|f| manifest && f.folder == "/")
    }
    pub(super) fn bookmark(&mut self) -> Bookmark {
        Bookmark {
            source: self.source,
            all: self.all_sources,
            mode: self.mode,
            section: self.section,
            list: self.list.clone(),
            visible: std::mem::take(&mut self.visible),
            selected: self.selected,
            owner: self.owner.clone(),
            details: std::mem::take(&mut self.details),
            reload: self.loading || self.filtering,
        }
    }
}
impl Browser {
    pub(super) fn restore_packages(
        &mut self,
        saved: Bookmark,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_manifest(w, cx);
        self.set_tool_input(Software, text, w, cx);
        let v = &mut self.tools.software;
        v.begin(false);
        v.loading = false;
        v.source = saved.source;
        v.all_sources = saved.all;
        v.mode = saved.mode;
        v.section = saved.section;
        v.list = saved.list;
        v.visible = saved.visible;
        v.selected = saved.selected;
        v.owner = saved.owner;
        v.details = saved.details;
        if saved.reload {
            self.packages_load(false, false, cx)
        }
    }
}

impl Store {
    pub(super) fn saved_section(&self) -> Section {
        self.section
    }
}
impl Browser {
    pub(super) fn resume_packages(
        &mut self,
        section: Section,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tools.software.section = section;
        self.set_tool_input(Software, text, w, cx);
        self.filter_packages(cx);
    }
}
