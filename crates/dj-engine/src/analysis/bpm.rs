//! Tempo and beat-grid detection.
//!
//! 1. Onset envelope: log-magnitude spectral flux at ~200 frames/s, plus a
//!    separate low-band (kick) flux, each with its local mean removed.
//! 2. Coarse tempo: autocorrelation of the envelope, weighted by a
//!    log-normal prior around 125 BPM to settle octave ambiguity.
//! 3. Refinement: for BPMs within ±1.5 % of the coarse value, fold the
//!    whole envelope onto one beat period; the right tempo piles all onsets
//!    into one sharp peak, which also gives the beat phase.
//! 4. Drift: follow the beats one by one, held near that tempo. If they
//!    stray from it (a band speeding up, a tempo change), the grid floats:
//!    anchors along the beats.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::track::{fewest_pins, Beatgrid, Pin};

#[derive(Clone, Copy, Debug)]
pub struct Tempo {
    pub bpm: f64,
    /// Time of a beat, in `[0, 60 / bpm)` seconds.
    pub first_beat: f64,
    pub confidence: f32,
}

const FFT: usize = 1024;
const TARGET_FPS: f64 = 200.0;
const MIN_BPM: f64 = 60.0;
const MAX_BPM: f64 = 200.0;
/// Results are folded into this range by doubling / halving.
const DJ_MIN: f64 = 70.0;
const DJ_MAX: f64 = 180.0;
const PRIOR_CENTER: f64 = 125.0;
const PRIOR_SIGMA_OCTAVES: f64 = 0.8;

pub fn detect(mono: &[f32], sr: u32) -> Option<Tempo> {
    tempo_of(&onset_envelope(mono, sr)?)
}

/// The beat grid: one tempo, or a floating grid where the beats drift
/// from it.
pub fn detect_grid(mono: &[f32], sr: u32) -> Option<Beatgrid> {
    grid_of(&onset_envelope(mono, sr)?)
}

/// The beat grid from an onset envelope.
pub(crate) fn grid_of(env: &Envelope) -> Option<Beatgrid> {
    let t = tempo_of(env)?;
    let steady = Beatgrid::new(t.bpm, t.first_beat);
    Some(floating(env, &steady).unwrap_or(steady))
}

fn tempo_of(env: &Envelope) -> Option<Tempo> {
    let coarse = coarse_tempo(&env.values, env.fps)?;
    let (bpm, _, confidence) = refine(&env.values, env.fps, coarse);
    // Place the grid on the kick drum: off-beat hi-hats often produce the
    // strongest full-band onsets, so the phase comes mostly from the lows.
    let (_, phase) = phase_score(&env.phase, env.fps, bpm);
    let beat = 60.0 / bpm;
    let first_beat = (phase * beat + env.offset).rem_euclid(beat);
    Some(Tempo { bpm, first_beat, confidence })
}

pub(crate) struct Envelope {
    /// Full band + low band, for tempo.
    values: Vec<f32>,
    /// Mostly low band, for the beat phase.
    phase: Vec<f32>,
    fps: f64,
    /// Time of frame 0 (centre of the first analysis window), seconds.
    offset: f64,
}

fn onset_envelope(mono: &[f32], sr: u32) -> Option<Envelope> {
    let mut o = Onsets::new(sr);
    o.push(mono);
    o.finish()
}

/// The onset envelope of audio given in pieces: spectral flux, full band
/// and low band, every hop.
pub(crate) struct Onsets {
    sr: u32,
    hop: usize,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    low_max: usize,
    high_max: usize,
    prev: Vec<f32>,
    full: Vec<f32>,
    low: Vec<f32>,
    /// Audio not yet past: the next frame starts at `at`.
    audio: Pending,
}

