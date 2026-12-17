//! Writing the recorded mix: 16- or 24-bit WAV, or lossless FLAC (a small
//! encoder of our own: fixed predictors, stereo decorrelation and
//! partitioned Rice coding, which gets most of what FLAC can); or
//! compressed: Ogg Vorbis (libvorbis, BSD), and AAC or MP3 from the
//! system's own encoders where it has them.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::num::{NonZeroU32, NonZeroU8};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

use sys_encode::Codec;

use crate::resample::Resampler;
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoder, VorbisEncoderBuilder};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Wav,
    #[default]
    Flac,
    Ogg,
    /// In an .m4a file.
    Aac,
    Mp3,
}

impl Format {
    pub const ALL: [Format; 5] = [Format::Flac, Format::Wav, Format::Mp3, Format::Aac, Format::Ogg];

    pub fn extension(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Flac => "flac",
            Format::Ogg => "ogg",
            Format::Aac => "m4a",
            Format::Mp3 => "mp3",
        }
    }

    /// Whether this system can write it.
    pub fn available(self) -> bool {
        match self {
            Format::Aac => Codec::Aac.available(),
            Format::Mp3 => Codec::Mp3.available(),
            _ => true,
        }
    }

    pub fn lossless(self) -> bool {
        matches!(self, Format::Wav | Format::Flac)
    }
}

/// Size against fidelity, for the compressed formats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    Low,
    Mid,
    #[default]
    High,
}

impl Quality {
    /// Bit rate in kbit/s (about, for Ogg's quality modes).
    pub fn kbps(self, format: Format) -> u32 {
        match (format, self) {
            (Format::Mp3, Quality::Low) => 128,
            (Format::Mp3, Quality::Mid) => 192,
            (Format::Mp3, Quality::High) => 320,
            (Format::Ogg, Quality::Low) => 112,
            (Format::Ogg, Quality::Mid) => 160,
            (Format::Ogg, Quality::High) => 224,
            (_, Quality::Low) => 128,
            (_, Quality::Mid) => 192,
            (_, Quality::High) => 256,
        }
    }

    fn vorbis(self) -> f32 {
        match self {
            Quality::Low => 0.3,
            Quality::Mid => 0.5,
            Quality::High => 0.7,
        }
    }
}

/// Interleaved stereo `f32` in, a file out.
pub trait MixWriter: Send {
    fn write(&mut self, frames: &[f32]) -> io::Result<()>;
    /// Bytes written so far (about).
    fn bytes(&self) -> u64;
    /// Complete the headers and close the file.
    fn finish(self: Box<Self>) -> io::Result<()>;
}

pub fn create(path: &Path, format: Format, bits: u32, sample_rate: u32) -> io::Result<Box<dyn MixWriter>> {
    create_with(path, format, bits, Quality::High, sample_rate)
}

/// A writer for `format`: `bits` for the lossless ones, `quality` for the
/// rest.
pub fn create_with(path: &Path, format: Format, bits: u32, quality: Quality, sample_rate: u32) -> io::Result<Box<dyn MixWriter>> {
    let bits = if bits >= 24 { 24 } else { 16 };
    let codec = match format {
        Format::Aac => Some(Codec::Aac),
        Format::Mp3 => Some(Codec::Mp3),
        _ => None,
    };
    if sample_rate == 0 {
        return Err(io::Error::other("no sample rate"));
    }
    if let Some(codec) = codec {
        let kbps = quality.kbps(format);
        // These encoders take only some rates: others are converted first.
        let rate = codec.rate_for(sample_rate);
        let enc = sys_encode::Encoder::create(path, codec, rate, kbps)?;
        let resampler = (rate != sample_rate).then(|| Resampler::new(sample_rate, rate));
        let bytes_per_frame = kbps as f64 * 125.0 / sample_rate as f64;
        return Ok(Box::new(SysWriter { enc, resampler, buf: Vec::new(), frames: 0, bytes_per_frame }));
    }
    let file = BufWriter::with_capacity(1 << 20, File::create(path)?);
    Ok(match format {
        Format::Wav => Box::new(WavWriter::new(file, bits, sample_rate)?),
        Format::Flac => Box::new(FlacWriter::new(file, bits, sample_rate)?),
        _ => Box::new(OggWriter::new(file, quality, sample_rate)?),
    })
}

