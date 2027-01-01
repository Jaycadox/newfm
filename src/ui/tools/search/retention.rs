//! The saved checkpoint and journal are disposable. Live queries and
//! separately requested slow-volume snapshots keep their existing lifetimes.
use super::*;

#[derive(Default)]
pub(in crate::ui::tools) struct Storage {
    size: u64,
    busy: bool,
    error: Option<String>,
    ticket: Arc<()>,
    revision: u64,
}
impl Browser {
    pub(crate) fn watch_index_size(&mut self, cx: &mut Context<Self>) {
        self.tools.retention.ticket = Arc::new(());
        let ticket = Arc::downgrade(&self.tools.retention.ticket);
        cx.spawn(async move |view, cx| {
            while ticket.strong_count() > 0 {
                let Ok(Some(revision)) = view.read_with(cx, |s, _| {
                    (s.dialog == Some(Cmd::Settings)).then_some(s.tools.retention.revision)
                }) else {
                    break;
                };
                let size = cx
                    .background_executor()
                    .spawn(async { catalog::saved_size() })
                    .await;
                if ticket.strong_count() == 0 {
                    break;
                }
                let _ = view.update(cx, |s, cx| {
                    let state = &mut s.tools.retention;
                    if !state.busy && revision == state.revision && size != state.size {
                        state.size = size;
                        if s.dialog == Some(Cmd::Settings) {
                            cx.notify()
                        }
                    }
                });
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
    }
    pub(in crate::ui) fn index_busy(&self) -> bool {
        self.tools.retention.busy
    }
    pub(in crate::ui) fn index_controls(&self, cx: &Context<Self>) -> Div {
        let state = &self.tools.retention;
        let size = state.size;
        let mut d = row().gap_1().flex_shrink_0();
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
            let hint = format!(
                "Clear saved index · {size} bytes. Open tabs stay live. The next scan saves a new index."
            );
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
            self.tools.retention.error = Some(format!("Could not save preference · {e}"));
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
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }
}
