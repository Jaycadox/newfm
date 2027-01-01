//! Program options live in the initiating window. The library search,
//! scroll offset and selected game are independent of the launch draft.
use super::*;
use crate::steam::Steam;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaunchPage {
    #[default]
    Launch,
    Compatibility,
    Prefixes,
    Runners,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Runtime {
    Wine,
    Umu,
}
impl Runtime {
    fn title(self) -> &'static str {
        match self {
            Self::Wine => "Wine",
            Self::Umu => "UMU",
        }
    }
    fn package(self) -> &'static str {
        match self {
            Self::Wine => "wine",
            Self::Umu => "umu-launcher",
        }
    }
    fn path(self, r: &Runtimes) -> Option<&Path> {
        match self {
            Self::Wine => r.wine.as_deref(),
            Self::Umu => r.umu.as_deref(),
        }
    }
    fn needed(
        runs: &Runtimes,
        engine: &Engine,
        steam: &Steam,
        path: &Path,
        profile: &Profile,
    ) -> Option<Self> {
        let runtime = match engine {
            Engine::Wine => Self::Wine,
            Engine::Umu | Engine::Ge => Self::Umu,
            Engine::Auto => {
                if steam.compat(&runs.prefix(steam, path, profile)).is_some()
                    || runs.game_like(steam, path)
                        && !runs.program.as_ref().is_some_and(|p| p.setup)
                {
                    Self::Umu
                } else {
                    Self::Wine
                }
            }
            _ => return None,
        };
        runtime.path(runs).is_none().then_some(runtime)
    }
}

pub(super) struct Environment {
    key: String,
    name: String,
    prefix: PathBuf,
    game: Option<PathBuf>,
}

