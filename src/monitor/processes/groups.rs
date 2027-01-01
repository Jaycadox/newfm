//! Fold only real relationships. The representative PID is for ordering and
//! metadata, never a signal target or the identity of a supervisor group.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Group {
    Kernel,
    Services,
    Unit(Service),
    App(Identity),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ServiceGroup {
    #[default]
    Off,
    Core,
    All,
}
impl ServiceGroup {
    pub fn read<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Value {
            Mode(ServiceGroup),
            Legacy(bool),
        }
        Ok(match <Value as serde::Deserialize>::deserialize(d)? {
            Value::Mode(m) => m,
            Value::Legacy(true) => Self::All,
            Value::Legacy(false) => Self::Off,
        })
    }
    pub fn effective(self) -> Self {
        self.on_host(crate::units::systemd_running())
    }
    pub fn on_host(self, systemd: bool) -> Self {
        if !systemd && self == Self::Core {
            Self::Off
        } else {
            self
        }
    }
    pub fn options(systemd: bool) -> &'static [Self] {
        if systemd {
            &[Self::Off, Self::Core, Self::All]
        } else {
            &[Self::Off, Self::All]
        }
    }
    fn unit(self, service: &Service) -> bool {
        match self {
            Self::Off => false,
            Self::All => true,
            Self::Core if !service.systemd() => false,
            Self::Core => {
                // Match project units and the system/user managers, never
                // a substring of a process name or the whole system slice.
                let label = service.label();
                let base = label.split_once('@').map_or(label, |(stem, _)| stem);
                base.starts_with("systemd-")
                    || matches!(
                        base,
                        "systemd"
                            | "user"
                            | "user-runtime-dir"
                            | "getty"
                            | "serial-getty"
                            | "container-getty"
                            | "console-getty"
                            | "debug-shell"
                            | "emergency"
                            | "rescue"
                            | "kmod-static-nodes"
                            | "initrd-cleanup"
                            | "initrd-parse-etc"
                            | "initrd-switch-root"
                    )
            }
        }
    }
    pub(super) fn includes(self, p: &Process) -> bool {
        self != Self::Off
            && (p.id.pid == 1 && p.name == "systemd"
                || p.service.as_ref().is_some_and(|s| self.unit(s)))
    }
}
#[derive(Clone, Copy, Default)]
pub struct Categories {
    pub kernel: bool,
    pub workers: bool,
    pub services: ServiceGroup,
}

#[derive(Default)]
pub struct Branches {
    pub expanded: HashSet<Group>,
    pub folded: HashSet<Identity>,
}
impl Branches {
    pub fn open(&self, r: &Row, s: &Snapshot) -> bool {
        match &r.group {
            Some(group) => self.expanded.contains(group),
            None => r.branch && !self.folded.contains(&s.processes[&r.pid].id),
        }
    }
    pub fn toggle(&mut self, r: &Row, s: &Snapshot) {
        if let Some(group) = &r.group {
            if !self.expanded.remove(group) {
                self.expanded.insert(group.clone());
            }
        } else {
            let id = s.processes[&r.pid].id;
            if !self.folded.remove(&id) {
                self.folded.insert(id);
            }
        }
    }
    pub fn retain(&mut self, s: &Snapshot) {
        let live = |id: &Identity| s.processes.get(&id.pid).is_some_and(|p| p.id == *id);
        self.folded.retain(live);
        let mut units = None;
        self.expanded.retain(|group| match group {
            Group::App(id) => live(id),
            Group::Unit(unit) => units
                .get_or_insert_with(|| {
                    s.processes
                        .values()
                        .filter_map(|p| p.service.as_ref())
                        .collect::<HashSet<_>>()
                })
                .contains(unit),
            Group::Kernel | Group::Services => true,
        });
    }
    pub fn reveal(&mut self, p: &Process, prefs: Categories) {
        if p.kernel && prefs.kernel {
            self.expanded.insert(Group::Kernel);
        }
        if prefs.services.includes(p) {
            self.expanded.insert(Group::Services);
        }
        if prefs.workers
            && let Some(unit) = &p.service
        {
            self.expanded.insert(Group::Unit(unit.clone()));
        }
    }
}

