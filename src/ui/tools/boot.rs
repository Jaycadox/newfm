use super::*;
use crate::{
    flash::{self, Device, Image, Options, Request, Target},
    job::Progress,
};
#[derive(Default)]
pub(super) struct Studio {
    devices: Vec<Device>,
    drive: Option<Device>,
    to_file: bool,
    review: bool,
    compare: bool,
    options: Options,
    source: Option<Image>,
    picking: Option<PathBuf>,
    entries: Vec<(PathBuf, bool)>,
    reading: bool,
    loading: bool,
    ticket: Arc<()>,
    polling: Arc<()>,
    note: String,
    error: bool,
    output: Option<PathBuf>,
    pub(super) timer: Timer,
    pub(super) running: Option<Progress>,
}
impl Studio {
    fn reset_review(&mut self) {
        self.review = false;
        self.error = false;
        self.note.clear();
        self.output = None
    }
    fn problem(&mut self, msg: impl Into<String>) {
        self.note = msg.into();
        self.error = true;
    }
    fn disc(&self) -> bool {
        !self.to_file && self.drive.as_ref().is_some_and(|d| d.optical)
    }
    fn ready(&self) -> bool {
        self.source.is_some() && (self.to_file || self.drive.is_some()) && !self.reading
    }
}
impl Browser {
    pub(super) fn media_open(
        &mut self,
        path: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.media.running.is_some() {
            return;
        }
        let path = path.or_else(|| self.boot_image());
        self.tools.media = Studio::default();
        self.form_fields(
            Media,
            &[
                ("New image file path", ""),
                ("Type the text above", ""),
                ("Expected SHA-256 for the original download", ""),
            ],
            w,
            cx,
        );
        for f in &self.tools.pages[&Media].fields {
            cx.subscribe(f, |_, _, _: &EditEvent, cx| cx.notify())
                .detach()
        }
        self.set_tool_input(Media, String::new(), w, cx);
        if let Some(path) = path {
            self.media_inspect(path, w, cx)
        }
        self.media_poll(cx);
    }
    pub(super) fn media_edited(&mut self) {
        let st = &mut self.tools.media;
        if st.running.is_some() || st.review {
            return;
        }
        st.source = None;
        st.compare = false;
        st.options = Default::default();
        st.reset_review();
        st.ticket = Arc::new(());
        st.reading = false;
        st.picking = None;
        st.entries.clear();
    }
    fn media_inspect(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        if self.tools.media.running.is_some() || self.tools.media.review {
            return;
        }
        self.media_edited();
        self.reset_tool_position(Media);
        self.set_tool_input(Media, path.display().to_string(), w, cx);
        self.tools.pages[&Media].fields[2].update(cx, |i, cx| i.set_value("", w, cx));
        let output = self.tools.pages[&Media].fields[0].clone();
        output.update(cx, |i, cx| {
            i.set_value(Image::suggested(&path).display().to_string(), w, cx)
        });
        let st = &mut self.tools.media;
        st.reading = true;
        let ticket = Arc::downgrade(&st.ticket);
        let task = cx
            .background_executor()
            .spawn(async move { Image::inspect(path) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let st = &mut s.tools.media;
                st.reading = false;
                match result {
                    Ok(image) => {
                        st.options.windows = image.windows() && !st.disc();
                        st.source = Some(image)
                    }
                    Err(e) => st.problem(format!("{e:#}")),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn media_browse(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.reset_tool_position(Media);
        let st = &mut self.tools.media;
        if st.running.is_some() || st.review {
            return;
        }
        st.reset_review();
        st.picking = Some(dir.clone());
        st.entries.clear();
        st.ticket = Arc::new(());
        st.reading = true;
        let ticket = Arc::downgrade(&st.ticket);
        let job = cx.background_executor().spawn(async move {
            let result = (|| -> std::io::Result<_> {
                let mut entries = vec![];
                for d in fs::read_dir(dir)?.flatten() {
                    if ticket.strong_count() == 0 {
                        break;
                    }
                    let Ok(t) = d.file_type() else { continue };
                    if t.is_dir() || (t.is_file() && flash::supported(&d.path())) {
                        entries.push((d.path(), t.is_dir()))
                    }
                }
                entries.sort_unstable_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
                Ok(entries)
            })();
            (result, ticket)
        });
        cx.spawn(async move |view, cx| {
            let (result, ticket) = job.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let st = &mut s.tools.media;
                st.reading = false;
                match result {
                    Ok(v) => st.entries = v,
                    Err(e) => st.problem(e.to_string()),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
    fn media_pick(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, dir)) = self.tools.media.entries.get(i).cloned() {
            if dir {
                self.media_browse(path, cx)
            } else {
                self.media_inspect(path, w, cx)
            }
        }
    }
    pub(super) fn media_poll(&mut self, cx: &mut Context<Self>) {
        let st = &mut self.tools.media;
        if st.loading || st.running.is_some() || !st.timer.ready(Media, cx) {
            return;
        }
        st.loading = true;
        let token = Arc::downgrade(&st.polling);
        let job = cx.background_executor().spawn(async { Device::list() });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            if token.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let st = &mut s.tools.media;
                st.loading = false;
                st.timer.due = Some(Instant::now() + Duration::from_secs(3));
                if st.running.is_some() {
                    return;
                }
                match result {
                    Ok(devices) => {
                        if st.drive.as_ref().is_some_and(|d| !devices.contains(d)) {
                            st.drive = None;
                            st.review = false;
                            if !st.to_file {
                                st.problem(
                                    "The selected device changed or was removed. Select it again.",
                                )
                            }
                        }
                        st.devices = devices
                    }
                    Err(e) => {
                        st.devices.clear();
                        st.drive = None;
                        st.review = false;
                        st.problem(format!("{e:#}"))
                    }
                }
                cx.notify()
            });
        })
        .detach()
    }
    pub fn media_select(&mut self, drive: Device, w: &mut Window, cx: &mut Context<Self>) {
        let st = &mut self.tools.media;
        if st.running.is_some() {
            return;
        }
        if st.picking.is_some() {
            self.media_escape(w, cx);
        }
        let st = &mut self.tools.media;
        st.reset_review();
        st.to_file = false;
        st.drive = Some(drive);
        if st.disc() {
            st.options = Default::default()
        }
        st.timer.reset();
        self.media_poll(cx);
        cx.notify()
    }
    pub(super) fn media_escape(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let st = &mut self.tools.media;
        if st.running.is_some() {
            return true;
        }
        if st.review {
            st.reset_review()
        } else if st.picking.take().is_some() {
            st.ticket = Arc::new(());
            st.entries.clear();
            st.reading = false;
            st.reset_review();
        } else {
            return false;
        }
        self.tools.focus(Media, w, cx);
        cx.notify();
        true
    }
    pub(super) fn media_key(
        &mut self,
        key: &str,
        m: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let st = &self.tools.media;
        if st.running.is_some() || st.review {
            return true;
        }
        let p = &self.tools.pages[&Media];
        if let Some(dir) = &st.picking {
            let i = p.selected;
            match key {
                "up" => self.scroll_tool_to(Media, i.saturating_sub(1)),
                "down" => {
                    self.scroll_tool_to(Media, (i + 1).min(st.entries.len().saturating_sub(1)))
                }
                "enter" => self.media_pick(i, w, cx),
                "backspace" => self.media_browse(dir.parent().unwrap_or(dir).to_owned(), cx),
                _ => return false,
            }
            cx.notify()
        } else if key == "enter" && !m.control {
            self.media_path(w, cx);
        } else {
            return false;
        }
        true
    }
    fn media_path(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let raw = self.tools.pages[&Media].text.trim();
        let path = if let Some(local) = raw.strip_prefix("~/") {
            home().join(local)
        } else {
            self.tab().path.join(raw)
        };
        if raw.is_empty() || raw.ends_with('/') {
            self.media_browse(path, cx)
        } else {
            self.media_inspect(path, w, cx)
        }
    }
    fn media_review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.tools.media.ready() || self.tools.media.running.is_some() {
            return;
        }
        if self.tools.media.compare {
            let mut source = self.tools.media.source.clone().unwrap();
            if let Err(e) = source.expect_sha256(&self.form_value(Media, 2, cx)) {
                self.tools.media.problem(e.to_string());
                self.tools.pages[&Media].fields[2].update(cx, |i, cx| i.focus(w, cx));
                cx.notify();
                return;
            }
        }
        if self.tools.media.to_file {
            self.media_write(cx);
            return;
        }
        let st = &mut self.tools.media;
        if st.disc() && !st.source.as_ref().unwrap().optical() {
            st.problem("Choose an uncompressed ISO for a blank optical disc");
            cx.notify();
            return;
        }
        st.reset_review();
        st.review = true;
        self.reset_tool_position(Media);
        self.tools.pages[&Media].fields[1].update(cx, |i, cx| {
            i.set_value("", w, cx);
            i.focus(w, cx)
        });
        cx.notify()
    }
    fn media_write(&mut self, cx: &mut Context<Self>) {
        let st = &self.tools.media;
        if !st.ready() || st.running.is_some() {
            return;
        }
        if self.busy
            || self.tools.running(Convert)
            || (!st.to_file && (self.code.is_some() || self.editor.is_some()))
        {
            self.tools
                .media
                .problem("Finish open edits and file operations first");
            cx.notify();
            return;
        }
        let mut output = None;
        let target = if st.to_file {
            let p = PathBuf::from(self.form_value(Media, 0, cx));
            output = Some(p.clone());
            Target::Image(p)
        } else {
            let Some(d) = &st.drive else { return };
            let confirm = self.form_value(Media, 1, cx);
            if !st.review || d.phrase() != confirm {
                return;
            }
            Target::Drive(d.clone(), confirm)
        };
        let mut source = st.source.clone().unwrap();
        if st.compare
            && let Err(e) = source.expect_sha256(&self.form_value(Media, 2, cx))
        {
            self.tools.media.problem(e.to_string());
            cx.notify();
            return;
        }
        let req = Request {
            source,
            options: st.options.clone(),
            target,
        };
        let progress = Progress::default();
        progress.set("Checking source and destination…", 0.);
        let st = &mut self.tools.media;
        st.running = Some(progress.clone());
        st.reset_review();
        self.busy = true;
        let job = cx
            .background_executor()
            .spawn(async move { req.run(&progress) });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |s, cx| {
                s.busy = false;
                let st = &mut s.tools.media;
                st.running = None;
                st.drive = None;
                st.timer.reset();
                match result {
                    Ok(msg) => {
                        st.note = msg;
                        st.output = output
                    }
                    Err(e) => st.problem(format!("{e:#}")),
                }
                cx.notify()
            });
        })
        .detach();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(130))
                    .await;
                if !view
                    .update(cx, |s, cx| {
                        if s.workspace.visible_anywhere(Item::Tool(Media)) {
                            cx.notify()
                        }
                        s.tools.media.running.is_some()
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify()
    }
}

