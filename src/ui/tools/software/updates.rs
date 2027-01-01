//! Package browsing and update checks use one source-aware inventory.
//! Source switches only filter it. Remote lookup is always explicit.
use super::*;

impl Store {
    pub(super) fn package_source(&self, row: usize) -> Source {
        self.list.provider(row).unwrap_or(self.source)
    }
    pub(super) fn note(&self) -> &str {
        if !self.all_sources
            && let Some(group) = self.list.group(self.source)
        {
            return &group.note;
        }
        &self.list.note
    }
    fn cached(&self) -> Option<Arc<Inventory>> {
        if self.mode == Mode::Updates {
            self.upgrades.clone()
        } else {
            self.catalogue.clone()
        }
    }
    pub(super) fn remote(&self) -> bool {
        self.sources
            .iter()
            .any(|s| s.remote(Mode::Discover) || s.explicit_search())
    }
}
impl Browser {
    pub(super) fn choose_source(
        &mut self,
        source: Option<Source>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.tools.software;
        if v.owner.is_some() {
            return;
        }
        v.all_sources = source.is_none();
        if let Some(m) = source {
            v.source = m
        }
        v.status.clear();
        self.tools.focus(Software, w, cx);
        self.filter_packages(cx)
    }
    pub(super) fn packages_load(&mut self, online: bool, force: bool, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        let mode = if v.mode == Mode::Updates {
            Mode::Updates
        } else {
            Mode::Discover
        };
        let same = v.owner.is_none() && v.mode == mode && !v.list.groups.is_empty();
        let selected = if v.sources.len() == 1 {
            v.sources.first().copied()
        } else {
            (!v.all_sources && same).then_some(v.source)
        };
        v.begin(!same);
        v.mode = mode;
        v.all_sources = selected.is_none();
        if let Some(source) = selected {
            v.source = source
        }
        if !force && let Some(cache) = v.cached() {
            v.list = cache;
            v.loading = false;
            self.filter_packages(cx);
            return;
        }
        let sources = v.sources.clone();
        let total = sources.len();
        if total == 0 {
            v.loading = false;
            v.error = "No supported package manager found".into();
            cx.notify();
            return;
        }
        let ticket = Arc::downgrade(&v.read);
        let cache = if online && mode == Mode::Discover {
            v.catalogue.clone()
        } else {
            None
        };
        let search = self.tools.pages[&Software].text.trim().to_owned();
        let updates = mode == Mode::Updates;
        v.checking = Some(0);
        let (pending, queue) = async_channel::bounded(total);
        let (tx, rx) = async_channel::bounded(3);
        for (order, source) in sources.into_iter().enumerate() {
            let _ = pending.try_send((order, source));
        }
        drop(pending);
        for _ in 0..total.min(3) {
            let queue = queue.clone();
            let tx = tx.clone();
            let cache = cache.clone();
            let active = ticket.clone();
            let query = search.clone();
            cx.background_executor()
                .spawn(async move {
                    while let Ok((order, source)) = queue.try_recv() {
                        if active.strong_count() == 0 {
                            break;
                        }
                        let result = if !updates {
                            Inventory::browse(source, &query, online, cache.as_deref())
                        } else if !online && source.remote(Mode::Updates) {
                            Ok(Inventory {
                                note: "Check online for updates".into(),
                                ..Default::default()
                            })
                        } else {
                            dist::load(source, Mode::Updates, "", online)
                        };
                        if tx.send((order, source, result)).await.is_err() {
                            break;
                        }
                    }
                })
                .detach();
        }
        drop(tx);
        cx.spawn(async move |view, cx| {
            let mut results = Vec::with_capacity(total);
            while let Ok(item) = rx.recv().await {
                if ticket.strong_count() == 0 {
                    return;
                }
                results.push(item);
                if view
                    .update(cx, |s, cx| {
                        s.tools.software.checking = Some(results.len());
                        cx.notify()
                    })
                    .is_err()
                {
                    return;
                }
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let (list, apps, base) = cx
                .background_executor()
                .spawn(async move {
                    results.sort_unstable_by_key(|(order, _, _)| *order);
                    let list = Inventory::collect(
                        results.into_iter().map(|(_, s, r)| (s, r)).collect(),
                        updates,
                    );
                    let apps = crate::apps::catalogue(force && !online);
                    let list = Arc::new(list);
                    let base = (!updates && !online && !list.rows.is_empty()).then(|| {
                        Prepared::new(
                            list.groups.iter().map(|g| g.source).collect(),
                            apps.clone(),
                            list.clone(),
                        )
                    });
                    (list, apps, base)
                })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                v.applications = apps;
                v.loading = false;
                v.checking = None;
                if updates {
                    v.upgrades = Some(list.clone())
                } else {
                    if !online {
                        v.base = base
                    }
                    v.catalogue = Some(list.clone());
                    v.query = if online { search } else { String::new() };
                }
                v.pending = Some(list);
                s.filter_packages(cx);
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn package_sources(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.software;
        let mut tabs = bar().py_0().min_h(dp(32.)).items_end().flex_wrap();
        if v.sources.len() > 1 {
            tabs = tabs.child(
                view_tab("pkg-everywhere", "All sources", "", v.all_sources)
                    .on_activate(cx.listener(|s, _, w, cx| s.choose_source(None, w, cx))),
            );
            for &source in &v.sources {
                let group = v.list.group(source);
                let error = group.is_some_and(|g| g.failed);
                tabs = tabs.child(
                    view_tab(
                        ("pkg-source", source as usize),
                        source.name(),
                        "",
                        !v.all_sources && v.source == source,
                    )
                    .when(error, |d| d.child(icon("alert", 13., 0xdf9a55)))
                    .when_some(group, |d, g| {
                        let note = if g.note.is_empty() {
                            format!("{} packages", g.rows.len())
                        } else {
                            g.note.clone()
                        };
                        d.tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(note.clone()).build(w, cx)
                        })
                    })
                    .on_activate(
                        cx.listener(move |s, _, w, cx| s.choose_source(Some(source), w, cx)),
                    ),
                );
            }
        }
        tabs = tabs.child(div().flex_1());
        if v.mode == Mode::Updates && !v.all_sources && !v.sources.is_empty() {
            if v.source.offers_refresh() {
                tabs = tabs.child(pill(
                    "package-sync",
                    Action::Refresh.label(),
                    cx,
                    |s, _, cx| s.package_action(Action::Refresh, cx),
                ));
            }
            tabs = tabs.child(
                action(
                    "package-upgrade",
                    format!("Update all · {}", v.source.name()),
                    true,
                )
                .on_activate(cx.listener(|s, _, _, cx| s.package_action(Action::All, cx))),
            );
        }
        if width > 370. {
            let count = v.visible.len();
            tabs = tabs.child(row().h(dp(29.)).px_1().child(small(
                if let Some(done) = v.checking {
                    format!("{done}/{} sources", v.sources.len())
                } else {
                    format!(
                        "{} {}",
                        count,
                        if count == 1 { "package" } else { "packages" }
                    )
                },
            )));
        }
        tabs
    }
}
