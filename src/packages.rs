// Package thumbnails run on the bounded slow queue. Read individual archive
// members to stdout only: no installation, execution, mount or extraction tree.
use crate::storage::appimage::{decode, desktop, icons};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

fn prefix(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut data = vec![];
    fs::File::open(path)
        .ok()?
        .take(limit)
        .read_to_end(&mut data)
        .ok()?;
    Some(data)
}

fn squash_offset(path: &Path) -> Option<usize> {
    let bytes = prefix(path, 4 << 20)?;
    // The runtime itself often contains the magic literal. Check the
    // SquashFS version and block size before accepting the superblock.
    bytes.windows(32).position(|w| {
        &w[..4] == b"hsqs"
            && w[28..32] == [4, 0, 0, 0]
            && (12..=20).contains(&w[22])
            && u32::from_le_bytes(w[12..16].try_into().unwrap()) == 1u32 << w[22]
    })
}

struct Archive<'a> {
    path: &'a Path,
    offset: Option<usize>,
    native: Option<backhand::FilesystemReader<'static>>,
    files: Vec<String>,
}
impl<'a> Archive<'a> {
    fn open(path: &'a Path) -> Option<Self> {
        if let Some(offset) = squash_offset(path)
            && let Some(list) = crate::helper::output(
                Command::new("unsquashfs")
                    .args(["-o", &offset.to_string(), "-ls"])
                    .arg(path),
                4,
                8 << 20,
            )
        {
            let files = String::from_utf8_lossy(&list)
                .lines()
                .filter_map(|s| s.strip_prefix("squashfs-root/").map(str::to_owned))
                .collect();
            return Some(Self {
                path,
                native: None,
                offset: Some(offset),
                files,
            });
        }
        for exe in ["7zz", "7z"] {
            if let Some(list) = crate::helper::output(
                Command::new(exe).args(["l", "-ba", "-slt", "--"]).arg(path),
                4,
                16 << 20,
            ) {
                let files = String::from_utf8_lossy(&list)
                    .lines()
                    .filter_map(|s| s.strip_prefix("Path = ").map(str::to_owned))
                    .collect();
                return Some(Self {
                    path,
                    native: None,
                    offset: None,
                    files,
                });
            }
        }
        None
    }
    fn member(&self, name: &str, limit: usize) -> Option<Vec<u8>> {
        if name.starts_with(['@', '-', '/'])
            || name.contains(['*', '?', '['])
            || !self.files.iter().any(|s| s == name)
        {
            return None;
        }
        if let Some(reader) = &self.native {
            let mut target = Path::new("/").join(name);
            for _ in 0..8 {
                let node = reader.files().find(|n| n.fullpath == target)?;
                match &node.inner {
                    backhand::InnerNode::File(file) if file.file_len() <= limit => {
                        let mut buf = Vec::new();
                        reader
                            .file(file)
                            .reader()
                            .take(limit as u64 + 1)
                            .read_to_end(&mut buf)
                            .ok()?;
                        return (buf.len() <= limit).then_some(buf);
                    }
                    backhand::InnerNode::Symlink(link) => {
                        target = target.parent()?.join(&link.link);
                    }
                    _ => return None,
                }
            }
            return None;
        }
        if let Some(offset) = self.offset {
            return crate::helper::output(
                Command::new("unsquashfs")
                    .args(["-o", &offset.to_string(), "-processors", "1", "-cat"])
                    .arg(self.path)
                    .arg(name),
                3,
                limit,
            );
        }
        ["7zz", "7z"].into_iter().find_map(|exe| {
            crate::helper::output(
                Command::new(exe)
                    .args(["x", "-so", "-spd", "--"])
                    .arg(self.path)
                    .arg(name),
                3,
                limit,
            )
        })
    }
    fn icon(&self, snap: bool) -> Option<image::RgbaImage> {
        let mut candidates = vec![PathBuf::from(".DirIcon")];
        if let Some(entry) = self.files.iter().find(|p| {
            p.ends_with(".desktop")
                && (if snap {
                    p.starts_with("meta/gui/")
                } else {
                    !p.contains('/')
                })
        }) && let Some((_, Some(icon))) = self.member(entry, 128 << 10).and_then(|b| desktop(&b))
        {
            candidates.extend(icons(&icon));
        }
        candidates.extend(["meta/gui/icon.png".into(), "meta/gui/icon.svg".into()]);
        candidates.extend(
            self.files
                .iter()
                .filter(|p| !p.contains('/') && (p.ends_with(".svg") || p.ends_with(".png")))
                .take(2)
                .map(PathBuf::from),
        );
        let mut tries = 0;
        for name in candidates {
            let Some(data) = self.member(name.to_str()?, 4 << 20) else {
                continue;
            };
            if let Some(icon) = decode(&data) {
                return Some(icon);
            }
            // 7-Zip returns the target of .DirIcon symlinks as text.
            if data.len() < 1024
                && let Ok(target) = std::str::from_utf8(&data)
                && let Some(icon) = self
                    .member(target.trim_start_matches("./"), 4 << 20)
                    .and_then(|b| decode(&b))
            {
                return Some(icon);
            }
            tries += 1;
            if tries == 4 {
                break;
            }
        }
        None
    }
}

