//! Compressed audio from the encoders the operating system already has, so
//! no codec with a restrictive license ships in the app: AAC (.m4a) through
//! AudioToolbox on macOS; AAC and MP3 through Media Foundation on Windows.
//! Files, and live streams (AAC in ADTS frames, MP3 frames as they are).

use std::io;
use std::path::Path;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Aac,
    Mp3,
}

impl Codec {
    /// Whether this system can encode it.
    pub fn available(self) -> bool {
        match self {
            Codec::Aac => cfg!(any(target_os = "macos", windows)),
            Codec::Mp3 => cfg!(windows),
        }
    }

    /// Sample rates the system encoders take.
    pub fn supports_rate(self, sample_rate: u32) -> bool {
        matches!(sample_rate, 44100 | 48000) || (self == Codec::Mp3 && sample_rate == 32000)
    }

    /// The rate to encode audio at `sample_rate` at: its own if the
    /// encoder takes it, else 44.1 kHz for its family (22.05, 88.2,
    /// 176.4…) and 48 kHz for the rest. The caller converts.
    pub fn rate_for(self, sample_rate: u32) -> u32 {
        if self.supports_rate(sample_rate) {
            sample_rate
        } else if sample_rate.is_multiple_of(11025) {
            44100
        } else {
            48000
        }
    }
}

/// Interleaved stereo `f32` in, a compressed file out.
pub struct Encoder {
    #[cfg(target_os = "macos")]
    inner: mac::Encoder,
    #[cfg(windows)]
    inner: win::Encoder,
}

impl Encoder {
    /// A new file at `path` (replaced if it exists), at about `kbps`.
    pub fn create(path: &Path, codec: Codec, sample_rate: u32, kbps: u32) -> io::Result<Encoder> {
        check_codec(codec, sample_rate)?;
        #[cfg(target_os = "macos")]
        return Ok(Encoder { inner: mac::Encoder::create(path, codec, sample_rate, kbps)? });
        #[cfg(windows)]
        return Ok(Encoder { inner: win::Encoder::create(path, codec, sample_rate, kbps)? });
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (path, kbps);
            unreachable!("no system encoders here")
        }
    }

    pub fn write(&mut self, frames: &[f32]) -> io::Result<()> {
        #[cfg(any(target_os = "macos", windows))]
        return self.inner.write(frames);
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = frames;
            unreachable!()
        }
    }

    /// Flush and close the file.
    pub fn finish(self) -> io::Result<()> {
        #[cfg(any(target_os = "macos", windows))]
        return self.inner.finish();
        #[cfg(not(any(target_os = "macos", windows)))]
        unreachable!()
    }
}

fn check_codec(codec: Codec, sample_rate: u32) -> io::Result<()> {
    if !codec.available() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{codec:?} is not available on this system")));
    }
    if !codec.supports_rate(sample_rate) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{codec:?} needs 44.1 or 48 kHz; the audio runs at {} Hz — pick another format or rate", sample_rate),
        ));
    }
    Ok(())
}

/// The ADTS frame header (7 bytes, no CRC) for one AAC-LC stereo frame of
/// `payload` bytes, so a stream can be joined at any frame.
pub fn adts_header(sample_rate: u32, payload: usize) -> [u8; 7] {
    const RATES: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
    let index = RATES.iter().position(|&r| r == sample_rate).unwrap_or(4) as u8;
    let len = (payload + 7) as u32;
    let (profile, channels) = (1u8, 2u8); // AAC LC, stereo
    [
        0xFF,
        0xF1, // MPEG-4, layer 0, no CRC
        (profile << 6) | (index << 2) | (channels >> 2),
        ((channels & 3) << 6) | (len >> 11) as u8,
        (len >> 3) as u8,
        (((len & 7) << 5) as u8) | 0x1F,
        0xFC, // buffer fullness: variable; one raw block
    ]
}

/// A live stream: PCM in, whole frames out as they are ready.
pub struct StreamEncoder {
    codec: Codec,
    sample_rate: u32,
    #[cfg(target_os = "macos")]
    inner: mac::Stream,
    #[cfg(windows)]
    inner: win::Stream,
}

impl StreamEncoder {
    pub fn new(codec: Codec, sample_rate: u32, kbps: u32) -> io::Result<StreamEncoder> {
        check_codec(codec, sample_rate)?;
        #[cfg(target_os = "macos")]
        return Ok(StreamEncoder { codec, sample_rate, inner: mac::Stream::new(sample_rate, kbps)? });
        #[cfg(windows)]
        return Ok(StreamEncoder { codec, sample_rate, inner: win::Stream::new(codec, sample_rate, kbps) });
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = kbps;
            unreachable!("no system encoders here")
        }
    }

    /// Interleaved stereo in; the frames it completes are appended to `out`
    /// (AAC with an ADTS header each, MP3 as the encoder makes them).
    pub fn encode(&mut self, data: &[f32], out: &mut Vec<u8>) -> io::Result<()> {
        let (codec, rate) = (self.codec, self.sample_rate);
        let mut frame = |f: &[u8]| {
            if codec == Codec::Aac {
                out.extend_from_slice(&adts_header(rate, f.len()));
            }
            out.extend_from_slice(f);
        };
        #[cfg(any(target_os = "macos", windows))]
        return self.inner.encode(data, &mut frame);
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (data, &mut frame);
            unreachable!()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adts_header_fields() {
        let h = adts_header(48000, 300);
        assert_eq!(h[0], 0xFF);
        assert_eq!(h[1] & 0xF6, 0xF0); // sync, MPEG-4, layer 0
        assert_eq!(h[1] & 1, 1); // no CRC
        assert_eq!(h[2] >> 6, 1); // LC
        assert_eq!((h[2] >> 2) & 0xF, 3); // 48 kHz
        let channels = ((h[2] & 1) << 2) | (h[3] >> 6);
        assert_eq!(channels, 2);
        let len = ((h[3] as usize & 3) << 11) | ((h[4] as usize) << 3) | (h[5] as usize >> 5);
        assert_eq!(len, 307);
        assert_eq!((adts_header(44100, 0)[2] >> 2) & 0xF, 4);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn aac_stream_makes_adts_frames() {
        let mut enc = StreamEncoder::new(Codec::Aac, 48000, 128).unwrap();
        let mut out = Vec::new();
        // Two seconds of noise (hard to squeeze, so the bitrate shows), in
        // odd-sized pieces as the tap delivers them.
        let mut rng = 0x1234_5678u32;
        let mut noise = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as f32 / u32::MAX as f32 - 0.5
        };
        let tone: Vec<f32> = (0..96000 * 2).map(|_| noise() * 0.5).collect();
        for chunk in tone.chunks(2 * 999) {
            enc.encode(chunk, &mut out).unwrap();
        }
        // Walk the frames: each header says how long it is.
        let (mut at, mut frames) = (0, 0);
        while at + 7 <= out.len() {
            assert_eq!((out[at], out[at + 1]), (0xFF, 0xF1), "frame {frames} at {at}");
            let len = ((out[at + 3] as usize & 3) << 11) | ((out[at + 4] as usize) << 3) | (out[at + 5] as usize >> 5);
            assert!(len > 7);
            at += len;
            frames += 1;
        }
        assert_eq!(at, out.len(), "whole frames only");
        // 1024 frames each; the encoder holds back a little.
        assert!((85..=94).contains(&frames), "{frames} frames");
        // About 128 kbit/s.
        let kbps = out.len() as f64 * 8.0 / 2.0 / 1000.0;
        assert!((90.0..170.0).contains(&kbps), "{kbps} kbit/s");
    }
}
