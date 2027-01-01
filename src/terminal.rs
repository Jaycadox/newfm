use super::*;
use crate::transfers::Input as ConsoleInput;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    sync::Mutex,
    thread,
};
use ui::appearance::units;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CloseAction {
    #[default]
    Ask,
    Detach,
    Terminate,
}

#[derive(Clone, Copy)]
pub struct Prompt {
    pub id: Option<usize>,
    pub remember: bool,
}

#[derive(Default)]
pub struct Dock {
    pub visible: bool,
    pub tabs: ScrollHandle,
    pub active: usize,
    pub ratio: Option<f32>,
    pub resizing: bool,
    pub height: Option<f32>,
    pub sizing_height: bool,
    pub font: Option<f32>,
    pub base_size: Option<f32>,
    pub family: SharedString,
    pub face: typefaces::Face,
    pub panes: Vec<usize>,
    pub sessions: std::collections::BTreeMap<usize, Shell>,
    pub prompt: Option<Prompt>,
    next: usize,
}
// Let the VT parser assemble fragmented requests, including ones split across reads.
struct Replies(std::sync::mpsc::Sender<ConsoleInput>);
impl vt100::Callbacks for Replies {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        op: char,
    ) {
        let number = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let response = match (first, op, number) {
            (None, 'c', 0) => "\x1b[?1;2c".into(),
            (Some(b'>'), 'c', 0) => "\x1b[>0;1;0c".into(),
            (None, 'n', 5) => "\x1b[0n".into(),
            (None, 'n', 6) => {
                let (r, c) = screen.cursor_position();
                format!("\x1b[{};{}R", r + 1, c + 1)
            }
            _ => return,
        };
        let _ = self.0.send(ConsoleInput::Text(response));
    }
}
pub struct Shell {
    pub dir: PathBuf,
    pub program: Option<PathBuf>,
    pub exit: Option<u32>,
    pub revealed: bool,
    // Runtime workers own their PTY across browser restarts.
    master: Option<Box<dyn MasterPty + Send>>,
    killer: Option<Box<dyn ChildKiller + Send + Sync>>,
    pidfd: Option<std::os::fd::OwnedFd>,
    input: std::sync::mpsc::Sender<ConsoleInput>,
    parser: Arc<Mutex<vt100::Parser<Replies>>>,
}

impl Shell {
    pub fn title(&self) -> String {
        let mut title = label(self.program.as_ref().unwrap_or(&self.dir));
        if let Some(status) = self.exit {
            title.push_str(&format!(" · exit {status}"));
        }
        title
    }
    fn running(&self) -> bool {
        self.program.is_some() && self.exit.is_none()
    }

    fn detach(&mut self) -> anyhow::Result<()> {
        // Keep the master open and drain further writes even after NewFM exits.
        // The helper exits at PTY EOF and never receives a shell command.
        let Some(master) = &self.master else {
            return Ok(());
        };
        let fd = duplicate(&**master)?;
        let mut drain = Command::new("/usr/bin/cat")
            .stdin(fd)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        thread::spawn(move || {
            let _ = drain.wait();
        });
        self.killer = None;
        self.pidfd = None;
        Ok(())
    }
}
impl Drop for Shell {
    fn drop(&mut self) {
        if self.exit.is_some() {
            return;
        }
        if let Some(fd) = self.pidfd.take() {
            use rustix::process::{Signal, pidfd_send_signal};
            if pidfd_send_signal(&fd, Signal::TERM).is_ok() {
                thread::spawn(move || {
                    thread::sleep(Duration::from_secs(2));
                    let _ = pidfd_send_signal(fd, Signal::KILL);
                });
            }
        } else if let Some(mut killer) = self.killer.take() {
            let _ = killer.kill();
        }
    }
}

