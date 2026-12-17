//! Decoded audio and the beat grid.
//!
//! A [`Track`] is interleaved stereo `f32` at the file's own sample rate.
//! Decks read it with interpolation, so no resampling is needed when the
//! output device runs at a different rate.
//!
//! Short sounds (sampler pads, recordings, tests) sit in one buffer. A deck
//! track is decoded in chunks of [`CHUNK_FRAMES`]: it plays as soon as the
//! first chunk is in, while the rest decodes. A track longer than
//! [`STREAM_AFTER_SECS`] is also written to a temporary file as it decodes;
//! then only the chunks around what the decks play (and around their cue
//! points) stay in memory, and [`crate::spill`] reads the others back from
//! the file before they are needed.

use serde::{Deserialize, Serialize};
use std::fs::File;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::spill;

static NEXT_TRACK_ID: AtomicU64 = AtomicU64::new(1);

/// Frames per chunk: about 0.7 s at 48 kHz.
pub const CHUNK_FRAMES: usize = 1 << CHUNK_SHIFT;
const CHUNK_SHIFT: u32 = 15;
const CHUNK_MASK: usize = CHUNK_FRAMES - 1;
/// Samples (both channels) per chunk.
const CHUNK_LEN: usize = CHUNK_FRAMES * 2;
const CHUNK_BYTES: u64 = CHUNK_LEN as u64 * 4;

/// Tracks longer than this play from a temporary file instead of memory:
/// DJ mixes, concerts, long videos. Stems are not split for them either.
pub const STREAM_AFTER_SECS: f64 = 20.0 * 60.0;
/// How long a track of unknown length may get before decoding stops.
const MAX_UNKNOWN_SECS: usize = 8 * 3600;

pub struct Track {
    /// Unique per decode, used to match late analysis results to a deck.
    pub id: u64,
    pub sample_rate: u32,
    /// Length in frames: while decoding, what the file says it holds.
    frames: AtomicUsize,
    store: Store,
}

enum Store {
    Memory(Vec<f32>),
    Chunks(Chunks),
}

impl Track {
    /// A track held in one buffer of interleaved L/R samples.
    pub fn new(sample_rate: u32, samples: Vec<f32>) -> Self {
        let frames = samples.len() / 2;
        Self { id: next_id(), sample_rate, frames: AtomicUsize::new(frames), store: Store::Memory(samples) }
    }

    /// An empty chunked track to decode into, with room for `expected`
    /// frames and some more (or [`MAX_UNKNOWN_SECS`] if not known).
    pub(crate) fn chunked(sample_rate: u32, expected: Option<usize>) -> Self {
        let room = match expected {
            Some(n) => n + n / 4 + 16 * CHUNK_FRAMES,
            None => MAX_UNKNOWN_SECS * sample_rate as usize,
        };
        let n = room.div_ceil(CHUNK_FRAMES).max(1);
        let chunks = Chunks {
            slots: (0..n).map(|_| AtomicPtr::new(ptr::null_mut())).collect(),
            ready: AtomicUsize::new(0),
            complete: AtomicBool::new(false),
            disk: OnceLock::new(),
            readers: AtomicUsize::new(0),
            head_use: (0..n).map(|_| AtomicU32::new(0)).collect(),
            mark_use: (0..n).map(|_| AtomicU32::new(0)).collect(),
            freed: Mutex::new(Vec::new()),
        };
        Self { id: next_id(), sample_rate, frames: AtomicUsize::new(expected.unwrap_or(0)), store: Store::Chunks(chunks) }
    }

    /// Length in frames. While a track decodes, this is the length the
    /// file announces; it becomes exact once decoding is done.
    #[inline]
    pub fn frames(&self) -> usize {
        self.frames.load(Ordering::Relaxed)
    }

