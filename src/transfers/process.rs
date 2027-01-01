use super::*;
use crate::runner::Setup;
use journal::Journal;
use portable_pty::{CommandBuilder, PtySize};
use std::{sync::mpsc, thread, time::Instant};

enum Event {
    Output(Vec<u8>),
    Console(Input),
    Closed,
    Exit(u32),
}

fn command(request: &Request) -> CommandBuilder {
    let plan = &request.plan;
    let mut cmd = CommandBuilder::new(&plan.program);
    if let Some(host) = std::env::var_os("NEWFM_HOST_PATH") {
        cmd.env("PATH", host);
        cmd.env_remove("FONTCONFIG_FILE");
        cmd.env_remove("NEWFM_HOST_PATH");
        cmd.env_remove("NEWFM_HOST_FONTS");
        if let Some(fonts) = std::env::var_os("NEWFM_HOST_FONTS") {
            cmd.env("FONTCONFIG_FILE", fonts)
        }
    }
    cmd.cwd(&plan.cwd);
    cmd.args(&plan.args);
    for (key, value) in &plan.env {
        cmd.env(key, value)
    }
    cmd.env("TERM", "xterm-256color");
    if request.runtime.is_none() {
        for (key, value) in [
            ("LC_ALL", "C"),
            ("SYSTEMD_COLORS", "0"),
            ("NO_COLOR", "1"),
            ("PAGER", "cat"),
            ("DEBIAN_FRONTEND", "noninteractive"),
        ] {
            cmd.env(key, value)
        }
    }
    cmd
}
fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(1, 300),
        cols: cols.clamp(2, 600),
        ..Default::default()
    }
}
const PUBLISH: Duration = Duration::from_millis(120);
struct Output {
    parser: vt100::Parser,
    setup: Setup,
    dirty: bool,
    last: Instant,
    cancelled: bool,
    failed: Option<&'static str>,
    launched: bool,
    partial: Vec<u8>,
    forward: bool,
}
impl Output {
    fn new(runtime: bool, forward: bool) -> Self {
        Self {
            parser: vt100::Parser::new(20.try_into().unwrap(), 160.try_into().unwrap(), 0),
            setup: Setup::new(!runtime),
            dirty: false,
            last: Instant::now() - PUBLISH,
            cancelled: false,
            failed: None,
            launched: false,
            partial: vec![],
            forward,
        }
    }
    fn update(&mut self, record: &mut Journal, line: &str) {
        let stage = self.setup.stage;
        let job = &mut record.job;
        if let Some(stage) = stage {
            let rate = dialogue::rate(line);
            if job.stage != stage.label || job.percent != stage.percent || job.rate != rate {
                job.stage = stage.label.into();
                job.percent = stage.percent;
                job.rate = rate;
                self.dirty = true
            }
        }
    }
    fn publish(&mut self, record: &mut Journal, now: bool) {
        if self.dirty && (now || self.last.elapsed() >= PUBLISH) {
            // Do not abandon a live install if its UI state can no longer be written.
            self.dirty = record.publish().is_err();
            self.last = Instant::now();
        }
    }
    fn package(&mut self, record: &mut Journal, bytes: &[u8]) {
        self.parser.process(bytes);
        let screen = self.parser.screen();
        let row = screen.cursor_position().0;
        let cols = screen.size().1.get();
        let current = screen.contents_between(row, 0, row, cols);
        let tail = screen.contents_between(row.saturating_sub(2), 0, row, cols);
        self.setup.observe(&tail);
        self.update(record, tail.trim_end().lines().last().unwrap_or_default());
        if let Some(err) = dialogue::failure(&tail) {
            self.failed = Some(err)
        }
        // A line of scrollback is not an outstanding prompt. Require a live
        // input cursor on the question itself and bind each response to it.
        // SSH output is display-only. Never turn a remote line into a
        // local authentication or installer prompt.
        let candidate = if record.job.origin != Tool::Remote
            && !current.trim().is_empty()
            && dialogue::pending(&current).is_some()
        {
            dialogue::pending(&screen_text(&self.parser))
        } else {
            None
        };
        let was = &record.job.question;
        let same = match (was, &candidate) {
            (Some(a), Some(b)) => a.kind == b.kind && a.title == b.title && a.detail == b.detail,
            (None, None) => true,
            _ => false,
        };
        if !same {
            record.job.question = candidate.and_then(|mut q| {
                q.nonce = journal::nonce().ok()?;
                Some(q)
            });
            if record.job.question.is_some() {
                record.job.stage = "Needs your approval".into();
                record.job.percent = None;
                record.job.rate = None;
            }
            self.dirty = true;
            self.publish(record, true);
        }
    }
    fn reply(&mut self, record: &mut Journal, writer: &mut impl Write) {
        if let Some(answer) = record.reply()
            && let Some(q) = record.job.question.take()
            && let Some(input) = q.kind.input(answer)
        {
            self.cancelled = matches!(answer, Answer::Abort | Answer::No);
            if q.kind == Kind::Unsupported {
                self.failed = Some("Installer needs an unsupported interactive choice");
            }
            if writer.write_all(input.as_bytes()).is_err() {
                self.failed = Some("The installer stopped responding")
            }
            record.job.stage = if self.cancelled {
                "Declining"
            } else {
                "Continuing"
            }
            .into();
            self.dirty = true;
            self.publish(record, true);
        }
    }
    fn runtime(&mut self, record: &mut Journal, socket: &mut UnixStream, mut bytes: &[u8]) {
        // Only launcher output passes through the progress parser. Once the
        // Windows program starts, the link carries its original bytes.
        while !self.launched && !bytes.is_empty() {
            let end = memchr::memchr2(b'\n', b'\r', bytes).map_or(bytes.len(), |i| i + 1);
            self.partial.extend_from_slice(&bytes[..end]);
            bytes = &bytes[end..];
            if self.partial.len() >= 4096
                || self
                    .partial
                    .last()
                    .is_some_and(|c| matches!(c, b'\n' | b'\r'))
            {
                self.runtime_line(record, socket)
            }
        }
        if !bytes.is_empty() {
            self.forward(socket, bytes)
        }
    }
    fn forward(&mut self, socket: &mut UnixStream, bytes: &[u8]) {
        if self.forward && send_packet(socket, bytes).is_err() {
            self.forward = false
        }
    }
    fn runtime_line(&mut self, record: &mut Journal, socket: &mut UnixStream) {
        let bytes = std::mem::take(&mut self.partial);
        let text = String::from_utf8_lossy(&bytes);
        let line = text.trim();
        if line.is_empty() {
            return;
        }
        // CR-only progress updates often overwrite a longer previous line.
        // Interpret each record independently while preserving its raw bytes.
        self.parser.process(b"\x1b[2J\x1b[H");
        self.parser.process(&bytes);
        let screen = screen_text(&self.parser);
        let line = screen.lines().last().unwrap_or(line).trim();
        let lower = line.to_ascii_lowercase();
        self.setup.observe(line);
        let launch = self.setup.finished();
        if launch
            || (![
                "info:", "debug:", "warning:", "warn:", "error:", "umu", "proton:", "[", "trace:",
            ]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
                && self.setup.stage.is_none()
                && !lower.contains("using ")
                && !lower.contains("is up to date"))
        {
            self.launched = true;
            self.dirty = false;
            record.finish(State::Completed, "Runtime ready");
            if !launch || lower.starts_with("wine:") || lower.starts_with("wineserver:") {
                self.forward(socket, &bytes)
            }
        } else {
            self.update(record, line)
        }
    }
}
fn screen_text(p: &vt100::Parser) -> String {
    let s = p.screen();
    s.contents_between(0, 0, s.cursor_position().0, s.size().1.get())
}

