use super::*;
use std::cell::Cell;

#[derive(Clone, Copy)]
pub(super) struct PaletteColors {
    pub name: &'static str,
    pub bg: u32,
    pub side: u32,
    pub row_line: u32,
    pub meter: u32,
    pub bar: u32,
    pub hover: u32,
    pub line: u32,
    pub soft: u32,
    pub text: u32,
    pub accent: u32,
    pub light: bool,
}

impl PaletteColors {
    /// Preserve black gutters on OLED while making chart extents legible
    /// even before enough samples have arrived to draw the first line.
    pub(super) fn plot(self) -> u32 {
        if self.bar == 0 { 0x111113 } else { self.bar }
    }
}
const fn scheme(
    name: &'static str,
    [bg, side, bar, hover, line, soft, text, accent]: [u32; 8],
) -> PaletteColors {
    PaletteColors {
        name,
        bg,
        side,
        row_line: if bg == 0x151718 { 0x1e2021 } else { side },
        meter: if bg == 0x151718 { 0x414648 } else { line },
        bar,
        hover,
        line,
        soft,
        text,
        accent,
        light: bg > 0x808080,
    }
}

#[rustfmt::skip]
const THEMES: &[PaletteColors] = &[
    //                       Canvas    Sidebar   Toolbar   Hover     Border    Muted     Text      Selection
    scheme("Graphite",      [0x151718, 0x1d2021, 0x222526, 0x292d2e, 0x343738, 0x989da0, 0xe0e2e3, 0x007aa3]),
    scheme("OLED Black",    [0x000000, 0x000000, 0x000000, 0x171719, 0x303034, 0xa1a1aa, 0xf4f4f5, 0x205ecb]),
    scheme("Midnight",      [0x0a1020, 0x10182b, 0x151f35, 0x1b2b46, 0x2f405b, 0x99accb, 0xe4edff, 0x285fb3]),
    scheme("Nord",          [0x2e3440, 0x292f39, 0x353d4b, 0x3b4555, 0x4c566a, 0xb2bfd1, 0xeceff4, 0x386681]),
    scheme("Gruvbox Dark",  [0x282828, 0x1d2021, 0x32302f, 0x3c3836, 0x504945, 0xbdae93, 0xebdbb2, 0x885023]),
    scheme("Mocha",         [0x1e1e2e, 0x181825, 0x242437, 0x313244, 0x45475a, 0xa6adc8, 0xcdd6f4, 0x6646a3]),
    scheme("Dracula",       [0x282a36, 0x21222c, 0x303240, 0x393b4e, 0x4b506a, 0xb0b6d9, 0xf8f8f2, 0x7748ae]),
    scheme("Tokyo Night",   [0x1a1b26, 0x16161e, 0x202334, 0x292e42, 0x3b4261, 0x9caad4, 0xc0caf5, 0x3655a4]),
    scheme("Solarized Dark",[0x002b36, 0x00232c, 0x073642, 0x0d414d, 0x23535e, 0x93a9aa, 0xe4ebdf, 0x006d75]),
    scheme("Pine",          [0x10201e, 0x0c1918, 0x162b28, 0x1e3834, 0x32534d, 0x9ebbb1, 0xdcefe6, 0x116c55]),
    scheme("Aubergine",     [0x211621, 0x1b111b, 0x2d1d2d, 0x3c273b, 0x53364f, 0xc1a1bc, 0xf8e5ee, 0x963965]),
    scheme("Espresso",      [0x211b18, 0x1b1614, 0x2c2420, 0x372e27, 0x514238, 0xb9a799, 0xf1e6d9, 0x95532b]),
    scheme("Carbon",        [0x141414, 0x1b1b1b, 0x222222, 0x2b2b2b, 0x393939, 0xa4a4a4, 0xf0f0f0, 0x575757]),
    scheme("High Contrast", [0x000000, 0x070707, 0x101010, 0x313131, 0x888888, 0xdddddd, 0xffffff, 0x0048c4]),
    scheme("Porcelain",     [0xffffff, 0xf4f5f7, 0xf9fafb, 0xe6ebf3, 0xcdd3dc, 0x505e71, 0x172132, 0x155eb5]),
    scheme("Paper",         [0xfbf8f1, 0xf0eae0, 0xf6f1e7, 0xeae2d4, 0xd1c6b6, 0x66594a, 0x30271f, 0x89522b]),
    scheme("Solarized Light",[0xfdf6e3,0xeee8d5, 0xf6efd9, 0xe6dfc9, 0xc7c1aa, 0x516567, 0x073642, 0x006d75]),
    scheme("Latte",         [0xeff1f5, 0xe6e9ef, 0xeceff4, 0xdce0e8, 0xbcc0cc, 0x52566b, 0x35384d, 0x6634b5]),
    scheme("Glacier",       [0xf6fbff, 0xe7f0f7, 0xeef6fc, 0xd9e9f5, 0xb9cdda, 0x435e72, 0x122e45, 0x10678c]),
    scheme("Sage",          [0xf5f9f5, 0xe6eee8, 0xedf4ee, 0xd8e6dc, 0xb8cbbb, 0x475e4f, 0x173326, 0x226749]),
];