    /// Length in seconds.
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.sample_rate as f64
    }

    /// Frames decoded so far (all of them once [`Track::is_complete`]).
    pub fn ready(&self) -> usize {
        match &self.store {
            Store::Memory(_) => self.frames(),
            Store::Chunks(c) => c.ready.load(Ordering::Acquire),
        }
    }

    /// Fully decoded.
    pub fn is_complete(&self) -> bool {
        match &self.store {
            Store::Memory(_) => true,
            Store::Chunks(c) => c.complete.load(Ordering::Acquire),
        }
    }

    /// Played from a temporary file, with only parts of it in memory.
    #[inline]
    pub fn is_streamed(&self) -> bool {
        matches!(&self.store, Store::Chunks(c) if c.disk.get().is_some())
    }

    /// Read access for a block of work. On a streamed track, chunks are not
    /// freed while a view is open; keep it for one audio block, or for one
    /// pass of a worker, not longer.
    #[inline]
    pub fn view(&self) -> View<'_> {
        let counted = match &self.store {
            Store::Chunks(c) if c.disk.get().is_some() => {
                c.readers.fetch_add(1, Ordering::SeqCst);
                // Pairs with the fence in `Chunks::tend`: either this view's
                // reads see a chunk unlinked, or `tend` sees the view.
                fence(Ordering::SeqCst);
                Some(c)
            }
            _ => None,
        };
        View { track: self, counted }
    }

    /// Stereo frame `i`, or silence outside the track. Opens a view for the
    /// one read; loops should take a [`View`] instead.
    pub fn frame(&self, i: isize) -> (f32, f32) {
        self.view().frame(i)
    }

    /// The whole track in one buffer, if it is held that way (sampler pads,
    /// recordings).
    pub fn as_slice(&self) -> Option<&[f32]> {
        match &self.store {
            Store::Memory(s) => Some(s),
            Store::Chunks(_) => None,
        }
    }

    /// Frames `from..to` (clamped to the track), interleaved. Parts of a
    /// streamed track that are not in memory are read from its file, so
    /// this may block: never call it on the audio thread.
    pub fn copy(&self, from: usize, to: usize) -> Vec<f32> {
        let to = to.min(self.frames());
        let from = from.min(to);
        let mut out = vec![0.0f32; (to - from) * 2];
        match &self.store {
            Store::Memory(s) => out.copy_from_slice(&s[from * 2..to * 2]),
            Store::Chunks(c) => c.copy(self, from, &mut out),
        }
        out
    }

    /// All of it, interleaved (tests, export). See [`Track::copy`].
    pub fn to_vec(&self) -> Vec<f32> {
        self.copy(0, self.frames())
    }

    /// Mono mixdown, for analysis. See [`Track::copy`].
    pub fn mono(&self) -> Vec<f32> {
        let frames = self.frames();
        let mut out = Vec::with_capacity(frames);
        let mut at = 0;
        while at < frames {
            let next = (at + CHUNK_FRAMES).min(frames);
            out.extend(self.copy(at, next).chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])));
            at = next;
        }
        out
    }

    /// A deck plays (or will play) around frame `pos`: keep the next tens
    /// of seconds and some before in memory. Cheap; for the audio thread.
    #[inline]
    pub fn touch_head(&self, pos: f64) {
        if let Store::Chunks(c) = &self.store {
            c.touch(&c.head_use, pos);
        }
    }

    /// A deck may jump to frame `pos` (a cue point): keep the moment after
    /// it in memory. Cheap; for the audio thread.
    #[inline]
    pub fn touch_mark(&self, pos: f64) {
        if let Store::Chunks(c) = &self.store {
            c.touch(&c.mark_use, pos);
        }
    }

    /// Bytes of audio held in memory.
    pub fn resident_bytes(&self) -> usize {
        match &self.store {
            Store::Memory(s) => s.len() * 4,
            Store::Chunks(c) => c.slots.iter().filter(|s| !s.load(Ordering::Acquire).is_null()).count() * CHUNK_LEN * 4,
        }
    }

    pub(crate) fn chunks(&self) -> Option<&Chunks> {
        match &self.store {
            Store::Chunks(c) => Some(c),
            Store::Memory(_) => None,
        }
    }
}

fn next_id() -> u64 {
    NEXT_TRACK_ID.fetch_add(1, Ordering::Relaxed)
}

/// Read access to a track; see [`Track::view`].
pub struct View<'a> {
    track: &'a Track,
    counted: Option<&'a Chunks>,
}

