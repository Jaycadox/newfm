//! Settings, scheduling and user inactivity are shared by all surfaces of
//! this browser. Timers, renders and terminal output never count as input.
use super::*;
use crate::update::automatic::{self, Frequency, Mode, Policy};
use std::cell::Cell;

thread_local! {
    static LAST_INPUT: Cell<Instant> = Cell::new(Instant::now());
}
pub(crate) fn touched() {
    LAST_INPUT.set(Instant::now());
}
pub(super) fn last_check(status: &automatic::Status) -> String {
    if status.last_check > 0
        && let Ok(t) = i64::try_from(status.last_check)
        && let Some(checked) = chrono::DateTime::from_timestamp(t, 0)
    {
        let checked = checked.with_timezone(&chrono::Local);
        let today = chrono::Local::now().date_naive();
        return if checked.date_naive() == today {
            checked.format("Checked at %H:%M").to_string()
        } else {
            checked.format("Checked %e %b · %H:%M").to_string()
        };
    }
    "Scheduled".into()
}

fn elapsed() -> Duration {
    #[cfg(feature = "ui-test")]
    if std::env::var_os("NEWFM_TEST_RELEASE")
        .is_some_and(|d| PathBuf::from(d).join("idle-24h").is_file())
    {
        return automatic::IDLE;
    }
    LAST_INPUT.get().elapsed()
}

pub(super) fn observe(root: Div) -> Div {
    root.child(
        canvas(
            |_, _, _| (),
            |_, _, w, _| {
                macro_rules! input {
                    ($ty:ty) => {
                        w.on_mouse_event(|_: &$ty, phase, _, _| {
                            if phase == DispatchPhase::Capture {
                                touched();
                            }
                        })
                    };
                }
                input!(MouseDownEvent);
                input!(MouseUpEvent);
                input!(MouseMoveEvent);
                input!(ScrollEvent);
                input!(PinchEvent);
                input!(FileDropEvent);
            },
        )
        .absolute()
        .size(px(0.)),
    )
}

impl Browser {
    pub(crate) fn schedule_updates(&mut self, w: &Window, cx: &mut Context<Self>) {
        if let Err(e) = automatic::opened() {
            eprintln!("NewFM window tracking: {e:#}");
            return;
        }
        touched();
        let handle = w.window_handle();
        cx.spawn(async move |view, cx| {
            let mut delay = Duration::from_secs(1);
            loop {
                cx.background_executor().timer(delay).await;
                delay = Duration::from_secs(60);
                #[cfg(feature = "ui-test")]
                if std::env::var_os("NEWFM_TEST_RELEASE").is_some() {
                    delay = Duration::from_millis(350);
                }
                let Ok(generation) = view.read_with(cx, |b, _| b.updates.generation) else {
                    break;
                };
                let result = cx
                    .background_executor()
                    .spawn(async {
                        let policy = automatic::preferences().unwrap_or_default();
                        if policy.mode == Mode::Never {
                            return (policy, Default::default(), None);
                        }
                        if let Err(e) = automatic::wake(false) {
                            eprintln!("NewFM scheduled check: {e:#}");
                        }
                        (
                            policy,
                            automatic::status(),
                            update::cached(Format::current()),
                        )
                    })
                    .await;
                let (policy, status, ready) = result;
                let Ok(restart) = view.update(cx, |b, cx| {
                    let u = &mut b.updates;
                    if u.generation != generation || u.switching {
                        return false;
                    }
                    if u.policy != policy {
                        // A preference can change from another window while
                        // input tracking is off. Start its idle timer now.
                        touched();
                    }
                    if u.policy != policy || u.status != status {
                        u.policy = policy;
                        u.status = status;
                        cx.notify();
                    }
                    if let Some(item) = ready
                        && u.job.is_none()
                        && !u.busy
                        && (!u.verified || u.offer.as_ref() != Some(&item))
                    {
                        u.offer = Some(item);
                        u.verified = true;
                        cx.notify();
                    }
                    policy.may_restart(elapsed())
                        && u.verified
                        && u.job.is_none()
                        && !u.busy
                        && !b.busy
                        && !b.tools.busy()
                }) else {
                    break;
                };
                if !restart || !automatic::sole_browser() {
                    continue;
                }
                let source = cx
                    .background_executor()
                    .spawn(async { Source::detect().ok() })
                    .await;
                let _ = handle.update(cx, |_, w, cx| {
                    let _ = view.update(cx, |b, cx| {
                        if b.updates.generation != generation
                            || !policy.may_restart(elapsed())
                            || b.dialog.is_some_and(|d| d != Cmd::Settings)
                            || b.context_menu.is_some()
                            || b.properties.is_some()
                            || b.editor.is_some()
                            || b.editor_blocks_auto_update(cx)
                            || b.prewarm.busy
                            || b.busy
                            || b.pending.is_some()
                            || b.creation.is_some()
                            || b.transfer.is_some()
                            || b.tools.busy()
                            || b.archives.panel.is_some()
                            || b.panes.iter().flat_map(|p| &p.tabs).any(|tab| {
                                tab.access == admin::Access::Requesting
                                    || b.archives.find(&tab.path).is_some()
                            })
                            || b.tools.has_sheet()
                        {
                            return;
                        }
                        if let (Some(source), Some(item)) = (source, b.updates.offer.clone())
                            && source.writable
                            && b.updates.verified
                            && automatic::preferences().ok() == Some(policy)
                            && automatic::sole_browser()
                        {
                            touched();
                            b.updates.source = Some(source);
                            b.restart_install(Action::Apply(item), w, cx);
                        }
                    });
                });
            }
        })
        .detach();
    }

