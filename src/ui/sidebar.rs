// Sidebar drags never carry file paths to GPUI's external drag protocol.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Category {
    Places,
    Bookmarks,
    Storage,
}
use Category::{Bookmarks, Places, Storage};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Order {
    categories: Vec<Category>,
    places: Vec<PathBuf>,
    drives: Vec<String>,
    extra: Vec<String>,
}

fn rank<T: Eq>(order: &[T], key: &T) -> usize {
    order.iter().position(|x| x == key).unwrap_or(usize::MAX)
}

// Resolve both endpoints by identity on drop. A device may have disappeared
// or the sidebar may have refreshed during the drag.
fn reorder<T: Eq + Clone>(order: &mut Vec<T>, visible: &[T], from: &T, to: &T) -> bool {
    if from == to || !visible.contains(from) || !visible.contains(to) {
        return false;
    }
    for item in visible {
        if !order.contains(item) {
            order.push(item.clone())
        }
    }
    let a = rank(order, from);
    let b = rank(order, to);
    let item = order.remove(a);
    order.insert(b, item);
    true
}

#[derive(Clone, PartialEq, Eq)]
enum Key {
    Heading(Category),
    Place(PathBuf),
    Bookmark(PathBuf),
    Drive(String),
    Extra(String),
}
impl Key {
    fn category(&self) -> Category {
        match self {
            Self::Heading(c) => *c,
            Self::Place(_) => Places,
            Self::Bookmark(_) => Bookmarks,
            _ => Storage,
        }
    }
}

#[derive(Clone)]
struct SidebarDrag {
    key: Key,
    name: String,
    position: usize,
    group: usize,
    scrolling: std::rc::Rc<std::cell::Cell<bool>>,
}
impl Render for SidebarDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(palette().bar))
            .border_1()
            .border_color(rgb(palette().line))
            .rounded_md()
            .px_2()
            .py_1()
            .gap_2()
            .child(icon("drag", 14., palette().soft))
            .child(
                small(self.name.clone())
                    .text_color(rgb(palette().text))
                    .max_w(dp(210.)),
            )
    }
}

const MORE: &str = "more";
fn drive_key(v: &storage::Volume) -> String {
    if let Some(path) = &v.path {
        format!("mount:{}", path.display())
    } else {
        format!("device:{}", v.device)
    }
}

