//! Three-band waveform overview for drawing (low / mid / high + peak).

use serde::{Deserialize, Serialize};

use crate::dsp::{Biquad, Coefs};

/// Waveform bins per second of audio.
pub const BINS_PER_SECOND: f64 = 150.0;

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
}

pub fn compute(mono: &[f32], sr: u32) -> Waveform {
    let hop = ((sr as f64 / BINS_PER_SECOND).round() as usize).max(1);
    let rate = sr as f64 / hop as f64;
    let sr = sr as f64;
    let q = std::f64::consts::FRAC_1_SQRT_2;
    let lp_low = Coefs::lowpass(220.0, q, sr);
    let hp_low = Coefs::highpass(220.0, q, sr);
    let lp_mid = Coefs::lowpass(2600.0, q, sr);
    let hp_high = Coefs::highpass(2600.0, q, sr);
    let mut st = [Biquad::default(); 8];

    let bins = mono.len().div_ceil(hop);
    let mut raw = vec![[0f32; 4]; bins];
    for (b, chunk) in mono.chunks(hop).enumerate() {
        let mut m = [0f32; 4];
        for &x in chunk {
            let low = st[0].run(&lp_low, x);
            let low = st[1].run(&lp_low, low);
            let rest = st[2].run(&hp_low, x);
            let rest = st[3].run(&hp_low, rest);
            let mid = st[4].run(&lp_mid, rest);
            let mid = st[5].run(&lp_mid, mid);
            let high = st[6].run(&hp_high, rest);
            let high = st[7].run(&hp_high, high);
            m[0] = m[0].max(low.abs());
            m[1] = m[1].max(mid.abs());
            m[2] = m[2].max(high.abs());
            m[3] = m[3].max(x.abs());
        }
        raw[b] = m;
    }

    // Normalise against the loudest peak so quiet masters still draw tall.
    let top = raw.iter().map(|m| m[3]).fold(0.0f32, f32::max).max(1e-6);
    let mut data = Vec::with_capacity(bins * 4);
    for m in raw {
        for v in m {
            data.push(((v / top).min(1.0) * 255.0).round() as u8);
        }
    }
    Waveform { rate, data }
}
