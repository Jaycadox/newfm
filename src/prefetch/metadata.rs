//! Short-lived mount snapshot for a batch of metadata probes. Unlike
//! speculative content indexing this also admits RAM-backed metadata.
use super::drives;
use rustix::fs::{self as rfs, Mode, OFlags, ResolveFlags};
use std::{
    cell::OnceCell,
    fs,
    path::{Component, Path, PathBuf},
};

struct Mount {
    root: PathBuf,
    device: String,
    kind: String,
    source: String,
    local: OnceCell<bool>,
}
pub struct Metadata {
    roots: Vec<Mount>,
}
impl Metadata {
    pub fn snapshot() -> Self {
        Self::parse(&fs::read_to_string("/proc/self/mountinfo").unwrap_or_default())
    }
    fn parse(info: &str) -> Self {
        let mut roots: Vec<_> = info
            .lines()
            .filter_map(|s| {
                let (left, right) = s.split_once(" - ")?;
                let mut fields = left.split_whitespace();
                let device = fields.nth(2)?.to_owned();
                let root = fields
                    .nth(1)?
                    .replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\012", "\n")
                    .replace("\\134", "\\");
                let mut fs = right.split_ascii_whitespace();
                Some(Mount {
                    root: PathBuf::from(root),
                    device,
                    kind: fs.next()?.to_owned(),
                    source: fs.next()?.to_owned(),
                    local: OnceCell::new(),
                })
            })
            .collect();
        // At equal mount points the last overmount wins.
        roots.reverse();
        roots.sort_by_key(|r| std::cmp::Reverse(r.root.as_os_str().len()));
        Self { roots }
    }
    fn local(&self, path: &Path) -> bool {
        if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
            return false;
        }
        let Some(m) = self.roots.iter().find(|m| path.starts_with(&m.root)) else {
            return false;
        };
        *m.local.get_or_init(|| match m.kind.as_str() {
            "tmpfs" | "ramfs" => true,
            "ext4" | "ext3" | "xfs" | "f2fs" | "btrfs" => {
                drives::fast(&m.device, &m.kind, &m.source)
            }
            _ => false,
        })
    }
    pub fn directory(&self, path: &Path) -> bool {
        self.local(path)
            && rfs::openat2(
                rfs::CWD,
                path,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            )
            .is_ok()
    }
    fn open(&self, path: &Path) -> rustix::io::Result<fs::File> {
        if !self.local(path) {
            return Err(rustix::io::Errno::XDEV);
        }
        let fd = rfs::openat2(
            rfs::CWD,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        Ok(fd.into())
    }
    pub fn file(&self, path: &Path) -> Option<fs::File> {
        self.open(path).ok()
    }
    pub fn data_file(&self, path: &Path) -> Option<fs::File> {
        match self.open(path) {
            Ok(f) => Some(f),
            Err(rustix::io::Errno::LOOP) => self.file(&self.link(path)?),
            _ => None,
        }
    }
    fn link(&self, path: &Path) -> Option<PathBuf> {
        let parent = path.parent()?;
        if !self.local(path) || !self.directory(parent) {
            return None;
        }
        let next = fs::read_link(path).ok()?;
        let mut resolved = PathBuf::new();
        for part in parent.join(next).components() {
            if part == Component::ParentDir {
                if !resolved.pop() {
                    return None;
                }
            } else {
                resolved.push(part)
            }
        }
        Some(resolved)
    }
    /// Resolve only the final link, checking the new volume *before* each hop.
    /// Never canonicalize an untrusted library path to find its mount.
    pub fn root(&self, mut path: PathBuf) -> Option<PathBuf> {
        for _ in 0..6 {
            if !self.local(&path) {
                return None;
            }
            if self.directory(&path) {
                return Some(path);
            }
            path = self.link(&path)?;
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_mounts_and_symlinks() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let sample = format!(
            "2 1 0:5 / / rw - tmpfs tmpfs rw\n3 2 0:9 / {}/slow rw - nfs share rw\n",
            root.display()
        );
        let policy = Metadata::parse(&sample);
        fs::create_dir(root.join("slow"))?;
        fs::create_dir(root.join("client"))?;
        std::os::unix::fs::symlink("slow", root.join("alias"))?;
        std::os::unix::fs::symlink("client", root.join("steam"))?;
        assert_eq!(policy.root(root.join("steam")), Some(root.join("client")));
        assert!(!policy.directory(&root.join("alias")));
        assert!(policy.root(root.join("alias")).is_none());
        assert!(!policy.local(&root.join("client/../slow")));
        assert!(policy.local(&root.join("slower")));
        Ok(())
    }
}
