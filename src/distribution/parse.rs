use super::*;
use Page::*;
pub fn arch(text: &str, page: Page) -> Vec<Package> {
    let mut rows: Vec<Package> = Vec::new();
    if page == Updates {
        for l in text.lines() {
            let mut f = l.split_ascii_whitespace();
            let (Some(n), Some(old), Some("->"), Some(new)) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                continue;
            };
            rows.push(Package {
                new: new.into(),
                ..Package::new(n, old, "", "", true)
            })
        }
        return rows;
    }
    for line in text.lines() {
        if line.starts_with(char::is_whitespace) {
            if let Some(last) = rows.last_mut()
                && last.summary.is_empty()
            {
                last.summary = line
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(512)
                    .collect::<String>()
                    .into_boxed_str();
            }
            continue;
        }
        let mut f = line.split_ascii_whitespace();
        let Some(key) = f.next() else { continue };
        let (repo, name) = key.split_once('/').unwrap_or(("", key));
        let Some(version) = f.next() else { continue };
        if repo.is_empty() && page != Installed {
            continue;
        }
        rows.push(Package::new(
            name,
            version,
            "",
            repo,
            page == Installed || line.contains("[installed") || line.contains("[Installed"),
        ))
    }
    rows
}
pub fn apt(text: &str, page: Page) -> Vec<Package> {
    text.lines()
        .filter_map(|line| {
            if page == Installed {
                let mut items = line.split('\t');
                if items.next()?.as_bytes().get(1) != Some(&b'i') {
                    return None;
                }
                return Some(Package::new(
                    items.next()?,
                    items.next()?,
                    items.next().unwrap_or(""),
                    "",
                    true,
                ));
            }
            let mut f = line.split_ascii_whitespace();
            let (name, channel) = f.next()?.split_once('/')?;
            let version = f.next()?;
            let old = line
                .split_once("[upgradable from: ")
                .and_then(|(_, v)| v.split(']').next())
                .unwrap_or("");
            let mut pkg = Package::new(
                name,
                if page == Updates { old } else { version },
                "",
                channel,
                page == Updates || line.contains("[installed") || !old.is_empty(),
            );
            if page == Updates {
                pkg.new = version.into()
            }
            Some(pkg)
        })
        .collect()
}
fn pkgver(text: &str) -> (&str, &str) {
    let name = text
        .rmatch_indices('-')
        .find(|(i, _)| text.as_bytes().get(i + 1).is_some_and(u8::is_ascii_digit));
    if let Some((i, _)) = name {
        (&text[..i], &text[i + 1..])
    } else {
        (text, "")
    }
}
pub fn split_version(text: &str) -> (&str, &str) {
    pkgver(text)
}
pub fn other(s: Source, page: Page, text: &str) -> Vec<Package> {
    let installed = page != Discover;
    let mut prev = String::new();
    text.lines()
        .filter_map(|line| {
            let l = line.trim();
            if l.is_empty() {
                return None;
            }
            let mut words = l.split_ascii_whitespace();
            let mut fields = l.split('\t');
            let mut pkg = match s {
                Flatpak | FlatpakUser => {
                    let id = fields.next()?;
                    let name = fields.next()?;
                    let version = fields.next()?;
                    let repo = fields.next()?;
                    let branch = fields.next()?;
                    let desc = fields.next().unwrap_or("");
                    let summary = if desc.is_empty() {
                        name.to_string()
                    } else {
                        format!("{name}\n{desc}")
                    };
                    Package {
                        branch: branch.into(),
                        summary: summary.chars().take(1024).collect::<String>().into(),
                        ..Package::new(id, version, "", repo, installed)
                    }
                }
                Snap => {
                    let name = words.next()?;
                    if matches!(name, "Name" | "All" | "No" | "error:" | "WARNING:") {
                        return None;
                    }
                    let version = words.next()?;
                    let publisher = if page == Discover {
                        words.next()?
                    } else {
                        words.nth(2)?
                    };
                    let _notes = words.next();
                    Package::new(
                        name,
                        version,
                        &words.collect::<Vec<_>>().join(" "),
                        publisher,
                        installed,
                    )
                }
                Xbps => {
                    let status = words.next()?;
                    let full = if page == Updates {
                        if !matches!(words.next(), Some("update" | "install")) {
                            return None;
                        }
                        status
                    } else {
                        if !matches!(status, "ii" | "uu" | "[*]" | "[-]" | "[?]" | "[U]") {
                            return None;
                        }
                        words.next()?
                    };
                    let (name, version) = pkgver(full);
                    Package::new(
                        name,
                        version,
                        &words.collect::<Vec<_>>().join(" "),
                        "",
                        installed || status == "[*]",
                    )
                }
                Zypper => {
                    let cols: Vec<_> = l.split('|').map(str::trim).collect();
                    if cols.len() < 5 || cols[1] == "Name" {
                        return None;
                    }
                    if page == Updates {
                        return Some(Package {
                            new: cols[3].into(),
                            ..Package::new(cols[1], cols[2], "", cols[0], true)
                        });
                    }
                    Package::new(
                        cols[1],
                        cols[3],
                        "",
                        cols.get(5).copied().unwrap_or_default(),
                        installed || cols[0].starts_with('i'),
                    )
                }
                Dnf | Ostree if s == Dnf || page == Installed => {
                    let name = fields.next()?;
                    let version = fields.next()?;
                    let repo = fields.next()?;
                    Package::new(
                        name,
                        version,
                        fields.next().unwrap_or(""),
                        repo,
                        installed || repo == "@System",
                    )
                }
                Apk => {
                    let (name, version) = pkgver(words.next()?);
                    if version.is_empty() {
                        return None;
                    }
                    Package::new(name, version, "", "", installed || l.contains("[installed"))
                }
                Brew => {
                    let name = words.next()?;
                    let version = words.next().unwrap_or("").trim_matches(['(', ')']);
                    let next = l.split_once(" < ").map(|(_, v)| v).unwrap_or("");
                    Package {
                        new: next.into(),
                        ..Package::new(name, version, "", "", installed)
                    }
                }
                Portage => {
                    if page == Updates {
                        if !l.starts_with("[ebuild") {
                            return None;
                        }
                        let (name, version) =
                            pkgver(l.split_once(']')?.1.split_ascii_whitespace().next()?);
                        Package::new(name, version, "", "", true)
                    } else if let Some(name) = l.strip_prefix("* ") {
                        let candidate = name.split_ascii_whitespace().next()?;
                        if !candidate.contains('/') {
                            return None;
                        }
                        prev = candidate.to_owned();
                        return None;
                    } else if let Some(msg) = l.strip_prefix("Description:")
                        && !prev.is_empty()
                    {
                        Package::new(&std::mem::take(&mut prev), "", msg, "", false)
                    } else {
                        return None;
                    }
                }
                Guix => {
                    if page == Discover {
                        if let Some(name) = l.strip_prefix("name: ") {
                            prev = name.into();
                            return None;
                        }
                        let v = l.strip_prefix("version: ")?;
                        if prev.is_empty() {
                            return None;
                        }
                        Package::new(&std::mem::take(&mut prev), v, "", "", false)
                    } else {
                        Package::new(words.next()?, words.next()?, "", "", true)
                    }
                }
                Ostree => {
                    let (name, summary) = l.split_once(" : ").or_else(|| l.split_once(": "))?;
                    Package::new(name.trim(), "", summary, "", false)
                }
                _ => return None,
            };
            if page == Updates && pkg.new.is_empty() {
                pkg.new = std::mem::take(&mut pkg.version)
            }
            Some(pkg)
        })
        .collect()
}
pub fn nix(json: &str, page: Page) -> Result<Vec<Package>> {
    let data: serde_json::Value = serde_json::from_str(json)?;
    let mut v = vec![];
    let m = if page == Installed {
        &data["elements"]
    } else {
        &data
    };
    for (name, val) in m
        .as_object()
        .context("Invalid Nix profile or search output")?
    {
        let name = if page == Installed {
            name.as_str()
        } else {
            name.splitn(3, '.').nth(2).unwrap_or(name)
        };
        let field = |s: &str| val[s].as_str().unwrap_or_default();
        v.push(Package::new(
            name,
            field("version"),
            field("description"),
            field("originalUrl"),
            page == Installed,
        ));
    }
    Ok(v)
}
pub fn aur(json: &str) -> Result<Vec<Package>> {
    #[derive(serde::Deserialize)]
    struct Response {
        results: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Entry {
        name: String,
        version: String,
        description: Option<String>,
    }
    Ok(serde_json::from_str::<Response>(json)?
        .results
        .into_iter()
        .map(|e| {
            Package::new(
                &e.name,
                &e.version,
                &e.description.unwrap_or_default(),
                "aur",
                false,
            )
        })
        .collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archives_versions_and_markers() {
        let p = arch(
            "extra/code 1.92-1 [installed: 1.91-1]\n    IDE\ncore/less 3-2\n    Pager\n",
            Discover,
        );
        assert!(p[0].installed && !p[1].installed);
        assert_eq!(p[1].summary.as_ref(), "Pager");
        assert_eq!(arch("abc 1-1 -> 1-2", Updates)[0].new.as_ref(), "1-2");
        let apt = apt(
            "Listing...\nvim/stable 8.4 amd64 [upgradable from: 8.1]",
            Updates,
        );
        assert_eq!(apt[0].version_label(), "8.1 → 8.4");
        assert_eq!(
            other(Xbps, Installed, "ii gtk-3-demo-1.3_2 Sample")[0]
                .name
                .as_ref(),
            "gtk-3-demo"
        );
        assert_eq!(
            other(Zypper, Updates, "main | a | 3 | 4 | x86_64")[0].version_label(),
            "3 → 4"
        );
        assert_eq!(
            other(Apk, Installed, "libfoo-4.0-r1 x86_64 [installed]")[0]
                .name
                .as_ref(),
            "libfoo"
        );
        assert_eq!(
            other(Dnf, Installed, "python3\t3.13\t@System\tInterpreter")[0]
                .summary
                .as_ref(),
            "Interpreter"
        );
        let app = other(
            FlatpakUser,
            Discover,
            "org.foo.Pencil\tPencil\t3\tflathub\tstable\tDraw pictures",
        );
        assert_eq!(app[0].branch.as_ref(), "stable");
        assert_eq!(
            other(
                Snap,
                Discover,
                "Name Version Publisher Notes Summary\nvlc 3.0 videolan - Multimedia player"
            )[0]
            .summary
            .as_ref(),
            "Multimedia player"
        )
    }
}
