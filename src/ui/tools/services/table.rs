use super::*;
use std::cmp::Ordering;

#[derive(Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Field {
    #[default]
    Name,
    Scope,
    State,
    Startup,
    Pid,
    Memory,
    Tasks,
    Restarts,
    Uptime,
    Description,
    Impact,
}
impl Field {
    fn title(self) -> &'static str {
        match self {
            Self::Name => "Service",
            Self::Scope => "Scope",
            Self::State => "State",
            Self::Startup => "Startup",
            Self::Impact => "Impact",
            Self::Pid => "PID",
            Self::Memory => "Memory",
            Self::Tasks => "Tasks",
            Self::Restarts => "Restarts",
            Self::Uptime => "Uptime",
            Self::Description => "Description",
        }
    }
    fn number(self) -> bool {
        matches!(
            self,
            Self::Pid | Self::Memory | Self::Tasks | Self::Restarts | Self::Uptime | Self::Impact
        )
    }
    fn value(self, u: &Unit) -> Option<u64> {
        match self {
            Self::Pid => u.stats.pid.map(u64::from),
            Self::Impact => u.activation,
            Self::Memory => u.stats.memory,
            Self::Tasks => u.stats.tasks,
            Self::Restarts => u.stats.restarts,
            Self::Uptime => u.stats.active_for,
            _ => None,
        }
    }
    fn text(self, u: &Unit) -> &str {
        match self {
            Self::Name => &u.name,
            Self::Scope => u.manager.name(),
            Self::State => &u.state,
            Self::Startup => &u.startup,
            Self::Description => &u.description,
            _ => "",
        }
    }
    pub(super) fn cmp(self, a: &Unit, b: &Unit, desc: bool) -> Ordering {
        let group = (a.manager != Manager::User).cmp(&(b.manager != Manager::User));
        if !group.is_eq() {
            return group;
        }
        let cmp = if self.number() {
            match (self.value(a), self.value(b)) {
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (av, bv) => av.cmp(&bv),
            }
        } else {
            self.text(a).cmp(self.text(b))
        };
        (if desc { cmp.reverse() } else { cmp })
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.manager.cmp(&b.manager))
    }
    fn formatted(self, u: &Unit) -> String {
        if self.number() {
            let Some(value) = self.value(u) else {
                return String::new();
            };
            return match self {
                Self::Memory => bytes(value),
                Self::Uptime => crate::monitor::elapsed(value),
                _ => value.to_string(),
            };
        }
        self.text(u).to_owned()
    }
}
fn fields(width: f32) -> Vec<(Field, f32)> {
    let mut cols = vec![(Field::Name, 0.)];
    let mut left = width - 17.;
    for (field, w, min) in [
        (Field::Scope, 69., 210.),
        (Field::State, 83., 317.),
        (Field::Startup, 90., 438.),
        (Field::Pid, 67., 547.),
        (Field::Memory, 90., 665.),
        (Field::Impact, 96., 754.),
        (Field::Tasks, 57., 841.),
        (Field::Uptime, 98., 1050.),
        (Field::Restarts, 77., 1230.),
    ] {
        if width >= min {
            cols.push((field, w));
            left -= w + 4.;
        }
    }
    if left >= 394. {
        let desc = ((left - 4.) * 0.5).min(520.);
        cols.push((Field::Description, desc));
        left -= desc + 4.;
    }
    cols[0].1 = left.max(55.);
    cols
}
impl Browser {
    pub(super) fn unit_head(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.services;
        let mut head = row()
            .w_full()
            .h(dp(26.))
            .px_2()
            .gap_1()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(palette().bar));
        for (key, w) in fields(width) {
            let active = v.sort == key;
            head = head.child(
                row()
                    .id(("service-col", key as usize))
                    .w(dp(w))
                    .flex_shrink_0()
                    .h_full()
                    .cursor_pointer()
                    .gap_1()
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .when(key == Field::Name, |d| d.pl(dp(10.)))
                    .when(key.number(), |d| d.justify_end())
                    .when(key == Field::Impact, |d| {
                        d.tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new(impact::HINT).build(w, cx)
                        })
                    })
                    .when(key == Field::Description, |d| d.pl_2())
                    .when(active, |d| {
                        d.child(icon(
                            if v.reverse { "arrow-down" } else { "arrow-up" },
                            10.,
                            self.accent(),
                        ))
                    })
                    .child(
                        small(key.title())
                            .truncate()
                            .when(active, |d| d.text_color(rgb(palette().text))),
                    )
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let v = &mut s.tools.services;
                        v.reverse = if v.sort == key {
                            !v.reverse
                        } else {
                            key.number() && key != Field::Pid
                        };
                        v.sort = key;
                        s.units_project(true);
                        cx.notify();
                    })),
            );
        }
        head
    }
    pub(super) fn unit_row(
        &self,
        i: usize,
        width: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let v = &self.tools.services;
        let Some(unit) = v.visible.get(i).and_then(|&i| v.entries.get(i)) else {
            return div().into_any_element();
        };
        let key = Key::from(unit);
        let selected = v.selected.as_ref() == Some(&key);
        let priority = unit.manager == Manager::User;
        let tone = status_tone(unit.active(), unit.failed());
        let mut line = row()
            .id(("unit", i))
            .h(dp(27.))
            .w(dp(width))
            .px_2()
            .gap_1()
            .overflow_hidden()
            .cursor_pointer()
            .map(|d| priority_row(d, priority, selected));
        for (key, w) in fields(width) {
            let mut col = row()
                .w(dp(w))
                .flex_shrink_0()
                .gap_1()
                .overflow_hidden()
                .when(key.number(), |d| d.justify_end())
                .when(key == Field::Description, |d| d.pl_2());
            if key == Field::Name {
                col = col
                    .child(
                        div()
                            .size(dp(6.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(tone)),
                    )
                    .child(self.priority_name(
                        unit.name.trim_end_matches(".service").to_string(),
                        priority,
                        window,
                    ))
                    .when(width < 210., |d| d.child(small(unit.manager.name())));
            } else if key == Field::Impact {
                col = col.children(unit.activation.map(impact::badge));
            } else if key == Field::Pid
                && let Some(pid) = unit.stats.pid
            {
                col = col.child(
                    row()
                        .id(("unit-pid", i))
                        .h(dp(23.))
                        .gap_1()
                        .hover(|d| d.bg(rgb(palette().line)))
                        .child(small(pid.to_string()).text_color(rgb(self.accent())))
                        .on_activate(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.open_process(pid, w, cx);
                        })),
                );
            } else {
                col = col.child(
                    small(key.formatted(unit))
                        .truncate()
                        .when(key == Field::State, |d| d.text_color(rgb(tone))),
                );
            }
            line = line.child(col);
        }
        let menu = key.clone();
        line.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                cx.stop_propagation();
                s.service_menu(e.position, menu.clone(), w, cx);
            }),
        )
        .on_activate(cx.listener(move |s, _, _, cx| {
            s.tools.pages.get_mut(&Services).unwrap().selected = i;
            s.tools.services.trail.clear();
            s.inspect_service(key.clone(), true, cx)
        }))
        .into_any_element()
    }
}
#[::core::prelude::v1::test]
fn unavailable_values_sort_last_and_visible_fields_fit() {
    let a = Unit::default();
    let mut b = Unit::default();
    b.stats.memory = Some(0);
    for desc in [true, false] {
        assert_eq!(Field::Memory.cmp(&a, &b, desc), Ordering::Greater);
    }
    {
        for i in 200..1600 {
            let cols = fields(i as f32);
            let total = cols.iter().map(|(_, w)| w + 4.).sum::<f32>() + 12.;
            assert!(total <= i as f32 && cols[0].1 > 118.);
        }
    }
}

