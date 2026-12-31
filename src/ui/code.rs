use super::*;
use crate::{
    checks::Check,
    code_io::{self, Method},
};
use gpui::component::input::{
    Editor, EditorState, GutterStyle, TextDecoration, TextDecorationCollection,
};
use zeroize::Zeroizing;
mod vim;

#[derive(Clone, Copy, PartialEq)]
enum Prompt {
    Path,
    Password,
    Discard,
}
pub(crate) struct Draft {
    path: PathBuf,
    version: code_io::Version,
    format: code_io::Format,
    input: Entity<EditorState>,
    saved: SharedString,
    was_pinned: bool,
    prompt: Option<Prompt>,
    field: Option<Entity<InputState>>,
    note: String,
    error: bool,
    busy: bool,
    check: Option<Check>,
    revision: u64,
    modified: bool,
    coloring: Arc<()>,
    styles: TextDecorationCollection,
    language: String,
    vim: Option<vim::Vim>,
    close_after: bool,
}
impl Draft {
    fn dirty(&self, cx: &App) -> bool {
        self.input.read(cx).text() != self.saved.as_ref()
    }
    fn focus(&self, w: &mut Window, cx: &mut App) {
        self.input.read(cx).focus_handle(cx).focus(w, cx)
    }
    fn notify(&mut self, note: impl Into<String>, error: bool) {
        self.note = note.into();
        self.error = error;
    }
}
fn action(id: &'static str, title: impl Into<SharedString>) -> Stateful<Div> {
    button(id)
        .w_auto()
        .px_2()
        .text_size(text_dp(12.))
        .child(title.into())
}
impl Browser {
    pub fn start_code(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.code.is_some() {
            return;
        }
        let Some(entry) = self
            .pinned
            .as_ref()
            .or_else(|| self.source_tab().previewed(&self.peek))
            .filter(|e| {
                self.archives.member(&e.path).is_none()
                    && e.regular
                    && !e.link
                    && !media::archive(&e.ext)
                    && !media::office(&e.ext)
            })
            .cloned()
        else {
            return;
        };
        let Some(doc) = self.text.document() else {
            return;
        };
        let language = doc.language.clone();
        let path = entry.path.clone();
        let window = w.window_handle();
        let task = cx
            .background_executor()
            .spawn(async move { code_io::open(&path) });
        cx.spawn(async move |view, cx| {
            let data = task.await;
            let _ = window.update(cx, |_, w, cx| {
                view.update(cx, |s, cx| {
                    if s.code.is_some()
                        || s.inspector_dir.is_none()
                        || s.dialog.is_some()
                        || !s
                            .pinned
                            .as_ref()
                            .or_else(|| s.source_tab().previewed(&s.peek))
                            .is_some_and(|e| e.path == entry.path)
                    {
                        return;
                    }
                    let data = match data {
                        Ok(d) => d,
                        Err(e) => {
                            s.message = e.to_string();
                            cx.notify();
                            return;
                        }
                    };
                    let check = Check::detect(&entry.path, &data.text);
                    let saved: SharedString = data.text.into();
                    let input = cx.new(|cx| {
                        EditorState::new(w, cx)
                            .line_number(true)
                            .soft_wrap(false)
                            .scroll_bounce(true)
                            .context_menu(false)
                            .default_value(saved.clone())
                    });
                    let styles =
                        input.update(cx, |ed, cx| ed.create_decorations_collection(vec![], cx));
                    cx.subscribe(&input, |s, input, event: &EditEvent, cx| {
                        if matches!(event, EditEvent::Change)
                            && let Some(d) = s.code.as_mut().filter(|d| d.input == input)
                        {
                            d.revision += 1;
                            d.modified = d.dirty(cx);
                            if !d.busy {
                                d.note.clear();
                            }
                            s.color_code(cx);
                            cx.notify();
                        }
                    })
                    .detach();
                    let was_pinned = s.pinned.is_some();
                    let path = entry.path.clone();
                    s.pinned = Some(entry);
                    s.strip_visible = false;
                    s.text.selection = None;
                    input.read(cx).focus_handle(cx).focus(w, cx);
                    s.code = Some(Draft {
                        path,
                        version: data.version,
                        format: data.format,
                        input,
                        saved,
                        was_pinned,
                        prompt: None,
                        field: None,
                        note: String::new(),
                        error: false,
                        busy: false,
                        check,
                        revision: 0,
                        modified: false,
                        coloring: Arc::new(()),
                        styles,
                        language,
                        vim: s.settings.vim.then(vim::Vim::default),
                        close_after: false,
                    });
                    s.color_code(cx);
                    cx.notify();
                })
            });
        })
        .detach();
    }
    pub fn refresh_code_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.code {
            d.vim = self.settings.vim.then(vim::Vim::default);
            cx.notify()
        }
    }
    pub fn color_code(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.code else {
            return;
        };
        d.coloring = Arc::new(());
        let weak = Arc::downgrade(&d.coloring);
        let lang = d.language.clone();
        let scheme = text::scheme(&self.settings.syntax_theme).0;
        let rope = d.input.read(cx).text().clone();
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            if weak.strong_count() == 0 {
                return;
            }
            let token = weak.clone();
            let spans = cx
                .background_executor()
                .spawn(async move {
                    text::edit_colors(&lang, scheme, &rope.to_string(), || {
                        token.strong_count() > 0
                    })
                })
                .await;
            if weak.strong_count() > 0 {
                let _ = view.update(cx, |s, cx| {
                    if let Some(d) = &s.code {
                        d.styles.set(
                            spans
                                .into_iter()
                                .map(|(r, c)| {
                                    TextDecoration::new(
                                        r,
                                        HighlightStyle {
                                            color: Some(rgb(c).into()),
                                            ..Default::default()
                                        },
                                    )
                                })
                                .collect(),
                            cx,
                        )
                    }
                });
            }
        })
        .detach();
    }
    pub fn code_guard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = &mut self.code else {
            return false;
        };
        if d.busy {
            return true;
        }
        if !d.dirty(cx) {
            return false;
        }
        d.prompt = Some(Prompt::Discard);
        d.field = None;
        self.workspace.select(Item::Preview);
        cx.notify();
        true
    }
    pub fn end_code(&mut self, discard: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.code.as_ref().is_some_and(|d| d.busy) || (!discard && self.code_guard(cx)) {
            return;
        }
        let Some(d) = self.code.take() else {
            return;
        };
        if !d.was_pinned
            && self
                .source_tab()
                .previewed(&self.peek)
                .is_some_and(|e| e.path == d.path)
        {
            self.pinned = None;
        }
        self.preview_focus.focus(w, cx);
        cx.notify();
    }
    fn prompt_code(&mut self, kind: Prompt, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.code else {
            return;
        };
        if d.busy {
            return;
        }
        d.prompt = Some(kind);
        let field = cx.new(|cx| {
            let mut input = InputState::new(w, cx)
                .context_menu(false)
                .masked(kind == Prompt::Password);
            if kind == Prompt::Path {
                let parent = if d.error {
                    home()
                } else {
                    d.path.parent().map(PathBuf::from).unwrap_or_else(home)
                };
                let name = d.path.file_stem().unwrap_or_default().to_string_lossy();
                let ext = d
                    .path
                    .extension()
                    .map(|e| format!(".{}", e.to_string_lossy()))
                    .unwrap_or_default();
                input.set_value(
                    parent
                        .join(format!("{name} copy{ext}"))
                        .display()
                        .to_string(),
                    w,
                    cx,
                );
                input.select_all(w, cx);
            } else {
                input.set_placeholder("sudo password", w, cx);
            }
            input.focus(w, cx);
            input
        });
        d.field = Some(field);
        cx.notify();
    }
    fn cancel_code(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = &mut self.code {
            d.prompt = None;
            d.field = None;
            d.close_after = false;
            d.focus(w, cx);
            cx.notify();
        }
    }
    fn submit_code(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.code else {
            return;
        };
        match d.prompt {
            Some(Prompt::Path) => {
                let Some(input) = &d.field else {
                    return;
                };
                let name = input.read(cx).value();
                if name.is_empty() {
                    return;
                }
                let path = if let Some(name) = name.strip_prefix("~/") {
                    home().join(name)
                } else {
                    d.path.parent().unwrap().join(name.as_ref())
                };
                if path == d.path {
                    d.notify("Choose a different file name", true);
                    cx.notify();
                    return;
                }
                self.save_code(Some(path), Method::Normal, w, cx);
            }
            Some(Prompt::Password) => {
                let Some(input) = d.field.take() else {
                    return;
                };
                let pass = Zeroizing::new(input.read(cx).value().to_string());
                self.save_code(None, Method::Sudo(pass), w, cx);
            }
            Some(Prompt::Discard) => {
                d.close_after = true;
                self.save_code(None, Method::Normal, w, cx);
            }
            _ => (),
        }
    }
    fn save_code(
        &mut self,
        dst: Option<PathBuf>,
        method: Method,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = &mut self.code else {
            return;
        };
        if d.busy {
            return;
        }
        let path = dst.unwrap_or_else(|| d.path.clone());
        let version = (path == d.path).then_some(d.version);
        let format = d.format;
        let snapshot = d.input.read(cx).value();
        let text = snapshot.clone();
        let local = admin::local(&path, &self.mounts);
        let sudo = matches!(method, Method::Sudo(_));
        d.prompt = None;
        d.field = None;
        d.busy = true;
        d.notify("Saving…", false);
        d.focus(w, cx);
        cx.notify();
        let window = w.window_handle();
        let task = cx.background_executor().spawn(async move {
            let mut result = code_io::save(&path, version, format, &text, method);
            let blocked =
                version.is_some() && !sudo && local && result.as_ref().is_err_and(admin::denied);
            if blocked {
                result = code_io::save(&path, version, format, &text, Method::Polkit);
            }
            let offer = blocked && result.is_err();
            let result = result.map(|v| (v, Entry::read(path)));
            (result, offer)
        });
        cx.spawn(async move |view, cx| {
            let (result, offer) = task.await;
            let _ = view.update(cx, |s, cx| {
                let Some(d) = &mut s.code else {
                    return;
                };
                d.busy = false;
                match result {
                    Ok((version, entry)) => {
                        d.version = version;
                        d.saved = snapshot;
                        d.path = entry.path.clone();
                        d.check = Check::detect(&d.path, &d.saved);
                        d.modified = d.dirty(cx);
                        d.notify(
                            if d.modified {
                                "Saved earlier edits · New changes pending"
                            } else {
                                "Saved"
                            },
                            false,
                        );
                        let lang = &text::syntax(&d.path, &d.saved).name;
                        let recolor = d.language != *lang;
                        d.language.clone_from(lang);
                        s.pinned = Some(entry);
                        let close = d.close_after && !d.modified;
                        d.close_after = false;
                        if recolor && !close {
                            s.color_code(cx);
                        }
                        if close {
                            let weak = cx.weak_entity();
                            cx.defer(move |cx| {
                                let _ = window.update(cx, |_, w, cx| {
                                    weak.update(cx, |s, cx| s.end_code(false, w, cx))
                                });
                            });
                        }
                    }
                    Err(e) => {
                        d.notify(format!("{e:#}"), true);
                        let kind = if offer {
                            Prompt::Password
                        } else {
                            Prompt::Path
                        };
                        let weak = cx.weak_entity();
                        cx.defer(move |cx| {
                            let _ = window.update(cx, |_, w, cx| {
                                weak.update(cx, |s, cx| s.prompt_code(kind, w, cx))
                            });
                        });
                    }
                }
                cx.notify()
            });
        })
        .detach();
    }
    fn check_code(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.code else {
            return;
        };
        let Some(check) = d.check else {
            return;
        };
        let input = d.input.clone();
        let rev = d.revision;
        let path = d.path.clone();
        let value = input.read(cx).value();
        d.notify("Checking…", false);
        d.focus(w, cx);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { checks::draft(check, &path, &value) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                if let Some(d) = s.code.as_mut().filter(|d| {
                    d.input == input && d.revision == rev && !d.busy && d.check == Some(check)
                }) {
                    match result {
                        Ok(msg) => d.notify(msg, false),
                        Err(e) => d.notify(format!("{e:#}"), true),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
impl Browser {
    pub fn code_keys(
        &mut self,
        e: &KeystrokeEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        if self.dialog.is_some()
            || (!self.workspace.active_here(w, Item::Preview)
                && self.workspace.full_window != Some(w.window_handle().window_id()))
            || (self.term_focus.is_focused(w)
                && !self.code.as_ref().is_some_and(|d| d.prompt.is_some()))
        {
            return false;
        }
        if self.code.is_none() {
            if m.control
                && key == "e"
                && self.inspector_dir.is_some()
                && self.text.document().is_some()
            {
                self.start_code(w, cx);
                cx.stop_propagation();
                w.prevent_default();
                return true;
            }
            return false;
        }
        let d = self.code.as_ref().unwrap();
        if d.prompt.is_some() {
            match key {
                "escape" => self.cancel_code(w, cx),
                "enter" if d.prompt != Some(Prompt::Discard) || m.control => {
                    self.submit_code(w, cx)
                }
                _ if let Some(field) = &d.field => {
                    if field.read(cx).focus_handle(cx).is_focused(w) {
                        return true;
                    }
                    field.read(cx).focus_handle(cx).focus(w, cx);
                }
                _ => (),
            }
        } else if !d.input.read(cx).focus_handle(cx).is_focused(w)
            && !self.preview_focus.is_focused(w)
        {
            return false;
        } else if m.control && key == "," {
            self.run(Settings, w, cx)
        } else if m.control && key == "s" {
            if m.shift {
                self.prompt_code(Prompt::Path, w, cx)
            } else {
                self.save_code(None, Method::Normal, w, cx)
            }
        } else if m.control && key == "w" {
            self.end_code(false, w, cx)
        } else if key == "f11" {
            self.toggle_full(w, cx);
            if let Some(d) = &self.code {
                d.focus(w, cx);
            }
        } else if m.control && key == "enter" {
            self.check_code(w, cx)
        } else if d.vim.is_some() {
            if !self.vim_key(&e.keystroke, w, cx) {
                return true;
            }
        } else if key == "escape" {
            self.end_code(false, w, cx)
        } else {
            return true;
        }
        cx.stop_propagation();
        w.prevent_default();
        true
    }
    pub(super) fn code_panel(&self, panel: Div, w: &Window, cx: &Context<Self>) -> Div {
        let d = self.code.as_ref().unwrap();
        let p = palette();
        let dirty = d.modified;
        let mut header = navigation()
            .px_1()
            .gap_1()
            .child(action("code-done", "Done").on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.end_code(false, w, cx)),
            ))
            .child(small(if dirty { "Modified" } else { "" }).flex_1());
        if !d.busy {
            header = header
                .child(
                    action("code-as", "Save as…")
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("Save as    Ctrl+Shift+S")
                                .build(w, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, cx| s.prompt_code(Prompt::Path, w, cx)),
                        ),
                )
                .child(
                    action("code-save", "Save")
                        .h(dp(23.))
                        .bg(rgb(self.accent()))
                        .text_color(rgb(0xffffff))
                        .hover(|x| x.opacity(0.85))
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new("Save    Ctrl+S").build(w, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, cx| s.save_code(None, Method::Normal, w, cx)),
                        ),
                );
        }
        let scheme = self.text.document().map(|doc| syntax_palette(doc.palette));
        let body = Editor::new(&d.input)
            .appearance(false)
            .bordered(false)
            .font(self.fonts().mono_font(w))
            .text_size(dp(self.fonts().monospace_size))
            .h(relative(1.))
            .when_some(scheme, |x, colors| {
                x.text_color(rgb(colors.fg))
                    .when(!effects::translucent() || colors.bg != palette().bg, |d| {
                        d.bg(rgb(colors.bg))
                    })
                    .gutter_style(
                        GutterStyle::default()
                            .with_line_number_color(rgb(colors.gutter).into())
                            .with_active_line_number_color(rgb(colors.fg).into()),
                    )
            });
        let mut panel = panel
            .child(header)
            .child(div().min_h_0().flex_1().overflow_hidden().child(body));
        if !d.note.is_empty() {
            let note = d.note.clone();
            panel = panel.child(
                div()
                    .id("code-note")
                    .px_2()
                    .py_1()
                    .text_size(text_dp(12.))
                    .max_h(dp(90.))
                    .overflow_y_scroll()
                    .text_color(rgb(if d.error {
                        if p.light { 0x972118 } else { 0xff9788 }
                    } else {
                        p.soft
                    }))
                    .child(note.clone())
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(note.clone()))
                    }),
            );
        }
        let pos = d.input.read(cx).cursor_position();
        let mut bar = footer().px_2().gap_2();
        if let Some(v) = &d.vim {
            bar = bar.child(
                small(v.status())
                    .text_color(rgb(p.text))
                    .font(self.fonts().mono_font(w)),
            );
        }
        bar = bar.child(
            small(format!(
                "{}  ·  {}:{}",
                d.language,
                pos.line + 1,
                pos.character + 1
            ))
            .flex_1(),
        );
        if let Some(check) = d.check {
            bar = bar.child(
                action("code-check", format!("Check {}", check.label()))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Check draft    Ctrl+Enter")
                            .build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.check_code(w, cx)),
                    ),
            );
        }
        panel.child(bar)
    }
    pub(super) fn code_prompt(&self, root: Div, w: &Window, cx: &Context<Self>) -> Div {
        let Some(d) = &self.code else {
            return root;
        };
        let Some(prompt) = d.prompt else {
            return root;
        };
        if !self.workspace.active_here(w, Item::Preview)
            && self.workspace.full_window != Some(w.window_handle().window_id())
        {
            return root;
        }
        let (title, submit) = match prompt {
            Prompt::Path => ("Save as a new file", "Save as"),
            Prompt::Password => ("Authorize with sudoedit", "Authorize"),
            Prompt::Discard => ("Save changes?", "Save"),
        };
        let p = palette();
        let mut panel = col()
            .rounded_md()
            .bg(effects::menu(p.side))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .w(dp(480.))
            .max_w(relative(0.92))
            .overflow_hidden()
            .child(
                strip()
                    .px_3()
                    .gap_2()
                    .child(icon(
                        if prompt == Prompt::Password {
                            "shield-lock"
                        } else {
                            "file-document"
                        },
                        16.,
                        p.soft,
                    ))
                    .child(title),
            )
            .child(small(d.path.display().to_string()).px_3().my_2());
        if prompt != Prompt::Discard && d.error {
            panel = panel.child(
                div()
                    .px_3()
                    .pb_2()
                    .text_size(text_dp(12.))
                    .child(d.note.clone()),
            );
        }
        if let Some(input) = &d.field {
            panel = panel.child(div().px_2().pb_2().child(Input::new(input)));
        }
        let mut bar = row()
            .justify_end()
            .p_2()
            .gap_2()
            .border_t_1()
            .border_color(rgb(p.line));
        if prompt == Prompt::Discard {
            bar = bar
                .child(
                    action("code-discard", "Discard")
                        .text_color(rgb(if p.light { 0x972118 } else { 0xff9788 }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, w, cx| s.end_code(true, w, cx)),
                        ),
                )
                .child(div().flex_1());
        }
        if prompt == Prompt::Password {
            bar = bar
                .child(action("code-elsewhere", "Save as…").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, w, cx| s.prompt_code(Prompt::Path, w, cx)),
                ))
                .child(div().flex_1());
        }
        bar = bar
            .child(action("code-cancel", "Cancel").on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.cancel_code(w, cx)),
            ))
            .child(
                action("code-submit", submit)
                    .bg(rgb(self.accent()))
                    .text_color(rgb(0xffffff))
                    .hover(|d| d.opacity(0.85))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, w, cx| s.submit_code(w, cx)),
                    ),
            );
        root.child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .map(|d| effects::overlay(d, 0x00000066))
                .flex()
                .items_center()
                .justify_center()
                .child(panel.child(bar)),
        )
    }
}
