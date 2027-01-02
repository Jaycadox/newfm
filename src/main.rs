mod activation;
mod admin;
mod apps;
mod archives;
mod catalog;
mod checks;
mod code_io;
mod commands;
mod convert;
mod create;
mod database;
mod distribution;
mod doctor;
mod editor;
mod executable;
mod files;
mod flash;
mod git;
mod helper;
mod icons;
mod job;
mod layout;
mod media;
mod meter_reader;
mod model;
mod monitor;
mod motion;
mod packages;
mod paths;
mod prefetch;
mod properties;
mod recycle;
mod runner;
#[cfg(feature = "live-update")]
mod runtime;
mod safety;
mod service;
mod standby;
mod startup;
mod steam;
mod storage;
mod system;
mod terminal;
mod text;
mod thumbs;
mod transfer;
mod transfers;
mod typefaces;
mod ui;
mod units;
mod update;
mod video;
mod worker;
mod xdnd;
use commands::*;
use files::*;
use gpui::{
    component::{
        Theme, ThemeMode,
        input::{Input, InputEvent as EditEvent, InputState},
        scroll::Scrollbar,
    },
    prelude::*,
    *,
};
use std::{
    collections::{HashSet, VecDeque},
    fs,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

struct Visit {
    path: PathBuf,
    scroll: UniformListScrollHandle,
    pin_scroll: UniformListScrollHandle,
    file_scroll: UniformListScrollHandle,
}
const DEFAULT_FOLDER_SHARE: f32 = 0.4;
#[derive(Clone, Copy)]
struct FolderDrag {
    window: WindowId,
    pane: usize,
    vertical: bool,
    origin: Point<Pixels>,
    start: f32,
    extent: f32,
}
struct Tab {
    id: u64,
    draft: Option<Entry>,
    created: Option<PathBuf>,
    resuming: Option<Box<ui::updates::Position>>,
    folder_height: f32,
    folder_share: f32,
    git: Option<Arc<git::Repo>>,
    git_ticket: Arc<()>,
    path: PathBuf,
    back: Vec<Visit>,
    forward: Vec<Visit>,
    grid: bool,
    zoom: [f32; 2],
    data: Snapshot,
    ids: Arc<Vec<usize>>,
    pins: Arc<DirectoryPins>,
    selection: HashSet<PathBuf>,
    anchor: usize,
    cursor: Option<usize>,
    last_click: Option<PathBuf>,
    opening: Option<(PathBuf, Instant)>,
    refreshing: Option<PathBuf>,
    refreshed: Option<Instant>,
    entering: bool,
    scroll: UniformListScrollHandle,
    pin_scroll: UniformListScrollHandle,
    file_scroll: UniformListScrollHandle,
    filter: String,
    request: u64,
    token: Arc<()>,
    error: Option<String>,
    loading: bool,
    scanning: bool,
    access: admin::Access,
}
impl Tab {
    fn new(path: PathBuf, grid: bool) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_TAB: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_TAB.fetch_add(1, Ordering::Relaxed),
            path,
            draft: None,
            created: None,
            resuming: None,
            grid,
            zoom: [1.; 2],
            folder_share: DEFAULT_FOLDER_SHARE,
            folder_height: 0.5,
            git: None,
            git_ticket: Arc::new(()),
            back: vec![],
            forward: vec![],
            data: Arc::default(),
            ids: Arc::default(),
            pins: Default::default(),
            selection: Default::default(),
            anchor: 0,
            cursor: None,
            last_click: None,
            opening: None,
            refreshing: None,
            refreshed: None,
            entering: true,
            scroll: UniformListScrollHandle::new(),
            pin_scroll: UniformListScrollHandle::new(),
            file_scroll: UniformListScrollHandle::new(),
            filter: String::new(),
            request: 0,
            token: Arc::new(()),
            error: None,
            loading: true,
            scanning: false,
            access: admin::Access::Normal,
        }
    }
    fn scale(&self) -> f32 {
        self.zoom[self.grid as usize]
    }
    fn visit(&self) -> Visit {
        Visit {
            path: self.path.clone(),
            scroll: self.scroll.clone(),
            pin_scroll: self.pin_scroll.clone(),
            file_scroll: self.file_scroll.clone(),
        }
    }
    fn entry(&self, i: usize) -> &Entry {
        self.by_id(self.ids[i])
    }
    fn by_id(&self, id: usize) -> &Entry {
        self.data
            .get(id)
            .unwrap_or_else(|| self.draft.as_ref().expect("draft row"))
    }
    // Wait for a complete listing: a cached or partially streamed folder
    // can still gain rows. Never reselect after a manual clear or refresh.
    fn select_on_entry(&mut self) {
        if std::mem::take(&mut self.entering)
            && self.filter.is_empty()
            && self.ids.len() == 1
            && self.cursor.is_none()
            && self.selection.is_empty()
        {
            self.pick(0, false, false);
        }
    }
    fn pick(&mut self, i: usize, ctrl: bool, shift: bool) {
        if i >= self.ids.len() {
            return;
        }
        if !ctrl {
            self.selection.clear()
        }
        if shift {
            let anchor = self.anchor.min(self.ids.len() - 1);
            for j in anchor.min(i)..=anchor.max(i) {
                self.selection.insert(self.data[self.ids[j]].path.clone());
            }
        } else {
            self.anchor = i;
            let p = self.entry(i).path.clone();
            if !self.selection.remove(&p) {
                self.selection.insert(p);
            }
        }
        self.cursor = Some(i)
    }
}
struct Pane {
    tab_strip: ScrollHandle,
    revealed_tab: std::cell::Cell<Option<(usize, usize, i32)>>,
    tabs: Vec<Tab>,
    current: usize,
}
impl Pane {
    fn new(path: PathBuf, grid: bool) -> Self {
        Self::with_tabs(vec![Tab::new(path, grid)], 0)
    }
    fn with_tabs(tabs: Vec<Tab>, current: usize) -> Self {
        Self {
            tabs,
            current,
            tab_strip: ScrollHandle::new(),
            revealed_tab: Default::default(),
        }
    }
    fn tab(&self) -> &Tab {
        &self.tabs[self.current]
    }
    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.current]
    }
}
struct CachedDirectory {
    path: PathBuf,
    data: Snapshot,
    ids: Arc<Vec<usize>>,
    options: (bool, Sort, bool, String, Arc<DirectoryPins>),
}
const STANDARD_PLACES: [(&str, &str); 8] = [
    ("Home", "house"),
    ("Downloads", "download"),
    ("Documents", "files"),
    ("Pictures", "image"),
    ("Music", "music"),
    ("Videos", "film"),
    ("Desktop", "monitor"),
    ("Projects", "folder-code"),
];
fn standard_places(home: &std::path::Path) -> Vec<(String, &'static str, PathBuf)> {
    STANDARD_PLACES
        .into_iter()
        .map(|(label, glyph)| {
            let path = if label == "Home" {
                home.to_owned()
            } else {
                home.join(label)
            };
            (label.into(), glyph, path)
        })
        .collect()
}
const PREVIEW: usize = usize::MAX;
struct Browser {
    _keys: gpui::Subscription,
    steam: Arc<steam::Steam>,
    steam_places: Option<Vec<(String, PathBuf)>>,
    steam_ticket: Arc<()>,
    tools: ui::tools::Tools,
    mods: ui::mods::Inbox,
    applications: ui::applications::Applications,
    database: ui::database_view::Database,
    picker_history: Vec<PickerPage>,
    font_preview: Option<typefaces::Fonts>,
    font_scroll: bool,
    font_held: bool,
    font_drag: Option<Bounds<Pixels>>,
    font_options: Arc<Vec<SharedString>>,
    families: Option<Vec<typefaces::Family>>,
    doctor: Vec<doctor::Check>,
    remedies: ui::Remedies,
    doctor_task: Option<Task<()>>,
    prewarm: service::Panel,
    updates: ui::updates::State,
    workspace: ui::workspace::Workspace,
    store_panel: Option<ui::store_panel::Panel>,
    xdnd: Option<xdnd::Export>,
    window_drag: Option<Point<Pixels>>,
    editor: Option<editor::Editor>,
    code: Option<ui::code::Draft>,
    scrub: video::Scrub,
    git_page: usize,
    git_wait: bool,
    edit_names: Option<(Snapshot, Vec<usize>)>,
    full: bool,
    restore_full: bool,
    strip_visible: bool,
    warm: prefetch::Warm,
    probes: executable::Probes,
    model: model::Viewer,
    lit_thumb: model::Viewer,
    media: media::Inspector,
    player: video::Player,
    text: text::Preview,
    motion: motion::Motion,
    grid_lock: Option<(usize, usize)>,
    search_moved: bool,
    scrolls: motion::Scrolls,
    pinch: Option<(usize, usize, f32)>,
    dock: terminal::Dock,
    term_focus: FocusHandle,
    places: Vec<(String, &'static str, PathBuf)>,
    panes: Vec<Pane>,
    active: usize,
    settings: Settings,
    preferences: Preferences,
    theme_gallery: bool,
    scale_drag: Option<Bounds<Pixels>>,
    effect_drag: Option<(ui::effects::Layer, Bounds<Pixels>)>,
    focus: FocusHandle,
    input: Entity<InputState>,
    rename_indices: std::collections::HashMap<PathBuf, usize>,
    creation: Option<create::Draft>,
    rename_items: Vec<(PathBuf, bool)>,
    dialog: Option<Cmd>,
    properties: Option<ui::property_panel::Panel>,
    context_menu: Option<ActionMenu>,
    // None when closed, otherwise the last folder the inspector followed.
    inspector_dir: Option<PathBuf>,
    peek: Option<(usize, PathBuf)>,
    pinned: Option<Entry>,
    pinned_parent: Option<PathBuf>,
    pin_request: Arc<()>,
    folder_preview: Option<Tab>,
    preview_focus: FocusHandle,
    inspector_width: Option<f32>,
    resizing_preview: bool,
    folder_drag: Option<FolderDrag>,
    marquee: Option<ui::drag::Marquee>,
    file_press: Option<ui::drag::Press>,
    split: f32,
    resizing: bool,
    preview: thumbs::Thumbs,
    query: String,
    suggestions: paths::Suggestions,
    highlight: usize,
    menu_scroll: UniformListScrollHandle,
    clipboard: Option<(Vec<PathBuf>, bool)>,
    message: String,
    more_volumes: bool,
    apps_collapsed: HashSet<storage::Application>,
    volumes: Vec<storage::Volume>,
    mounts: storage::Mounts,
    mount_jobs: Arc<Vec<catalog::manual::Job>>,
    storage_refresh: std::sync::mpsc::Sender<storage::Request>,
    storage_note: String,
    archives: ui::archive_panel::State,
    transfer: Option<transfer::Transfer>,
    pending: Option<safety::Pending>,
    busy: bool,
    thumbs: thumbs::Thumbs,
    cache: VecDeque<CachedDirectory>,
    serial: u64,
    watch: Watch,
}
type Watch = std::sync::mpsc::Sender<(HashSet<PathBuf>, bool)>;
struct Changed {
    dir: PathBuf,
    loader: Option<PathBuf>,
}
fn watch_dirs() -> (Watch, async_channel::Receiver<Changed>) {
    use notify::{RecursiveMode, Watcher};
    let (tx, rx) = std::sync::mpsc::channel::<(HashSet<PathBuf>, bool)>();
    let (events, out) = async_channel::bounded(128);
    std::thread::spawn(move || {
        let Ok(mut watcher) =
            notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
                use notify::{
                    EventKind,
                    event::{AccessKind, AccessMode, ModifyKind, RenameMode},
                };
                if let Ok(e) = e {
                    let closed = matches!(
                        e.kind,
                        EventKind::Access(AccessKind::Close(AccessMode::Write))
                    );
                    if e.kind.is_access() && !closed {
                        return;
                    }
                    let finished = closed
                        || matches!(
                            e.kind,
                            EventKind::Create(_)
                                | EventKind::Modify(ModifyKind::Name(
                                    RenameMode::To | RenameMode::Both
                                ))
                        );
                    for path in e.paths {
                        if transfer::staging(&path) {
                            continue;
                        }
                        let loader = finished && runner::overrides::loader(&path).is_some();
                        if closed && !loader {
                            continue;
                        }
                        if let Some(dir) = path.parent() {
                            let _ = events.try_send(Changed {
                                dir: dir.into(),
                                loader: loader.then_some(path),
                            });
                        }
                    }
                }
            })
        else {
            return;
        };
        let mut paths = HashSet::new();
        let mut downloads = None;
        while let Ok((mut next, suggest)) = rx.recv() {
            if suggest {
                let paths = downloads.get_or_insert_with(runner::overrides::downloads);
                next.extend(paths.iter().cloned());
            } else {
                downloads = None
            }

            for p in paths.difference(&next) {
                let _ = watcher.unwatch(p);
            }
            for p in next.difference(&paths) {
                let _ = watcher.watch(p, RecursiveMode::NonRecursive);
            }
            paths = next;
        }
    });
    (tx, out)
}
impl Browser {
    fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.updates.switching {
            return false;
        }
        if self.code_guard(cx) {
            return false;
        }
        if self.busy || self.tools.busy() {
            self.message = "Waiting for file operation to finish".into();
            cx.notify();
            false
        } else if let Some(ed) = &mut self.editor
            && !ed.edits.is_empty()
        {
            ed.saving_as = false;
            ed.discard = true;
            cx.notify();
            false
        } else {
            match self.dock.request_close(None, self.settings.close_program) {
                Ok(true) => true,
                result => {
                    if let Err(error) = result {
                        self.message = error.to_string();
                    }
                    cx.notify();
                    false
                }
            }
        }
    }
    fn new(
        launch: startup::Launch,
        resume: Option<ui::updates::Session>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let startup::Launch {
            standalone,
            reveal,
            tool,
            mut settings,
            preferences,
            paths,
            scans,
            sidebar,
            watch,
            events,
        } = launch;
        settings.fonts.clamp_sizes();
        settings.ui_scale = settings.ui_scale.clamp(75, 175);
        ui::appearance::apply(&settings, cx);
        cx.observe_window_activation(w, |s, w, cx| {
            if w.is_window_active()
                && (s.dialog == Some(Cmd::Settings) || !s.settings.setup_dismissed)
                && standby::available()
            {
                s.service_action(service::Action::Inspect, cx);
            }
        })
        .detach();
        let keys = cx.weak_entity();
        let key_events = cx.intercept_keystrokes(move |e, w, cx| {
            ui::updates::touched();
            #[cfg(feature = "ui-test")]
            if e.keystroke.key == "f8" {
                motion::simulate_pinch(w);
                return;
            }
            let _ = keys.update(cx, |s, cx| s.key(e, w, cx));
        });
        let focus = cx.focus_handle();
        focus.focus(w, cx);
        let input = cx.new(|cx| InputState::new(w, cx));
        cx.subscribe_in(&input, w, |this, input, event, w, cx| match event {
            EditEvent::Change => {
                let value = input.read(cx).value().to_string();
                // Restoring a parent picker already reinstated its selection and scroll.
                if this.query == value
                    && (matches!(
                        this.dialog,
                        Some(Cmd::Palette | Cmd::Settings | Cmd::Materials | Cmd::SyntaxTheme)
                    ) || this.dialog.is_some_and(Cmd::is_font))
                {
                    return;
                }
                this.query = value;
                if matches!(this.dialog, Some(Cmd::File | Cmd::Folder)) {
                    this.update_creation(cx);
                }
                if this.dialog == Some(Cmd::Filter) {
                    this.filter_changed(cx);
                }
                if this.dialog == Some(Cmd::Location) {
                    this.suggest(cx)
                }
                if matches!(this.dialog, Some(Cmd::Doctor | Cmd::Materials)) {
                    this.scrolls.settings.set_offset(Default::default());
                }
                this.highlight = 0;
                this.font_scroll = false;
                this.font_held = false;
                if this.dialog.is_some_and(Cmd::is_font) {
                    this.filter_fonts();
                    this.preview_highlight(cx);
                }
                this.menu_scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify()
            }
            EditEvent::PressEnter { .. } => {
                // The shared input subscription is bound to the original window.
                // Resolve Enter in the window that actually opened the editor.
                if let Some(id) = this.workspace.input_window
                    && id != w.window_handle().window_id()
                {
                    let view = cx.weak_entity();
                    cx.defer(move |cx| {
                        if let Some(handle) = cx.windows().into_iter().find(|h| h.window_id() == id)
                        {
                            let _ = handle
                                .update(cx, |_, w, cx| view.update(cx, |s, cx| s.submit(w, cx)));
                        }
                    });
                } else {
                    this.submit(w, cx)
                }
            }
            _ => {}
        })
        .detach();
        let (thumbs, rx) = thumbs::Thumbs::new(320, 256, 3, cx);
        let (preview, images) = thumbs::Thumbs::new(1280, 6, 1, cx);
        cx.spawn(async move |this, cx| {
            while let Ok(image) = images.recv().await {
                if this
                    .update(cx, |s, cx| {
                        s.preview.finish(image, cx);
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(item) = rx.recv().await {
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
                if this
                    .update(cx, |s, cx| {
                        s.thumbs.finish(item, cx);
                        while let Ok(t) = rx.try_recv() {
                            s.thumbs.finish(t, cx)
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(dir) = events.recv().await {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let mut changed = HashSet::new();
                let mut loaders = HashSet::new();
                for event in std::iter::once(dir)
                    .chain(std::iter::from_fn(|| events.try_recv().ok()).take(128))
                {
                    changed.insert(event.dir);
                    if let Some(path) = event.loader {
                        loaders.insert(path);
                    }
                }

                for path in &changed {
                    git::invalidate(path);
                }
                if this
                    .update(cx, |s, cx| {
                        if !loaders.is_empty() {
                            s.mod_candidates(loaders.into_iter().collect(), cx);
                        }
                        if s.pinned_parent
                            .as_ref()
                            .is_some_and(|p| changed.contains(p))
                            && let Some(entry) = &s.pinned
                        {
                            let path = entry.path.clone();
                            s.pin_request = Arc::new(());
                            let ticket = Arc::downgrade(&s.pin_request);
                            let job = cx
                                .background_executor()
                                .spawn(async move { Entry::read(path) });
                            cx.spawn(async move |view, cx| {
                                let updated = job.await;
                                let _ = view.update(cx, |s, cx| {
                                    if ticket.strong_count() > 0
                                        && s.pinned.as_ref().is_some_and(|e| {
                                            e.path == updated.path && e.stamp != updated.stamp
                                        })
                                    {
                                        s.pinned = Some(updated);
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                        if let Some(d) = &s.creation
                            && let Some(changed) = changed
                                .iter()
                                .find(|p| **p != d.base && d.tab.path.starts_with(p))
                        {
                            s.refresh_creation(changed, cx);
                        }
                        if s.folder_preview
                            .as_ref()
                            .is_some_and(|t| changed.contains(&t.path))
                        {
                            s.load_target(None, true, cx)
                        }
                        for i in 0..s.panes.len() {
                            if changed.contains(&s.panes[i].tab().path) {
                                s.load(i, true, cx)
                            } else if s.panes[i]
                                .tab()
                                .git
                                .as_ref()
                                .is_some_and(|g| changed.contains(&g.git_dir))
                            {
                                s.refresh_git(i, s.dialog == Some(Cmd::Git) && i == s.active, cx)
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let panes = paths
            .into_iter()
            .map(|p| Pane::new(p.clone(), settings.grid_for(&p)))
            .collect();
        let mut b = Self {
            _keys: key_events,
            steam: Arc::default(),
            steam_places: Some(Vec::new()),
            steam_ticket: Arc::new(()),
            tools: Default::default(),
            mods: Default::default(),
            store_panel: None,
            applications: Default::default(),
            database: Default::default(),
            picker_history: Vec::new(),
            font_preview: None,
            font_scroll: false,
            font_held: false,
            font_drag: None,
            font_options: Arc::default(),
            families: None,
            doctor: vec![],
            remedies: Default::default(),
            doctor_task: None,
            prewarm: Default::default(),
            updates: Default::default(),
            workspace: ui::workspace::Workspace::new(w),
            xdnd: None,
            window_drag: None,
            editor: None,
            code: None,
            scrub: Default::default(),
            git_page: 0,
            git_wait: false,
            edit_names: Default::default(),
            full: false,
            restore_full: false,
            strip_visible: false,
            warm: Default::default(),
            probes: executable::Probes::new(cx),
            model: Default::default(),
            lit_thumb: Default::default(),
            media: Default::default(),
            player: Default::default(),
            text: Default::default(),
            motion: Default::default(),
            pinch: None,
            grid_lock: None,
            search_moved: false,
            scrolls: Default::default(),
            dock: terminal::Dock::new(&settings.fonts),
            term_focus: cx.focus_handle(),
            places: standard_places(&home()),
            panes,
            active: 0,
            settings,
            preferences,
            theme_gallery: false,
            scale_drag: None,
            effect_drag: None,
            focus,
            input,
            rename_indices: Default::default(),
            creation: None,
            rename_items: vec![],
            dialog: None,
            properties: None,
            context_menu: None,
            inspector_dir: None,
            peek: None,
            pinned: None,
            pinned_parent: None,
            pin_request: Arc::new(()),
            folder_preview: None,
            preview_focus: cx.focus_handle(),
            inspector_width: None,
            resizing_preview: false,
            folder_drag: None,
            marquee: None,
            file_press: None,
            split: 0.5,
            resizing: false,
            preview,
            query: String::new(),
            suggestions: Default::default(),
            highlight: 0,
            menu_scroll: UniformListScrollHandle::new(),
            clipboard: None,
            message: String::new(),
            more_volumes: false,
            apps_collapsed: HashSet::new(),
            volumes: vec![],
            mounts: Default::default(),
            mount_jobs: Arc::default(),
            storage_refresh: sidebar.refresh.clone(),
            storage_note: String::new(),
            archives: Default::default(),
            transfer: None,
            pending: None,
            busy: false,
            thumbs,
            cache: Default::default(),
            serial: 0,
            watch,
        };
        if resume.is_none()
            && !update::handoff::restoring()
            && standby::available()
            && !cfg!(feature = "ui-test")
        {
            cx.background_executor()
                .spawn(async {
                    if let Err(e) = service::opened() {
                        eprintln!("NewFM prewarm: {e:#}");
                    }
                })
                .detach();
        }
        if standalone.is_none() && !b.settings.setup_dismissed {
            b.refresh_doctor(cx);
            if standby::available() {
                b.service_action(service::Action::Inspect, cx);
            }
        }
        sidebar.attach(&mut b, cx);
        #[cfg(feature = "live-update")]
        runtime::on_close();
        b.schedule_updates(w, cx);
        b.watch_transfers(cx);
        if let Some(k) = standalone {
            b.set_application(k, w);
            b.applications.initial_folder_deferred = true;
            b.tab_mut().loading = false;
        } else {
            b.refresh_steam(cx);
        }
        if let Some(path) = reveal {
            b.tab_mut().created = Some(path);
        }
        if let Some(snapshot) = resume {
            snapshot.restore(&mut b, w, cx);
        }
        for (i, scan) in scans.into_iter().enumerate() {
            b.load_access(Some(i), true, false, Some(scan), cx)
        }
        b.prepare_tools(w, cx);
        b.connect_windows(w, cx);
        if let Some((kind, path)) = tool {
            b.open_tool(kind, layout::Side::Tab, path, w, cx);
        }
        b
    }
    fn view_tab(&self, i: usize) -> &Tab {
        if i == PREVIEW {
            self.folder_preview.as_ref().unwrap()
        } else {
            self.panes[i].tab()
        }
    }
    fn view_tab_mut(&mut self, i: usize) -> Option<&mut Tab> {
        if i == PREVIEW {
            self.folder_preview.as_mut()
        } else {
            self.panes.get_mut(i).map(Pane::tab_mut)
        }
    }
    fn tab(&self) -> &Tab {
        self.panes[self.active].tab()
    }
    fn tab_mut(&mut self) -> &mut Tab {
        self.panes[self.active].tab_mut()
    }
    fn load(&mut self, i: usize, rescan: bool, cx: &mut Context<Self>) {
        self.load_target(Some(i), rescan, cx)
    }
    fn watch_visible(&self) {
        let _ = self.watch.send((
            self.panes
                .iter()
                .skip(usize::from(self.applications.initial_folder_deferred))
                .map(|p| p.tab().path.clone())
                .chain(self.folder_preview.iter().map(|t| t.path.clone()))
                .chain(self.pinned_parent.iter().cloned())
                .chain(
                    self.creation
                        .iter()
                        .filter(|d| !d.tab.loading && d.tab.error.is_none())
                        .map(|d| {
                            d.missing
                                .as_deref()
                                .and_then(|p| p.parent())
                                .unwrap_or(&d.tab.path)
                                .to_owned()
                        }),
                )
                .chain(
                    self.panes
                        .iter()
                        .filter_map(|p| p.tab().git.as_ref().map(|g| g.git_dir.clone())),
                )
                .collect(),
            self.settings.suggest_wine_mods,
        ));
    }
    fn load_target(&mut self, target: Option<usize>, rescan: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.view_tab_mut(target.unwrap_or(PREVIEW)) else {
            return;
        };
        // Watchers, filters and mount changes must never initiate authorization.
        if tab.access == admin::Access::Requesting
            || (!rescan && tab.access == admin::Access::Locked)
        {
            return;
        }
        self.load_access(target, rescan, false, None, cx)
    }
    fn request_access(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.view_tab_mut(i) else {
            return;
        };
        if !matches!(tab.access, admin::Access::Locked | admin::Access::Listing) {
            return;
        }
        let path = tab.path.clone();
        if !admin::local(&path, &self.mounts) {
            return;
        }
        self.load_access((i != PREVIEW).then_some(i), true, true, None, cx);
    }
    fn load_access(
        &mut self,
        target: Option<usize>,
        rescan: bool,
        authorize: bool,
        initial: Option<startup::Scan>,
        cx: &mut Context<Self>,
    ) {
        if rescan {
            self.trim_archives(cx);
        }
        // A new filter or sort must not make the first 256 entries a complete snapshot.
        let rescan = rescan || self.view_tab(target.unwrap_or(PREVIEW)).scanning;
        self.watch_visible();
        if rescan {
            let i = target.unwrap_or(PREVIEW);
            self.refresh_git(i, self.dialog == Some(Cmd::Git) && i == self.active, cx)
        }
        self.serial += 1;
        let req = self.serial;
        let t = match target {
            Some(i) => self.panes[i].tab_mut(),
            None => match self.folder_preview.as_mut() {
                Some(t) => t,
                None => return,
            },
        };
        t.request = req;
        t.loading = true;
        t.scanning = rescan;
        let private = authorize || (!rescan && t.access == admin::Access::Listing);
        if authorize {
            t.access = admin::Access::Requesting;
            t.error = None;
        } else if rescan {
            if t.access == admin::Access::Listing {
                // A filter change during relock must never cache the previous listing.
                t.data = Arc::default();
                t.ids = Arc::default();
                t.selection.clear();
                t.cursor = None;
            }
            t.access = admin::Access::Normal;
        }
        let path = t.path.clone();
        let archive = self.archives.find(&path).and_then(|a| a.list(&path));
        let filter = t.filter.clone();
        let s = &self.settings;
        let (hidden, sort, reverse) = (s.hidden, s.sort, s.reverse);
        let pins = Arc::new(DirectoryPins::for_view(&path, &filter, s, &self.mounts));
        let options = (hidden, sort, reverse, filter.clone(), pins.clone());
        t.pins = pins.clone();
        if rescan
            && !private
            && t.data.is_empty()
            && let Some(cached) = self
                .cache
                .iter()
                .chain(&self.warm.folders)
                .find(|c| c.path == path && c.options == options)
        {
            t.data = cached.data.clone();
            t.ids = cached.ids.clone();
        }
        t.token = initial
            .as_ref()
            .map(|job| job.token.clone())
            .unwrap_or_default();
        let token = Arc::downgrade(&t.token);
        let current = t.data.clone();
        let fresh = current.is_empty() && rescan;
        let options_filter = filter.clone();
        let index = (fresh
            && !private
            && archive.is_none()
            && initial.is_none()
            && path != recycle::place())
        .then(|| self.tools.browse_index())
        .flatten();
        let (first, rx) = async_channel::bounded(1);
        let finish = move |s: &mut Browser,
                           result: anyhow::Result<(Snapshot, Arc<Vec<usize>>)>,
                           cx: &mut Context<Browser>| {
            let Some(t) = s
                .panes
                .iter_mut()
                .flat_map(|p| p.tabs.iter_mut())
                .chain(s.folder_preview.iter_mut())
                .find(|t| t.request == req)
            else {
                return;
            };
            t.loading = false;
            t.scanning = false;
            if t.refreshing.take().is_some_and(|path| path == t.path) && result.is_ok() {
                t.refreshed = Some(Instant::now());
            }
            t.error = None;
            match result {
                Ok((data, ids)) => {
                    t.access = if private {
                        admin::Access::Listing
                    } else {
                        admin::Access::Normal
                    };
                    if !t.selection.is_empty() {
                        let selected: HashSet<_> = ids
                            .iter()
                            .filter_map(|&idx| {
                                let p = &data[idx].path;
                                t.selection.contains(p).then(|| p.clone())
                            })
                            .collect();
                        t.selection = selected;
                    }
                    let cursor = t
                        .cursor
                        .filter(|&j| j < t.ids.len())
                        .map(|j| t.entry(j).path.clone());
                    t.cursor = cursor.and_then(|p| ids.iter().position(|&idx| data[idx].path == p));
                    t.anchor = t.cursor.unwrap_or(0);
                    t.data = data.clone();
                    t.ids = ids;
                    if let Some(position) = t.resuming.take() {
                        position.apply(t);
                    }
                    t.select_on_entry();
                    if !t.filter.is_empty() && t.cursor.is_none() && !t.ids.is_empty() {
                        t.pick(0, false, false)
                    }
                    s.warm.folders.retain(|c| c.path != t.path);
                    s.cache.retain(|c| c.path != t.path);
                    if !private && data.len() <= 150000 {
                        s.cache.push_front(CachedDirectory {
                            path: t.path.clone(),
                            data,
                            ids: t.ids.clone(),
                            options,
                        });
                    }
                    while s.cache.len() > 24
                        || s.cache.iter().map(|c| c.data.len()).sum::<usize>() > 200000
                    {
                        s.cache.pop_back();
                    }
                }
                Err(e) => {
                    if authorize || admin::denied(&e) {
                        t.access = admin::Access::Locked;
                        s.cache.retain(|c| c.path != t.path);
                        s.warm.folders.retain(|c| c.path != t.path);
                        t.error = Some(if authorize {
                            format!("{e:#}")
                        } else if admin::local(&t.path, &s.mounts) {
                            "This folder requires administrator access.".into()
                        } else {
                            "Access denied. Check the mount or account permissions.".into()
                        });
                    } else {
                        t.error = Some(format!("{e:#}"));
                    }
                    t.data = Arc::default();
                    t.ids = Arc::default();
                    t.selection.clear();
                    t.cursor = None;
                }
            }
            if authorize && t.access == admin::Access::Listing && t.filter != options_filter {
                if let Some(i) = s.panes.iter().position(|p| p.tab().request == req) {
                    s.load(i, false, cx);
                }
            }
            if rescan && s.tab().request == req {
                s.index_names(cx);
                if s.creation.is_some() {
                    let path = s.tab().path.clone();
                    s.refresh_creation(&path, cx);
                }
            }
            cx.notify()
        };
        // The validated archive already owns this folder. Avoid a frame of
        // loading UI and a task dispatch for the common small-directory case.
        if let Some(data) = archive.as_ref().filter(|v| v.len() <= 2048) {
            let mut ids = project_view(pins.archives, data, hidden, &filter, sort, reverse);
            pins.arrange(data, &mut ids);
            finish(self, Ok((data.clone(), Arc::new(ids))), cx);
            return;
        }
        if let Some(job) = &initial
            && let Ok(result) = job.result.try_recv()
        {
            let result = result.map(|(data, mut ids)| {
                if !filter.is_empty() {
                    ids = project_view(pins.archives, &data, hidden, &filter, sort, reverse);
                }
                pins.arrange(&data, &mut ids);
                (data, Arc::new(ids))
            });
            finish(self, result, cx);
            return;
        }
        let task = cx.background_executor().spawn(async move {
            let project_visible = |entries: &[Entry]| {
                let mut ids = project_view(pins.archives, entries, hidden, &filter, sort, reverse);
                pins.arrange(entries, &mut ids);
                Arc::new(ids)
            };
            if let Some(job) = initial {
                drop(job.token);
                // A small folder can finish while constructing the window. Never
                // show the arbitrary first 256 rows if we already have the sort.
                if let Ok(entries) = job.preview.recv().await
                    && job.result.is_empty()
                {
                    let _ = first.try_send((entries.clone(), project_visible(&entries), false));
                }
                let (data, mut ids) = job.result.recv().await??;
                if !filter.is_empty() {
                    ids = project_view(pins.archives, &data, hidden, &filter, sort, reverse);
                }
                pins.arrange(&data, &mut ids);
                return Ok((data, Arc::new(ids)));
            }
            let data = if let Some(entries) = archive {
                entries
            } else if authorize {
                admin::scan(&path, || token.strong_count() > 0)?
            } else if rescan {
                if let Some(index) = index
                    && let Some(entries) =
                        index.entries(&path, 150_000, || token.strong_count() > 0)
                {
                    // A sorted, complete first frame, never an arbitrary prefix.
                    // File writes needn't change the directory timestamp. Recheck
                    // current metadata before this becomes a navigation cache hit.
                    let data = Arc::new(entries);
                    let ids = project_visible(&data);
                    let _ = first.try_send((data.clone(), ids.clone(), true));
                    if index.validate_listing(&path, &data, || token.strong_count() > 0) {
                        return Ok((data, ids));
                    }
                }
                scan(
                    &path,
                    || token.strong_count() > 0,
                    |entries| {
                        if fresh {
                            let _ = first.try_send((
                                Arc::new(entries.to_vec()),
                                project_visible(entries),
                                false,
                            ));
                        }
                    },
                )?
            } else {
                current
            };
            anyhow::ensure!(token.strong_count() > 0, "Scan superseded");
            let ids = project_visible(&data);
            Ok::<_, anyhow::Error>((data, ids))
        });
        // Race the preview against completion, without holding back the final sort.
        cx.spawn(async move |this, cx| {
            if let Ok((data, ids, indexed)) = rx.recv().await {
                if !indexed {
                    cx.background_executor()
                        .timer(Duration::from_millis(75))
                        .await;
                }
                let _ = this.update(cx, |s, cx| {
                    if let Some(t) = s
                        .panes
                        .iter_mut()
                        .map(Pane::tab_mut)
                        .chain(s.folder_preview.iter_mut())
                        .find(|t| t.request == req && t.scanning && t.data.is_empty())
                    {
                        t.data = data;
                        t.ids = ids;
                        cx.notify()
                    }
                });
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| finish(s, result, cx));
        })
        .detach();
        cx.notify()
    }
    fn go(&mut self, path: PathBuf, history: bool, cx: &mut Context<Self>) {
        self.motion.stop();
        self.scrub.clear(cx);
        let grid = self.settings.grid_for(&path);
        let t = self.tab_mut();
        if history && path != t.path {
            t.back.push(t.visit());
            t.forward.clear()
        }
        let mut next = Tab::new(path, grid);
        next.id = t.id;
        next.zoom = t.zoom;
        next.folder_share = t.folder_share;
        next.folder_height = t.folder_height;
        std::mem::swap(&mut next.back, &mut t.back);
        std::mem::swap(&mut next.forward, &mut t.forward);
        *t = next;
        self.message.clear();
        if self.tab().path.ends_with("steamapps/common") {
            self.refresh_steam(cx)
        }
        self.load(self.active, true, cx)
    }
    fn open(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tab().ids.len() {
            return;
        }
        let e = self.tab().entry(i).clone();
        self.open_entry(e, w, cx)
    }
    fn open_entry(&mut self, e: Entry, w: &mut Window, cx: &mut Context<Self>) {
        let p = e.path.clone();
        if e.dir {
            self.go(p, true, cx)
        } else if self.settings.archives_as_folders && archives::folder_format(&e) {
            self.archive_start(Cmd::Open, vec![p], w, cx)
        } else if let Some(index) = self.archives.member(&p).cloned() {
            self.archive_open_member(index, p, cx)
        } else if runner::windows(&e) {
            self.launch_windows(p, w, cx)
        } else if e.mode & 0o111 != 0 && (e.regular || e.link) {
            self.launch_file(p, self.program_mode(w), cx)
        } else {
            self.animate_open(&p, cx);
            self.external("xdg-open", p, cx)
        }
    }
    fn animate_open(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if !cx.reduce_motion() {
            self.tab_mut().opening = Some((path.to_owned(), Instant::now()));
            cx.notify();
        }
    }
    fn host_environment(cmd: &mut Command) {
        if let Some(path) = std::env::var_os("NEWFM_HOST_PATH") {
            cmd.env("PATH", path).env_remove("FONTCONFIG_FILE");
            cmd.env_remove("NEWFM_HOST_PATH")
                .env_remove("NEWFM_HOST_FONTS");
            if let Some(fonts) = std::env::var_os("NEWFM_HOST_FONTS") {
                cmd.env("FONTCONFIG_FILE", fonts);
            }
        }
    }
    fn external(&mut self, bin: &'static str, path: PathBuf, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let mut cmd = Command::new(bin);
            if bin == "xdg-open" && std::env::var_os("NEWFM_HOST_PATH").is_some() {
                cmd = Command::new(std::env::current_exe()?.with_file_name(bin));
            }
            Self::host_environment(&mut cmd);
            if bin == "xdg-open" {
                cmd.arg(path);
            } else {
                cmd.current_dir(path);
            }
            cmd.status()
        });
        cx.spawn(async move |this, cx| {
            if !task.await.is_ok_and(|s| s.success()) {
                let _ = this.update(cx, |s, cx| {
                    s.message = format!("Could not launch {bin}");
                    cx.notify()
                });
            }
        })
        .detach()
    }
    fn execute(&mut self, op: Operation, cx: &mut Context<Self>) {
        self.execute_access(op, false, cx)
    }
    fn execute_access(&mut self, op: Operation, authorize: bool, cx: &mut Context<Self>) {
        if self.busy {
            self.message = "Wait for the current operation to finish".into();
            return;
        }
        self.busy = true;
        self.message = "Working…".into();
        self.storage_note.clear();
        let moved = match &op {
            Operation::Paste(paths, _, true) => Some(paths.clone()),
            _ => None,
        };
        let mounts = self.mounts.clone();
        let copy = self.begin_transfer(&op, cx);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let result = if authorize {
                admin::run(&op, copy.as_deref()).map(|_| {
                    copy.as_ref()
                        .filter(|_| !matches!(op, Operation::Paste(_, _, true)))
                        .map_or_else(|| "Done".to_owned(), |p| p.message())
                })
            } else if let (Some(progress), Operation::Paste(paths, dir, cut)) = (&copy, &op) {
                if *cut {
                    progress.relocate(paths, dir)
                } else {
                    progress.run(paths, dir).map(|_| progress.message())
                }
            } else {
                op.run().map(|_| "Done".to_string())
            };
            let review = if !authorize && result.as_ref().is_err_and(admin::denied) {
                admin::review(&op, &mounts)
            } else {
                None
            };
            let loaders = if result.is_ok() {
                let mut items = copy
                    .as_deref()
                    .map(transfer::Progress::loaders)
                    .unwrap_or_default();
                runner::overrides::destinations(&op, &mut items);
                items
            } else {
                vec![]
            };
            (result, copy.is_some(), op, review, loaders)
        });
        cx.spawn(async move |this, cx| {
            let (result, copy, op, review, loaders) = task.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                if let Some(review) = review {
                    if copy {
                        s.transfer = None;
                    }
                    s.pending = Some(safety::Pending {
                        review,
                        operation: op,
                        authorize: true,
                    });
                    s.message.clear();
                    cx.notify();
                    return;
                }
                let ok = result.is_ok();
                s.mod_candidates(loaders, cx);
                if ok
                    && let Some(paths) = moved
                    && s.clipboard
                        .as_ref()
                        .is_some_and(|(items, cut)| *cut && *items == paths)
                {
                    s.clipboard = None;
                }
                s.message = match result {
                    Ok(msg) => msg,
                    Err(e) => format!("{e:#}"),
                };
                s.storage_note.clear();
                if copy {
                    let _ = s.storage_refresh.send(storage::Request::Refresh);
                    if let Some(t) = &mut s.transfer {
                        t.sample();
                        if ok {
                            s.transfer = None
                        } else {
                            t.outcome = Some((s.message.clone(), false))
                        }
                    }
                }
                cx.notify();
                if ok
                    && let Operation::Create(dst, _, base) = &op
                    && s.tab().path == *base
                    && let Some(parent) = dst.parent()
                {
                    if parent != base || !s.tab().filter.is_empty() {
                        s.go(parent.to_owned(), true, cx);
                    }
                    s.tab_mut().created = Some(dst.clone());
                }
                // Do not discard an authorized listing for changes in other panes.
                let refresh = |tab: &Tab| {
                    tab.access == admin::Access::Normal || (ok && admin::affects(&op, &tab.path))
                };
                if s.folder_preview.as_ref().is_some_and(refresh) {
                    s.load_target(None, true, cx)
                }
                for i in 0..s.panes.len() {
                    if refresh(s.panes[i].tab()) {
                        s.load(i, true, cx)
                    }
                }
            });
        })
        .detach()
    }
}
fn mono(w: &Window) -> &'static str {
    static FAMILY: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FAMILY.get_or_init(|| {
        let names = w.text_system().all_font_names();
        [
            "Adwaita Mono",
            "JetBrains Mono",
            "Source Code Pro",
            "Noto Sans Mono",
            "DejaVu Sans Mono",
            "Liberation Mono",
            "Fira Code",
        ]
        .into_iter()
        .find(|name| names.iter().any(|n| n == name))
        .unwrap_or("monospace")
    })
}
fn close_browser() {
    update::automatic::closed();
    standby::prepare();
}

fn main() {
    // The AppImage path can be replaced while a window is open. Remember the
    // original file before handing control to the UI. Native builds can rely
    // on /proc/self/exe instead and do no extra disk I/O during startup.
    if std::env::var_os("APPIMAGE").is_some() {
        update::target();
    }
    if let Some(mode) = std::env::args_os().nth(1) {
        if mode == "--version" || mode == "-V" {
            println!("NewFM {} {}", env!("CARGO_PKG_VERSION"), update::REVISION);
            return;
        }
        if mode == update::automatic::ARG {
            let id = std::env::args().nth(2).unwrap_or_default();
            if let Err(e) = update::automatic::worker(&id) {
                eprintln!("NewFM automatic update: {e:#}");
                std::process::exit(1);
            }
            return;
        }
        if mode == "--install" || mode == "--newfm-install-worker" {
            let result = if mode == "--install" {
                update::handoff::run(&update::Action::Install, None, &[], &[])
            } else {
                update::handoff::worker()
            };
            if let Err(e) = result {
                eprintln!("NewFM: {e:#}");
                std::process::exit(1);
            }
            return;
        }
        if mode == "--install-only" {
            match update::install_only() {
                Ok(path) => println!("Installed NewFM at {}", path.display()),
                Err(e) => {
                    eprintln!("NewFM: {e:#}");
                    std::process::exit(1);
                }
            }
            return;
        }
        if mode == "--check-for-updates" {
            match update::check(update::Format::current()) {
                Ok(Some(item)) => println!(
                    "NewFM {} {} ({})",
                    item.short(),
                    item.format.name(),
                    files::bytes(item.download_size())
                ),
                Ok(None) => println!("NewFM is up to date"),
                Err(e) => {
                    eprintln!("NewFM: {e:#}");
                    std::process::exit(1)
                }
            }
            return;
        }
        if mode == "--newfm-component" {
            println!("NewFM application v1 {}", update::REVISION);
            return;
        }
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == meter_reader::ARG)
    {
        std::process::exit(if meter_reader::run().is_ok() { 0 } else { 1 });
    }
    if let Some(mode) = std::env::args_os().nth(1)
        && (mode == "--newfm-transfer" || mode == "--newfm-download")
    {
        let Some(id) = std::env::args_os()
            .nth(2)
            .and_then(|s| s.into_string().ok())
        else {
            std::process::exit(2)
        };
        std::process::exit(transfers::supervise(&id, mode == "--newfm-download").unwrap_or(1));
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--newfm-index-volume")
    {
        let key = std::env::args_os().nth(2).unwrap_or_default();
        if let Err(e) = catalog::manual::worker(&key.to_string_lossy()) {
            eprintln!("NewFM volume index: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(mode) = std::env::args_os().nth(1)
        && matches!(
            mode.to_str(),
            Some("--newfm-pdf" | "--newfm-pdf-poppler" | "--newfm-package")
        )
    {
        #[cfg(feature = "live-update")]
        if helper::protect_preview().is_err() {
            std::process::exit(1)
        }
        let ok = std::env::args_os().nth(2).and_then(|path| {
            let path = std::path::Path::new(&path);
            match mode.to_str()? {
                "--newfm-pdf" => media::pdf::native(path),
                "--newfm-package" => packages::worker(path),
                _ => media::pdf::worker(path),
            }
        });
        std::process::exit(if ok.is_some() { 0 } else { 1 });
    }
    #[cfg(feature = "live-update")]
    runtime::share_pages();
    if let Some(arg) = std::env::args_os().nth(1)
        && let Some(result) = service::dispatch(&arg)
    {
        if let Err(error) = result {
            eprintln!("NewFM prewarm: {error:#}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--newfm-apply")
    {
        std::process::exit(if code_io::apply_copy().is_ok() { 0 } else { 1 });
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--newfm-mesh")
    {
        let ok = std::env::args_os()
            .nth(2)
            .and_then(|path| model::geometry::export(std::path::Path::new(&path)));
        std::process::exit(if ok.is_some() { 0 } else { 1 });
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--syntax-licenses")
    {
        use std::io::Write;
        let _ =
            std::io::stdout().write_all(two_face::acknowledgement::listing().to_md().as_bytes());
        return;
    }
    let start = Instant::now();
    let mut resume = if update::handoff::restoring() {
        match update::handoff::Resume::receive() {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!("NewFM restart: {e:#}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let session = if let Some(saved) = resume.as_mut().filter(|r| !r.data.is_empty()) {
        match ui::updates::Session::decode(&saved.data, std::mem::take(&mut saved.handles)) {
            Ok(s) => Some(s),
            Err(e) => {
                saved.incompatible();
                eprintln!("NewFM workspace: {e:#}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let request = if resume.is_some() {
        activation::Request {
            mode: activation::Mode::New,
            tool: None,
            paths: session
                .as_ref()
                .map(|s| s.paths())
                .unwrap_or_else(|| vec![files::home()]),
        }
    } else {
        activation::Request::current()
    };
    let standby = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--prewarm" || arg == "--standby" || arg == "--managed-standby");
    if !standby::available() && standby {
        return;
    }
    if !standby
        && resume.is_none()
        && activation::activate(std::path::Path::new("/proc/self/exe"), &request)
    {
        return;
    }
    #[cfg(feature = "live-update")]
    runtime::warm_image();
    let launch = (!standby).then(|| startup::Launch::start(request, false));
    gpui::application()
        .with_assets(icons::Icons)
        .run(move |cx| {
            if std::env::var_os("NEWFM_TIMING").is_some() {
                eprintln!("Platform: {:?}", start.elapsed());
            }
            let text = cx.text_system().clone();
            cx.background_executor()
                .spawn(async move {
                    text.prewarm_fonts(&[
                        font("Inter"),
                        font("Inter").bold(),
                        font(".SystemUIFont"),
                    ]);
                })
                .detach();
            gpui::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(1220.), px(790.)), cx);
            let options = WindowOptions {
                show: !standby && resume.is_none(),
                window_background: launch
                    .as_ref()
                    .map(|l| l.settings.effects.window())
                    .unwrap_or_default(),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("newfm".into()),
                window_bounds: Some(
                    session
                        .as_ref()
                        .map(|s| s.bounds())
                        .unwrap_or(WindowBounds::Windowed(bounds)),
                ),
                window_min_size: Some(size(px(520.), px(380.))),
                ..Default::default()
            };
            let on_open = |w: &mut Window, cx: &mut App| {
                if std::env::var_os("NEWFM_TIMING").is_some() {
                    eprintln!("GPU: {:?}", w.gpu_specs().map(|s| s.device_name));
                }
                let main = w.window_handle().window_id();
                cx.on_window_closed(move |cx, id| {
                    if id == main {
                        #[cfg(feature = "live-update")]
                        newfm_display::close();
                        #[cfg(not(feature = "live-update"))]
                        close_browser();
                        cx.quit()
                    }
                })
                .detach();
                w.set_window_title("NewFM");
            };
            let Some(launch) = launch else {
                gpui::open_window(options, cx, move |w, cx| {
                    on_open(w, cx);
                    standby::park(w, cx)
                })
                .detach_and_log_err(cx);
                return;
            };
            gpui::open_window(options, cx, move |w, cx| {
                if std::env::var_os("NEWFM_TIMING").is_some() {
                    eprintln!("Window: {:?}", start.elapsed());
                }
                on_open(w, cx);
                standby::rearm(launch.settings.fast_reopen);
                let browser = cx.new(|cx| Browser::new(launch, session, w, cx));
                if let Some(resume) = resume {
                    ui::updates::reveal(resume, &browser, w);
                }
                let view = browser.downgrade();
                w.on_window_should_close(cx, move |_, cx| {
                    view.update(cx, |s, cx| s.can_close(cx)).unwrap_or(true)
                });
                if std::env::var_os("NEWFM_TIMING").is_some() {
                    let view = browser.downgrade();
                    w.on_next_frame(move |_, cx| {
                        if let Some(view) = view.upgrade() {
                            let b = view.read(cx);
                            let ready = b.panes.iter().all(|p| !p.tab().loading);
                            let rows: usize = b.panes.iter().map(|p| p.tab().ids.len()).sum();
                            eprintln!(
                                "NewFM first frame callback: {:?} ready={ready} rows={rows}",
                                start.elapsed()
                            );
                        }
                    });
                }
                browser
            })
            .detach_and_log_err(cx);
        })
}
