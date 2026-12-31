//! Surface materials. Only the paint behind a control gets an alpha value.
//! Independent of theme, density, and the file-list behavior presets.
use super::*;
use serde::{Deserialize, Serialize};
use std::cell::Cell;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    #[default]
    Off,
    Subtle,
    Glass,
    Custom,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    mode: Mode,
    custom: Values,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Values {
    files: u8,
    places: u8,
    bars: u8,
    preview: u8,
    terminal: u8,
    menus: u8,
    dim: u8,
    menu_blur: u8,
    desktop_blur: bool,
}
impl Default for Values {
    fn default() -> Self {
        Self::SUBTLE
    }
}
impl Values {
    const SOLID: Self = Self {
        files: 100,
        places: 100,
        bars: 100,
        preview: 100,
        terminal: 100,
        menus: 100,
        dim: 13,
        menu_blur: 0,
        desktop_blur: false,
    };
    const SUBTLE: Self = Self {
        files: 96,
        places: 90,
        bars: 94,
        preview: 98,
        terminal: 94,
        menus: 95,
        dim: 15,
        menu_blur: 1,
        desktop_blur: true,
    };
    const GLASS: Self = Self {
        files: 80,
        places: 70,
        bars: 76,
        preview: 88,
        terminal: 82,
        menus: 80,
        dim: 22,
        menu_blur: 2,
        desktop_blur: true,
    };
    fn normalize(&mut self) {
        for k in Layer::ALL {
            let value = k.value(self);
            *k.field(self) = value.clamp(k.min(), k.max())
        }
        self.menu_blur = self.menu_blur.min(3)
    }
    fn window(self) -> WindowBackgroundAppearance {
        if [
            self.files,
            self.places,
            self.bars,
            self.preview,
            self.terminal,
        ]
        .iter()
        .all(|v| *v == 100)
        {
            WindowBackgroundAppearance::Opaque
        } else if self.desktop_blur {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Transparent
        }
    }
}
impl Effects {
    fn values(&self) -> Values {
        match self.mode {
            Mode::Off => Values::SOLID,
            Mode::Subtle => Values::SUBTLE,
            Mode::Glass => Values::GLASS,
            Mode::Custom => {
                let mut values = self.custom;
                values.normalize();
                values
            }
        }
    }
    fn change(&mut self) -> &mut Values {
        self.custom = self.values();
        self.mode = Mode::Custom;
        &mut self.custom
    }
    pub fn window(self) -> WindowBackgroundAppearance {
        self.values().window()
    }
    fn title(self) -> &'static str {
        match self.mode {
            Mode::Off => "Off",
            Mode::Subtle => "Subtle",
            Mode::Glass => "Glass",
            Mode::Custom => "Custom",
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layer {
    Files,
    Places,
    Bars,
    Preview,
    Terminal,
    Menus,
    Dim,
}
impl Layer {
    const ALL: [Self; 7] = [
        Self::Files,
        Self::Places,
        Self::Bars,
        Self::Preview,
        Self::Terminal,
        Self::Menus,
        Self::Dim,
    ];
    fn field(self, v: &mut Values) -> &mut u8 {
        match self {
            Self::Files => &mut v.files,
            Self::Places => &mut v.places,
            Self::Bars => &mut v.bars,
            Self::Preview => &mut v.preview,
            Self::Terminal => &mut v.terminal,
            Self::Menus => &mut v.menus,
            Self::Dim => &mut v.dim,
        }
    }
    fn value(self, v: &Values) -> u8 {
        let mut v = *v;
        *self.field(&mut v)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Files => "Files and tools",
            Self::Places => "Places",
            Self::Bars => "Tabs and toolbar",
            Self::Preview => "Preview",
            Self::Terminal => "Terminal",
            Self::Menus => "Menus and palettes",
            Self::Dim => "Dim behind menus",
        }
    }
    fn min(self) -> u8 {
        if self == Self::Menus { 45 } else { 0 }
    }
    fn max(self) -> u8 {
        if self == Self::Dim { 80 } else { 100 }
    }
    fn at(self, b: Bounds<Pixels>, x: Pixels) -> u8 {
        let f = (f32::from(x - b.left()) / f32::from(b.size.width).max(1.)).clamp(0., 1.);
        self.min() + (f * f32::from(self.max() - self.min())).round() as u8
    }
    pub fn paint(self, color: u32) -> Rgba {
        let alpha = self.value(&CURRENT.get());
        rgb(color).opacity(f32::from(alpha) * 0.01)
    }
}
thread_local! {
    static CURRENT: Cell<Values> = const { Cell::new(Values::SOLID) };
    static DEFAULT_SCRIM: Cell<bool> = const { Cell::new(true) };
}
pub(super) fn update(settings: Effects) {
    let v = settings.values();
    CURRENT.set(v);
    DEFAULT_SCRIM.set(settings.mode == Mode::Off);
    gpui_renderer_wgpu::enable_backdrops(v.menu_blur > 0);
}
pub(super) fn translucent() -> bool {
    CURRENT.get().window() != WindowBackgroundAppearance::Opaque
}
pub(super) fn root_color(bg: u32) -> Hsla {
    if translucent() {
        transparent_black()
    } else {
        rgb(bg).into()
    }
}
pub(super) fn active_tab() -> Rgba {
    let color = rgb(palette().bg);
    if CURRENT.get().bars < 100 {
        color.opacity(0.28)
    } else {
        color
    }
}
pub(super) fn row_line(preview: bool, pin: bool) -> Rgba {
    let v = CURRENT.get();
    let opacity = if preview { v.preview } else { v.files };
    let p = palette();
    if opacity < 100 {
        rgb(p.text).opacity(if pin { 0.20 } else { 0.056 })
    } else {
        rgb(if pin { p.line } else { p.row_line })
    }
}
pub(super) fn menu(color: u32) -> Rgba {
    Layer::Menus.paint(color)
}
pub(super) fn menu_header(color: u32) -> Rgba {
    if CURRENT.get().menus == 100 {
        rgb(color)
    } else {
        rgb(color).opacity(0.)
    }
}
// Menus get a native GPU pass behind their content. Even on desktops without
// window blur the underlying file list is filtered, without a screen capture.
pub(super) fn overlay(root: Div, default: u32) -> Div {
    let v = CURRENT.get();
    if DEFAULT_SCRIM.get() {
        return if default == 0 {
            root
        } else {
            root.bg(rgba(default))
        };
    }
    let alpha = f32::from(v.dim) / 100.;
    let tint = rgba((default & 0xffffff00) | 0xff).opacity(alpha);
    if v.menu_blur == 0 {
        return root.bg(tint);
    }
    root.child(
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let scale = w.scale_factor().max(1.).log2().round() as u8;
                let depth = (v.menu_blur + 1 + scale).min(5);
                let mut tint: Hsla = tint.into();
                tint.a = tint.a.max(0.0001);
                w.paint_quad(gpui_renderer_wgpu::backdrop(bounds, tint, depth))
            },
        )
        .absolute()
        .inset_0(),
    )
}

