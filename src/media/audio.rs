//! Stream one packet at a time, retaining only 600 energy samples per second.
use lofty::{config::ParseOptions, prelude::*, probe::Probe};
use std::{
    fs::File,
    path::Path,
    time::{Duration, Instant},
};
use symphonia::core::{
    audio::SampleBuffer, codecs::DecoderOptions, errors::Error, formats::FormatOptions,
    io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
};

pub(super) fn info(path: &Path) -> Option<(u32, String, f64)> {
    let file = Probe::open(path)
        .ok()?
        .options(ParseOptions::new().read_cover_art(false))
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let p = file.properties();
    let duration = p.duration().as_secs_f64();
    if duration == 0. {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        for field in [tag.artist(), tag.title()].into_iter().flatten() {
            parts.push(field.chars().take(100).collect::<String>());
        }
    }
    parts.push(format!("{:?}", file.file_type()).to_uppercase());
    if let Some(rate) = p.sample_rate() {
        parts.push(format!("{} kHz", rate as f32 / 1000.));
    }
    if let Some(count) = p.channels() {
        parts.push(match count {
            1 => "Mono".into(),
            2 => "Stereo".into(),
            _ => format!("{count} ch"),
        });
    }
    Some((0, parts.join("  ·  "), duration))
}

pub(super) fn levels(path: &Path) -> Option<[f32; 240]> {
    let start = Instant::now();
    let source = MediaSourceStream::new(Box::new(File::open(path).ok()?), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .ok()?
        .format;
    let track = format.default_track()?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .ok()?;
    let mut pcm = Vec::new();
    let mut scratch = None::<SampleBuffer<f32>>;
    let mut phase = 0;
    let mut energy = 0.;
    let mut count = 0;
    loop {
        if start.elapsed() > Duration::from_secs(10) || pcm.len() >= 20 << 20 {
            return None;
        }
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(_) => return None,
        };
        if packet.track_id() != id {
            continue;
        }
        let decoded = decoder.decode(&packet).ok()?;
        let spec = *decoded.spec();
        let channels = spec.channels.count();
        let size = decoded.capacity().checked_mul(channels)?;
        if channels == 0 || size > 4 << 20 || !(600..=768000).contains(&spec.rate) {
            return None;
        }
        if scratch.as_ref().is_none_or(|b| b.capacity() < size) {
            scratch = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
        }
        let buf = scratch.as_mut()?;
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks_exact(channels) {
            // Equal energy for opposite-phase stereo and identical channels.
            for sample in frame {
                energy += sample * sample;
            }
            count += channels;
            phase += 600;
            if phase >= spec.rate {
                pcm.extend_from_slice(
                    &(((energy / count as f32).sqrt() * 32767.) as i16).to_le_bytes(),
                );
                phase -= spec.rate;
                count = 0;
                energy = 0.;
            }
        }
    }
    if count > 0 {
        pcm.extend_from_slice(&(((energy / count as f32).sqrt() * 32767.) as i16).to_le_bytes());
    }
    super::envelope(&pcm)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stereo_does_not_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.wav");
        let mut data = b"RIFF".to_vec();
        data.extend(32036u32.to_le_bytes());
        data.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        data.extend(8000u32.to_le_bytes());
        data.extend(32000u32.to_le_bytes());
        data.extend(b"\x04\0\x10\0data");
        data.extend(32000u32.to_le_bytes());
        for i in 0..8000 {
            let v: i16 = if i < 4000 { 16000 } else { 0 };
            data.extend(v.to_le_bytes());
            data.extend((-v).to_le_bytes());
        }
        std::fs::write(&path, data).unwrap();
        let bars = levels(&path).unwrap();
        assert!(bars[50] > 0.99 && bars[200] == 0.);
        let (_, label, duration) = info(&path).unwrap();
        assert!(label.contains("Stereo") && duration == 1.);
    }
}
