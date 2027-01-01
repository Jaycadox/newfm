//! Discover only physical, whole-device targets. The UI holds this specific
//! snapshot, never an index into a list that can change under the pointer.
mod guards;
use super::*;
use gio::{
    glib::{
        Variant,
        variant::{Handle, ToVariant},
    },
    prelude::*,
};
use std::{
    collections::HashMap,
    os::{fd::AsRawFd, unix::fs::FileTypeExt},
};

// A partition table can be rewritten without a replug or diskseq change.
// Sysfs start/size are always in 512-byte sectors, including on 4Kn media.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Layout {
    start: u64,
    sectors: u64,
    part_id: String,
    part_type: String,
    table_id: String,
    table_type: String,
}
impl Layout {
    fn read(path: &Path, data: &str, partition: bool) -> Result<Self> {
        let sectors = read(path, "size")
            .parse::<u64>()
            .context("Missing device capacity")?;
        let start = if partition {
            let start = read(path, "start")
                .parse::<u64>()
                .context("Missing partition offset")?;
            ensure!(
                sectors > 0 && start.checked_add(sectors).is_some(),
                "Invalid partition geometry"
            );
            start
        } else {
            0
        };
        Ok(Self {
            start,
            sectors,
            part_id: property(data, "ID_PART_ENTRY_UUID").into(),
            part_type: property(data, "ID_PART_ENTRY_TYPE").into(),
            table_id: property(data, "ID_PART_TABLE_UUID").into(),
            table_type: property(data, "ID_PART_TABLE_TYPE").into(),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Node {
    layout: Layout,
    name: String,
    number: u64,
    fs: String,
    label: String,
    uuid: String,
    sensitive: bool,
    configured: bool,
    known: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub model: String,
    pub serial: String,
    pub size: u64,
    pub kind: &'static str,
    pub sector: u64,
    pub warning: String,
    pub optical: bool,
    pub mounts: Vec<(String, PathBuf)>,
    nodes: Vec<Node>,
    seq: u64,
    sys: PathBuf,
}
struct Live {
    mounts: String,
    swaps: String,
    reserved: guards::Reserved,
}
impl Live {
    fn read() -> Result<Self> {
        let mounts = fs::read_to_string("/proc/self/mountinfo")?;
        let swaps = fs::read_to_string("/proc/swaps")?;
        ensure!(
            mounts
                .lines()
                .any(|l| l.split_whitespace().nth(4) == Some("/"))
                && swaps.starts_with("Filename"),
            "Cannot verify system volumes"
        );
        Ok(Self {
            mounts,
            swaps,
            reserved: guards::Reserved::read(),
        })
    }
    fn check(&self, nodes: &[Node]) -> Result<Vec<(String, PathBuf)>> {
        let mut found = vec![];
        for row in self.mounts.lines() {
            let (left, right) = row.split_once(" - ").context("Invalid mount record")?;
            let mut cols = left.split_ascii_whitespace();
            let id = number(cols.nth(2).context("Missing device number")?)?;
            let dir = cols.nth(1).context("Missing mount point")?;
            // btrfs subvolumes can have anonymous st_dev identities.
            let source = right
                .split_ascii_whitespace()
                .nth(1)
                .unwrap_or_default()
                .strip_prefix("/dev/");
            if let Some(node) = nodes
                .iter()
                .find(|n| n.number == id || Some(n.name.as_str()) == source)
            {
                let p = PathBuf::from(crate::storage::decoded(dir));
                ensure!(
                    safe_mount(&p) && !crate::files::home().starts_with(&p),
                    "Protected system mount"
                );
                ensure!(
                    found.iter().all(|(n, _)| n != &node.name),
                    "Multiple mounts of the same filesystem"
                );
                found.push((node.name.clone(), p))
            }
        }
        for row in self.swaps.lines().skip(1) {
            let path = crate::storage::decoded(
                row.split_ascii_whitespace()
                    .next()
                    .context("Unknown swap location")?,
            );
            let path = Path::new(&path);
            ensure!(
                !nodes
                    .iter()
                    .any(|n| path == Path::new("/dev").join(&n.name))
                    && !found.iter().any(|(_, p)| path.starts_with(p)),
                "Active swap on this disk"
            );
        }
        found.sort();
        Ok(found)
    }
}
fn safe_mount(p: &Path) -> bool {
    ["/run/media", "/media", "/mnt"]
        .iter()
        .any(|root| p.starts_with(root))
}
fn number(s: &str) -> Result<u64> {
    let (ma, mi) = s.trim().split_once(':').context("Unknown block identity")?;
    Ok(libc::makedev(ma.parse()?, mi.parse()?))
}
fn read(p: &Path, name: &str) -> String {
    fs::read_to_string(p.join(name))
        .unwrap_or_default()
        .trim()
        .to_owned()
}
fn property<'a>(record: &'a str, key: &str) -> &'a str {
    record
        .lines()
        .filter_map(|l| l.strip_prefix("E:")?.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
        .unwrap_or("")
}
fn node(path: &Path, reserved: &guards::Reserved, partition: bool) -> Result<(Node, String)> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing device name")?
        .to_owned();
    ensure!(
        name.bytes().all(|c| c.is_ascii_alphanumeric()),
        "Unsupported disk"
    );
    ensure!(
        fs::read_dir(path.join("holders"))?.next().is_none(),
        "Active device mapping"
    );
    let dev = read(path, "dev");
    let id = number(&dev)?;
    let meta = fs::symlink_metadata(Path::new("/dev").join(&name))?;
    ensure!(
        meta.file_type().is_block_device() && meta.rdev() == id,
        "Device has changed"
    );
    let data = fs::read_to_string(format!("/run/udev/data/b{dev}")).unwrap_or_default();
    Ok((
        Node {
            layout: Layout::read(path, &data, partition)?,
            configured: reserved.contains(&name, &data),
            known: data.lines().any(|s| s.starts_with("E:")),
            name,
            number: id,
            fs: property(&data, "ID_FS_TYPE").into(),
            label: property(&data, "ID_FS_LABEL").into(),
            uuid: property(&data, "ID_FS_UUID").into(),
            sensitive: sensitive_partition(&data),
        },
        data,
    ))
}
fn sensitive_partition(data: &str) -> bool {
    let kind = property(data, "ID_PART_ENTRY_TYPE").to_ascii_lowercase();
    // System, recovery, swap, RAID, LVM, home, root and extended boot
    // partitions can be unlabeled or contain an unrecognized filesystem.
    matches!(
        kind.as_str(),
        "0xef"
            | "0x27"
            | "0x82"
            | "0x8e"
            | "0xfd"
            | "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
            | "21686148-6449-6e6f-744e-656564454649"
            | "e3c9e316-0b5c-4db8-817d-f92df00215ae"
            | "de94bba4-06d1-4d40-a16a-bfd50179d6ac"
            | "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f"
            | "a19d880f-05fc-4d3b-a006-743f0f84911e"
            | "e6d6d379-f507-44c2-a23c-238f2a3df928"
            | "933ac7e1-2eb4-4f13-b844-0e14e2aef915"
            | "4f68bce3-e8cd-4db1-96e7-fbcaf984b709"
            | "b921b045-1df0-41c3-af44-4c6f280d3fae"
            | "bc13c2ff-59e6-4262-a352-b275fd6f7172"
    ) || matches!(
        property(data, "ID_PART_ENTRY_NAME")
            .to_ascii_lowercase()
            .as_str(),
        "efi system partition"
            | "microsoft reserved partition"
            | "windows recovery environment"
            | "bios boot partition"
            | "linux root"
            | "linux home"
    )
}
fn reason(size: u64, kind: &str, removable: bool, protected: bool) -> &'static str {
    if protected {
        "Contains system, encrypted, swap or volume manager data"
    } else if size > 512_000_000_000 {
        "This drive is larger than 512 GB"
    } else if !removable || kind == "Fixed disk" {
        "Fixed disk. It may contain an operating system or personal files."
    } else {
        ""
    }
}
fn eligible_name(s: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    s.strip_prefix("sd")
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_lowercase()))
        || s.strip_prefix("mmcblk").is_some_and(digits)
        || s.strip_prefix("sr").is_some_and(digits)
        || s.strip_prefix("nvme")
            .and_then(|n| n.split_once('n'))
            .is_some_and(|(a, b)| digits(a) && digits(b))
}
impl Device {
    fn probe(sys: PathBuf, live: &Live) -> Result<Self> {
        let name = sys
            .file_name()
            .and_then(|v| v.to_str())
            .context("Invalid disk name")?
            .to_string();
        ensure!(
            eligible_name(&name)
                && !sys.join("partition").exists()
                && sys.starts_with("/sys/devices")
                && !sys.starts_with("/sys/devices/virtual")
                && !sys.components().any(|c| {
                    let val = c.as_os_str().as_encoded_bytes();
                    val.starts_with(b"session") || val.starts_with(b"nvme-fabrics")
                }),
            "Unsupported disk"
        );
        let optical = name.starts_with("sr");
        let seq = read(&sys, "diskseq")
            .parse::<u64>()
            .context("No kernel disk sequence")?;
        ensure!(seq > 0, "Unidentified disk");
        let usb = sys
            .components()
            .any(|p| p.as_os_str().to_str().is_some_and(|s| s.starts_with("usb")));
        let sd = name.starts_with("mmcblk") && read(&sys, "device/type") == "SD";
        let removable = read(&sys, "removable") == "1";
        let allow = crate::activation::allow_fixed_disks();
        ensure!(
            optical || sd || allow || (usb && removable),
            "Fixed disk hidden"
        );
        let sector = read(&sys, "queue/logical_block_size").parse()?;
        ensure!(matches!(sector, 512 | 2048 | 4096), "Unknown sector size");
        let (disk, data) = node(&sys, &live.reserved, false)?;
        let size = disk
            .layout
            .sectors
            .checked_mul(512)
            .context("Invalid capacity")?;
        let mut nodes = vec![disk];
        let kind = if optical {
            ensure!(
                read(&sys, "device/type") == "5"
                    && property(&data, "ID_CDROM_MEDIA_STATE") == "blank"
                    && [
                        "ID_CDROM_MEDIA_CD_R",
                        "ID_CDROM_MEDIA_DVD_R",
                        "ID_CDROM_MEDIA_DVD_PLUS_R",
                        "ID_CDROM_MEDIA_DVD_PLUS_R_DL",
                        "ID_CDROM_MEDIA_BD_R"
                    ]
                    .iter()
                    .any(|k| property(&data, k) == "1"),
                "Insert a blank recordable disc"
            );
            "Blank disc"
        } else {
            ensure!(
                read(&sys, "ro") == "0" && size > 0 && sector != 2048,
                "Read-only or empty disk"
            );
            for entry in fs::read_dir(&sys)? {
                let p = entry?.path();
                if p.join("partition").is_file() {
                    let partition = node(&p, &live.reserved, true)?.0;
                    ensure!(
                        partition.layout.start + partition.layout.sectors
                            <= nodes[0].layout.sectors,
                        "Partition exceeds disk capacity"
                    );
                    nodes.push(partition)
                }
            }
            nodes[1..].sort_by(|a, b| a.name.cmp(&b.name));
            if sd || (usb && property(&data, "ID_DRIVE_FLASH_SD") == "1") {
                "SD card"
            } else if usb {
                "USB"
            } else {
                "Fixed disk"
            }
        };
        let protected = nodes.iter().any(|n| {
            n.sensitive
                || matches!(
                    n.fs.as_str(),
                    "LVM2_member"
                        | "linux_raid_member"
                        | "crypto_LUKS"
                        | "BitLocker"
                        | "swap"
                        | "zfs_member"
                )
                || matches!(
                    n.label.to_ascii_lowercase().as_str(),
                    "system" | "recovery" | "windows" | "home" | "root" | "boot" | "efi"
                )
        });
        let warning = if optical {
            ""
        } else if nodes.iter().any(|n| n.configured) {
            "This drive is referenced in fstab or crypttab"
        } else if nodes.iter().any(|n| !n.known) {
            "Drive or partition information is incomplete"
        } else if kind == "USB" && guards::bridge(&data) {
            "This USB drive may be an external SSD or hard drive"
        } else {
            reason(size, kind, removable || sd, protected)
        };
        let mounts = live.check(&nodes)?;
        for n in &nodes {
            // A btrfs member can be active even when mountinfo names
            // another member and reports an anonymous device number.
            if n.fs == "btrfs"
                && n.uuid.len() == 36
                && n.uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            {
                let devices = Path::new("/sys/fs/btrfs")
                    .join(n.uuid.to_ascii_lowercase())
                    .join("devices");
                if devices.try_exists()? {
                    ensure!(
                        mounts.iter().any(|(name, _)| name == &n.name)
                            && fs::read_dir(devices)?.count() == 1,
                        "Active multi-device or system Btrfs volume"
                    );
                }
            }
        }
        ensure!(
            warning.is_empty() || (allow && mounts.is_empty()),
            "Restricted drive"
        );
        ensure!(!optical || mounts.is_empty(), "Disc mounted");
        let model = read(&sys, "device/model");
        let model = if model.is_empty() {
            property(&data, "ID_MODEL").replace('_', " ")
        } else {
            model
        };
        let serial = property(&data, "ID_SERIAL_SHORT").to_owned();
        Ok(Self {
            model: if model.is_empty() { kind.into() } else { model },
            serial,
            name,
            size,
            sector,
            seq,
            kind,
            sys,
            nodes,
            optical,
            mounts,
            warning: warning.into(),
        })
    }
    pub fn list() -> Result<Vec<Self>> {
        #[cfg(feature = "ui-test")]
        if std::env::var_os("NEWFM_TEST_DRIVES").is_some() {
            if crate::files::home().join("unplugged").exists() {
                return Ok(vec![]);
            }
            // This ID can never be an eligible Linux device name. Revalidation
            // fails unconditionally, even if the confirmation was correct.
            let seq = if crate::files::home().join("replug").exists() {
                2
            } else {
                1
            };
            return Ok(vec![Self {
                name: "test-usb".into(),
                model: "Simulated USB".into(),
                serial: format!("fixture-{seq}"),
                size: 32_000_000_000,
                kind: "USB",
                sector: 512,
                warning: String::new(),
                optical: false,
                mounts: vec![("test-usb1".into(), "/run/media/test/Photos".into())],
                nodes: vec![Node {
                    layout: Layout {
                        start: if crate::files::home().join("repartition").exists() {
                            4096
                        } else {
                            2048
                        },
                        sectors: 32768,
                        ..Default::default()
                    },
                    name: "test-usb1".into(),
                    number: 0,
                    fs: "vfat".into(),
                    label: "PHOTOS".into(),
                    uuid: String::new(),
                    sensitive: false,
                    configured: false,
                    known: true,
                }],
                seq,
                sys: PathBuf::new(),
            }]);
        }
        let live = Live::read()?;
        let mut devices = vec![];
        for d in fs::read_dir("/sys/block")?.flatten() {
            if let Ok(path) = d.path().canonicalize()
                && let Ok(device) = Self::probe(path, &live)
            {
                devices.push(device)
            }
        }
        devices.sort_by(|a, b| (&a.warning, &a.name).cmp(&(&b.warning, &b.name)));
        Ok(devices)
    }
    pub fn for_node(path: &str) -> Option<Self> {
        #[cfg(feature = "ui-test")]
        if std::env::var_os("NEWFM_TEST_DRIVES").is_some() {
            return (path == "/dev/test-usb1")
                .then(|| Self::list().ok()?.pop())
                .flatten();
        }
        let name = path.strip_prefix("/dev/")?;
        if !name.bytes().all(|ch| ch.is_ascii_alphanumeric()) {
            return None;
        }
        let mut sys = Path::new("/sys/class/block")
            .join(name)
            .canonicalize()
            .ok()?;
        if sys.join("partition").is_file() {
            sys.pop();
        }
        Self::probe(sys, &Live::read().ok()?)
            .ok()
            .filter(|v| v.nodes.iter().any(|n| n.name == name))
    }
    pub fn path(&self) -> String {
        format!("/dev/{}", self.name)
    }
    pub fn details(&self) -> String {
        let mut parts: Vec<_> = self
            .nodes
            .iter()
            .skip(usize::from(self.nodes.len() > 1))
            .map(|n| {
                format!("{}  {} {}", n.name, n.label, n.fs)
                    .trim()
                    .to_owned()
            })
            .collect();
        parts.extend(self.mounts.iter().map(|(_, p)| p.display().to_string()));
        parts.join(", ")
    }
    pub fn phrase(&self) -> String {
        if self.optical {
            format!("BURN {}", self.name)
        } else if self.warning.is_empty() {
            format!("ERASE {}", self.name)
        } else {
            format!("ERASE ENTIRE {}", self.path())
        }
    }
    pub(super) fn accepts(&self, source: &File) -> Result<()> {
        let dev = source.metadata()?.dev();
        ensure!(
            !self.nodes.iter().any(|n| n.number == dev),
            "Source is on the target disk"
        );
        // Also cover multi-device and anonymous filesystems.
        let location = fs::read_link(format!("/proc/self/fd/{}", source.as_raw_fd()))?;
        ensure!(
            !self.mounts.iter().any(|(_, p)| location.starts_with(p)),
            "Source is on the target disk"
        );
        Ok(())
    }
    pub(super) fn recheck(&self) -> Result<()> {
        ensure!(
            eligible_name(&self.name) && !self.nodes.is_empty(),
            "Invalid device"
        );
        let sys = Path::new("/sys/block").join(&self.name).canonicalize()?;
        let actual = Self::probe(sys, &Live::read()?).context("Rechecking drive")?;
        ensure!(
            &actual == self,
            "The drive or its partitions changed. Review them again."
        );
        Ok(())
    }
    pub(super) fn unmount(&self, progress: &Progress) -> Result<Self> {
        let mut current = self.clone();
        current.recheck()?;
        while let Some((name, _)) = current
            .mounts
            .iter()
            .max_by_key(|(_, p)| p.components().count())
            .cloned()
        {
            progress.check()?;
            progress.set(format!("Unmounting /dev/{name}…"), 0.19);
            let (bus, path) = connection(&name)?;
            let options = HashMap::<String, Variant>::new();
            bus.call_sync(
                Some(UDISKS),
                &path,
                "org.freedesktop.UDisks2.Filesystem",
                "Unmount",
                Some(&(options,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                120_000,
                gio::Cancellable::NONE,
            )
            .context("Could not unmount the drive. Close open files and try again.")?;
            current.mounts.retain(|(n, _)| n != &name);
            current.recheck()?;
        }
        Ok(current)
    }
    pub(super) fn exclusive(&self) -> Result<File> {
        ensure!(
            !self.optical && self.mounts.is_empty(),
            "Drive is not ready"
        );
        self.recheck()?;
        let (bus, path) = connection(&self.name)?;
        let opts = HashMap::from([("flags", (libc::O_EXCL | libc::O_CLOEXEC).to_variant())]);
        let (reply, list) = bus
            .call_with_unix_fd_list_sync(
                Some(UDISKS),
                &path,
                BLOCK,
                "OpenDevice",
                Some(&("rw", opts).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                120_000,
                None::<&gio::UnixFDList>,
                gio::Cancellable::NONE,
            )
            .context("Unable to get exclusive access via UDisks")?;
        let (Handle(idx),) = reply.get::<(Handle,)>().context("No device handle")?;
        let f = File::from(list.context("Missing descriptor")?.get(idx)?);
        let meta = f.metadata()?;
        ensure!(
            meta.file_type().is_block_device() && meta.rdev() == self.nodes[0].number,
            "Drive identity changed"
        );
        // Query the open *descriptor*, independent of the name in /dev.
        ensure!(
            ioctl_u64(&f, BLKGETSIZE64)? == self.size
                && ioctl_u64(&f, BLKGETDISKSEQ)? == self.seq
                && u64::from(ioctl_u32(&f, BLKSSZGET)?) == self.sector
                && ioctl_u32(&f, BLKROGET)? == 0,
            "Disk changed during authorization"
        );
        self.recheck()?;
        Ok(f)
    }
    pub(super) fn check_disc(&self, file: &File) -> Result<()> {
        let meta = file.metadata()?;
        ensure!(
            self.optical
                && meta.file_type().is_block_device()
                && meta.rdev() == self.nodes[0].number
                && self.sys == Path::new("/sys/block").join(&self.name).canonicalize()?,
            "Optical drive changed"
        );
        Ok(())
    }
    pub(super) fn rescan(&self) -> Result<()> {
        // The newly written partition map is expected to differ. Only
        // request a rescan if the kernel still identifies the same disk.
        ensure!(
            self.sys == Path::new("/sys/block").join(&self.name).canonicalize()?
                && read(&self.sys, "diskseq").parse::<u64>()? == self.seq,
            "Drive was replaced"
        );
        let (bus, path) = connection(&self.name)?;
        let opts = HashMap::<String, Variant>::new();
        bus.call_sync(
            Some(UDISKS),
            &path,
            BLOCK,
            "Rescan",
            Some(&(opts,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            15000,
            gio::Cancellable::NONE,
        )?;
        Ok(())
    }
}
const UDISKS: &str = "org.freedesktop.UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
fn connection(name: &str) -> Result<(gio::DBusConnection, String)> {
    Ok((
        gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)?,
        format!("/org/freedesktop/UDisks2/block_devices/{name}"),
    ))
}
const BLKGETSIZE64: libc::c_ulong = 0x80081272;
const BLKGETDISKSEQ: libc::c_ulong = 0x80081280;
const BLKSSZGET: libc::c_ulong = 0x1268;
const BLKROGET: libc::c_ulong = 0x125e;
fn ioctl_u32(file: &File, request: libc::c_ulong) -> Result<u32> {
    let mut n = 0u32;
    // SAFETY: BLKSSZGET and BLKROGET write one int to the supplied pointer.
    ensure!(
        matches!(request, BLKSSZGET | BLKROGET),
        "Unknown geometry query"
    );
    if unsafe { libc::ioctl(file.as_raw_fd(), request, &mut n) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(n)
}
fn ioctl_u64(file: &File, request: libc::c_ulong) -> Result<u64> {
    ensure!(
        matches!(request, BLKGETSIZE64 | BLKGETDISKSEQ),
        "Unknown geometry query"
    );
    let mut n = 0u64;
    // SAFETY: both BLKGETSIZE64 and BLKGETDISKSEQ return a single u64.
    if unsafe { libc::ioctl(file.as_raw_fd(), request, &mut n) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(n)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_changes_require_a_new_review() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        fs::write(path.join("size"), "100000")?;
        fs::write(path.join("start"), "2048")?;
        let data = "E:ID_PART_ENTRY_UUID=one\nE:ID_PART_ENTRY_TYPE=0xc\nE:ID_PART_TABLE_UUID=42";
        let before = Layout::read(path, data, true)?;
        for (field, new) in [("one", "other"), ("0xc", "0x7"), ("42", "84")] {
            assert_ne!(before, Layout::read(path, &data.replace(field, new), true)?);
        }
        fs::write(path.join("start"), "4096")?;
        assert_ne!(before, Layout::read(path, data, true)?);
        fs::write(path.join("start"), "2048")?;
        fs::write(path.join("size"), "99999")?;
        assert_ne!(before, Layout::read(path, data, true)?);
        fs::write(path.join("size"), u64::MAX.to_string())?;
        assert!(Layout::read(path, data, true).is_err());
        fs::remove_file(path.join("start"))?;
        assert!(Layout::read(path, data, true).is_err());
        Ok(())
    }
    #[test]
    fn filters_and_gates() {
        for bad in [
            "sda1",
            "nvme0n1p5",
            "mmcblk0boot0",
            "mmcblk0p1",
            "loop0",
            "md0",
            "dm-1",
            "vda",
            "../sda",
            "zram0",
            "sr",
        ] {
            assert!(!eligible_name(bad), "{bad}")
        }
        for ok in ["sdb", "sdac", "sr1", "mmcblk12", "nvme11n1"] {
            assert!(eligible_name(ok), "{ok}")
        }
        assert!(sensitive_partition(
            "E:ID_PART_ENTRY_TYPE=C12A7328-F81F-11D2-BA4B-00A0C93EC93B"
        ));
        assert!(sensitive_partition(
            "E:ID_PART_ENTRY_NAME=Windows Recovery Environment"
        ));
        assert!(!sensitive_partition("E:ID_PART_ENTRY_TYPE=0xc"));
        assert!(reason(8 << 30, "USB", true, false).is_empty());
        assert!(!reason(8 << 30, "USB", false, false).is_empty());
        assert!(!reason(8 << 30, "Fixed disk", true, false).is_empty());
        assert!(!reason(1 << 40, "USB", true, false).is_empty());
        assert!(!reason(8 << 30, "SD card", true, true).is_empty());
    }
    #[test]
    fn live_system_disks_are_never_targets() {
        let node = Node {
            layout: Default::default(),
            name: "sdb5".into(),
            number: number("8:21").unwrap(),
            label: String::new(),
            fs: "ext4".into(),
            uuid: String::new(),
            sensitive: false,
            configured: false,
            known: true,
        };
        let live = |p: &str, dev: &str, swap: &str| {
            Live {
                mounts: format!("324 3 {dev} / {p} rw - ext4 /dev/sdb5 rw"),
                swaps: format!("Filename\tType\n{swap} partition"),
                reserved: Default::default(),
            }
            .check(std::slice::from_ref(&node))
        };
        for p in [
            "/",
            "/boot",
            "/boot/efi",
            "/usr",
            "/home",
            "/var/log",
            "/store",
            "/root",
            "/etc",
        ] {
            assert!(live(p, "8:21", "/dev/sda").is_err());
            assert!(live(p, "0:34", "/dev/sda").is_err())
        }
        assert!(live("/mnt/ext", "8:21", "/dev/sdb5").is_err());
        assert!(live("/mnt/ext", "8:21", "/mnt/ext/swap").is_err());
        assert_eq!(
            live("/run/media/test/My\\040USB", "8:21", "/dev/zram0").unwrap()[0].1,
            Path::new("/run/media/test/My USB")
        );
    }
}
