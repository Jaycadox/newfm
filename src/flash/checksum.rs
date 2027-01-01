//! Only consider adjacent checksum files for the exact download. A local
//! checksum detects corruption. It does not establish who signed a release.
use super::*;

const MAX_BYTES: u64 = 512 * 1024;

fn hexadecimal(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// GNU coreutils, BSD/Fedora and single-file bare sums. Never use a bare sum
/// from a directory-wide list or a sum for an identically prefixed name.
pub(super) fn parse(text: &str, name: &str, bare: bool) -> Option<String> {
    let text = text.trim();
    if bare && hexadecimal(text) {
        return Some(text.to_ascii_lowercase());
    }
    let mut found = None;
    for line in text.lines() {
        let (hash, file) = if let Some(s) = line.trim().strip_prefix("SHA256 (") {
            let Some((file, hash)) = s.rsplit_once(") = ") else {
                continue;
            };
            (hash, file)
        } else if let Some((hash, tail)) = line.split_once(char::is_whitespace) {
            (
                hash,
                tail.trim_start()
                    .strip_prefix('*')
                    .unwrap_or_else(|| tail.trim_start()),
            )
        } else {
            continue;
        };
        if file.strip_prefix("./").unwrap_or(file) != name || !hexadecimal(hash) {
            continue;
        }
        let h = hash.to_ascii_lowercase();
        if found.as_ref().is_some_and(|v| *v != h) {
            return None;
        }
        found = Some(h);
    }
    found
}

impl Image {
    pub fn local_sum(&self) -> Option<(String, String)> {
        if !crate::prefetch::local_volume(&self.path) {
            return None;
        }
        sidecar(&self.path)
    }
    pub fn check_download(&mut self, progress: &Progress) -> Result<()> {
        let mut f = self.reopen()?;
        self.verify(&mut f, progress)?;
        self.verified = self.expected;
        Ok(())
    }
    pub fn clear_checksum(&mut self) {
        self.expected = None;
        self.verified = None;
    }
}

fn sidecar(image: &Path) -> Option<(String, String)> {
    let name = image.file_name()?.to_str()?;
    let dir = image.parent()?;
    let mut found: Option<(String, String)> = None;
    let policy = crate::prefetch::Metadata::snapshot();
    for (file, bare) in [
        (format!("{name}.sha256"), true),
        (format!("{name}.sha256sum"), true),
        (format!("{name}.sha256.txt"), true),
        ("SHA256SUMS".into(), false),
        ("SHA256SUMS.txt".into(), false),
        ("sha256sums.txt".into(), false),
        ("CHECKSUM".into(), false),
    ] {
        let path = dir.join(&file);
        // A bind mount over a sidecar can be on a different filesystem.
        let Some(reader) = policy.file(&path) else {
            continue;
        };
        if !reader
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES)
        {
            continue;
        }
        let mut text = String::new();
        if !reader
            .take(MAX_BYTES + 1)
            .read_to_string(&mut text)
            .is_ok_and(|n| n as u64 <= MAX_BYTES)
        {
            continue;
        }
        if let Some(hash) = parse(&text, name, bare) {
            if found.as_ref().is_some_and(|(_, h)| *h != hash) {
                return None;
            }
            found.get_or_insert((file, hash));
        }
    }
    found
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checksum_must_identify_one_input_unambiguously() {
        let (a, b) = ("f0".repeat(32), "AB".repeat(32));
        let name = "Linux Live.iso";
        assert_eq!(
            parse(&format!("{a}  {name}.part\n{b} *./{name}\n"), name, false),
            Some(b.to_lowercase())
        );
        assert_eq!(
            parse(&format!("SHA256 ({name}) = {a}"), name, false),
            Some(a.clone())
        );
        assert_eq!(
            parse(&format!("{a} *{name}\n{b}  {name}"), name, false),
            None
        );
        assert_eq!(parse(&a, name, false), None);
        assert_eq!(parse(&a, name, true), Some(a));
        assert_eq!(parse(&format!("{b}  wrong.iso"), name, true), None);
    }
    #[test]
    fn prechecked_download_never_authorizes_a_changed_file_or_a_different_digest() -> Result<()> {
        use sha2::Digest;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sample.img");
        let data = [6; 4096];
        fs::write(&path, data)?;
        let mut im = Image::inspect(path.clone())?;
        im.expect_sha256(
            &sha2::Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        )?;
        let progress = Progress::default();
        im.check_download(&progress)?;
        let mut second = im.clone();
        second.expect_sha256(&"0".repeat(64))?;
        assert!(second.check_download(&progress).is_err());
        fs::write(&path, [7; 8192])?;
        let dest = path.with_file_name("copy.img");
        assert!(
            Request {
                source: im,
                target: Target::Image(dest.clone()),
                options: Options::default()
            }
            .run(&progress)
            .is_err()
        );
        assert!(!dest.exists());
        Ok(())
    }
}