impl View<'_> {
    /// Stereo frame `i`, or silence outside the track (and, on a streamed
    /// track, where the chunk is not in memory yet: it is asked for).
    #[inline]
    pub fn frame(&self, i: isize) -> (f32, f32) {
        if i < 0 {
            return (0.0, 0.0);
        }
        let i = i as usize;
        match &self.track.store {
            Store::Memory(s) => {
                let k = i * 2;
                if k + 1 < s.len() {
                    (s[k], s[k + 1])
                } else {
                    (0.0, 0.0)
                }
            }
            Store::Chunks(c) => c.frame(i),
        }
    }
}

impl Drop for View<'_> {
    #[inline]
    fn drop(&mut self) {
        if let Some(c) = self.counted {
            c.readers.fetch_sub(1, Ordering::Release);
        }
    }
}

/// Chunk storage: a fixed table of pointers to `CHUNK_LEN` samples each.
/// The decoder publishes chunks in order; on a streamed track the spill
/// thread unlinks and reloads chunks it has written to the file.
pub(crate) struct Chunks {
    slots: Box<[AtomicPtr<f32>]>,
    /// Frames that can be read: decoded and published.
    ready: AtomicUsize,
    complete: AtomicBool,
    /// The temporary file, once the track is streamed.
    disk: OnceLock<Disk>,
    /// Open views of a streamed track.
    readers: AtomicUsize,
    /// When each chunk was last played near ([`spill::now`] ticks).
    head_use: Box<[AtomicU32]>,
    /// When a cue point last sat in each chunk.
    mark_use: Box<[AtomicU32]>,
    /// Chunks unlinked but maybe still being read: freed when no view is
    /// open.
    freed: Mutex<Vec<Raw>>,
}

/// A chunk pointer on its way to being freed.
struct Raw(*mut f32);
// The chunk it points to is owned by nobody else once unlinked.
unsafe impl Send for Raw {}

pub(crate) struct Disk {
    file: File,
    /// Chunks written to the file; only those may leave memory.
    written: AtomicUsize,
}

impl Chunks {
    #[inline]
    fn frame(&self, i: usize) -> (f32, f32) {
        if i >= self.ready.load(Ordering::Acquire) {
            return (0.0, 0.0);
        }
        let c = i >> CHUNK_SHIFT;
        let p = self.slots[c].load(Ordering::Acquire);
        if p.is_null() {
            // Not in memory: ask for it (the spill thread reads it back).
            self.head_use[c].store(spill::now(), Ordering::Relaxed);
            return (0.0, 0.0);
        }
        let k = (i & CHUNK_MASK) * 2;
        // SAFETY: a published chunk holds CHUNK_LEN samples and is not freed
        // while a view is open (see `tend`); `k + 1 < CHUNK_LEN`.
        unsafe { (*p.add(k), *p.add(k + 1)) }
    }

    #[inline]
    fn touch(&self, uses: &[AtomicU32], pos: f64) {
        if self.disk.get().is_none() || pos.is_nan() || pos < 0.0 {
            return;
        }
        if let Some(u) = uses.get(pos as usize >> CHUNK_SHIFT) {
            u.store(spill::now(), Ordering::Relaxed);
        }
    }

    pub(crate) fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// Publish chunk `c` (the decoder, in order).
    pub(crate) fn publish(&self, c: usize, chunk: Box<[f32]>, ready: usize) {
        debug_assert_eq!(chunk.len(), CHUNK_LEN);
        let p = Box::into_raw(chunk) as *mut f32;
        let old = self.slots[c].swap(p, Ordering::AcqRel);
        debug_assert!(old.is_null());
        self.ready.store(ready, Ordering::Release);
    }

    pub(crate) fn set_complete(&self) {
        self.complete.store(true, Ordering::Release);
    }

    /// Start writing the track to a temporary file in `dir`, beginning with
    /// the chunks already published. Before the track is shared.
    pub(crate) fn start_disk(&self, dir: &Path) -> std::io::Result<()> {
        let file = spill::temp_file(dir)?;
        let disk = Disk { file, written: AtomicUsize::new(0) };
        let have = self.ready.load(Ordering::Acquire).div_ceil(CHUNK_FRAMES);
        for c in 0..have {
            // SAFETY: published, and nothing frees chunks not yet written.
            let chunk = unsafe { std::slice::from_raw_parts(self.slots[c].load(Ordering::Acquire), CHUNK_LEN) };
            spill::write_at(&disk.file, chunk, c as u64 * CHUNK_BYTES)?;
            disk.written.store(c + 1, Ordering::Release);
        }
        let _ = self.disk.set(disk);
        Ok(())
    }

