use super::*;
use crate::{helper, runner};
use std::process::{Command, Stdio};
mod codecs;
pub use codecs::Codec;
mod execute;
use execute::execute;
#[derive(Default, Clone, Debug)]
pub struct Probe {
    pub duration: f64,
    pub w: u32,
    pub h: u32,
    pub has_audio: bool,
    pub codec: String,
    pub tracks: Vec<String>,
}
pub fn probe(path: &Path) -> Result<Probe> {
    let mut cmd = Command::new(runner::executable("ffprobe").unwrap_or_else(|| "ffprobe".into()));
    crate::Browser::host_environment(&mut cmd);
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-show_entries",
        "stream=codec_type,codec_name,width,height,duration,sample_rate,channels:stream_disposition=attached_pic:stream_tags=language,title:stream_side_data=rotation:format=duration",
        "-of",
        "json",
    ])
    .arg(path);
    let data =
        helper::output(&mut cmd, 10, 1 << 20).context("ffprobe could not read the source")?;
    let data: serde_json::Value = serde_json::from_slice(&data)?;
    let duration = |obj: &serde_json::Value| {
        obj["duration"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.)
            .unwrap_or(0.)
    };
    let mut p = Probe {
        duration: duration(&data["format"]),
        ..Default::default()
    };
    let mut labels = vec![];
    for st in data["streams"].as_array().context("No media streams")? {
        p.duration = p.duration.max(duration(st));
        match st["codec_type"].as_str() {
            Some("video") if p.w == 0 && st["disposition"]["attached_pic"].as_u64() != Some(1) => {
                p.w = st["width"].as_u64().unwrap_or_default() as u32;
                p.h = st["height"].as_u64().unwrap_or_default() as u32;
                if st["side_data_list"].as_array().is_some_and(|s| {
                    s.iter().any(|v| {
                        v["rotation"]
                            .as_i64()
                            .is_some_and(|v| v.rem_euclid(180) == 90)
                    })
                }) {
                    std::mem::swap(&mut p.w, &mut p.h);
                }
            }
            Some("audio") => {
                p.has_audio = true;
                let mut tags = vec![];
                for k in ["language", "title"] {
                    if let Some(s) = st["tags"][k]
                        .as_str()
                        .filter(|s| !s.is_empty() && *s != "und")
                    {
                        tags.push(
                            s.chars()
                                .filter(|c| !c.is_control())
                                .take(32)
                                .collect::<String>(),
                        );
                    }
                }
                if let Some(s) = st["codec_name"].as_str() {
                    tags.push(s.to_string());
                }
                if let Some(ch) = st["channels"].as_u64() {
                    tags.push(format!("{ch} ch"));
                }
                if let Some(hz) = st["sample_rate"].as_str() {
                    tags.push(format!("{hz} Hz"));
                }
                p.tracks.push(tags.join(", "));
            }
            _ => continue,
        }
        if let Some(c) = st["codec_name"].as_str() {
            if !labels.contains(&c) && labels.len() < 6 {
                labels.push(c)
            }
        }
    }
    p.codec = labels.join(" + ");
    Ok(p)
}
fn video_filter(opts: &Options, probe: &Probe, even: bool) -> Result<String> {
    let mut filters = vec![];
    if let Some([x, y, w, h]) = opts.crop {
        ensure!(
            x + w <= probe.w && y + h <= probe.h,
            "Crop is outside the video"
        );
        filters.push(format!("crop={w}:{h}:{x}:{y}:exact=1"))
    }
    if let Some(width) = opts.width {
        let width = if even { width & !1 } else { width };
        ensure!(width > 0);
        filters.push(format!("scale={width}:-2:flags=lanczos"));
    } else if even {
        filters.push("pad=ceil(iw/2)*2:ceil(ih/2)*2".into())
    }
    if let Some(fps) = opts.fps {
        filters.push(format!("fps={fps}"))
    }
    Ok(filters.join(","))
}
pub(super) fn encode(input: &Path, out: &Path, opts: &Options, progress: &Progress) -> Result<()> {
    let p = probe(input)?;
    let target = opts.format.as_str();
    let audio = media::audio(target);
    let frame = matches!(target, "jpg" | "png");
    let animation = matches!(target, "gif" | "webp");
    let video = !audio && !frame && !animation;
    let muted = !p.has_audio || (opts.mute && !audio) || frame || animation;
    let codecs = Codec::choices(target);
    let codec = opts.codec.or_else(|| codecs.first().copied());
    ensure!(
        codec.is_none_or(|v| codecs.contains(&v)) && video == codec.is_some(),
        "Incompatible video codec"
    );
    let copy = codec == Some(Codec::Copy);
    ensure!(
        !copy
            || (opts.limit.is_none()
                && opts.crop.is_none()
                && opts.fps.is_none()
                && opts.width.is_none()
                && opts.start == 0.
                && opts.end.is_none()
                && !opts.normalize
                && !opts.mono
                && opts.sample_rate.is_none()),
        "Copy streams requires the full, unmodified clip"
    );
    ensure!(
        muted || opts.track < p.tracks.len(),
        "This audio track is unavailable"
    );
    ensure!(!audio || p.has_audio, "No audio track in this file");
    ensure!(audio || p.w > 0, "No video stream");
    ensure!(
        p.duration <= 0. || opts.start < p.duration,
        "Start exceeds source duration"
    );
    let end = opts.end.map_or(p.duration, |v| {
        if p.duration > 0. {
            v.min(p.duration)
        } else {
            v
        }
    });
    let duration = end - opts.start;
    ensure!(
        duration > 0. || opts.end.is_none() && p.duration == 0.,
        "End must be after start"
    );
    ensure!(
        opts.limit.is_none() || duration > 0.0,
        "Target size requires a known duration"
    );
    ensure!(
        opts.limit.is_none()
            || !matches!(
                target,
                "wav" | "aiff" | "flac" | "gif" | "webp" | "png" | "jpg"
            ),
        "Use a lossy audio or video format for a size target"
    );
    let mut rate = opts
        .limit
        .map(|bytes| (bytes as f64 * 8.0 * 0.94 / duration / 1000.) as u32);
    let log = out.parent().unwrap().join("video-pass");
    let ffmpeg =
        runner::executable("ffmpeg").context("Install full FFmpeg for audio and video exports")?;
    for attempt in 0..3 {
        let mut ab = opts.quality.pick([96, 160, 224, 320]);
        if let Some(kbps) = rate {
            if audio {
                ensure!(kbps >= 16, "Target too small for this audio duration");
                ab = kbps.min(320)
            } else if !muted {
                ab = (kbps / 6).clamp(48, 160).min(ab)
            }
        }
        if muted && !audio {
            ab = 0
        }
        let vb = rate.unwrap_or(0).saturating_sub(ab);
        if video && rate.is_some() {
            ensure!(
                vb >= 64,
                "Target too small for this duration. Trim the clip or increase the target."
            )
        }
        let passes = if video && rate.is_some() && codec != Some(Codec::Hevc) {
            2
        } else {
            1
        };
        for pass in 1..=passes {
            let first = pass != passes;
            let mut cmd = Command::new(&ffmpeg);
            crate::Browser::host_environment(&mut cmd);
            cmd.args([
                "-hide_banner",
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-progress",
                "pipe:1",
                "-nostats",
                "-filter_threads",
                "2",
                "-threads",
                "4",
                "-protocol_whitelist",
                "file",
            ]);
            if opts.start > 0. {
                cmd.arg("-ss").arg(opts.start.to_string());
            }
            cmd.arg("-i").arg(input);
            if opts.end.is_some() {
                cmd.arg("-t").arg(duration.to_string());
            }
            cmd.args(["-map_metadata", "-1", "-map_chapters", "-1", "-sn", "-dn"]);
            if !audio {
                cmd.args(["-map", "0:V:0"]);
                let mut vf = video_filter(opts, &p, video && !copy)?;
                if animation {
                    codecs::animation(&mut cmd, &mut vf, opts);
                }
                if !vf.is_empty() {
                    cmd.arg("-vf").arg(vf);
                }
                if frame {
                    cmd.args([
                        "-frames:v",
                        "1",
                        "-update",
                        "1",
                        "-q:v",
                        &opts.quality.pick([9, 5, 3, 2]).to_string(),
                    ]);
                } else if let Some(codec) = codec {
                    codec.configure(&mut cmd, opts);
                    if rate.is_some() {
                        cmd.arg("-b:v").arg(format!("{vb}k"));
                    }
                    if passes == 2 {
                        cmd.arg("-pass")
                            .arg(pass.to_string())
                            .arg("-passlogfile")
                            .arg(&log);
                    }
                }
            }
            if first || muted {
                cmd.arg("-an");
            } else {
                codecs::sound(&mut cmd, opts, ab, copy)?;
            }
            if first {
                cmd.args(["-f", "null", "-"]);
            } else {
                if matches!(target, "mp4" | "mov" | "m4a") {
                    cmd.args(["-movflags", "+faststart"]);
                }
                cmd.arg(out);
            }
            let step = if first {
                "Analyzing"
            } else if copy {
                "Copying streams"
            } else if audio {
                "Encoding audio"
            } else if frame {
                "Extracting frame"
            } else {
                "Encoding"
            };
            let label = if attempt > 0 {
                format!("{step} (adjusting size)")
            } else {
                step.into()
            };
            let weight = 0.94 / passes as f32;
            execute(
                cmd,
                label,
                duration,
                progress,
                0.02 + weight * (pass - 1) as f32,
                weight,
            )?;
        }
        if let (Some(cap), Some(previous)) = (opts.limit, rate) {
            let n = fs::metadata(out)?.len();
            if n > cap {
                rate = Some((previous as f64 * cap as f64 / n as f64 * 0.92) as u32);
                continue;
            }
        }
        break;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder;
    use std::io::BufReader;
    #[test]
    fn selected_audio_lossless_remux_and_animated_frames() -> Result<()> {
        if runner::executable("ffmpeg").is_none() || runner::executable("ffprobe").is_none() {
            return Ok(());
        }
        let d = tempfile::tempdir()?;
        let input = d.path().join("input.mp4");
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=176x96:r=12:d=1",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=44100:cl=stereo:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=700:d=1",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-metadata:s:a:1",
            "language=fra",
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-c:a",
            "aac",
        ])
        .arg(&input);
        ensure!(cmd.status()?.success());
        let p = probe(&input)?;
        assert_eq!(p.tracks.len(), 2);
        assert!(p.tracks[1].contains("fra"));
        let out = d.path().join("test.wav");
        let mut options = Options {
            format: "wav".into(),
            track: 1,
            mono: true,
            normalize: true,
            sample_rate: Some(32000),
            ..Default::default()
        };
        let job = Progress::default();
        run(&input, &out, &options, &job)?;
        let audio = probe(&out)?;
        assert!(audio.tracks[0].contains("32000 Hz") && audio.tracks[0].contains("1 ch"));
        assert!(fs::read(&out)?[1024..].iter().any(|&v| v != 0));
        options.track = 2;
        assert!(run(&input, &d.path().join("missing.wav"), &options, &job).is_err());
        let copy = d.path().join("repacked.mkv");
        options = Options {
            format: "mkv".into(),
            codec: Some(Codec::Copy),
            track: 1,
            ..Default::default()
        };
        run(&input, &copy, &options, &job)?;
        let moved = probe(&copy)?;
        assert_eq!(moved.tracks.len(), 1);
        assert_eq!(moved.codec, p.codec);
        // Compare the video packet data, independent of container metadata.
        let stream = |file: &Path| {
            Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(file)
                .args(["-map", "0:V:0", "-c", "copy", "-f", "hash", "-"])
                .output()
        };
        let before = stream(&input)?;
        let after = stream(&copy)?;
        assert!(before.status.success() && after.status.success() && !before.stdout.is_empty());
        assert_eq!(before.stdout, after.stdout);
        options.crop = Some([0, 0, 8, 8]);
        assert!(run(&input, &d.path().join("invalid.mkv"), &options, &job).is_err());
        for ext in ["gif", "webp"] {
            let out = destination(&input, ext);
            let o = Options {
                format: ext.into(),
                width: Some(144),
                fps: Some(8),
                ..Default::default()
            };
            if ext == "webp" && !has_encoder("libwebp") {
                continue;
            }
            run(&input, &out, &o, &job)?;
            let src = BufReader::new(fs::File::open(out)?);
            let frames = if ext == "gif" {
                image::codecs::gif::GifDecoder::new(src)?.into_frames()
            } else {
                image::codecs::webp::WebPDecoder::new(src)?.into_frames()
            };
            let frames = frames.collect_frames()?;
            assert_eq!(frames.len(), 8);
            assert_eq!(frames[0].buffer().width(), 144);
            assert!(frames[0].buffer() != frames[7].buffer());
        }
        Ok(())
    }
    fn has_encoder(name: &str) -> bool {
        Command::new("ffmpeg")
            .args(["-v", "error", "-encoders"])
            .output()
            .is_ok_and(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .any(|line| line.split_whitespace().nth(1) == Some(name))
            })
    }
    #[test]
    #[ignore = "test optional encoders available on this host"]
    fn extra_codecs() -> Result<()> {
        let d = tempfile::tempdir()?;
        let input = d.path().join("input.mp4");
        ensure!(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=160x120:r=12:d=1",
                    "-c:v",
                    "libx264",
                    "-threads",
                    "1"
                ])
                .arg(&input)
                .status()?
                .success()
        );
        for (codec, encoder, label, target) in [
            (Codec::Hevc, "libx265", "hevc", "mp4"),
            (Codec::Av1, "libaom-av1", "av1", "webm"),
            (Codec::Vp9, "libvpx-vp9", "vp9", "mkv"),
            (Codec::Mpeg4, "mpeg4", "mpeg4", "avi"),
        ] {
            if !has_encoder(encoder) {
                continue;
            }
            for limit in [None, Some(50 << 10)] {
                let o = Options {
                    format: target.into(),
                    codec: Some(codec),
                    limit,
                    ..Default::default()
                };
                let out = d
                    .path()
                    .join(format!("out-{label}-{}.{target}", limit.is_some()));
                let n = run(&input, &out, &o, &Progress::default())?;
                assert_eq!(probe(&out)?.codec, label);
                eprintln!("{codec:?} · {limit:?} · {n} bytes");
            }
        }
        Ok(())
    }
}
