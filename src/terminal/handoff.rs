//! A restart transfers the existing PTY or runtime socket. Only display
//! state crosses the private handoff connection. Never replay shell input
//! or infer a process to signal from a saved numeric PID.
use super::*;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use std::os::{
    fd::{AsRawFd, OwnedFd},
    unix::{ffi::OsStringExt, net::UnixStream},
};

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct Snapshot {
    items: Vec<Tab>,
    active: usize,
    visible: bool,
    return_focus: Option<usize>,
    panes: Vec<usize>,
    ratio: Option<f32>,
    height: Option<f32>,
    font: Option<f32>,
    x: f32,
    #[serde(skip)]
    incoming: Vec<(usize, Started)>,
    #[serde(skip)]
    pub handles: Vec<OwnedFd>,
}
#[derive(Serialize, Deserialize)]
struct Tab {
    id: usize,
    dir: Vec<u8>,
    program: Option<Vec<u8>>,
    revealed: bool,
    exit: Option<u32>,
    worker: bool,
    rows: u16,
    cols: u16,
    display: String,
    scroll: usize,
}

fn screen_text(screen: &vt100::Screen) -> String {
    let (rows, cols) = screen.size();
    let mut copy = vt100::Parser::new(rows, cols, 0);
    *copy.screen_mut() = screen.clone();
    let overlay = screen.alternate_screen().then(|| {
        let alt = screen.state_formatted();
        copy.process(b"\x1b[?1049l");
        alt
    });
    let mut text = String::new();
    let mut left = copy.screen().scrollback_len();
    if left > 0 {
        // Populate the scrollback before drawing the styled live screen.
        // This is terminal output, never written to the PTY itself.
        while left > 0 {
            copy.screen_mut().set_scrollback(left);
            let take = left.min(rows.get() as usize);
            for line in copy.screen().rows(0, cols.get()).take(take) {
                text.push_str(&line);
                text.push_str("\r\n");
            }
            left -= take;
        }
        for _ in 1..rows.get() {
            text.push_str("\r\n");
        }
    }
    copy.screen_mut().set_scrollback(0);
    text.push_str(&copy.screen().state_formatted());
    if let Some(overlay) = overlay {
        text.push_str("\x1b[?1049h");
        text.push_str(&overlay);
    }
    text
}

