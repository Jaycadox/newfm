//! On-demand Find in files. The name index only chooses candidates. No
//! content, terms or excerpts go to the Home cache or background service.
use super::*;
use memchr::{memchr, memchr_iter, memrchr};
use regex::{Regex, RegexBuilder};
use std::{ops::Range, sync::Mutex};

const MAX_FILE: u64 = 8 << 20;
const MAX_TOTAL: u64 = 16 << 30;
const MAX_CANDIDATES: usize = 250_000;

#[derive(Default, Clone, Copy)]
pub struct Options {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub caches: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Spot {
    pub offset: usize,
    pub line_base: usize,
    pub row: usize,
    pub start: usize,
    pub end: usize,
}
pub struct Hit {
    pub id: u32,
    pub line: usize,
    pub spot: Spot,
    pub stamp: i64,
    pub excerpt: String,
    pub highlight: Range<usize>,
}

#[derive(Default)]
pub struct Progress {
    pub checked: AtomicUsize,
    pub skipped: AtomicUsize,
    pending: Mutex<Vec<Hit>>,
    found: AtomicUsize,
}
impl Progress {
    pub fn drain(&self) -> Vec<Hit> {
        std::mem::take(&mut *self.pending.lock().unwrap())
    }
    pub fn full(&self) -> bool {
        self.found.load(Ordering::Relaxed) >= LIMIT
    }
}

pub fn validate(n: usize, bytes: u64) -> Result<()> {
    ensure!(n > 0, "No candidates up to 8 MiB");
    ensure!(
        n <= MAX_CANDIDATES && bytes <= MAX_TOTAL,
        "Narrow the scope to 250,000 files and 16 GiB or less"
    );
    Ok(())
}

fn pattern(input: &str, opts: Options) -> Result<Regex> {
    ensure!(
        !input.is_empty() && input.len() <= 2048,
        "Enter up to 2048 bytes of text"
    );
    let mut pattern = if opts.regex {
        input.to_owned()
    } else {
        regex::escape(input)
    };
    if opts.word {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!opts.case)
        .multi_line(true)
        .crlf(true)
        .size_limit(2 << 20)
        .dfa_size_limit(1 << 20)
        .nest_limit(48)
        .build()
        .map_err(|e| {
            anyhow::anyhow!(
                "{}",
                e.to_string().lines().last().unwrap_or("Invalid pattern")
            )
        })?;
    ensure!(
        !regex.is_match(""),
        "The expression also matches empty text"
    );
    Ok(regex)
}

impl Catalog {
    /// Walk preorder ranges in storage order. All matching candidates are
    /// counted even when the normal name ranking would stop at 10,000.
    pub fn content_plan(
        &self,
        q: &Query,
        caches: bool,
        live: impl Fn() -> bool + Sync,
    ) -> (Results, u64) {
        let Some(root) = self.get(q.parent) else {
            return Default::default();
        };
        if self.on_manual_volume(q.parent) {
            return Default::default();
        }
        let mut at = q.parent + 1;
        let indices = std::iter::from_fn(|| {
            while at < root.end() {
                let id = at;
                if id & 4095 == 0 && !live() {
                    return None;
                }
                let row = &self.record(id);
                at += 1;
                if row.dir() {
                    if self.on_manual_volume(id) {
                        at = row.end();
                        continue;
                    }
                    if !caches
                        && matches!(
                            self.name(id).as_bytes(),
                            b".cache"
                                | b".git"
                                | b".hg"
                                | b".svn"
                                | b".venv"
                                | b"node_modules"
                                | b"target"
                                | b"__pycache__"
                                | b"CMakeFiles"
                        )
                    {
                        at = row.end();
                    }
                } else if (1..=MAX_FILE).contains(&self.bytes(id, false)) {
                    return Some(id);
                }
            }
            None
        });
        let query = Query {
            recursive: true,
            files_only: true,
            sort: Sort::Name,
            disk: false,
            ..q.clone()
        };
        let ids = if q.text.trim().is_empty() {
            indices.map(|n| n as u32).collect()
        } else {
            self.filter_subset(&query, indices, &live)
        };
        let bytes = ids.iter().map(|&id| self.bytes(id as usize, false)).sum();
        (
            Results {
                total: ids.len(),
                ids,
                ..Default::default()
            },
            bytes,
        )
    }

