use super::*;
use std::rc::Rc;
#[derive(Default)]
pub struct Motion {
    last: Option<Instant>,
    frame: Option<Instant>,
    velocity: f32,
    bounce: f32,
    spring_velocity: f32,
    samples: VecDeque<(Instant, f32)>,
    target: Option<UniformListScrollHandle>,
    scheduled: bool,
}
impl Motion {
    pub fn stop(&mut self) {
        let scheduled = self.scheduled;
        *self = Self {
            scheduled,
            ..Default::default()
        };
    }
    fn matches(&self, h: &UniformListScrollHandle) -> bool {
        self.target.as_ref().is_some_and(|t| Rc::ptr_eq(&t.0, &h.0))
    }
    pub fn displacement(&self, h: &UniformListScrollHandle) -> f32 {
        if self.matches(h) {
            self.bounce.round()
        } else {
            0.
        }
    }
    // Keep virtual-list offsets valid. Rubber-band only the clipped content.
    fn step(&mut self, dy: f32) {
        let Some(target) = &self.target else { return };
        let h = target.0.borrow().base_handle.clone();
        let max = f32::from(h.max_offset().y).max(0.);
        let offset = h.offset();
        let wanted = f32::from(offset.y) + dy;
        let next = wanted.clamp(-max, 0.);
        h.set_offset(point(offset.x, px(next)));
        let excess = wanted - next;
        if excess.abs() > 0.01 && max > 0. {
            let limit = (f32::from(h.bounds().size.height) * 0.19).clamp(18., 82.);
            let drag = (1. - self.bounce.abs() / limit).max(0.);
            self.bounce = (self.bounce + excess * 0.43 * drag).clamp(-limit, limit);
            self.spring_velocity = (self.velocity * 0.34).clamp(-1150., 1150.);
            self.velocity = 0.;
        } else if dy * self.bounce < 0. {
            self.bounce = 0.;
            self.spring_velocity = 0.
        }
    }
    fn tick(&mut self, dt: f32) {
        if self.velocity.abs() > 15. {
            let decay = (-dt / 0.185).exp();
            let dy = self.velocity * 0.185 * (1. - decay);
            self.velocity *= decay;
            self.step(dy);
        } else {
            self.velocity = 0.
        }
        // Closed-form critically damped spring, independent of refresh rate.
        let rate = 19.;
        let decay = (-dt * rate).exp();
        let impulse = self.spring_velocity + rate * self.bounce;
        self.bounce = (self.bounce + impulse * dt) * decay;
        self.spring_velocity = (self.spring_velocity - impulse * rate * dt) * decay;
    }
    fn schedule(&mut self, w: &Window, cx: &Context<Browser>) {
        if self.scheduled {
            return;
        }
        self.scheduled = true;
        let view = cx.weak_entity();
        w.on_next_frame(move |w, cx| {
            let _ = view.update(cx, |s, cx| {
                s.motion.scheduled = false;
                if s.motion.target.is_none() {
                    return;
                }
                if s.dialog.is_some() {
                    s.motion.stop();
                    cx.notify();
                    return;
                }
                let now = Instant::now();
                let since = now.duration_since(s.motion.last.unwrap()).as_secs_f32();
                let dt = now
                    .duration_since(s.motion.frame.replace(now).unwrap())
                    .as_secs_f32()
                    .min(0.05);
                if since >= 0.026 {
                    s.motion.tick(dt);
                    cx.notify();
                    if s.motion.velocity == 0.
                        && s.motion.bounce.abs() < 0.4
                        && s.motion.spring_velocity.abs() < 5.
                    {
                        s.motion.stop();
                        return;
                    }
                }
                s.motion.schedule(w, cx)
            });
        });
    }
    fn sample(&mut self, now: Instant, dy: f32) {
        if self
            .samples
            .back()
            .is_some_and(|(t, last)| now.duration_since(*t).as_secs_f32() > 0.07 || dy * last < 0.)
        {
            self.samples.clear()
        }
        self.samples.push_back((now, dy));
        while self
            .samples
            .front()
            .is_some_and(|(time, _)| now.duration_since(*time).as_secs_f32() > 0.085)
        {
            self.samples.pop_front();
        }
        let elapsed = now.duration_since(self.samples[0].0).as_secs_f32();
        // libinput often ends a flick with tiny deltas. Measure travel over
        // the last several frames so a single slow sample cannot erase it.
        let dt = (elapsed / (self.samples.len() - 1).max(1) as f32).clamp(0.006, 0.018);
        self.velocity = if self.samples.len() < 2 {
            0.
        } else {
            (self.samples.iter().map(|p| p.1).sum::<f32>() / (elapsed + dt)).clamp(-7400., 7400.)
        };
    }
    fn scroll(
        &mut self,
        target: UniformListScrollHandle,
        dy: f32,
        w: &Window,
        cx: &mut Context<Browser>,
    ) {
        if dy.abs() < 0.001 {
            return;
        }
        let now = Instant::now();
        if !self.matches(&target) {
            self.stop();
            self.target = Some(target)
        }
        self.sample(now, dy * 0.61);
        self.step(dy);
        self.last = Some(now);
        self.frame = Some(now);
        self.schedule(w, cx);
        cx.notify();
    }
}
impl Browser {
    pub fn row_height(&self, i: usize) -> f32 {
        let t = self.view_tab(i);
        let base = if t.grid {
            if self.settings.large { 202. } else { 158. }
        } else if self.settings.compact {
            23.
        } else {
            28.
        };
        (base * t.scale()).round()
    }
    pub fn pinch_event(&mut self, i: usize, e: &PinchEvent, w: &Window, cx: &mut Context<Self>) {
        match e.phase {
            TouchPhase::Started => {
                self.pinch = None;
                self.grid_lock = None;
                if self.panes[i].tab().grid {
                    self.grid_lock = Some((i, self.columns(w, i)))
                }
                self.zoom_around(i, e.position, 1., true, w, cx)
            }
            TouchPhase::Moved => self.zoom_around(i, e.position, 1. + e.delta, true, w, cx),
            _ => {
                self.grid_lock = None;
                self.zoom_around(i, e.position, 1., true, w, cx);
                self.pinch = None
            }
        }
    }
    pub fn zoom(
        &mut self,
        i: usize,
        at: Point<Pixels>,
        ratio: f32,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.pinch = None;
        self.zoom_around(i, at, ratio, false, w, cx)
    }
    fn zoom_around(
        &mut self,
        i: usize,
        at: Point<Pixels>,
        ratio: f32,
        gesture: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.motion.stop();
        let t = self.view_tab(i);
        let at_handle = self
            .sections(i, w)
            .into_iter()
            .find(|sec| sec.handle.0.borrow().base_handle.bounds().contains(&at))
            .map(|sec| sec.handle)
            .unwrap_or(&t.scroll);
        let h = at_handle.0.borrow().base_handle.clone();
        let old_cols = self.columns(w, i);
        let bounds = h.bounds();
        let y = f32::from(at.y - bounds.origin.y).max(0.);
        let x =
            (f32::from(at.x - bounds.origin.x) / self.pane_width(w, i).max(1.)).clamp(0., 0.999);
        let row = (y - f32::from(h.offset().y)) / self.row_height(i);
        let item = row.floor() as usize * old_cols + (x * old_cols as f32) as usize;
        // Preserve the original item through every column reflow of a pinch.
        let (_, item, fraction) = if gesture {
            *self.pinch.get_or_insert((i, item, row.fract()))
        } else {
            (i, item, row.fract())
        };
        let t = self.panes[i].tab_mut();
        let scale = if ratio == 0. {
            1.
        } else {
            (t.scale() * ratio).clamp(
                if t.grid { 0.65 } else { 0.85 },
                if t.grid { 2.35 } else { 1.85 },
            )
        };
        t.zoom[t.grid as usize] = scale;
        let cols = self.columns(w, i);
        let offset = y - ((item / cols) as f32 + fraction) * self.row_height(i);
        h.set_offset(point(px(0.), px(offset.min(0.))));
        cx.notify()
    }
    pub fn gestures(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, _, w, _| {
                w.on_mouse_event(move |e: &ScrollEvent, phase, w, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = view.update(cx, |s, cx| {
                        if s.dialog == Some(Cmd::Filter) {
                            let dy = f32::from(e.delta.pixel_delta(px(16.)).y);
                            s.search_pixels -= dy;
                            let steps = (s.search_pixels / 36.).trunc() as isize;
                            if steps != 0 {
                                s.search_pixels -= steps as f32 * 36.;
                                s.move_result(steps, w, cx)
                            }
                            cx.stop_propagation();
                            return;
                        }
                        if s.dialog.is_some() {
                            return;
                        }
                        let hit = |h: &UniformListScrollHandle| {
                            h.0.borrow().base_handle.bounds().contains(&e.position)
                        };
                        let pane = (0..if s.full { 0 } else { s.panes.len() }).find_map(|i| {
                            if !s.workspace.visible(w, i) {
                                return None;
                            }
                            s.sections(i, w)
                                .into_iter()
                                .find(|sec| hit(sec.handle))
                                .map(|sec| (Some(i), sec.handle.clone()))
                        });
                        let inspector = || {
                            if !s.workspace.visible(w, PREVIEW) && !s.full {
                                return None;
                            }
                            s.folder_preview
                                .as_ref()
                                .and_then(|_| {
                                    s.sections(PREVIEW, w)
                                        .into_iter()
                                        .find(|sec| hit(sec.handle))
                                        .map(|sec| sec.handle)
                                })
                                .or_else(|| s.text.document().map(|_| &s.text.scroll))
                                .filter(|h| hit(h))
                                .map(|h| (None, h.clone()))
                        };
                        let Some((pane, handle)) = pane.or_else(inspector) else {
                            return;
                        };
                        if e.modifiers.control
                            && let Some(i) = pane
                        {
                            let dy = f32::from(e.delta.pixel_delta(px(38.)).y);
                            s.zoom(i, e.position, (dy * 0.003).clamp(-0.24, 0.24).exp(), w, cx);
                        } else if let ScrollDelta::Pixels(d) = e.delta
                            && matches!(e.source, ScrollSource::Pointer)
                        {
                            if d.y.abs() <= d.x.abs() {
                                if pane.is_some() {
                                    cx.stop_propagation()
                                }
                                return;
                            }
                            s.motion.scroll(handle, f32::from(d.y) * 2.65, w, cx)
                        } else {
                            s.motion.stop();
                            return;
                        }
                        cx.stop_propagation();
                    });
                });
            },
        )
        .absolute()
    }
}

