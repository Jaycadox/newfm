//! A checksum is an optional source comparison. The independent full
//! readback after flashing is unconditional and cannot be turned off.
use super::*;

#[derive(Default)]
pub(super) struct Check {
    pub(super) editing: bool,
    value: String,
    origin: Option<String>,
    pending: Option<Progress>,
    pub(super) failure: Option<String>,
}
impl Drop for Check {
    fn drop(&mut self) {
        if let Some(job) = self.pending.take() {
            job.cancel()
        }
    }
}
impl Check {
    pub(super) fn ready(&self) -> bool {
        !self.editing && self.pending.is_none() && self.failure.is_none()
    }
}
impl Browser {
    pub(super) fn compare_image(
        &mut self,
        sum: String,
        origin: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let st = &mut self.tools.media;
        if st.review || st.running.is_some() {
            return;
        }
        let Some(mut image) = st.source.clone() else {
            return;
        };
        st.reset_review();
        if sum.trim().is_empty() {
            image.clear_checksum();
            st.source = Some(image);
            st.check = Check::default();
            cx.notify();
            return;
        }
        if let Err(e) = image.expect_sha256(&sum) {
            st.problem(e.to_string());
            cx.notify();
            return;
        }
        let progress = Progress::default();
        st.check = Check::default();
        st.check.value = sum;
        st.check.origin = origin;
        st.check.pending = Some(progress.clone());
        let job = progress.clone();
        let check = cx.background_executor().spawn(async move {
            image.check_download(&job)?;
            Ok::<_, anyhow::Error>(image)
        });
        cx.spawn(async move |view, cx| {
            let result = check.await;
            if progress.cancelled() {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let st = &mut s.tools.media;
                st.check.pending = None;
                match result {
                    Ok(image) => st.source = Some(image),
                    Err(e) => st.check.failure = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify()
    }
    pub(super) fn finish_checksum(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let text = self.form_value(Media, 2, cx);
        self.compare_image(text, None, cx);
        if !self.tools.media.check.editing {
            self.focus.focus(w, cx)
        }
    }
    pub(super) fn editing_checksum(&self, cx: &Context<Self>) -> Div {
        let field = &self.tools.pages[&Media].fields[2];
        let clear = field.read(cx).value().is_empty();
        bar()
            .h(dp(43.))
            .gap_1()
            .child(
                glyph("verify-back", "chevron-left", "Cancel    Esc").on_activate(cx.listener(
                    |s, _, w, cx| {
                        s.media_escape(w, cx);
                    },
                )),
            )
            .child(panel_input(field))
            .child(
                action("verify-now", if clear { "Clear" } else { "Check" }, !clear)
                    .on_activate(cx.listener(|s, _, w, cx| s.finish_checksum(w, cx))),
            )
    }
    pub(super) fn checksum_button(&self, cx: &Context<Self>) -> Stateful<Div> {
        let st = &self.tools.media;
        let sum = &st.check;
        let (title, symbol, color, tip) = if sum.pending.is_some() {
            (
                "Checking…",
                "timer-sand",
                palette().soft,
                "Comparing the image with its SHA-256 checksum".into(),
            )
        } else if let Some(err) = &sum.failure {
            ("Check failed", "alert", 0xeb8466, err.clone())
        } else if !sum.value.is_empty() {
            (
                "Matched",
                "check",
                0x49b78e,
                format!(
                    "SHA-256 matches {}\n{}",
                    sum.origin.as_deref().unwrap_or("the supplied checksum"),
                    sum.value
                ),
            )
        } else {
            ("Verify download…","shield-lock",palette().soft,"Paste the SHA-256 checksum from the download page. Written data is always read back and checked.".into())
        };
        row()
            .id("check-sha256")
            .h(dp(26.))
            .px_1()
            .gap_1()
            .rounded(dp(4.))
            .flex_shrink_0()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(palette().hover)))
            .child(icon(symbol, 15., color))
            .child(small(title).text_color(rgb(color)))
            .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            .on_activate(cx.listener(|s, _, w, cx| {
                let st = &mut s.tools.media;
                if st.running.is_some() || st.review {
                    return;
                }
                st.check.editing = true;
                st.reset_review();
                let hash = st.check.value.clone();
                s.tools.pages[&Media].fields[2].update(cx, |f, cx| {
                    f.set_value(hash, w, cx);
                    f.focus(w, cx);
                    f.select_all(w, cx);
                });
                cx.notify();
            }))
    }
}
