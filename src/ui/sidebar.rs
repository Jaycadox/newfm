// Sidebar drags never carry file paths to GPUI's external drag protocol.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Category {
    Places,
    Bookmarks,
    Storage,
    Tools,
}
use Category::{Bookmarks, Places, Storage};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Order {
    categories: Vec<Category>,
    places: Vec<PathBuf>,
    drives: Vec<String>,
    extra: Vec<String>,
    tools: Vec<tools::Kind>,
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
    Tool(tools::Kind),
}
impl Key {
    fn category(&self) -> Category {
        match self {
            Self::Heading(c) => *c,
            Self::Place(_) => Places,
            Self::Tool(_) => Category::Tools,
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
    if let Some(profile) = &v.store {
        return format!("store:{}", profile.key());
    }
    if let Some(path) = &v.path {
        format!("mount:{}", path.display())
    } else {
        format!("device:{}", v.device)
    }
}

// A saved position also remembers which side of More volumes the row belongs to.
// Keep offline keys in the settings, never materialize them as phantom drives.
type DriveRows = Vec<(String, Option<usize>)>;
impl Order {
    fn volume_rows(&self, volumes: &[storage::Volume]) -> (DriveRows, DriveRows) {
        let mut main = vec![];
        let mut extra = vec![];
        for (i, v) in volumes.iter().enumerate() {
            if v.application.is_some() {
                continue;
            }
            let key = drive_key(v);
            let hidden =
                self.extra.contains(&key) || (v.secondary() && !self.drives.contains(&key));
            let rows = if hidden { &mut extra } else { &mut main };
            rows.push((key, Some(i)));
        }
        if !extra.is_empty() {
            main.push((MORE.into(), None));
        }
        main.sort_by_key(|(key, _)| rank(&self.drives, key));
        extra.sort_by_key(|(key, _)| rank(&self.extra, key));
        (main, extra)
    }
    fn move_drive(&mut self, volumes: &[storage::Volume], from: &Key, to: &Key) -> bool {
        let (Key::Drive(a) | Key::Extra(a), Key::Drive(b) | Key::Extra(b)) = (from, to) else {
            return false;
        };
        let (main, extra) = self.volume_rows(volumes);
        let source_extra = matches!(from, Key::Extra(_));
        let target_extra = matches!(to, Key::Extra(_));
        let (source, target) = if source_extra {
            (&extra, &main)
        } else {
            (&main, &extra)
        };
        if !source.iter().any(|(key, _)| key == a) {
            return false;
        }
        let (src, dst) = if source_extra {
            (&mut self.extra, &mut self.drives)
        } else {
            (&mut self.drives, &mut self.extra)
        };
        if source_extra == target_extra {
            let current = source
                .iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            return reorder(src, &current, a, b);
        }
        if a == MORE || !target.iter().any(|(key, _)| key == b) {
            return false;
        }
        for (key, _) in target {
            if !dst.contains(key) {
                dst.push(key.clone())
            }
        }
        src.retain(|key| key != a);
        let index = rank(dst, b) + usize::from(target_extra);
        dst.insert(index, a.clone());
        true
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
    fn categories(&self) -> [Category; 4] {
        let mut categories = [Places, Bookmarks, Storage, Category::Tools];
        categories.sort_by_key(|c| rank(&self.settings.sidebar.categories, c));
        categories
    }
    fn sidebar_places(&self) -> Vec<Place> {
        let mut list = self.places.clone();
        if let Some(hints) = &self.steam_places {
            list.extend(
                hints
                    .iter()
                    .map(|(label, path)| (label.clone(), "disc", path.clone())),
            );
        } else {
            list.extend(
                self.steam
                    .libraries
                    .iter()
                    .map(|lib| (lib.label.clone(), "disc", lib.common.clone())),
            );
        }
        list.push(("Trash".into(), "trash-2", recycle::place().to_owned()));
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
            (Key::Tool(a), Key::Tool(b)) => {
                let mut list = tools::Kind::tabs();
                list.sort_by_key(|k| rank(&self.settings.sidebar.tools, k));
                reorder(&mut self.settings.sidebar.tools, &list, a, b)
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
            (Key::Drive(_) | Key::Extra(_), _) => {
                self.settings.sidebar.move_drive(&self.volumes, from, to)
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
        // Rows navigate. Only the grip reorders them, even when a click is
        // configured to open a location immediately. A grip never exports a
        // file drag. Non-interactive section titles can be grabbed anywhere.
        let grip = |d: Stateful<Div>| {
            d.cursor(CursorStyle::OpenHand)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
        };
        let row = if matches!(key, Key::Heading(Bookmarks | Category::Tools)) {
            grip(d)
        } else {
            d.relative().group("sortable-sidebar-row").child(grip(
                row()
                    .id("reorder")
                    .absolute()
                    .map(|d| match key {
                        Key::Place(_) => d.right(dp(1.)),
                        Key::Heading(Storage) => d.right(dp(47.)),
                        _ => d.left(dp(1.)),
                    })
                    .w(dp(24.))
                    .h_full()
                    .justify_center()
                    .opacity(0.)
                    .group_hover("sortable-sidebar-row", |d| d.opacity(1.))
                    .child(icon("drag", 15., palette().soft)),
            ))
        };
        row
            .drag_over::<SidebarDrag>(move |d, source, _, _| {
                let down = if matches!(source.key, Key::Heading(_)) {
                    if source.group == group {
                        return d;
                    }
                    source.group < group
                } else if matches!((&source.key, &target), (Key::Extra(_), Key::Drive(_))) {
                    false
                } else if matches!((&source.key, &target), (Key::Drive(key), Key::Extra(_)) if key != MORE) {
                    true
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
    pub(super) fn sidebar(&self, cx: &Context<Self>) -> Stateful<Div> {
        let side = col()
            .id("sidebar")
            .size_full()
            .bg(Layer::Places.paint(palette().side));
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
                Category::Tools => {
                    places = places.child(
                        row()
                            .id("sidebar-tools")
                            .px_2()
                            .gap_2()
                            .mt_1()
                            .h(dp(26.))
                            .flex_shrink_0()
                            .cursor(CursorStyle::OpenHand)
                            .child(icon("tools", 15., palette().soft))
                            .child(small("Tools"))
                            .map(|d| {
                                self.sortable(d, Key::Heading(category), "Tools".into(), group, cx)
                            }),
                    );
                    let mut list = tools::Kind::tabs();
                    list.sort_by_key(|k| rank(&self.settings.sidebar.tools, k));
                    for (j, kind) in list.into_iter().enumerate() {
                        let active = self.workspace.owner(Item::Tool(kind)).is_some();
                        let cmd = kind.command();
                        places = places.child(
                            row()
                                .id(("tool-link", kind as usize))
                                .pl(dp(SIDEBAR_INDENT))
                                .pr_1()
                                .gap_2()
                                .flex_shrink_0()
                                .rounded(dp(3.))
                                .h(dp(28.))
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(palette().hover)))
                                .child(icon(
                                    kind.icon(),
                                    17.,
                                    if active {
                                        self.accent()
                                    } else {
                                        palette().soft
                                    },
                                ))
                                .child(detail::Name::plain(kind.title()))
                                .map(|d| {
                                    self.sortable(d, Key::Tool(kind), kind.title().into(), j, cx)
                                })
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(format!(
                                        "{}    {}\nMiddle-click to split",
                                        kind.title(),
                                        key_label(cmd)
                                    ))
                                    .build(w, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Middle,
                                    cx.listener(move |s, _, w, cx| {
                                        s.open_tool(kind, layout::Side::Right, None, w, cx)
                                    }),
                                )
                                .on_activate(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                    if !e.is_right_click() {
                                        s.open_tool(kind, layout::Side::Tab, None, w, cx)
                                    }
                                })),
                        );
                    }
                    continue;
                }
                Storage => {
                    places = self.storage_rows(places, group, cx);
                    continue;
                }
            };
            if category == Bookmarks {
                places = places.child(
                    row()
                        .id(("sidebar-heading", group))
                        .cursor(CursorStyle::OpenHand)
                        .map(|d| {
                            self.sortable(d, Key::Heading(category), section.into(), group, cx)
                        })
                        .flex_shrink_0()
                        .mt_1()
                        .px_2()
                        .h(dp(25.))
                        .gap_2()
                        .child(icon("bookmark", 15., palette().soft))
                        .child(small(section))
                        .child(div().flex_1())
                        .child(self.tool(Pin, self.active, cx)),
                );
            }
            let indent = if category == Places {
                8.
            } else {
                SIDEBAR_INDENT
            };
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
                        .pl(dp(indent))
                        .pr(dp(if category == Places { 24. } else { 8. }))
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
                                        .left(dp(indent + 19. + 8.))
                                        .right(dp(9.))
                                        .bottom(px(1.))
                                        .child(meter(f, v.color(), 2.)),
                                )
                            })
                        })
                        .child(if let Some(v) = mount {
                            volume_icon(v, 19.)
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
                        .child(detail::Name::plain(detail::single_line(name)))
                        .map(|d| {
                            drag::target(
                                d,
                                cx.weak_entity(),
                                Destination::Folder(path.clone()),
                                self.tint(),
                            )
                        })
                        .on_activate(cx.listener(move |s, event: &ClickEvent, w, cx| {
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
        side.child(self.viewport(Surface::Places, Some(&self.scrolls.places), places, cx))
            .children(self.download_tile(cx))
            .children(self.minimized_job(cx))
            .when(!self.settings.setup_dismissed, |d| {
                d.child(self.setup_tile(cx))
            })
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
                .child(self.add_store_button(true, cx))
                .child(icon("chevron-right", 14., palette().soft))
                .map(|d| self.sortable(d, Key::Heading(Storage), "Storage".into(), group, cx))
                .on_activate(cx.listener(|s, _, w, cx| s.run(Cmd::Storage, w, cx))),
        );
        let (rows, extra) = self.settings.sidebar.volume_rows(&self.volumes);
        for (position, (key, volume)) in rows.into_iter().enumerate() {
            if let Some(idx) = volume {
                let v = &self.volumes[idx];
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
                        .child(small(extra.len().to_string()))
                        .map(|d| {
                            self.sortable(d, Key::Drive(key), "More volumes".into(), position, cx)
                        })
                        .on_activate(cx.listener(|s, _, _, cx| {
                            s.more_volumes = !s.more_volumes;
                            cx.notify()
                        })),
                );
                if self.more_volumes {
                    for (j, (key, index)) in extra.iter().enumerate() {
                        let Some(i) = *index else { continue };
                        let v = &self.volumes[i];
                        places = places.child(self.sortable(
                            self.volume_row(i, v, true, cx),
                            Key::Extra(key.clone()),
                            v.name.clone(),
                            j,
                            cx,
                        ));
                    }
                }
            }
        }
        use storage::Application::*;
        for kind in [AppImage, Flatpak, Snap] {
            let mut apps: Vec<_> = self
                .volumes
                .iter()
                .enumerate()
                .filter(|(_, v)| v.application == Some(kind))
                .collect();
            if !apps.is_empty() {
                apps.sort_by_cached_key(|(_, v)| v.name.to_lowercase());
                places = places.child(
                    row()
                        .id(kind.section())
                        .h(dp(28.))
                        .mt_1()
                        .px_2()
                        .gap_2()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(palette().hover)))
                        .child(icon("application", 15., palette().soft))
                        .child(small(kind.section()))
                        .child(div().flex_1())
                        .child(small(apps.len().to_string()))
                        .child(icon(
                            if self.apps_collapsed.contains(&kind) {
                                "chevron-right"
                            } else {
                                "chevron-down"
                            },
                            14.,
                            palette().soft,
                        ))
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            if !s.apps_collapsed.insert(kind) {
                                s.apps_collapsed.remove(&kind);
                            }
                            cx.notify()
                        })),
                );
                if !self.apps_collapsed.contains(&kind) {
                    for (i, v) in apps {
                        places = places.child(self.volume_row(i, v, true, cx));
                    }
                }
            }
        }
        places
    }
}

#[cfg(test)]
mod tests {
    use super::{Key, Order, drive_key, reorder, storage::Volume};
    #[test]
    fn saved_order_ignores_stale_targets_and_keeps_offline_entries() {
        let mut list = vec![1, 2, 3];
        assert!(!reorder(&mut list, &[1, 3], &1, &2));
        assert!(reorder(&mut list, &[1, 3], &3, &1));
        assert_eq!(list, [3, 1, 2]);
    }
    #[test]
    fn move_drives_across_disclosure_and_reconnect() {
        let mut root = Volume::default();
        root.path = Some("/".into());
        let mut disk = Volume::default();
        disk.device = "/dev/example".into();
        let a = Key::Drive(drive_key(&root));
        let b = drive_key(&disk);
        let mut order = Order::default();
        let volumes = [root, disk];
        assert!(order.move_drive(&volumes, &Key::Extra(b.clone()), &a));
        assert_eq!(order.volume_rows(&volumes[..1]).0.len(), 1);
        let (main, extra) = order.volume_rows(&volumes);
        assert_eq!(main[0].0, b);
        assert!(extra.is_empty());
        assert!(!order.move_drive(&volumes, &Key::Extra(b), &a));
    }
}
