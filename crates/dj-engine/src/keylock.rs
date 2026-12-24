//! Key lock for a deck: plays the track at any tempo without changing its
//! pitch (and shifts pitch without changing tempo).
//!
//! The deck's playhead stays the source of truth. The stretcher is fed from
//! a second read head that runs ahead of the playhead by exactly the
//! stretcher's latency, so what you hear is always the audio at the
//! playhead: cues, loops and sync stay on the beat with key lock on.

use crate::dsp::hermite;
use crate::stretch::Stretcher;
use crate::stems::Source;

/// Fastest and slowest speeds the stretcher handles; outside this range the
/// deck falls back to plain varispeed.
pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 4.0;
/// Largest block rendered in one go (frames).
pub const CHUNK: usize = 256;
/// Most the feed may speed up or slow down to stay locked to the playhead
/// after a tempo change (fraction of nominal input per block).
const MAX_CORRECTION: f64 = 0.08;
/// Crossfade inside the feed (declick): at loop wraps, and where the parts
/// of the track change.
const XFADE_SECS: f64 = 0.004;

/// Where the feed reads.
#[derive(Clone, Copy, Default)]
struct Head {
    /// Source frame of the next input sample.
    pos: f64,
    /// Past the loop's end, fading out after a wrap.
    xf_pos: f64,
    xf_left: u32,
}

impl Head {
    /// The next input sample, wrapping (with a crossfade of `xf_len`) at the
    /// loop end.
    #[inline]
    fn next(&mut self, src: &Source, step: f64, lp: Option<(f64, f64)>, xf_len: u32) -> (f32, f32) {
        let (mut l, mut r) = read(src, self.pos);
        if self.xf_left > 0 {
            let g = self.xf_left as f32 / xf_len as f32;
            let (ol, or) = read(src, self.xf_pos);
            l = l * (1.0 - g) + ol * g;
            r = r * (1.0 - g) + or * g;
            self.xf_pos += step;
            self.xf_left -= 1;
        }
        let prev = self.pos;
        self.pos += step;
        if let Some((a, b)) = lp {
            if prev < b && self.pos >= b {
                self.xf_pos = self.pos;
                self.xf_left = xf_len;
                self.pos -= b - a;
            }
        }
        (l, r)
    }
}

pub(crate) struct KeyLock {
    st: Stretcher,
    /// True while the stretcher's output is what the deck plays.
    pub active: bool,
    head: Head,
    /// How far the feed runs ahead of the playhead, in source frames,
    /// measured along the playing path (through loop wraps).
    ahead: f64,
    frac: f64,
    xf_len: u32,
    /// What the feed would have gone on with had the parts not changed,
    /// `xf_len` frames of it; and how far the fade out of it got.
    was: Vec<f32>,
    was_at: usize,
    transpose: f32,
    input: Vec<f32>,
    scratch: Vec<f32>,
    in_latency: usize,
    out_latency: usize,
    preroll: usize,
}

impl KeyLock {
    pub fn new(sr: f64) -> Self {
        let st = Stretcher::new(sr);
        let in_latency = st.input_latency();
        let out_latency = st.output_latency();
        let preroll = st.preroll();
        let max_in = preroll
            .max((out_latency as f64 * MAX_SPEED) as usize)
            .max((CHUNK as f64 * MAX_SPEED * (1.0 + MAX_CORRECTION)) as usize)
            + 64;
        let xf_len = ((XFADE_SECS * sr) as u32).max(1);
        KeyLock {
            st,
            active: false,
            head: Head::default(),
            ahead: 0.0,
            frac: 0.0,
            xf_len,
            was: vec![0.0; xf_len as usize * 2],
            was_at: xf_len as usize,
            transpose: 1.0,
            input: vec![0.0; max_in * 2],
            scratch: vec![0.0; out_latency.max(CHUNK) * 2],
            in_latency,
            out_latency,
            preroll,
        }
    }

    /// How far ahead of the playhead the stretcher has read (source frames).
    pub fn ahead(&self) -> f64 {
        if self.active { self.ahead } else { 0.0 }
    }

    pub fn set_transpose(&mut self, factor: f32) {
        if factor != self.transpose {
            self.transpose = factor;
            self.st.set_transpose(factor);
        }
    }

