//! Encoders for a live stream (a radio server, or listeners straight in):
//! Ogg Vorbis and MP3 everywhere, AAC from the system's own encoder. Output
//! comes in whole pages or frames, so a listener can join at any chunk.
//! And AAC frame by frame for the sound of a video ([`AacFrames`]).

use std::io::{self, Write};
use std::num::{NonZeroU32, NonZeroU8};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use symphonia::core::codecs::audio::{well_known::CODEC_ID_AAC, AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, Timestamp};
use sys_encode::{Codec, StreamEncoder};
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder};

use crate::resample::{common_rate, Resampler};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CastFormat {
    #[default]
    Ogg,
    Aac,
    Mp3,
}

impl CastFormat {
    pub const ALL: [CastFormat; 3] = [CastFormat::Ogg, CastFormat::Aac, CastFormat::Mp3];

    pub fn available(self) -> bool {
        match self {
            CastFormat::Ogg => true,
            CastFormat::Aac => Codec::Aac.available(),
            CastFormat::Mp3 => Codec::Mp3.available(),
        }
    }

    /// For HTTP (Icecast, listeners).
    pub fn content_type(self) -> &'static str {
        match self {
            CastFormat::Ogg => "audio/ogg",
            CastFormat::Aac => "audio/aac",
            CastFormat::Mp3 => "audio/mpeg",
        }
    }

    /// Whether a title can travel in the stream itself (Ogg: a new chained
    /// stream). The others take it from the server, or ICY metadata.
    pub fn titles_in_stream(self) -> bool {
        self == CastFormat::Ogg
    }

    fn codec(self) -> Option<Codec> {
        match self {
            CastFormat::Ogg => None,
            CastFormat::Aac => Some(Codec::Aac),
            CastFormat::Mp3 => Some(Codec::Mp3),
        }
    }
}

/// The rate a stream goes out at for audio at `rate`: 44.1 or 48 kHz from
/// higher rates (listeners and servers expect them), and what AAC and MP3
/// take; Ogg keeps rates up to 48 kHz as they are.
pub fn stream_rate(format: CastFormat, rate: u32) -> u32 {
    match format.codec() {
        Some(codec) => codec.rate_for(rate),
        None if rate <= 48000 => rate,
        None => common_rate(rate),
    }
}

/// Where the Vorbis encoder writes its pages, for us to take.
#[derive(Clone, Default)]
struct Pages(Arc<Mutex<Vec<u8>>>);

impl Write for Pages {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Pages {
    fn take_into(&self, out: &mut Vec<u8>) {
        out.append(&mut self.0.lock().unwrap());
    }
}

struct Ogg {
    enc: Option<VorbisEncoder<Pages>>,
    pages: Pages,
    planar: [Vec<f32>; 2],
    rng: u32,
}

/// A whisper of noise under the stream, about −100 dBFS (below 16-bit
/// dither): on digital silence Vorbis packets shrink to a couple of bytes
/// and a page would go out only every 5 s or so — a server may drop a
/// source that quiet, and a listener waits. With it, pages keep coming.
const WHISPER: f32 = 2e-5;

enum Inner {
    Ogg(Box<Ogg>),
    System(StreamEncoder),
}

pub struct CastEncoder {
    format: CastFormat,
    /// The stream's rate (the audio's, or brought down to it).
    sample_rate: u32,
    kbps: u32,
    inner: Inner,
    /// To the stream's rate, if the audio's is another.
    down: Option<Resampler>,
    lower: Vec<f32>,
    /// What a listener joining now gets first (Ogg: this stream's headers).
    header: Vec<u8>,
}

// libvorbis keeps no thread-bound state; the system encoders are made for
// one thread at a time. The encoder is used from one thread at a time.
unsafe impl Send for CastEncoder {}

fn vorbis_err(e: vorbis_rs::VorbisError) -> io::Error {
    io::Error::other(format!("Vorbis: {e}"))
}

/// A fresh serial for every chained stream.
fn serial() -> i32 {
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos());
    (t ^ N.fetch_add(0x9e37_79b9, Relaxed)) as i32
}