impl Browser {
    fn scroll_sidebar(
        &self,
        scrolling: std::rc::Rc<std::cell::Cell<bool>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let h = &self.scrolls.places;
        let bounds = h.bounds();
        let at = w.mouse_position();
        scrolling.set(false);
        if !cx.has_active_drag() || !bounds.contains(&at) {
            return;
        }
        let dy = (dp(30.) - (at.y - bounds.top())).max(px(0.))
            - (dp(30.) - (bounds.bottom() - at.y)).max(px(0.));
        let old = h.offset();
        let y = (old.y + dy * 0.22).clamp(-h.max_offset().y.max(px(0.)), px(0.));
        if y == old.y {
            return;
        }
        h.set_offset(point(old.x, y));
        scrolling.set(true);
        cx.notify();
        let view = cx.weak_entity();
        w.on_next_frame(move |w, cx| {
            let _ = view.update(cx, |s, cx| s.scroll_sidebar(scrolling, w, cx));
        });
    }
    fn categories(&self) -> [Category; 3] {
        let mut categories = [Places, Bookmarks, Storage];
        categories.sort_by_key(|c| rank(&self.settings.sidebar.categories, c));
        categories
    }
    fn sidebar_places(&self) -> Vec<Place> {
        let mut list = self.places.clone();
        list.insert(1, ("Root".into(), "hard-drive", PathBuf::from("/")));
        list.sort_by_key(|(_, _, p)| rank(&self.settings.sidebar.places, p));
        list
    }
    fn reorder_sidebar(&mut self, from: &Key, to: &Key, cx: &mut Context<Self>) {
        let changed = match (from, to) {
            (Key::Heading(a), _) => {
                let current = self.categories();
                reorder(
                    &mut self.settings.sidebar.categories,
                    &current,
                    a,
                    &to.category(),
                )
            }
            (Key::Place(a), Key::Place(b)) => {
                let current = self
                    .sidebar_places()
                    .into_iter()
                    .map(|(_, _, p)| p)
                    .collect::<Vec<_>>();
                reorder(&mut self.settings.sidebar.places, &current, a, b)
            }
            (Key::Bookmark(a), Key::Bookmark(b)) => {
                let current = self.settings.bookmarks.clone();
                reorder(&mut self.settings.bookmarks, &current, a, b)
            }
            (Key::Drive(a), Key::Drive(b)) | (Key::Extra(a), Key::Extra(b)) => {
                let extra = matches!(from, Key::Extra(_));
                let mut current = self
                    .volumes
                    .iter()
                    .filter(|v| v.secondary() == extra)
                    .map(drive_key)
                    .collect::<Vec<_>>();
                if !extra && self.volumes.iter().any(|v| v.secondary()) {
                    current.push(MORE.into());
                }
                let sidebar = &mut self.settings.sidebar;
                reorder(
                    if extra {
                        &mut sidebar.extra
                    } else {
                        &mut sidebar.drives
                    },
                    &current,
                    a,
                    b,
                )
            }
            _ => false,
        };
        if changed {
            self.persist(cx);
        }
    }
    fn sortable(
        &self,
        d: Stateful<Div>,
        key: Key,
        name: String,
        position: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let group = rank(&self.categories(), &key.category());
        let drag = SidebarDrag {
            key: key.clone(),
            name,
            position,
            group,
            scrolling: Default::default(),
        };
        let target = key.clone();
        let color = self.accent();
        d.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
            .drag_over::<SidebarDrag>(move |d, source, _, _| {
                let down = if matches!(source.key, Key::Heading(_)) {
                    if source.group == group {
                        return d;
                    }
                    source.group < group
                } else if std::mem::discriminant(&source.key) == std::mem::discriminant(&target)
                    && source.key != target
                {
                    source.position < position
                } else {
                    return d;
                };
                if down { d.border_b_2() } else { d.border_t_2() }.border_color(rgb(color))
            })
            .on_drop(cx.listener(move |s, drag: &SidebarDrag, _, cx| {
                s.reorder_sidebar(&drag.key, &key, cx)
            }))
    }
    pub(super) fn sidebar(&self, w: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let tile = self.workspace.rect(w, Item::Places);
        let mut side = col()
            .id("sidebar")
            .w(px(tile.map_or_else(|| self.side_width(w), |r| r.w)))
            .h_full()
            .bg(rgb(palette().side))
            .border_r_1()
            .border_color(rgb(palette().line))
            .flex_shrink_0()
            .when(tile.is_none(), |d| {
                d.child(
                    strip()
                        .px_2()
                        .pl(px(units(8.) + chrome::space(w, cx, true)))
                        .child(
                            button("drag-places")
                                .child(icon("panels-top-left", 16., palette().soft))
                                .cursor(CursorStyle::OpenHand)
                                .tooltip(|w, cx| {
                                    gpui::component::tooltip::Tooltip::new(
                                        "Drag Places to dock · right-click for layout",
                                    )
                                    .build(w, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|s, e: &MouseDownEvent, _, _| {
                                        s.workspace.begin(Item::Places, e.position)
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(|s, e: &MouseDownEvent, w, cx| {
                                        s.workspace.popup(Item::Places, e.position, w);
                                        cx.notify()
                                    }),
                                ),
                        )
                        .child(chrome::drag_area(div().flex_1(), w, cx))
                        .child(self.tool(Sidebar, self.active, cx)),
                )
            })
            .child(
                navigation()
                    .px_3()
                    .gap_2()
                    .cursor_pointer()
                    .id("sidebar-command")
                    .hover(|s| s.bg(rgb(palette().hover)))
                    .child(icon("search", 14., palette().soft))
                    .child(small("Command palette…"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.run(Palette, w, cx)),
                    ),
            );
        let mut places = col()
            .id("places")
            .on_drag_move(cx.listener(|s, e: &DragMoveEvent<SidebarDrag>, w, cx| {
                let scrolling = e.drag(cx).scrolling.clone();
                if !scrolling.replace(true) {
                    s.scroll_sidebar(scrolling, w, cx);
                }
            }))
            .track_scroll(&self.scrolls.places)
            .overflow_y_scroll()
            .flex_1()
            .px_1()
            .pt_1();
        for (group, category) in self.categories().into_iter().enumerate() {
            let (section, items) = match category {
                Places => ("Places", self.sidebar_places()),
                Bookmarks => (
                    "Bookmarks",
                    self.settings
                        .bookmarks
                        .iter()
                        .map(|p| (label(p), "bookmark", p.clone()))
                        .collect(),
                ),
                Storage => {
                    places = self.storage_rows(places, group, cx);
                    continue;
                }
            };
            places = places.child(
                row()
                    .id(("sidebar-heading", group))
                    .cursor(CursorStyle::OpenHand)
                    .map(|d| self.sortable(d, Key::Heading(category), section.into(), group, cx))
                    .flex_shrink_0()
                    .mt_1()
                    .px_2()
                    .h(dp(25.))
                    .gap_2()
                    .child(icon(
                        if category == Places {
                            "folder"
                        } else {
                            "bookmark"
                        },
                        15.,
                        palette().soft,
                    ))
                    .child(small(section))
                    .child(div().flex_1())
                    .when(category == Bookmarks, |r| {
                        r.child(self.tool(Pin, self.active, cx))
                    }),
            );
            for (index, (name, glyph, path)) in items.into_iter().enumerate() {
                let current = path == self.tab().path;
                // The File system row already carries the root drive's capacity.
                let mount = self
                    .mounts
                    .get(&path)
                    .filter(|_| path != std::path::Path::new("/"));
                places = places.child(
                    row()
                        .h(dp(30.))
                        .flex_shrink_0()
                        .rounded(dp(3.))
                        .pl(dp(SIDEBAR_INDENT))
                        .pr_2()
                        .gap_2()
                        .cursor_pointer()
                        .id((section, index))
                        .map(|d| folder_actions(d, cx.weak_entity(), path.clone(), None))
                        .on_hover(prefetch::hover(cx.weak_entity(), path.clone(), None))
                        .hover(|s| s.bg(rgb(palette().hover)))
                        .when(current, |r| {
                            r.bg(self.tint()).text_color(rgb(palette().text))
                        })
                        .when_some(mount, |d, v| {
                            d.when_some(v.fraction(), |d, f| {
                                d.relative().child(
                                    div()
                                        .absolute()
                                        .left(dp(SIDEBAR_LABEL))
                                        .right(dp(9.))
                                        .bottom(px(1.))
                                        .child(meter(f, v.color(), 2.)),
                                )
                            })
                        })
                        .child(if let Some(v) = mount {
                            icon(v.glyph(), 19., v.icon_color()).into_any_element()
                        } else if category == Bookmarks {
                            system_glyph(&path)
                                .map_or_else(|| place_icon(glyph, 19.), |g| place_icon(g, 19.))
                        } else {
                            place_icon(glyph, 19.)
                        })
                        .map(|d| {
                            self.sortable(
                                d,
                                if category == Places {
                                    Key::Place(path.clone())
                                } else {
                                    Key::Bookmark(path.clone())
                                },
                                name.clone(),
                                index,
                                cx,
                            )
                        })
                        .child(div().truncate().child(name))
                        .map(|d| {
                            drag::target(
                                d,
                                cx.weak_entity(),
                                Destination::Folder(path.clone()),
                                self.tint(),
                            )
                        })
                        .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                            if event.is_right_click() {
                                return;
                            }
                            s.active = s.local_pane(w);
                            s.workspace.select(Item::Files(s.active));
                            s.focus.focus(w, cx);
                            s.go(path.clone(), true, cx)
                        })),
                );
            }
        }
        side = side.child(self.viewport(Surface::Places, Some(&self.scrolls.places), places, cx));
        side.child(
            footer()
                .px_4()
                .gap_3()
                .cursor_pointer()
                .id("sidebar-settings")
                .hover(|s| s.bg(rgb(palette().hover)))
                .child(icon("settings", 16., palette().soft))
                .child("Settings")
                .child(div().flex_1())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, w, cx| s.run(Settings, w, cx)),
                ),
        )
    }
    fn storage_rows(
        &self,
        mut places: Stateful<Div>,
        group: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        places = places.child(
            row()
                .h(dp(28.))
                .mt_1()
                .px_2()
                .gap_2()
                .flex_shrink_0()
                .cursor_pointer()
                .id("storage")
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(icon("hard-drive", 15., palette().soft))
                .child(small("Storage"))
                .child(div().flex_1())
                .child(icon("chevron-right", 14., palette().soft))
                .map(|d| self.sortable(d, Key::Heading(Storage), "Storage".into(), group, cx))
                .on_click(cx.listener(|s, _, w, cx| s.run(Cmd::Storage, w, cx))),
        );
        let top = self.volumes.partition_point(|v| !v.secondary());
        let mut rows = self.volumes[..top]
            .iter()
            .enumerate()
            .map(|(i, v)| (drive_key(v), Some((i, v))))
            .collect::<Vec<_>>();
        if top < self.volumes.len() {
            rows.push((MORE.into(), None));
        }
        rows.sort_by_key(|(key, _)| rank(&self.settings.sidebar.drives, key));
        for (position, (key, volume)) in rows.into_iter().enumerate() {
            if let Some((idx, v)) = volume {
                places = places.child(self.sortable(
                    self.volume_row(idx, v, true, cx),
                    Key::Drive(key),
                    v.name.clone(),
                    position,
                    cx,
                ));
            } else {
                places = places.child(
                    row()
                        .id("more-volumes")
                        .h(dp(26.))
                        .flex_shrink_0()
                        .pl(dp(SIDEBAR_INDENT))
                        .pr_2()
                        .gap_2()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .child(icon(
                            if self.more_volumes {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            19.,
                            palette().soft,
                        ))
                        .child(small("More volumes"))
                        .child(div().flex_1())
                        .child(small((self.volumes.len() - top).to_string()))
                        .map(|d| {
                            self.sortable(d, Key::Drive(key), "More volumes".into(), position, cx)
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.more_volumes = !s.more_volumes;
                            cx.notify()
                        })),
                );
                if self.more_volumes {
                    let mut extra = self
                        .volumes
                        .iter()
                        .enumerate()
                        .skip(top)
                        .map(|(i, v)| (drive_key(v), i, v))
                        .collect::<Vec<_>>();
                    extra.sort_by_key(|(key, _, _)| rank(&self.settings.sidebar.extra, key));
                    for (j, (key, i, v)) in extra.into_iter().enumerate() {
                        places = places.child(self.sortable(
                            self.volume_row(i, v, true, cx),
                            Key::Extra(key),
                            v.name.clone(),
                            j,
                            cx,
                        ));
                    }
                }
            }
        }
        places
    }
}
