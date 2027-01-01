//! Speculative work only. Demand reads never depend on this policy.
use super::*;
use std::path::Path;
mod metadata;
pub use metadata::Metadata;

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
    if disk.components().any(|c| {
        let part = c.as_os_str().as_encoded_bytes();
        // iSCSI LUNs and NVMe over Fabrics can report nonrotational
        // queues even though waking them would involve network traffic.
        part.starts_with(b"usb")
            || part.starts_with(b"session")
            || part.starts_with(b"nvme-fabrics")
            || part == b"virtual"
    }) || fs::read_to_string(disk.join("removable"))
        .ok()
        .is_some_and(|s| s.trim() == "1")
    {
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
    local_mount(info, path, device, true)
}
fn local_mount(
    info: &str,
    path: &Path,
    device: impl Fn(&str) -> Option<bool>,
    avoid_children: bool,
) -> bool {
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
        if avoid_children && root.parent() == Some(path) {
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
    local_impl(path, true, false)
}
pub fn local_volume(path: &Path) -> bool {
    local_impl(path, false, false)
}
/// A cache or output directory may not exist yet. Check the mount table
/// first, then reject symlinks in every existing component.
pub fn local_destination(path: &Path) -> bool {
    local_impl(path, false, true)
}
fn local_impl(path: &Path, avoid_children: bool, allow_missing: bool) -> bool {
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
    if !(if avoid_children {
        mounts(&info, path, rotational)
    } else {
        local_mount(&info, path, rotational, false)
    }) {
        return false;
    }
    let mut at = PathBuf::new();
    for part in path.components() {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(m) if !m.is_symlink() => {}
            Err(e) if allow_missing && e.kind() == std::io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    true
}
const HOVER_DELAY: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct Warm {
    pub selected: Option<(PathBuf, i64)>,
    // Keep speculative snapshots out of the navigation history cache.
    pub folders: VecDeque<CachedDirectory>,
    selection: Arc<()>,
    row: Option<(WindowId, usize, usize)>,
    hover: Option<(PathBuf, Arc<()>)>,
}

impl Warm {
    pub fn over_entry(&self, w: &Window, i: usize, j: usize, path: &Path) -> bool {
        self.row == Some((w.window_handle().window_id(), i, j))
            && self.hover.as_ref().is_some_and(|(p, _)| p == path)
    }

    fn enter(&mut self, path: &Path) -> std::sync::Weak<()> {
        let ticket = Arc::new(());
        let token = Arc::downgrade(&ticket);
        self.row = None;
        self.hover = Some((path.to_owned(), ticket));
        token
    }

    fn leave(&mut self, path: &Path) {
        // GPUI can deliver the old row's leave after the new row's enter.
        if self.hover.as_ref().is_some_and(|(p, _)| p == path) {
            self.hover = None;
            self.row = None;
        }
    }
}

// Resolve virtualized rows only after the dwell. A quick pass over the list
// never clones neighboring entries or schedules filesystem work.
pub fn hover(
    view: WeakEntity<Browser>,
    path: PathBuf,
    row: Option<(usize, usize)>,
) -> impl Fn(&bool, &mut Window, &mut App) {
    move |inside, w, cx| {
        let _ = view.update(cx, |s, cx| {
            let target = row.map(|(i, j)| (w.window_handle().window_id(), i, j));
            if !inside {
                if s.warm.row == target {
                    s.warm.leave(&path);
                }
                if s.lit_thumb.at(&path) {
                    s.lit_thumb.clear(cx);
                    cx.notify();
                }
                if s.scrub.path.as_ref() == Some(&path) {
                    s.scrub.clear(cx)
                }
                return;
            }
            let token = s.warm.enter(&path);
            s.warm.row = target;
            if s.settings.no_previews || s.warm.selected.as_ref().is_some_and(|(p, _)| p == &path) {
                return;
            }
            s.schedule_warm(path.clone(), row, token, HOVER_DELAY, cx)
        });
    }
}

impl Browser {
    pub fn hovered_index(&self, w: &Window) -> Option<usize> {
        let (window, pane, j) = self.warm.row?;
        let (path, _) = self.warm.hover.as_ref()?;
        let t = self.tab();
        (window == w.window_handle().window_id()
            && pane == self.active
            && t.selection.is_empty()
            && t.ids.get(j).is_some_and(|&id| &t.data[id].path == path))
        .then_some(j)
    }

    pub fn anticipate(&mut self, i: usize, j: usize, cx: &mut Context<Self>) {
        let t = self.view_tab(i);
        if j >= t.ids.len() {
            return;
        }
        let path = t.entry(j).path.clone();
        self.warm.selection = Arc::new(());
        self.schedule_warm(
            path,
            Some((i, j)),
            Arc::downgrade(&self.warm.selection),
            Duration::from_millis(115),
            cx,
        );
    }

    fn schedule_warm(
        &self,
        path: PathBuf,
        row: Option<(usize, usize)>,
        token: std::sync::Weak<()>,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            if token.strong_count() != 0 {
                let _ = view.update(cx, |s, cx| s.warm_entry(path, row, token, cx));
            }
        })
        .detach();
    }

    fn warm_entry(
        &mut self,
        path: PathBuf,
        row: Option<(usize, usize)>,
        token: std::sync::Weak<()>,
        cx: &mut Context<Self>,
    ) {
        // The merged Trash may span sleeping removable disks.
        if self.settings.no_previews || path == recycle::place() {
            return;
        }
        let mut neighbors = Vec::new();
        let file = if let Some((i, j)) = row {
            let Some(t) = (if i == PREVIEW {
                self.folder_preview.as_ref()
            } else {
                self.panes.get(i).map(Pane::tab)
            }) else {
                return;
            };
            if j >= t.ids.len() || t.entry(j).path != path || t.entry(j).link {
                return;
            }
            let e = t.entry(j);
            if e.dir {
                None
            } else {
                if !e.regular {
                    return;
                }
                neighbors = [j + 1, j + 2, j.wrapping_sub(1)]
                    .into_iter()
                    .filter(|&k| k < t.ids.len())
                    .map(|k| t.entry(k).clone())
                    .collect();
                Some(e.clone())
            }
        } else {
            None
        };
        let folder_options = if file.is_none() {
            let s = &self.settings;
            let pins = Arc::new(DirectoryPins::for_view(&path, "", s, &self.mounts));
            let options = (s.hidden, s.sort, s.reverse, String::new(), pins);
            if self
                .cache
                .iter()
                .chain(&self.warm.folders)
                .any(|c| c.path == path && c.options == options)
            {
                return;
            }
            Some(options)
        } else {
            None
        };
        let weak = token.clone();
        let scheme = text::scheme(&self.settings.syntax_theme).0;
        let cached = file.as_ref().is_some_and(|e| self.text.cached(e, scheme));
        let task = cx.background_executor().spawn(async move {
            if weak.strong_count() == 0 || !local(&path) || weak.strong_count() == 0 {
                return None;
            }
            let mut folder = None;
            let mut text = None;
            if let Some(options) = folder_options {
                let mut entries = vec![];
                for item in fs::read_dir(&path).ok()? {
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
                let (hidden, sort, reverse, filter, pins) = &options;
                let mut ids =
                    project_view(pins.archives, &entries, *hidden, filter, *sort, *reverse);
                pins.arrange(&entries, &mut ids);
                folder = Some(CachedDirectory {
                    path,
                    data: Arc::new(entries),
                    ids: Arc::new(ids),
                    options,
                });
            } else if let Some(e) = &file
                && !cached
                && e.size <= 512 * 1024
                && !media::archive(&e.ext)
                && thumbs::format(&e.ext).is_none()
            {
                text = text::warm(e, scheme, || weak.strong_count() != 0);
            }
            let neighbors = neighbors
                .into_iter()
                .filter(|n| {
                    weak.strong_count() != 0
                        && !n.link
                        && n.regular
                        && n.size < 32 << 20
                        && thumbs::format(&n.ext).is_some()
                        && local(&n.path)
                })
                .collect::<Vec<_>>();
            (weak.strong_count() != 0).then_some((file, folder, text, neighbors))
        });
        cx.spawn(async move |view, cx| {
            if let Some((file, folder, text, neighbors)) = task.await
                && token.strong_count() != 0
            {
                let _ = view.update(cx, |s, _| {
                    if let Some(folder) = folder
                        && !s
                            .cache
                            .iter()
                            .any(|c| c.path == folder.path && c.options == folder.options)
                    {
                        // At most four recent targets, each bounded to 1,024 entries.
                        s.warm.folders.retain(|c| c.path != folder.path);
                        s.warm.folders.push_front(folder);
                        s.warm.folders.truncate(4);
                    }
                    if let Some(e) = file {
                        if let Some(doc) = text {
                            s.text.store(&e, doc)
                        }
                        if e.size < 64 << 20
                            && !media::audio(&e.ext)
                            && !model::supported(&e.ext)
                            && !media::office(&e.ext)
                        {
                            s.preview.get(&e);
                        }
                    }
                    for n in neighbors {
                        s.thumbs.get(&n);
                    }
                });
            }
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::{Warm, mounts};
    #[test]
    fn hover_cancels_on_exit_or_replacement_without_canceling_selection() {
        let mut warm = Warm::default();
        let selection = std::sync::Arc::downgrade(&warm.selection);
        let a = Path::new("/a");
        let b = Path::new("/b");
        let first = warm.enter(a);
        let second = warm.enter(b);
        warm.leave(a);
        assert!(first.upgrade().is_none());
        assert!(second.upgrade().is_some());
        warm.leave(b);
        assert!(second.upgrade().is_none());
        assert!(selection.upgrade().is_some());
    }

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
