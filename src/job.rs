//! Shared low-rate progress for cancellable background tools.
use anyhow::{Result, ensure};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
#[derive(Default, Clone)]
pub struct Progress(Arc<Inner>, Option<Arc<Step>>);
struct Step {
    label: String,
    index: usize,
    count: usize,
}
#[derive(Default)]
struct Inner {
    cancel: AtomicBool,
    state: Mutex<(String, f32)>,
}
impl Progress {
    pub fn step(&self, label: String, index: usize, count: usize) -> Self {
        Self(
            self.0.clone(),
            Some(Arc::new(Step {
                label,
                index,
                count,
            })),
        )
    }
    pub fn set(&self, label: impl Into<String>, done: f32) {
        let done = done.clamp(0., 1.);
        let label = label.into();
        let value = if let Some(step) = &self.1 {
            (
                format!("{}  ·  {label}", step.label),
                0.01 + 0.96 * (step.index as f32 + done) / step.count.max(1) as f32,
            )
        } else {
            (label, done)
        };
        *self.0.state.lock().unwrap() = value;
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
