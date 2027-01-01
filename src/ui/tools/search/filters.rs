use super::*;

const TYPES: &[(&str, &str)] = &[
    ("Folders", "type:folder"),
    ("Files", "type:file"),
    ("Images", "type:image"),
    ("Video", "type:video"),
    ("Audio", "type:audio"),
    ("Documents", "type:document"),
    ("Archives", "type:archive"),
    ("Code", "type:code"),
    ("3D", "type:model"),
    ("Fonts", "type:font"),
    ("Databases", "type:database"),
];
const SIZES: &[(&str, &str)] = &[
    ("Empty", "size:0"),
    ("< 1 MB", "size:<1m"),
    ("≥ 10 MB", "size:>=10m"),
    ("≥ 100 MB", "size:>=100m"),
    ("≥ 1 GB", "size:>=1g"),
    ("≥ 10 GB", "size:>=10g"),
];

fn toggle(text: &str, value: &str) -> String {
    let prefix = if value.starts_with("type:") {
        "type:"
    } else {
        "size:"
    };
    let mut terms = Vec::new();
    let mut on = false;
    for word in catalog::words(text) {
        if word
            .get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        {
            on |= word.eq_ignore_ascii_case(value);
        } else {
            terms.push(word)
        }
    }
    if !on {
        terms.push(value)
    }
    terms.join(" ")
}
impl Browser {
    pub(in crate::ui::tools) fn close_index_filters(
        &mut self,
        k: Kind,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(page) = self.tools.pages.get_mut(&k) else {
            return false;
        };
        if std::mem::take(&mut page.report.filters) {
            cx.notify();
            return true;
        }
        false
    }
    pub(super) fn index_filters(&self, k: Kind, cx: &Context<Self>) -> Div {
        let text = &self.tools.pages[&k].text;
        let terms = catalog::words(text).collect::<Vec<_>>();
        let mut controls = col()
            .flex_shrink_0()
            .px_2()
            .py_1()
            .gap_1()
            .border_b_1()
            .border_color(rgb(palette().line));
        for (line, (label, items)) in [("Kind", TYPES), ("Size", SIZES)].into_iter().enumerate() {
            let mut buttons = row().flex_1().min_w_0().flex_wrap().gap_1();
            for (i, &(title, value)) in items.iter().enumerate() {
                let active = terms.iter().any(|s| s.eq_ignore_ascii_case(value));
                let id = ("quick-filter", k as usize * 100 + line * 20 + i);
                buttons = buttons.child(
                    action(id, title, active)
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(value).build(w, cx)
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let text = toggle(&s.tools.pages[&k].text, value);
                            s.set_tool_input(k, text, w, cx);
                            s.query_index(k, cx);
                            s.tools.focus(k, w, cx);
                        })),
                );
            }
            controls = controls.child(row().child(small(label).w(dp(43.))).child(buttons))
        }
        controls
    }
}
#[cfg(test)]
mod tests {
    use super::toggle;
    #[test]
    fn keeps_phrases_and_exclusions() {
        let original = r#""archive type:folder" !path:"old work" size:<1m"#;
        let changed = toggle(original, "type:video");
        assert_eq!(toggle(&changed, "type:video"), original);
        assert_eq!(
            toggle(&changed, "type:image"),
            format!("{original} type:image")
        );
        assert_eq!(
            toggle(&changed, "size:0"),
            r#""archive type:folder" !path:"old work" type:video size:0"#
        );
    }
}