/// The system's AAC or MP3 encoder.
struct SysWriter {
    enc: sys_encode::Encoder,
    /// To a rate the encoder takes, if the audio's is not one.
    resampler: Option<Resampler>,
    buf: Vec<f32>,
    frames: u64,
    /// For the size estimate: the encoder keeps its own counts.
    bytes_per_frame: f64,
}

impl MixWriter for SysWriter {
    fn write(&mut self, frames: &[f32]) -> io::Result<()> {
        match &mut self.resampler {
            Some(r) => {
                self.buf.clear();
                r.process(frames, &mut self.buf);
                self.enc.write(&self.buf)?;
            }
            None => self.enc.write(frames)?,
        }
        self.frames += frames.len() as u64 / 2;
        Ok(())
    }
    fn bytes(&self) -> u64 {
        (self.frames as f64 * self.bytes_per_frame) as u64
    }
    fn finish(self: Box<Self>) -> io::Result<()> {
        let mut w = *self;
        if let Some(r) = &mut w.resampler {
            w.buf.clear();
            r.flush(&mut w.buf);
            w.enc.write(&w.buf)?;
        }
        w.enc.finish()
    }
}

/// Counts what passes through, for the status line.
struct Counted<W> {
    inner: W,
    count: Arc<AtomicU64>,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.count.fetch_add(n as u64, Relaxed);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct OggWriter {
    enc: VorbisEncoder<Counted<BufWriter<File>>>,
    planar: [Vec<f32>; 2],
    count: Arc<AtomicU64>,
}

// libvorbis keeps no thread-bound state; the writer is used from one
// thread at a time.
unsafe impl Send for OggWriter {}

fn vorbis_err(e: vorbis_rs::VorbisError) -> io::Error {
    io::Error::other(format!("Vorbis: {e}"))
}

impl OggWriter {
    fn new(file: BufWriter<File>, quality: Quality, sample_rate: u32) -> io::Result<Self> {
        let count = Arc::new(AtomicU64::new(0));
        let sink = Counted { inner: file, count: count.clone() };
        let rate = NonZeroU32::new(sample_rate).ok_or_else(|| io::Error::other("no sample rate"))?;
        // Any serial will do for a file holding one stream.
        let serial = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.subsec_nanos() as i32);
        let mut b = VorbisEncoderBuilder::new_with_serial(rate, NonZeroU8::new(2).unwrap(), sink, serial);
        b.bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr { target_quality: quality.vorbis() });
        b.comment_tag("ENCODER", "DJ Mode").map_err(vorbis_err)?;
        let enc = b.build().map_err(vorbis_err)?;
        Ok(OggWriter { enc, planar: [Vec::new(), Vec::new()], count })
    }
}

impl MixWriter for OggWriter {
    fn write(&mut self, frames: &[f32]) -> io::Result<()> {
        for chunk in frames.chunks(4096 * 2) {
            let [l, r] = &mut self.planar;
            l.clear();
            r.clear();
            for f in chunk.chunks_exact(2) {
                l.push(f[0]);
                r.push(f[1]);
            }
            self.enc.encode_audio_block([&l[..], &r[..]]).map_err(vorbis_err)?;
        }
        Ok(())
    }
    fn bytes(&self) -> u64 {
        self.count.load(Relaxed)
    }
    fn finish(self: Box<Self>) -> io::Result<()> {
        let mut sink = self.enc.finish().map_err(vorbis_err)?;
        sink.flush()
    }
}

/// `f32` to integer samples; 16-bit gets triangular dither.
struct Quantizer {
    bits: u32,
    rng: u32,
}

impl Quantizer {
    fn new(bits: u32) -> Self {
        Quantizer { bits, rng: 0x9e37_79b9 }
    }

    fn rand(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x as f32 / u32::MAX as f32
    }

    fn sample(&mut self, x: f32) -> i32 {
        let full = (1i64 << (self.bits - 1)) as f32;
        let mut v = x * full;
        if self.bits <= 16 {
            v += self.rand() - self.rand();
        }
        let max = full - 1.0;
        if v.is_nan() {
            return 0;
        }
        v.round().clamp(-full, max) as i32
    }
}

// ---------------------------------------------------------------- WAV --

/// Headers are rewritten every few seconds, so a crash leaves a playable file.
const WAV_PATCH_FRAMES: u64 = 48000 * 5;

pub struct WavWriter {
    out: BufWriter<File>,
    bits: u32,
    sample_rate: u32,
    frames: u64,
    since_patch: u64,
    q: Quantizer,
    buf: Vec<u8>,
}

