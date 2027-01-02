use super::*;
mod menu;
use crate::layout::{Item, Side};
pub use menu::ContextChoice;
use nucleo_matcher::{
    Config, Matcher,
    pattern::{CaseMatching, Normalization, Pattern},
};
macro_rules! commands{
 ($($a:ident,$name:literal,$icon:literal,$key:literal;)*)=>{
 #[derive(Clone,Copy,PartialEq,Eq,Debug)]
 pub enum Cmd{$($a,)*}
 pub const ALL:&[Cmd]=&[$(Cmd::$a,)*];
 impl Cmd{
 pub fn name(self)->&'static str{match self{$(Self::$a=>$name,)*}}
 pub fn icon(self)->&'static str{match self{$(Self::$a=>$icon,)*}}
 pub fn key(self)->&'static str{match self{$(Self::$a=>$key,)*}}
 }
 }}
commands! {
 Open,"Open","folder-open","enter";
 OpenArchive,"Open as archive","archive","";
 ExtractFolderHere,"Extract folder here","folder-plus","";
 ExtractHere,"Extract here","archive","";
 ExtractFolderTo,"Extract folder to…","folder-open","";
 ExtractTo,"Extract to…","arrow-up","";
 Compress,"Create archive…","archive","";
 WithTerminal,"Open with terminal","terminal","";
 WithoutTerminal,"Open without terminal","play-circle","";
 File,"New file","file-plus","ctrl-n";
 Rename,"Rename","pencil","f2";
 Properties,"Properties","file-cog","alt-enter";
 Trash,"Move to trash","trash-2","delete";
 DeleteNow,"Delete immediately","trash-2","shift-delete";
 ClearTrash,"Clear Trash","trash-2","";
 RestoreTrash,"Restore","arrow-up","";
 ShowTrash,"Open Trash","trash-2","";
 Info,"Toggle inspector","panel-right","space";
 PinPreview,"Pin preview","pin","shift-space";

 Copy,"Copy","copy","ctrl-c";
 Cut,"Cut","scissors","ctrl-x";
 Paste,"Paste here","clipboard-paste","ctrl-v";
 CopyPath,"Copy path","link","ctrl-shift-c";
 Select,"Select all","check-check","ctrl-a";

 Filter,"Search this folder","search","ctrl-f";
 Location,"Go to path","corner-down-right","ctrl-l";
 Folder,"New folder","folder-plus","ctrl-shift-n";
 Other,"Open folder in other pane","columns-2","ctrl-enter";
 Refresh,"Refresh","refresh-cw","f5";
 Up,"Parent folder","arrow-up","alt-up";

 Back,"Back","arrow-left","alt-left";
 Forward,"Forward","arrow-right","alt-right";

 Home,"Home folder","house","alt-home";
 Pin,"Toggle bookmark","bookmark","ctrl-d";
 Downloads,"Downloads & activity","download","";
 PackageManager,"Packages","layers","";
 InstallLocal,"Install package…","layers","";
 TaskManager,"Task manager","pulse","ctrl-shift-escape";
 FileUsers,"What’s using this?","pulse","";
 PackageOwner,"What installed this?","layers","";
 ServiceManager,"Service manager","server","";
 ConvertFiles,"Convert files…","arrow-left-right","";
 WindowsApps,"Proton & Wine","application","";
 WindowsOptions,"Windows launch options…","application","";
 DllOptions,"Wine DLL override…","application","";
 SystemSearch,"System search","search","ctrl-shift-f";
 DiskUsage,"Disk usage","hard-drive","";
 Storage,"Storage","hard-drive","ctrl-shift-d";
 AddStore,"Add storage…","folder-network","";
 EditStore,"Edit connection…","pencil","";
 ConnectStore,"Connect","link","";
 RemoteTasks,"Remote task manager","pulse","";
 RemoteServices,"Remote services","server","";
 RemotePackages,"Remote packages","layers","";
 BootMedia,"Write disk image…","usb-flash-drive","";
 MountVolume,"Mount","plus","";
 UnmountVolume,"Unmount","eject","";
 IndexVolume,"One-time index","search","";
 CopyDevicePath,"Copy device path","copy","";

 OpenTab,"Open in new tab","plus","";
 NewTab,"New tab","plus","ctrl-t";
 Next,"Next tab","chevron-right","ctrl-tab";
 Close,"Close tab","x","ctrl-w";

 OpenPane,"Open in new pane","columns-2","";
 OpenWindow,"Open in new window","window-restore","";
 Split,"Toggle split view","columns-2","f3";
 Switch,"Focus other pane","arrow-left-right","tab";
 PanelLayout,"Panel layout","layers","ctrl-shift-l";
 ResetLayout,"Reset panel layout","panels-top-left","";
 Sidebar,"Toggle sidebar","panel-left","ctrl-b";

 SortBy,"Sort by","arrow-down","ctrl-shift-o";
 Grid,"Thumbnail grid","grid-2x2","ctrl-2";
 List,"Details view","list","ctrl-1";
 Hidden,"Toggle hidden files","eye","ctrl-h";

 ShellHere,"Open terminal here","terminal","";
 Dock,"Toggle terminal","terminal","ctrl-`";
 Terminal,"Open external terminal","terminal","ctrl-shift-t";

 Settings,"Settings","settings","ctrl-,";
 Materials,"Transparency and blur","layers","";
 Doctor,"Doctor","pulse","";
 Git,"Git changes and history","source-branch","ctrl-g";
 GitHistory,"Git file history","history","ctrl-shift-g";
 EditFile,"Edit file","pencil","ctrl-e";
 Palette,"Command palette","command","ctrl-p";

 InterfaceFont,"Interface font","format-text","";
 MonoFont,"Monospace font","code-json","";
 SyntaxTheme,"Syntax theme","code-json","";
}
use Cmd::*;

pub struct PickerPage {
    command: Cmd,
    query: String,
    highlight: usize,
    menu: UniformListScrollHandle,
    settings: ScrollHandle,
    gallery: bool,
}

struct VolumeActions {
    volume: storage::Volume,
    index_pending: bool,
    index_error: String,
    device: Option<flash::Device>,
    ticket: Arc<()>,
}
struct Formats {
    family: convert::Source,
    previous: (String, usize, UniformListScrollHandle),
    paths: Vec<PathBuf>,
}
struct MediaProbe {
    warning: Option<&'static str>,
    _watch: Task<()>,
}
pub struct ActionMenu {
    tool: Option<menu::ToolMenu>,
    media: Option<MediaProbe>,
    formats: Option<Formats>,
    batch: Option<ui::tools::Batch>,
    result: Option<(ui::tools::Kind, Box<Entry>)>,
    volume: Option<Box<VolumeActions>>,
    pub position: Point<Pixels>,
    // None uses the current list selection, including multi-selection.
    folder: Option<PathBuf>,
    terminal: terminal::ProgramTerminal,
}

// What people call a command when it isn't what the label says.
fn also_known_as(a: Cmd) -> &'static str {
    match a {
        PackageManager => "package manager software apps install update",
        TaskManager => "process system monitor",
        ServiceManager => "systemd daemons",
        WindowsApps => "steam games exe",
        SystemSearch => "find files index",
        DiskUsage => "space duplicates largest",
        Doctor => "dependencies health check",
        AddStore => "network share ssh smb sftp server",
        BootMedia => "bootable usb iso flash",
        Downloads => "transfers progress jobs",
        _ => "",
    }
}

