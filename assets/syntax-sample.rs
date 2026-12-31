// A small, bounded index for a directory of photographs.
use std::{collections::BTreeMap, path::Path, time::Duration};

const MAX_FILES: usize = 16_384;
const TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq)]
pub struct Photo<'a> {
    pub path: &'a Path,
    pub size: u64,
    pub rating: Option<u8>,
}

impl<'a> Photo<'a> {
    /// Group files by extension, ignoring case.
    pub fn extension(&self) -> String {
        self.path.extension()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_ascii_lowercase()
    }

    fn badge(&self) -> &'static str {
        match self.rating {
            Some(4..=5) => "★ favorite",
            Some(0)     => "× rejected",
            Some(_)     => "· reviewed",
            None        => "… pending",
        }
    }
}

type Albums<'a> = BTreeMap<String, Vec<Photo<'a>>>;

fn catalog<'a>(files: impl Iterator<Item = Photo<'a>>) -> Albums<'a> {
    let mut albums = BTreeMap::new();
    for item in files.take(MAX_FILES).filter(|p| p.size > 0) {
        let key = item.extension();
        let album = albums.entry(key).or_insert_with(Vec::new);
        album.push(item);
    }
    albums
}

fn report(albums: &Albums<'_>) {
    for (kind, photos) in albums {
        let bytes: u64 = photos.iter().map(|p| p.size).sum();
        let mib = bytes as f64 / 1_048_576.0;
        println!("{kind:>8}  {mib:6.2} MiB");

        for photo in photos {
            let name = photo.path.display();
            println!("  {}\t{name}", photo.badge());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_camera_extensions() {
        let raw = Photo {
            path: Path::new(r"DCIM/100MEDIA/IMG_0012.DNG"),
            size: 0x10_0000,
            rating: Some(5),
        };
        assert_eq!(raw.extension(), "dng");
        assert!(raw.badge().starts_with('★'));
    }
}
