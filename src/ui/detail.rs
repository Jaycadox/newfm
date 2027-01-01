//! Fixed-width metadata needs no per-field layout, hit testing or focus.
//! A row has one strip on each side of the draggable, editable name.
use super::*;

#[derive(Default)]
pub(super) struct Fields {
    cells: Vec<Cell>,
    width: Pixels,
}
struct Cell {
    text: SharedString,
    right: Pixels,
    align: TextAlign,
    color: Hsla,
}

impl Fields {
    pub(super) fn push(&mut self, column: Column, mut text: String, color: u32) {
        self.width += dp(column.width as f32);
        if text.contains(['\n', '\r']) {
            text = text.replace(['\n', '\r'], " ");
        }
        self.cells.push(Cell {
            text: text.into(),
            right: self.width,
            align: if column.field == Field::Size {
                TextAlign::Right
            } else {
                TextAlign::Left
            },
            color: rgb(color).into(),
        });
    }

    pub(super) fn append_to(&mut self, row: Div) -> Div {
        if self.cells.is_empty() {
            return row;
        }
        let fields = std::mem::take(self);
        let width = fields.width;
        row.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, cx| fields.paint(bounds, w, cx),
            )
            .w(width)
            .h_full()
            .flex_shrink_0(),
        )
    }

    fn paint(self, bounds: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        let font_size = text_dp(12.);
        let style = w.text_style();
        let mut left = bounds.left();
        for cell in self.cells {
            let x = left;
            left = (bounds.left() + cell.right).round().min(bounds.right());
            if cell.text.is_empty() {
                continue;
            }
            let mut width = left - x;
            if cell.align == TextAlign::Right {
                width -= w.rem_size() * 0.25;
            }
            if width <= px(0.) {
                continue;
            }
            let mut run = style.to_run(cell.text.len());
            run.color = cell.color;
            let runs = [run];
            let mut line = w
                .text_system()
                .shape_line(cell.text.clone(), font_size, &runs, None);
            if line.width() > width {
                let (text, runs) = cx
                    .text_system()
                    .line_wrapper(style.font(), font_size)
                    .truncate_line(cell.text, width, "…", &runs, TruncateFrom::End);
                line = w.text_system().shape_line(text, font_size, &runs, None);
            }
            let origin = point(x, bounds.top());
            let height = bounds.size.height;
            // The alignment inset is still part of the clip. A glyph can
            // project just beyond its advance, particularly at small sizes.
            let mask = ContentMask {
                bounds: Bounds::new(origin, size(left - x, height)),
            };
            w.with_content_mask(Some(mask), |w| {
                let _ = line.paint(origin, height, cell.align, Some(width), w, cx);
            });
        }
    }
}
