use super::{Arc, Browser, Context, Entry, PathBuf, UniformListScrollHandle, fs, thumbs};
use crate::catalog::content::Spot;
use std::{io::Read, ops::Range, sync::LazyLock};
use syntect::{easy::HighlightLines, parsing::SyntaxSet};
use two_face::theme::EmbeddedLazyThemeSet;
pub use two_face::theme::EmbeddedThemeName as Scheme;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static THEMES: LazyLock<EmbeddedLazyThemeSet> = LazyLock::new(two_face::theme::extra);

// ANSI, base16 and base16-256 use terminal palette indices rather than RGB.
pub const SCHEMES: &[(Scheme, &str)] = {
    use Scheme::*;
    &[
        (GruvboxDark, "Gruvbox Dark"),
        (GruvboxLight, "Gruvbox Light"),
        (CatppuccinFrappe, "Catppuccin Frappe"),
        (CatppuccinLatte, "Catppuccin Latte"),
        (CatppuccinMacchiato, "Catppuccin Macchiato"),
        (CatppuccinMocha, "Catppuccin Mocha"),
        (ColdarkCold, "Coldark Cold"),
        (ColdarkDark, "Coldark Dark"),
        (DarkNeon, "Dark Neon"),
        (Dracula, "Dracula"),
        (Github, "GitHub"),
        (InspiredGithub, "Inspired GitHub"),
        (Leet, "1337"),
        (MonokaiExtended, "Monokai Extended"),
        (MonokaiExtendedBright, "Monokai Extended Bright"),
        (MonokaiExtendedLight, "Monokai Extended Light"),
        (MonokaiExtendedOrigin, "Monokai Extended Origin"),
        (Nord, "Nord"),
        (OneHalfDark, "One Half Dark"),
        (OneHalfLight, "One Half Light"),
        (SolarizedDark, "Solarized Dark"),
        (SolarizedLight, "Solarized Light"),
        (SublimeSnazzy, "Sublime Snazzy"),
        (TwoDark, "Two Dark"),
        (Zenburn, "Zenburn"),
        (Base16EightiesDark, "Base16 Eighties Dark"),
        (Base16MochaDark, "Base16 Mocha Dark"),
        (Base16OceanDark, "Base16 Ocean Dark"),
        (Base16OceanLight, "Base16 Ocean Light"),
    ]
};
pub fn scheme(name: &str) -> (Scheme, &'static str) {
    SCHEMES
        .iter()
        .copied()
        .find(|(s, _)| s.as_name() == name)
        .unwrap_or(SCHEMES[0])
}
// Keep the picker independent of theme decoding on the UI thread.
// The catalog test verifies these tags against the actual backgrounds.
pub fn is_light(scheme: Scheme) -> bool {
    use Scheme::*;
    matches!(
        scheme,
        GruvboxLight
            | CatppuccinLatte
            | ColdarkCold
            | Github
            | InspiredGithub
            | MonokaiExtendedLight
            | OneHalfLight
            | SolarizedLight
            | Base16OceanLight
    )
}