    pub fn search_text(
        &self,
        ids: &[u32],
        term: &str,
        opts: Options,
        progress: &Progress,
        live: impl Fn() -> bool + Sync,
    ) -> Result<()> {
        let matcher = pattern(term, opts)?;
        validate(
            ids.len(),
            ids.iter().map(|&id| self.bytes(id as usize, false)).sum(),
        )?;
        let root = self.pin_ssd()?;
        self.search_in(&root, ids, &matcher, progress, live);
        Ok(())
    }

    fn search_in(
        &self,
        root: &rustix::fd::OwnedFd,
        ids: &[u32],
        matcher: &Regex,
        progress: &Progress,
        live: impl Fn() -> bool + Sync,
    ) {
        let cursor = AtomicUsize::new(0);
        let work = || {
            // One reusable input buffer and regex cache per active worker.
            let mut buf = vec![0; 8192];
            let matcher = matcher.clone();
            while live() && !progress.full() {
                let at = cursor.fetch_add(16, Ordering::Relaxed);
                if at >= ids.len() {
                    break;
                }
                for &id in &ids[at..ids.len().min(at + 16)] {
                    if !live() || progress.full() {
                        break;
                    }
                    match self.match_file(root, id, &matcher, &mut buf, &live) {
                        Some(Some(hit)) => {
                            if progress.found.fetch_add(1, Ordering::Relaxed) < LIMIT {
                                progress.pending.lock().unwrap().push(hit);
                            }
                        }
                        Some(None) => {}
                        None => {
                            progress.skipped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    progress.checked.fetch_add(1, Ordering::Relaxed);
                }
            }
        };
        if ids.len() >= 64
            && let Some(pool) = query::pool()
        {
            pool.install(|| rayon::join(&work, &work));
        } else {
            work();
        }
    }

    fn match_file(
        &self,
        root: &rustix::fd::OwnedFd,
        id: u32,
        regex: &Regex,
        buf: &mut Vec<u8>,
        live: &impl Fn() -> bool,
    ) -> Option<Option<Hit>> {
        let size = self.bytes(id as usize, false);
        if !(1..=MAX_FILE).contains(&size) {
            return None;
        }
        let (pin, meta) = self.pin_file(root, id, size)?;
        let stamp = crate::files::stamp(&meta);
        let mut file = Self::read_pinned(pin)?;
        let len = size as usize;
        let head = len.min(8192);
        file.read_exact(&mut buf[..head]).ok()?;
        if memchr(0, &buf[..head]).is_some() {
            return None;
        }
        if buf.len() < len {
            buf.resize(len, 0);
        }
        for chunk in buf[head..len].chunks_mut(256 << 10) {
            if !live() {
                return None;
            }
            file.read_exact(chunk).ok()?;
            if memchr(0, chunk).is_some() {
                return None;
            }
        }
        let text = std::str::from_utf8(&buf[..len]).ok()?;
        let Some(found) = regex.find(text) else {
            return Some(None);
        };
        if crate::files::stamp(&file.metadata().ok()?) != stamp {
            return None;
        }
        Some(Some(hit(id, stamp, text, found.range())))
    }
}

fn hit(id: u32, stamp: i64, text: &str, matched: Range<usize>) -> Hit {
    let bytes = text.as_bytes();
    let line = 1 + memchr_iter(b'\n', &bytes[..matched.start]).count();
    let start = memrchr(b'\n', &bytes[..matched.start]).map_or(0, |n| n + 1);
    let end = memchr(b'\n', &bytes[matched.start..]).map_or(text.len(), |n| matched.start + n);
    // Keep a small amount of context even for a hit far beyond the
    // ordinary preview's 128 KiB or 2,000 line limit. A giant minified line
    // is anchored just before the match so horizontal scrolling isn't needed.
    let mut offset = start;
    let mut row = 0;
    if matched.start - start > 100 {
        offset = text.ceil_char_boundary(matched.start - 32);
    } else {
        while offset > 0 && row < 24 {
            let prev = memrchr(b'\n', &bytes[..offset - 1]).map_or(0, |n| n + 1);
            if start - prev > 24 << 10 {
                break;
            }
            offset = prev;
            row += 1;
        }
    }
    let mut base = offset.max(start);
    if base == 0 && text.starts_with('\u{feff}') && matched.start >= 3 {
        base += 3;
    }
    let expanded = |at: usize| at - base + 3 * memchr_iter(b'\t', &bytes[base..at]).count();
    let spot = Spot {
        offset,
        line_base: line - 1 - row,
        row,
        start: expanded(matched.start),
        end: expanded(matched.end.min(end)),
    };
    let left = text.ceil_char_boundary(start.max(matched.start.saturating_sub(52)));
    let right = text.floor_char_boundary(end.min(matched.start + 148));
    let prefix = if left > start { "…" } else { "" };
    let suffix = if right < end { "…" } else { "" };
    let mut excerpt = String::from(prefix);
    let clean = |s: &str| s.replace(char::is_control, " ");
    excerpt.push_str(&clean(&text[left..matched.start]));
    let first = excerpt.len();
    let stop = matched.end.min(right);
    excerpt.push_str(&clean(&text[matched.start..stop]));
    let highlight = first..excerpt.len();
    excerpt.push_str(&clean(&text[stop..right]));
    excerpt.push_str(suffix);
    Hit {
        id,
        line,
        spot,
        stamp,
        excerpt,
        highlight,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn scan(dir: &Path) -> Result<Catalog> {
        Catalog::scan(dir, &AtomicUsize::new(0), || true)
    }
    #[test]
    fn unicode_bounded_excerpts_lines_words_and_regex() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("hello.rs");
        let long = format!(
            "file header\r\n\t{}héLLo✨{}\n",
            "水".repeat(2725),
            "λ".repeat(700)
        );
        fs::write(&path, &long)?;
        let index = scan(temp.path())?;
        let (plan, bytes) = index.content_plan(
            &Query {
                text: "ext:rs".into(),
                ..Default::default()
            },
            false,
            || true,
        );
        assert_eq!(plan.ids.len(), 1);
        assert_eq!(bytes, long.len() as u64);
        let root = Catalog::open_root(temp.path())?;
        let matches = |query: &str, opts: Options| -> Result<Vec<Hit>> {
            let meter = Progress::default();
            index.search_in(&root, &plan.ids, &pattern(query, opts)?, &meter, || true);
            Ok(meter.drain())
        };
        let hits = matches("HÉLLO✨", Options::default())?;
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert_eq!(h.line, 2);
        assert!(h.spot.start <= 32);
        assert_eq!(
            &long[h.spot.offset + h.spot.start..h.spot.offset + h.spot.end],
            "héLLo✨"
        );
        assert_eq!(&h.excerpt[h.highlight.clone()], "héLLo✨");
        assert!(h.excerpt.len() < 210);
        assert!(
            matches(
                "HÉLLO",
                Options {
                    case: true,
                    ..Default::default()
                }
            )?
            .is_empty()
        );
        assert!(
            matches(
                "HÉLLO",
                Options {
                    word: true,
                    ..Default::default()
                }
            )?
            .is_empty()
        );
        let regex = Options {
            regex: true,
            ..Default::default()
        };
        assert_eq!(matches(r"^file\s+header$", regex)?.len(), 1);
        assert!(pattern("[", regex).is_err());
        assert!(pattern(".*", regex).is_err());
        Ok(())
    }
    #[test]
    fn skips_binary_substitution_generated_trees_and_honors_cancellation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        fs::create_dir(dir.join("target"))?;
        fs::write(dir.join("target/hidden.rs"), "found")?;
        fs::write(dir.join("file"), "found")?;
        fs::write(dir.join("binary"), b"found\x00title")?;
        fs::write(dir.join("replaced"), "found")?;
        fs::File::create(dir.join("huge"))?.set_len(9 << 20)?;
        let index = scan(dir)?;
        let (plan, _) = index.content_plan(&Query::default(), false, || true);
        assert_eq!(plan.ids.len(), 3);
        assert_eq!(
            index
                .content_plan(&Query::default(), true, || true)
                .0
                .ids
                .len(),
            4
        );
        fs::remove_file(dir.join("replaced"))?;
        symlink(dir.join("file"), dir.join("replaced"))?;
        let root = Catalog::open_root(dir)?;
        let meter = Progress::default();
        let re = pattern("found", Options::default())?;
        index.search_in(&root, &plan.ids, &re, &meter, || false);
        assert_eq!(meter.checked.load(Ordering::Relaxed), 0);
        index.search_in(&root, &plan.ids, &re, &meter, || true);
        assert_eq!(meter.skipped.load(Ordering::Relaxed), 2);
        let hits = meter.drain();
        assert_eq!(hits.len(), 1);
        assert_eq!(index.name(hits[0].id as usize), "file");
        assert!(validate(250_001, 1).is_err());
        assert!(validate(100, 17 << 30).is_err());
        Ok(())
    }
}
