//! NewFM: scroll a virtual list without drawing the window again.
//!
//! A frame of a scroll moves content the GPU already holds. Drawing it used to
//! walk every retained view, replay each visible glyph and sort the scene. Now
//! a list that is being scrolled is painted into its layer's tiles, and while
//! the rows the scroll reveals are already in them, a frame only moves those
//! tiles and the scrollbar's thumb in the scene that was last drawn.
//!
//! The frame's hitboxes and element positions stay where that draw left them.
//! So the window is *behind* until it is drawn again, which happens before any
//! input but the scroll itself is dispatched, when the scroll runs out of
//! painted rows, and when whoever moves the content says that it has settled.
//! Hover is held still meanwhile, as it is under a wheel.

use super::{
    hover_freeze, paint,
    scene::{LayerKey, layer_tile_texture_id},
};
use crate::{
    App, Bounds, DevicePixels, EntityId, GlobalElementId, Pixels, PlatformInput, Point,
    ScaledPixels, ScrollHandle, Size, Window, px,
    scene::{PaintOperation, Primitive, Quad, Scene},
};
use gpui_scheduler::Instant;
use crate::fast::rounded_clip::{self, Shape};
use gpui_util::collections::{FxHashMap, FxHasher};
use std::{cell::RefCell, hash::Hasher as _, rc::Rc, time::Duration};

type Offset = Rc<RefCell<Point<Pixels>>>;

/// How long after the last request a list still counts as being scrolled.
const ACTIVE: Duration = Duration::from_millis(150);
/// Rows a frame that draws new ones adds ahead of the scroll. Each such frame
/// costs as much as some fifteen rows besides, so few large batches are both
/// cheaper and smoother than many small ones, up to where a batch would take
/// longer than two frames at 300 Hz. A slower display leaves time for more.
const FEWEST_AHEAD: usize = 22;
const MOST_AHEAD: usize = 40;
/// Rows a strip keeps on the side the scroll comes from.
const ROWS_BEHIND: usize = 6;
/// Pixels a strip's buffer may have: 48 MB, and the display server and the
/// driver keep up to four of them while the scroll lasts.
const STRIP_PIXELS: f32 = 12e6;

#[derive(Default)]
pub(crate) struct Slides {
    /// The scroll to show in the next frame, and the view that draws it.
    pending: Option<(Offset, EntityId)>,
    /// The view whose list was moved since the window was last drawn.
    behind: Option<EntityId>,
    requested: Option<(Offset, Instant)>,
    lists: FxHashMap<GlobalElementId, List>,
    bars: Vec<Bar>,
    /// The frame being drawn is drawn for the scroll alone.
    only: bool,
    /// The strips the platform shows, if it can move them by itself.
    glide: Option<Glide>,
    /// The window was drawn since they were last made.
    redrawn: bool,
    /// Whether this window is drawn without a GPU, once known.
    slow: Option<bool>,
    drawn: u64,
    slid: u64,
    /// When the last frame was, and how long they take.
    last_frame: Option<Instant>,
    interval: f32,
}

struct List {
    offset: Offset,
    viewport: Bounds<Pixels>,
    item_height: Pixels,
    item_count: usize,
    frame: u64,
    /// The side of the tiles the last draw put the rows in the scene as, and
    /// how far they are moved there.
    tiled: Option<(u32, Point<ScaledPixels>)>,
}

/// A part of a window the platform shows over it on its own.
pub struct StripFrame<'a> {
    /// Where it shows in the window.
    pub bounds: Bounds<DevicePixels>,
    /// How large its buffer is. It is as wide as it shows, but may be higher.
    pub size: Size<DevicePixels>,
    /// The first line of the buffer that shows.
    pub top: DevicePixels,
    /// What to fill the buffer with. None keeps what it holds.
    pub scene: Option<&'a Scene>,
    pub opaque: bool,
}