impl WavWriter {
    fn new(mut out: BufWriter<File>, bits: u32, sample_rate: u32) -> io::Result<Self> {
        out.write_all(&wav_header(bits, sample_rate, 0))?;
        Ok(WavWriter { out, bits, sample_rate, frames: 0, since_patch: 0, q: Quantizer::new(bits), buf: Vec::new() })
    }

    fn data_bytes(&self) -> u64 {
        self.frames * 2 * (self.bits as u64 / 8)
    }

    fn patch(&mut self) -> io::Result<()> {
        let data = self.data_bytes().min(u32::MAX as u64 - 36) as u32;
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&wav_header(self.bits, self.sample_rate, data))?;
        self.out.seek(SeekFrom::End(0))?;
        self.since_patch = 0;
        Ok(())
    }
}

fn wav_header(bits: u32, sample_rate: u32, data: u32) -> [u8; 44] {
    let block = 2 * bits / 8;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&2u16.to_le_bytes());
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&(sample_rate * block).to_le_bytes());
    h[32..34].copy_from_slice(&(block as u16).to_le_bytes());
    h[34..36].copy_from_slice(&(bits as u16).to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

impl MixWriter for WavWriter {
    fn write(&mut self, frames: &[f32]) -> io::Result<()> {
        self.buf.clear();
        let bytes = self.bits as usize / 8;
        for &x in frames {
            let v = self.q.sample(x).to_le_bytes();
            self.buf.extend_from_slice(&v[..bytes]);
        }
        self.out.write_all(&self.buf)?;
        let n = (frames.len() / 2) as u64;
        self.frames += n;
        self.since_patch += n;
        if self.since_patch >= WAV_PATCH_FRAMES {
            self.patch()?;
        }
        Ok(())
    }

    fn bytes(&self) -> u64 {
        44 + self.data_bytes()
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.patch()?;
        self.out.flush()
    }
}

// --------------------------------------------------------------- FLAC --

const FLAC_BLOCK: usize = 4096;
const MAX_PARTITION_ORDER: u32 = 8;

struct Bits {
    buf: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn new() -> Self {
        Bits { buf: Vec::with_capacity(32 * 1024), acc: 0, n: 0 }
    }

    /// Low `bits` (≤ 32) of `v`, most significant first.
    fn put(&mut self, v: u64, bits: u32) {
        if bits == 0 {
            return;
        }
        self.acc = (self.acc << bits) | (v & ((1u64 << bits) - 1));
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.buf.push((self.acc >> self.n) as u8);
        }
    }

    fn signed(&mut self, v: i64, bits: u32) {
        self.put(v as u64, bits);
    }

    /// `q` zeros, then a one.
    fn unary(&mut self, mut q: u64) {
        while q >= 32 {
            self.put(0, 32);
            q -= 32;
        }
        self.put(1, q as u32 + 1);
    }

    fn align(&mut self) {
        if self.n > 0 {
            self.put(0, 8 - self.n);
        }
    }
}

fn crc8(data: &[u8]) -> u8 {
    let mut c = 0u8;
    for &b in data {
        c ^= b;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 };
        }
    }
    c
}

fn crc16(data: &[u8]) -> u16 {
    let mut c = 0u16;
    for &b in data {
        c ^= (b as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
        }
    }
    c
}

/// FLAC's UTF-8-like coding of the frame number.
fn utf8_number(bits: &mut Bits, v: u64) {
    if v < 0x80 {
        return bits.put(v, 8);
    }
    let len = match v {
        _ if v < 0x800 => 2,
        _ if v < 0x1_0000 => 3,
        _ if v < 0x20_0000 => 4,
        _ if v < 0x400_0000 => 5,
        _ if v < 0x8000_0000 => 6,
        _ => 7,
    };
    let lead_bits = 7 - len as u32; // payload bits in the first byte
    let lead = if len == 7 { 0xFE } else { (0xFF00u16 >> len) as u8 };
    bits.put(lead as u64 | (v >> (6 * (len - 1))) & ((1 << lead_bits) - 1), 8);
    for i in (0..len - 1).rev() {
        bits.put(0x80 | ((v >> (6 * i)) & 0x3F), 8);
    }
}

fn zigzag(v: i64) -> u64 {
    if v >= 0 {
        (v as u64) << 1
    } else {
        ((-v as u64) << 1) - 1
    }
}

