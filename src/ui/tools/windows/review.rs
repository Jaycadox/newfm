//! Steam launch options and Wine DLL review. Nothing is written on selection.
//! The target and proposed command remain visible until the explicit save.
use super::*;
use crate::{
    runner::{
        manage::{Job, Loader, Target},
        overrides::{self, Candidate},
    },
    steam::{self, Steam, settings::Options},
};
use anyhow::{Context as _, Result, ensure};

struct Details {
    file: Option<Candidate>,
    nearby: Vec<PathBuf>,
    target: Option<Target>,
    steam: Option<Options>,
    steam_error: Option<String>,
}
fn load(path: &Path, exe: Option<&Path>, is_dll: bool, cached: &Steam) -> Result<Details> {
    let file = is_dll.then(|| Candidate::inspect(path)).transpose()?;
    let nearby = file.as_ref().map_or_else(Vec::new, Candidate::nearby);
    let selected = exe.or_else(|| nearby.first().map(PathBuf::as_path));
    let target = selected
        .zip(file.as_ref())
        .map(|(p, c)| Target::load(c, p))
        .transpose()?;
    let where_to = selected.unwrap_or(path);
    let extra;
    let game_for = |s: &Steam| {
        s.game(where_to).cloned().or_else(|| {
            let (lib, id) = where_to.ancestors().find_map(|a| s.compat(a))?;
            s.installed_game(lib, id)
        })
    };
    let steam = if game_for(cached).is_none() {
        extra = steam::discover(&[where_to.to_owned()], false);
        &extra
    } else {
        cached
    };
    // A saved direct runner remains a direct profile even if its EXE
    // happens to live under a Steam library.
    let direct = target.as_ref().is_some_and(|t| match t.profile.engine {
        Engine::Steam => false,
        Engine::Auto => t.profile.isolated || !t.profile.prefix.is_empty(),
        _ => true,
    });
    let game = if direct { None } else { game_for(steam) };
    let mut steam_error = None;
    if !is_dll {
        ensure!(
            game.is_some(),
            "This game is no longer registered with Steam"
        )
    }
    let options = game
        .map(|game| {
            let runs = Runtimes::detect(steam, None);
            Options::load(steam, &game, &runs.proton)
        })
        .transpose()
        .or_else(|e| -> Result<_> {
            if !is_dll {
                return Err(e);
            }
            steam_error = Some(format!("{e:#}"));
            Ok(None)
        })?;
    Ok(Details {
        file,
        nearby,
        target,
        steam: options,
        steam_error,
    })
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Programs,
    Accounts,
    Proton,
}
pub(super) struct Review {
    path: PathBuf,
    is_dll: bool,
    ticket: Arc<()>,
    details: Option<Details>,
    account: usize,
    runner: Option<String>,
    field: Option<Entity<InputState>>,
    list: Option<List>,
    error: String,
    loading: bool,
}
impl Review {
    fn active(&self) -> Result<bool> {
        let d = self.details.as_ref().context("Choose a game")?;
        let Some(file) = &d.file else {
            return Ok(false);
        };
        if let Some(o) = &d.steam {
            let a = o
                .accounts
                .get(self.account)
                .context("Sign in to Steam once to create a local account")?;
            overrides::active(&a.args, file.name)
        } else {
            if let Some(e) = &d.steam_error {
                anyhow::bail!("{e}")
            }
            let t = d
                .target
                .as_ref()
                .context("Choose the game’s EXE to continue")?;
            ensure!(
                !matches!(t.profile.engine, Engine::Desktop | Engine::Steam),
                "Choose Wine, UMU or Proton in the program’s launch options"
            );
            Ok(t.profile.dlls.iter().any(|n| n == file.name))
        }
    }
    fn args(&self, cx: &App) -> Result<String> {
        let d = self.details.as_ref().context("Choose a game")?;
        if let Some(file) = &d.file {
            let a = d
                .steam
                .as_ref()
                .and_then(|o| o.accounts.get(self.account))
                .context("Choose a Steam account")?;
            overrides::steam_args(&a.args, file.name, !self.active()?)
        } else {
            Ok(self
                .field
                .as_ref()
                .map(|f| f.read(cx).value().to_string())
                .unwrap_or_default())
        }
    }
    fn job(&self, cx: &App) -> Result<Option<(String, Job)>> {
        if self.loading || self.list.is_some() {
            return Ok(None);
        }
        let Some(d) = self.details.as_ref() else {
            return Ok(None);
        };
        let enabled = !self.active()?;
        let loader = d.file.as_ref().map(|f| Loader::new(f, d.target.clone()));
        Ok(if let Some(o) = &d.steam {
            let Some(edit) = o.edit(self.account, self.args(cx)?, self.runner.clone())? else {
                return Ok(None);
            };
            Some((
                format!("Steam options for {}", o.title),
                Job::Steam {
                    edit,
                    loader: loader.filter(|_| enabled),
                },
            ))
        } else {
            let title = label(&d.target.as_ref().context("Choose an application")?.path);
            Some((
                format!("DLL override for {title}"),
                Job::Profile {
                    loader: loader.context("Missing DLL")?,
                    enabled,
                },
            ))
        })
    }
}
impl Browser {
    pub(crate) fn mod_options(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.open_review(path, true, w, cx)
    }
    pub(super) fn steam_options(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.open_review(path, false, w, cx)
    }
    fn open_review(&mut self, path: PathBuf, is_dll: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.tools.sheet.is_some_and(|s| s.kind == Windows) {
            self.prepare_tool(Windows, Side::Tab, true, Link::Tab, w, cx);
        }
        self.tools.wine.review = Some(Box::new(Review {
            path,
            is_dll,
            ticket: Arc::new(()),
            details: None,
            account: 0,
            runner: None,
            field: None,
            list: None,
            error: String::new(),
            loading: true,
        }));
        self.review_target(None, w, cx)
    }
    pub(in crate::ui::tools) fn review_target(
        &mut self,
        program: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(r) = self.tools.wine.review.as_mut() else {
            return;
        };
        r.ticket = Arc::new(());
        r.loading = true;
        r.error.clear();
        r.list = None;
        let ticket = Arc::downgrade(&r.ticket);
        let steam = self.steam.clone();
        let path = r.path.clone();
        let dll = r.is_dll;
        let job = cx
            .background_executor()
            .spawn(async move { load(&path, program.as_deref(), dll, &steam) });
        let window = w.window_handle();
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = window.update(cx, |_, w, cx| {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() == 0 {
                        return;
                    }
                    let Some(r) = s.tools.wine.review.as_mut() else {
                        return;
                    };
                    r.loading = false;
                    match result {
                        Err(e) => r.error = format!("{e:#}"),
                        Ok(d) => {
                            r.runner = d.steam.as_ref().and_then(|s| s.runner.clone());
                            r.details = Some(d);
                            r.account = 0;
                            s.review_account(0, w, cx);
                        }
                    }
                    cx.notify()
                });
            });
        })
        .detach();
        cx.notify()
    }
    fn review_account(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.tools.wine.review.as_mut() else {
            return;
        };
        let Some(o) = r.details.as_ref().and_then(|d| d.steam.as_ref()) else {
            return;
        };
        if let Some(old) = o.accounts.get(r.account)
            && i != r.account
            && !r.is_dll
            && r.args(cx).is_ok_and(|arg| old.args != arg)
        {
            r.error = "Save or undo this account’s edits before switching.".into();
            r.list = None;
            cx.notify();
            return;
        }
        r.account = i;
        r.error.clear();
        r.list = None;
        r.field = o.accounts.get(i).filter(|_| !r.is_dll).map(|a| {
            cx.new(|cx| {
                let mut field = InputState::new(w, cx).context_menu(false);
                field.set_placeholder("Launch arguments or wrapper with %command%", w, cx);
                field.set_value(a.args.clone(), w, cx);
                field
            })
        });
        if let Some(f) = &r.field {
            cx.subscribe(f, |s, _, ev, cx| {
                if let Some(r) = s.tools.wine.review.as_mut()
                    && matches!(ev, EditEvent::Change)
                {
                    r.error.clear();
                    cx.notify()
                }
            })
            .detach();
        }
        self.tools.pages[&Windows]
            .body
            .set_offset(Default::default());
        cx.notify();
    }
    pub(super) fn reload_proton_choices(&mut self, cx: &mut Context<Self>) {
        let Some(r) = &self.tools.wine.review else {
            return;
        };
        if r.is_dll {
            return;
        }
        let ticket = Arc::downgrade(&r.ticket);
        let path = r.path.clone();
        let steam = self.steam.clone();
        let job = cx
            .background_executor()
            .spawn(async move { load(&path, None, false, &steam) });
        cx.spawn(async move |view, cx| {
            if let Ok(d) = job.await
                && let Some(fresh) = d.steam
            {
                let _ = view.update(cx, |s, cx| {
                    if ticket.strong_count() > 0
                        && let Some(r) = s.tools.wine.review.as_mut()
                        && let Some(o) = r.details.as_mut().and_then(|d| d.steam.as_mut())
                        && o.client == fresh.client
                        && o.game == fresh.game
                    {
                        o.choices = fresh.choices;
                        cx.notify()
                    }
                });
            }
        })
        .detach();
    }
    fn review_list(&mut self, list: Option<List>, cx: &mut Context<Self>) {
        if let Some(r) = self.tools.wine.review.as_mut() {
            r.list = list;
            r.error.clear();
            self.tools.pages[&Windows]
                .body
                .set_offset(Default::default());
            cx.notify();
        }
    }
    fn review_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .tools
            .wine
            .review
            .as_ref()
            .is_some_and(|r| r.list.is_some())
        {
            self.review_list(None, cx);
        } else if self.tools.wine.target.is_some() {
            self.tools.wine.review = None;
            self.focus.focus(w, cx);
            cx.notify();
        } else {
            self.end_sheet(w, cx)
        }
    }
    fn review_save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.tools.wine.review.as_mut() else {
            return;
        };
        match r.job(cx) {
            Ok(Some((title, job))) => {
                let loader = match &job {
                    Job::Profile {
                        loader,
                        enabled: true,
                    }
                    | Job::Steam {
                        loader: Some(loader),
                        ..
                    } => Some(loader),
                    _ => None,
                };
                if let Some(path) = loader.and_then(Loader::destination) {
                    self.mod_copying(path)
                }
                self.end_sheet(w, cx);
                self.start_reviewed(
                    Windows,
                    move || crate::transfers::submit_windows(title, job),
                    cx,
                )
            }
            Ok(None) => {}
            Err(e) => {
                r.error = format!("{e:#}");
                cx.notify();
            }
        }
    }
    fn review_pick(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.tools.wine.review.as_ref() else {
            return;
        };
        let dir = r
            .details
            .as_ref()
            .and_then(|d| d.target.as_ref())
            .map(|t| &t.path)
            .unwrap_or(&r.path)
            .parent()
            .unwrap_or(&self.tab().path)
            .to_owned();
        self.open_pick(Pick::ModProgram, dir, None, w, cx)
    }
    pub(super) fn review_key(
        &mut self,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let v = &self.tools.wine;
        if v.catalog.is_some() {
            match key {
                "escape" => self.proton_back(w, cx),
                "f5" => self.proton_reload(cx),
                _ => return ctrl && key == "o",
            }
        } else if let Some(r) = v.review.as_ref() {
            match key {
                "escape" => self.review_back(w, cx),
                "o" if ctrl && r.is_dll => self.review_pick(w, cx),
                "o" if ctrl => {}
                "s" if ctrl => self.review_save(w, cx),
                _ => return false,
            }
        } else {
            return false;
        }
        true
    }
}

