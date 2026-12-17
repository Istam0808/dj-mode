//! Musical key detection: a chromagram over the whole track correlated with
//! the Krumhansl-Kessler key profiles.

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::{Deserialize, Serialize};

use super::bpm::{hann, Pending};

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

    /// A key as DJs and tag writers spell it: "Am", "F#m", "Gb", "A minor",
    /// Camelot "8A" / "08A", or Open Key "1d" / "6m".
    pub fn parse(text: &str) -> Option<Key> {
        let s = text.trim();
        let digits = s.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 {
            let n: i32 = s[..digits].parse().ok().filter(|n| (1..=12).contains(n))?;
            let (n, minor) = match s[digits..].trim().to_ascii_lowercase().as_str() {
                "a" => (n, true),
                "b" => (n, false),
                // Open Key: 1d is C major (Camelot 8B), 1m is A minor (8A).
                "m" => ((n + 6) % 12 + 1, true),
                "d" => ((n + 6) % 12 + 1, false),
                _ => return None,
            };
            // Back from the wheel: 7 is its own inverse mod 12.
            let root = if minor { 9 + 7 * (n - 8) } else { 7 * (n - 8) };
            return Some(Key { root: root.rem_euclid(12) as u8, minor });
        }
        let mut chars = s.chars();
        let letter = chars.next()?.to_ascii_uppercase();
        let mut root = NAMES.iter().position(|n| n.len() == 1 && n.starts_with(letter))? as i32;
        let mut rest = chars.as_str();
        if let Some(r) = rest.strip_prefix(['#', '♯']) {
            root += 1;
            rest = r;
        } else if let Some(r) = rest.strip_prefix(['b', '♭']) {
            root -= 1;
            rest = r;
        }
        let minor = match rest.trim().to_ascii_lowercase().as_str() {
            "" | "maj" | "major" | "dur" => false,
            "m" | "min" | "minor" | "moll" => true,
            _ => return None,
        };
        Some(Key { root: root.rem_euclid(12) as u8, minor })
    }
}

pub fn detect(mono: &[f32], sr: u32) -> Option<Key> {
    let mut c = Chroma::new(sr);
    c.push(mono);
    c.finish()
}

/// Pitch classes heard over audio given in pieces.
pub(crate) struct Chroma {
    n: usize,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    bin_hz: f64,
    k_lo: usize,
    k_hi: usize,
    mags: Vec<f32>,
    chroma: [f64; 12],
    audio: Pending,
}

