//! Keep updates in provider order. A name, version or remote is not a
//! transaction identity: the same app may be installed in both Flatpak
//! scopes as well as by a native package manager.
use super::*;
use std::ops::Range;

pub struct Group {
    pub source: Source,
    pub rows: Range<usize>,
    pub failed: bool,
    pub note: String,
}

impl Inventory {
    pub fn collect(replies: Vec<(Source, Result<Self>)>, updates: bool) -> Self {
        let mut all = Self::default();
        let mut failed = Vec::new();
        let mut notes = Vec::new();
        for (source, reply) in replies {
            let start = all.rows.len();
            let error = reply.is_err();
            let note = match reply {
                Ok(list) => {
                    all.cards.extend(
                        list.cards
                            .into_iter()
                            .map(|(index, card)| (start + index, card)),
                    );
                    all.rows.extend(list.rows);
                    if updates && !list.note.is_empty() && matches!(source, Guix | Nix | Ostree) {
                        notes.push(source.name());
                    }
                    list.note
                }
                Err(e) => {
                    failed.push(source.name());
                    format!("{e:#}")
                }
            };
            all.groups.push(Group {
                source,
                rows: start..all.rows.len(),
                failed: error,
                note,
            });
        }
        let mut messages = Vec::new();
        if !failed.is_empty() {
            messages.push(format!("Couldn’t check {}", failed.join(", ")));
        }
        if !notes.is_empty() {
            messages.push(format!("Details available for {}", notes.join(", ")));
        }
        if updates && all.rows.is_empty() && messages.is_empty() {
            messages.push("No updates reported by the checked sources".into());
        }
        all.note = messages.join("  ·  ");
        all
    }
    pub fn group(&self, source: Source) -> Option<&Group> {
        self.groups.iter().find(|g| g.source == source)
    }
    pub fn provider(&self, row: usize) -> Option<Source> {
        self.groups
            .iter()
            .find(|g| g.rows.contains(&row))
            .map(|g| g.source)
    }
}

#[test]
fn distinct_update_targets_and_failed_checks_survive_aggregation() {
    let list = || Inventory {
        rows: vec![Package::new(
            "org.example.Pencil",
            "2",
            "Pencil",
            "studio",
            true,
        )],
        ..Default::default()
    };
    let updates = Inventory::collect(
        vec![
            (Flatpak, Ok(list())),
            (Snap, Err(anyhow::anyhow!("No connection"))),
            (Apt, Ok(Inventory::default())),
            (FlatpakUser, Ok(list())),
        ],
        true,
    );
    assert_eq!(updates.rows.len(), 2);
    assert_eq!(updates.provider(0), Some(Flatpak));
    assert_eq!(updates.provider(1), Some(FlatpakUser));
    assert_eq!(updates.provider(2), None);
    assert_eq!(updates.group(Snap).unwrap().note, "No connection");
    assert!(updates.group(Snap).unwrap().failed);
    assert!(!updates.group(Apt).unwrap().failed);
    assert!(updates.note.contains("Snap"));
    assert_eq!(updates.group(FlatpakUser).unwrap().rows, 1..2);
}
