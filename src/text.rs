use super::{Arc, Browser, Context, Entry, PathBuf, UniformListScrollHandle, fs, thumbs};
use std::{io::Read, ops::Range, sync::LazyLock};
use syntect::{easy::HighlightLines, parsing::SyntaxSet};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

#[derive(Clone)]
pub struct Line {
    pub content: String,
    pub colors: Vec<(Range<usize>, u32)>,
}
pub struct Document {
    pub widest: Option<usize>,
    pub language: String,
    pub lines: Vec<Line>,
    pub partial: bool,
}
type Key = (PathBuf, i64, u64);
pub type Position = (usize, usize);
pub struct Preview {
    pub selection: Option<(Position, Position)>,
    current: Option<Key>,
    first: Option<Arc<Document>>,
    ready: lru::LruCache<Key, Option<Arc<Document>>>,
    token: Arc<()>,
    pub scroll: UniformListScrollHandle,
}
impl Default for Preview {
    fn default() -> Self {
        Self {
            selection: None,
            current: None,
            first: None,
            ready: lru::LruCache::new(8.try_into().unwrap()),
            token: Arc::new(()),
            scroll: UniformListScrollHandle::new(),
        }
    }
}
impl Preview {
    pub fn request(&mut self, entry: Option<&Entry>, cx: &mut Context<Browser>) {
        let key = entry
            .filter(|e| (e.regular || (e.link && !e.dir)) && thumbs::format(&e.ext).is_none())
            .map(|e| (e.path.clone(), e.stamp, e.size));
        if key == self.current {
            return;
        }
        self.selection = None;
        self.current = key.clone();
        self.first = None;
        self.token = Arc::new(());
        self.scroll = UniformListScrollHandle::new();
        let Some(key) = key else { return };
        if self.ready.get(&key).is_some() {
            return;
        }
        let pending = Arc::downgrade(&self.token);
        let request = key.clone();
        let (tx, rx) = async_channel::bounded(1);
        let task = cx.background_executor().spawn(async move {
            if pending.strong_count() == 0 {
                return None;
            }
            read(
                &request,
                || pending.strong_count() != 0,
                |doc| {
                    let _ = tx.try_send(Arc::new(doc));
                },
            )
            .map(Arc::new)
        });
        let wanted = Arc::downgrade(&self.token);
        cx.spawn(async move |this, cx| {
            if let Ok(first) = rx.recv().await
                && wanted.strong_count() != 0
            {
                let _ = this.update(cx, |s, cx| {
                    s.text.first = Some(first);
                    cx.notify()
                });
            }
            let doc = task.await;
            if wanted.strong_count() != 0 {
                let _ = this.update(cx, |s, cx| {
                    s.text.first = None;
                    s.text.ready.put(key, doc);
                    cx.notify()
                });
            }
        })
        .detach();
    }
    pub fn document(&self) -> Option<Arc<Document>> {
        self.first
            .clone()
            .or_else(|| self.ready.peek(self.current.as_ref()?)?.clone())
    }
}
fn read(
    (path, _, size): &Key,
    live: impl Fn() -> bool,
    first: impl Fn(Document),
) -> Option<Document> {
    use std::os::unix::fs::OpenOptionsExt;
    const LIMIT: usize = 128 * 1024;
    if !path.is_file() {
        return None;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT as u64).read_to_end(&mut bytes).ok()?;
    let mut partial = *size > bytes.len() as u64;
    let data = if bytes.starts_with(&[255, 254]) || bytes.starts_with(&[254, 255]) {
        let little = bytes[0] == 255;
        String::from_utf16_lossy(
            &bytes[2..]
                .chunks_exact(2)
                .map(|p| {
                    if little {
                        u16::from_le_bytes([p[0], p[1]])
                    } else {
                        u16::from_be_bytes([p[0], p[1]])
                    }
                })
                .collect::<Vec<_>>(),
        )
    } else {
        if bytes.contains(&0)
            || bytes
                .iter()
                .filter(|&&b| b < 9 || (14..32).contains(&b))
                .count()
                > bytes.len() / 50
        {
            return None;
        }
        let text = String::from_utf8_lossy(&bytes);
        if text.matches('\u{fffd}').count() > 1 + bytes.len() / 20 {
            return None;
        }
        text.trim_start_matches('\u{feff}').to_owned()
    };
    if !live() {
        return None;
    }
    let set = &*SYNTAXES;
    let syntax = set
        .find_syntax_by_extension(path.file_name()?.to_str()?)
        .or_else(|| set.find_syntax_by_extension(&path.extension()?.to_str()?.to_ascii_lowercase()))
        .or_else(|| {
            let name = path.file_name()?.to_str()?.to_ascii_lowercase();
            let alias = match name.as_str() {
                ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".env" => "sh",
                "justfile" | "makefile" => "Makefile",
                _ if name.starts_with("dockerfile.") => "Dockerfile",
                _ if name.starts_with(".env.") => "sh",
                _ => match path.extension()?.to_str()? {
                    "jsonl" | "ndjson" | "jsonc" => "json",
                    "mjs" | "cjs" => "js",
                    "mts" | "cts" => "ts",
                    "pyi" => "py",
                    "mdx" => "md",
                    _ => return None,
                },
            };
            set.find_syntax_by_extension(alias)
        })
        .or_else(|| {
            let line = data.lines().next()?;
            set.find_syntax_by_first_line(&line[..line.floor_char_boundary(512)])
        })
        .unwrap_or_else(|| set.find_syntax_plain_text());
    let mut painter = HighlightLines::new(syntax, THEMES.get(EmbeddedThemeName::Dracula));
    let mut lines = vec![];
    let mut spans = 0;
    for raw in data.split_inclusive('\n') {
        if !live() {
            return None;
        }
        if lines.len() == 72 {
            first(Document {
                widest: None,
                language: syntax.name.clone(),
                lines: lines.clone(),
                partial,
            });
        }
        if lines.len() >= 2000 {
            partial = true;
            break;
        }
        let mut content = raw.trim_end_matches(['\r', '\n']).replace('\t', "    ");
        let mut colors = Vec::new();
        if content.len() > 2048 {
            content.truncate(content.floor_char_boundary(2048));
            content.push('…');
            partial = true;
        } else if spans < 16000 && syntax.name != "Plain Text" {
            content.push('\n');
            if let Ok(parts) = painter.highlight_line(&content, set) {
                let mut pos = 0;
                for (style, part) in parts {
                    let end = (pos + part.len()).min(content.len() - 1);
                    let c = style.foreground;
                    if end > pos {
                        colors.push((pos..end, u32::from_be_bytes([0, c.r, c.g, c.b])));
                    }
                    pos = end;
                }
            }
            content.pop();
            spans += colors.len();
        }
        lines.push(Line { content, colors });
    }
    if lines.is_empty() {
        lines.push(Line {
            content: String::new(),
            colors: vec![],
        })
    }
    let widest = lines
        .iter()
        .enumerate()
        .max_by_key(|(_, l)| l.content.len())
        .map(|(i, _)| i);
    Some(Document {
        widest,
        language: syntax.name.clone(),
        lines,
        partial,
    })
}

