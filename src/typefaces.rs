use super::{Arc, Browser, Cmd, Context, HashSet, SharedString, Theme, Window, mono, ui};
use std::path::Path;

// Shared by SVG rendering and font discovery. Only initialize on a worker.
pub fn database() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTS: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> =
        std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            if let Ok(exe) = std::env::current_exe()
                && std::env::var_os("APPDIR").is_some()
                && let Some(usr) = exe.parent().and_then(Path::parent)
            {
                db.load_fonts_dir(usr.join("share/fonts"));
            }
            for family in ["Inter", "Noto Sans", "DejaVu Sans", "Liberation Sans"] {
                if db
                    .faces()
                    .any(|face| face.families.iter().any(|(name, _)| name == family))
                {
                    db.set_sans_serif_family(family);
                    break;
                }
            }
            Arc::new(db)
        })
        .clone()
}

#[derive(Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Face {
    pub weight: Weight,
    pub italic: bool,
    #[serde(skip_serializing_if = "Typography::is_default")]
    pub typography: Typography,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Typography {
    pub kerning: bool,
    pub ligatures: bool,
    pub slashed_zero: bool,
    pub tabular: bool,
}

impl Default for Typography {
    fn default() -> Self {
        Self {
            kerning: true,
            ligatures: true,
            slashed_zero: false,
            tabular: false,
        }
    }
}

impl Typography {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn features(self) -> gpui::FontFeatures {
        use gpui::{FontFeatureTag, FontFeatures};
        use std::sync::OnceLock;
        // Share immutable lists across all the rows and text runs in a frame.
        static SETS: [OnceLock<FontFeatures>; 16] = [const { OnceLock::new() }; 16];
        let key = self.kerning as usize
            | (self.ligatures as usize) << 1
            | (self.slashed_zero as usize) << 2
            | (self.tabular as usize) << 3;
        SETS[key]
            .get_or_init(|| {
                let mut tags = vec![];
                let mut add = |tag, value| tags.push((FontFeatureTag::expect_valid(tag), value));
                // Preserve script-specific shaping defaults, including required
                // ligatures and mark positioning. Only emit explicit overrides.
                if !self.kerning {
                    add(*b"kern", 0);
                }
                if !self.ligatures {
                    for tag in [*b"liga", *b"clig", *b"calt"] {
                        add(tag, 0);
                    }
                }
                if self.slashed_zero {
                    add(*b"zero", 1);
                }
                if self.tabular {
                    add(*b"tnum", 1);
                    add(*b"pnum", 0);
                }
                FontFeatures::new(tags)
            })
            .clone()
    }
}

#[derive(Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub enum Weight {
    Light,
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
    Black,
}

