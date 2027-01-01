//! Start the actual requested listings in parallel with platform / GPU setup.
//! Never serialize filenames or reuse a previous process's permissions.
use super::{
    Arc, HashSet, PathBuf, Settings, Snapshot, config, fs, project_view, scan, storage, watch_dirs,
};

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

pub type Listing = anyhow::Result<(Snapshot, Vec<usize>)>;
pub struct Scan {
    pub result: async_channel::Receiver<Listing>,
    pub preview: async_channel::Receiver<Snapshot>,
    pub token: Arc<()>,
}

pub struct Launch {
    pub tool: Option<(crate::activation::Tool, Option<PathBuf>)>,
    pub settings: Settings,
    pub sidebar: storage::Sidebar,
    pub paths: Vec<PathBuf>,
    pub scans: Vec<Scan>,
    pub watch: std::sync::mpsc::Sender<HashSet<PathBuf>>,
    pub events: async_channel::Receiver<PathBuf>,
}

impl Launch {
    pub fn start(request: crate::activation::Request, warm: bool) -> Self {
        let started = Instant::now();
        // Never open the target as a folder in the background. In particular
        // --search must still ask before accessing a slow or remote root.
        let (paths, tool) = match request.tool {
            None => (request.paths, None),
            Some(tool) => (
                vec![crate::files::home()],
                Some((tool, request.paths.into_iter().next())),
            ),
        };
        let sidebar = storage::Sidebar::start();
        let (watch, events) = watch_dirs();
        let _ = watch.send(paths.iter().cloned().collect());
        let settings: Settings = fs::read(config())
            .ok()
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default();
        let (done, finished) = mpsc::channel();
        let scans = paths
            .iter()
            .map(|path| Scan::start(path.clone(), &settings, done.clone()))
            .collect();
        // On a warm launch the renderer can beat even a local directory
        // scan. Give both panes a single, shared budget on the IPC worker.
        // When the last scan drops its sender, recv_timeout wakes immediately.
        drop(done);
        if warm {
            let _ =
                finished.recv_timeout(Duration::from_millis(2).saturating_sub(started.elapsed()));
        }
        Self {
            tool,
            settings,
            sidebar,
            paths,
            scans,
            watch,
            events,
        }
    }
}

impl Scan {
    fn start(path: PathBuf, settings: &Settings, done: mpsc::Sender<()>) -> Self {
        let (tx, result) = async_channel::bounded(1);
        let (batch, preview) = async_channel::bounded(1);
        let token = Arc::new(());
        let live = Arc::downgrade(&token);
        let archives = settings.archives_as_folders;
        let (hidden, sort, reverse) = (settings.hidden, settings.sort, settings.reverse);
        std::thread::spawn(move || {
            let data = scan(
                &path,
                || live.strong_count() > 0,
                |entries| {
                    let _ = batch.try_send(Arc::new(entries.to_vec()));
                },
            );
            let _ = tx.try_send(data.map(|data| {
                let ids = project_view(archives, &data, hidden, "", sort, reverse);
                (data, ids)
            }));
            drop(done);
        });
        Self {
            result,
            preview,
            token,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_uses_complete_sorted_listing_and_respects_hidden_files() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..300 {
            fs::write(dir.path().join(format!("{i:03}")), []).unwrap();
        }
        fs::write(dir.path().join(".secret"), []).unwrap();
        let settings = Settings {
            hidden: false,
            sort: crate::files::Sort::Name,
            reverse: false,
            ..Settings::default()
        };
        let job = Scan::start(dir.path().to_owned(), &settings, mpsc::channel().0);
        let (data, ids) = job.result.recv_blocking().unwrap().unwrap();
        assert_eq!(data.len(), 301);
        assert_eq!(ids.len(), 300);
        assert_eq!(data[ids[0]].name, "000");
        assert_eq!(data[ids[299]].name, "299");
    }

    #[test]
    fn startup_does_not_replace_read_errors_with_empty_folders() {
        let dir = tempfile::tempdir().unwrap();
        let job = Scan::start(
            dir.path().join("missing"),
            &Settings::default(),
            mpsc::channel().0,
        );
        assert!(job.result.recv_blocking().unwrap().is_err());
    }
}
