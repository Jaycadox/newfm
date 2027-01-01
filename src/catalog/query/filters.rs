//! Everything-like structured filters ahead of the fuzzy matcher. Compile
//! once per query and share the plan between workers. No metadata reads.
use super::*;
use nucleo_matcher::pattern::{Atom, AtomKind};

/// Keep quotes intact so changing a filter never rewrites a quoted phrase.
/// An unfinished quote covers the rest of the query during live typing.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    text.split(move |c: char| {
        if escaped {
            escaped = false;
            return false;
        }
        if c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        }
        !quoted && c.is_whitespace()
    })
    .filter(|s| !s.is_empty())
}
fn unquote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {}
            '\\' if chars
                .peek()
                .is_some_and(|n| matches!(n, '"' | '\\') || n.is_whitespace()) =>
            {
                out.push(chars.next().unwrap());
            }
            _ => out.push(c),
        }
    }
    out
}

fn parse_size(s: &str) -> Option<u64> {
    let at = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let power = match s[at..].trim().to_ascii_lowercase().as_str() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        "p" | "pb" | "pib" => 5,
        _ => return None,
    };
    let unit = 1u64 << (10 * power);
    if let Some((int, frac)) = s[..at].split_once('.') {
        if frac.is_empty() || frac.len() > 12 {
            return None;
        }
        let base = if int.is_empty() {
            0
        } else {
            int.parse::<u64>().ok()?
        };
        let extra = frac.parse::<u128>().ok()? * unit as u128 / 10u128.pow(frac.len() as u32);
        base.checked_mul(unit)?.checked_add(extra as u64)
    } else {
        s[..at].parse::<u64>().ok()?.checked_mul(unit)
    }
}

fn size_range(value: &str) -> Option<(u64, u64)> {
    let (lo, hi) = if let Some((a, b)) = value.split_once("..") {
        (
            if a.is_empty() { 0 } else { parse_size(a)? },
            if b.is_empty() {
                u64::MAX
            } else {
                parse_size(b)?
            },
        )
    } else if let Some(s) = value.strip_prefix(">=") {
        (parse_size(s)?, u64::MAX)
    } else if let Some(s) = value.strip_prefix("<=") {
        (0, parse_size(s)?)
    } else if let Some(s) = value.strip_prefix('>') {
        (parse_size(s)?.checked_add(1)?, u64::MAX)
    } else if let Some(s) = value.strip_prefix('<') {
        (0, parse_size(s)?.checked_sub(1)?)
    } else {
        let n = parse_size(value.trim_start_matches('='))?;
        (n, n)
    };
    Some((lo, hi))
}

#[derive(Clone, Copy)]
pub(super) enum Family {
    Image,
    Audio,
    Video,
    Document,
    Archive,
    Model,
    Code,
    Font,
    Database,
}
impl Family {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "image" | "photo" | "picture" => Self::Image,
            "audio" | "music" => Self::Audio,
            "video" | "movie" => Self::Video,
            "doc" | "document" => Self::Document,
            "archive" | "compressed" => Self::Archive,
            "model" | "3d" => Self::Model,
            "code" | "source" => Self::Code,
            "font" => Self::Font,
            "db" | "database" => Self::Database,
            _ => return None,
        })
    }
    fn matches(self, ext: &str) -> bool {
        use crate::{media, thumbs};
        match self {
            Self::Image => {
                matches!(thumbs::format(ext), Some(kind) if !matches!(kind,"audio"|"video"|"document"|"model"|"package"|"pe"|"font"))
                    && ext != "fcstd"
            }
            Self::Audio => media::audio(ext),
            Self::Video => thumbs::video(ext),
            Self::Document => {
                media::paged(ext)
                    || media::book(ext)
                    || matches!(
                        ext,
                        "txt"
                            | "md"
                            | "markdown"
                            | "rst"
                            | "tex"
                            | "csv"
                            | "tsv"
                            | "org"
                            | "adoc"
                            | "rtf"
                    )
            }
            Self::Archive => {
                media::archive(ext)
                    || matches!(
                        ext,
                        "txz"
                            | "tbz"
                            | "tbz2"
                            | "lz"
                            | "lzma"
                            | "lz4"
                            | "br"
                            | "cab"
                            | "ar"
                            | "cpio"
                    )
            }
            Self::Model => {
                crate::model::supported(ext)
                    || matches!(
                        ext,
                        "blend" | "fcstd" | "fbx" | "scad" | "3ds" | "usdz" | "ply"
                    )
            }
            Self::Code => matches!(
                ext,
                "rs" | "c"
                    | "h"
                    | "cc"
                    | "cpp"
                    | "hpp"
                    | "cxx"
                    | "cs"
                    | "go"
                    | "py"
                    | "pyi"
                    | "js"
                    | "ts"
                    | "tsx"
                    | "jsx"
                    | "vue"
                    | "svelte"
                    | "java"
                    | "kt"
                    | "kts"
                    | "scala"
                    | "php"
                    | "pl"
                    | "rb"
                    | "ex"
                    | "exs"
                    | "sh"
                    | "bash"
                    | "zsh"
                    | "fish"
                    | "lua"
                    | "sql"
                    | "html"
                    | "css"
                    | "scss"
                    | "dart"
                    | "swift"
                    | "zig"
                    | "asm"
                    | "jl"
                    | "hs"
                    | "gd"
                    | "wgsl"
                    | "glsl"
            ),
            Self::Font => matches!(
                ext,
                "ttf" | "ttc" | "otf" | "woff" | "woff2" | "otc" | "bdf" | "pcf"
            ),
            Self::Database => crate::database::extension(ext),
        }
    }
}