impl Onsets {
    pub(crate) fn new(sr: u32) -> Onsets {
        let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
        let bin_hz = sr as f64 / FFT as f64;
        Onsets {
            sr,
            hop: ((sr as f64 / TARGET_FPS).round() as usize).max(1),
            window: hann(FFT),
            buf: vec![Complex::new(0.0f32, 0.0); FFT],
            scratch: vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()],
            fft,
            low_max: ((180.0 / bin_hz).round() as usize).max(2),
            high_max: ((12000.0 / bin_hz) as usize).min(FFT / 2),
            prev: vec![0f32; FFT / 2 + 1],
            full: Vec::new(),
            low: Vec::new(),
            audio: Pending::default(),
        }
    }

    pub(crate) fn push(&mut self, mono: &[f32]) {
        self.audio.add(mono);
        while let Some(s) = self.audio.frame(FFT) {
            for ((b, &x), &w) in self.buf.iter_mut().zip(s).zip(&self.window) {
                *b = Complex::new(x * w, 0.0);
            }
            self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
            let (mut f, mut l) = (0f32, 0f32);
            for k in 1..=self.high_max {
                let m = (1.0 + 100.0 * self.buf[k].norm()).ln();
                let d = m - self.prev[k];
                self.prev[k] = m;
                if d > 0.0 {
                    f += d;
                    if k <= self.low_max {
                        l += d;
                    }
                }
            }
            if self.full.is_empty() {
                f = 0.0;
                l = 0.0;
            }
            self.full.push(f);
            self.low.push(l);
            self.audio.advance(self.hop);
        }
    }

    pub(crate) fn finish(self) -> Option<Envelope> {
        // Need several seconds of audio for a meaningful tempo.
        if self.audio.total < FFT + self.sr as usize * 6 {
            return None;
        }
        let fps = self.sr as f64 / self.hop as f64;
        let full = normalise(remove_local_mean(&self.full, fps));
        let low = normalise(remove_local_mean(&self.low, fps));
        let values = full.iter().zip(&low).map(|(a, b)| a + b).collect();
        let phase = full.iter().zip(&low).map(|(a, b)| 0.2 * a + b).collect();
        // Onsets register slightly before the window centre; measured on
        // synthetic kicks, the remaining bias is about 4.5 ms.
        let offset = (FFT as f64 / 2.0) / self.sr as f64 + 0.0045;
        Some(Envelope { values, phase, fps, offset })
    }
}

/// A Hann window of `n` points.
pub(crate) fn hann(n: usize) -> Vec<f32> {
    (0..n).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()) as f32).collect()
}

/// Audio given in pieces, held until the analysis frames over it are done.
#[derive(Default)]
pub(crate) struct Pending {
    buf: Vec<f32>,
    /// Where the next frame starts in `buf`.
    at: usize,
    /// Samples given in all.
    pub(crate) total: usize,
}

impl Pending {
    pub(crate) fn add(&mut self, mono: &[f32]) {
        // Drop what every frame is past, now and then.
        if self.at >= 1 << 16 {
            let cut = self.at.min(self.buf.len());
            self.buf.drain(..cut);
            self.at -= cut;
        }
        self.buf.extend_from_slice(mono);
        self.total += mono.len();
    }

    /// The next frame of `n` samples, once it is all here.
    pub(crate) fn frame(&self, n: usize) -> Option<&[f32]> {
        self.buf.get(self.at..self.at + n)
    }

    pub(crate) fn advance(&mut self, hop: usize) {
        self.at += hop;
    }
}

/// Subtract a ±0.25 s moving average and keep the positive part.
fn remove_local_mean(x: &[f32], fps: f64) -> Vec<f32> {
    let w = ((0.25 * fps) as usize).max(1);
    let mut prefix = Vec::with_capacity(x.len() + 1);
    prefix.push(0f64);
    for &v in x {
        prefix.push(prefix.last().unwrap() + v as f64);
    }
    (0..x.len())
        .map(|t| {
            let a = t.saturating_sub(w);
            let b = (t + w + 1).min(x.len());
            let mean = (prefix[b] - prefix[a]) / (b - a) as f64;
            (x[t] as f64 - mean).max(0.0) as f32
        })
        .collect()
}

fn normalise(x: Vec<f32>) -> Vec<f32> {
    let n = x.len().max(1) as f64;
    let mean = x.iter().map(|&v| v as f64).sum::<f64>() / n;
    let var = x.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / n;
    let sd = var.sqrt();
    if sd < 1e-9 {
        return vec![0.0; x.len()];
    }
    x.into_iter().map(|v| (v as f64 / sd) as f32).collect()
}

