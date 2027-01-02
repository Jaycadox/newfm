//! The resident part of a NewFM window. All generations use this one
//! instance of GPUI, its event loop and its element arenas. The loader only
//! admits modules linked to these exact runtime and standard library bytes.
//!
//! Every change here makes the next update restart. Keep policy in the
//! application, and use `provide` for anything new that a later build should
//! find in a window opened by this one.
use gpui::{App, Window};
use std::{cell::Cell, collections::BTreeMap, fs::File, os::fd::OwnedFd, sync::Mutex};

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
    static COUNT: Cell<u32> = const { Cell::new(0) };
}

pub fn on_close(f: fn()) {
    CLOSE.set(Some(f));
}

pub fn close() {
    if let Some(f) = CLOSE.take() {
        f();
    }
}

/// How many times this window has changed builds.
pub fn replacements() -> u32 {
    COUNT.get()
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

/// A named capability of the build that opened the window. Plain bytes in and
/// out, so neither side depends on the other's types.
pub type Service = fn(&[u8]) -> Vec<u8>;
static SERVICES: Mutex<BTreeMap<String, Service>> = Mutex::new(BTreeMap::new());

pub fn provide(name: &str, service: Service) {
    if let Ok(mut all) = SERVICES.lock() {
        all.insert(name.to_owned(), service);
    }
}
pub fn service(name: &str) -> Option<Service> {
    SERVICES.lock().ok()?.get(name).copied()
}
