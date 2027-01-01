//! Suggestions stay outside the focus stack. Opening or selecting a file
//! cannot accept a prompt that arrived while the user was typing.
use super::*;
use crate::runner::overrides::{self, Candidate, Stamp};
#[derive(Default)]
pub(crate) struct Inbox {
    seen: VecDeque<(PathBuf, Stamp)>,
    pending: VecDeque<Candidate>,
    copies: VecDeque<(PathBuf, Instant)>,
}
impl Browser {
    pub(super) fn mod_suggestions(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.suggest_wine_mods = on;
        if !on {
            self.mods = Inbox::default()
        }
        self.watch_visible();
        self.persist(cx);
    }
    pub(in crate::ui) fn mod_copying(&mut self, p: PathBuf) {
        if self.mods.copies.len() >= 16 {
            self.mods.copies.pop_front();
        }
        self.mods.copies.push_back((p, Instant::now()));
    }
    pub(crate) fn mod_candidates(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.settings.suggest_wine_mods || paths.is_empty() {
            return;
        }
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let found = cx
                .background_executor()
                .spawn(async move {
                    let policy = prefetch::Metadata::snapshot();
                    paths
                        .into_iter()
                        .take(32)
                        .filter_map(|p| overrides::suggest(&p, &policy))
                        .collect::<Vec<_>>()
                })
                .await;
            if found.is_empty() {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                if !s.settings.suggest_wine_mods {
                    return;
                }
                let v = &mut s.mods;
                v.copies
                    .retain(|(_, t)| t.elapsed() < Duration::from_secs(1800));
                for file in found {
                    if v.seen
                        .iter()
                        .any(|(p, stamp)| p == &file.path && stamp == &file.stamp)
                    {
                        continue;
                    }
                    v.seen.push_back((file.path.clone(), file.stamp.clone()));
                    if v.seen.len() > 96 {
                        v.seen.pop_front();
                    }
                    if let Some(i) = v.copies.iter().position(|(p, _)| p == &file.path) {
                        v.copies.remove(i);
                        continue;
                    }
                    v.pending.retain(|f| f.path != file.path);
                    if v.pending.len() < 12 {
                        v.pending.push_back(file);
                    }
                }
                if !v.pending.is_empty() {
                    cx.notify()
                }
            });
        })
        .detach()
    }
    pub(super) fn mod_notice(&self, w: &Window, cx: &Context<Self>) -> Option<Div> {
        if self.workspace.main != w.window_handle().window_id()
            || self.dialog.is_some()
            || self.tools.has_sheet()
            || self.busy
            || self.context_menu.is_some()
            || self.app_window(w).is_some()
        {
            return None;
        }
        let file = self.mods.pending.front()?;
        let current = file.clone();
        let decline = current.clone();
        let pending = self.mods.pending.len();
        let path = file.path.display().to_string();
        let tone = palette();
        let dismiss = move |s: &mut Self, cx: &mut Context<Self>| {
            if s.mods.pending.front() == Some(&decline) {
                s.mods.pending.pop_front();
                cx.notify()
            }
        };
        let plain = |name: &'static str, text: &'static str| {
            tools::action(name, text, false)
                .h(dp(26.))
                .px_2()
                .text_color(rgb(tone.soft))
                .hover(|d| d.bg(rgb(tone.hover)).text_color(rgb(tone.text)))
        };
        Some(
            col()
                .absolute()
                .bottom(dp(12.))
                .left(dp(12.))
                .w(dp(338.))
                .max_w_full()
                .occlude()
                .p_3()
                .gap_2()
                .shadow_lg()
                .rounded_lg()
                .border_1()
                .border_color(rgb(tone.line))
                .bg(rgb(tone.side))
                .text_size(text_dp(12.))
                .child(
                    row()
                        .gap_2()
                        .child(icon("application", 16., tone.accent))
                        .child(
                            div()
                                .id("mod-candidate")
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(format!("Use {} with Wine?", label(&file.path)))
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(path.clone())
                                        .build(w, cx)
                                }),
                        )
                        .when(pending > 1, |d| d.child(small(format!("+{}", pending - 1)))),
                )
                .child(
                    div()
                        .text_color(rgb(tone.soft))
                        .child("Some Windows mods need a DLL override to load in Wine or Proton."),
                )
                .child(
                    row()
                        .gap_1()
                        .child(
                            plain("mod-never", "Don’t ask again").on_release(
                                cx.listener(|s, _, _, cx| s.mod_suggestions(false, cx)),
                            ),
                        )
                        .child(div().flex_1())
                        .child(
                            plain("mod-no", "No")
                                .on_release(cx.listener(move |s, _, _, cx| dismiss(s, cx))),
                        )
                        .child(
                            button("mod-review")
                                .w_auto()
                                .px_3()
                                .h(dp(26.))
                                .bg(rgb(tone.accent))
                                .text_color(rgb(0xffffff))
                                .child("Review…")
                                .on_release(cx.listener(move |s, _, w, cx| {
                                    if s.mods.pending.front() == Some(&current) {
                                        s.mods.pending.pop_front();
                                        s.mod_options(current.path.clone(), w, cx)
                                    }
                                })),
                        ),
                ),
        )
    }
}
