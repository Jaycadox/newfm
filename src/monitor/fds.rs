//! Read small procfs symlink targets without allocating a path per handle.
//! Never open the target. Long paths cannot be socket IDs or DRM nodes.
use super::*;
use rustix::fs::{Mode, OFlags, RawDir, open, readlinkat_raw};

pub(super) fn visit(
    processes: &HashMap<u32, Process>,
    mut item: impl FnMut(Identity, &str, &str) -> bool,
) {
    let uid = rustix::process::geteuid().as_raw();
    let mut budget = 65536usize;
    let mut names = [std::mem::MaybeUninit::uninit(); 8192];
    let mut text = [0u8; 64];
    for p in processes.values().filter(|p| p.uid == uid && p.mem != 0) {
        let Ok(dir) = open(
            format!("/proc/{}/fd", p.id.pid),
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            continue;
        };
        let mut iter = RawDir::new(&dir, &mut names);
        let mut count = 0;
        while let Some(Ok(entry)) = iter.next() {
            let name = entry.file_name();
            if name.to_bytes().first().is_none_or(|n| !n.is_ascii_digit()) {
                continue;
            }
            count += 1;
            if count > 8192 {
                break;
            }
            if budget == 0 {
                return;
            }
            budget -= 1;
            if let Ok(len) = readlinkat_raw(&dir, name, &mut text[..])
                && len < text.len()
                && let Ok(s) = std::str::from_utf8(&text[..len])
                && let Ok(fd) = name.to_str()
                && !item(p.id, fd, s)
            {
                return;
            }
        }
    }
}
