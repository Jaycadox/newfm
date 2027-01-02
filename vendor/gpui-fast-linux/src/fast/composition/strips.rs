//! NewFM: content the compositor moves, in synchronized subsurfaces.
//!
//! A strip holds more of a list than shows. Scrolling it sets which part of
//! its buffer shows, which takes two commits and nothing of the GPU. Every
//! change is cached by the compositor until the window's own surface commits,
//! so rows, scrollbar and window always change in the same frame.

use super::wayland::{WaylandSubsurface, raw_window};
use crate::linux::wayland::window::WaylandWindow;
use gpui::{Bounds, DevicePixels, Scene, StripFrame};
use gpui_renderer_wgpu::{StripSurface, WgpuSurfaceConfig};
use std::time::{Duration, Instant};

/// How long hidden strips are kept for the next scroll.
const KEEP: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(crate) struct Strips {
    strips: Vec<Strip>,
    shown: bool,
    hidden_at: Option<Instant>,
    failed: bool,
}

struct Strip {
    // The swapchain goes before the surface it presents to.
    buffers: Option<StripSurface>,
    subsurface: WaylandSubsurface,
    bounds: Option<Bounds<i32>>,
    source: Option<(i32, i32, i32)>,
}

impl Strip {
    fn destroy(mut self) {
        self.buffers.take();
        self.subsurface.destroy();
    }
}

impl Strips {
    pub(crate) fn destroy(&mut self) {
        for strip in self.strips.drain(..) {
            strip.destroy();
        }
        self.shown = false;
    }
}

pub(crate) fn supported(window: &WaylandWindow) -> bool {
    let state = window.borrow();
    !state.strips.failed
        && state.globals.viewporter.is_some()
        && state.globals.fast_subcompositor.is_some()
}

/// Takes the strips away with the window's next commit.
pub(crate) fn hide(window: &WaylandWindow) {
    let mut state = window.0.state_mut();
    if !state.strips.shown {
        return;
    }
    for strip in &state.strips.strips {
        strip.subsurface.surface.attach(None, 0, 0);
        strip.subsurface.surface.commit();
    }
    state.strips.shown = false;
    state.strips.hidden_at = Some(Instant::now());
    let executor = state.globals.executor.clone();
    let owner = std::rc::Rc::downgrade(&window.0.state_rc());
    drop(state);
    let timer = executor.background_executor().timer(KEEP);
    executor
        .spawn(async move {
            timer.await;
            if let Some(state) = owner.upgrade() {
                let strips = &mut state.borrow_mut().strips;
                if !strips.shown && strips.hidden_at.is_some_and(|at| at.elapsed() >= KEEP) {
                    strips.destroy();
                }
            }
        })
        .detach();
}

pub(crate) fn draw(window: &WaylandWindow, frames: &[StripFrame], content: Option<&Scene>) -> bool {
    if window.owes_content() && content.is_none() {
        return false;
    }
    let scale = window.scale();
    // Anywhere between two logical pixels a strip would be blurred.
    let logical = |v: DevicePixels| {
        let v = v.0 as f32 / scale;
        ((v - v.round()).abs() < 1e-2).then_some(v.round() as i32)
    };
    let mut places = Vec::with_capacity(frames.len());
    for frame in frames {
        let (Some(x), Some(y), Some(width), Some(height)) = (
            logical(frame.bounds.origin.x),
            logical(frame.bounds.origin.y),
            logical(frame.bounds.size.width),
            logical(frame.bounds.size.height),
        ) else {
            return false;
        };
        places.push(Bounds {
            origin: gpui::point(x, y),
            size: gpui::size(width, height),
        });
    }
    if let Err(error) = show(window, frames, &places) {
        log::warn!("Scrolling without subsurfaces: {error:#}");
        let mut state = window.0.state_mut();
        state.strips.failed = true;
        return false;
    }
    match content {
        Some(scene) => window.draw_content(scene),
        None => {
            window.commit_strips();
            gpui_renderer_wgpu::trace_moved();
        }
    }
    true
}

fn show(
    window: &WaylandWindow,
    frames: &[StripFrame],
    places: &[Bounds<i32>],
) -> anyhow::Result<()> {
    let mut state = window.0.state_mut();
    let state = &mut *state;
    let strips = &mut state.strips;
    let renderer = state
        .renderer
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("the window has no renderer"))?;
    // Whatever this leaves half done, the next whole frame takes away.
    strips.shown = true;
    while strips.strips.len() > frames.len() {
        if let Some(strip) = strips.strips.pop() {
            strip.destroy();
        }
    }
    for (i, (frame, place)) in frames.iter().zip(places).enumerate() {
        if strips.strips.len() == i {
            let mut subsurface = WaylandSubsurface::new(&state.globals, true)?;
            // The window goes on getting all input, in its own coordinates.
            let none = state.globals.compositor.create_region(&state.globals.qh, ());
            subsurface.surface.set_input_region(Some(&none));
            none.destroy();
            let made = subsurface
                .attach(&state.globals, &state.surface)
                .map(|_| ())
                .and_then(|()| raw_window(&subsurface.surface))
                .and_then(|raw| {
                    renderer.create_strip(
                        &raw,
                        WgpuSurfaceConfig {
                            size: frame.size,
                            transparent: true,
                            preferred_present_mode: None,
                        },
                    )
                });
            let buffers = match made {
                Ok(buffers) => buffers,
                Err(error) => {
                    subsurface.destroy();
                    return Err(error);
                }
            };
            strips.strips.push(Strip {
                buffers: Some(buffers),
                subsurface,
                bounds: None,
                source: None,
            });
        }
        let strip = &mut strips.strips[i];
        let surface = &strip.subsurface.surface;
        let viewport = strip
            .subsurface
            .viewport
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no viewporter"))?;
        let mut changed = false;
        if strip.bounds != Some(*place) {
            if let Some(subsurface) = &strip.subsurface.subsurface {
                subsurface.set_position(place.origin.x, place.origin.y);
            }
            viewport.set_destination(place.size.width, place.size.height);
            strip.bounds = Some(*place);
            changed = true;
        }
        let source = (
            frame.top.0,
            frame.bounds.size.width.0,
            frame.bounds.size.height.0,
        );
        if strip.source != Some(source) {
            viewport.set_source(0., source.0 as f64, source.1 as f64, source.2 as f64);
            strip.source = Some(source);
            changed = true;
        }
        if let Some(scene) = frame.scene {
            if frame.opaque {
                let all = state.globals.compositor.create_region(&state.globals.qh, ());
                all.add(0, 0, place.size.width, place.size.height);
                surface.set_opaque_region(Some(&all));
                all.destroy();
            }
            let buffers = strip
                .buffers
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("the strip has no buffers"))?;
            anyhow::ensure!(
                renderer.draw_strip(buffers, frame.size, scene),
                "a strip could not be drawn"
            );
        } else if changed {
            // Not every compositor repaints for a new crop alone.
            surface.damage_buffer(0, 0, frame.size.width.0, frame.size.height.0);
            surface.commit();
        }
    }
    Ok(())
}
