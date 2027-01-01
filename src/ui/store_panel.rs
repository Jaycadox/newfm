//! Add, edit and reconnect saved storage in the same palette. Editing an
//! address never contacts it. Passwords only belong to this connection.
use super::*;
use crate::storage::stores::{self, Address, Protocol, Store, Suggestion};
use zeroize::Zeroizing;
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Save,
    Connect,
    Forget,
}
pub(crate) struct Panel {
    old: Option<Arc<Store>>,
    active: bool,
    protocol: Protocol,
    address: Entity<InputState>,
    name: Entity<InputState>,
    password: Entity<InputState>,
    read_only: bool,
    more: bool,
    items: Vec<Suggestion>,
    scroll: ScrollHandle,
    busy: bool,
    deferred: bool,
    forget: bool,
    error: String,
}

impl Panel {
    fn value(&self, cx: &App) -> anyhow::Result<Address> {
        Address::read(&self.address.read(cx).value(), self.protocol)
    }
    fn profile(&self, cx: &App) -> anyhow::Result<Store> {
        let item = Store::new(
            &self.value(cx)?,
            &self.name.read(cx).value(),
            self.read_only,
        )?;
        if let Some(old) = &self.old {
            anyhow::ensure!(
                !self.active || old.uri == item.uri && old.read_only == item.read_only,
                "Disconnect first to change the address or access mode"
            );
            Ok(old.edited(item))
        } else {
            Ok(item)
        }
    }
}