// The first slot follows the theme. Preserve existing override indices.
const ACCENTS: [u32; 12] = [
    0, 0x147665, 0x6055a1, 0x9d5534, 0x007aa3, 0x245bc2, 0x8131aa, 0xa12d6d, 0xb03343, 0x856100,
    0x447329, 0x505965,
];
thread_local! {
    static TEXT_SCALE: Cell<f32> = const { Cell::new(1.) };
    static SCALE: Cell<f32> = const { Cell::new(1.) };
    static CURRENT: Cell<PaletteColors> = const { Cell::new(THEMES[0]) };
}

pub(super) fn palette() -> PaletteColors {
    CURRENT.get()
}

pub(crate) fn set_text_scale(size: f32) {
    TEXT_SCALE.set(size / typefaces::UI_SIZE);
}

pub(crate) fn text_dp(size: f32) -> Pixels {
    dp(size * TEXT_SCALE.get())
}

pub(crate) fn apply(settings: &crate::files::Settings, cx: &mut App) {
    settings.fonts.smoothing.apply(cx);
    let mut p = THEMES
        .iter()
        .find(|p| p.name == settings.ui_theme)
        .copied()
        .unwrap_or(THEMES[0]);
    if let Some(&color) = ACCENTS.get(settings.accent).filter(|&&c| c != 0) {
        p.accent = color;
    }
    CURRENT.set(p);
    effects::update(settings.effects);
    set_text_scale(settings.fonts.interface_size);
    SCALE.set(settings.ui_scale as f32 / 100.);
    let mode = if p.light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    if Theme::global(cx).mode != mode {
        Theme::change(mode, None, cx);
    }
    Theme::update(cx, |theme| {
        theme.font_size = text_dp(16.);
        theme.font_family = settings.fonts.ui();
        // Let the editor surface show through, including when syntax and UI
        // have opposite modes. Keep a subtle current-line cue on both.
        let editor = &mut Arc::make_mut(&mut theme.highlight_theme).style;
        editor.editor_gutter_background = Some(transparent_black().into());
        editor.editor_active_line = Some(rgba(0x80808026).into());
        let c = &mut theme.colors;
        c.background = effects::root_color(p.bg);
        c.foreground = rgb(p.text).into();
        c.muted_foreground = rgb(p.soft).into();
        c.border = rgb(p.line).into();
        c.popover = rgb(p.bar).into();
        c.popover_foreground = c.foreground;
        c.primary = rgb(p.accent).into();
        c.ring = c.primary;
        c.selection = rgba((p.accent << 8) | 0x55).into();
    });
}

