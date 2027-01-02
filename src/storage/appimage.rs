// Read only metadata from the mounted AppDir. Never invoke AppRun or Exec.
use super::*;
use std::io::{Cursor, Read};
mod rows;
pub(super) use rows::Rows;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Identity {
    NewFM,
    Desktop(blake3::Hash),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Metadata {
    pub name: Option<String>,
    pub icon: Option<Arc<RenderImage>>,
    identity: Option<Identity>,
}
impl Metadata {
    fn newfm() -> Self {
        // A 48 px rendering of the shipped .DirIcon, including the letter.
        // Do not enumerate system fonts or open another FUSE mount on launch.
        static ICON: std::sync::OnceLock<Option<Arc<RenderImage>>> = std::sync::OnceLock::new();
        Self {
            name: Some("NewFM".into()),
            icon: ICON
                .get_or_init(|| {
                    thumbs::render(
                        image::load_from_memory(include_bytes!("../../assets/newfm-48.png"))
                            .ok()?
                            .into_rgba8(),
                    )
                })
                .clone(),
            identity: Some(Identity::NewFM),
        }
    }
}

/// A confirmed row, kept for the first frame of the next launch.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Saved {
    name: String,
    newfm: bool,
    desktop: Option<[u8; 32]>,
    icon: String,
}
impl Saved {
    fn new(meta: &Metadata) -> Self {
        use base64::Engine;
        let newfm = meta.identity == Some(Identity::NewFM);
        let icon = meta
            .icon
            .as_ref()
            .filter(|_| !newfm)
            .and_then(|icon| {
                let size = icon.size(0);
                let mut pixels = icon.as_bytes(0)?.to_vec();
                // RenderImage holds BGRA.
                pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .for_each(|p| p.swap(0, 2));
                let image =
                    image::RgbaImage::from_raw(size.width.0 as u32, size.height.0 as u32, pixels)?;
                let mut out = Cursor::new(Vec::new());
                image::imageops::thumbnail(&image, 64, 64)
                    .write_to(&mut out, image::ImageFormat::Png)
                    .ok()?;
                Some(base64::engine::general_purpose::STANDARD.encode(out.into_inner()))
            })
            .unwrap_or_default();
        Self {
            name: meta.name.clone().unwrap_or_default(),
            newfm,
            desktop: match meta.identity {
                Some(Identity::Desktop(hash)) => Some(hash.into()),
                _ => None,
            },
            icon,
        }
    }
    fn load(self) -> Metadata {
        use base64::Engine;
        if self.newfm {
            return Metadata::newfm();
        }
        Metadata {
            name: Some(self.name),
            icon: base64::engine::general_purpose::STANDARD
                .decode(self.icon)
                .ok()
                .and_then(|bytes| thumbs::render(decode(&bytes)?)),
            identity: self.desktop.map(|hash| Identity::Desktop(hash.into())),
        }
    }
}

pub(super) fn fallback(path: &Path, fs: &str, source: &str) -> Option<String> {
    let mount = path.file_name()?.to_str()?.strip_prefix(".mount_")?;
    if !matches!(fs, "fuse" | "fuseblk" | "squashfs") && !fs.starts_with("fuse.") {
        return None;
    }
    let short = mount
        .get(..mount.len().saturating_sub(6))
        .filter(|name| {
            !name.is_empty()
                && mount[name.len()..]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric())
        })
        .unwrap_or(mount);
    let source = Path::new(source)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let name = if source.to_ascii_lowercase().ends_with(".appimage") {
        &source[..source.len() - 9]
    } else {
        short
    };
    let name = name.trim_matches(['-', '_', ' ']);
    Some(if name.is_empty() {
        "AppImage".into()
    } else {
        name.replace('_', " ")
    })
}

// Resolve even symlinked .DirIcon files within the mount. Avoid blocking on
// special files and bound input before passing it to either decoder.
fn read(root: &fs::File, path: &Path, limit: u64) -> Option<Vec<u8>> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    let fd = openat2(
        root,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV,
    )
    .ok()?;
    let file = fs::File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