/// A list shown as a strip, higher than its viewport, that the platform
/// scrolls. The scrollbar over it is another.
struct Glide {
    key: LayerKey,
    viewport: Bounds<ScaledPixels>,
    /// The line of the content the strip starts with.
    top: f32,
    height: f32,
    /// The line that shows first, to tell which way it is going.
    shown: f32,
    /// What the window shows around them. See [`surroundings`].
    around: u64,
    bar: Option<(Bounds<ScaledPixels>, Vec<Quad>)>,
}

/// A scrollbar and how its thumb follows the content.
struct Bar {
    offset: Offset,
    /// As drawn: its track and border, unless they are invisible, then the
    /// thumb, in one or, if it is rounded, several pieces.
    quads: smallvec::SmallVec<[Quad; 8]>,
    thumb: Bounds<ScaledPixels>,
    /// Where the thumb was last moved to.
    y: ScaledPixels,
    track: Bounds<ScaledPixels>,
    max: f32,
    inset: f32,
}

impl Bar {
    fn is_thumb(&self, quad: &Quad) -> bool {
        quad.bounds == self.thumb
    }
}

/// Moves a quad and the part of it that shows.
fn shift(quad: &mut Quad, by: Point<ScaledPixels>) {
    quad.bounds.origin = quad.bounds.origin + by;
    quad.content_mask.bounds.origin = quad.content_mask.bounds.origin + by;
}

impl Slides {
    pub(crate) fn active(&self) -> bool {
        self.requested
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() < ACTIVE)
    }
    fn scrolls(&self, offset: &Offset) -> bool {
        self.active() && self.requested.as_ref().is_some_and(|r| Rc::ptr_eq(&r.0, offset))
    }
}

/// How many rows a frame adds ahead of a list that is slid.
pub(crate) fn rows_ahead(window: &Window) -> usize {
    // 22 rows at 120 Hz and faster, 40 at 65 Hz and slower.
    let rows = FEWEST_AHEAD as f32 + (window.fast_layers.slides.interval - 0.0083) * 2600.;
    (rows as usize).clamp(FEWEST_AHEAD, MOST_AHEAD)
}

/// Whether the list `id` is being scrolled and may be painted into tiles.
pub(crate) fn wants_tiles(window: &Window, id: &GlobalElementId) -> bool {
    let slides = &window.fast_layers.slides;
    slides.lists.get(id).is_some_and(|l| slides.scrolls(&l.offset))
}

pub(crate) fn note_list(
    window: &mut Window,
    id: Option<&GlobalElementId>,
    offset: &Offset,
    viewport: Bounds<Pixels>,
    item_height: Pixels,
    item_count: usize,
) {
    let Some(id) = id else { return };
    let frame = window.fast_layers.frame;
    let lists = &mut window.fast_layers.slides.lists;
    lists.retain(|_, list| list.frame + 2 > frame || Rc::strong_count(&list.offset) > 1);
    lists.insert(
        id.clone(),
        List {
            offset: offset.clone(),
            viewport,
            item_height,
            item_count,
            frame,
            tiled: None,
        },
    );
}

pub(crate) fn note_tiled(
    window: &mut Window,
    id: &GlobalElementId,
    side: u32,
    translation: Point<ScaledPixels>,
) {
    if let Some(list) = window.fast_layers.slides.lists.get_mut(id) {
        list.tiled = Some((side, translation));
    }
}

