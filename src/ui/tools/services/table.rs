use super::*;
use std::cmp::Ordering;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    #[default]
    Name,
    State,
    Startup,
    Pid,
    Memory,
    Tasks,
    Restarts,
    Uptime,
    Description,
}
impl Field {
    fn title(self) -> &'static str {
        match self {
            Self::Name => "Service",
            Self::State => "State",
            Self::Startup => "Startup",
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
            Self::Pid | Self::Memory | Self::Tasks | Self::Restarts | Self::Uptime
        )
    }
    fn value(self, u: &Unit) -> Option<u64> {
        match self {
            Self::Pid => u.stats.pid.map(u64::from),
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
            Self::State => &u.state,
            Self::Startup => &u.startup,
            Self::Description => &u.description,
            _ => "",
        }
    }
    pub(super) fn cmp(self, a: &Unit, b: &Unit, desc: bool) -> Ordering {
        let cmp = if self.number() {
            match (self.value(a), self.value(b)) {
                (None, Some(_)) => return Ordering::Greater,
                (Some(_), None) => return Ordering::Less,
                (av, bv) => av.cmp(&bv),
            }
        } else {
            self.text(a).cmp(self.text(b))
        };
        (if desc { cmp.reverse() } else { cmp }).then_with(|| a.name.cmp(&b.name))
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
fn fields(m: Manager, width: f32) -> Vec<(Field, f32)> {
    let mut cols = vec![(Field::Name, 0.)];
    let systemd = matches!(m, Manager::System | Manager::User);
    let mut left = width - 17.;
    for (field, w, min) in [
        (Field::State, 83., 241.),
        (Field::Startup, 90., 376.),
        (Field::Pid, 70., 492.),
        (Field::Memory, 93., 594.),
        (Field::Tasks, 61., 745.),
        (Field::Restarts, 77., 1120.),
        (Field::Uptime, 105., 980.),
    ] {
        let w = if !systemd && field == Field::Tasks {
            77.
        } else {
            w
        };
        if width >= min && (systemd || field != Field::Restarts) {
            cols.push((field, w));
            left -= w + 4.;
        }
    }
    if left >= 418. {
        let description = ((left - 4.) * 0.50).min(520.);
        cols.push((Field::Description, description));
        left -= description + 4.;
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
        for (key, w) in fields(v.manager, width) {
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
                    .when(key == Field::Description, |d| d.pl_2())
                    .when(active, |d| {
                        d.child(icon(
                            if v.reverse { "arrow-down" } else { "arrow-up" },
                            10.,
                            self.accent(),
                        ))
                    })
                    .child(
                        small(match (v.manager, key) {
                            (Manager::Runit | Manager::OpenRc, Field::Memory) => "RSS",
                            (Manager::Runit | Manager::OpenRc, Field::Tasks) => "Threads",
                            _ => key.title(),
                        })
                        .truncate()
                        .when(active, |d| d.text_color(rgb(palette().text))),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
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
    pub(super) fn unit_row(&self, i: usize, width: f32, cx: &Context<Self>) -> AnyElement {
        let v = &self.tools.services;
        let Some(unit) = v.visible.get(i).and_then(|&i| v.entries.get(i)) else {
            return div().into_any_element();
        };
        let name = unit.name.clone();
        let selected = v.selected.as_ref() == Some(&name);
        let tone = status_tone(unit.active(), unit.failed());
        let mut line = row()
            .id(("unit", i))
            .h(dp(27.))
            .w(dp(width))
            .px_2()
            .gap_1()
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |d| d.bg(self.tint()))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().hover))));
        for (key, w) in fields(v.manager, width) {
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(name.trim_end_matches(".service").to_string()),
                    );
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
                        .on_click(cx.listener(move |s, _, w, cx| {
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
        line.on_click(cx.listener(move |s, _, _, cx| {
            s.tools.pages.get_mut(&Services).unwrap().selected = i;
            s.tools.services.trail.clear();
            s.inspect_service(name.clone(), true, cx)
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
    for m in [Manager::System, Manager::OpenRc] {
        for i in 200..1600 {
            let cols = fields(m, i as f32);
            let total = cols.iter().map(|(_, w)| w + 4.).sum::<f32>() + 12.;
            assert!(total <= i as f32 && cols[0].1 > 118.);
        }
    }
}
