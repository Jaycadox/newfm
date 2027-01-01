//! Identity comes from the kernel mount table and udev, without opening
//! the drive. Never persist a remote URI, username, mount options or password.
use super::*;
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, StatxFlags},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub root: PathBuf,
    pub key: String,
    pub network: bool,
    id: u64,
}
pub(crate) fn network(fs: &str, source: &str) -> bool {
    matches!(
        fs,
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "smbfs"
            | "9p"
            | "ceph"
            | "davfs"
            | "fuse.sshfs"
            | "fuse.rclone"
            | "fuse.davfs"
            | "fuse.smbnetfs"
            | "glusterfs"
            | "fuse.davfs2"
            | "fuse.s3fs"
            | "fuse.goofys"
            | "afs"
    ) || source.starts_with("//")
}
fn stable_device(dev: &str, source: &str, id: u64) -> Option<String> {
    // Some udev installations identify a partition by PARTUUID only.
    if dev.bytes().all(|c| c.is_ascii_digit() || c == b':')
        && let Ok(data) = fs::read_to_string(format!("/run/udev/data/b{dev}"))
    {
        for prefix in ["E:ID_FS_UUID=", "E:ID_PART_ENTRY_UUID=", "E:DM_UUID="] {
            if let Some(uuid) = data.lines().find_map(|s| s.strip_prefix(prefix))
                && !uuid.is_empty()
            {
                return Some(format!("{prefix}{uuid}"));
            }
        }
    }
    // Btrfs subvolumes can have an anonymous major:minor. Consult only
    // symlinks in /dev, never read a superblock just to populate a menu.
    if source.starts_with("/dev/")
        && !source.contains("..")
        && let Ok(node) = fs::canonicalize(source)
        && let Ok(links) = fs::read_dir("/dev/disk/by-uuid")
    {
        for link in links.flatten().take(512) {
            if fs::canonicalize(link.path()).is_ok_and(|p| p == node) {
                return Some(format!(
                    "E:ID_FS_UUID={}",
                    link.file_name().to_string_lossy()
                ));
            }
        }
    }
    // No permanent device ID. A later boot or replacement mount must
    // require fresh consent, even if /dev/sdX and its mountpoint match.
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("session:{boot}:{dev}:{id}:{source}"))
}
impl Target {
    #[cfg(test)]
    pub(super) fn for_test(root: PathBuf) -> Self {
        Self {
            root,
            key: String::new(),
            id: 0,
            network: true,
        }
    }
    fn new(
        path: &Path,
        fs: &str,
        sub: &str,
        identity: &str,
        network: bool,
        id: u64,
    ) -> Option<Self> {
        if !path.is_absolute()
            || !path.starts_with(system_root())
            || path.to_str().is_none()
            || path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
        {
            return None;
        }
        let mut hash = blake3::Hasher::new();
        for part in [
            path.as_os_str().as_bytes(),
            fs.as_bytes(),
            sub.as_bytes(),
            identity.as_bytes(),
        ] {
            hash.update(part);
            hash.update(&[0]);
        }
        Some(Self {
            root: path.to_owned(),
            key: hash.finalize().to_hex().to_string(),
            network,
            id,
        })
    }
    pub fn detect(path: &Path, table: &str) -> Option<Self> {
        if !path.starts_with(system_root()) {
            return None;
        }
        #[cfg(feature = "ui-test")]
        if let Some(t) = Self::fixture().filter(|t| t.root == path) {
            return Some(t);
        }
        let mut target = None;
        for line in table.lines() {
            let Some((left, right)) = line.split_once(" - ") else {
                continue;
            };
            let mut a = left.split_ascii_whitespace();
            let Some(id) = a.next().and_then(|n| n.parse().ok()) else {
                continue;
            };
            let (Some(dev), Some(sub), Some(mount)) = (a.nth(1), a.next(), a.next()) else {
                continue;
            };
            let mut b = right.split_ascii_whitespace();
            let (Some(kind), Some(source)) = (b.next(), b.next()) else {
                continue;
            };
            let root = PathBuf::from(crate::storage::decoded(mount));
            // GVfs exposes one FUSE mount for all shares. A saved
            // connection may target a subfolder. Keep consent scoped to it.
            let gvfs = kind == "fuse.gvfsd-fuse" && path != root && path.starts_with(&root);
            if !gvfs && path != root {
                continue;
            }
            if target.is_some() {
                return None;
            } // stacked mounts are ambiguous
            let remote = gvfs || network(kind, source);
            let identity = if remote {
                if source.is_empty() {
                    return None;
                }
                source.to_owned()
            } else {
                if !source.starts_with("/dev/")
                    || !matches!(
                        kind,
                        "ext2"
                            | "ext3"
                            | "ext4"
                            | "xfs"
                            | "btrfs"
                            | "f2fs"
                            | "vfat"
                            | "exfat"
                            | "ntfs"
                            | "ntfs3"
                            | "fuseblk"
                            | "bcachefs"
                            | "hfsplus"
                            | "udf"
                            | "iso9660"
                    )
                    || crate::prefetch::fast_drive(dev, kind, source)
                {
                    return None;
                }
                stable_device(dev, &crate::storage::decoded(source), id)?
            };
            target = Self::new(path, kind, sub, &identity, remote, id);
        }
        target
    }
    pub(super) fn current(&self) -> Option<Self> {
        let table = fs::read_to_string("/proc/self/mountinfo").ok()?;
        Self::detect(&self.root, &table)
            .filter(|now| now.key == self.key && now.network == self.network)
    }
    pub(super) fn pin(&self) -> Result<OwnedFd> {
        let now = self.current().context("Waiting for the same volume")?;
        let fd = rfs::openat2(
            rfs::CWD,
            &now.root,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        let st = rfs::statx(
            &fd,
            "",
            AtFlags::EMPTY_PATH | AtFlags::NO_AUTOMOUNT | AtFlags::STATX_DONT_SYNC,
            StatxFlags::MNT_ID,
        )?;
        ensure!(st.stx_mnt_id == now.id, "Mount changed");
        Ok(fd)
    }
    #[cfg(feature = "ui-test")]
    pub(crate) fn fixture() -> Option<Self> {
        let root = system_root();
        if root == Path::new("/") || !root.is_absolute() {
            return None;
        }
        let path = PathBuf::from(std::env::var_os("NEWFM_TEST_MOUNT")?);
        if path == root || !path.starts_with(&root) {
            return None;
        }
        let pin = rfs::openat2(
            rfs::CWD,
            &path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .ok()?;
        let st = rfs::statx(
            &pin,
            "",
            AtFlags::EMPTY_PATH,
            StatxFlags::MNT_ID | StatxFlags::INO,
        )
        .ok()?;
        Self::new(
            &path,
            "fixture",
            "/",
            &st.stx_ino.to_string(),
            true,
            st.stx_mnt_id,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn share_identity_is_not_a_mount_id_or_raw_server_address() {
        let root = system_root().join("a b");
        let line = |id, server: &str| {
            format!(
                r"{id} 1 0:78 / {} rw - cifs //user:password@{server}/files rw",
                root.display().to_string().replace(' ', r"\040")
            )
        };
        let a = Target::detect(&root, &line(12, "first")).unwrap();
        assert_eq!(
            a.key,
            Target::detect(&root, &line(16, "first")).unwrap().key
        );
        assert_ne!(
            a.key,
            Target::detect(&root, &line(12, "second")).unwrap().key
        );
        assert!(!serde_json::to_string(&a).unwrap().contains("password"));
        assert!(Target::detect(&root.join("sub"), &line(12, "first")).is_none());
        assert!(Target::detect(&root, &format!("{}\n{}", line(1, "a"), line(2, "b"))).is_none());
    }
}
