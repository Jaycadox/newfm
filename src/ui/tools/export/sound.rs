use super::*;

impl Export {
    pub(super) fn video_codec(&self) -> Option<Codec> {
        let choices = Codec::choices(&self.format);
        self.codec
            .filter(|v| choices.contains(v))
            .or_else(|| choices.first().copied())
    }
    pub(super) fn copy_streams(&self) -> bool {
        self.video_codec() == Some(Codec::Copy)
    }
    fn rates(&self) -> &'static [u32] {
        match self.format.as_str() {
            "opus" | "webm" => &[16000, 24000, 48000],
            "mp3" | "avi" | "wma" => &[32000, 44100, 48000],
            _ => &[32000, 44100, 48000, 96000],
        }
    }
    pub(super) fn sound_options(&self, opts: &mut Options) {
        let audio = media::audio(&opts.format);
        opts.track = self.track;
        opts.mute = !audio && self.muted;
        if !self.copy_streams() && !opts.mute {
            opts.normalize = self.normalize;
            opts.mono = self.mono;
            opts.sample_rate = self.sample_rate.filter(|n| self.rates().contains(n));
        }
    }
}
fn line(title: &'static str, controls: Div) -> Div {
    row()
        .flex_shrink_0()
        .gap_2()
        .child(small(title).w(dp(83.)))
        .child(controls.flex_1().min_w_0())
}
impl Browser {
    pub(super) fn export_codecs(&self, mut body: Div, cx: &Context<Self>) -> Div {
        let state = &self.tools.export;
        let codecs = Codec::choices(&state.format);
        if codecs.is_empty() {
            return body;
        }
        let mut controls = row().flex_wrap().gap_1();
        for (i, &codec) in codecs.iter().enumerate() {
            controls = controls.child(
                action(
                    ("video-encoder", i),
                    codec.title(),
                    state.video_codec() == Some(codec),
                )
                .on_activate(cx.listener(move |s, _, _, cx| {
                    s.tools.export.codec = Some(codec);
                    s.tools.export.note.clear();
                    cx.notify();
                })),
            );
        }
        body = body.child(line("Codec", controls));
        if state.copy_streams() {
            body = body.child(
                small("Full clip at original quality. The container must support both codecs.")
                    .ml(dp(91.)),
            );
        }
        body
    }
    pub(super) fn export_sound(&self, mut body: Div, cx: &Context<Self>) -> Div {
        let state = &self.tools.export;
        let audio = media::audio(&state.format);
        if matches!(state.format.as_str(), "png" | "jpg" | "gif" | "webp") {
            return body;
        }
        if state.tracks.as_ref().is_some_and(Vec::is_empty) {
            return if audio {
                body.child(small("No audio tracks in this file").ml(dp(91.)))
            } else {
                body
            };
        }
        let enabled = audio || !state.muted;
        let mut sound = row().flex_wrap().gap_1();
        if !audio {
            sound = sound.child(
                form_toggle("export-audio", "Remove audio", state.muted).on_activate(cx.listener(
                    |s, _, _, cx| {
                        s.tools.export.muted = !s.tools.export.muted;
                        cx.notify();
                    },
                )),
            );
        }
        if enabled && !state.copy_streams() {
            sound = sound
                .child(
                    form_toggle("export-mono", "Mix to mono", state.mono).on_activate(cx.listener(
                        |s, _, _, cx| {
                            s.tools.export.mono = !s.tools.export.mono;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    form_toggle("export-normalize", "Normalize", state.normalize)
                        .tooltip(|w, cx| {
                            gpui::component::tooltip::Tooltip::new(
                                "Target −16 LUFS with a −1.5 dB true peak",
                            )
                            .build(w, cx)
                        })
                        .on_activate(cx.listener(|s, _, _, cx| {
                            s.tools.export.normalize = !s.tools.export.normalize;
                            cx.notify();
                        })),
                );
        }
        body = body.child(line("Audio", sound));
        if !enabled {
            return body;
        }
        if let Some(tracks) = &state.tracks
            && let Some(info) = tracks.get(state.track)
        {
            let mut controls = row().gap_1();
            if tracks.len() > 1 {
                for back in [true, false] {
                    controls = controls.child(
                        glyph(
                            ("export-track", back as usize),
                            if back {
                                "chevron-left"
                            } else {
                                "chevron-right"
                            },
                            if back {
                                "Previous audio track"
                            } else {
                                "Next audio track"
                            },
                        )
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            let st = &mut s.tools.export;
                            if let Some(t) = &st.tracks
                                && !t.is_empty()
                            {
                                let n = t.len();
                                st.track = (st.track + if back { n - 1 } else { 1 }) % n;
                                cx.notify();
                            }
                        })),
                    );
                }
                controls = controls.child(small(format!("{} / {}", state.track + 1, tracks.len())));
            }
            body = body.child(line(
                "Track",
                controls.child(small(info.clone()).flex_1().truncate()),
            ));
        }
        if !state.copy_streams() {
            let mut choices = row().flex_wrap().gap_1();
            let rates = state.rates();
            let selected = state.sample_rate.filter(|n| rates.contains(n));
            for (i, hz) in std::iter::once(None)
                .chain(rates.iter().copied().map(Some))
                .enumerate()
            {
                let title = hz.map_or_else(
                    || "Auto".to_string(),
                    |n| format!("{} kHz", f64::from(n) / 1000.),
                );
                choices =
                    choices.child(action(("export-hz", i), title, hz == selected).on_activate(
                        cx.listener(move |s, _, _, cx| {
                            s.tools.export.sample_rate = hz;
                            cx.notify();
                        }),
                    ));
            }
            body = body.child(line("Sample rate", choices))
        }
        body
    }
}