pub(crate) fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    if let Ok(format) = image::guess_format(bytes) {
        let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(2048);
        limits.max_image_height = Some(2048);
        limits.max_alloc = Some(32 << 20);
        reader.limits(limits);
        return Some(reader.decode().ok()?.thumbnail(192, 192).into_rgba8());
    }
    raster_svg(std::str::from_utf8(bytes).ok()?, 192, true)
}

pub(crate) fn raster_svg(svg: &str, edge: u32, square: bool) -> Option<image::RgbaImage> {
    let mut opt = resvg::usvg::Options::default();
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    opt.image_href_resolver.resolve_data = Box::new(move |_, bytes, _| {
        use resvg::usvg::ImageKind;
        if square || bytes.len() > 4 << 20 {
            return None;
        }
        let reader = image::ImageReader::new(Cursor::new(&**bytes))
            .with_guessed_format()
            .ok()?;
        let format = reader.format()?;
        let (w, h) = reader.into_dimensions().ok()?;
        if u64::from(w) * u64::from(h) > 4_000_000 {
            return None;
        }
        match format {
            image::ImageFormat::Png => Some(ImageKind::PNG(bytes)),
            image::ImageFormat::Jpeg => Some(ImageKind::JPEG(bytes)),
            _ => None,
        }
    });
    if svg.contains("<text") {
        opt.fontdb = crate::typefaces::database();
        opt.font_family = opt
            .fontdb
            .family_name(&resvg::usvg::fontdb::Family::SansSerif)
            .into();
    }
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let size = tree.size();
    let scale = edge as f32 / size.width().max(size.height());
    let dim = |n: f32| {
        if square {
            edge
        } else {
            (n * scale).round().clamp(1., edge as f32) as u32
        }
    };
    let (w, h) = (dim(size.width()), dim(size.height()));
    let mut pix = resvg::tiny_skia::Pixmap::new(w, h)?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
        (w as f32 - size.width() * scale) / 2.,
        (h as f32 - size.height() * scale) / 2.,
    );
    resvg::render(&tree, transform, &mut pix.as_mut());
    Some(image::RgbaImage::from_fn(w, h, |x, y| {
        let c = pix.pixels()[(y * w + x) as usize].demultiply();
        image::Rgba([c.red(), c.green(), c.blue(), c.alpha()])
    }))
}

pub(crate) fn desktop(bytes: &[u8]) -> Option<(Option<String>, Option<String>)> {
    let key = gio::glib::KeyFile::new();
    key.load_from_data(
        std::str::from_utf8(bytes).ok()?,
        gio::glib::KeyFileFlags::NONE,
    )
    .ok()?;
    let field = |name| {
        key.locale_string("Desktop Entry", name, None)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains(char::is_control))
    };
    Some((field("Name"), field("Icon")))
}

pub(crate) fn icons(icon: &str) -> Vec<PathBuf> {
    let icon = icon
        .strip_prefix("${SNAP}/")
        .or_else(|| icon.strip_prefix("$SNAP/"))
        .unwrap_or(icon)
        .trim_start_matches('/');
    let mut candidates = vec![icon.into()];
    if !icon.contains('/') {
        for ext in ["png", "svg", "webp"] {
            candidates.push(format!("{icon}.{ext}").into());
        }
        for (size, ext) in [
            ("128x128", "png"),
            ("256x256", "png"),
            ("scalable", "svg"),
            ("64x64", "png"),
            ("512x512", "png"),
            ("48x48", "png"),
        ] {
            candidates.push(format!("usr/share/icons/hicolor/{size}/apps/{icon}.{ext}").into());
        }
        candidates.push(format!("usr/share/pixmaps/{icon}.png").into());
    }
    candidates
}