    /// Restart the stretcher so that its next output is the audio at `pos`
    /// (source frames), already at full level.
    ///
    /// `step` is source frames per stretcher input sample (track rate over
    /// output rate); `speed` is the playback speed.
    pub fn seek(&mut self, src: &Source, pos: f64, step: f64, speed: f64, lp: Option<(f64, f64)>) {
        self.st.reset();
        self.was_at = self.xf_len as usize;
        self.frac = 0.0;
        // The stretcher processes `in_latency` samples behind its newest
        // input, so prime it with audio ending that far past `pos`.
        self.head = Head { pos: pos + (self.in_latency as f64 - self.preroll as f64) * step, ..Head::default() };
        let n = self.preroll;
        self.fill(src, n, step, lp);
        self.st.seek(&self.input[..n * 2], speed);
        // Its first `out_latency` output samples are a fade-in from the
        // reset; run through them now so playback starts at full level.
        let m = (self.out_latency as f64 * speed).round() as usize;
        self.fill(src, m, step, lp);
        let lo = self.out_latency;
        self.st.process(&self.input[..m * 2], &mut self.scratch[..lo * 2]);
        self.ahead = (self.in_latency + m) as f64 * step;
        self.active = true;
    }

    /// Render `out` (interleaved, at most [`CHUNK`] frames). `advanced` is
    /// how far the playhead moved during these frames (source frames).
    pub fn render(
        &mut self,
        src: &Source,
        out: &mut [f32],
        step: f64,
        speed: f64,
        advanced: f64,
        lp: Option<(f64, f64)>,
    ) {
        let n = out.len() / 2;
        debug_assert!(n <= CHUNK);
        // Feed exactly what keeps the read head `target` ahead of the
        // playhead; after a tempo change, converge gently.
        let target = (self.in_latency as f64 + self.out_latency as f64 * speed) * step;
        let nominal = n as f64 * speed;
        let exact = (target - (self.ahead - advanced)) / step;
        let limit = nominal * MAX_CORRECTION;
        let want = exact.clamp(nominal - limit, nominal + limit) + self.frac;
        let m = (want.floor().max(0.0) as usize).min(self.input.len() / 2);
        self.frac = want - m as f64;
        self.fill(src, m, step, lp);
        self.st.process(&self.input[..m * 2], out);
        self.ahead += m as f64 * step - advanced;
    }

    /// Keep playing the current stream into `out` without moving the
    /// playhead: the tail used to crossfade into whatever plays next.
    pub fn tail(&mut self, src: &Source, out: &mut [f32], step: f64, speed: f64, lp: Option<(f64, f64)>) {
        for chunk in out.chunks_mut(CHUNK * 2) {
            let m = ((chunk.len() / 2) as f64 * speed).round() as usize;
            self.fill(src, m, step, lp);
            self.st.process(&self.input[..m * 2], chunk);
        }
        self.active = false;
    }

    /// The parts of the track change from here on (their levels, or the
    /// parts themselves): fade from `old`, what was fed till now. The
    /// stretcher does not smooth it: a step in what it is fed is a step in
    /// what it plays.
    pub fn leave(&mut self, old: &Source, step: f64, lp: Option<(f64, f64)>) {
        let mut head = self.head;
        for k in 0..self.xf_len as usize {
            let x = head.next(old, step, lp, self.xf_len);
            // A fade still going on is folded in. (Reads ahead of where it
            // writes: safe in place.)
            let (l, r) = self.faded(self.was_at + k, x);
            self.was[k * 2] = l;
            self.was[k * 2 + 1] = r;
        }
        self.was_at = 0;
    }

    /// Input sample `x`, `at` samples into the fade from what was fed before
    /// (as it is, once that is over).
    #[inline]
    fn faded(&self, at: usize, (l, r): (f32, f32)) -> (f32, f32) {
        if at >= self.xf_len as usize {
            return (l, r);
        }
        let g = 1.0 - (at as f32 + 0.5) / self.xf_len as f32;
        (l * (1.0 - g) + self.was[at * 2] * g, r * (1.0 - g) + self.was[at * 2 + 1] * g)
    }

    /// Read `n` input samples from the feed into `self.input`.
    fn fill(&mut self, src: &Source, n: usize, step: f64, lp: Option<(f64, f64)>) {
        for i in 0..n {
            let x = self.head.next(src, step, lp, self.xf_len);
            let (l, r) = self.faded(self.was_at, x);
            self.was_at = (self.was_at + 1).min(self.xf_len as usize);
            self.input[i * 2] = l;
            self.input[i * 2 + 1] = r;
        }
    }
}

/// Read a stereo frame at a fractional position.
#[inline]
pub(crate) fn read(src: &Source, pos: f64) -> (f32, f32) {
    let i = pos.floor();
    let t = (pos - i) as f32;
    let i = i as isize;
    let a = src.frame(i - 1);
    let b = src.frame(i);
    let c = src.frame(i + 1);
    let d = src.frame(i + 2);
    (hermite(a.0, b.0, c.0, d.0, t), hermite(a.1, b.1, c.1, d.1, t))
}