impl CastEncoder {
    /// For audio at `audio_rate` (the stream goes out at `stream_rate` of
    /// it). `title`: artist and title for the first Ogg stream's comments.
    pub fn new(format: CastFormat, audio_rate: u32, kbps: u32, title: Option<(&str, &str)>) -> io::Result<CastEncoder> {
        if audio_rate == 0 {
            return Err(io::Error::other("no sample rate"));
        }
        let sample_rate = stream_rate(format, audio_rate);
        let inner = match format.codec() {
            None => Inner::Ogg(Box::new(Ogg { enc: None, pages: Pages::default(), planar: [Vec::new(), Vec::new()], rng: 0x9e37_79b9 })),
            Some(codec) => Inner::System(StreamEncoder::new(codec, sample_rate, kbps)?),
        };
        let down = (sample_rate != audio_rate).then(|| Resampler::new(audio_rate, sample_rate));
        let mut e = CastEncoder { format, sample_rate, kbps, inner, down, lower: Vec::new(), header: Vec::new() };
        if let Inner::Ogg(_) = e.inner {
            let mut first = Vec::new();
            e.open_ogg(title, &mut first)?;
        }
        Ok(e)
    }

    pub fn format(&self) -> CastFormat {
        self.format
    }

    /// The stream's sample rate.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The headers a listener joining now needs first (empty for AAC/MP3).
    pub fn header(&self) -> &[u8] {
        &self.header
    }

    /// A new Ogg stream with these comments; its headers go to `out` too.
    fn open_ogg(&mut self, title: Option<(&str, &str)>, out: &mut Vec<u8>) -> io::Result<()> {
        let (rate, kbps) = (self.sample_rate, self.kbps);
        let Inner::Ogg(ogg) = &mut self.inner else { return Ok(()) };
        let rate = NonZeroU32::new(rate).ok_or_else(|| io::Error::other("no sample rate"))?;
        let mut b = VorbisEncoderBuilder::new_with_serial(rate, NonZeroU8::new(2).unwrap(), ogg.pages.clone(), serial());
        b.bitrate_management_strategy(VorbisBitrateManagementStrategy::Abr {
            average_bitrate: NonZeroU32::new(kbps.clamp(48, 320) * 1000).unwrap(),
        });
        b.comment_tag("ENCODER", "DJ Mode").map_err(vorbis_err)?;
        if let Some((artist, title)) = title {
            if !artist.is_empty() {
                b.comment_tag("ARTIST", artist).map_err(vorbis_err)?;
            }
            if !title.is_empty() {
                b.comment_tag("TITLE", title).map_err(vorbis_err)?;
            }
        }
        ogg.enc = Some(b.build().map_err(vorbis_err)?);
        let at = out.len();
        ogg.pages.take_into(out);
        self.header = out[at..].to_vec();
        Ok(())
    }

    /// Interleaved stereo in; whole pages or frames, as they are ready, out.
    pub fn encode(&mut self, data: &[f32], out: &mut Vec<u8>) -> io::Result<()> {
        let data = match &mut self.down {
            Some(d) => {
                self.lower.clear();
                d.process(data, &mut self.lower);
                &self.lower[..]
            }
            None => data,
        };
        match &mut self.inner {
            Inner::System(s) => s.encode(data, out),
            Inner::Ogg(ogg) => {
                let Some(enc) = &mut ogg.enc else { return Ok(()) };
                let rng = &mut ogg.rng;
                let mut whisper = || {
                    *rng ^= *rng << 13;
                    *rng ^= *rng >> 17;
                    *rng ^= *rng << 5;
                    (*rng as f32 / u32::MAX as f32 - 0.5) * WHISPER
                };
                for chunk in data.chunks(4096 * 2) {
                    let [l, r] = &mut ogg.planar;
                    l.clear();
                    r.clear();
                    for f in chunk.chunks_exact(2) {
                        l.push(f[0] + whisper());
                        r.push(f[1] + whisper());
                    }
                    enc.encode_audio_block([&l[..], &r[..]]).map_err(vorbis_err)?;
                }
                ogg.pages.take_into(out);
                Ok(())
            }
        }
    }

    /// A new title in the stream itself: Ogg ends this stream and chains a
    /// new one with the title in its comments. `false`: this format can't
    /// carry it (the server or ICY metadata has to).
    pub fn retitle(&mut self, artist: &str, title: &str, out: &mut Vec<u8>) -> io::Result<bool> {
        let Inner::Ogg(ogg) = &mut self.inner else { return Ok(false) };
        if let Some(enc) = ogg.enc.take() {
            enc.finish().map_err(vorbis_err)?;
            ogg.pages.take_into(out);
        }
        self.open_ogg(Some((artist, title)), out)?;
        Ok(true)
    }
}