#[cfg(test)]
mod tests {
    use super::Motion;
    use std::time::{Duration, Instant};
    #[test]
    fn flick_survives_tail_and_reverses() {
        let mut m = Motion::default();
        let start = Instant::now();
        for (i, dy) in [10., 18., 25., 15., 5., 0.3].into_iter().enumerate() {
            m.sample(start + Duration::from_millis(10 * i as u64), dy)
        }
        assert!(m.velocity > 1000.);
        m.sample(start + Duration::from_millis(60), -2.);
        assert_eq!(m.velocity, 0.);
    }
    #[test]
    fn spring_settles_at_any_frame_rate() {
        for fps in [30, 60, 144] {
            let mut m = Motion {
                bounce: 52.,
                spring_velocity: 450.,
                ..Default::default()
            };
            for _ in 0..fps {
                m.tick(1. / fps as f32)
            }
            assert!(m.bounce.abs() < 0.01);
        }
    }
}

// Sway's virtual pointer protocol lacks a pinch request. Dispatch at GPUI's
// native event boundary in the dedicated smoke-test executable only.
#[cfg(feature = "ui-test")]
pub fn simulate_pinch(w: &mut Window) {
    fn frame(w: &mut Window, cx: &mut App, index: usize) {
        let phase = match index {
            0 => TouchPhase::Started,
            7 => TouchPhase::Ended,
            _ => TouchPhase::Moved,
        };
        let position = w.mouse_position();
        w.dispatch_event(
            PlatformInput::Pinch(PinchEvent {
                position,
                phase,
                delta: if index > 0 && index < 7 { 0.05 } else { 0. },
                modifiers: Default::default(),
            }),
            cx,
        );
        if index < 7 {
            w.on_next_frame(move |w, cx| frame(w, cx, index + 1))
        }
    }
    w.on_next_frame(|w, cx| frame(w, cx, 0));
}