impl Window {
    /// Shows the new offset of `handle`, which scrolls a uniform list drawn by
    /// the view `owner`. Call this in place of notifying the view for as long
    /// as the content is moving, and notify the view once it has settled.
    pub fn slide_scroll(&mut self, handle: &ScrollHandle, owner: EntityId, cx: &mut App) {
        let offset = handle.0.borrow().offset.clone();
        let at = Instant::now();
        let slow = *self.fast_layers.slides.slow.get_or_insert_with(|| {
            // A processor takes longer to fill the tiles than to draw rows.
            std::env::var_os("NEWFM_TEST_SLIDES").is_none()
                && self
                    .platform_window
                    .gpu_specs()
                    .is_some_and(|gpu| gpu.is_software_emulated)
        });
        if slow {
            cx.notify(owner);
            return;
        }
        let slides = &mut self.fast_layers.slides;
        slides.requested = Some((offset.clone(), at));
        slides.pending = Some((offset, owner));
        self.needs_present.set(true);
        // Frames are otherwise spaced out for a window without the focus,
        // unless input is changing what it shows.
        self.input_rate_tracker.borrow_mut().record_input();
        self.platform_window.schedule_frame();
        self.invalidator.wake_platform();
    }

    /// The content has settled: the next draw shows it as it is at rest.
    pub fn end_slide(&mut self) {
        self.fast_layers.slides.requested = None;
    }

    /// Paints a vertical scrollbar over the list of `handle`, whose thumb then
    /// follows the content on frames that only slide it.
    pub fn with_sliding_scrollbar<R>(
        &mut self,
        handle: &ScrollHandle,
        paint: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let start = self.next_frame.scene.paint_operations.len();
        let result = paint(self);
        let (offset, max) = {
            let state = handle.0.borrow();
            (state.offset.clone(), state.max_offset.y)
        };
        let scale = self.scale_factor();
        let slides = &mut self.fast_layers.slides;
        let Some(along) = slides
            .lists
            .values()
            .find(|list| Rc::ptr_eq(&list.offset, &offset))
            .map(|list| list.viewport.scale(scale))
        else {
            return result;
        };
        let known = slides
            .bars
            .iter()
            .position(|bar| Rc::ptr_eq(&bar.offset, &offset))
            .map(|i| slides.bars.swap_remove(i));
        let quads = self
            .next_frame
            .scene
            .paint_operations
            .get(start..)
            .into_iter()
            .flatten()
            .filter_map(|op| match op {
                PaintOperation::Primitive(Primitive::Quad(quad)) => Some(quad),
                _ => None,
            });
        let quads: smallvec::SmallVec<[Quad; 8]> = quads.copied().collect();
        if let Some(thumb) = quads.last().map(|quad| quad.bounds)
            && thumb.size.height < along.size.height
            && max > px(0.)
        {
            let across = quads.iter().fold(thumb, |all, quad| all.union(&quad.bounds));
            let track = Bounds {
                origin: Point {
                    x: across.origin.x,
                    y: along.origin.y,
                },
                size: Size {
                    width: across.size.width,
                    height: along.size.height,
                },
            };
            let part = (-offset.borrow().y / max).clamp(0., 1.);
            let room = track.size.height.0 - thumb.size.height.0;
            let along = thumb.origin.y.0 - track.origin.y.0;
            // The thumb keeps a margin at both ends. It can't be read from the
            // middle of the track, where it makes no difference either.
            let inset = if (1. - 2. * part).abs() > 0.3 {
                ((along - part * room) / (1. - 2. * part)).clamp(0., 12.)
            } else {
                known.map_or(0., |bar| bar.inset)
            };
            let bar = Bar {
                offset,
                quads,
                thumb,
                y: thumb.origin.y,
                track,
                max: max.0,
                inset,
            };
            let slides = &mut self.fast_layers.slides;
            slides.bars.retain(|bar| Rc::strong_count(&bar.offset) > 1);
            slides.bars.push(bar);
        }
        result
    }

    /// Frames drawn, and frames that only slid content, for measurements.
    pub fn slide_counts(&self) -> (u64, u64) {
        let slides = &self.fast_layers.slides;
        (slides.drawn, slides.slid)
    }
}