fn exported_icon(id: &str) -> Option<image::RgbaImage> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
    {
        return None;
    }
    for root in [
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| crate::files::home().join(".local/share"))
            .join("flatpak/exports"),
        PathBuf::from("/var/lib/flatpak/exports"),
    ] {
        for path in icons(id) {
            if let Ok(path) = path.strip_prefix("usr")
                && let Some(bytes) = prefix(&root.join(path), 4 << 20)
                && let Some(icon) = decode(&bytes)
            {
                return Some(icon);
            }
        }
    }
    None
}

fn flatpak(path: &Path, reference: bool) -> Option<image::RgbaImage> {
    let bytes = prefix(path, if reference { 256 << 10 } else { 4 << 20 })?;
    if reference {
        let key = gio::glib::KeyFile::new();
        key.load_from_data(
            std::str::from_utf8(&bytes).ok()?,
            gio::glib::KeyFileFlags::NONE,
        )
        .ok()?;
        return exported_icon(&key.string("Flatpak Ref", "Name").ok()?);
    }
    // The inline GVariant metadata precedes the OSTree delta payload.
    // The byte-array value is 8-byte aligned. PNG stops at its own IEND.
    if !bytes.starts_with(b"flatpak\0") {
        return None;
    }
    for key in [b"icon-128\0".as_slice(), b"icon-64\0"] {
        if let Some(index) = bytes
            .chunks(8)
            .enumerate()
            .find_map(|(i, _)| bytes[i * 8..].starts_with(key).then_some(i * 8))
            && let Some(png) = bytes.get(index + key.len().next_multiple_of(8)..)
            && png.starts_with(b"\x89PNG\r\n\x1a\n")
            && let Some(icon) = decode(png)
        {
            return Some(icon);
        }
    }
    let entry = bytes.split(|&b| b == 0).find(|b| b.starts_with(b"app/"))?;
    exported_icon(std::str::from_utf8(entry).ok()?.split('/').nth(1)?)
}

pub fn icon(path: &Path, ext: &str) -> Option<image::RgbaImage> {
    match ext {
        "appimage" | "snap" => {
            native_icon(path).or_else(|| Archive::open(path)?.icon(ext == "snap"))
        }
        "flatpak" | "flatpakref" => flatpak(path, ext == "flatpakref"),
        _ => None,
    }
}

// Limit the memory and lifetime of the filesystem index even on corrupt
// packages. Symlinks resolve against archive nodes only, never host paths.
fn native_icon(path: &Path) -> Option<image::RgbaImage> {
    let mut cmd = Command::new(std::env::current_exe().ok()?);
    crate::helper::limits(&mut cmd, 384 << 20, Some(4), Some(0));
    let bytes = crate::helper::output(cmd.arg("--newfm-package").arg(path), 5, 192 * 192 * 4 + 8)?;
    let w = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
    let h = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?);
    if w.min(h) == 0 || w.max(h) > 192 {
        return None;
    }
    image::RgbaImage::from_raw(w, h, bytes[8..].to_vec())
}
pub fn worker(path: &Path) -> Option<()> {
    use std::io::{BufReader, Write};
    let offset = squash_offset(path)?;
    let reader = backhand::FilesystemReader::from_reader_with_offset(
        BufReader::new(fs::File::open(path).ok()?),
        offset as u64,
    )
    .ok()?;
    let files = reader
        .files()
        .filter_map(|n| {
            n.fullpath
                .strip_prefix("/")
                .ok()?
                .to_str()
                .map(str::to_owned)
        })
        .collect();
    let archive = Archive {
        path,
        offset: Some(offset),
        native: Some(reader),
        files,
    };
    let im = archive.icon(path.extension()?.eq_ignore_ascii_case("snap"))?;
    let mut out = std::io::stdout().lock();
    out.write_all(&im.width().to_le_bytes()).ok()?;
    out.write_all(&im.height().to_le_bytes()).ok()?;
    out.write_all(&im).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_offset_skips_runtime_literals() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let mut buf = vec![0; 160];
        buf[0..4].copy_from_slice(b"hsqs");
        buf[96..100].copy_from_slice(b"hsqs");
        buf[108..112].copy_from_slice(&131072u32.to_le_bytes());
        buf[118] = 17;
        buf[124] = 4;
        fs::write(tmp.path(), buf).unwrap();
        assert_eq!(squash_offset(tmp.path()), Some(96));
    }
    #[test]
    fn flatpak_inline_png_and_truncated_metadata() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let mut bytes = b"flatpak\0icon-128\0".to_vec();
        bytes.resize(24, 0);
        fs::write(tmp.path(), &bytes).unwrap();
        assert!(icon(tmp.path(), "flatpak").is_none());
        let mut png = std::io::Cursor::new(vec![]);
        image::RgbaImage::from_pixel(32, 32, image::Rgba([22, 42, 99, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        bytes.extend(png.into_inner());
        bytes.extend(b"\0ay");
        fs::write(tmp.path(), bytes).unwrap();
        assert_eq!(
            icon(tmp.path(), "flatpak").unwrap().get_pixel(0, 0).0,
            [22, 42, 99, 255]
        );
    }
}
