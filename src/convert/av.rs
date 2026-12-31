use super::*;
use crate::{helper, runner};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    thread,
};
#[derive(Default, Clone, Debug)]
pub struct Probe {
    pub duration: f64,
    pub w: u32,
    pub h: u32,
    pub has_audio: bool,
    pub codec: String,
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
        "stream=codec_type,codec_name,width,height,duration:format=duration",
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
            Some("video") if p.w == 0 => {
                p.w = st["width"].as_u64().unwrap_or_default() as u32;
                p.h = st["height"].as_u64().unwrap_or_default() as u32
            }
            Some("audio") => p.has_audio = true,
            _ => continue,
        }
        if let Some(c) = st["codec_name"].as_str() {
            labels.push(c)
        }
    }
    p.codec = labels.join(" + ");
    Ok(p)
}
fn execute(
    mut cmd: Command,
    label: String,
    total: f64,
    progress: &Progress,
    base: f32,
    weight: f32,
) -> Result<()> {
    progress.check()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Install FFmpeg with the desired encoders")?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let report = progress.clone();
    progress.set(label.clone(), base);
    let updates = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(n) = line
                .strip_prefix("out_time_us=")
                .and_then(|s| s.parse::<u64>().ok())
            {
                let seconds = n as f64 / 1e6;
                let fraction = if total > 0. {
                    (seconds / total).clamp(0., 1.) as f32
                } else {
                    0.
                };
                report.set(
                    format!("{label} · {seconds:.1} s"),
                    base + fraction * weight,
                )
            }
        }
    });
    let errors = thread::spawn(move || {
        let mut e = vec![];
        let mut r = stderr;
        let _ = r.by_ref().take(4096).read_to_end(&mut e);
        let _ = std::io::copy(&mut r, &mut std::io::sink());
        e
    });
    let status = loop {
        if progress.cancelled() {
            let _ = child.kill();
            break child.wait()?;
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        thread::sleep(Duration::from_millis(70))
    };
    let _ = updates.join();
    let msg = errors.join().unwrap_or_default();
    progress.check()?;
    ensure!(
        status.success(),
        "FFmpeg · {}",
        String::from_utf8_lossy(&msg).trim()
    );
    Ok(())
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
    let gif = target == "gif";
    let video = !audio && !frame && !gif;
    let muted = !p.has_audio || opts.mute || frame || gif;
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
        opts.limit.is_none() || !matches!(target, "wav" | "aiff" | "flac" | "gif" | "png" | "jpg"),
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
        let passes = if video && rate.is_some() && target != "avi" {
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
                cmd.args(["-map", "0:v:0"]);
                let vf = video_filter(opts, &p, video)?;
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
                } else if gif {
                    if opts.fps.is_none() {
                        cmd.args(["-r", "15"]);
                    }
                    cmd.args(["-loop", "0"]);
                } else {
                    cmd.args(["-pix_fmt", "yuv420p", "-threads", "4"]);
                    match target {
                        "webm" => {
                            cmd.args(["-c:v", "libvpx-vp9", "-row-mt", "1", "-cpu-used", "4"]);
                            if rate.is_none() {
                                cmd.args([
                                    "-b:v",
                                    "0",
                                    "-crf",
                                    &opts.quality.pick([43, 32, 25, 19]).to_string(),
                                ]);
                            }
                        }
                        "avi" => {
                            cmd.args(["-c:v", "mpeg4"]);
                            if rate.is_none() {
                                cmd.args(["-q:v", &opts.quality.pick([10, 6, 3, 2]).to_string()]);
                            }
                        }
                        _ => {
                            cmd.args(["-c:v", "libx264", "-preset", "fast"]);
                            if rate.is_none() {
                                cmd.args([
                                    "-crf",
                                    &opts.quality.pick([30, 23, 18, 14]).to_string(),
                                ]);
                            }
                        }
                    }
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
            if first || muted && !audio {
                cmd.arg("-an");
            } else {
                cmd.args(["-map", "0:a:0"]);
                if opts.mono {
                    cmd.args(["-ac", "1"]);
                } else if audio {
                    cmd.args(["-ac", "2"]);
                }
                let codec = match target {
                    "mp3" | "avi" => "libmp3lame",
                    "webm" | "opus" => "libopus",
                    "ogg" => "libvorbis",
                    "wma" => "wmav2",
                    "wav" => "pcm_s16le",
                    "aiff" => "pcm_s16be",
                    "flac" => "flac",
                    _ => "aac",
                };
                cmd.args(["-c:a", codec]);
                if !matches!(target, "wav" | "flac" | "aiff") {
                    cmd.arg("-b:a").arg(format!("{ab}k"));
                }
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
            } else if audio {
                "Encoding audio"
            } else if frame {
                "Extracting frame"
            } else {
                "Encoding"
            };
            let label = if attempt > 0 {
                format!("{step} · refining size")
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
