//! Get release metadata only when the user opens the Proton catalog.
//! Download a single reviewed asset, recheck its upstream SHA-256, unpack
//! into a private sibling, and publish the entire verified tree in one rename.
use super::*;
use crate::{
    files::{bytes, label, move_new},
    prefetch::Metadata,
    steam, storage,
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, symlink},
    path::Component,
    time::{Duration, Instant},
};
const MIB: u64 = 1 << 20;
const MAX_ASSET: u64 = 1536 * MIB;
const MARKER: &str = ".newfm-proton.json";
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Family {
    #[default]
    Ge,
    Cachy,
    Em,
}
impl Family {
    pub const ALL: [Self; 3] = [Self::Ge, Self::Cachy, Self::Em];
    pub fn name(self) -> &'static str {
        match self {
            Self::Ge => "GE-Proton",
            Self::Cachy => "CachyOS",
            Self::Em => "Proton EM",
        }
    }
    pub fn publisher(self) -> &'static str {
        self.repo().split_once('/').unwrap().0
    }
    fn repo(self) -> &'static str {
        match self {
            Self::Ge => "GloriousEggroll/proton-ge-custom",
            Self::Cachy => "CachyOS/proton-cachyos",
            Self::Em => "BananaWorks07/Proton",
        }
    }
    fn supports(self, name: &str) -> bool {
        (match self {
            Self::Ge => name.starts_with("GE-Proton") && name.ends_with(".tar.gz"),
            Self::Cachy => name.starts_with("proton-cachyos-") && name.ends_with("-x86_64.tar.xz"),
            Self::Em => name.starts_with("proton-EM-") && name.ends_with(".tar.xz"),
        }) && ![
            "aarch", "arm64", "-debug", "-symbols", "-src", "_v3", "-v3", "-llvm",
        ]
        .iter()
        .any(|s| name.contains(s))
    }
    fn cache(self) -> PathBuf {
        xdg("XDG_CACHE_HOME", ".cache").join(format!("proton-{:?}.json", self))
    }
    pub fn cached(self) -> Option<Vec<Release>> {
        let data: Vec<Release> = storage::read_cache(&self.cache())?;
        (!data.is_empty() && data.len() <= 16 && data.iter().all(|r| r.family == self && r.valid()))
            .then_some(data)
    }
    pub fn catalog(self, refresh: bool) -> Result<Vec<Release>> {
        let cache = self.cache();
        if !refresh
            && cache
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < Duration::from_secs(3600))
            && let Some(v) = self.cached()
        {
            return Ok(v);
        }
        let items: Vec<Upstream> = self.api("releases?per_page=12")?;
        let releases = items
            .into_iter()
            .filter_map(|r| r.release(self))
            .collect::<Vec<_>>();
        ensure!(
            !releases.is_empty(),
            "No builds with a published checksum for this computer"
        );
        let _ = storage::write_cache(&cache, &releases);
        Ok(releases)
    }
    fn api<T: serde::de::DeserializeOwned>(self, path: &str) -> Result<T> {
        #[cfg(feature = "ui-test")]
        if let Some(dir) = std::env::var_os("NEWFM_TEST_PROTON") {
            let f = fs::File::open(
                Path::new(&dir).join(format!("{}.json", self.repo().split_once('/').unwrap().1)),
            )?;
            let data: serde_json::Value = serde_json::from_reader(f)?;
            if let Some(tag) = path.strip_prefix("releases/tags/") {
                return Ok(serde_json::from_value(
                    data.as_array()
                        .unwrap()
                        .iter()
                        .find(|r| r["tag_name"] == tag)
                        .context("Test release missing")?
                        .clone(),
                )?);
            }
            return Ok(serde_json::from_value(data)?);
        }
        let url = format!("https://api.github.com/repos/{}/{path}", self.repo());
        let mut reply = crate::update::client(20)
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .context("Couldn’t check GitHub for Proton builds")?;
        let data = reply
            .body_mut()
            .with_config()
            .limit(4 * MIB)
            .read_to_vec()?;
        Ok(serde_json::from_slice(&data)?)
    }
}
#[derive(Deserialize)]
struct Upstream {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}
impl Upstream {
    fn release(self, family: Family) -> Option<Release> {
        if self.draft {
            return None;
        }
        self.assets.into_iter().find_map(|a| {
            let release = Release {
                family,
                tag: self.tag_name.clone(),
                name: a.name,
                size: a.size,
                sha256: a.digest?.strip_prefix("sha256:")?.to_owned(),
                testing: self.prerelease,
            };
            (release.valid() && release.url() == a.browser_download_url).then_some(release)
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub family: Family,
    pub tag: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub testing: bool,
}
fn token(s: &str) -> bool {
    s.len() <= 192
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
}
impl Release {
    fn url(&self) -> String {
        format!(
            "https://github.com/{}/releases/download/{}/{}",
            self.family.repo(),
            self.tag,
            self.name
        )
    }
    fn valid(&self) -> bool {
        cfg!(target_arch = "x86_64")
            && token(&self.name)
            && token(&self.tag)
            && self.family.supports(&self.name)
            && (1..=MAX_ASSET).contains(&self.size)
            && self.sha256.len() == 64
            && self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }
    fn open(&self) -> Result<Box<dyn Read>> {
        let published: Upstream = self.family.api(&format!("releases/tags/{}", self.tag))?;
        ensure!(
            published.release(self.family).as_ref() == Some(self),
            "This Proton release changed. Refresh the catalog before installing."
        );
        #[cfg(feature = "ui-test")]
        if let Some(dir) = std::env::var_os("NEWFM_TEST_PROTON") {
            return Ok(Box::new(fs::File::open(Path::new(&dir).join(&self.name))?));
        }
        let reply = crate::update::client(3600)
            .get(self.url())
            .header("Accept-Encoding", "identity")
            .call()?;
        Ok(Box::new(reply.into_body().into_reader()))
    }
    fn receive(
        &self,
        mut input: impl Read,
        location: &Path,
        notify: &mut Report,
    ) -> Result<fs::File> {
        let mut tmp = tempfile::tempfile_in(location)?;
        let mut hash = Sha256::new();
        let start = Instant::now();
        let mut last = None;
        let mut count = 0;
        let mut buf = vec![0; 256 << 10];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            count += n as u64;
            ensure!(
                count <= self.size,
                "Proton download exceeded its expected size"
            );
            tmp.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
            if last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(180))
                || count == self.size
            {
                last = Some(Instant::now());
                let rate = (count as f64 / start.elapsed().as_secs_f64().max(0.05)) as u64;
                notify(
                    format!("{} of {}", bytes(count), bytes(self.size)),
                    Some((count * 100 / self.size) as u8),
                    Some(format!("{}/s", bytes(rate))),
                )?;
            }
        }
        ensure!(
            count == self.size && crate::update::encode(&hash.finalize()) == self.sha256,
            "The Proton download did not match its published checksum"
        );
        tmp.rewind()?;
        Ok(tmp)
    }
    pub fn install(&self, base: &Path, notify: &mut Report) -> Result<String> {
        ensure!(
            self.valid() && locations().iter().any(|(_, p)| p == base),
            "Check the Proton installation location"
        );
        fs::create_dir_all(base)?;
        let policy = Metadata::snapshot();
        ensure!(
            policy.directory(base) && base.metadata()?.uid() == rustix::process::geteuid().as_raw(),
            "Choose a local Proton directory owned by you"
        );
        notify("Checking release".into(), None, None)?;
        let file = self.receive(self.open()?, base, notify)?;
        let dest = self.unpack(file, base, notify)?;
        Ok(if base.ends_with("compatibilitytools.d") {
            format!("{} installed. Restart Steam to use it.", label(&dest))
        } else {
            format!("{} installed", label(&dest))
        })
    }
    fn unpack(&self, input: fs::File, base: &Path, notify: &mut Report) -> Result<PathBuf> {
        notify("Unpacking verified build".into(), None, None)?;
        let stage = tempfile::Builder::new()
            .prefix(".newfm-proton-")
            .tempdir_in(base)?;
        let reader = io::BufReader::with_capacity(512 << 10, input);
        let decoded: Box<dyn Read> = if self.name.ends_with(".tar.gz") {
            Box::new(flate2::bufread::GzDecoder::new(reader))
        } else {
            let stream = liblzma::stream::Stream::new_stream_decoder(384 * MIB, 0)?;
            Box::new(liblzma::bufread::XzDecoder::new_stream(reader, stream))
        };
        let mut archive = tar::Archive::new(decoded.take(7 << 30));
        let mut root = None;
        let mut links = vec![];
        let mut size = 0u64;
        let mut last = Instant::now();
        for (i, item) in archive.entries()?.enumerate() {
            ensure!(i < 150_000, "Too many files in this Proton build");
            let mut entry = item?;
            let raw = entry.path()?.into_owned();
            let path = raw.strip_prefix(".").unwrap_or(&raw).to_owned();
            if path.as_os_str().is_empty() && entry.header().entry_type().is_dir() {
                continue;
            }
            ensure!(
                !path.as_os_str().is_empty()
                    && path.as_os_str().len() <= 4096
                    && path.components().all(|c| matches!(c, Component::Normal(_))),
                "Invalid path in Proton build"
            );
            let top = PathBuf::from(path.components().next().unwrap().as_os_str());
            ensure!(
                top.to_str().is_some_and(token) && root.get_or_insert_with(|| top.clone()) == &top,
                "Expected one Proton build directory"
            );
            let dest = stage.path().join(&path);
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                fs::create_dir_all(dest)?;
                continue;
            }
            ensure!(path != top, "Expected a directory for the Proton build");
            fs::create_dir_all(dest.parent().unwrap())?;
            if kind.is_symlink() {
                let target = entry
                    .link_name()?
                    .context("Missing link target")?
                    .into_owned();
                ensure!(
                    safe_link(path.strip_prefix(&top)?, &target),
                    "Unsafe link inside Proton build"
                );
                links.push((dest, target));
            } else {
                ensure!(kind.is_file(), "Unsupported member of Proton build");
                let len = entry.size();
                size = size
                    .checked_add(len)
                    .filter(|n| *n <= 6 << 30)
                    .context("Proton build expands beyond 6 GiB")?;
                let mode = if entry.header().mode()? & 0o111 != 0 {
                    0o755
                } else {
                    0o644
                };
                let mut out = fs::File::options()
                    .create_new(true)
                    .write(true)
                    .mode(mode)
                    .open(&dest)?;
                ensure!(
                    io::copy(&mut entry, &mut out)? == len,
                    "Incomplete Proton file"
                );
            }
            if last.elapsed() > Duration::from_millis(200) {
                notify(format!("Unpacking {}", bytes(size)), None, None)?;
                last = Instant::now()
            }
        }
        // Decode the end of the stream as well, including gzip/xz checks.
        let mut rest = archive.into_inner();
        io::copy(&mut rest, &mut io::sink())?;
        ensure!(rest.limit() != 0, "Oversized Proton archive");
        // Symlinks come last. No member can redirect a subsequent write.
        for (path, target) in links {
            symlink(target, path)?
        }
        let root = root.context("Empty Proton build")?;
        let dir = stage.path().join(&root);
        ensure!(
            verified_proton(&dir) && steam::settings::tool_id(&dir).is_some(),
            "Missing Proton launcher or compatibility manifest"
        );
        let path = base.join(&root);
        let mut marker = fs::File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.join(MARKER))?;
        serde_json::to_writer(&mut marker, &(root, self))?;
        marker.sync_all()?;
        notify("Installing".into(), None, None)?;
        move_new(&dir, &path)
            .context("Could not install this build. An existing version is always kept.")?;
        fs::File::open(base)?.sync_all()?;
        Ok(path)
    }
}
// Link targets may climb within the build before descending to a file.
// A parent component after a descent could traverse a second link.
fn safe_link(path: &Path, target: &Path) -> bool {
    let mut depth = path.components().count().saturating_sub(1);
    let mut descending = false;
    if target.as_os_str().is_empty() || target.as_os_str().len() > 4096 {
        return false;
    }
    for part in target.components() {
        match part {
            Component::ParentDir if !descending && depth > 0 => depth -= 1,
            Component::Normal(_) => descending = true,
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}
pub type Report<'a> = dyn FnMut(String, Option<u8>, Option<String>) -> Result<()> + 'a;
pub fn locations() -> Vec<(String, PathBuf)> {
    let mut list = vec![];
    for (path, flatpak) in steam::roots(&home(), &Metadata::snapshot()) {
        let name = if flatpak {
            "Steam Flatpak"
        } else if path.starts_with(home().join("snap")) {
            "Steam Snap"
        } else {
            "Steam"
        };
        list.push((name.into(), path.join("compatibilitytools.d")))
    }
    list.push((
        "UMU".into(),
        home().join(".local/share/umu/compatibilitytools"),
    ));
    list
}
pub fn managed(dir: &Path) -> Option<Release> {
    let (name, r): (PathBuf, Release) = storage::read_cache(&dir.join(MARKER))?;
    (dir.file_name() == Some(name.as_os_str()) && r.valid()).then_some(r)
}
pub fn remove(dir: &Path, expected: &Release) -> Result<String> {
    use gio::prelude::*;
    let policy = Metadata::snapshot();
    ensure!(
        locations()
            .iter()
            .any(|(_, p)| Some(p.as_path()) == dir.parent())
            && policy.directory(dir)
            && managed(dir).as_ref() == Some(expected)
            && verified_proton(dir),
        "Only Proton builds installed by NewFM can be moved to Trash"
    );
    let key = steam::settings::tool_id(dir).context("Missing compatibility manifest")?;
    if dir
        .parent()
        .is_some_and(|p| p.ends_with("compatibilitytools.d"))
    {
        steam::settings::check_unused(dir.parent().unwrap().parent().unwrap(), &key)?;
    }
    let runners = Runtimes::detect(&steam::discover(&[], false), None);
    ensure!(
        !runners
            .saved
            .values()
            .any(|e| matches!(e,Engine::Local(p) if p==dir)),
        "Choose a different runner for saved profiles before removing this build"
    );
    ensure!(
        !fs::read_dir("/proc")?
            .flatten()
            .filter(|e| e.file_name().as_encoded_bytes()[0].is_ascii_digit())
            .any(|e| fs::read_link(e.path().join("exe")).is_ok_and(|p| p.starts_with(dir))),
        "Close programs using this build first"
    );
    gio::File::for_path(dir).trash(gio::Cancellable::NONE)?;
    Ok("Moved to Trash".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(raw: &[u8]) -> Release {
        Release {
            family: Family::Ge,
            tag: "GE-Proton11-20".into(),
            name: "GE-Proton11-20-x86_64.tar.gz".into(),
            size: raw.len() as u64,
            sha256: crate::update::encode(&Sha256::digest(raw)),
            testing: false,
        }
    }
    fn archive(link: &str) -> Result<Vec<u8>> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (name, bytes) in [
            ("proton", "#!/bin/false"),
            (
                "compatibilitytool.vdf",
                r#""compatibilitytools" { "compat_tools" { "Demo" {} } }"#,
            ),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_mode(0o4775);
            h.set_cksum();
            tar.append_data(&mut h, format!("Demo/{name}"), bytes.as_bytes())?;
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        tar.append_link(&mut h, "Demo/bin/test", link)?;
        Ok(tar.into_inner()?.finish()?)
    }
    #[test]
    fn verifies_before_unpacking_and_does_not_follow_or_overwrite_links() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut report = |_: String, _: Option<u8>, _: Option<String>| Ok(());
        for target in ["/tmp", "../../escape", "link/../../test"] {
            let raw = archive(target)?;
            let release = fixture(&raw);
            let stream = release.receive(&raw[..], d.path(), &mut report)?;
            assert!(release.unpack(stream, d.path(), &mut report).is_err());
            assert_eq!(fs::read_dir(d.path())?.count(), 0);
        }
        let raw = archive("../proton")?;
        let release = fixture(&raw);
        let mut bad = raw.clone();
        bad[3] ^= 1;
        assert!(release.receive(&bad[..], d.path(), &mut report).is_err());
        assert!(
            release
                .receive(&raw[..raw.len() - 1], d.path(), &mut report)
                .is_err()
        );
        let stream = release.receive(&raw[..], d.path(), &mut report)?;
        let dir = release.unpack(stream, d.path(), &mut report)?;
        assert_eq!(fs::read_link(dir.join("bin/test"))?, Path::new("../proton"));
        assert_eq!(fs::metadata(dir.join("proton"))?.mode() & 0o6022, 0);
        assert_eq!(managed(&dir), Some(release.clone()));
        fs::write(dir.join("untouched"), "keep")?;
        let stream = release.receive(&raw[..], d.path(), &mut report)?;
        assert!(release.unpack(stream, d.path(), &mut report).is_err());
        assert_eq!(fs::read(dir.join("untouched"))?, b"keep");
        Ok(())
    }
    #[test]
    #[ignore = "requires a local Proton release fixture"]
    fn real_build() -> Result<()> {
        let base = PathBuf::from(std::env::var_os("NEWFM_TEST_PROTON").unwrap());
        let d = tempfile::tempdir_in(&base)?;
        for f in Family::ALL {
            let json =
                fs::read(base.join(format!("{}.json", f.repo().split_once('/').unwrap().1)))?;
            let records: Vec<Upstream> = serde_json::from_slice(&json)?;
            let releases = records
                .into_iter()
                .filter_map(|r| r.release(f))
                .collect::<Vec<_>>();
            assert!(!releases.is_empty());
            let mut count = 0;
            for r in releases {
                let Ok(input) = fs::File::open(base.join(&r.name)) else {
                    continue;
                };
                let mut report = |_: String, _: Option<u8>, _: Option<String>| Ok(());
                let file = r.receive(input, d.path(), &mut report)?;
                let dir = r.unpack(file, d.path(), &mut report)?;
                assert!(verified_proton(&dir));
                assert_eq!(managed(&dir), Some(r.clone()));
                println!("{} {:?}", r.name, steam::settings::tool_id(&dir));
                count += 1;
            }
            if f == Family::Ge {
                assert!(count > 0)
            }
        }
        Ok(())
    }
}
