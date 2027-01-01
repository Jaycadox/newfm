//! Read small procfs symlink targets without allocating a path per handle.
//! Never open the target. Long paths cannot be socket IDs or DRM nodes.
use super::*;
use rustix::fs::{Mode, OFlags, RawDir, fstat, open, readlinkat_raw};
use std::time::Duration;

#[derive(Default)]
pub(super) struct GraphicsIndex(HashMap<Identity, Handles>);

#[derive(Clone)]
struct Handles {
    count: u64,
    checked: Instant,
    graphics: Vec<u32>,
}
impl Handles {
    fn fresh(&self, task: Identity, count: u64, now: Instant) -> bool {
        // procfs has exported the number of descriptors as st_size since
        // Linux 6.2. A zero on older kernels is not a usable change signal.
        // Periodically rediscover even stable counts since a file may have
        // been exchanged for an unrelated handle. Stagger this work by PID.
        count > 0
            && count == self.count
            && now.saturating_duration_since(self.checked)
                < Duration::from_millis(4000 + (task.pid as u64 * 7919 % 4000))
    }
}

pub(super) fn visit(
    processes: &HashMap<u32, Process>,
    item: impl FnMut(Identity, &str, &str) -> bool,
) {
    inspect(processes, None, item);
}

pub(super) fn graphics(
    processes: &HashMap<u32, Process>,
    last: Option<&GraphicsIndex>,
    mut item: impl FnMut(Identity, &str, &str),
) -> GraphicsIndex {
    let mut next = GraphicsIndex::default();
    inspect(processes, Some((last, &mut next)), |task, fd, target| {
        item(task, fd, target);
        true
    });
    next
}

fn inspect(
    processes: &HashMap<u32, Process>,
    mut cache: Option<(Option<&GraphicsIndex>, &mut GraphicsIndex)>,
    mut item: impl FnMut(Identity, &str, &str) -> bool,
) {
    let uid = rustix::process::geteuid().as_raw();
    let mut budget = 65536usize;
    let mut names = [std::mem::MaybeUninit::uninit(); 8192];
    let mut text = [0u8; 64];
    let now = Instant::now();
    for p in processes.values().filter(|p| p.uid == uid && p.mem != 0) {
        let Ok(dir) = open(
            format!("/proc/{}/fd", p.id.pid),
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            continue;
        };
        let mut handles = Handles {
            count: 0,
            checked: now,
            graphics: Vec::new(),
        };
        if let Some((last, next)) = &mut cache {
            handles.count = fstat(&dir).map_or(0, |s| s.st_size.max(0) as u64);
            if let Some(previous) = last
                .and_then(|s| s.0.get(&p.id))
                .filter(|record| record.fresh(p.id, handles.count, now))
            {
                // Always re-read the target and the DRM counters. Remembered
                // descriptor numbers are hints, never samples or device IDs.
                let mut valid = true;
                for &number in &previous.graphics {
                    if budget == 0 {
                        return;
                    }
                    budget -= 1;
                    let fd = number.to_string();
                    if let Ok(len) = readlinkat_raw(&dir, fd.as_str(), &mut text[..])
                        && len < text.len()
                        && let Ok(target) = std::str::from_utf8(&text[..len])
                        && target.starts_with("/dev/dri/")
                    {
                        item(p.id, &fd, target);
                    } else {
                        valid = false;
                        break;
                    }
                }
                if valid {
                    next.0.insert(p.id, previous.clone());
                    continue;
                }
            }
        }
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
            {
                if cache.is_some() {
                    if !s.starts_with("/dev/dri/") {
                        continue;
                    }
                    if let Ok(n) = fd.parse() {
                        handles.graphics.push(n);
                    }
                }
                if !item(p.id, fd, s) {
                    return;
                }
            }
        }
        if let Some((_, next)) = &mut cache
            && count as u64 == handles.count
            && count > 0
        {
            next.0.insert(p.id, handles);
        }
    }
}

#[test]
fn graphics_hints_expire_and_require_known_equal_counts() {
    let checked = Instant::now();
    let task = Identity {
        pid: 1039,
        start: 4,
    };
    let mut h = Handles {
        count: 0,
        checked,
        graphics: Vec::new(),
    };
    assert!(!h.fresh(task, 0, checked));
    h.count = 32;
    assert!(h.fresh(task, 32, checked + Duration::from_secs(2)));
    assert!(!h.fresh(task, 31, checked));
    assert!(!h.fresh(task, 32, checked + Duration::from_secs(8)));
}
