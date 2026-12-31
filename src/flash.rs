//! Boot media. Preparation can always run into a new ordinary file. The only
//! route to opening a device requires a live, typed and revalidated review.
mod device;
mod windows;
mod writer;
use crate::{files::bytes, job::Progress};
use anyhow::{Context, Result, bail, ensure};
pub use device::Device;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    ctime: (i64, i64),
}
fn stamp(f: &File) -> Result<Stamp> {
    let m = f.metadata()?;
    ensure!(
        m.is_file() && m.len() > 0,
        "Select a non-empty regular disk image"
    );
    Ok(Stamp {
        dev: m.dev(),
        ino: m.ino(),
        size: m.len(),
        ctime: (m.ctime(), m.ctime_nsec()),
    })
}
#[derive(Clone, Debug)]
pub struct Image {
    pub path: PathBuf,
    id: Stamp,
    pub info: String,
    pub caution: String,
    installer: Option<windows::Installer>,
    compression: Option<&'static str>,
}
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub windows: bool,
    pub offline: bool,
    pub legacy_tpm: bool,
}
pub enum Target {
    Image(PathBuf),
    Drive(Device, String),
}
pub struct Request {
    pub source: Image,
    pub target: Target,
    pub options: Options,
}
fn kind(p: &Path) -> Option<(&'static str, Option<&'static str>)> {
    let n = p.file_name()?.to_str()?.to_ascii_lowercase();
    let zip = ["gz", "xz", "zst"]
        .into_iter()
        .find(|v| n.ends_with(&format!(".{v}")));
    let n = zip.map_or(n.as_str(), |ext| &n[..n.len() - 1 - ext.len()]);
    ["iso", "img", "raw", "dd"]
        .into_iter()
        .find(|ext| n.ends_with(&format!(".{ext}")))
        .map(|v| (v, zip))
}
pub fn supported(p: &Path) -> bool {
    kind(p).is_some()
}
fn input(path: &Path) -> Result<File> {
    ensure!(
        path.is_absolute() && fs::symlink_metadata(path)?.is_file(),
        "Choose an absolute path to an ordinary file"
    );
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?)
}
impl Image {
    pub fn inspect(path: PathBuf) -> Result<Self> {
        let (ext, compression) = kind(&path)
            .context("Choose ISO, IMG, RAW or DD · optionally compressed as gz, xz or zst")?;
        let mut f = input(&path)?;
        let id = stamp(&f)?;
        let mut header = [0; 512];
        if compression.is_none() {
            f.read_exact(&mut header)
                .context("Image has no complete sector")?;
        }
        let mut caution = String::new();
        let mut installer = None;
        let info = if let Some(c) = compression {
            format!(
                "{} · {} compressed · expanded before writing",
                ext.to_uppercase(),
                c.to_uppercase()
            )
        } else if ext == "iso" {
            match windows::inspect(&path) {
                Ok(Some(iso)) => {
                    let label = iso.description();
                    installer = Some(iso);
                    label
                }
                result => {
                    if header[510..] != [0x55, 0xaa] {
                        caution="No hybrid boot sector detected. A raw copy may boot only from optical media.".into();
                    }
                    if let Err(e) = result {
                        caution.push_str(&format!(" Windows detection unavailable · {e}"));
                    }
                    if header[510..] == [0x55, 0xaa] {
                        "Hybrid ISO".into()
                    } else {
                        "ISO".into()
                    }
                }
            }
        } else {
            format!("{} · sector image", ext.to_uppercase())
        };
        ensure!(id == stamp(&f)?, "Image changed while inspecting");
        Ok(Self {
            path,
            id,
            info,
            caution,
            installer,
            compression,
        })
    }
    pub fn windows(&self) -> bool {
        self.installer.is_some()
    }
    pub fn size(&self) -> u64 {
        self.id.size
    }
    pub fn optical(&self) -> bool {
        matches!(kind(&self.path), Some(("iso", None)))
    }
    pub fn suggested(path: &Path) -> PathBuf {
        let mut name = path.file_stem().unwrap_or_default().to_owned();
        name.push(" (boot).img");
        path.with_file_name(name)
    }
    fn reopen(&self) -> Result<File> {
        let f = input(&self.path)?;
        ensure!(stamp(&f)? == self.id, "Image changed · inspect it again");
        Ok(f)
    }
}
fn scratch() -> Result<tempfile::TempDir> {
    let cache = crate::files::xdg("XDG_CACHE_HOME", ".cache");
    fs::create_dir_all(&cache)?;
    Ok(tempfile::Builder::new()
        .prefix("media-")
        .tempdir_in(cache)?)
}
fn free(p: &Path) -> Result<u64> {
    let v = rustix::fs::statvfs(p)?;
    Ok(v.f_bavail.saturating_mul(v.f_frsize))
}
fn require_space(path: &Path, n: u64) -> Result<()> {
    ensure!(
        free(path)? > n.saturating_add(64 << 20),
        "Need {} free in {}",
        bytes(n),
        path.display()
    );
    Ok(())
}
impl Request {
    pub fn run(self, progress: &Progress) -> Result<String> {
        progress.check()?;
        let mut file = self.source.reopen()?;
        if let Target::Drive(d, confirmation) = &self.target {
            ensure!(
                *confirmation == d.phrase(),
                "Type the drive confirmation exactly"
            );
            d.recheck()?;
            d.accepts(&file)?;
            ensure!(
                !d.optical || (self.source.optical() && !self.options.windows),
                "Burn the original uncompressed ISO to a blank disc"
            );
            ensure!(
                !self.options.windows || d.sector == 512,
                "Windows USB requires 512-byte logical sectors"
            );
        }
        ensure!(
            self.options.windows || (!self.options.offline && !self.options.legacy_tpm),
            "Windows options need an installer"
        );
        let output = if let Target::Image(path) = &self.target {
            ensure!(
                path.is_absolute() && matches!(kind(path), Some(("raw" | "dd" | "img", None))),
                "Use a new .img, .dd or .raw file"
            );
            ensure!(
                matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound),
                "Output exists or is inaccessible · choose another name"
            );
            Some(path.parent().context("Invalid destination")?)
        } else {
            None
        };
        let prepared = self.options.windows || self.source.compression.is_some();
        if prepared {
            let stage = scratch()?;
            let root = stage.path();
            let mut staging = tempfile::tempfile_in(root)?;
            if let Target::Drive(d, _) = &self.target {
                d.accepts(&staging)?
            }
            if self.options.windows {
                let iso = self
                    .source
                    .installer
                    .context("No Windows installer detected")?;
                windows::prepare(
                    iso,
                    &self.source.path,
                    root,
                    &mut staging,
                    &self.options,
                    progress,
                )?;
            } else if let Some(c) = self.source.compression {
                let capacity = match &self.target {
                    Target::Drive(d, _) => d.size,
                    _ => u64::MAX,
                };
                let limit = free(root)?.saturating_sub(256 << 20).min(capacity);
                ensure!(limit >= 512, "Not enough free space to expand the image");
                progress.set("Expanding disk image…", 0.05);
                let bin = match c {
                    "xz" => "xz",
                    "gz" => "gzip",
                    _ => "zstd",
                };
                let mut cmd = trusted(bin)?;
                cmd.arg("-dc")
                    .stdin(file.try_clone()?)
                    .stdout(staging.try_clone()?);
                crate::helper::limits(&mut cmd, 1 << 30, None, Some(limit));
                process(
                    &mut cmd,
                    progress,
                    Duration::from_secs(7200),
                    "Expand image · check the file and space available",
                )?;
                ensure!(staging.metadata()?.len() <= limit, "Image too large");
            }
            ensure!(
                stamp(&file)? == self.source.id,
                "Source changed during preparation"
            );
            file = staging;
            file.sync_all()?;
            file.rewind()?;
        }
        let ready = stamp(&file)?;
        let len = ready.size;
        ensure!(len >= 512, "Image has no complete sector");
        progress.check()?;
        let mut suffix = String::new();
        let digest = match self.target {
            Target::Image(ref path) => {
                let dir = output.unwrap();
                require_space(dir, len)?;
                let mut tmp = tempfile::Builder::new()
                    .prefix(".newfm-media-")
                    .tempfile_in(dir)?;
                let hash = writer::copy(&mut file, tmp.as_file_mut(), len, 1, progress)?;
                ensure!(stamp(&file)? == ready, "Source changed while copying");
                progress.check()?;
                tmp.persist_noclobber(path).map_err(|e| e.error)?;
                File::open(dir)?.sync_all()?;
                hash
            }
            Target::Drive(d, _) => {
                d.accepts(&file)?;
                if d.optical {
                    writer::burn(&mut file, &d, len, progress)?
                } else {
                    ensure!(
                        len.next_multiple_of(d.sector) <= d.size,
                        "Image is larger than the target"
                    );
                    let d = d.unmount(progress)?;
                    progress.check()?;
                    ensure!(stamp(&file)? == ready, "Image changed before authorization");
                    progress.set(format!("Authorizing {}…", d.path()), 0.2);
                    let mut disk = d.exclusive()?;
                    progress.check()?;
                    ensure!(stamp(&file)? == ready, "Image changed during authorization");
                    let hash = writer::copy(&mut file, &mut disk, len, d.sector, progress)
                        .context("Write incomplete · do not use this drive until rewritten")?;
                    ensure!(
                        stamp(&file)? == ready,
                        "Source changed · do not use this drive until rewritten"
                    );
                    drop(disk);
                    if d.rescan().is_err() {
                        suffix = " · Reconnect to refresh partitions".into()
                    }
                    hash
                }
            }
        };
        progress.set("Verified", 1.);
        Ok(format!(
            "{} written and verified  ·  BLAKE3 {}…{}",
            bytes(len),
            &digest.to_hex()[..16],
            suffix
        ))
    }
}
fn trusted(bin: &str) -> Result<Command> {
    let mut cmd = Command::new(
        crate::system::trusted(bin)
            .with_context(|| format!("Install {bin} to use this feature"))?,
    );
    crate::Browser::host_environment(&mut cmd);
    cmd.env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    Ok(cmd)
}
fn process(cmd: &mut Command, progress: &Progress, timeout: Duration, label: &str) -> Result<()> {
    use std::os::unix::process::CommandExt;
    progress.check()?;
    let mut log = tempfile::tempfile()?;
    let mut child = cmd
        .process_group(0)
        .stderr(log.try_clone()?)
        .spawn()
        .with_context(|| label.to_owned())?;
    let start = Instant::now();
    loop {
        if let Some(exit) = child.try_wait()? {
            if !exit.success() {
                log.rewind()?;
                let mut buf = vec![];
                log.take(4096).read_to_end(&mut buf)?;
                bail!(
                    "{label} · {exit}  {}",
                    String::from_utf8_lossy(&buf)
                        .lines()
                        .last()
                        .unwrap_or_default()
                        .chars()
                        .take(180)
                        .collect::<String>()
                )
            }
            return Ok(());
        }
        if progress.cancelled() || start.elapsed() > timeout {
            if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            progress.check()?;
            bail!("{label} timed out")
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_compressed_images_and_broken_streams() -> Result<()> {
        if crate::system::trusted("gzip").is_none() {
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("test.img.gz");
        let dest = tmp.path().join("saved.raw");
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&[4; 16384])?;
        fs::write(&src, enc.finish()?)?;
        let run = || -> Result<_> {
            Request {
                source: Image::inspect(src.clone())?,
                target: Target::Image(dest.clone()),
                options: Options::default(),
            }
            .run(&Progress::default())
        };
        run()?;
        assert_eq!(fs::read(&dest)?, vec![4; 16384]);
        fs::remove_file(&dest)?;
        fs::write(&src, b"bad gzip")?;
        assert!(run().is_err());
        assert!(!dest.exists());
        Ok(())
    }
    #[test]
    fn image_only_export_and_source_revalidation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("Test.img");
        let data = vec![77u8; 6000];
        fs::write(&path, &data)?;
        let source = Image::inspect(path.clone())?;
        assert!(
            supported(Path::new("win.ISO"))
                && supported(Path::new("disk.img.xz"))
                && !supported(Path::new("file.xz"))
        );
        let dest = Image::suggested(&path);
        let request = || Request {
            source: source.clone(),
            options: Options::default(),
            target: Target::Image(dest.clone()),
        };
        let p = Progress::default();
        request().run(&p)?;
        assert_eq!(fs::read(&dest)?, data);
        assert!(request().run(&p).is_err());
        fs::remove_file(&dest)?;
        fs::rename(&path, tmp.path().join("replaced.img"))?;
        fs::write(&path, &data)?;
        assert!(request().run(&p).is_err());
        assert!(!dest.exists());
        Ok(())
    }
}
