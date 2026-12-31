use super::*;

#[derive(Default)]
pub struct Motion {
    last: Option<Instant>,
    frame: Option<Instant>,
    velocity: f32,
    target: Option<UniformListScrollHandle>,
    scheduled: bool,
}
impl Motion {
    pub fn stop(&mut self) {
        self.last = None;
        self.velocity = 0.;
        self.target = None;
        self.frame = None
    }
    fn step(h: &ScrollHandle, dy: f32) -> bool {
        let old = f32::from(h.offset().y);
        let new = (old + dy).clamp(-f32::from(h.max_offset().y).max(0.), 0.);
        h.set_offset(point(px(0.), px(new)));
        new != old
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
                let Some(target) = s.motion.target.as_ref() else {
                    return;
                };
                if s.dialog.is_some()
                    || !s
                        .panes
                        .iter()
                        .any(|p| std::rc::Rc::ptr_eq(&p.tab().scroll.0, &target.0))
                {
                    s.motion.stop();
                    return;
                }
                let now = Instant::now();
                let since = now.duration_since(s.motion.last.unwrap()).as_secs_f32();
                let dt = now
                    .duration_since(s.motion.frame.replace(now).unwrap())
                    .as_secs_f32()
                    .min(0.05);
                if since > 0.041 {
                    let decay = (-dt / 0.185).exp();
                    let dy = s.motion.velocity * 0.185 * (1. - decay);
                    s.motion.velocity *= decay;
                    if s.motion.velocity.abs() < 22.
                        || !Self::step(&target.0.borrow().base_handle, dy)
                    {
                        s.motion.stop();
                        return;
                    }
                    cx.notify()
                }
                s.motion.schedule(w, cx);
            });
        });
    }
    fn scroll(
        &mut self,
        target: UniformListScrollHandle,
        dy: f32,
        w: &Window,
        cx: &mut Context<Browser>,
    ) {
        if dy == 0. {
            return;
        }
        if !Self::step(&target.0.borrow().base_handle, dy) {
            self.stop();
            return;
        }
        let now = Instant::now();
        let dt = self
            .last
            .map_or(1., |t| now.duration_since(t).as_secs_f32());
        self.velocity = if dt > 0.065
            || self.velocity * dy < 0.
            || !self
                .target
                .as_ref()
                .is_some_and(|t| std::rc::Rc::ptr_eq(&t.0, &target.0))
        {
            0.
        } else {
            (self.velocity * 0.58 + 0.42 * dy / dt.max(0.006)).clamp(-5500., 5500.)
        };
        self.last = Some(now);
        self.frame = Some(now);
        self.target = Some(target);
        if self.velocity.abs() > 22. {
            self.schedule(w, cx)
        }
        cx.notify();
    }
}
impl Browser {
    pub fn row_height(&self, i: usize) -> f32 {
        let t = self.panes[i].tab();
        let base = if t.grid {
            if self.settings.large { 202. } else { 158. }
        } else if self.settings.compact {
            23.
        } else {
            28.
        };
        (base * t.scale()).round()
    }
    pub fn zoom(
        &mut self,
        i: usize,
        at: Point<Pixels>,
        ratio: f32,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        self.motion.stop();
        let t = self.panes[i].tab();
        let h = t.scroll.0.borrow().base_handle.clone();
        let old_cols = self.columns(w, i);
        let bounds = h.bounds();
        let y = f32::from(at.y - bounds.origin.y).max(0.);
        let x =
            (f32::from(at.x - bounds.origin.x) / self.pane_width(w, i).max(1.)).clamp(0., 0.999);
        let row = (y - f32::from(h.offset().y)) / self.row_height(i);
        let item = row.floor() as usize * old_cols + (x * old_cols as f32) as usize;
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
        let offset = y - ((item / cols) as f32 + row.fract()) * self.row_height(i);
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
                        if s.dialog.is_some() {
                            return;
                        }
                        let Some(i) = s.panes.iter().position(|p| {
                            !p.tab().ids.is_empty()
                                && p.tab()
                                    .scroll
                                    .0
                                    .borrow()
                                    .base_handle
                                    .bounds()
                                    .contains(&e.position)
                        }) else {
                            return;
                        };
                        let handle = s.panes[i].tab().scroll.clone();
                        if e.modifiers.control {
                            let dy = f32::from(e.delta.pixel_delta(px(38.)).y);
                            s.zoom(i, e.position, (dy * 0.003).clamp(-0.24, 0.24).exp(), w, cx);
                        } else if let ScrollDelta::Pixels(d) = e.delta
                            && matches!(e.source, ScrollSource::Pointer)
                        {
                            s.motion.scroll(handle, f32::from(d.y) * 1.7, w, cx);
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
