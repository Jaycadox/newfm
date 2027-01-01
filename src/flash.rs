//! Boot media. Preparation can always run into a new ordinary file. The only
//! route to opening a device requires a live, typed and revalidated review.
mod checksum;
mod device;
mod expand;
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
    expected: Option<[u8; 32]>,
    verified: Option<[u8; 32]>,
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
    let zip = ["gz", "xz", "zst", "bz2", "zip"]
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
        let (ext, compression) = kind(&path).context(
            "Choose ISO, IMG, RAW or DD · optionally compressed as gz, xz, zst, bz2 or zip",
        )?;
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
            match windows::inspect(&f) {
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
            expected: None,
            verified: None,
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
        if let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(" (boot)")) {
            name = format!("{stem} (boot copy).img").into();
        } else {
            name.push(" (boot).img");
        }
        path.with_file_name(name)
    }
    pub fn expect_sha256(&mut self, text: &str) -> Result<()> {
        let name = self.path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let hash = checksum::parse(text, name, true)
            .context("Paste the SHA-256 from the download page for this file")?;
        let mut bytes = [0u8; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hash[i * 2..i * 2 + 2], 16)?;
        }
        self.expected = Some(bytes);
        Ok(())
    }
    fn verify(&self, file: &mut File, progress: &Progress) -> Result<()> {
        let Some(expected) = self.expected else {
            return Ok(());
        };
        // reopen() checks the same device, inode, size and nanosecond ctime.
        if self.verified == Some(expected) {
            return Ok(());
        }
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let mut data = vec![0u8; 2 << 20];
        let mut n = 0u64;
        while n < self.id.size {
            progress.check()?;
            let want = (self.id.size - n).min(data.len() as u64) as usize;
            file.read_exact(&mut data[..want])?;
            hash.update(&data[..want]);
            n += want as u64;
            progress.set(
                format!("Checking SHA-256 · {} / {}", bytes(n), bytes(self.id.size)),
                n as f32 / self.id.size as f32 * 0.18,
            );
        }
        ensure!(
            stamp(file)? == self.id,
            "Source changed during checksum verification"
        );
        ensure!(
            hash.finalize()[..] == expected,
            "SHA-256 mismatch · No changes made"
        );
        file.rewind()?;
        Ok(())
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
        self.source.verify(&mut file, progress)?;
        if let Some(format) = self.source.compression
            && let Target::Image(ref path) = self.target
            && !self.options.windows
        {
            let dir = output.unwrap();
            let mut tmp = tempfile::Builder::new()
                .prefix(".newfm-media-")
                .tempfile_in(dir)?;
            let (len, hash) = expand::decompress(
                &file,
                format,
                tmp.as_file_mut(),
                free(dir)?.saturating_sub(64 << 20),
                progress,
                true,
            )?;
            ensure!(
                stamp(&file)? == self.source.id,
                "Source changed while expanding"
            );
            progress.set("Flushing pending writes", 0.72);
            tmp.as_file().sync_all()?;
            ensure!(
                writer::digest(tmp.as_file_mut(), len, 1, progress, true)? == hash,
                "Image verification failed"
            );
            progress.check()?;
            tmp.persist_noclobber(path).map_err(|e| e.error)?;
            File::open(dir)?.sync_all()?;
            return Ok(verified(len, hash, "", progress));
        }
        // Preserve the inspection identity across checksum review and
        // unmount. Only our private staging image may replace that identity.
        let mut ready = self.source.id.clone();
        if self.options.windows || self.source.compression.is_some() {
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
                windows::prepare(iso, &file, root, &mut staging, &self.options, progress)?;
            } else if let Some(format) = self.source.compression {
                let Target::Drive(d, _) = &self.target else {
                    bail!("Missing target drive")
                };
                let limit = free(root)?.saturating_sub(256 << 20).min(d.size);
                expand::decompress(&file, format, &mut staging, limit, progress, false)?;
            }
            ensure!(
                stamp(&file)? == self.source.id,
                "Source changed during preparation"
            );
            file = staging;
            file.sync_all()?;
            file.rewind()?;
            ready = stamp(&file)?;
        }
        ensure!(stamp(&file)? == ready, "Source changed before writing");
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
                    writer::burn(&mut file, &d, &ready, progress)?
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
        Ok(verified(len, digest, &suffix, progress))
    }
}
fn verified(len: u64, digest: blake3::Hash, suffix: &str, progress: &Progress) -> String {
    progress.set("Verified", 1.);
    format!(
        "{} written and verified  ·  BLAKE3 {}…{}",
        bytes(len),
        &digest.to_hex()[..16],
        suffix
    )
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
        let mut source = Image::inspect(path.clone())?;
        assert!(source.expect_sha256("short").is_err());
        source.expect_sha256(&"0".repeat(64))?;
        let wrong = Request {
            source: source.clone(),
            target: Target::Image(Image::suggested(&path)),
            options: Options::default(),
        };
        assert!(
            wrong
                .run(&Progress::default())
                .unwrap_err()
                .to_string()
                .contains("mismatch")
        );
        assert!(!Image::suggested(&path).exists());
        use sha2::Digest;
        source.expect_sha256(&format!(
            "{}  Test.img",
            sha2::Sha256::digest(&data)
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<String>()
        ))?;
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
