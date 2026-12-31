//! User-only prewarming. The subscription is independent of appearance presets.
//! Only an actual browser launch (or explicit enable) renews the seven-day lease.
use crate::{activation, files::config};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const WEEK: u64 = 7 * 24 * 3600;
const NAME: &str = "newfm-prewarm";
const MARK: &str = "# Managed by NewFM";
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Manager {
    Systemd,
    Runit,
    OpenRC,
    Desktop,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    Enabled,
    Dormant,
    Disabled,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Plan {
    manager: Manager,
    mode: Mode,
    last_open: u64,
    exe: PathBuf,
}
impl Plan {
    fn expire(&mut self, time: u64) -> bool {
        if self.mode == Mode::Enabled && time.saturating_sub(self.last_open) >= WEEK {
            self.mode = Mode::Dormant;
            return true;
        }
        false
    }
    fn opened(&mut self, time: u64) -> bool {
        if self.mode == Mode::Disabled {
            return false;
        }
        let wake = self.mode == Mode::Dormant;
        self.mode = Mode::Enabled;
        self.last_open = time;
        wake
    }
}
fn installed(cmd: &str) -> bool {
    env::var_os("PATH").is_some_and(|p| env::split_paths(&p).any(|dir| dir.join(cmd).is_file()))
}
impl Manager {
    fn detect() -> Self {
        if Path::new("/run/systemd/system").is_dir()
            && installed("systemctl")
            && installed("systemd-run")
            && runtime().parent().unwrap().join("systemd/private").exists()
        {
            Self::Systemd
        } else if installed("rc-service")
            && installed("rc-update")
            && Path::new("/sbin/openrc-run").is_file()
        {
            Self::OpenRC
        } else if installed("runsv") && installed("sv") {
            Self::Runit
        } else {
            Self::Desktop
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Runit => "runit",
            Self::OpenRC => "OpenRC",
            Self::Desktop => "Desktop login",
        }
    }
}

fn root() -> PathBuf {
    config().parent().unwrap().to_owned()
}
fn runtime() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .unwrap_or_else(root)
        .join(NAME)
}
fn state() -> PathBuf {
    root().join("prewarm.json")
}
fn load() -> Result<Option<Plan>> {
    match fs::read(state()) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn write(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    file.persist(path)?;
    Ok(())
}
fn save(plan: &Plan) -> Result<()> {
    write(&state(), &serde_json::to_vec(plan)?, 0o600)
}
fn lock() -> Result<fs::File> {
    fs::create_dir_all(root())?;
    let f = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root().join("prewarm.lock"))?;
    f.lock()?;
    Ok(f)
}
pub fn active() -> bool {
    fs::File::open(runtime().join("running"))
        .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}
