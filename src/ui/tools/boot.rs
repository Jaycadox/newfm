use super::*;
mod checks;
use self::checks::Check;
use crate::{
    flash::{Device, Image, Options, Request, Target},
    job::Progress,
};
#[derive(Default)]
pub(super) struct Studio {
    devices: Vec<Device>,
    drive: Option<Device>,
    to_file: bool,
    review: bool,
    check: Check,
    choosing: bool,
    options: Options,
    source: Option<Image>,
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
        self.check.ready()
            && self.source.is_some()
            && (self.to_file || self.drive.is_some())
            && !self.reading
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
        self.tools.media = Studio::default();
        self.form_fields(
            Media,
            &[
                ("New image file path", ""),
                ("Type the text above", ""),
                ("Paste the SHA-256 checksum from the download page", ""),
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
        } else {
            self.choose_input(Media, w, cx);
        }
        self.media_poll(cx);
    }
    pub(super) fn media_edited(&mut self) {
        let st = &mut self.tools.media;
        if st.running.is_some() || st.review {
            return;
        }
        st.source = None;
        st.check = Check::default();
        st.options = Default::default();
        st.reset_review();
        st.ticket = Arc::new(());
        st.reading = false;
    }
    pub(super) fn media_inspect(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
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
        let task = cx.background_executor().spawn(async move {
            Image::inspect(path).map(|image| {
                let check = image.local_sum();
                (image, check)
            })
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                let st = &mut s.tools.media;
                st.reading = false;
                match result {
                    Ok((image, check)) => {
                        st.options.windows = image.windows() && !st.disc();
                        st.source = Some(image);
                        if let Some((name, hash)) = check {
                            s.compare_image(hash, Some(name), cx);
                        }
                    }
                    Err(e) => st.problem(format!("{e:#}")),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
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
                    // Retain the last known list throughout a poll, even when
                    // empty. Don't repaint a dialog just because a timer ran.
                    Ok(devices)
                        if st.devices == devices
                            && st.drive.as_ref().is_none_or(|d| devices.contains(d)) =>
                    {
                        return;
                    }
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
    pub fn media_select(&mut self, drive: Device, _w: &mut Window, cx: &mut Context<Self>) {
        let st = &mut self.tools.media;
        if st.running.is_some() {
            return;
        }
        let optical = st.disc();
        st.reset_review();
        st.choosing = false;
        st.to_file = false;
        st.drive = Some(drive);
        if optical {
            st.options.windows = st.source.as_ref().is_some_and(Image::windows);
        }
        if st.disc() {
            st.options = Default::default()
        }
        st.timer.reset();
        self.media_poll(cx);
        cx.notify()
    }
    pub(super) fn media_output(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let st = &mut self.tools.media;
        if st.running.is_some() || st.review {
            return;
        }
        if st.disc() {
            st.options.windows = st.source.as_ref().is_some_and(Image::windows);
        }
        st.reset_review();
        st.to_file = true;
        st.drive = None;
        st.choosing = false;
        self.tools.pages[&Media].fields[0]
            .update(cx, |f, cx| f.set_value(path.display().to_string(), w, cx));
        cx.notify()
    }
    pub(super) fn media_escape(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let st = &mut self.tools.media;
        if st.check.editing {
            st.check.editing = false;
            st.reset_review();
        } else if st.choosing {
            st.choosing = false;
        } else if st.review && st.running.is_none() {
            st.reset_review();
        } else {
            return false;
        }
        self.focus.focus(w, cx);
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
        if key != "enter" {
            return false;
        }
        if self.tools.media.running.is_some() || self.tools.media.review {
            return true;
        }
        if self.tools.media.check.editing {
            self.finish_checksum(w, cx);
        } else if self.tools.media.source.is_none() {
            self.choose_input(Media, w, cx);
        } else if m.control {
            self.media_review(w, cx);
        }
        true
    }
    fn media_review(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.tools.media.ready() || self.tools.media.running.is_some() {
            return;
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
        let source = st.source.clone().unwrap();
        let req = Request {
            source,
            options: st.options.clone(),
            target,
        };
        let progress = Progress::default();
        progress.set("Checking source and destination…", 0.);
        let st = &mut self.tools.media;
        st.running = Some(progress.clone());
        st.choosing = false;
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
                        if s.tools.media.running.is_some() {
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
    primary_button(id, title, enabled).when(enabled, |d| d.bg(rgb(tone)))
}
impl Browser {
    pub(super) fn boot_height(&self) -> f32 {
        let st = &self.tools.media;
        let locked = st.review || st.running.is_some();
        let mut h = 45. + 48.;
        if st.check.failure.is_some() && !st.check.editing {
            h += 34.;
        }
        if st.error {
            h += 44.;
        }
        if let Some(im) = &st.source
            && !st.disc()
        {
            if !im.caution.is_empty() {
                h += 58.;
            }
            if im.windows() {
                h += if locked { 36. } else { 83. };
            }
        }
        if !st.to_file
            && let Some(d) = &st.drive
        {
            if locked {
                h += 100.;
            }
            if st.running.is_none() {
                h += 53.;
            }
            if !d.warning.is_empty() {
                h += 52.;
            }
            if st.review {
                h += 72.;
            }
        }
        if !locked && (st.choosing || (!st.to_file && st.drive.is_none())) && !st.devices.is_empty()
        {
            h += 20. + st.devices.len().min(4) as f32 * 50.;
            if activation::allow_fixed_disks() {
                h += 57.;
            }
        }
        h.min(612.)
    }
    fn media_header(&self, cx: &Context<Self>) -> Div {
        let st = &self.tools.media;
        let page = &self.tools.pages[&Media];
        if st.check.editing {
            return self.editing_checksum(cx);
        }
        let locked = st.running.is_some() || st.review;
        let path = page.text.clone();
        let hint = if path.is_empty() {
            "Choose a disk image…".to_owned()
        } else {
            label(&PathBuf::from(&path))
        };
        let p = palette();
        bar()
            .px_2()
            .h(dp(43.))
            .gap_1()
            .child(
                row()
                    .id("media-title")
                    .flex_1()
                    .min_w_0()
                    .h(dp(29.))
                    .px_1()
                    .gap_2()
                    .child(icon("disc", 18., p.soft))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(hint),
                    )
                    .when(!locked, |d| {
                        d.rounded(dp(4.))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(p.hover)))
                            .child(icon("chevron-down", 14., p.soft))
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(format!(
                                    "{path}\nChoose a disk image    Ctrl+O"
                                ))
                                .build(w, cx)
                            })
                            .on_activate(cx.listener(|s, _, w, cx| s.choose_input(Media, w, cx)))
                    })
                    .when_some(st.source.as_ref(), |d, im| {
                        d.child(small(format!("{}  ·  {}", im.info, bytes(im.size()))).truncate())
                    })
                    .when(st.reading, |d| d.child(small("Inspecting…"))),
            )
            .when(!locked && st.source.is_some(), |d| {
                d.child(self.checksum_button(cx))
            })
            .child(self.sheet_close(Media, cx))
    }
    fn installer_modes(&self, cx: &Context<Self>) -> Div {
        let st = &self.tools.media;
        let opt = &st.options;
        let p = palette();
        if st.review || st.running.is_some() {
            let mut labels = vec![if opt.windows {
                "Windows installer · UEFI / FAT32"
            } else {
                "Exact copy"
            }];
            if opt.offline {
                labels.push("Local account")
            }
            if opt.legacy_tpm {
                labels.push("Skip TPM check")
            }
            return row()
                .h(dp(27.))
                .flex_shrink_0()
                .child(small(labels.join("  ·  ")));
        }
        let mut tabs = row().gap_1().flex_shrink_0();
        for (installer, title, glyph, tip) in [
            (
                true,
                "Windows installer",
                "usb-flash-drive",
                "Prepare a bootable USB for UEFI PCs. Uses FAT32 and splits large Windows image files automatically.",
            ),
            (
                false,
                "Exact copy",
                "copy",
                "Write the original ISO unchanged, without preparing it for USB boot.",
            ),
        ] {
            tabs = tabs.child(
                view_tab(
                    ("boot-mode", installer as usize),
                    title,
                    glyph,
                    opt.windows == installer,
                )
                .flex_1()
                .justify_center()
                .tooltip(move |w, cx| gpui::component::tooltip::Tooltip::new(tip).build(w, cx))
                .on_activate(cx.listener(move |s, _, _, cx| {
                    let st = &mut s.tools.media;
                    if st.options.windows != installer {
                        st.reset_review();
                        st.options = Options {
                            windows: installer,
                            ..Default::default()
                        };
                        cx.notify();
                    }
                })),
            )
        }
        let mut view = col().flex_shrink_0().child(tabs);
        if opt.windows {
            view=view.child(row().h(dp(35.)).flex_shrink_0().gap_3()
                .bg(effects::active_tab()).px_2()
                .child(form_toggle("media-offline","Allow local account",opt.offline)
                    .tooltip(|w,cx|gpui::component::tooltip::Tooltip::new("Offer an offline account during Windows setup. Availability depends on the Windows version.").build(w,cx))
                    .on_activate(cx.listener(|s,_,_,cx|{let st=&mut s.tools.media;st.reset_review();st.options.offline=!st.options.offline;cx.notify();})))
                .child(form_toggle("media-tpm","Skip TPM check",opt.legacy_tpm)
                    .tooltip(|w,cx|gpui::component::tooltip::Tooltip::new("Skip the TPM eligibility check during setup. Unsupported PCs may miss Windows updates.").build(w,cx))
                    .on_activate(cx.listener(|s,_,_,cx|{let st=&mut s.tools.media;st.reset_review();st.options.legacy_tpm=!st.options.legacy_tpm;cx.notify();})))
                .child(div().flex_1())
                .child(small(if opt.legacy_tpm {"Updates may be limited"} else {"Bootable USB · UEFI"}).truncate()
                    .when(opt.legacy_tpm,|d|d.text_color(rgb(0xd99d53)))));
        } else {
            view = view.child(
                row()
                    .h(dp(35.))
                    .px_2()
                    .gap_2()
                    .bg(effects::active_tab())
                    .child(icon("alert", 16., 0xe5ad57))
                    .child(
                        small("An unchanged Windows ISO usually won’t boot from USB.")
                            .text_color(rgb(p.text))
                            .truncate(),
                    ),
            );
        }
        view
    }
    fn media_devices(&self, mut body: Div, cx: &Context<Self>) -> Div {
        let st = &self.tools.media;
        if st.devices.is_empty() || !st.choosing && (st.drive.is_some() || st.to_file) {
            return body;
        }
        if activation::allow_fixed_disks() {
            body=body.child(notice("Fixed disks enabled for this launch. Verify the model, capacity and all partitions before continuing.",0xee6565))
        }
        for (i, d) in st.devices.iter().enumerate() {
            let drive = d.clone();
            let chosen = st.drive.as_ref() == Some(d);
            let color = if !d.warning.is_empty() {
                0xf07862
            } else if chosen {
                self.accent()
            } else {
                palette().soft
            };
            let description = if d.warning.is_empty() {
                d.details()
            } else {
                d.warning.clone()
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
                    .hover(|d| d.bg(rgb(palette().hover)))
                    .child(icon(
                        if chosen {
                            "check"
                        } else if d.optical {
                            "disc"
                        } else {
                            "usb-flash-drive"
                        },
                        18.,
                        color,
                    ))
                    .child(
                        col()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .child(format!("{}  ·  {}", d.model, d.path())),
                            )
                            .child(small(description.clone()).truncate().text_color(rgb(color))),
                    )
                    .child(small(if d.optical {
                        d.kind.into()
                    } else {
                        format!("{}  ·  {}", d.kind, bytes(d.size))
                    }))
                    .tooltip(move |w, cx| {
                        gpui::component::tooltip::Tooltip::new(description.clone()).build(w, cx)
                    })
                    .on_activate(
                        cx.listener(move |s, _, w, cx| s.media_select(drive.clone(), w, cx)),
                    ),
            );
        }
        body
    }
    fn media_destination(&self, mut bottom: Div, cx: &Context<Self>) -> Div {
        let st = &self.tools.media;
        let p = palette();
        if !st.note.is_empty() && !st.error {
            let full = st.note.clone();
            return bottom
                .child(icon("check-check", 16., 0x49b78e))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .id("media-saved")
                        .child(full.split("  ·  BLAKE3").next().unwrap_or(&full).to_owned())
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                        }),
                )
                .when_some(st.output.clone(), |d, path| {
                    d.child(action("media-reveal", "Show in folder", false).on_activate(
                        cx.listener(move |s, _, w, cx| {
                            s.end_sheet(w, cx);
                            s.reveal_path(path.clone(), false, w, cx)
                        }),
                    ))
                })
                .child(
                    primary_button("media-finish", "Done", true)
                        .on_activate(cx.listener(|s, _, w, cx| s.end_sheet(w, cx))),
                );
        }
        let pick = || {
            cx.listener(|s: &mut Browser, _: &ClickEvent, w, cx| {
                s.pick_field(Pick::Save(Media, 0), w, cx)
            })
        };
        if let Some(d) = &st.drive {
            bottom = bottom.child(
                row()
                    .id("selected-drive")
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .px_1()
                    .h(dp(29.))
                    .rounded(dp(4.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(p.hover)))
                    .child(icon(
                        if d.optical { "disc" } else { "usb-flash-drive" },
                        17.,
                        p.soft,
                    ))
                    .child(div().min_w_0().truncate().child(format!(
                        "{}  ·  {}",
                        d.model,
                        d.path()
                    )))
                    .when(!d.optical, |d0| d0.child(small(bytes(d.size))))
                    .child(icon("chevron-down", 14., p.soft))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        s.tools.media.choosing = !s.tools.media.choosing;
                        cx.notify()
                    })),
            );
        } else if st.to_file {
            let path = self.form_value(Media, 0, cx);
            bottom = bottom
                .when(!st.devices.is_empty(), |d| {
                    d.child(
                        glyph(
                            "select-media-drive",
                            "usb-flash-drive",
                            "Choose a removable drive",
                        )
                        .on_activate(cx.listener(|s, _, _, cx| {
                            s.tools.media.choosing = !s.tools.media.choosing;
                            cx.notify()
                        })),
                    )
                })
                .child(
                    row()
                        .id("choose-image-file")
                        .flex_1()
                        .min_w_0()
                        .px_1()
                        .gap_2()
                        .h(dp(29.))
                        .rounded(dp(4.))
                        .child(icon("folder-open", 16., p.soft))
                        .child(div().flex_1().text_ellipsis_start().child(path.clone()))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(p.hover)))
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(path.clone()).build(w, cx)
                        })
                        .on_activate(pick()),
                );
        } else {
            bottom = bottom.child(
                small(if st.devices.is_empty() {
                    "No removable drives"
                } else {
                    "Select a drive"
                })
                .flex_1()
                .truncate(),
            );
        }
        if !st.to_file {
            bottom =
                bottom.child(action("media-save", "Save image as…", false).on_activate(pick()));
        }
        if st.to_file || st.drive.is_some() {
            bottom = bottom.child(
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
                    d.on_activate(cx.listener(|s, _, w, cx| s.media_review(w, cx)))
                }),
            );
        }
        bottom
    }
    pub(super) fn boot_panel(&self, _width: f32, cx: &Context<Self>) -> Div {
        let p = palette();
        let st = &self.tools.media;
        let locked = st.review || st.running.is_some();
        let mut view = col().child(self.media_header(cx));
        let mut body = col().px_3().py_2().gap_1();
        if let Some(im) = &st.source
            && !st.disc()
        {
            if im.windows() {
                body = body.child(self.installer_modes(cx));
            }
            if !im.caution.is_empty() {
                body = body.child(notice(im.caution.clone(), 0xe5ad57));
            }
        }
        if !locked {
            body = self.media_devices(body, cx);
        }

        if !st.to_file
            && let Some(d) = &st.drive
        {
            if locked {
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
            }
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
        if let Some(error) = st
            .check
            .failure
            .as_deref()
            .filter(|_| !st.check.editing)
            .or_else(|| st.error.then_some(st.note.as_str()))
        {
            let tip = error.to_owned();
            view = view.child(
                row()
                    .h(dp(33.))
                    .flex_shrink_0()
                    .px_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .child(icon("alert", 16., 0xee775e))
                    .child(
                        div()
                            .id("media-problem")
                            .flex_1()
                            .truncate()
                            .child(error.to_owned())
                            .tooltip(move |w, cx| {
                                gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                            }),
                    ),
            );
        }
        let mut bottom = bar().border_t_1().border_b_0().h(dp(45.)).px_3().gap_2();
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
                        d.on_release(cx.listener(|s, _, _, cx| s.media_write(cx)))
                    }),
                )
        } else {
            bottom = self.media_destination(bottom, cx);
        }
        view.child(bottom)
    }
}
