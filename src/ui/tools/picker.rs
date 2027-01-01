//! Shared, window-local file chooser. Enumeration never requests thumbnails,
//! opens a file for sniffing, or stats every item for a type filter.
use super::*;
use crate::{convert, flash};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use std::path::{Component, Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pick {
    Input(Kind),
    ModProgram,
    Folder(Kind, usize),
    Save(Kind, usize),
    SaveField,
}
impl Pick {
    fn hint(self) -> &'static str {
        match self {
            Self::ModProgram => "Choose the game’s EXE",
            Self::Input(Windows) => "Choose an EXE or MSI file",
            Self::Input(Media) => "Choose an ISO, IMG, RAW or DD file",
            Self::Input(Convert) => "Choose a file to convert",
            _ => "Search folders",
        }
    }
    fn accepts(self, path: &Path) -> bool {
        match self {
            Self::ModProgram => convert::extension(path) == "exe",
            Self::Input(Windows) => matches!(convert::extension(path).as_str(), "exe" | "msi"),
            Self::Input(Media) => flash::supported(path),
            Self::Input(Convert) => convert::source(&convert::extension(path)).is_some(),
            _ => false,
        }
    }
    fn output(self) -> bool {
        !matches!(self, Self::Input(_) | Self::ModProgram)
    }
}
struct Candidate {
    name: std::ffi::OsString,
    dir: bool,
    allowed: bool,
}
pub(super) struct Picker {
    pub window: WindowId,
    purpose: Pick,
    location: PathBuf,
    input: Entity<InputState>,
    filename: Option<Entity<InputState>>,
    // Another dialog can use the chooser without becoming a workspace tool.
    return_field: Option<Entity<InputState>>,
    all: Arc<[Candidate]>,
    rows: Vec<usize>,
    selected: usize,
    handle: UniformListScrollHandle,
    listing: Arc<()>,
    filter: Arc<()>,
    loading: bool,
    pending: bool,
    typed: Arc<()>,
    submit: Option<AnyWindowHandle>,
    error: String,
    back: Vec<PathBuf>,
}
impl Picker {
    fn at(&self, pos: usize) -> Option<&Candidate> {
        self.rows.get(pos).and_then(|&i| self.all.get(i))
    }
    fn ready(&self) -> bool {
        !self.loading && !self.pending
    }
    fn highlight(&mut self, i: usize) {
        self.selected = i;
        self.handle.scroll_to_item(i, ScrollStrategy::Nearest);
    }
}
fn list(path: &Path, purpose: Pick, live: impl Fn() -> bool) -> std::io::Result<Arc<[Candidate]>> {
    let mut entries = vec![];
    for item in fs::read_dir(path)? {
        if !live() {
            return Ok(Arc::default());
        }
        let Ok(e) = item else { continue };
        let Ok(t) = e.file_type() else { continue };
        let name = e.file_name();
        let allowed = t.is_dir() || t.is_file() && purpose.accepts(Path::new(&name));
        entries.push(Candidate {
            name,
            dir: t.is_dir(),
            allowed,
        });
    }
    Ok(arrange(entries))
}
fn arrange(mut entries: Vec<Candidate>) -> Arc<[Candidate]> {
    // Disabled files remain visible, after navigable folders and valid inputs.
    entries.sort_unstable_by(|a, b| {
        (!a.allowed, !a.dir)
            .cmp(&(!b.allowed, !b.dir))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries.into()
}
fn filtered(all: &[Candidate], query: &str, live: impl Fn() -> bool) -> Vec<usize> {
    if query.is_empty() {
        return (0..all.len()).collect();
    }
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut engine = Matcher::new(Config::DEFAULT);
    let mut buf = vec![];
    let mut matches = vec![];
    for (i, entry) in all.iter().enumerate() {
        if i % 256 == 0 && !live() {
            return vec![];
        }
        let s = entry.name.to_string_lossy();
        if let Some(score) = pattern.score(Utf32Str::new(&s, &mut buf), &mut engine) {
            matches.push((!entry.allowed, std::cmp::Reverse(score), i));
        }
    }
    matches.sort_unstable();
    matches.into_iter().map(|(_, _, i)| i).collect()
}
fn typed(base: &Path, text: &str) -> PathBuf {
    let raw = if text == "~" {
        home()
    } else if let Some(rest) = text.strip_prefix("~/") {
        home().join(rest)
    } else {
        base.join(text)
    };
    let mut clean = PathBuf::new();
    for c in raw.components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            _ => clean.push(c),
        }
    }
    clean
}
impl Browser {
    pub(super) fn choose_input(&mut self, k: Kind, w: &mut Window, cx: &mut Context<Self>) {
        let current = if k == Convert {
            self.tools.export.paths.first().cloned().unwrap_or_default()
        } else if k == Windows {
            self.tools.wine.target.clone().unwrap_or_default()
        } else {
            self.tools
                .pages
                .get(&k)
                .map(|p| PathBuf::from(&p.text))
                .unwrap_or_default()
        };
        let dir = current
            .parent()
            .filter(|p| p.is_absolute())
            .unwrap_or(&self.tab().path)
            .to_owned();
        self.open_pick(Pick::Input(k), dir, None, w, cx)
    }
    pub(super) fn pick_field(&mut self, purpose: Pick, w: &mut Window, cx: &mut Context<Self>) {
        let (Pick::Save(k, i) | Pick::Folder(k, i)) = purpose else {
            return;
        };
        let current = PathBuf::from(self.form_value(k, i, cx));
        let start = if !current.is_absolute() && k == Windows {
            self.tools
                .wine
                .target
                .as_deref()
                .and_then(Path::parent)
                .unwrap_or(&self.tab().path)
                .to_owned()
        } else if !current.is_absolute() {
            self.tab().path.clone()
        } else if matches!(purpose, Pick::Save(..)) {
            current.parent().unwrap_or(&current).to_owned()
        } else {
            current
        };
        self.open_pick(purpose, start, None, w, cx)
    }
    pub(in crate::ui) fn choosing_save_path(&self, w: &Window) -> bool {
        self.tools.picker.as_ref().is_some_and(|p| {
            p.window == w.window_handle().window_id() && p.purpose == Pick::SaveField
        })
    }
    pub(in crate::ui) fn choose_save_path(
        &mut self,
        field: Entity<InputState>,
        base: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = typed(base, field.read(cx).value().as_ref());
        let dir = path.parent().unwrap_or(base).to_owned();
        self.open_pick(Pick::SaveField, dir, Some((field, path)), w, cx)
    }
    pub(super) fn open_pick(
        &mut self,
        purpose: Pick,
        location: PathBuf,
        target: Option<(Entity<InputState>, PathBuf)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.motion.stop();
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(purpose.hint())
                .context_menu(false)
        });
        cx.subscribe(&input, |s, f, event, cx| {
            if matches!(event, EditEvent::Change)
                && s.tools.picker.as_ref().is_some_and(|p| p.input == f)
            {
                if let Some(p) = &mut s.tools.picker {
                    p.typed = Arc::new(());
                    p.submit = None;
                }
                s.pick_filter(cx);
            }
        })
        .detach();
        let (return_field, current) = match target {
            Some((field, path)) => (Some(field), Some(path)),
            None => (
                None,
                match purpose {
                    Pick::Save(k, i) => Some(PathBuf::from(self.form_value(k, i, cx))),
                    _ => None,
                },
            ),
        };
        let filename = current.map(|value| {
            cx.new(|cx| {
                let mut field = InputState::new(w, cx)
                    .placeholder("File name")
                    .context_menu(false);
                field.set_value(
                    value
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string(),
                    w,
                    cx,
                );
                field
            })
        });
        self.tools.picker = Some(Picker {
            window: w.window_handle().window_id(),
            purpose,
            location: location.clone(),
            input,
            filename,
            return_field,
            all: Arc::default(),
            rows: vec![],
            selected: 0,
            handle: UniformListScrollHandle::new(),
            listing: Arc::new(()),
            filter: Arc::new(()),
            loading: false,
            pending: false,
            typed: Arc::new(()),
            submit: None,
            error: String::new(),
            back: vec![],
        });
        self.browse_pick(location, false, w, cx)
    }
    fn browse_pick(
        &mut self,
        dir: PathBuf,
        remember: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.tools.picker.as_mut() else {
            return;
        };
        self.motion.stop();
        if remember && p.location != dir {
            p.back.push(p.location.clone());
        }
        p.location = dir.clone();
        p.loading = true;
        p.pending = false;
        p.typed = Arc::new(());
        p.submit = None;
        p.error.clear();
        p.filter = Arc::new(());
        p.listing = Arc::new(());
        p.input.update(cx, |i, cx| {
            i.set_value("", w, cx);
            i.focus(w, cx)
        });
        let token = Arc::downgrade(&p.listing);
        let purpose = p.purpose;
        let index = self.tools.browse_index();
        let work = cx.background_executor().spawn(async move {
            let active = || token.strong_count() > 0;
            let result = if let Some(entries) = index.and_then(|table| {
                table.listing(&dir, usize::MAX, active, |name, dir, _, _, _, _| {
                    Candidate {
                        name: name.to_owned(),
                        dir,
                        allowed: dir || purpose.accepts(Path::new(name)),
                    }
                })
            }) {
                Ok(arrange(entries))
            } else {
                list(&dir, purpose, active)
            };
            (result, token)
        });
        cx.spawn(async move |view, cx| {
            let (result, ticket) = work.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let Some(p) = s.tools.picker.as_mut() else {
                    return;
                };
                p.loading = false;
                p.all = match result {
                    Ok(items) => items,
                    Err(e) => {
                        p.error = e.to_string();
                        Arc::default()
                    }
                };
                p.rows.clear();
                s.pick_filter(cx)
            });
        })
        .detach();
        cx.notify()
    }
    fn pick_filter(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.tools.picker.as_mut().filter(|p| !p.loading) else {
            return;
        };
        p.filter = Arc::new(());
        let token = Arc::downgrade(&p.filter);
        let items = p.all.clone();
        let query = p.input.read(cx).value().to_string();
        p.pending = true;
        let result = cx.background_executor().spawn(async move {
            let ids = filtered(&items, &query, || token.strong_count() > 0);
            (ids, token)
        });
        cx.spawn(async move |view, cx| {
            let (rows, ticket) = result.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let submit = view.update(cx, |s, cx| {
                let p = s.tools.picker.as_mut()?;
                p.rows = rows;
                p.pending = false;
                p.highlight(0);
                p.handle.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
                p.submit.take()
            });
            if let Ok(Some(handle)) = submit {
                let _ = handle.update(cx, |_, w, cx| {
                    let _ = view.update(cx, |s, cx| s.pick_enter(0, w, cx));
                });
            }
        })
        .detach();
        cx.notify();
    }
    pub(super) fn close_pick(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.motion.stop();
        if let Some(f) = self.tools.picker.take().and_then(|p| p.return_field) {
            f.update(cx, |i, cx| i.focus(w, cx));
        } else if self.tools.sheet.is_none() && self.workspace.active_here(w, Item::Tool(Windows)) {
            self.tools.focus(Windows, w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        cx.notify();
    }
    fn pick_path(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.tools.picker.as_ref() else {
            return;
        };
        let purpose = p.purpose;
        if let Some(f) = &p.return_field {
            let Some(name) = path.to_str() else {
                self.tools.picker.as_mut().unwrap().error =
                    "The destination must have a UTF-8 path".into();
                cx.notify();
                return;
            };
            f.update(cx, |i, cx| i.set_value(name.to_owned(), w, cx));
        }
        self.close_pick(w, cx);
        match purpose {
            Pick::Input(Media) => self.media_inspect(path, w, cx),
            Pick::Save(Media, 0) => self.media_output(path, w, cx),
            Pick::Input(Convert) => self.export_load(vec![path], w, cx),
            Pick::ModProgram => self.review_target(Some(path), w, cx),
            Pick::Input(Windows) => self.open_tool(Windows, Side::Tab, Some(path), w, cx),
            Pick::Folder(Windows, 0) => self.assign_prefix(&path, w, cx),
            Pick::Folder(k, n) | Pick::Save(k, n) => {
                if let Some(f) = self.tools.pages.get(&k).and_then(|p| p.fields.get(n)) {
                    f.update(cx, |i, cx| i.set_value(path.display().to_string(), w, cx));
                }
            }
            _ => {}
        }
        cx.notify();
    }
    fn pick_output(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self
            .tools
            .picker
            .as_mut()
            .filter(|p| p.purpose.output() && p.ready())
        else {
            return;
        };
        let mut path = p.location.clone();
        if let Some(field) = &p.filename {
            let value = field.read(cx).value();
            if value.is_empty()
                || matches!(value.as_ref(), "." | "..")
                || value.contains(['/', '\0'])
            {
                p.error = "Enter a file name without slashes".into();
                cx.notify();
                return;
            }
            path.push(value.as_ref());
        }
        self.pick_path(path, w, cx)
    }
    fn pick_enter(&mut self, pos: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.tools.picker.as_ref().filter(|p| p.ready()) else {
            return;
        };
        if let Some(e) = p.at(pos).filter(|e| e.allowed) {
            let next = p.location.join(&e.name);
            if e.dir {
                self.browse_pick(next, true, w, cx)
            } else {
                self.pick_path(next, w, cx)
            }
        }
    }
    fn pick_typed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.tools.picker.as_mut() else {
            return;
        };
        let raw = p.input.read(cx).value();
        let path = typed(&p.location, &raw);
        let purpose = p.purpose;
        p.typed = Arc::new(());
        p.submit = None;
        let ticket = Arc::downgrade(&p.typed);
        let handle = w.window_handle();
        let stat = cx
            .background_executor()
            .spawn(async move { (fs::symlink_metadata(&path), path) });
        cx.spawn(async move |view, cx| {
            let (stat, path) = stat.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| match stat {
                    Ok(m) if m.is_dir() => s.browse_pick(path, true, w, cx),
                    Ok(m) if m.is_file() && purpose.accepts(&path) => s.pick_path(path, w, cx),
                    other => {
                        if let Some(p) = s.tools.picker.as_mut() {
                            p.error = other.err().map_or_else(
                                || "Choose a supported file or folder".into(),
                                |e| e.to_string(),
                            );
                        }
                        cx.notify()
                    }
                });
            });
        })
        .detach();
    }
    pub(super) fn pick_key(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = self.tools.picker.as_mut() else {
            return false;
        };
        let naming = p
            .filename
            .as_ref()
            .is_some_and(|f| f.read(cx).focus_handle(cx).is_focused(w));
        let query = p.input.read(cx).value();
        match key {
            "escape" => {
                if query.is_empty() {
                    self.close_pick(w, cx);
                } else {
                    p.input.update(cx, |i, cx| i.set_value("", w, cx));
                }
            }
            "l" if m.control => {
                let path = p.location.display().to_string();
                p.input.update(cx, |i, cx| {
                    i.set_value(path, w, cx);
                    i.focus(w, cx);
                    i.select_all(w, cx)
                });
            }
            "tab" if p.filename.is_some() => {
                let field = if naming {
                    &p.input
                } else {
                    p.filename.as_ref().unwrap()
                };
                field.update(cx, |i, cx| i.focus(w, cx));
            }
            "enter" if p.purpose.output() && (m.control || naming) => self.pick_output(w, cx),
            _ if naming => return false,
            "backspace" if query.is_empty() => {
                if let Some(path) = p
                    .back
                    .pop()
                    .or_else(|| p.location.parent().map(Path::to_owned))
                {
                    self.browse_pick(path, false, w, cx);
                }
            }
            "up" if m.alt => {
                if let Some(path) = p.location.parent().map(Path::to_owned) {
                    self.browse_pick(path, true, w, cx);
                }
            }
            "up" | "down" => {
                let n = p.rows.len();
                if n > 0 {
                    let forward = key == "down";
                    if let Some(i) = (1..=n)
                        .map(|step| (p.selected + if forward { step } else { n - step }) % n)
                        .find(|&i| p.at(i).is_some_and(|c| c.allowed))
                    {
                        p.highlight(i);
                    }
                }
            }
            "enter" if query.contains('/') || matches!(query.as_ref(), "." | ".." | "~") => {
                self.pick_typed(w, cx)
            }
            "enter" if !p.ready() => p.submit = Some(w.window_handle()),
            "enter" => {
                let i = p.selected;
                self.pick_enter(i, w, cx)
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}

impl Browser {
    pub(super) fn pick_panel(&self, p: &Picker, w: &Window, cx: &Context<Self>) -> Div {
        let real = f32::from(content_bounds(w).size.width) / units(1.);
        let width = 636f32.min(real - 24.);
        let color = palette();
        let top = bar()
            .gap_2()
            .child(icon("search", 15., color.soft))
            .child(
                Input::new(&p.input)
                    .appearance(false)
                    .cleanable(true)
                    .flex_1(),
            )
            .child(
                glyph("cancel-pick", "x", "Close    Esc")
                    .on_activate(cx.listener(|s, _, w, cx| s.close_pick(w, cx))),
            );
        let mut crumbs = row()
            .flex_shrink_0()
            .h(dp(33.))
            .px_2()
            .gap_1()
            .overflow_hidden()
            .border_b_1()
            .border_color(rgb(color.line))
            .child(
                glyph("pick-home", "house", "Home")
                    .on_activate(cx.listener(|s, _, w, cx| s.browse_pick(home(), true, w, cx))),
            );
        if let Some(up) = p.location.parent() {
            let up = up.to_owned();
            crumbs = crumbs.child(
                glyph("pick-up", "arrow-up", "Parent folder    Alt+Up").on_activate(
                    cx.listener(move |s, _, w, cx| s.browse_pick(up.clone(), true, w, cx)),
                ),
            );
        }
        let mut chain = p
            .location
            .ancestors()
            .take(if width < 460. { 2 } else { 4 })
            .collect::<Vec<_>>();
        chain.reverse();
        let limit = ((width - 100.) / chain.len().max(1) as f32 - 18.).max(35.);
        for (i, path) in chain.into_iter().enumerate() {
            let dir = path.to_owned();
            let full = path.display().to_string();
            crumbs = crumbs
                .when(i > 0, |d| d.child(icon("chevron-right", 12., color.soft)))
                .child(
                    action(
                        ("picker-crumb", i),
                        path.file_name()
                            .map_or("/".into(), |s| s.to_string_lossy().into_owned()),
                        false,
                    )
                    .max_w(dp(limit))
                    .px_1()
                    .truncate()
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                    })
                    .on_activate(
                        cx.listener(move |s, _, w, cx| s.browse_pick(dir.clone(), true, w, cx)),
                    ),
                );
        }
        let mut view = col().child(top).child(crumbs);
        if p.rows.is_empty() {
            view = view.child(col().flex_1().items_center().justify_center().child(small(
                if p.loading {
                    "Reading folder…"
                } else if !p.error.is_empty() {
                    "Folder unavailable"
                } else if p.all.is_empty() {
                    "Empty folder"
                } else {
                    "No matches"
                },
            )));
        } else {
            let entity = cx.weak_entity();
            let list = uniform_list("action-choose-list", p.rows.len(), move |range, _, cx| {
                entity
                    .update(cx, |s, cx| {
                        let Some(p) = s.tools.picker.as_ref() else {
                            return vec![];
                        };
                        range
                            .filter_map(|i| {
                                let item = p.at(i)?;
                                let name = item.name.to_string_lossy();
                                let draft = Entry::draft(&p.location, &name, item.dir);
                                let active = item.allowed && i == p.selected;
                                Some(
                                    row()
                                        .id(("choose-item", i))
                                        .h(dp(29.))
                                        .px_2()
                                        .gap_2()
                                        .w_full()
                                        .rounded(dp(4.))
                                        .when(!item.allowed, |d| d.opacity(0.4))
                                        .when(active, |d| d.bg(s.tint()))
                                        .when(item.allowed, |d| {
                                            d.cursor_pointer()
                                                .hover(|d| d.bg(rgb(color.hover)))
                                                .on_activate(cx.listener(move |s, _, w, cx| {
                                                    s.pick_enter(i, w, cx)
                                                }))
                                        })
                                        .child(s.file_icon(&draft, 17.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(name.into_owned()),
                                        )
                                        .when(item.dir, |d| {
                                            d.child(icon("chevron-right", 13., color.soft))
                                        })
                                        .when(!item.dir && item.allowed, |d| {
                                            d.child(small(draft.ext.to_uppercase()))
                                        })
                                        .into_any_element(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .track_scroll(&p.handle)
            .size_full();
            view = view.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .m_1()
                    .overflow_hidden()
                    .when(p.loading, |d| d.opacity(0.45))
                    .child(self.list_view(Surface::Picker, &p.handle, list, cx))
                    .child(Scrollbar::vertical(&p.handle).id("choose-scroll")),
            );
        }
        if !p.error.is_empty() {
            view = view.child(
                small(p.error.clone())
                    .text_color(rgb(0xde825e))
                    .px_3()
                    .py_1()
                    .flex_shrink_0(),
            );
        }
        let mut bottom = row()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(color.line))
            .h(dp(39.))
            .gap_2()
            .px_2();
        if let Some(filename) = &p.filename {
            bottom = bottom.child(icon("file", 15., color.soft)).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(dp(28.))
                    .bg(rgb(color.bar))
                    .rounded(dp(4.))
                    .child(Input::new(filename).appearance(false)),
            );
        } else {
            bottom = bottom.child(
                small(p.location.display().to_string())
                    .flex_1()
                    .text_ellipsis_start(),
            );
        }
        let choose = p.purpose.output();
        let enabled = p.ready() && (choose || p.at(p.selected).is_some_and(|e| e.allowed));
        bottom = bottom.child(
            primary_button(
                "choose-accept",
                if p.filename.is_some() {
                    "Use name"
                } else if choose {
                    "Choose folder"
                } else {
                    "Open"
                },
                enabled,
            )
            .when(enabled, |d| {
                d.on_activate(cx.listener(move |s, _, w, cx| {
                    if choose {
                        s.pick_output(w, cx);
                    } else if let Some(i) = s.tools.picker.as_ref().map(|p| p.selected) {
                        s.pick_enter(i, w, cx);
                    }
                }))
            }),
        );
        self.sheet_frame(w, cx, width, 477., view.child(bottom))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn picker_shows_other_files_but_never_accepts_them_or_symlinks() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::create_dir(root.join("Nested"))?;
        for file in [
            "setup.EXE",
            "setup.exe.log",
            "Windows.iso.xz",
            "Setup.txt",
            "data.csv",
        ] {
            fs::write(root.join(file), "")?;
        }
        std::os::unix::fs::symlink("setup.EXE", root.join("link.exe"))?;
        for (intent, matched) in [
            (Pick::Input(Windows), "setup.EXE"),
            (Pick::Input(Media), "Windows.iso.xz"),
            (Pick::Folder(Windows, 0), "Nested"),
        ] {
            let all = list(root, intent, || true)?;
            assert_eq!(all.len(), 7);
            assert_eq!(
                all.iter().filter(|i| i.allowed).count(),
                if intent.output() { 1 } else { 2 }
            );
            assert!(all.iter().any(|i| i.name == matched && i.allowed));
            if intent == Pick::Input(Windows) {
                let hits = filtered(&all, "stp", || true);
                assert_eq!(all[hits[0]].name, "setup.EXE");
            }
        }
        assert_eq!(
            typed(&root.join("Nested"), "../data.csv"),
            root.join("data.csv")
        );
        Ok(())
    }
}
