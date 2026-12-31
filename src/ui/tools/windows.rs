use super::*;
use crate::runner::{self, Engine, Plan, Profile, Runtimes};
#[derive(Default)]
pub(super) struct Manager {
    target: Option<PathBuf>,
    detected: Runtimes,
    profile: Profile,
    ticket: Arc<()>,
    status: String,
    loading: bool,
    install: Option<Plan>,
}
fn path_from(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    let path = if let Some(relative) = text.strip_prefix("~/") {
        home().join(relative)
    } else {
        PathBuf::from(text)
    };
    (path.is_absolute()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("msi")))
    .then_some(path)
}
fn install(package: &str) -> Option<Plan> {
    let mut plan = Plan::new(runner::executable("sudo")?);
    for (name, args) in [
        ("pacman", &["-S", "--needed"][..]),
        ("apt", &["install"]),
        ("dnf", &["install"]),
        ("zypper", &["install"]),
        ("xbps-install", &["-S"]),
        ("apk", &["add"]),
    ] {
        if let Some(bin) = runner::executable(name) {
            plan.arg(bin).args(args.iter().copied()).arg(package);
            return Some(plan);
        }
    }
    None
}
impl Browser {
    pub fn launch_windows(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.animate_open(&path, cx);
        let file = path.clone();
        let steam = self.steam.clone();
        let request = cx.background_executor().spawn(async move {
            runner::check_windows(&file)?;
            let profile = runner::load(&file)?;
            let steam = if file.ancestors().any(|p| p.ends_with("steamapps/common"))
                && steam.game(&file).is_none()
            {
                Arc::new(steam::discover(std::slice::from_ref(&file)))
            } else {
                steam
            };
            let runners = Runtimes::detect(&steam);
            let plan = runners.launch(&steam, &file, &profile)?;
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
        let state = &mut self.tools.wine;
        *state = Manager {
            target: path.clone(),
            loading: true,
            ..Default::default()
        };
        let ticket = Arc::downgrade(&state.ticket);
        let steam = self.steam.clone();
        let handle = w.window_handle();
        self.set_tool_input(
            Windows,
            path.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            w,
            cx,
        );
        let page = self.tools.pages.get_mut(&Windows).unwrap();
        page.input.update(cx, |i, cx| i.select_all(w, cx));
        page.fields.clear();
        page.body.set_offset(Default::default());
        let job = cx.background_executor().spawn(async move {
            let runs = Runtimes::detect(&steam);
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
                            ("Optional command-line arguments", &p.args),
                            ("Uncapped", &p.fps),
                            ("umu-default", &p.game_id),
                        ],
                        w,
                        cx,
                    );
                    cx.notify()
                });
            });
        })
        .detach()
    }
    fn windows_submit(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.tools.wine.target.clone() else {
            return;
        };
        if path_from(&self.tools.pages[&Windows].text).as_ref() != Some(&path) {
            self.tools.wine.status = "Load the new path with Enter before saving or running".into();
            cx.notify();
            return;
        }
        let mut profile = self.tools.wine.profile.clone();
        profile.prefix = self.form_value(Windows, 0, cx);
        profile.args = self.form_value(Windows, 1, cx);
        profile.fps = self.form_value(Windows, 2, cx);
        profile.game_id = self.form_value(Windows, 3, cx);
        let runs = self.tools.wine.detected.clone();
        let steam = self.steam.clone();
        let file = path.clone();
        let ticket = Arc::downgrade(&self.tools.wine.ticket);
        let job = cx.background_executor().spawn(async move {
            if save {
                runner::save(&file, &profile)?;
                return Ok(None);
            }
            runner::check_windows(&file)?;
            runs.launch(&steam, &file, &profile).map(Some)
        });
        let handle = w.window_handle();
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() == 0 {
                        return;
                    }
                    match result {
                        Err(e) => s.tools.wine.status = format!("{e:#}"),
                        Ok(None) => {
                            s.tools.wine.status = "Profile saved".into();
                            if !s.tools.wine.detected.saved.contains(&path) {
                                s.tools.wine.detected.saved.push(path)
                            }
                        }
                        Ok(Some(plan)) => {
                            s.tools.wine.status = format!("Starting {}", label(&plan.program));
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
            "enter" => {
                if let Some(path) = path_from(&self.tools.pages[&Windows].text) {
                    self.windows_load(Some(path), w, cx)
                } else {
                    self.tools.wine.status = "Enter an absolute path to an EXE or MSI".into();
                    cx.notify()
                }
            }
            "f5" => self.windows_load(self.tools.wine.target.clone(), w, cx),
            "escape" => self.layout_close(Item::Tool(Windows), w, cx),
            _ => return false,
        }
        true
    }
    pub(super) fn windows_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.tools.wine;
        let runs = &state.detected;
        let page = &self.tools.pages[&Windows];
        let p = &state.profile;
        let mut header = bar()
            .child(panel_input(&page.input))
            .child(
                glyph("select-win", "folder-open", "Load program profile").on_click(cx.listener(
                    |s, _, w, cx| {
                        s.windows_key("enter", w, cx);
                    },
                )),
            )
            .child(
                glyph(
                    "detect-wine",
                    "refresh-cw",
                    "Detect installed runners again",
                )
                .on_click(
                    cx.listener(|s, _, w, cx| s.windows_load(s.tools.wine.target.clone(), w, cx)),
                ),
            );
        let mut body = col().px_3().py_2().gap_1();
        if !state.status.is_empty() {
            body = body.child(div().flex_shrink_0().child(state.status.clone()))
        }
        if state.loading {
            return col().child(header).child(small("Checking runners…").p_3());
        }
        if let Some(exe) = state.target.as_ref().filter(|_| !page.fields.is_empty()) {
            if width > 390. {
                header = header
                    .child(
                        action("save-win", "Save", false)
                            .on_click(cx.listener(|s, _, w, cx| s.windows_submit(true, w, cx))),
                    )
                    .child(
                        action("run-win", "Run", true)
                            .on_click(cx.listener(|s, _, w, cx| s.windows_submit(false, w, cx))),
                    );
            }
            let game = self.steam.game(exe);
            let mut engines = vec![Engine::Auto, Engine::Wine, Engine::Umu, Engine::Ge];
            if game.is_some() {
                engines.push(Engine::Steam)
            }
            engines.extend(runs.proton.iter().cloned().map(Engine::Local));
            engines.push(Engine::Desktop);
            let auto = runs.auto(&self.steam, exe);
            let auto_name = if auto == Engine::Auto {
                "No runner".into()
            } else {
                auto.name()
            };
            body = body.child(section(format!(
                "{}  ·  Automatic uses {auto_name}",
                label(exe)
            )));
            let mut choices = row().flex_wrap().flex_shrink_0().gap_1();
            for (i, engine) in engines.into_iter().enumerate() {
                choices = choices.child(
                    action(("win-engine", i), engine.name(), engine == p.engine).on_click(
                        cx.listener(move |s, _, _, cx| {
                            s.tools.wine.profile.engine = engine.clone();
                            cx.notify()
                        }),
                    ),
                );
            }
            body = body.child(choices);
            if matches!(p.engine, Engine::Ge | Engine::Umu) {
                body = body.child(small(
                    "UMU can download Proton and the Steam runtime on first use.",
                ))
            }
            let effective = if p.engine == Engine::Auto {
                &auto
            } else {
                &p.engine
            };
            if *effective == Engine::Steam {
                body = body.child(small(
                    "Steam launches the registered game with its own compatibility settings.",
                ))
            } else if *effective != Engine::Desktop {
                let prefix = runner::prefix(&self.steam, exe, p);
                body = body
                    .child(section("Launch options"))
                    .child(
                        row()
                            .gap_2()
                            .flex_shrink_0()
                            .child(self.form_field(Windows, 0, "Prefix"))
                            .child(
                                glyph("open-prefix", "folder-open", "Browse resolved prefix")
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.reveal_path(prefix.clone(), true, w, cx)
                                    })),
                            ),
                    )
                    .child(
                        small(runner::prefix(&self.steam, exe, p).display().to_string())
                            .ml(dp(92.))
                            .text_ellipsis_start(),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .child(self.form_field(Windows, 1, "Arguments")),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .gap_2()
                            .flex_wrap()
                            .child(self.form_field(Windows, 2, "FPS limit"))
                            .child(self.form_field(Windows, 3, "Game ID")),
                    );
                let mut toggles = row().flex_shrink_0().flex_wrap().gap_x_3();
                for (i, (label, on)) in [
                    ("Separate prefix", p.isolated),
                    ("WineD3D", p.wine_d3d),
                    ("Disable Esync", p.no_esync),
                    ("Disable Fsync", p.no_fsync),
                    ("DXVK metrics", p.hud),
                    ("GameMode", p.gamemode),
                    ("Debug logs", p.logs),
                    ("Virtual desktop", p.virtual_desktop),
                ]
                .into_iter()
                .enumerate()
                {
                    if i == 7 && *effective != Engine::Wine {
                        continue;
                    }
                    toggles = toggles.child(form_toggle(("win-option", i), label, on).on_click(
                        cx.listener(move |s, _, _, cx| {
                            let p = &mut s.tools.wine.profile;
                            *match i {
                                0 => &mut p.isolated,
                                1 => &mut p.wine_d3d,
                                2 => &mut p.no_esync,
                                3 => &mut p.no_fsync,
                                4 => &mut p.hud,
                                5 => &mut p.gamemode,
                                6 => &mut p.logs,
                                _ => &mut p.virtual_desktop,
                            } = !on;
                            cx.notify()
                        }),
                    ));
                }
                body = body.child(toggles)
            }
            if width <= 390. {
                body = body.child(
                    row()
                        .child(
                            action("save-win", "Save", false)
                                .on_click(cx.listener(|s, _, w, cx| s.windows_submit(true, w, cx))),
                        )
                        .child(
                            action("run-win", "Run", true).on_click(
                                cx.listener(|s, _, w, cx| s.windows_submit(false, w, cx)),
                            ),
                        ),
                )
            }
        }
        body = body.child(section("Runners"));
        for (i, (label, package, path)) in [
            ("Wine", "wine", &runs.wine),
            ("UMU", "umu-launcher", &runs.umu),
        ]
        .into_iter()
        .enumerate()
        {
            body=body.child(row().h(dp(29.)).flex_shrink_0().gap_2()
                .child(icon(if path.is_some(){"check"}else{"minus"},15.,if path.is_some(){0x61b78d}else{palette().soft}))
                .child(div().min_w(dp(84.)).child(label))
                .child(small(path.as_ref().map_or("Not installed".into(),|p|p.display().to_string())).flex_1())
                .when(path.is_none(),|d|d.child(action(("install-runner",i),"Install…",false).on_click(cx.listener(move|s,_,_,cx|{
                    s.tools.wine.install=install(package);
                    if s.tools.wine.install.is_none(){s.tools.wine.status=format!("Install {package} with your distribution’s package manager.")}
                    cx.notify()
                })))));
        }
        if let Some(plan) = &state.install {
            let plan = plan.clone();
            body =
                body.child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(small(plan.line()).flex_1())
                        .child(
                            action("cancel-install", "Cancel", false).on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.tools.wine.install = None;
                                    cx.notify()
                                },
                            )),
                        )
                        .child(action("do-install", "Run in terminal", true).on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.tools.wine.install = None;
                                s.tool_command(plan.clone(), "Install runner", w, cx)
                            }),
                        )),
                )
        }
        if !runs.proton.is_empty() {
            body = body.child(small(
                runs.proton
                    .iter()
                    .map(|path| label(path))
                    .collect::<Vec<_>>()
                    .join("  ·  "),
            ))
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
        let filter = if path_from(&page.text).is_some() {
            String::new()
        } else {
            page.text.to_lowercase()
        };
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
                body = body.child(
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
                        .child(action(("profile", i), "Edit", false).on_click(cx.listener(
                            move |s, _, w, cx| s.windows_load(Some(path.clone()), w, cx),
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
            body = body.child(section(format!("Steam  ·  {}", games.len())));
            for (i, g) in games.into_iter().take(150).enumerate() {
                let path = g.directory.clone();
                let prefix = self.steam.prefix(g);
                let mut d = row()
                    .h(dp(31.))
                    .flex_shrink_0()
                    .gap_2()
                    .child(g.art.as_ref().map_or_else(
                        || place_icon("disc", 19.),
                        |art| img(art.clone()).size(dp(19.)).into_any_element(),
                    ))
                    .child(div().flex_1().truncate().child(g.name.clone()))
                    .child(small(g.id.to_string()))
                    .child(action(("game-prefix", i), "Prefix", false).on_click(
                        cx.listener(move |s, _, w, cx| s.reveal_path(prefix.clone(), true, w, cx)),
                    ))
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
                body = body.child(d)
            }
        }
        col()
            .child(header)
            .child(self.tool_scroll(Windows, body, cx))
    }
}
