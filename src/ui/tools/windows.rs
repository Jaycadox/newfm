use super::*;
use crate::runner::{self, Engine, Gpu, Plan, Profile, Runtimes, Store, WineArch};
use std::path::Path;
#[derive(Default)]
pub(super) struct Manager {
    target: Option<PathBuf>,
    detected: Runtimes,
    profile: Profile,
    ticket: Arc<()>,
    status: String,
    loading: bool,
    install: Option<Plan>,
    advanced: bool,
    refresh: Arc<()>,
    forget: Option<PathBuf>,
    prefix_details: Option<PathBuf>,
    checked: Option<PathBuf>,
    pub(super) games_page: usize,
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
        .with_context(|| format!("Install {package} with your distribution’s package manager."))?;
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
        if self.tools.wine.target.is_none() {
            self.refresh_steam(cx);
        }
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
                            ("Automatic", &p.game_id),
                            ("Program folder", &p.cwd),
                            ("1280x800", &p.resolution),
                        ],
                        w,
                        cx,
                    );
                    cx.subscribe(&s.tools.pages[&Windows].fields[0], |s, field, ev, cx| {
                        if matches!(ev, EditEvent::Change) {
                            if !field.read(cx).value().is_empty() {
                                s.tools.wine.profile.isolated = false;
                            }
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
    fn assign_prefix(&mut self, prefix: &Path, w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.tools.wine.target.clone() else {
            return;
        };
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
        self.set_tool_input(Windows, target.display().to_string(), w, cx);
        let page = &self.tools.pages[&Windows];
        page.fields[0].update(cx, |i, cx| i.set_value(text.to_owned(), w, cx));
        page.body.set_offset(Default::default());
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
                .on_click(cx.listener(|s, _, _, cx| s.windows_refresh(None, cx))),
            );
        let mut body = col().px_3().py_2().gap_1();
        let installing = self.dock.sessions.values().any(|sh| sh.installing());
        for shell in self.dock.sessions.values() {
            if let Some(stage) = shell.stage() {
                let title = shell
                    .program
                    .as_ref()
                    .map(|path| label(path))
                    .unwrap_or_default();
                body = body.child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(icon("download", 16., self.accent()))
                        .child(div().truncate().child(title))
                        .child(small(stage.to_string()))
                        .when_some(stage.percent, |d, pct| {
                            d.child(div().flex_1().child(meter(
                                pct as f32 / 100.,
                                self.accent(),
                                4.,
                            )))
                        }),
                );
            }
        }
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
            let mut live = p.clone();
            live.prefix = self.form_value(Windows, 0, cx);
            let p = &live;
            let mut engines = vec![Engine::Auto, Engine::Wine, Engine::Umu, Engine::Ge];
            if game.is_some() {
                engines.push(Engine::Steam)
            }
            engines.extend(runs.proton.iter().cloned().map(Engine::Local));
            engines.push(Engine::Desktop);
            let auto = runs.auto(&self.steam, exe, p);
            let auto_name = if auto == Engine::Auto {
                "No runner".into()
            } else {
                auto.name()
            };
            body = body.child(section(format!(
                "{}{}  ·  Automatic uses {auto_name}",
                label(exe),
                runs.program.as_ref().map_or(String::new(), |p| format!(
                    "  ·  {} {}",
                    p.architecture, p.kind
                ))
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
            let effective = if p.engine == Engine::Auto {
                &auto
            } else {
                &p.engine
            };
            if matches!(effective, Engine::Ge | Engine::Umu)
                || matches!(effective, Engine::Local(_)) && runs.umu.is_some()
            {
                body = body.child(small(
                    "UMU can download Proton and the Steam runtime on first use.",
                ))
            }
            if *effective == Engine::Steam {
                body = body.child(small(
                    "Steam launches the registered game with its own compatibility settings.",
                ))
            } else if *effective != Engine::Desktop {
                let prefix = runs.prefix(&self.steam, exe, p);
                let resolved =
                    (prefix != Path::new(&p.prefix)).then(|| prefix.display().to_string());
                if let Some((_, id)) = self.steam.compat(&prefix) {
                    let hint = if *effective == Engine::Wine {
                        "System Wine may change this Proton prefix"
                    } else if *effective == Engine::Auto {
                        "Install UMU or select an installed Proton build"
                    } else {
                        "Uses this game’s Windows environment"
                    };
                    body = body.child(small(format!("Steam {id}  ·  {hint}")));
                }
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
                    .when_some(resolved, |d, path| {
                        d.child(small(path).ml(dp(92.)).text_ellipsis_start())
                    })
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
                    if i == 7 && *effective != Engine::Wine || i == 0 && !p.prefix.is_empty() {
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
                body = body
                    .child(toggles)
                    .child(row().gap_2().flex_shrink_0().child(
                        action("wine-advanced", "Advanced", state.advanced).on_click(cx.listener(
                            |s, _, _, cx| {
                                s.tools.wine.advanced = !s.tools.wine.advanced;
                                cx.notify()
                            },
                        )),
                    ));
                if state.advanced {
                    body = body.child(self.advanced_windows(p, effective, cx))
                }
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
            let status = if path.is_some() {
                icon("check", 15., 0x61b78d)
            } else {
                icon("minus", 15., palette().soft)
            };
            let description = path
                .as_ref()
                .map_or("Not installed".into(), |p| p.display().to_string());
            let mut entry = row()
                .h(dp(29.))
                .flex_shrink_0()
                .gap_2()
                .child(status)
                .child(div().min_w(dp(84.)).child(label))
                .child(small(description).flex_1().text_ellipsis_start());
            if path.is_none() && !installing {
                entry = entry.child(action(("install-runner", i), "Install…", false).on_click(
                    cx.listener(move |s, _, _, cx| {
                        let ticket = Arc::downgrade(&s.tools.wine.ticket);
                        let task = cx
                            .background_executor()
                            .spawn(async move { install(package) });
                        cx.spawn(async move |view, cx| {
                            let plan = task.await;
                            let _ = view.update(cx, |s, cx| {
                                if ticket.strong_count() == 0 {
                                    return;
                                }
                                match plan {
                                    Ok(plan) => s.tools.wine.install = Some(plan),
                                    Err(e) => {
                                        s.tools.wine.install = None;
                                        s.tools.wine.status = format!("{e:#}")
                                    }
                                }
                                cx.notify()
                            });
                        })
                        .detach()
                    }),
                ));
            }
            body = body.child(entry);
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
                                s.tools.wine.status.clear();
                                s.run_reviewed(Windows, plan.clone(), w, cx)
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
                if state.target.is_some() && !page.fields.is_empty() {
                    let chosen = prefix.clone();
                    let selected = chosen == Path::new(&self.form_value(Windows, 0, cx));
                    d = d.child(
                        action(("use-prefix", i), "Use", selected).on_click(cx.listener(
                            move |s, _, w, cx| {
                                s.assign_prefix(&chosen, w, cx);
                            },
                        )),
                    );
                }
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
                if visible.is_some() && state.target.is_some() && !page.fields.is_empty() {
                    let chosen = prefix.clone();
                    let selected = chosen == Path::new(&self.form_value(Windows, 0, cx));
                    d =
                        d.child(action(("game-use", i), "Use", selected).on_click(
                            cx.listener(move |s, _, w, cx| s.assign_prefix(&chosen, w, cx)),
                        ));
                }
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
        panel = panel.child(row().child(self.form_field(Windows, 4, "Start in")));
        let mut toggles = row().flex_wrap().gap_x_3();
        for (i, (label, on)) in [
            ("English locale", p.english),
            ("MangoHud", p.mango),
            ("Disable NVAPI", p.no_nvapi),
        ]
        .into_iter()
        .enumerate()
        {
            toggles = toggles.child(form_toggle(("win-advanced", i), label, on).on_click(
                cx.listener(move |s, _, _, cx| {
                    let p = &mut s.tools.wine.profile;
                    *match i {
                        0 => &mut p.english,
                        1 => &mut p.mango,
                        _ => &mut p.no_nvapi,
                    } = !on;
                    cx.notify()
                }),
            ))
        }
        panel.child(toggles)
    }
}
