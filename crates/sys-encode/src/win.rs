//! AAC and MP3 through Media Foundation's sink writer. The writer is made on
//! the thread that writes (in a multithreaded COM apartment), on the first
//! write: the call that creates `Encoder` may come from the UI thread.

use std::io;
use std::path::{Path, PathBuf};

use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

use crate::Codec;

/// MF_SDK_VERSION << 16 | MF_API_VERSION.
const MF_VERSION: u32 = 0x0002_0070;

fn err(e: windows::core::Error, what: &str) -> io::Error {
    io::Error::other(format!("{what}: {e}"))
}

struct Open {
    writer: IMFSinkWriter,
    stream: u32,
    /// Frames written, for the sample times.
    frames: u64,
    com: bool,
}

pub struct Encoder {
    path: PathBuf,
    codec: Codec,
    sample_rate: u32,
    kbps: u32,
    open: Option<Open>,
}

// Media Foundation objects here live in the multithreaded apartment and are
// used from one thread at a time.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn create(path: &Path, codec: Codec, sample_rate: u32, kbps: u32) -> io::Result<Encoder> {
        // Claim the name now, so a bad folder fails at once.
        std::fs::File::create(path)?;
        Ok(Encoder { path: path.to_path_buf(), codec, sample_rate, kbps, open: None })
    }

    fn open(&mut self) -> io::Result<&mut Open> {
        if self.open.is_none() {
            // SAFETY: COM and Media Foundation set up for this thread; every
            // object is created and used here.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let opened = unsafe { self.make() };
            match opened {
                Ok((writer, stream)) => self.open = Some(Open { writer, stream, frames: 0, com }),
                Err(e) => {
                    unsafe {
                        let _ = MFShutdown();
                        if com {
                            CoUninitialize();
                        }
                    }
                    return Err(e);
                }
            }
        }
        Ok(self.open.as_mut().unwrap())
    }

    unsafe fn make(&self) -> io::Result<(IMFSinkWriter, u32)> {
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| err(e, "Media Foundation"))?;
        let url = HSTRING::from(self.path.as_os_str());
        let writer = MFCreateSinkWriterFromURL(&url, None, None).map_err(|e| err(e, "file"))?;
        let (subtype, bytes_per_sec): (GUID, u32) = match self.codec {
            // The AAC encoder takes 96, 128, 160 or 192 kbit/s.
            Codec::Aac => (MFAudioFormat_AAC, self.kbps.clamp(96, 192) / 32 * 4000),
            Codec::Mp3 => (MFAudioFormat_MP3, self.kbps.clamp(128, 320) * 125),
        };
        let out = MFCreateMediaType().map_err(|e| err(e, "format"))?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| err(e, "format"))?;
        out.SetGUID(&MF_MT_SUBTYPE, &subtype).map_err(|e| err(e, "format"))?;
        out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.sample_rate).map_err(|e| err(e, "format"))?;
        out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| err(e, "format"))?;
        out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec).map_err(|e| err(e, "format"))?;
        if self.codec == Codec::Aac {
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| err(e, "format"))?;
        }
        let stream = writer.AddStream(&out).map_err(|e| err(e, "encoder"))?;
        let input = MFCreateMediaType().map_err(|e| err(e, "input"))?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| err(e, "input"))?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.sample_rate).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, self.sample_rate * 4).map_err(|e| err(e, "input"))?;
        writer.SetInputMediaType(stream, &input, None).map_err(|e| err(e, "input"))?;
        writer.BeginWriting().map_err(|e| err(e, "start"))?;
        Ok((writer, stream))
    }

    pub fn write(&mut self, data: &[f32]) -> io::Result<()> {
        let sr = self.sample_rate as i64;
        let o = self.open()?;
        for chunk in data.chunks(4096 * 2) {
            let frames = chunk.len() / 2;
            let len = (chunk.len() * 2) as u32;
            // SAFETY: the buffer is locked while it is filled with `len`
            // bytes, exactly its size.
            unsafe {
                let buf = MFCreateMemoryBuffer(len).map_err(|e| err(e, "buffer"))?;
                let mut p: *mut u8 = std::ptr::null_mut();
                buf.Lock(&mut p, None, None).map_err(|e| err(e, "buffer"))?;
                let out = std::slice::from_raw_parts_mut(p as *mut i16, chunk.len());
                for (o, &x) in out.iter_mut().zip(chunk) {
                    *o = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                }
                buf.Unlock().map_err(|e| err(e, "buffer"))?;
                buf.SetCurrentLength(len).map_err(|e| err(e, "buffer"))?;
                let sample = MFCreateSample().map_err(|e| err(e, "sample"))?;
                sample.AddBuffer(&buf).map_err(|e| err(e, "sample"))?;
                // 100 ns units.
                sample.SetSampleTime(o.frames as i64 * 10_000_000 / sr).map_err(|e| err(e, "sample"))?;
                sample.SetSampleDuration(frames as i64 * 10_000_000 / sr).map_err(|e| err(e, "sample"))?;
                o.writer.WriteSample(o.stream, &sample).map_err(|e| err(e, "write"))?;
            }
            o.frames += frames as u64;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let Some(o) = self.open.take() else { return Ok(()) };
        // SAFETY: finalising and shutting down what `open` set up, on the
        // same thread.
        let done = unsafe { o.writer.Finalize() }.map_err(|e| err(e, "close"));
        drop(o.writer);
        unsafe {
            let _ = MFShutdown();
            if o.com {
                CoUninitialize();
            }
        }
        done
    }
}

