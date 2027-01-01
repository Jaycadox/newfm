//! A single in-flight decoder follows the playhead. Store source pixels in the
//! crop field so the graphical and keyboard paths use exactly the same export.
use super::*;
use std::{cell::Cell, rc::Rc};
#[derive(Default)]
pub(in crate::ui::tools) struct Visual {
    pub(in crate::ui::tools) frame: Option<Arc<RenderImage>>,
    page: Option<(u32, u32)>,
    size: (u32, u32),
    time: f64,
    duration: f64,
    decoding: bool,
    anchor: Option<(u32, u32)>,
}
impl Visual {
    pub(super) fn metadata(&mut self, size: (u32, u32), duration: f64) {
        self.size = size;
        self.duration = duration
    }
}
fn field(s: &Browser, i: usize, v: String, w: &mut Window, cx: &mut Context<Browser>) {
    if let Some(f) = s.tools.pages.get(&Convert).and_then(|p| p.fields.get(i)) {
        f.update(cx, |f, cx| f.set_value(v, w, cx));
        cx.notify()
    }
}
fn position(b: Bounds<Pixels>, p: Point<Pixels>) -> (f32, f32) {
    (
        ((p.x - b.origin.x) / b.size.width).clamp(0., 1.),
        ((p.y - b.origin.y) / b.size.height).clamp(0., 1.),
    )
}
fn time(t: f64) -> String {
    let t = (t * 1000.).round() as u64;
    format!("{}:{:02}.{:03}", t / 60000, (t / 1000) % 60, t % 1000)
}
fn movie(path: &std::path::Path, sec: f64) -> Option<image::RgbaImage> {
    let mut cmd = Command::new(runner::executable("ffmpeg")?);
    Browser::host_environment(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-nostdin",
        "-threads",
        "2",
        "-filter_threads",
        "1",
        "-protocol_whitelist",
        "file",
        "-ss",
        &sec.to_string(),
        "-i",
    ])
    .arg(path)
    .args([
        "-map",
        "0:V:0",
        "-frames:v",
        "1",
        "-vf",
        "scale=840:560:force_original_aspect_ratio=decrease",
        "-f",
        "image2pipe",
        "-vcodec",
        "bmp",
        "-",
    ]);
    let bytes = helper::output(&mut cmd, 6, 4 << 20)?;
    Some(
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Bmp)
            .ok()?
            .into_rgba8(),
    )
}
impl Browser {
    pub(super) fn export_frame(&mut self, cx: &mut Context<Self>) {
        let page = self.page_image(cx);
        let state = &mut self.tools.export;
        if state.paths.len() != 1 || state.visual.decoding || state.running.is_some() {
            return;
        }
        if state.kind == Some(Source::Pdf) && (page.is_none() || page == state.visual.page) {
            return;
        }
        let Some(kind @ (Source::Video | Source::Audio | Source::Image | Source::Pdf)) = state.kind
        else {
            return;
        };
        let path = state.paths[0].clone();
        let animated = state.animation;
        let t = state.visual.time;
        let ticket = Arc::downgrade(&state.ticket);
        state.visual.decoding = true;
        let frame = cx.background_executor().spawn(async move {
            if ticket.strong_count() == 0
                || !path.is_absolute()
                || !path.symlink_metadata().ok()?.is_file()
            {
                return None;
            }
            let (im, size) = match kind {
                Source::Video => (movie(&path, t)?, None),
                Source::Pdf => {
                    let (page, edge) = page?;
                    let im = media::pdf::render(&path, page, edge)?;
                    let size = im.dimensions();
                    let im = if edge > 840 {
                        thumbs::resize_to(
                            image::DynamicImage::ImageRgba8(im),
                            (size.0 * 840 / edge).max(1),
                            (size.1 * 840 / edge).max(1),
                            fast_image_resize::FilterType::Bilinear,
                        )?
                        .into_rgba8()
                    } else {
                        im
                    };
                    (im, Some(size))
                }
                Source::Image => {
                    let ext = convert::extension(&path);
                    let format = thumbs::format(&ext)?;
                    if animated && let Some(frame) = thumbs::web_image(&path, format, 840) {
                        let size = image::image_dimensions(&path).ok();
                        return Some((ticket, frame, size));
                    }
                    let im = thumbs::convert_source(&path, format, 840)?;
                    let size = image::image_dimensions(&path).ok().map(|(w, h)| {
                        if (w > h) != (im.width() > im.height()) {
                            (h, w)
                        } else {
                            (w, h)
                        }
                    });
                    (im, size)
                }
                Source::Audio => (media::waveform_image(&path)?, None),
                _ => return None,
            };
            Some((ticket, thumbs::render(im)?, size))
        });
        let ticket = Arc::downgrade(&state.ticket);
        cx.spawn(async move |view, cx| {
            let image = frame.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let wanted = s.page_image(cx);
                let v = &mut s.tools.export.visual;
                v.decoding = false;
                if (t != v.time && kind == Source::Video) || (kind == Source::Pdf && wanted != page)
                {
                    s.export_frame(cx);
                    return;
                }
                if let Some((_, image, size)) = image {
                    if let Some(old) = v.frame.replace(image) {
                        cx.drop_image(old, None)
                    }
                    if let Some((w, h)) = size {
                        v.size = (w, h);
                        if kind == Source::Pdf {
                            v.page = page;
                        } else {
                            s.tools.export.metadata.push_str(&format!("  ·  {w} × {h}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn export_seek(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let state = &mut self.tools.export;
        let v = &mut state.visual;
        v.time = (f64::from(fraction) * v.duration).min((v.duration - 0.04).max(0.));
        if state.kind == Some(Source::Video) {
            self.export_frame(cx)
        }
        cx.notify();
    }
    pub(super) fn export_visual(&self, room: f32, cx: &Context<Self>) -> Option<Div> {
        let state = &self.tools.export;
        let v = &state.visual;
        if state.paths.len() != 1
            || v.duration == 0. && v.frame.is_none()
            || state.kind == Some(Source::Pdf) && state.format == "txt"
        {
            return None;
        }
        let mut visual = col().flex_shrink_0().w(dp(room)).gap_2().items_center();
        let (sw, sh) = v.size;
        let crop = sw > 0 && sh > 0 && !media::audio(&state.format) && !state.copy_streams();
        if let Some(frame) = &v.frame {
            let aspect = if sw > 0 && sh > 0 {
                sw as f32 / sh as f32
            } else if state.kind == Some(Source::Audio) {
                960. / 288.
            } else {
                let size = frame.size(0);
                size.width.0 as f32 / size.height.0 as f32
            };
            let width = room.min(208. * aspect);
            let height = width / aspect;
            let mut picture = div()
                .relative()
                .flex_shrink_0()
                .w(dp(width))
                .h(dp(height))
                .overflow_hidden()
                .bg(rgb(0x111213))
                .child({
                    let image = img(frame.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain);
                    if frame.frame_count() > 1
                        && state.playback != Playback::First
                        && animation::output_format(&state.format)
                    {
                        image
                            .id(("export-animation", frame.id.0))
                            .into_any_element()
                    } else {
                        image.into_any_element()
                    }
                });
            if crop {
                let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
                let measure = bounds.clone();
                let press = bounds.clone();
                picture = picture
                    .cursor(CursorStyle::Crosshair)
                    .child(
                        canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            let (x, y) = position(press.get(), e.position);
                            s.tools.export.visual.anchor =
                                Some(((x * sw as f32) as u32, (y * sh as f32) as u32));
                            if e.click_count == 2 {
                                field(s, 3, String::new(), w, cx)
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, w, cx| {
                        if !e.dragging() {
                            return;
                        }
                        if let Some((x0, y0)) = s.tools.export.visual.anchor {
                            let (x, y) = position(bounds.get(), e.position);
                            let (x, y) = ((x * sw as f32) as u32, (y * sh as f32) as u32);
                            let (a, b) = (x.min(x0), y.min(y0));
                            let (mut width, mut height) = (x.abs_diff(x0), y.abs_diff(y0));
                            if state_video(&s.tools.export) {
                                width &= !1;
                                height &= !1
                            }
                            if width >= 2 && height >= 2 {
                                field(s, 3, format!("{a}, {b}, {width}, {height}"), w, cx)
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|s, _, _, _| s.tools.export.visual.anchor = None),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|s, _, _, _| s.tools.export.visual.anchor = None),
                    );
                if let Ok(Some([x, y, w, h])) = convert::crop(&self.form_value(Convert, 3, cx))
                    && x + w <= sw
                    && y + h <= sh
                {
                    let l = width * x as f32 / sw as f32;
                    let t = height * y as f32 / sh as f32;
                    let r = width * (x + w) as f32 / sw as f32;
                    let b = height * (y + h) as f32 / sh as f32;
                    let shade = |x: f32, y: f32, w: f32, h: f32| {
                        div()
                            .absolute()
                            .left(dp(x))
                            .top(dp(y))
                            .w(dp(w))
                            .h(dp(h))
                            .bg(rgba(0x00000090))
                    };
                    picture = picture
                        .child(shade(0., 0., width, t))
                        .child(shade(0., b, width, height - b))
                        .child(shade(0., t, l, b - t))
                        .child(shade(r, t, width - r, b - t))
                        .child(
                            div()
                                .absolute()
                                .left(dp(l))
                                .top(dp(t))
                                .w(dp(r - l))
                                .h(dp(b - t))
                                .border_1()
                                .border_color(rgb(0xffffff)),
                        );
                }
            }
            visual = visual.child(picture);
            if let Some((page, _)) = v.page {
                visual = visual.child(small(format!("Page {page}  ·  {sw} × {sh} px")))
            }
        }
        if v.duration > 0. && !state.copy_streams() {
            let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
            let measure = bounds.clone();
            let press = bounds.clone();
            let t = v.time;
            let fraction = |value: f64| ((value / v.duration).clamp(0., 1.)) as f32 * room;
            let start = fraction(convert::seconds(&self.form_value(Convert, 4, cx)).unwrap_or(0.));
            let end = self.form_value(Convert, 5, cx);
            let end = if end.is_empty() {
                room
            } else {
                fraction(convert::seconds(&end).unwrap_or(v.duration))
            };
            let track = div()
                .relative()
                .h(dp(20.))
                .w_full()
                .flex_shrink_0()
                .cursor_pointer()
                .child(
                    canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                )
                .child(
                    div()
                        .absolute()
                        .top(dp(7.))
                        .w_full()
                        .h(dp(6.))
                        .bg(rgb(palette().line)),
                )
                .child(
                    div()
                        .absolute()
                        .top(dp(7.))
                        .left(dp(start))
                        .w(dp((end - start).max(0.)))
                        .h(dp(6.))
                        .bg(rgb(self.accent())),
                )
                .child(
                    div()
                        .absolute()
                        .left(dp(fraction(t)))
                        .top(dp(1.))
                        .h(dp(18.))
                        .w(dp(2.))
                        .bg(rgb(palette().text)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                        s.export_seek(position(press.get(), e.position).0, cx)
                    }),
                )
                .on_mouse_move(cx.listener(move |s, e: &MouseMoveEvent, _, cx| {
                    if e.dragging() {
                        s.export_seek(position(bounds.get(), e.position).0, cx)
                    }
                }));
            visual =
                visual.child(track).child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap_1()
                        .child(small(format!("{} / {}", time(t), time(v.duration))).flex_1())
                        .child(action("export-in", "Set start", false).on_activate(
                            cx.listener(move |s, _, w, cx| field(s, 4, time(t), w, cx)),
                        ))
                        .child(action("export-out", "Set end", false).on_activate(
                            cx.listener(move |s, _, w, cx| field(s, 5, time(t), w, cx)),
                        )),
                );
        }
        if crop {
            visual = visual.child(small("Drag to crop  ·  Double-click to reset"))
        }
        Some(visual)
    }
}
fn state_video(state: &Export) -> bool {
    state.kind == Some(Source::Video)
}
