//! Build a single MBR/FAT32 UEFI installer in an ordinary scratch file.
//! No formatting utility receives a device node or access to the user's home.
use super::*;
use std::{collections::HashSet, io};
const FAT_LIMIT: u64 = u32::MAX as u64;
const OFFSET: u64 = 1 << 20;
const MAX_INPUT: u64 = 64 << 30;
#[derive(Clone, Debug)]
pub(super) struct Installer {
    arch: &'static str,
    size: u64,
    split: bool,
    existing_answer: bool,
}
impl Installer {
    pub fn description(&self) -> String {
        format!(
            "Windows · {} · UEFI{}",
            self.arch,
            if self.split {
                " · split WIM required"
            } else {
                ""
            }
        )
    }
}
fn arch(path: &str) -> Option<&'static str> {
    match path {
        "efi/boot/bootx64.efi" => Some("amd64"),
        "efi/boot/bootaa64.efi" => Some("arm64"),
        "efi/boot/bootia32.efi" => Some("x86"),
        _ => None,
    }
}
fn safe(path: &str) -> bool {
    path.len() <= 2048
        && path.split('/').count() <= 32
        && path.split('/').all(|n| {
            !n.is_empty()
                && n.encode_utf16().count() <= 255
                && !n.ends_with([' ', '.'])
                && !n.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && !n.chars().any(char::is_control)
        })
}
fn parse(list: &str) -> Result<Option<Installer>> {
    let mut files = HashSet::new();
    let mut size = 0u64;
    let mut machine = None;
    let mut split = false;
    for record in list.split("\n\n").filter(|v| !v.trim().is_empty()) {
        let field = |key: &str| {
            record
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .unwrap_or("")
        };
        let path = field("Path = ").to_lowercase();
        if path == "[boot]" || path.starts_with("[boot]/") {
            continue;
        }
        ensure!(
            safe(&path) && field("Symbolic Link = ").is_empty() && field("Hard Link = ").is_empty(),
            "Unsupported ISO path or link"
        );
        if field("Folder = ") == "+" {
            continue;
        }
        let len = field("Size = ").parse::<u64>()?;
        size = size.checked_add(len).context("Invalid ISO size")?;
        ensure!(
            size <= MAX_INPUT && files.len() < 50000,
            "Installer exceeds safety limits"
        );
        if len > FAT_LIMIT {
            ensure!(
                matches!(path.as_str(), "sources/install.wim" | "sources/install.esd"),
                "A file exceeds the FAT32 limit"
            );
            split = true;
        }
        machine = machine.or_else(|| arch(&path));
        ensure!(files.insert(path), "Duplicate ISO entry");
    }
    let Some(arch) = machine else { return Ok(None) };
    if !files.contains("sources/boot.wim")
        || !["wim", "esd", "swm"]
            .iter()
            .any(|e| files.contains(&format!("sources/install.{e}")))
    {
        return Ok(None);
    }
    Ok(Some(Installer {
        arch,
        size,
        split,
        existing_answer: files.contains("autounattend.xml") || files.contains("unattend.xml"),
    }))
}
fn seven() -> Result<&'static str> {
    ["7zz", "7z"]
        .into_iter()
        .find(|n| crate::system::trusted(n).is_some())
        .context("Install 7-Zip for Windows ISO support")
}
fn sandbox(source: &File, input: &str, out: &Path, max: u64) -> Result<Command> {
    let mut cmd = crate::media::sandbox_with_limit(None, input, out, 3 << 30, max.max(1 << 20));
    cmd.stdin(source.try_clone()?).stdout(Stdio::null());
    Ok(cmd)
}
pub(super) fn inspect(file: &File) -> Result<Option<Installer>> {
    let tmp = tempfile::tempdir()?;
    let mut cmd = sandbox(file, "/input.iso", tmp.path(), 0)?;
    cmd.args([seven()?, "l", "-slt", "-ba", "/input.iso"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (status, text, _) = crate::helper::capture(&mut cmd, Duration::from_secs(30), 16 << 20)?;
    ensure!(
        status.success(),
        "Cannot read this ISO with 7-Zip and bubblewrap"
    );
    parse(std::str::from_utf8(&text)?)
}
// Keep all account creation and destination choices in Windows Setup. No
// logon secret, silent install, autologon, or disk operation in this file.
fn answer(arch: &str, opts: &Options) -> String {
    let mut text = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">"#,
    );
    let mut section = |pass: &str, name: &str, body: &str| {
        text.push_str(&format!(r#"
  <settings pass="{pass}">
    <component name="Microsoft-Windows-{name}" processorArchitecture="{arch}" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      {body}
    </component>
  </settings>"#))
    };
    if opts.legacy_tpm {
        section(
            "windowsPE",
            "Setup",
            r#"<RunSynchronous>
        <RunSynchronousCommand wcm:action="add">
          <Order>1</Order>
          <Path>reg add HKLM\SYSTEM\Setup\LabConfig /v BypassTPMCheck /t REG_DWORD /d 1 /f</Path>
        </RunSynchronousCommand>
      </RunSynchronous>"#,
        )
    }
    if opts.offline {
        section(
            "oobeSystem",
            "Shell-Setup",
            r#"<OOBE>
        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>
        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>
      </OOBE>"#,
        )
    }
    text.push_str("\n</unattend>\n");
    text
}
struct Entry {
    name: String,
    size: u64,
    dir: bool,
}
fn contents(root: &Path) -> Result<Vec<Entry>> {
    fn walk(
        root: &Path,
        dir: &Path,
        items: &mut Vec<Entry>,
        seen: &mut HashSet<String>,
        total: &mut u64,
    ) -> Result<()> {
        for item in fs::read_dir(dir)? {
            let p = item?.path();
            let name = p
                .strip_prefix(root)?
                .to_str()
                .context("Invalid filename")?
                .to_string();
            ensure!(
                safe(&name) && items.len() < 50000 && seen.insert(name.to_lowercase()),
                "Invalid or duplicate FAT path"
            );
            let m = fs::symlink_metadata(&p)?;
            ensure!(
                m.is_dir() || (m.is_file() && m.nlink() == 1),
                "Links in an installer are unsupported"
            );
            let size = if m.is_dir() { 0 } else { m.len() };
            *total = total.saturating_add(size);
            ensure!(*total <= MAX_INPUT, "Installer is too large");
            items.push(Entry {
                name,
                size,
                dir: m.is_dir(),
            });
            if m.is_dir() {
                walk(root, &p, items, seen, total)?
            }
        }
        Ok(())
    }
    let mut items = vec![];
    walk(root, root, &mut items, &mut HashSet::new(), &mut 0)?;
    items.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(items)
}
fn split(root: &Path, entry: &Entry, progress: &Progress) -> Result<()> {
    let p = root.join(&entry.name);
    let dir = p.parent().unwrap();
    let wim = "wimlib-imagex";
    ensure!(
        crate::system::trusted(wim).is_some(),
        "Install wimlib to split files larger than 4 GiB"
    );
    let work = tempfile::tempdir_in(root.parent().unwrap())?;
    let mut source = p.clone();
    if entry.name.to_ascii_lowercase().ends_with(".esd") {
        progress.set("Converting install.esd for FAT32…", 0.08);
        let mut cmd = sandbox(&input(&p)?, "/input.esd", work.path(), MAX_INPUT)?;
        cmd.args([
            wim,
            "export",
            "/input.esd",
            "all",
            "/out/install.wim",
            "--compress=LZX",
            "--threads=2",
        ]);
        process(
            &mut cmd,
            progress,
            Duration::from_secs(7200),
            "WIM export failed",
        )?;
        source = work.path().join("install.wim");
    }
    progress.set("Splitting install.wim into FAT32 parts…", 0.1);
    let mut cmd = sandbox(&input(&source)?, "/input.wim", dir, FAT_LIMIT)?;
    cmd.args([wim, "split", "/input.wim", "/out/install.swm", "3800"]);
    process(
        &mut cmd,
        progress,
        Duration::from_secs(7200),
        "WIM split failed",
    )?;
    ensure!(dir.join("install.swm").is_file(), "No split image produced");
    fs::remove_file(p)?;
    Ok(())
}
pub(super) fn prepare(
    iso: Installer,
    source: &File,
    root: &Path,
    out: &mut File,
    opts: &Options,
    progress: &Progress,
) -> Result<()> {
    let options = opts.legacy_tpm || opts.offline;
    ensure!(
        !(options && iso.existing_answer),
        "This installer already has a setup answer file"
    );
    require_space(root, iso.size * if iso.split { 3 } else { 2 } + (512 << 20))?;
    let tree = root.join("installer");
    fs::create_dir(&tree)?;
    progress.set("Reading Windows installation files…", 0.03);
    let mut cmd = sandbox(source, "/input.iso", &tree, iso.size)?;
    cmd.args([
        seven()?,
        "x",
        "-bd",
        "-y",
        "-aos",
        "-o/out",
        "-x![BOOT]",
        "/input.iso",
    ]);
    process(
        &mut cmd,
        progress,
        Duration::from_secs(3600),
        "Cannot extract Windows installer",
    )?;
    let files = contents(&tree)?;
    ensure!(
        files.iter().map(|f| f.size).sum::<u64>() == iso.size,
        "Source files changed during extraction"
    );
    if iso.split {
        let entry = files
            .iter()
            .find(|f| {
                f.size > FAT_LIMIT
                    && matches!(
                        f.name.to_ascii_lowercase().as_str(),
                        "sources/install.wim" | "sources/install.esd"
                    )
            })
            .context("Missing install image")?;
        ensure!(
            !files
                .iter()
                .any(|f| f.name.to_ascii_lowercase().ends_with(".swm")),
            "Unexpected pre-existing split image"
        );
        split(&tree, entry, progress)?;
    }
    if options {
        let mut f = File::create_new(tree.join("Autounattend.xml"))?;
        f.write_all(answer(iso.arch, opts).as_bytes())?;
    }
    let entries = contents(&tree)?;
    ensure!(
        entries
            .iter()
            .any(|e| arch(&e.name.to_ascii_lowercase()) == Some(iso.arch) && e.size > 0)
            && entries
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case("sources/boot.wim") && e.size > 0)
            && entries.iter().any(|e| matches!(
                e.name.to_ascii_lowercase().as_str(),
                "sources/install.wim" | "sources/install.esd" | "sources/install.swm"
            ) && e.size > 0),
        "Incomplete Windows installer"
    );
    build(&tree, &entries, out, progress)
}
/// All offsets presented to fatfs are relative to LBA 2048.
struct Partition<'a>(&'a mut File);
impl Seek for Partition<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let pos = match pos {
            SeekFrom::Start(n) => {
                SeekFrom::Start(n.checked_add(OFFSET).ok_or(io::ErrorKind::InvalidInput)?)
            }
            other => other,
        };
        self.0
            .seek(pos)?
            .checked_sub(OFFSET)
            .ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }
}
impl Read for Partition<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl Write for Partition<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
fn build(tree: &Path, entries: &[Entry], out: &mut File, progress: &Progress) -> Result<()> {
    use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions};
    use std::os::unix::fs::FileExt;
    ensure!(
        entries.iter().all(|e| e.size <= FAT_LIMIT),
        "Installer contains a file too large for FAT32"
    );
    let total = entries.iter().map(|v| v.size).sum::<u64>();
    let cluster = if total >= 2200 << 20 { 32768 } else { 4096 };
    let data = entries
        .iter()
        .map(|v| v.size.max(1).next_multiple_of(cluster))
        .sum::<u64>();
    let volume = (data + data / 32 + (32 << 20))
        .max(280 << 20)
        .next_multiple_of(OFFSET);
    require_space(tree, volume)?;
    out.set_len(OFFSET + volume)?;
    let mut mbr = [0u8; 512];
    mbr[446..454].copy_from_slice(&[0x80, 0x20, 0x21, 0x00, 0x0c, 0xfe, 0xff, 0xff]);
    mbr[454..458].copy_from_slice(&2048u32.to_le_bytes());
    mbr[458..462].copy_from_slice(&u32::try_from(volume / 512)?.to_le_bytes());
    mbr[510..].copy_from_slice(&[0x55, 0xaa]);
    out.write_all_at(&mbr, 0)?;
    out.seek(SeekFrom::Start(OFFSET))?;
    fatfs::format_volume(
        &mut fatfs::StdIoWrapper::new(Partition(out)),
        FormatVolumeOptions::new()
            .fat_type(FatType::Fat32)
            .bytes_per_cluster(cluster as u32)
            .sectors_per_track(63)
            .heads(255)
            .volume_label(*b"WINSETUP   "),
    )?;
    for offset in [OFFSET, OFFSET + 6 * 512] {
        out.write_all_at(&2048u32.to_le_bytes(), offset + 28)?
    }
    out.seek(SeekFrom::Start(OFFSET))?;
    let fs = FileSystem::new(Partition(out), FsOptions::new())?;
    ensure!(fs.fat_type() == FatType::Fat32, "Unexpected FAT format");
    {
        let root = fs.root_dir();
        let mut buf = vec![0u8; 1 << 20];
        let mut done = 0u64;
        for e in entries {
            progress.check()?;
            if e.dir {
                root.create_dir(&e.name)?;
                continue;
            }
            let mut dst = root
                .create_file(&e.name)
                .with_context(|| format!("Cannot create {}", e.name))?;
            ensure!(dst.seek(SeekFrom::End(0))? == 0, "FAT name conflict");
            let mut src = input(&tree.join(&e.name))?;
            let mut left = e.size;
            while left > 0 {
                progress.check()?;
                let n = left.min(buf.len() as u64);
                src.read_exact(&mut buf[..n as usize])?;
                dst.write_all(&buf[..n as usize])?;
                left -= n;
                done += n;
                progress.set(
                    format!("Preparing FAT32 · {} / {}", bytes(done), bytes(total)),
                    0.11 + 0.07 * (done as f32 / total.max(1) as f32),
                );
            }
            dst.flush()?;
        }
    }
    fs.stats()?;
    fs.unmount()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_unsafe_iso_entries_and_auto_detect_large_installer() -> Result<()> {
        for path in [
            "../tmp",
            "/root",
            "sub/../abc",
            "a//b",
            "a\\b",
            "c:work",
            "f./bar",
            "file?",
            "filename ",
        ] {
            assert!(!safe(path), "{path}");
        }
        let listing = "Path = EFI/Boot/bootx64.efi\nSize = 100\n\nPath = Sources/Boot.WIM\nSize = 2048\n\nPath = SOURCES/install.wim\nSize = 5100000000\n\n";
        let i = parse(listing)?.unwrap();
        assert!(i.split);
        assert_eq!(i.arch, "amd64");
        assert!(parse(&(listing.to_owned() + listing)).is_err());
        assert!(parse(&listing.replace("EFI/Boot", "..")).is_err());
        assert!(parse("Path = boot.img\nSize = 2000\n")?.is_none());
        let xml = answer(
            i.arch,
            &Options {
                windows: true,
                legacy_tpm: true,
                offline: true,
            },
        );
        let doc = roxmltree::Document::parse(&xml)?;
        assert!(
            doc.descendants()
                .any(|n| n.has_tag_name("HideOnlineAccountScreens"))
        );
        assert!(xml.contains("BypassTPMCheck"));
        for v in [
            "Password",
            "DiskConfiguration",
            "InstallTo",
            "AutoLogon",
            "SecureBoot",
            "ProductKey",
        ] {
            assert!(!xml.contains(v))
        }
        Ok(())
    }
    #[test]
    fn split_helper_creates_readable_swm() -> Result<()> {
        if ["wimlib-imagex", "bwrap"]
            .iter()
            .any(|name| crate::system::trusted(name).is_none())
        {
            return Ok(());
        }
        let tmp = tempfile::tempdir()?;
        let tree = tmp.path().join("installer");
        let source = tmp.path().join("source");
        fs::create_dir_all(tree.join("sources"))?;
        fs::create_dir(&source)?;
        fs::write(source.join("demo"), b"Example file")?;
        let mut cmd = trusted("wimlib-imagex")?;
        let image = tree.join("sources/install.wim");
        cmd.arg("capture")
            .arg(source)
            .arg(&image)
            .args(["Demo", "--compress=none"]);
        let progress = Progress::default();
        process(
            &mut cmd,
            &progress,
            Duration::from_secs(30),
            "Capture WIM fixture",
        )?;
        split(
            &tree,
            &Entry {
                name: "sources/install.wim".into(),
                size: 0,
                dir: false,
            },
            &progress,
        )?;
        assert!(!image.exists());
        let mut cmd = trusted("wimlib-imagex")?;
        cmd.arg("verify").arg(tree.join("sources/install.swm"));
        process(
            &mut cmd,
            &progress,
            Duration::from_secs(30),
            "Verify split image",
        )
    }
    #[test]
    fn installer_is_a_valid_mbr_and_fat_volume() -> Result<()> {
        use std::os::unix::fs::FileExt;
        let tree = tempfile::tempdir()?;
        let root = tree.path();
        fs::create_dir_all(root.join("efi/boot"))?;
        fs::write(root.join("efi/boot/bootx64.efi"), b"Example")?;
        fs::write(root.join("Long file name.txt"), b"Data")?;
        let mut f = tempfile::tempfile()?;
        build(root, &contents(root)?, &mut f, &Progress::default())?;
        let mut mbr = [0; 512];
        f.read_exact_at(&mut mbr, 0)?;
        assert_eq!(mbr[450], 0x0c);
        assert_eq!(mbr[510..], [0x55, 0xaa]);
        assert_eq!(u32::from_le_bytes(mbr[454..458].try_into()?), 2048);
        let mut hidden = [0; 4];
        f.read_exact_at(&mut hidden, OFFSET + 28)?;
        assert_eq!(u32::from_le_bytes(hidden), 2048);
        f.seek(SeekFrom::Start(OFFSET))?;
        let fs = fatfs::FileSystem::new(Partition(&mut f), fatfs::FsOptions::new())?;
        assert_eq!(fs.fat_type(), fatfs::FatType::Fat32);
        let mut data = String::new();
        fs.root_dir()
            .open_file("EFI/BOOT/BOOTX64.EFI")?
            .read_to_string(&mut data)?;
        fs.root_dir()
            .open_file("Long file name.txt")?
            .read_to_string(&mut data)?;
        assert_eq!(data, "ExampleData");
        Ok(())
    }
}
