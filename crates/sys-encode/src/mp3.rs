//! MP3 where the system has no encoder for it (macOS decodes MP3 but does
//! not write it): audio2mp3-core, constant bit rate. The crate is young, so
//! nothing here takes its word for the sound: dj-engine's tests decode what
//! it writes and hold it to numbers.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use audio2mp3_core::{Bitrate, EncoderConfig, Mp3Encoder};

/// The bit rates there are, kbit/s.
const RATES: [u16; 8] = [64, 96, 128, 160, 192, 224, 256, 320];

/// (Its messages are in Spanish: the name of the error says as much.)
fn err(e: audio2mp3_core::Error) -> io::Error {
    io::Error::other(format!("MP3 encoder: {e:?}"))
}

/// The legal bit rate nearest to `kbps`.
fn nearest(kbps: u32) -> u16 {
    RATES.into_iter().min_by_key(|&r| (r as u32).abs_diff(kbps)).unwrap_or(192)
}

/// PCM in, whole MP3 frames out: a file's and a stream's encoder.
struct Mp3 {
    /// (Boxed: it holds its tables and its last frames, some 80 KB.)
    enc: Box<Mp3Encoder>,
    pcm: Vec<i16>,
    rng: u32,
}

impl Mp3 {
    fn new(sample_rate: u32, kbps: u32) -> io::Result<Mp3> {
        let bitrate = Bitrate::from_kbps(nearest(kbps)).map_err(err)?;
        let enc = Mp3Encoder::new(EncoderConfig { sample_rate, channels: 2, bitrate }).map_err(err)?;
        Ok(Mp3 { enc: Box::new(enc), pcm: Vec::new(), rng: 0x9e37_79b9 })
    }

    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as f32 / u32::MAX as f32
    }

    /// The encoder takes 16 bits: triangular dither, as for a 16-bit WAV.
    fn sample(&mut self, x: f32) -> i16 {
        if x.is_nan() {
            return 0;
        }
        let v = x * 32768.0 + self.rand() - self.rand();
        v.round().clamp(-32768.0, 32767.0) as i16
    }

    fn encode(&mut self, data: &[f32], out: &mut Vec<u8>) -> io::Result<()> {
        // In pieces: the encoder makes room for the most a call can bring.
        for chunk in data[..data.len() & !1].chunks(4096 * 2) {
            let mut pcm = std::mem::take(&mut self.pcm);
            pcm.clear();
            pcm.extend(chunk.iter().map(|&x| self.sample(x)));
            let done = self.enc.encode(&pcm, out);
            self.pcm = pcm;
            done.map_err(err)?;
        }
        Ok(())
    }
}

/// An .mp3 file.
pub struct Encoder {
    out: BufWriter<File>,
    mp3: Mp3,
    buf: Vec<u8>,
}

impl Encoder {
    pub fn create(path: &Path, sample_rate: u32, kbps: u32) -> io::Result<Encoder> {
        let mut mp3 = Mp3::new(sample_rate, kbps)?;
        // A first frame that says how long the file is; blank until the end
        // is known. If that never comes, players work the length out.
        mp3.enc.enable_info_frame().map_err(err)?;
        Ok(Encoder { out: BufWriter::with_capacity(1 << 16, File::create(path)?), mp3, buf: Vec::new() })
    }

    pub fn write(&mut self, data: &[f32]) -> io::Result<()> {
        self.buf.clear();
        self.mp3.encode(data, &mut self.buf)?;
        self.out.write_all(&self.buf)
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.buf.clear();
        self.mp3.enc.flush(&mut self.buf).map_err(err)?;
        self.out.write_all(&self.buf)?;
        let mut info = vec![0; self.mp3.enc.info_frame_size()];
        let n = self.mp3.enc.info_frame_into(&mut info).map_err(err)?;
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&info[..n])?;
        self.out.flush()
    }
}

/// A live stream: whole frames as they are ready.
pub struct Stream {
    mp3: Mp3,
    buf: Vec<u8>,
}

impl Stream {
    pub fn new(sample_rate: u32, kbps: u32) -> io::Result<Stream> {
        Ok(Stream { mp3: Mp3::new(sample_rate, kbps)?, buf: Vec::new() })
    }

    /// Interleaved stereo in; the frames it completes to `frame`, together.
    pub fn encode(&mut self, data: &[f32], frame: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        self.buf.clear();
        self.mp3.encode(data, &mut self.buf)?;
        if !self.buf.is_empty() {
            frame(&self.buf);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(frames: usize) -> Vec<f32> {
        let mut rng = 0x1234_5678u32;
        (0..frames * 2)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                rng as f32 / u32::MAX as f32 - 0.5
            })
            .collect()
    }

    /// How the sound is cut up on its way in changes nothing.
    #[test]
    fn any_chunks_give_the_same_bytes() {
        let input = noise(110_000);
        let encode = |frames: usize| {
            let mut s = Stream::new(44100, 192).unwrap();
            let mut out = Vec::new();
            for c in input.chunks(frames * 2) {
                s.encode(c, &mut |f| out.extend_from_slice(f)).unwrap();
            }
            out
        };
        let whole = encode(100_000);
        assert!(whole.len() > 55_000, "{} bytes", whole.len());
        for frames in [1, 7, 1151, 1153] {
            assert!(encode(frames) == whole, "{frames} frames at a time");
        }
    }

    #[test]
    fn bit_rates_go_to_the_nearest_there_is() {
        for (want, got) in [(0, 64), (64, 64), (100, 96), (128, 128), (200, 192), (250, 256), (320, 320), (999, 320)] {
            assert_eq!(nearest(want), got, "{want}");
        }
        assert!(Stream::new(22050, 128).is_err());
        assert!(Stream::new(32000, 128).is_ok());
    }

    #[test]
    fn a_disk_that_refuses_is_an_error() {
        let dir = std::env::temp_dir().join(format!("djmode-mp3-dir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(Encoder::create(&dir, 44100, 192).is_err(), "a folder is no file");
        std::fs::remove_dir_all(&dir).ok();
    }
}
