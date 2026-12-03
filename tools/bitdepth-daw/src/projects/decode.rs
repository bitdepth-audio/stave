//! Decoding audio files of any format Bitdepth imports — WAV, AIFF, FLAC,
//! MP3 and M4A/AAC — into planar f32 (through symphonia, gapless: MP3
//! and AAC encoder delay and padding are trimmed).

use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// The file extensions Bitdepth imports (lower case).
pub const EXTENSIONS: &[&str] = &[
    "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "aac", "mp4",
];

/// Whether `path` names a file Bitdepth imports, by its extension.
pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_lowercase().as_str()))
}

/// A decoded file: one `Vec` per channel.
pub struct Decoded {
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
}

pub fn decode(path: &Path) -> Result<Decoded, String> {
    let what = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = std::fs::File::open(path).map_err(|e| what(&e))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &opts, &MetadataOptions::default())
        .map_err(|e| what(&e))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| what(&"no audio in the file"))?;
    let id = track.id;
    let mut rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| what(&e))?;
    let mut channels: Vec<Vec<f32>> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(what(&e)),
        };
        if packet.track_id() != id {
            continue;
        }
        let buf = match decoder.decode(&packet) {
            Ok(b) => b,
            // A damaged packet is skipped, as players do.
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(what(&e)),
        };
        let spec = *buf.spec();
        let frames = buf.frames();
        rate = spec.rate;
        let n = spec.channels.count();
        if channels.is_empty() {
            channels = vec![Vec::new(); n];
        }
        let mut samples = SampleBuffer::<f32>::new(buf.capacity() as u64, spec);
        samples.copy_planar_ref(buf);
        for (c, plane) in samples.samples().chunks(frames.max(1)).take(n).enumerate() {
            if let Some(ch) = channels.get_mut(c) {
                ch.extend_from_slice(plane);
            }
        }
    }
    if channels.first().is_none_or(Vec::is_empty) || rate == 0 {
        return Err(what(&"no audio could be decoded"));
    }
    Ok(Decoded { rate, channels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use stave_host::wav;

    #[test]
    fn a_wav_decodes_to_its_samples() {
        let dir = crate::projects::scratch("decode");
        let p = dir.join("tone.wav");
        let left: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        let right: Vec<f32> = left.iter().map(|x| -x).collect();
        wav::write(
            &p,
            &wav::Audio {
                sample_rate: 44100,
                channels: vec![left.clone(), right],
            },
        )
        .unwrap();
        let d = decode(&p).unwrap();
        assert_eq!(d.rate, 44100);
        assert_eq!(d.channels.len(), 2);
        assert_eq!(d.channels[0].len(), 1000);
        assert!((d.channels[0][123] - left[123]).abs() < 1e-6);
        assert!((d.channels[1][123] + left[123]).abs() < 1e-6);
    }

    #[test]
    fn extensions_decide_what_is_audio() {
        assert!(is_audio(Path::new("a/Kick.WAV")));
        assert!(is_audio(Path::new("song.m4a")));
        assert!(!is_audio(Path::new("notes.txt")));
        assert!(!is_audio(Path::new("noext")));
    }
}