/// Before a frame: slides the content if that is all there is to show,
/// otherwise has the view that holds it drawn.
pub(crate) fn before_frame(window: &mut Window, cx: &mut App, drawing: bool) {
    let Some((offset, owner)) = window.fast_layers.slides.pending.take() else {
        window.fast_layers.slides.last_frame = None;
        return;
    };
    let slides = &mut window.fast_layers.slides;
    let now = Instant::now();
    if let Some(last) = slides.last_frame.replace(now) {
        // The shortest of the last few: one that drew rows may take two.
        let took = (now - last).as_secs_f32();
        slides.interval = if slides.interval == 0. {
            took
        } else {
            took.min(slides.interval * 1.05)
        };
    }
    if !drawing && slide(window, cx, &offset).is_some() {
        window.fast_layers.slides.behind = Some(owner);
        window.fast_layers.slides.slid += 1;
        window.needs_present.set(true);
    } else {
        window.fast_layers.slides.behind = None;
        window.fast_layers.slides.only = !drawing && !window.refreshing;
        window.invalidator.invalidate_view(owner, cx);
    }
}

/// Whether the frame being drawn can differ from the last only by how far the
/// list `id` is scrolled: its view is drawn again, but for nothing else.
pub(crate) fn only_scrolled(window: &Window, id: &GlobalElementId) -> bool {
    window.fast_layers.slides.only && wants_tiles(window, id)
}

pub(crate) fn finish_frame(slides: &mut Slides) {
    slides.only = false;
}

/// As the window is drawn: whatever slid is drawn where it now is.
pub(crate) fn before_draw(window: &mut Window, cx: &mut App) {
    let slides = &mut window.fast_layers.slides;
    slides.drawn += 1;
    slides.redrawn = true;
    let owners = [
        slides.behind.take(),
        slides.pending.take().map(|(_, owner)| owner),
    ];
    for owner in owners.into_iter().flatten() {
        window.invalidator.invalidate_view(owner, cx);
    }
}

/// Before input is dispatched: it must meet the content where it shows.
pub(crate) fn before_input(window: &mut Window, cx: &mut App, event: &PlatformInput) {
    if window.fast_layers.slides.behind.is_none() {
        return;
    }
    let harmless = match event {
        PlatformInput::Scroll(_) => true,
        // A finger resting on a touchpad nudges the pointer as it scrolls.
        PlatformInput::MouseMove(event) => {
            event.pressed_button.is_none() && hover_freeze::held_by_wheel(window)
        }
        _ => false,
    };
    if !harmless {
        window.draw(cx).clear(cx);
    }
}

fn slide(window: &mut Window, cx: &App, offset: &Offset) -> Option<()> {
    if !super::active(window, cx) || window.a11y.is_active() {
        return None;
    }
    let scroll = paint::snap_scroll_offset(window, *offset.borrow());
    let (id, list) = window
        .fast_layers
        .slides
        .lists
        .iter()
        .find(|(_, list)| Rc::ptr_eq(&list.offset, offset))?;
    let (side, _) = list.tiled?;
    let id = id.clone();
    let layer = window.fast_layers.layers.get(&id)?;
    let record = layer.record.as_ref()?;
    if !layer.rows.list || record.scroll_offset.x != scroll.x || list.item_height <= px(0.) {
        return None;
    }
    // Every row that shows has to be painted, and as it is meant to look.
    let first = (-scroll.y / list.item_height).floor().max(0.) as usize;
    let last = ((list.viewport.size.height - scroll.y) / list.item_height).ceil() as usize;
    if !layer.rows.shows(first..last.min(list.item_count)) {
        return None;
    }
    let key = layer.key;
    let translation = paint::translation(window, scroll);
    let bar = window
        .fast_layers
        .slides
        .bars
        .iter()
        .position(|bar| Rc::ptr_eq(&bar.offset, offset));
    let moved = bar.map(|i| {
        let bar = &window.fast_layers.slides.bars[i];
        let part = (-scroll.y.0 / bar.max).clamp(0., 1.);
        let room = bar.track.size.height.0 - bar.thumb.size.height.0 - 2. * bar.inset;
        let y = (bar.track.origin.y.0 + bar.inset + part * room).round();
        (i, ScaledPixels(y))
    });

    let slides = &mut window.fast_layers.slides;
    let scene = &mut window.rendered_frame.scene;
    let texture = layer_tile_texture_id(key);
    let sprites = &scene.polychrome_sprites;
    let start = sprites.iter().position(|s| s.tile.texture_id == texture)?;
    let count = sprites[start..]
        .iter()
        .take_while(|s| s.tile.texture_id == texture)
        .count();
    if sprites[start + count..]
        .iter()
        .any(|s| s.tile.texture_id == texture)
    {
        return None;
    }
    let (order, viewport) = (sprites[start].order, sprites[start].content_mask.bounds);
    let mut tiles = paint::tile_sprites(key, viewport, translation, side);
    for tile in &mut tiles {
        tile.order = order;
    }
    if let Some((i, y)) = moved {
        let bar = &mut slides.bars[i];
        let at = Bounds {
            origin: Point {
                x: bar.thumb.origin.x,
                y: bar.y,
            },
            size: bar.thumb.size,
        };
        let by = Point {
            x: ScaledPixels(0.),
            y: y - bar.y,
        };
        let pieces = bar.quads.iter().filter(|quad| bar.is_thumb(quad)).count();
        let mut found = 0;
        for quad in scene.quads.iter_mut().filter(|quad| quad.bounds == at) {
            shift(quad, by);
            found += 1;
        }
        bar.y = y;
        if found != pieces {
            return None;
        }
    }
    scene
        .polychrome_sprites
        .splice(start..start + count, tiles);
    if let Some(list) = slides.lists.get_mut(&id) {
        list.tiled = Some((side, translation));
    }
    Some(())
}