/// Samples (of each channel) in a frame of AAC.
const AAC_FRAME: usize = 1024;

/// The sound of a video: AAC frames without headers, at a rate that stays
/// the same while the engine's may change (another card). Frame `n` holds
/// the samples from `n * 1024` on, exactly: what the encoder puts before the
/// first of them is dropped. The last of the sound stays inside until more
/// comes: a tenth of a second of silence after the end brings it out.
///
/// Make it on the thread that encodes (Windows ties its encoder to one).
pub struct AacFrames {
    rate: u32,
    input_rate: u32,
    /// From the engine's rate, if that is another.
    convert: Option<Resampler>,
    /// Next for the encoder, at `rate`.
    ready: Vec<f32>,
    enc: StreamEncoder,
    /// Frames still to drop.
    skip: usize,
}

impl AacFrames {
    /// For sound at `engine_rate`, at about `kbps`.
    pub fn new(engine_rate: u32, kbps: u32) -> io::Result<AacFrames> {
        if engine_rate == 0 {
            return Err(io::Error::other("no sample rate"));
        }
        let rate = Codec::Aac.rate_for(engine_rate);
        let enc = StreamEncoder::new(Codec::Aac, rate, kbps)?;
        // Silence first, so that what is dropped is whole frames.
        let lead = lead_in(rate, kbps)?;
        let all = lead.next_multiple_of(AAC_FRAME);
        let mut e = AacFrames { rate, input_rate: rate, convert: None, ready: vec![0.0; 2 * (all - lead)], enc, skip: all / AAC_FRAME };
        e.set_input_rate(engine_rate);
        Ok(e)
    }

    /// The frames' rate, 44100 or 48000: the same for good.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The engine runs at another rate from here on; the frames go on as
    /// they were.
    pub fn set_input_rate(&mut self, engine_rate: u32) {
        if engine_rate == self.input_rate || engine_rate == 0 {
            return;
        }
        // What the old converter still holds comes out first.
        if let Some(mut c) = self.convert.take() {
            c.flush(&mut self.ready);
        }
        self.input_rate = engine_rate;
        self.convert = (engine_rate != self.rate).then(|| Resampler::new(engine_rate, self.rate));
    }

    /// What a player has to know before the first frame (AudioSpecificConfig).
    pub fn config(&self) -> [u8; 2] {
        sys_encode::aac_config(self.rate)
    }

    /// Interleaved stereo in; each frame it completes to `frame`.
    pub fn encode(&mut self, data: &[f32], frame: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        match &mut self.convert {
            Some(c) => c.process(data, &mut self.ready),
            None => self.ready.extend_from_slice(&data[..data.len() & !1]),
        }
        let skip = &mut self.skip;
        let done = self.enc.encode_frames(&self.ready, &mut |f| {
            if *skip > 0 {
                *skip -= 1;
            } else {
                frame(f);
            }
        });
        self.ready.clear();
        done
    }
}

/// How many samples the encoder puts before the first of its input. Every
/// system's has its own number and Windows does not tell it, so it is heard:
/// a click goes through an encoder of the same kind and a decoder.
fn lead_in(rate: u32, kbps: u32) -> io::Result<usize> {
    const AT: usize = 4 * AAC_FRAME;
    let mut click = vec![0.0f32; 2 * 12 * AAC_FRAME];
    click[2 * AT..2 * AT + 2].fill(0.9);
    let mut frames = Vec::new();
    StreamEncoder::new(Codec::Aac, rate, kbps)?.encode_frames(&click, &mut |f| frames.push(f.to_vec()))?;
    let left = decode_aac(&frames, sys_encode::aac_config(rate)).unwrap_or_else(|e| {
        log::warn!("AAC: {e}");
        Vec::new()
    });
    let (at, peak) = left.iter().enumerate().skip(AT).fold((0, 0.0f32), |m, (i, x)| if x.abs() > m.1 { (i, x.abs()) } else { m });
    if peak < 0.2 {
        // Better a sound some thousandths of a second off than no video.
        log::warn!("AAC: the click that tells the encoder's delay got lost (peak {peak})");
        return Ok(2 * AAC_FRAME);
    }
    Ok(at - AT)
}