impl Face {
    pub fn font(self, family: SharedString) -> gpui::Font {
        use Weight::*;
        let mut f = gpui::font(family);
        if !self.typography.is_default() {
            f.features = self.typography.features();
        }
        f.weight = gpui::FontWeight(match self.weight {
            Light => 300.,
            Regular => 400.,
            Medium => 500.,
            Semibold => 600.,
            Bold => 700.,
            Black => 900.,
        });
        if self.italic { f.italic() } else { f }
    }
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Fonts {
    pub smoothing: Smoothing,
    pub interface: String,
    #[serde(alias = "code")]
    pub monospace: String,
    pub interface_face: Face,
    pub monospace_face: Face,
    pub interface_size: f32,
    pub monospace_size: f32,
}

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Smoothing {
    #[default]
    Auto,
    Rgb,
    Bgr,
    Grayscale,
}

impl Smoothing {
    pub fn apply(self, cx: &mut gpui::App) {
        let set = gpui_renderer_wgpu::set_lcd_override;
        #[cfg(feature = "live-update")]
        let set = newfm_display::renderer().map_or(set as fn(_), |r| r.lcd);
        set(match self {
            Self::Rgb => Some(false),
            Self::Bgr => Some(true),
            _ => None,
        });
        cx.set_text_rendering_mode(if self == Self::Grayscale {
            gpui::TextRenderingMode::Grayscale
        } else {
            gpui::TextRenderingMode::PlatformDefault
        });
    }
}

pub const UI_SIZE: f32 = 12.5;
pub const MONO_SIZE: f32 = 12.;

impl Default for Fonts {
    fn default() -> Self {
        Self {
            smoothing: Smoothing::Auto,
            interface: String::new(),
            monospace: String::new(),
            interface_face: Face::default(),
            monospace_face: Face::default(),
            interface_size: UI_SIZE,
            monospace_size: MONO_SIZE,
        }
    }
}

impl Fonts {
    pub fn ui_font(&self) -> gpui::Font {
        self.interface_face.font(self.ui())
    }
    pub fn mono_font(&self, w: &Window) -> gpui::Font {
        self.monospace_face.font(self.mono(w))
    }
    pub fn face(&self, role: Cmd) -> Face {
        if role == Cmd::InterfaceFont {
            self.interface_face
        } else {
            self.monospace_face
        }
    }
    pub fn clamp_sizes(&mut self) {
        self.interface_size = self.interface_size.clamp(9., 18.);
        self.monospace_size = self.monospace_size.clamp(8., 28.);
    }

    pub fn preview_metrics(&self) -> (f32, f32, f32) {
        let size = self.monospace_size;
        (size, size * 1.5, size * 3.5)
    }

    pub fn ui(&self) -> SharedString {
        if self.interface.is_empty() {
            "Inter".into()
        } else {
            self.interface.clone().into()
        }
    }
    pub fn mono(&self, w: &Window) -> SharedString {
        if self.monospace.is_empty() {
            mono(w).into()
        } else {
            self.monospace.clone().into()
        }
    }
}

#[derive(Clone)]
pub struct Family {
    pub name: SharedString,
    pub fixed: bool,
    search: String,
}

pub fn catalog(names: Vec<String>) -> Vec<Family> {
    let db = database();
    let fixed: HashSet<_> = db
        .faces()
        .filter(|f| f.monospaced)
        .flat_map(|f| f.families.iter().map(|(n, _)| n.as_str()))
        .collect();
    let mut families: Vec<_> = names
        .into_iter()
        .filter(|s| !s.starts_with('.'))
        .map(|name| Family {
            fixed: fixed.contains(name.as_str()),
            search: name.to_lowercase(),
            name: name.into(),
        })
        .collect();
    families.sort_by(|a, b| a.search.cmp(&b.search));
    families
}

impl Cmd {
    pub fn size_range(self) -> (f32, f32) {
        match self {
            Self::InterfaceFont => (9., 18.),
            Self::MonoFont => (8., 28.),
            _ => unreachable!(),
        }
    }
    pub fn is_font(self) -> bool {
        matches!(self, Self::InterfaceFont | Self::MonoFont)
    }
    pub fn font_sample(self) -> &'static str {
        match self {
            Self::InterfaceFont => "Office AV    01:28    10.8 GB",
            Self::MonoFont => "$ fn main() { let x = 0; }   0O 1Il |",
            _ => unreachable!(),
        }
    }
}

