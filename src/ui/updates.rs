//! Opening Settings inspects local installation and download state. Periodic
//! checks require an explicit per-copy opt-in.
use super::*;
use crate::{
    transfers::{self, Job},
    update::{self, Action, Format, Release, Source},
};
mod automatic;
pub(crate) use automatic::touched;
mod session;
pub(crate) use session::{Position, Session};
pub(super) use session::{offset, scroll};

#[derive(Default)]
pub(crate) struct State {
    policy: update::automatic::Policy,
    status: update::automatic::Status,
    generation: u64,
    source: Option<Source>,
    offer: Option<Release>,
    confirm_replace: bool,
    verified: bool,
    job: Option<Job>,
    waiting: Option<String>,
    busy: bool,
    inspecting: bool,
    pub(crate) switching: bool,
    dimmed: bool,
    note: String,
    error: bool,
}
impl State {
    fn notice(&mut self, text: impl Into<String>) {
        self.error = false;
        self.note = text.into();
    }
    fn failed(&mut self, error: impl std::fmt::Display) {
        self.busy = false;
        self.switching = false;
        self.error = true;
        self.note = error.to_string();
    }
}
impl Browser {
    pub(crate) fn inspect_installation(&mut self, cx: &mut Context<Self>) {
        if self.updates.inspecting || self.updates.busy {
            return;
        }
        self.updates.inspecting = true;
        self.updates.confirm_replace = false;
        let generation = self.updates.generation;
        let job = cx.background_executor().spawn(async {
            let source = Source::detect()?;
            // Damaged or unreadable preferences must never opt the user in
            // or prevent them from using the manual installer.
            let policy = update::automatic::preferences().unwrap_or_default();
            let status = update::automatic::status();
            let ready = update::cached(source.format);
            Ok::<_, anyhow::Error>((source, ready, policy, status))
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |s, cx| {
                let u = &mut s.updates;
                u.inspecting = false;
                if u.switching {
                    return;
                }
                match result {
                    Ok((source, ready, policy, status)) => {
                        if u.generation == generation {
                            u.policy = policy;
                            u.status = status;
                        }
                        u.source = Some(source);
                        if !u.busy && u.job.is_none() && (u.offer.is_none() || u.verified) {
                            u.verified = ready.is_some();
                            if ready.is_some() || !u.error {
                                u.offer = ready;
                            }
                        }
                    }
                    Err(e) => u.failed(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn check_updates(&mut self, cx: &mut Context<Self>) {
        let u = &mut self.updates;
        if u.busy || u.job.is_some() {
            return;
        }
        u.busy = true;
        u.notice("Checking GitHub…");
        let work = cx.background_executor().spawn(async {
            let format = Format::current();
            let release = update::check(format)?;
            let ready = release.as_ref().is_some_and(|item| {
                update::cached(format).is_some_and(|download| download.same_file(item))
            });
            Ok::<_, anyhow::Error>((release, ready))
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |s, cx| {
                let u = &mut s.updates;
                u.busy = false;
                match result {
                    Ok((item, ready)) => {
                        u.notice(if item.is_none() { "Up to date" } else { "" });
                        u.offer = item;
                        u.verified = ready;
                    }
                    Err(e) => u.failed(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    fn start_download(&mut self, cx: &mut Context<Self>) {
        let u = &mut self.updates;
        let Some(item) = u.offer.clone() else { return };
        if u.busy || u.job.is_some() {
            return;
        }
        u.busy = true;
        u.notice("Connecting to GitHub…");
        let work = cx.background_executor().spawn(async move {
            let id = transfers::submit_update(&item)?;
            Ok::<_, anyhow::Error>((id, transfers::list()?))
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |s, cx| {
                s.updates.busy = false;
                match result {
                    Ok((id, jobs)) => {
                        s.updates.waiting = Some(id);
                        s.observe_update_jobs(&jobs);
                    }
                    Err(e) => s.updates.failed(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn observe_update_jobs(&mut self, jobs: &[Job]) {
        let u = &mut self.updates;
        if u.switching {
            return;
        }
        let job = jobs.iter().find(|j| {
            j.update
                .as_ref()
                .is_some_and(|r| r.for_this_copy() && r.format == Format::current())
                && (j.active() || u.waiting.as_ref() == Some(&j.id))
        });
        let Some(j) = job else { return };
        u.offer = j.update.clone();
        u.verified = false;
        if j.active() {
            u.waiting = Some(j.id.clone());
            u.job = Some(j.clone());
            u.notice("");
        } else {
            u.waiting = None;
            u.job = None;
            u.busy = false;
            match j.state {
                transfers::State::Completed => {
                    u.verified = true;
                    u.notice("")
                }
                transfers::State::Cancelled => u.notice("Download cancelled"),
                _ => u.failed(&j.stage),
            }
        }
    }
    pub(super) fn cancel_update(&mut self, id: String, cx: &mut Context<Self>) {
        let work = cx
            .background_executor()
            .spawn(async move { update::cancel(&id) });
        cx.spawn(async move |view, cx| {
            if let Err(e) = work.await {
                let _ = view.update(cx, |b, cx| {
                    b.updates.failed(e);
                    cx.notify()
                });
            }
        })
        .detach();
    }
    fn restart_install(
        &mut self,
        action: Action,
        idle: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.updates.busy || self.updates.switching || self.updates.job.is_some() {
            return;
        }
        let Some(ticket) = self.updates.source.as_ref().map(|s| s.ticket.clone()) else {
            return;
        };
        self.updates.confirm_replace = false;
        self.updates.busy = true;
        let policy = self.updates.policy;
        let installing = matches!(action, Action::Install);
        self.updates.notice(if installing {
            "Preparing installation…"
        } else {
            "Verifying update…"
        });
        #[cfg(not(feature = "live-update"))]
        let live = false;
        #[cfg(feature = "live-update")]
        let live = crate::runtime::available() && self.workspace.roots.len() <= 1;
        let work = cx
            .background_executor()
            .spawn(async move { update::handoff::prepare(&action, &ticket, live) });
        let window = w.window_handle();
        cx.spawn(async move |view, cx| {
            let prepared = work.await;
            #[cfg(feature = "ui-test")]
            if idle
                && prepared.is_ok()
                && std::env::var_os("NEWFM_TEST_RELEASE")
                    .is_some_and(|d| PathBuf::from(d).join("delay-switch").is_file())
            {
                // Simulate a slow verification with time for actual input.
                eprintln!("NewFM test update staged");
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
            let _ = window.update(cx, |_, w, cx| {
                let _ = view.update(cx, |b, cx| {
                    b.updates.busy = false;
                    match prepared {
                        Err(e) => {
                            b.updates.failed(format!("{e:#}"));
                            b.inspect_installation(cx);
                        }
                        Ok(_)
                            if idle
                                && (!b.safe_to_restart(policy, cx)
                                    || update::automatic::preferences().ok() != Some(policy)
                                    || !update::automatic::sole_browser()) =>
                        {
                            b.updates.notice("");
                        }
                        Ok(prepared) => {
                            touched();
                            b.finish_install(prepared, installing, w, cx);
                        }
                    }
                    cx.notify()
                });
            });
        })
        .detach();
        cx.notify()
    }

    fn finish_install(
        &mut self,
        prepared: update::handoff::Prepared,
        installing: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::env::var_os("NEWFM_TIMING").is_some() {
            eprintln!("NewFM update capture");
        }
        let snapshot = match Session::capture(self, w, cx) {
            Ok(snapshot) => snapshot,
            Err(e) => {
                self.dock.resume_readers();
                self.updates.failed(e);
                cx.notify();
                return;
            }
        };
        self.motion.stop();
        self.updates.switching = true;
        self.updates.dimmed = false;
        // Flashing a scrim for a single frame is distracting. The input
        // shield starts now, the tint only appears for slower restarts.
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            let _ = view.update(cx, |b, cx| {
                if b.updates.switching {
                    b.updates.dimmed = true;
                    cx.notify()
                }
            });
        })
        .detach();
        self.updates.notice(if installing {
            "Installing NewFM…"
        } else {
            "Applying update…"
        });
        #[cfg(feature = "live-update")]
        let display =
            if prepared.can_retain() && snapshot.single_window() && crate::runtime::available() {
                let (tx, rx) = async_channel::bounded::<crate::runtime::Swap>(1);
                let handle = w.window_handle();
                cx.spawn(async move |_, cx| {
                    if let Ok(swap) = rx.recv().await {
                        let _ = handle.update(cx, |_, w, cx| swap.attach(w, cx));
                    }
                })
                .detach();
                Some(tx)
            } else {
                None
            };
        let work = cx.background_executor().spawn(async move {
            let bytes = serde_json::to_vec(&snapshot)?;
            prepared.replace(
                bytes,
                snapshot.terminals.handles,
                #[cfg(feature = "live-update")]
                display,
            )
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |s, cx| match result {
                Ok(true) => {}
                Ok(false) => {
                    standby::rearm(false);
                    cx.quit();
                }
                Err(e) => {
                    s.dock.resume_readers();
                    s.updates.failed(format!("{e:#}"));
                    s.inspect_installation(cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify()
    }

    pub(super) fn install_overlay(&self, root: Div) -> Div {
        if !self.updates.switching {
            if self.updates.policy.inactive
                && self.updates.policy.mode == update::automatic::Mode::Apply
            {
                return automatic::observe(root);
            }
            return root;
        }
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(if !self.updates.dimmed {
                    0
                } else if palette().light {
                    0xeeeeee47
                } else {
                    0x0505064c
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation()),
        )
    }

    pub(super) fn update_controls(&self, cx: &Context<Self>) -> Div {
        let u = &self.updates;
        let source = u.source.as_ref();
        let installed = source.is_some_and(|s| s.installed);
        let format = source.map_or("NewFM", |s| s.format.name());
        let busy = u.busy || u.switching || u.job.is_some();
        let dim = busy || source.is_none();
        let version = update::REVISION
            .get(..8)
            .unwrap_or(env!("CARGO_PKG_VERSION"));

        let subtitle = if source.is_none() {
            version.to_owned()
        } else if installed {
            format!("{format} · {version}")
        } else {
            format!("Portable · {format} · {version}")
        };
        let action = |id: &'static str, text: &'static str| {
            button(id)
                .w_auto()
                .min_w(dp(96.))
                .px_2()
                .text_size(text_dp(12.))
                .child(text)
        };
        let mut about = row()
            .h(dp(38.))
            .px_2()
            .gap_2()
            .child(icon("package-variant-closed", 16., palette().soft))
            .child(marked("NewFM", &self.query, false))
            .child(small(subtitle).flex_1().min_w_0());
        if let Some(source) = source {
            let tip = source.path.display().to_string();
            if installed {
                about = about.child(
                    row()
                        .id("newfm-location")
                        .gap_1()
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                        })
                        .child(icon("check", 14., self.accent()))
                        .child(small("Installed")),
                );
            } else {
                let other = source.registered.is_some();
                let confirm = other && u.confirm_replace;
                let label = if confirm {
                    "Replace now"
                } else if other {
                    "Replace install…"
                } else {
                    "Install"
                };
                let install_tip = if let Some(path) = &source.registered {
                    format!(
                        "Another copy is installed at {}. Replace it with this build and keep this workspace open. Other windows stay open.",
                        path.display()
                    )
                } else {
                    "Copy NewFM to your account, add a desktop entry and continue in this workspace. The portable copy stays in place.".to_owned()
                };
                if confirm {
                    about = about.child(
                        button("cancel-replace")
                            .w_auto()
                            .px_2()
                            .child("Cancel")
                            .on_release(cx.listener(|s, _, _, cx| {
                                s.updates.confirm_replace = false;
                                cx.notify();
                            })),
                    );
                }
                about = about.child(
                    action("install-newfm", label)
                        .when(dim, |d| d.opacity(0.5))
                        .when(confirm, |d| d.bg(self.tint()))
                        .when(!dim, |d| {
                            d.on_release(cx.listener(move |s, _, w, cx| {
                                if other && !confirm {
                                    s.updates.confirm_replace = true;
                                    cx.notify();
                                } else {
                                    s.restart_install(Action::Install, false, w, cx)
                                }
                            }))
                        })
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(install_tip.clone()).build(w, cx)
                        }),
                );
            }
        }
        let mut line = row()
            .relative()
            .h(dp(38.))
            .px_2()
            .gap_2()
            .child(icon("download", 16., palette().soft))
            .child(marked("Updates", &self.query, false));
        if let Some(job) = &u.job {
            let id = job.id.clone();
            let label = match &job.rate {
                Some(speed) => format!("{} · {}", job.stage, speed),
                None => job.stage.clone(),
            };
            line =
                line.child(small(label).flex_1().min_w_0().truncate())
                    .when_some(job.percent, |d, n| d.child(small(format!("{n}%"))))
                    .child(action("cancel-newfm", "Cancel").on_release(
                        cx.listener(move |s, _, _, cx| s.cancel_update(id.clone(), cx)),
                    ));
        } else if u.busy || u.switching {
            line = line.child(small(u.note.clone()).flex_1());
        } else if let Some(r) = &u.offer {
            let apply = u.verified;
            let can = source.is_some_and(|s| s.writable);
            let details = if !can {
                "Install a user copy to update".into()
            } else if apply {
                if u.policy.mode == update::automatic::Mode::Apply {
                    format!("{} · Verified · Applies on close", r.short())
                } else {
                    format!("{} · SHA-256 verified", r.short())
                }
            } else if !u.note.is_empty() && !u.error {
                u.note.clone()
            } else if r.download_size() < r.size {
                format!(
                    "{} · {} update · saves {}",
                    r.short(),
                    bytes(r.download_size()),
                    bytes(r.size - r.download_size())
                )
            } else {
                format!("{} · {}", r.short(), bytes(r.size))
            };
            let release = r.clone();
            line = line.child(small(details).flex_1()).child(
                button("check-newfm-again")
                    .child(icon("refresh-cw", 14., palette().soft))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Check for updates again")
                            .build(w, cx)
                    })
                    .on_release(cx.listener(|s, _, _, cx| s.check_updates(cx))),
            );
            if can {
                line = line.child(
                    action(
                        "download-newfm",
                        if apply { "Apply update" } else { "Download" },
                    )
                    .bg(self.tint())
                    .on_release(cx.listener(move |s, _, w, cx| {
                        if apply {
                            s.restart_install(Action::Apply(release.clone()), false, w, cx)
                        } else {
                            s.start_download(cx)
                        }
                    })),
                );
            }
        } else {
            let detail = if u.error {
                String::new()
            } else if !u.note.is_empty() {
                u.note.clone()
            } else if u.policy.mode == update::automatic::Mode::Never {
                "Manual".into()
            } else {
                automatic::last_check(&u.status)
            };
            line = line
                .child(small(detail).flex_1().min_w_0().truncate())
                .child(
                    action("check-newfm", "Check for updates")
                        .bg(self.tint())
                        .when(dim, |d| d.opacity(0.5))
                        .when(!dim, |d| {
                            d.on_release(cx.listener(|s, _, _, cx| s.check_updates(cx)))
                        }),
                );
        }
        col()
            .flex_shrink_0()
            .child(about)
            .child(
                line.when_some(u.job.as_ref().and_then(|j| j.percent), |d, n| {
                    d.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(dp(32.))
                            .right_2()
                            .child(meter(n as f32 / 100., self.accent(), 3.)),
                    )
                }),
            )
            .when(
                u.error
                    || (u.policy.mode != update::automatic::Mode::Never
                        && u.note.is_empty()
                        && !u.status.last_error.is_empty()),
                |d| {
                    d.child(
                        div()
                            .pl(dp(32.))
                            .pr_2()
                            .pb_2()
                            .text_size(text_dp(11.))
                            .text_color(rgb(if palette().light { 0xb62020 } else { 0xff9585 }))
                            .child(if u.error {
                                u.note.clone()
                            } else {
                                u.status.last_error.clone()
                            }),
                    )
                },
            )
    }
}

#[cfg(feature = "live-update")]
pub(crate) fn resumed(view: WeakEntity<Browser>, installing: bool, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = view.update(cx, |b, cx| {
            b.updates
                .notice(if installing { "Installed" } else { "Updated" });
            cx.notify();
        });
        restored(view, cx);
    });
}

fn restored(view: WeakEntity<Browser>, cx: &mut App) {
    let _ = view.update(cx, |b, cx| {
        b.dock.resume_readers();
        cx.notify();
    });
    if standby::available() && !cfg!(feature = "ui-test") {
        cx.background_executor()
            .spawn(async {
                if let Err(e) = service::opened() {
                    eprintln!("NewFM background service: {e:#}")
                }
            })
            .detach();
    }
}

pub(crate) fn reveal(resume: update::handoff::Resume, browser: &Entity<Browser>, w: &mut Window) {
    let view = browser.downgrade();
    w.on_next_frame(move |w, cx| {
        let _ = view.update(cx, |b, cx| {
            if !resume.data.is_empty() && !resume.installed {
                b.updates.notice("Updated");
            }
            cx.notify();
        });
        w.activate_window();
        w.refresh();
        w.on_next_frame(move |_, cx| {
            if !resume.ready() {
                standby::rearm(false);
                cx.quit();
                return;
            }
            restored(view, cx);
        });
    });
}
