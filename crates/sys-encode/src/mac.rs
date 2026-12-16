//! AAC through AudioToolbox: files with ExtAudioFile, live streams with an
//! AudioConverter (bindings written out here; the few calls needed do not
//! justify a bindings crate).

use std::ffi::c_void;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use crate::Codec;

type OSStatus = i32;
type ExtAudioFileRef = *mut c_void;
type AudioConverterRef = *mut c_void;
type CFURLRef = *const c_void;

#[repr(C)]
#[derive(Default)]
struct StreamDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    buffers: [AudioBuffer; 1],
}

#[repr(C)]
struct PacketDescription {
    start_offset: i64,
    variable_frames: u32,
    data_byte_size: u32,
}

type InputProc = unsafe extern "C" fn(AudioConverterRef, *mut u32, *mut AudioBufferList, *mut *mut PacketDescription, *mut c_void) -> OSStatus;

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioConverterNew(from: *const StreamDescription, to: *const StreamDescription, out: *mut AudioConverterRef) -> OSStatus;
    fn AudioConverterDispose(converter: AudioConverterRef) -> OSStatus;
    fn AudioConverterGetProperty(converter: AudioConverterRef, id: u32, size: *mut u32, data: *mut c_void) -> OSStatus;
    fn AudioConverterFillComplexBuffer(
        converter: AudioConverterRef,
        input: InputProc,
        user: *mut c_void,
        packets: *mut u32,
        out: *mut AudioBufferList,
        descriptions: *mut PacketDescription,
    ) -> OSStatus;
    fn ExtAudioFileCreateWithURL(
        url: CFURLRef,
        file_type: u32,
        format: *const StreamDescription,
        layout: *const c_void,
        flags: u32,
        out: *mut ExtAudioFileRef,
    ) -> OSStatus;
    fn ExtAudioFileSetProperty(file: ExtAudioFileRef, id: u32, size: u32, data: *const c_void) -> OSStatus;
    fn ExtAudioFileGetProperty(file: ExtAudioFileRef, id: u32, size: *mut u32, data: *mut c_void) -> OSStatus;
    fn ExtAudioFileWrite(file: ExtAudioFileRef, frames: u32, data: *const AudioBufferList) -> OSStatus;
    fn ExtAudioFileDispose(file: ExtAudioFileRef) -> OSStatus;
    fn AudioConverterSetProperty(converter: AudioConverterRef, id: u32, size: u32, data: *const c_void) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(alloc: *const c_void, path: *const u8, len: isize, is_dir: u8) -> CFURLRef;
    fn CFRelease(cf: *const c_void);
}

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const M4A_FILE: u32 = code(b"m4af");
const FORMAT_AAC: u32 = code(b"aac ");
const FORMAT_PCM: u32 = code(b"lpcm");
/// Float, packed, native endian.
const FLOAT_PACKED: u32 = 1 | 8;
const CLIENT_FORMAT: u32 = code(b"cfmt");
const AUDIO_CONVERTER: u32 = code(b"acnv");
const CONVERTER_CONFIG: u32 = code(b"accf");
const ENCODE_BIT_RATE: u32 = code(b"brat");
const ERASE_FILE: u32 = 1;
const MAX_OUTPUT_PACKET: u32 = code(b"xops");
/// From our input callback: that was all the input there is for now.
const WAIT_FOR_INPUT: OSStatus = code(b"wait") as OSStatus;

fn pcm_format(sample_rate: u32) -> StreamDescription {
    StreamDescription {
        sample_rate: sample_rate as f64,
        format_id: FORMAT_PCM,
        format_flags: FLOAT_PACKED,
        bytes_per_packet: 8,
        frames_per_packet: 1,
        bytes_per_frame: 8,
        channels_per_frame: 2,
        bits_per_channel: 32,
        reserved: 0,
    }
}

fn check(status: OSStatus, what: &str) -> io::Result<()> {
    if status == 0 {
        return Ok(());
    }
    // Most statuses are four printable characters.
    let b = status.to_be_bytes();
    let text = if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') { format!(" '{}'", String::from_utf8_lossy(&b)) } else { String::new() };
    Err(io::Error::other(format!("{what}: error {status}{text}")))
}