impl Browser {
    pub fn prepare_fonts(&mut self, cx: &mut Context<Self>) {
        self.filter_fonts();
        self.select_saved_font();
        if self.families.is_some() {
            return;
        }
        let fonts = cx.text_system().clone();
        let task = cx
            .background_executor()
            .spawn(async move { catalog(fonts.all_font_names()) });
        cx.spawn(async move |this, cx| {
            let list = task.await;
            let _ = this.update(cx, |s, cx| {
                s.families = Some(list);
                s.filter_fonts();
                if s.dialog.is_some_and(Cmd::is_font) {
                    if !s.query.is_empty() {
                        s.preview_highlight(cx);
                    } else {
                        s.select_saved_font();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    // Rebuild only for a new search or a newly available catalog. Scrolling
    // and hover reuse the visible choices without rescanning every family.
    pub fn filter_fonts(&mut self) {
        let Some(role) = self.dialog.filter(|a| a.is_font()) else {
            return;
        };
        let families = self.families.as_deref().unwrap_or_default();
        let mut choices = filtered(families, role, &self.query);
        if self.families.is_none() && self.query.is_empty() && !self.current_font(role).is_empty() {
            choices.push(self.current_font(role).to_owned().into());
        }
        self.font_options = Arc::new(choices);
    }
    fn select_saved_font(&mut self) {
        let Some(role) = self.dialog.filter(|a| a.is_font()) else {
            return;
        };
        let name = if role == Cmd::InterfaceFont {
            &self.fonts().interface
        } else {
            &self.fonts().monospace
        };
        if let Some(index) = self.font_options.iter().position(|f| f.as_ref() == name) {
            self.highlight = index;
            self.menu_scroll
                .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
        }
    }
    pub fn current_font(&self, a: Cmd) -> &str {
        let f = &self.settings.fonts;
        match a {
            Cmd::InterfaceFont => &f.interface,
            Cmd::MonoFont => &f.monospace,
            _ => unreachable!(),
        }
    }
    pub fn fonts(&self) -> &Fonts {
        self.font_preview.as_ref().unwrap_or(&self.settings.fonts)
    }
    fn candidate(&self, a: Cmd, name: &str) -> Fonts {
        let mut f = self.fonts().clone();
        match a {
            Cmd::InterfaceFont => f.interface = name.into(),
            Cmd::MonoFont => f.monospace = name.into(),
            _ => unreachable!(),
        }
        f
    }
    // Keep prospective choices separate from settings. An unrelated save in
    // another pane must never commit a hovered font.
    pub fn set_font_preview(&mut self, preview: Option<Fonts>, cx: &mut Context<Self>) {
        if self.font_preview == preview {
            return;
        }
        self.font_preview = preview;
        ui::appearance::set_text_scale(self.fonts().interface_size);
        let family = self.fonts().ui();
        if Theme::global(cx).font_family != family {
            Theme::update(cx, |theme| theme.font_family = family);
        }
        cx.notify();
    }
    pub fn clear_font_preview(&mut self, cx: &mut Context<Self>) {
        self.font_held = false;
        self.font_drag = None;
        self.font_scroll = false;
        self.set_font_preview(None, cx);
    }
    pub fn preview_highlight(&mut self, cx: &mut Context<Self>) {
        let Some(a) = self.dialog.filter(|a| a.is_font()) else {
            return;
        };
        if let Some(name) = self.font_options.get(self.highlight) {
            self.set_font_preview(Some(self.candidate(a, name)), cx);
        }
    }
    pub fn choose_font(
        &mut self,
        a: Cmd,
        name: SharedString,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.candidate(a, &name);
        if next.monospace_size != self.settings.fonts.monospace_size {
            self.dock.base_size = Some(next.monospace_size);
            self.dock.font = None;
        }
        self.settings.fonts = next;
        self.dock.face = self.settings.fonts.monospace_face;
        self.dock.family = self.settings.fonts.monospace.clone().into();
        ui::appearance::apply(&self.settings, cx);
        self.persist(cx);
        self.dismiss(w, cx);
    }
}

fn filtered(families: &[Family], role: Cmd, query: &str) -> Vec<SharedString> {
    let query = query.trim().to_lowercase();
    let mut options = vec![];
    if query.is_empty() || query == "default" {
        options.push(SharedString::default());
    }
    options.extend(
        families
            .iter()
            .filter(|f| {
                (role == Cmd::InterfaceFont || f.fixed)
                    && query.split_whitespace().all(|term| f.search.contains(term))
            })
            .map(|f| f.name.clone()),
    );
    options
}

#[test]
fn only_the_interface_accepts_proportional_fonts() {
    let families = [("Sans", false), ("Example Mono", true)].map(|(name, fixed)| Family {
        name: name.into(),
        fixed,
        search: name.to_lowercase(),
    });
    assert_eq!(filtered(&families, Cmd::InterfaceFont, "").len(), 3);
    assert_eq!(filtered(&families, Cmd::MonoFont, "").len(), 2);
    assert!(filtered(&families, Cmd::MonoFont, "sans").is_empty());
    for role in [Cmd::InterfaceFont, Cmd::MonoFont] {
        assert_eq!(
            filtered(&families, role, "MONO ex")[0].as_ref(),
            "Example Mono"
        );
    }
}

#[test]
fn physical_glyph_phase_and_rgb_order() {
    use gpui::{PlatformTextSystem, RenderGlyphParams, font, point, px};
    let system = gpui_renderer_wgpu::CosmicTextSystem::new("sans-serif");
    let Ok(font_id) = system.font_id(&font("DejaVu Sans")) else {
        return;
    };
    let glyph_id = system.glyph_for_char(font_id, '|').unwrap();
    for lcd in [false, true] {
        let raster = |size, scale, phase| {
            let params = RenderGlyphParams {
                font_id,
                glyph_id,
                font_size: px(size),
                subpixel_variant: point(phase, 0),
                scale_factor: scale,
                is_emoji: false,
                subpixel_rendering: lcd,
                dilation: 0,
            };
            let bounds = system.glyph_raster_bounds(&params).unwrap();
            let (_, data) = system.rasterize_glyph(&params, bounds).unwrap();
            let stride = bounds.size.width.0 as usize;
            assert_eq!(
                data.len(),
                stride * bounds.size.height.0 as usize * if lcd { 4 } else { 1 }
            );
            (bounds, data)
        };
        let mut last = None;
        for phase in 0..4 {
            let reference = raster(18., 1., phase);
            assert_eq!(reference, raster(12., 1.5, phase));
            assert_eq!(reference, raster(9., 2., phase));
            let (bounds, data) = reference;
            let mut moment = 0.;
            let mut total = 0.;
            for (i, pixel) in data.chunks_exact(if lcd { 4 } else { 1 }).enumerate() {
                let x = bounds.origin.x.0 + i as i32 % bounds.size.width.0;
                // Atlas uploads are BGRA. The left edge of a white stem
                // reaches the rightmost stripe (blue) first.
                for c in 0..if lcd { 3 } else { 1 } {
                    let coverage = pixel[if lcd { 2 - c } else { 0 }] as f32;
                    moment += (x as f32 + c as f32 / 3.) * coverage;
                    total += coverage;
                }
            }
            let center = moment / total;
            if let Some(prev) = last {
                assert!(
                    (0.15..0.35).contains(&(center - prev)),
                    "{prev} -> {center}"
                );
            }
            last = Some(center);
            if lcd {
                let blue = data.chunks_exact(4).find(|p| p[0] != p[2]).unwrap();
                assert!(blue[0] > blue[2]);
            }
        }
    }
}

#[test]
fn opentype_overrides_reach_the_shaper() {
    use gpui::{FontRun, PlatformTextSystem, px};
    let system = gpui_renderer_wgpu::CosmicTextSystem::new("sans-serif");
    let mut face = Face::default();
    let resolve = |face: Face| system.font_id(&face.font("DejaVu Sans".into()));
    let Ok(default) = resolve(face) else { return };
    face.typography.ligatures = false;
    face.typography.kerning = false;
    let plain = resolve(face).unwrap();
    let layout = |font_id, text: &str| {
        system.layout_line(
            text,
            px(14.),
            &[FontRun {
                font_id,
                len: text.len(),
            }],
        )
    };
    let count = |id| {
        layout(id, "ffi")
            .runs
            .iter()
            .map(|r| r.glyphs.len())
            .sum::<usize>()
    };
    assert!(count(default) < count(plain));
    assert!(layout(default, "AV").width < layout(plain, "AV").width);
}
