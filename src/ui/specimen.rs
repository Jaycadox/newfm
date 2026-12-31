use super::*;
use std::{cell::Cell, rc::Rc};
use typefaces::Weight;

// Static shell transcript. No PTY, shell process, user paths or command history.
const TRANSCRIPT: &str = r#"~/src/newfm  main  $ printf '%s\n' "$LANG"
en_AU.UTF-8

~/src/newfm  main  $ cat specimens.txt
0O oO  1Il|!  2Z  5S  6G  8B  rn m  vv w  i j l
ABCDEFGHIJKLMNOPQRSTUVWXYZ   0123456789
abcdefghijklmnopqrstuvwxyz   9876543210
{} [] () <>  -> => != == <= >= && || :: ...  / \ ~ @ # $ %
The quick brown fox jumps over the lazy dog.
Café naïve · Straße · Αθήνα · Привет · こんにちは
┌──────────────────────┬───────────┬──────────┐
│ Name                 │      Size │ Modified │
├──────────────────────┼───────────┼──────────┤
│ IMG_0012.DNG         │  24.7 MiB │    09:41 │
│ summer-light.webp    │   1.2 MiB │    09:42 │
└──────────────────────┴───────────┴──────────┘

~/src/newfm  main  $ ls -lah src/
drwxr-xr-x    6 dev  dev   4.0K Jan 01 09:40 .
drwxr-xr-x   12 dev  dev   4.0K Jan 01 09:41 ..
-rw-r--r--    1 dev  dev    18K Jan 01 09:43 catalog.rs
-rw-r--r--    1 dev  dev    32K Jan 01 09:45 main.rs
lrwxrwxrwx    1 dev  dev     12 Jan 01 09:47 data -> ../fixtures
drwxr-xr-x    3 dev  dev   4.0K Jan 01 10:00 ui

~/src/newfm  main  $ git diff --stat
 src/catalog.rs   | 42 ++++++++++++++++++++++++++--------
 src/ui/list.rs   | 16 ++++++++++---
 2 files changed, 44 insertions(+), 14 deletions(-)

~/src/newfm  main  $ cargo test --release
   Compiling catalog v0.4.1
    Finished release profile [optimized] in 0.82s
     Running unittests src/main.rs

running 3 tests
test index::natural_order ... ok
test index::unicode_paths ... ok
test index::empty_folder  ... ok

test result: ok. 3 passed; 0 failed; 0 ignored

~/src/newfm  main  $ ./target/release/catalog --verbose
09:48:00.081  INFO   opening library /photos/2026
09:48:00.092  DEBUG  cache hit  0x00007f1c  +12.5 ms
09:48:00.104  WARN   skipping missing sidecar IMG_0017.xmp
09:48:00.121  INFO   indexed 16,384 entries
[████████████████████████████████████████] 100%

~/src/newfm  main  $ git status --short
 M src/catalog.rs
 M src/ui/list.rs
?? tests/fixtures/

~/src/newfm  main  $ █"#;

fn shell_line(line: &'static str) -> StyledText {
    let mut spans = Vec::new();
    let mut paint = |range, color| {
        spans.push((
            range,
            HighlightStyle {
                color: Some(rgb(color).into()),
                ..Default::default()
            },
        ))
    };
    if let Some((path, _)) = line.split_once("  main  $ ") {
        paint(0..path.len(), 0x8bc6ef);
        paint(path.len()..path.len() + "  main  $".len(), 0xa6d68b);
    } else {
        let color = match line {
            l if l.starts_with('d') || l.contains("DEBUG") => 0x83bced,
            l if l.starts_with('l') || l.contains("INFO") => 0x76d4cc,
            l if l.contains("WARN") || l.starts_with(" M") => 0xf1be74,
            l if l.starts_with("??") => 0xf29092,
            l if l.ends_with("ok") || l.starts_with('[') || l.starts_with("    ") => 0x9ed581,
            l if l.starts_with('│') || l.starts_with(" src/") => 0xc2a4ed,
            _ => 0xd9dde5,
        };
        paint(0..line.len(), color);
    }
    StyledText::new(line).with_highlights(spans)
}

impl Browser {
    pub(super) fn specimen(&self, syntax: bool, index: usize, w: &Window) -> Div {
        let sample = text::SAMPLES
            .get()
            .and_then(|v| v.get(index))
            .filter(|_| syntax);
        let colors = sample.map(|s| syntax_palette(s.palette));
        let size = self.fonts().monospace_size;
        let height = if syntax {
            dp(size * 1.5)
        } else {
            px(units(size * 1.4).round())
        };
        let count = (f32::from(content_bounds(w).size.height) / f32::from(height)).ceil() as usize;
        let mut back = col()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .p(dp(18.))
            .bg(rgb(colors.map_or(
                if syntax { palette().bg } else { 0x111419 },
                |p| p.bg,
            )))
            .text_color(rgb(
                colors.map_or(if syntax { palette().text } else { 0xd9dde5 }, |p| p.fg)
            ))
            .font(self.fonts().mono_font(w))
            .text_size(dp(size))
            .line_height(height);
        if syntax {
            for (i, raw) in text::DEMO.lines().take(count).enumerate() {
                let mut label = StyledText::new(raw);
                if let Some(s) = sample {
                    label = label.with_highlights(s.code[i].colors.iter().map(|(r, c)| {
                        (
                            r.clone(),
                            HighlightStyle {
                                color: Some(rgb(*c).into()),
                                ..Default::default()
                            },
                        )
                    }));
                }
                back = back.child(
                    row()
                        .h(height)
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(
                            div()
                                .w(dp(size * 3.5))
                                .flex_shrink_0()
                                .text_color(rgb(colors.map_or(0x85898d, |p| p.gutter)))
                                .child(format!("{:>2}", i + 1)),
                        )
                        .child(label),
                );
            }
        } else {
            for line in TRANSCRIPT.lines().take(count) {
                back = back.child(
                    div()
                        .h(height)
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(shell_line(line)),
                );
            }
        }
        back
    }

