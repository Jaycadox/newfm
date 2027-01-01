use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Vp9,
    Mpeg4,
    Copy,
}
impl Codec {
    pub fn choices(format: &str) -> &'static [Self] {
        use Codec::*;
        match format {
            "mp4" => &[H264, Hevc, Av1, Copy],
            "mov" => &[H264, Hevc, Copy],
            "mkv" => &[H264, Hevc, Av1, Vp9, Copy],
            "webm" => &[Vp9, Av1, Copy],
            "avi" => &[Mpeg4, Copy],
            _ => &[],
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "H.265",
            Self::Av1 => "AV1",
            Self::Vp9 => "VP9",
            Self::Mpeg4 => "MPEG-4",
            Self::Copy => "Copy streams",
        }
    }
    pub(super) fn configure(self, cmd: &mut Command, opts: &Options) {
        cmd.args(["-threads", "4"]);
        if self != Self::Copy {
            cmd.args(["-pix_fmt", "yuv420p"]);
        }
        let quality = opts.quality;
        let crf = match self {
            Self::H264 => {
                cmd.args(["-c:v", "libx264", "-preset", "fast"]);
                quality.pick([30, 23, 18, 14])
            }
            Self::Hevc => {
                cmd.args([
                    "-c:v",
                    "libx265",
                    "-preset",
                    "fast",
                    "-x265-params",
                    "pools=4:frame-threads=2:log-level=error",
                ]);
                if matches!(opts.format.as_str(), "mp4" | "mov") {
                    cmd.args(["-tag:v", "hvc1"]);
                }
                quality.pick([34, 27, 22, 17])
            }
            Self::Av1 | Self::Vp9 => {
                let (encoder, speed) = if self == Self::Av1 {
                    ("libaom-av1", "6")
                } else {
                    ("libvpx-vp9", "4")
                };
                cmd.args(["-c:v", encoder, "-row-mt", "1", "-cpu-used", speed]);
                if opts.limit.is_none() {
                    cmd.args(["-b:v", "0"]);
                }
                quality.pick([43, 32, 25, 19])
            }
            Self::Mpeg4 => {
                cmd.args(["-c:v", "mpeg4"]);
                if opts.limit.is_none() {
                    cmd.args(["-q:v", &quality.pick([10, 6, 3, 2]).to_string()]);
                }
                return;
            }
            Self::Copy => {
                cmd.args(["-c:v", "copy"]);
                return;
            }
        };
        if opts.limit.is_none() {
            cmd.args(["-crf", &crf.to_string()]);
        }
    }
}

pub(super) fn sound(cmd: &mut Command, opts: &Options, kbps: u32, copy: bool) -> Result<()> {
    let target = opts.format.as_str();
    cmd.args(["-map", &format!("0:a:{}", opts.track)]);
    if copy {
        cmd.args(["-c:a", "copy"]);
        return Ok(());
    }
    if opts.mono {
        cmd.args(["-ac", "1"]);
    } else if matches!(target, "mp3" | "avi" | "wma") {
        cmd.args(["-ac", "2"]);
    }
    if opts.normalize {
        cmd.args(["-af", "loudnorm=I=-16:TP=-1.5:LRA=11"]);
    }
    let rate = opts.sample_rate.or(opts.normalize.then_some(48000));
    if let Some(hz) = rate {
        ensure!(
            matches!(hz, 16000 | 24000 | 32000 | 44100 | 48000 | 96000),
            "Unsupported sample rate"
        );
        cmd.arg("-ar").arg(hz.to_string());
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
        cmd.arg("-b:a").arg(format!("{kbps}k"));
    }
    Ok(())
}

/// Bound working memory even on long animations. GIF uses a fresh palette for
/// each frame. The WebP muxer accepts individual libwebp packets as they arrive.
pub(super) fn animation(cmd: &mut Command, vf: &mut String, opts: &Options) {
    if opts.fps.is_none() {
        if !vf.is_empty() {
            vf.push(',')
        }
        vf.push_str("fps=15");
    }
    if opts.format == "gif" {
        let colors = opts.quality.pick([64, 160, 224, 256]);
        vf.push_str(&format!(",split[v][s];[s]palettegen=stats_mode=single:max_colors={colors}[p];[v][p]paletteuse=new=1:dither=sierra2_4a"));
    } else {
        cmd.args([
            "-c:v",
            "libwebp",
            "-q:v",
            &opts.quality.pick([45, 72, 88, 96]).to_string(),
            "-compression_level",
            "3",
        ]);
    }
    cmd.args(["-loop", "0"]);
}