/// The smallest area around `bounds` that lies on whole logical as well as
/// device pixels, which is where the platform can put a strip without
/// resampling it. None if that is too much larger or leaves the window.
fn placed(window: &Window, bounds: Bounds<ScaledPixels>) -> Option<Bounds<ScaledPixels>> {
    // Fractional scales come in steps of 1/120.
    let scale = (window.scale_factor() * 120.).round() as u32;
    let (mut a, mut b) = (scale, 120);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let step = (scale / a) as f32;
    if step > 8. {
        return None;
    }
    let size = window.viewport_size.scale(window.scale_factor());
    let down = |v: ScaledPixels| ScaledPixels((v.0 / step).floor() * step);
    let up = |v: ScaledPixels| ScaledPixels((v.0 / step).ceil() * step);
    let placed = Bounds::from_corners(
        bounds.origin.map(down),
        bounds.bottom_right().map(up),
    );
    (placed.left().0 >= 0.
        && placed.top().0 >= 0.
        && placed.right().0 <= size.width.0 + 0.5
        && placed.bottom().0 <= size.height.0 + 0.5)
        .then_some(placed)
}

/// Whether the platform is going to move the list shown in `viewport`.
pub(crate) fn glides(window: &Window, viewport: Bounds<ScaledPixels>) -> bool {
    window.platform_window.supports_strips() && placed(window, viewport).is_some()
}

