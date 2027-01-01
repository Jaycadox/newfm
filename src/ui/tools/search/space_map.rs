use super::*;
use crate::layout::Rect;

// Binary treemap. Split along the longer side as close to half the weight
// as possible. Keep subpixel geometry until the final layout pass.
fn tile(parts: &[catalog::Area], bounds: Rect, out: &mut Vec<Rect>) {
    if parts.len() < 2 {
        if !parts.is_empty() {
            out.push(bounds)
        }
        return;
    }
    let total = parts.iter().map(|p| p.bytes as f64).sum::<f64>();
    let mut sum = parts[0].bytes as f64;
    let mut at = 1;
    while at < parts.len() - 1 {
        let next = sum + parts[at].bytes as f64;
        if (next - total / 2.).abs() >= (sum - total / 2.).abs() {
            break;
        }
        sum = next;
        at += 1
    }
    let fraction = (sum / total) as f32;
    let (mut a, mut b) = (bounds, bounds);
    if bounds.w >= bounds.h {
        a.w *= fraction;
        b.w -= a.w;
        b.x += a.w;
    } else {
        a.h *= fraction;
        b.h -= a.h;
        b.y += a.h;
    }
    tile(&parts[..at], a, out);
    tile(&parts[at..], b, out)
}
impl Report {
    pub(super) fn map_id(&self, index: &Catalog, mut id: usize) -> usize {
        // Expanded rows belong to their top-level directory. In largest
        // files mode each file is its own candidate for a map cell.
        if !self.q.files_only {
            while id > 0 && index.parent(id) != self.q.parent {
                id = index.parent(id);
            }
        }
        id
    }
}
pub(super) fn hover(
    view: WeakEntity<Browser>,
    id: usize,
    row: Option<usize>,
) -> impl Fn(&bool, &mut Window, &mut App) {
    move |inside, _, cx| {
        let _ = view.update(cx, |s, cx| {
            let Some(p) = s.tools.pages.get_mut(&Usage) else {
                return;
            };
            // An old row's leave event can arrive after entering the block
            // representing the very same folder, or an expanded sibling.
            let source = (id, row);
            let hot = &mut p.report.hot_area;
            if *inside {
                if hot.replace(source) != Some(source) {
                    cx.notify()
                }
            } else if *hot == Some(source) {
                *hot = None;
                cx.notify();
            }
        });
    }
}

