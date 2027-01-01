//! Match only identifiers already reported by the kernel or udev.
//! Never resolve user-provided mount specifications or open block devices.
use super::property;
use std::{fs, io::Read, os::unix::fs::OpenOptionsExt};

#[derive(Default)]
pub(super) struct Reserved(Vec<String>);

impl Reserved {
    pub(super) fn read() -> Self {
        let mut out = Self::default();
        for (path, column) in [("/etc/fstab", 0), ("/etc/crypttab", 1)] {
            let Ok(file) = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
                .open(path)
            else {
                continue;
            };
            if !file.metadata().is_ok_and(|meta| meta.is_file()) {
                continue;
            }
            let mut data = Vec::new();
            if file.take(1 << 20).read_to_end(&mut data).is_ok() {
                out.extend(&String::from_utf8_lossy(&data), column);
            }
        }
        out
    }
    fn extend(&mut self, config: &str, column: usize) {
        for line in config
            .lines()
            .map(str::trim_start)
            .filter(|s| !s.starts_with('#'))
        {
            let Some(spec) = line.split_ascii_whitespace().nth(column) else {
                continue;
            };
            if spec.starts_with("/dev/") || spec.contains('=') {
                self.0.push(crate::storage::decoded(spec));
            }
        }
    }
    pub(super) fn contains(&self, name: &str, data: &str) -> bool {
        let aliases = [
            ("UUID", "ID_FS_UUID"),
            ("PARTUUID", "ID_PART_ENTRY_UUID"),
            ("LABEL", "ID_FS_LABEL"),
            ("PARTLABEL", "ID_PART_ENTRY_NAME"),
        ]
        .map(|(key, prop)| (key, property(data, prop)));
        self.0.iter().any(|spec| {
            if let Some(path) = spec.strip_prefix("/dev/") {
                return path == name || data.lines().any(|s| s.strip_prefix("S:") == Some(path));
            }
            let Some((kind, value)) = spec.split_once('=') else {
                return false;
            };
            let value = value.trim_matches(['\'', '"']);
            !value.is_empty()
                && aliases
                    .iter()
                    .any(|&(key, id)| kind == key && id.eq_ignore_ascii_case(value))
        })
    }
}

pub(super) fn bridge(record: &str) -> bool {
    // Some UAS/SATA enclosures set the removable bit even with an HDD or
    // SSD inside. Treat a positive identification as a fixed disk.
    if ["ID_DRIVE_THUMB", "ID_DRIVE_FLASH_SD", "ID_DRIVE_FLASH_MMC"]
        .iter()
        .any(|k| property(record, k) == "1")
    {
        return false;
    }
    property(record, "ID_ATA") == "1"
        || property(record, "ID_USB_DRIVER") == "uas"
        || ["ID_MODEL", "ID_MODEL_FROM_DATABASE"].iter().any(|field| {
            property(record, field)
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .any(|s| {
                    ["HDD", "SSD", "SATA", "NVME"]
                        .iter()
                        .any(|k| s.eq_ignore_ascii_case(k))
                })
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configured_even_without_a_mount() {
        let mut refs = Reserved::default();
        refs.extend("  # /dev/sdb1 /data ext4 defaults\n/dev/sdb10 /data ext4 defaults\nUUID=\"a1b2-c3\" /other auto\nLABEL=Work\\040Disk /work auto\n/dev/disk/by-id/usb-111 /a auto\nPARTUUID=abc /c auto\n",0);
        refs.extend("Documents UUID=55dd none luks\n", 1);
        assert!(!refs.contains("sdb1", ""));
        assert!(refs.contains("sdb10", ""));
        for text in [
            "E:ID_FS_UUID=A1B2-C3",
            "E:ID_PART_ENTRY_UUID=abc",
            "E:ID_FS_LABEL=Work Disk",
            "S:disk/by-id/usb-111",
            "E:ID_FS_UUID=55DD",
        ] {
            assert!(refs.contains("sdc", text), "{text}");
        }
        assert!(!refs.contains("sdc", "E:ID_FS_LABEL=Disk\nE:ID_FS_UUID=abc"));
    }
    #[test]
    fn removable_storage_bridges_still_require_the_override() {
        assert!(bridge("E:ID_MODEL=External_SSD"));
        assert!(bridge("E:ID_ATA=1"));
        assert!(bridge("E:ID_USB_DRIVER=uas"));
        assert!(!bridge("E:ID_USB_DRIVER=uas\nE:ID_DRIVE_FLASH_SD=1"));
        assert!(!bridge("E:ID_MODEL=USB_Disk_3.0\nE:ID_BUS=usb"));
    }
}
