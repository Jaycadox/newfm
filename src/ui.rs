use super::*;
use Cmd::*;
const BG: u32 = 0x17191d;
const SIDE: u32 = 0x1d2025;
const BAR: u32 = 0x22252b;
const LINE: u32 = 0x31353d;
const SOFT: u32 = 0x9ba3af;
const TEXT: u32 = 0xe2e6ed;
const HOVER: u32 = 0x2c3139;
const GOLD: u32 = 0xffca68;
const ACCENTS: [u32; 4] = [0x54caff, 0x59dfba, 0xb09aff, 0xffad74];
fn row() -> Div {
    div().flex().items_center().min_w_0()
}
fn col() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
fn icon(name: &'static str, n: f32, c: u32) -> Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(n))
        .flex_shrink_0()
        .text_color(rgb(c))
}
fn small(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(SOFT))
        .truncate()
        .child(text.into())
}
fn button() -> Div {
    row()
        .justify_center()
        .size(px(29.))
        .rounded(px(6.))
        .cursor_pointer()
        .flex_shrink_0()
        .hover(|s| s.bg(rgb(HOVER)))
}
fn folder(n: f32) -> Div {
    div()
        .relative()
        .w(px(n))
        .h(px(n * 0.78))
        .flex_shrink_0()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(n * 0.45))
                .h(px(n * 0.32))
                .rounded(px(n * 0.09))
                .bg(rgb(0xd2963a)),
        )
        .child(
            div()
                .absolute()
                .top(px(n * 0.13))
                .size_full()
                .h(px(n * 0.65))
                .rounded(px(n * 0.09))
                .bg(rgb(0xe3a849)),
        )
        .child(
            div()
                .absolute()
                .top(px(n * 0.2))
                .left(px(n * 0.055))
                .w(px(n * 0.89))
                .h(px(n * 0.22))
                .rounded(px(n * 0.045))
                .bg(rgb(0xffedc4)),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .w_full()
                .h(px(n * 0.52))
                .rounded(px(n * 0.075))
                .bg(rgb(GOLD)),
        )
}
fn file_icon(e: &Entry, n: f32) -> AnyElement {
    if e.dir && !e.link {
        return folder(n).into_any_element();
    }
    let (name, color) = if e.link {
        ("file-symlink", 0x6acbdf)
    } else {
        match e.ext.as_str() {
            "png" | "jpg" | "jpeg" | "svg" | "webp" | "avif" | "gif" => ("file-image", 0x73b9ff),
            "mp4" | "mov" | "mkv" | "webm" => ("file-play", 0xc194f8),
            "mp3" | "ogg" | "wav" | "flac" => ("file-music", 0xfb93b0),
            "pdf" => ("file-text", 0xff826e),
            "zip" | "7z" | "rar" | "gz" | "tar" | "xz" => ("file-archive", 0xe6aa74),
            "rs" | "js" | "py" | "sh" | "json" | "toml" | "html" | "tsx" => ("file-code", 0x66d6af),
            _ => ("file-text", 0xb1bdce),
        }
    };
    icon(name, n, color).into_any_element()
}
impl Browser {
    fn accent(&self) -> u32 {
        ACCENTS[self.settings.accent % 4]
    }
    fn tint(&self) -> Rgba {
        rgba((self.accent() << 8) | 0x29)
    }
    fn side_width(&self, w: &Window) -> f32 {
        if self.settings.no_sidebar
            || w.viewport_size().width < px(if self.panes.len() == 2 { 880. } else { 670. })
        {
            0.
        } else {
            206.
        }
    }
    fn pane_width(&self, w: &Window) -> f32 {
        (f32::from(w.viewport_size().width) - self.side_width(w)) / self.panes.len() as f32
    }
    pub fn columns(&self, w: &Window, i: usize) -> usize {
        if !self.panes[i].tab().grid {
            return 1;
        }
        ((self.pane_width(w) / if self.settings.large { 210. } else { 154. }) as usize).max(1)
    }
    fn tool(&self, a: Cmd, i: usize, cx: &Context<Self>) -> Div {
        let t = self.panes[i].tab();
        let on = match a {
            List => !t.grid,
            Grid => t.grid,
            Split => self.panes.len() > 1,
            Pin => self.settings.bookmarks.contains(&t.path),
            Filter => !t.filter.is_empty(),
            _ => false,
        };
        let off = match a {
            Back => t.back.is_empty(),
            Forward => t.forward.is_empty(),
            Up => t.path.parent().is_none(),
            _ => false,
        };
        button()
            .when(on, |d| d.bg(self.tint()))
            .when(off, |d| d.opacity(0.35))
            .child(icon(
                a.icon(),
                16.,
                if on { self.accent() } else { 0xc2c9d3 },
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.active = i;
                    s.run(a, w, cx)
                }),
            )
    }
    fn sidebar(&self, w: &Window, cx: &Context<Self>) -> Div {
        let mut side = col()
            .w(px(self.side_width(w)))
            .h_full()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(LINE))
            .flex_shrink_0()
            .child(
                row()
                    .h(px(44.))
                    .px(px(15.))
                    .gap_2()
                    .child(icon("layers", 20., self.accent()))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child("NewFM"),
                    )
                    .child(div().flex_1())
                    .child(self.tool(Sidebar, self.active, cx)),
            )
            .child(
                row()
                    .mx(px(11.))
                    .px_2()
                    .gap_2()
                    .h(px(32.))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(BG))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .child(icon("command", 14., SOFT))
                    .child(small("Commands"))
                    .child(div().flex_1())
                    .child(small("Ctrl P"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.run(Palette, w, cx)),
                    ),
            );
        let mut places = col()
            .id("places")
            .overflow_y_scroll()
            .flex_1()
            .px_2()
            .pt_3();
        let list = self.places.clone();
        for (section, items) in [
            ("Places", list),
            (
                "Bookmarks",
                self.settings
                    .bookmarks
                    .iter()
                    .map(|p| (label(p), "bookmark", p.clone()))
                    .collect(),
            ),
            (
                "Storage",
                vec![("File system".into(), "hard-drive", "/".into())],
            ),
        ] {
            places = places.child(
                row()
                    .mt_2()
                    .mb_1()
                    .px_2()
                    .h(px(25.))
                    .child(small(section).font_weight(FontWeight::SEMIBOLD))
                    .child(div().flex_1())
                    .when(section == "Bookmarks", |r| {
                        r.child(self.tool(Pin, self.active, cx))
                    }),
            );
            for (name, glyph, path) in items {
                let current = path == self.tab().path;
                places = places.child(
                    row()
                        .h(px(33.))
                        .rounded_md()
                        .px_2()
                        .gap_3()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)))
                        .when(current, |r| {
                            r.bg(self.tint()).text_color(rgb(self.accent()))
                        })
                        .child(icon(
                            glyph,
                            16.,
                            if current { self.accent() } else { 0xabb4c0 },
                        ))
                        .child(div().truncate().child(name))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |s, _, _, cx| s.go(path.clone(), true, cx)),
                        ),
                );
            }
        }
        side = side.child(places);
        side.child(
            row()
                .h(px(42.))
                .px_4()
                .gap_3()
                .border_t_1()
                .border_color(rgb(LINE))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(HOVER)))
                .child(icon("settings", 16., SOFT))
                .child("Settings")
                .child(div().flex_1())
                .child(small("Ctrl ,"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, w, cx| s.run(Settings, w, cx)),
                ),
        )
    }
    fn tabs(&self, i: usize, w: &Window, cx: &Context<Self>) -> Div {
        let pane = &self.panes[i];
        let active = i == self.active;
        let mut strip = row()
            .h(px(41.))
            .bg(rgb(BAR))
            .px_1()
            .gap_1()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(LINE));
        if i == 0 && self.side_width(w) == 0. {
            strip = strip.child(self.tool(Sidebar, i, cx))
        }
        let max = (((self.pane_width(w) - 126.) / 130.) as usize).max(1);
        let start = (pane.current + 1).saturating_sub(max);
        if start > 0 {
            strip = strip.child(
                button()
                    .child(icon("chevron-left", 14., SOFT))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.active = i;
                            s.panes[i].current = start - 1;
                            s.load(i, true, cx)
                        }),
                    ),
            )
        }
        for (j, t) in pane.tabs.iter().enumerate().skip(start).take(max) {
            let on = j == pane.current;
            strip = strip.child(
                row()
                    .min_w_0()
                    .max_w(px(186.))
                    .flex_1()
                    .h(px(32.))
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .cursor_pointer()
                    .rounded_md()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .when(on, |r| {
                        r.bg(rgb(BG)).border_1().border_color(rgb(if active {
                            0x414852
                        } else {
                            LINE
                        }))
                    })
                    .child(folder(16.))
                    .child(div().flex_1().truncate().child(label(&t.path)))
                    .child(
                        button()
                            .size(px(22.))
                            .child(icon("x", 13., SOFT))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.active = i;
                                    s.panes[i].current = j;
                                    s.run(Close, w, cx)
                                }),
                            ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.active = i;
                            s.panes[i].current = j;
                            s.load(i, true, cx)
                        }),
                    ),
            );
        }
        strip = strip.child(self.tool(NewTab, i, cx)).child(div().flex_1());
        if i == self.panes.len() - 1 {
            strip = strip
                .child(self.tool(Palette, i, cx))
                .child(self.tool(Split, i, cx))
                .child(self.tool(Settings, i, cx))
        }
        strip
    }
    fn toolbar(&self, i: usize, w: &Window, cx: &Context<Self>) -> Div {
        let t = self.panes[i].tab();
        let wide = self.pane_width(w) > 460.;
        let mut crumbs = row()
            .flex_1()
            .overflow_hidden()
            .gap_1()
            .h_full()
            .cursor_pointer();
        let paths: Vec<_> = t
            .path
            .ancestors()
            .take(((self.pane_width(w) - 240.) / 115.).clamp(1., 6.) as usize)
            .collect();
        for (j, p) in paths.into_iter().enumerate().rev() {
            let path = p.to_owned();
            crumbs = crumbs.child(
                div()
                    .min_w_0()
                    .truncate()
                    .rounded_sm()
                    .px_1()
                    .py_1()
                    .text_color(rgb(if j == 0 { TEXT } else { SOFT }))
                    .hover(|s| s.bg(rgb(HOVER)))
                    .child(label(p))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.active = i;
                            if j == 0 {
                                s.run(Location, w, cx)
                            } else {
                                s.go(path.clone(), true, cx)
                            }
                        }),
                    ),
            );
            if j > 0 {
                crumbs = crumbs.child(icon("chevron-right", 13., 0x626b79))
            }
        }
        row()
            .h(px(42.))
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(self.tool(Back, i, cx))
            .when(wide, |d| d.child(self.tool(Forward, i, cx)))
            .child(self.tool(Up, i, cx))
            .child(div().w(px(1.)).h(px(16.)).bg(rgb(LINE)))
            .child(crumbs.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    s.active = i;
                    s.run(Location, w, cx)
                }),
            ))
            .when(wide, |d| {
                d.child(self.tool(Pin, i, cx))
                    .child(self.tool(Folder, i, cx))
            })
            .child(self.tool(Filter, i, cx))
            .child(self.tool(List, i, cx))
            .child(self.tool(Grid, i, cx))
    }
    fn header(&self, w: &Window, cx: &Context<Self>) -> Div {
        let width = self.pane_width(w);
        let mut header = row()
            .h(px(32.))
            .px(px(17.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(LINE));
        for (sort, title, n, min) in [
            (Sort::Name, "Name", 0., 0.),
            (Sort::Kind, "Type", 95., 560.),
            (Sort::Modified, "Modified", 162., 455.),
            (Sort::Size, "Size", 81., 320.),
        ] {
            if width < min {
                continue;
            }
            let on = self.settings.sort == sort;
            header = header.child(
                row()
                    .when(n == 0., |d| d.flex_1())
                    .when(n > 0., |d| d.w(px(n)))
                    .when(sort == Sort::Size, |d| d.justify_end())
                    .gap_1()
                    .cursor_pointer()
                    .child(small(title).when(on, |d| d.text_color(rgb(TEXT))))
                    .when(on, |d| {
                        d.child(icon(
                            if self.settings.reverse {
                                "arrow-down"
                            } else {
                                "arrow-up"
                            },
                            13.,
                            self.accent(),
                        ))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.settings.reverse = if s.settings.sort == sort {
                                !s.settings.reverse
                            } else {
                                sort == Sort::Modified || sort == Sort::Size
                            };
                            s.settings.sort = sort;
                            s.persist(cx);
                            s.reproject(cx)
                        }),
                    ),
            );
        }
        header
    }
    fn item(&self, i: usize, j: usize, width: f32, entity: WeakEntity<Self>) -> Div {
        let t = self.panes[i].tab();
        let e = t.entry(j);
        let selected = t.selection.contains(&e.path);
        let mut cell = div()
            .min_w_0()
            .flex_1()
            .h_full()
            .rounded(px(5.))
            .border_1()
            .border_color(transparent_black())
            .when(!selected, |d| d.hover(|d| d.bg(rgb(HOVER))))
            .when(selected, |d| {
                d.bg(self.tint())
                    .border_color(rgba((self.accent() << 8) | 0x80))
            });
        let right = entity.clone();
        cell = cell
            .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                cx.stop_propagation();
                let _ = entity.update(cx, |s, cx| {
                    s.focus.focus(w, cx);
                    s.active = i;
                    s.message.clear();
                    let m = ev.modifiers;
                    s.tab_mut().pick(j, m.control, m.shift);
                    if !m.control && !m.shift && (ev.click_count == 2 || s.settings.single) {
                        s.open(j, cx)
                    }
                    cx.notify()
                });
            })
            .on_mouse_down(MouseButton::Right, move |_, w, cx| {
                cx.stop_propagation();
                let _ = right.update(cx, |s, cx| {
                    s.active = i;
                    if !s.tab().selection.contains(&s.tab().entry(j).path) {
                        s.tab_mut().pick(j, false, false)
                    }
                    s.run(Palette, w, cx)
                });
            });
        let thumb = if !self.settings.no_previews {
            self.thumbs.get(e)
        } else {
            None
        };
        if t.grid {
            let visual = match thumb {
                Some(imgdata) => img(imgdata)
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .rounded_md()
                    .into_any_element(),
                None => file_icon(e, if self.settings.large { 86. } else { 64. }),
            };
            cell.flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .p_2()
                .child(
                    row()
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .justify_center()
                        .child(visual),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_center()
                        .child(e.name.clone()),
                )
                .child(small(if e.dir { "Folder".into() } else { e.bytes() }))
        } else {
            let visual = match thumb {
                Some(data) => img(data)
                    .size(px(20.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => file_icon(e, 18.),
            };
            cell.flex()
                .items_center()
                .px(px(10.))
                .child(
                    row()
                        .flex_1()
                        .gap_3()
                        .pr_3()
                        .child(
                            row()
                                .justify_center()
                                .w(px(20.))
                                .flex_shrink_0()
                                .child(visual),
                        )
                        .child(div().truncate().child(e.name.clone())),
                )
                .when(width >= 560., |d| d.child(small(e.kind()).w(px(95.))))
                .when(width >= 455., |d| d.child(small(e.date()).w(px(162.))))
                .when(width >= 320., |d| {
                    d.child(small(e.bytes()).w(px(81.)).text_right())
                })
        }
    }
    fn pane(&self, i: usize, w: &Window, cx: &Context<Self>) -> Div {
        let t = self.panes[i].tab();
        let cols = self.columns(w, i);
        let width = self.pane_width(w);
        let n = t.ids.len();
        let mut d = col()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .border_l_1()
            .border_color(rgb(if i == 1 { LINE } else { BG }))
            .child(self.tabs(i, w, cx))
            .child(self.toolbar(i, w, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, _, w, cx| {
                    s.active = i;
                    s.focus.focus(w, cx);
                    s.tab_mut().selection.clear();
                    cx.notify()
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, _, w, cx| {
                    s.active = i;
                    s.run(Palette, w, cx)
                }),
            );
        if !t.grid {
            d = d.child(self.header(w, cx))
        }
        if !t.filter.is_empty() {
            d = d.child(
                row()
                    .px_3()
                    .h(px(30.))
                    .gap_2()
                    .bg(self.tint())
                    .child(icon("search", 14., self.accent()))
                    .child(div().flex_1().truncate().child(t.filter.clone()))
                    .child(button().child(icon("x", 14., TEXT)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.panes[i].tab_mut().filter.clear();
                            s.load(i, false, cx)
                        }),
                    )),
            )
        }
        if n == 0 {
            let msg = t.error.clone().unwrap_or_else(|| {
                if t.loading {
                    "Loading…"
                } else if !t.filter.is_empty() {
                    "No matching files"
                } else {
                    "This folder is empty"
                }
                .into()
            });
            d = d.child(
                col()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .gap_3()
                    .child(icon("folder-open", 42., SOFT))
                    .child(small(msg)),
            )
        } else {
            let entity = cx.weak_entity();
            let height = if t.grid {
                if self.settings.large { 202. } else { 158. }
            } else if self.settings.compact {
                26.
            } else {
                34.
            };
            let list = uniform_list(("files", i), n.div_ceil(cols), move |range, _, cx| {
                let Some(view) = entity.upgrade() else {
                    return vec![];
                };
                let s = view.read(cx);
                range
                    .map(|r| {
                        let mut cells = row()
                            .w(px(width - 1.))
                            .h(px(height))
                            .px(px(6.))
                            .when(cols > 1, |d| d.gap_1().py_1());
                        for j in r * cols..(r + 1) * cols {
                            cells = cells.child(if j < n {
                                s.item(i, j, width, entity.clone())
                            } else {
                                div().flex_1()
                            })
                        }
                        cells
                    })
                    .collect()
            })
            .track_scroll(&t.scroll)
            .size_full();
            d = d.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list)
                    .child(Scrollbar::vertical(&t.scroll)),
            )
        }
        let count = t.selection.len();
        let status = if i == self.active && !self.message.is_empty() {
            self.message.clone()
        } else if count > 0 {
            format!("{count} selected")
        } else if t.loading {
            "Refreshing…".into()
        } else {
            String::new()
        };
        d.child(
            row()
                .h(px(32.))
                .px_3()
                .gap_3()
                .flex_shrink_0()
                .border_t_1()
                .border_color(rgb(LINE))
                .bg(rgb(SIDE))
                .child(
                    div()
                        .size(px(6.))
                        .rounded_full()
                        .bg(rgb(if i == self.active {
                            self.accent()
                        } else {
                            SOFT
                        })),
                )
                .child(small(format!("{n} item{}", if n == 1 { "" } else { "s" })))
                .child(small(status).flex_1().text_color(rgb(self.accent())))
                .child(self.tool(Refresh, i, cx)),
        )
    }
}
impl Render for Browser {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = row()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .font_family("Inter")
            .text_size(px(13.))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key));
        if self.side_width(w) > 0. {
            root = root.child(self.sidebar(w, cx))
        }
        for i in 0..self.panes.len() {
            root = root.child(self.pane(i, w, cx))
        }
        if let Some(a) = self.dialog {
            root = root.child(self.overlay(a, w, cx))
        }
        root
    }
}
fn shortcut(a: Cmd) -> Div {
    small(
        a.key()
            .split('-')
            .map(|p| match p {
                "ctrl" => "Ctrl".into(),
                "alt" => "Alt".into(),
                "shift" => "Shift".into(),
                _ => p.to_uppercase(),
            })
            .collect::<Vec<String>>()
            .join(" + "),
    )
    .text_size(px(11.))
    .px_1()
    .rounded_sm()
    .bg(rgb(LINE))
}
impl Browser {
    fn palette(&self, w: &Window, cx: &Context<Self>) -> Div {
        let actions = self.matches();
        let n = actions.len();
        let entity = cx.weak_entity();
        let active = self.highlight;
        let mut body = col().gap_2().child(
            Input::new(&self.input)
                .prefix(icon("search", 16., SOFT))
                .cleanable(true),
        );
        if n == 0 {
            return body.child(div().p_4().child(small("No matching commands")));
        }
        let list = uniform_list("palette", n, move |range, _, _| {
            range
                .map(|i| {
                    let act = actions[i];
                    let view = entity.clone();
                    row()
                        .w_full()
                        .h(px(36.))
                        .px_3()
                        .gap_3()
                        .rounded_md()
                        .cursor_pointer()
                        .when(i == active, |d| d.bg(rgb(0x16557b)))
                        .when(i != active, |d| d.hover(|d| d.bg(rgb(LINE))))
                        .child(icon(
                            act.icon(),
                            16.,
                            if act == Trash { 0xff897a } else { TEXT },
                        ))
                        .child(div().flex_1().child(act.name()))
                        .child(shortcut(act))
                        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                            let _ = view.update(cx, |s, cx| s.run(act, w, cx));
                        })
                })
                .collect()
        })
        .track_scroll(&self.menu_scroll)
        .size_full();
        body = body.child(
            div()
                .relative()
                .h(px((36. * n as f32)
                    .min(360.)
                    .min(f32::from(w.viewport_size().height) - 204.)))
                .child(list)
                .child(Scrollbar::vertical(&self.menu_scroll)),
        );
        body.child(
            row()
                .pt_2()
                .gap_3()
                .border_t_1()
                .border_color(rgb(LINE))
                .child(small("↑ ↓  Navigate"))
                .child(small("Enter  Run"))
                .child(div().flex_1())
                .child(small(format!("{n} commands"))),
        )
    }
    fn preferences(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let s = &self.settings;
        let mut body = col()
            .id("settings")
            .overflow_y_scroll()
            .max_h(px(f32::from(w.viewport_size().height) - 130.));
        let mut colors = row()
            .gap_2()
            .h(px(45.))
            .child(div().flex_1().child("Accent color"));
        for (i, c) in ACCENTS.into_iter().enumerate() {
            colors = colors.child(
                button()
                    .size(px(22.))
                    .rounded_full()
                    .bg(rgb(c))
                    .when(self.accent() == c, |d| d.child(icon("check", 15., BG)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.settings.accent = i;
                            s.persist(cx)
                        }),
                    ),
            );
        }
        body = body.child(colors);
        for (i, (title, detail, on)) in [
            ("Compact rows", "Fit more files in details view", s.compact),
            (
                "Show thumbnails",
                "Images, videos and PDF covers",
                !s.no_previews,
            ),
            ("Large tiles", "Use a larger preview in grid view", s.large),
            (
                "Show hidden files",
                "Include names starting with a dot",
                s.hidden,
            ),
            (
                "Single-click to open",
                "Use Ctrl + click to select instead",
                s.single,
            ),
            (
                "Show sidebar",
                "Places, bookmarks and storage",
                !s.no_sidebar,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            body = body.child(
                row()
                    .h(px(60.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(HOVER)))
                    .child(col().flex_1().gap_1().child(title).child(small(detail)))
                    .child(
                        row()
                            .w(px(35.))
                            .h(px(20.))
                            .px(px(3.))
                            .rounded_full()
                            .bg(rgb(if on { self.accent() } else { 0x49515e }))
                            .when(on, |d| d.justify_end())
                            .child(div().rounded_full().size(px(14.)).bg(rgb(if on {
                                BG
                            } else {
                                TEXT
                            }))),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |b, _, _, cx| {
                            let s = &mut b.settings;
                            match i {
                                0 => s.compact = !on,
                                1 => s.no_previews = on,
                                2 => s.large = !on,
                                3 => s.hidden = !on,
                                4 => s.single = !on,
                                _ => s.no_sidebar = on,
                            }
                            b.persist(cx);
                            if i == 3 {
                                b.reproject(cx)
                            }
                        }),
                    ),
            );
        }
        body.child(small("Changes are saved automatically.").mt_3())
            .into_any_element()
    }
    fn overlay(&self, a: Cmd, w: &Window, cx: &Context<Self>) -> Div {
        let mut panel = col()
            .w(px(if a == Palette { 484. } else { 438. }))
            .p_4()
            .gap_3()
            .bg(rgb(BAR))
            .border_1()
            .border_color(rgb(0x424853))
            .rounded_xl()
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(
                row()
                    .gap_2()
                    .child(icon(a.icon(), 18., self.accent()))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child(a.name()),
                    )
                    .child(button().child(icon("x", 16., SOFT)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.dismiss(w, cx)),
                    )),
            );
        match a {
            Settings => panel = panel.child(self.preferences(w, cx)),
            Palette => panel = panel.child(self.palette(w, cx)),
            Info => {
                if let Some(e) = self
                    .tab()
                    .data
                    .iter()
                    .find(|e| self.tab().selection.contains(&e.path))
                {
                    let visual = if !self.settings.no_previews
                        && let Some(t) = self.thumbs.get(e)
                    {
                        img(t)
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        file_icon(e, 62.)
                    };
                    panel = panel
                        .child(row().justify_center().h(px(155.)).child(visual))
                        .child(div().truncate().child(e.name.clone()))
                        .child(small(e.path.display().to_string()))
                        .child(small(format!(
                            "{}     {}     {}",
                            e.kind(),
                            e.bytes(),
                            e.date()
                        )));
                }
            }
            _ => {
                let label = match a {
                    Trash => "Move to trash",
                    Location => "Go",
                    Filter => "Apply",
                    Rename => "Rename",
                    _ => "Create",
                };
                if a == Trash {
                    panel = panel.child(div().child(format!(
                        "Move {} selected item(s) to the trash?",
                        self.tab().selection.len()
                    )))
                } else {
                    panel = panel.child(Input::new(&self.input).cleanable(true))
                }
                panel = panel.child(
                    row()
                        .justify_end()
                        .gap_2()
                        .child(button().w_auto().px_3().child("Cancel").on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, cx| s.dismiss(w, cx)),
                        ))
                        .child(
                            row()
                                .h(px(31.))
                                .px_3()
                                .rounded_md()
                                .cursor_pointer()
                                .text_color(rgb(BG))
                                .font_weight(FontWeight::SEMIBOLD)
                                .bg(rgb(if a == Trash { 0xff897a } else { self.accent() }))
                                .child(label)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|s, _, w, cx| s.submit(w, cx)),
                                ),
                        ),
                );
            }
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x05070b88))
            .flex()
            .items_center()
            .justify_center()
            .child(panel)
    }
}
