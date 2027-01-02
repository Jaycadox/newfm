use super::*;

#[derive(Default)]
pub struct Scrolls {
    pub places: ScrollHandle,
    pub settings: ScrollHandle,
    pub sort: ScrollHandle,
    pub panels: ScrollHandle,
    pub git: [ScrollHandle; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Files(usize, &'static str),
    Code,
    Editor(EntityId),
    Diagnostics(EntityId),
    Database,
    Places,
    Tools(crate::ui::tools::Kind),
    ToolDetails(crate::ui::tools::Kind),
    TaskFacts,
    TaskOverview,
    Settings,
    Downloads,
    Properties,
    Stores,
    Sort,
    Panels,
    Git(usize),
    Picker,
    Tabs(usize),
    TerminalTabs,
    Terminal(usize),
    Search(usize),
    Carousel,
    Pages,
}
impl Surface {
    fn horizontal(self) -> bool {
        matches!(self, Self::Tabs(_) | Self::TerminalTabs | Self::Carousel)
    }
}

// Time for an unassisted flick to slow to 1/e of its speed. Keep the
// decay and its integral together so a monitor switch cannot change travel.
const GLIDE: f32 = 0.32;
const MAX_SPEED: f32 = 11400.;
const RELEASE_GAP: Duration = Duration::from_millis(26);
// Motion only changes viewport offsets. Keep these writes independent of
// the browser entity so GPUI can keep rows, shapes and hitboxes on screen.
#[derive(Default, Clone)]
pub struct Controller(std::rc::Rc<std::cell::RefCell<Motion>>);

impl Controller {
    pub fn stop(&self) {
        self.0.borrow_mut().stop();
    }
}

#[derive(Default)]
struct Motion {
    last: Option<Instant>,
    frame: Option<Instant>,
    velocity: f32,
    carry: f32,
    lifted: bool,
    bounce: f32,
    sprung: bool,
    spring_velocity: f32,
    samples: VecDeque<(Instant, f32)>,
    target: Option<(WindowId, Surface)>,
    handle: Option<ScrollHandle>,
    extent: f32,
    remainder: f32,
    scheduled: Option<WindowId>,
}
impl Motion {
    pub fn stop(&mut self) {
        *self = Self {
            scheduled: self.scheduled,
            ..Default::default()
        };
    }
    fn impact(&mut self, excess: f32) {
        if excess.abs() < 0.001 {
            return;
        }
        let limit = (self.extent * 0.19).clamp(8., 82.);
        let drag = (1. - self.bounce.abs() / limit).max(0.);
        self.bounce = (self.bounce + excess * 0.43 * drag).clamp(-limit, limit);
        self.spring_velocity = (self.velocity * 0.34).clamp(-1150., 1150.);
        self.velocity = 0.;
        self.carry = 0.;
    }
    fn coast(&mut self, dt: f32) -> f32 {
        if self.velocity.abs() <= 20. {
            self.velocity = 0.;
            return 0.;
        }
        let decay = (-dt / GLIDE).exp();
        let delta = self.velocity * GLIDE * (1. - decay);
        self.velocity *= decay;
        delta
    }
    fn spring(&mut self, dt: f32) {
        let rate = 19.;
        let decay = (-dt * rate).exp();
        let impulse = self.spring_velocity + rate * self.bounce;
        self.bounce = (self.bounce + impulse * dt) * decay;
        self.spring_velocity = (self.spring_velocity - impulse * rate * dt) * decay;
    }
    // Return the distance from the previous swipe while the new one is
    // in contact. Use the preceding velocity once per gesture, never once
    // per input packet. Reversals brake immediately.
    fn sample(&mut self, now: Instant, dy: f32) -> f32 {
        let previous = self.samples.back().copied();
        let gap = previous.map_or(Duration::MAX, |(t, _)| now.saturating_duration_since(t));
        let reverse = previous.is_some_and(|(_, v)| v * dy < 0.);
        let start = self.lifted || gap > Duration::from_millis(56) || reverse;
        self.lifted = false;
        if start {
            self.samples.clear();
            self.carry = if !reverse
                && gap < Duration::from_millis(520)
                && self.velocity * dy > 0.
                && self.velocity.abs() >= 115.
            {
                self.velocity * 0.92
            } else {
                0.
            };
        }
        self.samples.push_back((now, dy));
        while self.samples.len() > 32
            || self
                .samples
                .front()
                .is_some_and(|(t, _)| now.saturating_duration_since(*t) > Duration::from_millis(85))
        {
            self.samples.pop_front();
        }
        if self.samples.len() < 2 {
            // One tiny nudge after a flick should still let the user stop.
            self.velocity = if dy.abs() >= 1.5 { self.carry } else { 0. };
            return 0.;
        }
        let elapsed = now
            .saturating_duration_since(self.samples[0].0)
            .as_secs_f32();
        let dt = (elapsed / (self.samples.len() - 1) as f32).clamp(0.006, 0.018);
        let speed = self.samples.iter().map(|p| p.1).sum::<f32>() / (elapsed + dt);
        let mut travel = 0.;
        if self.carry != 0. {
            let decay = (-gap.as_secs_f32() / GLIDE).exp();
            // Only purposeful swipes accelerate. Slow positioning gestures
            // discard the old momentum after the first few samples.
            self.carry *= ((speed.abs() - 90.) / 200.).clamp(0., 1.);
            if self.carry.abs() < 20. {
                self.carry = 0.;
            }
            travel = self.carry * GLIDE * (1. - decay);
            self.carry *= decay;
        }
        self.velocity = (self.carry + speed.clamp(-8200., 8200.)).clamp(-MAX_SPEED, MAX_SPEED);
        travel
    }
}

// Keep the viewport, hitbox and scrollbar stationary. Only the contents
// translate at an edge, without invalidating virtual-list scroll offsets.
pub(super) struct Viewport {
    child: AnyElement,
    view: WeakEntity<Browser>,
    key: Surface,
    handle: Option<ScrollHandle>,
    motion: Option<(WindowId, Surface)>,
    bounce: f32,
}
impl Element for Viewport {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(w, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let hit = w.insert_hitbox(bounds, HitboxBehavior::Normal);
        let shift = if self.motion == Some((w.window_handle().window_id(), self.key)) {
            px(self.bounce.round())
        } else {
            px(0.)
        };
        let delta = if self.key.horizontal() {
            point(shift, px(0.))
        } else {
            point(px(0.), shift)
        };
        w.with_content_mask(Some(ContentMask { bounds }), |w| {
            w.with_element_offset(delta, |w| self.child.prepaint(w, cx))
        });
        hit
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hit: &mut Hitbox,
        w: &mut Window,
        cx: &mut App,
    ) {
        let hit = hit.clone();
        let view = self.view.clone();
        let key = self.key;
        let handle = self.handle.clone();
        if let Surface::Files(i, _) = key {
            // Hover styling can be suppressed after using the keyboard.
            // A stationary pinch still belongs to this scroll hitbox.
            let target = hit.clone();
            let owner = view.clone();
            w.on_mouse_event(move |e: &PinchEvent, phase, w, cx| {
                if phase == DispatchPhase::Capture && target.should_handle_scroll(w) {
                    let _ = owner.update(cx, |s, cx| {
                        if s.dialog.is_none() {
                            s.pinch_event(i, e, w, cx);
                            cx.stop_propagation()
                        }
                    });
                }
            });
        }
        w.on_mouse_event(move |e: &ScrollEvent, phase, w, cx| {
            if phase == DispatchPhase::Capture && hit.should_handle_scroll(w) {
                let Some(owner) = view.upgrade() else { return };
                if e.modifiers.control
                    && let Surface::Files(i, _) = key
                    && owner.read(cx).dialog.is_none()
                {
                    let dy = f32::from(e.delta.pixel_delta(px(38.)).y);
                    if dy != 0. {
                        owner.update(cx, |s, cx| {
                            if s.view_tab_mut(i).is_some() {
                                s.zoom(i, e.position, (dy * 0.003).clamp(-0.24, 0.24).exp(), w, cx);
                            }
                        });
                    }
                    cx.stop_propagation();
                    return;
                }
                if key == Surface::Picker
                    && owner
                        .read(cx)
                        .dialog
                        .is_some_and(|a| a.is_font() || a == Cmd::SyntaxTheme)
                {
                    owner.update(cx, |s, _| {
                        s.font_scroll = true;
                        s.font_held = false;
                    });
                }
                let controller = owner.read(cx).motion.clone();
                controller.0.borrow_mut().scroll_event(
                    &owner,
                    key,
                    handle.clone(),
                    bounds.size,
                    e,
                    w,
                    cx,
                );
            }
        });
        w.with_content_mask(Some(ContentMask { bounds }), |w| self.child.paint(w, cx));
    }
}

// Discrete consumers (VT rows, search selection, carousel) retain fractional
// motion, including small direction reversals. Return only true edge overflow.
pub(super) fn steps(
    position: usize,
    end: usize,
    unit: f32,
    remainder: &mut f32,
    delta: f32,
) -> (isize, f32) {
    let total = *remainder + delta;
    let limited = total.clamp(
        -(position as f32) * unit,
        (end.saturating_sub(position) as f32) * unit,
    );
    let count = (limited / unit).trunc() as isize;
    *remainder = limited - count as f32 * unit;
    (count, total - limited)
}

impl Browser {
    pub fn viewport(
        &self,
        key: Surface,
        handle: Option<&ScrollHandle>,
        child: impl IntoElement,
        cx: &Context<Self>,
    ) -> Viewport {
        self.bound_viewport(key, handle, child, cx.weak_entity())
    }
    fn bound_viewport(
        &self,
        key: Surface,
        handle: Option<&ScrollHandle>,
        child: impl IntoElement,
        view: WeakEntity<Browser>,
    ) -> Viewport {
        let motion = self.motion.0.borrow();
        Viewport {
            child: child.into_any_element(),
            view,
            key,
            handle: handle.cloned(),
            motion: motion.target,
            bounce: motion.bounce,
        }
    }
    pub fn list_view(
        &self,
        key: Surface,
        handle: &UniformListScrollHandle,
        child: impl IntoElement,
        cx: &Context<Self>,
    ) -> Viewport {
        self.bound_list_view(key, handle, child, cx.weak_entity())
    }
    pub(super) fn bound_list_view(
        &self,
        key: Surface,
        handle: &UniformListScrollHandle,
        child: impl IntoElement,
        view: WeakEntity<Browser>,
    ) -> Viewport {
        self.bound_viewport(key, Some(&handle.0.borrow().base_handle), child, view)
    }
    fn scroll_content(
        &mut self,
        key: Surface,
        delta: f32,
        remainder: &mut f32,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Option<f32> {
        Some(match key {
            Surface::Editor(id) => {
                let Some(extra) = self.scroll_editor(id, delta, cx) else {
                    return None;
                };
                extra
            }
            Surface::Terminal(id) => {
                let Some(sh) = self.dock.sessions.get(&id) else {
                    return None;
                };
                sh.scroll(delta, self.dock.line(), remainder)
            }
            Surface::Search(i) => {
                if self.dialog != Some(Cmd::Filter) || i != self.active || self.tab().loading {
                    return None;
                }
                let t = self.tab();
                let (n, extra) = steps(
                    t.cursor.unwrap_or(0),
                    t.ids.len().saturating_sub(1),
                    36.,
                    remainder,
                    -delta,
                );
                if n != 0 {
                    self.move_result(n, w, cx)
                }
                -extra
            }
            Surface::Carousel => {
                if !self.full || !self.strip_visible {
                    return None;
                }
                let (n, extra) = steps(
                    self.preview_index(),
                    self.source_tab().ids.len().saturating_sub(1),
                    72.,
                    remainder,
                    -delta,
                );
                if n != 0 {
                    self.show_index(self.preview_index().saturating_add_signed(n), cx)
                }
                -extra
            }
            _ => return None,
        })
    }
}

impl Motion {
    fn advance(&mut self, view: &Entity<Browser>, mut delta: f32, w: &Window, cx: &mut App) {
        let Some((_, key)) = self.target else { return };
        let m = self;
        if m.bounce * delta < 0. {
            let release = delta.abs().min(m.bounce.abs()).copysign(delta);
            m.bounce += release;
            m.spring_velocity = 0.;
            delta -= release;
        }
        if delta == 0. {
            return;
        }
        let excess = if let Some(h) = &m.handle
            && !matches!(key, Surface::Search(_))
        {
            let mut offset = h.offset();
            let (value, max) = if key.horizontal() {
                (&mut offset.x, h.max_offset().x)
            } else {
                (&mut offset.y, h.max_offset().y)
            };
            let wanted = *value + px(delta);
            *value = wanted.clamp(-max.max(px(0.)), px(0.));
            let extra = f32::from(wanted - *value);
            h.set_offset(offset);
            extra
        } else if let Some(excess) = view.update(cx, |s, cx| {
            s.scroll_content(key, delta, &mut m.remainder, w, cx)
        }) {
            excess
        } else {
            m.stop();
            return;
        };
        m.impact(excess);
    }
    fn schedule_motion(&mut self, view: &Entity<Browser>, w: &Window) {
        let id = w.window_handle().window_id();
        if self.scheduled == Some(id) {
            return;
        }
        self.scheduled = Some(id);
        let view = view.downgrade();
        w.on_next_frame(move |w, cx| {
            let Some(view) = view.upgrade() else { return };
            let controller = view.read(cx).motion.clone();
            let mut m = controller.0.borrow_mut();
            if m.scheduled != Some(id) {
                return;
            }
            m.scheduled = None;
            let Some(last) = m.last else { return };
            let now = Instant::now();
            let prior = m.frame.replace(now).unwrap_or(last);
            let release = if m.lifted { last } else { last + RELEASE_GAP };
            if now >= release {
                let dt = now
                    .saturating_duration_since(prior.max(release))
                    .as_secs_f32()
                    .min(0.05);
                let delta = m.coast(dt);
                m.advance(&view, delta, w, cx);
                m.spring(dt);
                let target = m.target.map(|(_, surface)| surface);
                let settled =
                    m.velocity == 0. && m.bounce.abs() < 0.4 && m.spring_velocity.abs() < 5.;
                if settled {
                    m.bounce = 0.;
                    m.spring_velocity = 0.;
                    m.samples.clear();
                    m.carry = 0.;
                }
                m.show(&view, target, !settled, w, cx);
                if settled {
                    return;
                }
            }
            m.schedule_motion(&view, w);
        });
    }
    fn scroll_event(
        &mut self,
        view: &Entity<Browser>,
        key: Surface,
        handle: Option<ScrollHandle>,
        size: Size<Pixels>,
        e: &ScrollEvent,
        w: &mut Window,
        cx: &mut App,
    ) {
        let target = (w.window_handle().window_id(), key);
        let ended = matches!(e.touch_phase, TouchPhase::Ended);
        if ended && matches!(e.delta, ScrollDelta::Pixels(p) if p.x == px(0.) && p.y == px(0.)) {
            if self.target == Some(target) {
                self.lifted = true;
                #[cfg(feature = "ui-test")]
                if std::env::var_os("NEWFM_TRACE_SWIPE").is_some() {
                    eprintln!(
                        "Swipe {key:?} velocity={} carry={}",
                        self.velocity, self.carry
                    );
                }
                cx.stop_propagation();
            }
            return;
        }
        let smooth = matches!(e.source, ScrollSource::Pointer)
            && match e.delta {
                ScrollDelta::Pixels(_) => true,
                // XInput2 reports smooth devices in fractional line units.
                ScrollDelta::Lines(p) => p.x.fract() != 0. || p.y.fract() != 0.,
                _ => false,
            };
        if matches!(key, Surface::Editor(_)) {
            // Leave discrete wheels, horizontal trackpad scrolling and Shift
            // to the editor. Linux supplies no inertia after a finger lift.
            let d = e.delta.pixel_delta(px(38.));
            if !smooth || e.modifiers.shift || d.x.abs() > d.y.abs() {
                self.stop();
                return;
            }
        }
        if !smooth && handle.is_some() && !key.horizontal() {
            self.stop();
            return;
        }
        let line = match key {
            Surface::Terminal(_) => view.read(cx).dock.line() * 3.,
            Surface::Search(_) => 16.,
            _ => 38.,
        };
        let d = e.delta.pixel_delta(px(line));
        let raw = if key.horizontal() && d.x.abs() > d.y.abs() {
            d.x
        } else {
            d.y
        };
        cx.stop_propagation();
        let delta = f32::from(raw)
            * if matches!(e.delta, ScrollDelta::Pixels(_)) {
                2.65
            } else {
                1.
            };
        if delta.abs() < 0.001 {
            return;
        }
        let m = self;
        if m.target != Some(target) {
            m.stop()
        }
        m.target = Some(target);
        m.handle = handle;
        m.extent = f32::from(if key.horizontal() {
            size.width
        } else {
            size.height
        });
        let now = Instant::now();
        let extra = if smooth {
            let extra = m.sample(now, delta * 0.61);
            m.lifted = ended;
            extra
        } else {
            m.samples.clear();
            m.carry = 0.;
            m.lifted = false;
            m.velocity = 0.;
            0.
        };
        m.last = Some(now);
        m.frame = Some(now);
        m.advance(view, delta + extra, w, cx);
        m.schedule_motion(view, w);
        m.show(view, Some(key), true, w, cx);
    }
    /// Put the new offset on screen. A file list that is still moving only
    /// slides what the GPU holds. Everything else, including the end of the
    /// scroll and the spring at either edge, has its view drawn.
    fn show(
        &mut self,
        view: &Entity<Browser>,
        target: Option<Surface>,
        moving: bool,
        w: &mut Window,
        cx: &mut App,
    ) {
        let sprung = std::mem::replace(&mut self.sprung, self.bounce != 0.);
        if let Some(Surface::Files(i, _)) = target
            && let Some(area) = view.read(cx).file_regions.get(i)
        {
            let id = area.entity_id();
            if moving
                && !sprung
                && self.bounce == 0.
                && let Some(handle) = &self.handle
            {
                w.slide_scroll(handle, id, cx);
                trace_frames(w);
            } else {
                w.end_slide();
                cx.notify(id);
            }
        } else {
            cx.notify(view.entity_id());
        }
    }
}
impl Browser {
    pub fn row_height(&self, i: usize) -> f32 {
        let t = self.display_tab(i);
        let base = if t.grid {
            if self.settings.large { 202. } else { 158. }
        } else if self.settings.compact {
            23.
        } else {
            28.
        };
        // Reserve a full line for inline rename even with compact rows.
        let line = self.file_font_size(i) * 1.5;
        ui::appearance::units((base * t.scale()).max(line)).round()
    }
    pub fn file_font_size(&self, i: usize) -> f32 {
        let zoom = self.display_tab(i).scale();
        let base = typefaces::UI_SIZE;
        (base * zoom).clamp(11., 19.) * (self.fonts().interface_size / base)
    }
    pub fn pinch_event(&mut self, i: usize, e: &PinchEvent, w: &Window, cx: &mut Context<Self>) {
        if self.view_tab_mut(i).is_none() {
            self.grid_lock = None;
            self.pinch = None;
            return;
        }
        match e.phase {
            TouchPhase::Started => {
                self.pinch = None;
                self.grid_lock = None;
                if self.view_tab(i).grid {
                    self.grid_lock = Some((i, self.columns(w, i)))
                }
                self.zoom_around(i, e.position, 1., true, w, cx)
            }
            TouchPhase::Moved if self.pinch.is_some_and(|p| p.0 != i) => (),
            TouchPhase::Moved => self.zoom_around(i, e.position, 1. + e.delta, true, w, cx),
            _ => {
                self.grid_lock = None;
                if self.pinch.is_some_and(|p| p.0 == i) {
                    self.zoom_around(i, e.position, 1., true, w, cx);
                }
                self.pinch = None;
                cx.notify()
            }
        }
    }
    pub fn zoom_key(&mut self, i: usize, key: &str, w: &Window, cx: &mut Context<Self>) -> bool {
        let factor = match key {
            "0" => 0.,
            "-" => 1. / 1.15,
            "+" | "=" => 1.15,
            _ => return false,
        };
        let center = self
            .view_tab(i)
            .scroll
            .0
            .borrow()
            .base_handle
            .bounds()
            .center();
        self.zoom(i, center, factor, w, cx);
        true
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
        self.grid_lock = None;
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
            .0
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
        let Some(t) = self.view_tab_mut(i) else {
            return;
        };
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
}
#[cfg(test)]
mod tests {
    use super::{GLIDE, Motion};
    use std::time::{Duration, Instant};
    #[test]
    fn fractional_rows_and_both_edges() {
        let mut rem = 0.;
        assert_eq!(super::steps(0, 4, 16., &mut rem, 6.), (0, 0.));
        assert_eq!(super::steps(0, 4, 16., &mut rem, 12.), (1, 0.));
        assert_eq!(super::steps(1, 4, 16., &mut rem, -21.), (-1, -3.));
        assert_eq!(super::steps(0, 4, 16., &mut rem, 74.), (4, 10.));
        assert_eq!(rem, 0.);
    }
    #[test]
    fn travel_is_independent_of_refresh_rate() {
        for fps in [30, 60, 120, 144] {
            let mut m = Motion {
                velocity: 2000.,
                ..Default::default()
            };
            let travel: f32 = (0..fps).map(|_| m.coast(1. / fps as f32)).sum();
            let expected = 2000. * GLIDE * (1. - (-1. / GLIDE).exp());
            assert!((travel - expected).abs() < 0.1 && travel > 600.);
            m.velocity = -1700.;
            m.extent = 350.;
            m.impact(-10.);
            assert!(m.bounce < 0. && m.spring_velocity < 0.);
            assert_eq!(m.velocity, 0.);
        }
    }
    #[test]
    fn flick_survives_tail_and_reverses() {
        let mut m = Motion::default();
        let start = Instant::now();
        for (i, dy) in [10., 18., 25., 15., 5., 0.3].into_iter().enumerate() {
            m.sample(start + Duration::from_millis(10 * i as u64), dy);
        }
        assert!(m.velocity > 1000.);
        m.sample(start + Duration::from_millis(60), -2.);
        assert_eq!(m.velocity, 0.);
    }
    #[test]
    fn same_direction_flicks_stack_once_per_gesture_and_brake() {
        for explicit in [false, true] {
            let mut m = Motion::default();
            let mut now = Instant::now();
            let mut velocities = vec![];
            for _ in 0..4 {
                for _ in 0..7 {
                    now += Duration::from_millis(10);
                    m.sample(now, -16.);
                }
                velocities.push(m.velocity.abs());
                m.lifted = explicit;
                let gap = if explicit { 0.035 } else { 0.09 };
                m.coast(gap);
                now += Duration::from_secs_f32(gap);
            }
            assert!(velocities[1] > velocities[0] * 1.45, "{velocities:?}");
            assert!(velocities[2] > velocities[1] && velocities[3] < velocities[0] * 4.);
            m.sample(now, 5.);
            assert_eq!((m.velocity, m.carry), (0., 0.));
        }
    }
    #[test]
    fn contact_brakes_and_edges_stop_accumulation() {
        let mut now = Instant::now();
        let mut m = Motion::default();
        for _ in 0..8 {
            m.sample(now, 22.);
            now += Duration::from_millis(10)
        }
        m.lifted = true;
        for _ in 0..6 {
            m.sample(now, 0.7);
            now += Duration::from_millis(10)
        }
        assert!(m.velocity < 100. && m.carry == 0.);
        m.velocity = 2000.;
        m.carry = 1150.;
        m.impact(11.);
        assert_eq!(m.velocity, 0.);
        assert_eq!(m.carry, 0.);
        m.stop();
        assert!(m.samples.is_empty());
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
                m.spring(1. / fps as f32)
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

fn trace_frames(w: &Window) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNT: AtomicU32 = AtomicU32::new(0);
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE.get_or_init(|| std::env::var_os("NEWFM_TIMING").is_some())
        && COUNT.fetch_add(1, Ordering::Relaxed).is_multiple_of(100)
    {
        let (drawn, slid) = w.slide_counts();
        eprintln!("NewFM frames {drawn} {slid}");
    }
}

/// A list's scrollbar. Its thumb keeps up on frames that only slide the rows.
pub struct Bar(AnyElement, ScrollHandle);
pub fn bar(handle: &UniformListScrollHandle, child: impl IntoElement) -> Bar {
    Bar(
        child.into_any_element(),
        handle.0.borrow().base_handle.clone(),
    )
}
impl Element for Bar {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.0.request_layout(w, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.0.prepaint(w, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        w.with_sliding_scrollbar(&self.1, |w| self.0.paint(w, cx));
    }
}
