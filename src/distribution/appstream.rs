//! Match local AppStream records to actual repository rows. Metadata can
//! decorate a row, never add one, change a command, or initiate a download.
use super::{Package, Section, Source, tagged_category};
use crate::{apps::Icon, files, prefetch::Metadata, system};
use quick_xml::{
    Reader,
    events::{BytesStart, Event},
};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct Card {
    pub name: Box<str>,
    pub summary: Box<str>,
    pub section: Section,
    pub icon: Option<Icon>,
}
pub type Matches = HashMap<usize, Arc<Card>>;
struct Feed {
    xml: PathBuf,
    icons: PathBuf,
    remote: Option<String>,
}
fn folders(path: &Path, policy: &Metadata) -> Vec<PathBuf> {
    if !policy.directory(path) {
        return Vec::new();
    }
    let mut paths: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .take(128)
        .map(|e| e.path())
        .collect();
    paths.sort_unstable();
    paths
}
fn feeds(source: Source, policy: &Metadata) -> Vec<Feed> {
    let user = files::xdg("XDG_DATA_HOME", ".local/share");
    let data = user.parent().unwrap();
    let mut result = Vec::new();
    if matches!(source, Source::Flatpak | Source::FlatpakUser) {
        let base = if source == Source::FlatpakUser {
            data.join("flatpak/appstream")
        } else {
            PathBuf::from("/var/lib/flatpak/appstream")
        };
        for remote in folders(&base, policy) {
            let Some(id) = remote
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| system::safe_name(s))
            else {
                continue;
            };
            let Some(root) = policy.root(remote.join(std::env::consts::ARCH).join("active")) else {
                continue;
            };
            for file in ["appstream.xml.gz", "appstream.xml"] {
                result.push(Feed {
                    xml: root.join(file),
                    icons: root.join("icons"),
                    remote: Some(id.into()),
                });
            }
        }
    } else {
        for base in [
            data,
            Path::new("/usr/share"),
            Path::new("/var/lib"),
            Path::new("/var/cache"),
        ] {
            for (folder, sub) in [("swcatalog", "xml"), ("app-info", "xmls")] {
                let root = base.join(folder);
                for xml in folders(&root.join(sub), policy) {
                    if xml.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                        [".xml", ".xml.gz", ".xml.zst"]
                            .iter()
                            .any(|suffix| s.ends_with(suffix))
                    }) {
                        result.push(Feed {
                            xml,
                            icons: root.join("icons"),
                            remote: None,
                        })
                    }
                }
            }
        }
    }
    result
}
#[derive(Default)]
struct Record {
    id: String,
    pkg: String,
    name: String,
    summary: String,
    name_rank: u8,
    summary_rank: u8,
    category: Option<Section>,
    cached: Option<(u16, String)>,
    stock: Option<String>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Id,
    Package,
    Name(u8),
    Summary(u8),
    Category,
    Cached(u16),
    Stock,
}
fn attribute(node: &BytesStart, key: &[u8]) -> Option<String> {
    let attr = node.try_get_attribute(key).ok()??;
    (attr.value.len() <= 256).then(|| std::str::from_utf8(&attr.value).ok().map(str::to_owned))?
}
fn rank(node: &BytesStart, locale: &str) -> u8 {
    let Some(lang) = attribute(node, b"xml:lang") else {
        return 1;
    };
    if locale.eq_ignore_ascii_case(&lang) {
        3
    } else if locale
        .split(['_', '-'])
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case(&lang))
    {
        2
    } else {
        0
    }
}
impl Record {
    fn add(&mut self, field: Field, text: &str) {
        let value = text.trim();
        if value.is_empty() || value.len() > 1536 || value.chars().any(char::is_control) {
            return;
        }
        match field {
            Field::Id => self.id = value.trim_end_matches(".desktop").to_owned(),
            Field::Package if self.pkg.is_empty() => self.pkg = value.to_owned(),
            Field::Name(n) if n > self.name_rank => {
                self.name = value.to_owned();
                self.name_rank = n;
            }
            Field::Summary(n) if n > self.summary_rank => {
                self.summary = value.to_owned();
                self.summary_rank = n;
            }
            Field::Category if self.category.is_none() => self.category = tagged_category(value),
            Field::Cached(side)
                if system::safe_name(value)
                    && value.ends_with(".png")
                    && self
                        .cached
                        .as_ref()
                        .is_none_or(|(sz, _)| side.abs_diff(64) < sz.abs_diff(64)) =>
            {
                self.cached = Some((side, value.into()));
            }
            Field::Stock if system::safe_name(value) => self.stock = Some(value.into()),
            _ => (),
        }
    }
    fn finish(self, rows: &[Package], icons: &Path, remote: Option<&str>, out: &mut Matches) {
        let key = if remote.is_some() {
            &self.id
        } else {
            &self.pkg
        };
        if key.is_empty() || self.name.is_empty() {
            return;
        }
        let start = rows.partition_point(|p| p.name.as_ref() < key.as_str());
        if rows.get(start).is_none_or(|p| p.name.as_ref() != key) {
            return;
        }
        let icon = self
            .cached
            .and_then(|(side, file)| {
                let path = icons.join(format!("{side}x{side}")).join(file);
                Some(Icon::Desktop(path.to_str()?.into()))
            })
            .or_else(|| self.stock.as_deref().and_then(Icon::desktop));
        let card = Arc::new(Card {
            name: self.name.into(),
            summary: self.summary.into(),
            section: self.category.unwrap_or(Section::Apps),
            icon,
        });
        for (i, p) in rows
            .iter()
            .enumerate()
            .skip(start)
            .take_while(|(_, p)| p.name.as_ref() == key)
        {
            if remote.is_none_or(|r| p.repo.as_ref() == r) && out.len() < 16_384 {
                out.entry(i).or_insert_with(|| card.clone());
            }
        }
    }
}

