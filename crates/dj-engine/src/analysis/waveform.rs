//! Three-band waveform overview for drawing (low / mid / high + peak).

use serde::{Deserialize, Serialize};

use crate::dsp::{Biquad, Coefs};

/// Waveform bins per second of audio.
pub const BINS_PER_SECOND: f64 = 150.0;
/// A bin whose peak is at most this (of 255, against the track's loudest
/// peak, so about -32 dB) is silence: a tail that quiet is not mixed over.
pub const SILENT: u8 = 6;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waveform {
    /// Exact bins per second (sample rate / hop).
    pub rate: f64,
    /// `[low, mid, high, peak]` per bin, 0-255.
    pub data: Vec<u8>,
}

impl Waveform {
    pub fn bins(&self) -> usize {
        self.data.len() / 4
    }

    /// Length of the sound it was made from, seconds (to a bin).
    pub fn secs(&self) -> f64 {
        if self.rate > 0.0 { self.bins() as f64 / self.rate } else { 0.0 }
    }

    /// Last audible moment, seconds: the end of the last bin louder than
    /// [`SILENT`]. `None` if it is all silence.
    pub fn sound_end(&self) -> Option<f64> {
        if self.rate <= 0.0 {
            return None;
        }
        (0..self.bins()).rev().find(|&i| self.data[i * 4 + 3] > SILENT).map(|i| (i + 1) as f64 / self.rate)
    }
}

pub fn compute(mono: &[f32], sr: u32) -> Waveform {
    let mut b = Builder::new(sr);
    b.push(mono);
    b.finish()
}

/// Frames in a bin.
pub(crate) fn hop(sr: u32) -> usize {
    ((sr as f64 / BINS_PER_SECOND).round() as usize).max(1)
}

/// A waveform from audio given in pieces.
pub struct Builder {
    hop: usize,
    rate: f64,
    /// Band split: low pass and high pass at 220 Hz, then the rest split at
    /// 2.6 kHz.
    coefs: [Coefs; 4],
    st: [Biquad; 8],
    /// The bin being filled and how many samples it has.
    bin: [f32; 4],
    filled: usize,
    raw: Vec<[f32; 4]>,
}

impl Builder {
    pub fn new(sr: u32) -> Builder {
        let hop = hop(sr);
        let rate = sr as f64 / hop as f64;
        let sr = sr as f64;
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let coefs = [
            Coefs::lowpass(220.0, q, sr),
            Coefs::highpass(220.0, q, sr),
            Coefs::lowpass(2600.0, q, sr),
            Coefs::highpass(2600.0, q, sr),
        ];
        Builder { hop, rate, coefs, st: [Biquad::default(); 8], bin: [0.0; 4], filled: 0, raw: Vec::new() }
    }

    pub fn push(&mut self, mono: &[f32]) {
        let [lp_low, hp_low, lp_mid, hp_high] = &self.coefs;
        let st = &mut self.st;
        for &x in mono {
            let low = st[0].run(lp_low, x);
            let low = st[1].run(lp_low, low);
            let rest = st[2].run(hp_low, x);
            let rest = st[3].run(hp_low, rest);
            let mid = st[4].run(lp_mid, rest);
            let mid = st[5].run(lp_mid, mid);
            let high = st[6].run(hp_high, rest);
            let high = st[7].run(hp_high, high);
            let m = &mut self.bin;
            m[0] = m[0].max(low.abs());
            m[1] = m[1].max(mid.abs());
            m[2] = m[2].max(high.abs());
            m[3] = m[3].max(x.abs());
            self.filled += 1;
            if self.filled == self.hop {
                self.raw.push(std::mem::take(m));
                self.filled = 0;
            }
        }
    }

    pub fn finish(mut self) -> Waveform {
        if self.filled > 0 {
            self.raw.push(self.bin);
        }
        // Normalise against the loudest peak so quiet masters still draw tall.
        let top = self.raw.iter().map(|m| m[3]).fold(0.0f32, f32::max).max(1e-6);
        let data = self.raw.iter().flatten().map(|v| ((v / top).min(1.0) * 255.0).round() as u8).collect();
        Waveform { rate: self.rate, data }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bin_is_a_hop_long() {
        for sr in [44_100, 48_000, 96_000] {
            let b = Builder::new(sr);
            assert_eq!((b.hop, b.rate), (hop(sr), sr as f64 / hop(sr) as f64));
            assert!((b.rate - BINS_PER_SECOND).abs() < 0.1, "{sr}: {}", b.rate);
            // The last, shorter bin counts too.
            assert_eq!([0, 1].map(|n| compute(&vec![0.1; hop(sr) * 9 + n], sr).bins()), [9, 10]);
        }
        assert_eq!(hop(1), 1);
    }

    #[test]
    fn the_sound_ends_after_the_last_loud_bin() {
        let mut data = vec![0u8; 40];
        data[7 * 4 + 3] = 200;
        data[8 * 4 + 3] = SILENT;
        assert_eq!(Waveform { rate: 10.0, data }.sound_end(), Some(0.8));
        assert_eq!(Waveform { rate: 10.0, data: vec![0; 40] }.sound_end(), None);
        assert_eq!(Waveform { rate: 0.0, data: vec![255; 40] }.sound_end(), None);
        assert_eq!(Waveform { rate: 10.0, data: vec![0; 40] }.secs(), 1.0);
        assert_eq!(Waveform { rate: 0.0, data: vec![0; 40] }.secs(), 0.0);
        assert!((compute(&[0.1; 44100 * 2], 44100).secs() - 2.0).abs() < 0.01);
    }
}