/// The left channel of AAC frames without headers.
fn decode_aac(frames: &[Vec<u8>], config: [u8; 2]) -> Result<Vec<f32>, symphonia::core::errors::Error> {
    let mut params = AudioCodecParameters::new();
    params.for_codec(CODEC_ID_AAC).with_extra_data(Box::new(config));
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(&params, &AudioDecoderOptions::default())?;
    let (mut out, mut both) = (Vec::new(), Vec::new());
    for (i, f) in frames.iter().enumerate() {
        let at = Timestamp::new((i * AAC_FRAME) as i64);
        let sound = decoder.decode(&Packet::new(0, at, Duration::new(AAC_FRAME as u64), f.clone()))?;
        both.resize(sound.samples_interleaved(), 0.0);
        sound.copy_to_slice_interleaved(&mut both[..]);
        out.extend(both.iter().step_by(2));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn music(secs: f64, rate: u32) -> Vec<f32> {
        let mut rng = 0x2468_ace1u32;
        (0..(secs * rate as f64) as usize)
            .flat_map(|i| {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let n = rng as f32 / u32::MAX as f32 - 0.5;
                let x = (i as f32 * 0.03).sin() * 0.4 + n * 0.1;
                [x, x * 0.9]
            })
            .collect()
    }

    /// (serial, beginning-of-stream, page length) for each Ogg page.
    fn pages(b: &[u8]) -> Vec<(u32, bool, usize)> {
        let mut at = 0;
        let mut out = Vec::new();
        while at < b.len() {
            assert_eq!(&b[at..at + 4], b"OggS", "page at {at}");
            let segs = b[at + 26] as usize;
            let body: usize = b[at + 27..at + 27 + segs].iter().map(|&x| x as usize).sum();
            let len = 27 + segs + body;
            out.push((u32::from_le_bytes(b[at + 14..at + 18].try_into().unwrap()), b[at + 5] & 2 != 0, len));
            at += len;
        }
        assert_eq!(at, b.len(), "whole pages only");
        out
    }

    fn find(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn ogg_comes_in_pages_and_chains_a_new_title() {
        let mut e = CastEncoder::new(CastFormat::Ogg, 44100, 128, Some(("Artist 1", "First"))).unwrap();
        let header = e.header().to_vec();
        assert!(find(&header, b"TITLE=First") && find(&header, b"ARTIST=Artist 1"));
        let mut out = header.clone();
        let mut chunks = 0;
        for c in music(3.0, 44100).chunks(2 * 1500) {
            let at = out.len();
            e.encode(c, &mut out).unwrap();
            // Every chunk is whole pages: a listener can join at any one.
            if out.len() > at {
                pages(&out[at..]);
                chunks += 1;
            }
        }
        assert!(chunks > 3, "pages come out as it goes ({chunks})");
        assert!(e.retitle("Artist 2", "Second", &mut out).unwrap());
        assert!(find(e.header(), b"TITLE=Second"));
        for c in music(1.0, 44100).chunks(2 * 1500) {
            e.encode(c, &mut out).unwrap();
        }
        let p = pages(&out);
        let starts: Vec<u32> = p.iter().filter(|x| x.1).map(|x| x.0).collect();
        assert_eq!(starts.len(), 2, "two chained streams");
        assert_ne!(starts[0], starts[1]);
        // About 128 kbit/s over the four seconds.
        let kbps = out.len() as f64 * 8.0 / 4.0 / 1000.0;
        assert!((60.0..200.0).contains(&kbps), "{kbps}");
        // The first stream plays as an ordinary Ogg file.
        let dir = std::env::temp_dir().join(format!("djmode-cast-ogg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = &out[..p.iter().take_while(|x| x.0 == starts[0]).map(|x| x.2).sum::<usize>()];
        std::fs::write(dir.join("a.ogg"), first).unwrap();
        let t = crate::decode::decode_file(&dir.join("a.ogg")).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(t.sample_rate, 44100);
        assert!((t.frames() as f64 / 44100.0 - 3.0).abs() < 0.1, "{} s", t.frames() as f64 / 44100.0);
    }

    #[test]
    fn high_rates_come_down_to_44_or_48() {
        use CastFormat::*;
        assert_eq!(stream_rate(Ogg, 48000), 48000);
        assert_eq!(stream_rate(Ogg, 32000), 32000);
        assert_eq!(stream_rate(Ogg, 96000), 48000);
        assert_eq!(stream_rate(Ogg, 88200), 44100);
        assert_eq!(stream_rate(Ogg, 176400), 44100);
        assert_eq!(stream_rate(Ogg, 64000), 48000);
        assert_eq!(stream_rate(Mp3, 32000), 32000);
        assert_eq!(stream_rate(Aac, 32000), 48000);
        assert_eq!(stream_rate(Aac, 22050), 44100);
        assert_eq!(stream_rate(Aac, 192000), 48000);
        // The encoder takes 96 kHz audio and streams at 48.
        let mut e = CastEncoder::new(CastFormat::Ogg, 96000, 128, None).unwrap();
        assert_eq!(e.sample_rate(), 48000);
        let mut out = e.header().to_vec();
        e.encode(&music(2.0, 96000), &mut out).unwrap();
        let dir = std::env::temp_dir().join(format!("djmode-cast-96-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ogg"), &out).unwrap();
        let t = crate::decode::decode_file(&dir.join("a.ogg"));
        std::fs::remove_dir_all(&dir).ok();
        let t = t.unwrap();
        assert_eq!(t.sample_rate, 48000);
        assert!(t.frames() as f64 / 48000.0 > 1.5, "{} s", t.frames() as f64 / 48000.0);
        // Any rate makes a stream.
        let e = CastEncoder::new(CastFormat::Ogg, 50000, 128, None).unwrap();
        assert_eq!(e.sample_rate(), 48000);
        assert!(CastEncoder::new(CastFormat::Ogg, 0, 128, None).is_err());
    }

    #[test]
    fn ogg_pages_keep_coming_on_silence() {
        let mut e = CastEncoder::new(CastFormat::Ogg, 48000, 128, None).unwrap();
        let mut out = Vec::new();
        let (mut last, mut gap) = (0.0f64, 0.0f64);
        for i in 1..=500 {
            let at = out.len();
            e.encode(&vec![0.0; 48000 * 2 / 50], &mut out).unwrap();
            let t = i as f64 / 50.0;
            if out.len() > at {
                gap = gap.max(t - last);
                last = t;
            }
        }
        gap = gap.max(10.0 - last);
        assert!(gap < 1.0, "a page every {gap} s on silence");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn aac_stream_plays() {
        aac_stream(48000, 48000);
        // AAC takes 44.1 or 48 kHz: other rates are converted.
        aac_stream(88200, 44100);
        aac_stream(32000, 48000);
    }

    #[cfg(target_os = "macos")]
    fn aac_stream(audio: u32, stream: u32) {
        assert!(CastFormat::Aac.available());
        let mut e = CastEncoder::new(CastFormat::Aac, audio, 128, None).unwrap();
        assert_eq!(e.sample_rate(), stream);
        assert!(e.header().is_empty());
        let mut out = Vec::new();
        for c in music(2.0, audio).chunks(2 * 777) {
            e.encode(c, &mut out).unwrap();
        }
        assert!(!e.retitle("a", "b", &mut out).unwrap(), "the server carries AAC titles");
        // A listener joining in the middle: from any frame on, it decodes.
        let mut at = 0;
        for _ in 0..20 {
            at += ((out[at + 3] as usize & 3) << 11) | ((out[at + 4] as usize) << 3) | (out[at + 5] as usize >> 5);
        }
        let dir = std::env::temp_dir().join(format!("djmode-cast-aac-{audio}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.aac"), &out[at..]).unwrap();
        let t = crate::decode::decode_file(&dir.join("a.aac"));
        std::fs::remove_dir_all(&dir).ok();
        let t = t.unwrap();
        assert_eq!(t.sample_rate, stream);
        let secs = t.frames() as f64 / stream as f64;
        assert!((1.3..2.0).contains(&secs), "{secs} s");
        let peak = t.as_slice().unwrap().iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.2, "{peak}");
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn a_videos_sound_is_where_it_was() {
        // Two seconds at `rate`: a click of a fraction of a millisecond in
        // the middle, silence around it.
        let click = |rate: u32| -> Vec<f32> {
            (0..2 * rate as i64)
                .flat_map(|i| {
                    let ms = (i - rate as i64) as f32 / rate as f32 * 1000.0;
                    [if ms.abs() < 0.2 { 0.9 * (ms / 0.2 * std::f32::consts::FRAC_PI_2).cos().powi(2) } else { 0.0 }; 2]
                })
                .collect()
        };
        for (first, then, rate) in [(48000, 48000, 48000), (44100, 48000, 44100), (96000, 44100, 48000), (32000, 192000, 48000)] {
            let mut e = AacFrames::new(first, 160).unwrap();
            assert_eq!(e.rate(), rate);
            let config = e.config();
            let mut frames: Vec<Vec<u8>> = Vec::new();
            // Another card, or the same one again, after two seconds.
            for engine in [first, then] {
                e.set_input_rate(engine);
                for c in click(engine).chunks(2 * 777) {
                    e.encode(c, &mut |f| frames.push(f.to_vec())).unwrap();
                }
            }
            assert!(frames.len() * AAC_FRAME <= 4 * rate as usize, "nothing ahead of its time");
            // What it kept back comes out with silence.
            e.encode(&vec![0.0; then as usize / 10 * 2], &mut |f| frames.push(f.to_vec())).unwrap();
            assert!(frames.len() * AAC_FRAME >= 4 * rate as usize);
            assert_eq!((e.rate(), e.config()), (rate, config), "as it began");
            let heard = decode_aac(&frames, config).unwrap();
            for (from, at) in [(0, 1.0), (2 * rate as usize, 3.0)] {
                let part = &heard[from..from + 2 * rate as usize];
                let (i, peak) = part.iter().enumerate().fold((0, 0.0f32), |m, (i, x)| if x.abs() > m.1 { (i, x.abs()) } else { m });
                let off = (from + i) as f64 / rate as f64 - at;
                assert!(peak > 0.4 && off.abs() < 0.001, "{first} then {then} Hz: the click at {at} s is {off} s off ({peak})");
            }
        }
        assert!(AacFrames::new(0, 160).is_err());
    }

    /// Apple documents 2112 samples: the click tells the same.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_encoders_delay_is_heard_right() {
        for (rate, kbps) in [(44100, 128), (48000, 160), (48000, 256)] {
            assert_eq!(lead_in(rate, kbps).unwrap(), 2112, "{rate} Hz, {kbps} kbit/s");
        }
    }

    /// Where each MP3 frame starts (MPEG-1 Layer III), from the headers.
    #[cfg(not(windows))]
    fn mp3_frames(b: &[u8], rate: usize) -> Vec<usize> {
        const KBPS: [usize; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
        let (mut at, mut out) = (0, Vec::new());
        while at < b.len() {
            assert_eq!((b[at], b[at + 1]), (0xFF, 0xFB), "frame {} at {at}", out.len());
            out.push(at);
            at += 144_000 * KBPS[(b[at + 2] >> 4) as usize] / rate + (b[at + 2] >> 1 & 1) as usize;
        }
        assert_eq!(at, b.len(), "whole frames only");
        out
    }

    #[cfg(not(windows))]
    #[test]
    fn mp3_stream_plays_from_any_chunk() {
        assert!(CastFormat::Mp3.available());
        for (audio, stream) in [(48000, 48000), (44100, 44100), (96000, 48000)] {
            let mut e = CastEncoder::new(CastFormat::Mp3, audio, 192, None).unwrap();
            assert_eq!(e.sample_rate(), stream);
            assert!(e.header().is_empty(), "no headers, no length: a stream has no end");
            let input = music(3.0, audio);
            let (mut out, mut chunks) = (Vec::new(), Vec::new());
            for c in input.chunks(2 * 777) {
                let at = out.len();
                e.encode(c, &mut out).unwrap();
                if out.len() > at {
                    mp3_frames(&out[at..], stream as usize);
                    chunks.push(at);
                }
            }
            assert!(!e.retitle("a", "b", &mut out).unwrap(), "the server carries MP3 titles");
            let frames = mp3_frames(&out, stream as usize).len();
            let kbps = out.len() as f64 * 8.0 / (frames as f64 * 1152.0 / stream as f64) / 1000.0;
            assert!((kbps - 192.0).abs() < 2.0, "{kbps} kbit/s");
            // A listener joining in the middle.
            let from = chunks[chunks.len() / 3];
            let dir = std::env::temp_dir().join(format!("djmode-cast-mp3-{audio}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("a.mp3"), &out[from..]).unwrap();
            let t = crate::decode::decode_file(&dir.join("a.mp3"));
            std::fs::remove_dir_all(&dir).ok();
            let t = t.unwrap();
            assert_eq!(t.sample_rate, stream);
            let secs = t.frames() as f64 / stream as f64;
            assert!((1.7..2.2).contains(&secs), "{secs} s");
            let peak = t.as_slice().unwrap().iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((0.4..0.7).contains(&peak), "{peak}");
        }
    }
}