impl Dock {
    pub(crate) fn resume_readers(&self) {
        for sh in self.sessions.values() {
            sh.gate.resume();
        }
    }
    pub(crate) fn snapshot(&self) -> Result<Snapshot> {
        ensure!(
            self.starting == 0,
            "Wait for the program to finish starting"
        );
        ensure!(
            self.prompt.is_none(),
            "Finish the terminal close prompt before restarting"
        );
        ensure!(
            self.sessions.len() <= 64,
            "Close some terminals before restarting"
        );
        let mut result = Snapshot {
            active: self.active,
            visible: self.visible,
            return_focus: self.return_focus,
            panes: self.panes.clone(),
            ratio: self.ratio,
            height: self.height,
            font: self.font,
            x: self.tabs.offset().x.into(),
            ..Snapshot::default()
        };
        let mut bytes = 0;
        for (&id, sh) in &self.sessions {
            sh.gate.pause()?;
            if sh.exit.is_none() {
                let fd = sh.channel.handle().context("Terminal disconnected")?;
                result.handles.push(fd.try_clone_to_owned()?);
                if sh.channel.local() {
                    result.handles.push(sh.pidfd.as_ref().context(
                        "This system cannot pass a running terminal to a new window. Close it first."
                    )?.try_clone()?);
                }
            }
            let parser = sh.parser.lock().unwrap();
            let screen = parser.screen();
            let (rows, cols) = screen.size();
            let display = screen_text(screen);
            bytes += display.len();
            ensure!(
                bytes <= 12 << 20,
                "Too much terminal history to transfer safely"
            );
            result.items.push(Tab {
                id,
                dir: sh.dir.as_os_str().as_encoded_bytes().to_vec(),
                program: sh
                    .program
                    .as_ref()
                    .map(|p| p.as_os_str().as_encoded_bytes().to_vec()),
                revealed: sh.revealed,
                exit: sh.exit,
                worker: !sh.channel.local(),
                rows: rows.get(),
                cols: cols.get(),
                scroll: screen.scrollback(),
                display,
            });
        }
        Ok(result)
    }
}
impl Snapshot {
    pub(crate) fn contains(&self, id: usize) -> bool {
        self.items.iter().any(|t| t.id == id)
    }
    pub(crate) fn receive(&mut self, handles: Vec<OwnedFd>) -> Result<()> {
        ensure!(
            self.items.len() <= 64
                && self.panes.len() <= 64
                && self.panes.iter().all(|id| self.contains(*id))
        );
        let mut ids = HashSet::new();
        let mut handles = handles.into_iter();
        let mut take = || handles.next().context("Missing terminal descriptor");
        let path = |bytes: Vec<u8>| PathBuf::from(std::ffi::OsString::from_vec(bytes));
        for item in &mut self.items {
            ensure!(
                item.id > 0
                    && item.id < usize::MAX - 128
                    && ids.insert(item.id)
                    && (1..=300).contains(&item.rows)
                    && (1..=600).contains(&item.cols),
                "Invalid terminal state"
            );
            let (source, pidfd) = if item.exit.is_some() {
                (Channel::Finished, None)
            } else if item.worker {
                let socket = UnixStream::from(take()?);
                ensure!(
                    rustix::net::sockopt::socket_peercred(&socket)?.uid
                        == rustix::process::geteuid()
                );
                (Channel::Worker(transfers::Link(socket)), None)
            } else {
                let master = fs::File::from(take()?);
                rustix::termios::tcgetwinsize(&master)?;
                let pidfd = take()?;
                ensure!(
                    fs::read_link(format!("/proc/self/fd/{}", pidfd.as_raw_fd()))?
                        == std::path::Path::new("anon_inode:[pidfd]"),
                    "Invalid terminal process handle"
                );
                (Channel::Local(master), Some(pidfd))
            };
            let size = PtySize {
                rows: item.rows,
                cols: item.cols,
                ..Default::default()
            };
            let job = connect(
                path(std::mem::take(&mut item.dir)),
                item.program.take().map(path),
                item.revealed,
                size,
                source,
                Start::Handoff {
                    pidfd,
                    status: item.exit,
                    screen: std::mem::take(&mut item.display),
                    scrollback: item.scroll,
                },
            )?;
            self.incoming.push((item.id, job));
        }
        ensure!(handles.next().is_none(), "Extra terminal descriptors");
        Ok(())
    }
    pub(crate) fn install(self, dock: &mut Dock, cx: &mut Context<Browser>) {
        dock.ratio = self.ratio;
        dock.height = self.height;
        dock.font = self.font;
        dock.panes = self.panes;
        dock.active = self.active;
        dock.visible = self.visible;
        dock.return_focus = self.return_focus;
        dock.tabs.set_offset(point(px(self.x), px(0.)));
        for (id, job) in self.incoming {
            dock.attach_id(id, job, None, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::screen_text;
    fn parser() -> vt100::Parser {
        vt100::Parser::new(4u16.try_into().unwrap(), 30u16.try_into().unwrap(), 3000)
    }
    #[test]
    fn restore_styled_screen_modes_history_and_fullscreen_apps() {
        let mut old = parser();
        for i in 0..32 {
            old.process(format!("line {i}\r\n").as_bytes());
        }
        old.process(b"\x1b[1;31mhello\x1b[0m \x1b[?2004h");
        for alt in [false, true] {
            if alt {
                old.process(b"\x1b[?1049h\x1b[Hfull-screen app");
            }
            let data = screen_text(old.screen());
            let mut new = parser();
            new.process(data.as_bytes());
            assert_eq!(old.screen().contents(), new.screen().contents());
            assert_eq!(
                old.screen().cursor_position(),
                new.screen().cursor_position()
            );
            assert_eq!(
                old.screen().alternate_screen(),
                new.screen().alternate_screen()
            );
            if alt {
                old.process(b"\x1b[?1049l");
                new.process(b"\x1b[?1049l");
            }
            assert_eq!(old.screen().contents(), new.screen().contents());
            assert!(new.screen().bracketed_paste());
            assert_eq!(old.screen().scrollback_len(), new.screen().scrollback_len());
            old.screen_mut().set_scrollback(12);
            new.screen_mut().set_scrollback(12);
            assert_eq!(old.screen().contents(), new.screen().contents());
            old.screen_mut().set_scrollback(0);
        }
    }
}

#[cfg(test)]
mod relay_tests {
    use super::{Channel, Dock, Snapshot, Start, connect, transfers};
    use portable_pty::PtySize;
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        time::Duration,
    };

    #[test]
    fn live_worker_frames_wait_until_acceptance_and_are_consumed_once() -> anyhow::Result<()> {
        let (socket, mut worker) = UnixStream::pair()?;
        worker.set_read_timeout(Some(Duration::from_secs(2)))?;
        let size = PtySize {
            rows: 8,
            cols: 42,
            ..Default::default()
        };
        let start = connect(
            "/tmp".into(),
            Some("/tmp/example.exe".into()),
            true,
            size,
            Channel::Worker(transfers::Link(socket)),
            Start::Fresh(None),
        )?;
        let mut dock = Dock::default();
        dock.active = 1;
        dock.panes.push(1);
        dock.sessions.insert(1, start.shell);
        worker.write_all(b"\x05\0\0\0hello")?;
        start.output.recv_blocking()?;
        let old = dock.snapshot()?;
        let mut new: Snapshot = serde_json::from_slice(&serde_json::to_vec(&old)?)?;
        new.receive(old.handles)?;
        let (_, incoming) = new.incoming.pop().unwrap();
        worker.write_all(b"\x06\0\0\0 world")?;
        assert_eq!(
            incoming.shell.parser.lock().unwrap().screen().contents(),
            "hello"
        );
        assert!(incoming.output.try_recv().is_err());
        // Closing the old, parked browser must not close the worker channel.
        drop(dock);
        incoming.shell.gate.resume();
        incoming.output.recv_blocking()?;
        assert_eq!(
            incoming.shell.parser.lock().unwrap().screen().contents(),
            "hello world"
        );
        incoming.shell.insert_paths(&["/tmp/yes".into()])?;
        let mut len = [0u8; 4];
        worker.read_exact(&mut len)?;
        let mut buf = vec![0; u32::from_le_bytes(len) as usize];
        worker.read_exact(&mut buf)?;
        assert!(
            matches!(serde_json::from_slice(&buf)?,transfers::Input::Text(v) if v=="/tmp/yes ")
        );
        worker.write_all(b"\0\0\0\0\x03\0\0\0")?;
        assert_eq!(incoming.done.recv_blocking()?, 3);
        Ok(())
    }
}
