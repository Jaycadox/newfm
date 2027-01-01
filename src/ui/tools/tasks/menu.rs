//! A menu targets an immutable (PID, start time) pair. Never look up a
//! selected row number after a live refresh.
use super::*;

impl Browser {
    pub(in crate::ui::tools) fn task_menu(
        &mut self,
        at: Point<Pixels>,
        heading: String,
        items: Vec<ContextChoice>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::sync::Weak<()> {
        let menu = self.tool_menu(at, heading, items, w, cx);
        self.tools.tasks.hover.menu = menu.clone();
        menu
    }

    fn process_current(&mut self, id: Identity, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.tasks;
        if v.page != View::Processes || !self.tools.pages.contains_key(&Tasks) {
            return false;
        }
        if v.sample.processes.get(&id.pid).is_some_and(|p| p.id == id) {
            return true;
        }
        v.message = format!("Process {} has exited", id.pid);
        cx.notify();
        false
    }
    pub(super) fn signal_review(&mut self, id: Identity, action: Control, cx: &mut Context<Self>) {
        if !self.process_current(id, cx) {
            return;
        }
        let p = &self.tools.tasks.sample.processes[&id.pid];
        if !p.ours() {
            return;
        }
        let name = p.name.clone();
        self.select_process(id, cx);
        self.tools.tasks.review = Some(Review::Signal(Arc::from([id]), name, action));
        cx.notify();
    }
    fn group_actions(&self, group: &Group, name: &str, actions: &mut Vec<ContextChoice>) {
        let v = &self.tools.tasks;
        let Some(page) = self.tools.pages.get(&Tasks) else {
            return;
        };
        // Materialize the children of this group only when its menu opens.
        // Use the exact active filter. Hidden apps and other prefixes cannot
        // become signal targets through a matching process name.
        let b = monitor::Branches {
            expanded: [Group::Services, group.clone()].into(),
            ..Default::default()
        };
        let rows = monitor::arrange(
            &v.sample,
            &page.text,
            v.group,
            Order::Pid,
            false,
            &b,
            self.settings.task_groups(),
        );
        let Some(index) = rows.iter().position(|r| r.group.as_ref() == Some(group)) else {
            return;
        };
        let members = rows[index + 1..]
            .iter()
            .take_while(|r| r.indent > rows[index].indent)
            .map(|r| &v.sample.processes[&r.pid])
            .collect::<Vec<_>>();
        if members.len() != rows[index].count || members.iter().any(|p| !p.ours()) {
            return;
        }
        let targets: Arc<[Identity]> = members.iter().map(|p| p.id).collect();
        if let Some(family) = members[0].family.as_ref()
            && targets.contains(&family.primary)
        {
            let id = family.primary;
            let branch = group.clone();
            actions.push(ContextChoice::new(
                "panel-right",
                "Inspect main process",
                move |s, _, cx| {
                    if !s.process_current(id, cx) {
                        return;
                    }
                    let v = &mut s.tools.tasks;
                    v.branches.expanded.insert(branch.clone());
                    v.filter(&s.tools.pages[&Tasks].text, s.settings.task_groups());
                    if let Some(index) = v.rows.iter().position(|r| !r.grouped() && r.pid == id.pid)
                    {
                        s.point_process(index, false, cx);
                        s.scroll_tool_to(Tasks, index);
                    }
                },
            ));
        }
        let any_stopped = members.iter().any(|p| matches!(p.state, 'T' | 't'));
        for a in [
            if any_stopped {
                Control::Resume
            } else {
                Control::Pause
            },
            Control::End,
            Control::Kill,
        ] {
            let ids = targets.clone();
            let name = name.to_owned();
            let title = format!("{} · {} processes", a.title(), ids.len());
            actions.push(
                ContextChoice::new(control_icon(a), title, move |s, _, cx| {
                    let v = &mut s.tools.tasks;
                    if ids.iter().any(|id| {
                        v.sample
                            .processes
                            .get(&id.pid)
                            .is_none_or(|p| p.id != *id || !p.ours())
                    }) {
                        v.message = "Process group changed · Reopen its menu".into();
                    } else {
                        v.review = Some(Review::Signal(ids.clone(), name.clone(), a));
                    }
                    cx.notify();
                })
                .danger(matches!(a, Control::End | Control::Kill)),
            );
        }
    }

    pub(super) fn process_menu(
        &mut self,
        at: Point<Pixels>,
        id: Identity,
        group: Option<&Group>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &self.tools.tasks;
        let Some(p) = v.sample.processes.get(&id.pid).filter(|p| p.id == id) else {
            return;
        };
        let mut items = Vec::new();
        if let Some(group) = group {
            let Some(r) = v.rows.iter().find(|r| r.group.as_ref() == Some(group)) else {
                return;
            };
            let heading = format!("{}  ·  {}", r.label(p), r.count);
            let expanded = v.branches.expanded.contains(group);
            let branch = group.clone();
            items.push(ContextChoice::new(
                if expanded { "arrow-up" } else { "arrow-down" },
                if expanded { "Collapse" } else { "Expand" },
                move |s, _, cx| {
                    s.click_process(id, Some(&branch), true, cx);
                },
            ));
            match group {
                Group::Unit(unit) => {
                    self.group_actions(group, r.label(p), &mut items);
                    self.process_service_menu(at, unit.clone(), items, w, cx);
                    return;
                }
                Group::Services => items.push(ContextChoice::new(
                    "server",
                    "Service manager",
                    |s, w, cx| s.open_tool(Services, Side::Tab, None, w, cx),
                )),
                Group::Kernel => items.push(ContextChoice::new(
                    "settings",
                    "Kernel thread settings",
                    |s, w, cx| s.popup(Cmd::Settings, "group kernel".into(), w, cx),
                )),
                Group::App(_) => {
                    self.group_actions(group, r.label(p), &mut items);
                    windows_actions(p, &mut items);
                }
            }
            self.task_menu(at, heading, items, w, cx);
            return;
        }
        let heading = format!("{}  ·  {}", p.name, id.pid);
        let own = p.ours();
        items.push(ContextChoice::new(
            "panel-right",
            "Inspect process",
            move |s, _, cx| {
                if s.process_current(id, cx) {
                    s.select_process(id, cx)
                }
            },
        ));
        if own {
            for a in p.controls() {
                let symbol = control_icon(a);
                items.push(
                    ContextChoice::new(symbol, a.title(), move |s, _, cx| {
                        s.signal_review(id, a, cx)
                    })
                    .danger(matches!(a, Control::End | Control::Kill)),
                );
            }
        }
        windows_actions(p, &mut items);
        if let Some(service) = p.service.clone() {
            items.push(ContextChoice::new(
                "server",
                "Open in Service manager",
                move |s, w, cx| s.open_service(service.manager, service.name.to_string(), w, cx),
            ));
        }
        items.push(ContextChoice::new("layers", "Threads", move |s, w, cx| {
            if s.process_current(id, cx) {
                s.select_process(id, cx);
                s.task_threads(id, w, cx);
            }
        }));
        if own || id.pid == std::process::id() {
            items.push(ContextChoice::new(
                "files",
                "Open files",
                move |s, w, cx| {
                    if s.process_current(id, cx) {
                        s.select_process(id, cx);
                        s.inspect_files(monitor::open_files::Scope::Process(id), w, cx);
                    }
                },
            ));
            items.push(ContextChoice::new(
                "link",
                "Connections",
                move |s, w, cx| {
                    if s.process_current(id, cx) {
                        s.select_process(id, cx);
                        s.process_connections(id, w, cx);
                    }
                },
            ));
        }
        items.push(ContextChoice::new("copy", "Copy PID", move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(id.pid.to_string()))
        }));
        self.task_menu(at, heading, items, w, cx);
    }
    pub(in crate::ui::tools) fn task_service_review(
        &mut self,
        title: String,
        plan: runner::Plan,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.tools.tasks;
        if v.page == View::Processes && v.review.is_none() && v.files.is_none() && v.drill.is_none()
        {
            v.review = Some(Review::Service(title, Box::new(plan)));
            cx.notify();
        }
    }
    pub(in crate::ui::tools) fn service_message(&mut self, msg: String, cx: &mut Context<Self>) {
        self.tools.tasks.message = msg;
        cx.notify()
    }
}

fn control_icon(a: Control) -> &'static str {
    match a {
        Control::Pause => "pause",
        Control::Resume => "play",
        Control::End => "x",
        Control::Kill => "alert",
    }
}
fn windows_actions(p: &monitor::Process, items: &mut Vec<ContextChoice>) {
    let Some(wine) = p.windows() else { return };
    let prefix = wine.prefix.to_path_buf();
    items.push(ContextChoice::new(
        "folder-open",
        "Open Wine prefix",
        move |s, w, cx| s.reveal_path(prefix.clone(), true, w, cx),
    ));
    if let Some(path) = wine.program.clone() {
        items.push(ContextChoice::new(
            "settings",
            "Wine / Proton settings",
            move |s, w, cx| s.open_tool(Windows, Side::Tab, Some(path.clone()), w, cx),
        ));
    }
}
