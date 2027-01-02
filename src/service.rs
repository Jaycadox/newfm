//! User-only prewarming. The subscription is independent of appearance presets.
//! Only an actual browser launch (or explicit enable) renews the seven-day lease.
use crate::{
    activation,
    files::config,
    update::{registered_command, same},
};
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

pub(crate) mod meter;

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
    #[serde(default)]
    revision: String,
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
}

fn root() -> PathBuf {
    config().parent().unwrap().to_owned()
}
pub(crate) fn runtime() -> PathBuf {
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
    let (status, _, error) = crate::helper::capture(
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped()),
        Duration::from_secs(12),
        16 << 10,
    )
    .with_context(|| format!("Could not run {program}"))?;
    ensure!(
        status.success(),
        "{program} {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&error).trim()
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
pub fn executable() -> Result<PathBuf> {
    let mut exe = crate::worker::current_exe()?;
    if let Some(image) = crate::worker::image_file() {
        exe = image;
    } else if env::var_os("NEWFM_LAUNCHER").is_some_and(|v| {
        Path::new(&v) == exe.with_file_name("newfm-launch")
            || registered_command().as_ref() == Some(&exe.with_file_name("newfm-launch"))
    }) && exe.file_name().is_some_and(|v| v == "newfm")
        && exe.with_file_name("newfm-launch").is_file()
    {
        exe = exe.with_file_name("newfm-launch");
    }
    ensure!(
        exe.is_file(),
        "This installation has moved. Open the current copy of NewFM."
    );
    Ok(exe)
}

/// An account has one login subscription and one shared catalogue. A local
/// checkout or portable copy must never steal a managed login command.
fn owner(caller: &Path, previous: &Path, registered: Option<PathBuf>) -> PathBuf {
    if let Some(path) = registered {
        return path;
    }
    // A distro package can coexist with a development build as well.
    let packaged = |path: &Path| {
        use std::os::unix::fs::MetadataExt;
        ["/usr", "/opt", "/nix/store", "/app", "/bin"]
            .iter()
            .any(|p| path.starts_with(p))
            && fs::metadata(path).is_ok_and(|m| m.is_file() && m.uid() == 0)
    };
    if !packaged(caller) && packaged(previous) {
        previous.to_owned()
    } else {
        caller.to_owned()
    }
}
fn same_build(a: &Path, b: &Path) -> bool {
    fn application(exe: &Path) -> PathBuf {
        if exe.file_name().is_some_and(|name| name == "newfm-launch") {
            exe.with_file_name("newfm")
        } else {
            exe.to_owned()
        }
    }
    a == b || same(&application(a), &application(b))
}

/// Only the subscribed build gets the permanent renderer. A different copy
/// uses the ordinary three-minute fast startup window and its own endpoint.
pub fn serves(exe: &Path) -> bool {
    load().ok().flatten().is_some_and(|p| {
        p.mode == Mode::Enabled
            && same_build(exe, &p.exe)
            && revision(&p.exe).is_ok_and(|r| r == p.revision)
    })
}

fn revision(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let f = fs::metadata(path)?;
    let mut version = format!("{}-{}-{}-{}", f.dev(), f.ino(), f.ctime(), f.ctime_nsec());
    if path.file_name().is_some_and(|name| name == "newfm-launch") {
        version.push_str(&revision(&path.with_file_name("newfm"))?);
    }
    Ok(version)
}

// Start a fresh package, without inheriting paths into our temporary mount.
pub fn host_command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_remove("NEWFM_LAUNCHER");
    if activation::image_file().is_some() {
        for key in [
            "APPDIR",
            "APPIMAGE",
            "ARGV0",
            "OWD",
            "NEWFM_HOST_PATH",
            "NEWFM_HOST_FONTS",
            "FONTCONFIG_FILE",
        ] {
            cmd.env_remove(key);
        }
        for key in ["PATH", "FONTCONFIG_FILE"] {
            if let Some(value) = activation::session_value(key) {
                cmd.env(key, value);
            }
        }
    }
    cmd
}
pub(crate) fn quote(path: &Path, desktop: bool) -> Result<String> {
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
        "{MARK}\n[Desktop Entry]\nType=Application\nName=NewFM background service\nExec={} --prewarm-login\nNoDisplay=true\nTerminal=false\n",
        quote(&plan.exe, true)?
    );
    managed(&login_file(), on.then_some(&text), 0o600)
}