impl Manager {
    pub(super) fn start(&mut self, path: Option<PathBuf>) {
        self.catalog = None;
        self.review = None;
        self.remove_proton = None;
        self.target = path;
        self.loading = true;
        self.profile = Profile::default();
        self.status.clear();
        self.ticket = Arc::new(());
        self.refresh = Arc::new(());
        self.selecting = Arc::new(());
        self.install = None;
        self.submitting = false;
        self.screen = LaunchPage::Launch;
        self.env_read = Arc::new(());
        self.env_loading = false;
        self.env_order.clear();
        self.environments.clear();
        self.env_pos = 0;
        self.runner_pos = 0;
        self.prefix_name = None;
        self.checked = None;
        self.forget = None;
    }
}
impl Browser {
    pub(in crate::ui::tools) fn close_windows_options(&mut self) {
        let state = &mut self.tools.wine;
        state.start(None);
        state.loading = false;
        Arc::make_mut(&mut state.detected).program = None;
        if let Some(p) = self.tools.pages.get_mut(&Windows) {
            p.fields.clear();
        }
    }
    pub(crate) fn update_windows_list(&mut self, cx: &mut Context<Self>) {
        if self.workspace.owner(Item::Tool(Windows)).is_some() {
            self.rebuild_library(cx)
        }
        self.match_prefix(cx);
        let v = &mut self.tools.wine;
        v.env_read = Arc::new(());
        v.env_loading = false;
        v.environments.clear();
        v.env_order.clear();
        if v.screen == LaunchPage::Prefixes {
            self.load_environments(cx)
        }
    }
    pub(super) fn match_prefix(&mut self, cx: &App) {
        if self.tools.wine.target.is_none() || !self.tools.pages.contains_key(&Windows) {
            return;
        }
        let prefix = self.form_value(Windows, 0, cx);
        self.tools.wine.prefix_name = self.steam.compat(Path::new(&prefix)).and_then(|pair| {
            self.steam
                .games
                .values()
                .find(|g| (g.library, g.id) == pair)
                .map(|g| g.name.clone())
        });
    }
    fn load_environments(&mut self, cx: &mut Context<Self>) {
        let v = &mut self.tools.wine;
        if v.env_loading || !v.environments.is_empty() {
            return;
        }
        v.env_loading = true;
        let runs = v.detected.clone();
        let steam = self.steam.clone();
        let ticket = Arc::downgrade(&v.env_read);
        let job = cx.background_executor().spawn(async move {
            let mut entries = Vec::with_capacity(steam.games.len() + runs.prefixes.len());
            for prefix in &runs.prefixes {
                entries.push(Environment {
                    name: label(prefix),
                    prefix: prefix.clone(),
                    game: None,
                    key: prefix.to_string_lossy().to_lowercase(),
                });
            }
            for g in steam.games.values() {
                entries.push(Environment {
                    name: g.name.clone(),
                    prefix: steam.prefix(g),
                    game: Some(g.directory.clone()),
                    key: format!("{} {}", g.name.to_lowercase(), g.id),
                });
            }
            entries.sort_by_cached_key(|e| {
                (
                    e.game.is_some() && !runs.steam_prefixes.contains_key(&e.prefix),
                    e.name.to_lowercase(),
                )
            });
            entries
        });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let state = &mut s.tools.wine;
                state.env_loading = false;
                state.environments = result;
                s.filter_environments(cx);
                cx.notify()
            });
        })
        .detach();
    }
    pub(super) fn filter_environments(&mut self, cx: &App) {
        let query = self.form_value(Windows, 6, cx).trim().to_lowercase();
        let v = &mut self.tools.wine;
        v.env_order.clear();
        v.env_order.extend(
            v.environments
                .iter()
                .enumerate()
                .filter_map(|(i, e)| (query.is_empty() || e.key.contains(&query)).then_some(i)),
        );
        v.env_pos = 0;
        v.env_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }
    pub(super) fn launch_page(
        &mut self,
        screen: LaunchPage,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tools.wine.screen = screen;
        self.tools.pages[&Windows]
            .body
            .set_offset(Default::default());
        self.motion.stop();
        if screen == LaunchPage::Runners {
            let current = &self.tools.wine.profile.engine;
            self.tools.wine.runner_pos = self
                .runner_options()
                .iter()
                .position(|e| e == current)
                .unwrap_or(0);
        }
        if screen == LaunchPage::Prefixes {
            self.load_environments(cx);
            self.tools.pages[&Windows].fields[6].update(cx, |i, cx| {
                i.focus(w, cx);
                i.select_all(w, cx);
            })
        } else {
            self.focus.focus(w, cx);
        }
        cx.notify();
    }
    fn chosen_runner(&self, cx: &App) -> Option<(Profile, Engine, Option<Runtime>)> {
        let state = &self.tools.wine;
        let exe = state.target.as_deref()?;
        let mut p = state.profile.clone();
        p.prefix = self.form_value(Windows, 0, cx);
        let engine = if p.engine == Engine::Auto {
            state.detected.auto(&self.steam, exe, &p)
        } else {
            p.engine.clone()
        };
        let needed = Runtime::needed(&state.detected, &engine, &self.steam, exe, &p);
        Some((p, engine, needed))
    }
    fn request_runtime(&mut self, runtime: Runtime, cx: &mut Context<Self>) {
        if self.tools.downloads.current(Windows).is_some() {
            return;
        }
        let state = &mut self.tools.wine;
        state.install = None;
        state.selecting = Arc::new(());
        let ticket = Arc::downgrade(&state.selecting);
        let task = cx
            .background_executor()
            .spawn(async move { install(runtime.package()) });
        cx.spawn(async move |view, cx| {
            let plan = task.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let state = &mut s.tools.wine;
                match plan {
                    Ok(plan) => state.install = Some((runtime.title(), plan)),
                    Err(e) => state.status = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach();
    }
    pub(super) fn install_review(&self, cx: &Context<Self>) -> Option<Div> {
        let (name, _) = self.tools.wine.install.as_ref()?;
        Some(command_review(
            format!("Install {name} from your distribution?"),
            |s, cx| {
                s.tools.wine.install = None;
                cx.notify()
            },
            |s, _, cx| {
                if let Some((name, plan)) = s.tools.wine.install.take() {
                    s.tools.wine.status.clear();
                    s.run_reviewed(Windows, format!("Install {name}"), plan, cx)
                }
            },
            cx,
        ))
    }
    pub(super) fn runtime_line(&self, cx: &Context<Self>) -> Div {
        let state = &self.tools.wine;
        let mut line = row().gap_1().flex_shrink_0();
        for r in [Runtime::Wine, Runtime::Umu] {
            let path = r.path(&state.detected);
            let ready = path.is_some();
            let tip = path
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| format!("Install {}…", r.title()));
            line = line.child(
                row()
                    .id(("runner-state", r as usize))
                    .gap_1()
                    .h(dp(24.))
                    .px_1()
                    .rounded(dp(4.))
                    .child(icon(
                        if ready { "check" } else { "download" },
                        14.,
                        if ready { 0x61bd8b } else { palette().soft },
                    ))
                    .child(small(r.title()))
                    .when(!ready && !state.loading, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(rgb(palette().hover)))
                            .on_activate(cx.listener(move |s, _, _, cx| s.request_runtime(r, cx)))
                    })
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                    }),
            );
        }
        line
    }
    pub(in crate::ui::tools) fn launch_key(
        &mut self,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tools.wine.catalog.is_some() || self.tools.wine.review.is_some() {
            return self.review_key(key, ctrl, w, cx);
        }
        let state = &mut self.tools.wine;
        match key {
            "escape" if state.install.is_some() => {
                state.install = None;
                cx.notify()
            }
            "escape" if state.screen != LaunchPage::Launch => {
                self.launch_page(LaunchPage::Launch, w, cx)
            }
            "f5" => self.windows_refresh(None, cx),
            "enter"
                if state.install.is_some()
                    || state.loading
                    || state.submitting
                    || state.detected.program.is_none() => {}
            "up" | "down" if state.screen == LaunchPage::Prefixes => {
                state.env_pos = if key == "up" {
                    state.env_pos.saturating_sub(1)
                } else {
                    (state.env_pos + 1).min(state.env_order.len().saturating_sub(1))
                };
                state
                    .env_scroll
                    .scroll_to_item(state.env_pos, ScrollStrategy::Nearest);
                cx.notify()
            }
            "enter" if state.screen == LaunchPage::Prefixes => {
                if let Some(e) = state
                    .env_order
                    .get(state.env_pos)
                    .and_then(|&i| state.environments.get(i))
                {
                    let prefix = e.prefix.clone();
                    if e.game.is_some() && !state.detected.steam_prefixes.contains_key(&prefix) {
                        self.check_steam_prefix(prefix, cx)
                    } else {
                        self.assign_prefix(&prefix, w, cx)
                    }
                }
            }
            "up" | "down" if state.screen == LaunchPage::Runners => {
                let pos = state.runner_pos;
                let pos = if key == "up" {
                    pos.saturating_sub(1)
                } else {
                    (pos + 1).min(self.runner_options().len() - 1)
                };
                self.tools.wine.runner_pos = pos;
                let offset = -dp(31. * pos.saturating_sub(3) as f32);
                self.tools.pages[&Windows]
                    .body
                    .set_offset(point(px(0.), offset));
                cx.notify()
            }
            "enter" if state.screen == LaunchPage::Runners => {
                if let Some(e) = self.runner_options().get(self.tools.wine.runner_pos) {
                    self.tools.wine.profile.engine = e.clone();
                    self.tools.wine.status.clear();
                }
                self.launch_page(LaunchPage::Launch, w, cx)
            }
            "s" if ctrl => self.windows_submit(true, w, cx),
            "enter" => {
                if let Some((_, _, Some(r))) = self.chosen_runner(cx) {
                    self.request_runtime(r, cx)
                } else {
                    self.windows_submit(false, w, cx)
                }
            }
            _ => return false,
        }
        true
    }
}