fn text_row(title: &'static str, value: String) -> Div {
    row()
        .gap_2()
        .min_h(dp(29.))
        .flex_shrink_0()
        .child(small(title).w(dp(91.)))
        .child(
            div()
                .id(title)
                .min_w_0()
                .flex_1()
                .truncate()
                .when(title != "After saving", |d| d.text_ellipsis_start())
                .child(value.clone())
                .tooltip(move |w, cx| {
                    gpui::component::tooltip::Tooltip::new(value.clone()).build(w, cx)
                }),
        )
}
fn selector(title: &'static str, value: String, list: List, cx: &Context<Browser>) -> Div {
    row()
        .gap_2()
        .h(dp(30.))
        .flex_shrink_0()
        .child(small(title).w(dp(91.)))
        .child(
            row()
                .id(title)
                .flex_1()
                .min_w_0()
                .h_full()
                .px_2()
                .gap_1()
                .rounded(dp(4.))
                .border_1()
                .border_color(rgb(palette().line))
                .bg(rgb(palette().bar))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette().hover)))
                .child(div().flex_1().truncate().child(value))
                .child(icon("chevron-down", 15., palette().soft))
                .on_activate(cx.listener(move |s, _, _, cx| s.review_list(Some(list), cx))),
        )
}
fn choice(i: usize, value: String, chosen: bool) -> Stateful<Div> {
    row()
        .id(("review-choice", i))
        .flex_shrink_0()
        .gap_2()
        .h(dp(30.))
        .px_2()
        .rounded(dp(4.))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(palette().hover)))
        .when(chosen, |d| {
            d.bg(rgb(palette().accent).opacity(0.15))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .child(div().flex_1().truncate().child(value))
        .when(chosen, |d| d.child(icon("check", 15., palette().accent)))
}
impl Browser {
    pub(super) fn review_height(&self, room: f32) -> f32 {
        let r = self.tools.wine.review.as_ref().unwrap();
        if r.list.is_some() || room < 450. {
            return 394.;
        }
        if r.details
            .as_ref()
            .is_some_and(|d| d.target.is_none() && d.steam.is_none())
            && r.error.is_empty()
        {
            return 205.;
        }
        let mut height = if r.is_dll { 244. } else { 225. };
        if let Some(d) = &r.details {
            if d.steam.is_some() && r.is_dll {
                height += 38.
            }
            if d.steam_error.is_some() || !r.error.is_empty() {
                height += 40.
            }
        }
        height
    }
    fn review_choices(&self, r: &Review, d: &Details, list: List, cx: &Context<Self>) -> Div {
        let mut body = col().gap_1().p_2();
        match list {
            List::Programs => {
                for (i, p) in d.nearby.iter().enumerate() {
                    let path = p.clone();
                    body = body.child(
                        choice(i, label(p), d.target.as_ref().is_some_and(|t| t.path == *p))
                            .on_activate(cx.listener(move |s, _, w, cx| {
                                s.review_target(Some(path.clone()), w, cx)
                            })),
                    );
                }
                body = body.child(
                    action("pick-exe", "Choose another EXE…", false)
                        .on_activate(cx.listener(|s, _, w, cx| s.review_pick(w, cx))),
                );
            }
            List::Accounts => {
                if let Some(o) = &d.steam {
                    for (i, a) in o.accounts.iter().enumerate() {
                        body = body.child(choice(i, a.display.clone(), r.account == i).on_activate(
                            cx.listener(move |s, _, w, cx| s.review_account(i, w, cx)),
                        ))
                    }
                }
            }
            List::Proton => {
                if let Some(o) = &d.steam {
                    for (i, (label, runner)) in std::iter::once(("Steam default".into(), None))
                        .chain(o.choices.iter().map(|(n, k)| (n.clone(), Some(k.clone()))))
                        .enumerate()
                    {
                        body = body.child(choice(i, label, r.runner == runner).on_activate(
                            cx.listener(move |s, _, _, cx| {
                                if let Some(r) = s.tools.wine.review.as_mut() {
                                    r.runner = runner.clone()
                                }
                                s.review_list(None, cx)
                            }),
                        ))
                    }
                    body = body.child(
                        action("add-build", "Manage Proton builds…", false)
                            .on_activate(cx.listener(|s, _, w, cx| s.manage_proton(w, cx))),
                    );
                }
            }
        }
        self.tool_scroll(Windows, body, cx)
    }
    pub(super) fn review_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let v = &self.tools.wine;
        let r = v.review.as_ref().unwrap();
        let d = r.details.as_ref();
        let steam = d.and_then(|d| d.steam.as_ref());
        let title = match r.list {
            Some(List::Accounts) => "Steam account".into(),
            Some(List::Proton) => "Compatibility tool".into(),
            Some(List::Programs) => "Windows application".into(),
            None if r.is_dll => format!("Wine DLL override   {}", label(&r.path)),
            None => steam.map_or_else(|| label(&r.path), |s| s.title.clone()),
        };
        let mut head = bar().h(dp(39.)).gap_2();
        if r.list.is_some() || v.target.is_some() {
            head = head.child(
                glyph("go-back-review", "chevron-left", "Back")
                    .on_activate(cx.listener(|s, _, w, cx| s.review_back(w, cx))),
            );
        } else {
            head = head.child(icon("application", 17., self.accent()))
        }
        head = head
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when(r.loading, |d| d.child(small("Reading…")))
            .when_some(d.and_then(|d| d.file.as_ref()), |d, file| {
                d.child(small(file.arch))
            })
            .child(self.sheet_close(Windows, cx));
        let mut root = col().child(head);
        if let Some(list) = r.list
            && let Some(d) = d
        {
            return root.child(self.review_choices(r, d, list, cx));
        }
        let mut body = col().gap_2().px_3().py_2();
        let enabled = !r.active().unwrap_or(false);
        let mut copy = false;
        let choose = d.is_some_and(|d| {
            d.file.is_some() && d.target.is_none() && d.steam.is_none() && d.steam_error.is_none()
        });
        if let Some(d) = d {
            if let Some(file) = &d.file {
                let note = if enabled {
                    "Let Wine load this DLL first for mod compatibility. Only enable DLLs you trust."
                } else {
                    "Use the default load order again. The DLL stays in the game folder."
                };
                body = body.child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(icon("shield-account", 16., palette().soft))
                        .child(
                            div()
                                .flex_1()
                                .text_size(text_dp(12.))
                                .text_color(rgb(palette().soft))
                                .child(note),
                        ),
                );
                if !choose {
                    let name = steam
                        .map(|s| s.title.clone())
                        .or_else(|| d.target.as_ref().map(|t| label(&t.path)))
                        .unwrap_or_default();
                    let target = if d.nearby.len() > 1 && steam.is_none() {
                        selector("Application", name, List::Programs, cx)
                    } else {
                        text_row(
                            if steam.is_some() {
                                "Game"
                            } else {
                                "Application"
                            },
                            name,
                        )
                    };
                    body = body.child(
                        target.child(
                            glyph("target-exe", "folder-open", "Choose another EXE    Ctrl+O")
                                .on_activate(cx.listener(|s, _, w, cx| s.review_pick(w, cx))),
                        ),
                    );
                }
                if let Some(target) = &d.target
                    && let Some(dest) = Loader::new(file, Some(target.clone())).destination()
                {
                    if enabled {
                        copy = true;
                        body = body.child(text_row("Copy to", dest.display().to_string()));
                    }
                } else {
                    body = body.child(text_row(
                        "Folder",
                        file.path
                            .parent()
                            .unwrap_or(Path::new("/"))
                            .display()
                            .to_string(),
                    ));
                }
                if let Some(t) = &d.target
                    && steam.is_none()
                {
                    body = body.child(text_row("Runner", t.profile.engine.name()))
                }
            }
            if let Some(o) = steam {
                if let Some(a) = o.accounts.get(r.account) {
                    let who = a.display.clone();
                    body = body.child(if o.accounts.len() > 1 {
                        selector("Account", who, List::Accounts, cx)
                    } else {
                        text_row("Account", who)
                    })
                }
                if !r.is_dll {
                    let tool = r.runner.as_ref().map_or_else(
                        || "Steam default".into(),
                        |key| {
                            o.choices
                                .iter()
                                .find(|(_, k)| k == key)
                                .map_or_else(|| key.clone(), |(name, _)| name.clone())
                        },
                    );
                    body = body.child(selector("Proton", tool, List::Proton, cx));
                    if let Some(f) = &r.field {
                        body = body.child(
                            row()
                                .gap_2()
                                .h(dp(31.))
                                .flex_shrink_0()
                                .child(small("Launch options").w(dp(91.)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h(dp(30.))
                                        .px_1()
                                        .border_1()
                                        .border_color(rgb(palette().line))
                                        .rounded(dp(4.))
                                        .bg(rgb(palette().bar))
                                        .child(Input::new(f).appearance(false).w_full()),
                                ),
                        );
                    } else {
                        body = body.child(small("Sign in to Steam once to set launch options."))
                    }
                } else if let Ok(args) = r.args(cx) {
                    body = body.child(text_row(
                        "After saving",
                        if args.is_empty() {
                            "Steam default".into()
                        } else {
                            args
                        },
                    ));
                }
            }
        }
        let job = if choose { Ok(None) } else { r.job(cx) };
        if let Some(e) = (!r.error.is_empty())
            .then(|| r.error.clone())
            .or_else(|| job.as_ref().err().map(|e| format!("{e:#}")))
        {
            body = body.child(
                div()
                    .text_size(text_dp(12.))
                    .flex_shrink_0()
                    .text_color(rgb(if palette().light { 0x953a22 } else { 0xf1a982 }))
                    .child(e),
            )
        }
        let can_save = matches!(job, Ok(Some(_)));
        let mut footer = row()
            .px_3()
            .h(dp(44.))
            .gap_2()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(palette().line));
        if steam.is_some_and(|o| o.active) {
            footer = footer.child(
                small(if width < 465. {
                    "After Steam closes"
                } else {
                    "Changes apply when Steam closes"
                })
                .min_w_0(),
            )
        } else if let Some(file) = d.and_then(|d| d.file.as_ref()) {
            footer = footer.child(
                small(if enabled {
                    format!("{}   Native, then built-in", file.name)
                } else {
                    "Default load order".into()
                })
                .min_w_0(),
            )
        }
        let submit = if choose {
            "Choose game EXE…"
        } else if !r.is_dll {
            "Save options"
        } else if !enabled {
            "Remove override"
        } else if copy {
            "Copy and enable"
        } else {
            "Enable override"
        };
        footer = footer
            .child(div().flex_1())
            .child(
                action("review-cancel", "Cancel", false)
                    .on_activate(cx.listener(|s, _, w, cx| s.review_back(w, cx))),
            )
            .child(
                primary_button("apply-win-options", submit, can_save || choose)
                    .when(choose, |d| {
                        d.on_release(cx.listener(|s, _, w, cx| s.review_pick(w, cx)))
                    })
                    .when(can_save, |d| {
                        d.on_release(cx.listener(|s, _, w, cx| s.review_save(w, cx)))
                    }),
            );
        root = root
            .child(self.tool_scroll(Windows, body, cx))
            .child(footer);
        root
    }
}
