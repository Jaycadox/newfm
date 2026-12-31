//! Demand-driven content identification for visible rows. No file reads in layout or scrolling.
use super::*;
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    io::Read,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

type Key = (PathBuf, i64);

pub struct Probes {
    ticks: std::collections::HashMap<PathBuf, Instant>,
    ready: RefCell<lru::LruCache<Key, Option<Arc<Detected>>>>,
    pending: RefCell<HashSet<Key>>,
    queue: async_channel::Sender<(Key, bool)>,
}

fn open_regular(path: &Path) -> Result<fs::File> {
    use rustix::fs::OFlags;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "Not a regular file");
    Ok(file)
}

fn header(path: &Path) -> Result<(fs::File, [u8; 4])> {
    let mut file = open_regular(path)?;
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    Ok((file, bytes))
}

#[derive(Clone, Debug)]
pub struct Detected {
    pub label: String,
    pub icon: (&'static str, u32),
    elf: bool,
}
fn detect(bytes: &[u8]) -> Option<Detected> {
    if bytes.starts_with(b"\x7fELF") {
        let mut label = "ELF".to_owned();
        if bytes.len() >= 20 {
            let field = |at: usize| {
                let word = [bytes[at], bytes[at + 1]];
                if bytes[5] == 2 {
                    u16::from_be_bytes(word)
                } else {
                    u16::from_le_bytes(word)
                }
            };
            label = match field(16) {
                1 => "Object",
                4 => "Core",
                _ if matches!(&bytes[8..11], b"AI\x01" | b"AI\x02") => "AppImage",
                _ => "ELF",
            }
            .into();
            let arch = match field(18) {
                3 => "x86",
                62 => "x86-64",
                40 => "ARM",
                183 => "ARM64",
                243 => "RISC-V",
                21 => "PPC64",
                8 => "MIPS",
                _ if bytes[4] == 2 => "64-bit",
                _ => "32-bit",
            };
            label = format!("{label} · {arch}");
        }
        return Some(Detected {
            label,
            icon: ("console", 0x80affe),
            elf: bytes.len() >= 20 && matches!(&bytes[16..18], [2 | 3, 0] | [0, 2 | 3]),
        });
    }
    let (label, glyph, color) = if bytes.starts_with(b"#!") {
        let mut parts = bytes[2..]
            .split(|&c| c == b'\n')
            .next()?
            .split(u8::is_ascii_whitespace)
            .filter(|s| !s.is_empty());
        let mut prog = parts.next()?.rsplit(|&c| c == b'/').next()?;
        if prog == b"env" {
            prog = parts.find(|s| !s.starts_with(b"-") && !s.contains(&b'='))?;
        }
        match prog {
            p if p.starts_with(b"python") => ("Python", "language-python", 0xf3ce67),
            b"bash" => ("Bash script", "bash", 0x94d8ac),
            b"sh" | b"dash" | b"fish" | b"zsh" | b"ksh" => ("Shell script", "bash", 0x94d8ac),
            b"node" | b"nodejs" => ("JavaScript", "language-javascript", 0xf2d963),
            _ => ("Script", "script-text", 0x94d8ac),
        }
    } else {
        let (kind, _) = gio::content_type_guess(None::<&Path>, bytes);
        let mime = kind.as_str();
        match mime {
            "application/octet-stream" | "application/x-zerosize" => return None,
            "application/pdf" => ("PDF", "file-text", 0xff826e),
            "application/zip" => ("ZIP archive", "file-archive", 0xe6aa74),
            "application/x-tar" => ("TAR archive", "file-archive", 0xe6aa74),
            "application/gzip" => ("Gzip", "file-archive", 0xe6aa74),
            "application/vnd.sqlite3" | "application/x-sqlite3" => ("SQLite", "database", 0x80bee8),
            "text/plain" => ("Text", "file-document", 0xb7c5d7),
            _ => {
                let icon = match mime.split('/').next()? {
                    "image" => ("file-image", 0x73b9ff),
                    "video" => ("file-play", 0xc194f8),
                    "audio" => ("file-music", 0xfb93b0),
                    _ => ("file-document", 0xb7c5d7),
                };
                let label = gio::content_type_get_description(mime).to_string();
                return Some(Detected {
                    label,
                    icon,
                    elf: false,
                });
            }
        }
    };
    Some(Detected {
        label: label.into(),
        icon: (glyph, color),
        elf: false,
    })
}

fn inspect(
    (path, stamp): &Key,
    ambiguous: bool,
    checked: &mut Option<PathBuf>,
) -> Option<Detected> {
    // Unrecognized icon extensions can still have a definite desktop MIME association.
    if !ambiguous && !gio::content_type_guess(Some(path), None).1 {
        return None;
    }
    // local(parent) rejects symlink ancestors and any direct child mounts.
    // Reuse a positive check only within this bounded batch of sibling reads.
    let parent = path.parent()?;
    if checked.as_deref() != Some(parent) {
        if prefetch::local(parent) {
            *checked = Some(parent.to_owned());
        } else if !prefetch::local(path) {
            return None;
        }
    }
    let mut file = open_regular(path).ok()?;
    if files::stamp(&file.metadata().ok()?) != *stamp {
        return None;
    }
    let mut buf = [0; 4096];
    let n = file.read(&mut buf).ok()?;
    detect(&buf[..n])
}

pub fn describe(path: &Path, stamp: i64) -> Option<String> {
    if !prefetch::local(path) {
        return None;
    }
    let file = open_regular(path).ok()?;
    if files::stamp(&file.metadata().ok()?) != stamp {
        return None;
    }
    // Only on the Details page. A seekable descriptor lets file read ELF sections
    // without a path race, command-line filename parsing or buffering the file.
    let out = std::process::Command::new("/usr/bin/file")
        .args(["-b", "-"])
        .env("LC_ALL", "C")
        .stdin(file)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

fn candidate(e: &Entry) -> bool {
    e.regular
        && !e.link
        && e.size > 0
        && !e.named_format()
        && matches!(
            e.ext.as_str(),
            "" | "appimage"
                | "run"
                | "dat"
                | "data"
                | "blob"
                | "tmp"
                | "bak"
                | "bin"
                | "elf"
                | "x86_64"
                | "amd64"
                | "aarch64"
        )
}

fn set_execute(path: &Path, stamp: i64) -> Result<i64> {
    ensure!(prefetch::local(path), "File is no longer on a local SSD");
    let (file, magic) = header(path)?;
    let meta = file.metadata()?;
    ensure!(
        magic == *b"\x7fELF" && files::stamp(&meta) == stamp,
        "File changed. Refresh and retry."
    );
    let mode = meta.permissions().mode();
    ensure!(mode & 0o6111 == 0, "Permissions changed");
    file.set_permissions(fs::Permissions::from_mode(mode | 0o100))?;
    Ok(files::stamp(&file.metadata()?))
}

impl Probes {
    pub fn new(cx: &mut Context<Browser>) -> Self {
        let (queue, jobs) = async_channel::bounded::<(Key, bool)>(96);
        let (tx, rx) = async_channel::bounded(96);
        std::thread::spawn(move || {
            while let Ok(first) = jobs.recv_blocking() {
                let mut checked = None;
                for (key, ambiguous) in std::iter::once(first)
                    .chain(std::iter::from_fn(|| jobs.try_recv().ok()))
                    .take(32)
                {
                    let detected = inspect(&key, ambiguous, &mut checked).map(Arc::new);
                    if tx.send_blocking((key, detected)).is_err() {
                        return;
                    }
                }
            }
        });
        cx.spawn(async move |view, cx| {
            while let Ok(result) = rx.recv().await {
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
                if view
                    .update(cx, |s, cx| {
                        for (key, detected) in
                            std::iter::once(result).chain(std::iter::from_fn(|| rx.try_recv().ok()))
                        {
                            s.probes.pending.get_mut().remove(&key);
                            s.probes.ready.get_mut().put(key, detected);
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            ticks: Default::default(),
            ready: RefCell::new(lru::LruCache::new(4096.try_into().unwrap())),
            pending: Default::default(),
            queue,
        }
    }
    pub fn get(&self, e: &Entry, fallback: bool) -> Option<Arc<Detected>> {
        if !e.regular || e.link || e.size == 0 || e.named_format() {
            return None;
        }
        let ambiguous = candidate(e);
        let key = (e.path.clone(), e.stamp);
        if let Some(hit) = self.ready.borrow_mut().get(&key) {
            return hit.clone();
        }
        if !ambiguous && !fallback {
            return None;
        }
        let mut pending = self.pending.borrow_mut();
        if !pending.contains(&key) && self.queue.try_send((key.clone(), ambiguous)).is_ok() {
            pending.insert(key);
        }
        None
    }
    pub fn kind(&self, e: &Entry) -> String {
        self.get(e, false)
            .map_or_else(|| e.kind(), |v| v.label.clone())
    }
    pub fn tick(&self, path: &Path) -> Option<f32> {
        self.ticks
            .get(path)
            .map(|time| ((0.85 - time.elapsed().as_secs_f32()) / 0.35).clamp(0., 1.))
    }
    pub fn toggle(&self, e: &Entry) -> Option<bool> {
        if !candidate(e) || !self.get(e, false)?.elf {
            return None;
        }
        match e.mode & 0o6111 {
            0 => Some(false),
            _ => None,
        }
    }
}

impl Browser {
    pub fn change_execute(&mut self, path: PathBuf, stamp: i64, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let result = set_execute(&path, stamp);
            (path, result)
        });
        cx.spawn(async move |view, cx| {
            let (path, result) = task.await;
            let _ = view.update(cx, |s, cx| {
                match result {
                    Ok(_) => {
                        let key = path.clone();
                        s.probes.ticks.insert(key.clone(), Instant::now());
                        cx.spawn(async move |view, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(500))
                                .await;
                            loop {
                                if !view
                                    .update(cx, |s, cx| {
                                        cx.notify();
                                        if s.probes.tick(&key).unwrap_or_default() > 0. {
                                            return true;
                                        }
                                        s.probes.ticks.remove(&key);
                                        false
                                    })
                                    .unwrap_or(false)
                                {
                                    break;
                                }
                                cx.background_executor()
                                    .timer(Duration::from_millis(16))
                                    .await;
                            }
                        })
                        .detach();
                    }
                    Err(err) => s.message = err.to_string(),
                }
                for i in 0..s.panes.len() {
                    if path.parent() == Some(s.panes[i].tab().path.as_path()) {
                        s.load(i, true, cx)
                    }
                }
                if s.folder_preview
                    .as_ref()
                    .is_some_and(|t| path.parent() == Some(t.path.as_path()))
                {
                    s.load_target(None, true, cx)
                }
                cx.notify()
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, candidate, fs, header};
    #[test]
    fn signatures_and_architectures() {
        use super::detect;
        for (data, expected) in [
            (b"#!/usr/bin/env -S python3 -u\n".as_slice(), "Python"),
            (b"#!/bin/bash\n", "Bash script"),
            (b"%PDF-1.4\n", "PDF"),
            (b"hello world\n", "Text"),
            (b"PK\x03\x04", "ZIP archive"),
        ] {
            assert_eq!(detect(data).unwrap().label, expected);
        }
        let mut elf = [0; 64];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[16] = 3;
        elf[18] = 62;
        assert_eq!(detect(&elf).unwrap().label, "ELF · x86-64");
        elf[5] = 2;
        elf[18] = 0;
        elf[19] = 183;
        assert_eq!(detect(&elf).unwrap().label, "ELF · ARM64");
    }
    #[test]
    fn only_probe_candidate_files() {
        let dir = tempfile::tempdir().unwrap();
        for (name, want) in [
            ("tool", true),
            ("portable.AppImage", true),
            ("example.txt", false),
            ("Makefile", false),
            ("unknown.dat", true),
        ] {
            let p = dir.path().join(name);
            fs::write(&p, b"\x7fELF").unwrap();
            assert_eq!(candidate(&Entry::read(p.clone())), want);
            assert_eq!(header(&p).unwrap().1, *b"\x7fELF");
            fs::set_permissions(
                &p,
                <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
            )
            .unwrap();
            assert_eq!(candidate(&Entry::read(p)), want);
        }
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("tool", &link).unwrap();
        assert!(!candidate(&Entry::read(link.clone())));
        assert!(header(&link).is_err());
    }
}