    /// Write published chunk `c` to the file (the decoder, in order).
    pub(crate) fn write(&self, c: usize) -> std::io::Result<()> {
        let Some(disk) = self.disk.get() else { return Ok(()) };
        if disk.written.load(Ordering::Acquire) != c {
            // An earlier write failed: the rest stays in memory.
            return Ok(());
        }
        // SAFETY: published by the caller and not yet written, so never freed.
        let chunk = unsafe { std::slice::from_raw_parts(self.slots[c].load(Ordering::Acquire), CHUNK_LEN) };
        spill::write_at(&disk.file, chunk, c as u64 * CHUNK_BYTES)?;
        disk.written.store(c + 1, Ordering::Release);
        Ok(())
    }

    fn copy(&self, track: &Track, from: usize, out: &mut [f32]) {
        let ready = self.ready.load(Ordering::Acquire);
        let view = track.view();
        let mut i = from;
        let mut o = 0;
        while o < out.len() {
            let c = i >> CHUNK_SHIFT;
            let k = i & CHUNK_MASK;
            let n = (CHUNK_FRAMES - k).min((out.len() - o) / 2);
            let dst = &mut out[o..o + n * 2];
            let p = self.slots.get(c).map_or(ptr::null_mut(), |s| s.load(Ordering::Acquire));
            if i >= ready {
                dst.fill(0.0);
            } else if !p.is_null() {
                // SAFETY: as in `frame`; `view` keeps it alive.
                let src = unsafe { std::slice::from_raw_parts(p.add(k * 2), n * 2) };
                dst.copy_from_slice(src);
            } else if let Some(disk) = self.disk.get() {
                if spill::read_at(&disk.file, dst, c as u64 * CHUNK_BYTES + k as u64 * 8).is_err() {
                    dst.fill(0.0);
                }
            } else {
                dst.fill(0.0);
            }
            // Frames past what was decoded read as silence.
            if i + n > ready {
                let keep = ready.saturating_sub(i);
                dst[keep * 2..].fill(0.0);
            }
            i += n;
            o += n * 2;
        }
        drop(view);
    }

    /// One round of the spill thread: read back the chunks the decks are
    /// near, let go of the others, free what no view can still be reading.
    pub(crate) fn tend(&self, sample_rate: u32, now: u32, want: &mut Vec<bool>) {
        let Some(disk) = self.disk.get() else { return };
        let written = disk.written.load(Ordering::Acquire);
        let chunks = self.ready.load(Ordering::Acquire).div_ceil(CHUNK_FRAMES).min(self.slots.len());
        let per_sec = sample_rate as f64 / CHUNK_FRAMES as f64;
        let back = (spill::KEEP_BEHIND_SECS * per_sec).ceil() as usize;
        let ahead = (spill::KEEP_AHEAD_SECS * per_sec).ceil() as usize;
        let after_mark = ((spill::KEEP_AFTER_MARK_SECS * per_sec).ceil() as usize).max(2);
        let recent = |u: &AtomicU32| now.wrapping_sub(u.load(Ordering::Relaxed)) <= spill::RECENT_TICKS;

        want.clear();
        want.resize(chunks, false);
        let mut urgent = Vec::new();
        for c in 0..chunks {
            let (h, m) = (recent(&self.head_use[c]), recent(&self.mark_use[c]));
            if h {
                urgent.push(c);
                want[c.saturating_sub(back)..(c + ahead + 1).min(chunks)].fill(true);
            }
            if m {
                urgent.push(c);
                want[c.saturating_sub(1)..(c + after_mark + 1).min(chunks)].fill(true);
            }
        }
        // Where the decks are first, then the rest, in order.
        for c in urgent.into_iter().chain(0..chunks) {
            if c < written && want[c] && self.slots[c].load(Ordering::Acquire).is_null() {
                let mut chunk = vec![0.0f32; CHUNK_LEN].into_boxed_slice();
                if spill::read_at(&disk.file, &mut chunk, c as u64 * CHUNK_BYTES).is_ok() {
                    let p = Box::into_raw(chunk) as *mut f32;
                    if self.slots[c].compare_exchange(ptr::null_mut(), p, Ordering::AcqRel, Ordering::Acquire).is_err() {
                        // SAFETY: never shared.
                        drop(unsafe { boxed(p) });
                    }
                }
            }
        }
        let mut freed = self.freed.lock().unwrap();
        for c in 0..written.min(chunks) {
            if !want[c] {
                let p = self.slots[c].swap(ptr::null_mut(), Ordering::SeqCst);
                if !p.is_null() {
                    freed.push(Raw(p));
                }
            }
        }
        if !freed.is_empty() {
            fence(Ordering::SeqCst);
            if self.readers.load(Ordering::SeqCst) == 0 {
                for Raw(p) in freed.drain(..) {
                    // SAFETY: unlinked before a moment with no view open, so
                    // no reader holds it.
                    drop(unsafe { boxed(p) });
                }
            }
        }
    }
}

