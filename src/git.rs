//! Local, read-only Git integration. Keep paths as bytes until display.
use super::{Arc, Browser, Context};
use std::{
    collections::HashMap,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
};
#[derive(Default, Clone, Copy, Debug)]
pub struct State {
    pub staged: bool,
    pub modified: bool,
    pub ignored: bool,
    pub new: bool,
    pub conflict: bool,
}
impl State {
    fn merge(&mut self, s: Self) {
        self.staged |= s.staged;
        self.modified |= s.modified;
        self.new |= s.new;
        self.conflict |= s.conflict;
    }
    pub fn label(self) -> &'static str {
        match self {
            s if s.conflict => "Conflict",
            s if s.ignored => "Ignored",
            s if s.staged && s.modified => "Staged + modified",
            s if s.staged => "Staged",
            s if s.modified => "Modified",
            s if s.new => "Untracked",
            _ => "Clean",
        }
    }
    pub fn color(self) -> u32 {
        if self.conflict {
            0xff817d
        } else if self.modified {
            0xeab46d
        } else if self.staged {
            0x74d69b
        } else {
            0x8eb6d9
        }
    }
}
pub struct Commit {
    pub id: String,
    pub short: String,
    pub when: String,
    pub author: String,
    pub title: String,
}

enum Query {
    Background,
    Changes,
    History(Option<PathBuf>),
    Worktrees,
}

#[derive(Default)]
pub struct Repo {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub branch: String,
    pub upstream: String,
    pub ahead: String,
    pub files: HashMap<PathBuf, State>,
    pub changes: Vec<(PathBuf, State)>,
    pub worktrees: Vec<(PathBuf, String)>,
    pub last: String,
    pub history: Vec<Commit>,
    pub history_failed: bool,
    pub scope: Option<PathBuf>,
}
fn git(dir: &Path, args: &[&str], path: Option<&Path>) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "color.ui=false",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1");
    if let Some(p) = path {
        cmd.arg("--").arg(p);
    }
    crate::helper::output(&mut cmd, 7, 64 << 20)
}
fn val(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
fn path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}
// Multiple tabs can race to read the same folder. Share in-flight work as
// well as completed snapshots, without holding the registry lock across I/O.
use std::{
    sync::{LazyLock, Mutex, OnceLock},
    time::{Duration, Instant},
};
type Snapshot = Arc<OnceLock<Option<Arc<Repo>>>>;
type Cache<T> = LazyLock<Mutex<lru::LruCache<PathBuf, (Instant, T)>>>;
static STATUS: Cache<Snapshot> =
    LazyLock::new(|| Mutex::new(lru::LruCache::new(24.try_into().unwrap())));
static LOG: Cache<(String, String)> =
    LazyLock::new(|| Mutex::new(lru::LruCache::new(32.try_into().unwrap())));

pub fn invalidate(dir: &Path) {
    let mut cache = STATUS.lock().unwrap();
    let stale: Vec<_> = cache
        .iter()
        .filter(|(path, (_, slot))| {
            path.starts_with(dir)
                || dir.starts_with(path)
                || slot.get().is_none_or(|value| {
                    value
                        .as_ref()
                        .is_some_and(|repo| dir.starts_with(&repo.git_dir))
                })
        })
        .map(|(path, _)| path.clone())
        .collect();
    for path in stale {
        cache.pop(&path);
    }
}

