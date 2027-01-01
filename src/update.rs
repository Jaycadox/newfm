//! Manual updates for the NewFM rolling release. GitHub publishes the
//! commit and each asset's SHA-256. Never accept a path, program, command
//! or download URL from a release, settings file or saved job.
mod blocks;
mod download;
pub mod handoff;
mod install;
mod patches;
mod transaction;
pub(crate) use install::{Action, Source, Ticket, registered_command, same};
pub fn install_only() -> Result<PathBuf> {
    let mut files = install::stage(&Action::Install, None)?;
    let program = files.executable.clone();
    files.activate()?;
    files.commit();
    Ok(program)
}
pub(crate) use download::{cached, cancel, download, verified};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

// Keep the changing build ID in one compilation unit.
pub static REVISION: &str = env!("NEWFM_REVISION");
pub const MAX_ASSET: u64 = 512 << 20;

// A concurrent fork can inherit a locked open file description until exec,
// even with CLOEXEC. Unlock at the transaction boundary so an immediate
// retry or Apply click never sees the preceding action as still active.
struct Exclusive(fs::File);
impl Exclusive {
    fn acquire(file: fs::File) -> Result<Self> {
        file.try_lock()?;
        Ok(Self(file))
    }
}
impl Drop for Exclusive {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Keep updates local to the executable the user actually checked. AppImage
/// mount names are ephemeral, so use the outer file. Rebuilding a checkout
/// or replacing a file invalidates any old windows' cached offers.
fn identity(path: &Path) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path)?;
    let mut hash = blake3::Hasher::new();
    hash.update(path.as_os_str().as_encoded_bytes());
    hash.update(&m.dev().to_le_bytes());
    hash.update(&m.ino().to_le_bytes());
    hash.update(&m.len().to_le_bytes());
    hash.update(&m.mtime().to_le_bytes());
    hash.update(&m.mtime_nsec().to_le_bytes());
    hash.update(REVISION.as_bytes());
    Ok(hash.finalize().to_hex()[..32].to_owned())
}
pub(crate) fn target() -> &'static str {
    static TARGET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TARGET.get_or_init(|| {
        let path = crate::activation::image_file()
            .and_then(|p| p.canonicalize().ok())
            .or_else(|| std::env::current_exe().ok());
        path.and_then(|p| identity(&p).ok()).unwrap_or_default()
    })
}