impl Row {
    pub fn label<'a>(&'a self, p: &'a Process) -> &'a str {
        match &self.group {
            Some(Group::Kernel) => "Kernel",
            Some(Group::Services) => "Services",
            Some(Group::Unit(unit)) => unit.label(),
            _ => self.title.as_deref().unwrap_or(&p.name),
        }
    }
    fn accumulate(total: &mut Option<Self>, row: &Self, group: Group) {
        if let Some(total) = total {
            total.add(row);
        } else {
            *total = Some(Self {
                group: Some(group),
                branch: true,
                ..row.clone()
            });
        }
    }
}

// Only expanded branches own child rows. Hundreds of kernel workers or
// service processes collapse to a running sum without sorting or allocating
// a second list. Unit groups have a stable identity across PID churn.
pub(super) fn display<'a>(
    s: &'a Snapshot,
    input: impl Iterator<Item = &'a Process>,
    mode: Grouping,
    prefs: Categories,
    branches: &Branches,
    compare: impl Fn(&Row, &Row) -> Ordering + Copy,
) -> Vec<Row> {
    let mut kernel = None;
    let mut services = None;
    let mut threads = Vec::new();
    let mut supervised = Vec::new();
    let mut units: HashMap<&Service, Vec<Row>> = HashMap::new();
    let mut visible = Vec::new();
    let mut roots = Vec::new();
    let mut children = HashMap::<Group, Vec<Row>>::new();
    let show_kernel = branches.expanded.contains(&Group::Kernel);
    let show_services = branches.expanded.contains(&Group::Services);
    for p in input {
        let row = Row::from(p, 0);
        if prefs.kernel && p.kernel {
            Row::accumulate(&mut kernel, &row, Group::Kernel);
            if show_kernel {
                threads.push(row);
            }
            continue;
        }
        let nested = prefs.services.includes(p);
        if nested {
            Row::accumulate(&mut services, &row, Group::Services);
            if !show_services {
                continue;
            }
        }
        if prefs.workers
            && let Some(unit) = &p.service
        {
            units.entry(unit).or_default().push(row);
        } else if nested {
            supervised.push(row);
        } else {
            visible.push(row);
        }
    }

    let mut combine = |mut members: Vec<Row>, unit: Option<&Service>| {
        let mut total = members[0].clone();
        for child in &members[1..] {
            total.add(child);
        }
        if members.len() > 1 {
            let group = match unit {
                Some(unit) => Group::Unit(unit.clone()),
                None => {
                    if let Some(f) = &s.processes[&total.pid].family
                        && members.iter().any(|r| r.pid == f.anchor.pid)
                    {
                        total.pid = f.anchor.pid;
                    }
                    Group::App(s.processes[&total.pid].id)
                }
            };
            if branches.expanded.contains(&group) {
                members.sort_unstable_by(compare);
                children.insert(group.clone(), members);
            }
            total.group = Some(group);
        }
        total
    };
    for (unit, members) in units {
        let row = combine(members, Some(unit));
        if prefs.services.unit(unit) {
            supervised.push(row);
        } else if row.grouped() {
            roots.push(row);
        } else {
            visible.push(row);
        }
    }
    match mode {
        Grouping::Flat => {
            visible.append(&mut roots);
            roots = std::mem::take(&mut visible);
        }
        Grouping::Apps => {
            #[derive(Hash, PartialEq, Eq)]
            enum Key<'a> {
                Family(Identity),
                Registry(usize),
                Name(&'a str),
            }
            let mut apps = HashMap::<(u32, Key, Option<&Service>), Vec<Row>>::new();
            for row in visible.drain(..) {
                let p = &s.processes[&row.pid];
                let key = (
                    p.uid,
                    if let Some(f) = &p.family {
                        Key::Family(f.anchor)
                    } else if let Some(id) = p.app {
                        Key::Registry(id)
                    } else {
                        Key::Name(&p.name)
                    },
                    if prefs.workers {
                        p.service.as_ref()
                    } else {
                        None
                    },
                );
                apps.entry(key).or_default().push(row);
            }
            roots.extend(apps.into_values().map(|v| {
                let mut row = combine(v, None);
                let p = &s.processes[&row.pid];
                if let Some(f) = &p.family {
                    if row.grouped() || p.id == f.anchor {
                        row.title = Some(f.title.clone());
                    }
                } else if let Some(app) = p.app.and_then(|i| s.applications.get(i)) {
                    row.title = Some(app.name.as_ref().into());
                }
                row
            }));
        }
        Grouping::Tree => {}
    }
    if let Some(row) = kernel {
        roots.push(row);
        if show_kernel {
            threads.sort_unstable_by(compare);
            children.insert(Group::Kernel, threads);
        }
    }
    if let Some(row) = services {
        roots.push(row);
        if show_services {
            supervised.sort_unstable_by(compare);
            children.insert(Group::Services, supervised);
        }
    }
    let mut descendants = HashMap::<u32, Vec<Row>>::new();
    if mode == Grouping::Tree {
        // A task outside a hidden parent's group must remain reachable.
        let present: HashSet<_> = visible.iter().map(|r| r.pid).collect();
        visible.sort_unstable_by(compare);
        for row in visible {
            let parent = s.processes[&row.pid].parent;
            if present.contains(&parent) && row.pid != parent {
                descendants.entry(parent).or_default().push(row);
            } else {
                roots.push(row);
            }
        }
    }
    roots.sort_unstable_by(compare);
    if children.is_empty() && descendants.is_empty() {
        return roots;
    }
    let mut out = Vec::with_capacity(roots.len() + children.values().map(Vec::len).sum::<usize>());
    roots.reverse();
    while let Some(mut row) = roots.pop() {
        let branch = match &row.group {
            Some(group) => children.remove(group),
            None => descendants.remove(&row.pid),
        };
        if let Some(branch) = branch {
            row.branch = true;
            if branches.open(&row, s) {
                roots.extend(branch.into_iter().rev().map(|mut child| {
                    child.indent = row.indent + 1;
                    child
                }));
            }
        }
        out.push(row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::Manager::*;

    fn fixture() -> Snapshot {
        let mut s = Snapshot::default();
        for (pid, parent, manager, name) in [
            (1, 0, None, "systemd"),
            (2, 1, Some(System), "example.service"),
            (3, 2, Some(System), "example.service"),
            (4, 1, Some(User), "example.service"),
            (5, 4, Some(User), "example.service"),
            (6, 3, None, "unmanaged"),
            (7, 1, Some(OpenRc), "agent"),
            (8, 7, Some(OpenRc), "agent"),
        ] {
            s.processes.insert(
                pid,
                Process {
                    id: Identity {
                        pid,
                        start: pid as u64,
                    },
                    parent,
                    name: name.into(),
                    cpu: pid as f32,
                    mem: pid as u64 * 100,
                    service: manager.map(|manager| Service::new(manager, name)),
                    threads: 1,
                    graphics: GpuUse {
                        busy: None,
                        vram: Some(pid as u64),
                    },
                    ..Default::default()
                },
            );
        }
        s
    }
    #[test]
    fn core_includes_project_units_but_leaves_unrelated_daemons_visible() {
        assert_eq!(
            ServiceGroup::options(false),
            &[ServiceGroup::Off, ServiceGroup::All]
        );
        assert_eq!(ServiceGroup::Core.on_host(false), ServiceGroup::Off);
        assert!(ServiceGroup::All.unit(&Service::new(Runit, "sshd")));
        assert!(!ServiceGroup::Core.unit(&Service::new(Runit, "systemd-logging")));
        let mut s = fixture();
        let unit = Service::new(System, "systemd-journald.service");
        for pid in [2, 3] {
            s.processes.get_mut(&pid).unwrap().service = Some(unit.clone());
        }
        let prefs = Categories {
            kernel: true,
            workers: true,
            services: ServiceGroup::Core,
        };
        let rows = arrange(
            &s,
            "",
            Grouping::Flat,
            ProcessOrder::Pid,
            false,
            &Branches::default(),
            prefs,
        );
        assert_eq!(rows[0].group, Some(Group::Services));
        assert_eq!(rows[0].count, 3);
        assert_eq!(
            rows[1].group,
            Some(Group::Unit(Service::new(User, "example.service")))
        );
        assert_eq!(rows[1].count, 2);
        assert!(ServiceGroup::Core.unit(&Service::new(System, "user@1000.service")));
        assert!(ServiceGroup::Core.unit(&Service::new(User, "systemd-tmpfiles-clean.service")));
        assert!(!ServiceGroup::Core.unit(&Service::new(OpenRc, "systemd-journald")));
        assert!(!ServiceGroup::Core.unit(&Service::new(System, "my-systemd-observer.service")));
    }
    #[test]
    fn scoped_groups_are_independent_sorted_and_searchable() {
        let s = fixture();
        let user = Group::Unit(Service::new(User, "example.service"));
        let system = Group::Unit(Service::new(System, "example.service"));
        let openrc = Group::Unit(Service::new(OpenRc, "agent"));
        for mode in [Grouping::Apps, Grouping::Tree, Grouping::Flat] {
            let list = |q: &str, services, all, expanded: &[Group]| {
                let b = Branches {
                    expanded: expanded.iter().cloned().collect(),
                    ..Default::default()
                };
                arrange(
                    &s,
                    q,
                    mode,
                    ProcessOrder::Cpu,
                    true,
                    &b,
                    Categories {
                        kernel: true,
                        workers: services,
                        services: if all {
                            ServiceGroup::All
                        } else {
                            ServiceGroup::Off
                        },
                    },
                )
            };
            let folded = list("", true, true, &[]);
            assert_eq!(folded.len(), 2);
            let top = &folded[0];
            assert_eq!(top.group, Some(Group::Services));
            assert_eq!(
                (
                    top.count,
                    top.cpu,
                    top.memory,
                    top.graphics.vram,
                    top.threads
                ),
                (7, 30., 3000, Some(30), 7)
            );
            assert_eq!(folded[1].pid, 6);
            let show = list("", true, true, &[Group::Services, user.clone()]);
            assert_eq!(show[1].group.as_ref(), Some(&openrc));
            assert_eq!(show[2].group.as_ref(), Some(&user));
            assert_eq!(show[5].group.as_ref(), Some(&system));
            assert_eq!(
                show.iter().map(|r| r.indent).collect::<Vec<_>>(),
                [0, 1, 1, 2, 2, 1, 1, 0]
            );
            assert_eq!(
                show.iter().map(|r| r.pid).collect::<Vec<_>>(),
                [1, 7, 4, 5, 4, 2, 1, 6]
            );
            let one_level = list("", false, true, &[Group::Services]);
            assert!(
                one_level[1..8]
                    .iter()
                    .all(|r| r.indent == 1 && !r.grouped())
            );
            let units = list("", true, false, &[]);
            assert_eq!(
                units
                    .iter()
                    .filter(|r| matches!(r.group, Some(Group::Unit(_))))
                    .count(),
                3
            );
            assert!(units.iter().all(|r| r.group != Some(Group::Services)));
            let flat = list("", false, false, &[]);
            assert!(
                flat.iter()
                    .all(|r| matches!(r.group, None | Some(Group::App(_))))
            );
            let by_pid = list("pid:4", true, true, &[]);
            assert_eq!(by_pid.len(), 1);
            assert_eq!(by_pid[0].pid, 4);
            assert!(!by_pid[0].grouped());
        }
    }
    #[test]
    fn replacing_a_worker_keeps_the_unit_open_and_never_duplicates_totals() {
        let mut s = fixture();
        let mut b = Branches::default();
        let prefs = Categories {
            kernel: true,
            workers: true,
            services: ServiceGroup::All,
        };
        b.reveal(&s.processes[&2], prefs);
        let mut p = s.processes.remove(&2).unwrap();
        p.id = Identity { pid: 23, start: 50 };
        s.processes.insert(23, p);
        b.retain(&s);
        let rows = arrange(
            &s,
            "services",
            Grouping::Flat,
            ProcessOrder::Pid,
            false,
            &b,
            prefs,
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r.indent == 2)
                .map(|r| r.pid)
                .collect::<Vec<_>>(),
            [3, 23]
        );
        assert_eq!(
            rows.iter()
                .filter(|r| !r.grouped() || !b.open(r, &s))
                .map(|r| r.count)
                .sum::<usize>(),
            7
        );
    }
}