fn coarse_tempo(o: &[f32], fps: f64) -> Option<f64> {
    let lag_min = ((fps * 60.0 / MAX_BPM).floor() as usize).max(2);
    let lag_max = (fps * 60.0 / MIN_BPM).ceil() as usize;
    if o.len() < lag_max * 4 {
        return None;
    }
    let mean = o.iter().map(|&v| v as f64).sum::<f64>() / o.len() as f64;
    let x: Vec<f64> = o.iter().map(|&v| v as f64 - mean).collect();
    let mut ac = vec![0f64; lag_max + 2];
    for (lag, slot) in ac.iter_mut().enumerate().take(lag_max + 2).skip(lag_min - 1) {
        let n = x.len() - lag;
        let s: f64 = x[..n].iter().zip(&x[lag..]).map(|(a, b)| a * b).sum();
        *slot = s / n as f64;
    }

    let mut best_lag = 0;
    let mut best = f64::MIN;
    for (lag, &a) in ac.iter().enumerate().take(lag_max + 1).skip(lag_min) {
        let bpm = fps * 60.0 / lag as f64;
        let z = (bpm / PRIOR_CENTER).log2() / PRIOR_SIGMA_OCTAVES;
        let s = a * (-0.5 * z * z).exp();
        if s > best {
            best = s;
            best_lag = lag;
        }
    }
    if best <= 0.0 {
        return None;
    }
    let (a, b, c) = (ac[best_lag - 1], ac[best_lag], ac[best_lag + 1]);
    let denom = a - 2.0 * b + c;
    let shift = if denom.abs() > 1e-12 { (0.5 * (a - c) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    let mut bpm = fps * 60.0 / (best_lag as f64 + shift);
    while bpm < DJ_MIN {
        bpm *= 2.0;
    }
    while bpm >= DJ_MAX {
        bpm /= 2.0;
    }
    Some(bpm)
}

fn refine(o: &[f32], fps: f64, coarse: f64) -> (f64, f64, f32) {
    let lo = coarse * 0.985;
    let hi = coarse * 1.015;
    let steps = ((hi - lo) / 0.01).ceil() as usize;
    let mut best = (coarse, 0.0, f32::MIN);
    for s in 0..=steps {
        let bpm = lo + s as f64 * 0.01;
        let (score, phase) = phase_score(o, fps, bpm);
        if score > best.2 {
            best = (bpm, phase, score);
        }
    }
    // Most music sits on a whole (or half) BPM: prefer it when it fits
    // practically as well.
    for cand in [best.0.round(), (best.0 * 2.0).round() / 2.0] {
        if (cand - best.0).abs() < 0.08 {
            let (score, phase) = phase_score(o, fps, cand);
            if score >= best.2 * 0.97 {
                return (cand, phase, score);
            }
        }
    }
    best
}

/// Fold the envelope onto one beat period. Returns how peaky the result is
/// and the phase (in beats) of the peak.
fn phase_score(o: &[f32], fps: f64, bpm: f64) -> (f32, f64) {
    const P: usize = 72;
    let period = fps * 60.0 / bpm;
    let mut hist = [0f32; P];
    for (t, &v) in o.iter().enumerate() {
        if v > 0.0 {
            let ph = (t as f64 / period).fract();
            hist[((ph * P as f64) as usize).min(P - 1)] += v;
        }
    }
    let mut h = [0f32; P];
    for i in 0..P {
        h[i] = 0.25 * hist[(i + P - 1) % P] + 0.5 * hist[i] + 0.25 * hist[(i + 1) % P];
    }
    let total: f32 = h.iter().sum();
    if total <= 0.0 {
        return (0.0, 0.0);
    }
    let (imax, vmax) = h
        .iter()
        .copied()
        .enumerate()
        .fold((0, f32::MIN), |acc, (i, v)| if v > acc.1 { (i, v) } else { acc });
    let a = h[(imax + P - 1) % P];
    let c = h[(imax + 1) % P];
    let denom = a - 2.0 * vmax + c;
    let shift = if denom.abs() > 1e-9 { (0.5 * (a - c) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    let phase = ((imax as f64 + 0.5 + shift as f64) / P as f64).rem_euclid(1.0);
    ((vmax - total / P as f32) / total, phase)
}

/// How hard the tracked beats keep to the tempo: a gap 5 % off the beat
/// costs about as much as a weak onset is worth.
const TIGHTNESS: f64 = 300.0;
/// The tracked beats stray this far from one tempo (seconds): the tempo
/// moves.
const DRIFT_SECS: f64 = 0.025;
/// Anchors keep the tracked beats within this (seconds).
const ANCHOR_SECS: f64 = 0.008;
/// The floating grid must sit on the onsets this much better than the
/// steady one.
const BETTER_FIT: f64 = 1.05;

/// A floating grid along the tracked beats, if they drift from `steady`.
fn floating(env: &Envelope, steady: &Beatgrid) -> Option<Beatgrid> {
    let o = &env.phase;
    let beats = track_beats(o, env.fps, steady.bpm);
    // From the first beat with sound to the last.
    let strength: Vec<f32> = beats.iter().map(|&f| peak(o, f.round() as i64, 2)).collect();
    let mut sorted = strength.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted[sorted.len() * 3 / 4];
    if loud <= 0.0 {
        return None;
    }
    let first = strength.iter().position(|&s| s >= 0.15 * loud)?;
    let last = strength.iter().rposition(|&s| s >= 0.15 * loud)?;
    let times: Vec<f64> = beats[first..=last].iter().map(|&f| f / env.fps + env.offset).collect();
    if times.len() < 32 {
        return None;
    }
    // How each beat strays from the straight line through them all; a
    // running median keeps a corner (a tempo change) and drops a stray beat.
    let n = times.len() as f64;
    let mk = (n - 1.0) / 2.0;
    let mt = times.iter().sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for (k, t) in times.iter().enumerate() {
        num += (k as f64 - mk) * (t - mt);
        den += (k as f64 - mk).powi(2);
    }
    let len = num / den;
    let line = |k: usize| mt + (k as f64 - mk) * len;
    let off: Vec<f64> = times.iter().enumerate().map(|(k, t)| t - line(k)).collect();
    let smooth: Vec<f64> = (0..off.len())
        .map(|k| {
            let mut w: Vec<f64> = off[k.saturating_sub(2)..(k + 3).min(off.len())].to_vec();
            w.sort_by(f64::total_cmp);
            w[w.len() / 2]
        })
        .collect();
    if smooth.iter().all(|d| d.abs() < DRIFT_SECS) {
        return None;
    }
    // Numbered as the steady grid numbers the first of them.
    let k0 = steady.beat_at(times[0]).round();
    let pins: Vec<Pin> =
        smooth.iter().enumerate().map(|(k, d)| Pin { beat: k0 + k as f64, time: line(k) + d }).collect();
    // Its BPM (the browser's, and the tempo past the anchors) is the
    // average one.
    let grid = Beatgrid::floating(60.0 / len, &fewest_pins(&pins, ANCHOR_SECS))?;
    let (lo, hi) = grid.tempo_range();
    if lo < steady.bpm * 0.8 || hi > steady.bpm * 1.25 {
        return None;
    }
    let (from, to) = (times[0], times[times.len() - 1]);
    (on_onsets(env, &grid, from, to) > on_onsets(env, steady, from, to) * BETTER_FIT).then_some(grid)
}

/// Beats by dynamic programming (after Ellis, 2007): the best chain of
/// beats ending at each frame, where a beat scores its onset strength and
/// each gap pays for how far it is from the beat period. Frames, with the
/// onset peak's fraction.
fn track_beats(o: &[f32], fps: f64, bpm: f64) -> Vec<f64> {
    let period = fps * 60.0 / bpm;
    let lo = ((period * 0.8).floor() as usize).max(1);
    let hi = (period * 1.25).ceil() as usize;
    if o.len() <= hi {
        return Vec::new();
    }
    let cost: Vec<f64> = (lo..=hi).map(|gap| TIGHTNESS * (gap as f64 / period).ln().powi(2)).collect();
    let mut score = vec![0f64; o.len()];
    let mut back = vec![usize::MAX; o.len()];
    for t in 0..o.len() {
        let mut best = (f64::MIN, usize::MAX);
        for gap in lo..=hi.min(t) {
            let s = score[t - gap] - cost[gap - lo];
            if s > best.0 {
                best = (s, t - gap);
            }
        }
        score[t] = o[t] as f64 + if best.1 == usize::MAX { 0.0 } else { best.0 };
        back[t] = best.1;
    }
    let end = (o.len() - hi..o.len()).max_by(|&a, &b| score[a].total_cmp(&score[b])).unwrap_or(o.len() - 1);
    let mut beats = vec![end];
    while let Some(&t) = beats.last() {
        if back[t] == usize::MAX {
            break;
        }
        beats.push(back[t]);
    }
    beats.reverse();
    // On an onset peak: where between the frames it is.
    beats
        .into_iter()
        .map(|t| {
            let (a, b, c) = (o[t.saturating_sub(1)], o[t], o[(t + 1).min(o.len() - 1)]);
            let denom = a - 2.0 * b + c;
            let shift = if b >= a && b >= c && denom < -1e-9 { (0.5 * (a - c) / denom).clamp(-0.5, 0.5) } else { 0.0 };
            t as f64 + shift as f64
        })
        .collect()
}

/// Strongest onset within `r` frames of frame `f`.
fn peak(o: &[f32], f: i64, r: i64) -> f32 {
    (f - r..=f + r).filter_map(|i| usize::try_from(i).ok().and_then(|i| o.get(i))).copied().fold(0.0, f32::max)
}

/// How strong the onsets are on the grid's beats between `from` and `to`.
fn on_onsets(env: &Envelope, g: &Beatgrid, from: f64, to: f64) -> f64 {
    let (b0, b1) = (g.beat_at(from).ceil() as i64, g.beat_at(to).floor() as i64);
    if b1 < b0 {
        return 0.0;
    }
    let frame = |t: f64| ((t - env.offset) * env.fps).round() as i64;
    let sum: f64 = (b0..=b1).map(|b| peak(&env.phase, frame(g.time_of(b as f64)), 1) as f64).sum();
    sum / (b1 - b0 + 1) as f64
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A simple four-on-the-floor loop: kicks on beats, hats on off-beats.
    pub fn synth_beat(bpm: f64, first: f64, secs: f64, sr: u32) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let times: Vec<f64> = (0..).map(|k| first + k as f64 * beat).take_while(|t| *t < secs).collect();
        synth_beats(&times, secs, sr)
    }

    /// Kicks at `times`, hats halfway to the next.
    pub fn synth_beats(times: &[f64], secs: f64, sr: u32) -> Vec<f32> {
        let n = (secs * sr as f64) as usize;
        let mut out = vec![0f32; n];
        let mut seed = 12345u32;
        for (k, &t) in times.iter().enumerate() {
            let beat = match (times.get(k + 1), k) {
                (Some(next), _) => next - t,
                (None, 0) => 0.5,
                (None, _) => t - times[k - 1],
            };
            let start = (t * sr as f64) as usize;
            for i in 0..(0.15 * sr as f64) as usize {
                if start + i >= n {
                    break;
                }
                let tt = i as f64 / sr as f64;
                let f = 50.0 + 100.0 * (-tt * 40.0).exp();
                out[start + i] += (0.8 * (2.0 * std::f64::consts::PI * f * tt).sin()
                    * (-tt * 18.0).exp()) as f32;
            }
            let hat = ((t + beat / 2.0) * sr as f64) as usize;
            let mut last = 0.0;
            for i in 0..(0.03 * sr as f64) as usize {
                if hat + i >= n {
                    break;
                }
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 1.0;
                // A hat is all highs: the difference of white noise.
                let hiss = noise - last;
                last = noise;
                out[hat + i] += 0.2 * hiss * (-(i as f32) / (0.006 * sr as f32)).exp();
            }
        }
        out
    }

    /// Beat times from a tempo that follows `bpm_at(seconds)`.
    pub fn played(first: f64, secs: f64, bpm_at: impl Fn(f64) -> f64) -> Vec<f64> {
        let mut times = vec![first];
        while let Some(&t) = times.last() {
            let next = t + 60.0 / bpm_at(t);
            if next >= secs {
                break;
            }
            times.push(next);
        }
        times
    }

    /// The grid has a line on every beat in `times`, numbered one by one.
    fn on_every_beat(g: &Beatgrid, times: &[f64], within: f64) {
        let mut worst = (0.0, 0.0);
        let first = g.beat_at(times[0]).round();
        for (k, &t) in times.iter().enumerate() {
            let err = (g.time_of(first + k as f64) - t).abs();
            if err > worst.0 {
                worst = (err, t);
            }
        }
        assert!(worst.0 < within, "{:.1} ms off at {:.1} s", worst.0 * 1000.0, worst.1);
    }

    #[test]
    fn steady_tracks_keep_one_tempo() {
        let sr = 44100;
        for (bpm, jitter) in [(128.0, 0.0), (124.0, 0.006), (92.0, 0.004)] {
            // A drummer within a few ms of the click.
            let mut seed = 99u32;
            let mut times = played(0.3, 120.0, |_| bpm);
            for t in &mut times {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *t += jitter * ((seed >> 8) as f64 / (1u32 << 24) as f64 * 2.0 - 1.0);
            }
            let g = detect_grid(&synth_beats(&times, 120.0, sr), sr).expect("grid");
            assert!(!g.is_floating(), "{bpm} BPM ±{jitter}: {:?}", g.anchors);
            assert!((g.bpm - bpm).abs() < 0.05, "{} vs {bpm}", g.bpm);
        }
    }

    #[test]
    fn a_break_without_drums_keeps_one_tempo() {
        let sr = 44100;
        let times: Vec<f64> = played(0.2, 120.0, |_| 125.0).into_iter().filter(|t| !(40.0..70.0).contains(t)).collect();
        let g = detect_grid(&synth_beats(&times, 120.0, sr), sr).expect("grid");
        assert!(!g.is_floating(), "{:?}", g.anchors);
    }

    #[test]
    fn a_band_speeding_up_gets_a_floating_grid() {
        let sr = 44100;
        let times = played(0.4, 150.0, |t| 116.0 + 8.0 * t / 150.0);
        let g = detect_grid(&synth_beats(&times, 150.0, sr), sr).expect("grid");
        assert!(g.is_floating(), "one tempo: {}", g.bpm);
        on_every_beat(&g, &times, 0.015);
        let (lo, hi) = g.tempo_range();
        assert!(lo < 118.0 && hi > 122.0, "{lo}–{hi}");
        assert!((g.bpm - 120.0).abs() < 0.3, "the average tempo: {}", g.bpm);
    }

    #[test]
    fn a_tempo_change_gets_a_floating_grid() {
        let sr = 44100;
        let times = played(0.25, 100.0, |t| if t < 50.0 { 120.0 } else { 126.0 });
        let g = detect_grid(&synth_beats(&times, 100.0, sr), sr).expect("grid");
        assert!(g.is_floating(), "one tempo: {}", g.bpm);
        on_every_beat(&g, &times, 0.015);
        let (before, after) = (g.bpm_at(25.0), g.bpm_at(75.0));
        assert!((before - 120.0).abs() < 0.3 && (after - 126.0).abs() < 0.3, "{before} {after}");
        assert!(g.anchors.as_slice().len() <= 8, "{} anchors", g.anchors.as_slice().len());
    }

    fn check(bpm: f64, first: f64) {
        let sr = 44100;
        let audio = synth_beat(bpm, first, 40.0, sr);
        let t = detect(&audio, sr).expect("tempo");
        assert!((t.bpm - bpm).abs() < 0.05, "bpm {} vs {bpm}", t.bpm);
        let beat = 60.0 / bpm;
        let mut err = (t.first_beat - first).rem_euclid(beat);
        if err > beat / 2.0 {
            err -= beat;
        }
        assert!(err.abs() < 0.012, "first beat {} vs {first} (err {err})", t.first_beat);
    }

    #[test]
    fn detects_house_tempo() {
        check(128.0, 0.21);
    }

    #[test]
    fn detects_hiphop_tempo() {
        check(92.0, 0.05);
    }

    #[test]
    fn detects_fractional_tempo() {
        check(123.5, 0.33);
    }

    #[test]
    fn too_short_is_none() {
        assert!(detect(&vec![0.0; 44100], 44100).is_none());
    }
}
