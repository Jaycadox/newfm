use super::*;
use crate::{
    properties::{self, Changes, Info as Metadata, Launch},
    terminal::ProgramTerminal,
};
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Access,
    Launch,
    Details,
}

pub(crate) struct Panel {
    title: String,
    location: PathBuf,
    info: Option<Arc<Metadata>>,
    changes: Changes,
    page: Page,
    octal: Entity<InputState>,
    args: Entity<InputState>,
    cwd: Entity<InputState>,
    terminal: Option<ProgramTerminal>,
    scroll: ScrollHandle,
    error: String,
    saving: bool,
    queried: bool,
    description: Option<String>,
}

impl Panel {
    fn reset(&mut self, w: &mut Window, cx: &mut Context<Browser>) {
        self.changes = Changes::default();
        self.octal.update(cx, |s, cx| s.set_value("", w, cx));
        self.error.clear();
        let Some(profile) = self.info.as_ref().and_then(|v| v.launch.as_ref()) else {
            return;
        };
        self.terminal = profile.terminal;
        self.args
            .update(cx, |s, cx| s.set_value(profile.arguments.clone(), w, cx));
        self.cwd
            .update(cx, |s, cx| s.set_value(profile.directory.clone(), w, cx));
    }
    fn effective(&self, cx: &App) -> Changes {
        let mut changes = self.changes;
        if let Some(mode) = properties::octal(&self.octal.read(cx).value()) {
            changes.set(0o777, mode);
        }
        changes
    }
    fn edit(&mut self, mask: u32, bits: u32, w: &mut Window, cx: &mut Context<Browser>) {
        self.changes = self.effective(cx);
        self.changes.set(mask, bits);
        self.octal
            .update(cx, |field, cx| field.set_value("", w, cx));
        self.error.clear();
    }
    fn valid_mode(&self, cx: &App) -> bool {
        let text = self.octal.read(cx).value();
        text.is_empty() || properties::octal(&text).is_some()
    }
    fn launch(&self, cx: &App) -> Option<Launch> {
        self.info.as_ref()?.launch.as_ref().map(|_| Launch {
            arguments: self.args.read(cx).value().to_string(),
            directory: self.cwd.read(cx).value().to_string(),
            terminal: self.terminal,
        })
    }
}

fn line() -> Div {
    row().h(dp(34.)).flex_shrink_0().gap_2().px_2()
}
fn command(id: impl Into<ElementId>, text: &'static str) -> Stateful<Div> {
    button(id)
        .w_auto()
        .px_2()
        .text_size(text_dp(12.))
        .child(text)
}

