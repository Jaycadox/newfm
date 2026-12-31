//! Read-only fallback when the sandboxed layout converter is unavailable.
//! Only parse internal XML parts. Never follow relationships or run macros.
use super::archive::{Zip, open_zip};
use roxmltree::{Document, Node, ParsingOptions};
use std::{io::Read, path::Path};

const LIMIT: usize = 128 << 10;

fn part(zip: &mut Zip, name: &str, left: &mut usize) -> Option<String> {
    let file = zip.by_name(name).ok()?;
    if file.size() > *left as u64 || file.compressed_size() > 16 << 20 {
        return None;
    }
    let mut text = String::new();
    file.take(*left as u64 + 1).read_to_string(&mut text).ok()?;
    *left = left.checked_sub(text.len())?;
    Some(text)
}

fn xml(text: &str) -> Option<Document<'_>> {
    Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 200_000,
            ..Default::default()
        },
    )
    .ok()
}

fn tag<'a>(node: Node<'a, '_>) -> &'a str {
    node.tag_name().name()
}

fn runs(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(|n| tag(*n) == "t")
        .filter_map(|n| n.text())
        .collect()
}

fn sheet(doc: &Document<'_>, strings: &[String], out: &mut String) {
    let mut col = 0;
    for n in doc.descendants().filter(Node::is_element) {
        if out.len() >= LIMIT {
            break;
        }
        match tag(n) {
            "row" => {
                col = 0;
                out.push('\n');
            }
            "c" => {
                let pos = n
                    .attribute("r")
                    .unwrap_or("")
                    .bytes()
                    .take_while(u8::is_ascii_uppercase)
                    .take(3)
                    .fold(0usize, |pos, c| pos * 26 + usize::from(c - b'A' + 1));
                let next = pos.max(col + 1);
                for _ in col.max(1)..next.min(col + 32) {
                    out.push('\t')
                }
                col = next;
                let v = n
                    .children()
                    .find(|c| tag(*c) == "v")
                    .and_then(|c| c.text())
                    .unwrap_or("");
                match n.attribute("t") {
                    Some("s") => {
                        if let Some(s) = v.parse::<usize>().ok().and_then(|i| strings.get(i)) {
                            out.push_str(s)
                        }
                    }
                    Some("inlineStr") => out.push_str(&runs(n)),
                    Some("b") => out.push_str(if v == "1" { "TRUE" } else { "FALSE" }),
                    _ => out.push_str(v),
                }
            }
            _ => {}
        }
    }
}

fn paragraphs(doc: &Document<'_>, odf: bool, out: &mut String) {
    for n in doc.descendants() {
        if out.len() >= LIMIT {
            break;
        }
        match tag(n) {
            "p" | "h" => {
                if !out.is_empty() {
                    out.push('\n')
                }
            }
            "tab" => out.push('\t'),
            "br" | "line-break" => out.push('\n'),
            "s" if odf => out.push(' '),
            "t" if !odf => out.push_str(n.text().unwrap_or("")),
            _ if odf && n.is_text() && n.ancestors().any(|p| matches!(tag(p), "p" | "h")) => {
                out.push_str(n.text().unwrap_or(""))
            }
            _ => {}
        }
    }
}

pub(crate) fn extract(path: &Path) -> Option<String> {
    let mut zip = open_zip(path)?;
    let mut left = 8 << 20;
    let mut out = String::new();
    if let Some(text) = part(&mut zip, "word/document.xml", &mut left) {
        paragraphs(&xml(&text)?, false, &mut out);
    } else if let Some(text) = part(&mut zip, "content.xml", &mut left) {
        paragraphs(&xml(&text)?, true, &mut out);
    } else {
        let mut parts: Vec<_> = zip
            .file_names()
            .filter_map(|s| {
                let (label, num) = if let Some(n) = s.strip_prefix("ppt/slides/slide") {
                    ("Slide", n)
                } else {
                    ("Sheet", s.strip_prefix("xl/worksheets/sheet")?)
                };
                Some((
                    num.strip_suffix(".xml")?.parse::<u32>().ok()?,
                    label,
                    s.to_owned(),
                ))
            })
            .collect();
        parts.sort_unstable();
        let mut strings = Vec::new();
        if let Some(data) = part(&mut zip, "xl/sharedStrings.xml", &mut left) {
            let doc = xml(&data)?;
            strings.extend(
                doc.root_element()
                    .children()
                    .filter(|n| tag(*n) == "si")
                    .map(runs),
            );
        }
        for (i, label, name) in parts.into_iter().take(64) {
            if out.len() >= LIMIT {
                break;
            }
            let Some(text) = part(&mut zip, &name, &mut left) else {
                break;
            };
            let doc = xml(&text)?;
            out.push_str(&format!("\n\n{label} {i}"));
            if label == "Sheet" {
                sheet(&doc, &strings, &mut out)
            } else {
                paragraphs(&doc, false, &mut out)
            }
        }
    }
    if out.len() > LIMIT {
        out.truncate(out.floor_char_boundary(LIMIT));
        out.push_str("\n…")
    }
    (!out.trim().is_empty()).then(|| out.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn extract_fixture(parts: &[(&str, &str)]) -> String {
        use std::io::Write;
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut zip = zip::ZipWriter::new(file.as_file());
        for (name, content) in parts {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        extract(file.path()).unwrap()
    }
    #[test]
    fn documents_and_slides() {
        assert_eq!(
            extract_fixture(&[("word/document.xml", "<p><t>one</t><tab/><t>two</t></p>")]),
            "one\ttwo"
        );
        assert_eq!(
            extract_fixture(&[("content.xml", "<text><p>A<span>B</span></p><p>C</p></text>")]),
            "AB\nC"
        );
        assert_eq!(
            extract_fixture(&[
                ("ppt/slides/slide10.xml", "<p><t>Z</t></p>"),
                ("ppt/slides/slide2.xml", "<p><t>A</t></p>")
            ]),
            "Slide 2\nA\n\nSlide 10\nZ"
        );
    }
    #[test]
    fn shared_strings_and_sparse_cells() {
        assert_eq!(
            extract_fixture(&[
                ("xl/sharedStrings.xml", "<sst><si><t>Blue</t></si></sst>"),
                (
                    "xl/worksheets/sheet1.xml",
                    r#"<row><c t="s"><v>0</v></c><c r="C1"><v>42</v></c></row>"#
                )
            ]),
            "Sheet 1\nBlue\t\t42"
        );
    }
}
