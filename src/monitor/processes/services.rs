//! The process table must not run systemctl or an init script per sample.
//! Read a bounded procfs record, then carry it over by kernel identity while
//! staggering rechecks for long-lived processes. Keep the supervisor with the
//! name so system and user units cannot be confused.
use super::*;
use crate::units::Manager;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Service {
    pub manager: Manager,
    pub name: Arc<str>,
}
impl Service {
    pub fn new(manager: Manager, name: &str) -> Self {
        Self {
            manager,
            name: name.into(),
        }
    }
    pub fn systemd(&self) -> bool {
        matches!(self.manager, Manager::System | Manager::User)
    }
    pub fn label(&self) -> &str {
        self.name.strip_suffix(".service").unwrap_or(&self.name)
    }
}

fn cgroup(raw: &str, uid: u32) -> Option<Service> {
    for line in raw.lines() {
        let mut columns = line.splitn(3, ':');
        let (Some(id), Some(names), Some(path)) = (columns.next(), columns.next(), columns.next())
        else {
            continue;
        };
        if id != "0"
            && !names
                .split(',')
                .any(|n| n == "name=systemd" || n == "name=openrc")
        {
            continue;
        }
        if let Some(rest) = path.strip_prefix("/openrc.")
            && let Some(name) = rest
                .split('/')
                .next()
                .filter(|s| crate::system::safe_name(s))
        {
            return Some(Service::new(Manager::OpenRc, name));
        }
        // A user unit path may contain both user@<uid>.service and the
        // actual owner. Don't navigate into another user's service manager.
        let user = path.starts_with("/user.slice/");
        if user
            && !path.split('/').any(|c| {
                c.strip_prefix("user@")
                    .and_then(|v| v.strip_suffix(".service"))
                    .and_then(|v| v.parse::<u32>().ok())
                    == Some(uid)
            })
        {
            continue;
        }
        // The per-user manager and sd-pam live in init.scope under
        // a system-owned user@UID.service. Do not attribute ordinary
        // app/session scopes to that umbrella.
        if user
            && let Some((outer, "init.scope")) = path.rsplit_once('/')
            && let Some((_, unit)) = outer.rsplit_once('/')
            && unit.starts_with("user@")
            && crate::units::service_name(unit)
        {
            return Some(Service::new(Manager::System, unit));
        }
        if let Some(name) = path
            .rsplit('/')
            .find(|s| !s.starts_with("user@") && crate::units::service_name(s))
        {
            let manager = if user { Manager::User } else { Manager::System };
            return Some(Service::new(manager, name));
        }
    }
    None
}

pub(super) fn sample(p: &mut Process, last: Option<&Process>, uid: u32, now: Instant) {
    if let Some(old) = last
        && old.name == p.name
        && old.uid == p.uid
        && old.service_due.is_some_and(|due| now < due)
    {
        p.service = old.service.clone();
        p.service_due = old.service_due;
        return;
    }
    let mut buf = [0u8; 4096];
    if let Ok(mut f) = fs::File::open(format!("/proc/{}/cgroup", p.id.pid))
        && let Ok(len) = f.read(&mut buf)
        && let Ok(text) = std::str::from_utf8(&buf[..len])
    {
        p.service = cgroup(text, uid)
    }
    p.service_due =
        Some(now + std::time::Duration::from_millis(3000 + (p.id.pid as u64 * 7919 % 3500)));
}

#[test]
fn unit_ownership_respects_scopes_controllers_and_escaped_names() {
    let current = |s| cgroup(s, 123);
    assert_eq!(
        current("0::/user.slice/user-123.slice/user@123.service/app.slice/newfm.service/child"),
        Some(Service::new(Manager::User, "newfm.service"))
    );
    assert_eq!(
        current("1:name=systemd:/system.slice/dbus-:1.2@socket.service"),
        Some(Service::new(Manager::System, "dbus-:1.2@socket.service"))
    );
    assert_eq!(
        current(r"0::/system.slice/disk\x2dmount.service"),
        Some(Service::new(Manager::System, r"disk\x2dmount.service"))
    );
    assert_eq!(
        current("0::/openrc.sshd/foo"),
        Some(Service::new(Manager::OpenRc, "sshd"))
    );
    assert_eq!(
        current("0::/user.slice/user-123.slice/user@123.service/init.scope"),
        Some(Service::new(Manager::System, "user@123.service"))
    );
    for path in [
        "0::/user.slice/user-123.slice/user@123.service/app.slice/app.scope",
        "0::/user.slice/user-124.slice/user@124.service/dbus.service",
        "1:cpu:/not.service",
        "0::/system.slice/*.service",
        "0::/user.slice/user-123.slice/session-1.scope",
    ] {
        assert_eq!(current(path), None, "{path}");
    }
}