/// Match a whole filename. A star is the only backtracking point. Each
/// fallback consumes a Unicode scalar, and the stack never grows.
fn glob(mut pattern: &str, mut text: &str) -> bool {
    let mut last = None;
    while !text.is_empty() {
        if let Some(next) = pattern.strip_prefix('*') {
            if next.is_empty() {
                return true;
            }
            last = Some((next, text));
            pattern = next;
        } else if let Some(ch) = pattern.chars().next()
            && (ch == '?' || text.starts_with(ch))
        {
            pattern = &pattern[ch.len_utf8()..];
            text = &text[text.chars().next().unwrap().len_utf8()..];
        } else if let Some((prev, tried)) = last
            && let Some(first) = tried.chars().next()
        {
            pattern = prev;
            text = &tried[first.len_utf8()..];
            last = Some((prev, text));
        } else {
            return false;
        }
    }
    pattern.trim_start_matches('*').is_empty()
}

#[derive(Default)]
pub(super) struct Extra {
    pub(super) paths: Vec<(String, bool)>,
    globs: Vec<(String, bool)>,
    suffixes: Vec<(Vec<u8>, bool)>,
    yes: Vec<Family>,
    no: Vec<Family>,
    excluded_ext: Vec<Vec<u8>>,
}
impl Extra {
    fn wildcard(&mut self, term: String, negative: bool) {
        // A single leading star is by far the most common wildcard.
        // Compare raw suffixes directly even on a non-UTF-8 filename.
        if let Some(tail) = term.strip_prefix('*')
            && tail.is_ascii()
            && !tail.contains(['*', '?'])
        {
            self.suffixes.push((tail.as_bytes().to_vec(), negative));
        } else {
            self.globs.push((term, negative));
        }
    }
    pub(super) fn matches(&self, name: &OsStr, dir: bool, scratch: &mut String) -> bool {
        let raw = name.as_bytes();
        for (suffix, negative) in &self.suffixes {
            if (raw.len() >= suffix.len()
                && raw[raw.len() - suffix.len()..].eq_ignore_ascii_case(suffix))
                == *negative
            {
                return false;
            }
        }
        if self.excluded_ext.iter().any(|ext| has_extension(raw, ext)) {
            return false;
        }
        if !self.yes.is_empty() || !self.no.is_empty() {
            let mut buffer = [0u8; 24];
            let ext = if !dir
                && let Some(dot) = memchr::memrchr(b'.', raw)
                && dot > 0
                && raw.len() - dot - 1 <= buffer.len()
            {
                let value = &raw[dot + 1..];
                let target = &mut buffer[..value.len()];
                target.copy_from_slice(value);
                target.make_ascii_lowercase();
                std::str::from_utf8(target).unwrap_or_default()
            } else {
                ""
            };
            if (!self.yes.is_empty() && !self.yes.iter().any(|f| f.matches(ext)))
                || self.no.iter().any(|f| f.matches(ext))
            {
                return false;
            }
        }
        if !self.globs.is_empty() {
            scratch.clear();
            if raw.is_ascii() {
                scratch.push_str(std::str::from_utf8(raw).unwrap());
                scratch.make_ascii_lowercase();
            } else {
                scratch.extend(name.to_string_lossy().chars().flat_map(char::to_lowercase))
            }
            if self
                .globs
                .iter()
                .any(|(pat, negative)| glob(pat, scratch) == *negative)
            {
                return false;
            }
        }
        true
    }
}

