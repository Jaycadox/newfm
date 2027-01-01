//! One-shot preparation. The parked renderer hands its completed work to
//! the browser in the same process. A cold launch starts after first paint.
//! No idle polling, off-screen widgets or UI-thread filesystem probes.
use super::*;
use async_channel::{Receiver, bounded};

/// At most one publication per producer. Dropping a slot before its timer
/// fires cancels it. No worker ever holds a lock that a click must wait for.
struct Flight<T> {
    result: Receiver<T>,
    wake: Option<async_channel::Sender<()>>,
}
pub(super) struct Slot<T>(Option<Flight<T>>, Option<T>);
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(None, None)
    }
}
impl<T: Send + 'static> Slot<T> {
    pub fn start(&mut self, delay: u64, cx: &App, f: impl FnOnce() -> Option<T> + Send + 'static) {
        if self.1.is_some()
            || self
                .0
                .as_ref()
                .is_some_and(|f| !f.result.is_closed() || !f.result.is_empty())
        {
            return;
        }
        let (tx, rx) = bounded(1);
        let (wake, go) = bounded(1);
        self.0 = Some(Flight {
            result: rx,
            wake: Some(wake.clone()),
        });
        let wait = cx.background_executor().timer(Duration::from_millis(delay));
        cx.background_executor()
            .spawn(async move {
                wait.await;
                let _ = wake.try_send(());
            })
            .detach();
        cx.background_executor()
            .spawn(async move {
                let _ = go.recv().await;
                if tx.is_closed() {
                    return;
                }
                let timing = std::env::var_os("NEWFM_TIMING").map(|_| Instant::now());
                let ready = f();
                if let Some(start) = timing {
                    eprintln!(
                        "NewFM preparation {} ready={} us={}",
                        std::any::type_name::<T>(),
                        ready.is_some(),
                        start.elapsed().as_micros()
                    )
                }
                if let Some(value) = ready {
                    let _ = tx.try_send(value);
                }
            })
            .detach()
    }
    pub fn take(&mut self) -> Option<T> {
        self.1
            .take()
            .or_else(|| self.0.take()?.result.try_recv().ok())
    }
    pub fn ready(&mut self) -> Option<&T> {
        if self.1.is_none() {
            self.1 = Some(self.0.as_ref()?.result.try_recv().ok()?);
            self.0 = None;
        }
        self.1.as_ref()
    }
    pub fn join(&mut self) -> Option<Receiver<T>> {
        if let Some(value) = self.1.take() {
            let (tx, rx) = bounded(1);
            let _ = tx.try_send(value);
            return Some(rx);
        }
        let f = self.0.take()?;
        // A click before the timer fires promotes the existing job.
        if let Some(wake) = f.wake {
            let _ = wake.try_send(());
        }
        Some(f.result)
    }
    pub fn put(&mut self, value: T) {
        self.0 = None;
        self.1 = Some(value);
    }
    pub fn cancel(&mut self) {
        self.0 = None;
        self.1 = None;
    }
}

#[derive(Default)]
pub(crate) struct Warm {
    pub(super) index: Slot<search::Cached>,
    pub(super) processes: Slot<Arc<crate::monitor::Snapshot>>,
    pub(super) units: Slot<services::Prepared>,
    pub(super) wine: Slot<windows::Prepared>,
    pub(super) packages: Slot<software::Prepared>,
}
impl Global for Warm {}

impl Warm {
    pub(crate) fn standby(table: crate::steam::table::Table, cx: &mut App) {
        let mut warm = Self::default();
        warm.prime(true, &[], table, cx);
        cx.set_global(warm)
    }
    fn prime(
        &mut self,
        parked: bool,
        opened: &[Kind],
        table: crate::steam::table::Table,
        cx: &App,
    ) {
        if !opened.contains(&Software) {
            self.packages
                .start(if parked { 415 } else { 95 }, cx, software::Prepared::load);
        }
        if !opened.contains(&Windows) {
            self.wine.start(if parked { 335 } else { 65 }, cx, move || {
                windows::Prepared::load(table)
            })
        }
        if !parked && !opened.contains(&Tasks) {
            self.processes.start(35, cx, tasks::initial_sample)
        }
        if !opened.contains(&Services) {
            self.units
                .start(if parked { 310 } else { 48 }, cx, services::Prepared::load);
        }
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
        if let Some(k) = self.applications.standalone {
            // An application window has no tool strip. Avoid keeping
            // speculative snapshots of the other five applications in it.
            let warm = &mut self.tools.warm;
            if k != Software {
                warm.packages.cancel()
            }
            if k != Windows {
                warm.wine.cancel()
            }
            if k != Services {
                warm.units.cancel()
            }
            return;
        }
        let view = cx.weak_entity();
        w.on_next_frame(move |_, cx| {
            let _ = view.update(cx, |s, cx| {
                let opened = s.tools.pages.keys().copied().collect::<Vec<_>>();
                s.tools.warm.prime(false, &opened, s.settings.library, cx);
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
            Tasks => self.tools.tasks.visible_rows(),
            Services => self.tools.services.visible_rows(),
            Windows => self.tools.wine.visible_rows(),
            Software => self.tools.software.visible_rows(),
            _ => return,
        };
        eprintln!(
            "NewFM first tool draw {k:?} rows={count} us={}",
            start.elapsed().as_micros()
        );
    }
}

/// Never execute a project's PATH override just because a folder opened.
/// Explicit user requests continue to use their configured programs.
pub(super) fn host_program(name: &str) -> bool {
    #[cfg(feature = "ui-test")]
    if std::env::var_os("NEWFM_TEST_WARM").is_some() {
        return true;
    }
    use std::os::unix::fs::MetadataExt;
    let Some(path) = crate::runner::executable(name) else {
        return false;
    };
    let Some(dir) = path.parent() else {
        return false;
    };
    [
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
        "/run/current-system/sw/bin",
    ]
    .iter()
    .any(|p| dir == std::path::Path::new(p))
        && std::fs::metadata(path)
            .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0)
}