fn cached(dir: &Path, read: impl FnOnce() -> Option<Repo>) -> Option<Arc<Repo>> {
    let slot = {
        let mut cache = STATUS.lock().unwrap();
        if let Some((time, slot)) = cache.get(dir)
            && (slot.get().is_none() || time.elapsed() < Duration::from_secs(3))
        {
            slot.clone()
        } else {
            let slot = Snapshot::default();
            cache.put(dir.to_owned(), (Instant::now(), slot.clone()));
            slot
        }
    };
    let result = slot.get_or_init(|| read().map(Arc::new)).clone();
    // Don't retain huge worktrees once the requesting tabs close.
    if result
        .as_ref()
        .is_some_and(|r| r.changes.len() + r.files.len() > 4096)
    {
        STATUS.lock().unwrap().pop(dir);
    }
    result
}
fn latest(dir: &Path, root: &Path, oid: &str, manual: bool) -> String {
    if !manual
        && let Some((time, (head, text))) = LOG.lock().unwrap().get(root)
        && head == oid
        && time.elapsed() < Duration::from_secs(60)
    {
        return text.clone();
    }
    let Some(data) = git(
        dir,
        &["log", "-1", "--no-show-signature", "--format=%h  %ar  %s"],
        None,
    ) else {
        return String::new();
    };
    let text = val(&data).trim().to_owned();
    if !oid.is_empty() {
        LOG.lock().unwrap().put(
            root.to_owned(),
            (Instant::now(), (oid.to_owned(), text.clone())),
        );
    }
    text
}
impl Repo {
    fn parse(&mut self, dir: &Path, raw: &[u8]) -> String {
        let mut records = raw.split(|&b| b == 0);
        let mut oid = String::new();
        while let Some(line) = records.next() {
            if let Some(header) = line.strip_prefix(b"# branch.") {
                if let Some((k, v)) = val(header).split_once(' ') {
                    match k {
                        "head" => self.branch = v.into(),
                        "oid" => oid = v.into(),
                        "upstream" => self.upstream = v.into(),
                        "ab" => self.ahead = v.into(),
                        _ => {}
                    }
                }
                continue;
            }
            let Some(&tag) = line.first() else { continue };
            let (name, state) = match tag {
                b'!' | b'?' => (
                    &line[2..],
                    State {
                        ignored: tag == b'!',
                        new: tag == b'?',
                        ..Default::default()
                    },
                ),
                b'1' | b'2' | b'u' => {
                    let fields = match tag {
                        b'1' => 9,
                        b'2' => 10,
                        _ => 11,
                    };
                    let Some(name) = line.splitn(fields, |&b| b == b' ').nth(fields - 1) else {
                        continue;
                    };
                    if tag == b'2' {
                        records.next();
                    }
                    (
                        name,
                        State {
                            staged: line[2] != b'.',
                            modified: line[3] != b'.',
                            conflict: tag == b'u',
                            ..Default::default()
                        },
                    )
                }
                _ => continue,
            };
            let p = self
                .root
                .join(path(name.strip_suffix(b"/").unwrap_or(name)));
            if !state.ignored {
                self.changes.push((p.clone(), state))
            }
            if let Ok(rel) = p.strip_prefix(dir)
                && let Some(child) = rel.iter().next()
            {
                let item = dir.join(child);
                if item == p {
                    self.files.insert(item, state);
                } else if !state.ignored {
                    self.files.entry(item).or_default().merge(state)
                }
            }
        }
        if self.branch == "(detached)" {
            self.branch = format!("HEAD · {}", oid.chars().take(8).collect::<String>())
        }
        oid
    }
    pub fn summary(&self) -> String {
        if self.scope.is_none() {
            return self.last.clone();
        }
        self.history.first().map_or_else(String::new, |last| {
            format!(
                "Last change  ·  {}  {}  {}",
                last.short, last.when, last.title
            )
        })
    }

    fn load_history(dir: &Path, scope: Option<&Path>) -> Option<Vec<Commit>> {
        let mut args = vec![
            "log",
            "-120",
            "-z",
            "--no-show-signature",
            "--no-ext-diff",
            "--no-textconv",
            "--format=%H%x00%h%x00%ar%x00%an%x00%s",
        ];
        // --follow only works with one file. A directory's history must
        // include all changes under it, including paths which no longer exist.
        if scope.is_some_and(|p| p.symlink_metadata().is_ok_and(|m| !m.is_dir())) {
            args.push("--follow");
        }
        let log = git(dir, &args, scope)?;
        let mut fields = log.split(|&b| b == 0);
        let mut entries = Vec::new();
        while let Some(id) = fields.next().filter(|s| !s.is_empty()) {
            entries.push(Commit {
                id: val(id),
                short: val(fields.next()?),
                when: val(fields.next()?),
                author: val(fields.next()?),
                title: val(fields.next()?),
            });
        }
        Some(entries)
    }