/// A live stream through the encoder transform itself (no file): AAC as raw
/// frames (the caller adds ADTS headers), MP3 frames as they are. Made on
/// the first write, on the thread that writes, like `Encoder`.
pub struct Stream {
    codec: Codec,
    sample_rate: u32,
    kbps: u32,
    open: Option<Transform>,
}

struct Transform {
    mft: IMFTransform,
    /// Output buffer size, when the transform doesn't bring its own.
    out_size: u32,
    provides: bool,
    frames: u64,
    com: bool,
}

// As `Encoder`: one thread at a time, in the multithreaded apartment.
unsafe impl Send for Stream {}

impl Stream {
    pub fn new(codec: Codec, sample_rate: u32, kbps: u32) -> Stream {
        Stream { codec, sample_rate, kbps, open: None }
    }

    unsafe fn media_types(&self) -> io::Result<(IMFMediaType, IMFMediaType)> {
        let (subtype, bytes_per_sec): (GUID, u32) = match self.codec {
            Codec::Aac => (MFAudioFormat_AAC, self.kbps.clamp(96, 192) / 32 * 4000),
            Codec::Mp3 => (MFAudioFormat_MP3, self.kbps.clamp(128, 320) * 125),
        };
        let out = MFCreateMediaType().map_err(|e| err(e, "format"))?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| err(e, "format"))?;
        out.SetGUID(&MF_MT_SUBTYPE, &subtype).map_err(|e| err(e, "format"))?;
        out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.sample_rate).map_err(|e| err(e, "format"))?;
        out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| err(e, "format"))?;
        out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec).map_err(|e| err(e, "format"))?;
        match self.codec {
            Codec::Aac => {
                out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| err(e, "format"))?;
                // Raw frames: one per output sample.
                out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).map_err(|e| err(e, "format"))?;
            }
            Codec::Mp3 => out.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 1).map_err(|e| err(e, "format"))?,
        }
        let input = MFCreateMediaType().map_err(|e| err(e, "input"))?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| err(e, "input"))?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, self.sample_rate).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).map_err(|e| err(e, "input"))?;
        input.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, self.sample_rate * 4).map_err(|e| err(e, "input"))?;
        Ok((input, out))
    }

    unsafe fn make(&self) -> io::Result<(IMFTransform, u32, bool)> {
        MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| err(e, "Media Foundation"))?;
        let clsid = match self.codec {
            Codec::Aac => AACMFTEncoder,
            Codec::Mp3 => MP3ACMCodecWrapper,
        };
        let mft: IMFTransform = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER).map_err(|e| err(e, "encoder"))?;
        let (input, out) = self.media_types()?;
        // The AAC encoder wants its output type first, the MP3 encoder its
        // input type first.
        let set = |first_out: bool| -> windows::core::Result<()> {
            if first_out {
                mft.SetOutputType(0, &out, 0)?;
                mft.SetInputType(0, &input, 0)
            } else {
                mft.SetInputType(0, &input, 0)?;
                mft.SetOutputType(0, &out, 0)
            }
        };
        set(self.codec == Codec::Aac).or_else(|_| set(self.codec != Codec::Aac)).map_err(|e| err(e, "encoder format"))?;
        let info = mft.GetOutputStreamInfo(0).map_err(|e| err(e, "encoder"))?;
        let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| err(e, "encoder"))?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| err(e, "encoder"))?;
        Ok((mft, info.cbSize.max(8192), provides))
    }

    fn open(&mut self) -> io::Result<&mut Transform> {
        if self.open.is_none() {
            // SAFETY: COM and Media Foundation set up for this thread; the
            // transform is made and used here.
            let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            match unsafe { self.make() } {
                Ok((mft, out_size, provides)) => self.open = Some(Transform { mft, out_size, provides, frames: 0, com }),
                Err(e) => {
                    unsafe {
                        let _ = MFShutdown();
                        if com {
                            CoUninitialize();
                        }
                    }
                    return Err(e);
                }
            }
        }
        Ok(self.open.as_mut().unwrap())
    }

    pub fn encode(&mut self, data: &[f32], frame: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        let sr = self.sample_rate as i64;
        let t = self.open()?;
        for chunk in data.chunks(4096 * 2) {
            let frames = chunk.len() / 2;
            let len = (frames * 4) as u32;
            // SAFETY: the input buffer is locked while it is filled with
            // `len` bytes, exactly its size; output samples are read while
            // locked and released after.
            unsafe {
                let buf = MFCreateMemoryBuffer(len).map_err(|e| err(e, "buffer"))?;
                let mut p: *mut u8 = std::ptr::null_mut();
                buf.Lock(&mut p, None, None).map_err(|e| err(e, "buffer"))?;
                let pcm = std::slice::from_raw_parts_mut(p as *mut i16, frames * 2);
                for (o, &x) in pcm.iter_mut().zip(chunk) {
                    *o = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                }
                buf.Unlock().map_err(|e| err(e, "buffer"))?;
                buf.SetCurrentLength(len).map_err(|e| err(e, "buffer"))?;
                let sample = MFCreateSample().map_err(|e| err(e, "sample"))?;
                sample.AddBuffer(&buf).map_err(|e| err(e, "sample"))?;
                sample.SetSampleTime(t.frames as i64 * 10_000_000 / sr).map_err(|e| err(e, "sample"))?;
                sample.SetSampleDuration(frames as i64 * 10_000_000 / sr).map_err(|e| err(e, "sample"))?;
                // Take what is ready until the transform takes more input.
                loop {
                    match t.mft.ProcessInput(0, &sample, 0) {
                        Ok(()) => break,
                        Err(e) if e.code() == MF_E_NOTACCEPTING => drain(t, frame)?,
                        Err(e) => return Err(err(e, "encode")),
                    }
                }
                drain(t, frame)?;
            }
            t.frames += frames as u64;
        }
        Ok(())
    }
}