/// How one channel of a block is coded.
struct Plan {
    kind: Kind,
    bits: u64,
}

enum Kind {
    Constant,
    Verbatim,
    /// Predictor order, partition order and a Rice parameter per partition.
    Fixed { order: usize, partition_order: u32, params: Vec<u32> },
}

fn residual(x: &[i64], order: usize, out: &mut Vec<i64>) {
    out.clear();
    for i in order..x.len() {
        out.push(match order {
            0 => x[i],
            1 => x[i] - x[i - 1],
            2 => x[i] - 2 * x[i - 1] + x[i - 2],
            3 => x[i] - 3 * x[i - 1] + 3 * x[i - 2] - x[i - 3],
            _ => x[i] - 4 * x[i - 1] + 6 * x[i - 2] - 4 * x[i - 3] + x[i - 4],
        });
    }
}

/// Best partition order and Rice parameters for a residual (cost estimated
/// from sums, which is what reference encoders do too).
fn rice_plan(res: &[i64], n: usize, order: usize) -> (u32, Vec<u32>, u64) {
    let mut max_p = 0;
    while max_p < MAX_PARTITION_ORDER && n.is_multiple_of(1 << (max_p + 1)) && (n >> (max_p + 1)) > order {
        max_p += 1;
    }
    // Sums of zigzagged residuals per finest partition.
    let parts = 1usize << max_p;
    let len = n >> max_p;
    let mut sums = vec![0u64; parts];
    let mut lens = vec![len; parts];
    lens[0] = len - order;
    let mut k = 0;
    for (p, sum) in sums.iter_mut().enumerate() {
        for _ in 0..lens[p] {
            *sum += zigzag(res[k]);
            k += 1;
        }
    }
    let cost = |sum: u64, len: usize| -> (u32, u64) {
        (0..=30u32)
            .map(|k| (k, len as u64 * (k as u64 + 1) + (sum >> k)))
            .min_by_key(|&(_, c)| c)
            .unwrap_or((0, u64::MAX))
    };
    let mut best: Option<(u32, Vec<u32>, u64)> = None;
    let (mut sums, mut lens) = (sums, lens);
    let mut p = max_p;
    loop {
        let mut params = Vec::with_capacity(sums.len());
        let mut bits = 0u64;
        for (s, l) in sums.iter().zip(&lens) {
            let (k, c) = cost(*s, *l);
            params.push(k);
            bits += c + 5;
        }
        if best.as_ref().is_none_or(|b| bits < b.2) {
            best = Some((p, params, bits));
        }
        if p == 0 {
            break;
        }
        sums = sums.chunks(2).map(|c| c[0] + c[1]).collect();
        lens = lens.chunks(2).map(|c| c[0] + c[1]).collect();
        p -= 1;
    }
    best.unwrap_or((0, vec![0], u64::MAX))
}

fn plan(x: &[i64], bps: u32, scratch: &mut Vec<i64>) -> Plan {
    let n = x.len();
    if x.iter().all(|&v| v == x[0]) {
        return Plan { kind: Kind::Constant, bits: 8 + bps as u64 };
    }
    let mut best = Plan { kind: Kind::Verbatim, bits: 8 + n as u64 * bps as u64 };
    for order in 0..=4.min(n.saturating_sub(1)) {
        residual(x, order, scratch);
        let (partition_order, params, rice) = rice_plan(scratch, n, order);
        let bits = 8 + order as u64 * bps as u64 + 6 + rice;
        if bits < best.bits {
            best = Plan { kind: Kind::Fixed { order, partition_order, params }, bits };
        }
    }
    best
}

fn write_subframe(b: &mut Bits, x: &[i64], bps: u32, plan: &Plan, scratch: &mut Vec<i64>) {
    match &plan.kind {
        Kind::Constant => {
            b.put(0, 8);
            b.signed(x[0], bps);
        }
        Kind::Verbatim => {
            b.put(0b0000_0010, 8);
            for &v in x {
                b.signed(v, bps);
            }
        }
        Kind::Fixed { order, partition_order, params } => {
            b.put(((0b001000 | *order as u64) << 1) & 0x7E, 8);
            for &v in &x[..*order] {
                b.signed(v, bps);
            }
            residual(x, *order, scratch);
            b.put(0b01, 2); // Rice coding with 5-bit parameters
            b.put(*partition_order as u64, 4);
            let len = x.len() >> partition_order;
            let mut i = 0;
            for (p, &k) in params.iter().enumerate() {
                b.put(k as u64, 5);
                let count = if p == 0 { len - order } else { len };
                for &r in &scratch[i..i + count] {
                    let u = zigzag(r);
                    b.unary(u >> k);
                    b.put(u, k);
                }
                i += count;
            }
        }
    }
}

