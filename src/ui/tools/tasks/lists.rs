use super::*;
impl Browser {
    pub(super) fn task_startup(&self, width: f32, q: &str, cx: &Context<Self>) -> Div {
        let items = &self.tools.tasks.sample.startups;
        let entries = items
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                format!("{} {} {}", e.name, e.description, e.path.display())
                    .to_lowercase()
                    .contains(q)
                    .then_some(i)
            })
            .collect::<Vec<_>>();
        let measured = self
            .tools
            .timings
            .rows
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                q.is_empty()
                    || item.name.to_lowercase().contains(q)
                    || item.manager.name().to_lowercase().contains(q)
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if entries.is_empty() && measured.is_empty() {
            return col().child(empty_note("No matching startup items"));
        }
        let count = entries.len() + measured.len() + usize::from(!measured.is_empty());
        col().child(self.tool_list(Tasks, count, cx, move |s, i, _, cx| {
            if i == entries.len() {
                return row()
                    .px_2()
                    .gap_2()
                    .h(dp(32.))
                    .bg(rgb(palette().bar))
                    .child(small("Service activation").font_weight(FontWeight::SEMIBOLD))
                    .child(small(measured.len().to_string()))
                    .child(div().flex_1())
                    .child(small("Startup impact ↓"))
                    .id("time-help")
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new(impact::HINT).build(w, cx)
                    })
                    .into_any_element();
            }
            if i > entries.len() {
                let Some(item) = measured
                    .get(i - entries.len() - 1)
                    .and_then(|&j| s.tools.timings.rows.get(j))
                else {
                    return div().into_any_element();
                };
                let (manager, name) = (item.manager, item.name.clone());
                return row()
                    .h(dp(32.))
                    .px_2()
                    .gap_2()
                    .cursor_pointer()
                    .id(("boot-unit", i))
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(icon("server", 15., s.accent()))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(name.trim_end_matches(".service").to_owned()),
                    )
                    .when(width > 380., |d| d.child(small(manager.name()).w(dp(58.))))
                    .child(impact::badge(item.micros))
                    .child(icon("chevron-right", 14., palette().soft))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Open service details").build(w, cx)
                    })
                    .on_activate(
                        cx.listener(move |s, _, w, cx| {
                            s.open_service(manager, name.clone(), w, cx)
                        }),
                    )
                    .into_any_element();
            }
            let Some(entry) = entries
                .get(i)
                .and_then(|&j| s.tools.tasks.sample.startups.get(j))
            else {
                return div().into_any_element();
            };
            let path = entry.path.clone();
            let picked = entry.clone();
            row()
                .w(dp(width))
                .h(dp(32.))
                .px_2()
                .gap_2()
                .id(("startup-item", i))
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(
                    div()
                        .size(dp(6.))
                        .rounded_full()
                        .bg(rgb(status_tone(entry.enabled, false))),
                )
                .child(div().flex_1().truncate().child(entry.name.clone()))
                .when(width >= 680., |d| {
                    d.child(small(entry.description.clone()).w(dp(width * 0.23)))
                })
                .when(width >= 508., |d| {
                    if let Some(us) = s.tools.timings.desktop(&entry.path) {
                        d.child(impact::badge(us))
                    } else {
                        d.child(div().w(dp(92.)))
                    }
                })
                .when(width >= 485., |d| {
                    d.child(small(if entry.system { "System" } else { "User" }).w(dp(64.)))
                })
                .child(small(if entry.enabled { "Enabled" } else { "Disabled" }).w(dp(69.)))
                .child(
                    glyph(("startup-location", i), "folder-open", "Show desktop entry")
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            s.reveal_path(path.clone(), false, w, cx)
                        })),
                )
                .when(entry.editable, |d| {
                    let stamp = s.tools.tasks.review.as_ref().and_then(|r| match &r.value {
                        Review::Startup(e)
                            if e.path == entry.path && e.enabled == entry.enabled =>
                        {
                            Some(r.stamp)
                        }
                        _ => None,
                    });
                    let op = if entry.enabled { "Disable" } else { "Enable" };
                    d.child(
                        confirm::button(
                            ("startup-toggle", i),
                            op,
                            format!("{op} {} at login", entry.name),
                            entry.enabled,
                            false,
                            stamp,
                            cx,
                            move |s, t, cx| {
                                if let Some(t) = t {
                                    s.task_confirm(t, cx)
                                } else {
                                    s.arm_task(Review::Startup(picked.clone()), cx)
                                }
                            },
                        )
                        .w(dp(70.)),
                    )
                })
                .into_any_element()
        }))
    }
}