fn notice(msg: impl Into<SharedString>, tone: u32) -> Div {
    row()
        .items_start()
        .px_2()
        .py_2()
        .gap_2()
        .rounded(dp(4.))
        .flex_shrink_0()
        .bg(rgb(tone).opacity(0.08))
        .child(icon("shield-account", 16., tone))
        .child(
            div()
                .text_size(text_dp(12.))
                .flex_1()
                .min_w_0()
                .child(msg.into()),
        )
}
fn primary(id: &'static str, title: &'static str, tone: u32, enabled: bool) -> Stateful<Div> {
    action(id, title, false)
        .h(dp(29.))
        .px_3()
        .bg(rgb(tone).opacity(if enabled { 0.19 } else { 0.05 }))
        .text_color(rgb(if enabled { tone } else { palette().soft }))
        .font_weight(FontWeight::SEMIBOLD)
        .when(!enabled, |d| d.opacity(0.55).cursor_default())
}
impl Browser {
    pub(super) fn boot_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let p = palette();
        let page = &self.tools.pages[&Media];
        let st = &self.tools.media;
        let mut view = col();
        if let Some(dir) = &st.picking {
            let up = dir.parent().unwrap_or(dir).to_path_buf();
            let bar = bar()
                .child(
                    glyph("media-parent", "arrow-up", "Parent folder")
                        .on_click(cx.listener(move |s, _, _, cx| s.media_browse(up.clone(), cx))),
                )
                .child(
                    glyph("media-home", "house", "Home")
                        .on_click(cx.listener(|s, _, _, cx| s.media_browse(home(), cx))),
                )
                .child(div().flex_1().truncate().child(dir.display().to_string()))
                .child(pill("media-exit-browser", "Cancel", cx, |s, w, cx| {
                    s.media_escape(w, cx);
                }));
            view = view.child(bar);
            if st.entries.is_empty() {
                return view.child(empty_note(if st.reading {
                    "Reading folder…".into()
                } else if st.error {
                    st.note.clone()
                } else {
                    "No disk images or subfolders".into()
                }));
            }
            return view.child(
                self.tool_list(Media, st.entries.len(), cx, move |s, i, _, cx| {
                    let Some((path, folder)) = s.tools.media.entries.get(i) else {
                        return div().into_any_element();
                    };
                    row()
                        .id(("media-entry", i))
                        .w(dp(width))
                        .h(dp(28.))
                        .px_3()
                        .gap_2()
                        .when(s.tools.pages[&Media].selected == i, |d| d.bg(s.tint()))
                        .child(icon(
                            if *folder { "folder" } else { "hard-drive" },
                            17.,
                            if *folder { 0xeab659 } else { p.soft },
                        ))
                        .child(div().flex_1().truncate().child(label(path)))
                        .when(*folder, |d| d.child(icon("chevron-right", 15., p.soft)))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(p.hover)))
                        .on_click(cx.listener(move |s, _, w, cx| s.media_pick(i, w, cx)))
                        .into_any_element()
                }),
            );
        }
        let locked = st.running.is_some() || st.review;
        let header = if locked {
            bar()
                .child(icon("hard-drive", 16., p.soft))
                .child(div().flex_1().truncate().child(page.text.clone()))
        } else {
            let dir = st
                .source
                .as_ref()
                .and_then(|im| im.path.parent())
                .unwrap_or_else(|| self.tab().path.as_ref())
                .to_owned();
            bar()
                .child(
                    row()
                        .flex_1()
                        .px_1()
                        .h(dp(28.))
                        .bg(rgb(p.bar))
                        .rounded(dp(4.))
                        .child(
                            Input::new(&page.input)
                                .prefix(icon("hard-drive", 16., p.soft))
                                .appearance(false)
                                .flex_1(),
                        ),
                )
                .child(pill("media-browse", "Browse", cx, move |s, _, cx| {
                    s.media_browse(dir.clone(), cx)
                }))
                .child(pill("media-load", "Inspect", cx, |s, w, cx| {
                    s.media_path(w, cx)
                }))
        };
        view = view.child(header);
        let mut body = col().px_3().py_2().gap_1();
        if let Some(im) = &st.source {
            body = body.child(
                row()
                    .h(dp(27.))
                    .flex_shrink_0()
                    .gap_2()
                    .child(icon("check", 16., 0x40b68d))
                    .child(div().truncate().child(im.info.clone()))
                    .child(small(bytes(im.size())))
                    .when(!locked, |d| {
                        d.child(action("check-sha256", "SHA-256", st.compare).on_click(
                            cx.listener(|s, _, w, cx| {
                                let st = &mut s.tools.media;
                                st.compare = !st.compare;
                                st.reset_review();
                                if st.compare {
                                    s.tools.pages[&Media].fields[2]
                                        .update(cx, |i, cx| i.focus(w, cx));
                                }
                                cx.notify()
                            }),
                        ))
                    }),
            );
            if st.compare {
                body = if locked {
                    body.child(info_pair(
                        "SHA-256",
                        self.form_value(Media, 2, cx)
                            .split_whitespace()
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                    ))
                } else {
                    body.child(row().h(dp(34.)).flex_shrink_0().child(self.form_field(
                        Media,
                        2,
                        "Verify first",
                    )))
                }
            }
            if !im.caution.is_empty() && !st.disc() {
                body = body.child(notice(im.caution.clone(), 0xe5ad57))
            }
            if im.windows() && !st.disc() {
                if !locked {
                    body = body.child(
                        row()
                            .flex_shrink_0()
                            .gap_1()
                            .child(
                                action("media-uefi", "Windows USB · FAT32", st.options.windows)
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.tools.media.options.windows = true;
                                        cx.notify()
                                    })),
                            )
                            .child(
                                action("media-raw", "Raw copy", !st.options.windows).on_click(
                                    cx.listener(|s, _, _, cx| {
                                        s.tools.media.options = Default::default();
                                        cx.notify()
                                    }),
                                ),
                            ),
                    );
                    if st.options.windows {
                        body = body
                            .child(
                                form_toggle(
                                    "media-offline",
                                    "Offer offline account setup",
                                    st.options.offline,
                                )
                                .on_click(cx.listener(
                                    |s, _, _, cx| {
                                        let opt = &mut s.tools.media.options;
                                        opt.offline = !opt.offline;
                                        cx.notify()
                                    },
                                )),
                            )
                            .child(
                                form_toggle(
                                    "media-tpm",
                                    "Skip TPM eligibility check in Windows Setup",
                                    st.options.legacy_tpm,
                                )
                                .on_click(cx.listener(
                                    |s, _, _, cx| {
                                        let opt = &mut s.tools.media.options;
                                        opt.legacy_tpm = !opt.legacy_tpm;
                                        cx.notify()
                                    },
                                )),
                            );
                        if st.options.offline || st.options.legacy_tpm {
                            body=body.child(notice("Setup options vary by Windows version. Unsupported PCs may miss updates. No password or installation target is stored.",0xe5ad57))
                        }
                    } else {
                        body=body.child(notice("A raw Windows ISO usually will not boot from USB. Choose Windows USB to prepare a UEFI installer.",0xe5ad57))
                    }
                } else {
                    body = body.child(info_pair(
                        "Format",
                        if st.options.windows {
                            "UEFI · FAT32"
                        } else {
                            "Raw copy"
                        },
                    ));
                    if st.options.offline {
                        body = body.child(small("Offer offline account setup"))
                    }
                    if st.options.legacy_tpm {
                        body = body.child(small("Skip TPM eligibility check"))
                    }
                }
            }
        } else if st.reading {
            body = body.child(section("Inspecting image…"))
        } else if page.text.is_empty() {
            body = body.child(
                row()
                    .h(dp(31.))
                    .gap_2()
                    .flex_shrink_0()
                    .child(small("Choose an image or open one from its context menu.")),
            )
        }
        if !locked {
            body =
                body.child(
                    row()
                        .mt_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(rgb(p.line))
                        .gap_1()
                        .flex_shrink_0()
                        .child(
                            action("media-devices", "Drive", !st.to_file).on_click(cx.listener(
                                |s, _, _, cx| {
                                    let st = &mut s.tools.media;
                                    st.reset_review();
                                    st.to_file = false;
                                    if st.disc() {
                                        st.options = Default::default()
                                    }
                                    cx.notify()
                                },
                            )),
                        )
                        .child(action("media-save", "Save as image", st.to_file).on_click(
                            cx.listener(|s, _, _, cx| {
                                let st = &mut s.tools.media;
                                st.reset_review();
                                if st.disc() {
                                    st.options.windows =
                                        st.source.as_ref().is_some_and(Image::windows)
                                }
                                st.to_file = true;
                                st.drive = None;
                                cx.notify()
                            }),
                        ))
                        .child(div().flex_1())
                        .when(!st.to_file, |d| {
                            d.child(
                                glyph("media-refresh", "refresh-cw", "Refresh drives").on_click(
                                    cx.listener(|s, _, _, cx| {
                                        s.tools.media.timer.reset();
                                        s.media_poll(cx)
                                    }),
                                ),
                            )
                        }),
                );
            if st.to_file {
                body = body.child(
                    row()
                        .h(dp(38.))
                        .flex_shrink_0()
                        .child(self.form_field(Media, 0, "Save to")),
                )
            } else {
                if activation::allow_fixed_disks() {
                    body=body.child(notice("Fixed disks enabled for this launch. Verify the model, capacity and all partitions before continuing.",0xee6565))
                }
                for (i, d) in st.devices.iter().enumerate() {
                    let select = d.clone();
                    let chosen = st.drive.as_ref() == Some(d);
                    let color = if !d.warning.is_empty() {
                        0xf07862
                    } else if chosen {
                        p.accent
                    } else {
                        p.soft
                    };
                    body = body.child(
                        row()
                            .id(("media-device", i))
                            .h(dp(46.))
                            .px_2()
                            .gap_2()
                            .rounded(dp(4.))
                            .flex_shrink_0()
                            .when(chosen, |d| d.bg(self.tint()))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(p.hover)))
                            .child(icon(
                                if chosen { "check" } else { "usb-flash-drive" },
                                18.,
                                color,
                            ))
                            .child(
                                col()
                                    .flex_1()
                                    .child(div().truncate().child(format!(
                                        "{}  ·  {}",
                                        d.model,
                                        d.path()
                                    )))
                                    .child(
                                        small(if d.warning.is_empty() {
                                            d.details()
                                        } else {
                                            d.warning.clone()
                                        })
                                        .text_color(rgb(color)),
                                    ),
                            )
                            .child(small(if d.optical {
                                d.kind.into()
                            } else {
                                format!("{}  ·  {}", d.kind, bytes(d.size))
                            }))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.media_select(select.clone(), w, cx)
                            })),
                    )
                }
                if st.devices.is_empty() {
                    body = body.child(empty_note(if st.loading {
                        "Looking for drives…"
                    } else {
                        "Insert a USB flash drive, SD card or blank recordable disc."
                    }))
                }
            }
        }
        if !st.to_file
            && let Some(d) = &st.drive
        {
            body = body.child(
                row()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .flex_shrink_0()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(format!("{}  ·  {}", d.model, d.path())),
                    )
                    .when(!d.optical, |r| r.child(small(bytes(d.size)))),
            );
            if !d.serial.is_empty() {
                body = body.child(info_pair("Serial", d.serial.clone()))
            }
            body = body.child(
                div()
                    .flex_shrink_0()
                    .text_size(text_dp(12.))
                    .child(d.details()),
            );
            if !d.warning.is_empty() {
                body = body.child(notice(d.warning.clone(), 0xf16d63))
            }
            if st.running.is_none() {
                let warn = if d.optical {
                    "Burning a disc cannot be interrupted once recording starts."
                } else if d.mounts.is_empty() {
                    "All partitions and data on the entire drive will be erased."
                } else {
                    "NewFM will unmount every listed partition and erase the entire drive."
                };
                body = body.child(notice(warn, 0xee6d62));
                if st.review {
                    body = body
                        .child(section(format!("Type {} to confirm", d.phrase())))
                        .child(
                            row()
                                .h(dp(32.))
                                .flex_shrink_0()
                                .child(self.form_field(Media, 1, "Confirm")),
                        )
                }
            }
        }
        view = view.child(self.tool_scroll(Media, body, cx));
        if !st.note.is_empty() {
            view = view.child(
                row()
                    .px_2()
                    .py_2()
                    .gap_2()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .child(icon(
                        if st.error { "shield-account" } else { "check" },
                        16.,
                        status_tone(true, st.error),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(text_dp(12.))
                            .child(st.note.clone()),
                    )
                    .when_some(st.output.clone(), |d, path| {
                        d.child(pill("media-reveal", "Show file", cx, move |s, w, cx| {
                            s.reveal_path(path.clone(), false, w, cx)
                        }))
                    }),
            )
        }
        let mut bottom = bar().border_t_1().border_b_0().py_2();
        if let Some(progress) = &st.running {
            let (msg, f) = progress.status();
            let job = progress.clone();
            let can_cancel = !progress.cancelled() && !msg.starts_with("Burning");
            bottom = bottom
                .child(
                    col()
                        .gap_1()
                        .flex_1()
                        .child(small(msg))
                        .child(meter(f, p.accent, 4.)),
                )
                .child(small(format!("{:.0}%", (f * 100.).floor())))
                .when(can_cancel, |d| {
                    d.child(pill("media-cancel", "Cancel", cx, move |_, _, cx| {
                        job.cancel();
                        cx.notify()
                    }))
                })
        } else if st.review {
            let valid = st
                .drive
                .as_ref()
                .is_some_and(|d| d.phrase() == self.form_value(Media, 1, cx));
            bottom = bottom
                .child(div().flex_1())
                .child(pill("media-back", "Back", cx, |s, w, cx| {
                    s.media_escape(w, cx);
                }))
                .child(
                    primary(
                        "media-confirm",
                        if st.disc() {
                            "Burn disc"
                        } else {
                            "Erase and write"
                        },
                        0xf16d63,
                        valid,
                    )
                    .when(valid, |d| {
                        d.on_click(cx.listener(|s, _, _, cx| s.media_write(cx)))
                    }),
                )
        } else {
            bottom = bottom
                .child(
                    small(if st.to_file {
                        "New file · verified after saving"
                    } else {
                        "Full readback verification"
                    })
                    .flex_1(),
                )
                .child(
                    primary(
                        "media-review",
                        if st.to_file {
                            "Save image"
                        } else {
                            "Review…"
                        },
                        p.accent,
                        st.ready(),
                    )
                    .when(st.ready(), |d| {
                        d.on_click(cx.listener(|s, _, w, cx| s.media_review(w, cx)))
                    }),
                )
        }
        view.child(bottom)
    }
}