impl Browser {
    pub(crate) fn store_editor(
        &mut self,
        old: Option<Arc<Store>>,
        active: bool,
        immediate: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.popup(AddStore, String::new(), w, cx);
        let protocol = old
            .as_ref()
            .and_then(|s| s.address().ok())
            .map(|a| a.protocol)
            .unwrap_or_default();
        let field = |hint: &'static str,
                     text: &str,
                     secret: bool,
                     w: &mut Window,
                     cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = InputState::new(w, cx).masked(secret).context_menu(!secret);
                state.set_placeholder(hint, w, cx);
                state.set_value(text.to_owned(), w, cx);
                state
            })
        };
        let address = field(
            protocol.hint(),
            old.as_ref().map_or("", |s| s.uri.as_str()),
            false,
            w,
            cx,
        );
        let name = field(
            "Name in Storage",
            old.as_ref().map_or("", |s| s.label.as_str()),
            false,
            w,
            cx,
        );
        let password = field("Password for this connection", "", true, w, cx);
        let id = address.entity_id();
        cx.subscribe_in(&address, w, move |s, input, ev, w, cx| {
            if matches!(ev, EditEvent::Change)
                && let Some(p) = s
                    .store_panel
                    .as_mut()
                    .filter(|p| p.address.entity_id() == id)
            {
                p.forget = false;
                p.error.clear();
                if let Ok(a) = Address::read(&input.read(cx).value(), p.protocol) {
                    p.protocol = a.protocol;
                }
                // A secret entered for one location must never follow a
                // changed address or a suggestion for another server.
                if !p.password.read(cx).value().is_empty() {
                    p.password.update(cx, |v, cx| v.set_value("", w, cx));
                }
                p.scroll.set_offset(Default::default());
                cx.notify()
            }
        })
        .detach();
        let read_only = old.as_ref().is_some_and(|s| s.read_only);
        let discover = old.is_none();
        self.store_panel = Some(Panel {
            old,
            active,
            protocol,
            address: address.clone(),
            name: name.clone(),
            password,
            read_only,
            more: false,
            items: Vec::new(),
            scroll: Default::default(),
            busy: false,
            deferred: immediate,
            forget: false,
            error: String::new(),
        });
        if immediate {
            self.store_action(Action::Connect, w, cx);
            return;
        }
        if active { name } else { address }.update(cx, |input, cx| {
            input.focus(w, cx);
            input.select_all(w, cx)
        });
        if discover {
            for discover in [stores::local, stores::advertised] {
                let task = cx.background_executor().spawn(async move { discover() });
                cx.spawn(async move |view, cx| {
                    let items = task.await;
                    let _ = view.update(cx, |s, cx| {
                        if let Some(p) = s
                            .store_panel
                            .as_mut()
                            .filter(|p| p.address.entity_id() == id)
                        {
                            for item in items {
                                if !p.items.iter().any(|v| v.address.uri == item.address.uri) {
                                    p.items.push(item)
                                }
                            }
                            cx.notify()
                        }
                    });
                })
                .detach()
            }
        }
        cx.notify();
    }
    pub(crate) fn store_keys(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = self.store_panel.as_mut() else {
            return false;
        };
        if p.busy && key != "escape" {
            return true;
        }
        match key {
            "tab" if p.active => p.name.update(cx, |f, cx| f.focus(w, cx)),
            "escape" if p.more => p.more = false,
            "escape" if p.forget => p.forget = false,
            "escape" => {
                self.picker_back(w, cx);
            }
            "tab" => {
                let mut fields = vec![&p.address, &p.name];
                if !p.protocol.managed() && !p.active {
                    fields.push(&p.password)
                }
                let i = fields
                    .iter()
                    .position(|f| f.read(cx).focus_handle(cx).is_focused(w))
                    .unwrap_or(0);
                let next = (i + if m.shift { fields.len() - 1 } else { 1 }) % fields.len();
                fields[next].update(cx, |f, cx| f.focus(w, cx));
            }
            "enter" => {
                let action = if m.control || p.active {
                    Action::Save
                } else {
                    Action::Connect
                };
                self.store_action(action, w, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }
    fn store_action(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.store_panel.as_mut() else {
            return;
        };
        if p.busy {
            return;
        }
        if action == Action::Forget && !p.forget {
            p.forget = true;
            let key = p.address.entity_id();
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = view.update(cx, |s, cx| {
                    if let Some(p) = s
                        .store_panel
                        .as_mut()
                        .filter(|p| p.address.entity_id() == key)
                    {
                        p.forget = false;
                        cx.notify()
                    }
                });
            })
            .detach();
            cx.notify();
            return;
        }
        let item = if action == Action::Forget {
            None
        } else {
            match p.profile(cx) {
                Ok(item) => Some(item),
                Err(e) => {
                    p.error = e.to_string();
                    p.deferred = false;
                    cx.notify();
                    return;
                }
            }
        };
        p.error.clear();
        p.busy = true;
        let id = p.address.entity_id();
        let old = p.old.clone();
        let password = Zeroizing::new(p.password.read(cx).value().to_string());
        p.password.update(cx, |v, cx| v.set_value("", w, cx));
        if p.deferred {
            cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(125))
                    .await;
                let _ = view.update(cx, |s, cx| {
                    if let Some(p) = s
                        .store_panel
                        .as_mut()
                        .filter(|p| p.address.entity_id() == id)
                    {
                        p.deferred = false;
                        cx.notify()
                    }
                });
            })
            .detach()
        }
        let refresh = self.storage_refresh.clone();
        let task = cx.background_executor().spawn(async move {
            let (record, path) = match item {
                Some(s) if action == Action::Connect => {
                    let (profile, path) = stores::connect(s, password)?;
                    (Some(profile), Some(path))
                }
                value => (value, None),
            };
            if old.as_deref() != record.as_ref() {
                stores::save(old.as_deref(), record.as_ref())?;
            }
            let _ = refresh.send(storage::Request::Changed(false));
            Ok::<_, anyhow::Error>(path)
        });
        let window = w.window_handle();
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = window.update(cx, |_, w, cx| {
                view.update(cx, |s, cx| {
                    let Some(p) = s
                        .store_panel
                        .as_mut()
                        .filter(|p| p.address.entity_id() == id)
                    else {
                        return;
                    };
                    p.busy = false;
                    p.deferred = false;
                    match result {
                        Ok(Some(path)) => {
                            s.workspace.select(Item::Files(s.active));
                            s.choose_dir(path, false, w, cx)
                        }
                        Ok(None) => s.dismiss(w, cx),
                        Err(e) => {
                            p.error = format!("{e:#}");
                            if !p.protocol.managed() {
                                p.password.update(cx, |f, cx| f.focus(w, cx));
                            }
                            cx.notify()
                        }
                    }
                })
            });
        })
        .detach();
        cx.notify()
    }
    fn store_fill(&mut self, kind: Protocol, value: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.store_panel else {
            return;
        };
        if p.busy || p.active {
            return;
        }
        p.more = false;
        if p.protocol != kind {
            p.password.update(cx, |v, cx| v.set_value("", w, cx));
        }
        p.protocol = kind;
        p.error.clear();
        p.address.update(cx, |f, cx| {
            f.set_placeholder(kind.hint(), w, cx);
            f.set_value(value.to_owned(), w, cx);
            f.focus(w, cx)
        });
        cx.notify()
    }
}

