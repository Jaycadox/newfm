//! The approved list travels with the detached package task. Resolve the
//! units after installation, when their native definitions are available.
use crate::{
    Browser, helper,
    units::{self, Action, Inventory, Manager, Unit},
};
use anyhow::{Context, Result, ensure};
use gio::glib::variant::ToVariant;
use std::{process::Command, time::Duration};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub enum Service {
    Polkit,
    Disks,
    VirtualFiles,
}
impl Service {
    pub(super) fn parse(id: &str) -> Option<Self> {
        Some(match id {
            "Polkit" => Self::Polkit,
            "UDisks2" => Self::Disks,
            "GVfs" => Self::VirtualFiles,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Polkit => "Polkit",
            Self::Disks => "UDisks2",
            Self::VirtualFiles => "GVfs",
        }
    }
    fn bus(self) -> (gio::BusType, &'static str) {
        match self {
            Self::Polkit => (gio::BusType::System, "org.freedesktop.PolicyKit1"),
            Self::Disks => (gio::BusType::System, "org.freedesktop.UDisks2"),
            Self::VirtualFiles => (gio::BusType::Session, "org.gtk.vfs.Daemon"),
        }
    }
    fn unit(self) -> &'static str {
        match self {
            Self::Polkit => "polkit",
            Self::Disks => "udisks2",
            Self::VirtualFiles => "gvfs-daemon",
        }
    }
    fn manager(self) -> Option<Manager> {
        if self == Self::VirtualFiles {
            return units::systemd_running().then_some(Manager::User);
        }
        if units::systemd_running() {
            return Some(Manager::System);
        }
        Manager::detect().into_iter().find(|m| match m {
            Manager::Runit => units::runit_root().is_some(),
            Manager::OpenRc => true,
            _ => false,
        })
    }
    fn matches(self, u: &Unit) -> bool {
        match u.manager {
            Manager::User | Manager::System => {
                u.name.strip_suffix(".service") == Some(self.unit())
                    && (self == Self::VirtualFiles) == (u.manager == Manager::User)
            }
            _ => {
                self != Self::VirtualFiles
                    && (u.name == self.unit() || self == Self::Polkit && u.name == "polkitd")
            }
        }
    }
    fn actions(self, u: &Unit, levels: &[String]) -> Result<Vec<(Action, Option<&'static str>)>> {
        ensure!(self.matches(u), "Unexpected service");
        ensure!(
            !u.startup.starts_with("masked"),
            "{} is masked in Services",
            self.label()
        );
        let mut next = vec![];
        if u.manager == Manager::OpenRc {
            if u.runlevels.is_empty() && levels.iter().any(|level| level == "default") {
                next.push((Action::Enable, Some("default")));
            }
        } else if units::actions(u).contains(&Action::Enable) {
            next.push((Action::Enable, None));
        }
        // Enabling a runit service already starts supervision.
        if !u.active() && units::actions(u).contains(&Action::Start) {
            next.push((Action::Start, None));
        }
        Ok(next)
    }
    fn activate(self) -> Result<()> {
        let (bus, name) = self.bus();
        gio::bus_get_sync(bus, gio::Cancellable::NONE)?.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "StartServiceByName",
            Some(&(name, 0u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            8000,
            gio::Cancellable::NONE,
        )?;
        Ok(())
    }
    pub fn enable(self) -> Result<()> {
        let Some((unit, levels)) = self.manager().and_then(|m| {
            let (rows, levels) = units::list(m, Inventory::Refresh).ok()?;
            rows.into_iter()
                .find(|u| self.matches(u))
                .map(|u| (u, levels))
        }) else {
            return self.activate();
        };
        let steps = self.actions(&unit, &levels)?;
        for (action, level) in steps {
            // Prefer activation for static D-Bus services. They do not
            // have an enable command and need no new privilege prompt.
            if action == Action::Start && unit.startup == "static" && self.activate().is_ok() {
                continue;
            }
            let plan = units::review_plan(&unit, action, level)?;
            let mut cmd = Command::new(plan.program);
            Browser::host_environment(&mut cmd);
            cmd.args(plan.args)
                .envs(plan.env)
                .current_dir(plan.cwd)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let (status, _, _) = helper::capture(&mut cmd, Duration::from_secs(100), 64 << 10)
                .context("Service action timed out")?;
            ensure!(
                status.success(),
                "Could not {} {}",
                action.verb(),
                self.label()
            );
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn unit(m: Manager, name: &str, startup: &str) -> Unit {
        let mut unit = Unit::default();
        unit.name = name.into();
        unit.manager = m;
        unit.startup = startup.into();
        unit
    }
    #[test]
    fn activate_static_enable_disabled_respect_masks_and_scope() {
        use Action::*;
        let steps =
            |m, name, state| Service::Disks.actions(&unit(m, name, state), &["default".into()]);
        assert_eq!(
            steps(Manager::System, "udisks2.service", "static").unwrap(),
            [(Start, None)]
        );
        assert_eq!(
            steps(Manager::System, "udisks2.service", "disabled").unwrap(),
            [(Enable, None), (Start, None)]
        );
        assert_eq!(
            steps(Manager::OpenRc, "udisks2", "disabled").unwrap(),
            [(Enable, Some("default")), (Start, None)]
        );
        assert_eq!(
            steps(Manager::Runit, "udisks2", "disabled").unwrap(),
            [(Enable, None)]
        );
        assert!(steps(Manager::User, "udisks2.service", "disabled").is_err());
        assert!(steps(Manager::System, "udisks2.service", "masked").is_err());
        assert!(steps(Manager::System, "other.service", "disabled").is_err());
    }
}
