//! Speculative work only. Demand reads never depend on this policy.
use super::*;
use std::path::Path;

fn rotational(dev: &str) -> Option<bool> {
    let dev = fs::canonicalize(format!("/sys/dev/block/{dev}")).ok()?;
    let disk = if dev.join("partition").exists() {
        dev.parent()?
    } else {
        &dev
    };
    let name = disk.file_name()?.to_str()?;
    if !["nvme", "sd", "mmcblk"].iter().any(|p| name.starts_with(p)) {
        return None;
    }
    match fs::read_to_string(disk.join("queue/rotational"))
        .ok()?
        .trim()
    {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}
fn mounts(info: &str, path: &Path, device: impl Fn(&str) -> Option<bool>) -> bool {
    let mut best = None;
    for line in info.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let mut fields = left.split_whitespace();
        let Some(dev) = fields.nth(2) else { continue };
        let Some(root) = fields.nth(1) else { continue };
        let root = PathBuf::from(
            root.replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\012", "\n")
                .replace("\\134", "\\"),
        );
        if root.parent() == Some(path) {
            return false;
        }
        if path.starts_with(&root)
            && best
                .as_ref()
                .is_none_or(|(n, _, _)| root.as_os_str().len() >= *n)
        {
            best = Some((root.as_os_str().len(), dev, right.split_whitespace().next()));
        }
    }
    matches!(best,Some((_,dev,Some("ext4"|"ext3"|"xfs"|"f2fs"|"btrfs"))) if device(dev)==Some(false))
}
pub fn local(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let Ok(info) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    if !mounts(&info, path, rotational) {
        return false;
    }
    let mut at = PathBuf::new();
    for part in path.components() {
        at.push(part);
        if !fs::symlink_metadata(&at).is_ok_and(|m| !m.is_symlink()) {
            return false;
        }
    }
    true
}
#[derive(Default)]
pub struct Warm {
    pub selected: Option<(PathBuf, i64)>,
    pub hover: Option<PathBuf>,
    ticket: Arc<()>,
}
impl Browser {
    pub fn warm_entry(&mut self, e: Entry, neighbors: Vec<Entry>, cx: &mut Context<Self>) {
        self.warm.ticket = Arc::new(());
        if e.link || self.settings.no_previews {
            return;
        }
        let weak = Arc::downgrade(&self.warm.ticket);
        let settings = self.settings.clone();
        let known = self.cache.iter().any(|c| c.path == e.path);
        let cached = self.text.cached(&e);
        let task = cx.background_executor().spawn(async move {
            if weak.strong_count() == 0 || !local(&e.path) {
                return None;
            }
            let mut folder = None;
            let mut text = None;
            if e.dir && !known {
                let mut entries = vec![];
                for item in fs::read_dir(&e.path).ok()? {
                    if entries.len() >= 1024 || weak.strong_count() == 0 {
                        return None;
                    }
                    let item = item.ok()?;
                    // Never follow a directory's links or cross a nested mount while guessing.
                    if item.file_type().ok()?.is_symlink() {
                        return None;
                    }
                    entries.push(Entry::read(item.path()));
                }
                let mut ids = project(
                    &entries,
                    settings.hidden,
                    "",
                    settings.sort,
                    settings.reverse,
                );
                let pins = settings
                    .bookmarks
                    .into_iter()
                    .filter(|p| p.parent() == Some(&e.path))
                    .collect::<Vec<_>>();
                if !pins.is_empty() {
                    ids.sort_by_key(|&i| !pins.contains(&entries[i].path));
                }
                folder = Some(CachedDirectory {
                    path: e.path.clone(),
                    data: Arc::new(entries),
                    ids: Arc::new(ids),
                    options: (
                        settings.hidden,
                        settings.sort,
                        settings.reverse,
                        String::new(),
                        pins,
                    ),
                });
            } else if !cached
                && e.regular
                && e.size <= 512 * 1024
                && thumbs::format(&e.ext).is_none()
            {
                text = text::warm(&e, || weak.strong_count() != 0);
            }
            let neighbors = neighbors
                .into_iter()
                .filter(|n| {
                    !n.link
                        && n.regular
                        && n.size < 32 << 20
                        && thumbs::format(&n.ext).is_some()
                        && local(&n.path)
                })
                .collect::<Vec<_>>();
            (weak.strong_count() != 0).then_some((e, folder, text, neighbors))
        });
        let token = Arc::downgrade(&self.warm.ticket);
        cx.spawn(async move |view, cx| {
            if let Some((e, folder, text, neighbors)) = task.await
                && token.strong_count() != 0
            {
                let _ = view.update(cx, |s, _| {
                    if let Some(folder) = folder {
                        if s.cache.len() < 24
                            && s.cache.iter().map(|c| c.data.len()).sum::<usize>() < 198000
                            && !s.cache.iter().any(|c| c.path == folder.path)
                        {
                            s.cache.push_back(folder)
                        }
                    }
                    if let Some(doc) = text {
                        s.text.store(&e, doc)
                    }
                    if e.size < 64 << 20 {
                        s.preview.get(&e);
                    }
                    for n in neighbors {
                        s.thumbs.get(&n);
                    }
                });
            }
        })
        .detach();
    }
    pub fn anticipate(&mut self, i: usize, j: usize, cx: &mut Context<Self>) {
        let Some(t) = self.panes.get(i).map(Pane::tab) else {
            return;
        };
        if j >= t.ids.len() {
            return;
        }
        let neighbors = [j + 1, j + 2, j.wrapping_sub(1)]
            .into_iter()
            .filter(|&k| k < t.ids.len())
            .map(|k| t.entry(k).clone())
            .collect();
        let e = t.entry(j).clone();
        self.warm.ticket = Arc::new(());
        let token = Arc::downgrade(&self.warm.ticket);
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(115))
                .await;
            if token.strong_count() != 0 {
                let _ = view.update(cx, |s, cx| s.warm_entry(e, neighbors, cx));
            }
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::mounts;
    use std::path::Path;
    #[test]
    fn exclude_unknown_network_and_rotating_mounts() {
        let info = "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:9 / /remote rw - nfs host:/ rw\n3 1 8:2 / /slow rw - xfs /dev/sdb1 rw";
        assert!(mounts(info, Path::new("/home/a"), |_| Some(false)));
        assert!(!mounts(info, Path::new("/remote/a"), |_| Some(false)));
        assert!(!mounts(info, Path::new("/slow/a"), |dev| Some(
            dev == "8:2"
        )));
        assert!(!mounts(info, Path::new("/home/a"), |_| None));
    }
}
