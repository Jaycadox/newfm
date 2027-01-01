//! Read only Steam's library registry, manifests and cached artwork. Never
//! walk an entire collection of game files, wake a sleeping disk or run a shortcut.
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
            '{' | '}' => key = None,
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
fn roots(home: &Path, policy: &prefetch::Metadata) -> Vec<(PathBuf, bool)> {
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
                    "Steam · Flatpak".into()
                } else {
                    "Steam".into()
                }
            } else {
                let leaf = if path.ends_with("SteamLibrary") {
                    path.parent().unwrap_or(&path)
                } else {
                    &path
                };
                format!("Steam · {}", label(leaf))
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
fn art(client: &Path, home: &Path, id: u32) -> Option<Arc<RenderImage>> {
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
/// GPUI requests a game icon only when a row is actually laid out. Concurrent
/// views coalesce on the asset key, including the missing-artwork result.
struct Artwork;
type ArtKey = (PathBuf, u32);
impl gpui::Asset for Artwork {
    type Source = ArtKey;
    type Output = Result<Arc<RenderImage>, gpui::ImageCacheError>;
    fn load(
        (client, id): ArtKey,
        _: &mut gpui::App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            art(&client, &home(), id)
                .ok_or_else(|| gpui::ImageCacheError::Asset("No game icon".into()))
        }
    }
}
struct RecentlyUsed(lru::LruCache<ArtKey, ()>);
impl gpui::Global for RecentlyUsed {}
impl Default for RecentlyUsed {
    fn default() -> Self {
        Self(lru::LruCache::new(1024.try_into().unwrap()))
    }
}
impl Steam {
    pub fn image(&self, game: &Game) -> gpui::Img {
        let key = (self.libraries[game.library].client.clone(), game.id);
        gpui::img(move |w: &mut gpui::Window, cx: &mut gpui::App| {
            let cache = &mut cx.default_global::<RecentlyUsed>().0;
            if cache.get(&key).is_none()
                && let Some((old, _)) = cache.push(key.clone(), ())
            {
                let previous = cx.fetch_asset::<Artwork>(&old);
                cx.remove_asset::<Artwork>(&old);
                if let Some(Ok(image)) = previous {
                    cx.defer(move |cx| cx.drop_image(image, None))
                }
            }
            w.use_asset::<Artwork>(&key, cx)
        })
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
        let map = pairs(&data);
        let value = |key: &str| map.iter().find_map(|(k, v)| (k == key).then_some(v));
        let Some(folder) = value("installdir") else {
            continue;
        };
        if !matches!(
            Path::new(folder)
                .components()
                .collect::<Vec<_>>()
                .as_slice(),
            [Component::Normal(_)]
        ) || folder.contains('/')
            || value("appid").and_then(|s| s.parse::<u32>().ok()) != Some(id)
        {
            continue;
        }
        let directory = lib.common.join(folder);
        let name = value("name").unwrap_or(folder).to_owned();
        state.games.insert(
            directory.clone(),
            Game {
                name,
                id,
                directory,
                library: i,
            },
        );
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
impl Browser {
    pub fn refresh_steam(&mut self, cx: &mut Context<Self>) {
        let paths = self
            .panes
            .iter()
            .map(|p| p.tab().path.clone())
            .collect::<Vec<_>>();
        let inventory = self
            .workspace
            .owner(crate::layout::Item::Tool(crate::ui::tools::Kind::Windows))
            .is_some();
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
                .spawn(async move { discover(&paths, inventory) })
                .await;
            if live.strong_count() > 0 {
                let _ = view.update(cx, |s, cx| {
                    s.steam = Arc::new(state);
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
        Ok(())
    }
}