impl<'a> Plan<'a> {
    pub(super) fn new(q: &'a Query) -> Self {
        let mut terms = Vec::new();
        let (mut kind, mut ext, mut range) = (None, vec![], None::<(u64, u64)>);
        let mut extra = Extra::default();
        let mut pattern = Pattern::default();
        let mut literals = Vec::new();
        for raw in words(&q.text) {
            let term = raw.strip_prefix('!').unwrap_or(raw);
            let negative = raw.starts_with('!');
            if let Some((key, value)) = term.split_once(':') {
                let value = unquote(value);
                let key = key.to_ascii_lowercase();
                match key.as_str() {
                    "type" => {
                        let ty = value.to_ascii_lowercase();
                        if matches!(ty.as_str(), "file" | "folder" | "dir") {
                            kind = Some((ty != "file") ^ negative);
                            continue;
                        }
                        let families: Option<Vec<_>> =
                            ty.split([',', ';']).map(Family::parse).collect();
                        if let Some(families) = families {
                            if negative {
                                extra.no.extend(families)
                            } else {
                                extra.yes.extend(families)
                            }
                            continue;
                        }
                    }
                    "ext" => {
                        let dst = if negative {
                            &mut extra.excluded_ext
                        } else {
                            &mut ext
                        };
                        dst.extend(
                            value
                                .split([',', ';'])
                                .map(|s| s.trim().trim_start_matches('.'))
                                .filter(|s| !s.is_empty())
                                .map(|s| s.as_bytes().to_vec()),
                        );
                        continue;
                    }
                    "path" => {
                        if !value.is_empty() {
                            extra.paths.push((value.to_lowercase(), negative))
                        }
                        continue;
                    }
                    "size" if !negative => {
                        if let Some((min, max)) = size_range(&value) {
                            let (lo, hi) = range.get_or_insert((0, u64::MAX));
                            *lo = (*lo).max(min);
                            *hi = (*hi).min(max);
                            continue;
                        }
                    }
                    "name" | "glob" => {
                        if !value.is_empty() {
                            if key == "glob" || value.contains(['*', '?']) {
                                extra.wildcard(value.to_lowercase(), negative)
                            } else {
                                literals.push((value, negative))
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if term.starts_with('"') {
                let literal = unquote(term);
                if !literal.is_empty() {
                    literals.push((literal, negative))
                }
            } else if term.contains(['*', '?']) {
                extra.wildcard(unquote(term).to_lowercase(), negative);
            } else {
                terms.push(raw)
            }
        }
        let mut exact = terms.join(" ");
        if !exact.is_empty() {
            pattern = Pattern::parse(&exact, CaseMatching::Smart, Normalization::Smart);
        }
        for (literal, negative) in literals {
            let mut atom = Atom::new(
                &literal,
                CaseMatching::Smart,
                Normalization::Smart,
                AtomKind::Substring,
                false,
            );
            atom.negative = negative;
            pattern.atoms.push(atom);
            if !negative {
                if !exact.is_empty() {
                    exact.push(' ')
                }
                exact.push_str(&literal);
            }
        }
        let required = if exact
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b' ')
        {
            mask(exact.replace(' ', "").as_bytes())
        } else {
            0
        };
        let rank = q.sort == Sort::Relevance && pattern.atoms.iter().any(|a| !a.negative);
        let check_names = !extra.yes.is_empty()
            || !extra.no.is_empty()
            || !extra.excluded_ext.is_empty()
            || !extra.globs.is_empty()
            || !extra.suffixes.is_empty();
        Self {
            q,
            kind,
            ext,
            range,
            extra,
            check_names,
            required,
            pattern,
            exact,
            rank,
        }
    }
}