fn field(
    id: &'static str,
    icon_name: &'static str,
    value: &Entity<InputState>,
    locked: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .px_2()
        .gap_1()
        .flex_1()
        .min_w_0()
        .h(dp(34.))
        .rounded(dp(5.))
        .bg(rgb(palette().bg))
        .border_1()
        .border_color(rgb(palette().line))
        .child(icon(icon_name, 15., palette().soft))
        .child(
            Input::new(value)
                .readonly(locked)
                .appearance(false)
                .flex_1(),
        )
}
fn action(id: &'static str, text: &'static str) -> Stateful<Div> {
    button(id)
        .w_auto()
        .px_3()
        .text_size(text_dp(12.))
        .child(text)
}
impl Browser {
    pub(super) fn add_store_button(&self, side: bool, cx: &Context<Self>) -> Stateful<Div> {
        button(if side {
            "add-storage"
        } else {
            "add-storage-picker"
        })
        .size(dp(22.))
        .child(icon("plus", 16., palette().soft))
        .tooltip(|w, cx| {
            gpui::component::tooltip::Tooltip::new("Add network or cloud storage").build(w, cx)
        })
        .on_activate(cx.listener(move |s, _, w, cx| {
            cx.stop_propagation();
            s.active = s.local_pane(w);
            s.run(AddStore, w, cx)
        }))
    }