/// Presents the window with the list that is being scrolled in a strip the
/// platform moves. A frame that only scrolled then costs two commits. False
/// when that can't show what was drawn, and the window is to be presented
/// whole.
pub(crate) fn present(window: &mut Window) -> bool {
    let mut glide = window.fast_layers.slides.glide.take();
    let redrawn = std::mem::take(&mut window.fast_layers.slides.redrawn);
    if !window.platform_window.supports_strips() {
        return false;
    }
    let slides = &window.fast_layers.slides;
    let Some((id, list)) = slides
        .lists
        .iter()
        .find(|(_, list)| list.tiled.is_some() && slides.scrolls(&list.offset))
    else {
        return false;
    };
    let (Some((side, translation)), Some(layer)) =
        (list.tiled, window.fast_layers.layers.get(id))
    else {
        return false;
    };
    let key = layer.key;
    let scene = &window.rendered_frame.scene;
    let Some(viewport) = scene
        .polychrome_sprites
        .iter()
        .find(|s| s.tile.texture_id == layer_tile_texture_id(key))
        .map(|s| s.content_mask.bounds)
    else {
        return false;
    };
    let bar = slides
        .bars
        .iter()
        .find(|bar| Rc::ptr_eq(&bar.offset, &list.offset));
    let scale = window.scale_factor();
    let row = list.item_height.0 * scale;
    let end = (row * list.item_count as f32).ceil();

    let Some(outer) = placed(window, viewport) else {
        return false;
    };
    // The first line of the content in the strip, which may start above it.
    let shown = outer.origin.y.0 - translation.y.0;
    let mut content = None;
    if glide
        .as_ref()
        .is_none_or(|glide| redrawn || glide.key != key || glide.viewport != viewport)
    {
        let Some(around) = surroundings(scene, key, viewport, bar) else {
            return false;
        };
        if glide.as_ref().is_none_or(|glide| {
            glide.key != key || glide.viewport != viewport || glide.around != around
        }) {
            content = Some(without(scene, key, bar));
            glide = Some(Glide {
                key,
                viewport,
                top: 0.,
                height: 0.,
                shown: glide.as_ref().map_or(shown, |glide| glide.shown),
                around,
                bar: None,
            });
        }
    }
    let Some(mut glide) = glide else { return false };

    // The rows, with room to scroll on.
    let within = shown >= glide.top
        && shown + outer.size.height.0 <= glide.top + glide.height;
    let rows = (redrawn || content.is_some() || !within).then(|| {
        let room = (STRIP_PIXELS / outer.size.width.0 - outer.size.height.0).max(2. * row);
        let behind = (ROWS_BEHIND as f32 * row).min(room / 5.).ceil();
        let ahead = ((rows_ahead(window) + 2) as f32 * row).min(room - behind).ceil();
        let above = if shown < glide.shown { ahead } else { behind };
        glide.height = outer.size.height.0 + ahead + behind;
        glide.top = (shown - above).min(end - glide.height).max(0.).min(shown).floor();
        let mut rows = Scene::default();
        rows.layers.frames.extend(
            scene
                .layers
                .frames
                .iter()
                .filter(|frame| frame.key == key)
                .cloned(),
        );
        let all = Bounds {
            origin: Point {
                x: viewport.origin.x - outer.origin.x,
                y: ScaledPixels(0.),
            },
            size: Size {
                width: viewport.size.width,
                height: ScaledPixels(glide.height),
            },
        };
        let moved = Point {
            x: translation.x - outer.origin.x,
            y: ScaledPixels(-glide.top),
        };
        for sprite in paint::tile_sprites(key, all, moved, side) {
            rows.insert_primitive(sprite);
        }
        rows.finish();
        rows
    });
    glide.shown = shown;
    let top = shown - glide.top;
    if top < 0. || top + outer.size.height.0 > glide.height {
        return false;
    }

    let mut covers: smallvec::SmallVec<[(Bounds<ScaledPixels>, Option<Scene>); 2]> =
        smallvec::SmallVec::new();
    for past in [
        Bounds::from_corners(
            outer.origin,
            Point {
                x: outer.right(),
                y: viewport.top(),
            },
        ),
        Bounds::from_corners(
            Point {
                x: outer.left(),
                y: viewport.bottom(),
            },
            outer.bottom_right(),
        ),
    ] {
        if past.size.height.0 <= 0. {
            continue;
        }
        let Some(edge) = placed(window, past) else {
            return false;
        };
        let cover = match &content {
            Some(rest) => match part(rest, past, edge.origin) {
                Some(cover) => Some(cover),
                None => return false,
            },
            None => None,
        };
        covers.push((edge, cover));
    }

    let mut bar_scene = None;
    let mut track = None;
    if let Some(bar) = bar {
        let mut quads = bar.quads.to_vec();
        for quad in quads.iter_mut().filter(|quad| bar.is_thumb(quad)) {
            let by = Point {
                x: ScaledPixels(0.),
                y: bar.y - bar.thumb.origin.y,
            };
            shift(quad, by);
        }
        let Some(edge) = placed(window, bar.track) else {
            return false;
        };
        track = Some(edge);
        let known = glide.bar.as_ref().is_some_and(|(at, known)| {
            *at == edge && crate::scene::same_bytes(known, &quads)
        });
        if !known || content.is_some() {
            let mut scene = Scene::default();
            for quad in &quads {
                let mut quad = *quad;
                shift(&mut quad, Point::default() - edge.origin);
                scene.insert_primitive(quad);
            }
            scene.finish();
            bar_scene = Some(scene);
            glide.bar = Some((edge, quads));
        }
    }

    let device = |b: Bounds<ScaledPixels>| Bounds {
        origin: b.origin.map(|v| DevicePixels(v.0 as i32)),
        size: b.size.map(|v| DevicePixels(v.0 as i32)),
    };
    let bounds = device(outer);
    let mut strips: smallvec::SmallVec<[StripFrame; 4]> = smallvec::smallvec![StripFrame {
        bounds,
        size: Size {
            width: bounds.size.width,
            height: DevicePixels(glide.height as i32),
        },
        top: DevicePixels(top as i32),
        scene: rows.as_ref(),
        opaque: outer == viewport,
    }];
    // The rows' strip may reach past the list by a line or two. What is there
    // is shown over it.
    for (edge, cover) in &covers {
        let bounds = device(*edge);
        strips.push(StripFrame {
            bounds,
            size: bounds.size,
            top: DevicePixels(0),
            scene: cover.as_ref(),
            opaque: false,
        });
    }
    if let Some(track) = track {
        let bounds = device(track);
        strips.push(StripFrame {
            bounds,
            size: bounds.size,
            top: DevicePixels(0),
            scene: bar_scene.as_ref(),
            opaque: false,
        });
    }
    let shown = window
        .platform_window
        .draw_strips(&strips, content.as_ref());
    if !shown {
        // The scene may be older than what slid since.
        window.platform_window.schedule_frame();
        window.refresh();
    }
    if shown {
        window.fast_layers.slides.glide = Some(glide);
    }
    shown
}