fn manager_command(program: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Could not run {program}"))?;
    ensure!(
        out.status.success(),
        "{program} {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}
fn systemctl(args: &[&str]) -> Result<()> {
    let mut cmd = vec!["--user", "--no-ask-password"];
    cmd.extend_from_slice(args);
    manager_command("systemctl", &cmd)
}
fn managed(path: &Path, text: Option<&str>, mode: u32) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && fs::read_to_string(path)?.lines().take(2).any(|l| l == MARK),
                "Won’t replace an existing file at {}",
                path.display()
            );
            if text.is_none() {
                fs::remove_file(path)?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if let Some(text) = text {
        write(path, text.as_bytes(), mode)?
    }
    Ok(())
}
fn executable() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    let client = exe.with_file_name("newfm-launch");
    Ok(if client.is_file() { client } else { exe })
}
fn quote(path: &Path, desktop: bool) -> Result<String> {
    let path = path
        .to_str()
        .context("The installation path must be UTF-8")?;
    ensure!(
        path.starts_with('/') && !path.chars().any(char::is_control),
        "Invalid installation path"
    );
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '%' => out.push_str("%%"),
            '$' if !desktop => out.push_str("$$"),
            '\\' | '"' | '$' | '\u{60}' if desktop => {
                out.push_str("\\\\");
                if c == '\\' {
                    out.push_str("\\\\")
                } else {
                    out.push(c)
                }
            }
            '\\' | '"' => {
                out.push('\\');
                out.push(c)
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}
fn unit(manager: Manager) -> PathBuf {
    match manager {
        Manager::Systemd => root()
            .parent()
            .unwrap()
            .join("systemd/user/newfm-prewarm.service"),
        Manager::OpenRC => root().parent().unwrap().join("rc/init.d/newfm-prewarm"),
        Manager::Runit => root().join("runit/newfm-prewarm/run"),
        Manager::Desktop => login_file(),
    }
}
fn login_file() -> PathBuf {
    root()
        .parent()
        .unwrap()
        .join("autostart/newfm-prewarm.desktop")
}
fn login(plan: &Plan, on: bool) -> Result<()> {
    let text = format!(
        "{MARK}\n[Desktop Entry]\nType=Application\nName=NewFM prewarm\nExec={} --prewarm-login\nNoDisplay=true\nTerminal=false\n",
        quote(&plan.exe, true)?
    );
    managed(&login_file(), on.then_some(&text), 0o600)
}

impl Plan {
    fn install(&self) -> Result<()> {
        let shell = shell_words::quote(self.exe.to_str().context("Invalid application path")?);
        let text = match self.manager {
            Manager::Systemd => format!(
                "{MARK}\n[Unit]\nDescription=NewFM prewarm\nPartOf=graphical-session.target\n[Service]\nType=exec\nExecStart={} --prewarm-service\n[Install]\nWantedBy=default.target\n",
                quote(&self.exe, false)?
            ),
            Manager::Runit => format!("#!/bin/sh\n{MARK}\nexec {shell} --prewarm-service\n"),
            Manager::OpenRC => format!(
                "#!/sbin/openrc-run\n{MARK}\ncommand={shell}\ncommand_args=--prewarm-service\ncommand_background=yes\npidfile=\"$XDG_RUNTIME_DIR/newfm-prewarm.pid\"\n"
            ),
            Manager::Desktop => return Ok(()),
        };
        managed(&unit(self.manager), Some(&text), 0o700)?;
        if self.manager == Manager::Systemd {
            systemctl(&["daemon-reload"])?;
        }
        Ok(())
    }
    fn enable(&self) -> Result<()> {
        self.install()?;
        login(self, true)?;
        match self.manager {
            Manager::Systemd => systemctl(&["enable", "newfm-prewarm.service"])?,
            Manager::OpenRC => {
                fs::create_dir_all(root().parent().unwrap().join("rc/runlevels/default"))?;
                manager_command("rc-update", &["--user", "add", NAME, "default"])?;
            }
            _ => {}
        }
        Ok(())
    }
    fn start(&self) -> Result<()> {
        capture_display()?;
        if active() {
            return Ok(());
        }
        match self.manager {
            Manager::Systemd => systemctl(&["start", "newfm-prewarm.service"])?,
            Manager::OpenRC => manager_command("rc-service", &["--user", NAME, "start"])?,
            Manager::Runit => {
                let path = unit(self.manager);
                let dir = path.parent().unwrap();
                Command::new("runsv")
                    .arg(dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                for _ in 0..50 {
                    if dir.join("supervise/ok").exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                runit("up")?;
            }
            Manager::Desktop => {
                Command::new(&self.exe)
                    .arg("--prewarm-service")
                    .current_dir("/")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
            }
        }
        Ok(())
    }
    fn disable(&self, expiry: bool) -> Result<()> {
        login(self, false)?;
        match self.manager {
            Manager::Systemd => systemctl(&["disable", "newfm-prewarm.service"])?,
            Manager::OpenRC => manager_command("rc-update", &["--user", "del", NAME, "default"])?,
            _ => {}
        }
        self.stop(expiry)
    }
    fn stop(&self, expiry: bool) -> Result<()> {
        match self.manager {
            Manager::Systemd if !expiry => systemctl(&["stop", "newfm-prewarm.service"])?,
            Manager::OpenRC if expiry => manager_command("rc-service", &["--user", NAME, "zap"])?,
            Manager::OpenRC if active() => {
                manager_command("rc-service", &["--user", NAME, "stop"])?
            }
            Manager::Runit if active() => runit("exit")?,
            Manager::Desktop => {
                signal(b"stop");
            }
            _ => {}
        }
        Ok(())
    }
}
fn runit(action: &str) -> Result<()> {
    let path = unit(Manager::Runit);
    manager_command(
        "sv",
        &[
            action,
            path.parent()
                .unwrap()
                .to_str()
                .context("Invalid service directory")?,
        ],
    )
}

// Managers often start before the compositor. Refresh just the launcher's
// session keys at graphical login, never the full shell environment.
fn capture_display() -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let vars: Vec<_> = activation::SESSION_KEYS
        .iter()
        .map(|key| env::var_os(key).map(|v| v.as_bytes().to_vec()))
        .collect();
    let bytes = serde_json::to_vec(&vars)?;
    let file = runtime().join("session.json");
    if fs::read(&file).ok().as_ref() != Some(&bytes) {
        write(&file, &bytes, 0o600)?;
        signal(b"refresh");
    }
    Ok(())
}
fn signal(message: &[u8]) {
    if let Ok(s) = std::os::unix::net::UnixDatagram::unbound() {
        let _ = s.set_nonblocking(true);
        let _ = s.send_to(message, runtime().join("control"));
    }
}

fn worker(plan: &Plan) -> Result<std::process::Child> {
    use std::os::unix::ffi::OsStringExt;
    // A window becomes an independent application when activated. A separate
    // scope keeps systemd's stop operation away from its windows and terminals.
    let mut cmd = if plan.manager == Manager::Systemd {
        let mut cmd = Command::new("systemd-run");
        cmd.args(["--user", "--scope", "--quiet", "--collect", "--"])
            .arg(&plan.exe);
        cmd
    } else {
        Command::new(&plan.exe)
    };
    if let Ok(bytes) = fs::read(runtime().join("session.json")) {
        let vars: Vec<Option<Vec<u8>>> = serde_json::from_slice(&bytes)?;
        ensure!(
            vars.len() == activation::SESSION_KEYS.len(),
            "Invalid session data"
        );
        for (&key, value) in activation::SESSION_KEYS.iter().zip(vars) {
            match value {
                Some(v) => cmd.env(key, std::ffi::OsString::from_vec(v)),
                None => cmd.env_remove(key),
            };
        }
    }
    Ok(cmd
        .arg("--managed-standby")
        .env_remove("DESKTOP_STARTUP_ID")
        .env_remove("XDG_ACTIVATION_TOKEN")
        .current_dir("/")
        .stdin(Stdio::piped())
        .spawn()?)
}

fn expire() -> Result<bool> {
    let _lock = lock()?;
    let Some(mut plan) = load()? else {
        return Ok(true);
    };
    if plan.expire(now()) {
        save(&plan)?;
        let _ = fs::remove_file(runtime().join("session.json"));
        plan.disable(true)?;
    }
    Ok(plan.mode != Mode::Enabled)
}

// The user manager may start before Sway imports its graphical environment.
// A desktop login hook delivers the exact launch context when available.
fn display_ready(plan: &Plan) -> bool {
    if runtime().join("session.json").exists()
        || env::var_os("WAYLAND_DISPLAY").is_some()
        || env::var_os("DISPLAY").is_some()
    {
        return true;
    }
    if plan.manager != Manager::Systemd {
        return false;
    }
    let Ok(out) = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .output()
    else {
        return false;
    };
    let mut vars = Vec::new();
    let text = String::from_utf8_lossy(&out.stdout);
    let mut has_display = false;
    for &key in activation::SESSION_KEYS {
        let value = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_bytes().to_vec())
            .or_else(|| env::var_os(key).map(|s| s.into_encoded_bytes()));
        if matches!(key, "DISPLAY" | "WAYLAND_DISPLAY") && value.is_some() {
            has_display = true;
        }
        vars.push(value);
    }
    has_display
        && serde_json::to_vec(&vars)
            .is_ok_and(|bytes| write(&runtime().join("session.json"), &bytes, 0o600).is_ok())
}

fn supervise() -> Result<()> {
    use std::os::unix::net::UnixDatagram;
    fs::create_dir_all(runtime())?;
    let guard = fs::File::create(runtime().join("running"))?;
    guard.try_lock().context("Already running")?;
    let socket = runtime().join("control");
    let _ = fs::remove_file(&socket);
    let control = UnixDatagram::bind(&socket)?;
    let mut pipe = None;
    let mut generation = 0u64;
    let mut retry = 0;
    loop {
        if expire()? {
            break;
        }
        let Some(plan) = load()? else { break };
        if pipe.is_none() && now() >= retry && !display_ready(&plan) {
            retry = now() + 15;
        }
        if pipe.is_none() && now() >= retry {
            let mut child = worker(&plan)?;
            pipe = child.stdin.take();
            generation += 1;
            let id = generation;
            let notify = control.try_clone()?;
            std::thread::spawn(move || {
                let _ = child.wait();
                let _ = notify.send_to(&id.to_le_bytes(), runtime().join("control"));
            });
            // A driver failure or missing display must not cause a respawn loop.
            retry = now() + 5;
        }
        let delay = plan
            .last_open
            .saturating_add(WEEK)
            .saturating_sub(now())
            .clamp(1, 60);
        let delay = if pipe.is_none() {
            delay.min(retry.saturating_sub(now()).max(1))
        } else {
            delay
        };
        control.set_read_timeout(Some(Duration::from_secs(delay)))?;
        let mut buf = [0; 64];
        match control.recv(&mut buf) {
            Ok(n) => match &buf[..n] {
                b"stop" => break,
                b"refresh" => {
                    pipe = None;
                    retry = 0;
                }
                msg if msg == generation.to_le_bytes() => pipe = None,
                _ => {}
            },
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub fn dispatch(arg: &std::ffi::OsStr) -> Option<Result<()>> {
    if arg == "--prewarm-service" {
        return Some(supervise());
    }
    if arg != "--prewarm-login" {
        return None;
    }
    Some((|| {
        if expire()? {
            return Ok(());
        }
        if let Some(plan) = load()? {
            plan.start()?;
        }
        Ok(())
    })())
}

// Executed off the first-frame path. A stopped service stays stopped until
// login. Only an automatic seven-day suspension is undone by opening a window.
pub fn opened() -> Result<()> {
    if !state().exists() {
        return Ok(());
    }
    let _lock = lock()?;
    let Some(mut plan) = load()? else {
        return Ok(());
    };
    if plan.mode == Mode::Disabled {
        return Ok(());
    }
    let wake = plan.opened(now());
    if wake {
        plan.enable()?;
    }
    save(&plan)?;
    if wake {
        plan.start()?;
    } else {
        capture_display()?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Inspect,
    Enable,
    Start,
    Stop,
    Disable,
    Remove,
}
#[derive(Default)]
pub struct Panel {
    pub busy: bool,
    pub label: String,
    pub enabled: bool,
    pub installed: bool,
    pub running: bool,
    pub error: Option<String>,
}
fn change(action: Action) -> Result<()> {
    if action == Action::Inspect {
        return Ok(());
    }
    let _lock = lock()?;
    let existing = load()?;
    let mut plan = existing.clone().unwrap_or(Plan {
        manager: Manager::detect(),
        mode: Mode::Disabled,
        last_open: now(),
        exe: executable()?,
    });
    match action {
        Action::Enable => {
            plan.exe = executable()?;
            plan.last_open = now();
            plan.enable()?;
            plan.mode = Mode::Enabled;
            save(&plan)?;
            plan.start()?;
        }
        Action::Start if plan.mode == Mode::Enabled => plan.start()?,
        Action::Stop => plan.stop(false)?,
        Action::Disable | Action::Remove if existing.is_some() => {
            let was_enabled = plan.mode == Mode::Enabled;
            plan.mode = Mode::Disabled;
            save(&plan)?;
            if was_enabled || action == Action::Disable {
                plan.disable(false)?;
            } else if active() {
                plan.stop(false)?;
            }
            let _ = fs::remove_file(runtime().join("session.json"));
            if action == Action::Remove {
                managed(&unit(plan.manager), None, 0o600)?;
                if plan.manager == Manager::Systemd {
                    systemctl(&["daemon-reload"])?;
                }
                fs::remove_file(state())?;
            }
        }
        _ => bail!("Refresh settings and try again"),
    }
    Ok(())
}
pub fn update(action: Action) -> Panel {
    let result = change(action).and_then(|_| {
        if action == Action::Inspect {
            return Ok(());
        }
        let starting = matches!(action, Action::Enable | Action::Start);
        for _ in 0..100 {
            if active() == starting {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!(
            "The prewarm service did not {}. Check the user service log.",
            if starting { "start" } else { "stop" }
        )
    });
    let plan = load();
    let error = result
        .err()
        .or_else(|| plan.as_ref().err().map(|e| anyhow::anyhow!("{e:#}")))
        .map(|e| format!("{e:#}"));
    let plan = plan.unwrap_or_default();
    let enabled = plan.as_ref().is_some_and(|p| p.mode == Mode::Enabled);
    let running = active();
    let manager = plan.as_ref().map_or_else(Manager::detect, |p| p.manager);
    let status = if running {
        "Running"
    } else if enabled {
        "Stopped"
    } else if plan.is_some() {
        "Disabled"
    } else {
        "Not installed"
    };
    Panel {
        busy: false,
        label: format!("{} · {status}", manager.label()),
        enabled,
        installed: plan.is_some(),
        running,
        error,
    }
}