fn parse(input: impl BufRead, feed: &Feed, rows: &[Package], locale: &str, out: &mut Matches) {
    let mut reader = Reader::from_reader(input);
    let mut buf = Vec::with_capacity(16384);
    let mut depth = 0;
    let mut icons = feed.icons.clone();
    let mut component = None;
    let mut categories = false;
    let mut field = None;
    let mut text = String::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(node)) => {
                depth += 1;
                if depth > 64 || out.len() >= 16_384 {
                    break;
                }
                if depth == 1 {
                    if node.name().as_ref() != b"components" {
                        break;
                    }
                    if feed.remote.is_none()
                        && let Some(origin) =
                            attribute(&node, b"origin").filter(|v| system::safe_name(v))
                    {
                        icons.push(origin);
                    }
                } else if depth == 2
                    && node.name().as_ref() == b"component"
                    && matches!(
                        attribute(&node, b"type").as_deref(),
                        Some("desktop" | "desktop-application")
                    )
                {
                    component = Some(Record::default());
                } else if component.is_some() {
                    let what = match (depth, node.name().as_ref()) {
                        (3, b"id") => Field::Id,
                        (3, b"pkgname") => Field::Package,
                        (3, b"name") => Field::Name(rank(&node, locale)),
                        (3, b"summary") => Field::Summary(rank(&node, locale)),
                        (3, b"categories") => {
                            categories = true;
                            continue;
                        }
                        (4, b"category") if categories => Field::Category,
                        (3, b"icon") => match attribute(&node, b"type").as_deref() {
                            Some("cached") => {
                                let size = attribute(&node, b"width")
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(64);
                                if !(16..=512).contains(&size) {
                                    continue;
                                }
                                Field::Cached(size)
                            }
                            Some("stock") => Field::Stock,
                            _ => continue,
                        },
                        _ => continue,
                    };
                    field = Some((depth, what));
                    text.clear();
                }
            }
            Ok(Event::End(_)) => {
                if depth == 2
                    && let Some(item) = component.take()
                {
                    item.finish(rows, &icons, feed.remote.as_deref(), out);
                }
                if depth == 3 {
                    categories = false
                }
                if let Some((d, what)) = field
                    && d == depth
                {
                    if let Some(record) = &mut component {
                        record.add(what, &text)
                    }
                    field = None;
                }
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            Ok(Event::Text(t)) if field.is_some() && text.len() + t.len() <= 1536 => {
                text.push_str(std::str::from_utf8(&t).unwrap_or_default())
            }
            Ok(Event::CData(t)) if field.is_some() && text.len() + t.len() <= 1536 => {
                text.push_str(std::str::from_utf8(&t).unwrap_or_default())
            }
            Ok(Event::GeneralRef(r)) if field.is_some() && text.len() < 1536 => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    text.push(c)
                } else if let Some(s) = quick_xml::escape::resolve_xml_entity(
                    std::str::from_utf8(&r).unwrap_or_default(),
                ) {
                    text.push_str(s)
                }
            }
            Ok(Event::DocType(_) | Event::Eof) | Err(_) => break,
            _ => (),
        }
    }
}
pub fn discover(source: Source, rows: &[Package]) -> Matches {
    let mut out = Matches::default();
    if rows.is_empty()
        || matches!(
            source,
            Source::Snap
                | Source::Aur
                | Source::Brew
                | Source::Nix
                | Source::Guix
                | Source::Portage
        )
    {
        return out;
    }
    let policy = Metadata::snapshot();
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    let locale = locale.split(['.', '@']).next().unwrap_or_default();
    let mut budget = 96 << 20;
    for feed in feeds(source, &policy).into_iter().take(64) {
        if budget == 0 || out.len() >= 16_384 {
            break;
        }
        let Some(file) = policy.file(&feed.xml) else {
            continue;
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 64 << 20)
        {
            continue;
        }
        let input: Box<dyn Read> = match feed.xml.extension().and_then(|s| s.to_str()) {
            Some("gz") => Box::new(flate2::read::GzDecoder::new(file)),
            Some("zst") => {
                let Ok(mut decoder) = zstd::stream::read::Decoder::new(file) else {
                    continue;
                };
                if decoder.window_log_max(25).is_err() {
                    continue;
                }
                Box::new(decoder)
            }
            _ => Box::new(file),
        };
        let mut limited = input.take(budget);
        parse(
            BufReader::with_capacity(65536, &mut limited),
            &feed,
            rows,
            locale,
            &mut out,
        );
        budget = limited.limit();
    }
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn xml_matches_real_package_rows_and_never_resolves_urls_or_traversal() {
        let xml = br#"<components origin="example">
        <component type="desktop-application"><id>org.example.Viewer.desktop</id>
        <pkgname>picture-viewer</pkgname><name xml:lang="fr">Visionneuse</name><name>Viewer</name>
        <summary>Draw &amp; edit &#x21;</summary><categories><category>Graphics</category></categories>
        <icon type="cached" width="128">viewer2.png</icon><icon type="cached">viewer.png</icon>
        <description><p><name>Wrong</name></p></description></component>
        <component type="desktop"><pkgname>other</pkgname><name>Other</name>
        <icon type="cached">../foo.png</icon><icon type="remote">https://example.org/image.png</icon></component>
        <component type="desktop"><pkgname>unknown</pkgname><name>Unknown</name></component></components>"#;
        let feed = Feed {
            xml: "fixture".into(),
            icons: "/icons".into(),
            remote: None,
        };
        let rows = ["other", "picture-viewer"].map(|s| Package::new(s, "", "", "", false));
        let mut out = Matches::default();
        parse(&xml[..], &feed, &rows, "fr_FR", &mut out);
        assert_eq!(out.len(), 2);
        assert!(out[&0].icon.is_none());
        assert_eq!(&*out[&1].name, "Visionneuse");
        assert_eq!(&*out[&1].summary, "Draw & edit !");
        assert!(out[&1].section == Section::Graphics);
        assert_eq!(
            out[&1].icon,
            Some(Icon::Desktop("/icons/example/64x64/viewer.png".into()))
        );
        out.clear();
        let feed = Feed {
            remote: Some("shop".into()),
            ..feed
        };
        let rows = ["other", "shop"].map(|s| Package::new("org.example.Viewer", "", "", s, false));
        parse(&xml[..], &feed, &rows, "C", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(&*out[&1].name, "Viewer");
        assert_eq!(
            out[&1].icon,
            Some(Icon::Desktop("/icons/64x64/viewer.png".into()))
        );
    }
}