pub(super) fn inspect(path: &Path, desktop_dir: &str, app_id: Option<&str>) -> Metadata {
    let Ok(root) = fs::File::open(path) else {
        return Metadata::default();
    };
    let mut meta = Metadata::default();
    let mut candidates = vec![PathBuf::from(".DirIcon")];
    if let Ok(entries) = fs::read_dir(path.join(desktop_dir)) {
        let mut files: Vec<_> = entries
            .flatten()
            .take(128)
            .map(|e| Path::new(desktop_dir).join(e.file_name()))
            .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
            .collect();
        // readdir order can differ across mounts of the same bundle.
        files.sort_by(|a, b| {
            let missing = |p: &Path| p.file_stem().and_then(|s| s.to_str()) != app_id;
            missing(a).cmp(&missing(b)).then_with(|| a.cmp(b))
        });
        for file in files {
            let Some(bytes) = read(&root, &file, 128 << 10) else {
                continue;
            };
            let Some((name, icon)) = desktop(&bytes) else {
                continue;
            };
            if desktop_dir.is_empty() && name.is_some() {
                if file == Path::new("newfm.desktop")
                    && name.as_deref() == Some("NewFM")
                    && icon.as_deref() == Some("newfm")
                {
                    return Metadata::newfm();
                }
                let mut key = blake3::Hasher::new();
                key.update(file.as_os_str().as_encoded_bytes())
                    .update(&[0])
                    .update(&bytes);
                meta.identity = Some(Identity::Desktop(key.finalize()));
            }
            meta.name = name;
            if let Some(icon) = icon {
                candidates.extend(icons(&icon));
            }
            if meta.name.is_some() {
                break;
            }
        }
    }
    if let Some(id) = app_id {
        candidates.extend(icons(id));
    }
    candidates.extend(["meta/gui/icon.png".into(), "meta/gui/icon.svg".into()]);
    meta.icon = candidates.iter().find_map(|p| {
        let path = if app_id.is_some() {
            p.strip_prefix("usr").unwrap_or(p)
        } else {
            p
        };
        thumbs::render(decode(&read(&root, path, 4 << 20)?)?)
    });
    meta
}

#[cfg(test)]
mod tests {
    use super::{fs, inspect};
    use std::os::unix::fs::symlink;

    #[test]
    fn branded_svg_has_white_lettering() {
        let img = super::decode(include_bytes!("../../assets/icon.svg")).unwrap();
        let white = img
            .pixels()
            .filter(|p| p[0] > 245 && p[1] > 245 && p[2] > 245 && p[3] > 245)
            .count();
        assert!(white > 100, "text layer missing");
    }
    #[test]
    fn desktop_name_and_contained_icon() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("app.desktop"),
            "[Desktop Entry]\nName=Example Studio\nIcon=example\nExec=unused\n",
        )
        .unwrap();
        let icons = root.join("usr/share/icons/hicolor/scalable/apps");
        fs::create_dir_all(&icons).unwrap();
        fs::write(icons.join("example.svg"),r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="red"/></svg>"#).unwrap();
        let meta = inspect(root, "", None);
        assert_eq!(meta.name.as_deref(), Some("Example Studio"));
        assert!(meta.icon.is_some());
        fs::remove_file(icons.join("example.svg")).unwrap();
        image::RgbaImage::new(16, 16)
            .save(root.join("brand.png"))
            .unwrap();
        symlink("brand.png", root.join(".DirIcon")).unwrap();
        assert!(inspect(root, "", None).icon.is_some());
        fs::remove_file(root.join(".DirIcon")).unwrap();
        symlink(root.join("brand.png"), root.join(".DirIcon")).unwrap();
        assert!(inspect(root, "", None).icon.is_none());
    }

    #[test]
    fn only_app_mounts_are_grouped() {
        let info = "1 0 0:9 / /tmp/.mount_NewFMaBc123 ro - fuse.NewFM NewFM ro\n2 0 0:10 / /tmp/.mount_ExampleH78deF ro - squashfs /opt/Example_Studio.AppImage ro\n3 0 0:11 / /tmp/.mount_OtherABCDEF rw - ext4 /dev/sda rw\n4 0 0:12 / /tmp/user rw - fuse.sshfs host rw";
        let volumes = super::super::volumes(info, &serde_json::Value::Null);
        assert_eq!(volumes.len(), 4);
        let apps: Vec<_> = volumes.iter().filter(|v| v.application.is_some()).collect();
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "NewFM");
        assert_eq!(apps[1].name, "Example Studio");
        assert!(
            apps.iter()
                .all(|v| !v.detachable() && v.fraction().is_none() && !v.mountable())
        );
    }
}
