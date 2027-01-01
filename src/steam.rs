//! Read only Steam's library registry, manifests and cached artwork. Never
//! walk an entire collection of game files, wake a sleeping disk or run a shortcut.
mod keyvalues;
pub mod settings;
pub mod table;
use crate::{
    Arc, Browser, Context, Duration, PathBuf, RenderImage, fs, home, label, prefetch, thumbs,
};
use std::{
    collections::HashMap,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path},
};
#[derive(Clone, Debug)]
pub struct Library {
    pub client: PathBuf,
    pub common: PathBuf,
    pub label: String,
    pub flatpak: bool,
}
#[derive(Clone)]
pub struct Game {
    pub name: String,
    pub id: u32,
    pub directory: PathBuf,
    pub library: usize,
    pub stats: GameStats,
}
/// Steam's recorded figures. Zero timestamps are unknown. No recursive
/// sizing or compatibility directory probes are needed to render a row.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameStats {
    pub bytes: Option<u64>,
    pub played: i64,
    pub updated: i64,
    pub build: u64,
    pub flags: u32,
    pub remaining: u64,
}
#[derive(Default)]
pub struct Steam {
    pub libraries: Vec<Library>,
    pub games: HashMap<PathBuf, Game>,
}
impl Steam {
    pub fn game(&self, path: &Path) -> Option<&Game> {
        path.ancestors().find_map(|p| self.games.get(p))
    }
    // Both Steam and Proton tools accept paths to the compatibility data
    // directory. Wine needs the pfx/ child. Only normalize known libraries.
    pub fn compat(&self, path: &Path) -> Option<(usize, u32)> {
        let data = if path.ends_with("pfx") {
            path.parent()?
        } else {
            path
        };
        let text = data.file_name()?.to_str()?;
        let id: u32 = text.parse().ok()?;
        if id == 0 || text.starts_with(['0', '+']) {
            return None;
        }
        let compatdata = data.parent()?;
        if !compatdata.ends_with("compatdata") {
            return None;
        }
        let apps = compatdata.parent()?;
        let lib = self
            .libraries
            .iter()
            .position(|lib| lib.common.parent() == Some(apps))?;
        Some((lib, id))
    }
    pub fn prefix(&self, g: &Game) -> PathBuf {
        self.libraries[g.library]
            .common
            .parent()
            .unwrap()
            .join("compatdata")
            .join(g.id.to_string())
            .join("pfx")
    }
}
fn file(path: &Path, limit: u64, policy: Option<&prefetch::Metadata>) -> Option<Vec<u8>> {
    let f = if let Some(policy) = policy {
        policy.file(path)?
    } else {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?
    };
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > limit {
        return None;
    }
    let mut data = vec![];
    f.take(limit + 1).read_to_end(&mut data).ok()?;
    (data.len() as u64 <= limit).then_some(data)
}
// Steam writes paired quoted strings. Blocks and comments reset a pending
// key so neither numeric library IDs nor app-size maps become paths.
fn pairs(data: &[u8]) -> Vec<(String, String)> {
    fields(data, usize::MAX)
}
fn fields(data: &[u8], depth_limit: usize) -> Vec<(String, String)> {
    let mut depth = 0usize;
    let text = String::from_utf8_lossy(data);
    let mut input = text.chars().peekable();
    let mut pairs = vec![];
    let mut key = None;
    while let Some(ch) = input.next() {
        match ch {
            '/' if input.peek() == Some(&'/') => {
                for c in input.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '{' => {
                key = None;
                depth += 1
            }
            '}' => {
                key = None;
                depth = depth.saturating_sub(1)
            }
            '"' => {
                let mut token = String::new();
                while let Some(c) = input.next() {
                    if c == '"' {
                        break;
                    }
                    if c == '\\' && matches!(input.peek(), Some('"' | '\\')) {
                        token.push(input.next().unwrap())
                    } else {
                        token.push(c)
                    }
                }
                if depth > depth_limit {
                    continue;
                }
                if let Some(k) = key.take() {
                    pairs.push((k, token));
                } else {
                    key = Some(token.to_ascii_lowercase())
                }
            }
            _ => {}
        }
    }
    pairs
}
pub(crate) fn roots(home: &Path, policy: &prefetch::Metadata) -> Vec<(PathBuf, bool)> {
    let mut list = vec![];
    for (relative, flatpak) in [
        (".local/share/Steam", false),
        (".steam/steam", false),
        (".steam/root", false),
        (".steam/debian-installation", false),
        (".var/app/com.valvesoftware.Steam/.local/share/Steam", true),
        (".var/app/com.valvesoftware.Steam/.steam/steam", true),
        ("snap/steam/common/.local/share/Steam", false),
    ] {
        if let Some(path) = policy.root(home.join(relative))
            && !list.iter().any(|(p, _)| *p == path)
        {
            list.push((path, flatpak))
        }
    }
    list
}
fn libraries(home: &Path, policy: &prefetch::Metadata) -> Vec<Library> {
    let mut list = vec![];
    for (client, flatpak) in roots(home, policy) {
        let registry = ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"]
            .into_iter()
            .find_map(|f| file(&client.join(f), 4 << 20, Some(policy)));
        let mut paths = vec![client.clone()];
        if let Some(data) = registry {
            for (k, v) in pairs(&data) {
                let path = PathBuf::from(v);
                if (k == "path" || k.parse::<u32>().is_ok())
                    && path.is_absolute()
                    && !path.components().any(|c| matches!(c, Component::ParentDir))
                    && paths.len() < 128
                {
                    paths.push(path)
                }
            }
        }
        for path in paths {
            let common = path.join("steamapps/common");
            if list.iter().any(|l: &Library| l.common == common) {
                continue;
            }
            let label = if path == client {
                if flatpak {
                    "Steam (Flatpak)".into()
                } else {
                    "Steam".into()
                }
            } else {
                let leaf = if path.ends_with("SteamLibrary") {
                    path.parent().unwrap_or(&path)
                } else {
                    &path
                };
                format!("Steam ({})", label(leaf))
            };
            list.push(Library {
                common,
                client: client.clone(),
                flatpak,
                label,
            })
        }
    }
    list
}
pub(crate) fn art(client: &Path, home: &Path, id: u32) -> Option<Arc<RenderImage>> {
    let policy = prefetch::Metadata::snapshot();
    let cache = client.join("appcache/librarycache");
    let mut choices = vec![
        cache.join(format!("{id}_icon.jpg")),
        cache.join(format!("{id}/icon.png")),
    ];
    for n in [32, 48, 64, 128, 256] {
        choices.push(home.join(format!(
            ".local/share/icons/hicolor/{n}x{n}/apps/steam_icon_{id}.png"
        )));
    }
    if policy.directory(&cache.join(id.to_string()))
        && let Ok(files) = fs::read_dir(cache.join(id.to_string()))
    {
        let mut rest = vec![];
        for e in files.flatten().take(40) {
            let p = e.path();
            if !p.extension().is_some_and(|s| s == "jpg" || s == "png") {
                continue;
            }
            if p.file_stem().is_some_and(|s| s.len() == 40) {
                choices.push(p)
            } else if p.ends_with("header.jpg") || p.ends_with("library_600x900.jpg") {
                rest.push(p)
            }
        }
        choices.extend(rest);
    }
    choices.into_iter().find_map(|path| {
        let bytes = file(&path, 2 << 20, Some(&policy))?;
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(8 << 20);
        limits.max_image_width = Some(1024);
        limits.max_image_height = Some(1024);
        reader.limits(limits);
        let im = reader.decode().ok()?.thumbnail(64, 64).to_rgba8();
        thumbs::render(im)
    })
}
impl Steam {
    pub fn image(&self, game: &Game) -> gpui::Img {
        crate::apps::Icon::Game(self.libraries[game.library].client.clone(), game.id).image()
    }
}
fn manifests(state: &mut Steam, i: usize, policy: Option<&prefetch::Metadata>) {
    let lib = &state.libraries[i];
    let Some(dir) = lib.common.parent() else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten().take(20000) {
        let filename = e.file_name();
        let Some(id) = filename
            .to_str()
            .and_then(|n| n.strip_prefix("appmanifest_"))
            .and_then(|n| n.strip_suffix(".acf"))
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(data) = file(&e.path(), 512 << 10, policy) else {
            continue;
        };
        if let Some(game) = parse_game(&data, id, i, lib) {
            state.games.insert(game.directory.clone(), game);
        }
    }
}
fn parse_game(data: &[u8], id: u32, library: usize, lib: &Library) -> Option<Game> {
    let map = fields(data, 1);
    let value = |key: &str| map.iter().find_map(|(k, v)| (k == key).then_some(v));
    let number = |key: &str| value(key).and_then(|v| v.parse::<u64>().ok());
    let time = |key: &str| number(key).filter(|&t| t <= 253_402_300_799).unwrap_or(0) as i64;
    let folder = value("installdir")?;
    if !matches!(
        Path::new(folder).components().next(),
        Some(Component::Normal(_))
    ) || folder.contains('/')
        || folder.contains('\0')
        || value("appid").and_then(|s| s.parse::<u32>().ok()) != Some(id)
    {
        return None;
    }
    Some(Game {
        name: value("name")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(folder)
            .chars()
            .filter(|c| !c.is_control())
            .take(512)
            .collect(),
        stats: GameStats {
            bytes: number("sizeondisk"),
            played: time("lastplayed"),
            updated: time("lastupdated"),
            build: number("buildid").unwrap_or(0),
            flags: number("stateflags")
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
            remaining: number("bytestodownload")
                .unwrap_or(0)
                .saturating_sub(number("bytesdownloaded").unwrap_or(0)),
        },
        id,
        directory: lib.common.join(folder),
        library,
    })
}

impl Steam {
    // A saved profile can reference a different game before the manager
    // opens. Load only that title's manifest on the launch worker.
    pub fn installed_game(&self, library: usize, id: u32) -> Option<Game> {
        let lib = self.libraries.get(library)?;
        let path = lib.common.parent()?.join(format!("appmanifest_{id}.acf"));
        let data = file(&path, 512 << 10, Some(&prefetch::Metadata::snapshot()))?;
        parse_game(&data, id, library, lib)
    }
}
pub fn discover(current: &[PathBuf], inventory: bool) -> Steam {
    let policy = prefetch::Metadata::snapshot();
    let home = home();
    let mut s = Steam {
        libraries: libraries(&home, &policy),
        ..Default::default()
    };
    for i in 0..s.libraries.len() {
        let lib = &s.libraries[i];
        if current.iter().any(|p| p.starts_with(&lib.common)) {
            manifests(&mut s, i, None);
        } else if inventory && policy.directory(&lib.common) {
            manifests(&mut s, i, Some(&policy));
        }
    }
    s
}
// First-paint hints are deliberately separate from the live launch inventory.
// They cannot provide a Proton prefix, executable, client or application ID.
type SidebarHints = Vec<(String, PathBuf)>;
fn place_file() -> PathBuf {
    crate::files::xdg("XDG_CACHE_HOME", ".cache").join("steam-places-v1.json")
}
pub(crate) fn cached_places() -> Option<SidebarHints> {
    let (owner, places): (PathBuf, SidebarHints) = crate::storage::read_cache(&place_file())?;
    if owner != home()
        || places.len() > 256
        || places.iter().any(|(title, path)| {
            title.len() > 512
                || !title.starts_with("Steam")
                || title.chars().any(char::is_control)
                || !path.is_absolute()
                || !path.ends_with("steamapps/common")
                || path.components().any(|c| matches!(c, Component::ParentDir))
                || path.as_os_str().as_encoded_bytes().contains(&0)
        })
    {
        return None;
    }
    Some(places)
}
fn remember_places(libraries: &[Library]) {
    let hints: SidebarHints = libraries
        .iter()
        .map(|l| (l.label.clone(), l.common.clone()))
        .collect();
    if hints != cached_places().unwrap_or_default() {
        let _ = crate::storage::write_cache(&place_file(), &(home(), hints));
    }
}
impl Browser {
    pub fn refresh_steam(&mut self, cx: &mut Context<Self>) {
        let paths = self
            .panes
            .iter()
            .map(|p| p.tab().path.clone())
            .collect::<Vec<_>>();
        let inventory = self.tools.needs_steam_games();
        self.steam_ticket = Arc::new(());
        let live = Arc::downgrade(&self.steam_ticket);
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            if live.strong_count() == 0 {
                return;
            }
            let state = cx
                .background_executor()
                .spawn(async move {
                    let state = discover(&paths, inventory);
                    remember_places(&state.libraries);
                    state
                })
                .await;
            if live.strong_count() > 0 {
                let _ = view.update(cx, |s, cx| {
                    s.steam_places = None;
                    s.steam = Arc::new(state);
                    if inventory {
                        s.update_windows_list(cx);
                    }
                    cx.notify()
                });
            }
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_stats_ignore_depot_keys_and_invalid_time() {
        let lib = Library {
            common: "/test/steamapps/common".into(),
            client: "/test".into(),
            label: "Steam".into(),
            flatpak: false,
        };
        let data=br#""AppState"{"appid" "66" "name" "Demo" "installdir" "Game"
            "InstalledDepots" {"SizeOnDisk" "1" "name" "Wrong" "BuildId" "200"}
            "SizeOnDisk" "120000000000" "LastPlayed" "1777263019" "LastUpdated" "18446744073709551615"
            "buildid" "7158" "StateFlags" "6" "BytesToDownload" "800" "BytesDownloaded" "370"}"#;
        let game = parse_game(data, 66, 0, &lib).unwrap();
        assert_eq!(
            game.stats,
            GameStats {
                bytes: Some(120000000000),
                played: 1777263019,
                updated: 0,
                build: 7158,
                flags: 6,
                remaining: 430
            }
        );
        assert!(parse_game(data, 65, 0, &lib).is_none());
    }
    #[test]
    fn native_flatpak_and_other_libraries() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path();
        let a = home.join(".local/share/Steam");
        fs::create_dir_all(a.join("steamapps/common/Test Game"))?;
        fs::create_dir_all(
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common"),
        )?;
        fs::create_dir_all(home.join(".steam"))?;
        std::os::unix::fs::symlink(&a, home.join(".steam/root"))?;
        fs::write(
            a.join("steamapps/libraryfolders.vdf"),
            r#""libraryfolders" { "0" { "path" "/demo/Library 2" "apps" {"123" "5666"} } "3" "/demo/Legacy" }"#,
        )?;
        fs::write(
            a.join("steamapps/appmanifest_123.acf"),
            r#""AppState" { "appid" "123" "name" "Test Builder" "installdir" "Test Game" }"#,
        )?;
        fs::write(
            a.join("steamapps/appmanifest_456.acf"),
            r#""appid" "456" "installdir" "../escape""#,
        )?;
        let mut s = Steam {
            libraries: libraries(home, &prefetch::Metadata::snapshot()),
            ..Default::default()
        };
        assert_eq!(s.libraries.len(), 4);
        assert!(s.libraries[3].flatpak);
        manifests(&mut s, 0, None);
        assert_eq!(s.games.len(), 1);
        let g = s
            .game(&a.join("steamapps/common/Test Game/bin/game.exe"))
            .unwrap();
        assert_eq!(g.id, 123);
        assert_eq!(s.prefix(g), a.join("steamapps/compatdata/123/pfx"));
        assert_eq!(s.installed_game(0, 123).unwrap().directory, g.directory);
        assert!(s.installed_game(0, 456).is_none());
        Ok(())
    }
}