pub struct Encoder {
    file: ExtAudioFileRef,
}

// The file is only ever used from one thread at a time.
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn create(path: &Path, codec: Codec, sample_rate: u32, kbps: u32) -> io::Result<Encoder> {
        if codec != Codec::Aac {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "only AAC on macOS"));
        }
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: plain CoreFoundation and AudioToolbox calls with valid
        // pointers; the URL is released once the file holds it.
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(null(), bytes.as_ptr(), bytes.len() as isize, 0);
            if url.is_null() {
                return Err(io::Error::other("bad file path"));
            }
            let out = StreamDescription { sample_rate: sample_rate as f64, format_id: FORMAT_AAC, channels_per_frame: 2, ..Default::default() };
            let mut file = null_mut();
            let status = ExtAudioFileCreateWithURL(url, M4A_FILE, &out, null(), ERASE_FILE, &mut file);
            CFRelease(url);
            check(status, "AAC file")?;
            let enc = Encoder { file };
            let client = pcm_format(sample_rate);
            let size = std::mem::size_of::<StreamDescription>() as u32;
            check(ExtAudioFileSetProperty(file, CLIENT_FORMAT, size, &client as *const _ as *const c_void), "AAC input")?;
            // The bitrate is set on the file's converter, which then has to
            // be told to take it up.
            let mut conv: AudioConverterRef = null_mut();
            let mut size = std::mem::size_of::<AudioConverterRef>() as u32;
            if ExtAudioFileGetProperty(file, AUDIO_CONVERTER, &mut size, &mut conv as *mut _ as *mut c_void) == 0 && !conv.is_null() {
                let rate: u32 = kbps * 1000;
                if AudioConverterSetProperty(conv, ENCODE_BIT_RATE, 4, &rate as *const u32 as *const c_void) == 0 {
                    let none: *const c_void = null();
                    let size = std::mem::size_of::<*const c_void>() as u32;
                    ExtAudioFileSetProperty(file, CONVERTER_CONFIG, size, &none as *const _ as *const c_void);
                }
            }
            Ok(enc)
        }
    }

    pub fn write(&mut self, data: &[f32]) -> io::Result<()> {
        for chunk in data.chunks(8192 * 2) {
            let frames = (chunk.len() / 2) as u32;
            let list = AudioBufferList {
                number_buffers: 1,
                buffers: [AudioBuffer { number_channels: 2, data_byte_size: frames * 8, data: chunk.as_ptr() as *mut c_void }],
            };
            // SAFETY: the buffer list points at `chunk`, alive for the call;
            // ExtAudioFileWrite only reads it.
            check(unsafe { ExtAudioFileWrite(self.file, frames, &list) }, "AAC write")?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let file = std::mem::replace(&mut self.file, null_mut());
        // SAFETY: the file is open and disposed of once.
        check(unsafe { ExtAudioFileDispose(file) }, "AAC close")
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if !self.file.is_null() {
            // SAFETY: still open (finish nulls it).
            unsafe { ExtAudioFileDispose(self.file) };
        }
    }
}

/// The input the converter is being fed: interleaved stereo, and how much
/// of it was handed over.
struct Feed {
    data: Vec<f32>,
    used: usize,
}

/// Hands the converter what there is; when that is gone, says to wait.
unsafe extern "C" fn feed_input(
    _converter: AudioConverterRef,
    packets: *mut u32,
    data: *mut AudioBufferList,
    _descriptions: *mut *mut PacketDescription,
    user: *mut c_void,
) -> OSStatus {
    // SAFETY: `user` is the stream's boxed Feed, alive through the
    // FillComplexBuffer call that calls this; `data` and `packets` are the
    // converter's.
    let feed = &mut *(user as *mut Feed);
    let n = ((feed.data.len() - feed.used) / 2).min(*packets as usize);
    *packets = n as u32;
    if n == 0 {
        return WAIT_FOR_INPUT;
    }
    let list = &mut *data;
    list.number_buffers = 1;
    // The converter reads it before it calls again (the data stays put
    // until then: `encode` only clears it after the converter returns).
    list.buffers[0] = AudioBuffer { number_channels: 2, data_byte_size: (n * 8) as u32, data: feed.data.as_mut_ptr().add(feed.used) as *mut c_void };
    feed.used += n * 2;
    0
}

