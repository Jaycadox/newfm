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
    pub(super) fn index_filters(&self, k: Kind, width: f32, cx: &Context<Self>) -> Div {
        let text = &self.tools.pages[&k].text;
        let terms = catalog::words(text).collect::<Vec<_>>();
        let r = &self.tools.pages[&k].report;
        let scoped = r.q.parent != 0 || r.requested.is_some() || r.root != catalog::system_root();
        let space = if scoped { width * 0.82 - 60. } else { width };
        let mut controls = col().px_2().py_1().gap(px(1.));
        let need_order = space <= if k == Usage { 1010. } else { 685. };
        if need_order && r.duplicates.is_none() && r.content.is_none() {
            controls = controls.child(section("Sort"));
            if k == Search {
                controls = controls.child(self.index_sort(k, Order::Relevance, cx));
            }
            controls = controls
                .child(self.index_sort(k, Order::Name, cx))
                .child(self.index_sort(k, Order::Largest, cx));
        }
        if k == Usage && space <= 830. && r.duplicates.is_none() {
            controls = controls.child(section("View"));
            for (i, min) in [460., 460., 610., 830., 830.].into_iter().enumerate() {
                if space <= min {
                    controls = controls.child(self.usage_button(i, cx));
                }
            }
        }
        if k == Search && space <= 435. {
            controls = controls.child(self.contents_button(cx));
        }
        for (line, (label, items)) in [("Kind", TYPES), ("Size", SIZES)].into_iter().enumerate() {
            let mut buttons = col().flex_shrink_0().gap(px(1.)).child(section(label));
            for (i, &(title, value)) in items.iter().enumerate() {
                let active = terms.iter().any(|s| s.eq_ignore_ascii_case(value));
                let id = ("quick-filter", k as usize * 100 + line * 20 + i);
                buttons = buttons.child(
                    action(id, title, active)
                        .when(active, |d| {
                            d.child(div().flex_1())
                                .child(icon("check", 13., palette().text))
                        })
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(value).build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            let text = toggle(&s.tools.pages[&k].text, value);
                            s.set_tool_input(k, text, w, cx);
                            s.query_index(k, cx);
                            s.tools.focus(k, w, cx);
                        })),
                );
            }
            controls = controls.child(buttons)
        }
        col()
            .flex_shrink_0()
            .border_l_1()
            .border_color(rgb(palette().line))
            .child(self.tool_scroll(k, controls, cx))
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
