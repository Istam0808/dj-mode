//! File decoding with Symphonia into an in-memory [`Track`].

use std::fs::File;
use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::track::Track;

/// File extensions the browser lists and the decoder accepts.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "wave", "flac", "ogg", "oga", "m4a", "mp4", "aac", "aif", "aiff", "aifc",
    "caf", "alac", "m4v", "mov",
];

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("cannot open file: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported or damaged file: {0}")]
    Format(String),
    #[error("the file has no audio")]
    NoAudio,
    #[error("cancelled")]
    Cancelled,
}

/// True if `path` has an extension we can decode.
pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Decode a whole file to interleaved stereo `f32`. Mono files are
/// duplicated to both channels; extra channels beyond two are dropped.
pub fn decode_file(path: &Path) -> Result<Track, DecodeError> {
    decode_file_cancellable(path, &|| false)
}

/// Like [`decode_file`], but gives up with [`DecodeError::Cancelled`] as
/// soon as `cancelled` returns true (checked every few packets), so a long
/// file that is no longer wanted stops using CPU and memory.
pub fn decode_file_cancellable(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Track, DecodeError> {
    let (sample_rate, samples) = decode_samples(path, cancelled, false)?;
    Ok(Track::new(sample_rate, samples))
}

/// Decode to a mono mixdown (sample rate, samples): what analysis needs, in
/// half the memory of a [`Track`].
pub fn decode_mono_cancellable(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<(u32, Vec<f32>), DecodeError> {
    decode_samples(path, cancelled, true)
}

/// Interleaved stereo, or mono when `mono` is set.
fn decode_samples(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    mono: bool,
) -> Result<(u32, Vec<f32>), DecodeError> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| DecodeError::Format(e.to_string()))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or(DecodeError::NoAudio)?;
    let track_id = track.id;
    let num_frames = track.num_frames;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or(DecodeError::NoAudio)?
        .clone();

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| DecodeError::Format(e.to_string()))?;

    let mut sample_rate = params.sample_rate.unwrap_or(0);
    let per_frame = if mono { 1 } else { 2 };
    let mut out: Vec<f32> =
        Vec::with_capacity(num_frames.map(|n| n as usize * per_frame).unwrap_or(0));
    let mut tmp: Vec<f32> = Vec::new();
    let mut packets = 0u32;

    loop {
        packets = packets.wrapping_add(1);
        if packets.is_multiple_of(64) && cancelled() {
            return Err(DecodeError::Cancelled);
        }
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                if out.is_empty() {
                    return Err(DecodeError::Format(e.to_string()));
                }
                // A damaged tail: keep what decoded fine.
                log::warn!("decode stopped early in {}: {e}", path.display());
                break;
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let channels = buf.spec().channels().count().max(1);
                if sample_rate == 0 {
                    sample_rate = buf.spec().rate();
                }
                tmp.resize(buf.samples_interleaved(), 0.0);
                buf.copy_to_slice_interleaved(&mut tmp);
                if mono {
                    if channels == 1 {
                        out.extend_from_slice(&tmp);
                    } else {
                        out.extend(tmp.chunks_exact(channels).map(|f| 0.5 * (f[0] + f[1])));
                    }
                } else if channels == 1 {
                    for &s in &tmp {
                        out.push(s);
                        out.push(s);
                    }
                } else {
                    for f in tmp.chunks_exact(channels) {
                        out.push(f[0]);
                        out.push(f[1]);
                    }
                }
            }
            // A corrupt packet: skip it, like every player does.
            Err(SymError::DecodeError(_)) => continue,
            Err(e) => {
                if out.is_empty() {
                    return Err(DecodeError::Format(e.to_string()));
                }
                log::warn!("decode stopped early in {}: {e}", path.display());
                break;
            }
        }
    }

    if sample_rate == 0 || out.is_empty() {
        return Err(DecodeError::NoAudio);
    }
    out.shrink_to_fit();
    Ok((sample_rate, out))
}
