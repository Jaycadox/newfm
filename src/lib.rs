//! Release builds can keep GPUI running while replacing the application.
//! A plain cargo build continues to produce the standalone development binary.
#![cfg(feature = "live-update")]
include!("main.rs");

#[unsafe(no_mangle)]
pub extern "C" fn newfm_run_v1(host: &runtime::Host) {
    newfm_display::register(newfm_display::Renderer {
        lcd: gpui_renderer_wgpu::set_lcd_override,
        backdrops: gpui_renderer_wgpu::enable_backdrops,
        after_present: gpui_renderer_wgpu::after_next_present,
    });
    runtime::init(host);
    main();
}
