//! Shared low-rate progress for cancellable background tools.
use anyhow::{Result, ensure};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
#[derive(Default, Clone)]
pub struct Progress(Arc<Inner>);
#[derive(Default)]
struct Inner {
    cancel: AtomicBool,
    state: Mutex<(String, f32)>,
}
impl Progress {
    pub fn set(&self, label: impl Into<String>, done: f32) {
        *self.0.state.lock().unwrap() = (label.into(), done.clamp(0., 1.))
    }
    pub fn status(&self) -> (String, f32) {
        self.0.state.lock().unwrap().clone()
    }
    pub fn cancel(&self) {
        self.0.cancel.store(true, Ordering::Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled(), "Cancelled");
        Ok(())
    }
}
