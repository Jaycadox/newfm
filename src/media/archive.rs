//! Read archive previews without unpacking paths. Never write a member to disk.
use super::{Command, Path, Read, fs, output};
use std::io::{BufReader, Seek, SeekFrom};
use zip::ZipArchive;

const MAX_NAMES: usize = 2 << 20;
const MAX_MEMBER: u64 = 24 << 20;
type Zip = ZipArchive<BufReader<fs::File>>;

fn open_zip(path: &Path) -> Option<Zip> {
    let mut file = fs::File::open(path).ok()?;
    // Bound the central directory before zip allocates its entry table. Leave
    // ZIP64 and unusually large directories to the out-of-process fallback.
    let size = file.metadata().ok()?.len();
    let n = size.min(65535 + 22) as usize;
    let mut tail = vec![0; n];
    file.seek(SeekFrom::End(-(n as i64))).ok()?;
    file.read_exact(&mut tail).ok()?;
    let offset = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let end = tail.get(offset..offset + 22)?;
    let entries = u16::from_le_bytes(end[10..12].try_into().ok()?);
    let bytes = u32::from_le_bytes(end[12..16].try_into().ok()?);
    if entries > 32768
        || bytes > 8 << 20
        || offset
            .checked_sub(20)
            .is_some_and(|i| tail[i..].starts_with(b"PK\x06\x07"))
    {
        return None;
    }
    let archive = ZipArchive::new(BufReader::new(file)).ok()?;
    (archive.len() <= 32768).then_some(archive)
}

fn zip_image(zip: &mut Zip, name: &str, edge: u32) -> Option<image::RgbaImage> {
    let member = zip.by_name(name).ok()?;
    if !member.is_file()
        || member.size() > MAX_MEMBER
        || member.compressed_size() > MAX_MEMBER + 65536
    {
        return None;
    }
    let mut buf = vec![];
    member.take(MAX_MEMBER + 1).read_to_end(&mut buf).ok()?;
    decode(buf, edge)
}

fn decode(buf: Vec<u8>, edge: u32) -> Option<image::RgbaImage> {
    if buf.len() as u64 > MAX_MEMBER {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(buf))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(160 << 20);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    reader.limits(limits);
    let im = reader.decode().ok()?;
    Some(
        if im.width().max(im.height()) > edge {
            im.thumbnail(edge, edge)
        } else {
            im
        }
        .into_rgba8(),
    )
}

pub(crate) fn embedded(path: &Path, ext: &str, edge: u32) -> Option<image::RgbaImage> {
    let mut zip = open_zip(path)?;
    let members: &[&str] = match ext {
        "ora" | "kra" => &["Thumbnails/thumbnail.png", "preview.png", "mergedimage.png"],
        "fcstd" => &["thumbnails/Thumbnail.png", "Thumbnails/thumbnail.png"],
        _ => &[
            "Thumbnails/thumbnail.png",
            "docProps/thumbnail.jpeg",
            "docProps/thumbnail.png",
            "docProps/thumbnail.jpg",
        ],
    };
    if edge > 320
        && matches!(ext, "ora" | "kra")
        && let Some(im) = zip_image(&mut zip, "mergedimage.png", edge)
    {
        return Some(im);
    }
    members
        .iter()
        .find_map(|name| zip_image(&mut zip, name, edge))
}

fn names(list: impl Iterator<Item = impl AsRef<str>>) -> Option<String> {
    let mut out = String::new();
    for (i, name) in list.enumerate() {
        let name = name.as_ref();
        if i >= 32768 || out.len() + name.len() + 1 > MAX_NAMES {
            return None;
        }
        out.push_str(name);
        out.push('\n');
    }
    Some(out)
}