    fn change_updates(&mut self, edit: impl FnOnce(&mut Policy), cx: &mut Context<Self>) {
        touched();
        let result = (|| -> anyhow::Result<Policy> {
            let mut policy = automatic::preferences().unwrap_or_default();
            edit(&mut policy);
            automatic::set(policy)?;
            Ok(policy)
        })();
        match result {
            Ok(policy) => {
                self.updates.policy = policy;
                self.updates.generation += 1;
                self.updates.notice("");
                if policy.mode != Mode::Never {
                    cx.background_executor()
                        .spawn(async {
                            if let Err(e) = automatic::wake(false) {
                                eprintln!("NewFM scheduled check: {e:#}");
                            }
                        })
                        .detach();
                }
            }
            Err(e) => self.updates.failed(e),
        }
        cx.notify();
    }

    pub(in crate::ui) fn automatic_controls(
        &self,
        layout: ChoiceLayout,
        cx: &Context<Self>,
    ) -> Div {
        let policy = self.updates.policy;
        let enabled = policy.mode != Mode::Never;
        let installs = policy.mode == Mode::Apply;
        let mode = layout.line(
            Some("refresh-cw"),
            self.setting_label("Auto updates", enabled, cx,
                |s, _, cx| s.change_updates(|p| p.mode = Mode::Never, cx)),
            [(Mode::Never, "Never", "Only check when I ask."),
             (Mode::Download, "Download", "Download verified updates for this copy. Apply manually in Settings."),
             (Mode::Apply, "Download & apply", "Apply after the last window closes. The background service can also check while NewFM is closed.")]
                .map(|(value, label, tip)| segment(("auto-update", value as usize), label)
                    .when(value == Mode::Apply, |d| d.flex_grow(1.55))
                    .when(value == policy.mode, |d| d.bg(self.tint()))
                    .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip).build(w, cx))
                    .on_activate(cx.listener(move |s, _, _, cx| s.change_updates(|p| p.mode = value, cx)))),
        );
        let frequency = layout
            .line(
                None,
                self.setting_label(
                    "Check every",
                    enabled && policy.frequency != Frequency::default(),
                    cx,
                    |s, _, cx| s.change_updates(|p| p.frequency = Frequency::default(), cx),
                ),
                [
                    (Frequency::Hour, "Hour"),
                    (Frequency::Day, "Day"),
                    (Frequency::ThreeDays, "3 days"),
                    (Frequency::Week, "Week"),
                    (Frequency::Month, "Month"),
                ]
                .map(|(value, label)| {
                    segment(("update-frequency", value as usize), label)
                        .when(value == policy.frequency, |d| d.bg(self.tint()))
                        .when(!enabled, |d| d.cursor_default())
                        .when(enabled, |d| {
                            d.on_activate(cx.listener(move |s, _, _, cx| {
                                s.change_updates(|p| p.frequency = value, cx)
                            }))
                        })
                }),
            )
            .when(!enabled, |d| d.opacity(0.42));
        let on = policy.inactive;
        let inactive = dependent_setting(self.setting_label("Apply updates when inactive", installs && on, cx,
            |s, _, cx| s.change_updates(|p| p.inactive = false, cx)))
            .id("auto-update-inactive")
            .tooltip(|w,cx| gpui::component::tooltip::Tooltip::new(
                "Allow a restart after 24 hours without input. Wait for file operations and other open NewFM windows.").build(w,cx))
            .when(!installs, |d| d.opacity(0.42))
            .when(installs, |d| d.cursor_pointer().hover(|d| d.bg(rgb(palette().hover)))
                .on_activate(cx.listener(move |s, _, _, cx| s.change_updates(|p| p.inactive = !on, cx))))
            .child(small("After 24 hours"))
            .child(row().size(dp(16.)).justify_center().rounded(dp(3.)).border_1()
                .border_color(rgb(if on { self.accent() } else { palette().soft }))
                .when(on, |d| d.bg(self.tint()).child(icon("check", 14., self.accent()))));
        col()
            .flex_shrink_0()
            .child(mode)
            .child(frequency)
            .child(inactive)
    }
}