const GENERAL: &str = "transparency and transparent translucent effects material glass";
const DESKTOP: &str = "window desktop system blur compositor";
const MENUS: &str = "app menus palette overlay blur dim behind menus";
const OPACITY: &str = "background opacity";

fn matches(query: &str, labels: &[&str]) -> bool {
    query
        .split_whitespace()
        .all(|word| labels.iter().any(|label| label.contains(word)))
}
pub(super) fn matches_setting(query: &str) -> bool {
    matches(
        query,
        &[
            GENERAL,
            DESKTOP,
            MENUS,
            OPACITY,
            "sidebar files places tools tabs toolbar preview terminal",
        ],
    )
}

impl Browser {
    fn commit_effects(&mut self, save: bool, cx: &mut Context<Self>) {
        let transparent = translucent();
        update(self.settings.effects);
        if transparent != translucent() {
            Theme::update(cx, |t| t.colors.background = root_color(palette().bg));
        } else {
            cx.refresh_windows()
        }
        if save {
            self.persist(cx)
        }
        cx.notify()
    }
    fn set_layer(&mut self, k: Layer, v: u8, save: bool, cx: &mut Context<Self>) {
        let v = v.clamp(k.min(), k.max());
        if v != k.value(&self.settings.effects.values()) {
            *k.field(self.settings.effects.change()) = v;
            self.commit_effects(save, cx)
        }
    }
    pub(super) fn effect_motion(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some((k, area)) = self.effect_drag {
            if e.pressed_button == Some(MouseButton::Left) {
                self.set_layer(k, k.at(area, e.position.x), false, cx)
            } else {
                self.finish_scale(cx)
            }
        }
    }
    pub(super) fn effects_row(&self, cx: &Context<Self>) -> Stateful<Div> {
        let p = palette();
        let settings = self.settings.effects;
        row()
            .id("surface-preferences")
            .px_2()
            .h(dp(40.))
            .flex_shrink_0()
            .cursor_pointer()
            .gap_2()
            .hover(|d| d.bg(rgb(p.hover)))
            .child(icon("layers", 16., p.soft))
            .child(self.setting_label(
                "Transparency and blur",
                settings != Default::default(),
                cx,
                |s, _, cx| {
                    s.settings.effects = Default::default();
                    s.commit_effects(true, cx)
                },
            ))
            .child(small(settings.title()))
            .child(icon("chevron-right", 15., p.soft))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.run(Materials, w, cx)),
            )
    }
    fn layer_slider(&self, k: Layer, compact: bool, cx: &Context<Self>) -> Div {
        let p = palette();
        let v = k.value(&self.settings.effects.values());
        let default = k.value(&Values::SOLID);
        let size = f32::from(v - k.min()) / f32::from(k.max() - k.min());
        let bounds = std::rc::Rc::new(Cell::new(Bounds::default()));
        let measure = bounds.clone();
        let track = row()
            .relative()
            .flex_1()
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .id(("layer-track", k as usize))
            .child(
                canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                div()
                    .w_full()
                    .rounded_full()
                    .h(dp(4.))
                    .bg(rgb(p.line))
                    .child(
                        div()
                            .rounded_full()
                            .h_full()
                            .w(relative(size))
                            .bg(rgb(p.accent)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(size))
                    .ml(-dp(5.))
                    .size(dp(10.))
                    .rounded_full()
                    .bg(rgb(p.text)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let b = bounds.get();
                    if e.click_count > 1 {
                        s.set_layer(k, default, true, cx)
                    } else {
                        s.effect_drag = Some((k, b));
                        s.set_layer(k, k.at(b, e.position.x), false, cx)
                    }
                }),
            );
        let step = |id: &'static str, glyph, amount: i16| {
            button((id, k as usize))
                .size(dp(23.))
                .child(icon(glyph, 14., p.soft))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, _, cx| {
                        s.set_layer(k, (i16::from(v) + amount).clamp(0, 100) as u8, true, cx)
                    }),
                )
        };
        row()
            .h(dp(36.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .child(
                row()
                    .w(if compact {
                        dp(137.)
                    } else {
                        dp(168.).max(text_dp(151.))
                    })
                    .child(
                        self.setting_label(k.label(), v != default, cx, move |s, _, cx| {
                            s.set_layer(k, default, true, cx)
                        }),
                    ),
            )
            .when(!compact, |d| d.child(step("layer-minus", "minus", -5)))
            .child(track)
            .when(!compact, |d| d.child(step("layer-plus", "plus", 5)))
            .child(
                small(format!("{v}%"))
                    .text_color(rgb(p.text))
                    .w(dp(43.))
                    .text_right(),
            )
    }
    pub(super) fn effects_panel(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let p = palette();
        let mode = self.settings.effects.mode;
        let values = self.settings.effects.values();
        let q = self.query.to_lowercase();
        let general = matches(&q, &[GENERAL]) || q == "transparency and blur";
        let compact = content_bounds(w).size.width < dp(465.);
        let groups = ChoiceLayout::new(w);
        let mut body = col()
            .id("material-options")
            .track_scroll(&self.scrolls.settings)
            .p_2()
            .overflow_y_scroll()
            .max_h(px(f32::from(content_bounds(w).size.height) - units(130.)));
        let choices = [
            (Mode::Off, "Off"),
            (Mode::Subtle, "Subtle"),
            (Mode::Glass, "Glass"),
            (Mode::Custom, "Custom"),
        ]
        .map(|(m, name)| {
            segment(("material-mode", m as usize), name)
                .when(mode == m, |d| d.bg(self.tint()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, _, cx| {
                        s.settings.effects.mode = m;
                        s.commit_effects(true, cx)
                    }),
                )
        });
        body = body.child(groups.line(
            Some("layers"),
            self.setting_label(
                "Appearance",
                self.settings.effects != Default::default(),
                cx,
                |s, _, cx| {
                    s.settings.effects = Default::default();
                    s.commit_effects(true, cx)
                },
            ),
            choices,
        ));
        let line = || div().h(px(1.)).my_1().flex_shrink_0().bg(rgb(p.line));
        let section = |name: &'static str| {
            row()
                .h(dp(26.))
                .px_2()
                .flex_shrink_0()
                .child(small(name).font_weight(FontWeight::SEMIBOLD))
        };
        let mut added = false;
        for layer in Layer::ALL {
            if layer == Layer::Dim
                || !(general
                    || matches(
                        &q,
                        &[
                            OPACITY,
                            GENERAL,
                            &layer.label().to_lowercase(),
                            if layer == Layer::Places {
                                "sidebar"
                            } else {
                                ""
                            },
                        ],
                    ))
            {
                continue;
            }
            if !added {
                body = body.child(line()).child(section("Background opacity"));
                added = true
            }
            body = body.child(self.layer_slider(layer, compact, cx));
        }
        if general || matches(&q, &[DESKTOP, GENERAL, "background"]) {
            body = body
                .child(line())
                .child(groups.line(
                    Some("monitor"),
                    self.setting_label("Desktop blur", values.desktop_blur, cx, |s, _, cx| {
                        s.settings.effects.change().desktop_blur = false;
                        s.commit_effects(true, cx)
                    }),
                    [(false, "Off"), (true, "Request blur")].map(|(v, label)| {
                        segment(("desktop-blur", v as usize), label)
                            .when(values.desktop_blur == v, |d| d.bg(self.tint()))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, _, cx| {
                                    s.settings.effects.change().desktop_blur = v;
                                    s.commit_effects(true, cx)
                                }),
                            )
                    }),
                ))
                .child(
                    div()
                        .pl(dp(32.))
                        .pr_2()
                        .flex_shrink_0()
                        .text_size(text_dp(11.))
                        .text_color(rgb(p.soft))
                        .child("Your compositor controls blur behind transparent windows."),
                );
            added = true;
        }
        if general || matches(&q, &[MENUS, GENERAL]) {
            body = body
                .child(line())
                .child(
                    groups.line(
                        Some("eye"),
                        self.setting_label("Menu blur", values.menu_blur > 0, cx, |s, _, cx| {
                            s.settings.effects.change().menu_blur = 0;
                            s.commit_effects(true, cx)
                        }),
                        ["Off", "Soft", "Medium", "Strong"]
                            .into_iter()
                            .enumerate()
                            .map(|(i, name)| {
                                segment(("menu-blur", i), name)
                                    .when(values.menu_blur == i as u8, |d| d.bg(self.tint()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |s, _, _, cx| {
                                            s.settings.effects.change().menu_blur = i as u8;
                                            s.commit_effects(true, cx)
                                        }),
                                    )
                            }),
                    ),
                )
                .child(self.layer_slider(Layer::Dim, compact, cx));
            added = true;
        }
        if !added {
            body = body.child(small("No matching settings").p_2())
        }
        self.viewport(Surface::Settings, Some(&self.scrolls.settings), body, cx)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn effects_search_accepts_phrases() {
        for q in [
            "menu blur",
            "background opacity",
            "transparency and blur",
            "terminal opacity",
            "sidebar transparency",
        ] {
            assert!(matches_setting(q));
        }
        assert!(!matches_setting("theme"));
    }
    #[::core::prelude::v1::test]
    fn profiles_round_trip_and_clamp() {
        let mut s = Effects::default();
        assert_eq!(s.window(), WindowBackgroundAppearance::Opaque);
        s.mode = Mode::Glass;
        let mut custom = s.values();
        assert_eq!(s.window(), WindowBackgroundAppearance::Blurred);
        custom.files = 43;
        s.change().files = 43;
        assert_eq!(s.values(), custom);
        s.mode = Mode::Off;
        let mut retained: Effects =
            serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(retained.window(), WindowBackgroundAppearance::Opaque);
        retained.mode = Mode::Custom;
        assert_eq!(retained.values().files, 43);
        retained.custom.menus = 0;
        retained.custom.terminal = 211;
        retained.custom.dim = 255;
        assert_eq!(
            (
                retained.values().menus,
                retained.values().terminal,
                retained.values().dim
            ),
            (45, 100, 80)
        );
    }
}
