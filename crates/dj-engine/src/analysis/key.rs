//! Musical key detection: a chromagram over the whole track correlated with
//! the Krumhansl-Kessler key profiles.

use rustfft::num_complex::Complex;
use rustfft::FftPlanner;
use serde::{Deserialize, Serialize};

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Key {
    /// Pitch class of the tonic, C = 0.
    pub root: u8,
    pub minor: bool,
}

impl Key {
    /// Musical name, e.g. "F#m".
    pub fn name(&self) -> String {
        format!("{}{}", NAMES[self.root as usize % 12], if self.minor { "m" } else { "" })
    }

    /// Camelot wheel code, e.g. "8A" for A minor.
    pub fn camelot(&self) -> String {
        let r = self.root as i32;
        let n = if self.minor { (8 + 7 * (r - 9)).rem_euclid(12) } else { (8 + 7 * r).rem_euclid(12) };
        format!("{}{}", if n == 0 { 12 } else { n }, if self.minor { "A" } else { "B" })
    }
}

pub fn detect(mono: &[f32], sr: u32) -> Option<Key> {
    const N: usize = 8192;
    if mono.len() < N * 8 {
        return None;
    }
    let window: Vec<f32> = (0..N)
        .map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / N as f64).cos()) as f32)
        .collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let mut buf = vec![Complex::new(0.0f32, 0.0); N];
    let mut scratch = vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()];

    // Precompute which pitch class each FFT bin belongs to (if any).
    let bin_hz = sr as f64 / N as f64;
    let classes: Vec<Option<usize>> = (0..N / 2)
        .map(|k| {
            let f = k as f64 * bin_hz;
            if !(60.0..=2000.0).contains(&f) {
                return None;
            }
            let midi = 69.0 + 12.0 * (f / 440.0).log2();
            let nearest = midi.round();
            if (midi - nearest).abs() > 0.35 {
                return None;
            }
            Some((nearest as i64).rem_euclid(12) as usize)
        })
        .collect();

    let mut chroma = [0f64; 12];
    let mut start = 0;
    while start + N <= mono.len() {
        for ((b, &x), &w) in buf.iter_mut().zip(&mono[start..start + N]).zip(&window) {
            *b = Complex::new(x * w, 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        for (k, pc) in classes.iter().enumerate() {
            if let Some(pc) = pc {
                chroma[*pc] += buf[k].norm() as f64;
            }
        }
        start += N;
    }
    if chroma.iter().sum::<f64>() <= 0.0 {
        return None;
    }

    let mut best = (Key { root: 0, minor: false }, f64::MIN);
    for root in 0..12 {
        for (minor, profile) in [(false, &MAJOR), (true, &MINOR)] {
            let rotated: [f64; 12] = std::array::from_fn(|pc| profile[(pc + 12 - root) % 12]);
            let r = pearson(&chroma, &rotated);
            if r > best.1 {
                best = (Key { root: root as u8, minor }, r);
            }
        }
    }
    Some(best.0)
}

fn pearson(a: &[f64; 12], b: &[f64; 12]) -> f64 {
    let ma = a.iter().sum::<f64>() / 12.0;
    let mb = b.iter().sum::<f64>() / 12.0;
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for i in 0..12 {
        num += (a[i] - ma) * (b[i] - mb);
        da += (a[i] - ma).powi(2);
        db += (b[i] - mb).powi(2);
    }
    num / (da.sqrt() * db.sqrt()).max(1e-12)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(freqs: &[f64], secs: f64, sr: u32) -> Vec<f32> {
        let n = (secs * sr as f64) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / sr as f64;
                freqs.iter().map(|f| (2.0 * std::f64::consts::PI * f * t).sin()).sum::<f64>() as f32
                    * 0.2
            })
            .collect()
    }

    #[test]
    fn names_and_camelot() {
        assert_eq!(Key { root: 9, minor: true }.name(), "Am");
        assert_eq!(Key { root: 9, minor: true }.camelot(), "8A");
        assert_eq!(Key { root: 0, minor: false }.camelot(), "8B");
        assert_eq!(Key { root: 4, minor: false }.camelot(), "12B");
        assert_eq!(Key { root: 0, minor: true }.camelot(), "5A");
        assert_eq!(Key { root: 6, minor: false }.camelot(), "2B");
    }

    #[test]
    fn detects_c_major_triad() {
        let audio = chord(&[261.63, 329.63, 392.0, 130.81], 10.0, 44100);
        assert_eq!(detect(&audio, 44100), Some(Key { root: 0, minor: false }));
    }

    #[test]
    fn detects_a_minor_triad() {
        let audio = chord(&[220.0, 261.63, 329.63, 110.0], 10.0, 44100);
        assert_eq!(detect(&audio, 44100), Some(Key { root: 9, minor: true }));
    }
}
