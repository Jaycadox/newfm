//! The saved checkpoint and journal are disposable. Live queries and
//! separately requested slow-volume snapshots keep their existing lifetimes.
use super::*;

#[derive(Default)]
pub(in crate::ui::tools) struct Storage {
    size: u64,
    progress: Option<catalog::ScanProgress>,
    busy: bool,
    error: Option<String>,
    ticket: Arc<()>,
    revision: u64,
}
impl Browser {
    fn index_tile_visible(&self) -> bool {
        !self.settings.setup_dismissed && self.prewarm.enabled && self.settings.system_index
    }

    pub(crate) fn watch_index_size(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.tools.retention;
        state.ticket = Arc::new(());
        let ticket = Arc::downgrade(&state.ticket);
        if self.dialog != Some(Cmd::Settings) && !self.index_tile_visible() {
            self.tools.retention.progress = None;
            return;
        }
        cx.spawn(async move |view, cx| {
            let mut idle = 0u8;
            while ticket.strong_count() > 0 {
                let Ok(Some((revision, settings))) = view.read_with(cx, |s, _| {
                    let settings = s.dialog == Some(Cmd::Settings);
                    (settings || s.index_tile_visible())
                        .then_some((s.tools.retention.revision, settings))
                }) else {
                    break;
                };
                let (size, progress) = cx
                    .background_executor()
                    .spawn(async { (catalog::saved_size(), catalog::scan_progress()) })
                    .await;
                if ticket.strong_count() == 0 {
                    break;
                }
                let _ = view.update(cx, |s, cx| {
                    let state = &mut s.tools.retention;
                    if !state.busy
                        && revision == state.revision
                        && (size != state.size || progress != state.progress)
                    {
                        state.size = size;
                        state.progress = progress;
                        cx.notify();
                    }
                });
                idle = if progress.is_some() {
                    0
                } else {
                    idle.saturating_add(1)
                };
                // A service started from Quick setup may need a few seconds
                // to acquire the lock. Stop polling after its initial build.
                if !settings && (idle >= 18 || (idle >= 4 && size > 0)) {
                    break;
                }
                let ms = if idle < 4 { 300 } else { 2000 };
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
            }
        })
        .detach();
    }

    pub(in crate::ui) fn scan_meter(&self) -> Option<Div> {
        if !self.settings.system_index {
            return None;
        }
        let scan = self.tools.retention.progress?;
        let count = match scan.items {
            0..=9999 => scan.items.to_string(),
            10000..=999999 => format!("{}k", scan.items / 1000),
            _ => format!("{:.1}M", scan.items as f64 / 1e6),
        };
        let title = if scan.saving {
            "Saving index".into()
        } else {
            format!("Indexing {count}")
        };
        let eta = scan.eta().map(|d| {
            let seconds = d.as_millis().div_ceil(1000);
            match seconds {
                0..60 => format!("~{seconds}s left"),
                60..3600 => format!("~{}m left", seconds.div_ceil(60)),
                _ => format!("~{}h left", seconds.div_ceil(3600)),
            }
        });
        let bar = match scan.fraction() {
            Some(fraction) => meter(fraction, self.accent(), 3.),
            None => div()
                .w_full()
                .h(dp(3.))
                .bg(rgb(palette().meter))
                .rounded(dp(2.))
                .relative()
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .h_full()
                        .w(relative(0.22))
                        .left(relative((scan.elapsed_ms % 3000) as f32 / 3000. * 0.78))
                        .bg(rgb(self.accent())),
                ),
        };
        Some(
            col()
                .w_full()
                .justify_center()
                .gap(dp(1.))
                .child(
                    row()
                        .gap_1()
                        .child(small(title).flex_1().truncate())
                        .children(eta.map(small)),
                )
                .child(bar),
        )
    }
    pub(in crate::ui) fn index_busy(&self) -> bool {
        self.tools.retention.busy
    }
    pub(in crate::ui) fn index_controls(&self, cx: &Context<Self>) -> Div {
        let state = &self.tools.retention;
        let size = state.size;
        let mut d = row().gap_1().flex_shrink_0();
        if let Some(meter) = self.scan_meter() {
            d = d.child(meter.w(dp(153.)).mr_1());
        }
        if let Some(error) = state.error.clone() {
            d = d.child(
                div()
                    .id("index-storage-error")
                    .child(icon("alert", 14., 0xe69b59))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(error.clone()).build(w, cx)
                    }),
            );
        }
        if size > 0 {
            let hint = format!("Clear the saved index ({size} bytes). Open tabs stay live.");
            let clear = glyph("forget-system-index", "trash-2", hint)
                .when(state.busy, |d| d.opacity(0.5))
                .when(!state.busy, |d| {
                    d.on_release(cx.listener(|s, _, _, cx| s.change_index(false, cx)))
                });
            d = d.child(small(bytes(size))).child(clear);
        }
        d
    }
    pub(in crate::ui) fn toggle_index(&mut self, cx: &mut Context<Self>) {
        if self.index_busy() {
            return;
        }
        self.settings.system_index = !self.settings.system_index;
        if let Err(e) = self.preferences.save(&self.settings) {
            self.settings.system_index = !self.settings.system_index;
            self.tools.retention.error = Some(format!("Could not save this setting. {e}"));
            cx.notify();
            return;
        }
        self.change_index(self.settings.system_index, cx);
    }
    fn change_index(&mut self, enable: bool, cx: &mut Context<Self>) {
        let storage = &mut self.tools.retention;
        if storage.busy {
            return;
        }
        storage.busy = true;
        self.tools.warm.index.cancel();
        for p in self.tools.pages.values_mut() {
            p.report.generation = None;
        }
        storage.error = None;
        storage.revision = storage.revision.wrapping_add(1);
        let work = cx.background_executor().spawn(async move {
            let result = if enable {
                catalog::Generation::begin(true).map(|_| ())
            } else {
                catalog::forget()
            };
            if result.is_ok() {
                crate::service::index_changed();
            }
            (result, catalog::saved_size())
        });
        cx.spawn(async move |view, cx| {
            let (result, size) = work.await;
            let _ = view.update(cx, |s, cx| {
                let state = &mut s.tools.retention;
                state.busy = false;
                state.progress = None;
                state.revision = state.revision.wrapping_add(1);
                state.size = size;
                state.error = result.err().map(|e| format!("{e:#}"));
                let root = catalog::system_root();
                if enable
                    && state.error.is_none()
                    && let Some(key) = [Search, Usage]
                        .into_iter()
                        .find(|k| s.tools.pages.get(k).is_some_and(|p| p.report.root == root))
                {
                    s.scan_index(key, root, false, true, cx);
                } else if !enable && size == 0 {
                    for p in s.tools.pages.values_mut().filter(|p| p.report.root == root) {
                        if p.report.status == "Saved index" {
                            p.report.status.clear();
                        }
                    }
                }
                s.watch_index_size(cx);
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }
}
