use super::*;

// Keep layout independent of the search result count, scan status and
// selection. In a narrow tile, secondary controls move to the filter rail.
fn divider() -> Div {
    div()
        .w(px(1.))
        .h(dp(15.))
        .mx_1()
        .flex_shrink_0()
        .bg(rgb(palette().line))
}

impl Browser {
    pub(super) fn index_sort(&self, k: Kind, order: Order, cx: &Context<Self>) -> Stateful<Div> {
        let current = self.tools.pages[&k].report.q.sort;
        let (label, active) = match order {
            Order::Name => ("Name", current == Order::Name),
            Order::Relevance => ("Best match", current == Order::Relevance),
            _ => match current {
                Order::Largest => ("Size ↓", true),
                Order::Smallest => ("Size ↑", true),
                _ => ("Size", false),
            },
        };
        action(("index-order", order as usize), label, active)
            .when(order == Order::Largest, |d| d.w(dp(54.)).justify_center())
            .on_activate(cx.listener(move |s, _, w, cx| {
                s.tools.focus(k, w, cx);
                let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                r.keep_selection = r.engaged;
                r.q.sort = if order == Order::Largest && r.q.sort == order {
                    Order::Smallest
                } else {
                    order
                };
                s.query_index(k, cx)
            }))
    }
    pub(super) fn usage_button(&self, i: usize, cx: &Context<Self>) -> Stateful<Div> {
        let r = &self.tools.pages[&Usage].report;
        let (title, on, tip) = match i {
            0 => (
                "Tree",
                r.duplicates.is_none() && !r.q.files_only,
                "Folders and their contents",
            ),
            1 => (
                "Largest files",
                r.duplicates.is_none() && r.q.files_only,
                "Rank files across all subfolders",
            ),
            2 => (
                "On disk",
                r.q.disk,
                "Use allocated space and count hard links once",
            ),
            3 => ("Map", !r.hide_map, "Show the space map"),
            _ => (
                "Duplicates",
                r.duplicates.is_some(),
                "Find identical files on this SSD",
            ),
        };
        let control = match i {
            0 | 1 | 4 => view_tab(
                ("usage-option", i),
                title,
                match i {
                    0 => "folder-open",
                    1 => "files",
                    _ => "copy",
                },
                on,
            ),
            _ => action(("usage-option", i), title, on),
        };
        control
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip).build(w, cx))
            .on_activate(cx.listener(move |s, _, w, cx| {
                s.tools.focus(Usage, w, cx);
                let r = &mut s.tools.pages.get_mut(&Usage).unwrap().report;
                match i {
                    0 | 1 => {
                        if on {
                            return;
                        }
                        let restore = r.leave_duplicates();
                        r.q.files_only = i == 1;
                        r.q.recursive = i == 1;
                        if restore {
                            let text = r.q.text.clone();
                            s.set_tool_input(Usage, text, w, cx);
                        }
                    }
                    2 => r.q.disk = !on,
                    3 => {
                        r.hide_map = !r.hide_map;
                        cx.notify();
                        return;
                    }
                    _ => {
                        if !on && r.index.is_some() && r.progress.is_none() {
                            s.show_duplicates(cx)
                        }
                        return;
                    }
                }
                s.query_index(Usage, cx)
            }))
    }
    pub(super) fn usage_tabs(&self, cx: &Context<Self>) -> Div {
        row()
            .min_w_0()
            .gap(px(1.))
            .child(self.usage_button(0, cx))
            .child(self.usage_button(1, cx))
            .child(self.usage_button(4, cx))
    }
    pub(super) fn contents_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        action(
            "find-in-files",
            "Contents",
            self.tools.pages[&Search].report.content.is_some(),
        )
        .tooltip(|w, cx| {
            gpui::component::tooltip::Tooltip::new("Find text inside files    Ctrl+G").build(w, cx)
        })
        .on_activate(cx.listener(|s, _, w, cx| {
            if !s.close_contents(w, cx) {
                s.open_contents(w, cx)
            }
        }))
    }
    pub(super) fn index_toolbar(&self, k: Kind, width: f32, cx: &Context<Self>) -> Div {
        let page = &self.tools.pages[&k];
        if !page.fields.is_empty() {
            return self.scope_editor(k, cx);
        }
        let r = &page.report;
        let busy = r.progress.is_some();
        let root = r.root.clone();
        let scope = r.scope();
        let scoped = r.q.parent != 0 || r.requested.is_some() || scope != catalog::system_root();
        let p = palette();
        let mut header = bar();
        // Keep view targets in place even when scope, stats or options change.
        if k == Usage && width >= 630. {
            header = header.child(self.usage_tabs(cx));
        }
        if scoped {
            if r.q.parent != 0
                && let Some(index) = &r.index
            {
                let parent = index.parent(r.q.parent);
                header = header.child(glyph("up-dir", "arrow-up", "Parent folder").on_activate(
                    cx.listener(move |s, _, w, cx| {
                        if k == Usage {
                            s.open_result(k, parent, false, w, cx)
                        } else {
                            let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                            r.q.parent = parent;
                            s.query_index(k, cx)
                        }
                    }),
                ));
            }
            let tip = scope.display().to_string();
            header = header.child(
                row()
                    .id("edit-scope")
                    .max_w(dp((width * 0.18).clamp(50., 230.)))
                    .h(dp(25.))
                    .min_w_0()
                    .gap_1()
                    .px_1()
                    .rounded(dp(4.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(p.hover)))
                    .child(icon("folder-open", 14., p.soft))
                    .child(small(tip.clone()).truncate().text_ellipsis_start())
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(format!("{tip}    Ctrl+L"))
                            .build(w, cx)
                    })
                    .on_activate(cx.listener(move |s, _, w, cx| s.edit_scope(k, false, w, cx))),
            );
            header = header.child(
                glyph("clear-scope", "x", "All indexed folders").on_activate(cx.listener(
                    move |s, _, w, cx| {
                        s.choose_scope(k, catalog::system_root(), cx);
                        s.tools.focus(k, w, cx)
                    },
                )),
            );
        }
        let space = if scoped { width * 0.82 - 60. } else { width };
        header = header
            .child(panel_input(&page.input).capture_any_mouse_down(
                cx.listener(move |s, _, _, cx| s.edit_result_query(k, cx)),
            ));
        if k == Usage {
            if r.duplicates.is_none() && space > 730. {
                header = header.child(self.usage_button(2, cx));
            }
            if r.duplicates.is_none() && space > 805. {
                header = header.child(self.usage_button(3, cx));
            }
        } else if space > 435. {
            header = header.child(self.contents_button(cx));
        }
        if r.duplicates.is_none()
            && r.content.is_none()
            && space > if k == Usage { 1010. } else { 685. }
        {
            header = header.child(divider());
            if k == Search {
                header = header.child(self.index_sort(k, Order::Relevance, cx));
            }
            header = header
                .child(self.index_sort(k, Order::Name, cx))
                .child(self.index_sort(k, Order::Largest, cx));
        }
        header = header.child(divider()).child(
            action(
                "result-filters",
                if space > 400. { "Filters" } else { "" },
                r.filters,
            )
            .when(space <= 400., |d| d.child(icon("view-list", 15., p.soft)))
            .tooltip(|w, cx| {
                gpui::component::tooltip::Tooltip::new("Filters and view options").build(w, cx)
            })
            .on_activate(cx.listener(move |s, _, w, cx| {
                let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                r.filters = !r.filters;
                s.tools.focus(k, w, cx);
                cx.notify()
            })),
        );
        if space > 410. && (k != Usage || width < 630. || space > 680.) {
            let text = if let Some(progress) = &r.progress {
                format!("Indexing {}", progress.load(Ordering::Relaxed))
            } else {
                items(r.data.total())
            };
            let tooltip = if let Some(index) = &r.index {
                let tracking = r.coverage.map_or(String::new(), |(n, t)| {
                    format!("\nWatching {n} of {t} folders")
                });
                format!(
                    "{} indexed, {} skipped\n{} in memory\nQuery took {:.1} ms{tracking}",
                    index.len() - 1,
                    index.skipped,
                    bytes(index.memory() as u64),
                    r.elapsed.as_secs_f64() * 1000.
                )
            } else {
                r.status.clone()
            };
            header = header.child(
                row()
                    .id("index-stats")
                    .w(dp(if k == Usage && space > 730. {
                        147.
                    } else {
                        102.
                    }))
                    .justify_end()
                    .overflow_hidden()
                    .gap_2()
                    .child(small(text).truncate())
                    .when_some(
                        r.index
                            .as_ref()
                            .filter(|_| k == Usage && space > 730. && r.duplicates.is_none()),
                        |d, index| {
                            d.child(
                                small(bytes(index.bytes(r.q.parent, r.q.disk)))
                                    .text_color(rgb(p.text)),
                            )
                        },
                    )
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx)
                    }),
            );
        }
        header.child(
            glyph(
                "refresh-index",
                if busy { "x" } else { "refresh-cw" },
                if busy {
                    "Cancel"
                } else {
                    "Refresh index    F5"
                },
            )
            .on_activate(cx.listener(move |s, _, w, cx| {
                s.tools.focus(k, w, cx);
                if busy {
                    let r = &mut s.tools.pages.get_mut(&k).unwrap().report;
                    r.ticket = Arc::new(());
                    r.progress = None;
                    r.status = "Stopped".into();
                    cx.notify()
                } else {
                    s.scan_index(k, root.clone(), false, true, cx)
                }
            })),
        )
    }
}
