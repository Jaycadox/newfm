use super::*;

impl Store {
    pub(super) fn package_source(&self, row: usize) -> Source {
        self.list.provider(row).unwrap_or(self.source)
    }
    pub(super) fn update_note(&self) -> &str {
        if !self.all_sources
            && let Some(group) = self.list.group(self.source)
        {
            return &group.note;
        }
        &self.list.note
    }
    pub(super) fn source_label(&self, source: Source) -> String {
        match self.list.group(source) {
            Some(g) if g.failed => format!("{}  !", source.name()),
            Some(g) if g.rows.is_empty() && !g.note.is_empty() => format!("{}  ·", source.name()),
            Some(g) => format!("{}  {}", source.name(), g.rows.len()),
            None => source.name().into(),
        }
    }
}

impl Browser {
    pub(super) fn refresh_packages(&mut self, cx: &mut Context<Self>) {
        if self.tools.software.all_sources {
            self.check_sources(cx)
        } else {
            self.packages_load(true, true, cx)
        }
    }
    pub(super) fn choose_updates(
        &mut self,
        source: Option<Source>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.tools.software;
        if v.mode != Mode::Updates || v.list.groups.is_empty() || v.loading {
            return;
        }
        v.all_sources = source.is_none();
        if let Some(source) = source {
            v.source = source;
        }
        v.status.clear();
        self.tools.focus(Software, w, cx);
        self.filter_packages(cx);
    }
    fn check_sources(&mut self, cx: &mut Context<Self>) {
        let v = &mut self.tools.software;
        if v.mode != Mode::Updates || v.busy || v.checking.is_some() || v.sources.is_empty() {
            return;
        }
        v.begin(true);
        v.all_sources = true;
        v.checking = Some(0);
        v.status.clear();
        let sources = v.sources.clone();
        let ticket = Arc::downgrade(&v.read);
        let total = sources.len();
        let (pending, queue) = async_channel::bounded(total);
        let (tx, rx) = async_channel::bounded(2);
        for (order, source) in sources.into_iter().enumerate() {
            let _ = pending.try_send((order, source));
        }
        drop(pending);
        // A package manager may itself spawn other helpers. Limit the number
        // of simultaneous requests regardless of how many are installed.
        for _ in 0..total.min(2) {
            let queue = queue.clone();
            let tx = tx.clone();
            let active = ticket.clone();
            cx.background_executor()
                .spawn(async move {
                    while let Ok((order, source)) = queue.try_recv() {
                        if active.strong_count() == 0 {
                            break;
                        }
                        let result = dist::load(source, Mode::Updates, "", true);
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
            let list = cx
                .background_executor()
                .spawn(async move {
                    results.sort_unstable_by_key(|(order, _, _)| *order);
                    Inventory::updates(
                        results
                            .into_iter()
                            .map(|(_, source, result)| (source, result))
                            .collect(),
                    )
                })
                .await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let v = &mut s.tools.software;
                v.loading = false;
                v.checking = None;
                v.checked = true;
                if list.groups.len() != total {
                    v.error = "Some checks could not finish. Press F5 to try again.".into()
                }
                v.list = Arc::new(list);
                s.filter_packages(cx);
            });
        })
        .detach();
        cx.notify()
    }

    pub(super) fn update_actions(&self, cx: &Context<Self>) -> Div {
        let v = &self.tools.software;
        let mut actions = bar().flex_wrap();
        if let Some(n) = v.checking {
            return actions
                .child(small(format!(
                    "Checking {n} of {} sources…",
                    v.sources.len()
                )))
                .child(div().w(dp(128.)).child(meter(
                    n as f32 / v.sources.len().max(1) as f32,
                    self.accent(),
                    5.,
                )));
        }
        if v.sources.len() > 1 {
            let help = "Query all sources. Some use local metadata. Others contact configured repositories.";
            actions = actions.child(
                action("check-sources", "Check all sources", false)
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(help).build(w, cx))
                    .on_click(cx.listener(|s, _, _, cx| s.check_sources(cx))),
            );
        }
        if v.all_sources || v.sources.is_empty() {
            return actions.child(
                small(v.list.note.clone())
                    .ml_1()
                    .truncate()
                    .flex_1()
                    .min_w_0(),
            );
        }
        let remote = v.source.remote(v.mode) || matches!(v.source, Source::Pacman | Source::Dnf);
        actions = actions.child(pill(
            "query-upgrades",
            if remote {
                "Check online"
            } else {
                "Check updates"
            },
            cx,
            |s, _, cx| s.packages_load(true, true, cx),
        ));
        if v.source.offers_refresh() {
            actions = actions.child(pill(
                "refresh-index",
                Action::Refresh.label(),
                cx,
                |s, _, cx| s.package_action(Action::Refresh, cx),
            ))
        }
        actions.child(div().flex_1()).child(
            action(
                "upgrade-all",
                format!("Update all · {}", v.source.name()),
                true,
            )
            .on_click(cx.listener(|s, _, _, cx| s.package_action(Action::All, cx))),
        )
    }
}