/// What `drawn` shows besides the list `key` and its scrollbar, as a hash.
/// None if that lies over the list, cuts its corners or changes by itself.
fn surroundings(
    drawn: &Scene,
    key: LayerKey,
    viewport: Bounds<ScaledPixels>,
    bar: Option<&Bar>,
) -> Option<u64> {
    let whole = |v: ScaledPixels| v.0.fract() == 0. && v.0 >= 0.;
    if !drawn.surfaces.is_empty()
        || !drawn.native_views.is_empty()
        || drawn.animated()
        || ![viewport.left(), viewport.top(), viewport.right(), viewport.bottom()]
            .into_iter()
            .all(whole)
    {
        return None;
    }
    let mut hasher = FxHasher::default();
    for frame in drawn.layers.frames.iter().filter(|frame| frame.key != key) {
        hasher.write_u32(frame.key.0);
        hasher.write_u64(frame.generation);
    }
    let mut clips: Vec<Shape> = Vec::new();
    let mut over = false;
    for operation in &drawn.paint_operations {
        if let PaintOperation::FastRoundedClip(clip) = operation {
            rounded_clip::track(*clip, &mut clips).ok()?;
        }
        if let PaintOperation::Primitive(primitive) = operation {
            if is_list(primitive, key) {
                if clips.iter().any(|clip| cuts(clip, viewport)) {
                    return None;
                }
                over = true;
                continue;
            }
            if over && is_bar(primitive, bar) {
                continue;
            }
            if let Primitive::PolychromeSprite(sprite) = primitive
                && crate::DynamicTextureId::from_atlas_texture_id(sprite.tile.texture_id).is_some()
            {
                return None;
            }
            if over
                && super::scene::drawn_bounds(primitive).intersects(&viewport)
                && super::scene::visible_bounds(primitive).intersects(&viewport)
            {
                return None;
            }
        }
        super::tiles::hash_operation(operation, &mut hasher);
    }
    over.then(|| hasher.finish())
}