#[test]
fn text_detection() {
    let dir = tempfile::tempdir().unwrap();
    let sample = |name: &str, body: &[u8]| {
        let path = dir.path().join(name);
        fs::write(&path, body).unwrap();
        read(&(path, 0, body.len() as u64), || true, |_| {})
    };
    let rust = sample("hello.rs", b"fn main() { println!(\"hello\"); }").unwrap();
    assert_eq!(rust.language, "Rust");
    for filename in [
        "app.tsx",
        "server.py",
        "main.go",
        "index.html",
        "style.css",
        "Cargo.toml",
        "config.yaml",
        "data.json",
        "script.sh",
        "README.md",
        "main.cpp",
        "dockerfile",
    ] {
        assert_ne!(
            sample(filename, b"example").unwrap().language,
            "Plain Text",
            "{filename}"
        );
    }
    assert!(rust.lines[0].colors.len() > 3);
    assert!(sample("raw", b"\x00\x01\x02").is_none());
    assert_eq!(
        sample("run", b"#!/usr/bin/env python3\nprint(42)")
            .unwrap()
            .language,
        "Python"
    );
    assert_eq!(
        sample("test", b"\xff\xfeA\0").unwrap().lines[0].content,
        "A"
    );
    assert!(sample("large.txt", &vec![b'x'; 200000]).unwrap().partial);
    println!("{} languages", SYNTAXES.syntaxes().len());
}
pub fn warm(e: &Entry, live: impl Fn() -> bool) -> Option<Arc<Document>> {
    read(&(e.path.clone(), e.stamp, e.size), live, |_| {}).map(Arc::new)
}
impl Preview {
    pub fn cached(&self, e: &Entry) -> bool {
        let k = (e.path.clone(), e.stamp, e.size);
        self.current.as_ref() == Some(&k) || self.ready.contains(&k)
    }
    pub fn store(&mut self, e: &Entry, doc: Arc<Document>) {
        if !self.cached(e) {
            self.ready.put((e.path.clone(), e.stamp, e.size), Some(doc));
        }
    }
}

impl Preview {
    pub fn selected(&self) -> Option<String> {
        let doc = self.document()?;
        let (a, b) = self.selection?;
        if a == b {
            return None;
        }
        let ((first, start), (last, end)) = (a.min(b), a.max(b));
        let mut out = String::new();
        for i in first..=last {
            let line = &doc.lines.get(i)?.content;
            if i != first {
                out.push('\n')
            }
            out.push_str(line.get(
                (if i == first { start } else { 0 })..(if i == last { end } else { line.len() }),
            )?);
        }
        Some(out)
    }
}