impl Chroma {
    pub(crate) fn new(sr: u32) -> Chroma {
        // The same resolution in Hz at any rate: 8192 at 44.1 / 48 kHz, 16384
        // at 88.2 / 96 kHz and so on.
        let n = 8192 * (sr as usize).div_ceil(48_000).max(1).next_power_of_two();
        let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
        let bin_hz = sr as f64 / n as f64;
        Chroma {
            n,
            window: hann(n),
            buf: vec![Complex::new(0.0f32, 0.0); n],
            scratch: vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()],
            fft,
            bin_hz,
            // (Each peak is compared with the 8 bins either side.)
            k_lo: ((65.0 / bin_hz).floor() as usize).max(9),
            k_hi: ((2100.0 / bin_hz).ceil() as usize).min(n / 2 - 10),
            mags: vec![0f32; n / 2],
            chroma: [0.0; 12],
            audio: Pending::default(),
        }
    }

    /// Only tonal peaks count: a sharp local maximum well above its
    /// neighbourhood. Kick drums sweep in pitch and smear across many bins,
    /// so they no longer swamp the bass notes; square roots stop loud notes
    /// from drowning quiet ones.
    pub(crate) fn push(&mut self, mono: &[f32]) {
        let n = self.n;
        self.audio.add(mono);
        while let Some(s) = self.audio.frame(n) {
            for ((b, &x), &w) in self.buf.iter_mut().zip(s).zip(&self.window) {
                *b = Complex::new(x * w, 0.0);
            }
            self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
            for (m, c) in self.mags.iter_mut().zip(&self.buf) {
                *m = c.norm();
            }
            let mags = &self.mags;
            for k in self.k_lo..self.k_hi {
                let m = mags[k];
                if m <= 1e-6 || m <= mags[k - 1] || m < mags[k + 1] {
                    continue;
                }
                let (lo, hi) = (k - 8, k + 9);
                let mean = mags[lo..hi].iter().sum::<f32>() / (hi - lo) as f32;
                if m < 3.0 * mean {
                    continue;
                }
                // Parabolic interpolation on log magnitude for the true frequency.
                let (a, b, c) = (mags[k - 1].max(1e-9).ln(), m.ln(), mags[k + 1].max(1e-9).ln());
                let denom = a - 2.0 * b + c;
                let shift = if denom.abs() > 1e-9 { (0.5 * (a - c) / denom).clamp(-0.5, 0.5) } else { 0.0 };
                let f = (k as f64 + shift as f64) * self.bin_hz;
                let midi = 69.0 + 12.0 * (f / 440.0).log2();
                let nearest = midi.round();
                if (midi - nearest).abs() > 0.4 {
                    continue;
                }
                self.chroma[(nearest as i64).rem_euclid(12) as usize] += (m as f64).sqrt();
            }
            self.audio.advance(n);
        }
    }

    pub(crate) fn finish(self) -> Option<Key> {
        let chroma = self.chroma;
        if self.audio.total < self.n * 8 || chroma.iter().sum::<f64>() <= 0.0 {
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

    #[test]
    fn keys_are_read_in_every_common_spelling() {
        let k = |s: &str| Key::parse(s).map(|k| (k.name(), k.camelot()));
        let am = Some(("Am".to_string(), "8A".to_string()));
        for s in ["Am", "am", " A minor ", "Amin", "8A", "08a", "1m"] {
            assert_eq!(k(s), am, "{s}");
        }
        assert_eq!(k("F#m"), Some(("F#m".into(), "11A".into())));
        assert_eq!(k("Gb"), Some(("F#".into(), "2B".into())));
        assert_eq!(k("Bbm"), Some(("A#m".into(), "3A".into())));
        assert_eq!(k("C"), Some(("C".into(), "8B".into())));
        assert_eq!(k("1d"), Some(("C".into(), "8B".into())));
        assert_eq!(k("10B"), Some(("D".into(), "10B".into())));
        assert_eq!(k("12a"), Some(("C#m".into(), "12A".into())));
        assert_eq!(k("Cb"), Some(("B".into(), "1B".into())));
        for bad in ["", "H", "13A", "0B", "8C", "Am7", "x"] {
            assert_eq!(k(bad), None, "{bad}");
        }
        // Every key survives the trip through its Camelot code.
        for root in 0..12 {
            for minor in [false, true] {
                let key = Key { root, minor };
                assert_eq!(Key::parse(&key.camelot()), Some(key));
                assert_eq!(Key::parse(&key.name()), Some(key));
            }
        }
    }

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
    fn loud_kick_drum_does_not_hide_the_key() {
        let sr = 44100;
        let beat = crate::analysis::bpm::tests::synth_beat(128.0, 0.1, 12.0, sr);
        let pad = chord(&[220.0, 261.63, 329.63, 110.0], 12.0, sr);
        let mix: Vec<f32> = beat.iter().zip(&pad).map(|(b, p)| b + 0.3 * p).collect();
        assert_eq!(detect(&mix, sr), Some(Key { root: 9, minor: true }));
    }

    #[test]
    fn high_sample_rates_work_too() {
        for sr in [96_000, 192_000, 22_050] {
            let audio = chord(&[220.0, 261.63, 329.63, 110.0], 10.0, sr);
            assert_eq!(detect(&audio, sr), Some(Key { root: 9, minor: true }), "{sr} Hz");
        }
    }

    #[test]
    fn detects_a_minor_triad() {
        let audio = chord(&[220.0, 261.63, 329.63, 110.0], 10.0, 44100);
        assert_eq!(detect(&audio, 44100), Some(Key { root: 9, minor: true }));
    }
}
