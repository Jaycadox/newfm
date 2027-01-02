//! The kernel reports a mount for every AppImage invocation. The sidebar
//! represents applications. Keep the complete mount map for open folders.
use super::{Application, HashMap, Identity, Instant, Metadata, PathBuf, Saved, Volume};
use std::time::Duration;

// Skip transient launchers and accumulate the desktop title and icon before
// publishing a row. A broken FUSE server must not hide an app indefinitely.
const SETTLE: Duration = Duration::from_millis(240);
const PROBE_LIMIT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(in crate::storage) struct Rows {
    own: Option<PathBuf>,
    since: HashMap<String, Instant>,
    chosen: HashMap<(Identity, String), String>,
    // Names and icons already confirmed for this source. They only fill in a
    // row for a live mount while its own metadata is still being read.
    recent: HashMap<String, Metadata>,
    changed: bool,
}

const REMEMBER: usize = 24;
// The mountpoint has a random suffix. Everything before it belongs to the app.
fn source(v: &Volume) -> Option<String> {
    let kind = v.application?;
    let stem = v
        .path
        .as_deref()
        .and_then(|p| p.file_name()?.to_str()?.strip_prefix(".mount_"))
        .and_then(|n| n.get(..n.len().checked_sub(6)?))
        .unwrap_or_default();
    Some(format!("{}\n{}\n{stem}", kind.section(), v.device))
}

impl Rows {
    pub(in crate::storage) fn restore(&mut self, saved: HashMap<String, Saved>) {
        self.recent = saved
            .into_iter()
            .take(REMEMBER)
            .map(|(key, value)| (key, value.load()))
            .collect();
    }
    /// What to keep for the next launch, when there is something new.
    pub(in crate::storage) fn save(&mut self) -> Option<HashMap<String, Saved>> {
        std::mem::take(&mut self.changed).then(|| {
            self.recent
                .iter()
                .map(|(key, meta)| (key.clone(), Saved::new(meta)))
                .collect()
        })
    }
    fn remember(&mut self, v: &Volume, known: &mut HashMap<String, Metadata>) {
        let Some(key) = source(v) else { return };
        let Some(meta) = known.get_mut(&v.id).filter(|m| m.name.is_some()) else {
            return;
        };
        if let Some(old) = self.recent.get(&key) {
            if old.name == meta.name && old.identity == meta.identity {
                // Same app. Keep the image on screen, not an equal copy.
                if old.icon.is_some() || meta.icon.is_none() {
                    meta.icon.clone_from(&old.icon);
                    return;
                }
            }
        } else if self.recent.len() >= REMEMBER {
            return;
        }
        self.recent.insert(key, meta.clone());
        self.changed = true;
    }

    pub(in crate::storage) fn new() -> Self {
        Self {
            own: crate::activation::image_file()
                .and_then(|_| std::env::var_os("APPDIR").map(Into::into)),
            ..Self::default()
        }
    }

    pub(in crate::storage) fn observe(
        &mut self,
        items: &[Volume],
        known: &mut HashMap<String, Metadata>,
        now: Instant,
        initial: bool,
    ) {
        self.since.retain(|id, _| items.iter().any(|v| &v.id == id));
        for v in items
            .iter()
            .filter(|v| v.application == Some(Application::AppImage))
        {
            if self.own.is_some() && self.own == v.path {
                // The browser's own mount is already identified at first paint.
                known.entry(v.id.clone()).or_insert_with(Metadata::newfm);
            }
            // An update mounts the next image before releasing this one. Its
            // row was already on screen, so don't hide it to settle again.
            let successor = source(v)
                .and_then(|key| self.recent.get(&key)?.identity)
                .is_some_and(|id| self.chosen.keys().any(|(shown, _)| *shown == id));
            self.since
                .entry(v.id.clone())
                .or_insert(if initial || successor {
                    now - SETTLE
                } else {
                    now
                });
        }
        for v in items {
            self.remember(v, known);
        }
    }

