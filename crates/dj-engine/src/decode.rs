//! File decoding with Symphonia into a [`Track`]: whole, or for a deck as it
//! plays ([`open`]).

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use symphonia::core::codecs::audio::{well_known::*, AudioCodecId, AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{well_known::*, FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;

use crate::track::{Track, Writer, CHUNK_FRAMES};

/// File extensions the browser lists and the decoder accepts.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "wave", "flac", "ogg", "oga", "m4a", "mp4", "aac", "aif", "aiff", "aifc",
    "caf", "alac", "m4v", "mov", "opus", "webm", "mkv", "mka",
];

/// A file that claims to be longer than this is not believed.
const MAX_CLAIMED_SECS: f64 = 48.0 * 3600.0;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("cannot open file: {0}")]
    Io(#[from] std::io::Error),
    #[error("unsupported or damaged file: {0}")]
    Format(String),
    #[error("the sound is {0}, which this app can't decode")]
    Codec(String),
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
    stream(&mut Decoder::open(path)?, true, cancelled, &mut |rate, samples| {
        f(rate, samples);
        Ok(())
    })
}

/// Decode `path` and hand its sound to `sink` (the sample rate, interleaved
/// stereo) a piece at a time, as it decodes: a mix of many hours goes from
/// file to file without being in memory. An error of `sink` ends it, as
/// [`DecodeError::Io`]; and so does one of the disk it is read from: what is
/// made here must not pass for all of it. Gives the length the file states,
/// if it does: one cut short has less sound than that.
pub fn stream_file(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(u32, &[f32]) -> std::io::Result<()>,
) -> Result<Option<f64>, DecodeError> {
    let mut src = Decoder { all_or_error: true, ..Decoder::open(path)? };
    stream(&mut src, false, cancelled, sink)?;
    Ok(src.stated_secs())
}

fn stream(
    src: &mut Decoder,
    mono: bool,
    cancelled: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(u32, &[f32]) -> std::io::Result<()>,
) -> Result<(), DecodeError> {
    let mut buf = Vec::new();
    let mut any = false;
    while src.next(&mut buf, mono, cancelled)? {
        if !buf.is_empty() && src.sample_rate != 0 {
            sink(src.sample_rate, &buf)?;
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
    // (Room for up to an hour ahead of time: the length is the file's word.)
    let mut out: Vec<f32> = Vec::with_capacity(src.num_frames.unwrap_or(0).min(3600 * 48000) * per_frame);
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

/// Symphonia's decoders, and Opus from a crate of its own: in the last
/// tier, so that Symphonia's takes over once there is one.
fn codecs() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut r = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut r);
        r.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
        r
    })
}

/// What films carry and nothing here decodes, by the name on the box.
fn codec_name(id: AudioCodecId) -> Option<&'static str> {
    Some(match id {
        CODEC_ID_AC3 => "AC-3",
        CODEC_ID_EAC3 => "E-AC-3",
        CODEC_ID_AC4 => "AC-4",
        CODEC_ID_DCA => "DTS",
        CODEC_ID_TRUEHD => "TrueHD",
        CODEC_ID_WMA => "WMA",
        CODEC_ID_WAVPACK => "WavPack",
        CODEC_ID_MUSEPACK => "Musepack",
        CODEC_ID_TTA => "TTA",
        CODEC_ID_SPEEX => "Speex",
        _ => return None,
    })
}

/// The kind of AAC the decoder turned down: it plays the plain one (LC), in
/// mono and stereo.
fn aac_name(params: &AudioCodecParameters) -> String {
    // The file's own description of it: five bits of kind, four of rate,
    // four of channels (all set in the first two: longer, the rest moves).
    let (kind, layout) = match params.extra_data.as_deref() {
        Some(&[a, b, ..]) if a >> 3 != 31 && (a & 7) << 1 | b >> 7 != 15 => (a >> 3, b >> 3 & 15),
        Some(&[a, ..]) => (a >> 3, 0),
        _ => (2, 0),
    };
    let channels = match layout {
        0 => params.channels.as_ref().map_or(0, |c| c.count()),
        7 => 8,
        n => n as usize,
    };
    match (kind, channels) {
        (5 | 29, _) => "HE-AAC".into(),
        (_, 6..=8) => format!("AAC {}.1", channels - 1),
        (_, 3..) => format!("AAC {channels}.0"),
        _ => "AAC особого вида".into(),
    }
}