fn duplicate(master: &dyn MasterPty) -> anyhow::Result<std::os::fd::OwnedFd> {
    use std::os::fd::BorrowedFd;
    let fd = master
        .as_raw_fd()
        .ok_or_else(|| anyhow::anyhow!("No terminal descriptor"))?;
    // SAFETY: the borrowed master owns the descriptor throughout the duplication.
    Ok(unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?)
}
impl Dock {
    pub fn new(fonts: &typefaces::Fonts) -> Self {
        Self {
            family: fonts.monospace.clone().into(),
            face: fonts.monospace_face,
            base_size: Some(fonts.monospace_size),
            ..Default::default()
        }
    }
    pub fn font_family(&self, w: &Window) -> SharedString {
        if self.family.is_empty() {
            mono(w).into()
        } else {
            self.family.clone()
        }
    }
    pub fn font_size(&self) -> f32 {
        self.font.or(self.base_size).unwrap_or(typefaces::MONO_SIZE)
    }
    pub fn line(&self) -> f32 {
        units(self.font_size() * 1.4).round()
    }
    pub fn height(&self, w: &Window) -> f32 {
        let h = f32::from(ui::content_bounds(w).size.height);
        self.height
            .unwrap_or_else(|| {
                (h * 0.32 / self.line()).clamp(4., 28.).floor() * self.line() + units(39.)
            })
            .clamp(units(84.), (h - units(135.)).max(units(84.)))
    }
    pub fn zoom(&mut self, key: &str) {
        self.font = match key {
            "0" => None,
            "-" => Some((self.font_size() - 1.).max(8.)),
            _ => Some((self.font_size() + 1.).min(36.)),
        };
    }
    pub fn dimensions(&self, w: &Window, share: f32) -> PtySize {
        self.fit(
            w,
            f32::from(ui::content_bounds(w).size.width) * share,
            self.height(w) - units(29.),
        )
    }
    pub fn fit(&self, w: &Window, width: f32, height: f32) -> PtySize {
        let fonts = w.text_system();
        let advance = fonts
            .advance(
                fonts.resolve_font(&self.face.font(self.font_family(w))),
                px(units(self.font_size())),
                '0',
            )
            .map(|size| f32::from(size.width))
            .unwrap_or(8.)
            .max(1.);
        PtySize {
            rows: ((height - units(10.)) / self.line()).clamp(1., 300.) as u16,
            cols: ((width - units(24.)) / advance).clamp(2., 600.) as u16,
            ..Default::default()
        }
    }
}
struct Started {
    shell: Shell,
    output: async_channel::Receiver<()>,
    done: async_channel::Receiver<u32>,
}

