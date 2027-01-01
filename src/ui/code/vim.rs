//! Vim bindings over the same GPUI editor, selection, clipboard and undo stack.
//! Positions are UTF-8 byte offsets. Commands never invoke a shell.
use super::*;
use gpui::component::input::{Redo, Undo};
use std::ops::Range;
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Vim {
    insert: bool,
    visual: Option<(usize, bool)>,
    count: usize,
    prefix: String,
    command: Option<String>,
    register: String,
    lines: bool,
    search: String,
    backwards: bool,
    #[serde(skip)]
    cache: Option<(u64, SharedString)>,
}
impl Vim {
    pub fn status(&self) -> String {
        if let Some(cmd) = &self.command {
            return cmd.clone();
        }
        let mode = if self.insert {
            "INSERT"
        } else {
            match self.visual {
                Some((_, true)) => "V-LINE",
                Some(_) => "VISUAL",
                _ => "NORMAL",
            }
        };
        if self.count == 0 && self.prefix.is_empty() {
            mode.into()
        } else {
            format!(
                "{mode}  {}{}",
                if self.count > 0 {
                    self.count.to_string()
                } else {
                    String::new()
                },
                self.prefix
            )
        }
    }
}
fn prev(s: &str, p: usize) -> usize {
    s.floor_char_boundary(p.saturating_sub(1))
}
fn next(s: &str, p: usize) -> usize {
    s.ceil_char_boundary((p + 1).min(s.len()))
}
fn start(s: &str, p: usize) -> usize {
    s[..p].rfind('\n').map_or(0, |n| n + 1)
}
fn end(s: &str, p: usize) -> usize {
    s[p..].find('\n').map_or(s.len(), |n| n + p)
}
fn after(s: &str, p: usize) -> usize {
    next(s, end(s, p))
}
fn first(s: &str, p: usize) -> usize {
    let a = start(s, p);
    let l = &s[a..end(s, p)];
    a + l.len() - l.trim_start().len()
}
fn last(s: &str, p: usize) -> usize {
    prev(s, end(s, p)).max(start(s, p))
}
fn class(s: &str, p: usize, big: bool) -> u8 {
    match s[p..].chars().next() {
        None => 0,
        Some(c) if c.is_whitespace() => 1,
        Some(c) if big || c == '_' || c.is_alphanumeric() => 2,
        _ => 3,
    }
}
fn line_range(s: &str, a: usize, b: usize) -> Range<usize> {
    start(s, a.min(b))..after(s, a.max(b))
}
// Quoted values stay on one line. Bracket pairs may span multiple lines.
fn object(s: &str, p: usize, key: &str, around: bool) -> Option<Range<usize>> {
    let pair = |a: usize, b: usize| if around { a..b + 1 } else { a + 1..b };
    let (open, close) = match key {
        "(" | ")" | "b" => ('(', ')'),
        "[" | "]" => ('[', ']'),
        "{" | "}" | "B" => ('{', '}'),
        "<" | ">" => ('<', '>'),
        "\"" | "'" | "`" => {
            let mut left = None;
            let mut escaped = false;
            let a = start(s, p);
            for (i, ch) in s[a..end(s, p)].char_indices() {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if key.starts_with(ch) {
                    if let Some(l) = left.take() {
                        if a + i >= p {
                            return Some(pair(l, a + i));
                        }
                    } else {
                        left = Some(a + i);
                    }
                }
            }
            return None;
        }
        _ => return None,
    };
    let mut depth = 0;
    let (a, _) = s[..next(s, p)].char_indices().rev().find(|&(i, c)| {
        if c == close && i != p {
            depth += 1;
        }
        if c == open {
            if depth == 0 {
                return true;
            }
            depth -= 1;
        }
        false
    })?;
    for (i, c) in s[a..].char_indices() {
        if c == open {
            depth += 1;
        }
        if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(pair(a, a + i));
            }
        }
    }
    None
}

