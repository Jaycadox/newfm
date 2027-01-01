use super::*;
mod batch;
mod pdf;
mod sound;
use pdf::Pages;
mod visual;
use crate::{
    convert::{
        self, Codec, Options, Quality, Source,
        animation::{self, Playback},
    },
    job::Progress,
};
use anyhow::{Context as _, Result, ensure};
#[derive(Default)]
pub(super) struct Export {
    paths: Arc<[PathBuf]>,
    batch: batch::Review,
    pages: Pages,
    page_count: Option<u32>,
    kind: Option<Source>,
    format: String,
    quality: Quality,
    animation: bool,
    playback: Playback,
    muted: bool,
    mono: bool,
    codec: Option<Codec>,
    tracks: Option<Vec<String>>,
    track: usize,
    normalize: bool,
    sample_rate: Option<u32>,
    metadata: String,
    tables: Vec<String>,
    note: String,
    done: Option<PathBuf>,
    ticket: Arc<()>,
    pub(super) running: Option<Progress>,
    pub(super) visual: visual::Visual,
}
enum Completed {
    Single(PathBuf, u64),
    Batch(convert::batch::Plan),
}
fn target_for(paths: &[PathBuf], ext: &str) -> PathBuf {
    let Some(p) = paths.first() else {
        return PathBuf::new();
    };
    if paths.len() > 1 {
        p.parent().unwrap_or(p).to_owned()
    } else {
        convert::destination(p, ext)
    }
}
impl Browser {
    pub fn convert_files(
        &mut self,
        mut paths: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        paths.sort();
        let single = (paths.len() == 1).then(|| paths[0].clone());
        self.open_tool(Convert, Side::Tab, single, w, cx);
        if paths.len() > 1
            && self.tools.export.running.is_none()
            && self.tools.export.paths.as_ref() != paths
        {
            self.export_load(paths, w, cx);
        }
    }
    pub(super) fn export_load(
        &mut self,
        paths: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tools.export.running.is_some() {
            return;
        }
        let mut state = Export {
            paths: paths.into(),
            ..Default::default()
        };
        state.kind = state
            .paths
            .first()
            .and_then(|p| convert::source(&convert::extension(p)));
        if let Some(k) = state.kind {
            if state
                .paths
                .iter()
                .any(|p| convert::source(&convert::extension(p)) != Some(k))
            {
                state.kind = None;
                state.note = "Select files from a single media or document family".into();
            } else {
                state.format = k.formats()[0].to_string();
                let paths = state.paths.clone();
                let ticket = Arc::downgrade(&state.ticket);
                let info = cx.background_executor().spawn(async move {
                    let mut n = 0u64;
                    for path in paths.iter() {
                        if ticket.strong_count() == 0 {
                            return None;
                        }
                        let meta = path.symlink_metadata().ok()?;
                        if !path.is_absolute() || !meta.is_file() {
                            return None;
                        }
                        n = n.saturating_add(meta.len())
                    }
                    let mut result = bytes(n);
                    let mut dims = ((0, 0), 0.);
                    let mut tracks = None;
                    if paths.len() == 1
                        && matches!(k, Source::Video | Source::Audio)
                        && let Ok(p) = convert::probe(&paths[0])
                    {
                        dims = ((p.w, p.h), p.duration);
                        tracks = Some(p.tracks);
                        if p.w > 0 {
                            result.push_str(&format!("  ·  {} × {}", p.w, p.h))
                        }
                        result.push_str(&format!("  ·  {:.2} s  ·  {}", p.duration, p.codec))
                    }
                    let tables = (k == Source::Sqlite).then(|| database::names(&paths[0]));
                    let pages = if k == Source::Pdf && paths.len() == 1 {
                        media::pdf::info(&paths[0]).map(|(n, _)| {
                            result.push_str(&format!("  ·  {n} pages"));
                            n
                        })
                    } else {
                        None
                    };
                    let animated = if k != Source::Image {
                        false
                    } else if paths.len() > 1 {
                        paths.iter().any(|p| animation::candidate(p))
                    } else if let Some(meta) = animation::info(&paths[0]) {
                        let loops = match meta.plays {
                            0 => "loops".into(),
                            1 => "plays once".into(),
                            n => format!("{n} plays"),
                        };
                        result.push_str(&format!("  ·  {} frames  ·  {loops}", meta.count));
                        true
                    } else {
                        animation::candidate(&paths[0]) && n > 64 << 20
                    };
                    Some((ticket, result, dims, tables, tracks, pages, animated))
                });
                cx.spawn(async move |view, cx| {
                    if let Some((ticket, result, dims, tables, tracks, pages, animated)) =
                        info.await
                        && ticket.strong_count() > 0
                    {
                        let _ = view.update(cx, |s, cx| {
                            if let Some(tables) = tables {
                                match tables {
                                    Ok(names) if names.is_empty() => {
                                        s.tools.export.note = "No ordinary tables".into()
                                    }
                                    Ok(names) => s.tools.export.tables = names,
                                    Err(e) => {
                                        s.tools.export.note = format!("Cannot read tables · {e:#}")
                                    }
                                }
                            }
                            s.tools.export.animation = animated;
                            s.tools.export.page_count = pages;
                            s.tools.export.tracks = tracks;
                            s.tools.export.metadata = result;
                            s.tools.export.visual.metadata(dims.0, dims.1);
                            s.export_frame(cx);
                            cx.notify()
                        });
                    }
                })
                .detach()
            }
        } else if !state.paths.is_empty() {
            state.note =
                "Unsupported input. Choose media, an image, a document or structured data.".into()
        }
        let title = if state.paths.len() > 1 {
            format!("{} files selected", state.paths.len())
        } else {
            state
                .paths
                .first()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        self.set_tool_input(Convert, title, w, cx);
        let path = state.target();
        let current = if state.kind == Some(Source::Pdf) && state.paths.len() == 1 {
            self.media.page_at(&state.paths[0]).unwrap_or(1)
        } else {
            1
        }
        .to_string();
        let save_path = path.display().to_string();
        let mut controls = vec![
            ("Destination", save_path.as_str()),
            ("Optional · 8 MB", ""),
            (
                if state.kind == Some(Source::Pdf) {
                    "2048 px"
                } else {
                    "Original width"
                },
                "",
            ),
            ("x, y, width, height", ""),
            ("0:00", ""),
            ("End of file", ""),
            ("Original FPS", ""),
            ("Page", current.as_str()),
        ];
        let (table, filter) = if state.kind == Some(Source::Sqlite) && state.paths.len() == 1 {
            self.database
                .export_choice(&state.paths[0])
                .unwrap_or_default()
        } else {
            Default::default()
        };
        if state.kind == Some(Source::Sqlite) {
            controls.extend([
                ("Select table by name", table.as_str()),
                ("All rows", filter.as_str()),
            ]);
        }
        if state.kind == Some(Source::Pdf) {
            controls.push(("1, 3–5, 9", ""));
        }
        self.form_fields(Convert, &controls, w, cx);
        if let Some(old) = self.tools.export.visual.frame.take() {
            cx.drop_image(old, None)
        }
        self.tools.export = state;
        self.export_plan(cx);
        for (i, f) in self.tools.pages[&Convert].fields.iter().enumerate() {
            cx.subscribe(f, move |s, _, ev, cx| {
                if matches!(ev, EditEvent::Change) {
                    if i == 0 {
                        s.export_plan(cx);
                    }
                    if matches!(i, 2 | 7 | 8) && s.tools.export.kind == Some(Source::Pdf) {
                        s.export_frame(cx);
                    }
                    cx.notify()
                }
            })
            .detach();
        }

        cx.notify()
    }
    fn export_format(&mut self, fmt: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.tools.export;
        if state.running.is_some() {
            return;
        }
        let old = state.target();
        let was_folder = state.page_folder();
        state.format = fmt.into();
        if state.paths.len() == 1 {
            let dest = state.target();
            let input = &self.tools.pages[&Convert].fields[0];
            input.update(cx, |i, cx| {
                let path = PathBuf::from(i.value().to_string());
                let path = if path == old || path == state.paths[0] {
                    dest
                } else if state.page_folder() {
                    if was_folder {
                        path
                    } else {
                        convert::pdf::folder(&path)
                    }
                } else {
                    path.with_extension(fmt)
                };
                i.set_value(path.display().to_string(), w, cx)
            });
        }
        state.note.clear();
        if state.kind == Some(Source::Pdf) {
            self.export_frame(cx)
        }
        self.export_plan(cx);
        cx.notify()
    }
    fn export_settings(&self, cx: &App) -> Result<(PathBuf, Options)> {
        let state = &self.tools.export;
        let k = state.kind.context("Select a file")?;
        let fmt = &state.format;
        let text = |i| self.form_value(Convert, i, cx);
        let path = PathBuf::from(text(0));
        let batch = state.paths.len() > 1;
        ensure!(
            path.is_absolute() && (batch || path.file_name().is_some()),
            "Enter an absolute output path"
        );
        if !batch {
            ensure!(
                state.page_folder() || &convert::extension(&path) == fmt,
                "Use a .{fmt} extension for this format"
            );
            ensure!(
                state.paths[0] == PathBuf::from(&self.tools.pages[&Convert].text),
                "Press Enter to load the new input path"
            )
        }
        let mut opts = Options {
            format: fmt.clone(),
            quality: state.quality,
            playback: state.playback,
            ..Default::default()
        };
        if k == Source::Sqlite {
            opts.table = text(8);
            opts.filter = text(9);
            ensure!(
                state.tables.contains(&opts.table),
                "Choose a table to export"
            );
        }
        if target_available(k, fmt) && !state.copy_streams() {
            opts.limit = convert::limit(&text(1))?
        }
        if matches!(k, Source::Video | Source::Audio) {
            opts.codec = state.video_codec();
            state.sound_options(&mut opts);
            if state.copy_streams() {
                return Ok((path, opts));
            }
            opts.start = convert::seconds(&text(4))?;
            if !text(5).trim().is_empty() {
                opts.end = Some(convert::seconds(&text(5))?)
            }
        }
        if visual(k, fmt) {
            if !text(2).is_empty() {
                opts.width = Some(text(2).parse().context("Invalid width")?)
            }
            opts.crop = convert::crop(&text(3))?;
            if k == Source::Video && !text(6).is_empty() {
                opts.fps = Some(text(6).parse().context("Invalid FPS")?)
            }
            if k == Source::Pdf {
                opts.pages = self.page_text(cx);
                opts.page_folder = state.page_folder();
                if !opts.page_folder {
                    ensure!(
                        opts.pages.trim().parse::<u32>().is_ok_and(|n| n > 0),
                        "Enter a page number starting at 1"
                    );
                }
                if let Some(n) = state.page_count {
                    convert::pdf::pages(&opts.pages, n)?;
                }
            }
        }
        Ok((path, opts))
    }
    fn export_start(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.tools.export.running.is_some() {
            return;
        }
        let (destination, opts) = match self.export_settings(cx) {
            Ok(v) => v,
            Err(e) => {
                self.tools.export.note = format!("{e:#}");
                cx.notify();
                return;
            }
        };
        let s = &mut self.tools.export;
        s.note.clear();
        s.done = None;
        s.batch.ticket = Arc::new(());
        let inputs = s.paths.clone();
        let policy = s.batch.conflict;
        let progress = Progress::default();
        s.running = Some(progress.clone());
        self.busy = true;
        cx.spawn(async move |view, cx| {
            let report = progress.clone();
            let job = cx
                .background_executor()
                .spawn(async move {
                    if inputs.len() == 1 {
                        let n = convert::run(&inputs[0], &destination, &opts, &report)?;
                        Ok::<_, anyhow::Error>(Completed::Single(destination, n))
                    } else {
                        Ok(Completed::Batch(convert::batch::execute(
                            &inputs,
                            &destination,
                            &opts,
                            policy,
                            &report,
                        )?))
                    }
                })
                .await;
            let _ = view.update(cx, |s, cx| {
                let state = &mut s.tools.export;
                match job {
                    Ok(Completed::Single(path, n)) => {
                        state.note = format!("Saved {}  ·  {}", label(&path), bytes(n));
                        state.done = Some(path);
                    }
                    Ok(Completed::Batch(plan)) => state.finish_batch(plan, progress.cancelled()),
                    Err(_) if progress.cancelled() => state.note = "Cancelled".into(),
                    Err(e) => state.note = format!("{e:#}"),
                }
                state.running = None;
                s.busy = false;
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
                        if s.tools.export.running.is_some() {
                            cx.notify();
                            true
                        } else {
                            false
                        }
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
    pub(super) fn export_key(
        &mut self,
        key: &str,
        ctrl: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "enter" if ctrl => self.export_start(cx),
            "enter" => {
                let text = &self.tools.pages[&Convert].text;
                if *text == format!("{} files selected", self.tools.export.paths.len()) {
                    return true;
                }
                let p = text
                    .strip_prefix("~/")
                    .map(|tail| home().join(tail))
                    .unwrap_or_else(|| PathBuf::from(text));
                self.export_load(vec![p], w, cx)
            }
            "escape" => self.layout_close(Item::Tool(Convert), w, cx),
            _ => return false,
        }
        true
    }
    pub(super) fn export_panel(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.tools.export;
        let page = &self.tools.pages[&Convert];
        let busy = state.running.is_some();
        let mut top = bar().child(panel_input(&page.input)).child(
            glyph("load-input", "folder-open", "Load input path    Enter").on_click(cx.listener(
                |s, _, w, cx| {
                    s.export_key("enter", false, w, cx);
                },
            )),
        );
        if busy {
            top = top.child(
                action("stop-export", "Cancel", false)
                    .text_color(rgb(0xef7878))
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(job) = &s.tools.export.running {
                            job.cancel();
                            cx.notify()
                        }
                    })),
            )
        } else if state.kind.is_some() {
            top = top.child(
                action("convert", "Convert", true)
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new(
                            "Export without overwriting    Ctrl+Enter",
                        )
                        .build(w, cx)
                    })
                    .on_click(cx.listener(|s, _, _, cx| s.export_start(cx))),
            )
        }
        let mut view = col().child(top);
        if let Some(progress) = &state.running {
            let (status, f) = progress.status();
            let percent = format!("{:.0}%", 100. * f);
            view = view
                .child(bar().child(small(status).flex_1()).child(small(percent)))
                .child(meter(f, self.accent(), 3.));
        }
        if !state.note.is_empty() {
            view = view.child(
                bar()
                    .child(div().flex_1().min_w_0().child(state.note.clone()))
                    .when_some(state.done.clone(), |d, path| {
                        d.child(action("show-export", "Show in folder", false).on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.reveal_path(path.clone(), false, w, cx)
                            }),
                        ))
                    }),
            )
        }
        if busy {
            return view.child(
                section(format!(
                    "{}  →  {}",
                    if state.paths.len() == 1 {
                        label(&state.paths[0])
                    } else {
                        format!("{} files", state.paths.len())
                    },
                    state.format.to_uppercase()
                ))
                .px_3(),
            );
        }
        let Some(k) = state.kind else {
            return view.child(
                small("Select files in a folder and choose Convert files, or enter a path above.")
                    .p_3(),
            );
        };
        let fmt = state.format.as_str();
        let mut body = col().gap_2().px_3().py_2();
        body = body.child(section(format!(
            "{}  ·  {}",
            if state.paths.len() > 1 {
                format!("{} files", state.paths.len())
            } else {
                label(&state.paths[0])
            },
            state.metadata
        )));
        let groups = if k == Source::Video {
            vec!["Video", "Extract audio", "Still frame"]
        } else {
            vec!["Format"]
        };
        for (j, title) in groups.into_iter().enumerate() {
            let mut choices = row().gap_1().flex_1().flex_wrap();
            for (index, &option) in k.formats().iter().enumerate() {
                if k == Source::Video
                    && j != if media::audio(option) {
                        1
                    } else if matches!(option, "jpg" | "png") {
                        2
                    } else {
                        0
                    }
                {
                    continue;
                }
                choices = choices.child(
                    action(
                        ("export-type", index),
                        option.to_ascii_uppercase(),
                        fmt == option,
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.export_format(option, w, cx))),
                );
            }
            body = body.child(
                row()
                    .gap_2()
                    .flex_shrink_0()
                    .child(small(title).w(dp(83.)))
                    .child(choices),
            );
        }
        body = body.child(row().flex_shrink_0().child(self.form_field(
            Convert,
            0,
            if state.paths.len() > 1 {
                "Save folder"
            } else if state.page_folder() {
                "New folder"
            } else {
                "Save as"
            },
        )));
        if k == Source::Sqlite {
            body = body.child(
                row()
                    .flex_shrink_0()
                    .child(self.form_field(Convert, 8, "Table")),
            );
            let field = &self.tools.pages[&Convert].fields[8];
            let value = field.read(cx).value().to_string();
            let text = value.to_lowercase();
            let selected = state.tables.contains(&value);
            let mut choices = row().ml(dp(91.)).flex_wrap().gap_1().flex_shrink_0();
            for (i, name) in state
                .tables
                .iter()
                .enumerate()
                .filter(|(_, n)| selected || n.to_lowercase().contains(&text))
                .take(14)
            {
                let f = field.clone();
                let n = name.clone();
                choices = choices.child(
                    action(("db-export-table", i), name.clone(), name == &value)
                        .max_w_full()
                        .truncate()
                        .on_click(move |_, w, cx| {
                            f.update(cx, |field, cx| field.set_value(n.clone(), w, cx));
                        }),
                );
            }
            body = body
                .child(choices)
                .child(
                    row()
                        .flex_shrink_0()
                        .child(self.form_field(Convert, 9, "Filter")),
                )
                .child(
                    small(if fmt.starts_with("json") {
                        "All matching rows · BLOB values use $hex objects"
                    } else {
                        "All matching rows · BLOB values use 0x hex · NULL is empty"
                    })
                    .ml(dp(91.)),
                );
        }
        if k == Source::Pdf && fmt != "txt" {
            body = body.child(self.page_controls(cx));
        }
        if k == Source::Video {
            body = self.export_codecs(body, cx);
        }
        if state.animation {
            let mut choices = row()
                .flex_shrink_0()
                .gap_1()
                .flex_wrap()
                .child(small("Playback").w(dp(87.)));
            if animation::output_format(fmt) {
                for (i, (mode, title)) in [
                    (Playback::Original, "Original"),
                    (Playback::Forever, "Loop"),
                    (Playback::Once, "Once"),
                    (Playback::First, "First frame"),
                ]
                .into_iter()
                .enumerate()
                {
                    choices = choices.child(
                        action(("playback", i), title, state.playback == mode).on_click(
                            cx.listener(move |s, _, _, cx| {
                                s.tools.export.playback = mode;
                                cx.notify()
                            }),
                        ),
                    );
                }
            } else {
                choices = choices.child(small("First frame"));
            }
            body = body.child(choices);
        }
        let fits = target_available(k, fmt) && !state.copy_streams();
        let animation = k == Source::Video && matches!(fmt, "gif" | "webp");
        if fits || animation {
            let mut d = row()
                .flex_shrink_0()
                .gap_2()
                .child(small("Quality").w(dp(83.)));
            let mut presets = row().flex_1().flex_wrap().gap_1();
            use Quality::*;
            for (i, (quality, name)) in [
                (Small, "Small"),
                (Balanced, "Balanced"),
                (High, "High"),
                (Maximum, "Maximum"),
            ]
            .into_iter()
            .enumerate()
            {
                presets = presets.child(
                    action(("quality", i), name, state.quality == quality).on_click(cx.listener(
                        move |s, _, _, cx| {
                            s.tools.export.quality = quality;
                            cx.notify()
                        },
                    )),
                );
            }
            if !matches!(k, Source::Image | Source::Pdf) || fmt == "jpg" {
                d = d.child(presets);
                body = body.child(d)
            }
            if fits {
                body = body.child(row().flex_shrink_0().child(self.form_field(
                    Convert,
                    1,
                    if state.page_folder() {
                        "Per page"
                    } else {
                        "Target size"
                    },
                )));
            }
            if k == Source::Image {
                body = body.child(small("A size target may reduce dimensions to fit.").ml(dp(91.)))
            }
        }
        if visual(k, fmt) && !state.copy_streams() {
            body = body
                .child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(self.form_field(
                            Convert,
                            2,
                            if k == Source::Pdf {
                                "Long edge"
                            } else {
                                "Width"
                            },
                        ))
                        .when(k == Source::Video && width > 430., |d| {
                            d.child(self.form_field(Convert, 6, "FPS"))
                        }),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .child(self.form_field(Convert, 3, "Crop")),
                );
            if k == Source::Video && width <= 430. {
                body = body.child(
                    row()
                        .flex_shrink_0()
                        .child(self.form_field(Convert, 6, "FPS")),
                )
            }
        }
        if matches!(k, Source::Video | Source::Audio) {
            if !state.copy_streams() {
                body = body.child(
                    row()
                        .flex_shrink_0()
                        .gap_2()
                        .child(self.form_field(Convert, 4, "Start"))
                        .child(self.form_field(Convert, 5, "End")),
                );
            }
            body = self.export_sound(body, cx);
        }
        if state.paths.len() > 1 {
            body = body.child(self.export_names(cx));
        }
        let room = if width > 860. {
            (width * 0.43).min(700.)
        } else {
            (width - 32.).max(100.)
        };
        if let Some(visual) = self.export_visual(room, cx) {
            if width > 860. {
                body = row()
                    .items_start()
                    .gap_3()
                    .child(body.flex_1().min_w_0())
                    .child(visual.mt_3().mr_3())
            } else {
                body = body.child(visual.mt_3())
            }
        }
        view.child(self.tool_scroll(Convert, body, cx))
    }
}
fn visual(k: Source, fmt: &str) -> bool {
    matches!(k, Source::Image | Source::Video | Source::Pdf) && !media::audio(fmt) && fmt != "txt"
}
fn target_available(k: Source, fmt: &str) -> bool {
    k == Source::Image
        || k == Source::Pdf && fmt != "txt"
        || matches!(k, Source::Video | Source::Audio)
            && !matches!(
                fmt,
                "wav" | "flac" | "aiff" | "gif" | "png" | "jpg" | "webp"
            )
}
