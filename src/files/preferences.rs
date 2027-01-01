//! Multiple windows and builds share the account preferences. A window
//! writes its own edits, preserving unrelated choices made since it opened.
use super::{Settings, config};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs, io,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{Duration, Instant},
};

pub(crate) struct Preferences {
    // Keep the buffer already read for startup. Defer computing the baseline
    // until the first user edit, off the launcher's first-frame path.
    initial: Option<Vec<u8>>,
    last: Option<Value>,
}
impl Preferences {
    pub(crate) fn read() -> (Settings, Self) {
        Self::load(&config())
    }
    fn load(path: &Path) -> (Settings, Self) {
        let initial = fs::read(path).ok();
        let settings = decode(initial.as_deref());
        (
            settings,
            Self {
                initial,
                last: None,
            },
        )
    }
    pub(crate) fn save(&mut self, settings: &Settings) -> Result<()> {
        self.save_at(&config(), settings)
    }
    fn save_at(&mut self, path: &Path, settings: &Settings) -> Result<()> {
        let dir = path.parent().context("Missing preferences directory")?;
        fs::create_dir_all(dir)?;
        let new = serde_json::to_value(settings)?;
        if self.last.is_none() {
            self.last = Some(serde_json::to_value(decode(
                self.initial.take().as_deref(),
            ))?);
        }
        // A separate lock remains valid over atomic replacement of the JSON.
        let guard = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join("settings.lock"))?;
        // Saves run on the UI thread. An interrupted or suspended second
        // copy must not hang the window. Retain this edit for the next save.
        let start = Instant::now();
        loop {
            match guard.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock)
                    if start.elapsed() < Duration::from_millis(15) =>
                {
                    std::thread::sleep(Duration::from_micros(250));
                }
                Err(e) => return Err(e).context("Another window is saving settings. Try again."),
            }
        }
        let mut disk = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .context("Settings file is malformed. The original was kept.")?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Value::Object(Default::default()),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            disk.is_object(),
            "Unexpected settings file. The original was kept."
        );
        canonical_keys(&mut disk);
        merge(self.last.as_ref().unwrap(), &new, &mut disk);
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut tmp, &disk)?;
        tmp.persist(path)?;
        self.last = Some(new);
        Ok(())
    }
}
fn decode(bytes: Option<&[u8]>) -> Settings {
    bytes
        .and_then(|s| serde_json::from_slice(s).ok())
        .unwrap_or_default()
}
fn canonical_keys(disk: &mut Value) {
    let Some(map) = disk.as_object_mut() else {
        return;
    };
    for (alias, name) in [
        ("single", "single_click_folders"),
        ("side_by_side", "folder_layout"),
        ("sticky_pins", "pin_mode"),
        ("no_program_terminal", "program_terminal"),
        ("group_systemd_services", "group_services"),
    ] {
        if let Some(value) = map.remove(alias)
            && !map.contains_key(name)
        {
            let migrated = serde_json::from_value::<Settings>(serde_json::json!({(alias):value}))
                .ok()
                .and_then(|s| serde_json::to_value(s).ok())
                .and_then(|v| v.get(name).cloned())
                .unwrap_or(value);
            map.insert(name.into(), migrated);
        }
    }
}
fn merge(base: &Value, edited: &Value, disk: &mut Value) {
    let (Some(old), Some(local), Some(current)) =
        (base.as_object(), edited.as_object(), disk.as_object_mut())
    else {
        if edited != base {
            *disk = edited.clone()
        }
        return;
    };
    for (key, new) in local {
        let Some(previous) = old.get(key) else {
            current.insert(key.clone(), new.clone());
            continue;
        };
        let Some(value) = current.get_mut(key) else {
            current.insert(key.clone(), new.clone());
            continue;
        };
        if previous == new {
            continue;
        }
        if matches!(key.as_str(), "views" | "bookmarks")
            && *value != *previous
            && let (Some(before), Some(after), Some(live)) =
                (previous.as_array(), new.as_array(), value.as_array_mut())
        {
            merge_paths(key == "views", before, after, live)
        } else {
            merge(previous, new, value);
        }
    }
}

