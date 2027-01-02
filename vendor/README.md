These are GPUI and its Linux and WGPU backends from the Apache-2.0 crates
`gpui-fast`, `gpui-fast-linux` and `gpui-fast-wgpu` 0.1.25, copied from
crates.io.
Each directory includes the published manifest, sources and license.

NewFM keeps hidden windows offscreen until activation, warms the renderer
on a private texture and optionally times the first real presentation.
The Linux backends also check output geometry for LCD text. The WGPU
backend handles physical glyph phases in `cosmic_text_system.rs`, filters
stripe masks in `lcd.rs` and chooses channel order in `wgpu_renderer.rs`.
Keep the versions in sync with gpui-fast when updating GPUI.

The optional window backdrop pass lives in `backdrop.rs` and
`backdrop.wgsl`. A tagged full-window scrim separates the background and
foreground batches in `fast/frame.rs`. Keep the quad indices stable across
the two passes, including reversed opaque batches. The X11 backend sets
and clears KWin's blur region when the window background changes.

## Scrolling without drawing

A list in motion is not drawn for every frame. `gpui-fast/src/fast/layers/slide.rs`
paints the rows that show, and some ahead, into the list's layer. `motion.rs`
in NewFM calls `Window::slide_scroll` in place of notifying the view, and a
frame then only moves what is painted. The window is drawn again when the
scroll runs out of rows, when it settles, and before any input but the scroll
itself is handled, so hit testing never sees old positions.

On Wayland the rows are in a buffer higher than the list, on a synchronized
subsurface. A frame sets which part of it shows and commits, and uses no GPU.
`gpui-fast-linux/src/fast/composition/strips.rs` owns the subsurfaces and
`gpui-fast-wgpu/src/fast/strips.rs` draws them with the window's pipelines.
They are only placed on whole logical pixels, with a strip of the surroundings
over any line too many, so every pixel is what the window itself would show.
Elsewhere, and whenever something lies over the list, its tiles are moved in
the window's own frame. Translucent file lists and software rendering are
drawn as upstream draws them.

Tiles may be larger than upstream's 512 pixels, and only the bands that got
new rows are drawn again. Upstream's limits on rows kept and added do not
apply while a list is slid. Check a change here with
`scripts/check-scroll-cost --compare`, at scales 1, 1.25, 1.5 and 2.
