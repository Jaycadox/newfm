mod files;
mod updates;
use super::*;
use crate::distribution::{
    self as dist, Action, Inventory, Package, Page as Mode, Section, Source,
};
use std::collections::VecDeque;
struct Review {
    title: String,
    warning: &'static str,
    plan: runner::Plan,
}
type Cached = (Source, Mode, String, Arc<Inventory>);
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
    visible: Vec<usize>,
    cache: VecDeque<Cached>,
    query: String,
    selected: Option<usize>,
    owner: Option<PathBuf>,
    files: Option<files::FileView>,
    details: String,
    checked: bool,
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
    fn explicit(&self) -> bool {
        self.mode == Mode::Discover && self.source.explicit_search()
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
        self.error.clear();
        self.loading = true;
        self.all_sources = false;
        self.checking = None;
        if clear || !self.list.groups.is_empty() {
            self.checked = false;
            self.visible.clear();
            self.list = Default::default();
            self.query.clear()
        }
    }
    fn cache(&mut self) {
        // Cache just the most recent small inventories. Large distribution
        // catalogues can otherwise consume more memory than the file list.
        self.cache
            .retain(|(s, p, q, _)| (*s, *p, q.as_str()) != (self.source, self.mode, &self.query));
        if self.mode != Mode::Updates && self.list.rows.len() <= 30000 && !self.list.rows.is_empty()
        {
            self.cache.push_front((
                self.source,
                self.mode,
                self.query.clone(),
                self.list.clone(),
            ));
            self.cache.truncate(4);
        }
    }
}
impl Browser {
    pub(super) fn software_open(&mut self, local: Option<PathBuf>, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.busy {
            return;
        }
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
                v.mode = Mode::Installed;
                v.section = Section::All;
                match install {
                    Some(Ok((source, name, plan))) => {
                        v.source = source;
                        v.review = Some(Review {
                            title: format!("Install {name}"),
                            warning: " · Only continue if you trust this package",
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
    fn packages_load(&mut self, online: bool, force: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        let source = v.source;
        let mode = v.mode;
        let query = if v.explicit() {
            self.tools.pages[&Software].text.trim().to_owned()
        } else {
            String::new()
        };
        v.begin(!force || query != v.query);
        v.query = query.clone();
        if v.explicit() && query.is_empty() {
            v.loading = false;
            v.query.clear();
            cx.notify();
            return;
        }
        if !force
            && let Some((_, _, _, list)) = v
                .cache
                .iter()
                .find(|(s, m, q, _)| (*s, *m, q.as_str()) == (source, mode, &query))
        {
            v.list = list.clone();
            v.checked = true;
            v.loading = false;
            self.filter_packages(cx);
            return;
        }
        if source.remote(mode) && !online {
            v.loading = false;
            v.query.clear();
            cx.notify();
            return;
        }
        let ticket = Arc::downgrade(&v.read);
        let job = cx.background_executor().spawn(async move {
            let result = dist::load(source, mode, &query, online);
            (result, crate::apps::catalogue(force))
        });
        cx.spawn(async move |view, cx| {
            let (result, applications) = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                v.loading = false;
                v.applications = applications;
                match result {
                    Ok(list) => {
                        v.checked = true;
                        v.list = Arc::new(list);
                        v.visible.clear();
                        v.cache();
                        s.filter_packages(cx)
                    }
                    Err(e) => v.error = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn change_packages(
        &mut self,
        source: Source,
        mode: Mode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.tools.software;
        if mode == Mode::Updates && v.mode == mode && !v.list.groups.is_empty() {
            self.choose_updates(Some(source), w, cx);
            return;
        }
        v.source = source;
        v.mode = mode;
        v.section = Section::All;
        v.status.clear();
        let text = if mode == Mode::Updates {
            String::new()
        } else {
            self.tools.pages[&Software].text.clone()
        };
        self.set_tool_input(Software, text, w, cx);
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
        let list = v.list.clone();
        let restrict = if v.all_sources {
            None
        } else {
            list.group(v.source).map(|g| g.rows.clone())
        };
        let mode = v.mode;
        let section = v.section;
        let applications = v.applications.clone();
        let text = if v.explicit() && v.query == self.tools.pages[&Software].text.trim() {
            String::new()
        } else {
            self.tools.pages[&Software].text.clone()
        };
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
                    if text.trim().is_empty()
                        && let Some(ids) = &restrict
                    {
                        return ids.clone().collect::<Vec<_>>();
                    }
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
                v.visible = indices;
                s.reset_tool_position(Software);
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn select_package(&mut self, index: usize, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.loading {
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
        if v.busy || v.loading {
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
            .map(|v| v.name.as_ref())
            .unwrap_or_else(|| source.name());
        let mut title = format!("{}  ·  {name}", action.label());
        if !multiple {
            title.push_str(&format!("  ·  {}", source.name()))
        }
        let warning = if source == Source::Aur && action != Action::Remove {
            "  ·  Community build scripts run as your user. Review the PKGBUILD."
        } else if source == Source::Ostree {
            "  ·  Deployment may require a restart"
        } else {
            ""
        };
        let ticket = Arc::downgrade(&v.inspect);
        let job = cx
            .background_executor()
            .spawn(async move { dist::action_plan(source, action, pkg.as_ref()) });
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
        v.cache.clear();
        v.mode = Mode::Installed;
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
            "escape" => self.layout_close(Item::Tool(Software), w, cx),
            "f5" if v.owner.is_some() => {
                let path = v.owner.clone().unwrap();
                self.tools.software.cache.clear();
                self.package_owner(path, w, cx)
            }
            "f5" => self.refresh_packages(cx),
            "enter" if v.explicit() && v.query != page.text.trim() => {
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
        let mut top = bar().flex_wrap();
        for &mode in Mode::ALL {
            top = top.child(
                action(
                    ("packages-page", mode as usize),
                    mode.name(),
                    mode == v.mode,
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.change_packages(s.tools.software.source, mode, w, cx)
                })),
            );
        }
        top = top.child(panel_input(&page.input).min_w(dp(132.)));
        if v.explicit() {
            top = top.child(pill("package-search", "Search", cx, |s, _, cx| {
                s.packages_load(true, true, cx)
            }))
        }
        top = top.child(
            glyph(
                "package-refresh",
                "refresh-cw",
                "Refresh package list    F5",
            )
            .on_click(cx.listener(|s, _, w, cx| {
                s.package_key("f5", w, cx);
            })),
        );
        root = root.child(top);
        if !v.sources.is_empty() {
            let mut providers = bar().flex_wrap();
            if !v.list.groups.is_empty() {
                providers = providers.child(
                    action("updates-all", "All sources", v.all_sources)
                        .on_click(cx.listener(|s, _, w, cx| s.choose_updates(None, w, cx))),
                );
            }
            for &source in &v.sources {
                providers = providers.child(
                    action(
                        ("packages-source", source as usize),
                        v.source_label(source),
                        !v.all_sources && source == v.source,
                    )
                    .when(v.list.group(source).is_some_and(|g| g.failed), |d| {
                        d.text_color(rgb(0xf17b6e))
                    })
                    .when_some(
                        v.list.group(source).filter(|g| !g.note.is_empty()),
                        |d, g| {
                            let tip = g.note.clone();
                            d.tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                            })
                        },
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.change_packages(source, s.tools.software.mode, w, cx)
                    })),
                );
            }
            let count = match v.visible.len() {
                1 => "1 package".to_string(),
                n => format!("{n} packages"),
            };
            providers = providers.child(div().flex_1()).child(small(if v.loading {
                "Reading…".to_string()
            } else if v.filtering {
                "Filtering…".to_string()
            } else {
                count
            }));
            root = root.child(providers);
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
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.reveal_path(file.clone(), false, w, cx)
                            })),
                    )
                    .child(
                        glyph("package-owner-close", "x", "Show all installed packages")
                            .on_click(cx.listener(|s, _, _, cx| s.packages_load(false, false, cx))),
                    ),
            );
        }
        if v.mode == Mode::Discover && !v.explicit() {
            let mut filters = bar().flex_wrap();
            for &section in Section::ALL {
                filters = filters.child(
                    action(
                        ("package-type", section as usize),
                        section.name(),
                        v.section == section,
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.tools.software.section = section;
                        s.filter_packages(cx)
                    })),
                );
            }
            root = root.child(filters)
        }
        if v.mode == Mode::Updates {
            root = root.child(self.update_actions(cx));
        }
        if v.explicit() && v.query.is_empty() && !v.loading && v.error.is_empty() {
            root = root.child(empty_note(format!(
                "Type a package or app name and press Enter to search {}.",
                v.source.name()
            )))
        }
        let notice: &str = if !v.error.is_empty() {
            &v.error
        } else if !v.checked
            && !v.loading
            && v.mode == Mode::Discover
            && matches!(v.source, Source::Flatpak | Source::FlatpakUser)
        {
            "Refresh to load apps from your configured Flatpak remotes."
        } else {
            v.update_note()
        };
        if !notice.is_empty() && (!v.all_sources || !v.error.is_empty()) {
            root = root.child(
                bar()
                    .child(
                        div()
                            .flex_1()
                            .text_size(text_dp(12.))
                            .text_color(rgb(palette().soft))
                            .child(notice.to_owned()),
                    )
                    .when(
                        matches!(v.source, Source::Flatpak | Source::FlatpakUser)
                            && v.mode == Mode::Discover,
                        |d| {
                            d.child(pill("flatpak-refresh", "Refresh", cx, |s, _, cx| {
                                s.packages_load(true, true, cx)
                            }))
                        },
                    ),
            );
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
            && v.error.is_empty()
            && v.review.is_none()
            && notice.is_empty()
            && !v.explicit()
        {
            let msg = match v.mode {
                Mode::Installed if page.text.is_empty() => "No installed packages in this source.",
                Mode::Updates if !v.checked && v.source.remote(v.mode) => {
                    "Check online to see available updates."
                }
                Mode::Updates
                    if !v.all_sources
                        && (v.list.rows.is_empty()
                            || v.list.group(v.source).is_some_and(|g| g.rows.is_empty())) =>
                {
                    "No updates reported by this source."
                }
                _ => "No matching packages.",
            };
            list = list.child(empty_note(msg))
        }
        list = list.child(
            self.tool_list(Software, v.visible.len(), cx, move |s, i, _, cx| {
                s.package_row(i, room, cx)
            }),
        );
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
    fn package_row(&self, i: usize, width: f32, cx: &Context<Self>) -> AnyElement {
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
        let display_name = card.map(|c| c.name.as_ref()).unwrap_or(&p.name);
        let summary = if let Some(c) = card {
            let description = if c.summary.is_empty() {
                &p.summary
            } else {
                &c.summary
            };
            if display_name.eq_ignore_ascii_case(&p.name) {
                description.to_string()
            } else if description.is_empty() {
                p.name.to_string()
            } else {
                format!("{}  ·  {description}", p.name)
            }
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
        row()
            .id(("pkg-row", i))
            .w(dp(width))
            .h(dp(29.))
            .overflow_hidden()
            .px_2()
            .gap_2()
            .cursor_pointer()
            .when(selected, |d| d.bg(self.tint()))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))))
            .child(application_icon(
                app.and_then(|a| a.icon.as_ref())
                    .or_else(|| card.and_then(|c| c.icon.as_ref())),
                section.icon(),
                color,
                17.,
            ))
            .child(
                div()
                    .w(dp((width * 0.31).max(115.).min(290.)))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(display_name.to_owned()),
            )
            .when(v.all_sources, |d| {
                d.child(
                    small(v.package_source(idx).name())
                        .truncate()
                        .w(dp(if width < 480. { 72. } else { 126. })),
                )
            })
            .when(width >= 535., |d| {
                d.child(small(summary).flex_1().min_w_0())
            })
            .when(width < 535., |d| d.child(div().flex_1()))
            .when(width >= 820. && v.mode == Mode::Discover, |d| {
                d.child(small(p.repo.to_string()).w(dp(91.)))
            })
            .when(v.mode == Mode::Discover && p.installed, |d| {
                d.child(icon("check", 14., 0x47b999))
            })
            .child(
                small(p.version_label())
                    .w(dp(if width > 670. {
                        200.
                    } else {
                        (width * 0.36).min(155.)
                    }))
                    .text_right(),
            )
            .on_click(cx.listener(move |s, _, _, cx| {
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
        let mut detail = col().min_h_0().overflow_hidden().child(
            bar()
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name.clone()),
                )
                .child(glyph("copy-package", "copy", "Copy package name").on_click(
                    move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(name.clone())),
                ))
                .child(
                    glyph("close-package", "x", "Close details").on_click(cx.listener(
                        |s, _, _, cx| {
                            s.tools.software.reset_detail();
                            cx.notify()
                        },
                    )),
                ),
        );
        let mut actions = bar().flex_wrap().child(small(p.version_label()).flex_1());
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
                .on_click(cx.listener(move |s, _, _, cx| s.package_action(a, cx))),
            )
        }
        detail = detail.child(actions);
        let mut body = col().p_2().gap_1();
        if !p.summary.is_empty() {
            body = body.child(div().flex_shrink_0().child(p.summary.to_string()))
        }
        if let Some(app) = v.applications.lookup(&p.name) {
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
                        glyph("package-desktop", "folder-open", "Show desktop entry").on_click(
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