impl Browser {
    pub(super) fn accent_button(
        &self,
        id: &'static str,
        i: usize,
        size: f32,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let p = palette();
        let mut color = ACCENTS[i];
        if i == 0 {
            color = THEMES.iter().find(|t| t.name == p.name).unwrap().accent;
        }
        button((id, i))
            .size(dp(size))
            .rounded_full()
            .bg(rgb(color))
            .hover(move |d| d.bg(rgb(color)).border_2().border_color(rgb(p.text)))
            .when(i == 0, |d| {
                d.mr_1()
                    .border_2()
                    .border_color(rgb(p.soft))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Follow theme").build(w, cx)
                    })
            })
            .when(self.settings.accent == i, |d| {
                d.child(icon("check", 14., 0xffffff))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, _, cx| {
                    s.settings.accent = i;
                    apply(&s.settings, cx);
                    s.persist(cx)
                }),
            )
    }
    pub(super) fn appearance(
        &self,
        body: &mut SettingRows,
        query: &str,
        w: &Window,
        cx: &Context<Self>,
    ) {
        let p = palette();
        let compact = content_bounds(w).size.width < dp(460.);
        let all = "interface ui theme appearance colors colours".contains(query);
        let matches: Vec<_> = THEMES
            .iter()
            .enumerate()
            .filter(|(_, t)| all || t.name.to_lowercase().contains(query))
            .collect();
        if !matches.is_empty() {
            let expanded = self.theme_gallery || !query.is_empty();
            body.add(
                row()
                    .id("ui-theme")
                    .h(dp(40.))
                    .flex_shrink_0()
                    .gap_2()
                    .px_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(p.hover)))
                    .child(icon("panels-top-left", 16., p.soft))
                    .child(self.setting_label(
                        "Interface theme",
                        self.settings.ui_theme != setting_defaults().ui_theme,
                        cx,
                        |s, _, cx| {
                            s.settings.ui_theme = setting_defaults().ui_theme.clone();
                            apply(&s.settings, cx);
                            s.persist(cx);
                        },
                    ))
                    .child(p.name)
                    .child(icon(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        15.,
                        p.soft,
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| {
                            s.theme_gallery = !s.theme_gallery;
                            cx.notify()
                        }),
                    ),
            );
            if expanded {
                for pair in matches.chunks(if compact { 1 } else { 2 }) {
                    let mut line = row().gap_1().h(dp(34.)).flex_shrink_0();
                    for &(i, t) in pair {
                        let active = p.name == t.name;
                        let sample = row()
                            .w(dp(42.))
                            .h(dp(21.))
                            .rounded(dp(4.))
                            .border_1()
                            .border_color(rgb(t.line))
                            .overflow_hidden()
                            .bg(rgb(t.bg))
                            .child(
                                div()
                                    .w(dp(11.))
                                    .h_full()
                                    .bg(rgb(t.side))
                                    .border_r_1()
                                    .border_color(rgb(t.line)),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .gap(dp(3.))
                                    .px_1()
                                    .child(div().h(px(2.)).w(dp(14.)).bg(rgb(t.text)))
                                    .child(div().h(dp(4.)).bg(rgb(t.accent))),
                            );
                        line = line.child(
                            row()
                                .id(("theme-choice", i))
                                .h_full()
                                .flex_1()
                                .px_2()
                                .gap_2()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(p.hover)))
                                .when(active, |d| d.bg(self.tint()))
                                .child(sample)
                                .child(div().flex_1().truncate().child(t.name))
                                .when(active, |d| d.child(icon("check", 14., p.text)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, _, _, cx| {
                                        s.settings.ui_theme = t.name.into();
                                        apply(&s.settings, cx);
                                        s.persist(cx)
                                    }),
                                ),
                        );
                    }
                    body.add(line);
                }
            }
        }
        if "ui scale zoom size density scaling interface size".contains(query) {
            body.add(self.scale_slider(compact, cx));
        }
        if "accent color colour".contains(query) {
            let mut colors = row()
                .h(dp(40.))
                .flex_shrink_0()
                .gap_1()
                .px_2()
                .when(!compact, |d| d.child(icon("settings", 16., p.soft)))
                .child(self.setting_label(
                    "Accent",
                    self.settings.accent != setting_defaults().accent,
                    cx,
                    |s, _, cx| {
                        s.settings.accent = setting_defaults().accent;
                        apply(&s.settings, cx);
                        s.persist(cx);
                    },
                ));
            for i in 0..ACCENTS.len() {
                colors = colors.child(self.accent_button(
                    "accent",
                    i,
                    if compact { 15. } else { 20. },
                    cx,
                ));
            }
            body.add(colors);
        }
        if super::effects::matches_setting(query) {
            body.add(self.effects_row(cx));
        }
    }
}

// Design units are independent of the output. GPUI applies the current window's
// device scale at rasterization. Measured bounds and pointer events stay in px.
pub(crate) fn units(value: f32) -> f32 {
    value * SCALE.get()
}
pub(super) fn dp(value: f32) -> Pixels {
    px(units(value))
}

fn percent(bounds: Bounds<Pixels>, x: Pixels) -> u16 {
    let fraction = f32::from(x - bounds.left()) / f32::from(bounds.size.width).max(1.);
    75 + (fraction.clamp(0., 1.) * 100.).round() as u16
}

