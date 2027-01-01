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
    start: f32,
    length: f32,
}
#[derive(Default)]
struct Inner {
    cancel: AtomicBool,
    state: Mutex<(String, f32)>,
}
impl Progress {
    pub fn step(&self, label: String, index: usize, count: usize) -> Self {
        let (label, start, length) = if let Some(parent) = &self.1 {
            (
                format!("{}  ·  {label}", parent.label),
                parent.start,
                parent.length,
            )
        } else {
            (label, 0., 1.)
        };
        let span = length * 0.96 / count.max(1) as f32;
        Self(
            self.0.clone(),
            Some(Arc::new(Step {
                label,
                start: start + 0.01 * length + span * index as f32,
                length: span,
            })),
        )
    }
    pub fn set(&self, label: impl Into<String>, done: f32) {
        let done = done.clamp(0., 1.);
        let label = label.into();
        let value = if let Some(step) = &self.1 {
            (
                format!("{}  ·  {label}", step.label),
                step.start + step.length * done,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_pages_stay_inside_their_file_and_share_cancellation() {
        let job = Progress::default();
        let file = job.step("File 3".into(), 2, 4);
        let page = file.step("Page 2".into(), 1, 5);
        page.set("Encoding", 0.5);
        let (label, fraction) = job.status();
        assert_eq!(label, "File 3  ·  Page 2  ·  Encoding");
        assert!((0.55..0.58).contains(&fraction));
        job.cancel();
        assert!(page.cancelled());
    }
}