fn tar(path: &Path, gzip: bool, member: Option<&str>) -> Option<Vec<u8>> {
    let file = BufReader::new(fs::File::open(path).ok()?);
    let input: Box<dyn Read> = if gzip {
        Box::new(flate2::bufread::GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut archive = tar::Archive::new(input.take(128 << 20));
    let mut data = Vec::new();
    for (i, item) in archive.entries().ok()?.enumerate() {
        if i >= 32768 {
            return None;
        }
        let item = item.ok()?;
        if let Some(member) = member {
            if item.path_bytes().as_ref() == member.as_bytes()
                && item.header().entry_type().is_file()
            {
                if item.size() > MAX_MEMBER {
                    return None;
                }
                item.take(MAX_MEMBER + 1).read_to_end(&mut data).ok()?;
                return Some(data);
            }
        } else {
            let name = item.path_bytes();
            if data.len() + name.len() + 1 > MAX_NAMES {
                return None;
            }
            data.extend_from_slice(&name);
            data.push(b'\n');
        }
    }
    (member.is_none() && archive.into_inner().limit() > 0).then_some(data)
}

pub(crate) fn listing(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "zip" | "jar" | "apk" | "war" | "whl" | "aab" | "ipa" | "vsix" | "cbz" | "epub" => {
            if let Some(z) = open_zip(path) {
                return names(z.file_names());
            }
        }
        "tar" | "tgz" | "gz" | "cbt" => {
            if let Some(data) = tar(path, matches!(ext.as_str(), "tgz" | "gz"), None) {
                return Some(String::from_utf8_lossy(&data).into_owned());
            }
        }
        _ => {}
    }
    let data = output(
        Command::new("timeout")
            .args(["4s", "bsdtar", "-tf"])
            .arg(path),
        MAX_NAMES,
    )?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

fn pages<'a>(names: impl Iterator<Item = &'a str>, ext: &str) -> Vec<&'a str> {
    let mut names = names
        .filter(|s| {
            !s.starts_with("__MACOSX/")
                && s.rsplit_once('.').is_some_and(|(_, ext)| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "png" | "jpg" | "jpeg" | "webp"
                    )
                })
        })
        .collect::<Vec<_>>();
    names.sort_unstable();
    if ext == "epub" && !names.is_empty() {
        let i = names
            .iter()
            .position(|p| p.to_lowercase().contains("cover"))
            .unwrap_or(0);
        names.swap(0, i);
        names.truncate(1);
    }
    names
}
pub(crate) fn page_count(path: &Path, ext: &str) -> Option<u32> {
    let n = pages(listing(path)?.lines(), ext).len();
    (n > 0).then_some(n as u32)
}

pub(crate) fn cover(path: &Path, ext: &str, page: u32, edge: u32) -> Option<image::RgbaImage> {
    let index = page.checked_sub(1)? as usize;
    let name = if matches!(ext, "cbz" | "epub")
        && let Some(mut z) = open_zip(path)
    {
        let name = pages(z.file_names(), ext).get(index)?.to_string();
        if let Some(im) = zip_image(&mut z, &name, edge) {
            return Some(im);
        }
        name
    } else {
        pages(listing(path)?.lines(), ext).get(index)?.to_string()
    };
    if ext == "cbt"
        && let Some(data) = tar(path, false, Some(&name))
    {
        return decode(data, edge);
    }
    if name.contains(['*', '?', '[', '\\', '\n', '\r']) {
        return None;
    }
    let data = output(
        Command::new("timeout")
            .args(["5s", "bsdtar", "-xOf"])
            .arg(path)
            .arg("--")
            .arg(name),
        MAX_MEMBER as usize,
    )?;
    decode(data, edge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    #[test]
    fn zip_preview_is_exact_and_never_extracts() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("art.cbz");
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(16, 8, image::Rgba([11, 32, 65, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut z = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for name in ["images/[a].png", "docProps/thumbnail.png", "../escape"] {
            z.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            z.write_all(png.get_ref()).unwrap();
        }
        z.finish().unwrap();
        assert_eq!(page_count(&path, "cbz"), Some(2));
        assert_eq!(cover(&path, "cbz", 2, 320).unwrap().dimensions(), (16, 8));
        assert_eq!(embedded(&path, "docx", 320).unwrap()[(0, 0)][2], 65);
        assert!(!root.path().join("escape").exists());
    }

    #[test]
    fn tar_and_gzip_list_without_extraction() {
        let root = tempfile::tempdir().unwrap();
        let mut file = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        file.append_data(&mut header, "item.txt", &b"abc"[..])
            .unwrap();
        let data = file.into_inner().unwrap();
        let path = root.path().join("test.tar");
        fs::write(&path, &data).unwrap();
        assert_eq!(listing(&path).unwrap(), "item.txt\n");
        let gz = path.with_extension("tgz");
        let mut encoder =
            flate2::write::GzEncoder::new(fs::File::create(&gz).unwrap(), Default::default());
        encoder.write_all(&data).unwrap();
        encoder.finish().unwrap();
        assert_eq!(listing(&gz).unwrap(), "item.txt\n");
    }
}