/// The chunk a published pointer came from.
///
/// # Safety
/// `p` must come from `Box::into_raw` of a `CHUNK_LEN` boxed slice, and be
/// owned by the caller.
unsafe fn boxed(p: *mut f32) -> Box<[f32]> {
    unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(p, CHUNK_LEN)) }
}

impl Drop for Chunks {
    fn drop(&mut self) {
        for s in self.slots.iter() {
            let p = s.swap(ptr::null_mut(), Ordering::Acquire);
            if !p.is_null() {
                // SAFETY: the last owner; no view can be open.
                drop(unsafe { boxed(p) });
            }
        }
        for Raw(p) in self.freed.get_mut().unwrap().drain(..) {
            // SAFETY: as above.
            drop(unsafe { boxed(p) });
        }
    }
}

/// A constant-tempo beat grid: beat `n` sits at `first_beat + n * 60 / bpm`
/// seconds. `n` may be negative, so `first_beat` is simply any beat's time.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Beatgrid {
    pub bpm: f64,
    pub first_beat: f64,
}

impl Beatgrid {
    /// Seconds per beat.
    pub fn beat_len(&self) -> f64 {
        60.0 / self.bpm
    }

    /// Fractional beat index at time `t` (seconds).
    pub fn beat_at(&self, t: f64) -> f64 {
        (t - self.first_beat) / self.beat_len()
    }

    /// Time (seconds) of fractional beat index `beat`.
    pub fn time_of(&self, beat: f64) -> f64 {
        self.first_beat + beat * self.beat_len()
    }

    /// Time of the beat closest to `t`.
    pub fn nearest_beat(&self, t: f64) -> f64 {
        self.time_of(self.beat_at(t).round())
    }
}

/// Fills a chunked track in order, as a decoder produces samples.
pub(crate) struct Writer {
    track: std::sync::Arc<Track>,
    buf: Box<[f32]>,
    /// Samples in `buf`.
    fill: usize,
    /// Index of the chunk being filled.
    chunk: usize,
    /// Frames published.
    done: usize,
    /// Stream (write to disk) once this many frames are in, if not yet.
    stream_after: usize,
    full: bool,
    finished: bool,
}

impl Writer {
    pub(crate) fn new(track: std::sync::Arc<Track>) -> Writer {
        let stream_after = (STREAM_AFTER_SECS * track.sample_rate as f64) as usize;
        let w = Writer { track, buf: vec![0.0; CHUNK_LEN].into_boxed_slice(), fill: 0, chunk: 0, done: 0, stream_after, full: false, finished: false };
        if w.track.frames() > w.stream_after {
            w.stream();
        }
        w
    }

    pub(crate) fn track(&self) -> &std::sync::Arc<Track> {
        &self.track
    }

    fn chunks(&self) -> &Chunks {
        self.track.chunks().expect("a chunked track")
    }

    /// Add interleaved samples. False once the track has no more room.
    pub(crate) fn push(&mut self, mut samples: &[f32]) -> bool {
        while !samples.is_empty() {
            if self.full {
                return false;
            }
            let n = (CHUNK_LEN - self.fill).min(samples.len() & !1);
            if n == 0 {
                break;
            }
            self.buf[self.fill..self.fill + n].copy_from_slice(&samples[..n]);
            self.fill += n;
            samples = &samples[n..];
            if self.fill == CHUNK_LEN {
                self.flush(CHUNK_FRAMES);
            }
        }
        true
    }

