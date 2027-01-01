//! A remote workspace is a separate tab from all local managers. Restoring
//! it after an update never resumes a connection or a pending confirmation.
use super::*;
use crate::storage::stores::{
    self, Store,
    remote::{self as backend, Change, Record, Snapshot, Subject, View},
};
use std::collections::VecDeque;
use tasks::performance::plot::{self, Metric};
mod table;
use table::Screen;
#[derive(Default)]
pub(super) struct Session {
    pub(super) key: String,
    pub(super) view: View,
    host: Option<Arc<Store>>,
    // Keep the last three independent samples when switching sections.
    screens: [Screen; 3],
    ready: bool,
    paused: bool,
    pub(super) pending_job: Option<String>,
    pub(super) timer: Timer,
    error: String,
    note: String,
    changing: bool,
    armed: Option<Armed<Change>>,
    history: VecDeque<PointSample>,
    from: Option<(View, String)>,
}
struct PointSample {
    at: Instant,
    cpu: Option<f32>,
    memory: u64,
    net: Option<(f32, f32)>,
}

impl Session {
    fn screen(&self) -> &Screen {
        &self.screens[self.view as usize]
    }
    fn screen_mut(&mut self) -> &mut Screen {
        &mut self.screens[self.view as usize]
    }
    fn selected(&self) -> Option<&Record> {
        let screen = self.screen();
        let target = screen.selected.as_ref()?;
        screen.records().find(|r| &r.target == target)
    }
    fn reset_read(&mut self) {
        self.timer.reset();
        self.armed = None;
        self.error.clear();
        self.note.clear()
    }
    fn add_sample(&mut self, view: View, mut data: Snapshot, lookup: Option<String>) {
        if lookup.is_some() {
            let screen = &mut self.screens[view as usize];
            let present: HashSet<_> = screen.data.records.iter().map(|r| &r.target).collect();
            data.records.retain(|r| !present.contains(&r.target));
            screen.lookup = lookup;
            screen.additional = data.records;
            return;
        }
        if view == View::Processes {
            let previous = &self.screens[view as usize].data;
            data.compare(previous);
            if previous.boot != data.boot {
                self.history.clear();
                self.armed = None
            }
            if self.history.len() >= 90 {
                self.history.pop_front();
            }
            self.history.push_back(PointSample {
                at: Instant::now(),
                cpu: data.cores_busy,
                memory: data.used,
                net: data.throughput,
            });
        }
        let screen = &mut self.screens[view as usize];
        if !screen.additional.is_empty() {
            let present: HashSet<_> = data.records.iter().map(|r| &r.target).collect();
            screen.additional.retain(|r| !present.contains(&r.target));
        }
        screen.data = data;
        screen.updated = Some(Instant::now());
    }
    fn charts(&self, width: f32) -> Div {
        let sample = &self.screen().data;
        let h = if width < 480. { 66. } else { 82. };
        let cpu = sample
            .cores_busy
            .map_or_else(|| "Sampling…".into(), |c| format!("{c:.1}%"));
        let mem = if sample.memory == 0 {
            "Sampling…".into()
        } else {
            format!("{} / {}", bytes(sample.used), bytes(sample.memory))
        };
        let mut charts = row()
            .gap_1()
            .px_1()
            .py_1()
            .flex_shrink_0()
            .child(plot::series(
                "CPU".into(),
                cpu,
                0x5aacf0,
                h,
                Metric::Percent,
                self.history
                    .iter()
                    .filter_map(|t| Some((t.at, (t.cpu?, 0.))))
                    .collect(),
            ))
            .child(plot::series(
                "Memory".into(),
                mem,
                0xbb87ec,
                h,
                Metric::Capacity(sample.memory),
                self.history
                    .iter()
                    .map(|t| (t.at, (t.memory as f32, 0.)))
                    .collect(),
            ));
        if width > 550. {
            let rate = sample.throughput.map_or_else(
                || "Sampling…".into(),
                |(rx, tx)| format!("↓ {}/s  ↑ {}/s", bytes(rx as u64), bytes(tx as u64)),
            );
            charts = charts.child(plot::series(
                "Network".into(),
                rate,
                0x50bf93,
                h,
                Metric::Throughput,
                self.history
                    .iter()
                    .filter_map(|t| Some((t.at, t.net?)))
                    .collect(),
            ));
        }
        charts
    }
}
impl Tools {
    pub(in crate::ui) fn remote_title(&self) -> String {
        self.remote
            .host
            .as_ref()
            .map_or_else(|| "Remote host".into(), |s| format!("SSH  {}", s.label))
    }
}
impl Browser {
    pub(crate) fn remote_open(
        &mut self,
        host: Arc<Store>,
        view: View,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !host.ssh() {
            return;
        }
        self.prepare_tool(Remote, Side::Tab, false, Link::Tab, w, cx);
        if self.tools.remote.changing && self.tools.remote.key != host.key() {
            self.tools.remote.note = "Wait for the pending change on this host to finish.".into();
            cx.notify();
            return;
        }
        if self.tools.remote.host.as_ref() != Some(&host) {
            self.tools.remote = Session {
                key: host.key(),
                host: Some(host),
                ..Default::default()
            };
        }
        self.tools.remote.ready = true;
        self.tools.remote.paused = false;
        self.remote_switch(view, None, w, cx);
    }
    pub(super) fn remote_restore(
        &mut self,
        key: String,
        view: View,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self
            .volumes
            .iter()
            .filter_map(|v| v.store.clone())
            .find(|s| s.ssh() && s.key() == key);
        self.tools.remote = Session {
            key,
            host,
            view,
            ..Default::default()
        };
        self.set_tool_input(Remote, text, w, cx);
    }
    fn remote_switch(
        &mut self,
        view: View,
        link: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = &mut self.tools.remote;
        let text = self.tools.pages[&Remote].text.clone();
        if link.is_some() {
            session.from = Some((session.view, text.clone()))
        } else {
            session.from = None
        }
        session.screen_mut().query = text;
        session.screen_mut().held = None;
        session.reset_read();
        session.view = view;
        session.timer.due = session.screen().next;
        let query = link.unwrap_or_else(|| session.screen().query.clone());
        self.set_tool_input(Remote, query, w, cx);
        self.remote_filter();
        self.remote_poll(cx);
        cx.notify()
    }
    pub(super) fn remote_filter(&mut self) {
        let text = &self.tools.pages[&Remote].text;
        let state = &mut self.tools.remote;
        state.armed = None;
        let screen = state.screen_mut();
        screen.held = None;
        if screen.lookup.as_deref().is_some_and(|s| s != text.trim()) {
            screen.additional.clear();
            screen.lookup = None;
        }
        screen.rebuild(text);
        self.reset_tool_position(Remote);
    }
    fn remote_fetch(&mut self, lookup: Option<String>, cx: &mut Context<Self>) {
        let session = &mut self.tools.remote;
        let Some(host) = session.host.clone() else {
            return;
        };
        if session.screen().pending.is_some() || !session.ready {
            return;
        }
        let token = Arc::new(());
        session.screen_mut().pending = Some(token.clone());
        session.error.clear();
        let view = session.view;
        let query = lookup.clone();
        let task = cx.background_executor().spawn(async move {
            anyhow::ensure!(
                stores::saved().contains(&host),
                "This connection changed. Reopen it from Storage."
            );
            backend::read(&host, view, query.as_deref())
        });
        cx.spawn(async move |browser, cx| {
            let result = task.await;
            let _ = browser.update(cx, |b, cx| {
                let session = &mut b.tools.remote;
                let active = session.view == view;
                let screen = &mut session.screens[view as usize];
                if !screen
                    .pending
                    .as_ref()
                    .is_some_and(|t| Arc::ptr_eq(t, &token))
                {
                    return;
                }
                screen.pending = None;
                let text = if active {
                    b.tools.pages[&Remote].text.clone()
                } else {
                    screen.query.clone()
                };
                if lookup.as_ref().is_some_and(|s| s != text.trim()) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(data) => {
                        let first = screen.updated.is_none();
                        session.add_sample(view, data, lookup);
                        let screen = &mut session.screens[view as usize];
                        screen.rebuild(&text);
                        let next = Instant::now()
                            + Duration::from_millis(match view {
                                View::Processes if first => 1050,
                                View::Processes => 2500,
                                View::Services => 15000,
                                View::Packages => 180000,
                            });
                        screen.next = Some(next);
                        if active {
                            if screen.selected.is_none() {
                                session.armed = None;
                            }
                            session.timer.due = screen.next;
                        }
                    }
                    Err(e) if active => {
                        session.error = format!("{e:#}");
                        session.paused = true;
                        session.armed = None;
                    }
                    Err(_) => return,
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn remote_poll(&mut self, cx: &mut Context<Self>) {
        let session = &mut self.tools.remote;
        if session.ready
            && !session.paused
            && session.screen().pending.is_none()
            && session.host.is_some()
            && session.timer.ready(Remote, cx)
        {
            self.remote_fetch(None, cx);
        }
    }
    fn remote_refresh(&mut self, cx: &mut Context<Self>) {
        let session = &mut self.tools.remote;
        if session.screen().pending.is_some() {
            return;
        }
        if session.host.is_none() {
            session.host = self
                .volumes
                .iter()
                .filter_map(|v| v.store.clone())
                .find(|s| s.ssh() && s.key() == session.key)
        }
        session.ready = session.host.is_some();
        session.paused = false;
        session.reset_read();
        self.remote_poll(cx);
        cx.notify()
    }
    fn remote_lookup(&mut self, cx: &mut Context<Self>) {
        let q = self.tools.pages[&Remote].text.trim();
        if self.tools.remote.view == View::Packages && q.len() >= 2 {
            self.remote_fetch(Some(q.to_owned()), cx)
        }
    }
    pub(super) fn remote_complete(&mut self, status: String, cx: &mut Context<Self>) {
        let session = &mut self.tools.remote;
        if !session.changing {
            return;
        }
        session.changing = false;
        session.pending_job = None;
        for screen in &mut session.screens {
            screen.next = None;
            screen.pending = None;
        }
        session.note = status;
        session.timer.reset();
        session.armed = None;
        cx.notify();
    }
    fn remote_action(&mut self, change: Change, stamp: Option<Stamp>, cx: &mut Context<Self>) {
        let session = &mut self.tools.remote;
        if session.changing || !session.ready || !session.error.is_empty() {
            return;
        }
        let Some(host) = session.host.as_ref() else {
            return;
        };
        let Some(r) = session.selected() else { return };
        if r.change(host, &session.screen().data, change.action)
            .ok()
            .as_ref()
            != Some(&change)
        {
            return;
        }
        let Some(stamp) = stamp else {
            Armed::set(self, change, |s| &mut s.tools.remote.armed, cx);
            return;
        };
        let title = format!("{} on {}   {}", change.action.label(), host.label, r.name);
        let host = host.clone();
        if Armed::accept(&mut session.armed, stamp) != Some(change.clone()) {
            return;
        }
        session.changing = true;
        session.pending_job = None;
        session.note.clear();
        self.start_reviewed(
            Remote,
            move || {
                anyhow::ensure!(
                    stores::saved().contains(&host),
                    "The saved connection changed"
                );
                let plan = change.plan(&host)?;
                crate::transfers::submit(Remote, title, plan, None).map(|(id, _)| id)
            },
            cx,
        );
    }
    fn remote_choose(&mut self, idx: usize, cx: &mut Context<Self>) {
        let s = &mut self.tools.remote;
        let Some(record) = s.screen().row(idx) else {
            return;
        };
        let target = record.target.clone();
        s.armed = None;
        s.screen_mut().selected = Some(target);
        self.scroll_tool_to(Remote, idx);
        cx.notify()
    }
    pub(super) fn remote_escape(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let session = &mut self.tools.remote;
        if session.armed.take().is_some() || session.screen_mut().selected.take().is_some() {
            cx.notify();
            return true;
        }
        if let Some((view, text)) = session.from.take() {
            self.remote_switch(view, Some(text), w, cx);
            self.tools.remote.from = None;
            return true;
        }
        false
    }
    pub(super) fn remote_key(
        &mut self,
        key: &str,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let s = &self.tools.remote;
        let screen = s.screen();
        match key {
            "up" | "down" | "pagedown" | "pageup" if !screen.order.is_empty() => {
                let at = screen.selected.as_ref().and_then(|target| {
                    screen
                        .order
                        .iter()
                        .position(|i| screen.record(*i).is_some_and(|r| r.target == *target))
                });
                let offset = match key {
                    "up" => -1,
                    "down" => 1,
                    "pageup" => -12,
                    _ => 12,
                };
                let idx = at.map_or(0, |i| {
                    i.saturating_add_signed(offset).min(screen.order.len() - 1)
                });
                self.remote_choose(idx, cx)
            }
            "f5" => self.remote_refresh(cx),
            "enter"
                if s.view == View::Packages
                    && !self.tools.pages[&Remote].text.trim().is_empty() =>
            {
                self.remote_lookup(cx)
            }
            _ => return false,
        }
        true
    }
}
impl Browser {
    pub(super) fn remote_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let session = &self.tools.remote;
        let view = session.view;
        let p = palette();
        let page = &self.tools.pages[&Remote];
        let screen = session.screen();
        let mut top = bar().gap_1();
        let Some(host) = &session.host else {
            return col().child(empty_note(
                "Reopen the computer from Storage to connect over SSH.",
            ));
        };
        let caption = host
            .address()
            .ok()
            .map(|a| {
                let login = if a.user.is_empty() {
                    String::new()
                } else {
                    format!("{}@", a.user)
                };
                let port = a.port.map_or_else(String::new, |p| format!(":{p}"));
                format!("{login}{}{port}", a.host)
            })
            .unwrap_or_else(|| host.label.clone());
        let hint = caption.clone();
        let color = if p.light { 0x15568e } else { 0x78c3ff };
        let host_badge = row()
            .id("remote-connection")
            .px_2()
            .min_w_0()
            .h(dp(25.))
            .rounded(dp(5.))
            .bg(self.tint())
            .gap_1()
            .max_w(dp((width * 0.3).clamp(116., 300.)))
            .child(icon("server", 15., color))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(text_dp(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(color))
                    .child(caption),
            )
            .when(host.read_only, |d| d.child(icon("shield-lock", 14., color)))
            .tooltip(move |w, cx| {
                gpui::component::tooltip::Tooltip::new(format!("SSH    {hint}")).build(w, cx)
            });
        let file_path = self
            .volumes
            .iter()
            .find(|v| v.store.as_ref() == Some(host))
            .and_then(|v| v.path.clone());
        let file_host = host.clone();
        top = top
            .child(host_badge)
            .child(
                glyph("remote-files", "folder-open", "Open the saved folder").on_activate(
                    cx.listener(move |s, _, w, cx| {
                        if let Some(path) = &file_path {
                            s.reveal_path(path.clone(), true, w, cx)
                        } else {
                            s.store_editor(Some(file_host.clone()), false, true, w, cx)
                        }
                    }),
                ),
            )
            .child(panel_input(&page.input))
            .when(view == View::Packages && width >= 500., |d| {
                let enabled = page.text.trim().len() >= 2
                    && session.ready
                    && session.screen().pending.is_none();
                d.child(
                    action("ssh-find", "Search repositories", false)
                        .when(!enabled, |d| d.opacity(0.45))
                        .when(enabled, |d| {
                            d.on_activate(cx.listener(|s, _, _, cx| s.remote_lookup(cx)))
                        }),
                )
            })
            .when(session.ready && view != View::Packages, |d| {
                d.child(
                    glyph(
                        "remote-live",
                        if session.paused {
                            "play-circle"
                        } else {
                            "pause"
                        },
                        if session.paused {
                            "Resume updates"
                        } else {
                            "Pause updates"
                        },
                    )
                    .on_activate(cx.listener(|s, _, _, cx| {
                        if s.tools.remote.paused {
                            s.remote_refresh(cx)
                        } else {
                            s.tools.remote.paused = true;
                            cx.notify()
                        }
                    })),
                )
            })
            .child(
                glyph("remote-refresh", "refresh-cw", "Refresh    F5")
                    .on_activate(cx.listener(|s, _, _, cx| s.remote_refresh(cx))),
            );
        let mut tabs = row()
            .gap_1()
            .px_1()
            .h(dp(33.))
            .items_end()
            .flex_shrink_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(p.line));
        for (tab, icon_name) in [
            (View::Processes, "pulse"),
            (View::Services, "server"),
            (View::Packages, "layers"),
        ] {
            tabs = tabs.child(
                view_tab(
                    ("ssh-view", tab as usize),
                    tab.title(),
                    if width > 446. { icon_name } else { "" },
                    tab == view,
                )
                .on_activate(cx.listener(move |s, _, w, cx| {
                    if tab != s.tools.remote.view {
                        s.remote_switch(tab, None, w, cx)
                    }
                })),
            );
        }
        tabs = tabs.child(div().flex_1()).when(width > 462., |d| {
            d.child(
                small(if host.read_only {
                    "Read only"
                } else if session.paused {
                    "Paused"
                } else {
                    ""
                })
                .mb_1(),
            )
            .child(small(screen.order.len().to_string()).mx_2().mb_1())
        });
        let mut panel = col().child(top).child(tabs);
        if !session.ready {
            return panel.child(
                row().px_3().py_3().gap_2().child(
                    action("ssh-reconnect", "Reconnect over SSH", true)
                        .on_activate(cx.listener(|s, _, _, cx| s.remote_refresh(cx))),
                ),
            );
        }
        if view == View::Processes {
            panel = panel.child(session.charts(width))
        }
        if !session.error.is_empty() {
            panel = panel.child(
                bar()
                    .child(icon("alert", 16., p.soft))
                    .child(
                        div()
                            .flex_1()
                            .text_size(text_dp(12.))
                            .child(session.error.clone()),
                    )
                    .child(
                        action("remote-retry", "Retry", true)
                            .on_activate(cx.listener(|s, _, _, cx| s.remote_refresh(cx))),
                    ),
            )
        }
        panel = panel.child(self.remote_header(width, cx));
        if screen.order.is_empty() {
            let text = if session.screen().pending.is_some() {
                "Loading from host…"
            } else if !session.error.is_empty() {
                ""
            } else if view == View::Packages && screen.lookup.is_none() && page.text.len() >= 2 {
                "Press Enter to search the host’s repositories."
            } else if screen.updated.is_none() {
                "Waiting for a sample"
            } else {
                "No matching items"
            };
            panel = panel.child(empty_note(text).flex_1());
        } else {
            panel = panel.child(self.tool_list(
                Remote,
                screen.order.len(),
                cx,
                move |s, i, _, cx| s.remote_row(i, width, cx),
            ))
        }
        if let Some(job) = self.job_link(Remote, cx) {
            panel = panel.child(job)
        }
        if let Some(record) = session.selected() {
            let mut description = row().gap_2().flex_1().overflow_hidden().child(
                div()
                    .text_size(text_dp(12.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(record.name.clone()),
            );
            if view == View::Processes && record.detail.ends_with(".service") {
                let name = record.detail.clone();
                description = description.child(
                    action("host-service", name.clone(), false)
                        .child(icon("chevron-right", 13., p.soft))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            s.remote_switch(View::Services, Some(name.clone()), w, cx)
                        })),
                );
            } else if view == View::Services {
                let name = record.name.clone();
                description = description.child(
                    action("host-processes", "Processes", false)
                        .child(icon("chevron-right", 13., p.soft))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            s.remote_switch(View::Processes, Some(name.clone()), w, cx)
                        })),
                );
            } else if let Subject::Package { id, .. } = &record.target
                && id != &record.name
            {
                description = description.child(small(id.clone()).truncate())
            }
            let mut actions = row().gap_1().flex_shrink_0();
            if !session.changing
                && session.error.is_empty()
                && self.tools.downloads.current(Remote).is_none()
            {
                for op in record.actions(host, &screen.data) {
                    let Ok(change) = record.change(host, &screen.data, op) else {
                        continue;
                    };
                    let stamp = session
                        .armed
                        .as_ref()
                        .filter(|a| a.value == change)
                        .map(|a| a.stamp);
                    let hint = format!("{} {} on {}", op.label(), record.name, host.label);
                    actions = actions.child(confirm::button(
                        ("remote-action", op as usize),
                        op.label(),
                        hint,
                        op.dangerous(),
                        false,
                        stamp,
                        cx,
                        move |s, stamp, cx| s.remote_action(change.clone(), stamp, cx),
                    ));
                }
            }
            if width < 540. {
                panel = panel
                    .child(bar().child(description))
                    .child(bar().child(actions))
            } else {
                panel = panel.child(bar().child(description).child(actions))
            }
        }
        if !session.note.is_empty() {
            panel =
                panel.child(
                    bar()
                        .child(small(session.note.clone()).flex_1().truncate())
                        .child(glyph("clear-remote-note", "x", "Dismiss").on_activate(
                            cx.listener(|s, _, _, cx| {
                                s.tools.remote.note.clear();
                                cx.notify()
                            }),
                        )),
                )
        }
        panel
    }
}
