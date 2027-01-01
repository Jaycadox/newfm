//! Share the supervisor's actual action set between Services and Task Manager.
//! Keep user, system and non-systemd service identities distinct throughout.
use super::*;

fn symbol(a: Action) -> &'static str {
    match a {
        Action::Start => "play",
        Action::Stop => "x",
        Action::Restart => "refresh-cw",
        Action::Reload | Action::DaemonReload => "refresh-cw",
        Action::Enable => "check",
        Action::Disable => "eye-off",
        Action::Mask | Action::Unmask => "shield-lock",
        Action::Reset => "reset",
    }
}
fn choices(unit: &Unit, levels: &[String], source: Kind) -> Vec<ContextChoice> {
    let mut ops = units::actions(unit)
        .into_iter()
        .map(|a| (a, None))
        .collect::<Vec<_>>();
    if unit.manager == Manager::OpenRc {
        for name in levels {
            let action = if unit.runlevels.contains(name) {
                Action::Disable
            } else {
                Action::Enable
            };
            ops.push((action, Some(name.clone())));
        }
    }
    let target = Arc::new(unit.clone());
    ops.into_iter()
        .map(|(a, level)| {
            let title = level
                .as_ref()
                .map_or_else(|| a.name().to_string(), |l| format!("{} · {l}", a.name()));
            let u = target.clone();
            ContextChoice::new(symbol(a), title, move |s, _, cx| {
                if source == Tasks {
                    s.prepare_service_action((*u).clone(), a, level.clone(), Tasks, cx);
                } else {
                    let key = Key::from(&*u);
                    if s.select_menu_service(key, cx) {
                        s.unit_action(a, level.clone(), cx);
                    }
                }
            })
            .danger(matches!(a, Action::Stop | Action::Mask))
        })
        .collect()
}
fn copy_name(key: &Key) -> ContextChoice {
    let name = key.name.clone();
    ContextChoice::new("copy", "Copy service name", move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
    })
}
impl Browser {
    fn select_menu_service(&mut self, key: Key, cx: &mut Context<Self>) -> bool {
        let v = &mut self.tools.services;
        let Some(i) = v.visible.iter().position(|&i| key.is(&v.entries[i])) else {
            v.status = "Service changed · Refresh and try again".into();
            cx.notify();
            return false;
        };
        self.tools.pages.get_mut(&Services).unwrap().selected = i;
        v.trail.clear();
        self.inspect_service(key, true, cx);
        true
    }
    pub(super) fn service_menu(
        &mut self,
        at: Point<Pixels>,
        key: Key,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &self.tools.services;
        let Some(unit) = v.find(key.manager, &key.name) else {
            return;
        };
        let open = key.clone();
        let mut items = vec![ContextChoice::new(
            "panel-right",
            "Service details",
            move |s, _, cx| {
                s.select_menu_service(open.clone(), cx);
            },
        )];
        items.extend(choices(unit, &v.levels, Services));
        let logs = key.clone();
        items.push(ContextChoice::new(
            "file-text",
            "View logs",
            move |s, _, cx| {
                if s.select_menu_service(logs.clone(), cx) {
                    s.tools.services.logs = true;
                    s.inspect_service(logs.clone(), false, cx);
                }
            },
        ));
        if let Some(pid) = unit.stats.pid {
            items.push(ContextChoice::new(
                "pulse",
                "Show process",
                move |s, w, cx| s.open_process(pid, w, cx),
            ));
        }
        items.push(copy_name(&key));
        self.tool_menu(
            at,
            format!("{}  ·  {}", key.manager.name(), key.name),
            items,
            w,
            cx,
        );
    }
    pub(in crate::ui::tools) fn process_service_menu(
        &mut self,
        at: Point<Pixels>,
        service: crate::monitor::Service,
        mut items: Vec<ContextChoice>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = Key {
            manager: service.manager,
            name: service.name.to_string(),
        };
        items.push(ContextChoice::new(
            "server",
            "Open in Service manager",
            move |s, w, cx| s.open_service(service.manager, service.name.to_string(), w, cx),
        ));
        items.push(copy_name(&key));
        let title = format!("{}  ·  {}", key.manager.name(), key.name);
        let v = &self.tools.services;
        if let Some(unit) = v.find(key.manager, &key.name) {
            items.extend(choices(unit, &v.levels, Tasks));
            self.task_menu(at, title, items, w, cx);
            return;
        }
        let ticket = self.task_menu(at, title, items, w, cx);
        // Only ask for actions if a menu was actually opened, and never
        // delay showing the local items for a slow or missing supervisor.
        let load = cx.background_executor().spawn(async move {
            let (units, levels) = units::list(key.manager, units::Inventory::Poll).ok()?;
            Some((units.into_iter().find(|u| key.is(u))?, levels))
        });
        cx.spawn(async move |view, cx| {
            if let Some((unit, levels)) = load.await
                && ticket.strong_count() != 0
            {
                let _ = view.update(cx, |s, cx| {
                    s.extend_tool_menu(&ticket, choices(&unit, &levels, Tasks), cx)
                });
            }
        })
        .detach();
    }
}
