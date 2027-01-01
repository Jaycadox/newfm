use super::*;
mod catalog;
mod launch;
mod library;
mod review;
use crate::runner::{self, Engine, Gpu, Plan, Profile, Runtimes, Store, WineArch};
use launch::{Environment, LaunchPage};
pub(super) use library::Prepared;
use std::path::Path;
#[derive(Default)]
pub(super) struct Manager {
    pub(super) target: Option<PathBuf>,
    screen: LaunchPage,
    catalog: Option<Box<catalog::Catalog>>,
    proton_busy: bool,
    remove_proton: Option<Armed<PathBuf>>,
    review: Option<Box<review::Review>>,

    submitting: bool,
    selecting: Arc<()>,
    environments: Vec<Environment>,
    env_order: Vec<usize>,
    env_loading: bool,
    env_read: Arc<()>,
    env_scroll: UniformListScrollHandle,
    env_pos: usize,
    runner_pos: usize,
    prefix_name: Option<String>,
    detected: Arc<Runtimes>,
    library: library::View,
    profile: Profile,
    ticket: Arc<()>,
    status: String,
    loading: bool,
    install: Option<(&'static str, Plan)>,
    refresh: Arc<()>,
    forget: Option<PathBuf>,
    checked: Option<PathBuf>,
}
fn install(package: &str) -> anyhow::Result<Plan> {
    use crate::distribution::{self, Action, Package, Source, Source::*};
    use anyhow::Context as _;
    #[cfg(feature = "ui-test")]
    if std::env::var_os("NEWFM_TEST_INSTALLER").is_some() {
        let mut plan = Plan::new(runner::executable("fixture").context("Missing test installer")?);
        plan.arg(package);
        return Ok(plan);
    }
    let source = Source::detect()
        .into_iter()
        .find(|s| matches!(s, Pacman | Apt | Dnf | Zypper | Xbps | Apk | Ostree))
        .context("No supported system package source is available")?;
    let pkg = Package {
        name: package.into(),
        ..Default::default()
    };
    distribution::action_plan(source, Action::Install, Some(&pkg))
}
impl Browser {
    pub fn launch_windows(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.animate_open(&path, cx);
        let file = path.clone();
        let steam = self.steam.clone();
        let request = cx.background_executor().spawn(async move {
            let profile = runner::load(&file)?;
            let plan = Runtimes::prepare(&steam, &file, &profile)?;
            Ok::<_, anyhow::Error>(plan)
        });
        let handle = w.window_handle();
        cx.spawn(async move |view, cx| {
            let result = request.await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| match result {
                    Ok(plan) => s.launch_plan(plan, path, s.settings.program_terminal, w, cx),
                    Err(e) => {
                        s.open_tool(Windows, Side::Tab, Some(path), w, cx);
                        s.tools.wine.status = format!("{e:#}");
                        cx.notify();
                    }
                });
            });
        })
        .detach()
    }
    pub(super) fn windows_load(
        &mut self,
        path: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if path.is_none() {
            self.open_library(cx);
            return;
        }
        self.refresh_steam(cx);
        let state = &mut self.tools.wine;
        state.start(path.clone());
        let ticket = Arc::downgrade(&state.ticket);
        let steam = self.steam.clone();
        let handle = w.window_handle();
        let page = self.tools.pages.get_mut(&Windows).unwrap();
        page.fields.clear();
        page.body.set_offset(Default::default());
        let job = cx.background_executor().spawn(async move {
            let runs = Runtimes::detect(&steam, path.as_deref());
            let profile = path.as_deref().map(runner::load).transpose();
            (runs, profile)
        });
        cx.spawn(async move |view, cx| {
            let (runs, profile) = job.await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() == 0 || !s.tools.pages.contains_key(&Windows) {
                        return;
                    }
                    let state = &mut s.tools.wine;
                    state.loading = false;
                    state.detected = Arc::new(runs);
                    if state.target.is_none() {
                        s.update_windows_list(cx);
                        cx.notify();
                        return;
                    }
                    if state.detected.program.is_none() && state.status.is_empty() {
                        state.status = "Choose a valid Windows program or installer".into();
                    }
                    let p = match profile {
                        Ok(p) => p.unwrap_or_default(),
                        Err(e) => {
                            state.status = e.to_string();
                            Profile::default()
                        }
                    };
                    state.profile = p.clone();
                    s.form_fields(
                        Windows,
                        &[
                            ("Automatic prefix", &p.prefix),
                            ("Optional", &p.args),
                            ("Uncapped", &p.fps),
                            ("Automatic", &p.game_id),
                            ("Program folder", &p.cwd),
                            ("1280x800", &p.resolution),
                            ("Search prefixes and games…", ""),
                        ],
                        w,
                        cx,
                    );
                    s.update_windows_list(cx);
                    cx.subscribe(&s.tools.pages[&Windows].fields[6], |s, _, ev, cx| {
                        if matches!(ev, EditEvent::Change) {
                            s.filter_environments(cx);
                            cx.notify()
                        }
                    })
                    .detach();

                    cx.notify()
                });
            });
        })
        .detach()
    }
    // Re-scan only the inventory. Keep the target, fields, focus and any
    // unsaved profile changes intact when a package command finishes.
    pub(super) fn windows_refresh(&mut self, status: Option<String>, cx: &mut Context<Self>) {
        self.refresh_steam(cx);
        let state = &mut self.tools.wine;
        if let Some(status) = status {
            state.proton_busy = false;
            state.status = status;
        }
        state.refresh = Arc::new(());
        let ticket = Arc::downgrade(&state.refresh);
        let steam = self.steam.clone();
        let path = state.target.clone();
        let job = cx
            .background_executor()
            .spawn(async move { Runtimes::detect(&steam, path.as_deref()) });
        cx.spawn(async move |view, cx| {
            let runs = job.await;
            let _ = view.update(cx, |s, cx| {
                if ticket.strong_count() > 0 {
                    s.tools.wine.detected = Arc::new(runs);
                    s.tools.wine.install = None;
                    s.update_windows_list(cx);
                    cx.notify()
                }
            });
        })
        .detach()
    }
    fn forget_profile(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.tools.wine.forget.as_ref() != Some(&path) {
            self.tools.wine.forget = Some(path);
            cx.notify();
            return;
        }
        self.tools.wine.forget = None;
        let ticket = Arc::downgrade(&self.tools.wine.ticket);
        let job = cx.background_executor().spawn(async move {
            let result = runner::forget(&path);
            (result, path)
        });
        cx.spawn(async move |view, cx| {
            let (result, path) = job.await;
            let _ = view.update(cx, |s, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let state = &mut s.tools.wine;
                match result {
                    Ok(()) => {
                        Arc::make_mut(&mut state.detected).saved.remove(&path);
                        state.status = "Profile removed. The prefix is still on disk.".into();
                        s.update_windows_list(cx);
                    }
                    Err(e) => state.status = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub(in crate::ui::tools) fn assign_prefix(
        &mut self,
        prefix: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.wine.target.is_none() || self.tools.pages[&Windows].fields.is_empty() {
            return;
        }
        let Some(text) = prefix.to_str() else {
            self.tools.wine.status = "Prefix path needs UTF-8".into();
            cx.notify();
            return;
        };
        let p = &mut self.tools.wine.profile;
        p.isolated = false;
        if matches!(p.engine, Engine::Desktop | Engine::Steam) {
            p.engine = Engine::Auto;
        }
        self.tools.wine.status.clear();
        self.launch_page(LaunchPage::Launch, w, cx);
        let page = &self.tools.pages[&Windows];
        page.fields[0].update(cx, |i, cx| i.set_value(text.to_owned(), w, cx));
        page.body.set_offset(Default::default());
        self.match_prefix(cx);
        cx.notify();
    }
    fn check_steam_prefix(&mut self, prefix: PathBuf, cx: &mut Context<Self>) {
        let state = &mut self.tools.wine;
        let ticket = Arc::downgrade(&state.refresh);
        let job = cx.background_executor().spawn(async move {
            let ready = prefix.join("drive_c").is_dir();
            (prefix, ready)
        });
        cx.spawn(async move |view, cx| {
            let (prefix, ready) = job.await;
            let _ = view.update(cx, |s, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let state = &mut s.tools.wine;
                if ready {
                    Arc::make_mut(&mut state.detected)
                        .steam_prefixes
                        .entry(prefix)
                        .or_insert(None);
                    state.checked = None;
                } else {
                    state.checked = Some(prefix);
                }
                s.update_windows_list(cx);
                cx.notify()
            });
        })
        .detach()
    }
    fn prefix_tool(
        &mut self,
        prefix: PathBuf,
        exe: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = w.window_handle();
        let ticket = Arc::downgrade(&self.tools.wine.ticket);
        let steam = self.steam.clone();
        let job = cx
            .background_executor()
            .spawn(async move { Runtimes::steam_helper(&steam, &prefix, exe) });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() == 0 {
                        return;
                    }
                    match result {
                        Ok(plan) => {
                            s.launch_plan(plan, exe.into(), s.settings.program_terminal, w, cx)
                        }
                        Err(e) => {
                            s.tools.wine.status = format!("{e:#}");
                            s.tools.pages[&Windows].body.set_offset(Default::default());
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
    }
    fn windows_submit(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.tools.wine.target.clone() else {
            return;
        };
        let state = &mut self.tools.wine;
        if state.loading
            || state.submitting
            || state.install.is_some()
            || self.tools.pages[&Windows].fields.len() < 6
        {
            return;
        }
        state.submitting = true;
        state.status.clear();
        cx.notify();
        let mut profile = self.tools.wine.profile.clone();
        profile.prefix = self.form_value(Windows, 0, cx);
        profile.args = self.form_value(Windows, 1, cx);
        profile.fps = self.form_value(Windows, 2, cx);
        profile.game_id = self.form_value(Windows, 3, cx);
        profile.cwd = self.form_value(Windows, 4, cx);
        profile.resolution = self.form_value(Windows, 5, cx);
        let saved_engine = profile.engine.clone();
        let steam = self.steam.clone();
        let file = path.clone();
        let ticket = Arc::downgrade(&self.tools.wine.ticket);
        let job = cx.background_executor().spawn(async move {
            if save {
                runner::save(&file, &profile)?;
                return Ok(None);
            }
            Runtimes::prepare(&steam, &file, &profile).map(Some)
        });
        let handle = w.window_handle();
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() == 0 {
                        return;
                    }
                    s.tools.wine.submitting = false;
                    match result {
                        Err(e) => s.tools.wine.status = format!("{e:#}"),
                        Ok(None) => {
                            s.tools.wine.status = "Profile saved".into();
                            Arc::make_mut(&mut s.tools.wine.detected)
                                .saved
                                .insert(path, saved_engine);
                            s.update_windows_list(cx)
                        }
                        Ok(Some(plan)) => {
                            s.end_sheet(w, cx);
                            s.animate_open(&path, cx);
                            s.launch_plan(plan, path, s.settings.program_terminal, w, cx)
                        }
                    }
                    cx.notify()
                });
            });
        })
        .detach()
    }
}

