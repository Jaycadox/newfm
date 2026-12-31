use super::*;
use ab_glyph::{Font, FontArc, ScaleFont};
use anyhow::{Context as _, Result, ensure};
use image::{ImageDecoder, ImageFormat, Rgba, RgbaImage, imageops};
use std::{io::Write, path::Path, sync::OnceLock};

pub type Pos = (f32, f32);
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Crop,
    Pen,
    Line,
    Text,
}
#[derive(Clone)]
pub enum Edit {
    Crop(Pos, Pos),
    Stroke(Vec<Pos>, u32, f32),
    Caption(Pos, String, u32, f32),
    Gray,
    Contrast,
    Brighten,
    Rotate,
    Invert,
}
pub struct Editor {
    pub entry: Entry,
    pub tool: Tool,
    pub color: u32,
    pub weight: f32,
    pub edits: Vec<Edit>,
    pub redo: Vec<Edit>,
    pub drag: Vec<Pos>,
    pub frame: Option<Arc<RenderImage>>,
    pub size: (u32, u32),
    pub saving_as: bool,
    pub discard: bool,
    pub error: String,
    pub working: bool,
    pub input: Entity<InputState>,
    pub filename: Entity<InputState>,
    original: Option<Arc<RgbaImage>>,
    token: Arc<()>,
}
pub fn supported(e: &Entry) -> bool {
    e.regular && matches!(e.ext.as_str(), "png" | "jpg" | "jpeg" | "webp")
}
fn decode(path: &Path) -> Result<RgbaImage> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    match reader.format() {
        Some(ImageFormat::Png) => {
            let decoder = image::codecs::png::PngDecoder::new(reader.into_inner())?;
            ensure!(!decoder.is_apng()?, "Animated PNG editing is unsupported");
            decode_static(decoder)
        }
        Some(ImageFormat::WebP) => {
            let decoder = image::codecs::webp::WebPDecoder::new(reader.into_inner())?;
            ensure!(
                !decoder.has_animation(),
                "Animated WebP editing is unsupported"
            );
            decode_static(decoder)
        }
        Some(ImageFormat::Jpeg) => decode_static(reader.into_decoder()?),
        _ => anyhow::bail!("Expected a PNG, JPEG or WebP image"),
    }
}
fn decode_static(mut decoder: impl ImageDecoder) -> Result<RgbaImage> {
    let (w, h) = decoder.dimensions();
    ensure!(
        w as u64 * h as u64 <= 48_000_000,
        "Image exceeds the 48 MP editing limit"
    );
    let orientation = decoder.orientation()?;
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img.into_rgba8())
}
fn font_face() -> Result<&'static FontArc> {
    static FONT: OnceLock<FontArc> = OnceLock::new();
    if let Some(f) = FONT.get() {
        return Ok(f);
    }
    use resvg::usvg::fontdb::{Family, Query, Weight};
    let db = crate::typefaces::database();
    let id = db
        .query(&Query {
            families: &[Family::SansSerif],
            weight: Weight::BOLD,
            ..Default::default()
        })
        .or_else(|| db.faces().next().map(|f| f.id))
        .context("No system fonts available")?;
    let f = db
        .with_face_data(id, |data, index| {
            ab_glyph::FontVec::try_from_vec_and_index(data.to_vec(), index)
        })
        .context("Cannot read annotation font")??
        .into();
    Ok(FONT.get_or_init(|| f))
}
fn blend(im: &mut RgbaImage, x: i32, y: i32, c: u32, a: f32) {
    let Some(p) = im.get_pixel_mut_checked(x as u32, y as u32) else {
        return;
    };
    let [_, r, g, b] = c.to_be_bytes();
    let alpha = a + p[3] as f32 / 255. * (1. - a);
    if alpha <= 0. {
        return;
    }
    for (i, v) in [r, g, b].into_iter().enumerate() {
        p[i] = ((v as f32 * a + p[i] as f32 * (alpha - a)) / alpha).round() as u8
    }
    p[3] = (alpha * 255.).round() as u8;
}
fn stroke(im: &mut RgbaImage, from: Pos, to: Pos, r: f32, color: u32) {
    let (x, y) = from;
    let (dx, dy) = (to.0 - x, to.1 - y);
    let len2 = dx * dx + dy * dy;
    // Split long diagonals to limit work to pixels near the mark.
    let steps = (dx.abs().max(dy.abs()) / (r + 8.)).ceil().max(1.) as usize;
    for step in 0..steps {
        let p = step as f32 / steps as f32;
        let q = (step + 1) as f32 / steps as f32;
        for j in ((y + dy * p).min(y + dy * q) - r - 1.) as i32
            ..=((y + dy * p).max(y + dy * q) + r + 1.) as i32
        {
            for i in ((x + dx * p).min(x + dx * q) - r - 1.) as i32
                ..=((x + dx * p).max(x + dx * q) + r + 1.) as i32
            {
                let (u, v) = (i as f32 - x, j as f32 - y);
                let t = ((u * dx + v * dy) / len2.max(0.001)).clamp(0., 1.);
                if t < p || t > q {
                    continue;
                }
                let a = (r + 0.5 - (u - dx * t).hypot(v - dy * t)).clamp(0., 1.);
                if a > 0. {
                    blend(im, i, j, color, a)
                }
            }
        }
    }
}
fn apply(mut im: RgbaImage, edits: &[Edit]) -> Result<RgbaImage> {
    for edit in edits {
        let (w, h) = im.dimensions();
        let xy = |(x, y): Pos| (x * w as f32, y * h as f32);
        let unit = w.max(h) as f32 / 1000.;
        match edit {
            Edit::Crop(a, b) => {
                let (x, y) = xy(*a);
                let (u, v) = xy(*b);
                let left = (x.min(u).round() as u32).min(w - 1);
                let top = (y.min(v).round() as u32).min(h - 1);
                let width = (x.max(u).round() as u32 - left).clamp(1, w - left);
                let height = (y.max(v).round() as u32 - top).clamp(1, h - top);
                im = imageops::crop_imm(&im, left, top, width, height).to_image()
            }
            Edit::Stroke(points, color, width) => {
                for pair in points.windows(2) {
                    stroke(
                        &mut im,
                        xy(pair[0]),
                        xy(pair[1]),
                        (width * unit * 0.5).max(0.8),
                        *color,
                    )
                }
            }
            Edit::Caption(at, text, color, width) => {
                let font = font_face()?.as_scaled((unit * (24. + width * 4.)).max(8.));
                let (mut x, y) = xy(*at);
                for c in text.chars().take(500) {
                    let mut glyph = font.scaled_glyph(c);
                    glyph.position = ab_glyph::point(x, y + font.ascent());
                    x += font.h_advance(glyph.id);
                    if let Some(g) = font.outline_glyph(glyph) {
                        let origin = g.px_bounds().min;
                        g.draw(|dx, dy, a| {
                            blend(
                                &mut im,
                                origin.x as i32 + dx as i32,
                                origin.y as i32 + dy as i32,
                                *color,
                                a,
                            )
                        });
                    }
                }
            }
            Edit::Rotate => im = imageops::rotate90(&im),
            Edit::Gray => {
                for p in im.pixels_mut() {
                    let l = (p[0] as f32 * 0.2126 + p[1] as f32 * 0.7152 + p[2] as f32 * 0.0722)
                        .round() as u8;
                    *p = Rgba([l, l, l, p[3]])
                }
            }
            Edit::Contrast => imageops::colorops::contrast_in_place(&mut im, 12.),
            Edit::Brighten => imageops::colorops::brighten_in_place(&mut im, 22),
            Edit::Invert => imageops::invert(&mut im),
        }
    }
    Ok(im)
}
fn save(entry: &Entry, dst: &Path, replace: bool, edits: &[Edit]) -> Result<()> {
    let format = ImageFormat::from_path(dst)?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
        ),
        "Choose PNG, JPEG or WebP"
    );
    let check = || {
        let now = Entry::read(entry.path.clone());
        now.regular && now.stamp == entry.stamp && now.size == entry.size
    };
    ensure!(check(), "Source changed. Reopen it before saving.");
    let img = apply(decode(&entry.path)?, edits)?;
    let mut temp = tempfile::NamedTempFile::new_in(dst.parent().context("Missing destination")?)?;
    if format == ImageFormat::Jpeg {
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut temp, 95);
        encoder.encode_image(&image::DynamicImage::ImageRgba8(img).into_rgb8())?;
    } else {
        img.write_to(&mut temp, format)?
    }
    temp.flush()?;
    temp.as_file().sync_all()?;
    if replace {
        ensure!(entry.path == dst && check(), "Source changed during save");
        temp.as_file()
            .set_permissions(fs::metadata(dst)?.permissions())?;
        temp.persist(dst)?;
    } else {
        temp.persist_noclobber(dst)?;
    }
    Ok(())
}
impl Browser {
    pub fn start_edit(&mut self, entry: Entry, w: &mut Window, cx: &mut Context<Self>) {
        if !supported(&entry) {
            return;
        }
        let input = cx.new(|cx| InputState::new(w, cx));
        self.editor = Some(Editor {
            entry,
            tool: Tool::Crop,
            color: 0xff685b,
            weight: 4.,
            edits: vec![],
            redo: vec![],
            drag: vec![],
            frame: None,
            size: (1, 1),
            saving_as: false,
            discard: false,
            error: String::new(),
            working: false,
            input,
            filename: cx.new(|cx| InputState::new(w, cx)),
            original: None,
            token: Arc::new(()),
        });
        self.focus.focus(w, cx);
        self.render_edit(cx)
    }
    pub fn render_edit(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = &mut self.editor else { return };
        ed.error.clear();
        ed.discard = false;
        ed.working = true;
        ed.token = Arc::new(());
        let token = Arc::downgrade(&ed.token);
        let source = ed.original.clone();
        let path = ed.entry.path.clone();
        let edits = ed.edits.clone();
        let task = cx.background_executor().spawn(async move {
            let original = match source {
                Some(im) => im,
                None => {
                    let image = decode(&path)?;
                    let (w, h) = image.dimensions();
                    Arc::new(if w.max(h) > 1600 {
                        image::DynamicImage::ImageRgba8(image)
                            .thumbnail(1600, 1600)
                            .into_rgba8()
                    } else {
                        image
                    })
                }
            };
            let mut im = apply((*original).clone(), &edits)?;
            let size = im.dimensions();
            for p in im.pixels_mut() {
                p.0.swap(0, 2)
            }
            Ok::<_, anyhow::Error>((
                original,
                size,
                Arc::new(RenderImage::new(vec![image::Frame::new(im)])),
            ))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            if token.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                if let Some(ed) = &mut s.editor {
                    ed.working = false;
                    match result {
                        Ok((original, size, frame)) => {
                            ed.original = Some(original);
                            ed.size = size;
                            if let Some(old) = ed.frame.replace(frame) {
                                cx.drop_image(old, None)
                            }
                        }
                        Err(err) => ed.error = err.to_string(),
                    }
                    cx.notify()
                }
            });
        })
        .detach();
        cx.notify()
    }
    pub fn edit_add(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if !self.busy
            && let Some(ed) = &mut self.editor
            && !ed.working
        {
            ed.edits.push(edit);
            ed.redo.clear();
            self.render_edit(cx)
        }
    }
    pub fn end_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(ed) = &mut self.editor {
            if ed.saving_as {
                ed.saving_as = false;
                self.focus.focus(w, cx)
            } else if !ed.edits.is_empty() && !ed.discard {
                ed.discard = true
            } else {
                if let Some(frame) = ed.frame.take() {
                    cx.drop_image(frame, None)
                }
                self.editor = None;
                self.focus.focus(w, cx)
            }
            cx.notify()
        }
    }
    pub fn save_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = &mut self.editor else { return };
        if self.busy || ed.working || ed.frame.is_none() {
            return;
        }
        let entry = ed.entry.clone();
        let edits = ed.edits.clone();
        let replace = !ed.saving_as;
        let dst = if replace {
            entry.path.clone()
        } else {
            match named(
                entry.path.parent().unwrap(),
                ed.filename.read(cx).value().as_ref(),
            ) {
                Ok(p) => p,
                Err(err) => {
                    ed.error = err.to_string();
                    cx.notify();
                    return;
                }
            }
        };
        self.busy = true;
        self.focus.focus(w, cx);
        let task = cx
            .background_executor()
            .spawn(async move { save(&entry, &dst, replace, &edits).map(|_| Entry::read(dst)) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                s.busy = false;
                match result {
                    Ok(saved) => {
                        let dst = saved.path.clone();
                        if let Some(frame) = s.editor.take().and_then(|ed| ed.frame) {
                            cx.drop_image(frame, None)
                        }
                        if replace && s.pinned.as_ref().is_some_and(|p| p.path == dst) {
                            s.pinned = Some(saved)
                        }
                        s.message = format!("Saved {}", label(&dst));
                        for i in 0..s.panes.len() {
                            s.load(i, true, cx)
                        }
                    }
                    Err(err) => {
                        if let Some(ed) = &mut s.editor {
                            ed.error = err.to_string()
                        }
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
}
#[cfg(test)]
mod tests {
    use super::{Edit, Entry, apply, save};
    use image::{Rgba, RgbaImage};
    #[test]
    fn crop_mark_and_save() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        let im = RgbaImage::from_pixel(400, 200, Rgba([80, 120, 60, 255]));
        im.save(&source).unwrap();
        let e = Entry::read(source.clone());
        let edits = [
            Edit::Crop((0., 0.), (0.5, 1.)),
            Edit::Gray,
            Edit::Stroke(vec![(0., 0.), (1., 1.)], 0xff0000, 10.),
            Edit::Caption((0., 0.), "Note".into(), 0xffffff, 4.),
        ];
        let result = apply(im, &edits).unwrap();
        assert_eq!(result.dimensions(), (200, 200));
        assert_eq!(result.get_pixel(100, 100).0, [255, 0, 0, 255]);
        let dst = dir.path().join("copy.png");
        save(&e, &dst, false, &edits).unwrap();
        assert!(save(&e, &dst, false, &edits).is_err());
        save(&e, &source, true, &edits).unwrap();
        assert_eq!(image::open(&source).unwrap().width(), 200);
        assert!(save(&e, &source, true, &edits).is_err());
    }
}