// UMU downloads may continue after the last window closes. The worker
// strips launcher progress and relays only the running program's console.
fn start_runtime(
    plan: runner::Plan,
    title: PathBuf,
    size: PtySize,
    mode: ProgramTerminal,
) -> anyhow::Result<Option<Started>> {
    let connected = mode != ProgramTerminal::Never;
    let dir = plan.cwd.clone();
    let (_, mut stream) = transfers::submit(
        activation::Tool::Windows,
        label(&title),
        plan,
        Some(transfers::Console {
            rows: size.rows,
            cols: size.cols,
            connected,
        }),
    )?;
    if !connected {
        return Ok(None);
    }
    let mut writer = transfers::Link(stream.0.try_clone()?);
    let (input, keys) = std::sync::mpsc::channel::<ConsoleInput>();
    let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
        size.rows.try_into()?,
        size.cols.try_into()?,
        3000,
        Replies(input.clone()),
    )));
    let output = parser.clone();
    let (tx, rx) = async_channel::bounded(1);
    let (exit, done) = async_channel::bounded(1);
    thread::spawn(move || {
        while let Ok(Some(data)) = stream.receive() {
            if tx.is_closed() {
                return;
            }
            output.lock().unwrap().process(&data);
            let _ = tx.try_send(());
        }
        let mut code = [0; 4];
        if stream.0.read_exact(&mut code).is_ok() {
            let _ = exit.try_send(u32::from_le_bytes(code));
        }
    });
    thread::spawn(move || {
        for key in keys {
            if writer.send(&key).is_err() {
                break;
            }
        }
    });
    Ok(Some(Started {
        shell: Shell {
            dir,
            program: Some(title),
            revealed: mode == ProgramTerminal::Always,
            exit: None,
            master: None,
            killer: None,
            pidfd: None,
            input,
            parser,
        },
        output: rx,
        done,
    }))
}
fn start(
    dir: PathBuf,
    program: Option<PathBuf>,
    args: &[String],
    size: PtySize,
) -> anyhow::Result<Started> {
    start_plan(dir, program, args, size, None)
}
fn start_plan(
    dir: PathBuf,
    program: Option<PathBuf>,
    args: &[String],
    size: PtySize,
    plan: Option<&runner::Plan>,
) -> anyhow::Result<Started> {
    let pair = portable_pty::native_pty_system().openpty(size)?;
    let mut cmd = match plan.map(|p| &p.program).or(program.as_ref()) {
        Some(path) => CommandBuilder::new(path),
        None => CommandBuilder::new_default_prog(),
    };
    if let Some(host) = std::env::var_os("NEWFM_HOST_PATH") {
        cmd.env("PATH", host);
        cmd.env_remove("FONTCONFIG_FILE");
        cmd.env_remove("NEWFM_HOST_PATH");
        cmd.env_remove("NEWFM_HOST_FONTS");
        if let Some(fonts) = std::env::var_os("NEWFM_HOST_FONTS") {
            cmd.env("FONTCONFIG_FILE", fonts);
        }
    }
    cmd.args(args);
    if let Some(p) = plan {
        cmd.args(&p.args);
        for (name, value) in &p.env {
            cmd.env(name, value);
        }
    }
    cmd.cwd(&dir);
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let mut reader = pair.master.try_clone_reader()?;
    // portable-pty's writer injects a newline and EOF on drop, which would
    // submit pending input when detaching a program.
    let mut writer = fs::File::from(duplicate(&*pair.master)?);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let pidfd = child
        .process_id()
        .and_then(|id| rustix::process::Pid::from_raw(id as i32))
        .and_then(|p| rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty()).ok());
    let killer = Some(child.clone_killer());
    let (input, keys) = std::sync::mpsc::channel::<ConsoleInput>();
    let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
        size.rows.try_into()?,
        size.cols.try_into()?,
        3000,
        Replies(input.clone()),
    )));
    let output = parser.clone();
    let (tx, rx) = async_channel::bounded(1);
    thread::spawn(move || {
        let mut buf = [0; 16384];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.is_closed() {
                break;
            }
            output.lock().unwrap().process(&buf[..n]);
            let _ = tx.try_send(());
        }
    });
    thread::spawn(move || {
        for key in keys {
            if let ConsoleInput::Text(key) = key
                && writer.write_all(key.as_bytes()).is_err()
            {
                break;
            }
        }
    });
    let (exit, done) = async_channel::bounded(1);
    thread::spawn(move || {
        let code = child.wait().map_or(1, |s| s.exit_code());
        let _ = exit.try_send(code);
    });
    Ok(Started {
        shell: Shell {
            dir,
            revealed: program.is_none(),
            program,
            exit: None,
            master: Some(pair.master),
            killer,
            pidfd,
            input,
            parser,
        },
        output: rx,
        done,
    })
}

