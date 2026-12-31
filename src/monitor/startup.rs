//! XDG autostart. Preserve application-defined arguments and desktop actions.
//! System entries are masked by a private per-user override, never edited.
use super::*;
use crate::{code_io, files::xdg};
use std::io::Write;
#[derive(Clone, Debug)]
pub struct Startup {
    pub name: String,
    pub path: PathBuf,
    pub description: String,
    pub enabled: bool,
    pub system: bool,
    pub editable: bool,
    target: PathBuf,
    original: blake3::Hash,
}
fn dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").with_file_name("autostart")
}
fn group(s: &str) -> impl Iterator<Item = &str> {
    s.lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
}
fn field<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    group(s)
        .filter_map(|line| line.split_once('='))
        .find_map(|(key, v)| (key.trim() == name).then_some(v.trim()))
}
fn load(home: &Path, system_dirs: &[PathBuf]) -> Vec<Startup> {
    let mut map = BTreeMap::new();
    for dir in std::iter::once(home).chain(system_dirs.iter().map(|s| s.as_path())) {
        for name in names(dir)
            .filter(|s| s.ends_with(".desktop") && !s.starts_with('.'))
            .take(4096)
        {
            if map.contains_key(&name) {
                continue;
            }
            let path = dir.join(&name);
            let target = home.join(&name);
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() || meta.len() > 256 << 10 {
                continue;
            }
            let Some(text) = string(&path, 256 << 10) else {
                continue;
            };
            if !text.lines().any(|l| l.trim() == "[Desktop Entry]") {
                continue;
            }
            let system = dir != home;
            let visible = field(&text, "Hidden") != Some("true")
                && field(&text, "X-GNOME-Autostart-enabled") != Some("false");
            let editable = (!path.is_symlink() || system)
                && group(&text).any(|s| s.starts_with("Exec="))
                || text.starts_with(MASK);
            map.insert(
                name.clone(),
                Startup {
                    name: field(&text, "Name")
                        .unwrap_or(name.trim_end_matches(".desktop"))
                        .to_string(),
                    description: field(&text, "Comment")
                        .or_else(|| field(&text, "OnlyShowIn"))
                        .unwrap_or_default()
                        .to_string(),
                    system: system || text.starts_with(MASK),
                    enabled: visible,
                    editable,
                    path,
                    target,
                    original: blake3::hash(text.as_bytes()),
                },
            );
        }
    }
    let mut v = map.into_values().collect::<Vec<_>>();
    v.sort_by_cached_key(|s| s.name.to_lowercase());
    v
}
pub fn autostart() -> Vec<Startup> {
    let dirs = std::env::var_os("XDG_CONFIG_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    load(
        &dir(),
        &std::env::split_paths(&dirs)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("autostart"))
            .collect::<Vec<_>>(),
    )
}
const MASK: &str = "# Masked by NewFM\n[Desktop Entry]\nHidden=true\n";
fn toggled(text: &str, enable: bool) -> String {
    let mut out = String::new();
    let mut in_main = false;
    for line in text.split_inclusive('\n') {
        if line.trim().starts_with('[') {
            in_main = line.trim() == "[Desktop Entry]"
        }
        if in_main && let Some((key, _)) = line.split_once('=') {
            if key.trim() == "Hidden" {
                continue;
            }
            if key.trim() == "X-GNOME-Autostart-enabled" && enable {
                out.push_str("X-GNOME-Autostart-enabled=true\n");
                continue;
            }
        }
        out.push_str(line);
        if in_main && line.trim() == "[Desktop Entry]" && !enable {
            out.push_str("Hidden=true\n")
        }
    }
    out
}
pub fn change_startup(app: &Startup) -> Result<()> {
    ensure!(app.editable, "Open the desktop entry to edit this item");
    ensure!(
        app.path.file_name() == app.target.file_name(),
        "Invalid desktop entry"
    );
    let source = code_io::open(&app.path)?;
    ensure!(
        blake3::hash(source.text.as_bytes()) == app.original,
        "Startup item changed. Refresh first."
    );
    if app.path != app.target {
        ensure!(app.enabled, "Disabled by the system desktop entry");
        let dir = app
            .target
            .parent()
            .context("No user configuration directory")?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(file, "{MASK}Name={}", app.name)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&app.target)?;
    } else if source.text.starts_with(MASK) {
        ensure!(
            source.text == format!("{MASK}Name={}\n", app.name),
            "Override has local edits"
        );
        fs::remove_file(&app.target)?;
    } else {
        code_io::save(
            &app.path,
            Some(source.version),
            source.format,
            &toggled(&source.text, !app.enabled),
            code_io::Method::Normal,
        )?;
    }
    Ok(())
}
#[test]
fn xdg_priority_and_safe_masks() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("mine");
    let global = dir.path().join("system");
    fs::create_dir_all(&global).unwrap();
    let p = global.join("tasks.desktop");
    let text =
        "[Desktop Entry]\nName=Tasks\nExec=/bin/true\n[Desktop Action Create]\nHidden=true\n";
    fs::write(&p, text).unwrap();
    let get = || load(&home, std::slice::from_ref(&global)).pop().unwrap();
    let s = get();
    assert!(s.system && s.enabled);
    change_startup(&s).unwrap();
    assert!(!get().enabled);
    assert!(change_startup(&s).is_err());
    change_startup(&get()).unwrap();
    assert!(get().enabled);
    assert_eq!(fs::read_to_string(p).unwrap(), text);
    assert_eq!(toggled(&toggled(text, false), true), text);
}
