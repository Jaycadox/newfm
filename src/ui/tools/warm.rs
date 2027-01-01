//! One-shot preparation. The parked renderer hands its completed work to
//! the browser in the same process. A cold launch starts after first paint.
//! No idle polling, off-screen widgets or UI-thread filesystem probes.
use super::*;
use async_channel::{Receiver, bounded};

/// At most one publication per producer. Dropping a slot before its timer
/// fires cancels it. No worker ever holds a lock that a click must wait for.
pub(super) struct Slot<T>(Option<Receiver<T>>);
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T: Send + 'static> Slot<T> {
    pub fn start(&mut self, delay: u64, cx: &App, f: impl FnOnce() -> Option<T> + Send + 'static) {
        if self
            .0
            .as_ref()
            .is_some_and(|rx| !rx.is_closed() || !rx.is_empty())
        {
            return;
        }
        let (tx, rx) = bounded(1);
        self.0 = Some(rx);
        let wait = cx.background_executor().timer(Duration::from_millis(delay));
        cx.background_executor()
            .spawn(async move {
                wait.await;
                if !tx.is_closed()
                    && let Some(value) = f()
                {
                    let _ = tx.try_send(value);
                }
            })
            .detach()
    }
    pub fn join(&mut self) -> Option<Receiver<T>> {
        self.0.take()
    }
    pub fn put(&mut self, value: T) {
        let (tx, rx) = bounded(1);
        let _ = tx.try_send(value);
        self.0 = Some(rx);
    }
    pub fn cancel(&mut self) {
        self.0 = None;
    }
}

#[derive(Default)]
pub(crate) struct Warm {
    pub(super) index: Slot<search::Cached>,
}
impl Global for Warm {}

impl Warm {
    pub(crate) fn standby(cx: &mut App) {
        let mut warm = Self::default();
        warm.prime(true, &[], cx);
        cx.set_global(warm)
    }
    fn prime(&mut self, parked: bool, opened: &[Kind], cx: &App) {
        // Bind to the current service generation just after activation.
        // A parked renderer can outlive clearing the index or a drive change.
        if !parked && !opened.iter().any(|k| matches!(k, Search | Usage)) {
            self.index.start(5, cx, search::Cached::load);
        }
    }
}
impl Browser {
    pub(crate) fn prepare_tools(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if cx.has_global::<Warm>() {
            self.tools.warm = cx.remove_global::<Warm>();
        }
        if !self.settings.system_index {
            self.tools.warm.index.cancel();
        }
        let view = cx.weak_entity();
        w.on_next_frame(move |_, cx| {
            let _ = view.update(cx, |s, cx| {
                let opened = s.tools.pages.keys().copied().collect::<Vec<_>>();
                s.tools.warm.prime(false, &opened, cx);
                if !s.settings.system_index {
                    s.tools.warm.index.cancel();
                }
            });
        });
    }
}

impl Browser {
    pub(super) fn trace_tool_draw(&self, k: Kind) {
        let p = &self.tools.pages[&k];
        let Some(start) = p.first_draw.take() else {
            return;
        };
        let count = match k {
            Search | Usage => p.report.visible_rows(),
            _ => return,
        };
        eprintln!(
            "NewFM first tool draw {k:?} rows={count} us={}",
            start.elapsed().as_micros()
        );
    }
}