impl Browser {
    fn advanced_windows(&self, p: &Profile, engine: &Engine, cx: &Context<Self>) -> Div {
        let mut panel = col().gap_1().flex_shrink_0();
        let mut adapters = row()
            .gap_1()
            .flex_wrap()
            .child(small("Graphics").min_w(dp(87.)));
        for (i, (mode, label)) in [
            (Gpu::System, "System"),
            (Gpu::Discrete, "DRI PRIME"),
            (Gpu::Nvidia, "NVIDIA offload"),
        ]
        .into_iter()
        .enumerate()
        {
            adapters = adapters.child(action(("win-gpu", i), label, p.gpu == mode).on_activate(
                cx.listener(move |s, _, _, cx| {
                    s.tools.wine.profile.gpu = mode;
                    cx.notify()
                }),
            ))
        }
        panel = panel.child(adapters);
        if *engine == Engine::Wine {
            let mut arch = row()
                .gap_1()
                .flex_wrap()
                .child(small("Architecture").min_w(dp(87.)));
            for (i, (mode, label)) in [
                (WineArch::Auto, "Automatic"),
                (WineArch::Win64, "64-bit"),
                (WineArch::Win32, "32-bit"),
                (WineArch::Wow64, "WoW64"),
            ]
            .into_iter()
            .enumerate()
            {
                arch = arch.child(action(("win-arch", i), label, p.arch == mode).on_activate(
                    cx.listener(move |s, _, _, cx| {
                        s.tools.wine.profile.arch = mode;
                        cx.notify()
                    }),
                ))
            }
            panel = panel.child(arch);
            if p.arch != WineArch::Auto {
                panel = panel.child(small(
                    "An existing prefix must match the selected Wine architecture.",
                ))
            }
            if p.virtual_desktop {
                panel = panel.child(row().child(self.form_field(Windows, 5, "Desktop size")))
            }
        } else if matches!(engine, Engine::Umu | Engine::Ge | Engine::Local(_))
            && self.tools.wine.detected.umu.is_some()
        {
            let mut store = row()
                .gap_1()
                .flex_wrap()
                .child(small("Store").min_w(dp(87.)));
            for (i, (mode, label)) in [
                (Store::Auto, "Automatic"),
                (Store::Steam, "Steam"),
                (Store::Epic, "Epic"),
                (Store::Gog, "GOG"),
                (Store::BattleNet, "Battle.net"),
                (Store::Ubisoft, "Ubisoft"),
            ]
            .into_iter()
            .enumerate()
            {
                store = store.child(
                    action(("win-store", i), label, p.store == mode).on_activate(cx.listener(
                        move |s, _, _, cx| {
                            s.tools.wine.profile.store = mode;
                            cx.notify()
                        },
                    )),
                )
            }
            panel = panel.child(store)
        }
        panel = panel.child(
            row()
                .gap_1()
                .child(self.form_field(Windows, 4, "Start in"))
                .child(
                    glyph("wine-cwd", "folder-open", "Choose working folder").on_activate(
                        cx.listener(|s, _, w, cx| s.pick_field(Pick::Folder(Windows, 4), w, cx)),
                    ),
                ),
        );
        panel
    }
}