pub struct FlacWriter {
    out: BufWriter<File>,
    bits: u32,
    sample_rate: u32,
    q: Quantizer,
    /// Integer samples waiting for a full block, interleaved.
    pending: Vec<i32>,
    frame_no: u64,
    samples: u64,
    bytes: u64,
    min_frame: u32,
    max_frame: u32,
    chans: [Vec<i64>; 4],
    scratch: Vec<i64>,
}

impl FlacWriter {
    fn new(out: BufWriter<File>, bits: u32, sample_rate: u32) -> io::Result<Self> {
        let mut w = FlacWriter {
            out,
            bits,
            sample_rate,
            q: Quantizer::new(bits),
            pending: Vec::with_capacity(FLAC_BLOCK * 2),
            frame_no: 0,
            samples: 0,
            bytes: 0,
            min_frame: u32::MAX,
            max_frame: 0,
            chans: Default::default(),
            scratch: Vec::with_capacity(FLAC_BLOCK),
        };
        let info = w.streaminfo();
        w.out.write_all(b"fLaC")?;
        w.out.write_all(&info)?;
        w.bytes = 42;
        Ok(w)
    }

    /// Metadata block header and STREAMINFO.
    fn streaminfo(&self) -> Vec<u8> {
        let mut b = Bits::new();
        b.put(1, 1); // last metadata block
        b.put(0, 7); // STREAMINFO
        b.put(34, 24);
        b.put(FLAC_BLOCK as u64, 16);
        b.put(FLAC_BLOCK as u64, 16);
        let (lo, hi) = if self.max_frame == 0 { (0, 0) } else { (self.min_frame, self.max_frame) };
        b.put(lo as u64, 24);
        b.put(hi as u64, 24);
        b.put(self.sample_rate as u64, 20);
        b.put(1, 3); // two channels
        b.put(self.bits as u64 - 1, 5);
        b.put(self.samples >> 32, 4);
        b.put(self.samples & 0xFFFF_FFFF, 32);
        for _ in 0..4 {
            b.put(0, 32); // no MD5
        }
        b.buf
    }

    fn encode_block(&mut self) -> io::Result<()> {
        let n = self.pending.len() / 2;
        if n == 0 {
            return Ok(());
        }
        for c in &mut self.chans {
            c.clear();
        }
        for f in self.pending.chunks_exact(2) {
            let (l, r) = (f[0] as i64, f[1] as i64);
            self.chans[0].push(l);
            self.chans[1].push(r);
            self.chans[2].push((l + r) >> 1);
            self.chans[3].push(l - r);
        }
        let bps = self.bits;
        let plans: Vec<Plan> = (0..4).map(|i| plan(&self.chans[i], if i == 3 { bps + 1 } else { bps }, &mut self.scratch)).collect();
        // Independent, left/side, right/side, mid/side.
        let modes = [(0b0001u64, 0, 1), (0b1000, 0, 3), (0b1001, 3, 1), (0b1010, 2, 3)];
        let &(code, a, c) = modes.iter().min_by_key(|&&(_, a, c)| plans[a].bits + plans[c].bits).unwrap_or(&modes[0]);

        let mut b = Bits::new();
        b.put(0xFFF8, 16); // sync, fixed block size
        b.put(0b0111, 4); // block size: 16 bits at the end of the header
        b.put(0b0000, 4); // sample rate: from STREAMINFO
        b.put(code, 4);
        b.put(0b000, 3); // sample size: from STREAMINFO
        b.put(0, 1);
        utf8_number(&mut b, self.frame_no);
        b.put(n as u64 - 1, 16);
        let crc = crc8(&b.buf);
        b.put(crc as u64, 8);
        for &ch in &[a, c] {
            let width = if ch == 3 { bps + 1 } else { bps };
            write_subframe(&mut b, &self.chans[ch], width, &plans[ch], &mut self.scratch);
        }
        b.align();
        let crc = crc16(&b.buf);
        b.put(crc as u64, 16);

        self.out.write_all(&b.buf)?;
        let size = b.buf.len() as u32;
        self.min_frame = self.min_frame.min(size);
        self.max_frame = self.max_frame.max(size);
        self.bytes += size as u64;
        self.samples += n as u64;
        self.frame_no += 1;
        self.pending.clear();
        Ok(())
    }
}