impl Browser {
    pub(in crate::ui::tools) fn launch_height(&self, room: f32) -> f32 {
        if self.tools.wine.catalog.is_some() {
            return 448.;
        }
        if self.tools.wine.review.is_some() {
            return self.review_height(room);
        }
        if room < 470. { 430. } else { 344. }
    }
    pub(in crate::ui::tools) fn launch_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.tools.wine;
        if state.catalog.is_some() {
            return self.proton_panel(width, cx);
        }
        if state.review.is_some() {
            return self.review_panel(width, cx);
        }
        let Some(path) = state.target.as_deref() else {
            return col();
        };
        let full = path.display().to_string();
        let entry = Entry::draft(path.parent().unwrap_or(Path::new("/")), &label(path), false);
        let mut head = bar()
            .gap_2()
            .h(dp(40.))
            .child(self.file_icon(&entry, 19.))
            .child(
                div()
                    .id("launch-name")
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label(path))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                    }),
            );
        if let Some(file) = &state.detected.program
            && !state.loading
            && width > 415.
        {
            head = head.child(small(format!("{} {}", file.architecture, file.kind)));
        }
        head = head
            .child(
                glyph(
                    "program-choose",
                    "folder-open",
                    "Choose another program    Ctrl+O",
                )
                .on_activate(cx.listener(|s, _, w, cx| s.choose_input(Windows, w, cx))),
            )
            .child(self.sheet_close(Windows, cx));
        let mut root = col().child(head);
        if state.loading || self.tools.pages[&Windows].fields.len() < 7 {
            return root;
        }
        let (p, effective, needed) = self.chosen_runner(cx).unwrap();
        let external = matches!(effective, Engine::Steam | Engine::Desktop);
        let mut tabs = bar().h(dp(33.)).py_0().items_end();
        for (page, title) in [
            (LaunchPage::Launch, "Launch"),
            (LaunchPage::Compatibility, "Compatibility"),
            (LaunchPage::Prefixes, "Prefixes"),
        ] {
            let active = state.screen == page
                || page == LaunchPage::Launch && state.screen == LaunchPage::Runners;
            let tab = view_tab(("launch-page", page as usize), title, "", active);
            let locked = external && page == LaunchPage::Compatibility;
            tabs = tabs.child(if locked {
                tab.opacity(0.44).cursor_default()
            } else {
                tab.on_activate(cx.listener(move |s, _, w, cx| s.launch_page(page, w, cx)))
            });
        }
        if width > 483. {
            tabs = tabs
                .child(div().flex_1())
                .child(self.runtime_line(cx).mb(dp(3.)));
        }
        root = root.child(tabs);
        let mut body = col().px_3().py_2().gap_2();
        let prefix = state.detected.prefix(&self.steam, path, &p);
        match state.screen {
            LaunchPage::Runners => body = body.child(self.runner_choices(path, &p, cx)),
            LaunchPage::Prefixes => {}
            LaunchPage::Compatibility => {
                body = body
                    .child(
                        row()
                            .gap_2()
                            .flex_shrink_0()
                            .child(self.form_field(Windows, 2, "FPS limit"))
                            .child(self.form_field(Windows, 3, "Game ID")),
                    )
                    .child(self.advanced_windows(&p, &effective, cx))
                    .child(self.compatibility_switches(&p, &effective, cx));
            }
            LaunchPage::Launch => {
                let automatic = p.engine == Engine::Auto;
                let engine_label = if automatic {
                    match needed {
                        Some(missing) => format!("Auto ({})", missing.title()),
                        None => format!("Auto ({})", effective.name()),
                    }
                } else {
                    p.engine.name()
                };
                body = body.child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(small("Runner").min_w(dp(83.)))
                        .child(
                            row()
                                .id("win-engines")
                                .min_w_0()
                                .flex_1()
                                .h(dp(29.))
                                .px_2()
                                .rounded(dp(4.))
                                .border_1()
                                .border_color(rgb(palette().line))
                                .bg(rgb(palette().bar))
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(palette().hover)))
                                .child(div().flex_1().truncate().child(engine_label))
                                .when(needed.is_some(), |d| d.child(small("Not installed").mr_2()))
                                .child(icon("chevron-down", 15., palette().soft))
                                .on_activate(cx.listener(|s, _, w, cx| {
                                    s.launch_page(LaunchPage::Runners, w, cx)
                                })),
                        ),
                );
                if external {
                    if effective == Engine::Steam {
                        let game = path.to_path_buf();
                        body = body.child(
                            row()
                                .gap_2()
                                .child(
                                    action("edit-steam", "Steam launch options…", true)
                                        .on_activate(cx.listener(move |s, _, w, cx| {
                                            s.steam_options(game.clone(), w, cx)
                                        })),
                                )
                                .child(
                                    action("choose-proton", "Proton builds…", false).on_activate(
                                        cx.listener(|s, _, w, cx| s.manage_proton(w, cx)),
                                    ),
                                ),
                        );
                    } else {
                        body = body.child(small("Opens with your desktop’s default application."));
                    }
                } else {
                    let folder = prefix.clone();
                    let shown = if let Some(name) = state.prefix_name.as_ref() {
                        name.clone()
                    } else if p.prefix.is_empty() {
                        format!("Auto ({})", label(&prefix))
                    } else {
                        prefix.display().to_string()
                    };
                    let tip = prefix.display().to_string();
                    let mut choose = row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(small("Prefix").min_w(dp(83.)))
                        .child(
                            row()
                                .id("win-prefixes")
                                .flex_1()
                                .min_w_0()
                                .px_2()
                                .h(dp(29.))
                                .border_1()
                                .border_color(rgb(palette().line))
                                .rounded(dp(4.))
                                .bg(rgb(palette().bar))
                                .cursor_pointer()
                                .hover(|d| d.bg(rgb(palette().hover)))
                                .child(div().flex_1().truncate().text_ellipsis_start().child(shown))
                                .child(icon("chevron-right", 14., palette().soft))
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                                })
                                .on_activate(cx.listener(|s, _, w, cx| {
                                    s.launch_page(LaunchPage::Prefixes, w, cx)
                                })),
                        );
                    if !p.prefix.is_empty() {
                        choose = choose.child(
                            glyph("win-auto-prefix", "x", "Use the automatic prefix").on_activate(
                                cx.listener(|s, _, w, cx| s.assign_prefix(Path::new(""), w, cx)),
                            ),
                        );
                    }
                    body = body
                        .child(
                            choose.child(
                                glyph("pick-prefix", "folder-open", "Choose a prefix folder")
                                    .on_activate(cx.listener(|s, _, w, cx| {
                                        s.pick_field(Pick::Folder(Windows, 0), w, cx)
                                    })),
                            ),
                        )
                        .child(row().flex_shrink_0().child(self.form_field(
                            Windows,
                            1,
                            "Arguments",
                        )));
                    let mut settings = row().flex_wrap().gap_2().flex_shrink_0();
                    if p.prefix.is_empty() {
                        settings = settings.child(
                            form_toggle("wine-isolated", "Separate prefix", p.isolated)
                                .on_activate(cx.listener(|s, _, _, cx| {
                                    let v = &mut s.tools.wine.profile;
                                    v.isolated = !v.isolated;
                                    cx.notify()
                                })),
                        );
                    }
                    let has_prefix = state.detected.prefixes.contains(&prefix)
                        || state.detected.steam_prefixes.contains_key(&prefix);
                    if has_prefix {
                        settings = settings.child(
                            action("open-prefix", "Open prefix", false).on_activate(cx.listener(
                                move |s, _, w, cx| {
                                    s.end_sheet(w, cx);
                                    s.reveal_path(folder.clone(), true, w, cx)
                                },
                            )),
                        );
                    }
                    if let Some((_, id)) = self.steam.compat(&prefix) {
                        let warning = effective == Engine::Wine;
                        settings = settings.child(
                            small(if warning {
                                format!("Wine may change Steam prefix {id}")
                            } else {
                                format!("Steam app {id}")
                            })
                            .when(warning, |d| d.text_color(rgb(0xe2ac65))),
                        );
                    }
                    body = body.child(settings);
                }
            }
        }
        if state.screen == LaunchPage::Prefixes {
            root = root.child(self.prefix_list(width, cx));
        } else {
            root = root.child(self.tool_scroll(Windows, body, cx));
        }
        if let Some(review) = self.install_review(cx) {
            return root.child(review);
        }
        let installing = self.tools.downloads.current(Windows).is_some();
        let mut footer = row()
            .h(dp(43.))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .border_t_1()
            .border_color(rgb(palette().line));
        if let Some(job) = self.job_link(Windows, cx) {
            footer = footer.child(job)
        } else {
            let note = if !state.status.is_empty() {
                state.status.clone()
            } else if needed.is_none() && matches!(effective, Engine::Umu | Engine::Ge) {
                "First launch may download Proton".to_string()
            } else {
                String::new()
            };
            footer = footer.child(
                small(note.clone())
                    .id("launch-note")
                    .min_w_0()
                    .truncate()
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(note.clone()).build(w, cx)
                    }),
            );
        }
        let enabled = state.detected.program.is_some()
            && !state.submitting
            && !(installing && needed.is_some());
        footer = footer
            .child(div().flex_1())
            .child(
                action("save-win", "Save profile", false)
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Save for this program    Ctrl+S")
                            .build(w, cx)
                    })
                    .on_activate(cx.listener(|s, _, w, cx| s.windows_submit(true, w, cx))),
            )
            .child(
                primary_button(
                    "run-win",
                    needed.map_or_else(|| "Run".to_string(), |r| format!("Install {}…", r.title())),
                    enabled,
                )
                .when(enabled, |d| {
                    d.on_activate(cx.listener(move |s, _, w, cx| {
                        if let Some(runtime) = needed {
                            s.request_runtime(runtime, cx)
                        } else {
                            s.windows_submit(false, w, cx)
                        }
                    }))
                }),
            );
        root.child(footer)
    }
}