    pub(in crate::storage) fn present(
        &mut self,
        items: &mut [Volume],
        known: &HashMap<String, Metadata>,
        now: Instant,
    ) -> Option<Instant> {
        let mut next = None;
        let mut winners = HashMap::<(Identity, String), (u8, usize)>::new();
        for (i, v) in items.iter_mut().enumerate() {
            let hint = source(v).and_then(|key| self.recent.get(&key));
            let meta = known.get(&v.id).filter(|m| m.name.is_some()).or(hint);
            let meta = meta.or_else(|| known.get(&v.id));
            if let Some(meta) = meta {
                if let Some(name) = &meta.name {
                    v.name.clone_from(name);
                }
                v.app_icon = meta.icon.clone();
            }
            if v.application != Some(Application::AppImage) {
                continue;
            }
            v.hidden_instance = true;
            let start = self.since[&v.id];
            let ready = start
                + if meta.is_some_and(|m| m.name.is_some() || m.icon.is_some()) {
                    SETTLE
                } else {
                    PROBE_LIMIT
                };
            if now < ready {
                next = Some(next.map_or(ready, |at: Instant| at.min(ready)));
                continue;
            }
            let Some(id) = meta.and_then(|m| m.identity) else {
                // A short .mount_ name or generic icon is not proof of identity.
                v.hidden_instance = false;
                continue;
            };
            // Renaming NewFM or starting it through ~/.local/bin/newfm changes
            // the runtime's source. Other bundles must also share a source.
            let key = (
                id,
                if id == Identity::NewFM {
                    String::new()
                } else {
                    v.device.clone()
                },
            );
            let rank = if self.own.is_some() && self.own == v.path {
                2
            } else {
                u8::from(self.chosen.get(&key) == Some(&v.id))
            };
            let slot = winners.entry(key).or_insert((rank, i));
            if rank > slot.0 {
                *slot = (rank, i);
            }
        }
        self.chosen.clear();
        for (key, (_, i)) in winners {
            items[i].hidden_instance = false;
            self.chosen.insert(key, items[i].id.clone());
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Application, HashMap, Identity, Instant, Metadata, PROBE_LIMIT, Rows, SETTLE, Saved, Volume,
    };
    use crate::storage::{appimage::inspect, mount_index};
    use std::{fs, sync::Arc};

    fn mount(id: &str, source: &str) -> Volume {
        Volume {
            application: Some(Application::AppImage),
            name: "short".into(),
            device: source.into(),
            path: Some(format!("/tmp/.mount_{id}").into()),
            id: id.into(),
            ..Default::default()
        }
    }

    fn displayed(list: &[Volume]) -> Vec<&str> {
        list.iter()
            .filter(|v| !v.hidden_instance)
            .map(|v| v.id.as_str())
            .collect()
    }

    #[test]
    fn service_refills_and_renamed_copies_keep_one_icon_and_a_real_mount() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("newfm.desktop"),
            "[Desktop Entry]\nName=NewFM\nIcon=newfm\nExec=newfm %F\n",
        )
        .unwrap();
        let meta = inspect(temp.path(), "", None);
        assert_eq!(meta.identity, Some(Identity::NewFM));
        let mut list = vec![
            mount("supervisor", "NewFM.AppImage"),
            mount("window", "newfm"),
            mount("worker", "renamed.AppImage"),
        ];
        let mut rows = Rows {
            own: list[1].path.clone(),
            ..Rows::default()
        };
        let mut known = HashMap::new();
        let now = Instant::now();
        rows.observe(&list, &mut known, now, true);
        rows.present(&mut list, &known, now);
        assert_eq!(displayed(&list), ["window"]);
        assert_eq!(list[1].name, "NewFM");
        let icon = list[1].app_icon.clone().unwrap();
        known.insert("supervisor".into(), meta.clone());
        known.insert("worker".into(), meta.clone());
        list.reverse();
        assert!(rows.present(&mut list, &known, now).is_none());
        assert_eq!(displayed(&list), ["window"]);
        assert_eq!(mount_index(&list).len(), 3);
        list.remove(1);
        rows.observe(&list, &mut known, now, false);
        rows.present(&mut list, &known, now);
        assert_eq!(displayed(&list), ["worker"]);
        assert!(Arc::ptr_eq(&icon, list[0].app_icon.as_ref().unwrap()));
        list.reverse();
        rows.present(&mut list, &known, now);
        assert_eq!(displayed(&list), ["worker"]);
        list.pop();
        rows.observe(&list, &mut known, now, false);
        rows.present(&mut list, &known, now);
        assert_eq!(displayed(&list), ["supervisor"]);
        assert!(Arc::ptr_eq(&icon, list[0].app_icon.as_ref().unwrap()));
    }

    #[test]
    fn transient_mount_and_unresolved_names_do_not_flash() {
        let mut rows = Rows::default();
        let mut known = HashMap::new();
        let now = Instant::now();
        let mut items = [mount("transient", "Image"), mount("slow", "Image")];
        rows.observe(&items, &mut known, now, false);
        known.insert("transient".into(), Metadata::newfm());
        assert_eq!(rows.present(&mut items, &known, now), Some(now + SETTLE));
        assert!(displayed(&items).is_empty());
        let items = &mut items[1..];
        rows.observe(items, &mut known, now + SETTLE, false);
        assert_eq!(
            rows.present(items, &known, now + SETTLE),
            Some(now + PROBE_LIMIT)
        );
        assert!(displayed(items).is_empty());
        rows.present(items, &known, now + PROBE_LIMIT);
        assert_eq!(displayed(items), ["slow"]);
        known.insert("slow".into(), Metadata::newfm());
        rows.present(items, &known, now + PROBE_LIMIT);
        assert_eq!(items[0].name, "NewFM");
        assert!(items[0].app_icon.is_some());
    }

    #[test]
    fn saved_apps_are_complete_at_first_paint_and_survive_an_update() {
        let now = Instant::now();
        let icon = crate::thumbs::render(image::RgbaImage::from_pixel(
            32,
            32,
            image::Rgba([200, 30, 20, 255]),
        ));
        let mut known = HashMap::from([(
            "old_abcdef".to_owned(),
            Metadata {
                name: Some("Example Studio".into()),
                icon,
                identity: Some(Identity::Desktop(blake3::hash(b"desktop"))),
            },
        )]);
        let mut rows = Rows::default();
        let list = vec![mount("old_abcdef", "Example.AppImage")];
        rows.observe(&list, &mut known, now, true);
        let saved = serde_json::to_vec(&rows.save().unwrap()).unwrap();
        assert!(rows.save().is_none());

        let mut rows = Rows::default();
        rows.restore(serde_json::from_slice::<HashMap<String, Saved>>(&saved).unwrap());
        let mut known = HashMap::new();
        let mut first = list.clone();
        rows.observe(&first, &mut known, now, true);
        assert!(rows.present(&mut first, &known, now).is_none());
        assert_eq!(displayed(&first), ["old_abcdef"]);
        assert_eq!(first[0].name, "Example Studio");
        assert!(first[0].app_icon.is_some());

        // The replacement takes over in the same pass, with the same image.
        let mut both = vec![list[0].clone(), mount("old_ghijkl", "Example.AppImage")];
        rows.observe(&both, &mut known, now, false);
        rows.present(&mut both, &known, now);
        assert_eq!(displayed(&both).len(), 1);
        let mut next = vec![mount("old_ghijkl", "Example.AppImage")];
        rows.observe(&next, &mut known, now, false);
        rows.present(&mut next, &known, now);
        assert_eq!(displayed(&next), ["old_ghijkl"]);
        assert!(Arc::ptr_eq(
            first[0].app_icon.as_ref().unwrap(),
            next[0].app_icon.as_ref().unwrap()
        ));
        // An app that was closed earlier still has to outlive a brief launcher.
        rows.observe(&[], &mut known, now, false);
        rows.present(&mut [], &known, now);
        let mut later = list;
        rows.observe(&later, &mut known, now, false);
        assert!(rows.present(&mut later, &known, now).is_some());
        assert!(displayed(&later).is_empty());
    }

    #[test]
    fn a_short_name_alone_cannot_merge_unrelated_applications() {
        let mut rows = Rows::default();
        let mut known = HashMap::new();
        let now = Instant::now();
        let mut items = [
            mount("one", "app"),
            mount("copy", "app"),
            mount("different", "app"),
            mount("another", "separate"),
        ];
        rows.observe(&items, &mut known, now, true);
        for item in &items {
            let bytes: &[u8] = if item.id == "different" {
                b"other desktop"
            } else {
                b"same desktop"
            };
            known.insert(
                item.id.clone(),
                Metadata {
                    name: Some("Example".to_owned()),
                    identity: Some(Identity::Desktop(blake3::hash(bytes))),
                    ..Metadata::default()
                },
            );
        }
        rows.present(&mut items, &known, now);
        assert_eq!(displayed(&items), ["one", "different", "another"]);
    }
}