impl MixWriter for FlacWriter {
    fn write(&mut self, frames: &[f32]) -> io::Result<()> {
        for f in frames.chunks_exact(2) {
            let (l, r) = (self.q.sample(f[0]), self.q.sample(f[1]));
            self.pending.push(l);
            self.pending.push(r);
            if self.pending.len() == FLAC_BLOCK * 2 {
                self.encode_block()?;
            }
        }
        Ok(())
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.encode_block()?;
        let info = self.streaminfo();
        self.out.seek(SeekFrom::Start(4))?;
        self.out.write_all(&info)?;
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::decode_file;

    fn signal(frames: usize) -> Vec<f32> {
        let mut rng = 1u32;
        (0..frames)
            .flat_map(|i| {
                rng ^= rng << 13;
                rng ^= rng >> 17;
                rng ^= rng << 5;
                let t = i as f32 / 48000.0;
                let noise = (rng as f32 / u32::MAX as f32 - 0.5) * 0.02;
                let l = (t * 440.0 * std::f32::consts::TAU).sin() * 0.6 + noise;
                // Silence, then a loud square, then a sweep on the right.
                let r = match i {
                    _ if i < 5000 => 0.0,
                    _ if i < 9000 => if (i / 40) % 2 == 0 { 0.999 } else { -1.0 },
                    _ => (t * t * 3000.0).sin() * 0.8,
                };
                [l, r]
            })
            .collect()
    }

    fn round_trip(format: Format, bits: u32, frames: usize) {
        let dir = std::env::temp_dir().join(format!("djmode-enc-{}-{bits}-{frames}-{}", format.extension(), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("t.{}", format.extension()));
        let input = signal(frames);
        let mut w = create(&path, format, bits, 48000).unwrap();
        // Uneven writes, as the recorder does.
        for chunk in input.chunks(2 * 1234) {
            w.write(chunk).unwrap();
        }
        let counted = w.bytes();
        w.finish().unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        // (FLAC writes its last, partial block on finish.)
        assert!(size >= counted && size - counted <= (FLAC_BLOCK * 2 * 4 + 64) as u64, "{size} vs {counted}");
        let t = decode_file(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!((t.sample_rate, t.frames()), (48000, frames));

        // Bit exact: the same quantiser gives the same integers back.
        let mut q = Quantizer::new(bits);
        let full = (1i64 << (bits - 1)) as f64;
        for (i, (&x, &y)) in input.iter().zip(t.as_slice().unwrap()).enumerate() {
            let want = q.sample(x) as i64;
            let got = (y as f64 * full).round() as i64;
            assert_eq!(got, want, "sample {i} ({:?}, {bits} bit)", format);
        }
        if format == Format::Flac {
            let raw = frames as u64 * 2 * bits as u64 / 8;
            assert!(size < raw * 9 / 10, "{size} vs {raw}: some compression");
        }
    }

    /// A compressed file decodes back to about the same length and sound.
    #[test]
    fn mono_decoding_matches_the_track_mixdown() {
        let dir = std::env::temp_dir().join(format!("djmode-mono-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        let mut w = create(&path, Format::Wav, 24, 48000).unwrap();
        w.write(&signal(20000)).unwrap();
        w.finish().unwrap();
        let t = decode_file(&path).unwrap();
        let (sr, mono) = crate::decode::decode_mono_cancellable(&path, &|| false).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(sr, 48000);
        assert_eq!(mono, t.mono());
    }

    fn lossy_round_trip(format: Format, quality: Quality, rate: u32) {
        let dir = std::env::temp_dir().join(format!("djmode-enc-{}-{rate}-{}", format.extension(), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("t.{}", format.extension()));
        let input: Vec<f32> = (0..rate as usize * 2).flat_map(|i| {
            let x = (i as f64 * 440.0 * std::f64::consts::TAU / rate as f64).sin() as f32 * 0.5;
            [x, -x]
        }).collect();
        let mut w = create_with(&path, format, 16, quality, rate).unwrap();
        for chunk in input.chunks(2 * 1234) {
            w.write(chunk).unwrap();
        }
        let estimate = w.bytes();
        w.finish().unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        let t = decode_file(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        // AAC and MP3 at a rate their encoders take.
        let out = match format {
            Format::Aac => Codec::Aac.rate_for(rate),
            Format::Mp3 => Codec::Mp3.rate_for(rate),
            _ => rate,
        };
        assert_eq!(t.sample_rate, out, "{format:?} from {rate} Hz");
        // Two seconds still (encoders pad the start and the end a little).
        let frames = out as usize * 2;
        assert!((t.frames() as i64 - frames as i64).abs() < 4096, "{:?}: {} frames", format, t.frames());
        // (An .m4a reserves room for its index up front.)
        let header = if format == Format::Aac { 64 * 1024 } else { 0 };
        let kbps = size.saturating_sub(header) as f64 * 8.0 / 2.0 / 1000.0;
        // (A pure tone takes far fewer bits than music, and an .m4a this
        // small may not fill its reserved room: the bit rate itself is
        // checked on noise.)
        assert!(kbps < 400.0, "{format:?} from {rate} Hz, {quality:?}: {kbps} kbit/s");
        assert!(estimate > 0, "a size to show");
        // The tone is there, left and right opposite, still at 440 Hz.
        let mid = &t.as_slice().unwrap()[out as usize..out as usize + 2 * out as usize / 2];
        let peak = mid.iter().step_by(2).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.08, "{:?}: peak {peak}", format);
        assert!(mid.chunks_exact(2).all(|f| (f[0] + f[1]).abs() < 0.08), "{:?}: channels", format);
        let left: Vec<f32> = mid.iter().step_by(2).copied().collect();
        let crossings = left.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
        assert!((crossings as i64 - 440).abs() <= 2, "{format:?} from {rate} Hz: {crossings} sign changes in half a second");
    }

    #[test]
    fn ogg_round_trips() {
        lossy_round_trip(Format::Ogg, Quality::Mid, 48000);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn aac_round_trips() {
        lossy_round_trip(Format::Aac, Quality::High, 48000);
    }

    /// The bit rate is the one asked for (on noise: a pure tone takes the
    /// encoder far less), from a rate it takes or from one it doesn't.
    #[cfg(target_os = "macos")]
    #[test]
    fn aac_bit_rate_follows_the_quality() {
        let dir = std::env::temp_dir().join(format!("djmode-aac-rate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for rate in [44100u32, 96000] {
            for q in [Quality::Low, Quality::Mid, Quality::High] {
                let path = dir.join(format!("n{rate}.m4a"));
                let mut seed = 1u32;
                let noise: Vec<f32> = (0..rate as usize * 4)
                    .map(|_| {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.3
                    })
                    .collect();
                let mut w = create_with(&path, Format::Aac, 16, q, rate).unwrap();
                w.write(&noise).unwrap();
                w.finish().unwrap();
                // (An .m4a reserves room for its index up front.)
                let kbps = (std::fs::metadata(&path).unwrap().len() - 64 * 1024) as f64 * 8.0 / 2.0 / 1000.0;
                let want = q.kbps(Format::Aac) as f64;
                assert!((kbps / want - 1.0).abs() < 0.2, "{rate} Hz, {q:?}: {kbps:.0} kbit/s, not {want}");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Audio at rates the encoder does not take is converted first.
    #[cfg(target_os = "macos")]
    #[test]
    fn aac_is_written_from_any_rate() {
        for rate in [96000, 88200, 192000, 22050, 32000] {
            lossy_round_trip(Format::Aac, Quality::Mid, rate);
        }
    }

    #[test]
    fn wav_round_trips() {
        round_trip(Format::Wav, 16, 20000);
        round_trip(Format::Wav, 24, 20000);
    }

    #[test]
    fn flac_round_trips_bit_exact() {
        round_trip(Format::Flac, 16, 4096 * 3 + 1000);
        round_trip(Format::Flac, 24, 4096 * 5);
        round_trip(Format::Flac, 24, 100);
        round_trip(Format::Flac, 16, 4096 * 2 + 7);
    }

    #[test]
    fn utf8_frame_numbers() {
        for (v, want) in [(0u64, vec![0x00]), (0x7F, vec![0x7F]), (0x80, vec![0xC2, 0x80]), (0x800, vec![0xE0, 0xA0, 0x80])] {
            let mut b = Bits::new();
            utf8_number(&mut b, v);
            assert_eq!(b.buf, want, "{v:#x}");
        }
    }
}
