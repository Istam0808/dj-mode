//! File decoding with Symphonia into a [`Track`]: whole, or for a deck as it
//! plays ([`open`]).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::track::{Track, Writer, CHUNK_FRAMES};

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

/// True if `path` has an extension we can decode. (A karaoke ZIP is
/// playable too: see [`crate::zipped`].)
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

/// Decode `path` and hand its mono mixdown to `f` (with the sample rate) a
/// piece at a time, as it decodes: nothing holds the whole track.
pub fn decode_mono_with(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    f: &mut dyn FnMut(u32, &[f32]),
) -> Result<(), DecodeError> {
    let mut src = Decoder::open(path)?;
    let mut buf = Vec::new();
    let mut any = false;
    while src.next(&mut buf, true, cancelled)? {
        if !buf.is_empty() && src.sample_rate != 0 {
            f(src.sample_rate, &buf);
            any = true;
        }
        buf.clear();
    }
    if any {
        Ok(())
    } else {
        Err(DecodeError::NoAudio)
    }
}

/// Interleaved stereo, or mono when `mono` is set.
fn decode_samples(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    mono: bool,
) -> Result<(u32, Vec<f32>), DecodeError> {
    let mut src = Decoder::open(path)?;
    let per_frame = if mono { 1 } else { 2 };
    let mut out: Vec<f32> = Vec::with_capacity(src.num_frames.unwrap_or(0) * per_frame);
    while src.next(&mut out, mono, cancelled)? {}
    if src.sample_rate == 0 || out.is_empty() {
        return Err(DecodeError::NoAudio);
    }
    out.shrink_to_fit();
    Ok((src.sample_rate, out))
}

/// A deck track being decoded: playable from the first moments while the
/// rest decodes (see [`open`]).
pub struct Loading {
    src: Decoder,
    writer: Writer,
    buf: Vec<f32>,
    ended: bool,
}

/// Open `path` for a deck and decode its first chunk: the track can play
/// right away, and [`Loading::finish`] decodes the rest. A file that does not
/// say how long it is decodes whole here. Tracks longer than
/// [`crate::track::STREAM_AFTER_SECS`] play from a temporary file.
pub fn open(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Loading, DecodeError> {
    let mut src = Decoder::open(path)?;
    let mut buf = Vec::new();
    while buf.is_empty() {
        if !src.next(&mut buf, false, cancelled)? {
            return Err(DecodeError::NoAudio);
        }
    }
    if src.sample_rate == 0 {
        return Err(DecodeError::NoAudio);
    }
    let expected = src.num_frames;
    let track = Arc::new(Track::chunked(src.sample_rate, expected));
    let mut loading = Loading { src, writer: Writer::new(track), buf, ended: false };
    loading.run(cancelled, if expected.is_some() { CHUNK_FRAMES } else { usize::MAX })?;
    Ok(loading)
}

impl Loading {
    pub fn track(&self) -> &Arc<Track> {
        self.writer.track()
    }

    /// Decode the rest. On [`DecodeError::Cancelled`] the track keeps what
    /// was decoded, and ends there.
    pub fn finish(mut self, cancelled: &dyn Fn() -> bool) -> Result<(), DecodeError> {
        self.run(cancelled, usize::MAX)
    }

    /// Decode until `until` frames are in, or the end.
    fn run(&mut self, cancelled: &dyn Fn() -> bool, until: usize) -> Result<(), DecodeError> {
        loop {
            if !self.buf.is_empty() {
                if !self.writer.push(&self.buf) {
                    self.ended = true;
                }
                self.buf.clear();
            }
            if self.ended || self.writer.done() >= until {
                return Ok(());
            }
            if !self.src.next(&mut self.buf, false, cancelled)? {
                self.ended = true;
            }
        }
    }
}

/// A file opened for decoding, one packet at a time.
struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    /// Frames the file says it holds.
    num_frames: Option<usize>,
    tmp: Vec<f32>,
    packets: u32,
    /// Something decoded already: a later error just ends the file.
    any: bool,
    path: PathBuf,
}

