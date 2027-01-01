//! One read for both Startup and Services. Loading the boot report never
//! blocks the live inventory or delays rendering desktop entries.
use super::*;
use crate::units::{self, Manager, boot};
use std::path::Path;

#[derive(Default)]
pub(super) struct Timings {
    loading: bool,
    read: Option<Instant>,
    pub rows: Vec<boot::Activation>,
    by_name: HashMap<Manager, HashMap<String, u64>>,
}

impl Timings {
    pub(super) fn apply(&self, entries: &mut [units::Unit]) {
        for u in entries {
            u.activation = self.get(u.manager, &u.name);
        }
    }
    pub(super) fn get(&self, manager: Manager, name: &str) -> Option<u64> {
        self.by_name.get(&manager)?.get(name).copied()
    }
    pub(super) fn desktop(&self, path: &Path) -> Option<u64> {
        self.get(Manager::User, &boot::desktop_service(path)?)
    }
}

impl Browser {
    pub(super) fn load_timings(&mut self, force: bool, cx: &mut Context<Self>) {
        let t = &mut self.tools.timings;
        if t.loading
            || (!force
                && t.read
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(300)))
        {
            return;
        }
        t.loading = true;
        let job = cx.background_executor().spawn(async { boot::read() });
        cx.spawn(async move |view, cx| {
            let rows = job.await;
            let _ = view.update(cx, |s, cx| {
                let t = &mut s.tools.timings;
                t.read = Some(Instant::now());
                t.loading = false;
                t.by_name.clear();
                t.rows = rows;
                for r in &t.rows {
                    t.by_name
                        .entry(r.manager)
                        .or_default()
                        .insert(r.name.clone(), r.micros);
                }
                s.apply_timings();
                cx.notify();
            });
        })
        .detach();
    }
}

pub(super) const HINT: &str = "Time spent activating this service. Services can start in parallel, so this is not added boot delay.";
pub(super) fn badge(us: u64) -> Div {
    let color = if us >= 2_000_000 {
        0xe47863
    } else if us >= 300_000 {
        0xe3aa59
    } else {
        0x55bc9b
    };
    let w = ((us as f32 / 10_000.).ln_1p() / 7.).clamp(0.035, 1.);
    row()
        .gap_1()
        .w(dp(92.))
        .h(dp(23.))
        .justify_end()
        .flex_shrink_0()
        .child(
            div()
                .w(dp(31.))
                .h(dp(4.))
                .rounded_sm()
                .bg(rgb(palette().line))
                .child(div().w(relative(w)).h_full().rounded_sm().bg(rgb(color))),
        )
        .child(
            div()
                .w(dp(56.))
                .truncate()
                .text_size(text_dp(12.))
                .text_right()
                .text_color(rgb(palette().text))
                .child(boot::duration(us)),
        )
}