const API: &str = "https://api.github.com/repos/Jaycadox/newfm";
const ASSETS: &str = "https://github.com/Jaycadox/newfm/releases/download/preview";
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Format {
    Native,
    AppImage,
}
impl Format {
    fn asset(self) -> &'static str {
        match self {
            Self::Native => "NewFM-x86_64.tar.zst",
            Self::AppImage => "NewFM-x86_64.AppImage",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::AppImage => "AppImage",
        }
    }
    pub fn current() -> Self {
        if crate::activation::image_file().is_some() {
            Self::AppImage
        } else {
            Self::Native
        }
    }
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
    state: String,
    size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Release {
    pub format: Format,
    pub revision: String,
    pub size: u64,
    sha256: String,
    target: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    patches: Vec<patches::Patch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bundle: Option<patches::Bundle>,
}
fn hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Release {
    // A newly published shortcut or an expired link cannot change the
    // identity of a full download or its already-verified bytes.
    pub(crate) fn same_file(&self, other: &Self) -> bool {
        self.format == other.format
            && self.target == other.target
            && self.revision == other.revision
            && self.size == other.size
            && self.sha256 == other.sha256
    }
    pub fn valid(&self) -> bool {
        hex(&self.revision, 40)
            && hex(&self.sha256, 64)
            && hex(&self.target, 32)
            && (1..=MAX_ASSET).contains(&self.size)
            && self.valid_path()
    }
    pub fn for_this_copy(&self) -> bool {
        self.valid() && self.target == target()
    }
    pub fn short(&self) -> &str {
        self.revision.get(..8).unwrap_or("unknown")
    }
    fn parse(bytes: &[u8], format: Format) -> Result<Self> {
        #[derive(Deserialize)]
        struct Metadata {
            tag_name: String,
            draft: bool,
            body: String,
            assets: Vec<Asset>,
        }
        let body: Metadata = serde_json::from_slice(bytes).context("Invalid GitHub release")?;
        ensure!(
            body.tag_name == "preview" && !body.draft,
            "Unexpected release channel"
        );
        let revision = body
            .body
            .strip_prefix("Built from ")
            .and_then(|s| s.split_once('.'))
            .map(|p| p.0)
            .filter(|s| hex(s, 40))
            .context("Missing release revision")?;
        let mut matches = body.assets.iter().filter(|a| a.name == format.asset());
        let asset = matches
            .next()
            .with_context(|| format!("No {} build in this release yet", format.name()))?;
        ensure!(
            matches.next().is_none() && asset.state == "uploaded",
            "Release is being published. Check again in a minute."
        );
        let digest = asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .context("GitHub has no SHA-256 for this file")?;
        // GitHub switches asset names and the release description in
        // separate requests. Never pair a new file with an old revision.
        if let Some(marker) = body
            .body
            .lines()
            .find_map(|l| l.strip_prefix("<!-- newfm-v1 "))
        {
            let pair = marker.strip_suffix(" -->").and_then(|s| s.split_once(' '));
            ensure!(
                pair.is_some_and(|(app, native)| {
                    hex(app, 64)
                        && hex(native, 64)
                        && digest.eq_ignore_ascii_case(if format == Format::AppImage {
                            app
                        } else {
                            native
                        })
                }),
                "Release is being published. Check again in a minute."
            );
        }
        let (bundle, patches) = patches::route(
            &body.assets,
            &body.body,
            format,
            REVISION,
            revision,
            asset.size,
        );
        let item = Self {
            format,
            revision: revision.to_ascii_lowercase(),
            size: asset.size,
            sha256: digest.to_ascii_lowercase(),
            target: target().to_owned(),
            patches,
            bundle,
        };
        ensure!(item.valid(), "Invalid release hash or size");
        Ok(item)
    }
}

fn client(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("NewFM/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into()
}
fn metadata(url: &str) -> Result<Vec<u8>> {
    const LIMIT: u64 = 1024 * 1024;
    let mut data = Vec::new();
    let mut response = client(20)
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(403 | 429) => {
                anyhow::anyhow!("GitHub’s request limit was reached. Try again later.")
            }
            _ => anyhow::anyhow!("Could not check GitHub · {e}"),
        })?;
    response
        .body_mut()
        .as_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= LIMIT, "Release metadata is too large");
    Ok(data)
}
/// No background timer or launch hook calls this. A manual check is the
/// only way to ask the network which release to offer.
pub fn check(format: Format) -> Result<Option<Release>> {
    ensure!(
        cfg!(all(target_arch = "x86_64", target_os = "linux")),
        "The rolling preview requires x86-64 Linux"
    );
    #[cfg(feature = "ui-test")]
    if let Some(dir) = fixture() {
        let update = Release::parse(&fs::read(dir.join("preview.json"))?, format)?;
        return Ok((update.revision != REVISION).then_some(update));
    }
    let mut item = Release::parse(&metadata(&format!("{API}/releases/tags/preview"))?, format)?;
    if item.revision == REVISION {
        return Ok(None);
    }
    // A local build of main can be ahead of CI. Don't offer a downgrade
    // while its release is still being built. Never send a local ref or
    // a machine-specific identifier. Both values are full Git revisions.
    if hex(REVISION, 40) {
        #[derive(Deserialize)]
        struct Comparison {
            status: String,
        }
        let bytes = metadata(&format!(
            "{API}/compare/{REVISION}...{}?per_page=1&page=2",
            item.revision
        ))?;
        match serde_json::from_slice::<Comparison>(&bytes)?
            .status
            .as_str()
        {
            "behind" | "identical" => return Ok(None),
            "ahead" => {}
            _ => bail!("The local build and release have different histories"),
        }
    }
    // The same commit can produce different bytes on a developer machine.
    // Don't quote a patch size or fetch a patch when we already know it
    // cannot be applied. A matching build still needs all integrity checks.
    if !item.patches.is_empty()
        && (option_env!("GITHUB_ACTIONS") != Some("true")
            || option_env!("GITHUB_SHA") != Some(REVISION)
            || (format == Format::Native
                && !Source::detect().is_ok_and(|copy| copy.companion.is_some())))
    {
        item.patches.clear();
        item.bundle = None;
    }
    Ok(Some(item))
}