impl Decoder {
    fn open(path: &Path) -> Result<Decoder, DecodeError> {
        let mut hint = Hint::new();
        let mss = if crate::zipped::is_zip(path) {
            // A karaoke archive: the song in it, from memory.
            let (bytes, ext) = crate::zipped::read_song(path)?;
            hint.with_extension(&ext);
            MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default())
        } else {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                hint.with_extension(ext);
            }
            MediaSourceStream::new(Box::new(File::open(path)?), Default::default())
        };

        let format = symphonia::default::get_probe()
            .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| DecodeError::Format(e.to_string()))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or(DecodeError::NoAudio)?;
        let track_id = track.id;
        let num_frames = track.num_frames.map(|n| n as usize).filter(|&n| n > 0);
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(DecodeError::NoAudio)?
            .clone();

        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| DecodeError::Format(e.to_string()))?;

        Ok(Decoder {
            format,
            decoder,
            track_id,
            sample_rate: params.sample_rate.unwrap_or(0),
            num_frames,
            tmp: Vec::new(),
            packets: 0,
            any: false,
            path: path.to_path_buf(),
        })
    }

    /// Decode the next packet of the track onto `out` (stereo, or mono when
    /// `mono` is set). False at the end of the file.
    fn next(&mut self, out: &mut Vec<f32>, mono: bool, cancelled: &dyn Fn() -> bool) -> Result<bool, DecodeError> {
        loop {
            self.packets = self.packets.wrapping_add(1);
            if self.packets.is_multiple_of(64) && cancelled() {
                return Err(DecodeError::Cancelled);
            }
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(false),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(e) => return self.broken(e),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    let channels = buf.spec().channels().count().max(1);
                    if self.sample_rate == 0 {
                        self.sample_rate = buf.spec().rate();
                    }
                    let tmp = &mut self.tmp;
                    tmp.resize(buf.samples_interleaved(), 0.0);
                    buf.copy_to_slice_interleaved(&mut tmp[..]);
                    if mono {
                        if channels == 1 {
                            out.extend_from_slice(tmp);
                        } else {
                            out.extend(tmp.chunks_exact(channels).map(|f| 0.5 * (f[0] + f[1])));
                        }
                    } else if channels == 1 {
                        for &s in tmp.iter() {
                            out.push(s);
                            out.push(s);
                        }
                    } else {
                        for f in tmp.chunks_exact(channels) {
                            out.push(f[0]);
                            out.push(f[1]);
                        }
                    }
                    self.any |= !tmp.is_empty();
                    return Ok(true);
                }
                // A corrupt packet: skip it, like every player does.
                Err(SymError::DecodeError(_)) => continue,
                Err(e) => return self.broken(e),
            }
        }
    }

    /// An error: the file is no good, or (after some audio) a damaged tail
    /// that ends it.
    fn broken(&self, e: SymError) -> Result<bool, DecodeError> {
        if !self.any {
            return Err(DecodeError::Format(e.to_string()));
        }
        log::warn!("decode stopped early in {}: {e}", self.path.display());
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{create, Format};
    use crate::track::STREAM_AFTER_SECS;
    use std::time::{Duration, Instant};

    /// A stereo tone, left and right opposite.
    fn wav(name: &str, sr: u32, secs: f64) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-open-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        let mut w = create(&path, Format::Wav, 16, sr).unwrap();
        let n = (secs * sr as f64) as usize;
        let s: Vec<f32> = (0..n).flat_map(|i| {
            let x = (i as f32 * 0.01).sin() * 0.5;
            [x, -x]
        }).collect();
        w.write(&s).unwrap();
        w.finish().unwrap();
        path
    }

    #[test]
    fn a_deck_track_plays_before_it_is_all_decoded() {
        let path = wav("short", 48000, 10.0);
        let whole = decode_file(&path).unwrap().to_vec();
        let loading = open(&path, &|| false).unwrap();
        let t = loading.track().clone();
        assert_eq!(t.frames(), 480_000, "the length the file gives");
        assert!(t.ready() >= CHUNK_FRAMES && t.ready() < 480_000, "{} frames in", t.ready());
        assert!(!t.is_complete() && !t.is_streamed());
        assert_eq!(t.frame(100), (whole[200], whole[201]));
        loading.finish(&|| false).unwrap();
        assert!(t.is_complete());
        assert_eq!(t.to_vec(), whole);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_cancelled_track_ends_where_it_got_to() {
        let path = wav("cancel", 8000, 60.0);
        let loading = open(&path, &|| false).unwrap();
        let t = loading.track().clone();
        assert!(matches!(loading.finish(&|| true), Err(DecodeError::Cancelled)));
        assert!(t.is_complete());
        assert_eq!(t.frames(), t.ready());
        assert!(t.frames() < 480_000);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn long_files_play_from_disk() {
        let path = wav("long", 1000, STREAM_AFTER_SECS + 40.0);
        let whole = decode_file(&path).unwrap().to_vec();
        let loading = open(&path, &|| false).unwrap();
        let t = loading.track().clone();
        assert!(t.is_streamed());
        loading.finish(&|| false).unwrap();
        assert_eq!(t.frames() * 2, whole.len());

        // Nobody plays it: it all leaves memory, and still reads the same.
        let deadline = Instant::now() + Duration::from_secs(5);
        while t.resident_bytes() > 0 {
            assert!(Instant::now() < deadline, "still {} bytes in memory", t.resident_bytes());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(t.to_vec(), whole, "read back from the file");

        // A deck comes near the middle: that part comes back.
        let at = t.frames() / 2 + 3;
        while t.frame(at as isize) == (0.0, 0.0) {
            assert!(Instant::now() < deadline, "not read back");
            t.touch_head(at as f64);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(t.frame(at as isize), (whole[at * 2], whole[at * 2 + 1]));
        assert!(t.resident_bytes() > 0);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
