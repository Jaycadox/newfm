use super::*;
use std::cell::Cell;

#[derive(Clone, Copy)]
pub(super) struct PaletteColors {
    pub name: &'static str,
    pub bg: u32,
    pub side: u32,
    pub bar: u32,
    pub hover: u32,
    pub line: u32,
    pub soft: u32,
    pub text: u32,
    pub accent: u32,
    pub light: bool,
}

const fn scheme(
    name: &'static str,
    [bg, side, bar, hover, line, soft, text, accent]: [u32; 8],
) -> PaletteColors {
    PaletteColors {
        name,
        bg,
        side,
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
    static CURRENT: Cell<PaletteColors> = const { Cell::new(THEMES[0]) };
}

pub(super) fn palette() -> PaletteColors {
    CURRENT.get()
}

pub(crate) fn apply(settings: &crate::files::Settings, cx: &mut App) {
    let mut p = THEMES
        .iter()
        .find(|p| p.name == settings.ui_theme)
        .copied()
        .unwrap_or(THEMES[0]);
    if let Some(&color) = ACCENTS.get(settings.accent).filter(|&&c| c != 0) {
        p.accent = color;
    }
    CURRENT.set(p);
    let mode = if p.light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    if Theme::global(cx).mode != mode {
        Theme::change(mode, None, cx);
    }
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = rgb(p.bg).into();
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
    pub(super) fn appearance(
        &self,
        mut body: Stateful<Div>,
        query: &str,
        cx: &Context<Self>,
    ) -> (Stateful<Div>, bool) {
        let p = palette();
        let all = "interface ui theme appearance colors colours".contains(query);
        let matches: Vec<_> = THEMES
            .iter()
            .enumerate()
            .filter(|(_, t)| all || t.name.to_lowercase().contains(query))
            .collect();
        let mut found = !matches.is_empty();
        if found {
            let expanded = self.theme_gallery || !query.is_empty();
            body = body.child(
                row()
                    .id("ui-theme")
                    .h(px(40.))
                    .flex_shrink_0()
                    .gap_2()
                    .px_2()
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(p.hover)))
                    .child(icon("panels-top-left", 16., p.soft))
                    .child(div().flex_1().child("Interface theme"))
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
                for pair in matches.chunks(2) {
                    let mut line = row().gap_1().h(px(34.)).flex_shrink_0();
                    for &(i, t) in pair {
                        let active = p.name == t.name;
                        let sample = row()
                            .w(px(42.))
                            .h(px(21.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(rgb(t.line))
                            .overflow_hidden()
                            .bg(rgb(t.bg))
                            .child(
                                div()
                                    .w(px(11.))
                                    .h_full()
                                    .bg(rgb(t.side))
                                    .border_r_1()
                                    .border_color(rgb(t.line)),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .gap(px(3.))
                                    .px_1()
                                    .child(div().h(px(2.)).w(px(14.)).bg(rgb(t.text)))
                                    .child(div().h(px(4.)).bg(rgb(t.accent))),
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
                    body = body.child(line);
                }
            }
        }
        if "accent color colour".contains(query) {
            found = true;
            let mut colors = row()
                .h(px(40.))
                .flex_shrink_0()
                .gap_1()
                .px_2()
                .child(icon("settings", 16., p.soft))
                .child(div().flex_1().truncate().child("Accent"));
            for (i, mut color) in ACCENTS.into_iter().enumerate() {
                if i == 0 {
                    color = THEMES.iter().find(|t| t.name == p.name).unwrap().accent;
                }
                colors = colors.child(
                    button(("accent", i))
                        .size(px(20.))
                        .rounded_full()
                        .bg(rgb(color))
                        .when(i == 0, |d| {
                            d.mr_1()
                                .border_2()
                                .border_color(rgb(p.soft))
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new("Follow theme")
                                        .build(w, cx)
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
                        ),
                );
            }
            body = body.child(colors);
        }
        (body, found)
    }
}
