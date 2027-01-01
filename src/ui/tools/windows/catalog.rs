//! The installed view is local. Selecting a provider is the first request
//! for remote metadata. Each card identifies the source and install target.
use super::*;
use runner::{
    manage::Job,
    proton::{self, Family, Release},
};

#[derive(Default)]
pub(super) struct Catalog {
    family: Option<Family>,
    ticket: Arc<()>,
    loading: bool,
    error: String,
    releases: Vec<Release>,
    destinations: Vec<(String, PathBuf)>,
    destination: usize,
    installed: Vec<(PathBuf, Option<Release>)>,
}
impl Browser {
    pub(super) fn manage_proton(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.tools.sheet.is_some_and(|s| s.kind == Windows) {
            self.prepare_tool(Windows, Side::Tab, true, Link::Tab, w, cx);
        }
        self.tools.wine.catalog = Some(Box::default());
        self.proton_list(None, false, cx);
    }
    pub(super) fn proton_list(
        &mut self,
        family: Option<Family>,
        refresh: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.tools.wine.catalog.as_mut() else {
            return;
        };
        if family != c.family {
            self.tools.pages[&Windows]
                .body
                .set_offset(Default::default());
            c.releases.clear();
        }
        c.family = family;
        c.loading = true;
        c.error.clear();
        c.ticket = Arc::new(());
        let ticket = Arc::downgrade(&c.ticket);
        let steam = self.steam.clone();
        let job = cx.background_executor().spawn(async move {
            let places = proton::locations();
            let runs = Runtimes::detect(&steam, None);
            let installed = runs
                .proton
                .into_iter()
                .map(|p| {
                    let r = proton::managed(&p);
                    (p, r)
                })
                .collect::<Vec<_>>();
            let (releases, error) = match family {
                None => (vec![], String::new()),
                Some(f) => match f.catalog(refresh) {
                    Ok(v) => (v, String::new()),
                    Err(e) => (f.cached().unwrap_or_default(), format!("{e:#}")),
                },
            };
            (places, installed, releases, error)
        });
        cx.spawn(async move |view, cx| {
            let (places, installed, releases, error) = job.await;
            let _ = view.update(cx, |s, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                if let Some(c) = s.tools.wine.catalog.as_mut() {
                    c.destination = c
                        .destinations
                        .get(c.destination)
                        .and_then(|d| places.iter().position(|p| p == d))
                        .unwrap_or(0);
                    c.destinations = places;
                    c.installed = installed;
                    c.releases = releases;
                    c.error = error;
                    c.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify()
    }
    pub(in crate::ui::tools) fn proton_changed(&mut self, cx: &mut Context<Self>) {
        self.reload_proton_choices(cx);
        if let Some(c) = self.tools.wine.catalog.as_ref() {
            self.proton_list(c.family, false, cx)
        }
    }
    pub(super) fn proton_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.tools.wine;
        state.catalog = None;
        if state.target.is_none() && state.review.is_none() {
            self.end_sheet(w, cx)
        } else {
            self.tools.pages[&Windows]
                .body
                .set_offset(Default::default());
            self.focus.focus(w, cx);
            cx.notify()
        }
    }
    pub(super) fn proton_reload(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.tools.wine.catalog.as_ref() {
            self.proton_list(c.family, true, cx)
        }
    }
    fn proton_job(&mut self, title: String, job: Job, cx: &mut Context<Self>) {
        if self.tools.wine.proton_busy {
            return;
        }
        self.tools.wine.proton_busy = true;
        self.tools.wine.status.clear();
        self.start_reviewed(
            Windows,
            move || crate::transfers::submit_windows(title, job),
            cx,
        );
    }
    pub(super) fn proton_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.wine;
        let c = v.catalog.as_ref().unwrap();
        let tone = palette();
        let mut head = bar().h(dp(38.)).gap_2();
        if v.target.is_some() || v.review.is_some() {
            head = head.child(
                glyph("back-proton", "chevron-left", "Back")
                    .on_activate(cx.listener(|s, _, w, cx| s.proton_back(w, cx))),
            );
        }
        head = head
            .child(icon("application", 17., tone.soft))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Proton builds"),
            )
            .when(c.loading, |d| d.child(small("Checking…")))
            .child(
                glyph(
                    "refresh-proton",
                    "refresh-cw",
                    "Check for new versions    F5",
                )
                .on_activate(cx.listener(|s, _, _, cx| s.proton_reload(cx))),
            )
            .child(self.sheet_close(Windows, cx));
        let mut tabs = bar().py_0().h(dp(32.)).items_end();
        for (i, f) in std::iter::once(None)
            .chain(Family::ALL.into_iter().map(Some))
            .enumerate()
        {
            let title = f.map_or("Installed", Family::name);
            tabs = tabs.child(
                view_tab(("proton-family", i), title, "", f == c.family)
                    .on_activate(cx.listener(move |s, _, _, cx| s.proton_list(f, false, cx))),
            )
        }
        let mut root = col().child(head).child(tabs);
        let mut list = col().p_2().gap_1();
        let mut notice = None;
        if !c.error.is_empty() {
            notice = Some(c.error.clone())
        }
        if let Some(family) = c.family {
            let mut to = row()
                .h(dp(35.))
                .flex_shrink_0()
                .gap_1()
                .px_3()
                .child(small("Install for").mr_2());
            for (i, (title, path)) in c.destinations.iter().enumerate() {
                let tip = path.display().to_string();
                to = to.child(
                    action(("proton-location", i), title.clone(), c.destination == i)
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            if let Some(c) = s.tools.wine.catalog.as_mut() {
                                c.destination = i;
                                cx.notify()
                            }
                        })),
                )
            }
            root = root.child(to);
            if let Some((_, base)) = c.destinations.get(c.destination) {
                for (i, r) in c.releases.iter().enumerate() {
                    let installed = c.installed.iter().any(|(p, existing)| {
                        p.parent() == Some(base.as_path()) && existing.as_ref() == Some(r)
                    });
                    let tip = format!("{}\nSHA-256  {}", r.name, r.sha256);
                    let base = base.clone();
                    let release = r.clone();
                    let mut line = row()
                        .gap_2()
                        .px_2()
                        .rounded(dp(5.))
                        .h(dp(34.))
                        .flex_shrink_0()
                        .hover(|d| d.bg(rgb(tone.hover)))
                        .child(
                            div()
                                .id(("build", i))
                                .min_w_0()
                                .truncate()
                                .flex_1()
                                .child(r.tag.clone())
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                                }),
                        )
                        .when(r.testing && width > 454., |d| {
                            d.child(small("Preview").text_color(rgb(0xcf995b)))
                        })
                        .child(small(bytes(r.size)));
                    if installed {
                        line =
                            line.child(small("Installed").min_w(dp(67.)).text_color(rgb(0x58b488)));
                    } else {
                        line = line.child(
                            action(("install-proton", i), "Install", true)
                                .min_w(dp(67.))
                                .justify_center()
                                .when(v.proton_busy, |d| d.opacity(0.4))
                                .when(!v.proton_busy, |d| {
                                    d.on_release(cx.listener(move |s, _, _, cx| {
                                        s.proton_job(
                                            format!("Install {}", release.tag),
                                            Job::Install(release.clone(), base.clone()),
                                            cx,
                                        );
                                    }))
                                }),
                        );
                    }
                    list = list.child(line)
                }
            }
            if notice.is_none() {
                notice = Some(format!("Third-party builds from {}", family.publisher()))
            }
        } else {
            for (i, (p, r)) in c.installed.iter().enumerate() {
                let place = c
                    .destinations
                    .iter()
                    .find(|(_, dir)| p.parent() == Some(dir.as_path()))
                    .map(|(n, _)| n.clone())
                    .unwrap_or_else(|| {
                        if p.parent().is_some_and(|p| p.ends_with("common")) {
                            "Steam".into()
                        } else {
                            "Local".into()
                        }
                    });
                let path = p.clone();
                let tip = p.display().to_string();
                let mut item = row()
                    .gap_2()
                    .px_2()
                    .h(dp(35.))
                    .flex_shrink_0()
                    .rounded(dp(4.))
                    .hover(|d| d.bg(rgb(tone.hover)))
                    .child(icon("check", 14., 0x58b488))
                    .child(
                        div()
                            .id(("proton-dir", i))
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(label(&path))
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                            }),
                    )
                    .child(small(place))
                    .child(
                        glyph(("open-proton", i), "folder-open", "Show installation").on_activate(
                            cx.listener(move |s, _, w, cx| {
                                s.end_sheet(w, cx);
                                s.reveal_path(path.clone(), true, w, cx);
                            }),
                        ),
                    );
                if let Some(r) = r {
                    let path = p.clone();
                    let r = r.clone();
                    let stamp = v
                        .remove_proton
                        .as_ref()
                        .filter(|a| a.value == path)
                        .map(|a| a.stamp);
                    item = item.child(confirm::button(
                        ("remove-proton", i),
                        "Remove",
                        "Move this build to Trash",
                        true,
                        false,
                        stamp,
                        cx,
                        move |s, stamp, cx| {
                            if s.tools.wine.catalog.is_none() || s.tools.wine.proton_busy {
                                return;
                            }
                            fn slot(s: &mut Browser) -> &mut Option<Armed<PathBuf>> {
                                &mut s.tools.wine.remove_proton
                            }
                            if let Some(t) = stamp {
                                if let Some(confirmed) = Armed::accept(slot(s), t) {
                                    s.proton_job(
                                        format!("Remove {}", r.tag),
                                        Job::Remove(r.clone(), confirmed),
                                        cx,
                                    )
                                }
                            } else {
                                Armed::set(s, path.clone(), slot, cx)
                            }
                        },
                    ));
                } else {
                    item = item.child(div().w(dp(66.)))
                }
                list = list.child(item);
            }
            if c.installed.is_empty() && !c.loading {
                list = list.child(
                    col()
                        .items_center()
                        .mt(dp(54.))
                        .gap_2()
                        .child(icon("download", 22., tone.soft))
                        .child("No Proton builds installed")
                        .child(
                            action("browse-proton", "Browse GE-Proton", true).on_activate(
                                cx.listener(|s, _, _, cx| {
                                    s.proton_list(Some(Family::Ge), false, cx)
                                }),
                            ),
                        ),
                );
            }
        }
        root = root.child(self.tool_scroll(Windows, list, cx));
        if let Some(progress) = self.job_link(Windows, cx) {
            root = root.child(progress)
        } else if let Some(note) = (!v.status.is_empty()).then(|| v.status.clone()).or(notice) {
            root = root.child(
                row()
                    .px_3()
                    .h(dp(35.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(tone.line))
                    .child(small(note.clone()).id("proton-status").min_w_0().tooltip(
                        move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(note.clone()).build(w, cx)
                        },
                    )),
            )
        }
        root
    }
}
