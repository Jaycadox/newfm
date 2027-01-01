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
