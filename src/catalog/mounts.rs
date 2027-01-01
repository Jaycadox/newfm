//! Only cross a mount boundary if the kernel identifies the exact whitelisted
//! filesystem. A symlink, bind alias or a new mount covering it cannot opt in.
use super::*;
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{AtFlags, StatxFlags},
    io::Errno,
};
use std::collections::HashMap;

#[derive(Default, Clone)]
pub(super) struct Mounts(HashMap<PathBuf, u64>);

impl Mounts {
    pub fn detect(root: &Path) -> Self {
        if root != Path::new("/") {
            return Self::default();
        }
        let Ok(table) = fs::read_to_string("/proc/self/mountinfo") else {
            return Self::default();
        };
        Self::parse(&table, crate::prefetch::fast_drive)
    }
    pub(super) fn used_inodes(&self) -> u64 {
        let Ok(root) = Catalog::open_root(Path::new("/")) else {
            return 0;
        };
        let mut seen = HashSet::new();
        let mut total = 0u64;
        let mut account = |fd: &OwnedFd| {
            if let Ok(meta) = rfs::fstat(fd)
                && seen.insert(meta.st_dev)
                && let Ok(stat) = rfs::fstatvfs(fd)
            {
                total = total.saturating_add(stat.f_files.saturating_sub(stat.f_ffree));
            }
        };
        account(&root);
        for path in self.0.keys() {
            if let Ok(fd) = self.open(
                &root,
                path.strip_prefix("/").unwrap(),
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            ) {
                account(&fd);
            }
        }
        total
    }
    fn parse(table: &str, fast: impl Fn(&str, &str, &str) -> bool) -> Self {
        let mut found = HashMap::new();
        let mut seen = HashSet::new();
        for line in table.lines() {
            let Some((left, right)) = line.split_once(" - ") else {
                continue;
            };
            let mut parts = left.split_ascii_whitespace();
            let Some(id) = parts.next().and_then(|s| s.parse().ok()) else {
                continue;
            };
            let (Some(dev), Some(sub), Some(mount)) = (parts.nth(1), parts.next(), parts.next())
            else {
                continue;
            };
            let mut parts = right.split_ascii_whitespace();
            let Some(
                kind @ ("ext4" | "ext3" | "xfs" | "btrfs" | "f2fs" | "vfat" | "exfat" | "ntfs3"),
            ) = parts.next()
            else {
                continue;
            };
            if sub != "/" && kind != "btrfs" {
                continue;
            }
            let source = parts.next().unwrap_or_default();
            if !seen.insert((dev, sub)) || mount == "/" || !fast(dev, kind, source) {
                continue;
            }
            let path = PathBuf::from(
                mount
                    .replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\012", "\n")
                    .replace("\\134", "\\"),
            );
            if path.is_absolute() {
                found.insert(path, id);
            }
        }
        Self(found)
    }
    // Pin only a single mount point at a time. O_PATH does not activate
    // an automount. Verify its ID before opening it for directory reads.
    pub fn cross(&self, fd: &impl AsFd, path: &Path) -> rustix::io::Result<OwnedFd> {
        let expected = *self.0.get(path).ok_or(Errno::XDEV)?;
        let name = path.file_name().ok_or(Errno::INVAL)?;
        let pin = rfs::openat2(
            fd,
            name,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH,
        )?;
        let stat = rfs::statx(
            &pin,
            "",
            AtFlags::EMPTY_PATH | AtFlags::NO_AUTOMOUNT,
            StatxFlags::MNT_ID,
        )?;
        if stat.stx_mnt_id != expected {
            return Err(Errno::XDEV);
        }
        Ok(pin)
    }
    pub fn open(
        &self,
        dir: &impl AsFd,
        relative: &Path,
        flags: OFlags,
    ) -> rustix::io::Result<OwnedFd> {
        let no_cross = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
        match rfs::openat2(dir, relative, flags, Mode::empty(), no_cross) {
            Err(Errno::XDEV) if !self.0.is_empty() => {}
            other => return other,
        }
        // Resolve from the original root fd, never from a cached absolute
        // path. Non-SSD ancestors and ".." are rejected before crossing.
        let mut path = PathBuf::from("/");
        let mut at = rustix::io::dup(dir)?;
        let mut iter = relative.components().peekable();
        while let Some(part) = iter.next() {
            let std::path::Component::Normal(name) = part else {
                return Err(Errno::INVAL);
            };
            path.push(name);
            let want = if iter.peek().is_none() {
                flags
            } else {
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC
            };
            at = match rfs::openat2(&at, name, want, Mode::empty(), no_cross) {
                Err(Errno::XDEV) => self.cross(&at, &path)?,
                other => other?,
            }
        }
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unique_fixed_ssds_are_eligible() {
        let table = r"10 9 8:1 / / rw - ext4 /dev/sda1 rw
11 10 8:2 / /home rw - xfs /dev/sda2 rw
12 10 8:2 / /mirror rw - xfs /dev/sda2 rw
13 10 0:5 /@videos /Media\040Files rw - btrfs /dev/sda3 rw
14 10 8:4 / /store rw - ext4 /dev/sdb rw
15 10 8:1 /usr /backup rw - ext4 /dev/sda1 rw
16 10 0:8 / /net rw - nfs remote rw
17 10 0:9 / /proc rw - proc proc rw";
        let m = Mounts::parse(table, |_, _, source| source.starts_with("/dev/sda"));
        assert_eq!(m.0.len(), 2);
        assert_eq!(m.0[Path::new("/home")], 11);
        assert_eq!(m.0[Path::new("/Media Files")], 13);
    }
}