    pub(super) fn font_size_at(&mut self, role: Cmd, x: Pixels, cx: &mut Context<Self>) {
        let Some(area) = self.font_drag else { return };
        let (min, max) = role.size_range();
        let ratio =
            (f32::from(x - area.origin.x) / f32::from(area.size.width).max(1.)).clamp(0., 1.);
        let size = (2. * (min + (max - min) * ratio)).round() / 2.;
        self.edit_face(role, cx, |_, n| *n = size);
    }

    fn edit_face(
        &mut self,
        role: Cmd,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut typefaces::Face, &mut f32),
    ) {
        self.font_held = true;
        self.font_scroll = false;
        let mut f = self.fonts().clone();
        if role == InterfaceFont {
            change(&mut f.interface_face, &mut f.interface_size)
        } else {
            change(&mut f.monospace_face, &mut f.monospace_size)
        }
        self.set_font_preview(Some(f), cx);
    }

    pub(super) fn font_controls(&self, role: Cmd, cx: &Context<Self>) -> Div {
        use Weight::*;
        let p = palette();
        let mut face = self.fonts().face(role);
        let (min, max) = role.size_range();
        let size = if role == InterfaceFont {
            self.fonts().interface_size
        } else {
            self.fonts().monospace_size
        };
        let fraction = (size - min) / (max - min);
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let measure = bounds.clone();
        let slider = row()
            .id("font-track")
            .flex_1()
            .h_full()
            .relative()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                canvas(move |area, _, _| measure.set(area), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                div()
                    .w_full()
                    .h(dp(4.))
                    .rounded_full()
                    .bg(rgb(p.line))
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(rgb(p.accent))
                            .w(relative(fraction)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(fraction))
                    .ml(-dp(6.))
                    .size(dp(12.))
                    .rounded_full()
                    .bg(rgb(p.text)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    s.font_drag = Some(bounds.get());
                    s.font_size_at(role, e.position.x, cx);
                }),
            );
        let weights = [
            (Light, "Light"),
            (Regular, "Regular"),
            (Medium, "Medium"),
            (Semibold, "Semibold"),
            (Bold, "Bold"),
            (Black, "Black"),
        ];
        let styles = row()
            .w_full()
            .gap_1()
            .children(weights.map(|(weight, name)| {
                segment(name, name)
                    .h(dp(26.))
                    .text_size(dp(12.))
                    .when(weight == face.weight, |d| d.bg(self.tint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.edit_face(role, cx, |f, _| f.weight = weight)
                        }),
                    )
            }))
            .child(
                button("italic")
                    .w(dp(46.))
                    .text_size(dp(12.))
                    .italic()
                    .child("Italic")
                    .when(face.italic, |d| d.bg(self.tint()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.edit_face(role, cx, |f, _| f.italic = !f.italic)
                        }),
                    ),
            );
        type Toggle = fn(&mut typefaces::Typography) -> &mut bool;
        let toggles: [(&str, &str, Toggle); 4] = [
            ("Kerning", "Use the font’s pair spacing, e.g. AV", |t| {
                &mut t.kerning
            }),
            (
                "Ligatures",
                "Standard ligatures and contextual forms, e.g. ffi and =>",
                |t| &mut t.ligatures,
            ),
            (
                "Slashed zero",
                "Distinguish 0 from O when the font supports it",
                |t| &mut t.slashed_zero,
            ),
            (
                "Tabular digits",
                "Equal-width numbers for aligned columns, when supported",
                |t| &mut t.tabular,
            ),
        ];
        let typography =
            row()
                .w_full()
                .gap_1()
                .mt(dp(4.))
                .children(toggles.map(|(name, hint, field)| {
                    let enabled = *field(&mut face.typography);
                    segment(name, name)
                        .h(dp(26.))
                        .text_size(dp(12.))
                        .when(enabled, |d| d.bg(self.tint()))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, cx| {
                                s.edit_face(role, cx, |f, _| *field(&mut f.typography) = !enabled)
                            }),
                        )
                }));
        col()
            .px_2()
            .pb_1()
            .border_b_1()
            .border_color(rgb(p.line))
            .child(
                row()
                    .h(dp(34.))
                    .gap_2()
                    .px_1()
                    .child(slider)
                    .child(
                        button("reset-font-size")
                            .w(dp(56.))
                            .text_size(dp(12.))
                            .child(format!("{size} px"))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, _, cx| {
                                    s.edit_face(role, cx, |_, n| {
                                        *n = if role == InterfaceFont {
                                            typefaces::UI_SIZE
                                        } else {
                                            typefaces::MONO_SIZE
                                        }
                                    })
                                }),
                            ),
                    )
                    .child(
                        button("apply-face")
                            .w(dp(58.))
                            .text_size(dp(12.))
                            .bg(self.tint())
                            .when(self.font_options.is_empty(), |d| {
                                d.opacity(0.4).cursor_default()
                            })
                            .child("Apply")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, w, cx| s.submit(w, cx)),
                            ),
                    ),
            )
            .child(styles)
            .child(typography)
    }
}