fn is_list(primitive: &Primitive, key: LayerKey) -> bool {
    matches!(primitive, Primitive::PolychromeSprite(sprite)
        if sprite.tile.texture_id == layer_tile_texture_id(key))
}

fn is_bar(primitive: &Primitive, bar: Option<&Bar>) -> bool {
    let (Primitive::Quad(quad), Some(bar)) = (primitive, bar) else {
        return false;
    };
    bar.quads.iter().any(|q| {
        q.bounds == quad.bounds
            && q.background == quad.background
            && q.border_color == quad.border_color
    })
}

/// Whether a corner of `clip`, or its edge, takes something off `viewport`.
fn cuts(clip: &Shape, viewport: Bounds<ScaledPixels>) -> bool {
    let (b, r) = (clip.bounds, clip.radii);
    let corner = |x: ScaledPixels, y: ScaledPixels, size: Size<ScaledPixels>| {
        Bounds {
            origin: Point { x, y },
            size,
        }
        .intersects(&viewport)
    };
    b.intersect(&viewport) != viewport
        || corner(b.left(), b.top(), r.top_left)
        || corner(b.right() - r.top_right.width, b.top(), r.top_right)
        || corner(b.left(), b.bottom() - r.bottom_left.height, r.bottom_left)
        || corner(
            b.right() - r.bottom_right.width,
            b.bottom() - r.bottom_right.height,
            r.bottom_right,
        )
}

/// `drawn` without the list `key` and its scrollbar.
fn without(drawn: &Scene, key: LayerKey, bar: Option<&Bar>) -> Scene {
    let mut rest = Scene::default();
    rest.layers
        .frames
        .extend(drawn.layers.frames.iter().filter(|f| f.key != key).cloned());
    let mut over = false;
    for operation in &drawn.paint_operations {
        match operation {
            PaintOperation::Primitive(primitive) => {
                if is_list(primitive, key) {
                    over = true;
                } else if !(over && is_bar(primitive, bar)) {
                    rest.insert_primitive(primitive.clone());
                }
            }
            PaintOperation::StartLayer(bounds) => rest.push_layer(*bounds),
            PaintOperation::EndLayer => rest.pop_layer(),
            PaintOperation::FastRoundedClip(clip) => rounded_clip::record(&mut rest, *clip),
        }
    }
    rest.finish();
    rest
}

/// The part `area` of `scene`, with `origin` as its first pixel. None if some
/// of it can't be cut out.
fn part(scene: &Scene, area: Bounds<ScaledPixels>, origin: Point<ScaledPixels>) -> Option<Scene> {
    let mut clips: Vec<Shape> = Vec::new();
    let mut part = Scene::default();
    let by = Point::default() - origin;
    let here = Bounds {
        origin: area.origin + by,
        size: area.size,
    };
    for operation in &scene.paint_operations {
        match operation {
            PaintOperation::Primitive(primitive) => {
                if !super::scene::visible_bounds(primitive).intersects(&area) {
                    continue;
                }
                let mut primitive = super::scene::translate_primitive(primitive, by);
                if clips.iter().any(|clip| cuts(clip, area)) || !primitive.clip_to(here) {
                    return None;
                }
                part.insert_primitive(primitive);
            }
            PaintOperation::StartLayer(bounds) => part.push_layer(Bounds {
                origin: bounds.origin + by,
                size: bounds.size,
            }),
            PaintOperation::EndLayer => part.pop_layer(),
            PaintOperation::FastRoundedClip(clip) => {
                rounded_clip::track(*clip, &mut clips).ok()?
            }
        }
    }
    part.finish();
    Some(part)
}
