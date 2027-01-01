//! The release entry point. This executable contains no application state.
//! Put the toolchain runtime in scope before loading the UI, then let the
//! first UI drive GPUI's event loop for the lifetime of the window.
#[path = "../runtime/bundle.rs"]
mod bundle;
#[path = "../update/handoff/handles.rs"]
mod handles;
#[path = "../runtime/pages.rs"]
mod pages;
use anyhow::{Context, Result};
use std::{fs::File, os::fd::AsRawFd};

static COMPONENTS: std::sync::OnceLock<[i32; 3]> = std::sync::OnceLock::new();

extern "C" fn publish(program: i32, module: i32) {
    let Some(mut components) = COMPONENTS.get().copied() else {
        return;
    };
    let file = if program < 0 {
        File::open("/proc/self/exe")
    } else {
        components[2] = module;
        File::open(format!("/proc/self/fd/{program}"))
    };
    if let Ok(file) = file {
        let _ = pages::publish(&file, components);
    }
}

fn start() -> Result<()> {
    let package = File::open("/proc/self/exe")?;
    let bundle = bundle::Bundle::read(&package)?;
    let cached = if bundle.embedded() {
        pages::receive(&package, &bundle).ok()
    } else {
        None
    };
    let files = if let Some(files) = cached {
        files
    } else {
        [
            bundle.open(&package, 0)?,
            bundle.open(&package, 1)?,
            bundle.open(&package, 2)?,
        ]
    };
    let mut loaded = Vec::new();
    let mut native = [-1; 3];
    for (index, file) in files.into_iter().enumerate() {
        if bundle.embedded() {
            native[index] = file.as_raw_fd();
        }
        let lib = bundle::load(&file)
            .with_context(|| format!("Could not load NewFM component {}", index + 1))?;
        loaded.push((file, lib));
    }
    let (_, ui) = &loaded[2];
    if bundle.embedded() {
        let _ = COMPONENTS.set(native);
    }
    let host = bundle::Host {
        compatibility: bundle.compatibility,
        publish,
    };
    // SAFETY: the entry point and argument layout are versioned together.
    // Nothing in the runtime is unloaded while worker threads may remain.
    let run = unsafe { ui.get::<extern "C" fn(&bundle::Host)>(b"newfm_run_v1")? };
    run(&host);
    std::mem::forget(loaded);
    Ok(())
}
fn main() {
    if let Err(e) = start() {
        eprintln!("NewFM: {e:#}");
        std::process::exit(1);
    }
}
