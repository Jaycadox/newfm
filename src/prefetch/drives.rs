//! Only kernel metadata belongs in a speculative drive check. Don't open
//! block devices, run lsblk, or touch a mount to find out if it's local.
use std::{fs, path::Path};

pub(super) fn fast(dev: &str, kind: &str, source: &str) -> bool {
    let sys = Path::new("/sys");
    if kind == "btrfs" {
        return btrfs(sys, source);
    }
    local(&sys.join("dev/block").join(dev), 0, &mut 32)
}

fn read(path: &Path, field: &str) -> Option<String> {
    Some(
        fs::read_to_string(path.join(field))
            .ok()?
            .trim()
            .to_string(),
    )
}
fn local(path: &Path, depth: usize, left: &mut usize) -> bool {
    if depth > 8 || *left == 0 {
        return false;
    }
    *left -= 1;
    let Ok(dev) = path.canonicalize() else {
        return false;
    };
    let disk = if dev.join("partition").is_file() {
        dev.parent().unwrap_or(&dev)
    } else {
        &dev
    };
    let Some(name) = disk.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with("dm-") || name.starts_with("md") {
        // A dm-crypt or LVM queue can claim to be nonrotational while
        // one of its physical legs isn't. Check every leaf, including
        // mixed cache tiers. Don't assume a multipath or loop target is local.
        if name.starts_with("dm-")
            && !read(disk, "dm/uuid")
                .is_some_and(|id| id.starts_with("CRYPT-") || id.starts_with("LVM-"))
        {
            return false;
        }
        if name.starts_with("md") && read(disk, "md/degraded").as_deref() != Some("0") {
            return false;
        }
        let Ok(children) = fs::read_dir(disk.join("slaves")) else {
            return false;
        };
        let mut found = false;
        for child in children {
            let Ok(child) = child else { return false };
            if !local(&child.path(), depth + 1, left) {
                return false;
            }
            found = true;
        }
        return found;
    }
    if !["nvme", "sd", "mmcblk"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return false;
    }
    if disk.components().any(|part| {
        let part = part.as_os_str().as_encoded_bytes();
        part.starts_with(b"usb")
            || part.starts_with(b"session")
            || part.starts_with(b"nvme-fabrics")
            || part.starts_with(b"rport-")
            || part == b"virtual"
    }) {
        return false;
    }
    if name.starts_with("mmcblk") && read(disk, "device/type").as_deref() != Some("MMC") {
        return false;
    }
    read(disk, "removable").as_deref() == Some("0")
        && read(disk, "queue/rotational").as_deref() == Some("0")
}

fn btrfs(sys: &Path, source: &str) -> bool {
    // Btrfs assigns subvolumes anonymous device numbers, and mountinfo
    // names only one member. Locate that member in the kernel's filesystem
    // inventory, then verify every device in the same filesystem.
    let Some(source) = source.strip_prefix("/dev/") else {
        return false;
    };
    let name = source.strip_prefix("mapper/").unwrap_or(source);
    if name.is_empty() || name.contains('/') {
        return false;
    }
    let Ok(volumes) = fs::read_dir(sys.join("fs/btrfs")) else {
        return false;
    };
    for fs in volumes.flatten().take(128) {
        let root = fs.path();
        let Ok(entries) = std::fs::read_dir(root.join("devices")) else {
            continue;
        };
        let mut matched = false;
        let mut devices = Vec::new();
        for member in entries.take(33) {
            let Ok(member) = member else { return false };
            let path = member.path();
            let leaf = member.file_name();
            matched |= if source.starts_with("mapper/") {
                leaf.as_encoded_bytes().starts_with(b"dm-")
                    && read(&path, "dm/name").as_deref() == Some(name)
            } else {
                leaf == name
            };
            devices.push(path);
        }
        if !matched {
            continue;
        }
        let Ok(info) = std::fs::read_dir(root.join("devinfo")) else {
            return false;
        };
        let mut count = 0;
        for slot in info.take(33) {
            let Ok(slot) = slot else { return false };
            if read(&slot.path(), "missing").as_deref() != Some("0") {
                return false;
            }
            count += 1;
        }
        let mut left = 32;
        return count == devices.len() && devices.iter().all(|p| local(p, 0, &mut left));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io, os::unix::fs::symlink, path::PathBuf};

    fn disk(root: &Path, name: &str, rotating: bool) -> io::Result<PathBuf> {
        let disk = root.join(name);
        fs::create_dir_all(disk.join("queue"))?;
        fs::write(
            disk.join("queue/rotational"),
            if rotating { "1" } else { "0" },
        )?;
        fs::write(disk.join("removable"), "0")?;
        Ok(disk)
    }
    #[test]
    fn all_backing_devices_must_be_internal_ssds() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path();
        let fast = disk(base, "pci/nvme0n1", false)?;
        let partition = fast.join("nvme0n1p2");
        fs::create_dir(&partition)?;
        fs::write(partition.join("partition"), "2")?;
        let slow = disk(base, "pci/sda", true)?;
        let mapped = base.join("virtual/block/dm-0");
        fs::create_dir_all(mapped.join("dm"))?;
        fs::create_dir(mapped.join("slaves"))?;
        fs::write(mapped.join("dm/uuid"), "CRYPT-LUKS2-home")?;
        fs::write(mapped.join("dm/name"), "home")?;
        assert!(!local(&mapped, 0, &mut 32));
        symlink(&partition, mapped.join("slaves/nvme0n1p2"))?;
        assert!(local(&mapped, 0, &mut 32));
        let vol = base.join("fs/btrfs/volume");
        fs::create_dir_all(vol.join("devices"))?;
        fs::create_dir_all(vol.join("devinfo/1"))?;
        fs::write(vol.join("devinfo/1/missing"), "0")?;
        symlink(&mapped, vol.join("devices/dm-0"))?;
        assert!(btrfs(base, "/dev/mapper/home"));
        assert!(btrfs(base, "/dev/dm-0"));
        assert!(!btrfs(base, "/dev/mapper/other"));
        fs::create_dir_all(vol.join("devinfo/2"))?;
        fs::write(vol.join("devinfo/2/missing"), "1")?;
        assert!(!btrfs(base, "/dev/dm-0"));
        symlink(&slow, vol.join("devices/sda"))?;
        fs::write(vol.join("devinfo/2/missing"), "0")?;
        assert!(!btrfs(base, "/dev/dm-0"));
        symlink(&slow, mapped.join("slaves/sda"))?;
        assert!(!local(&mapped, 0, &mut 32));
        fs::remove_file(mapped.join("slaves/sda"))?;
        for name in [
            "usb1/sdb",
            "session5/sdc",
            "nvme-fabrics/nvme1n1",
            "virtual/block/loop0",
            "pci/mmcblk1",
            "rport-2:1/sdd",
        ] {
            let path = disk(base, name, false)?;
            symlink(path, mapped.join("slaves/unknown"))?;
            assert!(!local(&mapped, 0, &mut 32), "{name}");
            fs::remove_file(mapped.join("slaves/unknown"))?;
        }
        fs::write(mapped.join("dm/uuid"), "mpath-0")?;
        assert!(!local(&mapped, 0, &mut 32));
        Ok(())
    }
}