#[::core::prelude::v1::test]
fn scope_is_part_of_service_identity_and_user_priority_survives_sorts() {
    let mut user = Unit::default();
    user.manager = Manager::User;
    user.name = "same.service".into();
    user.stats.pid = Some(427);
    let mut system = user.clone();
    system.manager = Manager::System;
    system.stats.pid = Some(24);
    system.stats.memory = Some(80);
    assert!(user.matches("scope:user same"));
    assert!(!system.matches("scope:user same"));
    for field in [
        Field::Memory,
        Field::Name,
        Field::Scope,
        Field::State,
        Field::Pid,
    ] {
        for desc in [false, true] {
            assert_eq!(field.cmp(&user, &system, desc), Ordering::Less);
        }
    }
    let mut v = ServicesView::default();
    v.selected = Some(Key::from(&user));
    v.replace_manager(Manager::User, vec![user]);
    v.replace_manager(Manager::System, vec![system.clone()]);
    assert_eq!(v.selected_unit().unwrap().stats.pid, Some(427));
    assert_eq!(
        v.find(Manager::System, "same.service").unwrap().stats.pid,
        Some(24)
    );
    v.replace_manager(Manager::User, vec![]);
    assert!(v.selected_unit().is_none());
    assert_eq!(v.entries.len(), 1);
}