/// AAC packets from PCM as it comes, with an AudioConverter.
pub struct Stream {
    converter: AudioConverterRef,
    feed: Box<Feed>,
    max_packet: usize,
    buf: Vec<u8>,
    descriptions: Vec<PacketDescription>,
}

// The converter is used from one thread at a time.
unsafe impl Send for Stream {}

/// Packets asked for at a time.
const PACKETS: usize = 8;

impl Stream {
    pub fn new(sample_rate: u32, kbps: u32) -> io::Result<Stream> {
        let input = pcm_format(sample_rate);
        let out = StreamDescription { sample_rate: sample_rate as f64, format_id: FORMAT_AAC, channels_per_frame: 2, frames_per_packet: 1024, ..Default::default() };
        let mut converter = null_mut();
        // SAFETY: valid descriptions; the converter is disposed of by Drop.
        check(unsafe { AudioConverterNew(&input, &out, &mut converter) }, "AAC encoder")?;
        let mut s = Stream { converter, feed: Box::new(Feed { data: Vec::new(), used: 0 }), max_packet: 0, buf: Vec::new(), descriptions: Vec::new() };
        let rate: u32 = kbps * 1000;
        let mut max: u32 = 0;
        let mut size = 4u32;
        // SAFETY: four-byte properties of a live converter. A bitrate the
        // encoder won't take leaves its default.
        unsafe {
            AudioConverterSetProperty(converter, ENCODE_BIT_RATE, 4, &rate as *const u32 as *const c_void);
            AudioConverterGetProperty(converter, MAX_OUTPUT_PACKET, &mut size, &mut max as *mut u32 as *mut c_void);
        }
        s.max_packet = if max > 0 { max as usize } else { 6144 };
        s.buf = vec![0; s.max_packet * PACKETS];
        s.descriptions = (0..PACKETS).map(|_| PacketDescription { start_offset: 0, variable_frames: 0, data_byte_size: 0 }).collect();
        Ok(s)
    }

    /// Interleaved stereo in; each AAC packet it completes to `frame`.
    pub fn encode(&mut self, data: &[f32], frame: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        self.feed.data.clear();
        self.feed.data.extend_from_slice(&data[..data.len() & !1]);
        self.feed.used = 0;
        loop {
            let mut packets = PACKETS as u32;
            let mut list = AudioBufferList {
                number_buffers: 1,
                buffers: [AudioBuffer { number_channels: 2, data_byte_size: self.buf.len() as u32, data: self.buf.as_mut_ptr() as *mut c_void }],
            };
            // SAFETY: the output list points at `buf` (room for PACKETS
            // packets of the largest size), `descriptions` holds PACKETS;
            // the feed outlives the call.
            let status = unsafe {
                AudioConverterFillComplexBuffer(
                    self.converter,
                    feed_input,
                    &mut *self.feed as *mut Feed as *mut c_void,
                    &mut packets,
                    &mut list,
                    self.descriptions.as_mut_ptr(),
                )
            };
            if status != 0 && status != WAIT_FOR_INPUT {
                return check(status, "AAC encode");
            }
            for d in &self.descriptions[..packets as usize] {
                let (at, len) = (d.start_offset as usize, d.data_byte_size as usize);
                if len > 0 && at + len <= self.buf.len() {
                    frame(&self.buf[at..at + len]);
                }
            }
            if status == WAIT_FOR_INPUT || packets == 0 {
                break;
            }
        }
        self.feed.data.clear();
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: made in `new`, disposed of once.
        unsafe { AudioConverterDispose(self.converter) };
    }
}
