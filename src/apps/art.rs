use super::*;
use crate::{RenderImage, storage::appimage, thumbs};
/// GPUI requests an icon only when a row is actually laid out. Concurrent
/// views coalesce on the asset key, including the missing-artwork result.
struct Artwork;
#[derive(Clone, Hash, Debug, PartialEq, Eq)]
pub enum Icon {
    NewFM,
    Game(PathBuf, u32),
    Desktop(Arc<str>),
    Windows(Arc<WindowsArt>),
}
#[derive(Clone, Hash, Debug, PartialEq, Eq)]
pub struct WindowsArt {
    game: Option<(PathBuf, u32)>,
    program: Option<PathBuf>,
}
impl WindowsArt {
    fn image(&self) -> Option<Arc<RenderImage>> {
        if let Some((client, id)) = &self.game
            && let Some(image) = crate::steam::art(client, &home(), *id)
        {
            return Some(image);
        }
        if let Some(path) = &self.program
            && path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
            && let Some(file) = Metadata::snapshot().file(path)
            && let Some(icon) = thumbs::windows_icon_file(&file)
        {
            return thumbs::render(icon.thumbnail(48, 48).to_rgba8());
        }
        load("wine").or_else(|| {
            thumbs::render(
                image::load_from_memory(include_bytes!("../../assets/windows/exe-32.png"))
                    .ok()?
                    .to_rgba8(),
            )
        })
    }
}
impl gpui::Asset for Artwork {
    type Source = Icon;
    type Output = Result<Arc<RenderImage>, gpui::ImageCacheError>;
    fn load(key: Icon, _: &mut gpui::App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            match key {
                Icon::NewFM => {
                    appimage::raster_svg(include_str!("../../assets/icon.svg"), 48, true)
                        .and_then(thumbs::render)
                }
                Icon::Game(client, id) => crate::steam::art(&client, &home(), id),
                Icon::Desktop(name) => load(&name),
                Icon::Windows(art) => art.image(),
            }
            .ok_or_else(|| gpui::ImageCacheError::Asset("No installed icon".into()))
        }
    }
}
struct RecentlyUsed(lru::LruCache<Icon, ()>);
impl gpui::Global for RecentlyUsed {}
impl Default for RecentlyUsed {
    fn default() -> Self {
        Self(lru::LruCache::new(1024.try_into().unwrap()))
    }
}
impl Icon {
    #[cfg(feature = "live-update")]
    pub(crate) fn release_cache(cx: &mut gpui::App) {
        if cx.has_global::<RecentlyUsed>() {
            let cache = cx.remove_global::<RecentlyUsed>().0;
            for (key, _) in cache {
                cx.remove_asset::<Artwork>(&key);
            }
        }
    }
    pub fn windows(game: Option<(PathBuf, u32)>, program: Option<PathBuf>) -> Self {
        Self::Windows(Arc::new(WindowsArt { game, program }))
    }
    pub fn desktop(name: &str) -> Option<Self> {
        if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
            return None;
        }
        let path = Path::new(name);
        if path.is_absolute() {
            if path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
                || path.extension().and_then(|e| e.to_str()).is_none_or(|e| {
                    !["png", "svg", "webp", "ico", "jpg", "jpeg"]
                        .iter()
                        .any(|ext| e.eq_ignore_ascii_case(ext))
                })
            {
                return None;
            }
            if !["/usr", "/opt", "/var/lib/flatpak", "/var/lib/snapd"]
                .iter()
                .any(|d| path.starts_with(d))
                && !path.starts_with(home().join(".local/share"))
                && !roots().iter().any(|r| {
                    path.starts_with(r.join("icons")) || path.starts_with(r.join("pixmaps"))
                })
            {
                return None;
            }
        } else if name.contains('/') || name == "." || name == ".." {
            return None;
        }
        Some(Self::Desktop(name.into()))
    }
    pub fn image(&self) -> gpui::Img {
        let key = self.clone();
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

fn load(name: &str) -> Option<Arc<RenderImage>> {
    let policy = Metadata::snapshot();
    let read = |path: &Path| {
        let file = policy.data_file(path)?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > 2 << 20 {
            return None;
        }
        let mut buf = Vec::with_capacity(meta.len() as usize);
        file.take((2 << 20) + 1).read_to_end(&mut buf).ok()?;
        if buf.len() > 2 << 20 {
            return None;
        }
        let img = if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        {
            appimage::raster_svg(std::str::from_utf8(&buf).ok()?, 48, true)?
        } else {
            let img = appimage::decode(&buf)?;
            image::DynamicImage::ImageRgba8(img)
                .thumbnail(48, 48)
                .into_rgba8()
        };
        thumbs::render(img)
    };
    if Path::new(name).is_absolute() {
        return read(Path::new(name));
    }
    let name = name
        .strip_suffix(".svg")
        .or_else(|| name.strip_suffix(".png"))
        .unwrap_or(name);
    for base in roots() {
        let dir = base.join("icons/hicolor");
        if policy.directory(&dir) {
            for size in [48, 64, 32, 96, 128, 24, 256, 512, 16] {
                if let Some(im) = read(&dir.join(format!("{size}x{size}/apps/{name}.png"))) {
                    return Some(im);
                }
            }
            if let Some(im) = read(&dir.join(format!("scalable/apps/{name}.svg"))) {
                return Some(im);
            }
        }
        let pix = base.join("pixmaps");
        if policy.directory(&pix) {
            for ext in ["png", "svg"] {
                if let Some(im) = read(&pix.join(format!("{name}.{ext}"))) {
                    return Some(im);
                }
            }
        }
    }
    for themed in ["breeze/apps/48", "Adwaita/scalable/apps", "breeze/apps/32"] {
        if let Some(im) = read(
            &Path::new("/usr/share/icons")
                .join(themed)
                .join(format!("{name}.svg")),
        ) {
            return Some(im);
        }
    }
    None
}