/// Merge changes by folder, retaining another window's independent pins,
/// unpins and view choices. Preserve the same bound as Settings::set_grid.
fn merge_paths(pairs: bool, before: &[Value], after: &[Value], live: &mut Vec<Value>) {
    fn key(pairs: bool, v: &Value) -> Option<&str> {
        if pairs {
            v.get(0)?.as_str()
        } else {
            v.as_str()
        }
    }
    fn paths(pairs: bool, items: &[Value]) -> HashMap<&str, &Value> {
        items
            .iter()
            .filter_map(|v| Some((key(pairs, v)?, v)))
            .collect()
    }
    let old = paths(pairs, before);
    let new = paths(pairs, after);
    live.retain(|v| key(pairs, v).is_none_or(|k| old.get(k) == new.get(k)));
    live.extend(
        after
            .iter()
            .filter(|v| key(pairs, v).is_some_and(|k| old.get(k) != new.get(k)))
            .cloned(),
    );
    if pairs && live.len() > 512 {
        live.drain(..live.len() - 512);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interleaved_edits_preserve_foreign_keys_and_other_folders() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("settings.json");
        fs::write(&path,br#"{"single":false,"future":{"v":5},"bookmarks":["/first","/second"],"views":[["/example",true]]}"#)?;
        let (mut a, mut first) = Preferences::load(&path);
        let (mut b, mut second) = Preferences::load(&path);
        a.bookmarks.remove(0);
        a.views.clear();
        a.fonts.monospace = "Example Mono".into();
        a.ui_scale = 131;
        first.save_at(&path, &a)?;
        b.hidden = true;
        b.bookmarks.push("/work".into());
        b.views.push(("/other".into(), true));
        b.fonts.monospace_size = 17.;
        second.save_at(&path, &b)?;
        a.fast_reopen = false;
        first.save_at(&path, &a)?;
        let raw = fs::read(&path)?;
        let v: Value = serde_json::from_slice(&raw)?;
        assert_eq!(v["future"]["v"], 5);
        assert!(v.get("single").is_none());
        let c: Settings = serde_json::from_slice(&raw)?;
        assert_eq!(c.fonts.monospace, "Example Mono");
        assert_eq!(c.fonts.monospace_size, 17.);
        assert!(!c.single_click_folders && c.hidden && !c.fast_reopen);
        assert_eq!(c.ui_scale, 131);
        assert_eq!(c.bookmarks, [Path::new("/second"), Path::new("/work")]);
        assert_eq!(c.views, vec![("/other".into(), true)]);
        Ok(())
    }

    #[test]
    fn concurrent_first_writes_keep_both_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        let (mut a, mut first) = Preferences::load(&path);
        let (mut b, mut second) = Preferences::load(&path);
        a.ui_scale = 123;
        b.ui_theme = "Oled".into();
        std::thread::scope(|s| -> Result<()> {
            let one = s.spawn(|| first.save_at(&path, &a));
            second.save_at(&path, &b)?;
            one.join().unwrap()
        })?;
        let (saved, _) = Preferences::load(&path);
        assert_eq!(saved.ui_theme, "Oled");
        assert_eq!(saved.ui_scale, 123);
        Ok(())
    }
    #[test]
    fn interrupted_save_keeps_edits_for_retry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        let (mut settings, mut prefs) = Preferences::load(&path);
        let busy = fs::File::create(dir.path().join("settings.lock"))?;
        busy.lock()?;
        settings.ui_scale = 144;
        assert!(prefs.save_at(&path, &settings).is_err());
        drop(busy);
        fs::write(&path, br#"{"hidden":false}"#)?;
        prefs.save_at(&path, &settings)?;
        let (saved, _) = Preferences::load(&path);
        assert!(!saved.hidden);
        assert_eq!(saved.ui_scale, 144);
        Ok(())
    }
}
