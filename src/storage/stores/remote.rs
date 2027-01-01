//! A saved host is an explicit target, independent of its filesystem mount.
//! Neither opening NewFM nor restoring a workspace makes an SSH connection.
//! Each read has a time and byte budget. Only the typed actions in actions.rs
//! can submit a change to the existing transfer worker.
mod actions;
mod parse;
use super::{Address, Store};
use crate::{helper, runner, system};
pub use actions::Change;
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, process::Stdio, time::Duration};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum View {
    #[default]
    Processes,
    Services,
    Packages,
}
impl View {
    pub fn title(self) -> &'static str {
        match self {
            Self::Processes => "Processes",
            Self::Services => "Services",
            Self::Packages => "Packages",
        }
    }
    fn script(self) -> &'static str {
        match self {
            Self::Processes => include_str!("remote/tasks.sh"),
            Self::Services => include_str!("remote/services.sh"),
            Self::Packages => include_str!("remote/packages.sh"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    Process { pid: u32, start: u64, uid: u32 },
    Service { manager: String, unit: String },
    Package { source: String, id: String },
}
#[derive(Debug)]
pub struct Record {
    pub target: Subject,
    pub name: String,
    pub owner: String,
    pub state: String,
    pub detail: String,
    pub version: String,
    pub rss: u64,
    pub cpu: f32,
    pub ticks: u64,
    pub pinned: bool,
}
impl Record {
    fn new(target: Subject, name: &str, owner: &str, state: &str, detail: &str) -> Self {
        Self {
            target,
            name: clean(name),
            owner: clean(owner),
            state: clean(state),
            detail: clean(detail),
            version: String::new(),
            rss: 0,
            cpu: 0.,
            ticks: 0,
            pinned: false,
        }
    }
    pub fn pid(&self) -> u32 {
        if let Subject::Process { pid, .. } = self.target {
            pid
        } else {
            0
        }
    }
    pub fn matches(&self, filter: &str) -> bool {
        if filter.is_empty() {
            return true;
        }
        let fields = [
            self.name.as_str(),
            &self.owner,
            &self.state,
            &self.detail,
            &self.version,
        ];
        filter.split_whitespace().all(|term|
            fields.iter().any(|v|v.to_lowercase().contains(term))
            || self.pid()!=0 && self.pid().to_string().contains(term)
            || matches!(&self.target, Subject::Package{id,..} if id.to_lowercase().contains(term)))
    }
}

#[derive(Default, Debug)]
pub struct Snapshot {
    pub boot: String,
    pub user: Option<u32>,
    pub records: Vec<Record>,
    pub used: u64,
    pub memory: u64,
    pub cores_busy: Option<f32>,
    pub throughput: Option<(f32, f32)>,
    uptime: f64,
    hz: u64,
    cpu: [u64; 2],
    net: [u64; 2],
}
impl Snapshot {
    pub fn compare(&mut self, old: &Self) {
        if self.boot.is_empty()
            || old.boot != self.boot
            || self.uptime <= old.uptime
            || self.hz == 0
        {
            return;
        }
        let elapsed = (self.uptime - old.uptime) as f32;
        let ticks = self.cpu[0].saturating_sub(old.cpu[0]);
        if ticks > 0 {
            self.cores_busy = Some(
                100. * ticks.saturating_sub(self.cpu[1].saturating_sub(old.cpu[1])) as f32
                    / ticks as f32,
            )
        }
        let delta = |i: usize| self.net[i].saturating_sub(old.net[i]) as f32 / elapsed;
        self.throughput = Some((delta(0), delta(1)));
        let before: HashMap<_, _> = old.records.iter().map(|r| (&r.target, r.ticks)).collect();
        for r in &mut self.records {
            if let Some(previous) = before.get(&r.target) {
                r.cpu = 100. * r.ticks.saturating_sub(*previous) as f32 / (elapsed * self.hz as f32)
            }
        }
    }
}
fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        .take(384)
        .collect()
}
fn ssh(a: &Address) -> Result<runner::Plan> {
    ensure!(a.protocol.shell(), "Choose an SSH connection");
    let mut plan = runner::Plan::new(runner::executable("ssh").context("OpenSSH is unavailable")?);
    plan.args([
        "-T",
        "-x",
        "-n",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=8",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oPermitLocalCommand=no",
        "-oServerAliveInterval=10",
        "-oServerAliveCountMax=3",
    ]);
    if let Some(port) = a.port {
        plan.arg("-p").arg(port.to_string());
    }
    if !a.user.is_empty() {
        plan.arg("-l").arg(&a.user);
    }
    plan.arg("--")
        .arg(a.host.trim_start_matches('[').trim_end_matches(']'));
    Ok(plan)
}
// The login shell receives one quoted, constant program. All parameters have
// their own positional arguments. Never concatenate shell source from a host.
fn program(script: &str, args: &[&str]) -> Result<String> {
    let mut cmd = format!("sh -c '{}' newfm", script.replace('\'', "'\"'\"'"));
    for arg in args {
        ensure!(actions::identifier(arg), "Unsupported name");
        cmd.push_str(" '");
        cmd.push_str(arg);
        cmd.push('\'');
    }
    Ok(cmd)
}
pub fn read(host: &Store, view: View, lookup: Option<&str>) -> Result<Snapshot> {
    let address = host.address()?;
    let mut plan = ssh(&address)?;
    if let Some(query) = lookup {
        ensure!(
            query.bytes().any(|b| b.is_ascii_alphanumeric())
                && view == View::Packages
                && (2..=64).contains(&query.len())
                && query
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)),
            "Enter at least two letters or digits of a package name"
        );
        plan.arg(program(include_str!("remote/discover.sh"), &[query])?);
    } else {
        plan.arg(program(view.script(), &[])?);
    }
    let mut cmd = system::command("ssh")?;
    cmd.args(&plan.args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (status, bytes, err) = helper::capture(
        &mut cmd,
        Duration::from_secs(if view == View::Packages { 25 } else { 12 }),
        16 << 20,
    )
    .context("SSH did not return a complete result")?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&err);
        let msg = clean(detail.lines().find(|l| !l.is_empty()).unwrap_or("No reply"));
        if status.code() == Some(255) {
            bail!(
                "Couldn’t reach {}. Check your SSH key and trusted host. {msg}",
                address.host
            )
        }
        bail!("{} could not load {}. {msg}", address.host, view.title())
    }
    parse::snapshot(view, &String::from_utf8_lossy(&bytes))
}

#[cfg(test)]
mod tests {
    use super::super::Protocol;
    use super::*;
    #[test]
    fn remote_requires_a_trusted_ssh_transport_and_one_literal_destination() -> Result<()> {
        if runner::executable("ssh").is_none() {
            return Ok(());
        }
        let a = Address::read("ssh://sam@[2001:db8::1]:2244/team", Protocol::Ssh)?;
        let args = ssh(&a)?.args;
        assert!(args.iter().any(|v| v == "-oStrictHostKeyChecking=yes"));
        assert!(args.iter().any(|v| v == "-oBatchMode=yes"));
        assert_eq!(args.last().unwrap(), "2001:db8::1");
        assert!(ssh(&Address::read("dav://studio", Protocol::Ssh)?).is_err());
        assert!(program(":", &["a;other"]).is_err());
        Ok(())
    }
}
