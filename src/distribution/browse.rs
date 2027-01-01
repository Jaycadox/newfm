//! A provider owns a contiguous range in the combined inventory. A change
//! to a source filter or search term only reorders row indices.
use super::*;
use Page::*;
use std::collections::HashMap;

impl Inventory {
    fn source_slice(&self, source: Source) -> Option<Self> {
        let group = self.group(source).filter(|g| !g.failed)?;
        let rows = self.rows.get(group.rows.clone())?.to_vec();
        let cards = self
            .cards
            .iter()
            .filter(|(i, _)| group.rows.contains(i))
            .map(|(&i, c)| (i - group.rows.start, c.clone()))
            .collect();
        Some(Self {
            rows,
            cards,
            note: group.note.clone(),
            ..Self::default()
        })
    }
    pub fn browse(
        source: Source,
        query: &str,
        online: bool,
        cached: Option<&Self>,
    ) -> Result<Self> {
        let search = source.explicit_search();
        let contact = source.remote(Discover) || search;
        if online
            && !contact
            && let Some(list) = cached.and_then(|v| v.source_slice(source))
        {
            return Ok(list);
        }
        let discover = (!contact || online) && (!search || query.chars().count() >= 2);
        // Foreign Arch packages are already present in the complete local
        // pacman database. A foreign package does not prove an AUR origin.
        if source == Aur {
            if !discover {
                return Ok(Self::default());
            }
            let mut list = load(source, Discover, query, true)?;
            let mut next = 0;
            let mut cards = std::mem::take(&mut list.cards);
            let mut old = 0;
            list.rows.retain(|row| {
                let n = old;
                old += 1;
                if row.installed {
                    return false;
                }
                if let Some(card) = cards.remove(&n) {
                    list.cards.insert(next, card);
                }
                next += 1;
                true
            });
            return Ok(list);
        }
        let local = load(source, Installed, "", false);
        if !discover {
            if matches!(source, Flatpak | FlatpakUser)
                && let Some(cached) = flatpak::offline(source)
            {
                return local.map(|list| merge(source, list, cached));
            }
            return local;
        }
        let available = catalog::read_catalog(
            source,
            Discover,
            query,
            online,
            local.as_ref().ok().map(|db| db.rows.as_slice()),
        );
        match (local, available) {
            (Ok(local), Ok(remote)) => Ok(merge(source, local, remote)),
            (Ok(mut local), Err(e)) => {
                if matches!(source, Flatpak | FlatpakUser) {
                    if let Some(cached) = flatpak::offline(source) {
                        local = merge(source, local, cached);
                    }
                    local.note = e.to_string();
                    return Ok(local);
                }
                local.note = "Couldn’t read available packages. Showing installed items.".into();
                Ok(local)
            }
            (Err(_), Ok(mut remote)) => {
                remote.note = "Installed package list unavailable".into();
                Ok(remote)
            }
            (Err(error), Err(_)) => Err(error),
        }
    }
}
// Merge only within a provider. Installed versions are authoritative and
// local-only packages survive. Keep branches and remote targets distinct.
fn merge(source: Source, mut local: Inventory, available: Inventory) -> Inventory {
    let by_name: HashMap<_, _> = local
        .rows
        .iter()
        .enumerate()
        .map(|(i, p)| ((p.name.clone(), p.branch.clone()), i))
        .collect();
    local
        .rows
        .reserve(available.rows.len().saturating_sub(local.rows.len()));
    for (old, mut row) in available.rows.into_iter().enumerate() {
        let key = (
            std::mem::take(&mut row.name),
            std::mem::take(&mut row.branch),
        );
        let index = by_name.get(&key).copied();
        (row.name, row.branch) = key;
        let index = if let Some(i) = index {
            let installed = &mut local.rows[i];
            if matches!(source, Flatpak | FlatpakUser) && installed.repo != row.repo {
                // The CLI addresses installed apps by scope, id and branch.
                // Never allow a second remote to replace that target.
                continue;
            }
            if installed.summary.is_empty() {
                installed.summary = row.summary
            }
            if installed.repo.is_empty() || installed.repo.as_ref() == "local" {
                installed.repo = row.repo
            }
            i
        } else {
            if row.installed
                && source == Apt
                && let Some((base, _)) = row.name.split_once(':')
                && by_name.contains_key(&(base.into(), row.branch.clone()))
            {
                continue;
            }
            let i = local.rows.len();
            local.rows.push(row);
            i
        };
        if let Some(card) = available.cards.get(&old) {
            local.cards.insert(index, card.clone());
        }
    }
    if !available.note.is_empty() {
        local.note = available.note
    }
    local
}
#[cfg(test)]
mod tests {
    use super::*;
    fn package(name: &str, installed: bool) -> Package {
        Package::new(
            name,
            if installed { "1" } else { "2" },
            "",
            if installed { "local" } else { "community" },
            installed,
        )
    }
    #[test]
    fn distinct_sources_share_search_and_prioritize_installed_matches() {
        let local = Inventory {
            rows: vec![package("drawing-one", true), package("drawing-local", true)],
            ..Default::default()
        };
        let remote = Inventory {
            rows: vec![package("drawing", false), package("drawing-one", false)],
            ..Default::default()
        };
        let arch = merge(Pacman, local, remote);
        assert_eq!(arch.rows.len(), 3);
        assert_eq!(arch.rows[0].version.as_ref(), "1");
        assert_eq!(arch.rows[0].repo.as_ref(), "community");
        let other = Inventory {
            rows: vec![package("drawing-two", true), package("drawing", false)],
            ..Default::default()
        };
        let all = Inventory::collect(vec![(Pacman, Ok(arch)), (Snap, Ok(other))], false);
        let visible = filter_apps(&all, Section::All, "drawing", true, &Default::default());
        assert_eq!(visible.len(), 5);
        assert!(visible[..3].iter().all(|&i| all.rows[i].installed));
        assert_eq!(all.provider(visible[3]), Some(Pacman));
        assert_eq!(all.provider(visible[4]), Some(Snap));
    }
    #[test]
    fn flatpak_branch_and_owner_stay_scoped() {
        let mut local = package("org.example.App", true);
        local.repo = "studio".into();
        local.branch = "stable".into();
        let mut beta = local.clone();
        beta.installed = false;
        beta.branch = "beta".into();
        let joined = merge(
            FlatpakUser,
            Inventory {
                rows: vec![local.clone()],
                ..Default::default()
            },
            Inventory {
                rows: vec![local.clone(), beta],
                ..Default::default()
            },
        );
        assert_eq!(joined.rows.len(), 2);
        let list = Inventory::collect(
            vec![
                (FlatpakUser, Ok(joined)),
                (
                    Flatpak,
                    Ok(Inventory {
                        rows: vec![local],
                        ..Default::default()
                    }),
                ),
            ],
            false,
        );
        assert_eq!(
            files::owner_rows(Flatpak, &["org.example.App".into()], &list),
            [2]
        );
    }
}
