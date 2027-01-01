//! Loaded units and installed unit files change at very different rates.
//! Listing startup states can take the system manager a second on its own.
//! During warm-up, only query loaded units. Reconcile directory names with
//! the last known startup states and let the visible view validate them.
use super::*;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type States = Vec<(String, String)>;
type Recent = Mutex<Option<(Instant, Arc<str>)>>;
static SYSTEM: Recent = Mutex::new(None);
static USER: Recent = Mutex::new(None);
fn recent(m: Manager) -> &'static Recent {
    if m == Manager::User { &USER } else { &SYSTEM }
}
pub(super) fn get(m: Manager) -> Option<Arc<str>> {
    let last = recent(m).lock().ok()?;
    let (when, files) = last.as_ref()?;
    (when.elapsed() < Duration::from_secs(60)).then(|| files.clone())
}
fn file(m: Manager) -> PathBuf {
    crate::files::xdg("XDG_CACHE_HOME", ".cache").join(if m == Manager::User {
        "service-files-user-v1.json"
    } else {
        "service-files-system-v1.json"
    })
}
fn valid_state(state: &str) -> bool {
    !state.is_empty()
        && state.len() < 40
        && state
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
pub(super) fn remember(m: Manager, data: Arc<str>, entries: &[Unit]) {
    if let Ok(mut last) = recent(m).lock() {
        let unchanged = last.as_ref().is_some_and(|(_, old)| *old == data);
        *last = Some((Instant::now(), data));
        if unchanged {
            return;
        }
    }
    let path = file(m);
    if !crate::prefetch::local_destination(&path) {
        return;
    }
    let states: States = entries
        .iter()
        .filter(|u| valid_state(&u.startup))
        .map(|u| (u.name.clone(), u.startup.clone()))
        .collect();
    if states.len() <= 8192 && crate::storage::read_cache::<States>(&path).as_ref() != Some(&states)
    {
        let _ = crate::storage::write_cache(&path, &states);
    }
}
fn dirs(m: Manager) -> Vec<PathBuf> {
    let scope = if m == Manager::User { "user" } else { "system" };
    let mut dirs = vec![];
    if m == Manager::User {
        for (key, fallback) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
        ] {
            dirs.push(
                crate::files::xdg(key, fallback)
                    .with_file_name("systemd")
                    .join("user"),
            );
        }
        let data = std::env::var_os("XDG_DATA_DIRS")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        dirs.extend(
            std::env::split_paths(&data)
                .filter(|d| d.is_absolute())
                .take(32)
                .map(|d| d.join("systemd/user")),
        );
    }
    let runtime = if m == Manager::User {
        std::env::var_os("XDG_RUNTIME_DIR").map(|p| PathBuf::from(p).join("systemd"))
    } else {
        Some("/run/systemd".into())
    };
    if let Some(root) = runtime {
        dirs.extend(
            [
                "generator.early",
                "generator",
                "generator.late",
                "transient",
            ]
            .map(|s| root.join(s)),
        );
        if m == Manager::User {
            dirs.push(root.join("user"))
        }
    }
    dirs.extend(
        [
            "/etc/systemd",
            "/run/systemd",
            "/usr/local/lib/systemd",
            "/usr/lib/systemd",
        ]
        .into_iter()
        .map(|p| Path::new(p).join(scope)),
    );
    dirs
}
fn reconcile(
    mut entries: Vec<Unit>,
    names: impl IntoIterator<Item = String>,
    saved: States,
) -> Vec<Unit> {
    let mut installed = BTreeMap::new();
    for (name, state) in saved {
        if service_name(&name) && valid_state(&state) {
            installed.insert(name, state);
        }
    }
    for name in names {
        if service_name(&name) {
            installed.entry(name).or_default();
        }
    }
    for u in &mut entries {
        if let Some(state) = installed.remove(&u.name) {
            u.startup = state
        }
    }
    entries.extend(installed.into_iter().map(|(name, startup)| Unit {
        name,
        startup,
        state: "inactive".into(),
        ..Default::default()
    }));
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    entries
}
pub(super) fn hints(m: Manager, entries: Vec<Unit>) -> Vec<Unit> {
    let local = crate::prefetch::Metadata::snapshot();
    let path = file(m);
    let saved = if local.directory(path.parent().unwrap()) {
        crate::storage::read_cache(&path).unwrap_or_default()
    } else {
        vec![]
    };
    let names = dirs(m)
        .into_iter()
        .filter(|dir| local.directory(dir))
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .take(16384)
        .filter_map(|e| e.file_name().into_string().ok());
    reconcile(entries, names, saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provisional_files_never_replace_running_state_or_inject_actions() {
        let rows = reconcile(
            vec![Unit {
                name: "user.service".into(),
                state: "active".into(),
                ..Default::default()
            }],
            [
                "user.service",
                "new.service",
                "unit.target",
                "bad.service.d",
                "../x.service",
            ]
            .map(str::to_owned),
            vec![
                ("user.service".into(), "enabled".into()),
                ("broken.service".into(), "enabled\nsecond".into()),
                ("old.service".into(), "disabled".into()),
            ],
        );
        assert_eq!(
            rows.iter().map(|u| &*u.name).collect::<Vec<_>>(),
            ["new.service", "old.service", "user.service"]
        );
        assert_eq!(rows[0].startup, "");
        assert_eq!(rows[1].startup, "disabled");
        assert!(rows[2].enabled() && rows[2].active());
    }
}