impl Browser {
    pub fn new_tab(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let old = self.tab().id;
        if self.workspace.custom() {
            self.layout_file(Item::Files(self.active), path, Side::Tab, cx);
            self.remember_file_tab(old, true);
            return;
        }
        let grid = self.settings.grid_for(&path);
        let pane = &mut self.panes[self.active];
        pane.tabs.push(Tab::new(path, grid));
        pane.current = pane.tabs.len() - 1;
        self.remember_file_tab(old, true);
        self.load(self.active, true, cx)
    }
    // Explicit folder targets (places, crumbs, mounts…) never inherit file
    // actions from an unrelated selection in the active pane.
    fn action_folder(&self) -> Option<&PathBuf> {
        if let Some(path) = self.context_menu.as_ref().and_then(|m| m.folder.as_ref()) {
            return Some(path);
        }
        let tab = self.tab();
        match tab.selection.len() {
            0 => Some(&tab.path),
            1 => tab.inspected().filter(|e| e.dir).map(|e| &e.path),
            _ => None,
        }
    }
    pub fn menu_index(
        &self,
    ) -> Option<(
        &catalog::manual::Target,
        Option<&catalog::manual::Job>,
        bool,
        &str,
    )> {
        let v = self.context_menu.as_ref()?.volume.as_ref()?;
        let target = v.volume.index_target.as_deref()?;
        let job = self.mount_jobs.iter().find(|j| j.target.key == target.key);
        Some((target, job, v.index_pending, &v.index_error))
    }
    pub fn index_control(&mut self, cmd: catalog::manual::Control, cx: &mut Context<Self>) {
        let Some(v) = self.context_menu.as_mut().and_then(|m| m.volume.as_mut()) else {
            return;
        };
        let Some(target) = v.volume.index_target.as_deref().cloned() else {
            return;
        };
        if v.index_pending {
            return;
        }
        v.index_pending = true;
        v.index_error.clear();
        let ticket = Arc::downgrade(&v.ticket);
        let refresh = self.storage_refresh.clone();
        let key = target.key.clone();
        let task = cx.background_executor().spawn(async move {
            let result = catalog::manual::control(target, cmd);
            let _ = refresh.send(storage::Request::Indexes);
            result
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                if let Some(v) = s.context_menu.as_mut().and_then(|m| m.volume.as_mut())
                    && ticket.ptr_eq(&Arc::downgrade(&v.ticket))
                {
                    v.index_pending = false;
                    if let Err(e) = &result {
                        v.index_error = format!("{e:#}");
                    }
                }
                if let Ok(job) = result {
                    let old = s.mount_jobs.clone();
                    let jobs = Arc::make_mut(&mut s.mount_jobs);
                    jobs.retain(|j| j.target.key != key);
                    if let Some(job) = job {
                        jobs.push(job);
                    }
                    jobs.sort_by(|a, b| {
                        a.target
                            .root
                            .cmp(&b.target.root)
                            .then_with(|| a.target.key.cmp(&b.target.key))
                    });
                    if !catalog::manual::publications(&old).eq(catalog::manual::publications(jobs))
                    {
                        s.refresh_mount_indexes(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub fn action_name(&self, cmd: Cmd) -> &'static str {
        if cmd == UnmountVolume
            && self
                .menu_index()
                .is_some_and(|(_, j, _, _)| j.is_some_and(|j| j.phase.running()))
        {
            return "Pause index and unmount";
        }
        if cmd == IndexVolume
            && let Some((_, Some(j), _, _)) = self.menu_index()
        {
            use catalog::manual::Phase::*;
            return match j.phase {
                Paused | Failed => "Resume indexing",
                Stopping => "Stopping…",
                Ready => "Refresh one-time index",
                Stopped => cmd.name(),
                _ => "Pause indexing",
            };
        }
        if cmd == ConvertFiles && self.context_menu.is_some() {
            return "Convert";
        }
        if cmd == CopyPath
            && self
                .context_menu
                .as_ref()
                .is_some_and(|m| m.batch.is_some())
        {
            return "Copy paths";
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.result.is_some())
        {
            match cmd {
                Other => return "Show in folder",
                OpenTab => return "Show in new tab",
                OpenPane => return "Show in new pane",
                OpenWindow => return "Show in new window",
                Info => return "Preview",
                _ => {}
            }
        }
        if cmd == BootMedia && self.context_menu.is_some() {
            if self
                .context_menu
                .as_ref()
                .is_some_and(|m| m.volume.is_some())
            {
                "Write disk image…"
            } else {
                "Create bootable media…"
            }
        } else if cmd == Pin
            && self.context_menu.is_some()
            && let Some(path) = self.action_folder()
        {
            if self.settings.bookmarks.contains(path) {
                "Remove bookmark"
            } else {
                "Add bookmark"
            }
        } else {
            cmd.name()
        }
    }
    pub fn format_source(&self) -> Option<convert::Source> {
        self.context_menu
            .as_ref()?
            .formats
            .as_ref()
            .map(|f| f.family)
    }
    pub fn format_choices(&self) -> Vec<&'static str> {
        let Some(family) = self.format_source() else {
            return vec![];
        };
        family.choices(&self.query)
    }
    fn choose_format(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.as_ref() else {
            return;
        };
        let (family, paths) = if let Some(batch) = &menu.batch {
            (batch.source(), vec![])
        } else if let Some((_, entry)) = &menu.result {
            (convert::source(&entry.ext), vec![])
        } else {
            let paths = self.selected();
            (
                paths
                    .first()
                    .and_then(|p| convert::source(&convert::extension(p))),
                paths,
            )
        };
        let Some(family) = family else {
            return;
        };
        let previous = (self.query.clone(), self.highlight, self.menu_scroll.clone());
        self.context_menu.as_mut().unwrap().formats = Some(Formats {
            family,
            paths,
            previous,
        });
        self.popup(Palette, String::new(), w, cx);
    }
    pub fn formats_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.context_menu.as_mut().and_then(|m| m.formats.take()) else {
            return;
        };
        self.popup(Palette, f.previous.0, w, cx);
        self.highlight = f.previous.1;
        self.menu_scroll = f.previous.2;
    }
    pub fn submit_format(&mut self, ext: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(mut menu) = self.context_menu.take() else {
            return;
        };
        let Some(f) = menu.formats.take() else {
            return;
        };
        self.dismiss(w, cx);
        if !f.family.formats().contains(&ext) {
            return;
        }
        if let Some(mut batch) = menu.batch {
            batch.format = Some(ext);
            self.apply_result_batch(batch, ConvertFiles, w, cx);
        } else if let Some((k, e)) = menu.result {
            self.index_action_format(k, e.path, ConvertFiles, Some(ext), w, cx);
        } else {
            self.convert_to(f.paths, Some(ext), w, cx);
        }
    }
    pub fn matches(&self) -> Vec<Cmd> {
        if self.has_tool_menu() {
            return vec![];
        }
        let mut matcher = Matcher::new(Config::DEFAULT);
        let pat = Pattern::parse(&self.query, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = vec![];
        let candidates: &[Cmd] = match &self.context_menu {
            None => ALL,
            Some(menu) if menu.batch.is_some() => &[Copy, CopyPath, Properties, ConvertFiles],
            Some(menu) if menu.result.is_some() => &[
                Open,
                DiskUsage,
                Info,
                PinPreview,
                Other,
                OpenTab,
                OpenPane,
                OpenWindow,
                Copy,
                CopyPath,
                Properties,
                ConvertFiles,
                WindowsOptions,
                DllOptions,
                OpenArchive,
                ExtractFolderTo,
                InstallLocal,
                BootMedia,
                FileUsers,
                PackageOwner,
            ],
            Some(menu) if menu.volume.is_some() => &[
                Open,
                OpenTab,
                OpenPane,
                OpenWindow,
                Other,
                ConnectStore,
                MountVolume,
                UnmountVolume,
                EditStore,
                RemoteTasks,
                RemoteServices,
                RemotePackages,
                DiskUsage,
                IndexVolume,
                ShellHere,
                Pin,
                CopyPath,
                CopyDevicePath,
                Paste,
                Properties,
                BootMedia,
                FileUsers,
            ],
            Some(menu) if menu.folder.as_deref() == Some(recycle::place()) => {
                &[Open, OpenTab, OpenPane, OpenWindow, ClearTrash]
            }
            Some(menu) if menu.folder.is_some() => &[
                Open, OpenTab, OpenPane, OpenWindow, Other, ShellHere, DiskUsage, Pin, CopyPath,
                Paste, Properties, FileUsers,
            ],
            Some(_) => &[
                Open,
                RestoreTrash,
                InstallLocal,
                BootMedia,
                WindowsOptions,
                DllOptions,
                ConvertFiles,
                OpenArchive,
                OpenTab,
                OpenPane,
                OpenWindow,
                WithTerminal,
                WithoutTerminal,
                Other,
                Info,
                GitHistory,
                ExtractFolderHere,
                ExtractHere,
                ExtractFolderTo,
                ExtractTo,
                Compress,
                Properties,
                ShellHere,
                DiskUsage,
                Terminal,
                Pin,
                Folder,
                File,
                Cut,
                Copy,
                Paste,
                CopyPath,
                Rename,
                Trash,
                DeleteNow,
                ClearTrash,
                Select,
                Hidden,
                Refresh,
                FileUsers,
                PackageOwner,
            ],
        };
        let mut matches: Vec<_> = candidates
            .iter()
            .filter(|&&a| {
                self.context_menu.is_none()
                    || self.available(a)
                        && match a {
                            _ if self
                                .context_menu
                                .as_ref()
                                .is_some_and(|m| m.result.is_some()) =>
                            {
                                true
                            }
                            OpenArchive => {
                                !self.settings.archives_as_folders
                                    || !self.tab().inspected().is_some_and(archives::folder_format)
                            }
                            Other => !self.workspace.custom() && self.panes.len() == 2,
                            Pin => self.action_folder().is_some(),
                            Terminal => self.action_folder().is_none(),
                            _ => true,
                        }
            })
            .filter(|&&a| match a {
                Palette => false,
                RemoteTasks | RemoteServices | RemotePackages | EditStore | ConnectStore
                | MountVolume | UnmountVolume | CopyDevicePath | IndexVolume => {
                    self.context_menu.is_some()
                }
                WithTerminal | WithoutTerminal => {
                    self.available(a)
                        && self.context_menu.as_ref().is_none_or(|menu| {
                            (a == WithTerminal)
                                == (menu.terminal == terminal::ProgramTerminal::Never)
                        })
                }
                _ => true,
            })
            .filter_map(|&a| {
                let text = format!(
                    "{} {} {} {} {}",
                    self.action_name(a),
                    also_known_as(a),
                    a.key(),
                    a.details().0,
                    a.details().1
                );
                pat.score(nucleo_matcher::Utf32Str::new(&text, &mut buf), &mut matcher)
                    .map(|score| (score, a))
            })
            .collect();
        if self.context_menu.is_some() {
            // Stable sorting keeps the declared menu order for equal scores.
            matches.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
        } else {
            matches.sort_by_key(|&(score, a)| (!self.available(a), std::cmp::Reverse(score)));
        }
        matches.into_iter().map(|(_, a)| a).collect()
    }
    pub fn volume_context(
        &mut self,
        position: Point<Pixels>,
        volume: storage::Volume,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if volume.application.is_some() {
            self.context(position, volume.path, w, cx);
            return;
        }
        let node = volume.device.clone();
        let probe = node.starts_with("/dev/") && !volume.network;
        let ticket = Arc::new(());
        let token = Arc::downgrade(&ticket);
        self.context_menu = Some(ActionMenu {
            tool: None,
            media: None,
            formats: None,
            batch: None,
            result: None,
            position,
            folder: volume.path.clone(),
            terminal: self.settings.program_terminal,
            volume: Some(Box::new(VolumeActions {
                volume,
                index_pending: false,
                index_error: String::new(),
                device: None,
                ticket,
            })),
        });
        self.popup(Palette, String::new(), w, cx);
        if probe {
            let job = cx
                .background_executor()
                .spawn(async move { flash::Device::for_node(&node) });
            cx.spawn(async move |view, cx| {
                if let Some(device) = job.await
                    && let Some(ticket) = token.upgrade()
                {
                    let _ = view.update(cx, |s, cx| {
                        if let Some(v) = s.context_menu.as_mut().and_then(|m| m.volume.as_mut())
                            && Arc::ptr_eq(&v.ticket, &ticket)
                        {
                            v.device = Some(device);
                            cx.notify()
                        }
                    });
                }
            })
            .detach();
        }
    }
    pub fn batch_context(
        &mut self,
        batch: ui::tools::Batch,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(ActionMenu {
            tool: None,
            media: None,
            formats: None,
            batch: Some(batch),
            result: None,
            volume: None,
            folder: None,
            position: w.mouse_position(),
            terminal: self.settings.program_terminal,
        });
        self.popup(Palette, String::new(), w, cx)
    }
    // Only an open image menu needs this watcher. Dropping the menu cancels it.
    // Reuse the writer's eligibility check, including system-volume protections.
    fn watch_media_targets(&mut self, cx: &mut Context<Self>) {
        if self
            .context_menu
            .as_ref()
            .is_none_or(|m| m.folder.is_some())
            || !self.available(BootMedia)
        {
            return;
        }
        let watch = cx.spawn(async move |view, cx| {
            loop {
                let warning = cx
                    .background_executor()
                    .spawn(async {
                        match flash::Device::list() {
                            Ok(devices) if devices.is_empty() => Some("No removable drives"),
                            Ok(_) => None,
                            Err(_) => Some("Couldn’t check removable drives"),
                        }
                    })
                    .await;
                if view
                    .update(cx, |s, cx| {
                        if let Some(probe) = s.context_menu.as_mut().and_then(|m| m.media.as_mut())
                            && probe.warning != warning
                        {
                            probe.warning = warning;
                            cx.notify()
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        });
        self.context_menu.as_mut().unwrap().media = Some(MediaProbe {
            warning: Some("Checking removable drives…"),
            _watch: watch,
        });
    }
    pub fn context_warning(&self, a: Cmd) -> Option<&'static str> {
        if a != BootMedia {
            return None;
        }
        self.context_menu.as_ref()?.media.as_ref()?.warning
    }
    pub fn result_context(
        &mut self,
        position: Point<Pixels>,
        k: ui::tools::Kind,
        entry: Entry,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.dir {
            self.context(position, Some(entry.path), w, cx);
            return;
        }
        self.context_menu = Some(ActionMenu {
            tool: None,
            media: None,
            formats: None,
            position,
            batch: None,
            result: Some((k, Box::new(entry))),
            folder: None,
            volume: None,
            terminal: self.settings.program_terminal,
        });
        self.watch_media_targets(cx);
        self.popup(Palette, String::new(), w, cx);
    }
    pub fn context(
        &mut self,
        position: Point<Pixels>,
        folder: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = folder.as_ref().or_else(|| {
            (self.tab().selection.len() == 1)
                .then(|| self.tab().inspected())
                .flatten()
                .filter(|e| e.dir)
                .map(|e| &e.path)
        }) && let Some(v) = self
            .mounts
            .get(path)
            .filter(|v| v.application.is_none() && v.index_target.is_some())
        {
            self.volume_context(position, v.clone(), w, cx);
            return;
        }
        let executable = (folder.is_none() && self.available(WithTerminal))
            .then(|| self.tab().inspected().unwrap().path.clone());
        self.context_menu = Some(ActionMenu {
            tool: None,
            media: None,
            formats: None,
            batch: None,
            result: None,
            position,
            volume: None,
            folder,
            terminal: self.settings.program_terminal,
        });
        self.watch_media_targets(cx);
        self.popup(Palette, String::new(), w, cx);
        // Resolve per-program overrides without blocking the popup on metadata I/O.
        if let Some(path) = executable {
            let task = cx.background_executor().spawn(async move {
                let meta = fs::metadata(&path).ok()?;
                let mode = properties::profile(&path, &meta).ok()?.terminal?;
                Some((path, mode))
            });
            cx.spawn(async move |view, cx| {
                if let Some((path, mode)) = task.await {
                    let _ = view.update(cx, |s, cx| {
                        if s.tab().inspected().is_some_and(|e| e.path == path)
                            && let Some(menu) = &mut s.context_menu
                            && menu.folder.is_none()
                        {
                            menu.terminal = mode;
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
    }
    pub fn filter_changed(&mut self, cx: &mut Context<Self>) {
        self.search_moved = false;
        self.motion.stop();
        let query = self.query.clone();
        let t = self.tab_mut();
        t.filter = query;
        t.cursor = None;
        t.selection.clear();
        t.scroll = UniformListScrollHandle::new();
        let rescan = t.loading && t.data.is_empty();
        self.load(self.active, rescan, cx);
    }
    pub fn move_result(&mut self, step: isize, w: &Window, cx: &mut Context<Self>) {
        let t = self.tab_mut();
        if t.loading || t.ids.is_empty() {
            return;
        }
        let next = t
            .cursor
            .unwrap_or(0)
            .saturating_add_signed(step)
            .min(t.ids.len() - 1);
        t.pick(next, false, false);
        self.search_moved = true;
        self.reveal(next, w);
        cx.notify();
    }
    fn picker_page(&self) -> Option<PickerPage> {
        let command = self.dialog?;
        if !matches!(command, Palette | Settings) || self.context_menu.is_some() {
            return None;
        }
        Some(PickerPage {
            command,
            query: self.query.clone(),
            highlight: self.highlight,
            menu: self.menu_scroll.clone(),
            settings: self.scrolls.settings.clone(),
            gallery: self.theme_gallery,
        })
    }
    pub fn picker_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog == Some(Doctor) && self.cancel_remedy(w, cx) {
            return;
        }
        let mut stack = std::mem::take(&mut self.picker_history);
        let page = stack.pop();
        self.dismiss(w, cx);
        if let Some(page) = page {
            self.popup(page.command, page.query, w, cx);
            self.highlight = page.highlight;
            self.menu_scroll = page.menu;
            self.scrolls.settings = page.settings;
            self.theme_gallery = page.gallery;
            self.picker_history = stack;
        }
    }
    pub fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.motion.stop();
        self.picker_history.clear();
        self.clear_font_preview(cx);
        self.edit_names = Default::default();
        let doctor = self.dialog == Some(Doctor);
        self.dialog = None;
        if doctor {
            self.remedies = Default::default();
            self.refresh_doctor(cx);
        }
        self.archives.panel = None;
        self.store_panel = None;
        self.properties = None;
        self.finish_scale(cx);
        self.theme_gallery = false;
        self.suggestions = Default::default();
        self.rename_indices.clear();
        self.rename_items.clear();
        if self.creation.take().is_some() {
            self.watch_visible();
        }
        if self.has_tool_menu() {
            self.dismiss_tool_menu(w)
        }
        self.context_menu = None;
        let terminal = self.dock.return_focus.take();
        if let Some(k) = self
            .tools
            .return_to
            .take()
            .filter(|k| self.workspace.active_here(w, Item::Tool(*k)))
        {
            self.tools.focus(k, w, cx);
        } else if terminal == Some(self.dock.active)
            && self.dock.current().is_some()
            && self.workspace.active_here(w, Item::Shell(self.dock.active))
        {
            self.term_focus.focus(w, cx)
        } else if !self.restore_code_focus(w, cx) {
            self.focus.focus(w, cx)
        }
        cx.notify()
    }
    pub fn popup(&mut self, a: Cmd, value: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.is_none() {
            self.tools.return_to = self.tools.focused(w, cx);
            if a == Settings {
                self.remember_code_focus(w, cx);
                if self.term_focus.is_focused(w) {
                    self.dock.return_focus = Some(self.dock.active);
                }
            }
        }
        if a == SyntaxTheme
            && let Some(parent) = self.picker_page()
        {
            self.picker_history.push(parent);
        }
        self.workspace.input_window = Some(w.window_handle().window_id());
        self.dialog = Some(a);
        if matches!(a, Settings | Materials | Doctor) {
            self.scrolls.settings = ScrollHandle::new();
        }
        if a == Doctor {
            self.refresh_doctor(cx);
        }
        if a == Settings {
            self.inspect_installation(cx);
            self.inspect_applications(cx);
            self.watch_index_size(cx);
        }
        if a == Settings && standby::available() {
            self.service_action(service::Action::Inspect, cx);
        }
        self.suggestions = Default::default();
        self.index_names(cx);
        self.search_moved = false;
        self.motion.stop();
        self.highlight = 0;
        self.menu_scroll = UniformListScrollHandle::new();
        self.query = value.clone();
        if matches!(a, File | Folder) {
            self.update_creation(cx);
        }
        if a.is_font() {
            self.prepare_fonts(cx);
        }
        if a == SyntaxTheme {
            let selected = text::scheme(&self.settings.syntax_theme).0;
            let options = self.syntax_options();
            // Avoid scrolling past the preferred group to a saved theme of the opposite mode.
            if let Some(&first) = options.first()
                && text::is_light(text::SCHEMES[first].0) == text::is_light(selected)
                && let Some(index) = options.iter().position(|&i| text::SCHEMES[i].0 == selected)
            {
                self.highlight = index;
                self.menu_scroll
                    .scroll_to_item(index, ScrollStrategy::Nearest);
            }
            text::prepare_samples(cx)
        }
        if a == Location {
            self.suggest(cx)
        }
        if a.is_font()
            || matches!(
                a,
                Storage
                    | Settings
                    | Materials
                    | Doctor
                    | SyntaxTheme
                    | Palette
                    | Location
                    | Filter
                    | Rename
                    | File
                    | Folder
            )
        {
            self.input.update(cx, |s, cx| {
                s.set_placeholder(
                    match a {
                        Storage => "Search drives, mounts and shares…",
                        Settings => "Search settings…",
                        Materials => "Transparency and blur…",
                        Doctor => "Search features…",
                        InterfaceFont => "Interface font…",
                        MonoFont => "Monospace font…",
                        SyntaxTheme => "Search syntax themes…",
                        Palette if self.format_source().is_some() => "Convert to…",
                        Palette if self.context_menu.is_some() => "Search actions…",
                        Palette => "Command palette…",
                        Filter => "Search this folder…",
                        Location => "Folder or file path",
                        File => "New file",
                        Folder => "New folder",
                        _ => "Name",
                    },
                    w,
                    cx,
                );
                s.set_value(value, w, cx);
                s.focus(w, cx);
                if !matches!(a, Location | Filter) {
                    s.select_all(w, cx)
                }
            });
        } else {
            self.focus.focus(w, cx)
        }
        cx.notify()
    }
    pub fn index_names(&mut self, cx: &mut Context<Self>) {
        self.edit_names = None;
        if !matches!(self.dialog, Some(Rename)) {
            return;
        }
        let data = self.tab().data.clone();
        let job = cx.background_executor().spawn(async move {
            let mut order: Vec<_> = (0..data.len()).collect();
            order.sort_unstable_by(|&a, &b| data[a].name.cmp(&data[b].name));
            (data, order)
        });
        cx.spawn(async move |view, cx| {
            let (data, order) = job.await;
            let _ = view.update(cx, |s, cx| {
                if matches!(s.dialog, Some(Rename)) && Arc::ptr_eq(&data, &s.tab().data) {
                    s.edit_names = Some((data, order));
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub fn name_error(
        &self,
        t: &Tab,
        draft: &Entry,
        original: Option<&Entry>,
    ) -> Option<&'static str> {
        if named(&t.path, &draft.name).is_err() {
            return Some("Invalid name");
        }
        if draft.name.len() > 255 {
            return Some("Name too long");
        }
        if !original.is_some_and(|e| e.path == draft.path)
            && let Some((data, order)) = &self.edit_names
            && Arc::ptr_eq(data, &t.data)
            && order
                .binary_search_by(|&idx| data[idx].name.cmp(&draft.name))
                .is_ok()
        {
            return Some("Already exists");
        }
        None
    }
    pub fn choose_scheme(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.settings.syntax_theme = text::SCHEMES[index].0.as_name().into();
        self.color_code(cx);
        self.persist(cx);
        self.dismiss(w, cx);
    }
    pub fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = self.dialog else { return };
        let text = self.query.clone();
        if matches!(a, File | Folder) {
            let Some(d) = &self.creation else { return };
            if text.is_empty()
                || d.error.is_some()
                || d.base != self.tab().path
                || d.pane != self.active
            {
                return;
            }
            if self.busy {
                self.message = "Wait for the current operation to finish".into();
                cx.notify();
                return;
            }
            if d.tab.loading {
                self.creation.as_mut().unwrap().confirm = true;
                return;
            }
            if d.inside_existing() {
                let path = d.tab.path.clone();
                self.dismiss(w, cx);
                self.go(path, true, cx);
                return;
            }
            let entry = d.tab.draft.as_ref().unwrap();
            let op = Operation::Create(entry.path.clone(), entry.dir, d.base.clone());
            self.dismiss(w, cx);
            self.operate(op, cx);
            return;
        }
        if a == Rename && self.rename_items.len() <= 1 {
            let t = self.tab();
            let draft = Entry::draft(&t.path, &text, false);
            if self.name_error(t, &draft, t.inspected()).is_some() {
                return;
            }
        }
        if a == Storage {
            if let Some(v) = self.storage_matches().get(self.highlight).cloned() {
                self.open_volume(&v, w, cx)
            }
            return;
        }
        if a == Palette {
            if self.has_tool_menu() {
                if let Some(item) = self.menu_choices().get(self.highlight) {
                    item.submit(self, w, cx)
                }
                return;
            }
            if self.format_source().is_some() {
                if let Some(&ext) = self.format_choices().get(self.highlight) {
                    self.submit_format(ext, w, cx);
                }
                return;
            }
            if let Some(&act) = self.matches().get(self.highlight)
                && self.available(act)
            {
                self.run(act, w, cx)
            }
            return;
        }
        if a.is_font() {
            if let Some(name) = self.font_options.get(self.highlight) {
                self.choose_font(a, name.clone(), w, cx);
            }
            return;
        }
        if a == SyntaxTheme {
            if let Some(&i) = self.syntax_options().get(self.highlight) {
                self.choose_scheme(i, w, cx)
            }
            return;
        }
        if matches!(a, Settings | Materials | Doctor) {
            return;
        }
        let dir = self.tab().path.clone();
        if a == Rename && self.rename_items.len() > 1 {
            let pairs = self
                .rename_items
                .iter()
                .enumerate()
                .map(|(i, (p, dir))| batch_target(p, *dir, i, &text).map(|dst| (p.clone(), dst)))
                .collect::<anyhow::Result<Vec<_>>>();
            self.dismiss(w, cx);
            match pairs {
                Ok(pairs) => self.operate(Operation::Batch(pairs), cx),
                Err(e) => self.message = e.to_string(),
            }
            return;
        }
        let selected = if a == Rename {
            self.rename_items.iter().map(|(p, _)| p.clone()).collect()
        } else {
            self.selected()
        };
        self.dismiss(w, cx);
        match a {
            Filter => {
                if self.tab().filter != text {
                    self.tab_mut().filter = text;
                    self.reproject(cx)
                }
            }
            Location => {
                let p = if text == "~" {
                    home()
                } else if let Some(rest) = text.strip_prefix("~/") {
                    home().join(rest)
                } else {
                    dir.join(text)
                };
                let mode = self.program_mode(w);
                let task = cx.background_executor().spawn(async move {
                    match p.canonicalize() {
                        Ok(p) => {
                            let dir = p.is_dir();
                            Ok((p, dir))
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok((p, true)),
                        Err(e) => Err(e),
                    }
                });
                cx.spawn(async move |this, cx| {
                    let res = task.await;
                    let _ = this.update(cx, |s, cx| match res {
                        Ok((p, true)) => s.go(p, true, cx),
                        Ok((p, false)) => s.launch_file(p, mode, cx),
                        Err(e) => {
                            s.message = e.to_string();
                            cx.notify()
                        }
                    });
                })
                .detach()
            }
            Trash => self.operate(Operation::Trash(selected), cx),
            Rename => match named(&dir, &text) {
                Ok(dst) => {
                    if let Some(src) = selected.first() {
                        if src != &dst {
                            self.operate(Operation::Rename(src.clone(), dst), cx)
                        }
                    }
                }
                Err(e) => self.message = e.to_string(),
            },
            _ => {}
        }
    }
    pub fn selected(&self) -> Vec<PathBuf> {
        self.tab().selection.iter().cloned().collect()
    }
    pub fn persist(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.preferences.save(&self.settings) {
            self.message = e.to_string()
        }
        cx.notify()
    }
    pub fn reproject(&mut self, cx: &mut Context<Self>) {
        if self.folder_preview.is_some() {
            self.load_target(None, true, cx)
        }
        for i in 0..self.panes.len() {
            self.load(i, self.panes[i].tab().loading, cx)
        }
    }
    pub fn run(&mut self, a: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        if self.context_warning(a).is_some() {
            return;
        }
        let parent = self.picker_page();
        let mut stack = std::mem::take(&mut self.picker_history);
        self.dispatch_command(a, w, cx);
        if let Some(parent) = parent
            && self.dialog.is_some_and(|child| child != parent.command)
        {
            stack.push(parent);
            self.picker_history = stack;
        }
    }
    fn dispatch_command(&mut self, a: Cmd, w: &mut Window, cx: &mut Context<Self>) {
        if self.has_tool_menu() {
            return;
        }
        if a == ConvertFiles && self.context_menu.is_some() {
            self.choose_format(w, cx);
            return;
        }
        if a == IndexVolume {
            use catalog::manual::{Control, Phase};
            if let Some((_, state, false, _)) = self.menu_index() {
                let cmd = match state.map(|j| j.phase) {
                    Some(Phase::Paused | Phase::Failed) => Control::Resume,
                    Some(Phase::Stopping) => return,
                    Some(p) if p.running() => Control::Pause,
                    _ => Control::Start,
                };
                self.index_control(cmd, cx);
            }
            return;
        }
        if self.code.is_some() && matches!(a, Info | PinPreview | EditFile) {
            self.workspace.select(Item::Preview);
            cx.notify();
            return;
        }
        if let Some(batch) = self.context_menu.as_mut().and_then(|m| m.batch.take()) {
            self.dismiss(w, cx);
            self.apply_result_batch(batch, a, w, cx);
            return;
        }
        if let Some((k, e)) = self.context_menu.as_mut().and_then(|m| m.result.take()) {
            self.dismiss(w, cx);
            self.index_action(k, e.path, a, w, cx);
            return;
        }
        let target = if matches!(a, OpenTab | OpenPane | OpenWindow | ShellHere)
            || (a == Pin && self.context_menu.is_some())
        {
            self.action_folder().cloned()
        } else {
            None
        };
        let contextual = self.context_menu.is_some();
        let mut menu = self.context_menu.take();
        let volume = menu.as_mut().and_then(|m| m.volume.take());
        let explicit = menu.and_then(|m| m.folder);
        // Dispatch also runs for direct keyboard shortcuts. Keep the tool
        // as the origin even when there was no previous dialog to dismiss.
        if self.dialog.is_none() && self.tools.return_to.is_none() {
            self.tools.return_to = self.tools.focused(w, cx);
        }
        self.dismiss(w, cx);
        self.workspace.input_window = Some(w.window_handle().window_id());
        self.message.clear();
        let dir = self.tab().path.clone();
        let idx = self.active;
        let grid = self.tab().grid;
        let n = self.tab().selection.len();
        if let Some(path) = explicit.as_ref() {
            match a {
                Open | Other => {
                    self.workspace.select(Item::Files(idx));
                    self.choose_dir(path.clone(), a == Other, w, cx);
                    return;
                }
                CopyPath => {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                    return;
                }
                _ => {}
            }
        }
        if matches!(a, Open | Other) && n != 1 {
            self.message = "Select one item first".into();
            return;
        }
        let in_trash = dir == recycle::place();
        let a = if in_trash && a == Trash { DeleteNow } else { a };
        if in_trash
            && matches!(
                a,
                File | Folder
                    | Rename
                    | Cut
                    | Compress
                    | ShellHere
                    | Pin
                    | ExtractHere
                    | ExtractFolderHere
            )
        {
            self.message = "Restore the item before modifying it".into();
            cx.notify();
            return;
        }
        if matches!(
            a,
            Rename | Cut | Copy | CopyPath | Trash | DeleteNow | RestoreTrash
        ) && n == 0
        {
            self.message = "Select files or folders first".into();
            return;
        }
        if explicit.is_none()
            && matches!(a, OpenTab | OpenPane | OpenWindow)
            && n == 1
            && self.tab().inspected().is_some_and(archives::supported)
        {
            self.archive_start(a, self.selected(), w, cx);
            return;
        }
        if self.archives.find(&dir).is_some()
            && matches!(
                a,
                File | Folder
                    | Trash
                    | DeleteNow
                    | Rename
                    | Cut
                    | Compress
                    | Properties
                    | ShellHere
                    | ExtractFolderHere
                    | ExtractFolderTo
                    | ExtractTo
                    | ExtractHere
            )
        {
            self.message = "Copy items out of the archive to modify them".into();
            cx.notify();
            return;
        }
        match a {
            AddStore => self.store_editor(None, false, false, w, cx),
            RemoteTasks | RemoteServices | RemotePackages => {
                if let Some(profile) = volume
                    .and_then(|v| v.volume.store)
                    .filter(|store| store.ssh())
                {
                    use storage::stores::remote::View;
                    self.remote_open(
                        profile,
                        match a {
                            RemoteServices => View::Services,
                            RemotePackages => View::Packages,
                            _ => View::Processes,
                        },
                        w,
                        cx,
                    );
                }
            }
            EditStore | ConnectStore => {
                if let Some(v) = volume
                    && let Some(saved) = v.volume.store
                {
                    self.store_editor(
                        Some(saved),
                        v.volume.path.is_some(),
                        a == ConnectStore,
                        w,
                        cx,
                    )
                }
            }
            Downloads => self.open_downloads(w, cx),
            BootMedia => {
                let device = volume.and_then(|v| v.device);
                let path = if device.is_none() {
                    self.boot_image()
                } else {
                    None
                };
                self.open_tool(ui::tools::Kind::Media, Side::Tab, path, w, cx);
                if let Some(device) = device {
                    self.media_select(device, w, cx)
                }
            }
            MountVolume | UnmountVolume | CopyDevicePath => {
                if let Some(v) = volume {
                    let v = v.volume;
                    if a == CopyDevicePath {
                        cx.write_to_clipboard(ClipboardItem::new_string(v.device))
                    } else if (a == MountVolume && v.mountable())
                        || (a == UnmountVolume && v.detachable())
                    {
                        self.volume_action(&v, w, cx)
                    }
                }
            }
            ConvertFiles => self.convert_files(
                if self.available(a) {
                    self.selected()
                } else {
                    vec![]
                },
                w,
                cx,
            ),
            PackageManager => self.open_tool(ui::tools::Kind::Software, Side::Tab, None, w, cx),
            InstallLocal => {
                if self.available(a) {
                    self.open_tool(
                        ui::tools::Kind::Software,
                        Side::Tab,
                        self.selected().pop(),
                        w,
                        cx,
                    )
                } else {
                    self.message = "Select a local package first".into()
                }
            }
            PackageOwner => {
                if let Some(path) = self.tab().inspected().map(|e| e.path.clone()) {
                    self.package_owner(path, w, cx)
                }
            }
            FileUsers => {
                let path = explicit
                    .or_else(|| self.tab().inspected().map(|e| e.path.clone()))
                    .unwrap_or(dir);
                self.file_users(path, w, cx)
            }
            TaskManager => self.open_tool(ui::tools::Kind::Tasks, Side::Tab, None, w, cx),
            ServiceManager => self.open_tool(ui::tools::Kind::Services, Side::Tab, None, w, cx),
            WindowsApps => self.open_tool(ui::tools::Kind::Windows, Side::Tab, None, w, cx),
            DllOptions => {
                if let Some(e) = self.tab().inspected() {
                    self.mod_options(e.path.clone(), w, cx)
                }
            }
            WindowsOptions => {
                let path = self
                    .tab()
                    .inspected()
                    .filter(|e| runner::windows(e))
                    .map(|e| e.path.clone());
                self.open_tool(ui::tools::Kind::Windows, Side::Tab, path, w, cx)
            }
            SystemSearch => self.open_tool(ui::tools::Kind::Search, Side::Tab, None, w, cx),
            DiskUsage => self.open_tool(
                ui::tools::Kind::Usage,
                Side::Tab,
                explicit.or_else(|| contextual.then(|| self.action_folder().cloned()).flatten()),
                w,
                cx,
            ),
            ShowTrash => self.go(recycle::place().to_owned(), true, cx),
            RestoreTrash if in_trash => self.operate(Operation::Restore(self.selected()), cx),
            RestoreTrash => return,
            ClearTrash | DeleteNow => {
                let clear = a == ClearTrash;
                let paths = if clear { vec![] } else { self.selected() };
                self.operate(
                    Operation::Remove(recycle::Removal::new(paths, clear, in_trash)),
                    cx,
                );
            }
            OpenArchive => {
                if self.available(a) {
                    self.archive_start(Open, self.selected(), w, cx)
                } else {
                    self.message = "Select one archive to browse".into();
                    cx.notify()
                }
            }
            ExtractFolderHere | ExtractHere | ExtractFolderTo | ExtractTo | Compress => {
                if self.available(a) {
                    self.archive_start(a, self.selected(), w, cx)
                } else {
                    self.message = "Select an archive or files first".into();
                    cx.notify()
                }
            }
            Properties => {
                let paths = explicit
                    .map(|path| vec![path])
                    .unwrap_or_else(|| self.selected());
                if paths.is_empty() {
                    self.message = "Select files or folders first".into();
                    return;
                }
                self.show_properties(paths, w, cx);
            }
            EditFile => self.edit_preview(w, cx),
            Storage => {
                self.storage_note.clear();
                self.popup(Storage, String::new(), w, cx);
                let _ = self.storage_refresh.send(storage::Request::Refresh);
            }
            Git | GitHistory => {
                if a == GitHistory && self.tab().inspected().is_none() {
                    self.message = "Select a file or folder to see its history".into();
                    cx.notify();
                    return;
                }
                self.git_page = usize::from(a == GitHistory);
                self.dialog = Some(Git);
                self.refresh_git(idx, true, cx)
            }
            PinPreview => {
                if let Some(e) = self
                    .tab()
                    .previewed(&self.peek)
                    .or_else(|| self.hovered_index(w).map(|j| self.tab().entry(j)))
                    .cloned()
                {
                    self.tools.inspect = None;
                    self.pinned = Some(e);
                    self.inspector_dir = Some(self.tab().path.clone())
                }
            }
            Info => {
                self.tools.inspect = None;
                if self.inspector_dir.is_some()
                    && self.workspace.custom()
                    && !self.workspace.active_here(w, Item::Preview)
                    && self.workspace.owner(Item::Preview) == Some(w.window_handle().window_id())
                {
                    self.layout_select(Item::Preview, w, cx);
                    return;
                }
                let empty =
                    self.pinned.is_none() && self.source_tab().previewed(&self.peek).is_none();
                let hover = empty.then(|| self.hovered_index(w)).flatten();
                if let Some(j) = hover {
                    self.peek = Some((j, self.tab().entry(j).path.clone()));
                }
                let changed = self
                    .pinned
                    .as_ref()
                    .is_some_and(|p| self.tab().inspected().is_some_and(|e| e.path != p.path));
                self.inspector_dir = (self.inspector_dir.is_none() || changed || hover.is_some())
                    .then(|| self.tab().path.clone());
                self.pinned = None;
                if self.inspector_dir.is_none() {
                    self.peek = None;
                    self.workspace.follow = None
                }
            }
            WithTerminal | WithoutTerminal => {
                if self.available(a) {
                    let mode = if a == WithTerminal {
                        terminal::LaunchMode::Show(
                            self.dock.dimensions(w, self.dock.share(self.dock.active)),
                        )
                    } else {
                        terminal::LaunchMode::Off
                    };
                    self.launch_file(self.selected().remove(0), mode, cx);
                }
            }
            Open | Other => {
                let p = self.selected().remove(0);
                if a == Other {
                    if !self.tab().data.iter().any(|e| e.path == p && e.dir) {
                        self.message = "Select a folder".into();
                        return;
                    }
                    if self.workspace.custom() {
                        self.layout_file(Item::Files(idx), p, Side::Right, cx);
                        return;
                    }
                    if self.panes.len() == 1 {
                        self.panes
                            .push(Pane::new(p.clone(), self.settings.grid_for(&p)));
                    }
                    self.active = 1 - idx;
                    self.go(p, true, cx)
                } else if let Some(i) = self
                    .tab()
                    .ids
                    .iter()
                    .position(|&i| self.tab().data[i].path == p)
                {
                    self.open(i, w, cx)
                }
            }
            Back | Forward => {
                let t = self.tab_mut();
                let p = if a == Back {
                    t.back.pop()
                } else {
                    t.forward.pop()
                };
                if let Some(p) = p {
                    if a == Back {
                        t.forward.push(t.visit())
                    } else {
                        t.back.push(t.visit())
                    }
                    self.go(p.path, false, cx);
                    self.tab_mut().scroll = p.scroll;
                    self.tab_mut().pin_scroll = p.pin_scroll;
                    self.tab_mut().file_scroll = p.file_scroll;
                }
            }
            Home => self.go(home(), true, cx),
            Up if in_trash => {
                if self.tab().back.is_empty() {
                    self.go(home(), true, cx)
                } else {
                    self.run(Back, w, cx)
                }
            }
            Up => {
                if self.mounts.get(&dir).is_some_and(|v| v.store.is_some()) {
                    if self.tab().back.is_empty() {
                        self.go(home(), true, cx)
                    } else {
                        self.run(Back, w, cx)
                    }
                } else if let Some(p) = dir.parent() {
                    self.go(p.to_owned(), true, cx)
                }
            }
            PanelLayout => self.layout_menu_key(w, cx),
            ResetLayout => self.reset_layout(w, cx),
            Split if self.workspace.custom() || self.settings.split_below => {
                self.customize(w);
                self.layout_file(
                    Item::Files(idx),
                    dir,
                    if self.settings.split_below {
                        Side::Bottom
                    } else {
                        Side::Right
                    },
                    cx,
                );
            }
            Split => {
                if self.panes.len() == 2 {
                    for t in self.panes.remove(1 - idx).tabs {
                        self.forget_tab(t.id);
                    }
                    self.active = 0;
                } else {
                    self.panes.push(Pane::new(dir, grid));
                }
                self.load(self.active, true, cx);
                if self.panes.len() == 2 {
                    self.load(1, true, cx)
                }
            }
            Switch if self.workspace.custom() => {
                let n = self.panes.len();
                if let Some(next) = (1..=n)
                    .map(|j| (idx + j) % n)
                    .find(|&i| self.workspace.visible(w, i))
                {
                    self.active = next;
                    cx.notify()
                }
            }
            Switch => {
                if self.panes.len() == 2 {
                    self.active = 1 - idx
                }
            }
            OpenTab | OpenPane | OpenWindow | ShellHere => {
                let Some(path) = target else { return };
                match a {
                    OpenTab => self.new_tab(path, cx),
                    OpenPane => {
                        if !self.workspace.custom()
                            && self.panes.len() == 1
                            && !self.settings.split_below
                        {
                            self.choose_dir(path, true, w, cx);
                        } else {
                            self.customize(w);
                            let side = if self.settings.split_below {
                                Side::Bottom
                            } else {
                                Side::Right
                            };
                            self.layout_file(Item::Files(idx), path, side, cx);
                        }
                    }
                    OpenWindow => self.folder_window(path, w, cx),
                    ShellHere => match self.dock.new_shell(path, false, w, cx) {
                        Ok(()) => self.term_focus.focus(w, cx),
                        Err(err) => self.message = err.to_string(),
                    },
                    _ => unreachable!(),
                }
            }
            NewTab => self.new_tab(dir, cx),
            Close if self.workspace.custom() => self.layout_close(Item::Files(idx), w, cx),
            Next if self.workspace.custom() => self.layout_cycle(Item::Files(idx), false, w, cx),
            Close => {
                let pane = &mut self.panes[idx];
                if pane.tabs.len() > 1 {
                    let closed = pane.tabs.remove(pane.current).id;
                    pane.current = pane.current.min(pane.tabs.len() - 1);
                    self.forget_tab(closed);
                    self.load(idx, true, cx)
                } else if self.panes.len() == 2 {
                    self.active = 1 - idx;
                    self.run(Split, w, cx)
                } else if self.can_close(cx) {
                    w.remove_window()
                }
            }
            Next => {
                let pane = &mut self.panes[idx];
                let old = pane.tab().id;
                pane.current = (pane.current + 1) % pane.tabs.len();
                self.remember_file_tab(old, false);
                self.load(idx, true, cx)
            }
            Pin => {
                let dir = target.unwrap_or(dir);
                let pins = &mut self.settings.bookmarks;
                if pins.contains(&dir) {
                    pins.retain(|p| p != &dir)
                } else {
                    pins.push(dir)
                }
                self.persist(cx);
                self.reproject(cx)
            }
            Refresh => {
                self.refresh_steam(cx);
                self.reload_folder(idx, cx)
            }
            Grid | List => {
                self.settings.set_grid(&dir, a == Grid);
                for tab in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
                    if tab.path == dir && tab.grid != (a == Grid) {
                        tab.grid = a == Grid;
                        tab.scroll = UniformListScrollHandle::new();
                        tab.pin_scroll = UniformListScrollHandle::new();
                        tab.file_scroll = UniformListScrollHandle::new();
                    }
                }
                self.persist(cx)
            }
            Hidden => {
                self.settings.hidden = !self.settings.hidden;
                self.persist(cx);
                self.reproject(cx)
            }
            Sidebar => self.toggle_places(w, cx),
            Select => {
                let t = self.tab_mut();
                t.selection = t.ids.iter().map(|&i| t.data[i].path.clone()).collect();
            }
            Copy | Cut => {
                self.clipboard = Some((self.selected(), a == Cut));
                self.message = format!("{n} ready to {}", if a == Copy { "copy" } else { "move" })
            }
            Paste => {
                if let Some((paths, cut)) = self.clipboard.clone() {
                    if !self.busy {
                        self.operate(Operation::Paste(paths, explicit.unwrap_or(dir), cut), cx);
                    }
                } else {
                    self.message = "Copy or cut items in NewFM first".into()
                }
            }
            CopyPath => {
                let text = self
                    .selected()
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.message = "Path copied".into()
            }
            Dock => {
                if self.dock.visible
                    && self.workspace.custom()
                    && !self.workspace.active_here(w, Item::Shell(self.dock.active))
                    && self.workspace.owner(Item::Shell(self.dock.active))
                        == Some(w.window_handle().window_id())
                {
                    self.layout_select(Item::Shell(self.dock.active), w, cx);
                    return;
                }
                if self.dock.visible {
                    self.dock.visible = false
                } else {
                    match self.dock.show(dir, w, cx) {
                        Ok(()) => self.term_focus.focus(w, cx),
                        Err(err) => self.message = err.to_string(),
                    }
                }
            }
            Terminal => {
                let bin = doctor::TERMINALS
                    .iter()
                    .copied()
                    .find(|b| doctor::executable(&std::path::Path::new("/usr/bin").join(b)))
                    .unwrap_or("xterm");
                self.external(bin, dir, cx)
            }
            _ => {
                let value = match a {
                    Rename => {
                        let t = self.tab();
                        self.rename_items = t
                            .ids
                            .iter()
                            .map(|&i| &t.data[i])
                            .filter(|e| t.selection.contains(&e.path))
                            .map(|e| (e.path.clone(), e.dir))
                            .collect();
                        self.rename_indices = self
                            .rename_items
                            .iter()
                            .enumerate()
                            .map(|(i, (p, _))| (p.clone(), i))
                            .collect();
                        if self.rename_items.len() == 1 {
                            let t = self.tab();
                            if let Some(j) = t
                                .ids
                                .iter()
                                .position(|&i| t.data[i].path == self.rename_items[0].0)
                            {
                                self.reveal(j, w);
                            }
                            label(&self.rename_items[0].0)
                        } else {
                            "{n} - {name}".into()
                        }
                    }
                    Filter => self.tab().filter.clone(),
                    Location => format!("{}/", dir.to_string_lossy().trim_end_matches('/')),
                    _ => String::new(),
                };
                self.popup(a, value, w, cx)
            }
        }
        cx.notify()
    }
    pub fn key(&mut self, e: &KeystrokeEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.updates.switching {
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        self.motion.stop();
        let key = e.keystroke.key.as_str();
        let m = e.keystroke.modifiers;
        if self.dialog == Some(AddStore) {
            if self.store_keys(key, m, w, cx) {
                cx.stop_propagation();
                w.prevent_default();
            }
            return;
        }
        if self.pending.is_some() {
            if key == "escape" {
                self.answer_review(false, cx);
            } else if key == "enter" && m.control && !m.shift && !m.alt && !m.platform {
                self.answer_review(true, cx);
            }
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if key == "escape" && self.workspace.cancel() {
            cx.stop_propagation();
            w.prevent_default();
            cx.notify();
            return;
        }
        if self.dock.prompt.is_some() {
            if key == "escape" {
                self.dock.prompt = None;
                cx.notify();
            }
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if key == "escape" && cx.stop_active_drag(w) {
            self.xdnd = None;
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.sheet_keys(e, w, cx) {
            return;
        }
        if let Some(ed) = &self.editor {
            match key {
                "escape" => self.end_edit(w, cx),
                "s" if m.control && m.shift => self.edit_as(w, cx),
                "s" if m.control => self.save_edit(w, cx),
                "o" if m.control && ed.saving_as => self.browse_image(w, cx),
                "enter" if ed.saving_as => self.save_edit(w, cx),
                "enter" => self.focus.focus(w, cx),
                "z" if m.control
                    && !ed.saving_as
                    && !ed.input.read(cx).focus_handle(cx).is_focused(w) =>
                {
                    self.edit_undo(m.shift, cx)
                }
                _ => return,
            }
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.database_key(e, w, cx) || self.code_keys(e, w, cx) {
            return;
        }
        if self.dialog.is_none() && key == "escape" && m.control && m.shift && !self.full {
            self.run(TaskManager, w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.tool_keys(e, w, cx) {
            return;
        }
        self.route_window_keys(w, cx);
        let fullscreen = self.workspace.full_window == Some(w.window_handle().window_id());
        if self.dialog.is_none() && m.control && key == "l" && m.shift {
            self.layout_menu_key(w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.dialog.is_none()
            && self.workspace.custom()
            && self.preview_focus.is_focused(w)
            && m.control
            && key == "w"
        {
            self.layout_close(Item::Preview, w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.dialog.is_none() && self.workspace.custom() && m.control && key == "tab" {
            let item = if self.term_focus.is_focused(w) {
                Item::Shell(self.dock.active)
            } else if self.preview_focus.is_focused(w) {
                Item::Preview
            } else {
                Item::Files(self.active)
            };
            self.layout_cycle(item, m.shift, w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.dialog.is_none()
            && self.media.pages > 1
            && (fullscreen || self.preview_focus.is_focused(w))
            && matches!(key, "pageup" | "pagedown")
        {
            self.media.turn(key == "pagedown");
            cx.notify();
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.dialog.is_none() && !self.term_focus.is_focused(w) {
            // Space keeps focus in the list for arrow navigation. Dismiss a
            // temporary preview before touching the selection, filter or history.
            // Pinned and linked panels remain open while browsing their source.
            if key == "escape"
                && !fullscreen
                && self.inspector_dir.is_some()
                && self.workspace.active_here(w, Item::Preview)
                && (self.preview_focus.is_focused(w)
                    || (self.pinned.is_none() && self.workspace.follow.is_none()))
            {
                self.close_preview(w, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if m.control && key == "e" && self.available(EditFile) {
                self.run(EditFile, w, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if m.control
                && key == "c"
                && let Some(text) = self.text.selected()
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if key == "f11"
                || (fullscreen
                    && !(self.preview_focus.is_focused(w)
                        && self.folder_preview.is_some()
                        && key != "escape"))
            {
                match key {
                    "f11" | "escape" => self.toggle_full(w, cx),
                    "left" | "right" => self.cycle(if key == "left" { -1 } else { 1 }, w, cx),
                    "k" | "m" | "j" | "l" => {}
                    "space" if fullscreen => {
                        if let Some(e) = self.preview_entry()
                            && (thumbs::video(&e.ext) || media::audio(&e.ext))
                        {
                            self.player
                                .control(e.path.clone(), video::Control::Play, cx)
                        } else {
                            self.toggle_full(w, cx)
                        }
                    }
                    _ => {
                        cx.stop_propagation();
                        return;
                    }
                }
                if !matches!(key, "k" | "m" | "j" | "l") {
                    cx.stop_propagation();
                    w.prevent_default();
                    return;
                }
            }
        }
        if self.dialog.is_none() && m.control && matches!(key, "`" | "grave" | "backtick") {
            self.run(Dock, w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.dialog.is_none() && self.term_focus.is_focused(w) && self.dock.visible {
            match (m.control, m.shift, key) {
                (true, false, "," | "comma") => self.popup(Settings, String::new(), w, cx),
                (true, _, "+" | "=" | "-" | "0") => self.dock.zoom(key),
                (true, true, "t" | "d") if self.workspace.custom() => self.layout_shell(
                    Item::Shell(self.dock.active),
                    if key == "t" { Side::Tab } else { Side::Right },
                    w,
                    cx,
                ),
                (true, true, "t") => self.add_terminal(false, w, cx),
                (true, true, "d") => self.add_terminal(true, w, cx),
                (true, true, "w") if self.workspace.custom() => {
                    self.layout_close(Item::Shell(self.dock.active), w, cx)
                }
                (true, true, "w") => self.close_terminal(self.dock.active, w, cx),
                (true, _, "tab") => self.dock.cycle(m.shift),
                _ => {
                    if self.workspace.active_here(w, Item::Shell(self.dock.active))
                        && let Some(sh) = self.dock.current()
                        && sh.exit.is_none()
                    {
                        sh.key(&e.keystroke, cx);
                    }
                }
            }
            cx.stop_propagation();
            w.prevent_default();
            cx.notify();
            return;
        }
        if self.dialog.is_none()
            && self.preview_focus.is_focused(w)
            && self.folder_preview.is_some()
        {
            if self.folder_action(key, m, w, cx) {
                cx.stop_propagation();
                w.prevent_default();
            }
            return;
        }
        if self.dialog.is_none()
            && !m.control
            && !m.alt
            && !m.shift
            && self.inspector_dir.is_some()
            && let Some(entry) = self.preview_entry()
            && (thumbs::video(&entry.ext) || media::audio(&entry.ext))
        {
            use video::Control;
            let cmd = match key {
                "k" => Some(Control::Play),
                "m" => Some(Control::Mute),
                "j" | "l" if self.player.duration > 0. => Some(Control::Seek(
                    (self.player.time + if key == "l" { 5. } else { -5. })
                        .clamp(0., self.player.duration),
                )),
                _ => None,
            };
            if let Some(cmd) = cmd {
                self.player.control(entry.path.clone(), cmd, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
        }
        if self.dialog.is_none()
            && self.workspace.custom()
            && self.preview_focus.is_focused(w)
            && !self.workspace.visible(w, self.active)
        {
            if matches!(key, "left" | "right" | "up" | "down") {
                self.cycle(if matches!(key, "left" | "up") { -1 } else { 1 }, w, cx);
            }
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if fullscreen {
            cx.stop_propagation();
            return;
        }
        if self.format_source().is_some()
            && (key == "escape" || key == "left" && self.query.is_empty())
        {
            self.formats_back(w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if key == "escape" {
            if self.dialog == Some(Filter) {
                self.tab_mut().filter.clear();
                self.load(self.active, false, cx);
                self.picker_back(w, cx)
            } else if self.dialog.is_some() {
                self.picker_back(w, cx)
            } else if !self.tab().filter.is_empty() {
                self.tab_mut().filter.clear();
                self.reproject(cx)
            } else if self.file_back(w, cx) {
                w.prevent_default();
            } else if !self.tab().back.is_empty() {
                self.run(Back, w, cx)
            } else {
                self.tab_mut().selection.clear();
                self.message.clear();
                cx.notify()
            }
            cx.stop_propagation();
            return;
        }
        if let Some(a) = self.dialog {
            if self.archives.panel.is_some() {
                if key == "enter" {
                    self.archive_submit(w, cx);
                    cx.stop_propagation();
                    w.prevent_default();
                }
                return;
            }
            if a == Properties && m.control && key == "enter" {
                self.apply_properties(cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if self.context_menu.is_some()
                && self.format_source().is_none()
                && m.alt
                && key == "enter"
                && self.available(Properties)
            {
                self.run(Properties, w, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if self.context_menu.is_some() && self.format_source().is_none() && m.control && !m.alt
            {
                let command = match (key, m.shift) {
                    ("enter", false) => Some(Other),
                    ("c", true) => Some(CopyPath),
                    ("d", false) => Some(Pin),
                    _ => None,
                };
                if let Some(cmd) = command
                    && self.matches().contains(&cmd)
                {
                    self.run(cmd, w, cx);
                    cx.stop_propagation();
                    w.prevent_default();
                    return;
                }
            }
            if key == "right"
                && self.context_menu.is_some()
                && self.format_source().is_none()
                && self.matches().get(self.highlight) == Some(&ConvertFiles)
            {
                self.choose_format(w, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if a == Filter && matches!(key, "up" | "down") {
                self.move_result(if key == "up" { -1 } else { 1 }, w, cx);
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if a == Filter && (key == "enter" || (self.search_moved && key == "space")) {
                if key == "enter" {
                    if self.query.is_empty() && !self.search_moved {
                        self.dismiss(w, cx);
                    } else if self.available(Open) {
                        self.run(Open, w, cx);
                    }
                } else {
                    self.dismiss(w, cx);
                    if self.code.is_none() {
                        self.pinned = None;
                        self.inspector_dir = Some(self.tab().path.clone());
                    }
                    cx.notify()
                }
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if a == Location
                && matches!(key, "tab" | "enter")
                && let Some(p) = self.suggestions.get(self.highlight).cloned()
            {
                if key == "tab" {
                    self.set_location(p, w, cx)
                } else {
                    self.choose_dir(p, m.control, w, cx)
                }
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            if (a.is_font() || matches!(a, Palette | Location | Storage | SyntaxTheme))
                && matches!(key, "up" | "down")
            {
                let n = if a.is_font() {
                    self.font_options.len()
                } else if a == SyntaxTheme {
                    self.syntax_options().len()
                } else if a == Storage {
                    self.storage_matches().len()
                } else if a == Location {
                    self.suggestions.len()
                } else if self.has_tool_menu() {
                    self.menu_choices().len()
                } else if self.format_source().is_some() {
                    self.format_choices().len()
                } else {
                    self.matches().len()
                }
                .max(1);
                self.highlight = (self.highlight + if key == "down" { 1 } else { n - 1 }) % n;
                if a.is_font() || a == SyntaxTheme {
                    self.font_scroll = false;
                    self.font_held = false;
                    self.preview_highlight(cx);
                }
                self.menu_scroll
                    .scroll_to_item(self.highlight, ScrollStrategy::Nearest);
                cx.stop_propagation();
                w.prevent_default();
                cx.notify()
            }
            if a == Trash && key == "enter" {
                self.submit(w, cx)
            }
            return;
        }
        let combo = format!(
            "{}{}{}{}",
            if m.control { "ctrl-" } else { "" },
            if m.alt { "alt-" } else { "" },
            if m.shift { "shift-" } else { "" },
            key.to_lowercase()
        );
        if m.control && self.zoom_key(self.active, key, w, cx) {
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if matches!(combo.as_str(), "/" | "slash") {
            self.run(Filter, w, cx)
        } else if let Some(&a) = ALL.iter().find(|a| a.key() == combo) {
            self.run(a, w, cx)
        } else if key == "backspace" {
            self.run(Up, w, cx)
        } else if matches!(key, "down" | "up" | "right" | "left" | "home" | "end") {
            if self.cross_split(self.active, key, m, w, cx) {
                cx.stop_propagation();
                w.prevent_default();
                return;
            }
            let cols = self.columns(w, self.active);
            let pins = if cols > 1 {
                self.sticky_count(self.active)
            } else {
                0
            };
            let t = self.tab_mut();
            let n = t.ids.len();
            if n == 0 {
                return;
            }
            let current = t.cursor.unwrap_or(0);
            let next = match key {
                "home" => 0,
                "end" => n - 1,
                _ if t.cursor.is_none() => 0,
                // A partial final pin row leaves empty cells before the grid restarts.
                "up" if pins > 0 && (pins..pins + cols).contains(&current) => {
                    ((pins - 1) / cols * cols + current - pins).min(pins - 1)
                }
                "down" if current < pins && current + cols >= pins => pins + current % cols,
                "up" => current.saturating_sub(cols),
                "down" => current + cols,
                "left" => current.saturating_sub(1),
                _ => current + 1,
            }
            .min(n - 1);
            t.pick(next, m.control, m.shift);
            self.reveal(next, w);
            cx.notify()
        } else if !m.control
            && !m.alt
            && !m.platform
            && let Some(ch) = e.keystroke.key_char.as_ref().filter(|s| {
                !s.is_empty() && s.chars().all(|c| !c.is_control() && !c.is_whitespace())
            })
        {
            self.popup(Filter, ch.clone(), w, cx);
            self.filter_changed(cx)
        } else {
            return;
        }
        cx.stop_propagation();
        w.prevent_default()
    }
}
impl Cmd {
    pub fn details(self) -> (&'static str, &'static str) {
        match self {
            ConvertFiles => (
                "Tools",
                "Convert and compress files, crop or trim video and extract audio.",
            ),
            BootMedia => (
                "Tools",
                "Create boot media from a disk image, ISO or Windows installer to a USB drive, SD card or blank disc.",
            ),
            AddStore => (
                "Storage",
                "Connect a network share, SSH host or cloud remote.",
            ),
            RemoteTasks | RemoteServices | RemotePackages => {
                ("Storage", "Manage this computer over SSH.")
            }
            EditStore => ("Storage", "Edit or forget a saved connection."),
            ConnectStore => ("Storage", "Connect to saved storage."),
            MountVolume => ("Storage", "Mount this volume."),
            IndexVolume => (
                "Storage",
                "One-time index for System search and Disk usage.",
            ),
            UnmountVolume => ("Storage", "Flush pending writes and unmount this volume."),
            CopyDevicePath => ("Storage", "Copy this volume’s device path."),
            Downloads => (
                "Tools",
                "Review downloads, installation progress, pending requests and recent activity.",
            ),
            PackageManager => (
                "Tools",
                "Find apps, install packages and check for updates.",
            ),
            InstallLocal => (
                "Tools",
                "Review a local distribution package or Flatpak before installing.",
            ),
            TaskManager => (
                "Tools",
                "Processes, performance, disks, network, startup apps and system information.",
            ),
            ServiceManager => (
                "Tools",
                "Manage services, startup, status and logs for systemd, runit and OpenRC.",
            ),
            DllOptions => ("Tools", "Set a per-game DLL override for Wine or Proton."),
            WindowsApps | WindowsOptions => (
                "Tools",
                "Select runners, prefixes and game compatibility options.",
            ),
            SystemSearch => (
                "Tools",
                "Search across a local filesystem by name, size, extension or path.",
            ),
            PackageOwner => (
                "Packages",
                "Look up this file in the local package database.",
            ),
            FileUsers => (
                "Tasks",
                "Find processes with open files in a folder or on a drive.",
            ),
            DiskUsage => ("Tools", "Inspect folder totals and find large files."),
            OpenArchive => (
                "Archive",
                "Browse the contents here without launching the file.",
            ),
            Compress => (
                "Archive",
                "Compress selected files and folders. ZIP and 7z support AES-256 passwords.",
            ),
            ExtractHere | ExtractTo => ("Archive", "Extract the contents directly into a folder."),
            ExtractFolderHere | ExtractFolderTo => (
                "Archive",
                "Keep one root folder or wrap loose files in a named folder.",
            ),
            WithTerminal => ("File", "Run once in a visible terminal tab."),
            WithoutTerminal => ("File", "Run once without a terminal or output capture."),
            Properties => (
                "File",
                "Edit permissions, access, executable flags and launch options.",
            ),
            Open => ("File", "Open the selected file or folder."),
            OpenTab => ("Tabs", "Open the folder in a new tab."),
            OpenPane => ("Panels", "Open the folder in a new split pane."),
            OpenWindow => ("Panels", "Open the folder in a separate window."),
            ShellHere => ("Terminal", "Start a terminal in this folder."),
            NewTab => ("Tabs", "Open a new tab in the current folder."),
            PanelLayout => ("Panels", "Dock, split or detach a panel."),
            ResetLayout => ("Panels", "Return all panels to the main window."),
            Split => (
                "Panels",
                "Show two folders side by side or keep the active pane.",
            ),
            Filter => ("Folder", "Fuzzy search by name in the current folder."),
            Location => ("Folder", "Open a path or browse matching folders."),
            Folder => ("Folder", "Create a directory here."),
            File => ("File", "Create an empty file in this folder."),
            Pin => ("Places", "Add or remove the current folder from bookmarks."),
            Grid => ("View", "Browse files as a grid of previews."),
            List => ("View", "Show a sortable table with type, date and size."),
            Hidden => ("View", "Show or hide files beginning with a dot."),
            InterfaceFont => (
                "Appearance",
                "File names, menus, controls and rendered Markdown. All fonts are available.",
            ),
            MonoFont => (
                "Appearance",
                "Fixed-width fonts only. Used for the terminal, code editor and text previews.",
            ),
            SyntaxTheme => (
                "Appearance",
                "Change syntax highlighting colors for code and text previews.",
            ),
            Doctor => (
                "Tools",
                "Check available features and missing requirements.",
            ),
            Materials => (
                "Appearance",
                "Adjust background opacity, desktop effects and menu blur.",
            ),
            Settings => ("Tools", "Open appearance and behavior preferences."),
            Rename => ("File", "Rename one item or preview a batch pattern."),
            Copy => ("Edit", "Copy selected items to the NewFM clipboard."),
            Cut => ("Edit", "Move selected items on the next paste."),
            Paste => ("Edit", "Transfer clipboard items into this folder."),
            CopyPath => ("Edit", "Copy absolute paths to the system clipboard."),
            Trash => ("File", "Send selected items to the desktop trash."),
            DeleteNow => (
                "File",
                "Permanently delete the selection after confirmation.",
            ),
            ClearTrash => (
                "Trash",
                "Permanently delete all items in Trash after confirmation.",
            ),
            RestoreTrash => (
                "Trash",
                "Return selected items to their original locations.",
            ),
            ShowTrash => ("Trash", "Browse deleted files and folders."),
            PinPreview => ("File", "Keep this preview while browsing other items."),
            EditFile => ("File", "Edit text or a picture in the preview."),
            SortBy => ("View", "Order by name, type, modification time or size."),
            Storage => ("Places", "Drives, USB devices, mounts and network shares."),
            Git => ("Tools", "Branch, staged changes, history and worktrees."),
            GitHistory => (
                "File",
                "See the last change and earlier commits for the selected path.",
            ),
            Info => ("File", "Show the preview, location and metadata."),
            Select => ("Edit", "Select every visible entry."),
            Other => ("Folder", "Open the selected folder in the opposite pane."),
            Dock => ("Terminal", "Toggle the embedded shell for this folder."),
            Terminal => ("Terminal", "Open a terminal in this folder."),
            Sidebar => ("Panels", "Show or hide the navigation sidebar."),
            Refresh => ("Folder", "Read this directory again from disk."),
            Up => ("Folder", "Go up one directory."),
            Back => ("History", "Return to the previous location."),
            Forward => ("History", "Go forward in this tab’s history."),
            Home => ("Places", "Open your home directory."),
            Switch => ("Panels", "Move keyboard focus to the other pane."),
            Next => ("Tabs", "Switch to the next tab in this pane."),
            Close => ("Tabs", "Close the active tab, pane or window."),
            Palette => ("Tools", "Search all commands and keyboard shortcuts."),
        }
    }
}
impl Browser {
    pub fn boot_image(&self) -> Option<PathBuf> {
        let t = self.tab();
        if t.selection.len() != 1
            || self.archives.find(&t.path).is_some()
            || t.path == recycle::place()
        {
            return None;
        }
        t.inspected()
            .filter(|e| e.regular && !e.link && flash::supported(&e.path))
            .map(|e| e.path.clone())
    }
    pub fn available(&self, a: Cmd) -> bool {
        if self.has_tool_menu() {
            return false;
        }
        if let Some(batch) = self.context_menu.as_ref().and_then(|m| m.batch.as_ref()) {
            return matches!(a, Copy | CopyPath | Properties)
                || a == ConvertFiles && batch.convertible;
        }
        if let Some((_, e)) = self.context_menu.as_ref().and_then(|m| m.result.as_ref()) {
            return match a {
                DiskUsage => e.dir,
                ConvertFiles => convert::supported(e),
                WindowsOptions => runner::windows(e),
                DllOptions => runner::overrides::supported(e),
                BootMedia => e.regular && flash::supported(&e.path),
                InstallLocal => e.regular && distribution::local_backend(&e.path).is_some(),
                OpenArchive => {
                    archives::supported(e)
                        && !(self.settings.archives_as_folders && archives::folder_format(e))
                }
                ExtractFolderTo => archives::supported(e),
                PackageOwner => distribution::files::package_location(&e.path),
                Info | PinPreview | Open => e.regular,
                FileUsers | Copy | CopyPath | Properties | Other | OpenTab | OpenPane
                | OpenWindow => true,
                _ => false,
            };
        }
        if let Some(v) = self.context_menu.as_ref().and_then(|m| m.volume.as_ref()) {
            return match a {
                BootMedia => v.device.is_some(),
                ConnectStore => v.volume.store.is_some() && v.volume.path.is_none(),
                EditStore => v.volume.store.is_some(),
                RemoteTasks | RemoteServices | RemotePackages => {
                    v.volume.store.as_ref().is_some_and(|s| s.ssh())
                }
                MountVolume => v.volume.mountable(),
                UnmountVolume => v.volume.detachable(),
                IndexVolume => v.volume.index_target.is_some(),
                CopyDevicePath => v.volume.store.is_none() && !v.volume.device.is_empty(),
                Paste => v.volume.path.is_some() && self.clipboard.is_some(),
                _ => v.volume.path.is_some(),
            };
        }
        let t = self.tab();
        let n = t.selection.len();
        let inside = self.archives.find(&t.path).is_some();
        let archive = n == 1 && t.inspected().is_some_and(archives::supported);
        match a {
            DiskUsage => self.context_menu.is_none() || self.action_folder().is_some(),
            BootMedia => self.context_menu.is_none() || self.boot_image().is_some(),
            PackageOwner => {
                n == 1
                    && !inside
                    && t.path != recycle::place()
                    && t.inspected().is_some_and(|e| {
                        self.context_menu.is_none()
                            || distribution::files::package_location(&e.path)
                    })
            }
            FileUsers => {
                self.context_menu
                    .as_ref()
                    .is_some_and(|m| m.folder.is_some())
                    || (n <= 1 && !inside && t.path != recycle::place())
            }
            RemoteTasks | RemoteServices | RemotePackages | EditStore | ConnectStore
            | MountVolume | UnmountVolume | CopyDevicePath | IndexVolume => false,
            DeleteNow => n > 0 && !inside,
            RestoreTrash => n > 0 && t.path == recycle::place(),
            ClearTrash => self
                .context_menu
                .as_ref()
                .is_none_or(|menu| menu.folder.as_deref().unwrap_or(&t.path) == recycle::place()),
            Trash | File | Folder | Rename | Cut | Paste | Pin | Compress | ShellHere
            | ExtractHere | ExtractFolderHere
                if t.path == recycle::place() =>
            {
                false
            }
            ConvertFiles => {
                n > 0
                    && !inside
                    && t.path != recycle::place()
                    && if n == 1 {
                        t.inspected().is_some_and(convert::supported)
                    } else {
                        t.selection
                            .iter()
                            .next()
                            .and_then(|p| convert::source(&convert::extension(p)))
                            .is_some_and(|family| {
                                t.selection.iter().all(|p| {
                                    convert::source(&convert::extension(p)) == Some(family)
                                })
                            })
                    }
            }
            InstallLocal => {
                n == 1
                    && !inside
                    && t.path != recycle::place()
                    && t.inspected().is_some_and(|e| {
                        e.regular && !e.link && distribution::local_backend(&e.path).is_some()
                    })
            }
            DllOptions => {
                n == 1
                    && !inside
                    && t.path != recycle::place()
                    && t.inspected().is_some_and(runner::overrides::supported)
            }
            WindowsOptions => n == 1 && !inside && t.inspected().is_some_and(runner::windows),
            OpenArchive => archive,
            ExtractHere | ExtractTo | ExtractFolderHere | ExtractFolderTo => archive && !inside,
            Compress => n > 0 && !inside,
            File | Folder | Trash | Rename | Cut | Properties | ShellHere if inside => false,
            OpenTab | OpenPane | OpenWindow if archive => true,
            EditFile => self.editable_file().is_some(),
            GitHistory => {
                n == 1
                    && !inside
                    && t.inspected().is_some()
                    && (self.context_menu.is_none() || t.git.is_some())
            }
            OpenTab | OpenPane | OpenWindow | ShellHere => self.action_folder().is_some(),
            Open | Other | CopyPath | Properties
                if self
                    .context_menu
                    .as_ref()
                    .is_some_and(|m| m.folder.is_some()) =>
            {
                true
            }
            Open => n == 1,
            WithTerminal | WithoutTerminal => {
                n == 1
                    && t.inspected()
                        .is_some_and(|e| !e.dir && (e.regular || e.link) && e.mode & 0o111 != 0)
            }
            Other => n == 1 && t.inspected().is_some_and(|e| e.dir),
            Rename | Cut | Copy | CopyPath | Trash | Properties => n > 0,
            Paste => self.clipboard.is_some(),
            Back => !t.back.is_empty(),
            Forward => !t.forward.is_empty(),
            Switch => self.panes.len() > 1,
            Next => self.workspace.custom() || self.panes[self.active].tabs.len() > 1,
            Up => t.path.parent().is_some(),
            _ => true,
        }
    }
    pub fn set_location(&mut self, p: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.query = format!("{}/", p.to_string_lossy().trim_end_matches('/'));
        self.input.update(cx, |input, cx| {
            input.set_value(self.query.clone(), w, cx);
            input.focus(w, cx)
        });
        self.suggest(cx);
        cx.notify()
    }
    pub fn choose_dir(&mut self, p: PathBuf, other: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(w, cx);
        if other {
            if self.workspace.custom() {
                self.layout_file(Item::Files(self.active), p, Side::Right, cx);
                return;
            }
            if self.panes.len() == 1 {
                self.panes
                    .push(Pane::new(p.clone(), self.settings.grid_for(&p)))
            }
            self.active = 1 - self.active
        }
        self.go(p, true, cx)
    }
}
