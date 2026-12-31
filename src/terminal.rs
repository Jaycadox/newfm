use super::*;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    sync::Mutex,
    thread,
};

#[derive(Default)]
pub struct Dock {
    pub visible: Option<PathBuf>,
    sessions: std::collections::HashMap<PathBuf, Shell>,
}
// Let the VT parser assemble fragmented requests, including ones split across reads.
struct Replies(std::sync::mpsc::Sender<String>);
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
        let _ = self.0.send(response);
    }
}
pub struct Shell {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    input: std::sync::mpsc::Sender<String>,
    parser: Arc<Mutex<vt100::Parser<Replies>>>,
}
impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.killer.kill();
    }
}
fn dimensions(w: &Window) -> PtySize {
    let fonts = w.text_system();
    let width = fonts
        .advance(fonts.resolve_font(&font(mono(w))), px(12.), '0')
        .map(|size| f32::from(size.width))
        .unwrap_or(8.)
        .max(1.);

    PtySize {
        rows: (f32::from(ui::content_bounds(w).size.height) * 0.32 / 17.).clamp(4., 28.) as u16,
        cols: ((f32::from(ui::content_bounds(w).size.width) - 24.) / width).clamp(10., 500.) as u16,
        ..Default::default()
    }
}
impl Dock {
    pub fn current(&self) -> Option<&Shell> {
        self.sessions.get(self.visible.as_ref()?)
    }
    pub fn close(&mut self) {
        if let Some(path) = self.visible.take() {
            self.sessions.remove(&path);
        }
    }
    pub fn show(
        &mut self,
        path: PathBuf,
        w: &Window,
        cx: &mut Context<Browser>,
    ) -> anyhow::Result<()> {
        if !self.sessions.contains_key(&path) {
            let size = dimensions(w);
            let pair = portable_pty::native_pty_system().openpty(size)?;
            let mut cmd = CommandBuilder::new_default_prog();
            // Keep packaged tools out of interactive shell sessions.
            if let Some(host) = std::env::var_os("NEWFM_HOST_PATH") {
                cmd.env("PATH", host);
                cmd.env_remove("FONTCONFIG_FILE");
                cmd.env_remove("NEWFM_HOST_PATH");
                cmd.env_remove("NEWFM_HOST_FONTS");
                if let Some(fonts) = std::env::var_os("NEWFM_HOST_FONTS") {
                    cmd.env("FONTCONFIG_FILE", fonts);
                }
            }
            cmd.cwd(&path);
            cmd.env("TERM", "xterm-256color");
            cmd.env("COLORTERM", "truecolor");
            let mut reader = pair.master.try_clone_reader()?;
            let mut writer = pair.master.take_writer()?;
            let mut child = pair.slave.spawn_command(cmd)?;
            let killer = child.clone_killer();
            drop(pair.slave);
            let (input, keys) = std::sync::mpsc::channel::<String>();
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
                    if n == 0 {
                        break;
                    }
                    output.lock().unwrap().process(&buf[..n]);
                    let _ = tx.try_send(());
                }
            });

            thread::spawn(move || {
                for key in keys {
                    if writer.write_all(key.as_bytes()).is_err() {
                        break;
                    }
                }
            });
            let (exit, done) = async_channel::bounded(1);
            thread::spawn(move || {
                let _ = child.wait();
                let _ = exit.try_send(());
            });
            let dir = path.clone();
            let identity = Arc::downgrade(&parser);
            cx.spawn(async move |this, cx| {
                while rx.recv().await.is_ok() {
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                    if this
                        .update(cx, |s, cx| {
                            if s.dock.visible.as_ref() == Some(&dir) {
                                cx.notify()
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            let dir = path.clone();
            cx.spawn(async move |this, cx| {
                let _ = done.recv().await;
                let _ = this.update(cx, |s, cx| {
                    if s.dock
                        .sessions
                        .get(&dir)
                        .is_some_and(|sh| identity.ptr_eq(&Arc::downgrade(&sh.parser)))
                    {
                        s.dock.sessions.remove(&dir);
                        if s.dock.visible.as_ref() == Some(&dir) {
                            s.dock.visible = None;
                            cx.notify()
                        }
                    }
                });
            })
            .detach();
            self.sessions.insert(
                path.clone(),
                Shell {
                    master: pair.master,
                    killer,
                    input,
                    parser,
                },
            );
        }
        self.visible = Some(path);
        Ok(())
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
        self.input.send(text)?;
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
        let _ = self.input.send(text);
    }
    pub fn scroll(&self, delta: f32) {
        let mut parser = self.parser.lock().unwrap();
        let screen = parser.screen_mut();
        screen.set_scrollback((screen.scrollback() as f32 + delta).max(0.) as usize);
    }
    pub fn lines(&self, w: &Window, focused: bool) -> Vec<StyledText> {
        let size = dimensions(w);
        let mut p = self.parser.lock().unwrap();
        let dims = (size.rows.try_into().unwrap(), size.cols.try_into().unwrap());
        if p.screen().size() != dims && self.master.resize(size).is_ok() {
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
                        background_color: Some(rgb(bg).into()),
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
    use super::Replies;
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
            rx.try_iter().collect::<Vec<_>>(),
            ["\x1b[1;4R", "\x1b[?1;2c", "\x1b[?1;2c"]
        );
    }
}
