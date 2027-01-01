//! Service inventory. Enumeration never triggers privilege escalation.
pub mod boot;
mod installed;
mod metrics;
use crate::{
    runner::{self, Plan},
    system,
};
use anyhow::{Context, Result, bail, ensure};
pub use metrics::{Counters, counters};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Manager {
    #[default]
    System,
    User,
    Runit,
    OpenRc,
}
impl Manager {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::User => "User",
            Self::Runit => "runit",
            Self::OpenRc => "OpenRC",
        }
    }
    fn flag(self) -> &'static str {
        if self == Self::User {
            "--user"
        } else {
            "--system"
        }
    }
    pub fn detect() -> Vec<Self> {
        let mut v = vec![];
        if runner::executable("systemctl").is_some() {
            v.extend([Self::System, Self::User])
        }
        if runner::executable("sv").is_some() {
            v.push(Self::Runit)
        }
        if runner::executable("rc-service").is_some() {
            v.push(Self::OpenRc)
        }
        if !Path::new("/run/systemd/system").exists() {
            v.sort_by_key(|m| matches!(m, Self::System | Self::User))
        }
        v
    }
}
#[derive(Clone, Debug, Default)]
pub struct Unit {
    pub manager: Manager,
    pub name: String,
    pub description: String,
    pub state: String,
    pub sub: String,
    pub startup: String,
    pub stats: Counters,
    pub activation: Option<u64>,
    path: Option<PathBuf>,
    supervised_link: bool,
    pub runlevels: Vec<String>,
}
impl Unit {
    pub fn active(&self) -> bool {
        matches!(
            self.state.as_str(),
            "active" | "running" | "started" | "starting" | "activating" | "reloading" | "run"
        )
    }
    pub fn failed(&self) -> bool {
        matches!(
            self.state.as_str(),
            "failed" | "crashed" | "unsupervised" | "error" | "fail"
        )
    }
    pub fn enabled(&self) -> bool {
        self.startup.starts_with("enabled")
    }
    pub fn matches(&self, q: &str) -> bool {
        if q.is_empty() {
            return true;
        }
        let common = format!(
            "{} {} {} {} {} {}",
            self.name,
            self.description,
            self.state,
            self.sub,
            self.startup,
            self.manager.name()
        )
        .to_lowercase();
        q.split_ascii_whitespace().all(|word| {
            if let Some(scope) = word.strip_prefix("scope:") {
                self.manager.name().eq_ignore_ascii_case(scope)
            } else if let Some(pid) = word.strip_prefix("pid:").and_then(|s| s.parse().ok()) {
                self.stats.pid == Some(pid)
            } else {
                common.contains(word) || self.stats.pid.is_some_and(|n| n.to_string() == word)
            }
        })
    }
}
#[derive(Default)]
pub struct Detail {
    pub process: Option<crate::monitor::Identity>,
    pub pid: Option<u32>,
    pub file: Option<PathBuf>,
    pub related: Vec<PathBuf>,
    pub props: Vec<(String, String)>,
    pub logs: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Restart,
    Reload,
    Enable,
    Disable,
    Mask,
    Unmask,
    Reset,
    DaemonReload,
}
impl Action {
    pub fn name(self) -> &'static str {
        use Action::*;
        match self {
            Start => "Start",
            Stop => "Stop",
            Restart => "Restart",
            Reload => "Reload",
            Enable => "Enable",
            Disable => "Disable",
            Mask => "Mask",
            Unmask => "Unmask",
            Reset => "Reset failed",
            DaemonReload => "Reload units",
        }
    }
    pub(crate) fn verb(self) -> &'static str {
        use Action::*;
        match self {
            Start => "start",
            Stop => "stop",
            Restart => "restart",
            Reload => "reload",
            Enable => "enable",
            Disable => "disable",
            Mask => "mask",
            Unmask => "unmask",
            Reset => "reset-failed",
            DaemonReload => "daemon-reload",
        }
    }
}
fn valid(s: &str) -> bool {
    if system::safe_name(s) {
        return true;
    }
    // systemd-escaped paths may contain \xHH, never arbitrary globs.
    let mut parts = s.split("\\x");
    let first = parts.next().unwrap_or_default();
    if !system::safe_name(first) {
        return false;
    }
    parts.all(|v| {
        v.len() >= 2
            && v.is_ascii()
            && v[..2].bytes().all(|c| c.is_ascii_hexdigit())
            && system::safe_name(&format!("u{v}"))
    })
}
pub(crate) fn service_name(s: &str) -> bool {
    s.ends_with(".service") && valid(s)
}
fn merge_systemd(data: &str, files: &str) -> Result<Vec<Unit>> {
    let mut map = BTreeMap::<String, Unit>::new();
    if data.trim().starts_with('[') {
        #[derive(serde::Deserialize)]
        struct Active {
            unit: String,
            active: String,
            sub: String,
            description: Option<String>,
        }
        for row in serde_json::from_str::<Vec<Active>>(data)? {
            if !service_name(&row.unit) {
                continue;
            }
            map.insert(
                row.unit.clone(),
                Unit {
                    name: row.unit,
                    state: row.active,
                    sub: row.sub,
                    description: row.description.unwrap_or_default(),
                    ..Default::default()
                },
            );
        }
    } else {
        for line in data.lines() {
            let mut f = line
                .split_whitespace()
                .skip_while(|s| *s == "●" || *s == "×");
            let Some(name) = f.next().filter(|v| service_name(v)) else {
                continue;
            };
            let state = f.nth(1).unwrap_or("").to_owned();
            let sub = f.next().unwrap_or("").to_owned();
            map.insert(
                name.into(),
                Unit {
                    name: name.into(),
                    state,
                    sub,
                    description: f.collect::<Vec<_>>().join(" "),
                    ..Default::default()
                },
            );
        }
    }
    let mut merge = |name: &str, state: &str| {
        if !service_name(name) {
            return;
        }
        let u = map.entry(name.to_owned()).or_insert_with(|| Unit {
            name: name.to_owned(),
            state: "inactive".into(),
            ..Default::default()
        });
        u.startup = state.to_owned();
    };
    if files.trim().starts_with('[') {
        #[derive(serde::Deserialize)]
        struct File {
            unit_file: String,
            state: String,
        }
        for f in serde_json::from_str::<Vec<File>>(files)? {
            merge(&f.unit_file, &f.state)
        }
    } else {
        for l in files.lines() {
            let mut items = l.split_whitespace();
            if let (Some(k), Some(v)) = (items.next(), items.next()) {
                merge(k, v)
            }
        }
    }
    Ok(map.into_values().collect())
}
#[derive(PartialEq, Eq, Clone, Copy)]
pub enum Inventory {
    Prepare,
    Poll,
    Refresh,
}
fn systemd(m: Manager, policy: Inventory) -> Result<Vec<Unit>> {
    let list = |verb| {
        system::read(
            "systemctl",
            &[
                m.flag(),
                "--no-pager",
                "--plain",
                "--all",
                "--type=service",
                "--no-legend",
                "--full",
                "--output=json",
                verb,
            ],
        )
        .or_else(|_| {
            system::read(
                "systemctl",
                &[
                    m.flag(),
                    "--no-pager",
                    "--plain",
                    "--all",
                    "--type=service",
                    "--no-legend",
                    "--full",
                    verb,
                ],
            )
        })
    };
    let data = list("list-units")?;
    let stock = runner::executable("systemctl")
        .is_some_and(|bin| Some(bin) == system::trusted("systemctl"));
    if !stock {
        return merge_systemd(&data, &list("list-unit-files")?);
    }
    if policy != Inventory::Refresh
        && let Some(files) = installed::get(m)
    {
        return merge_systemd(&data, &files);
    }
    if policy == Inventory::Prepare {
        return Ok(installed::hints(m, merge_systemd(&data, "")?));
    }
    let files = list("list-unit-files")?;
    let entries = merge_systemd(&data, &files)?;
    installed::remember(m, files.into(), &entries);
    Ok(entries)
}
pub fn systemd_running() -> bool {
    static SYSTEMD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SYSTEMD.get_or_init(|| {
        fs::read_to_string("/proc/1/comm").map_or_else(
            |_| Path::new("/run/systemd/system").is_dir(),
            |name| name.trim() == "systemd",
        )
    })
}
pub(crate) fn runit_root() -> Option<PathBuf> {
    [
        "/var/service",
        "/run/runit/service",
        "/service",
        "/etc/service",
        "/etc/runit/runsvdir/default",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_dir())
}
fn runit_status(entries: &mut BTreeMap<String, Unit>, data: &str) {
    for line in data.lines() {
        let Some((state, tail)) = line.split_once(": ") else {
            continue;
        };
        let Some((path, text)) = tail.split_once(':') else {
            continue;
        };
        let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(u) = entries.get_mut(name) {
            u.state = state.trim().into();
            // sv can append an independently running logger after a semicolon.
            // It must never be identified as the supervised program.
            let status = text.split(';').next().unwrap_or("").trim();
            u.sub = status.to_owned();
            u.stats = Counters::default();
            if u.active() {
                u.stats.pid = status
                    .split_once("(pid ")
                    .and_then(|(_, tail)| tail.split(')').next()?.parse().ok())
                    .filter(|&pid| pid > 1);
                u.stats.active_for = status
                    .split_ascii_whitespace()
                    .find_map(|word| word.trim_end_matches(',').strip_suffix('s')?.parse().ok());
            }
        }
    }
}
fn runit() -> Result<Vec<Unit>> {
    let root = runit_root().context("No runit service directory found")?;
    let mut entries = BTreeMap::new();
    for dir in [&root, Path::new("/etc/sv"), Path::new("/etc/runit/sv")] {
        let Ok(d) = fs::read_dir(dir) else { continue };
        for ent in d.flatten().take(4096) {
            let path = ent.path();
            let Some(name) = path
                .file_name()
                .and_then(|v| v.to_str())
                .filter(|s| system::safe_name(s))
            else {
                continue;
            };
            if !path.join("run").is_file() {
                continue;
            }
            entries.entry(name.to_string()).or_insert_with(|| Unit {
                name: name.into(),
                startup: if dir == root { "enabled" } else { "disabled" }.into(),
                state: "down".into(),
                description: path.display().to_string(),
                path: Some(path.clone()),
                supervised_link: path.is_symlink(),
                ..Default::default()
            });
        }
    }
    let active = entries
        .values()
        .filter(|u| u.enabled())
        .map(|u| u.description.clone())
        .collect::<Vec<_>>();
    for batch in active.chunks(128) {
        let args = std::iter::once("status")
            .chain(batch.iter().map(String::as_str))
            .collect::<Vec<_>>();
        let data = system::query("sv", &args, 5, 512 << 10, &(0..=128).collect::<Vec<_>>())?;
        runit_status(&mut entries, &data)
    }
    Ok(entries.into_values().collect())
}
pub(crate) fn openrc_pid(name: &str) -> Option<u32> {
    // Do not invoke an init script just to display its status. Only accept
    // a root-owned, regular pidfile directly in /run for an active service.
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if !system::safe_name(name) {
        return None;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(Path::new("/run").join(format!("{name}.pid")))
        .ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() || info.uid() != 0 || info.len() > 24 {
        return None;
    }
    let mut text = String::new();
    file.take(25).read_to_string(&mut text).ok()?;
    let pid = text.trim().parse::<u32>().ok()?;
    (pid > 1 && Path::new("/proc").join(pid.to_string()).is_dir()).then_some(pid)
}

fn openrc_data(names: &str, status: &str, levels: &str) -> Vec<Unit> {
    let mut map = BTreeMap::new();
    for n in names.split_whitespace().filter(|s| system::safe_name(s)) {
        map.insert(
            n,
            Unit {
                name: n.into(),
                state: "stopped".into(),
                startup: "disabled".into(),
                path: Some(Path::new("/etc/init.d").join(n)),
                ..Default::default()
            },
        );
    }
    for line in status.lines() {
        let Some((name, rest)) = line.split_once('[') else {
            continue;
        };
        if let Some(u) = map.get_mut(name.trim()) {
            let status = rest.split(']').next().unwrap_or("").trim();
            let mut parts = status.split_whitespace();
            u.state = parts.next().unwrap_or("").to_lowercase();
            u.sub = parts.collect::<Vec<_>>().join(" ");
            u.stats.active_for = u.active().then(|| openrc_elapsed(&u.sub)).flatten();
        }
    }
    for line in levels.lines() {
        if let Some((n, levels)) = line.split_once('|')
            && let Some(u) = map.get_mut(n.trim())
        {
            u.runlevels = levels
                .split_ascii_whitespace()
                .filter(|s| valid_level(s))
                .map(str::to_owned)
                .collect();
            u.runlevels.sort_unstable();
            u.runlevels.dedup();
            if !u.runlevels.is_empty() {
                u.startup = "enabled".into();
                u.description = format!("Runlevels · {}", u.runlevels.join(", "))
            }
        }
    }
    map.into_values().collect()
}
fn openrc_elapsed(data: &str) -> Option<u64> {
    // rc-status includes a parenthesized start count and may prefix days.
    let data = data.split_once(" (").map_or(data, |(time, _)| time);
    let (days, time) = if let Some((days, time)) = data
        .split_once(" day(s) ")
        .or_else(|| data.split_once("d "))
    {
        (days.parse::<u64>().ok()?, time)
    } else {
        (0, data)
    };
    let mut pieces = time.split(':').map(str::parse::<u64>);
    let h = pieces.next()?.ok()?;
    let m = pieces.next()?.ok()?;
    let s = pieces.next()?.ok()?;
    if pieces.next().is_some() || m > 59 || s > 59 {
        return None;
    }
    days.checked_mul(24)?
        .checked_add(h)?
        .checked_mul(3600)?
        .checked_add(m * 60 + s)
}

fn valid_level(level: &str) -> bool {
    level.len() <= 128 && system::safe_name(level) && !matches!(level, "all" | "none")
}

fn level_names(data: &str, entries: &[Unit]) -> Vec<String> {
    let mut names: Vec<_> = data
        .lines()
        .map(str::trim)
        .filter(|line| valid_level(line))
        .map(str::to_owned)
        .chain(entries.iter().flat_map(|u| u.runlevels.iter().cloned()))
        .collect();
    if names.is_empty() {
        names.push("default".into());
    }
    names.sort_unstable_by(|a, b| (a != "default", a).cmp(&(b != "default", b)));
    names.dedup();
    names.truncate(128);
    names
}

pub fn list(m: Manager, policy: Inventory) -> Result<(Vec<Unit>, Vec<String>)> {
    let mut levels = vec![];
    let mut entries = match m {
        Manager::System | Manager::User => systemd(m, policy)?,
        Manager::Runit => runit()?,
        Manager::OpenRc => {
            let mut units = openrc_data(
                &system::read("rc-service", &["--list"])?,
                &system::read("rc-status", &["--all", "--nocolor"])?,
                &system::read("rc-update", &["show"])?,
            );
            let names = system::query("rc-status", &["--list", "--nocolor"], 3, 65536, &[0])
                .unwrap_or_default();
            levels = level_names(&names, &units);
            for u in units.iter_mut().filter(|u| u.active()) {
                u.stats.pid = openrc_pid(&u.name);
            }
            units
        }
    };
    for unit in &mut entries {
        unit.manager = m;
        if let Some(p) = unit.stats.pid.and_then(crate::monitor::service_process) {
            unit.stats.memory = Some(p.mem);
            unit.stats.tasks = Some(p.threads);
        }
    }
    Ok((entries, levels))
}
pub fn detail(u: &Unit, logs: bool) -> Result<Detail> {
    let m = u.manager;
    ensure!(valid(&u.name), "Unsupported service name");
    let mut d = Detail {
        pid: u.stats.pid,
        ..Default::default()
    };
    match m {
        Manager::System | Manager::User => {
            let fields = "MainPID,FragmentPath,User,Group,ActiveEnterTimestamp,Result,MemoryCurrent,TasksCurrent,NRestarts,Type,Restart,CPUUsageNSec,MemoryPeak,TasksMax,After,Before,Wants,WantedBy,Requires,RequiredBy,PartOf,TriggeredBy,DropInPaths,ExecStart";
            let data = system::read(
                "systemctl",
                &[
                    m.flag(),
                    "show",
                    "--no-pager",
                    "--property",
                    fields,
                    "--",
                    &u.name,
                ],
            )?;
            for line in data.lines() {
                let Some((key, v)) = line.split_once('=') else {
                    continue;
                };
                if v.is_empty() || matches!(v, "[not set]" | "18446744073709551615") {
                    continue;
                }
                if key == "DropInPaths" {
                    d.related.extend(
                        v.split_whitespace()
                            .filter(|p| p.starts_with('/') && !p.contains('\\'))
                            .map(PathBuf::from),
                    );
                }
                match key {
                    // Only read absolute executable paths. Never show command
                    // arguments, which can contain environment or token data.
                    "ExecStart" => {
                        for record in v.split("{ path=").skip(1) {
                            if let Some((path, _)) = record.split_once(" ;")
                                && path.starts_with('/')
                                && !path.contains('\\')
                            {
                                d.related.push(PathBuf::from(path));
                            }
                        }
                    }
                    "MainPID" => d.pid = v.parse().ok().filter(|v| *v > 0),
                    "FragmentPath" => d.file = Some(PathBuf::from(v)),
                    _ => d.props.push((
                        match key {
                            "MemoryCurrent" => "Memory",
                            "MemoryPeak" => "Peak memory",
                            "CPUUsageNSec" => "CPU time",
                            "TasksMax" => "Task limit",
                            "TasksCurrent" => "Tasks",
                            "ActiveEnterTimestamp" => "Active since",
                            "NRestarts" => "Restarts",
                            "DropInPaths" => "Overrides",
                            "TriggeredBy" => "Triggered by",
                            v => v,
                        }
                        .into(),
                        match (key, v.parse::<u64>()) {
                            ("MemoryCurrent" | "MemoryPeak", Ok(n)) => crate::files::bytes(n),
                            ("CPUUsageNSec", Ok(n)) => crate::monitor::elapsed(n / 1_000_000_000),
                            _ => v.into(),
                        },
                    )),
                }
            }
            if logs {
                d.logs = system::read(
                    "journalctl",
                    &[
                        m.flag(),
                        "--no-pager",
                        "--quiet",
                        "-o",
                        "short-iso",
                        "-n",
                        "120",
                        "-u",
                        &u.name,
                    ],
                )
                .unwrap_or_else(|e| format!("{e:#}"));
            }
        }
        Manager::Runit => {
            let path = u.path.as_ref().context("No service path")?;
            d.file = Some(path.join("run"));
            let log = path.join("log/main/current");
            if logs && log.is_file() {
                use std::io::{Read, Seek, SeekFrom};
                let mut file = fs::File::open(log)?;
                let start = file.metadata()?.len().saturating_sub(128 << 10);
                file.seek(SeekFrom::Start(start))?;
                let mut text = vec![];
                file.take(128 << 10).read_to_end(&mut text)?;
                d.logs = String::from_utf8_lossy(&text).into_owned()
            }
        }
        Manager::OpenRc => {
            d.file = u.path.clone();
            if logs && runner::executable("logread").is_some() {
                d.logs = system::query("logread", &[], 3, 2 << 20, &[0])
                    .map(|v| {
                        v.lines()
                            .rev()
                            .filter(|l| l.contains(&u.name))
                            .take(120)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_else(|e| format!("{e:#}"))
            }
        }
    }
    d.process = d
        .pid
        .and_then(crate::monitor::service_process)
        .map(|p| p.id);
    Ok(d)
}
pub fn actions(u: &Unit) -> Vec<Action> {
    let m = u.manager;
    use Action::*;
    let mut v = vec![];
    let systemd = matches!(m, Manager::System | Manager::User);
    if u.startup.starts_with("masked") {
        return vec![Unmask];
    }
    if !u.name.ends_with("@.service") && (m != Manager::Runit || u.enabled()) {
        if u.active() {
            v.extend([Stop, Restart, Reload])
        } else {
            v.push(Start)
        }
    }
    if m == Manager::OpenRc {
        return v;
    }
    if u.enabled() {
        if m != Manager::Runit || u.supervised_link {
            v.push(Disable)
        }
    } else if u.startup == "disabled" {
        v.push(Enable)
    }
    if systemd {
        if u.failed() {
            v.push(Reset)
        }
        v.extend([Mask, DaemonReload])
    }
    v
}
fn level_args<'a>(u: &'a Unit, a: Action, level: &'a str) -> Result<[&'a str; 3]> {
    ensure!(
        system::safe_name(&u.name) && valid_level(level),
        "Invalid OpenRC service or runlevel"
    );
    let enabled = u.runlevels.iter().any(|s| s == level);
    let verb = match (a, enabled) {
        (Action::Enable, false) => "add",
        (Action::Disable, true) => "del",
        _ => bail!("Runlevel membership changed. Refresh services."),
    };
    Ok([verb, &u.name, level])
}

/// Inventory rows can have been prepared before the app opened. Resolve
/// the exact scope and current state again before offering a mutation.
pub fn review_plan(u: &Unit, a: Action, level: Option<&str>) -> Result<Plan> {
    let (entries, levels) = list(u.manager, Inventory::Refresh)?;
    let current = entries
        .into_iter()
        .find(|e| e.manager == u.manager && e.name == u.name)
        .context("Service no longer present")?;
    ensure!(
        current.path == u.path && current.supervised_link == u.supervised_link,
        "Service definition changed. Refresh services."
    );
    if let Some(name) = level {
        ensure!(
            levels.iter().any(|l| l == name),
            "Runlevel no longer present"
        );
    }
    plan(&current, a, level)
}
pub fn plan(u: &Unit, a: Action, level: Option<&str>) -> Result<Plan> {
    let m = u.manager;
    use Action::*;
    if let Some(level) = level {
        ensure!(m == Manager::OpenRc, "Select an OpenRC service");
        let args = level_args(u, a, level)?;
        let mut p = system::plan("rc-update", true)?;
        p.args(args);
        return Ok(p);
    }
    ensure!(
        valid(&u.name) && actions(u).contains(&a),
        "This action is not available"
    );
    let mut p;
    match m {
        Manager::User | Manager::System => {
            ensure!(service_name(&u.name), "Expected a service");
            p = system::plan("systemctl", m == Manager::System)?;
            p.args([m.flag(), a.verb()]);
            if a != DaemonReload {
                p.args(["--", &u.name]);
            }
        }
        Manager::Runit => {
            let root = runit_root().context("Service directory not found")?;
            let target = root.join(&u.name);
            match a {
                Enable => {
                    let source = u.path.as_ref().context("Missing service path")?;
                    ensure!(
                        [Path::new("/etc/sv"), Path::new("/etc/runit/sv")]
                            .iter()
                            .any(|d| d.join(&u.name) == *source)
                            && source.join("run").is_file(),
                        "Service path has changed"
                    );
                    p = system::plan("ln", true)?;
                    p.args(["-sT", "--"]).arg(source).arg(target);
                }
                Disable => {
                    ensure!(
                        target.is_symlink(),
                        "Only supervised symlinks can be disabled"
                    );
                    p = system::plan("unlink", true)?;
                    p.arg("--").arg(target);
                }
                _ => {
                    p = system::plan("sv", true)?;
                    p.arg(a.verb()).arg(target);
                }
            }
        }
        Manager::OpenRc => {
            if matches!(a, Start | Stop | Restart | Reload) {
                p = system::plan("rc-service", true)?;
                p.args([u.name.as_str(), a.verb()]);
            } else {
                bail!("Unsupported OpenRC action")
            }
        }
    }
    Ok(p)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_inventory_merges_active_and_unloaded() {
        let units=merge_systemd(r#"[{"unit":"www.service","active":"active","sub":"running","description":"Web"}]"#,r#"[{"unit_file":"www.service","state":"enabled"},{"unit_file":"cron.service","state":"disabled"}]"#).unwrap();
        assert_eq!(units.len(), 2);
        assert!(!units[0].active());
        assert!(units[1].active() && units[1].enabled());
        let plain = merge_systemd(
            "● test.service loaded failed failed Test failure",
            "test.service disabled enabled",
        )
        .unwrap();
        assert!(plain[0].failed() && actions(&plain[0]).contains(&Action::Reset));
        assert!(service_name(r"foo@dev\x2ddisk.service"));
        for bad in [
            "*.service",
            "-H.service",
            "foo/bar.service",
            "a.service b.service",
            "file?",
        ] {
            assert!(!service_name(bad))
        }
    }
    #[test]
    fn supervised_inventory() {
        let mut units = BTreeMap::from([("sshd".into(), Unit::default())]);
        runit_status(
            &mut units,
            "run: /var/service/sshd: (pid 112) 230s; run: log: (pid 23) 1s",
        );
        assert_eq!(units["sshd"].stats.pid, Some(112));
        assert_eq!(units["sshd"].stats.active_for, Some(230));
        runit_status(
            &mut units,
            "down: /var/service/sshd: 3s; run: log: (pid 23) 1s",
        );
        assert_eq!(units["sshd"].stats.pid, None);
        assert_eq!(units["sshd"].stats.active_for, None);
        let units = openrc_data(
            "cron\nsshd\n",
            "Runlevel: default\n cron  [ started 00:09:02 ]\n sshd [ stopped ]",
            " cron | boot default\n",
        );
        assert!(units[0].active() && units[0].enabled());
        assert!(!units[1].active());
        assert_eq!(units[0].stats.active_for, Some(542));
    }
    #[test]
    fn runlevels_include_non_default_memberships_and_review_one_change() {
        let entries = openrc_data(
            "alpha\nbeta",
            "alpha [ started 2 day(s) 02:02:03 (5) ]",
            "alpha | boot office\nbeta | --all ../bad",
        );
        let first = &entries[0];
        assert!(first.enabled());
        assert_eq!(first.stats.active_for, Some(180123));
        assert!(!entries[1].enabled());
        assert_eq!(
            level_names("work\ndefault\nboot\n--all\n../../etc\nall\n", &entries),
            ["default", "boot", "office", "work"]
        );
        assert_eq!(
            level_args(first, Action::Disable, "boot").unwrap(),
            ["del", "alpha", "boot"]
        );
        assert_eq!(
            level_args(first, Action::Enable, "default").unwrap(),
            ["add", "alpha", "default"]
        );
        assert!(level_args(first, Action::Enable, "office").is_err());
        assert!(level_args(first, Action::Disable, "work").is_err());
        assert!(level_args(first, Action::Enable, "--all").is_err());
        assert!(level_args(first, Action::Start, "boot").is_err());
        assert_eq!(openrc_elapsed("12:34:56 (1)"), Some(45296));
        assert_eq!(openrc_elapsed("23:90:50"), None);
        assert_eq!(openrc_elapsed("18446744073709551615d 01:00:00"), None);
    }
}
