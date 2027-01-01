//! The resident part of a NewFM window. All generations use this one
//! instance of GPUI, its event loop and its element arenas. The loader only
//! admits modules linked to these exact runtime and standard library bytes.
use gpui::{App, Window};
use std::{cell::Cell, fs::File, os::fd::OwnedFd};

/// Borrowed by the incoming UI only for the duration of its attach call.
/// No application types, entities or callbacks are copied between builds.
#[repr(C)]
pub struct Display<'a> {
    pub window: &'a mut Window,
    pub app: &'a mut App,
    pub workspace: &'a [u8],
    pub terminals: &'a [OwnedFd],
    pub executable: &'a File,
    pub compatibility: [u8; 32],
    pub publish: extern "C" fn(i32, i32),
    pub module: &'a File,
    pub revision: &'a str,
    pub installing: bool,
}

pub type Attach = extern "C" fn(&mut Display<'_>) -> bool;

thread_local! {
    static CLOSE: Cell<Option<fn()>> = const { Cell::new(None) };
    static COUNT: Cell<u8> = const { Cell::new(0) };
}

pub fn on_close(f: fn()) {
    CLOSE.set(Some(f));
}

pub fn close() {
    if let Some(f) = CLOSE.take() {
        f();
    }
}

pub fn can_replace() -> bool {
    // A renderer or I/O callback may still have a return address in an
    // older module. Keep it mapped and bound the number of generations
    // retained by a single, continuously open window.
    COUNT.get() < 2
}

pub fn replaced() {
    COUNT.set(COUNT.get().saturating_add(1));
}

/// GPUI retains the original platform renderer. Settings in later UIs must
/// reach that renderer's state even when the UI links its own copy of WGPU.
pub struct Renderer {
    pub lcd: fn(Option<bool>),
    pub backdrops: fn(bool),
    pub after_present: fn(Box<dyn FnOnce()>),
}

static RENDERER: std::sync::OnceLock<Renderer> = std::sync::OnceLock::new();

pub fn register(renderer: Renderer) {
    let _ = RENDERER.set(renderer);
}
pub fn renderer() -> Option<&'static Renderer> {
    RENDERER.get()
}