impl Plan {
    fn install(&self) -> Result<()> {
        let shell = shell_words::quote(self.exe.to_str().context("Invalid application path")?);
        let text = match self.manager {
            Manager::Systemd => format!(
                "{MARK}\n[Unit]\nDescription=NewFM background service\nPartOf=graphical-session.target\n[Service]\nType=exec\nExecStart={} --prewarm-service\n[Install]\nWantedBy=default.target\n",
                quote(&self.exe, false)?
            ),
            Manager::Runit => format!("#!/bin/sh\n{MARK}\nexec {shell} --prewarm-service\n"),
            Manager::OpenRC => format!(
                "#!/sbin/openrc-run\n{MARK}\ncommand={shell}\ncommand_args=--prewarm-service\ncommand_background=yes\npidfile=\"$XDG_RUNTIME_DIR/newfm-prewarm.pid\"\n"
            ),
            Manager::Desktop => return Ok(()),
        };
        let mode = if self.manager == Manager::Systemd {
            0o600
        } else {
            0o700
        };
        managed(&unit(self.manager), Some(&text), mode)?;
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
        let session_changed = capture_display()?;
        if active() {
            if session_changed {
                signal(b"refresh");
            }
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
                host_command(&self.exe)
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
fn capture_display() -> Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let vars: Vec<_> = activation::SESSION_KEYS
        .iter()
        .map(|key| activation::session_value(key).map(|v| v.as_bytes().to_vec()))
        .collect();
    let bytes = serde_json::to_vec(&vars)?;
    let file = runtime().join("session.json");
    if fs::read(&file).ok().as_ref() != Some(&bytes) {
        write(&file, &bytes, 0o600)?;
        return Ok(true);
    }
    Ok(false)
}
pub(crate) fn index_changed() {
    signal(b"catalog");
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
        let mut cmd = host_command(Path::new("systemd-run"));
        cmd.args(["--user", "--scope", "--quiet", "--collect", "--"])
            .arg(&plan.exe);
        cmd
    } else {
        host_command(&plan.exe)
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
        meter::unpublish();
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

// Changing builds keeps this process and its children, but not the threads
// that were waiting for them. Collect each one when it ends.
fn adopt_children() {
    let Ok(threads) = fs::read_dir("/proc/self/task") else {
        return;
    };
    for thread in threads.flatten() {
        let list = fs::read_to_string(thread.path().join("children")).unwrap_or_default();
        for child in list
            .split_whitespace()
            .filter_map(|p| p.parse::<i32>().ok())
        {
            if let Some(pid) = rustix::process::Pid::from_raw(child) {
                std::thread::spawn(move || {
                    let _ =
                        rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty());
                });
            }
        }
    }
}

fn supervise() -> Result<()> {
    // Before this process starts any children of its own.
    adopt_children();
    use std::os::unix::net::UnixDatagram;
    fs::create_dir_all(runtime())?;
    let guard = fs::File::create(runtime().join("running"))?;
    guard.try_lock().context("Already running")?;
    let socket = runtime().join("control");
    let _ = fs::remove_file(&socket);
    let control = UnixDatagram::bind(&socket)?;
    // Keep the socket reader independent of AppImage mounts, including
    // the mount that disappears when the supervisor changes builds.
    meter::refresh();
    let mut pipe = None;
    let mut generation = 0u64;
    let mut retry = 0;
    let mut loaded = None;
    let mut catalog = crate::catalog::Maintenance::default();
    let running = executable().ok().and_then(|exe| revision(&exe).ok());
    let mut attempted = None;
    let mut next_update = 0;
    loop {
        if expire()? {
            break;
        }
        let Some(plan) = load()? else { break };
        catalog.tick();
        // An atomic package upgrade can happen during standby. Release only
        // the parked renderer, even if the old binary is already unlinked.
        let current = revision(&plan.exe).ok();
        // Re-exec the supervisor in its existing service scope after a
        // confirmed owner change. CLOEXEC closes the parked renderer's pipe.
        // Activated windows no longer watch it and keep all their terminals.
        if current.as_ref() == Some(&plan.revision) && running != current && attempted != current {
            use std::os::unix::process::CommandExt;
            attempted = current.clone();
            // The AppImage runtime keeps an image mounted for as long as its
            // pipe is open. Release that one along with everything else.
            // SAFETY: this only marks descriptors. It closes none if exec fails.
            unsafe {
                libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                );
            }
            let error = host_command(&plan.exe).arg("--prewarm-service").exec();
            // If the new executable vanished, keep supervising and retry
            // when a different revision arrives.
            eprintln!("NewFM background service could not switch builds: {error}");
        }
        if now() >= next_update && current == running && current.as_ref() == Some(&plan.revision) {
            next_update = now().saturating_add(60);
            if let Err(e) = crate::update::automatic::wake(true) {
                eprintln!("NewFM scheduled check: {e:#}");
            }
        }
        if loaded != current {
            pipe = None;
            loaded = current;
            retry = 0;
        }
        if loaded.is_none() {
            retry = now() + 60;
        }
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
                b"catalog" => catalog.changed(),
                b"meter" => meter::refresh(),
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

/// Refresh a subscribed portable build in place. Another installation
/// (including a developer checkout) must never take over the subscription.
pub(crate) fn updated_portable(executable: &Path) -> Result<()> {
    if !state().exists() {
        return Ok(());
    }
    let _lock = lock()?;
    let Some(mut plan) = load()? else {
        return Ok(());
    };
    if plan.mode == Mode::Enabled && same_build(executable, &plan.exe) {
        let current = revision(&plan.exe)?;
        if plan.revision == current {
            return Ok(());
        }
        plan.revision = current;
        save(&plan)?;
        signal(b"refresh");
    }
    Ok(())
}

/// Keep existing login files pointing at the committed installation even
/// for --install-only. Do not enable, start or renew an inactive subscription.
pub fn retarget(installed: &Path) -> Result<()> {
    if !state().exists() {
        return Ok(());
    }
    let _lock = lock()?;
    let Some(mut plan) = load()? else {
        return Ok(());
    };
    if plan.mode != Mode::Enabled || now().saturating_sub(plan.last_open) >= WEEK {
        return Ok(());
    }
    if plan.bind(installed.to_owned(), false)? {
        save(&plan)?;
        signal(b"refresh");
    }
    Ok(())
}

impl Plan {
    fn bind(&mut self, exe: PathBuf, wake: bool) -> Result<bool> {
        let revision = revision(&exe)?;
        let rewrite =
            wake || self.exe != exe || !unit(self.manager).is_file() || !login_file().is_file();
        let changed = rewrite || self.revision != revision;
        self.exe = exe;
        self.revision = revision;
        if rewrite {
            self.enable()?;
        }
        Ok(changed)
    }
}

// Only an automatic seven-day suspension is undone by opening a window.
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
    let caller = executable()?;
    let exe = owner(&caller, &plan.exe, registered_command());
    let owns_display = same_build(&caller, &exe);
    let changed = plan.bind(exe, wake)?;
    save(&plan)?;
    if wake || !active() {
        plan.start()?;
    } else {
        if changed || meter::missing_reader() {
            signal(b"meter");
        }
        // A developer shell can have a different GPU, PATH, compositor and
        // font configuration. Keep the installed renderer on its session.
        let session_changed = owns_display && capture_display()?;
        if changed || session_changed || (owns_display && crate::standby::managed()) {
            // Refill a consumed slot, or switch to a new build. The previous
            // window has stopped listening to the pipe and stays interactive.
            signal(b"refresh");
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Inspect,
    Enable,
    Disable,
    GrantPower,
    RepairPower,
    RevokePower,
}
#[derive(Default)]
pub struct Panel {
    pub busy: bool,
    pub enabled: bool,
    pub power: meter::Status,
    pub other_copy: Option<PathBuf>,
    pub error: Option<String>,
}
fn change(action: Action) -> Result<()> {
    match action {
        Action::Inspect => return Ok(()),
        Action::GrantPower | Action::RepairPower | Action::RevokePower => {
            // Never hold the browser's startup lock during authentication.
            return meter::change(action);
        }
        _ => {}
    }
    let _lock = lock()?;
    let existing = load()?;
    if action == Action::Disable && existing.is_none() {
        return Ok(());
    }
    let mut plan = if let Some(plan) = existing {
        plan
    } else {
        Plan {
            manager: Manager::detect(),
            mode: Mode::Disabled,
            last_open: now(),
            exe: executable()?,
            revision: String::new(),
        }
    };
    match action {
        Action::Enable => {
            plan.exe = owner(&executable()?, &plan.exe, registered_command());
            plan.revision = revision(&plan.exe)?;
            plan.last_open = now();
            plan.enable()?;
            plan.mode = Mode::Enabled;
            save(&plan)?;
            let was_active = active();
            plan.start()?;
            if was_active {
                signal(b"refresh");
            }
        }
        Action::Disable => {
            let was_enabled = plan.mode == Mode::Enabled;
            plan.mode = Mode::Disabled;
            save(&plan)?;
            if was_enabled {
                plan.disable(false)?;
            } else if active() {
                plan.stop(false)?;
            }
            meter::unpublish();
            let _ = fs::remove_file(runtime().join("session.json"));
            if unit(plan.manager).try_exists()? {
                managed(&unit(plan.manager), None, 0o600)?;
                if plan.manager == Manager::Systemd {
                    systemctl(&["daemon-reload"])?;
                }
            }
        }
        Action::Inspect | Action::GrantPower | Action::RepairPower | Action::RevokePower => {
            unreachable!()
        }
    }
    Ok(())
}
pub fn update(action: Action) -> Panel {
    let result = change(action).and_then(|_| {
        if !matches!(action, Action::Enable | Action::Disable) {
            return Ok(());
        }
        let starting = action == Action::Enable;
        for _ in 0..100 {
            if active() == starting {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!(
            "The background service did not {}. Check the user service log.",
            if starting { "start" } else { "stop" }
        )
    });
    let plan = load();
    let error = result
        .err()
        .or_else(|| plan.as_ref().err().map(|e| anyhow::anyhow!("{e:#}")))
        .map(|e| format!("{e:#}"));
    let plan = plan.unwrap_or_default();
    Panel {
        busy: false,
        power: meter::status(),
        other_copy: plan
            .as_ref()
            .filter(|p| p.mode != Mode::Disabled)
            .filter(|p| executable().is_ok_and(|ours| !same_build(&ours, &p.exe)))
            .map(|p| p.exe.clone()),
        enabled: plan.is_some_and(|p| p.mode != Mode::Disabled),
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(manager: Manager, exe: PathBuf) -> Plan {
        Plan {
            manager,
            mode: Mode::Enabled,
            last_open: 100,
            exe,
            revision: String::new(),
        }
    }
    #[test]
    fn dormant_is_reversible_but_user_disable_is_sticky() {
        let mut plan = fixture(Manager::Desktop, "/app".into());
        assert!(!plan.expire(1));
        assert!(!plan.expire(WEEK + 99));
        assert!(plan.expire(WEEK + 100));
        assert!(!plan.expire(WEEK + 101));
        assert!(plan.opened(WEEK + 102));
        assert!(!plan.opened(WEEK + 103));
        assert!(!plan.expire(2 * WEEK + 102));
        plan.mode = Mode::Disabled;
        assert!(!plan.opened(4 * WEEK));
        assert_eq!(plan.mode, Mode::Disabled);
    }

    #[test]
    fn replacement_of_either_binary_changes_the_revision() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let gui = tmp.path().join("newfm");
        let launcher = tmp.path().join("newfm-launch");
        fs::write(&gui, "old")?;
        fs::write(&launcher, "old")?;
        for path in [&gui, &launcher] {
            let old = revision(&launcher)?;
            write(path, b"new", 0o700)?;
            assert_ne!(old, revision(&launcher)?);
        }
        Ok(())
    }

    #[test]
    fn service_installation_leaves_foreign_files_alone() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let existing = tmp.path().join("newfm.service");
        fs::write(&existing, b"mine")?;
        assert!(managed(&existing, Some(MARK), 0o600).is_err());
        assert!(managed(&existing, None, 0o600).is_err());
        assert_eq!(fs::read(&existing)?, b"mine");
        Ok(())
    }

    #[test]
    fn init_adapters_are_user_only() -> Result<()> {
        // Isolate environment and service tools from the test runner. No
        // command in this fixture can contact a real service manager.
        if env::var_os("NEWFM_ADAPTER_TEST").is_none() {
            let tmp = tempfile::tempdir()?;
            let mock = tmp.path().join("bin");
            fs::create_dir(&mock)?;
            for tool in ["systemctl", "rc-service", "rc-update", "sv", "runsv"] {
                write(
                    &mock.join(tool),
                    b"#!/bin/sh\necho \"$0 $*\" >> \"$HOME/calls\"\n",
                    0o700,
                )?;
            }
            let status = Command::new(env::current_exe()?)
                .args([
                    "--exact",
                    "service::tests::init_adapters_are_user_only",
                    "--nocapture",
                ])
                .env_clear()
                .env("NEWFM_ADAPTER_TEST", "1")
                .env("HOME", tmp.path())
                .env("XDG_RUNTIME_DIR", tmp.path())
                .env("PATH", &mock)
                .status()?;
            ensure!(status.success(), "isolated init adapters failed");
            return Ok(());
        }
        assert_eq!(
            env::var_os("PATH").unwrap(),
            crate::files::home().join("bin")
        );
        assert_eq!(
            env::var_os("XDG_RUNTIME_DIR").unwrap(),
            crate::files::home()
        );
        let exe = PathBuf::from("/opt/My NewFM/NewFM.AppImage");
        for manager in [Manager::Systemd, Manager::OpenRC, Manager::Runit] {
            let plan = fixture(manager, exe.clone());
            plan.enable()?;
            assert!(
                fs::read_to_string(login_file())?
                    .contains("Exec=\"/opt/My NewFM/NewFM.AppImage\" --prewarm-login")
            );
            let body = fs::read_to_string(unit(manager))?;
            assert!(body.contains("--prewarm-service"));
            if manager == Manager::Runit {
                let dir = unit(manager).parent().unwrap().join("supervise");
                fs::create_dir_all(&dir)?;
                fs::write(dir.join("ok"), [])?;
            }
            plan.start()?;
            let guard = fs::File::create(runtime().join("running"))?;
            guard.lock()?;
            save(&plan)?;
            change(Action::Disable)?;
            assert!(!login_file().exists());
            assert!(!unit(manager).exists());
            assert_eq!(load()?.unwrap().mode, Mode::Disabled);
            opened()?;
            assert!(!update(Action::Inspect).enabled);
        }
        let calls = fs::read_to_string(crate::files::home().join("calls"))?;
        for arg in [
            "systemctl --user --no-ask-password enable newfm-prewarm.service",
            "systemctl --user --no-ask-password stop newfm-prewarm.service",
            "rc-service --user newfm-prewarm start",
            "rc-update --user del newfm-prewarm default",
            "sv up ",
            "sv exit ",
        ] {
            assert!(calls.contains(arg), "{calls}");
        }
        Ok(())
    }
}