/// Open the container of `path`: its tracks, length and tags. Nothing is
/// decoded yet.
pub(crate) fn probe(path: &Path) -> Result<Box<dyn FormatReader>, DecodeError> {
    let mut hint = Hint::new();
    let read = |hint: &Hint, mss| {
        symphonia::default::get_probe()
            .probe(hint, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| DecodeError::Format(e.to_string()))
    };
    if crate::zipped::is_zip(path) {
        // A karaoke archive: the song in it, from memory.
        let (bytes, ext) = crate::zipped::read_song(path)?;
        hint.with_extension(&ext);
        return read(&hint, MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default()));
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    read(&hint, MediaSourceStream::new(Box::new(File::open(path)?), Default::default())).or_else(|e| {
        // A film cut short (a download that broke off) is refused for being
        // shorter than it says, or for what it points to past its end. Read
        // as a stream, whose length nobody knows, it plays up to the cut.
        let mut mark = [0; 4];
        let mut file = File::open(path)?;
        if file.read_exact(&mut mark).is_err() || mark != [0x1A, 0x45, 0xDF, 0xA3] {
            return Err(e);
        }
        let film = ReadOnlySource::new(File::open(path)?);
        let format = read(&hint, MediaSourceStream::new(Box::new(film), Default::default())).map_err(|_| e)?;
        log::warn!("{} is cut short or damaged: it plays as far as it goes", path.display());
        Ok(format)
    })
}

/// The length the container gives, seconds. (Of the whole film, where there
/// is one: the sound may be a little shorter or longer.)
pub(crate) fn claimed_secs(format: &dyn FormatReader) -> Option<f64> {
    let info = format.media_info();
    let secs = info.time_base?.calc_duration(info.duration?)?.as_secs_f64();
    (secs > 0.0 && secs < MAX_CLAIMED_SECS).then_some(secs)
}

/// A file opened for decoding, one packet at a time.
struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    /// What the container says, until the first packet is decoded.
    sample_rate: u32,
    /// Which channel is the right one, when there are several.
    right: usize,
    /// Frames the file says it holds.
    num_frames: Option<usize>,
    tmp: Vec<f32>,
    packets: u32,
    /// Something decoded already: a later error just ends the file.
    any: bool,
    /// But not one of the disk: that is reported (see [`stream_file`]).
    all_or_error: bool,
    path: PathBuf,
}

impl Decoder {
    fn open(path: &Path) -> Result<Decoder, DecodeError> {
        Self::over(probe(path)?, path)
    }

    fn over(format: Box<dyn FormatReader>, path: &Path) -> Result<Decoder, DecodeError> {
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(DecodeError::NoAudio)?;
        let track_id = track.id;
        let num_frames = track.num_frames.map(|n| n as usize).filter(|&n| n > 0);
        let mut params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(DecodeError::NoAudio)?
            .clone();
        let mut right = 1;
        if params.codec == CODEC_ID_OPUS {
            // Opus always plays at 48 kHz; some files give the rate of what
            // it was made from here. And its channels come as Vorbis orders
            // them, with the centre between left and right.
            params.with_sample_rate(48000);
            if params.channels.as_ref().is_some_and(|c| matches!(c.count(), 3 | 5..=8)) {
                right = 2;
            }
        }

        if codecs().get_audio_decoder(params.codec).is_none() {
            if let Some(name) = codec_name(params.codec) {
                return Err(DecodeError::Codec(name.into()));
            }
        }
        let decoder = codecs().make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|e| match e {
            SymError::Unsupported(_) if params.codec == CODEC_ID_AAC => DecodeError::Codec(aac_name(&params)),
            e => DecodeError::Format(e.to_string()),
        })?;

        // Matroska gives no count of samples, only the length in time.
        let sample_rate = params.sample_rate.unwrap_or(0);
        let num_frames = num_frames.or_else(|| claimed_secs(&*format).map(|s| (s * sample_rate as f64) as usize).filter(|&n| n > 0));