impl Browser {
    pub(super) fn usage_map(
        &self,
        width: f32,
        height: f32,
        index: &Catalog,
        r: &Report,
        cx: &Context<Self>,
    ) -> Div {
        let p = palette();
        let mut map = div()
            .relative()
            .h(dp(height))
            .mx_2()
            .my_1()
            .flex_shrink_0()
            .overflow_hidden();
        let mut rects = Vec::with_capacity(r.areas.len());
        tile(
            &r.areas,
            Rect {
                x: 0.,
                y: 0.,
                w: (width - 16.).max(1.),
                h: height,
            },
            &mut rects,
        );
        // Every label refers to the same enclosing folder as the list.
        // Filtering or hiding an entry must not inflate its neighbors.
        let total = index.bytes(r.q.parent, r.q.disk).max(1) as f64;
        let tones = [
            p.accent, 0x4774bb, 0x459b98, 0x737ec5, 0x4695bd, 0x56a980, 0x8a71b6,
        ];
        for (i, (area, rect)) in r.areas.iter().zip(rects).enumerate() {
            if rect.w < 2. || rect.h < 2. {
                continue;
            }
            let id = area.id.map(|n| n as usize);
            let dir = id.is_some_and(|id| index.record(id).dir());
            let label = id.map_or_else(
                || "Other".into(),
                |id| index.name(id).to_string_lossy().into_owned(),
            );
            let size = bytes(area.bytes);
            let share = format!("{:.1}%", area.bytes as f64 * 100. / total);
            let tip = format!(
                "{}     {size} · {share}",
                id.map_or_else(
                    || "Other items".into(),
                    |id| index.path(id).display().to_string()
                )
            );
            let tone = rgb(if id.is_some() {
                tones[i % tones.len()]
            } else {
                p.soft
            });
            let mut cell = col()
                .id(("space-cell", i))
                .absolute()
                .left(dp(rect.x))
                .top(dp(rect.y))
                .w(dp(rect.w - 1.))
                .h(dp(rect.h - 1.))
                .bg(tone.opacity(if p.light { 0.19 } else { 0.27 }))
                .border_1()
                .border_color(tone.opacity(0.25))
                .rounded(dp(2.))
                .overflow_hidden()
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                });
            if let Some(id) = id {
                let rendered = Arc::downgrade(r.index.as_ref().unwrap());
                let position = area.row as usize;
                let valid = move |p: &Page| {
                    p.report
                        .index
                        .as_ref()
                        .is_some_and(|index| rendered.ptr_eq(&Arc::downgrade(index)))
                        && p.report.data.ids.get(position).copied() == Some(id as u32)
                };
                let hovered = r.hot_area.map(|h| h.0) == Some(id);
                let chosen = r.selection.includes(position)
                    || r.engaged && self.tools.pages[&Usage].selected == position;
                let clicked = valid.clone();
                let path = index.path(id);
                cell = cell
                    .cursor_pointer()
                    .on_hover(hover(cx.weak_entity(), id, None))
                    .when(hovered, |d| d.bg(tone.opacity(0.45)).border_color(tone))
                    .when(chosen, |d| d.border_color(rgb(p.text)))
                    .hover(move |d| {
                        d.bg(tone.opacity(0.45)).border_color(if chosen {
                            rgb(p.text)
                        } else {
                            tone
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, ev: &MouseDownEvent, w, cx| {
                            cx.stop_propagation();
                            let Some(page) = s.tools.pages.get_mut(&Usage).filter(|p| clicked(p))
                            else {
                                return;
                            };
                            let m = ev.modifiers;
                            if m.control || m.shift {
                                page.pick_result(position, m.control, m.shift);
                                page.scroll
                                    .scroll_to_item(page.selected, ScrollStrategy::Nearest);
                                s.tools.focus(Usage, w, cx);
                                cx.notify();
                            } else {
                                s.open_result(Usage, id, false, w, cx)
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |s, _, w, cx| {
                            let Some(page) = s.tools.pages.get_mut(&Usage).filter(|p| valid(p))
                            else {
                                return;
                            };
                            if page.report.selection.includes(position)
                                && let Some(batch) = page.report.batch(Usage, true)
                            {
                                s.tools.focus(Usage, w, cx);
                                s.batch_context(batch, w, cx);
                                cx.stop_propagation();
                                return;
                            }
                            page.pick_result(position, false, false);
                            s.index_action(Usage, path.clone(), Palette, w, cx)
                        }),
                    );
            }
            if rect.w >= 45. && rect.h >= 20. {
                cell = cell.px_2().py_1().child(
                    row()
                        .gap_1()
                        .w_full()
                        .when(rect.w > 100. && dir, |d| {
                            d.child(icon("folder", 13., p.soft))
                        })
                        .child(
                            div()
                                .flex_1()
                                .text_size(text_dp(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(label),
                        ),
                );
                if rect.h >= 42. && rect.w >= 62. {
                    let caption = if rect.w >= 140. {
                        format!("{size}  ·  {share}")
                    } else {
                        size
                    };
                    cell = cell.child(small(caption).text_color(rgb(p.text)).truncate())
                }
            }
            map = map.child(cell)
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn treemap_preserves_area_without_overlap() {
        let mut out = vec![];
        let parts = [90, 34, 30, 20, 11, 3, 2, 1].map(|bytes| catalog::Area {
            id: None,
            bytes,
            row: 0,
        });
        tile(
            &parts,
            Rect {
                x: 0.,
                y: 0.,
                w: 900.,
                h: 200.,
            },
            &mut out,
        );
        assert_eq!(parts.len(), out.len());
        for (i, b) in out.iter().enumerate() {
            assert!((b.w * b.h / 180000. - parts[i].bytes as f32 / 191.).abs() < 1e-5);
            for a in &out[..i] {
                assert!(
                    b.x + b.w <= a.x + 0.001
                        || a.x + a.w <= b.x + 0.001
                        || b.y + b.h <= a.y + 0.001
                        || a.y + a.h <= b.y + 0.001
                );
            }
        }
    }
}
