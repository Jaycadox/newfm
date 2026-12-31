These are the Linux and WGPU backends from the Apache-2.0 crates
`gpui-fast-linux` and `gpui-fast-wgpu` 0.1.25, copied from crates.io.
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