// Supervisors without per-unit cgroups need ancestry. Restrict lookups to
// active service directories and root-owned runsv processes. Never execute
// a service script or spawn a status command as part of a process sample.
fn runsv_name(cmd: &[u8]) -> Option<&str> {
    let arg = cmd.split(|&b| b == 0).nth(1)?;
    let path = Path::new(std::str::from_utf8(arg).ok()?);
    path.file_name()?
        .to_str()
        .filter(|s| crate::system::safe_name(s))
}
pub(super) fn supervisors(processes: &mut HashMap<u32, Process>) {
    let mut roots = Vec::new();
    let mut runit = None;
    for p in processes.values() {
        if p.name == "runsv"
            && p.uid == 0
            && !p.kernel
            && let Some(dir) = runit.get_or_insert_with(crate::units::runit_root).as_ref()
            && let Ok(mut file) = fs::File::open(format!("/proc/{}/cmdline", p.id.pid))
        {
            let mut buf = [0; 4096];
            if let Ok(n) = file.read(&mut buf)
                && n < buf.len()
                && let Some(name) = runsv_name(&buf[..n])
                && dir.join(name).join("run").is_file()
            {
                roots.push((p.id.pid, Service::new(Manager::Runit, name)));
            }
        }
    }
    if !crate::units::systemd_running()
        && let Ok(started) = fs::read_dir("/run/openrc/started")
    {
        for entry in started.flatten().take(4096) {
            if let Some(name) = entry.file_name().to_str()
                && let Some(pid) = crate::units::openrc_pid(name)
            {
                roots.push((pid, Service::new(Manager::OpenRc, name)))
            }
        }
    }
    if !roots.is_empty() {
        inherit(processes, roots)
    }
}

fn inherit(processes: &mut HashMap<u32, Process>, mut roots: Vec<(u32, Service)>) {
    let mut children = HashMap::<u32, Vec<u32>>::new();
    for p in processes.values() {
        if !p.kernel && p.id.pid > 1 && p.id.pid != p.parent && p.service.is_none() {
            children.entry(p.parent).or_default().push(p.id.pid);
        }
    }
    // Mark every root before descending so a nested supervisor always wins.
    let mut next = Vec::new();
    while !roots.is_empty() {
        for (id, unit) in roots.drain(..) {
            if let Some(p) = processes.get_mut(&id)
                && id > 1
                && !p.kernel
                && p.service.is_none()
            {
                p.service = Some(unit.clone());
                // Inherited ownership must be re-evaluated after reparenting.
                p.service_due = None;
                if let Some(list) = children.remove(&id) {
                    next.extend(list.into_iter().map(|pid| (pid, unit.clone())));
                }
            }
        }
        std::mem::swap(&mut roots, &mut next);
    }
}

#[test]
fn supervised_trees_do_not_cross_service_boundaries() {
    assert_eq!(runsv_name(b"runsv\0/var/service/sshd\0"), Some("sshd"));
    assert_eq!(runsv_name(b"runsv\0..\0"), None);
    let mut ps = HashMap::new();
    for (pid, parent) in [(5, 1), (6, 5), (7, 6), (8, 7), (9, 6), (10, 7)] {
        ps.insert(
            pid,
            Process {
                id: Identity { pid, start: 10 },
                parent,
                ..Default::default()
            },
        );
    }
    let ssh = Service::new(Manager::Runit, "sshd");
    let log = Service::new(Manager::OpenRc, "log");
    let other = Service::new(Manager::User, "other.service");
    ps.get_mut(&10).unwrap().service = Some(other.clone());
    inherit(&mut ps, vec![(5, ssh.clone()), (7, log.clone())]);
    for pid in [5, 6, 9] {
        assert_eq!(ps[&pid].service.as_ref(), Some(&ssh));
    }
    for pid in [7, 8] {
        assert_eq!(ps[&pid].service.as_ref(), Some(&log));
    }
    assert_eq!(ps[&10].service.as_ref(), Some(&other));
}
