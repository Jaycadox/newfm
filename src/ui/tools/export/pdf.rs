use super::*;

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) enum Pages {
    #[default]
    One,
    Range,
    All,
}

impl Export {
    pub(super) fn page_folder(&self) -> bool {
        self.kind == Some(Source::Pdf) && self.format != "txt" && self.pages != Pages::One
    }

    pub(super) fn target(&self) -> PathBuf {
        if self.page_folder() && self.paths.len() == 1 {
            convert::pdf::folder(&self.paths[0])
        } else {
            target_for(&self.paths, &self.format)
        }
    }

    pub(super) fn output(&self, path: &std::path::Path) -> PathBuf {
        if self.page_folder() {
            convert::pdf::folder(path)
        } else {
            convert::destination(path, &self.format)
        }
    }
}

impl Browser {
    fn choose_pages(&mut self, pages: Pages, w: &mut Window, cx: &mut Context<Self>) {
        let v = &mut self.tools.export;
        if v.running.is_some() || v.pages == pages {
            return;
        }
        let old = v.target();
        let was_folder = v.page_folder();
        v.pages = pages;
        v.note.clear();
        if was_folder != v.page_folder() && v.paths.len() == 1 {
            let new = v.target();
            let entry = &self.tools.pages[&Convert].fields[0];
            entry.update(cx, |f, cx| {
                let value = PathBuf::from(f.value().to_string());
                let new = if value == old {
                    new
                } else if was_folder {
                    value.with_extension(&v.format)
                } else {
                    convert::pdf::folder(&value)
                };
                f.set_value(new.display().to_string(), w, cx)
            });
        }
        self.export_frame(cx);
        cx.notify()
    }

    pub(super) fn page_text(&self, cx: &App) -> String {
        match self.tools.export.pages {
            Pages::One => self.form_value(Convert, 7, cx),
            Pages::Range => self.form_value(Convert, 8, cx),
            Pages::All => "all".into(),
        }
    }

    pub(super) fn page_image(&self, cx: &App) -> Option<(u32, u32)> {
        let v = &self.tools.export;
        if v.kind != Some(Source::Pdf) || v.format == "txt" || v.paths.len() != 1 {
            return None;
        }
        let count = v.page_count?;
        let edge = self.form_value(Convert, 2, cx);
        let edge = if edge.is_empty() {
            2048
        } else {
            edge.parse().ok()?
        };
        if !(1..=4096).contains(&edge) {
            return None;
        }
        let page = match v.pages {
            Pages::One => self.page_text(cx).trim().parse().ok()?,
            Pages::Range => convert::pdf::pages(&self.page_text(cx), count)
                .ok()?
                .first(),
            Pages::All => 1,
        };
        (1..=count).contains(&page).then_some((page, edge))
    }

    pub(super) fn page_controls(&self, cx: &Context<Self>) -> Div {
        let v = &self.tools.export;
        let mut bar = row()
            .flex_shrink_0()
            .gap_1()
            .flex_wrap()
            .child(small("Pages").w(dp(87.)));
        for (kind, title) in [
            (Pages::One, "One"),
            (Pages::Range, "Range"),
            (Pages::All, "All"),
        ] {
            bar = bar.child(
                action(("convert-pages", kind as usize), title, v.pages == kind)
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_pages(kind, w, cx))),
            );
        }
        if v.pages != Pages::All {
            let input =
                &self.tools.pages[&Convert].fields[if v.pages == Pages::Range { 8 } else { 7 }];
            bar = bar.child(
                div()
                    .min_w(dp(68.))
                    .flex_1()
                    .px_1()
                    .h(dp(29.))
                    .rounded(dp(4.))
                    .bg(rgb(palette().bar))
                    .child(Input::new(input).appearance(false)),
            );
        }
        if let Some(n) = v.page_count {
            if v.pages == Pages::One {
                let current = self.page_image(cx).map_or(1, |p| p.0);
                for (forward, name, tip) in [
                    (false, "chevron-left", "Previous page"),
                    (true, "chevron-right", "Next page"),
                ] {
                    let i = if forward {
                        (current + 1).min(n)
                    } else {
                        current.saturating_sub(1).max(1)
                    };
                    bar = bar.child(glyph(("pdf-turn", forward as usize), name, tip).on_click(
                        cx.listener(move |s, _, w, cx| {
                            let input = &s.tools.pages[&Convert].fields[7];
                            input.update(cx, |f, cx| f.set_value(i.to_string(), w, cx));
                            s.export_frame(cx);
                            cx.notify()
                        }),
                    ));
                }
            }
        }
        let mut controls = col().flex_shrink_0().gap_1().child(bar);
        if v.page_folder() {
            let text = self.page_text(cx);
            let summary = if text.trim().is_empty() {
                "Enter page numbers or ranges".to_owned()
            } else if let Some(total) = v.page_count {
                match convert::pdf::pages(&text, total) {
                    Err(e) => e.to_string(),
                    Ok(pages) => {
                        let width = total.to_string().len().max(3);
                        let ext = &v.format;
                        let first = pages.first();
                        let last = pages.last();
                        if pages.len == 1 {
                            format!("1 image  ·  {first:0width$}.{ext}")
                        } else {
                            format!(
                                "{} images  ·  {first:0width$}.{ext} … {last:0width$}.{ext}",
                                pages.len
                            )
                        }
                    }
                }
            } else {
                "Numbered images in a new folder per PDF".into()
            };
            controls = controls.child(small(summary).ml(dp(91.)));
        }
        controls
    }
}
