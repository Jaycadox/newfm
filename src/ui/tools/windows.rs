use super::*;
mod launch;
use crate::runner::{self, Engine, Gpu, Plan, Profile, Runtimes, Store, WineArch};
use launch::{Environment, LaunchPage};
use std::path::Path;
#[derive(Default)]
pub(super) struct Manager {
    pub(super) target: Option<PathBuf>,
    screen: LaunchPage,
    submitting: bool,
    selecting: Arc<()>,
    environments: Vec<Environment>,
    env_scroll: UniformListScrollHandle,
    env_pos: usize,
    runner_pos: usize,
    prefix_name: Option<String>,
    detected: Runtimes,
    profile: Profile,
    ticket: Arc<()>,
    status: String,
    loading: bool,
    install: Option<(&'static str, Plan)>,
    refresh: Arc<()>,
    forget: Option<PathBuf>,
    prefix_details: Option<PathBuf>,
    checked: Option<PathBuf>,
    pub(super) games_page: usize,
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
                    state.detected = runs;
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
                            s.update_windows_list(cx);
                            cx.notify()
                        }
                    })
                    .detach();
                    cx.subscribe(&s.tools.pages[&Windows].fields[0], |s, field, ev, cx| {
                        if matches!(ev, EditEvent::Change) {
                            if !field.read(cx).value().is_empty() {
                                s.tools.wine.profile.isolated = false;
                            }
                            s.update_windows_list(cx);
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
                    s.tools.wine.detected = runs;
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
                        state.detected.saved.retain(|p| *p != path);
                        state.status = "Profile removed · Prefix kept".into();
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
        self.update_windows_list(cx);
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
                    state.detected.steam_prefixes.entry(prefix).or_insert(None);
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
                            if !s.tools.wine.detected.saved.contains(&path) {
                                s.tools.wine.detected.saved.push(path);
                                s.update_windows_list(cx)
                            }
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
    pub(super) fn windows_key(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "enter" if self.tools.pages[&Windows].text.is_empty() => {
                self.choose_input(Windows, w, cx)
            }
            "escape" if self.tools.wine.install.is_some() || self.tools.wine.forget.is_some() => {
                self.tools.wine.install = None;
                self.tools.wine.forget = None;
                cx.notify()
            }
            "f5" => self.windows_refresh(None, cx),
            "escape" => self.layout_close(Item::Tool(Windows), w, cx),
            _ => return false,
        }
        true
    }
    pub(super) fn windows_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.tools.wine;
        let runs = &state.detected;
        let page = &self.tools.pages[&Windows];
        let header = bar()
            .child(panel_input(&page.input))
            .child(
                glyph(
                    "select-win",
                    "folder-open",
                    "Choose a Windows program    Ctrl+O",
                )
                .on_click(cx.listener(|s, _, w, cx| s.choose_input(Windows, w, cx))),
            )
            .child(
                glyph("detect-wine", "refresh-cw", "Refresh    F5")
                    .on_click(cx.listener(|s, _, _, cx| s.windows_refresh(None, cx))),
            )
            .child(self.runtime_line(cx));
        let mut body = col()
            .px_3()
            .py_2()
            .gap_1()
            .children(self.job_link(Windows, cx));
        if state.target.is_none() {
            body = body.children(self.install_review(cx));
            if !state.status.is_empty() {
                body = body.child(small(state.status.clone()))
            }
        }
        if !runs.prefixes.is_empty() {
            body = body.child(section("Prefixes"));
            for (i, prefix) in runs.prefixes.iter().enumerate() {
                let path = prefix.clone();
                let mut d = row()
                    .gap_2()
                    .flex_shrink_0()
                    .h(dp(28.))
                    .child(icon("folder", 16., 0xe4b65d))
                    .child(small(path.display().to_string()).flex_1());
                if let Some(bin) = runs.wine.clone() {
                    for (name, exe) in [("Configure", "winecfg"), ("Programs", "uninstaller")] {
                        let mut plan = Plan::new(bin.clone());
                        plan.arg(exe);
                        plan.env.insert("WINEPREFIX".into(), prefix.clone().into());
                        d = d.child(action((exe, i), name, false).on_click(cx.listener(
                            move |s, _, w, cx| {
                                s.launch_plan(
                                    plan.clone(),
                                    exe.into(),
                                    s.settings.program_terminal,
                                    w,
                                    cx,
                                )
                            },
                        )));
                    }
                }
                body = body.child(d.child(
                    glyph(("prefix", i), "folder-open", "Open prefix").on_click(
                        cx.listener(move |s, _, w, cx| s.reveal_path(path.clone(), true, w, cx)),
                    ),
                ));
            }
        }
        let filter = page.text.to_lowercase();
        if !runs.saved.is_empty() {
            body = body.child(section("Saved profiles"));
            for (i, exe) in runs
                .saved
                .iter()
                .enumerate()
                .filter(|(_, x)| x.to_string_lossy().to_lowercase().contains(&filter))
            {
                let path = exe.clone();
                let launch = path.clone();
                let forget = path.clone();
                body =
                    body.child(
                        row()
                            .h(dp(30.))
                            .gap_2()
                            .flex_shrink_0()
                            .child(icon("application", 16., 0x80baff))
                            .child(div().truncate().child(label(&path)))
                            .child(
                                small(path.display().to_string())
                                    .flex_1()
                                    .text_ellipsis_start(),
                            )
                            .child(
                                action(
                                    ("forget-profile", i),
                                    if state.forget.as_ref() == Some(&forget) {
                                        "Confirm removal"
                                    } else {
                                        "Forget"
                                    },
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |s, _, _, cx| s.forget_profile(forget.clone(), cx),
                                )),
                            )
                            .child(action(("profile", i), "Edit", false).on_click(cx.listener(
                                move |s, _, w, cx| {
                                    s.open_tool(Windows, Side::Tab, Some(path.clone()), w, cx)
                                },
                            )))
                            .child(
                                glyph(("start-win", i), "play-circle", "Run program").on_click(
                                    cx.listener(move |s, _, w, cx| {
                                        s.launch_windows(launch.clone(), w, cx)
                                    }),
                                ),
                            ),
                    );
            }
        }
        if !self.steam.games.is_empty() {
            let mut games = self
                .steam
                .games
                .values()
                .filter(|g| {
                    g.name.to_lowercase().contains(&filter) || g.id.to_string().contains(&filter)
                })
                .collect::<Vec<_>>();
            games.sort_unstable_by_key(|g| &g.name);
            const PAGE: usize = 50;
            let count = games.len();
            let pages = count.div_ceil(PAGE).max(1);
            let index = state.games_page.min(pages - 1);
            body = body.child(
                row()
                    .gap_1()
                    .flex_shrink_0()
                    .child(section(format!("Steam  ·  {count}")))
                    .when(pages > 1, |d| {
                        d.child(
                            glyph("prev-games", "chevron-left", "Previous games").on_click(
                                cx.listener(move |s, _, _, cx| {
                                    s.tools.wine.games_page = index.saturating_sub(1);
                                    cx.notify()
                                }),
                            ),
                        )
                        .child(small(format!("{} / {}", index + 1, pages)))
                        .child(
                            glyph("next-games", "chevron-right", "Next games").on_click(
                                cx.listener(move |s, _, _, cx| {
                                    s.tools.wine.games_page = (index + 1).min(pages - 1);
                                    cx.notify()
                                }),
                            ),
                        )
                    }),
            );
            for (i, g) in games.into_iter().skip(index * PAGE).take(PAGE).enumerate() {
                let path = g.directory.clone();
                let prefix = self.steam.prefix(g);
                let active = state.prefix_details.as_ref() == Some(&prefix);
                let visible = runs.steam_prefixes.get(&prefix);
                let mut d = row()
                    .h(dp(31.))
                    .flex_shrink_0()
                    .gap_2()
                    .child(self.steam.icon(g, 19.))
                    .child(div().flex_1().truncate().child(g.name.clone()))
                    .when(width > 480., |d| d.child(small(g.id.to_string())));
                let detail = prefix.clone();
                d = d
                    .child(
                        action(("game-prefix", i), "Prefix", active).on_click(cx.listener(
                            move |s, _, _, cx| {
                                s.tools.wine.prefix_details = (!active).then(|| detail.clone());
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        glyph(("game-folder", i), "folder-open", "Browse files").on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.reveal_path(path.clone(), true, w, cx)
                            }),
                        ),
                    );
                if let Some(plan) = runs.steam_bin(&self.steam, g) {
                    let title = g.name.clone();
                    d = d.child(
                        glyph(("game-run", i), "play-circle", "Launch with Steam").on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.launch_plan(
                                    plan.clone(),
                                    title.clone().into(),
                                    s.settings.program_terminal,
                                    w,
                                    cx,
                                )
                            }),
                        ),
                    );
                }
                body = body.child(d);
                if active {
                    let mut actions = row().gap_2().flex_shrink_0().flex_wrap().pl(dp(27.));
                    if let Some(runtime) = visible {
                        if let Some(runtime) = runtime {
                            actions = actions.child(small(label(runtime)));
                        }
                        for (title, exe) in [("Configure", "winecfg"), ("Programs", "uninstaller")]
                        {
                            let root = prefix.clone();
                            actions = actions.child(
                                action(
                                    (
                                        if exe == "winecfg" {
                                            "game-config"
                                        } else {
                                            "game-programs"
                                        },
                                        i,
                                    ),
                                    title,
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |s, _, w, cx| s.prefix_tool(root.clone(), exe, w, cx),
                                )),
                            );
                        }
                        let open = prefix.clone();
                        actions = actions.child(
                            glyph(("open-game-prefix", i), "folder-open", "Browse prefix")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.reveal_path(open.clone(), true, w, cx)
                                })),
                        );
                    } else {
                        let check = prefix.clone();
                        let hint = if state.checked.as_ref() == Some(&prefix) {
                            "Prefix unavailable · Start the game with Proton first"
                        } else {
                            "No local prefix detected"
                        };
                        actions = actions.child(small(hint)).child(
                            action(("check-game-prefix", i), "Check folder", false).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    s.check_steam_prefix(check.clone(), cx)
                                }),
                            ),
                        );
                    }
                    body = body
                        .child(
                            small(prefix.display().to_string())
                                .ml(dp(27.))
                                .text_ellipsis_start(),
                        )
                        .child(actions);
                }
            }
        }
        col()
            .child(header)
            .child(self.tool_scroll(Windows, body, cx))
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
            adapters = adapters.child(action(("win-gpu", i), label, p.gpu == mode).on_click(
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
                arch = arch.child(action(("win-arch", i), label, p.arch == mode).on_click(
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
                store = store.child(action(("win-store", i), label, p.store == mode).on_click(
                    cx.listener(move |s, _, _, cx| {
                        s.tools.wine.profile.store = mode;
                        cx.notify()
                    }),
                ))
            }
            panel = panel.child(store)
        }
        panel = panel.child(
            row()
                .gap_1()
                .child(self.form_field(Windows, 4, "Start in"))
                .child(
                    glyph("wine-cwd", "folder-open", "Choose working folder").on_click(
                        cx.listener(|s, _, w, cx| s.pick_field(Pick::Folder(Windows, 4), w, cx)),
                    ),
                ),
        );
        panel
    }
}