impl Browser {
    fn runner_options(&self) -> Vec<Engine> {
        let runs = &self.tools.wine.detected;
        let Some(exe) = self.tools.wine.target.as_deref() else {
            return vec![Engine::Auto];
        };
        let mut choices = vec![Engine::Auto, Engine::Wine, Engine::Umu, Engine::Ge];
        if self.steam.game(exe).is_some() {
            choices.push(Engine::Steam)
        }
        choices.extend(runs.proton.iter().cloned().map(Engine::Local));
        choices.push(Engine::Desktop);
        choices
    }
    fn runner_choices(&self, exe: &Path, p: &Profile, cx: &Context<Self>) -> Div {
        let runs = &self.tools.wine.detected;
        let choices = self.runner_options();
        let mut list = col().gap_0().flex_shrink_0();
        for (i, engine) in choices.into_iter().enumerate() {
            let note = match &engine {
                Engine::Auto => "Choose for this program".to_string(),
                Engine::Wine => "Windows applications and utilities".into(),
                Engine::Umu => "Proton for non-Steam games".into(),
                Engine::Ge => "Proton with community patches".into(),
                Engine::Steam => "Open the registered game".into(),
                Engine::Desktop => "Use the default application".into(),
                Engine::Local(dir) => dir.display().to_string(),
            };
            let needed = (engine != Engine::Auto)
                .then(|| Runtime::needed(runs, &engine, &self.steam, exe, p))
                .flatten();
            let selected = p.engine == engine;
            list = list.child(
                row()
                    .id(("win-engine", i))
                    .h(dp(31.))
                    .px_2()
                    .gap_2()
                    .cursor_pointer()
                    .rounded(dp(4.))
                    .when(i == self.tools.wine.runner_pos, |d| d.bg(self.tint()))
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(icon("check", 14., self.accent()).when(!selected, |d| d.opacity(0.)))
                    .child(div().w(dp(160.)).truncate().child(engine.name()))
                    .child(small(note).flex_1().text_ellipsis_start())
                    .when_some(needed, |d, r| {
                        d.child(small(format!("Needs {}", r.title())))
                    })
                    .on_activate(cx.listener(move |s, _, w, cx| {
                        s.tools.wine.profile.engine = engine.clone();
                        s.tools.wine.status.clear();
                        s.launch_page(LaunchPage::Launch, w, cx)
                    })),
            );
        }
        list.child(
            action("more-proton", "Manage Proton builds…", false)
                .on_activate(cx.listener(|s, _, w, cx| s.manage_proton(w, cx))),
        )
    }
    fn compatibility_switches(&self, p: &Profile, effective: &Engine, cx: &Context<Self>) -> Div {
        let mut toggles = row().flex_shrink_0().flex_wrap();
        for (i, (title, on)) in [
            ("WineD3D", p.wine_d3d),
            ("Disable Esync", p.no_esync),
            ("Disable Fsync", p.no_fsync),
            ("DXVK metrics", p.hud),
            ("GameMode", p.gamemode),
            ("Debug logs", p.logs),
            ("Virtual desktop", p.virtual_desktop),
            ("English locale", p.english),
            ("MangoHud", p.mango),
            ("Disable NVAPI", p.no_nvapi),
        ]
        .into_iter()
        .enumerate()
        {
            if i == 6 && *effective != Engine::Wine {
                continue;
            }
            toggles = toggles.child(
                form_toggle(("win-option", i), title, on)
                    .w(dp(148.))
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        let p = &mut s.tools.wine.profile;
                        *match i {
                            0 => &mut p.wine_d3d,
                            1 => &mut p.no_esync,
                            2 => &mut p.no_fsync,
                            3 => &mut p.hud,
                            4 => &mut p.gamemode,
                            5 => &mut p.logs,
                            6 => &mut p.virtual_desktop,
                            7 => &mut p.english,
                            8 => &mut p.mango,
                            _ => &mut p.no_nvapi,
                        } = !on;
                        cx.notify()
                    })),
            );
        }
        for (i, loader) in p.dlls.iter().enumerate() {
            let name = loader.clone();
            toggles = toggles.child(
                action(("remove-dll", i), format!("{name}.dll  ×"), true)
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new(
                            "Remove this override. Save the profile to keep the change.",
                        )
                        .build(w, cx)
                    })
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        s.tools.wine.profile.dlls.retain(|n| n != &name);
                        cx.notify();
                    })),
            )
        }
        toggles
    }
}

