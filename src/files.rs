use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::os::unix::fs::symlink;
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    Size,
    #[default]
    Modified,
    Kind,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Field {
    Name,
    Kind,
    Modified,
    Size,
    Extension,
    Permissions,
    Git,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Column {
    pub field: Field,
    pub width: u16,
    pub show: bool,
}
impl Field {
    pub fn title(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Kind => "Type",
            Self::Modified => "Modified",
            Self::Size => "Size",
            Self::Extension => "Extension",
            Self::Permissions => "Permissions",
            Self::Git => "Git status",
        }
    }
}
pub fn default_columns() -> [Column; 7] {
    use Field::*;
    [
        (Name, 0, true),
        (Kind, 95, true),
        (Modified, 162, true),
        (Size, 81, true),
        (Extension, 82, false),
        (Permissions, 98, false),
        (Git, 132, false),
    ]
    .map(|(field, width, show)| Column { field, width, show })
}
impl Settings {
    pub fn task_groups(&self) -> crate::monitor::Categories {
        crate::monitor::Categories {
            kernel: self.group_kernel_threads,
            workers: self.group_service_processes,
            services: self.group_services.effective(),
        }
    }

    pub fn layout(&self, width: f32) -> [Column; 7] {
        let mut result = self.columns;
        let mut used = 215.;
        for c in &mut result {
            if c.field != Field::Name && c.show {
                used += c.width as f32
            }
        }
        for field in [
            Field::Permissions,
            Field::Git,
            Field::Extension,
            Field::Kind,
            Field::Modified,
            Field::Size,
        ] {
            if used <= width {
                break;
            }
            if let Some(c) = result.iter_mut().find(|c| c.field == field && c.show) {
                c.show = false;
                used -= c.width as f32
            }
        }
        result
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FolderLayout {
    #[default]
    None,
    Auto,
    Vertical,
    Horizontal,
}

impl FolderLayout {
    // Compare the usable list area in logical units, after subtracting chrome.
    // Never write the resolved orientation back to the saved preference.
    pub fn resolve(self, width: f32, height: f32) -> Self {
        match self {
            Self::Auto if width >= 760. && width >= height => Self::Vertical,
            Self::Auto | Self::Horizontal if height >= 120. => Self::Horizontal,
            Self::Vertical if width >= 760. => Self::Vertical,
            _ => Self::None,
        }
    }
}

#[test]
fn automatic_split_tracks_each_pane() {
    use FolderLayout::*;
    assert_eq!(Auto.resolve(1164., 785.), Vertical);
    assert_eq!(Auto.resolve(582., 785.), Horizontal);
    assert_eq!(Auto.resolve(860., 1050.), Horizontal);
    assert_eq!(Auto.resolve(860., 420.), Vertical);
    assert_eq!(Auto.resolve(580., 320.), Horizontal);
    assert_eq!(Auto.resolve(580., 100.), None);
    assert_eq!(Vertical.resolve(580., 785.), None);
    assert_eq!(Horizontal.resolve(1164., 785.), Horizontal);
    assert_eq!(None.resolve(1164., 785.), None);
}

fn read_layout<'de, D: serde::Deserializer<'de>>(d: D) -> Result<FolderLayout, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Mode(FolderLayout),
        SideBySide(bool),
    }
    Ok(match Saved::deserialize(d)? {
        Saved::Mode(mode) => mode,
        Saved::SideBySide(true) => FolderLayout::Vertical,
        Saved::SideBySide(false) => FolderLayout::None,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PinMode {
    Sticky,
    #[default]
    Scroll,
    IconOnly,
}

fn read_pin_mode<'de, D: serde::Deserializer<'de>>(d: D) -> Result<PinMode, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Mode(PinMode),
        Sticky(bool),
    }
    Ok(match Saved::deserialize(d)? {
        Saved::Mode(mode) => mode,
        Saved::Sticky(true) => PinMode::Sticky,
        Saved::Sticky(false) => PinMode::Scroll,
    })
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    pub ui_scale: u16,
    pub effects: crate::ui::effects::Effects,
    pub ui_theme: String,
    pub fonts: crate::typefaces::Fonts,
    pub syntax_theme: String,
    pub terminal_side: crate::layout::Side,
    pub preview_side: crate::layout::Side,
    pub split_below: bool,
    #[serde(
        alias = "no_program_terminal",
        deserialize_with = "crate::terminal::read_launch"
    )]
    pub program_terminal: crate::terminal::ProgramTerminal,
    pub close_program: crate::terminal::CloseAction,
    pub columns: [Column; 7],
    pub library: crate::steam::table::Table,
    pub task_graph_width: u16,
    pub task_graphs_hidden: bool,
    pub group_by_application: bool,
    pub group_kernel_threads: bool,
    pub group_service_processes: bool,
    #[serde(
        alias = "group_systemd_services",
        deserialize_with = "crate::monitor::ServiceGroup::read"
    )]
    pub group_services: crate::monitor::ServiceGroup,
    pub task_inspector_width: u16,
    #[serde(alias = "side_by_side", deserialize_with = "read_layout")]
    pub folder_layout: FolderLayout,
    pub split_on_overflow: bool,
    pub combine_toolbar: bool,
    pub hidden: bool,
    pub views: Vec<(PathBuf, bool)>,
    pub compact: bool,
    #[serde(alias = "single")]
    pub single_click_folders: bool,
    pub single_click_files: bool,
    pub click_on_down: bool,
    pub archives_as_folders: bool,
    pub no_previews: bool,
    pub no_sidebar: bool,
    pub large: bool,
    pub mounts_first: bool,
    #[serde(alias = "sticky_pins", deserialize_with = "read_pin_mode")]
    pub pin_mode: PinMode,
    pub common_sense: bool,
    pub setup_dismissed: bool,
    pub fast_reopen: bool,
    pub system_index: bool,
    pub vim: bool,
    pub sidebar: crate::ui::sidebar::Order,
    pub bookmarks: Vec<PathBuf>,
    pub accent: usize,
    pub sort: Sort,
    pub reverse: bool,
}
pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/".into())
}
pub fn xdg(key: &str, fallback: &str) -> PathBuf {
    std::env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(fallback))
        .join("newfm")
}
pub fn config() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("settings.json")
}
mod preferences;
pub(crate) use preferences::Preferences;

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub lower: String,
    pub dir: bool,
    pub link: bool,
    pub ext: String,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub stamp: i64,
    pub regular: bool,
    pub mode: u32,
}
pub fn stamp(m: &fs::Metadata) -> i64 {
    m.ctime()
        .wrapping_mul(1_000_000_000)
        .wrapping_add(m.ctime_nsec())
}
impl Entry {
    pub fn draft(parent: &Path, name: &str, dir: bool) -> Self {
        let path = parent.join(name);
        let ext = if dir {
            String::new()
        } else {
            Path::new(name)
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        };
        Self {
            path,
            name: name.into(),
            lower: name.to_lowercase(),
            dir,
            link: false,
            ext,
            size: 0,
            stamp: 0,
            modified: None,
            regular: false,
            mode: 0,
        }
    }
    pub fn read(path: PathBuf) -> Self {
        let meta = path.symlink_metadata().ok();
        Self::from_metadata(path, meta, true)
    }
    pub fn from_metadata(path: PathBuf, meta: Option<fs::Metadata>, follow: bool) -> Self {
        let name = label(&path);
        let lower = name.to_lowercase();
        let link = meta.as_ref().is_some_and(|m| m.is_symlink());
        let dir = if link {
            follow && path.is_dir()
        } else {
            meta.as_ref().is_some_and(|m| m.is_dir())
        };
        let ext = if dir {
            String::new()
        } else {
            path.extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        };
        Self {
            path,
            name,
            lower,
            dir,
            link,
            ext,
            size: meta.as_ref().map_or(0, |m| m.len()),
            modified: meta.as_ref().and_then(|m| m.modified().ok()),
            stamp: meta.as_ref().map_or(0, stamp),
            mode: meta.as_ref().map_or(0, |m| m.mode()),
            regular: meta.is_some_and(|m| m.is_file()),
        }
    }
    pub fn named_format(&self) -> bool {
        matches!(
            self.lower.as_str(),
            "dockerfile" | "makefile" | "justfile" | ".gitignore" | ".env" | ".bashrc" | ".zshrc"
        )
    }
    pub fn kind(&self) -> String {
        if self.link {
            "Link".into()
        } else if self.dir {
            "Folder".into()
        } else if self.named_format() {
            self.name.clone()
        } else if self.ext.is_empty() {
            "File".into()
        } else {
            self.ext.to_uppercase()
        }
    }
    pub fn date(&self) -> String {
        self.modified
            .map(|t| {
                chrono::DateTime::<chrono::Local>::from(t)
                    .format("%d %b %Y  %H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    }
    pub fn bytes(&self) -> String {
        if self.dir {
            "—".into()
        } else {
            bytes(self.size)
        }
    }
}
pub fn bytes(size: u64) -> String {
    if size < 1024 {
        return format!("{size} B");
    }
    let mut f = size as f64;
    for unit in ["KB", "MB", "GB", "TB", "PB"] {
        f /= 1024.;
        if f < 1024. || unit == "PB" {
            return format!("{f:.1} {unit}");
        }
    }
    unreachable!()
}
pub fn label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
// Built-in favorites are view hints, never persisted in the user's bookmarks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Priority {
    System(usize),
    Pinned,
    Mount,
}
#[derive(Default, PartialEq, Eq)]
pub struct DirectoryPins {
    pub archives: bool,
    promoted: std::collections::HashMap<PathBuf, Priority>,
    icons_only: std::collections::HashSet<PathBuf>,
}
impl DirectoryPins {
    // Include only immediate mount points in the cached projection key.
    // A pinned mount retains its pin and never appears twice.
    pub fn for_view(
        parent: &Path,
        query: &str,
        settings: &Settings,
        mounts: &crate::storage::Mounts,
    ) -> Self {
        let mut pins = Self::for_path(parent, &home(), &settings.bookmarks, query);
        pins.archives = settings.archives_as_folders;
        // A pin can still be a mount. Apply mount ordering independently
        // after separating the paths that only need an icon.
        if settings.pin_mode == PinMode::IconOnly {
            pins.icons_only = std::mem::take(&mut pins.promoted).into_keys().collect();
        }
        if settings.mounts_first && query.is_empty() {
            for path in mounts.keys().filter(|p| p.parent() == Some(parent)) {
                pins.promoted.entry(path.clone()).or_insert(Priority::Mount);
            }
        }
        pins
    }
    pub fn for_path(parent: &Path, personal: &Path, bookmarks: &[PathBuf], query: &str) -> Self {
        let mut pins = Self::default();
        if !query.is_empty() {
            return pins;
        }
        if parent == Path::new("/") {
            for (rank, path) in ["/home", "/boot", "/mnt", "/usr", "/etc", "/var", "/opt"]
                .into_iter()
                .enumerate()
            {
                pins.promoted
                    .insert(PathBuf::from(path), Priority::System(rank));
            }
        } else if parent == Path::new("/home") && personal.parent() == Some(parent) {
            pins.promoted
                .insert(personal.to_owned(), Priority::System(0));
        }
        if parent == personal {
            for (_, _, path) in crate::standard_places(personal).into_iter().skip(1) {
                pins.promoted.insert(path, Priority::Pinned);
            }
        }
        for p in bookmarks.iter().filter(|p| p.parent() == Some(parent)) {
            pins.promoted.entry(p.clone()).or_insert(Priority::Pinned);
        }
        pins
    }
    pub fn folder(&self, e: &Entry) -> bool {
        e.dir || (self.archives && crate::archives::folder_format(e))
    }
    pub fn contains(&self, p: &Path) -> bool {
        self.promoted
            .get(p)
            .is_some_and(|rank| *rank != Priority::Mount)
            || self.icons_only.contains(p)
    }
    // Compact ordinary directories in place. Only promoted rows need scratch space.
    pub fn arrange(&self, entries: &[Entry], ids: &mut [usize]) {
        if self.promoted.is_empty() {
            return;
        }
        let dirs = ids.partition_point(|&id| self.folder(&entries[id]));
        let mut pinned = Vec::new();
        for i in 0..dirs {
            let id = ids[i];
            if let Some(&rank) = self.promoted.get(&entries[id].path) {
                pinned.push((rank, id));
            } else if !pinned.is_empty() {
                ids[i - pinned.len()] = id;
            }
        }
        if pinned.is_empty() {
            return;
        }
        // Preserve the active sort within the pinned and mounted groups.
        pinned.sort_by_key(|&(rank, _)| rank);
        ids.copy_within(..dirs - pinned.len(), pinned.len());
        for (slot, (_, id)) in ids.iter_mut().zip(pinned) {
            *slot = id;
        }
    }
}
pub type Snapshot = Arc<Vec<Entry>>;
// One preview batch limits reordering to a single transition. A tab owns the
// only strong request token, so closing or navigating cancels stale scans.
pub fn scan(path: &Path, live: impl Fn() -> bool, preview: impl Fn(&[Entry])) -> Result<Snapshot> {
    if path == crate::recycle::place() {
        return crate::recycle::scan(live);
    }
    let mut all = Vec::new();
    for item in fs::read_dir(path).with_context(|| format!("Cannot read {}", path.display()))? {
        if all.len() % 64 == 0 {
            ensure!(live(), "Scan superseded");
        }
        if all.len() == 256 {
            preview(&all)
        }
        let path = item?.path();
        if !crate::transfer::staging(&path) {
            all.push(Entry::read(path))
        }
    }
    Ok(Arc::new(all))
}
fn compare(a: &Entry, b: &Entry, sort: Sort, reverse: bool) -> std::cmp::Ordering {
    {
        let cmp = match sort {
            Sort::Name => std::cmp::Ordering::Equal,
            Sort::Kind => a.ext.cmp(&b.ext),
            Sort::Size => a.size.cmp(&b.size),
            Sort::Modified => a.modified.cmp(&b.modified),
        }
        .then_with(|| a.lower.cmp(&b.lower))
        .then_with(|| a.path.cmp(&b.path));
        if reverse { cmp.reverse() } else { cmp }
    }
}
impl DirectoryPins {
    pub fn precedes(&self, a: &Entry, b: &Entry, sort: Sort, reverse: bool) -> bool {
        if self.folder(a) != self.folder(b) {
            return self.folder(a);
        }
        if self.folder(a) {
            let rank = |e: &Entry| self.promoted.get(&e.path);
            match (rank(a), rank(b)) {
                (Some(x), Some(y)) if x != y => return x < y,
                (Some(_), None) => return true,
                (None, Some(_)) => return false,
                _ => {}
            }
        }
        compare(a, b, sort, reverse).is_lt()
    }
}
#[cfg(test)]
pub fn project(data: &[Entry], hidden: bool, query: &str, sort: Sort, reverse: bool) -> Vec<usize> {
    project_view(false, data, hidden, query, sort, reverse)
}
pub fn project_view(
    archives: bool,
    data: &[Entry],
    hidden: bool,
    query: &str,
    sort: Sort,
    reverse: bool,
) -> Vec<usize> {
    use nucleo_matcher::{
        Config, Matcher, Utf32Str,
        pattern::{AtomKind, CaseMatching, Normalization, Pattern},
    };
    let q = query.trim().to_lowercase();
    let mut ids = Vec::with_capacity(data.len());
    let mut scores = Vec::new();
    if q.is_empty() {
        ids.extend(
            data.iter()
                .enumerate()
                .filter(|(_, e)| hidden || !e.name.starts_with('.'))
                .map(|(i, _)| i),
        );
    } else {
        let pattern = Pattern::new(
            &q,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buf = Vec::new();
        scores.resize(data.len(), (0u8, 0u32));
        for (i, e) in data.iter().enumerate() {
            if !hidden && e.name.starts_with('.') {
                continue;
            }
            if let Some(score) = pattern.score(Utf32Str::new(&e.lower, &mut buf), &mut matcher) {
                let tier = if e.lower == q {
                    3
                } else if e.lower.starts_with(&q) {
                    2
                } else if e.lower.contains(&q) {
                    1
                } else {
                    0
                };
                scores[i] = (tier, score);
                ids.push(i);
            }
        }
    }
    let folders: Vec<bool> = data
        .iter()
        .map(|e| e.dir || (archives && crate::archives::folder_format(e)))
        .collect();
    ids.sort_unstable_by(|&a, &b| {
        if !scores.is_empty() && scores[a] != scores[b] {
            return scores[b].cmp(&scores[a]);
        }
        if folders[a] != folders[b] {
            return folders[b].cmp(&folders[a]);
        }
        let (a, b) = (&data[a], &data[b]);
        compare(a, b, sort, reverse)
    });
    ids
}

pub enum Operation {
    Batch(Vec<(PathBuf, PathBuf)>),
    Create(PathBuf, bool, PathBuf),
    Rename(PathBuf, PathBuf),
    Paste(Vec<PathBuf>, PathBuf, bool),
    Trash(Vec<PathBuf>),
    Remove(crate::recycle::Removal),
    Restore(Vec<PathBuf>),
}
pub fn named(dir: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty()
            && !name.contains('/')
            && !matches!(name, "." | "..")
            && !name.contains('\0'),
        "Enter one file name without slashes"
    );
    Ok(dir.join(name))
}
// Both editors offer a file name relative to the open document, a typed
// destination, or the absolute path returned by the embedded chooser.
pub fn save_as_path(source: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        !name.contains('\0') && !matches!(name.rsplit('/').next(), Some("" | "." | "..")),
        "Choose a file name"
    );
    let path = if let Some(relative) = name.strip_prefix("~/") {
        home().join(relative)
    } else {
        source.parent().context("Missing folder")?.join(name)
    };
    ensure!(path != source, "Choose a different file name");
    Ok(path)
}

#[test]
fn destination_resolves_against_document() {
    let p = Path::new("/example/notes");
    for value in [
        "",
        "notes",
        "copy/",
        "copy/..",
        "/example/notes",
        "path\0/name",
    ] {
        assert!(save_as_path(p, value).is_err());
    }
    assert_eq!(
        save_as_path(p, "v2/file").unwrap(),
        Path::new("/example/v2/file")
    );
    assert_eq!(
        save_as_path(p, "/elsewhere/new.txt").unwrap(),
        Path::new("/elsewhere/new.txt")
    );
    assert_eq!(save_as_path(p, "~/copy").unwrap(), home().join("copy"));
}

pub(crate) fn move_new(src: &Path, dst: &Path) -> Result<()> {
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        src,
        rustix::fs::CWD,
        dst,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)?;
    Ok(())
}
#[cfg(test)]
fn copy_new(src: &Path, dst: &Path) -> Result<()> {
    let mut buf = vec![0; 1024 * 1024];
    crate::transfer::Progress::default().copy(src, dst, &mut buf)
}
impl Operation {
    pub fn run(&self) -> Result<()> {
        match self {
            Self::Create(dst, folder, base) => crate::create::commit(base, dst, *folder)?,
            Self::Batch(pairs) => {
                let mut seen = std::collections::HashSet::new();
                for (src, dst) in pairs {
                    ensure!(seen.insert(dst), "Duplicate target {}", dst.display());
                    src.symlink_metadata()?;
                    if src != dst {
                        match dst.symlink_metadata() {
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                            Err(e) => return Err(e.into()),
                            Ok(_) => anyhow::bail!("Already exists: {}", dst.display()),
                        }
                    }
                }
                for (i, (src, dst)) in pairs.iter().enumerate() {
                    if src != dst {
                        move_new(src, dst).with_context(|| {
                            format!("Stopped at item {} ({})", i + 1, src.display())
                        })?
                    }
                }
            }
            Self::Rename(a, b) => move_new(a, b)?,
            Self::Remove(request) => request.run()?,
            Self::Restore(paths) => crate::recycle::restore(paths)?,
            Self::Trash(paths) => {
                for p in paths {
                    use gio::prelude::FileExt;
                    gio::File::for_path(p)
                        .trash(gio::Cancellable::NONE)
                        .with_context(|| format!("Cannot move {} to trash", p.display()))?;
                }
            }
            Self::Paste(paths, dir, cut) => {
                let dir = dir.canonicalize()?;
                if !*cut {
                    return crate::transfer::Progress::default().run(paths, &dir);
                }
                for src in paths {
                    let dst = dir.join(src.file_name().context("Missing name")?);
                    if src.symlink_metadata()?.is_dir() {
                        ensure!(
                            !dir.starts_with(src.canonicalize()?),
                            "Cannot put a folder inside itself"
                        )
                    }
                    move_new(src, &dst)
                        .with_context(|| format!("Cannot transfer {}", src.display()))?;
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_overwrite_or_escape() -> Result<()> {
        let t = tempfile::tempdir()?;
        let d = t.path();
        let a = d.join("a");
        let b = d.join("b");
        for n in [".", "..", "../x", "", "a/b"] {
            assert!(named(d, n).is_err())
        }
        fs::write(&a, "one")?;
        fs::write(&b, "two")?;
        assert!(move_new(&a, &b).is_err());
        assert!(copy_new(&a, &b).is_err());
        assert_eq!(fs::read_to_string(b)?, "two");
        assert!(a.exists());
        Ok(())
    }
    #[test]
    fn archive_folder_preference_preserves_specialized_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        fs::create_dir(dir.join("docs"))?;
        for name in [
            "a.JAR",
            "b.ISO",
            "c.apk",
            "d.cbz",
            "e.tar.txt.gz",
            "f.ZIP",
            "g.tar.XZ",
            "h.7z",
        ] {
            fs::write(dir.join(name), "")?;
        }
        let entries = scan(dir, || true, |_| {})?;
        let mut settings: Settings = serde_json::from_str(r#"{"single_click_folders":true}"#)?;
        assert!(settings.archives_as_folders);
        for enabled in [true, false] {
            settings.archives_as_folders = enabled;
            let pins = DirectoryPins::for_view(dir, "", &settings, &Default::default());
            for e in entries.iter() {
                let automatic = matches!(e.ext.as_str(), "zip" | "xz" | "7z");
                assert_eq!(crate::archives::supported(e), !e.dir && e.ext != "gz");
                assert_eq!(
                    settings.single_click(pins.folder(e)),
                    e.dir || (enabled && automatic)
                );
            }
            for sort in [Sort::Name, Sort::Size, Sort::Modified, Sort::Kind] {
                for reverse in [true, false] {
                    let ids = project_view(pins.archives, &entries, true, "", sort, reverse);
                    for (pos, id) in ids.into_iter().enumerate() {
                        assert_eq!(pins.folder(&entries[id]), pos < if enabled { 4 } else { 1 });
                    }
                }
            }
        }
        Ok(())
    }
    #[test]
    fn directory_projection_and_links() -> Result<()> {
        let t = tempfile::tempdir()?;
        let d = t.path();
        fs::create_dir(d.join("z"))?;
        fs::write(d.join("A"), "")?;
        symlink("A", d.join(".link"))?;
        let data = scan(d, || true, |_| {})?;
        let ids = project(&data, false, "", Sort::Name, false);
        assert_eq!(ids.len(), 2);
        assert!(data[ids[0]].dir);
        assert_eq!(project(&data, true, "LiNk", Sort::Size, true).len(), 1);
        assert!(
            Operation::Paste(vec![d.join("z")], d.join("z"), false)
                .run()
                .is_err()
        );
        copy_new(&d.join(".link"), &d.join("link"))?;
        assert!(d.join("link").is_symlink());
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Default,
    Advanced,
}

impl Preset {
    fn settings(self) -> Settings {
        match self {
            Self::Default => Settings::default(),
            Self::Advanced => Settings {
                compact: true,
                single_click_folders: true,
                click_on_down: true,
                combine_toolbar: true,
                pin_mode: PinMode::Sticky,
                folder_layout: FolderLayout::Auto,
                program_terminal: crate::terminal::ProgramTerminal::Never,
                close_program: crate::terminal::CloseAction::Detach,
                ..Settings::default()
            },
        }
    }
}

impl Settings {
    // Presets change browser behavior while preserving appearance and editor preferences.
    pub fn apply_preset(&mut self, preset: Preset) {
        *self = Self {
            ui_theme: std::mem::take(&mut self.ui_theme),
            ui_scale: self.ui_scale,
            accent: self.accent,
            syntax_theme: std::mem::take(&mut self.syntax_theme),
            vim: self.vim,
            fonts: self.fonts.clone(),
            setup_dismissed: self.setup_dismissed,
            fast_reopen: self.fast_reopen,
            system_index: self.system_index,
            views: std::mem::take(&mut self.views),
            bookmarks: std::mem::take(&mut self.bookmarks),
            sidebar: std::mem::take(&mut self.sidebar),
            columns: self.columns,
            library: self.library,
            task_graph_width: self.task_graph_width,
            task_graphs_hidden: self.task_graphs_hidden,
            group_by_application: self.group_by_application,
            group_kernel_threads: self.group_kernel_threads,
            group_service_processes: self.group_service_processes,
            group_services: self.group_services,
            task_inspector_width: self.task_inspector_width,
            sort: self.sort,
            reverse: self.reverse,
            ..preset.settings()
        };
    }

    // Derive the indicator from current values so an individual change never
    // leaves a stale preset selected, even after a restart.
    pub fn matches_preset(&self, preset: Preset) -> bool {
        let p = preset.settings();
        self.compact == p.compact
            && self.no_previews == p.no_previews
            && self.large == p.large
            && self.hidden == p.hidden
            && self.archives_as_folders == p.archives_as_folders
            && self.single_click_folders == p.single_click_folders
            && self.single_click_files == p.single_click_files
            && self.click_on_down == p.click_on_down
            && self.no_sidebar == p.no_sidebar
            && self.combine_toolbar == p.combine_toolbar
            && self.split_below == p.split_below
            && self.common_sense == p.common_sense
            && self.mounts_first == p.mounts_first
            && self.pin_mode == p.pin_mode
            && self.folder_layout == p.folder_layout
            && (self.folder_layout == FolderLayout::None
                || self.split_on_overflow == p.split_on_overflow)
            && self.terminal_side == p.terminal_side
            && self.preview_side == p.preview_side
            && self.program_terminal == p.program_terminal
            && self.close_program == p.close_program
    }
}

#[test]
fn presets_preserve_personal_data_and_track_custom_changes() {
    let mut s = Settings::default();
    assert!(s.matches_preset(Preset::Default));
    assert_eq!(s.pin_mode, PinMode::Scroll);
    assert!(!s.click_on_down);
    s.bookmarks.push("/work".into());
    s.views.push(("/work".into(), true));
    s.sort = Sort::Name;
    s.reverse = false;
    s.columns[1].width = 143;
    assert!(s.group_kernel_threads && Preset::Advanced.settings().group_kernel_threads);
    assert!(
        serde_json::from_str::<Settings>("{}")
            .unwrap()
            .group_kernel_threads
    );
    for preset in [Preset::Default, Preset::Advanced] {
        assert!(preset.settings().group_by_application);
        let groups = preset.settings().task_groups();
        assert!(
            groups.kernel && groups.workers && groups.services == crate::monitor::ServiceGroup::All
        );
    }
    s.group_by_application = false;
    s.group_kernel_threads = false;
    s.group_service_processes = false;
    s.group_services = crate::monitor::ServiceGroup::Core;
    for (old, expected) in [
        (true, crate::monitor::ServiceGroup::All),
        (false, crate::monitor::ServiceGroup::Off),
    ] {
        let from_legacy: Settings =
            serde_json::from_value(serde_json::json!({"group_systemd_services":old})).unwrap();
        assert_eq!(from_legacy.group_services, expected);
    }
    s.task_graph_width = 318;
    s.sidebar = serde_json::from_str(r#"{"categories":["Storage","Places","Bookmarks"]}"#).unwrap();
    s.ui_theme = "OLED Black".into();
    s.syntax_theme = "Catppuccin Latte".into();
    s.accent = 2;
    s.vim = true;
    s.ui_scale = 125;
    assert!(s.matches_preset(Preset::Default));
    let original = serde_json::to_value(&s).unwrap();
    s.hidden = false;
    s.no_sidebar = true;
    assert!(!s.matches_preset(Preset::Default));
    s.apply_preset(Preset::Advanced);
    assert!(s.matches_preset(Preset::Advanced));
    assert_eq!(s.ui_theme, "OLED Black");
    assert!(s.compact && s.combine_toolbar && s.single_click_folders && !s.single_click_files);
    assert_eq!(s.folder_layout, FolderLayout::Auto);
    assert_eq!(s.pin_mode, PinMode::Sticky);
    assert_eq!(s.program_terminal, crate::terminal::ProgramTerminal::Never);
    assert_eq!(s.close_program, crate::terminal::CloseAction::Detach);
    let mut restored: Settings = serde_json::from_value(serde_json::to_value(s).unwrap()).unwrap();
    assert!(restored.matches_preset(Preset::Advanced));
    assert!(restored.click_on_down);
    restored.click_on_down = false;
    assert!(!restored.matches_preset(Preset::Advanced));
    restored.click_on_down = true;
    restored.compact = false;
    assert!(!restored.matches_preset(Preset::Advanced));
    restored.apply_preset(Preset::Default);
    assert_eq!(serde_json::to_value(restored).unwrap(), original);
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ui_scale: 100,
            effects: Default::default(),
            ui_theme: "Graphite".into(),
            fonts: Default::default(),
            syntax_theme: crate::text::Scheme::GruvboxDark.as_name().into(),
            terminal_side: crate::layout::Side::Bottom,
            preview_side: crate::layout::Side::Right,
            split_below: false,
            program_terminal: Default::default(),
            close_program: Default::default(),
            columns: default_columns(),
            library: Default::default(),
            task_graph_width: 276,
            task_graphs_hidden: false,
            group_by_application: true,
            group_kernel_threads: true,
            group_service_processes: true,
            group_services: crate::monitor::ServiceGroup::All,
            task_inspector_width: 342,
            folder_layout: Default::default(),
            split_on_overflow: false,
            combine_toolbar: false,
            hidden: true,
            views: vec![],
            compact: false,
            single_click_folders: false,
            archives_as_folders: true,
            single_click_files: false,
            click_on_down: false,
            no_previews: false,
            no_sidebar: false,
            large: false,
            mounts_first: true,
            pin_mode: PinMode::default(),
            common_sense: true,
            setup_dismissed: false,
            fast_reopen: true,
            system_index: true,
            vim: false,
            sidebar: Default::default(),
            bookmarks: vec![],
            accent: 0,
            sort: Sort::Modified,
            reverse: true,
        }
    }
}

#[cfg(test)]
mod performance_tests {
    use super::*;
    #[test]
    fn default_order_and_override() {
        let s = Settings::default();
        assert_eq!((s.sort, s.reverse), (Sort::Modified, true));
        let s: Settings = serde_json::from_str(r#"{"sort":"Name","reverse":false}"#).unwrap();
        assert_eq!((s.sort, s.reverse), (Sort::Name, false));
    }
    #[test]
    fn dotfiles_default_and_override() {
        assert!(Settings::default().hidden);
        let s: Settings = serde_json::from_str(r#"{"hidden":false}"#).unwrap();
        assert!(!s.hidden)
    }
    #[test]
    fn progress_and_cancellation() -> Result<()> {
        let t = tempfile::tempdir()?;
        let d = t.path();
        for i in 0..520 {
            fs::File::create(d.join(i.to_string()))?;
        }
        let first = std::cell::Cell::new(0);
        let data = scan(d, || true, |batch| first.set(batch.len()))?;
        assert_eq!(first.get(), 256);
        assert_eq!(data.len(), 520);
        assert!(scan(d, || false, |_| unreachable!()).is_err());
        Ok(())
    }
    #[test]
    fn transfers_preserve_links_and_source() -> Result<()> {
        let t = tempfile::tempdir()?;
        let d = t.path();
        let src = d.join("src");
        let dest = d.join("dest");
        fs::create_dir(&src)?;
        fs::create_dir(&dest)?;
        fs::write(src.join("note"), "note")?;
        symlink("note", src.join("link"))?;
        Operation::Paste(vec![src.clone()], dest.clone(), false).run()?;
        assert!(dest.join("src/link").is_symlink());
        assert!(src.join("note").exists());
        Operation::Paste(vec![src.join("note")], dest.clone(), true).run()?;
        assert_eq!(fs::read(dest.join("note"))?, b"note");
        assert!(!src.join("note").exists());
        Ok(())
    }
}

// Keep the extension verbatim. Expand the original stem last so tokens in real
// file names cannot be interpreted as part of the user's pattern.
pub fn batch_target(src: &Path, dir: bool, index: usize, pattern: &str) -> Result<PathBuf> {
    ensure!(!pattern.is_empty(), "Enter a name pattern");
    let stem = if dir {
        src.file_name()
    } else {
        src.file_stem()
    }
    .and_then(|v| v.to_str())
    .context("Cannot expand a non-UTF-8 file name")?;
    let base = pattern
        .replace("{n}", &format!("{:02}", index + 1))
        .replace("{name}", stem);
    let mut dst = named(src.parent().context("Missing parent")?, &base)?;
    if !dir && let Some(ext) = src.extension() {
        dst.as_mut_os_string().push(".");
        dst.as_mut_os_string().push(ext)
    }
    Ok(dst)
}
#[cfg(test)]
mod batch_tests {
    use super::*;
    #[test]
    fn preflight_collision_does_not_start_batch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let d = dir.path();
        let src = d.join("image.JpG");
        let src2 = d.join("sample.JpG");
        fs::write(&src, "1")?;
        fs::write(&src2, "2")?;
        fs::write(d.join("file-02.JpG"), "other")?;
        let pairs = vec![
            (src.clone(), batch_target(&src, false, 0, "file-{n}")?),
            (src2.clone(), batch_target(&src2, false, 1, "file-{n}")?),
        ];
        assert!(Operation::Batch(pairs).run().is_err());
        assert!(src.exists() && src2.exists());
        assert_eq!(
            batch_target(&src, false, 0, "{n}-{name}")?,
            d.join("01-image.JpG")
        );
        Ok(())
    }
}

impl Settings {
    pub fn single_click(&self, directory: bool) -> bool {
        if directory {
            self.single_click_folders
        } else {
            self.single_click_files
        }
    }
    fn default_grid(path: &Path) -> bool {
        let home = home();
        path == home.join("Pictures") || path == home.join("Videos")
    }
    pub fn grid_for(&self, path: &Path) -> bool {
        self.views
            .iter()
            .rev()
            .find(|(p, _)| p == path)
            .map_or_else(|| Self::default_grid(path), |(_, grid)| *grid)
    }
    pub fn set_grid(&mut self, path: &Path, grid: bool) {
        // JSON cannot represent non-UTF-8 paths. Keep the current tab usable.
        if path.to_str().is_none() {
            return;
        }
        self.views.retain(|(p, _)| p != path);
        if grid != Self::default_grid(path) {
            self.views.push((path.to_owned(), grid));
            if self.views.len() > 512 {
                self.views.remove(0);
            }
        }
    }
}
#[test]
fn view_defaults_and_persistence() {
    let mut s = Settings::default();
    let pictures = home().join("Pictures");
    let videos = home().join("Videos");
    let docs = home().join("Documents");
    assert!(s.grid_for(&pictures));
    assert!(s.grid_for(&videos));
    assert!(!s.grid_for(&docs));
    assert!(!s.grid_for(&docs.join("Videos")));
    assert!(!s.grid_for(&docs.join("Pictures")));
    s.set_grid(&pictures, false);
    s.set_grid(&videos, false);
    s.set_grid(&docs, true);
    let mut saved: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert!(!saved.grid_for(&pictures));
    saved.set_grid(&pictures, true);
    assert!(saved.grid_for(&pictures));
    assert!(!saved.grid_for(&videos));
    assert!(saved.grid_for(&docs));
    saved.set_grid(&docs, false);
    assert!(!saved.grid_for(&docs));
}

#[test]
fn ranked_search() {
    let entries = ["file-browser.rs", "fbr", "Fbr.md", ".fbr", "foo bar readme"]
        .map(|p| Entry::read(p.into()));
    let hits = project(&entries, false, "fbr", Sort::Name, false);
    assert_eq!(&hits[..2], &[1, 2]);
    assert!(hits.contains(&0));
    assert!(!hits.contains(&3));
    assert_eq!(project(&entries, true, "rs file", Sort::Name, false), [0]);
}
#[test]
fn single_click_migrates_to_folders_only() {
    for old in [false, true] {
        let mut settings: Settings =
            serde_json::from_value(serde_json::json!({"single": old})).unwrap();
        assert_eq!(settings.single_click(true), old);
        assert!(!settings.click_on_down);
        assert!(!settings.single_click(false));
        for files in [false, true] {
            settings.single_click_files = files;
            let saved = serde_json::to_value(&settings).unwrap();
            assert!(saved.get("single").is_none());
            let restored: Settings = serde_json::from_value(saved).unwrap();
            assert_eq!(restored.single_click(true), old);
            assert_eq!(restored.single_click(false), files);
        }
    }
}

#[test]
fn pin_modes_migrate_and_round_trip() {
    for (json, mode) in [
        ("{}", PinMode::Scroll),
        (r#"{"sticky_pins":true}"#, PinMode::Sticky),
        (r#"{"sticky_pins":false}"#, PinMode::Scroll),
    ] {
        assert_eq!(
            serde_json::from_str::<Settings>(json).unwrap().pin_mode,
            mode
        );
    }
    for mode in [PinMode::Sticky, PinMode::Scroll, PinMode::IconOnly] {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        settings.pin_mode = mode;
        let saved = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<Settings>(&saved).unwrap().pin_mode,
            mode
        );
    }
}

#[test]
fn toolbar_and_folder_layout_are_independent() {
    let old: Settings = serde_json::from_str(r#"{"side_by_side":true}"#).unwrap();
    assert_eq!(old.folder_layout, FolderLayout::Vertical);
    assert!(!old.combine_toolbar);
    assert!(!old.split_on_overflow);
    for folder_layout in [
        FolderLayout::None,
        FolderLayout::Auto,
        FolderLayout::Vertical,
        FolderLayout::Horizontal,
    ] {
        for combine_toolbar in [false, true] {
            let settings = Settings {
                folder_layout,
                split_on_overflow: true,
                combine_toolbar,
                ..Default::default()
            };
            let saved: Settings =
                serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
            assert!(saved.split_on_overflow);
            assert_eq!(
                (saved.folder_layout, saved.combine_toolbar),
                (folder_layout, combine_toolbar)
            );
        }
    }
}

#[test]
fn font_choices_survive_presets_and_relaunch() {
    let mut settings: Settings = serde_json::from_str("{}").unwrap();
    assert!(settings.fonts.interface.is_empty());
    assert_eq!(settings.fonts.interface_size, 12.5);
    assert_eq!(settings.fonts.monospace_size, 12.);
    settings.fonts.interface_size = 14.;
    settings.fonts.monospace_size = 16.5;
    settings.fonts.interface = "UI".into();
    settings.fonts.monospace = "Code".into();
    for preset in [Preset::Advanced, Preset::Default] {
        settings.apply_preset(preset);
        settings = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(settings.fonts.interface_size, 14.);
        assert_eq!(settings.fonts.monospace_size, 16.5);
        assert_eq!(settings.fonts.interface, "UI");
        assert_eq!(settings.fonts.monospace, "Code");
    }
}

#[test]
fn quick_setup_dismissal_survives_presets_and_relaunch() {
    let mut settings: Settings = serde_json::from_str("{}").unwrap();
    assert!(!settings.setup_dismissed);
    settings.setup_dismissed = true;
    for preset in [Preset::Advanced, Preset::Default] {
        settings.apply_preset(preset);
        settings = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert!(settings.setup_dismissed);
    }
}

#[test]
fn saved_layout_survives_narrow_pane() {
    let mut s = Settings::default();
    s.columns.swap(0, 2);
    s.columns[1].width = 110;
    s.columns[6].show = true;
    s.folder_layout = FolderLayout::Vertical;
    let s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
    assert_eq!(s.layout(280.).iter().filter(|c| c.show).count(), 1);
    let wide = s.layout(1024.);
    assert!(s.folder_layout == FolderLayout::Vertical && wide[6].show);
    assert_eq!(wide[2].field, Field::Name);
    assert_eq!(wide[1].width, 110);
}
#[test]
fn system_pins_follow_location_and_preserve_search_order() {
    let root = Path::new("/");
    let personal = Path::new("/home/me");
    let bookmarks = vec![
        PathBuf::from("/boot"),
        PathBuf::from("/srv"),
        PathBuf::from("/home/shared"),
    ];
    let entries = [
        "tmp", "opt", "mnt", "srv", "boot", "home", "dev", "usr", "var", "etc",
    ]
    .map(|n| Entry::draft(root, n, true));
    let mut ids = (0..entries.len()).collect::<Vec<_>>();
    let pins = DirectoryPins::for_path(root, personal, &bookmarks, "");
    pins.arrange(&entries, &mut ids);
    assert_eq!(
        ids.iter()
            .map(|&i| entries[i].name.as_str())
            .collect::<Vec<_>>(),
        [
            "home", "boot", "mnt", "usr", "etc", "var", "opt", "srv", "tmp", "dev"
        ]
    );
    let mut matches = vec![0, 5, 1];
    DirectoryPins::for_path(root, personal, &bookmarks, "t").arrange(&entries, &mut matches);
    assert_eq!(matches, [0, 5, 1]);
    let parent = personal.parent().unwrap();
    let homes = ["another", "shared", "me"].map(|n| Entry::draft(parent, n, true));
    let mut ids = [0, 1, 2];
    DirectoryPins::for_path(parent, personal, &bookmarks, "").arrange(&homes, &mut ids);
    assert_eq!(ids, [2, 1, 0]);
    assert!(
        !DirectoryPins::for_path(personal, personal, &bookmarks, "")
            .contains(&personal.join("etc"))
    );
}

#[test]
fn mounts_follow_pins_in_every_folder_sort() {
    let parent = Path::new("/test-mount-order");
    let mut entries = [
        "alpha",
        "team",
        "backup",
        "favorite",
        "notes",
        "zebra",
        "pinned-disk",
    ]
    .map(|name| Entry::draft(parent, name, name != "notes"));
    for (i, e) in entries.iter_mut().enumerate() {
        e.size = (i * 11 % 7) as u64;
        e.modified = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(i as u64));
    }
    let mounts: crate::storage::Mounts = Arc::new(
        [1, 2, 4, 6]
            .into_iter()
            .map(|i| (entries[i].path.clone(), Default::default()))
            .collect(),
    );
    let mut settings: Settings = serde_json::from_str("{}").unwrap();
    assert!(settings.mounts_first);
    settings.bookmarks = vec![entries[3].path.clone(), entries[6].path.clone()];
    let order = DirectoryPins::for_view(parent, "", &settings, &mounts);
    assert!(order.contains(&entries[6].path));
    assert!(!order.contains(&entries[1].path));
    assert!(
        DirectoryPins::for_view(parent, "a", &settings, &mounts)
            .promoted
            .is_empty()
    );
    settings.mounts_first = false;
    let disabled = DirectoryPins::for_view(parent, "", &settings, &mounts);
    assert!(disabled != order);
    assert!(disabled == DirectoryPins::for_view(parent, "", &settings, &Default::default()));
    settings.pin_mode = PinMode::Scroll;
    assert!(disabled == DirectoryPins::for_view(parent, "", &settings, &mounts));
    settings.pin_mode = PinMode::IconOnly;
    let icons = DirectoryPins::for_view(parent, "", &settings, &mounts);
    assert!(icons != disabled && icons.contains(&entries[3].path));
    settings.mounts_first = true;
    let icons_with_mounts = DirectoryPins::for_view(parent, "", &settings, &mounts);
    assert!(icons_with_mounts.contains(&entries[6].path));
    for sort in [Sort::Name, Sort::Kind, Sort::Size, Sort::Modified] {
        for reverse in [false, true] {
            let initial = project(&entries, true, "", sort, reverse);
            let mut normal = initial.clone();
            icons.arrange(&entries, &mut normal);
            assert_eq!(normal, initial);
            let mut expected = initial.clone();
            expected.sort_by_key(|&i| !matches!(i, 1 | 2 | 6));
            icons_with_mounts.arrange(&entries, &mut normal);
            assert_eq!(normal, expected);
            for (pins, enabled) in [(&order, true), (&disabled, false)] {
                let mut expected = initial.clone();
                expected.sort_by_key(|&i| match i {
                    3 | 6 => 0,
                    1 | 2 if enabled => 1,
                    _ => 2,
                });
                let mut ids = initial.clone();
                pins.arrange(&entries, &mut ids);
                assert_eq!(ids, expected);
            }
        }
    }
}