/// Every frame the transform has ready, to `frame`.
unsafe fn drain(t: &Transform, frame: &mut dyn FnMut(&[u8])) -> io::Result<()> {
    loop {
        let sample = if t.provides {
            None
        } else {
            let s = MFCreateSample().map_err(|e| err(e, "sample"))?;
            let b = MFCreateMemoryBuffer(t.out_size).map_err(|e| err(e, "buffer"))?;
            s.AddBuffer(&b).map_err(|e| err(e, "sample"))?;
            Some(s)
        };
        let mut out = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let r = t.mft.ProcessOutput(0, &mut out, &mut status);
        let sample = std::mem::ManuallyDrop::take(&mut out[0].pSample);
        drop(std::mem::ManuallyDrop::take(&mut out[0].pEvents));
        match r {
            Ok(()) => {
                let Some(sample) = sample else { continue };
                let buf = sample.ConvertToContiguousBuffer().map_err(|e| err(e, "output"))?;
                let mut p: *mut u8 = std::ptr::null_mut();
                let mut n = 0u32;
                buf.Lock(&mut p, None, Some(&mut n)).map_err(|e| err(e, "output"))?;
                if n > 0 {
                    frame(std::slice::from_raw_parts(p, n as usize));
                }
                buf.Unlock().map_err(|e| err(e, "output"))?;
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
            Err(e) => return Err(err(e, "encode")),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(t) = self.open.take() {
            // SAFETY: shutting down what `open` set up.
            unsafe {
                let _ = t.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
                drop(t.mft);
                let _ = MFShutdown();
                if t.com {
                    CoUninitialize();
                }
            }
        }
    }
}