impl Browser {
    fn prefix_list(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.wine;
        let filter = &self.tools.pages[&Windows].fields[6];
        let header = bar().child(panel_input(filter)).child(
            glyph("choose-environment", "folder-open", "Choose prefix folder").on_activate(
                cx.listener(|s, _, w, cx| s.pick_field(Pick::Folder(Windows, 0), w, cx)),
            ),
        );
        let mut view = col().min_h_0().flex_1().child(header);
        if v.env_loading {
            return view;
        }
        if v.env_order.is_empty() {
            return view.child(empty_note("No matching prefixes or games"));
        }
        let handle = &v.env_scroll;
        let browser = cx.weak_entity();
        let list = uniform_list("win-prefix-list", v.env_order.len(), move |range, _, cx| {
            browser
                .update(cx, |s, cx| {
                    range
                        .filter_map(|i| s.prefix_row(i, width, cx))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .track_scroll(handle)
        .size_full();
        view = view.child(
            div()
                .relative()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .child(self.list_view(Surface::Picker, handle, list, cx))
                .child(Scrollbar::vertical(handle).id("win-prefix-scroll")),
        );
        view
    }
    fn prefix_row(&self, i: usize, width: f32, cx: &Context<Self>) -> Option<AnyElement> {
        let state = &self.tools.wine;
        let env = state.environments.get(*state.env_order.get(i)?)?;
        let prefix = env.prefix.clone();
        let game = env
            .game
            .as_ref()
            .and_then(|path| self.steam.games.get(path));
        let runtime = state.detected.steam_prefixes.get(&prefix);
        let ready = game.is_none() || runtime.is_some();
        let checked = state.checked.as_ref() == Some(&prefix);
        let mut d = row()
            .id(("environment", i))
            .w(dp(width - 2.))
            .h(dp(32.))
            .px_2()
            .gap_2()
            .overflow_hidden()
            .cursor_pointer()
            .when(i == state.env_pos, |d| d.bg(self.tint()))
            .hover(|d| d.bg(rgb(palette().hover)));
        if let Some(g) = game {
            d = d.child(self.steam.icon(g, 18.))
        } else {
            d = d.child(icon("folder", 18., 0xe3b55d))
        }
        let identity = prefix.display().to_string();
        d = d
            .child(div().min_w_0().flex_1().truncate().child(env.name.clone()))
            .tooltip(move |w, cx| {
                gpui::component::tooltip::Tooltip::new(identity.clone()).build(w, cx)
            });
        if ready {
            if width > 485. {
                let version = runtime
                    .and_then(Option::as_ref)
                    .map(|v| label(v))
                    .unwrap_or_else(|| {
                        if game.is_some() {
                            "Steam".to_string()
                        } else {
                            "Wine".to_string()
                        }
                    });
                d = d.child(small(version).max_w(dp(136.)).truncate());
            }
            if width > 408. && (game.is_some() || state.detected.wine.is_some()) {
                for (title, exe) in [("Configure", "winecfg"), ("Programs", "uninstaller")] {
                    let target = prefix.clone();
                    let steam = game.is_some();
                    d = d.child(action((exe, i), title, false).on_activate(cx.listener(
                        move |s, _, w, cx| {
                            cx.stop_propagation();
                            if steam {
                                s.prefix_tool(target.clone(), exe, w, cx)
                            } else {
                                s.wine_helper(&target, exe, w, cx)
                            }
                        },
                    )));
                }
            }
            let chosen = prefix.clone();
            let selected = chosen == Path::new(&self.form_value(Windows, 0, cx));
            d = d.child(
                action(
                    ("win-use", i),
                    if selected { "Selected" } else { "Use" },
                    true,
                )
                .on_activate(cx.listener(move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.assign_prefix(&chosen, w, cx)
                })),
            );
        } else {
            if checked {
                d = d.child(small("Start the game with Proton first"))
            }
            d = d.child(action(("win-check", i), "Check folder", false));
        }
        Some(
            d.on_activate(cx.listener(move |s, _, w, cx| {
                if ready {
                    s.assign_prefix(&prefix, w, cx)
                } else {
                    s.check_steam_prefix(prefix.clone(), cx)
                }
            }))
            .into_any_element(),
        )
    }
    pub(super) fn wine_helper(
        &mut self,
        prefix: &Path,
        exe: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bin) = self.tools.wine.detected.wine.clone() else {
            return;
        };
        let mut plan = Plan::new(bin);
        plan.arg(exe);
        plan.env.insert("WINEPREFIX".into(), prefix.into());
        self.launch_plan(plan, exe.into(), self.settings.program_terminal, w, cx)
    }
}
