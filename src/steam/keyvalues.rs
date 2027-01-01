//! Non-destructive edits to Steam's text KeyValues. Locate a single field
//! by its complete, case-insensitive path. Never reserialize the rest of a
//! user file. In particular, duplicate *unrelated* keys are legitimate.
use anyhow::{Context, Result, bail, ensure};
use std::ops::Range;

struct Parser<'a> {
    buf: &'a [u8],
    i: usize,
}
#[derive(Clone)]
struct Field {
    depth: usize,
    key: usize,
    value: Range<usize>,
    block: bool,
}
fn decoded(raw: &[u8]) -> Result<String> {
    let s = std::str::from_utf8(raw)?;
    let Some(s) = s.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return Ok(s.into());
    };
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' && matches!(it.peek(), Some('\\' | '"')) {
            out.push(it.next().unwrap())
        } else {
            out.push(c)
        }
    }
    Ok(out)
}
fn quoted(v: &str) -> Result<String> {
    ensure!(
        v.len() <= 16384 && !v.chars().any(char::is_control),
        "Use one line of launch options"
    );
    Ok(format!(
        "\"{}\"",
        v.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}
impl<'a> Parser<'a> {
    fn skip(&mut self) -> Option<u8> {
        loop {
            let c = *self.buf.get(self.i)?;
            if c.is_ascii_whitespace() {
                self.i += 1
            } else if self.buf[self.i..].starts_with(b"//") {
                self.i += self.buf[self.i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .unwrap_or(self.buf.len() - self.i);
            } else {
                return Some(c);
            }
        }
    }
    fn token(&mut self) -> Result<Range<usize>> {
        let ch = self.skip().context("Missing Steam setting")?;
        let start = self.i;
        if ch == b'"' {
            self.i += 1;
            while let Some(&byte) = self.buf.get(self.i) {
                self.i += 1;
                match byte {
                    b'"' => return Ok(start..self.i),
                    b'\\' => self.i += 1,
                    _ => {}
                }
            }
            bail!("Unclosed string in Steam settings")
        }
        while self
            .buf
            .get(self.i)
            .is_some_and(|b| !b.is_ascii_whitespace() && !b"{}\"\0".contains(b))
        {
            self.i += 1
        }
        ensure!(self.i > start, "Invalid Steam setting");
        Ok(start..self.i)
    }
    fn level(&mut self, depth: usize, path: &[&str], mut found: Option<&mut Field>) -> Result<()> {
        ensure!(depth < 96, "Steam settings are too deeply nested");
        loop {
            match self.skip() {
                None if depth == 0 => return Ok(()),
                Some(b'}') if depth > 0 => {
                    self.i += 1;
                    return Ok(());
                }
                Some(b'}') | None => bail!("Unbalanced Steam settings"),
                _ => {}
            }
            let key = self.token()?;
            let raw = &self.buf[key.clone()];
            let name = if raw.first() == Some(&b'"') {
                &raw[1..raw.len() - 1]
            } else {
                raw
            };
            let matched = found.is_some()
                && path
                    .get(depth)
                    .is_some_and(|key| name.eq_ignore_ascii_case(key.as_bytes()));
            let block = self.skip() == Some(b'{');
            let start = self.i;
            let mut child = if matched {
                Some(Field {
                    depth: depth + 1,
                    key: key.start,
                    value: start..start,
                    block,
                })
            } else {
                None
            };
            if block {
                self.i += 1;
                self.level(depth + 1, path, child.as_mut())?
            } else {
                self.token()?;
            }
            if let Some(mut hit) = child {
                let slot = found.as_deref_mut().unwrap();
                ensure!(
                    slot.depth == depth,
                    "Ambiguous Steam setting. This key occurs more than once."
                );
                if hit.depth == depth + 1 {
                    hit.value.end = self.i
                }
                *slot = hit;
            }
            // Steam allows a platform condition after a field.
            if self.skip() == Some(b'[') {
                while self.buf.get(self.i).is_some_and(|c| *c != b']') {
                    self.i += 1
                }
                ensure!(
                    self.buf.get(self.i) == Some(&b']') && !matched,
                    "Conditional Steam settings cannot be edited"
                );
                self.i += 1;
            }
        }
    }
}
fn locate(data: &[u8], path: &[&str]) -> Result<Field> {
    ensure!(
        !path.is_empty() && data.len() <= 64 << 20 && !data.contains(&0),
        "Invalid Steam settings"
    );
    let mut hit = Field {
        key: 0,
        depth: 0,
        value: 0..data.len(),
        block: true,
    };
    let mut scan = Parser {
        buf: data,
        i: if data.starts_with(&[0xef, 0xbb, 0xbf]) {
            3
        } else {
            0
        },
    };
    scan.level(0, path, Some(&mut hit))?;
    ensure!(
        hit.depth > 0 && (hit.depth == path.len() || hit.block),
        "Steam settings are missing their parent section"
    );
    Ok(hit)
}
pub(super) fn get(data: &[u8], path: &[&str]) -> Result<Option<String>> {
    let hit = locate(data, path)?;
    if hit.depth < path.len() {
        return Ok(None);
    }
    ensure!(!hit.block, "Unexpected Steam settings section");
    Ok(Some(decoded(&data[hit.value])?))
}
pub(super) fn first_child(data: &[u8], path: &[&str]) -> Result<String> {
    let f = locate(data, path)?;
    ensure!(f.depth == path.len() && f.block);
    let mut scan = Parser {
        buf: data,
        i: f.value.start + 1,
    };
    let key = scan.token()?;
    ensure!(scan.skip() == Some(b'{'));
    decoded(&data[key])
}
pub(super) fn edit(data: &mut Vec<u8>, path: &[&str], value: Option<&str>) -> Result<()> {
    let hit = locate(data, path)?;
    if hit.depth == path.len() {
        if let Some(text) = value {
            ensure!(!hit.block, "Unexpected Steam settings section");
            data.splice(hit.value, quoted(text)?.bytes());
        } else {
            data.drain(hit.key..hit.value.end);
        }
    } else if let Some(text) = value {
        let end = hit.value.end - 1;
        let newline = if data.contains(&b'\r') { "\r\n" } else { "\n" };
        let mut insert = String::new();
        let start = data[..end]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |n| n + 1);
        let at = if data[start..end].iter().all(u8::is_ascii_whitespace) {
            start
        } else {
            insert.push_str(newline);
            end
        };
        for i in hit.depth..path.len() {
            let tabs = "\t".repeat(i);
            insert.push_str(&tabs);
            insert.push_str(&quoted(path[i])?);
            if i == path.len() - 1 {
                insert.push_str("\t\t");
                insert.push_str(&quoted(text)?)
            } else {
                insert.push_str(newline);
                insert.push_str(&tabs);
                insert.push('{')
            }
            insert.push_str(newline)
        }
        for i in (hit.depth..path.len() - 1).rev() {
            insert.push_str(&"\t".repeat(i));
            insert.push('}');
            insert.push_str(newline)
        }
        if at == end && at != start {
            insert.push_str(&"\t".repeat(hit.depth - 1))
        }
        data.splice(at..at, insert.bytes());
    }
    if let Some(text) = value {
        ensure!(
            get(data, path)?.as_deref() == Some(text),
            "Unable to verify Steam setting"
        )
    } else {
        ensure!(locate(data, path)?.depth < path.len())
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_unknown_keys_comments_and_quoted_arguments() -> Result<()> {
        let mut f = br#""UserLocalConfigStore"
{
// untouched
    "Same" "a" "Same" "b"
    "software" { "Valve" { "Steam" { apps { "4" { "Other" "keep \"value\"" } } } } }
}
"#
        .to_vec();
        let path = [
            "UserLocalConfigStore",
            "Software",
            "valve",
            "steam",
            "Apps",
            "4",
            "LaunchOptions",
        ];
        let args = r#"WINEDLLOVERRIDES="version=n,b" %command% -name "a b" c:\mods"#;
        edit(&mut f, &path, Some(args))?;
        assert_eq!(get(&f, &path)?.as_deref(), Some(args));
        edit(&mut f, &path, Some("-max 3"))?;
        assert_eq!(get(&f, &path)?.as_deref(), Some("-max 3"));
        assert!(std::str::from_utf8(&f)?.contains("// untouched"));
        edit(&mut f, &path, None)?;
        assert_eq!(get(&f, &path)?, None);
        Ok(())
    }
    #[test]
    fn nested_insert_remove_and_duplicate_or_corrupt_target() -> Result<()> {
        let mut f = br#""InstallConfigStore" { "other" "win" }"#.to_vec();
        let p = [
            "InstallConfigStore",
            "software",
            "Valve",
            "Steam",
            "CompatToolMapping",
            "12",
            "name",
        ];
        edit(&mut f, &p, Some("GE-Proton11-20"))?;
        edit(&mut f, &p[..6], None)?;
        assert_eq!(get(&f, &p)?, None);
        for input in [
            r#""root" {"k" "a" "K" "b"}"#,
            r#""root" {"k" "a" "#,
            r#""root" { "k" "bad }"#,
            r#""Other" {}"#,
        ] {
            assert!(edit(&mut input.as_bytes().to_vec(), &["root", "k"], Some("new")).is_err());
        }
        Ok(())
    }
}