pub fn matches(query: &str, light: bool) -> Vec<usize> {
    let query = query.to_lowercase();
    let mut indices: Vec<_> = SCHEMES
        .iter()
        .enumerate()
        .filter(|(_, (id, name))| {
            let name = name.to_lowercase();
            query
                .split_whitespace()
                .all(|word| name.contains(word) || id.as_name().to_lowercase().contains(word))
        })
        .map(|(i, _)| i)
        .collect();
    indices.sort_by_key(|&i| is_light(SCHEMES[i].0) != light);
    indices
}
fn color(c: syntect::highlighting::Color) -> u32 {
    u32::from_be_bytes([0, c.r, c.g, c.b])
}
#[derive(Clone, Copy)]
pub struct Palette {
    pub fg: u32,
    pub bg: u32,
    pub gutter: u32,
    light: bool,
}
impl Palette {
    fn new(s: Scheme) -> Self {
        let settings = &THEMES.get(s).settings;
        let fg = settings.foreground.map(color).unwrap_or(0xe0e2e3);
        let bg = settings.background.map(color).unwrap_or(0x151718);
        Self::colors(fg, bg, is_light(s))
    }
    // Keep cached syntax colors independent of the interface. Recompute only
    // the line-number blend when the rendered background changes.
    pub fn on_background(self, light: bool, bg: u32) -> Self {
        if self.light == light && self.bg != bg {
            Self::colors(self.fg, bg, light)
        } else {
            self
        }
    }
    fn colors(fg: u32, bg: u32, light: bool) -> Self {
        let gutter = [0, 8, 16]
            .into_iter()
            .map(|n| ((((fg >> n) & 255) * 3 + ((bg >> n) & 255) * 2) / 5) << n)
            .sum();
        Self {
            fg,
            bg,
            gutter,
            light,
        }
    }
}
pub const SAMPLE: &str = r#"fn greet() { print!("Hi"); }  // 42"#;
pub const DEMO: &str = include_str!("../assets/syntax-sample.rs");
pub struct Sample {
    pub code: Vec<Line>,
    pub palette: Palette,
    pub spans: Vec<(Range<usize>, u32)>,
}
pub static SAMPLES: std::sync::OnceLock<Vec<Sample>> = std::sync::OnceLock::new();
fn samples() -> Vec<Sample> {
    let rust = SYNTAXES.find_syntax_by_extension("rs").unwrap();
    SCHEMES
        .iter()
        .map(|&(s, _)| {
            let mut painter = HighlightLines::new(rust, THEMES.get(s));
            let mut pos = 0;
            let spans = painter
                .highlight_line(SAMPLE, &SYNTAXES)
                .unwrap_or_default()
                .into_iter()
                .map(|(style, part)| {
                    let start = pos;
                    pos += part.len();
                    (start..pos, color(style.foreground))
                })
                .collect();
            let code = read(
                &("catalog.rs".into(), 0, DEMO.len() as u64, s, None),
                Some(DEMO.into()),
                || true,
                |_| {},
            )
            .expect("in-memory syntax sample")
            .lines;
            Sample {
                code,
                palette: Palette::new(s),
                spans,
            }
        })
        .collect()
}
pub fn prepare_samples(cx: &mut Context<Browser>) {
    if SAMPLES.get().is_some() {
        return;
    }
    let job = cx.background_executor().spawn(async {
        SAMPLES.get_or_init(samples);
    });
    cx.spawn(async move |view, cx| {
        job.await;
        let _ = view.update(cx, |_, cx| cx.notify());
    })
    .detach();
}
#[derive(Clone)]
pub struct Line {
    pub content: String,
    pub colors: Vec<(Range<usize>, u32)>,
}
pub struct Document {
    pub palette: Palette,
    scheme: Scheme,
    pub source: Arc<str>,
    pub widest: Option<usize>,
    pub language: String,
    pub lines: Vec<Line>,
    pub partial: bool,
}
type Key = (PathBuf, i64, u64, Scheme, Option<Spot>);
pub type Position = (usize, usize);
pub struct Preview {
    pub selection: Option<(Position, Position)>,
    current: Option<Key>,
    marked: bool,
    first: Option<Arc<Document>>,
    ready: lru::LruCache<Key, Option<Arc<Document>>>,
    token: Arc<()>,
    pub markdown: gpui::ScrollHandle,
    pub scroll: UniformListScrollHandle,
}
impl Default for Preview {
    fn default() -> Self {
        Self {
            selection: None,
            current: None,
            marked: false,
            first: None,
            ready: lru::LruCache::new(8.try_into().unwrap()),
            token: Arc::new(()),
            markdown: Default::default(),
            scroll: UniformListScrollHandle::new(),
        }
    }
}
impl Preview {
    pub fn request(
        &mut self,
        entry: Option<&Entry>,
        scheme: Scheme,
        office_fallback: bool,
        spot: Option<Spot>,
        cx: &mut Context<Browser>,
    ) {
        let key = entry
            .filter(|e| {
                (e.regular || (e.link && !e.dir))
                    && ((office_fallback && crate::media::office(&e.ext))
                        || e.ext == "flatpakref"
                        || thumbs::format(&e.ext).is_none())
            })
            .map(|e| (e.path.clone(), e.stamp, e.size, scheme, spot));
        if key == self.current {
            return;
        }
        let recolor = self
            .current
            .as_ref()
            .zip(key.as_ref())
            .is_some_and(|(a, b)| a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && a.4 == b.4);
        let previous = if recolor {
            self.document()
        } else {
            self.selection = None;
            self.marked = false;
            self.markdown = Default::default();
            self.scroll = UniformListScrollHandle::new();
            None
        };
        self.current = key.clone();
        self.first = None;
        self.token = Arc::new(());
        let Some(key) = key else { return };
        if self.ready.get(&key).is_some() {
            return;
        }
        // Keep the complete old preview and its scroll position until recoloring finishes.
        let source = previous.as_ref().map(|d| d.source.clone());
        self.first = previous;
        let pending = Arc::downgrade(&self.token);
        let request = key.clone();
        let (tx, rx) = async_channel::bounded(1);
        let task = cx.background_executor().spawn(async move {
            if pending.strong_count() == 0 {
                return None;
            }
            read(
                &request,
                source,
                || pending.strong_count() != 0,
                |doc| {
                    if !recolor {
                        let _ = tx.try_send(Arc::new(doc));
                    }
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
    pub fn spot(&self) -> Option<Spot> {
        self.current.as_ref()?.4
    }
    pub fn reveal_match(&mut self) {
        if self.marked {
            return;
        }
        let Some(spot) = self.spot() else {
            return;
        };
        let Some(doc) = self.document() else {
            return;
        };
        let Some(line) = doc.lines.get(spot.row) else {
            return;
        };
        self.marked = true;
        self.scroll
            .scroll_to_item(spot.row, gpui::ScrollStrategy::Center);
        let end = spot.end.min(line.content.len());
        if line.content.get(spot.start..end).is_some() {
            self.selection = Some(((spot.row, spot.start), (spot.row, end)));
        }
    }
    pub fn document(&self) -> Option<Arc<Document>> {
        self.first
            .clone()
            .or_else(|| self.ready.peek(self.current.as_ref()?)?.clone())
    }
}
const LIMIT: usize = 128 * 1024;
fn source(path: &std::path::Path, spot: Option<Spot>, stamp: i64) -> Option<Arc<str>> {
    use std::os::unix::fs::OpenOptionsExt;

    if !path.is_file() {
        return None;
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    if let Some(target) = spot {
        use std::io::Seek;
        if stamp != crate::files::stamp(&file.metadata().ok()?) {
            return None;
        }
        file.seek(std::io::SeekFrom::Start(target.offset as u64))
            .ok()?;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT as u64).read_to_end(&mut bytes).ok()?;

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
    Some(data.into())
}
pub fn syntax(path: &std::path::Path, data: &str) -> &'static syntect::parsing::SyntaxReference {
    let set = &*SYNTAXES;
    path.file_name()
        .and_then(|name| set.find_syntax_by_extension(name.to_str()?))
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
        .unwrap_or_else(|| set.find_syntax_plain_text())
}
fn read(
    (path, stamp, size, scheme, spot): &Key,
    cached: Option<Arc<str>>,
    live: impl Fn() -> bool,
    first: impl Fn(Document),
) -> Option<Document> {
    let archive = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| crate::media::archive(&ext.to_ascii_lowercase()));
    let office = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| crate::media::office(&s.to_ascii_lowercase()));
    let data = match cached {
        Some(text) => text,
        None if office => crate::media::office_text(path)?.into(),
        None if archive => crate::media::listing(path)?.into(),
        None => source(path, *spot, *stamp)?,
    };
    let mut partial =
        !office && !archive && (*size > LIMIT as u64 || spot.is_some_and(|v| v.offset > 0));
    if !live() {
        return None;
    }
    let syntax = syntax(path, &data);
    let language = if office {
        "Document text".into()
    } else if archive {
        format!("Archive  ·  {} entries", data.lines().count())
    } else {
        syntax.name.clone()
    };
    let mut painter = HighlightLines::new(syntax, THEMES.get(*scheme));
    let mut lines = vec![];
    let mut spans = 0;
    for raw in data.split_inclusive('\n') {
        if !live() {
            return None;
        }
        if lines.len() == 72 {
            first(Document {
                palette: Palette::new(*scheme),
                scheme: *scheme,
                source: data.clone(),
                widest: None,
                language: language.clone(),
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
            if let Ok(parts) = painter.highlight_line(&content, &SYNTAXES) {
                let mut pos = 0;
                for (style, part) in parts {
                    let end = (pos + part.len()).min(content.len() - 1);
                    let c = color(style.foreground);
                    if end > pos {
                        colors.push((pos..end, c));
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
        palette: Palette::new(*scheme),
        scheme: *scheme,
        source: data,
        widest,
        language: language.clone(),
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
        read(
            &(path, 0, body.len() as u64, Scheme::GruvboxDark, None),
            None,
            || true,
            |_| {},
        )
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
pub fn warm(e: &Entry, scheme: Scheme, live: impl Fn() -> bool) -> Option<Arc<Document>> {
    read(
        &(e.path.clone(), e.stamp, e.size, scheme, None),
        None,
        live,
        |_| {},
    )
    .map(Arc::new)
}
impl Preview {
    pub fn cached(&self, e: &Entry, scheme: Scheme) -> bool {
        let k = (e.path.clone(), e.stamp, e.size, scheme, None);
        self.current.as_ref() == Some(&k) || self.ready.contains(&k)
    }
    pub fn store(&mut self, e: &Entry, doc: Arc<Document>) {
        if !self.cached(e, doc.scheme) {
            self.ready.put(
                (e.path.clone(), e.stamp, e.size, doc.scheme, None),
                Some(doc),
            );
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

#[test]
fn syntax_palette_catalog() {
    let settings: super::Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(scheme(&settings.syntax_theme).0, Scheme::GruvboxDark);
    assert_eq!(scheme("missing").0, Scheme::GruvboxDark);
    assert_eq!(matches("catppuccin", false).len(), 4);
    assert_eq!(matches("dark gruv", false), [0]);
    for light in [false, true] {
        for query in ["", "catppuccin", "gruvbox"] {
            let options = matches(query, light);
            assert_eq!(is_light(SCHEMES[options[0]].0), light);
            assert!(options.is_sorted_by_key(|&i| (is_light(SCHEMES[i].0) != light, i)));
        }
    }
    let previews = samples();
    assert_eq!(previews.len(), 29);
    for (&(id, name), sample) in SCHEMES.iter().zip(&previews) {
        assert_eq!(scheme(id.as_name()), (id, name));
        assert!(sample.code.len() > 60 && sample.code[1].colors.len() > 3);
        let bg = sample.palette.bg;
        let brightness = 299 * (bg >> 16) + 587 * ((bg >> 8) & 255) + 114 * (bg & 255);
        assert_eq!(is_light(id), brightness >= 128_000, "{name}");
        assert_ne!(sample.palette.bg, sample.palette.fg, "{name}");
        for (light, ui) in [(false, 0x000000), (false, 0x151718), (true, 0xfbf8f1)] {
            let colors = sample.palette.on_background(light, ui);
            assert_eq!(
                colors.bg,
                if light == is_light(id) { ui } else { bg },
                "{name}"
            );
            assert_eq!(colors.fg, sample.palette.fg);
            assert_eq!(sample.palette.bg, bg);
        }
        assert!(
            sample.spans.iter().any(|(_, c)| *c != sample.palette.fg),
            "{name}"
        );
    }
}

#[test]
fn recolor_without_reopening_file() {
    let path = PathBuf::from("absent.rs");
    let source: Arc<str> = SAMPLE.into();
    let render = |s| {
        read(
            &(path.clone(), 0, source.len() as u64, s, None),
            Some(source.clone()),
            || true,
            |_| {},
        )
        .unwrap()
    };
    let dark = render(Scheme::GruvboxDark);
    let light = render(Scheme::CatppuccinLatte);
    assert_eq!(dark.palette.bg, 0x282828);
    assert_eq!(light.palette.bg, 0xeff1f5);
    assert_eq!(dark.lines[0].content, light.lines[0].content);
    assert_ne!(dark.lines[0].colors, light.lines[0].colors);
}

// Editor offsets refer to the original UTF-8 bytes, including tabs.
pub fn edit_colors(
    language: &str,
    scheme: Scheme,
    data: &str,
    live: impl Fn() -> bool,
) -> Vec<(Range<usize>, u32)> {
    let syntax = SYNTAXES
        .find_syntax_by_name(language)
        .unwrap_or_else(|| SYNTAXES.find_syntax_plain_text());
    let mut painter = HighlightLines::new(syntax, THEMES.get(scheme));
    let mut spans = Vec::new();
    let mut base = 0;
    for line in data.split_inclusive('\n').take(8000) {
        if !live() || spans.len() >= 32000 {
            break;
        }
        if line.len() <= 4096
            && let Ok(parts) = painter.highlight_line(line, &SYNTAXES)
        {
            let mut pos = base;
            for (style, part) in parts {
                if !part.trim().is_empty() {
                    spans.push((pos..pos + part.len(), color(style.foreground)));
                }
                pos += part.len();
            }
        }
        base += line.len();
    }
    spans
}
