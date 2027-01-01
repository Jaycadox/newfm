//! Keep the order through the last visible branch stable while the pointer
//! is over process rows. Apply current counters, including to hidden groups.
//! A vanished task leaves a non-interactive slot until the next real sort.
use super::*;

#[derive(Default)]
pub(super) struct Hold {
    pub inside: bool,
    // GPUI correctly reports a pointer leave when the overlay occludes the
    // list. The menu lifetime extends the hold, even over another dock.
    pub menu: std::sync::Weak<()>,
    pub pending: bool,
    pub missing: HashMap<usize, String>,
}
#[derive(PartialEq, Eq, Hash)]
enum Key {
    Process(Identity),
    Group(Group),
}
fn key(r: &monitor::Row, s: &Snapshot) -> Key {
    if let Some(group) = &r.group {
        Key::Group(group.clone())
    } else {
        Key::Process(s.processes[&r.pid].id)
    }
}
impl Hold {
    pub fn menu_open(&self) -> bool {
        self.menu.strong_count() != 0
    }
    pub fn active(&self) -> bool {
        self.inside || self.menu_open()
    }
    pub fn clear(&mut self) {
        self.missing.clear();
        self.pending = false;
    }

    pub fn update(
        &mut self,
        previous: &Snapshot,
        mut slots: Vec<monitor::Row>,
        now: &Snapshot,
        fresh: Vec<monitor::Row>,
        visible_end: usize,
    ) -> Vec<monitor::Row> {
        if !self.active() || slots.is_empty() || visible_end == 0 {
            self.clear();
            return fresh;
        }
        self.pending = true;
        let mut end = visible_end.min(slots.len());
        // Never split an expanded branch between the held and sorted regions.
        while slots.get(end).is_some_and(|r| r.indent > 0) {
            end += 1;
        }
        slots.truncate(end);
        self.missing.retain(|&i, _| i < end);
        let mut positions = HashMap::with_capacity(end);
        for (i, old) in slots.iter().enumerate() {
            if old.pid != 0 {
                positions.insert((key(old, previous), old.indent), i);
            }
        }
        let mut fixed = false;
        for row in fresh {
            let slot = positions.remove(&(key(&row, now), row.indent));
            if row.indent == 0 {
                fixed = slot.is_some()
            }
            if let Some(i) = slot {
                slots[i] = row;
            } else if !fixed {
                slots.push(row);
            }
        }
        for i in positions.into_values() {
            let old = &mut slots[i];
            let p = &previous.processes[&old.pid];
            let status =
                if old.grouped() || now.processes.get(&old.pid).is_some_and(|n| n.id == p.id) {
                    "Changed"
                } else {
                    "Exited"
                };
            self.missing
                .insert(i, format!("{}  ·  {status}", old.label(p)));
            *old = monitor::Row {
                indent: old.indent,
                ..Default::default()
            };
        }
        slots
    }
}

#[::core::prelude::v1::test]
fn live_samples_hold_positions_without_reusing_a_dead_process() {
    let frame = |entries: &[(u32, u64, f32)]| {
        let mut sample = Snapshot::default();
        for &(pid, start, cpu) in entries {
            let mut p = monitor::Process::default();
            p.id = Identity { pid, start };
            p.name = format!("worker-{pid}");
            p.cpu = cpu;
            sample.processes.insert(pid, p);
        }
        let rows = monitor::arrange(
            &sample,
            "",
            Grouping::Flat,
            Order::Cpu,
            true,
            &Default::default(),
            Default::default(),
        );
        (sample, rows)
    };
    let (a, old) = frame(&[(1, 1, 3.), (2, 2, 2.), (3, 3, 1.)]);
    let (b, fresh) = frame(&[(3, 3, 20.), (1, 1, 2.), (2, 42, 50.)]);
    let mut hold = Hold {
        inside: true,
        ..Default::default()
    };
    let slots = hold.update(&a, old, &b, fresh, 3);
    assert_eq!(
        slots.iter().map(|r| r.pid).collect::<Vec<_>>(),
        [1, 0, 3, 2]
    );
    assert_eq!((slots[0].cpu, slots[2].cpu), (2., 20.));
    assert!(hold.missing[&1].contains("Exited"));
    let (c, fresh) = frame(&[(4, 4, 95.), (3, 3, 33.), (1, 1, 12.), (2, 42, 20.)]);
    let slots = hold.update(&b, slots, &c, fresh, 3);
    assert_eq!(
        slots.iter().map(|r| r.pid).collect::<Vec<_>>(),
        [1, 0, 3, 4, 2]
    );
    assert_eq!(slots[0].cpu, 12.);
    hold.inside = false;
    let (_, fresh) = frame(&[(1, 1, 2.), (4, 4, 95.)]);
    let slots = hold.update(&c, slots, &c, fresh, 2);
    assert_eq!(slots.iter().map(|r| r.pid).collect::<Vec<_>>(), [4, 1]);
    assert!(hold.missing.is_empty());
}
