//! Small, lazy catalogue shared by Tasks and Packages. Parse only launcher
//! metadata. No bus activation, shell evaluation, executable probing or NSS.
use crate::{
    files::{home, xdg},
    prefetch::Metadata,
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Instant,
};
mod art;
pub use art::Icon;

#[derive(Debug)]
pub struct Application {
    pub name: Box<str>,
    pub comment: Box<str>,
    pub categories: Box<str>,
    pub icon: Option<Icon>,
    pub desktop: PathBuf,
}
#[derive(Default)]
pub struct Database {
    aliases: HashMap<Box<str>, usize>,
    entries: Vec<Application>,
}
fn roots() -> Vec<PathBuf> {
    let default = "/usr/local/share:/usr/share";
    let data = std::env::var_os("XDG_DATA_DIRS")
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| default.into());
    let mut roots = vec![
        xdg("XDG_DATA_HOME", ".local/share")
            .parent()
            .unwrap()
            .to_owned(),
    ];
    for dir in std::env::split_paths(&data)
        .filter(|p| p.is_absolute())
        .take(24)
        .chain([
            home().join(".local/share/flatpak/exports/share"),
            "/var/lib/flatpak/exports/share".into(),
            "/var/lib/snapd/desktop".into(),
        ])
    {
        if !roots.contains(&dir) {
            roots.push(dir)
        }
    }
    roots
}
pub fn catalogue(refresh: bool) -> Arc<Database> {
    type Cached = Option<(Instant, Weak<Database>)>;
    static CURRENT: Mutex<Cached> = Mutex::new(None);
    let mut state = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((time, db)) = &*state
        && time.elapsed().as_secs() < if refresh { 3 } else { 300 }
        && let Some(data) = db.upgrade()
    {
        return data;
    }
    let policy = Metadata::snapshot();
    let db = Arc::new(Database::read(&policy, roots()));
    *state = Some((Instant::now(), Arc::downgrade(&db)));
    db
}
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .skip_while(|s| s.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|s| !s.trim_start().starts_with('['))
        .find_map(|s| s.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 1024 && !v.chars().any(char::is_control))
}
fn program(command: &str) -> Option<String> {
    let words = shell_words::split(command).ok()?;
    let mut it = words.iter();
    let mut bin = Path::new(it.next()?).file_name()?.to_str()?;
    if bin == "env" {
        bin = Path::new(it.find(|s| !s.contains('=') && !s.starts_with('-'))?)
            .file_name()?
            .to_str()?;
    }
    if matches!(
        bin,
        "sh" | "fish"
            | "bash"
            | "zsh"
            | "xdg-open"
            | "gnome-terminal"
            | "flatpak"
            | "snap"
            | "env"
            | "gapplication"
            | "java"
            | "wine"
            | "wine64"
            | "node"
            | "ruby"
            | "perl"
            | "systemd-run"
            | "gtk-launch"
            | "dbus-run-session"
    ) || bin.starts_with("python")
        || bin.starts_with("electron")
        || bin.starts_with('%')
    {
        return None;
    }
    Some(bin.to_lowercase())
}
impl Database {
    fn read(policy: &Metadata, dirs: Vec<PathBuf>) -> Self {
        let mut db = Self::default();
        let mut seen = HashSet::new();
        let mut budget = 32u64 << 20;
        for base in dirs {
            let dir = base.join("applications");
            if !policy.directory(&dir) {
                continue;
            }
            for entry in fs::read_dir(dir).into_iter().flatten().flatten().take(8192) {
                let file = entry.path();
                if db.entries.len() >= 8192 || budget == 0 {
                    return db;
                }
                if file.extension().is_none_or(|s| s != "desktop") {
                    continue;
                }
                let Some(id) = file.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !seen.insert(id.to_owned()) {
                    continue;
                }
                let Some(source) = policy.data_file(&file) else {
                    continue;
                };
                let Ok(meta) = source.metadata() else {
                    continue;
                };
                if !meta.is_file() || meta.len() > budget.min(256 << 10) {
                    continue;
                }
                let mut data = String::new();
                if source.take(256 << 10).read_to_string(&mut data).is_err() {
                    continue;
                }
                budget = budget.saturating_sub(data.len() as u64);
                db.add(&file, id, &data)
            }
        }
        db
    }
    fn add(&mut self, desktop: &Path, id: &str, fields: &str) {
        if value(fields, "Type") != Some("Application")
            || value(fields, "Hidden") == Some("true")
            || value(fields, "NoDisplay") == Some("true")
        {
            return;
        }
        let Some(name) = value(fields, "Name") else {
            return;
        };
        let index = self.entries.len();
        let icon = value(fields, "Icon").and_then(Icon::desktop);
        self.entries.push(Application {
            name: name.into(),
            comment: value(fields, "Comment")
                .or_else(|| value(fields, "GenericName"))
                .unwrap_or_default()
                .into(),
            categories: value(fields, "Categories").unwrap_or_default().into(),
            icon,
            desktop: desktop.to_owned(),
        });
        // A stable channel and its nightly build often advertise the same
        // Exec alias. An actual launcher ID takes priority over weak aliases.
        self.aliases
            .insert(id.to_lowercase().into_boxed_str(), index);
        for key in [
            id.rsplit_once('.')
                .map(|(_, s)| s.to_lowercase())
                .filter(|s| {
                    !matches!(
                        s.as_str(),
                        "settings"
                            | "desktop"
                            | "application"
                            | "app"
                            | "client"
                            | "main"
                            | "launcher"
                            | "start"
                            | "gui"
                            | "qt"
                            | "gtk"
                    )
                }),
            value(fields, "Exec").and_then(program),
            value(fields, "StartupWMClass").map(str::to_lowercase),
            value(fields, "X-Flatpak").map(str::to_lowercase),
            value(fields, "X-SnapInstanceName").map(str::to_lowercase),
        ]
        .into_iter()
        .flatten()
        {
            if key.len() < 2 || key.len() > 256 || key.contains('/') {
                continue;
            }
            self.aliases.entry(key.into_boxed_str()).or_insert(index);
        }
    }
    pub fn id(&self, name: &str) -> Option<usize> {
        self.aliases.get(name).copied().or_else(|| {
            name.bytes()
                .any(|c| c.is_ascii_uppercase())
                .then(|| self.aliases.get(name.to_lowercase().as_str()).copied())
                .flatten()
        })
    }
    pub fn get(&self, index: usize) -> Option<&Application> {
        self.entries.get(index)
    }
    pub fn lookup(&self, name: &str) -> Option<&Application> {
        self.id(name)
            .or_else(|| name.strip_suffix("-bin").and_then(|s| self.id(s)))
            .and_then(|id| self.get(id))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn launcher_aliases_and_hidden_priorities() {
        let mut db = Database::default();
        let p = Path::new("/sample/app.desktop");
        let source = "[Desktop Entry]\nType=Application\nName=Sample Editor\nExec=env WAYLAND=1 /opt/sample/Editor %U\nStartupWMClass=SampleWindow\nIcon=sample\nCategories=Development;TextEditor;\n[Desktop Action Test]\nName=Ignored\n";
        db.add(p, "org.example.Sample", source);
        for key in [
            "org.example.Sample",
            "sample",
            "samplewindow",
            "editor",
            "editor-bin",
        ] {
            assert_eq!(&*db.lookup(key).unwrap().name, "Sample Editor")
        }
        db.add(
            p,
            "private",
            &source.replace("Name=Sample", "Hidden=true\nName=Sample"),
        );
        assert!(db.lookup("private").is_none());
        assert!(program("sh -c 'some program'").is_none());
        assert!(Icon::desktop("../file").is_none());
        assert!(Icon::desktop("/usr/share/../../etc/file.png").is_none());
        assert!(Icon::desktop("/opt/credentials").is_none());
        db.add(
            p,
            "firefox-nightly",
            "[Desktop Entry]\nType=Application\nName=Nightly\nExec=/opt/nightly/firefox\n",
        );
        db.add(
            p,
            "firefox",
            "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/firefox\n",
        );
        assert_eq!(&*db.lookup("firefox").unwrap().name, "Firefox");
        db.add(p, "org.example.Settings", source);
        assert!(db.lookup("settings").is_none());
        assert!(Icon::desktop("https://example.org/icon.png").is_none());
    }
}