impl Browser {
    fn set_ui_scale(&mut self, value: u16, cx: &mut Context<Self>) {
        let value = value.clamp(75, 175);
        if value == self.settings.ui_scale {
            return;
        }
        self.settings.ui_scale = value;
        SCALE.set(value as f32 / 100.);
        Theme::update(cx, |theme| theme.font_size = text_dp(16.));
        cx.notify();
    }
    pub(crate) fn finish_scale(&mut self, cx: &mut Context<Self>) {
        let layer = self.effect_drag.take();
        if self.scale_drag.take().is_some() || layer.is_some() {
            self.persist(cx)
        }
    }
    pub(super) fn scale_motion(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.effect_motion(e, cx);
        if let Some(track) = self.scale_drag {
            if e.pressed_button == Some(MouseButton::Left) {
                self.set_ui_scale(percent(track, e.position.x), cx);
            } else {
                self.finish_scale(cx)
            }
        }
    }
    fn scale_slider(&self, compact: bool, cx: &Context<Self>) -> Div {
        let value = self.settings.ui_scale;
        let p = palette();
        let fraction = (value - 75) as f32 / 100.;
        let bounds = std::rc::Rc::new(Cell::new(Bounds::default()));
        let measure = bounds.clone();
        let track = row()
            .id("ui-scale-track")
            .when(self.scale_drag.is_none(), |d| d.flex_1())
            .when_some(self.scale_drag, |d, b| d.w(b.size.width).flex_shrink_0())
            .h_full()
            .relative()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                canvas(move |area, _, _| measure.set(area), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(
                div()
                    .w_full()
                    .h(dp(4.))
                    .rounded_full()
                    .bg(rgb(p.line))
                    .child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .rounded_full()
                            .bg(rgb(p.accent)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(0.25))
                    .h(dp(9.))
                    .w(px(1.))
                    .bg(rgb(p.soft)),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(fraction))
                    .ml(-dp(6.))
                    .size(dp(12.))
                    .bg(rgb(p.text))
                    .rounded_full()
                    .shadow_sm(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    // Hold the initial track for the gesture, even if the dialog reflows.
                    let area = bounds.get();
                    if e.click_count > 1 {
                        s.set_ui_scale(100, cx);
                        s.persist(cx)
                    } else {
                        s.scale_drag = Some(area);
                        s.set_ui_scale(percent(area, e.position.x), cx);
                    }
                }),
            );
        let step = |id, glyph, delta: i16| {
            button(id).child(icon(glyph, 14., p.text)).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, _, cx| {
                    s.set_ui_scale((s.settings.ui_scale as i16 + delta) as u16, cx);
                    s.persist(cx)
                }),
            )
        };
        row()
            .h(dp(40.))
            .px_2()
            .gap_2()
            .flex_shrink_0()
            .child(
                row()
                    .gap_1()
                    .when(self.scale_drag.is_none(), |d| {
                        d.w(
                            dp(if compact { 106. } else { 130. }).max(text_dp(if compact {
                                98.
                            } else {
                                119.
                            })),
                        )
                    })
                    .when(self.scale_drag.is_some(), |d| d.flex_1())
                    .when(!compact, |d| d.child(icon("monitor", 16., p.soft)))
                    .child(self.setting_label(
                        "UI scale",
                        self.settings.ui_scale != setting_defaults().ui_scale,
                        cx,
                        |s, _, cx| {
                            s.set_ui_scale(100, cx);
                            s.persist(cx);
                        },
                    ))
                    .child(step("scale-down", "minus", -5)),
            )
            .child(track)
            .child(
                row()
                    .justify_between()
                    .when(self.scale_drag.is_none(), |d| {
                        d.w(dp(if compact { 106. } else { 130. }))
                    })
                    .when(self.scale_drag.is_some(), |d| d.flex_1())
                    .child(step("scale-up", "plus", 5))
                    .child(
                        button("scale-reset")
                            .w(dp(52.))
                            .child(format!("{value}%"))
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Reset to 100%").build(w, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, _, cx| {
                                    s.set_ui_scale(100, cx);
                                    s.persist(cx)
                                }),
                            ),
                    ),
            )
    }
}

#[::core::prelude::v1::test]
fn fractional_slider_hits_and_endpoints() {
    let bounds = Bounds::new(point(px(21.25), px(0.)), size(px(312.5), px(24.)));
    for i in 0..=100 {
        assert_eq!(percent(bounds, px(21.25 + i as f32 * 3.125)), 75 + i);
    }
    assert_eq!(percent(bounds, px(-10.)), 75);
    assert_eq!(percent(bounds, px(900.)), 175);
}