    /// Frames published so far.
    pub(crate) fn done(&self) -> usize {
        self.done
    }

    fn flush(&mut self, frames: usize) {
        let chunk = std::mem::replace(&mut self.buf, vec![0.0; CHUNK_LEN].into_boxed_slice());
        self.fill = 0;
        self.done += frames;
        let c = self.chunk;
        // A longer file than announced: the length follows what is there.
        self.track.frames.fetch_max(self.done, Ordering::Relaxed);
        self.chunks().publish(c, chunk, self.done);
        self.chunk += 1;
        if self.chunk >= self.chunks().capacity() {
            log::warn!("track {} is longer than expected; the rest is left out", self.track.id);
            self.full = true;
        }
        let streamed = self.chunks().disk.get().is_some();
        if streamed {
            if let Err(e) = self.chunks().write(c) {
                log::warn!("cannot write the stream file, the rest stays in memory: {e}");
            }
        } else if self.done > self.stream_after {
            self.stream();
        }
    }

    fn stream(&self) {
        let dir = spill::dir();
        match self.chunks().start_disk(&dir) {
            Ok(()) => spill::register(&self.track),
            Err(e) => log::warn!("cannot stream from {}: {e}; the track stays in memory", dir.display()),
        }
    }

    /// Done: publish the last part chunk, fix the length. Also when the
    /// writer is dropped, so a track left half decoded ends where it ends.
    pub(crate) fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.fill > 0 && !self.full {
            let frames = self.fill / 2;
            self.buf[self.fill..].fill(0.0);
            self.flush(frames);
        }
        self.track.frames.store(self.done, Ordering::Relaxed);
        self.chunks().set_complete();
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn beatgrid_math() {
        let g = Beatgrid { bpm: 120.0, first_beat: 0.25 };
        assert_eq!(g.beat_len(), 0.5);
        assert_eq!(g.beat_at(1.25), 2.0);
        assert_eq!(g.time_of(-1.0), -0.25);
        assert_eq!(g.nearest_beat(1.3), 1.25);
    }

    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| [i as f32 * 1e-6, -(i as f32) * 1e-6]).collect()
    }

    #[test]
    fn chunked_track_plays_while_it_fills() {
        let frames = CHUNK_FRAMES * 3 + 100;
        let data = ramp(frames);
        let t = Arc::new(Track::chunked(1000, Some(frames)));
        let mut w = Writer::new(t.clone());
        assert!(!t.is_streamed(), "short tracks stay in memory");
        w.push(&data[..CHUNK_LEN + 10]);
        assert_eq!(t.ready(), CHUNK_FRAMES, "the first chunk is out");
        assert_eq!(t.frames(), frames, "the length comes from the file");
        assert!(!t.is_complete());
        assert_eq!(t.frame(5), (data[10], data[11]));
        assert_eq!(t.frame(CHUNK_FRAMES as isize + 1), (0.0, 0.0), "not decoded yet");
        w.push(&data[CHUNK_LEN + 10..]);
        w.finish();
        assert!(t.is_complete());
        assert_eq!((t.ready(), t.frames()), (frames, frames));
        assert_eq!(t.to_vec(), data);
        assert_eq!(t.frame(frames as isize - 1), (data[frames * 2 - 2], data[frames * 2 - 1]));
        assert_eq!(t.frame(frames as isize), (0.0, 0.0), "past the end");
        assert_eq!(t.copy(10, 20), data[20..40]);
        let mono: Vec<f32> = data.chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])).collect();
        assert_eq!(t.mono(), mono);
    }

    #[test]
    fn the_length_follows_the_file_not_its_header() {
        let t = Arc::new(Track::chunked(1000, Some(10)));
        let mut w = Writer::new(t.clone());
        w.push(&ramp(CHUNK_FRAMES + 5));
        assert_eq!(t.frames(), CHUNK_FRAMES, "grows past what the header said");
        w.finish();
        assert_eq!(t.frames(), CHUNK_FRAMES + 5);
    }

    /// A long track (low sample rate, so a few chunks pass the limit).
    fn long_track(sr: u32) -> (Arc<Track>, Vec<f32>) {
        let frames = (STREAM_AFTER_SECS as usize + 30) * sr as usize;
        let data = ramp(frames);
        let t = Arc::new(Track::chunked(sr, Some(frames)));
        let mut w = Writer::new(t.clone());
        w.push(&data);
        w.finish();
        (t, data)
    }

    #[test]
    fn long_tracks_leave_memory_and_come_back() {
        let _dir = spill::test_dir();
        let sr = 300; // 20.5 minutes ≈ 11 chunks
        let (t, data) = long_track(sr);
        assert!(t.is_streamed());
        let c = t.chunks().unwrap();
        let n = t.frames().div_ceil(CHUNK_FRAMES);
        assert_eq!(c.disk.get().unwrap().written.load(Ordering::Relaxed), n);
        let mut want = Vec::new();

        // Nobody near: everything leaves memory, yet reads still work.
        let now = spill::now().wrapping_add(spill::RECENT_TICKS + 1);
        c.tend(sr, now, &mut want);
        assert_eq!(t.resident_bytes(), 0);
        assert_eq!(t.to_vec(), data, "read back from the file");
        assert_eq!(t.frame(7), (0.0, 0.0), "the audio thread gets silence…");

        // …and asks for the chunk: it comes back, with what follows.
        let now = spill::now();
        c.tend(sr, now, &mut want);
        assert_eq!(t.frame(7), (data[14], data[15]));
        let ahead = (spill::KEEP_AHEAD_SECS * sr as f64 / CHUNK_FRAMES as f64).ceil() as usize;
        assert_eq!(t.resident_bytes(), (ahead + 1).min(n) * CHUNK_LEN * 4);

        // A cue point keeps its moment in memory: two chunks and the one before.
        let later = now.wrapping_add(spill::RECENT_TICKS + 1);
        let at = (8 * CHUNK_FRAMES + 3) as f64;
        c.mark_use[8].store(later, Ordering::Relaxed);
        c.tend(sr, later, &mut want);
        assert_eq!(t.resident_bytes(), 4 * CHUNK_LEN * 4, "chunks 7–10");
        assert_eq!(t.frame(at as isize), (data[(at as usize) * 2], data[(at as usize) * 2 + 1]));
    }

    #[test]
    fn chunks_are_not_freed_under_an_open_view() {
        let _dir = spill::test_dir();
        let sr = 300;
        let (t, data) = long_track(sr);
        let c = t.chunks().unwrap();
        let mut want = Vec::new();
        c.tend(sr, spill::now(), &mut want);
        c.head_use[0].store(spill::now(), Ordering::Relaxed);
        c.tend(sr, spill::now(), &mut want);
        let view = t.view();
        assert_eq!(view.frame(3), (data[6], data[7]));
        let far = spill::now().wrapping_add(spill::RECENT_TICKS + 1);
        c.tend(sr, far, &mut want);
        assert_eq!(view.frame(3), (0.0, 0.0), "unlinked…");
        assert!(!c.freed.lock().unwrap().is_empty(), "…but kept while the view is open");
        drop(view);
        c.tend(sr, far, &mut want);
        assert!(c.freed.lock().unwrap().is_empty(), "freed once no view is open");
    }

    #[test]
    fn reading_while_chunks_come_and_go() {
        let _dir = spill::test_dir();
        let sr = 300;
        let (t, data) = long_track(sr);
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let (t, stop) = (t.clone(), stop.clone());
            let data = data.clone();
            std::thread::spawn(move || {
                let mut seen = 0usize;
                let mut i = 0usize;
                while !stop.load(Ordering::Relaxed) {
                    let v = t.view();
                    for _ in 0..4096 {
                        i = (i + 7919) % t.frames();
                        let (l, r) = v.frame(i as isize);
                        if (l, r) != (0.0, 0.0) {
                            assert_eq!((l, r), (data[i * 2], data[i * 2 + 1]), "frame {i}");
                            seen += 1;
                        }
                        t.touch_head(i as f64);
                    }
                }
                seen
            })
        };
        let c = t.chunks().unwrap();
        let mut want = Vec::new();
        // Every other round the reader's touches look old: all chunks go.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let mut k = 0u32;
        while std::time::Instant::now() < until {
            let away = if k.is_multiple_of(2) { 0 } else { spill::RECENT_TICKS + 1 };
            c.tend(sr, spill::now().wrapping_add(away), &mut want);
            k += 1;
        }
        stop.store(true, Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
    }
}
