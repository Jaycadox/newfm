//! Fixed-width metadata needs no per-field layout, hit testing or focus.
//! A row has one strip on each side of the draggable, editable name.
use super::*;

// Preserve the actual path for operations. Control characters in a file
// name must not split a row or look identical to ordinary spaces.
pub(super) fn single_line(text: String) -> String {
    if memchr::memchr3(b'\n', b'\r', b'\t', text.as_bytes()).is_none() {
        return text;
    }
    text.chars()
        .map(|c| match c {
            '\n' => '↵',
            '\r' => '␍',
            '\t' => '⇥',
            other => other,
        })
        .collect()
}

// A file name is always one line, even when its bytes contain a newline.
// Give flexbox its natural advance once. Only shape a shortened label if
// the final column is narrower, without widening the surrounding drag area.
pub(super) struct Name {
    pub text: SharedString,
    pub bold: bool,
    pub fallback: bool,
}
impl Element for Name {
    type RequestLayoutState = ShapedLine;
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ShapedLine) {
        let style = self.style(w);
        let font_size = style.font_size.to_pixels(w.rem_size());
        let height = w.pixel_snap(style.line_height.to_pixels(font_size.into(), w.rem_size()));
        let line = w.text_system().shape_line(
            self.text.clone(),
            font_size,
            &[style.to_run(self.text.len())],
            None,
        );
        let mut node = Style::default();
        node.size = size(line.width.ceil().into(), height.into());
        node.min_size.width = px(0.).into();
        (w.request_layout(node, [], cx), line)
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut ShapedLine,
        _: &mut Window,
        _: &mut App,
    ) {
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line: &mut ShapedLine,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        let width = bounds.size.width;
        if width <= px(0.) {
            return;
        }
        if line.width() > width {
            let style = self.style(w);
            let size = style.font_size.to_pixels(w.rem_size());
            let original = [style.to_run(self.text.len())];
            let (text, runs) = cx
                .text_system()
                .line_wrapper(style.font(), size)
                .truncate_line(self.text.clone(), width, "…", &original, TruncateFrom::End);
            *line = w.text_system().shape_line(text, size, &runs, None);
        }
        w.with_content_mask(Some(ContentMask { bounds }), |w| {
            let _ = line.paint(
                bounds.origin,
                bounds.size.height,
                TextAlign::Left,
                Some(width),
                w,
                cx,
            );
        });
    }
}
impl Name {
    pub(super) fn plain(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            fallback: false,
        }
    }

    fn style(&self, w: &Window) -> TextStyle {
        let mut style = w.text_style();
        if self.bold {
            if self.fallback {
                style.font_family = executable_font(w).into()
            }
            style.font_weight = FontWeight::BOLD;
        }
        style
    }
}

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
    pub(super) fn push(&mut self, column: Column, text: String, color: u32) {
        self.width += dp(column.width as f32);
        self.cells.push(Cell {
            text: single_line(text).into(),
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

#[cfg(test)]
mod tests {
    use super::single_line;

    #[test]
    fn file_labels_show_line_breaks_without_changing_row_height() {
        assert_eq!(single_line("a\tb\r\n日本語".into()), "a⇥b␍↵日本語");
        assert_eq!(single_line("a b  日本語".into()), "a b  日本語");
    }
}
