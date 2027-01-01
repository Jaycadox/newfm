//! System and per-user installations are separate catalogues. Keep remote,
//! application ID and branch for every operation. Human names are for display.
use super::*;
use Page::*;
use std::{collections::HashMap, sync::Arc};

const COLS: &str = "--columns=application:f,name:f,version:f,origin:f,branch:f,description:f";
fn list(source: Source) -> Result<Vec<Package>> {
    let data = system::query(
        "flatpak",
        &["list", source.scope(), "--app", COLS],
        10,
        16 << 20,
        &[0],
    )?;
    Ok(parse::other(source, Installed, &data))
}
fn remote_names(source: Source) -> Result<Vec<String>> {
    let data = system::query(
        "flatpak",
        &["remotes", source.scope(), "--columns=name:f,options:f"],
        5,
        1 << 20,
        &[0],
    )?;
    Ok(data
        .lines()
        .filter_map(|s| {
            let (name, options) = s.split_once('\t').unwrap_or((s, ""));
            (system::safe_name(name)
                && !options
                    .split([',', ' '])
                    .any(|s| matches!(s, "disabled" | "no-enumerate")))
            .then(|| name.to_owned())
        })
        .take(128)
        .collect())
}
fn remote(source: Source, page: Page, repo: &str) -> Result<Vec<Package>> {
    let mut args = vec!["remote-ls", source.scope(), "--app", COLS];
    if page == Updates {
        args.push("--updates");
    }
    args.push(repo);
    let data = system::query("flatpak", &args, 18, 32 << 20, &[0])?;
    let mut entries = parse::other(source, page, &data);
    entries.retain_mut(|p| {
        if p.repo.is_empty() {
            p.repo = repo.into();
        }
        p.repo.as_ref() == repo
    });
    Ok(entries)
}

pub(super) fn read(
    source: Source,
    page: Page,
    online: bool,
    local: Option<&[Package]>,
    note: &mut String,
) -> Result<Vec<Package>> {
    if page == Installed {
        return list(source);
    }
    ensure!(online, "Check configured Flatpak repositories for updates");
    let local_owned;
    let installed = if let Some(rows) = local {
        rows
    } else {
        local_owned = list(source)?;
        &local_owned
    };
    let known = installed
        .iter()
        .map(|p| ((&p.name, &p.branch, &p.repo), p))
        .collect::<HashMap<_, _>>();
    let remotes = remote_names(source)?;
    if remotes.is_empty() {
        *note = "No enabled Flatpak repositories in this installation".into();
        return Ok(Vec::new());
    }
    // A single stale third-party URL can make an unqualified remote-ls
    // lose the entire result. Run bounded batches and retain each success.
    let mut entries = Vec::new();
    let mut unavailable = Vec::new();
    for group in remotes.chunks(3) {
        std::thread::scope(|s| {
            let workers = group
                .iter()
                .map(|repo| (repo, s.spawn(move || remote(source, page, repo))))
                .collect::<Vec<_>>();
            for (repo, worker) in workers {
                match worker.join() {
                    Ok(Ok(mut rows)) => entries.append(&mut rows),
                    _ => unavailable.push(repo.as_str()),
                }
            }
        });
    }
    if !unavailable.is_empty() {
        *note = format!("Unavailable repositories ({})", unavailable.join(", "));
        ensure!(unavailable.len() < remotes.len(), "{note}");
    }
    entries.retain_mut(|p| {
        if let Some(old) = known.get(&(&p.name, &p.branch, &p.repo)) {
            p.installed = true;
            if page == Updates {
                p.version = old.version.clone();
            }
            true
        } else {
            page != Updates
        }
    });
    Ok(entries)
}

pub(super) fn offline(source: Source) -> Option<Inventory> {
    if !appstream::has_catalog(source) {
        return None;
    }
    let remotes = remote_names(source).ok()?;
    if remotes.is_empty() {
        return None;
    }
    Some(appstream::flatpak(source, &remotes))
}

pub(super) fn labels(rows: &[Package], cards: &mut appstream::Matches) {
    for (i, p) in rows.iter().enumerate() {
        let (name, summary) = p.summary.split_once('\n').unwrap_or((&p.summary, ""));
        let fallback = p.name.rsplit('.').next().unwrap_or(&p.name);
        let name = if name.is_empty() || name == p.name.as_ref() {
            fallback
        } else {
            name
        };
        cards.entry(i).or_insert_with(|| {
            Arc::new(appstream::Card {
                name: name.into(),
                summary: summary.into(),
                icon: None,
                section: match category(&p.name.to_ascii_lowercase()) {
                    Section::All => Section::Apps,
                    other => other,
                },
            })
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readable_names_are_separate_from_installation_keys() {
        let rows = parse::other(
            FlatpakUser,
            Discover,
            "io.example.NewFmStudio\tBrush Studio\t1.1\tstudio\tstable\tPaint illustrations\norg.example.Drawing\t\t\tstore\tbeta\n",
        );
        let mut cards = Default::default();
        labels(&rows, &mut cards);
        assert_eq!(
            rows[0].flatpak_ref().unwrap(),
            "io.example.NewFmStudio//stable"
        );
        assert_eq!(&*cards[&0].name, "Brush Studio");
        assert_eq!(&*cards[&0].summary, "Paint illustrations");
        assert_eq!(&*cards[&1].name, "Drawing");
    }
}
