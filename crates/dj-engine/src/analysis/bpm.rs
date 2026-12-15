//! Tempo and beat-grid detection.
//!
//! 1. Onset envelope: log-magnitude spectral flux at ~200 frames/s, plus a
//!    separate low-band (kick) flux, each with its local mean removed.
//! 2. Coarse tempo: autocorrelation of the envelope, weighted by a
//!    log-normal prior around 125 BPM to settle octave ambiguity.
//! 3. Refinement: for BPMs within ±1.5 % of the coarse value, fold the
//!    whole envelope onto one beat period; the right tempo piles all onsets
//!    into one sharp peak, which also gives the beat phase.

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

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
    let env = onset_envelope(mono, sr)?;
    let coarse = coarse_tempo(&env.values, env.fps)?;
    let (bpm, _, confidence) = refine(&env.values, env.fps, coarse);
    // Place the grid on the kick drum: off-beat hi-hats often produce the
    // strongest full-band onsets, so the phase comes mostly from the lows.
    let (_, phase) = phase_score(&env.phase, env.fps, bpm);
    let beat = 60.0 / bpm;
    let first_beat = (phase * beat + env.offset).rem_euclid(beat);
    Some(Tempo { bpm, first_beat, confidence })
}

struct Envelope {
    /// Full band + low band, for tempo.
    values: Vec<f32>,
    /// Mostly low band, for the beat phase.
    phase: Vec<f32>,
    fps: f64,
    /// Time of frame 0 (centre of the first analysis window), seconds.
    offset: f64,
}

fn onset_envelope(mono: &[f32], sr: u32) -> Option<Envelope> {
    let hop = ((sr as f64 / TARGET_FPS).round() as usize).max(1);
    // Need several seconds of audio for a meaningful tempo.
    if mono.len() < FFT + sr as usize * 6 {
        return None;
    }
    let fps = sr as f64 / hop as f64;
    let frames = (mono.len() - FFT) / hop + 1;
    let window: Vec<f32> = (0..FFT)
        .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / FFT as f64).cos()) as f32)
        .collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
    let mut buf = vec![Complex::new(0.0f32, 0.0); FFT];
    let mut scratch = vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()];

    let bin_hz = sr as f64 / FFT as f64;
    let low_max = ((180.0 / bin_hz).round() as usize).max(2);
    let high_max = ((12000.0 / bin_hz) as usize).min(FFT / 2);
    let mut prev = vec![0f32; FFT / 2 + 1];
    let mut full = Vec::with_capacity(frames);
    let mut low = Vec::with_capacity(frames);

    for t in 0..frames {
        let s = &mono[t * hop..t * hop + FFT];
        for ((b, &x), &w) in buf.iter_mut().zip(s).zip(&window) {
            *b = Complex::new(x * w, 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        let (mut f, mut l) = (0f32, 0f32);
        for k in 1..=high_max {
            let m = (1.0 + 100.0 * buf[k].norm()).ln();
            let d = m - prev[k];
            prev[k] = m;
            if d > 0.0 {
                f += d;
                if k <= low_max {
                    l += d;
                }
            }
        }
        if t == 0 {
            f = 0.0;
            l = 0.0;
        }
        full.push(f);
        low.push(l);
    }

    let full = normalise(remove_local_mean(&full, fps));
    let low = normalise(remove_local_mean(&low, fps));
    let values = full.iter().zip(&low).map(|(a, b)| a + b).collect();
    let phase = full.iter().zip(&low).map(|(a, b)| 0.2 * a + b).collect();
    // Onsets register slightly before the window centre; measured on
    // synthetic kicks, the remaining bias is about 4.5 ms.
    let offset = (FFT as f64 / 2.0) / sr as f64 + 0.0045;
    Some(Envelope { values, phase, fps, offset })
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A simple four-on-the-floor loop: kicks on beats, hats on off-beats.
    pub fn synth_beat(bpm: f64, first: f64, secs: f64, sr: u32) -> Vec<f32> {
        let n = (secs * sr as f64) as usize;
        let mut out = vec![0f32; n];
        let beat = 60.0 / bpm;
        let mut seed = 12345u32;
        let mut k = 0;
        loop {
            let t = first + k as f64 * beat;
            if t >= secs {
                break;
            }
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
            for i in 0..(0.03 * sr as f64) as usize {
                if hat + i >= n {
                    break;
                }
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = (seed >> 9) as f32 / (1 << 23) as f32 - 1.0;
                out[hat + i] += 0.2 * noise * (-(i as f32) / (0.006 * sr as f32)).exp();
            }
            k += 1;
        }
        out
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
