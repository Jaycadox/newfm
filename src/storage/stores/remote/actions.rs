use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Pause,
    Resume,
    End,
    Kill,
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
    Install,
    Update,
    Remove,
}
use Action::*;
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Pause => "Pause",
            Resume => "Resume",
            End => "End task",
            Kill => "Force quit",
            Start => "Start",
            Stop => "Stop",
            Restart => "Restart",
            Enable => "Enable",
            Disable => "Disable",
            Install => "Install",
            Update => "Update",
            Remove => "Remove",
        }
    }
    pub fn dangerous(self) -> bool {
        matches!(self, End | Kill | Stop | Disable | Remove)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    key: String,
    boot: String,
    target: Subject,
    pub action: Action,
}
pub(super) fn identifier(name: &str) -> bool {
    name.len() <= 255
        && name
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+:@".contains(&b))
}
impl Record {
    pub fn actions(&self, host: &Store, info: &Snapshot) -> Vec<Action> {
        if host.read_only {
            return vec![];
        }
        match &self.target {
            Subject::Process { pid, uid, .. }
                if *pid > 1
                    && *pid < i32::MAX as u32
                    && info.user == Some(*uid)
                    && !matches!(self.state.as_str(), "Zombie" | "Exited") =>
            {
                vec![
                    if self.state == "Paused" {
                        Resume
                    } else {
                        Pause
                    },
                    End,
                    Kill,
                ]
            }
            Subject::Service { manager, unit }
                if identifier(unit)
                    && matches!(manager.as_str(), "user" | "system" | "openrc" | "runit") =>
            {
                let mut a = if matches!(
                    self.state.as_str(),
                    "running" | "active" | "exited" | "started" | "run"
                ) {
                    vec![Restart, Stop]
                } else {
                    vec![Start]
                };
                if manager != "runit" {
                    match self.version.as_str() {
                        "enabled" | "enabled-runtime" => a.push(Disable),
                        "disabled" => a.push(Enable),
                        "" if manager == "openrc" => a.push(Enable),
                        _ => {}
                    }
                }
                a
            }
            Subject::Package { source, id }
                if identifier(id)
                    && matches!(
                        source.as_str(),
                        "pacman"
                            | "apt"
                            | "dnf"
                            | "zypper"
                            | "xbps"
                            | "apk"
                            | "flatpak-system"
                            | "flatpak-user"
                            | "snap"
                            | "brew"
                    ) =>
            {
                if !self.pinned {
                    vec![Install]
                } else {
                    vec![Update, Remove]
                }
            }
            _ => vec![],
        }
    }
    pub fn change(&self, host: &Store, info: &Snapshot, action: Action) -> Result<Change> {
        ensure!(
            self.actions(host, info).contains(&action),
            "Select a current item on a writable host"
        );
        Ok(Change {
            key: host.key(),
            boot: info.boot.clone(),
            target: self.target.clone(),
            action,
        })
    }
}
impl Change {
    pub fn plan(&self, host: &Store) -> Result<runner::Plan> {
        ensure!(
            host.key() == self.key && !host.read_only,
            "The SSH connection changed"
        );
        let mut plan = ssh(&host.address()?)?;
        let script = match &self.target {
            Subject::Process { pid, start, uid } => {
                ensure!(*pid > 1 && *pid < i32::MAX as u32);
                let signal = match self.action {
                    Pause => "STOP",
                    Resume => "CONT",
                    End => "TERM",
                    Kill => "KILL",
                    _ => bail!("Invalid task action"),
                };
                program(
                    include_str!("signal.sh"),
                    &[
                        &self.boot,
                        &pid.to_string(),
                        &start.to_string(),
                        &uid.to_string(),
                        signal,
                    ],
                )?
            }
            Subject::Service { manager, unit } => {
                let verb = match self.action {
                    Start => "start",
                    Stop => "stop",
                    Restart => "restart",
                    Enable => "enable",
                    Disable => "disable",
                    _ => bail!("Invalid service action"),
                };
                ensure!(
                    !matches!(manager.as_str(), "user" | "system") || unit.ends_with(".service")
                );
                program(include_str!("service.sh"), &[manager, unit, verb])?
            }
            Subject::Package { source, id } => {
                let verb = match self.action {
                    Install => "install",
                    Update => "update",
                    Remove => "remove",
                    _ => bail!("Invalid package action"),
                };
                program(include_str!("package.sh"), &[source, id, verb])?
            }
        };
        plan.arg(script);
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targets_cannot_supply_options_or_shell_code() {
        for s in [
            "-f",
            "a\nb",
            "'",
            "$(echo hi)",
            "../x",
            "foo; rm",
            "a*",
            "x y",
            "foo|bar",
        ] {
            assert!(!identifier(s))
        }
        assert!(identifier("pipewire-pulse.service"));
        assert!(identifier("libstdc++6:amd64"));
    }
    #[test]
    fn never_enable_actions_for_root_processes_of_another_user_or_read_only_hosts() -> Result<()> {
        let a = Address::read("studio", super::super::super::Protocol::Ssh)?;
        let mut host = Store::new(&a, "Studio", false)?;
        let info = Snapshot {
            user: Some(1000),
            ..Default::default()
        };
        let mut r = Record::new(
            Subject::Process {
                pid: 99,
                start: 1,
                uid: 0,
            },
            "x",
            "root",
            "Running",
            "",
        );
        assert!(r.actions(&host, &info).is_empty());
        r.target = Subject::Process {
            pid: 11,
            start: 2,
            uid: 1000,
        };
        assert!(r.actions(&host, &info).contains(&Pause));
        let change = r.change(&host, &info, Pause)?;
        host.read_only = true;
        assert!(r.actions(&host, &info).is_empty());
        assert!(change.plan(&host).is_err());
        Ok(())
    }
}