#[::core::prelude::v1::test]
fn unicode_objects_and_motions() {
    let s = "β (one [λ]\n(two))";
    let p = s.find('λ').unwrap();
    assert_eq!(&s[object(s, p, "]", false).unwrap()], "λ");
    assert_eq!(&s[object(s, p, "(", true).unwrap()], "(one [λ]\n(two))");
    assert_eq!(
        &s[object(s, s.rfind(')').unwrap(), ")", false).unwrap()],
        "one [λ]\n(two)"
    );
    let quoted = r#"a="α" b="a\"b""#;
    assert_eq!(
        &quoted[object(quoted, quoted.find("b=").unwrap(), "\"", false).unwrap()],
        r#"a\"b"#
    );
    assert!(object("(unclosed", 3, ")", true).is_none());
    assert_eq!(motion("β🙂\n犬字", 2, "j", 1), Some("β🙂\n犬".len()));
    assert_eq!(search("β🙂β", 0, "β", false), Some("β🙂".len()));
}

fn word(s: &str, mut p: usize, key: &str) -> usize {
    let big = key.as_bytes()[0].is_ascii_uppercase();
    let kind = |i| class(s, i, big);
    match key {
        "w" | "W" => {
            let c = kind(p);
            while p < s.len() && kind(p) == c {
                p = next(s, p);
            }
            while kind(p) == 1 {
                p = next(s, p);
            }
        }
        "e" | "E" => {
            p = next(s, p);
            while kind(p) == 1 {
                p = next(s, p);
            }
            while next(s, p) < s.len() && kind(next(s, p)) == kind(p) {
                p = next(s, p);
            }
        }
        _ => {
            p = prev(s, p);
            while p > 0 && kind(p) == 1 {
                p = prev(s, p);
            }
            while p > 0 && kind(prev(s, p)) == kind(p) {
                p = prev(s, p);
            }
        }
    }
    p
}
fn motion(s: &str, mut p: usize, k: &str, count: usize) -> Option<usize> {
    let col = s[start(s, p)..p].chars().count();
    if matches!(k, "gg" | "G") {
        return Some(if k == "G" && count == 0 {
            first(s, prev(s, s.len()))
        } else {
            first(
                s,
                s.split_inclusive('\n')
                    .take(count.saturating_sub(1))
                    .map(str::len)
                    .sum::<usize>()
                    .min(s.len()),
            )
        });
    }
    for _ in 0..count.max(1) {
        let old = p;
        p = match k {
            "0" | "home" => start(s, p),
            "^" => first(s, p),
            "$" | "end" => last(s, p),
            "h" | "left" => prev(s, p).max(start(s, p)),
            "l" | "right" | "space" => next(s, p).min(last(s, p)),
            "j" | "down" | "k" | "up" => {
                let a = if matches!(k, "j" | "down") {
                    if after(s, p) >= s.len() {
                        break;
                    }
                    after(s, p)
                } else {
                    if start(s, p) == 0 {
                        break;
                    }
                    start(s, prev(s, start(s, p)))
                };
                s[a..end(s, a)]
                    .char_indices()
                    .nth(col)
                    .map_or_else(|| last(s, a), |(n, _)| a + n)
            }
            "w" | "b" | "e" | "W" | "B" | "E" => word(s, p, k),
            _ => return None,
        };
        if old == p {
            break;
        }
    }
    Some(p)
}
fn search(s: &str, p: usize, pattern: &str, back: bool) -> Option<usize> {
    if pattern.is_empty() {
        return None;
    }
    if back {
        s[..p].rfind(pattern).or_else(|| s.rfind(pattern))
    } else {
        let n = next(s, p);
        s[n..]
            .find(pattern)
            .map(|i| i + n)
            .or_else(|| s.find(pattern))
    }
}
fn select(input: &Entity<EditorState>, range: Range<usize>, reverse: bool, cx: &mut App) {
    input.update(cx, |ed, cx| {
        ed.set_selected_range_with_direction(range, reverse, cx)
    });
}
fn caret(input: &Entity<EditorState>, p: usize, cx: &mut App) {
    select(input, p..p, false, cx)
}
fn edit(
    input: &Entity<EditorState>,
    r: Range<usize>,
    replacement: &str,
    p: usize,
    w: &mut Window,
    cx: &mut App,
) {
    input.update(cx, |ed, cx| {
        ed.replace_ranges([(r, replacement)], w, cx);
        ed.set_selected_range(p..p, cx);
    });
}
impl Browser {
    pub(super) fn vim_key(
        &mut self,
        key: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let d = self.code.as_mut().unwrap();
        let v = d.vim.as_mut().unwrap();
        let input = d.input.clone();
        let ctrl = key.modifiers.control;
        let escape = key.key == "escape" || ctrl && key.key == "[";
        if v.insert && !escape {
            return false;
        }
        let mut k = key
            .key_char
            .as_deref()
            .filter(|c| !c.is_empty())
            .unwrap_or(&key.key)
            .to_owned();
        if key.modifiers.shift && k.len() == 1 {
            k = k.to_uppercase();
        }
        if matches!(
            key.key.as_str(),
            "escape" | "enter" | "backspace" | "tab" | "space"
        ) {
            k = key.key.clone();
        }
        let k = k.as_str();
        if v.cache.as_ref().is_none_or(|(r, _)| *r != d.revision) {
            v.cache = Some((d.revision, input.read(cx).value()));
        }
        let data = v.cache.as_ref().unwrap().1.clone();
        let s = data.as_ref();
        let selected = input.read(cx).selected_range();
        let mut p = s.floor_char_boundary(input.read(cx).cursor().min(s.len()));
        if let Some((anchor, _)) = &mut v.visual {
            *anchor = s.floor_char_boundary((*anchor).min(s.len()));
        }
        if v.visual.is_some() && p == selected.end && !selected.is_empty() {
            p = prev(s, p);
        }
        cx.notify();
        if escape {
            if v.insert && p > start(s, p) {
                p = prev(s, p);
            }
            v.insert = false;
            v.visual = None;
            v.prefix.clear();
            v.count = 0;
            v.command = None;
            caret(&input, p, cx);
            return true;
        }
        if let Some(cmd) = &mut v.command {
            match k {
                "enter" => {
                    let cmd = v.command.take().unwrap();
                    if cmd.starts_with(':') {
                        let command = cmd[1..].trim();
                        match command {
                            "w" | "write" | "wq" | "x" => {
                                d.close_after = matches!(command, "wq" | "x");
                                self.save_code(None, Method::Normal, w, cx);
                            }
                            "q" | "quit" => self.end_code(false, w, cx),
                            "q!" => self.end_code(true, w, cx),
                            "check" => self.check_code(w, cx),
                            "saveas" | "sav" => self.prompt_code(Prompt::Path, w, cx),
                            _ if command.starts_with("w ") || command.starts_with("saveas ") => {
                                let name = command.split_once(' ').unwrap().1.trim();
                                let dest = if let Some(rest) = name.strip_prefix("~/") {
                                    home().join(rest)
                                } else {
                                    d.path.parent().unwrap().join(name)
                                };
                                self.save_code(Some(dest), Method::Normal, w, cx);
                            }
                            _ => {
                                if let Ok(n) = command.parse::<usize>() {
                                    caret(&input, motion(s, p, "gg", n).unwrap(), cx)
                                } else {
                                    d.notify("Unknown Vim command", true)
                                }
                            }
                        }
                    } else {
                        v.backwards = cmd.starts_with('?');
                        if cmd.len() > 1 {
                            v.search = cmd[1..].to_owned();
                        }
                        if let Some(at) = search(s, p, &v.search, v.backwards) {
                            caret(&input, at, cx)
                        } else {
                            d.notify("Pattern not found", true)
                        }
                    }
                }
                "backspace" => {
                    cmd.pop();
                    if cmd.is_empty() {
                        v.command = None;
                    }
                }
                "space" => cmd.push(' '),
                _ if !ctrl && k.chars().count() == 1 => cmd.push_str(k),
                _ => (),
            }
            return true;
        }
        if ctrl {
            if key.key == "r" {
                w.dispatch_action(Box::new(Redo), cx);
                return true;
            }
            return false;
        }
        if let Some(n) = k.parse::<usize>().ok().filter(|n| *n != 0 || v.count != 0) {
            v.count = (v.count * 10 + n).min(10000);
            return true;
        }
        if matches!(k, "d" | "c" | "y" | "g" | "r") && v.prefix.is_empty() && v.visual.is_none() {
            v.prefix.push_str(k);
            return true;
        }
        if matches!(v.prefix.as_str(), "d" | "c" | "y") && matches!(k, "i" | "a" | "g") {
            v.prefix.push_str(k);
            return true;
        }
        let n = std::mem::take(&mut v.count);
        let count = n.max(1);
        let prefix = std::mem::take(&mut v.prefix);
        let mut linewise = false;
        let mut operation = k;
        let mut range = None;
        if let Some((_, line)) = v.visual
            && matches!(k, "d" | "x" | "y" | "c" | "p")
        {
            linewise = line;
            range = Some(selected.clone());
        } else if prefix == "r" {
            let text = if k == "space" { " " } else { k };
            if text.chars().count() == 1 && p < end(s, p) {
                edit(&input, p..next(s, p), text, p, w, cx);
            }
            return true;
        } else if prefix.starts_with(['d', 'y', 'c']) {
            operation = &prefix[..1];
            if prefix.len() == 1 && k == operation {
                linewise = true;
                let to = if count == 1 {
                    p
                } else {
                    motion(s, p, "j", count - 1).unwrap()
                };
                range = Some(line_range(s, p, to));
            } else if matches!(&prefix[1..], "i" | "a") && k == "w" {
                let mut a = p;
                let mut b = p;
                while a > 0 && class(s, prev(s, a), false) == class(s, p, false) {
                    a = prev(s, a);
                }
                while b < s.len() && class(s, b, false) == class(s, p, false) {
                    b = next(s, b);
                }
                if prefix.ends_with('a') {
                    while b < end(s, p) && class(s, b, false) == 1 {
                        b = next(s, b);
                    }
                }
                range = Some(a..b);
            } else if matches!(&prefix[1..], "i" | "a") {
                range = object(s, p, k, prefix.ends_with('a'));
            } else if operation == "c"
                && matches!(k, "w" | "W")
                && count == 1
                && class(s, p, false) > 1
            {
                let big = k == "W";
                let mut b = next(s, p);
                while class(s, b, big) == class(s, p, big) {
                    b = next(s, b);
                }
                range = Some(p..b);
            } else {
                let dir = if prefix.ends_with('g') && k == "g" {
                    "gg"
                } else if operation == "c" && k == "w" && class(s, p, false) > 1 {
                    "e"
                } else {
                    k
                };
                if let Some(to) = motion(s, p, dir, n) {
                    linewise = matches!(dir, "j" | "k" | "gg" | "G");
                    range = Some(if linewise {
                        line_range(s, p, to)
                    } else if dir == "$" {
                        p..end(s, p)
                    } else if matches!(dir, "e" | "E") {
                        p..next(s, to)
                    } else {
                        p.min(to)..p.max(to)
                    });
                }
            }
        } else {
            match k {
                ":" | "/" | "?" => v.command = Some(k.into()),
                "u" => w.dispatch_action(Box::new(Undo), cx),
                "v" | "V" => {
                    if v.visual.take().is_some() {
                        caret(&input, p, cx);
                    } else {
                        v.visual = Some((p, k == "V"));
                        select(
                            &input,
                            if k == "V" {
                                line_range(s, p, p)
                            } else {
                                p..next(s, p)
                            },
                            false,
                            cx,
                        );
                    }
                }
                "a" | "A" | "i" | "I" | "o" | "O" => {
                    v.insert = true;
                    v.visual = None;
                    match k {
                        "o" | "O" => {
                            let a = start(s, p);
                            let indent = &s[a..first(s, p)];
                            let (at, text, to) = if k == "o" {
                                let e = end(s, p);
                                (e, format!("\n{indent}"), e + 1 + indent.len())
                            } else {
                                (a, format!("{indent}\n"), a + indent.len())
                            };
                            edit(&input, at..at, &text, to, w, cx);
                        }
                        _ => caret(
                            &input,
                            match k {
                                "a" => next(s, p).min(end(s, p)),
                                "A" => end(s, p),
                                "I" => first(s, p),
                                _ => p,
                            },
                            cx,
                        ),
                    }
                }
                "x" | "delete" | "s" => {
                    operation = if k == "s" { "c" } else { "d" };
                    let mut b = p;
                    for _ in 0..count {
                        b = next(s, b).min(end(s, p));
                    }
                    range = Some(p..b);
                }
                "D" | "C" => {
                    operation = if k == "D" { "d" } else { "c" };
                    range = Some(p..end(s, p));
                }
                "Y" => {
                    operation = "y";
                    linewise = true;
                    range = Some(line_range(s, p, p));
                }
                "p" | "P" => {
                    let mut contents = v.register.clone();
                    if contents.is_empty() {
                        contents = cx
                            .read_from_clipboard()
                            .and_then(|c| c.text())
                            .unwrap_or_default();
                    }
                    let at = if v.lines {
                        if k == "P" { start(s, p) } else { after(s, p) }
                    } else if k == "P" {
                        p
                    } else {
                        next(s, p).min(end(s, p))
                    };
                    if v.lines && !contents.ends_with('\n') {
                        contents.push('\n');
                    }
                    if contents.len().saturating_mul(count) > 8 << 20 {
                        d.notify("Paste exceeds 8 MiB", true);
                        return true;
                    }
                    let mut text = contents.repeat(count);
                    if v.lines && at == s.len() && !s.is_empty() && !s.ends_with('\n') {
                        text.insert(0, '\n');
                        text.pop();
                    }
                    edit(
                        &input,
                        at..at,
                        &text,
                        if v.lines {
                            at + usize::from(text.starts_with('\n'))
                        } else {
                            at + prev(&text, text.len())
                        },
                        w,
                        cx,
                    );
                }
                _ => {
                    let to = if matches!(k, "n" | "N") {
                        search(s, p, &v.search, v.backwards ^ (k == "N"))
                    } else {
                        motion(s, p, if prefix == "g" && k == "g" { "gg" } else { k }, n)
                    };
                    if let Some(to) = to {
                        if let Some((anchor, line)) = v.visual {
                            let r = if line {
                                line_range(s, anchor, to)
                            } else {
                                anchor.min(to)..next(s, anchor.max(to))
                            };
                            select(&input, r, to < anchor, cx)
                        } else {
                            caret(&input, to, cx);
                        }
                    }
                }
            }
        }
        if let Some(mut r) = range {
            v.visual = None;
            let at = r.start;
            if operation == "p" {
                edit(&input, r, &v.register, at, w, cx);
                return true;
            }
            v.register = s[r.clone()].to_owned();
            v.lines = linewise;
            if operation == "y" {
                cx.write_to_clipboard(ClipboardItem::new_string(v.register.clone()));
                caret(&input, at, cx);
            } else {
                v.insert = operation == "c";
                if v.insert && linewise && v.register.ends_with('\n') {
                    r.end -= 1;
                }
                if !v.insert && linewise && r.end == s.len() && !s.ends_with('\n') && r.start > 0 {
                    r.start -= 1;
                }
                let at = r.start;
                edit(&input, r, "", at, w, cx);
            }
        }
        true
    }
}