impl Dock {
    pub fn share(&self, id: usize) -> f32 {
        if self.panes.len() < 2 {
            return 1.;
        }
        let left = self.ratio.unwrap_or(0.5);
        if self.panes[0] == id { left } else { 1. - left }
    }
    pub fn current(&self) -> Option<&Shell> {
        if self.visible {
            self.sessions.get(&self.active)
        } else {
            None
        }
    }
    pub fn select(&mut self, id: usize) {
        if !self.sessions.contains_key(&id) {
            return;
        }
        if !self.panes.contains(&id) {
            if let Some(slot) = self.panes.iter_mut().find(|slot| **slot == self.active) {
                *slot = id;
            } else {
                self.panes.push(id);
            }
        }
        self.active = id;
        self.visible = true;
        self.show_tab(id);
    }
    fn show_tab(&self, id: usize) {
        self.tabs.scroll_to_item(
            self.sessions
                .range(..id)
                .filter(|(_, sh)| sh.revealed)
                .count(),
        );
    }
    pub fn cycle(&mut self, back: bool) {
        let ids: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.revealed)
            .map(|(&id, _)| id)
            .collect();
        if let Some(i) = ids.iter().position(|&id| id == self.active) {
            self.select(ids[(i + if back { ids.len() - 1 } else { 1 }) % ids.len()])
        }
    }
    fn remove(&mut self, id: usize) {
        self.sessions.remove(&id);
        self.panes.retain(|&p| p != id);
        if self.active == id {
            if let Some(&next) = self.panes.first().or_else(|| {
                self.sessions
                    .iter()
                    .rev()
                    .find(|(_, s)| s.revealed)
                    .map(|(id, _)| id)
            }) {
                let shown = self.visible;
                self.select(next);
                self.visible = shown;
            } else {
                self.visible = false;
            }
        }
    }
    pub fn show(
        &mut self,
        dir: PathBuf,
        w: &Window,
        cx: &mut Context<Browser>,
    ) -> anyhow::Result<()> {
        // Opening the dock explicitly gives access to programs waiting for
        // input without a prompt. They never open the dock on their own.
        for sh in self.sessions.values_mut() {
            sh.revealed = true;
        }
        if self
            .sessions
            .get(&self.active)
            .is_some_and(|s| s.dir == dir)
        {
            self.visible = true;
        } else if let Some((&id, _)) = self
            .sessions
            .iter()
            .rev()
            .find(|(_, s)| s.dir == dir && s.program.is_none())
        {
            self.select(id);
        } else {
            self.new_shell(dir, false, w, cx)?;
        }
        Ok(())
    }
    pub fn new_shell(
        &mut self,
        dir: PathBuf,
        split: bool,
        w: &Window,
        cx: &mut Context<Browser>,
    ) -> anyhow::Result<()> {
        if split && self.panes.len() > 1 {
            self.panes = vec![self.active];
            return Ok(());
        }
        let job = start(
            dir,
            None,
            &[],
            self.dimensions(
                w,
                if split {
                    1. - self.ratio.unwrap_or(0.5)
                } else {
                    self.share(self.active)
                },
            ),
        )?;
        self.attach(job, split, cx);
        Ok(())
    }
    fn attach(&mut self, job: Started, split: bool, cx: &mut Context<Browser>) {
        let Started {
            shell,
            output,
            done,
        } = job;
        self.next += 1;
        let id = self.next;
        let reveal = shell.revealed;
        self.sessions.insert(id, shell);
        if reveal {
            if split {
                self.panes.push(id);
            }
            self.select(id);
        }
        cx.spawn(async move |this, cx| {
            // Drain pending output first so a short command can't disappear
            // before its last frame (or even its first frame) is displayed.
            while output.recv().await.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(10))
                    .await;
                if !this
                    .update(cx, |s, cx| {
                        let dock = &mut s.dock;
                        let Some(sh) = dock.sessions.get_mut(&id) else {
                            return false;
                        };
                        if !sh.revealed {
                            sh.revealed = true;
                            // Delayed output must never redirect a user's keystrokes.
                            if dock.visible {
                                dock.show_tab(id);
                            } else {
                                dock.select(id);
                            }
                            cx.notify();
                        } else if dock.visible && (s.workspace.custom() || dock.panes.contains(&id))
                        {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    return;
                }
            }
            let code = done.recv().await.unwrap_or(1);
            let _ = this.update(cx, |s, cx| {
                let dock = &mut s.dock;
                let Some(sh) = dock.sessions.get_mut(&id) else {
                    return;
                };
                sh.exit = Some(code);
                if !sh.revealed || sh.program.is_none() {
                    if code != 0 && sh.program.is_some() {
                        s.message = sh.title();
                    }
                    dock.remove(id);
                }
                if dock.prompt.is_some_and(|p| p.id == Some(id)) {
                    dock.prompt = None;
                }
                cx.notify()
            });
        })
        .detach();
    }

    pub fn request_close(
        &mut self,
        id: Option<usize>,
        action: CloseAction,
    ) -> anyhow::Result<bool> {
        let running: Vec<_> = self
            .sessions
            .iter()
            .filter(|(k, s)| {
                id.is_none_or(|id| id == **k) && s.running() && (s.master.is_some() || s.revealed)
            })
            .map(|(&k, _)| k)
            .collect();
        if !running.is_empty() && action == CloseAction::Ask {
            self.prompt = Some(Prompt {
                id,
                remember: false,
            });
            return Ok(false);
        }
        let targets = match id {
            Some(k) => vec![k],
            None => running,
        };
        for k in targets {
            if action == CloseAction::Detach
                && let Some(sh) = self.sessions.get_mut(&k)
                && sh.running()
            {
                sh.detach()?;
            } else if action == CloseAction::Terminate
                && let Some(sh) = self.sessions.get(&k)
                && sh.master.is_none()
                && sh.running()
            {
                let _ = sh.input.send(ConsoleInput::Terminate);
            }
            self.remove(k);
        }
        self.prompt = None;
        Ok(true)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProgramTerminal {
    #[default]
    OnOutput,
    Always,
    Never,
}

pub fn read_launch<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ProgramTerminal, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Mode(ProgramTerminal),
        LegacyOff(bool),
    }
    Ok(match serde::Deserialize::deserialize(d)? {
        Stored::Mode(mode) => mode,
        Stored::LegacyOff(true) => ProgramTerminal::Never,
        Stored::LegacyOff(false) => ProgramTerminal::OnOutput,
    })
}

