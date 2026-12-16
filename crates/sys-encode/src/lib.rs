//! Compressed audio from the encoders the operating system already has, so
//! no codec with a restrictive license ships in the app: AAC (.m4a) through
//! AudioToolbox on macOS; AAC and MP3 through Media Foundation on Windows.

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
        if !codec.available() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{codec:?} is not available on this system")));
        }
        if !codec.supports_rate(sample_rate) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{codec:?} needs 44.1 or 48 kHz; the audio runs at {} Hz — pick another format or rate", sample_rate),
            ));
        }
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