impl Browser {
    pub fn show_properties(&mut self, paths: Vec<PathBuf>, w: &mut Window, cx: &mut Context<Self>) {
        self.popup(Properties, String::new(), w, cx);
        let field = |hint: &'static str, w: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = InputState::new(w, cx);
                input.set_placeholder(hint, w, cx);
                input
            })
        };
        let location = if paths.len() == 1 {
            paths[0].clone()
        } else {
            self.tab().path.clone()
        };
        let args = field("Example: --profile \"Work files\" --verbose", w, cx);
        let key = args.entity_id();
        let octal = field("e.g. 755", w, cx);
        cx.subscribe_in(&octal, w, |s, input, event, _, cx| {
            if matches!(event, EditEvent::Change)
                && let Some(p) = &mut s.properties
                && p.octal.entity_id() == input.entity_id()
            {
                cx.notify();
            }
        })
        .detach();
        self.properties = Some(Panel {
            title: if paths.len() == 1 {
                label(&location)
            } else {
                format!("{} items", paths.len())
            },
            location,
            octal,
            args,
            cwd: field("Program folder", w, cx),
            terminal: None,
            scroll: ScrollHandle::new(),
            info: None,
            changes: Changes::default(),
            page: Page::Access,
            error: String::new(),
            saving: false,
            queried: false,
            description: None,
        });
        let window = w.window_handle();
        let task = cx
            .background_executor()
            .spawn(async move { properties::load(paths) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = window.update(cx, |_, w, cx| {
                view.update(cx, |s, cx| {
                    let Some(panel) = s.properties.as_mut().filter(|p| p.args.entity_id() == key)
                    else {
                        return;
                    };
                    match result {
                        Ok(info) => {
                            if !info.editable {
                                panel.page = Page::Details;
                            }
                            panel.info = Some(Arc::new(info));
                            panel.reset(w, cx);
                            s.identify_details(cx);
                        }
                        Err(e) => panel.error = format!("{e:#}"),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }
    fn identify_details(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self
            .properties
            .as_mut()
            .filter(|p| p.page == Page::Details && !p.queried)
        else {
            return;
        };
        let Some(info) = &panel.info else {
            return;
        };
        let [target] = info.targets.as_slice() else {
            return;
        };
        if !target.meta.is_file() {
            return;
        }
        panel.queried = true;
        let key = panel.args.entity_id();
        let path = target.path.clone();
        let stamp = files::stamp(&target.meta);
        let task = cx
            .background_executor()
            .spawn(async move { executable::describe(&path, stamp) });
        cx.spawn(async move |view, cx| {
            if let Some(description) = task.await {
                let _ = view.update(cx, |s, cx| {
                    if let Some(panel) = s.properties.as_mut().filter(|p| p.args.entity_id() == key)
                    {
                        panel.description = Some(description);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
    pub fn apply_properties(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.properties.as_mut().filter(|p| !p.saving) else {
            return;
        };
        let Some(info) = panel
            .info
            .clone()
            .filter(|i| i.editable || i.launch.is_some())
        else {
            return;
        };
        if !panel.valid_mode(cx) {
            return;
        }
        let launch = panel.launch(cx);
        let changes = panel.effective(cx);
        let key = panel.args.entity_id();
        panel.saving = true;
        panel.error.clear();
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = properties::apply(&info, changes, launch);
            (result, info)
        });
        cx.spawn(async move |view, cx| {
            let (res, info) = task.await;
            let _ = view.update(cx, |s, cx| {
                let parents: HashSet<_> = info
                    .targets
                    .iter()
                    .filter_map(|t| t.path.parent())
                    .collect();
                s.cache.retain(|c| !parents.contains(c.path.as_path()));
                s.warm
                    .folders
                    .retain(|c| !parents.contains(c.path.as_path()));
                for i in 0..s.panes.len() {
                    if parents.contains(s.panes[i].tab().path.as_path()) {
                        s.load(i, true, cx);
                    }
                }
                if s.folder_preview
                    .as_ref()
                    .is_some_and(|t| parents.contains(t.path.as_path()))
                {
                    s.load_target(None, true, cx);
                }
                if let Some(p) = s.properties.as_mut().filter(|p| p.args.entity_id() == key) {
                    p.saving = false;
                    match res {
                        Ok(()) => {
                            s.properties = None;
                            s.dialog = None;
                            s.motion.stop();
                            if let Some(id) = s.workspace.input_window {
                                let focus = s.focus.clone();
                                cx.defer(move |cx| {
                                    if let Some(handle) =
                                        cx.windows().into_iter().find(|h| h.window_id() == id)
                                    {
                                        let _ = handle.update(cx, |_, w, cx| focus.focus(w, cx));
                                    }
                                });
                            }
                        }
                        Err(e) => p.error = format!("{e:#}"),
                    }
                } else if let Err(e) = res {
                    s.message = format!("{e:#}");
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn property_panel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let Some(p) = self.properties.as_ref() else {
            return div();
        };
        let theme = palette();
        let path = p.location.display().to_string();
        let mut shell = col()
            .w(dp(544.))
            .max_w(relative(0.95))
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(theme.line))
            .bg(effects::menu(theme.side))
            .on_mouse_down_out(cx.listener(|s, _, w, cx| s.dismiss(w, cx)))
            .child(
                row()
                    .px_3()
                    .gap_2()
                    .h(dp(52.))
                    .flex_shrink_0()
                    .child(icon("file-cog", 19., theme.soft))
                    .child(
                        col()
                            .flex_1()
                            .child(div().truncate().child(p.title.clone()))
                            .child(small(path.clone())),
                    )
                    .child(
                        button("copy-prop-path")
                            .child(icon("copy", 15., theme.soft))
                            .tooltip(|w, cx| {
                                gpui::component::tooltip::Tooltip::new("Copy path").build(w, cx)
                            })
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
                            }),
                    )
                    .child(
                        button("close-props")
                            .child(icon("x", 15., theme.soft))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|s, _, w, cx| s.dismiss(w, cx)),
                            ),
                    ),
            );
        if let Some(info) = &p.info {
            let mut tabs = line().items_end().gap_1();
            for (index, (page, name)) in [
                (Page::Access, "Access"),
                (Page::Launch, "Launch"),
                (Page::Details, "Details"),
            ]
            .into_iter()
            .enumerate()
            {
                if page == Page::Launch && info.launch.is_none() {
                    continue;
                }
                tabs = tabs.child(
                    view_tab(
                        ("property-page", index),
                        name,
                        ["shield-lock", "rocket-launch", "file-text"][index],
                        p.page == page,
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, w, cx| {
                            s.focus.focus(w, cx);
                            if let Some(p) = &mut s.properties {
                                p.page = page;
                                p.scroll = ScrollHandle::new();
                            }
                            s.identify_details(cx);
                            cx.notify();
                        }),
                    ),
                );
            }
            let edits = p.effective(cx);
            let all = edits.apply(info.all);
            let any = edits.apply(info.any);
            let mode = if all == any {
                format!("{all:04o}")
            } else {
                "Mixed".into()
            };
            shell = shell.child(
                tabs.child(div().flex_1())
                    .child(small(mode).pr_2().pb_1().font(self.fonts().mono_font(w))),
            );
            let mut body = col()
                .id("property-body")
                .p_2()
                .bg(rgb(theme.bg))
                .h(px((f32::from(content_bounds(w).size.height) - units(184.))
                    .clamp(units(44.), units(300.))))
                .track_scroll(&p.scroll)
                .overflow_y_scroll();
            match p.page {
                Page::Access => {
                    let folders = info.folders == info.targets.len();
                    let mixed_types = info.folders > 0 && !folders;
                    let execute = if folders { "Enter" } else { "Execute" };
                    let mut header = line().child(small("Permissions").flex_1());
                    for title in ["Read", "Write", execute] {
                        header = header.child(small(title).w(relative(0.17)).text_center())
                    }
                    body = body.child(header);
                    for (i, (title, who)) in [
                        ("Owner", info.owner.as_str()),
                        ("Group", info.group.as_str()),
                        ("Others", ""),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let mut r = line()
                            .h(dp(38.))
                            .border_t_1()
                            .border_color(rgb(theme.row_line))
                            .child(
                                row()
                                    .gap_2()
                                    .flex_1()
                                    .child(title)
                                    .child(small(who.to_string())),
                            );
                        for j in 0..3 {
                            let bit = 0o400 >> (i * 3 + j);
                            let on = all & bit != 0;
                            let mixed = !on && any & bit != 0;
                            let mark = row()
                                .size(dp(16.))
                                .justify_center()
                                .rounded(dp(3.))
                                .border_1()
                                .border_color(rgb(theme.soft))
                                .when(on || mixed, |d| {
                                    d.bg(rgb(self.accent()))
                                        .border_color(rgb(self.accent()))
                                        .child(icon(
                                            if mixed { "minus" } else { "check" },
                                            13.,
                                            0xffffff,
                                        ))
                                });
                            let hint = match j {
                                0 if folders => "List folder contents",
                                1 if folders => "Create, rename or remove entries",
                                2 if folders => "Traverse this folder",
                                0 => "Read file contents",
                                1 => "Change file contents",
                                _ => "Allow running as a program",
                            };
                            r = r.child(
                                button(("permission", i * 3 + j))
                                    .w(relative(0.17))
                                    .flex_shrink(1.)
                                    .tooltip(move |w, cx| {
                                        gpui::component::tooltip::Tooltip::new(hint).build(w, cx)
                                    })
                                    .child(mark)
                                    .when(!info.editable, |d| d.opacity(0.55).cursor_default())
                                    .when(info.editable, |d| {
                                        d.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |s, _, w, cx| {
                                                if let Some(p) = &mut s.properties {
                                                    p.edit(bit, if on { 0 } else { bit }, w, cx);
                                                }
                                                cx.notify();
                                            }),
                                        )
                                    }),
                            );
                        }
                        body = body.child(r);
                    }
                    if info.editable {
                        let mut presets = line().gap_1().border_t_1().border_color(rgb(theme.line));
                        for (j, (name, mask, value)) in [
                            ("Private", 0o677, 0o600),
                            ("Group read", 0o677, 0o640),
                            ("Read only", 0o222, 0),
                            ("Writable", 0o200, 0o200),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            if mixed_types && j < 2 {
                                continue;
                            }
                            let (mask, value) = if folders && j < 2 {
                                (0o777, if j == 0 { 0o700 } else { 0o750 })
                            } else {
                                (mask, value)
                            };
                            presets =
                                presets.child(command(("access-preset", j), name).on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, _, w, cx| {
                                        if let Some(p) = &mut s.properties {
                                            p.edit(mask, value, w, cx);
                                        }
                                        cx.notify();
                                    }),
                                ));
                        }
                        body = body.child(presets);
                        body = body.child(
                            line()
                                .h(dp(40.))
                                .child(small("Octal mode"))
                                .child(
                                    div()
                                        .w(dp(100.))
                                        .child(Input::new(&p.octal).cleanable(true)),
                                )
                                .child(
                                    small(if p.valid_mode(cx) {
                                        "Read 4   Write 2   Execute 1"
                                    } else {
                                        "Use three digits from 0 to 7"
                                    })
                                    .when(!p.valid_mode(cx), |d| d.text_color(rgb(0xff9283))),
                                ),
                        );

                        if folders && info.targets.len() == 1 {
                            for (bit, name) in [
                                (0o2000u32, "Inherit the folder group for new items"),
                                (0o1000, "Restrict deletion to item and folder owners"),
                            ] {
                                let on = all & bit != 0;
                                body = body.child(
                                    line()
                                        .id(("folder-access", bit as usize))
                                        .cursor_pointer()
                                        .hover(|d| d.bg(rgb(theme.hover)))
                                        .child(icon(
                                            if on { "check" } else { "minus" },
                                            15.,
                                            if on { self.accent() } else { theme.soft },
                                        ))
                                        .child(name)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |s, _, w, cx| {
                                                if let Some(p) = &mut s.properties {
                                                    p.edit(bit, if on { 0 } else { bit }, w, cx);
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                );
                            }
                        }
                        if any & 2 != 0 {
                            body = body.child(
                                small("Other users may write to these items.")
                                    .text_color(rgb(0xe8b16a))
                                    .p_2(),
                            );
                        } else if info.targets.len() > 1 {
                            body=body.child(small("A dash means mixed access. Only changed permissions are applied.").p_2());
                        } else if folders {
                            body = body
                                .child(small("Contents keep their existing permissions.").p_2());
                        } else if info.targets[0].meta.nlink() > 1 {
                            body = body
                                .child(small("Permission changes apply to every hard link.").p_2());
                        }
                    } else {
                        body = body.child(
                            small("Read only · Select files or folders you own, excluding links.")
                                .p_2(),
                        );
                    }
                }
                Page::Details => {
                    for (k, (name, value)) in info.details.iter().enumerate() {
                        if k == 0
                            && let Some(description) = p.description.clone()
                        {
                            body = body.child(
                                row()
                                    .id("property-signature")
                                    .flex_shrink_0()
                                    .gap_2()
                                    .p_2()
                                    .cursor_pointer()
                                    .hover(|d| d.bg(rgb(theme.hover)))
                                    .child(small("Type").w(dp(104.)).flex_shrink_0())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(text_dp(12.))
                                            .line_height(dp(18.))
                                            .child(description.clone()),
                                    )
                                    .child(icon("copy", 13., theme.soft))
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            description.clone(),
                                        ))
                                    }),
                            );
                            continue;
                        }
                        let v = value.clone();
                        let hint = v.clone();
                        body = body.child(
                            line()
                                .id(("metadata", k))
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(theme.hover)))
                                .child(small(*name).w(dp(104.)))
                                .child(div().flex_1().truncate().child(value.clone()))
                                .child(icon("copy", 13., theme.soft))
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(hint.clone())
                                        .build(w, cx)
                                })
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(v.clone()))
                                }),
                        );
                    }
                }
                Page::Launch => {
                    for (name, field) in [("Arguments", &p.args), ("Working directory", &p.cwd)] {
                        body = body.child(small(name).mx_2().mt_2()).child(
                            div()
                                .mx_2()
                                .my_1()
                                .flex_shrink_0()
                                .child(Input::new(field).cleanable(true)),
                        );
                    }
                    let mut choices = line().gap_1();
                    use ProgramTerminal::*;
                    for (i, (name, mode)) in [
                        ("Default", None),
                        ("On output", Some(OnOutput)),
                        ("Always", Some(Always)),
                        ("Never", Some(Never)),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        choices = choices.child(
                            command(("launch-terminal", i), name)
                                .when(p.terminal == mode, |d| d.bg(self.tint()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |s, _, _, cx| {
                                        if let Some(p) = &mut s.properties {
                                            p.terminal = mode;
                                        }
                                        cx.notify();
                                    }),
                                ),
                        );
                    }
                    body = body
                        .child(small("Terminal").mx_2().mt_2())
                        .child(choices)
                        .child(
                            small("NewFM only · Quote arguments with spaces. No shell expansion.")
                                .p_2(),
                        );
                    if all & 0o111 == 0 {
                        body = body.child(
                            small("Enable Execute under Access to run this program.")
                                .text_color(rgb(0xe8b16a))
                                .px_2(),
                        );
                    }
                }
            }
            shell =
                shell.child(self.viewport(motion::Surface::Properties, Some(&p.scroll), body, cx));
        } else if p.error.is_empty() {
            shell = shell.child(small("Reading properties…").p_3());
        }
        if !p.valid_mode(cx) && p.page != Page::Access {
            shell = shell.child(
                small("Check the octal mode under Access.")
                    .p_2()
                    .text_color(rgb(0xff9283)),
            );
        }
        if !p.error.is_empty() {
            shell = shell.child(div().p_2().text_color(rgb(0xff9283)).child(p.error.clone()));
        }
        let can_save = p
            .info
            .as_ref()
            .is_some_and(|i| i.editable || i.launch.is_some())
            && p.valid_mode(cx)
            && !p.saving;
        shell = shell.child(
            line()
                .h(dp(40.))
                .gap_1()
                .border_t_1()
                .border_color(rgb(theme.line))
                .child(command("reset-properties", "Reset").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, w, cx| {
                        if let Some(p) = &mut s.properties
                            && p.info.is_some()
                        {
                            p.reset(w, cx);
                        }
                        cx.notify();
                    }),
                ))
                .child(div().flex_1())
                .child(command("cancel-properties", "Cancel").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, w, cx| s.dismiss(w, cx)),
                ))
                .child(
                    command(
                        "apply-properties",
                        if p.saving { "Applying…" } else { "Apply" },
                    )
                    .bg(rgb(self.accent()))
                    .text_color(rgb(0xffffff))
                    .when(!can_save, |d| d.opacity(0.5))
                    .when(can_save, |d| {
                        d.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|s, _, _, cx| s.apply_properties(cx)),
                        )
                    }),
                ),
        );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .map(|d| effects::overlay(d, 0x05070738))
            .child(shell)
    }
}