    fn read(dir: &Path, query: Query) -> Option<Self> {
        let manual = !matches!(query, Query::Background);
        if !manual && !super::prefetch::local(dir) {
            return None;
        }
        let root = git(
            dir,
            &["rev-parse", "--show-toplevel", "--absolute-git-dir"],
            None,
        )?;
        let mut paths = root.split(|&b| b == b'\n');
        let mut repo = Self {
            root: path(paths.next()?),
            git_dir: path(paths.next()?),
            ..Default::default()
        };
        if !manual
            && (!super::prefetch::local(&repo.git_dir) || !super::prefetch::local(&repo.root))
        {
            return None;
        }
        let raw = git(
            dir,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--ignored=matching",
                "--untracked-files=normal",
                "--ignore-submodules=all",
                "-z",
            ],
            if manual { None } else { Some(Path::new(".")) },
        )?;
        let oid = repo.parse(dir, &raw);
        repo.last = latest(dir, &repo.root, &oid, manual);
        if matches!(query, Query::Worktrees) {
            let data =
                git(dir, &["worktree", "list", "--porcelain", "-z"], None).unwrap_or_default();
            for field in data.split(|&b| b == 0) {
                if let Some(p) = field.strip_prefix(b"worktree ") {
                    repo.worktrees.push((path(p), "Detached".into()))
                }
                if let Some(branch) = field.strip_prefix(b"branch refs/heads/")
                    && let Some(item) = repo.worktrees.last_mut()
                {
                    item.1 = val(branch)
                }
            }
        }
        if let Query::History(scope) = query {
            repo.scope = scope;
            if oid != "(initial)" {
                match Self::load_history(dir, repo.scope.as_deref()) {
                    Some(history) => repo.history = history,
                    None => repo.history_failed = true,
                }
            }
        }
        Some(repo)
    }
}
impl Browser {
    pub fn refresh_git(&mut self, i: usize, manual: bool, cx: &mut Context<Self>) {
        let query = match self.git_page {
            _ if !manual => Query::Background,
            1 => Query::History(self.view_tab(i).inspected().map(|e| e.path.clone())),
            2 => Query::History(None),
            3 => Query::Worktrees,
            _ => Query::Changes,
        };
        if let Query::History(Some(path)) = &query
            && self.view_tab(i).git.as_ref().and_then(|g| g.scope.as_ref()) != Some(path)
        {
            self.scrolls.git[1].set_offset(Default::default());
        }
        let t = if i == super::PREVIEW {
            let Some(t) = self.folder_preview.as_mut() else {
                return;
            };
            t
        } else {
            self.panes[i].tab_mut()
        };
        t.git_ticket = Arc::new(());
        let weak = Arc::downgrade(&t.git_ticket);
        let check = weak.clone();
        let dir = t.path.clone();
        if manual {
            self.git_wait = true
        }
        let task = cx.background_executor().spawn(async move {
            if weak.strong_count() == 0 {
                return None;
            }
            if manual {
                invalidate(&dir);
                Repo::read(&dir, query).map(Arc::new)
            } else {
                cached(&dir, || Repo::read(&dir, Query::Background))
            }
        });
        cx.spawn(async move |view, cx| {
            let repo = task.await;
            if check.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                if let Some(t) = s
                    .panes
                    .iter_mut()
                    .flat_map(|p| p.tabs.iter_mut())
                    .chain(s.folder_preview.iter_mut())
                    .find(|t| check.ptr_eq(&Arc::downgrade(&t.git_ticket)))
                {
                    t.git = repo;
                    if manual {
                        s.git_wait = false
                    }
                    s.watch_visible();
                    cx.notify()
                }
            });
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_until_invalidated() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let initial = cached(dir, || {
            Some(Repo {
                git_dir: dir.join(".git"),
                ..Default::default()
            })
        })
        .unwrap();
        assert!(Arc::ptr_eq(&initial, &cached(dir, || panic!()).unwrap()));
        invalidate(&dir.join(".git"));
        assert!(cached(dir, || None).is_none());
        invalidate(dir);
    }
    #[test]
    fn history_tracks_renames_and_copy_uses_the_full_id() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let run = |args: &[&str]| git(dir, args, None).unwrap();
        let commit = |subject: &str| {
            run(&["add", "."]);
            run(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                subject,
            ]);
            val(&run(&["rev-parse", "HEAD"])).trim().to_owned()
        };
        run(&["init", "-b", "main"]);
        let name = dir.join("renamed [one].txt");
        std::fs::write(dir.join("one"), "some text").unwrap();
        let first = commit("Original");
        std::fs::rename(dir.join("one"), &name).unwrap();
        let last = commit("Renamed");
        std::fs::write(dir.join("another"), "different").unwrap();
        commit("Unrelated");
        let repo = Repo::read(dir, Query::History(Some(name))).unwrap();
        assert!(repo.last.contains("Unrelated"));
        assert!(repo.summary().contains("Renamed"));
        assert_eq!(repo.history.len(), 2);
        assert_eq!(repo.history[0].id, last);
        assert_eq!(repo.history[1].id, first);
        let changes = Repo::read(dir, Query::Changes).unwrap();
        assert!(changes.history.is_empty() && changes.worktrees.is_empty());
        let untracked = dir.join("new");
        std::fs::write(&untracked, "draft").unwrap();
        let repo = Repo::read(dir, Query::History(Some(untracked))).unwrap();
        assert!(repo.summary().is_empty() && !repo.history_failed);
    }
    #[test]
    fn local_status_and_history() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        let run = |args: &[&str]| assert!(git(dir, args, None).is_some());
        run(&["init", "-b", "topic"]);
        std::fs::write(dir.join(".gitignore"), "dist/\n").unwrap();
        std::fs::create_dir(dir.join("dist")).unwrap();
        std::fs::write(dir.join("dist/a"), "ignored").unwrap();
        std::fs::write(dir.join("one file"), "v1").unwrap();
        run(&["add", "."]);
        run(&[
            "-c",
            "user.name=Example",
            "-c",
            "user.email=a@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "First",
        ]);
        std::fs::write(dir.join("one file"), "v2").unwrap();
        run(&["add", "."]);
        std::fs::write(dir.join("one file"), "v3").unwrap();
        let repo = Repo::read(dir, Query::History(Some(dir.join("one file")))).unwrap();
        let state = repo.files[&dir.join("one file")];
        assert!(state.staged && state.modified);
        assert!(repo.files[&dir.join("dist")].ignored);
        assert_eq!(repo.branch, "topic");
        assert_eq!(repo.history[0].title, "First");
        assert!(repo.worktrees.is_empty());
        let repo = Repo::read(dir, Query::Worktrees).unwrap();
        assert!(repo.history.is_empty());
        assert_eq!(repo.worktrees.len(), 1);
    }
}
