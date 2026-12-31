These are the Linux and WGPU backends from the Apache-2.0 crates
`gpui-fast-linux` and `gpui-fast-wgpu` 0.1.25, copied from crates.io.
Each directory includes the published manifest, sources and license.

NewFM changes only `linux/{wayland,x11}/window.rs` and `wgpu_renderer.rs`.
They honor `show=false` until activation, warm the renderer on a private
texture, and optionally time the first real presentation. Keep the versions
in sync with gpui-fast when updating GPUI. The rest of GPUI is unmodified.
