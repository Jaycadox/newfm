// Read only metadata from the mounted AppDir. Never invoke AppRun or Exec.
use super::*;
use std::io::{Cursor, Read};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Metadata {
    pub name: Option<String>,
    pub icon: Option<Arc<RenderImage>>,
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
    let mut opt = resvg::usvg::Options::default();
    opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
    opt.image_href_resolver.resolve_data = Box::new(|_, _, _| None);
    let svg = std::str::from_utf8(bytes).ok()?;
    if svg.contains("<text") {
        // resvg does not discover fonts implicitly. Initialize once off-thread,
        // only for artwork that actually contains text.
        static FONTS: std::sync::OnceLock<Arc<resvg::usvg::fontdb::Database>> =
            std::sync::OnceLock::new();
        opt.fontdb = FONTS
            .get_or_init(|| {
                let mut db = resvg::usvg::fontdb::Database::new();
                db.load_system_fonts();
                if let Ok(exe) = std::env::current_exe()
                    && std::env::var_os("APPDIR").is_some()
                    && let Some(usr) = exe.parent().and_then(Path::parent)
                {
                    db.load_fonts_dir(usr.join("share/fonts"));
                }
                for family in ["Inter", "Noto Sans", "DejaVu Sans", "Liberation Sans"] {
                    if db
                        .faces()
                        .any(|face| face.families.iter().any(|(name, _)| name == family))
                    {
                        db.set_sans_serif_family(family);
                        break;
                    }
                }
                Arc::new(db)
            })
            .clone();
        opt.font_family = opt
            .fontdb
            .family_name(&resvg::usvg::fontdb::Family::SansSerif)
            .into();
    }
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let size = tree.size();
    let scale = 192. / size.width().max(size.height());
    let mut pix = resvg::tiny_skia::Pixmap::new(192, 192)?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
        (192. - size.width() * scale) / 2.,
        (192. - size.height() * scale) / 2.,
    );
    resvg::render(&tree, transform, &mut pix.as_mut());
    Some(image::RgbaImage::from_fn(192, 192, |x, y| {
        let c = pix.pixels()[(y * 192 + x) as usize].demultiply();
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
        files.sort_by_key(|p| p.file_stem().and_then(|s| s.to_str()) != app_id);
        for file in files {
            let Some((name, icon)) = read(&root, &file, 128 << 10).and_then(|b| desktop(&b)) else {
                continue;
            };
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