pub enum LaunchMode {
    Default(PtySize),
    Show(PtySize),
    Off,
}

enum Launch {
    Independent,
    Program(Started),
    Desktop(PathBuf),
}

impl Browser {
    pub fn program_mode(&self, w: &Window) -> LaunchMode {
        LaunchMode::Default(self.dock.dimensions(w, self.dock.share(self.dock.active)))
    }
    pub fn launch_plan(
        &mut self,
        plan: runner::Plan,
        title: PathBuf,
        mode: ProgramTerminal,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let size = self.dock.dimensions(w, self.dock.share(self.dock.active));
        let task = cx.background_executor().spawn(async move {
            plan.prepare_prefix()?;
            if plan.env.contains_key("GAMEID") {
                return start_runtime(plan, title, size, mode);
            }
            if mode == ProgramTerminal::Never {
                use std::{os::unix::process::CommandExt, process::Stdio};
                let mut command = Command::new(&plan.program);
                Self::host_environment(&mut command);
                let mut child = command
                    .envs(&plan.env)
                    .args(&plan.args)
                    .current_dir(plan.cwd)
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok::<_, anyhow::Error>(None);
            }
            let mut job = start_plan(plan.cwd.clone(), Some(title), &[], size, Some(&plan))?;
            job.shell.revealed = mode == ProgramTerminal::Always;
            Ok(Some(job))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                match result {
                    Ok(Some(job)) => s.dock.attach(job, false, cx),
                    Ok(None) => {}
                    Err(e) => {
                        s.message = format!("Could not start program · {e:#}");
                    }
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub fn launch_file(&mut self, path: PathBuf, mode: LaunchMode, cx: &mut Context<Self>) {
        self.animate_open(&path, cx);
        let default_terminal = self.settings.program_terminal;
        let task = cx.background_executor().spawn(async move {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(&path)?;
            if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                let mut magic = [0; 4];
                if fs::File::open(&path)?.read_exact(&mut magic).is_ok()
                    && (magic == *b"\x7fELF" || magic.starts_with(b"#!"))
                {
                    let profile = properties::profile(&path, &meta)?;
                    let args = profile.args()?;
                    let dir = profile.cwd(&path)?;
                    let (size, show) = match mode {
                        LaunchMode::Default(size) => {
                            match profile.terminal.unwrap_or(default_terminal) {
                                ProgramTerminal::Never => (None, false),
                                ProgramTerminal::Always => (Some(size), true),
                                ProgramTerminal::OnOutput => (Some(size), false),
                            }
                        }
                        LaunchMode::Show(size) => (Some(size), true),
                        LaunchMode::Off => (None, false),
                    };
                    let Some(size) = size else {
                        use std::{os::unix::process::CommandExt, process::Stdio};
                        let mut cmd = Command::new(&path);
                        Self::host_environment(&mut cmd);
                        let mut child = cmd
                            .args(&args)
                            .current_dir(dir)
                            .process_group(0)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn()?;
                        thread::spawn(move || {
                            let _ = child.wait();
                        });
                        return Ok(Launch::Independent);
                    };
                    let mut job = start(dir, Some(path), &args, size)?;
                    job.shell.revealed = show;
                    return Ok(Launch::Program(job));
                }
            }
            Ok(Launch::Desktop(path))
        });
        cx.spawn(async move |view, cx| {
            let result: anyhow::Result<Launch> = task.await;
            let _ = view.update(cx, |s, cx| {
                match result {
                    Ok(Launch::Independent) => {}
                    Ok(Launch::Program(job)) => s.dock.attach(job, false, cx),
                    Ok(Launch::Desktop(path)) => s.external("xdg-open", path, cx),
                    Err(e) => s.message = format!("Could not launch: {e}"),
                }
                cx.notify()
            });
        })
        .detach();
    }
}
// Escape each argument separately for bash, zsh and fish. Never send literal
// terminal controls, even when the foreground program disables bracketed paste.
fn path_arguments(paths: &[PathBuf]) -> anyhow::Result<String> {
    let mut text = String::new();
    for path in paths {
        let path = std::path::absolute(path)?;
        let name = path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Cannot paste a non-UTF-8 path into the terminal"))?;
        for ch in name.chars() {
            anyhow::ensure!(
                !ch.is_control(),
                "Cannot paste a path containing control characters"
            );
            if !(ch.is_alphanumeric() || "/._-+:,@%".contains(ch)) {
                text.push('\\');
            }
            text.push(ch);
        }
        text.push(' ');
    }
    Ok(text)
}

impl Shell {
    pub fn insert_paths(&self, paths: &[PathBuf]) -> anyhow::Result<()> {
        let mut text = path_arguments(paths)?;
        let mut parser = self.parser.lock().unwrap();
        parser.screen_mut().set_scrollback(0);
        if parser.screen().bracketed_paste() {
            text = format!("\x1b[200~{text}\x1b[201~");
        }
        drop(parser);
        self.input.send(ConsoleInput::Text(text))?;
        Ok(())
    }

    pub fn key(&self, k: &Keystroke, cx: &mut App) {
        let m = k.modifiers;
        let key = k.key.as_str();
        let (app, paste) = {
            let mut p = self.parser.lock().unwrap();
            p.screen_mut().set_scrollback(0);
            (
                p.screen().application_cursor(),
                p.screen().bracketed_paste(),
            )
        };
        let mut text = match key {
            "v" if m.control && m.shift => {
                let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                    return;
                };
                let s = s.replace('\x1b', "");
                if paste {
                    format!("\x1b[200~{s}\x1b[201~")
                } else {
                    s
                }
            }
            "enter" => "\r".into(),
            "escape" => "\x1b".into(),
            "tab" => "\t".into(),
            "backspace" => "\x7f".into(),
            "delete" => "\x1b[3~".into(),
            "pageup" => "\x1b[5~".into(),
            "pagedown" => "\x1b[6~".into(),
            "up" | "down" | "right" | "left" | "home" | "end" => {
                let code = match key {
                    "up" => "A",
                    "down" => "B",
                    "right" => "C",
                    "left" => "D",
                    "home" => "H",
                    _ => "F",
                };
                format!("\x1b{}{code}", if app { "O" } else { "[" })
            }
            "space" => " ".into(),
            _ if m.control && key.len() == 1 => char::from(key.as_bytes()[0] & 31).to_string(),
            _ => k.key_char.clone().unwrap_or_else(|| {
                if key.chars().count() == 1 {
                    key.into()
                } else {
                    String::new()
                }
            }),
        };
        if m.alt {
            text.insert(0, '\x1b')
        }
        let _ = self.input.send(ConsoleInput::Text(text));
    }
    pub fn scroll(&self, delta: f32, line: f32, remainder: &mut f32) -> f32 {
        let mut parser = self.parser.lock().unwrap();
        let screen = parser.screen_mut();
        let (rows, extra) = motion::steps(
            screen.scrollback(),
            screen.scrollback_len(),
            line,
            remainder,
            delta,
        );
        if rows != 0 {
            screen.set_scrollback(screen.scrollback().saturating_add_signed(rows));
        }
        extra
    }
    pub fn lines(&self, focused: bool, size: PtySize) -> Vec<StyledText> {
        let mut p = self.parser.lock().unwrap();
        let dims = (size.rows.try_into().unwrap(), size.cols.try_into().unwrap());
        if p.screen().size() != dims
            && match &self.master {
                Some(master) => master.resize(size).is_ok(),
                None => self
                    .input
                    .send(ConsoleInput::Resize(size.rows, size.cols))
                    .is_ok(),
            }
        {
            p.screen_mut().set_size(dims.0, dims.1)
        }
        let s = p.screen();
        (0..size.rows)
            .map(|r| {
                let mut text = String::new();
                let mut styles = Vec::new();
                let mut last = None;
                let mut start = 0;
                for c in 0..size.cols {
                    let Some(cell) = s.cell(r, c) else { break };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let cursor = focused
                        && !s.hide_cursor()
                        && s.scrollback() == 0
                        && s.cursor_position() == (r, c);
                    let mut fg = color(cell.fgcolor(), 0xdce2e5);
                    let mut bg = color(cell.bgcolor(), 0x101213);
                    if cursor ^ cell.inverse() {
                        std::mem::swap(&mut fg, &mut bg)
                    }
                    let style = HighlightStyle {
                        color: Some(rgb(fg).into()),
                        // Default cells inherit the panel material. ANSI backgrounds,
                        // inverse video and the cursor remain fully opaque.
                        background_color: (!matches!(cell.bgcolor(), vt100::Color::Default)
                            || (cursor ^ cell.inverse()))
                        .then(|| rgb(bg).into()),
                        font_weight: cell.bold().then_some(FontWeight::BOLD),
                        ..Default::default()
                    };
                    if last != Some(style) {
                        if let Some(old) = last {
                            styles.push((start..text.len(), old));
                        }
                        start = text.len();
                        last = Some(style);
                    }
                    text.push_str(if cell.contents().is_empty() {
                        " "
                    } else {
                        cell.contents()
                    });
                }
                if let Some(style) = last {
                    styles.push((start..text.len(), style))
                }
                StyledText::new(text).with_highlights(styles)
            })
            .collect()
    }
}
fn color(c: vt100::Color, default: u32) -> u32 {
    use vt100::Color::*;
    match c {
        Default => default,
        Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        Idx(i @ 0..=15) => [
            0x35393b, 0xf47975, 0x87d69b, 0xe6bf76, 0x72b2fa, 0xd596f5, 0x65ced4, 0xdce2e5,
            0x92989c, 0xff998f, 0x98efa2, 0xffde89, 0x99ceff, 0xe4b1ff, 0x8be8ed, 0xffffff,
        ][i as usize],
        Idx(i @ 16..=231) => {
            let v = i - 16;
            let level = |n: u8| if n == 0 { 0 } else { 55 + n * 40 };
            u32::from_be_bytes([0, level(v / 36), level(v / 6 % 6), level(v % 6)])
        }
        Idx(i) => u32::from(8 + (i - 232) * 10) * 0x010101,
    }
}

#[cfg(test)]
mod tests {
    use super::{CloseAction, Replies, Settings};
    #[test]
    fn terminal_zoom_resets_to_configured_size() {
        let mut dock = super::Dock::new(&super::typefaces::Fonts {
            monospace_size: 15.5,
            ..Default::default()
        });
        dock.zoom("+");
        assert_eq!(dock.font_size(), 16.5);
        dock.zoom("0");
        assert_eq!(dock.font_size(), 15.5);
    }
    #[test]
    fn program_terminal_migrates_and_round_trips() {
        use super::ProgramTerminal::*;
        for (json, mode) in [
            ("{}", OnOutput),
            (r#"{"no_program_terminal":false}"#, OnOutput),
            (r#"{"no_program_terminal":true}"#, Never),
        ] {
            let s: Settings = serde_json::from_str(json).unwrap();
            assert_eq!(s.program_terminal, mode);
        }
        for mode in [OnOutput, Always, Never] {
            let s = Settings {
                program_terminal: mode,
                ..Default::default()
            };
            let saved = serde_json::to_string(&s).unwrap();
            assert!(!saved.contains("no_program_terminal"));
            assert_eq!(
                serde_json::from_str::<Settings>(&saved)
                    .unwrap()
                    .program_terminal,
                mode
            );
        }
    }
    #[test]
    fn close_preference_is_optional_and_persistent() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.close_program, CloseAction::Ask);
        for action in [
            CloseAction::Detach,
            CloseAction::Terminate,
            CloseAction::Ask,
        ] {
            settings.close_program = action;
            let saved = serde_json::to_vec(&settings).unwrap();
            assert_eq!(
                serde_json::from_slice::<Settings>(&saved)
                    .unwrap()
                    .close_program,
                action
            );
        }
    }
    #[test]
    fn dropped_paths_are_literal_arguments_without_a_return() {
        let paths = [
            "/tmp/one space",
            "/tmp/it's $HOME; (x) # * \\ ! `a`",
            "/tmp/写真",
        ];
        let args = super::path_arguments(&paths.map(Into::into)).unwrap();
        assert!(!args.contains(['\n', '\r']));
        let result = std::process::Command::new("sh")
            .args(["-c", &format!("printf '%s\\n' {args}")])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            paths
        );
        for name in ["/tmp/a\nb", "/tmp/\x1b[201~", "/tmp/a\tb"] {
            assert!(super::path_arguments(&[name.into()]).is_err());
        }
    }
    #[test]
    fn fragmented_fish_queries() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut parser = vt100::Parser::new_with_callbacks(
            10.try_into().unwrap(),
            30.try_into().unwrap(),
            0,
            Replies(tx),
        );
        for byte in b"abc\x1b[6n\x1b[0c\x1b[c" {
            parser.process(&[*byte]);
        }
        assert_eq!(
            rx.try_iter()
                .map(|input| match input {
                    super::ConsoleInput::Text(v) => v,
                    _ => panic!("expected terminal response"),
                })
                .collect::<Vec<_>>(),
            ["\x1b[1;4R", "\x1b[?1;2c", "\x1b[?1;2c"]
        );
    }
}