pub(super) fn run(
    mut request: Request,
    record: &mut Journal,
    socket: &mut UnixStream,
) -> Result<u32> {
    let runtime = request.runtime.is_some();
    let connected = request.runtime.as_ref().is_some_and(|c| c.connected);
    let _package = if !runtime && !matches!(request.origin, Tool::Services | Tool::Remote) {
        let lock = record.queue()?;
        record.job.stage = "Starting installer".into();
        record.publish()?;
        Some(lock)
    } else {
        None
    };
    let dims = request
        .runtime
        .as_ref()
        .map_or(size(20, 160), |c| size(c.rows, c.cols));
    let pair = portable_pty::native_pty_system().openpty(dims)?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let mut child = pair.slave.spawn_command(command(&request))?;
    drop(pair.slave);
    let mut kill = child.clone_killer();
    let services = std::mem::take(&mut request.services);
    drop(request);
    let (events, rx) = mpsc::sync_channel(16);
    let tx = events.clone();
    thread::spawn(move || {
        let mut buf = [0; 16384];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(Event::Output(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = tx.send(Event::Closed);
    });
    let tx = events.clone();
    thread::spawn(move || {
        let _ = tx.send(Event::Exit(child.wait().map_or(1, |s| s.exit_code())));
    });
    if connected && let Ok(mut recv) = socket.try_clone() {
        thread::spawn(move || {
            while let Ok(data) = packet(&mut recv) {
                let Ok(input) = serde_json::from_slice::<Input>(&data) else {
                    break;
                };
                if events.send(Event::Console(input)).is_err() {
                    break;
                }
            }
        });
    }
    let mut output = Output::new(runtime, connected);
    let mut eof = false;
    let mut exited = None;
    let mut received = Instant::now();
    let mut last_reply = Instant::now() - PUBLISH;
    loop {
        let wait = if exited.is_some()
            || output.dirty
            || record.job.question.is_some()
            || !output.partial.is_empty()
        {
            PUBLISH
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(wait) {
            Ok(Event::Console(input)) if connected => match input {
                Input::Text(input) => {
                    let _ = writer.write_all(input.as_bytes());
                }
                Input::Resize(r, c) => {
                    let _ = pair.master.resize(size(r, c));
                }
                Input::Terminate => {
                    let _ = kill.kill();
                }
            },
            Ok(Event::Output(bytes)) => {
                received = Instant::now();
                if runtime {
                    output.runtime(record, socket, &bytes)
                } else {
                    output.package(record, &bytes)
                }
            }
            Ok(Event::Exit(code)) => exited = Some((code, Instant::now())),
            Ok(Event::Closed) => eof = true,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
        if record.job.question.is_some() && last_reply.elapsed() >= PUBLISH {
            output.reply(record, &mut writer);
            last_reply = Instant::now()
        }
        if !output.partial.is_empty() && received.elapsed() >= Duration::from_millis(220) {
            output.runtime_line(record, socket)
        }
        output.publish(record, false);
        if exited.is_some_and(|(_, at)| eof || at.elapsed() > Duration::from_millis(550)) {
            break;
        }
    }
    if !output.partial.is_empty() {
        output.runtime_line(record, socket)
    }
    let code = exited.map_or(1, |v| v.0);
    if output.cancelled {
        record.finish(State::Cancelled, "Declined");
    } else if code == 0 {
        for service in services {
            record.job.stage = format!("Starting {}", service.label());
            record.job.percent = None;
            record.job.rate = None;
            record.job.question = None;
            let _ = record.publish();
            if let Err(e) = service.enable() {
                record.finish(
                    State::Failed,
                    &clean(
                        &format!(
                            "Packages installed. {} needs attention. {e}",
                            service.label()
                        ),
                        260,
                    ),
                );
                return Ok(1);
            }
        }
        record.finish(
            State::Completed,
            if runtime {
                "Runtime ready"
            } else {
                "Completed"
            },
        );
    } else if record.job.origin == Tool::Remote {
        record.finish(
            State::Failed,
            match code {
                255 => "SSH disconnected. Check the host before trying again.",
                3 => "The remote target changed. Refresh and try again.",
                4 => "Removing this package would remove other packages.",
                _ => "Remote action failed. Check permissions and required programs on the host.",
            },
        )
    } else if let Some(reason) = output.failed {
        record.finish(State::Failed, reason)
    } else if code == 126 || code == 127 {
        record.finish(
            State::Failed,
            "Approval declined or the required program is unavailable",
        );
    } else {
        record.finish(State::Failed, &format!("Operation failed (exit {code})"));
    }
    Ok(code)
}