    pub(super) fn store_dialog(&self, w: &Window, cx: &Context<Self>) -> Div {
        let Some(p) = &self.store_panel else {
            return div();
        };
        if p.deferred {
            return div().absolute().inset_0().occlude();
        }
        let theme = palette();
        let mode = p.protocol;
        let height = f32::from(content_bounds(w).size.height) / units(1.);
        let width = f32::from(content_bounds(w).size.width) / units(1.);
        let compact = width < 535.;
        let title = if p.old.is_some() {
            "Storage connection"
        } else {
            "Add storage"
        };
        let mut body = col()
            .w(dp(570.))
            .max_w(relative(0.96))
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
                    .h(dp(42.))
                    .flex_shrink_0()
                    .child(icon("folder-network", 18., theme.accent))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        button("close-connection")
                            .child(icon("x", 15., theme.soft))
                            .on_activate(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            );
        let mut shown = vec![
            Protocol::Ssh,
            Protocol::Smb,
            Protocol::Davs,
            Protocol::Cloud,
        ];
        if compact {
            shown.truncate(2);
        }
        if !shown.contains(&mode) {
            shown.pop();
            shown.push(mode);
        }
        if !p.active {
            let mut tabs = row()
                .px_2()
                .gap_1()
                .h(dp(34.))
                .flex_shrink_0()
                .items_end()
                .border_b_1()
                .border_color(rgb(theme.line));
            for &kind in &shown {
                tabs = tabs.child(
                    view_tab(
                        ("store-mode", kind as usize),
                        kind.title(),
                        if compact { "" } else { kind.icon() },
                        mode == kind && !p.more,
                    )
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        if let Some(p) = &s.store_panel {
                            let current = p.address.read(cx).value().to_string();
                            let keep = if kind == p.protocol {
                                current.as_str()
                            } else if kind == Protocol::Cloud
                                || p.protocol == Protocol::Cloud
                                || current.starts_with(['/', '\\'])
                            {
                                ""
                            } else {
                                current
                                    .split_once("://")
                                    .map_or(current.as_str(), |(_, part)| part)
                            };
                            s.store_fill(kind, keep, w, cx);
                        }
                    })),
                );
            }
            body = body.child(tabs.child(div().flex_1()).child(
                view_tab("other-connections", "More", "chevron-down", p.more).on_activate(
                    cx.listener(|s, _, _, cx| {
                        if let Some(p) = &mut s.store_panel {
                            p.more = !p.more;
                            cx.notify()
                        }
                    }),
                ),
            ));
        }
        let mut form = col().p_3().gap_2();
        let address = p.address.read(cx).value().to_string();
        let info = p.value(cx);
        let caption = if p.busy {
            "Connecting…".to_owned()
        } else if p.active {
            "Disconnect to change the address or access mode.".to_owned()
        } else if !address.is_empty()
            && let Err(e) = &info
        {
            e.to_string()
        } else {
            match mode {
                Protocol::Ssh if info.as_ref().is_ok_and(|a| a.folder.is_empty()) => {
                    "Opens your home folder. Add / to open the file system root."
                }
                Protocol::Ssh => "Use an SSH key or agent with a known host.",
                Protocol::Cloud => "Choose a configured rclone remote or enter its name.",
                Protocol::Nfs => "Use an exported folder on a trusted network.",
                _ if mode.plain() => "Unencrypted connection. Use only on a network you trust.",
                _ => "Include your username in the address. Passwords are never saved.",
            }
            .to_owned()
        };
        form = form
            .child(row().child(field(
                "store-path",
                mode.icon(),
                &p.address,
                p.active || p.busy,
            )))
            .child(
                row()
                    .gap_2()
                    .child(field("store-name", "bookmark", &p.name, p.busy))
                    .when(!mode.managed() && !p.active, |r| {
                        r.child(field("store-password", "shield-lock", &p.password, p.busy))
                    })
                    .when(mode.managed(), |r| {
                        r.child(
                            action("store-access", "Read only")
                                .gap_2()
                                .child(icon(
                                    if p.read_only { "check" } else { "minus" },
                                    15.,
                                    if p.read_only {
                                        theme.accent
                                    } else {
                                        theme.soft
                                    },
                                ))
                                .when(p.read_only, |d| d.bg(self.tint()))
                                .when(!p.active && !p.busy, |d| {
                                    d.on_activate(cx.listener(|s, _, _, cx| {
                                        if let Some(p) = &mut s.store_panel {
                                            p.read_only = !p.read_only;
                                            cx.notify()
                                        }
                                    }))
                                }),
                        )
                    }),
            );
        form = form.child(small(caption).truncate().when(mode.plain(), |d| {
            d.text_color(rgb(if theme.light { 0x9e4600 } else { 0xffbe73 }))
        }));
        body = body.child(form);
        let mut entries = vec![];
        if p.more {
            for kind in Protocol::ALL.into_iter().filter(|k| !shown.contains(k)) {
                entries.push(
                    row()
                        .id(("store-other", kind as usize))
                        .px_3()
                        .h(dp(33.))
                        .gap_2()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(theme.hover)))
                        .child(icon(kind.icon(), 16., theme.soft))
                        .child(div().text_size(text_dp(13.)).child(kind.title()))
                        .child(div().flex_1())
                        .child(small(kind.hint()).truncate())
                        .on_activate(cx.listener(move |s, _, w, cx| s.store_fill(kind, "", w, cx))),
                );
            }
        } else if p.old.is_none() {
            let query = address.to_lowercase();
            for (idx, suggestion) in p
                .items
                .iter()
                .enumerate()
                .filter(|(_, s)| query.is_empty() || s.address.uri.to_lowercase().contains(&query))
                .take(48)
            {
                let a = &suggestion.address;
                let suggestion_uri = a.uri.clone();
                let kind = a.protocol;
                entries.push(
                    row()
                        .id(("store-suggestion", idx))
                        .px_3()
                        .gap_2()
                        .h(dp(33.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(theme.hover)))
                        .child(icon(kind.icon(), 16., theme.soft))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(text_dp(13.))
                                .child(a.caption()),
                        )
                        .child(small(suggestion.source))
                        .child(icon("chevron-right", 13., theme.soft))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            s.store_fill(kind, &suggestion_uri, w, cx)
                        })),
                );
            }
        }
        // Attach discovery below the controls so late suggestions and filtering
        // never move the pointer targets or the active text field.
        let options = if !entries.is_empty() {
            let h = (entries.len() as f32 * 33.).min((height - 294.).clamp(33., 165.));
            let list = col()
                .id("store-options")
                .border_t_1()
                .border_color(rgb(theme.line))
                .h(dp(h))
                .bg(rgb(theme.bg))
                .track_scroll(&p.scroll)
                .overflow_y_scroll()
                .children(entries);
            Some(self.viewport(Surface::Stores, Some(&p.scroll), list, cx))
        } else {
            None
        };
        if !p.error.is_empty() {
            body = body.child(
                div()
                    .px_3()
                    .py_1()
                    .text_size(text_dp(12.))
                    .text_color(rgb(if theme.light { 0xa12922 } else { 0xff9e85 }))
                    .child(p.error.clone()),
            )
        }
        let can_save = !p.busy && info.is_ok();
        let bar = row()
            .px_3()
            .h(dp(46.))
            .gap_2()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(theme.line))
            .when(p.old.is_some(), |r| {
                r.child(
                    action(
                        "forget-store",
                        if p.forget {
                            "Confirm removal"
                        } else {
                            "Forget"
                        },
                    )
                    .when(p.forget, |d| d.bg(rgb(0xb94036)).text_color(rgb(0xffffff)))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new(
                            "Remove the shortcut. Files and active mounts are kept.",
                        )
                        .build(w, cx)
                    })
                    .on_activate(cx.listener(|s, _, w, cx| s.store_action(Action::Forget, w, cx))),
                )
            })
            .child(div().flex_1())
            .child(
                action("save-store", if p.active { "Save changes" } else { "Save" })
                    .when(!can_save, |d| d.opacity(0.5))
                    .when(can_save, |d| {
                        d.on_activate(
                            cx.listener(|s, _, w, cx| s.store_action(Action::Save, w, cx)),
                        )
                    }),
            )
            .when(!p.active, |r| {
                r.child(
                    action(
                        "open-store",
                        if p.busy {
                            "Connecting…"
                        } else if p.old.is_some() {
                            "Connect"
                        } else {
                            "Save and connect"
                        },
                    )
                    .bg(rgb(theme.accent))
                    .text_color(rgb(0xffffff))
                    .when(!can_save, |d| d.opacity(0.45))
                    .when(can_save, |d| {
                        d.on_activate(
                            cx.listener(|s, _, w, cx| s.store_action(Action::Connect, w, cx)),
                        )
                    }),
                )
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .justify_center()
            .pt(dp(((height - 310.) * 0.5).min(height - 470.).max(6.)))
            .items_start()
            .map(|d| effects::overlay(d, 0x05070738))
            .child(body.child(bar).children(options))
    }
}