        Ok(Decoder {
            format,
            decoder,
            track_id,
            sample_rate,
            right,
            num_frames,
            tmp: Vec::new(),
            packets: 0,
            any: false,
            all_or_error: false,
            path: path.to_path_buf(),
        })
    }

    /// The length the file states, seconds: not one guessed from the size of
    /// its first packets, which is all a bare MP3 or AAC stream has.
    fn stated_secs(&self) -> Option<f64> {
        let guessed = matches!(self.format.format_info().format, FORMAT_ID_MP1 | FORMAT_ID_MP2 | FORMAT_ID_MP3 | FORMAT_ID_ADTS);
        self.num_frames.filter(|_| !guessed && self.sample_rate != 0).map(|n| n as f64 / self.sample_rate as f64)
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
                    let rate = buf.spec().rate();
                    if !self.any && rate != self.sample_rate {
                        // The container has it wrong (HE-AAC comes at half
                        // the rate some give): the decoder knows.
                        if self.sample_rate != 0 {
                            self.num_frames = self.num_frames.map(|n| (n as f64 * rate as f64 / self.sample_rate as f64) as usize);
                        }
                        self.sample_rate = rate;
                    }
                    let right = self.right.min(channels - 1);
                    let tmp = &mut self.tmp;
                    tmp.resize(buf.samples_interleaved(), 0.0);
                    buf.copy_to_slice_interleaved(&mut tmp[..]);
                    if mono {
                        if channels == 1 {
                            out.extend_from_slice(tmp);
                        } else {
                            out.extend(tmp.chunks_exact(channels).map(|f| 0.5 * (f[0] + f[right])));
                        }
                    } else if channels == 1 {
                        for &s in tmp.iter() {
                            out.push(s);
                            out.push(s);
                        }
                    } else {
                        for f in tmp.chunks_exact(channels) {
                            out.push(f[0]);
                            out.push(f[right]);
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
        let e = match e {
            SymError::IoError(e) if self.all_or_error && e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(e.into()),
            e => e,
        };
        log::warn!("decode stopped early in {}: {e}", self.path.display());
        Ok(false)
    }
}

/// WebM, Matroska and Ogg Opus files for the tests, byte by byte.
#[cfg(test)]
pub(crate) mod films {
    use std::path::{Path, PathBuf};

    /// One element: its id as written, the size, the content.
    pub fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        out.extend((body.len() as u64 | 1 << 56).to_be_bytes());
        out.extend(body);
        out
    }

    pub fn uint(id: u32, v: u64) -> Vec<u8> {
        el(id, &v.to_be_bytes())
    }

    pub fn float(id: u32, v: f64) -> Vec<u8> {
        el(id, &v.to_be_bytes())
    }

    /// The sound of a film: `packets` of `ms` milliseconds each.
    pub struct Sound {
        pub codec: &'static str,
        pub private: Vec<u8>,
        pub rate: f64,
        pub channels: u64,
        pub packets: Vec<Vec<u8>>,
        pub ms: f64,
        /// A picture goes along (nonsense, for a decoder of pictures).
        pub picture: bool,
    }

    /// A film of that sound; `info` and `tags` are more elements for the info
    /// block and whole Tags blocks.
    pub fn film(sound: &Sound, info: &[Vec<u8>], tags: &[Vec<u8>]) -> Vec<u8> {
        let mut out = el(0x1A45_DFA3, &el(0x4282, b"webm"));
        let mut body = Vec::new();
        let head = [uint(0x2A_D7B1, 1_000_000), el(0x4D80, b"test"), el(0x5741, b"test")].concat();
        body.extend(el(0x1549_A966, &[head, info.concat()].concat()));
        let audio = [float(0xB5, sound.rate), uint(0x9F, sound.channels)].concat();
        let mut track = [uint(0xD7, 2), uint(0x73C5, 77), uint(0x83, 2), el(0x86, sound.codec.as_bytes()), el(0xE1, &audio)].concat();
        if !sound.private.is_empty() {
            track.extend(el(0x63A2, &sound.private));
        }
        let mut tracks = el(0xAE, &track);
        if sound.picture {
            let size = el(0xE0, &[uint(0xB0, 1280), uint(0xBA, 720)].concat());
            let picture = [uint(0xD7, 1), uint(0x73C5, 78), uint(0x83, 1), el(0x86, b"V_VP9"), size].concat();
            tracks = [el(0xAE, &picture), tracks].concat();
        }
        body.extend(el(0x1654_AE6B, &tracks));
        body.extend(tags.concat());
        // Clusters of about a second.
        let per = (1000.0 / sound.ms).ceil().max(1.0) as usize;
        for (c, packets) in sound.packets.chunks(per).enumerate() {
            let start = ((c * per) as f64 * sound.ms) as u64;
            let mut cluster = uint(0xE7, start);
            for (i, p) in packets.iter().enumerate() {
                let at = ((i as f64 * sound.ms) as i16).to_be_bytes();
                if sound.picture {
                    cluster.extend(el(0xA3, &[0x81, at[0], at[1], 0x80, 1, 2, 3, 4, 5]));
                }
                cluster.extend(el(0xA3, &[&[0x82, at[0], at[1], 0x80], p.as_slice()].concat()));
            }
            body.extend(el(0x1F43_B675, &cluster));
        }
        out.extend(el(0x1853_8067, &body));
        out
    }

    /// The length for the info block.
    pub fn duration(secs: f64) -> Vec<u8> {
        float(0x4489, secs * 1000.0)
    }

    /// A Tags block; `level` 30 is about the track, 50 (as when none is
    /// named) about the album or the film.
    pub fn tags(level: Option<u64>, pairs: &[(&str, &str)]) -> Vec<u8> {
        let simple: Vec<u8> = pairs
            .iter()
            .flat_map(|(k, v)| el(0x67C8, &[el(0x45A3, k.as_bytes()), el(0x4487, v.as_bytes())].concat()))
            .collect();
        let target = level.map(|l| uint(0x68CA, l)).unwrap_or_default();
        el(0x1254_C367, &el(0x7373, &[el(0x63C0, &target), simple].concat()))
    }

    /// 20 ms of digital silence: the header of a full band stereo packet and
    /// a frame that says it is silent.
    pub const OPUS_SILENCE: [u8; 3] = [0xFC, 0xFF, 0xFE];

    /// The Opus header: `skip` samples of lead-in, made from sound of `rate`.
    pub fn opus_head(channels: u8, skip: u16, rate: u32) -> Vec<u8> {
        let mut h = b"OpusHead\x01".to_vec();
        h.push(channels);
        h.extend(skip.to_le_bytes());
        h.extend(rate.to_le_bytes());
        h.extend([0, 0]);
        match channels {
            1 | 2 => h.push(0),
            // Each channel in a stream of its own, in order.
            n => {
                h.extend([1, n, 0]);
                h.extend(0..n);
            }
        }
        h
    }

    pub fn opus(packets: Vec<Vec<u8>>, skip: u16, rate: u32) -> Sound {
        Sound { codec: "A_OPUS", private: opus_head(2, skip, rate), rate: rate as f64, channels: 2, packets, ms: 20.0, picture: false }
    }

    /// Pages of an Ogg file, a packet each; `ends` are the positions they
    /// give, samples.
    pub fn ogg(packets: &[(Vec<u8>, u64)]) -> Vec<u8> {
        let crc = |data: &[u8]| {
            data.iter().fold(0u32, |crc, &b| {
                (0..8).fold(crc ^ (b as u32) << 24, |c, _| c << 1 ^ if c >> 31 == 1 { 0x04C1_1DB7 } else { 0 })
            })
        };
        let mut out = Vec::new();
        for (i, (packet, end)) in packets.iter().enumerate() {
            let kind = if i == 0 { 2 } else if i + 1 == packets.len() { 4 } else { 0 };
            let mut page = [b"OggS\0".as_slice(), &[kind], &end.to_le_bytes(), &7u32.to_le_bytes(), &(i as u32).to_le_bytes(), &[0; 4]].concat();
            page.push((packet.len() / 255 + 1) as u8);
            page.extend(std::iter::repeat_n(255, packet.len() / 255));
            page.push((packet.len() % 255) as u8);
            page.extend(packet);
            let sum = crc(&page).to_le_bytes();
            page[22..26].copy_from_slice(&sum);
            out.extend(page);
        }
        out
    }

    /// The packets of an Ogg file (of one stream).
    pub fn ogg_packets(file: &[u8]) -> Vec<Vec<u8>> {
        let (mut out, mut packet, mut at) = (Vec::new(), Vec::new(), 0);
        while at < file.len() {
            assert_eq!(&file[at..at + 4], b"OggS");
            let n = file[at + 26] as usize;
            let mut data = at + 27 + n;
            for &len in &file[at + 27..at + 27 + n] {
                packet.extend(&file[data..data + len as usize]);
                data += len as usize;
                if len < 255 {
                    out.push(std::mem::take(&mut packet));
                }
            }
            at = data;
        }
        out
    }

    /// The Vorbis sound of an Ogg file, for a film of `secs`.
    pub fn vorbis(ogg: &Path, rate: u32, secs: f64) -> Sound {
        let mut packets = ogg_packets(&std::fs::read(ogg).unwrap());
        let sound = packets.split_off(3);
        let mut private = vec![2];
        for head in &packets[..2] {
            private.extend(std::iter::repeat_n(255, head.len() / 255));
            private.push((head.len() % 255) as u8);
        }
        private.extend(packets.concat());
        let ms = secs * 1000.0 / sound.len() as f64;
        Sound { codec: "A_VORBIS", private, rate: rate as f64, channels: 2, packets: sound, ms, picture: false }
    }

    /// A folder of its own per test (they run side by side).
    pub fn dir(what: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-film-{what}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
    fn a_file_streams_as_it_decodes() {
        let path = wav("stream", 44100, 6.0);
        let whole = decode_file(&path).unwrap();
        let (mut got, mut pieces, mut rates) = (Vec::new(), 0, Vec::new());
        stream_file(&path, &|| false, &mut |rate, s| {
            got.extend_from_slice(s);
            pieces += 1;
            rates.push(rate);
            Ok(())
        })
        .unwrap();
        assert_eq!(got, whole.to_vec());
        assert!(pieces > 20, "in {pieces} pieces");
        assert!(rates.iter().all(|&r| r == 44100));

        // Stopped from outside, and by the one who takes the sound.
        assert!(matches!(stream_file(&path, &|| true, &mut |_, _| Ok(())), Err(DecodeError::Cancelled)));
        let mut calls = 0;
        let full = stream_file(&path, &|| false, &mut |_, _| {
            calls += 1;
            Err(std::io::Error::other("disk full"))
        });
        assert!(matches!(&full, Err(DecodeError::Io(e)) if e.to_string() == "disk full"), "{full:?}");
        assert_eq!(calls, 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// A file on a disk that gives up after `left` bytes.
    struct Failing(File, usize);

    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.1);
            if n == 0 {
                return Err(std::io::Error::other("disk is gone"));
            }
            let n = self.0.read(&mut buf[..n])?;
            self.1 -= n;
            Ok(n)
        }
    }

    #[test]
    fn a_disk_that_fails_is_not_the_end_of_a_mix() {
        for (format, name) in [(Format::Wav, "mix.wav"), (Format::Flac, "mix.flac")] {
            let dir = std::env::temp_dir().join(format!("djmode-disk-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            let mut w = create(&path, format, 16, 44100).unwrap();
            w.write(&(0..44100 * 20).map(|i| (i as f32 * 0.01).sin() * 0.5).collect::<Vec<_>>()).unwrap();
            w.finish().unwrap();
            let size = std::fs::metadata(&path).unwrap().len() as usize;
            let read = |left: usize, all_or_error: bool| {
                let source = ReadOnlySource::new(Failing(File::open(&path).unwrap(), left));
                let mut hint = Hint::new();
                hint.with_extension(name.rsplit('.').next().unwrap());
                let stream_of = MediaSourceStream::new(Box::new(source), Default::default());
                let format = symphonia::default::get_probe().probe(&hint, stream_of, FormatOptions::default(), MetadataOptions::default()).unwrap();
                let mut src = Decoder { all_or_error, ..Decoder::over(format, &path).unwrap() };
                let mut frames = 0;
                (stream(&mut src, false, &|| false, &mut |_, s| { frames += s.len() / 2; Ok(()) }), frames)
            };
            let (end, frames) = read(size * 2 / 5, true);
            assert!(matches!(&end, Err(DecodeError::Io(e)) if e.to_string() == "disk is gone"), "{name}: {end:?}");
            assert!(frames > 100_000 && frames < 300_000, "{name}: {frames}");
            // A deck and the analysis make do with what there is.
            let (end, played) = read(size * 2 / 5, false);
            assert!(end.is_ok() && played == frames, "{name}: {end:?}");
            assert_eq!(read(size * 2, true).1, 441_000, "{name}: all of it");
            std::fs::remove_dir_all(dir).unwrap();
        }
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

    /// Two seconds of a tone that rises, left and right apart, as Ogg Vorbis.
    fn vorbis_file(dir: &Path) -> PathBuf {
        let path = dir.join("tone.ogg");
        let mut w = create(&path, Format::Ogg, 16, 44100).unwrap();
        let s: Vec<f32> = (0..88200).flat_map(|i| {
            let t = i as f32 / 44100.0;
            [(t * (1000.0 + 900.0 * t)).sin() * 0.5, (t * 3000.0).sin() * 0.25]
        }).collect();
        w.write(&s).unwrap();
        w.finish().unwrap();
        path
    }

    #[test]
    fn webm_with_vorbis_plays_like_the_ogg() {
        let dir = films::dir("vorbis");
        let ogg = vorbis_file(&dir);
        let want = decode_file(&ogg).unwrap().to_vec();
        let mut sound = films::vorbis(&ogg, 44100, 2.0);
        // With the length in the header, and without: a recording made live
        // has none.
        for (name, info) in [("long.webm", vec![films::duration(2.0)]), ("live.mkv", vec![])] {
            let path = dir.join(name);
            sound.picture = name == "live.mkv";
            std::fs::write(&path, films::film(&sound, &info, &[])).unwrap();
            assert!(is_audio_file(&path));
            let got = decode_file(&path).unwrap();
            assert_eq!(got.sample_rate, 44100, "{name}");
            let got = got.to_vec();
            // Ogg says where the last packet ends, Matroska does not.
            assert!(got.len() >= want.len() && got.len() < want.len() + 2 * 4096, "{name}: {} of {}", got.len(), want.len());
            assert_eq!(got[..want.len()], want, "{name}");
            // And onto a deck.
            let loading = open(&path, &|| false).unwrap();
            let t = loading.track().clone();
            loading.finish(&|| false).unwrap();
            assert_eq!(t.to_vec(), got, "{name} on a deck");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_film_plays_before_it_is_all_decoded() {
        let dir = films::dir("early");
        let path = dir.join("film.webm");
        let sound = films::Sound { picture: true, ..films::opus(vec![films::OPUS_SILENCE.to_vec(); 1500], 312, 48000) };
        // The header may be wrong a little either way.
        for claimed in [30.0, 29.0, 33.0] {
            std::fs::write(&path, films::film(&sound, &[films::duration(claimed)], &[])).unwrap();
            let loading = open(&path, &|| false).unwrap();
            let t = loading.track().clone();
            assert_eq!(t.frames(), (claimed * 48000.0) as usize, "the length the file gives");
            assert!(t.ready() >= CHUNK_FRAMES && t.ready() < 1_440_000, "{} frames in", t.ready());
            loading.finish(&|| false).unwrap();
            assert_eq!((t.is_complete(), t.frames()), (true, 1_440_000), "{claimed} s");
        }
        // Nonsense for a length is not believed.
        for claimed in [1e12, 0.0, -5.0, f64::NAN] {
            std::fs::write(&path, films::film(&sound, &[films::duration(claimed)], &[])).unwrap();
            let loading = open(&path, &|| false).unwrap();
            let t = loading.track().clone();
            loading.finish(&|| false).unwrap();
            assert_eq!(t.frames(), 1_440_000, "{claimed} s");
            assert_eq!(decode_file(&path).unwrap().frames(), 1_440_000, "{claimed} s");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Whole to a deck, by way of [`open`].
    fn on_a_deck(path: &Path) -> Arc<Track> {
        let loading = open(path, &|| false).unwrap();
        let t = loading.track().clone();
        loading.finish(&|| false).unwrap();
        t
    }

    #[test]
    fn a_film_cut_short_plays_up_to_the_cut() {
        let dir = films::dir("cut");
        let path = dir.join("film.webm");
        // A list of what is where, as ffmpeg and mkvmerge put first: here it
        // leads to an index after the sound.
        let points_to = |at: u64| films::el(0x114D_9B74, &films::el(0x4DBB, &[films::el(0x53AB, &0x1C53_BB6Bu32.to_be_bytes()), films::uint(0x53AC, at)].concat()));
        let sound = films::Sound { picture: true, ..films::opus(vec![films::OPUS_SILENCE.to_vec(); 1500], 312, 48000) };
        let body = films::film(&sound, &[films::duration(30.0)], &[points_to(0)]).len() as u64;
        let whole = films::film(&sound, &[films::duration(30.0)], &[points_to(body)]);
        // A film written as it is made does not say how long it is in bytes.
        let mut live = whole.clone();
        let segment = live.windows(4).position(|w| w == [0x18, 0x53, 0x80, 0x67]).unwrap();
        live[segment + 4..segment + 12].copy_from_slice(&[1, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        for (name, film) in [("whole", &whole), ("live", &live)] {
            for (keep, want) in [(film.len(), 30.0), (film.len() - 10, 30.0), (film.len() / 2, 15.0), (film.len() / 5, 6.0)] {
                std::fs::write(&path, &film[..keep]).unwrap();
                let t = decode_file(&path).unwrap_or_else(|e| panic!("{name}, {keep} bytes: {e}"));
                assert!((t.duration() - want).abs() < 0.3, "{name}, {keep} bytes: {} s", t.duration());
                let deck = on_a_deck(&path);
                assert_eq!((deck.is_complete(), deck.frames()), (true, t.frames()), "{name}, {keep} bytes");
            }
        }
        // Nothing of the sound is there, and what is no film at all.
        for bytes in [&whole[..200], b"\x1A\x45\xDF\xA3 and nothing else", b"hello"] {
            std::fs::write(&path, bytes).unwrap();
            assert!(decode_file(&path).is_err() && open(&path, &|| false).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_length_a_film_gives_does_not_cut_it() {
        let dir = films::dir("claim");
        let path = dir.join("film.webm");
        let sound = films::opus(vec![films::OPUS_SILENCE.to_vec(); 1500], 312, 48000);
        std::fs::write(&path, films::film(&sound, &[films::duration(1.0)], &[])).unwrap();
        assert_eq!(on_a_deck(&path).frames(), 1_440_000);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_decoder_knows_the_rate_better_than_the_film() {
        let dir = films::dir("rate");
        let ogg = vorbis_file(&dir);
        let want = decode_file(&ogg).unwrap().to_vec();
        let path = dir.join("film.mkv");
        for wrong in [88200, 22050] {
            std::fs::write(&path, films::film(&films::vorbis(&ogg, wrong, 2.0), &[films::duration(2.0)], &[])).unwrap();
            let t = decode_file(&path).unwrap();
            assert_eq!((t.sample_rate, &t.to_vec()[..want.len()]), (44100, &want[..]), "{wrong}");
            assert_eq!(decode_mono_cancellable(&path, &|| false).unwrap().0, 44100, "{wrong}");
            let loading = open(&path, &|| false).unwrap();
            assert_eq!((loading.track().sample_rate, loading.track().frames()), (44100, 88200), "{wrong}: two seconds of the real rate");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opus_plays_at_48_khz_whatever_it_was_made_from() {
        let dir = films::dir("opus");
        let packets = vec![films::OPUS_SILENCE.to_vec(); 100];
        for rate in [48000, 44100, 24000] {
            let path = dir.join(format!("{rate}.webm"));
            std::fs::write(&path, films::film(&films::opus(packets.clone(), 312, rate), &[films::duration(2.0)], &[])).unwrap();
            let t = decode_file(&path).unwrap();
            assert_eq!((t.sample_rate, t.frames()), (48000, 96_000), "made from {rate}");
            let peak = t.to_vec().iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!(peak < 1e-6, "{peak}");
            assert_eq!(open(&path, &|| false).unwrap().track().sample_rate, 48000, "made from {rate}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opus_in_ogg_opens_too() {
        let dir = films::dir("oggopus");
        let path = dir.join("Kora - Night.opus");
        let tags = [b"OpusTags\x04\0\0\0test\x01\0\0\0\x0C\0\0\0".as_slice(), b"TITLE=Sunset"].concat();
        let mut packets = vec![(films::opus_head(2, 312, 48000), 0), (tags, 0)];
        packets.extend((1..=50).map(|i| (films::OPUS_SILENCE.to_vec(), i * 960)));
        std::fs::write(&path, films::ogg(&packets)).unwrap();
        assert!(is_audio_file(&path) && is_audio_file(Path::new("a.mka")));
        let t = decode_file(&path).unwrap();
        assert_eq!(t.sample_rate, 48000);
        assert!((47_000..=48_000).contains(&t.frames()), "{}", t.frames());
        let meta = crate::meta::read_meta(&path);
        assert_eq!(meta.title, "Sunset");
        assert!((meta.duration - 1.0).abs() < 0.01, "{}", meta.duration);
        // Its tags can be written, unlike WebM's.
        let edit = crate::meta::TagEdit { title: Some("Ночь".into()), ..Default::default() };
        crate::meta::write_tags(&path, &edit).unwrap();
        assert_eq!(crate::meta::read_meta(&path).title, "Ночь");
        assert_eq!(decode_file(&path).unwrap().frames(), t.frames());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sound_nothing_decodes_is_named() {
        let dir = films::dir("codecs");
        let path = dir.join("film.mkv");
        for (codec, private, channels, name) in [
            ("A_AC3", vec![], 6, "AC-3"),
            ("A_EAC3", vec![], 6, "E-AC-3"),
            ("A_DTS", vec![], 6, "DTS"),
            ("A_TRUEHD", vec![], 6, "TrueHD"),
            // Of AAC, only the plain kind plays, in mono and stereo.
            ("A_AAC", vec![0x11, 0xB0], 6, "AAC 5.1"),
            ("A_AAC", vec![0x11, 0xB8], 8, "AAC 7.1"),
            ("A_AAC", vec![0x11, 0xA8], 5, "AAC 5.0"),
            // (What is in the sound goes before what the film says of it.)
            ("A_AAC", vec![0x11, 0xB0], 2, "AAC 5.1"),
            ("A_AAC", vec![], 6, "AAC 5.1"),
            ("A_AAC", vec![0x2B, 0x92, 0x08, 0x00], 2, "HE-AAC"),
            ("A_AAC", vec![0x09, 0x90], 2, "AAC особого вида"),
        ] {
            let sound = films::Sound { codec, private, rate: 48000.0, channels, packets: vec![vec![0; 64]; 10], ms: 32.0, picture: true };
            std::fs::write(&path, films::film(&sound, &[films::duration(10.0)], &[])).unwrap();
            for e in [decode_file(&path).err(), open(&path, &|| false).err()] {
                assert!(matches!(&e, Some(DecodeError::Codec(c)) if c == name), "{codec}, {name}: {e:?}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Opus packets of `sound` (interleaved) by the coder of macOS, how many
    /// samples of lead-in it put before them, and what its own decoder makes
    /// of them (in stereo, without the lead-in).
    #[cfg(target_os = "macos")]
    fn system_opus(dir: &Path, sound: &[f32], channels: usize) -> (Vec<Vec<u8>>, u16, Vec<f32>) {
        let (wav, caf, back) = (dir.join("in.wav"), dir.join("out.caf"), dir.join("back.wav"));
        let mut head = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x03\0".to_vec();
        head.extend((channels as u16).to_le_bytes());
        head.extend(48000u32.to_le_bytes());
        head.extend((48000 * 4 * channels as u32).to_le_bytes());
        head.extend((4 * channels as u16).to_le_bytes());
        head.extend([32, 0]);
        head.extend(b"data");
        head.extend((sound.len() as u32 * 4).to_le_bytes());
        head.extend(sound.iter().flat_map(|s| s.to_le_bytes()));
        let size = (head.len() as u32 - 8).to_le_bytes();
        head[4..8].copy_from_slice(&size);
        std::fs::write(&wav, head).unwrap();
        let convert = |args: &[&str], from: &Path, to: &Path| {
            let run = std::process::Command::new("/usr/bin/afconvert").args(args).args([from, to]).status().unwrap();
            assert!(run.success(), "afconvert {args:?}");
        };
        convert(&["-f", "caff", "-d", "opus", "-b", &(64000 * channels).to_string()], &wav, &caf);
        convert(&["-f", "WAVE", "-d", "LEF32@48000"], &caf, &back);
        let heard = decode_file(&back).unwrap().to_vec();
        // The blocks of a CAF file: "pakt" has the sizes, "data" the packets.
        let file = std::fs::read(&caf).unwrap();
        let int = |at: usize| i64::from_be_bytes(file[at..at + 8].try_into().unwrap());
        let (mut at, mut pakt, mut data) = (8, 0, 0);
        while at + 12 <= file.len() {
            match &file[at..at + 4] {
                b"pakt" => pakt = at + 12,
                b"data" => data = at + 12 + 4,
                _ => {}
            }
            let size = int(at + 4);
            at += 12 + if size < 0 { file.len() } else { size as usize };
        }
        let count = int(pakt);
        let skip = i32::from_be_bytes(file[pakt + 16..pakt + 20].try_into().unwrap()) as u16;
        let mut sizes = pakt + 24;
        let packets = (0..count).map(|_| {
            let mut n = 0usize;
            loop {
                let b = file[sizes];
                sizes += 1;
                n = n << 7 | (b & 0x7F) as usize;
                if b < 0x80 {
                    break;
                }
            }
            data += n;
            file[data - n..data].to_vec()
        }).collect();
        (packets, skip, heard)
    }

    /// How far above the difference `want` is, dB.
    #[cfg(target_os = "macos")]
    fn snr(want: &[f32], got: &[f32]) -> f64 {
        let power = |it: &mut dyn Iterator<Item = f32>| it.map(|x| (x * x) as f64).sum::<f64>();
        10.0 * (power(&mut want.iter().copied()) / power(&mut want.iter().zip(got).map(|(a, b)| a - b))).log10()
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn opus_sounds_as_the_system_plays_it() {
        let dir = films::dir("music");
        // Chords that change, a kick, and left apart from right.
        let n = 48000 * 4;
        let sound: Vec<f32> = (0..n).flat_map(|i| {
            let t = i as f32 / 48000.0;
            let beat = (t * 2.0).fract();
            let kick = (300.0 * (1.0 - (-beat * 12.0).exp()) / 12.0 + 45.0 * beat * std::f32::consts::TAU).sin() * (-beat * 9.0).exp() * 0.4;
            let root = [220.0, 262.0, 196.0, 330.0][t as usize % 4] * std::f32::consts::TAU;
            let l = (t * root).sin() * 0.15 + (t * root * 5.0).sin() * 0.05;
            let r = (t * root * 1.5).sin() * 0.15 + (t * root * 8.0).sin() * 0.03;
            [kick + l, kick + r]
        }).collect();
        let (packets, skip, want) = system_opus(&dir, &sound, 2);
        let path = dir.join("clip.webm");
        std::fs::write(&path, films::film(&films::opus(packets, skip, 48000), &[films::duration(4.0)], &[])).unwrap();
        let got = decode_file(&path).unwrap();
        assert_eq!(got.sample_rate, 48000);
        let got = got.to_vec();
        // The lead-in stays: Matroska's sound starts that much later.
        // (Measured: 137 dB below the sound.)
        let db = snr(&want, &got[skip as usize * 2..]);
        assert!(db > 100.0, "{db:.1} dB, {} samples", want.len());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn opus_of_a_film_keeps_its_right_side() {
        let dir = films::dir("surround");
        let tone = |hz: f32| -> Vec<f32> { (0..48000).map(|i| (i as f32 / 48000.0 * hz * std::f32::consts::TAU).sin() * 0.3).collect() };
        let (left, skip, want_left) = system_opus(&dir, &tone(440.0), 1);
        let (right, _, want_right) = system_opus(&dir, &tone(1000.0), 1);
        // Three sounds in a packet, left, centre, right: all but the last
        // say how long they are.
        let sized = |p: &[u8]| {
            let n = p.len() - 1;
            let len = if n < 252 { vec![n as u8] } else { vec![252 + (n % 4) as u8, ((n - 252 - n % 4) / 4) as u8] };
            [&p[..1], &len, &p[1..]].concat()
        };
        assert!(left.iter().chain(&right).all(|p| p[0] & 3 == 0), "one frame in a packet");
        let packets = left.iter().zip(&right).map(|(l, r)| [sized(l), sized(&[0xF8, 0xFF, 0xFE]), r.clone()].concat()).collect();
        let sound = films::Sound { private: films::opus_head(3, skip, 48000), channels: 3, ..films::opus(packets, skip, 48000) };
        let path = dir.join("film.mkv");
        std::fs::write(&path, films::film(&sound, &[films::duration(1.0)], &[])).unwrap();
        let got = decode_file(&path).unwrap().to_vec();
        let side = |of: &[f32], c: usize| -> Vec<f32> { of.iter().skip(c).step_by(2).copied().collect() };
        let got = &got[skip as usize * 2..];
        assert!(snr(&side(&want_left, 0), &side(got, 0)) > 100.0, "left");
        assert!(snr(&side(&want_right, 0), &side(got, 1)) > 100.0, "right");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