#[cfg(feature = "ui-test")]
fn fixture() -> Option<PathBuf> {
    std::env::var_os("NEWFM_TEST_RELEASE").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completed_job_releases_lock_even_with_an_inherited_descriptor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("job.lock");
        let job = Exclusive::acquire(fs::File::create(&path)?)?;
        let inherited = job.0.try_clone()?;
        assert!(Exclusive::acquire(fs::File::open(&path)?).is_err());
        drop(job);
        let _next = Exclusive::acquire(fs::File::open(&path)?)?;
        drop(inherited);
        Ok(())
    }
    fn release() -> serde_json::Value {
        serde_json::json!({"tag_name":"preview","draft":false,"body":format!("Built from {}. [Source]","a".repeat(40)),
          "assets":[{"name":"NewFM-x86_64.tar.zst","state":"uploaded","size":632,"digest":format!("sha256:{}","b".repeat(64))},
            {"name":"NewFM-x86_64.AppImage","state":"uploaded","size":1123,"digest":format!("sha256:{}","c".repeat(64))}]})
    }
    #[test]
    fn release_revision_and_asset_must_switch_together() {
        let mut data = release();
        data["body"] = serde_json::json!(format!(
            "Built from {}. Preview\r\n\r\n<!-- newfm-v1 {} {} -->\r\n",
            "a".repeat(40),
            "c".repeat(64),
            "b".repeat(64)
        ));
        for format in [Format::AppImage, Format::Native] {
            assert!(Release::parse(&serde_json::to_vec(&data).unwrap(), format).is_ok());
        }
        data["assets"][0]["digest"] = serde_json::json!(format!("sha256:{}", "1".repeat(64)));
        let bytes = serde_json::to_vec(&data).unwrap();
        assert!(Release::parse(&bytes, Format::Native).is_err());
        assert!(Release::parse(&bytes, Format::AppImage).is_ok());
    }
    #[test]
    fn correct_format_and_integrity_data_are_required() {
        let data = release();
        for (flavor, n) in [(Format::Native, 632), (Format::AppImage, 1123)] {
            assert_eq!(
                Release::parse(&serde_json::to_vec(&data).unwrap(), flavor)
                    .unwrap()
                    .size,
                n
            );
        }
        for (path, change) in [
            ("/draft", serde_json::json!(true)),
            ("/tag_name", serde_json::json!("fork")),
            ("/body", serde_json::json!("Built from ../fake.")),
            ("/assets/0/digest", serde_json::Value::Null),
            ("/assets/0/name", serde_json::json!("native.tar.zst")),
            ("/assets/0/size", serde_json::json!(MAX_ASSET + 1)),
            ("/assets/0/state", serde_json::json!("open")),
            ("/assets/0/digest", serde_json::json!("sha256:ab")),
        ] {
            let mut bad = data.clone();
            *bad.pointer_mut(path).unwrap() = change;
            assert!(
                Release::parse(&serde_json::to_vec(&bad).unwrap(), Format::Native).is_err(),
                "{path}"
            );
        }
    }
}
