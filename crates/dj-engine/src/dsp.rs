//! Small real-time DSP building blocks. Nothing here allocates.

use std::f64::consts::PI;

/// Biquad coefficients (RBJ cookbook), normalised so `a0 == 1`.
#[derive(Clone, Copy, Debug)]
pub struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Coefs {
    pub const IDENTITY: Coefs = Coefs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    fn from_raw(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Coefs {
            b0: (b0 / a0) as f32,
            b1: (b1 / a0) as f32,
            b2: (b2 / a0) as f32,
            a1: (a1 / a0) as f32,
            a2: (a2 / a0) as f32,
        }
    }

    fn prepare(freq: f64, q: f64, sr: f64) -> (f64, f64) {
        let f = freq.clamp(5.0, sr * 0.49);
        let w0 = 2.0 * PI * f / sr;
        (w0.cos(), w0.sin() / (2.0 * q))
    }

    pub fn lowpass(freq: f64, q: f64, sr: f64) -> Self {
        let (cos, alpha) = Self::prepare(freq, q, sr);
        Self::from_raw(
            (1.0 - cos) / 2.0,
            1.0 - cos,
            (1.0 - cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        )
    }

    pub fn highpass(freq: f64, q: f64, sr: f64) -> Self {
        let (cos, alpha) = Self::prepare(freq, q, sr);
        Self::from_raw(
            (1.0 + cos) / 2.0,
            -(1.0 + cos),
            (1.0 + cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        )
    }

    pub fn allpass(freq: f64, q: f64, sr: f64) -> Self {
        let (cos, alpha) = Self::prepare(freq, q, sr);
        Self::from_raw(
            1.0 - alpha,
            -2.0 * cos,
            1.0 + alpha,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        )
    }
}

/// One biquad section (transposed direct form II), single channel.
#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    pub fn run(&mut self, c: &Coefs, x: f32) -> f32 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

const BUTTERWORTH_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Three-band DJ isolator EQ built from Linkwitz-Riley crossovers.
///
/// The low/mid split and the mid/high split are 4th-order LR filters, and
/// the low band gets a matching all-pass, so at unity gain the bands sum to
/// a flat (all-pass) response, and turning a band fully down removes it with
/// 24 dB/octave slopes: a real "kill".
pub struct IsolatorEq {
    lp_a: Coefs,
    hp_a: Coefs,
    lp_b: Coefs,
    hp_b: Coefs,
    ap_b: Coefs,
    // [channel][stage]
    st_lp_a: [[Biquad; 2]; 2],
    st_hp_a: [[Biquad; 2]; 2],
    st_lp_b: [[Biquad; 2]; 2],
    st_hp_b: [[Biquad; 2]; 2],
    st_ap_b: [Biquad; 2],
    gains: [f32; 3],
}

impl IsolatorEq {
    pub const LOW_MID_HZ: f64 = 250.0;
    pub const MID_HIGH_HZ: f64 = 2500.0;

    pub fn new(sr: f64) -> Self {
        let mut eq = IsolatorEq {
            lp_a: Coefs::IDENTITY,
            hp_a: Coefs::IDENTITY,
            lp_b: Coefs::IDENTITY,
            hp_b: Coefs::IDENTITY,
            ap_b: Coefs::IDENTITY,
            st_lp_a: Default::default(),
            st_hp_a: Default::default(),
            st_lp_b: Default::default(),
            st_hp_b: Default::default(),
            st_ap_b: Default::default(),
            gains: [1.0; 3],
        };
        eq.set_sample_rate(sr);
        eq
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.lp_a = Coefs::lowpass(Self::LOW_MID_HZ, BUTTERWORTH_Q, sr);
        self.hp_a = Coefs::highpass(Self::LOW_MID_HZ, BUTTERWORTH_Q, sr);
        self.lp_b = Coefs::lowpass(Self::MID_HIGH_HZ, BUTTERWORTH_Q, sr);
        self.hp_b = Coefs::highpass(Self::MID_HIGH_HZ, BUTTERWORTH_Q, sr);
        self.ap_b = Coefs::allpass(Self::MID_HIGH_HZ, BUTTERWORTH_Q, sr);
    }

    /// Process interleaved stereo in place. `target` holds linear gains for
    /// low, mid and high; they ramp from the previous values across the block.
    pub fn process(&mut self, buf: &mut [f32], target: [f32; 3]) {
        let frames = buf.len() / 2;
        if frames == 0 {
            return;
        }
        let start = self.gains;
        let inv = 1.0 / frames as f32;
        for (i, frame) in buf.chunks_exact_mut(2).enumerate() {
            let t = (i + 1) as f32 * inv;
            let g = [
                start[0] + (target[0] - start[0]) * t,
                start[1] + (target[1] - start[1]) * t,
                start[2] + (target[2] - start[2]) * t,
            ];
            for (ch, x) in frame.iter_mut().enumerate() {
                let s = *x;
                let mut low = self.st_lp_a[ch][0].run(&self.lp_a, s);
                low = self.st_lp_a[ch][1].run(&self.lp_a, low);
                low = self.st_ap_b[ch].run(&self.ap_b, low);
                let mut rest = self.st_hp_a[ch][0].run(&self.hp_a, s);
                rest = self.st_hp_a[ch][1].run(&self.hp_a, rest);
                let mut mid = self.st_lp_b[ch][0].run(&self.lp_b, rest);
                mid = self.st_lp_b[ch][1].run(&self.lp_b, mid);
                let mut high = self.st_hp_b[ch][0].run(&self.hp_b, rest);
                high = self.st_hp_b[ch][1].run(&self.hp_b, high);
                *x = low * g[0] + mid * g[1] + high * g[2];
            }
        }
        self.gains = target;
    }
}

/// EQ knob position (-1 … +1) to linear gain: full kill at -1, unity at 0,
/// +6 dB at +1.
pub fn eq_knob_gain(k: f32) -> f32 {
    let k = k.clamp(-1.0, 1.0);
    if k <= -0.995 {
        0.0
    } else if k < 0.0 {
        (1.0 + k) * (1.0 + k)
    } else {
        db_to_gain(6.0 * k)
    }
}

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// One-knob DJ filter: left of centre is a low-pass sweeping down, right of
/// centre a high-pass sweeping up. 4th order with some resonance.
pub struct DjFilter {
    lp: [Coefs; 2],
    hp: [Coefs; 2],
    st_lp: [[Biquad; 2]; 2],
    st_hp: [[Biquad; 2]; 2],
    sr: f64,
    knob: f32,
    /// 0 … 1; [`DjFilter::DEFAULT_RESONANCE`] is the classic sound.
    resonance: f32,
    active: bool,
}

impl DjFilter {
    const Q1: f64 = 0.54;
    pub const DEFAULT_RESONANCE: f32 = 0.2;

    /// Q of the resonant stage: 0.7 (none) … 1.6 (default) … 5.2.
    fn q2(r: f32) -> f64 {
        0.7 + 4.5 * r.clamp(0.0, 1.0) as f64
    }

    pub fn new(sr: f64) -> Self {
        let mut f = DjFilter {
            lp: [Coefs::IDENTITY; 2],
            hp: [Coefs::IDENTITY; 2],
            st_lp: Default::default(),
            st_hp: Default::default(),
            sr,
            knob: f32::NAN,
            resonance: Self::DEFAULT_RESONANCE,
            active: false,
        };
        f.set_knob(0.0);
        f
    }

    pub fn resonance(&self) -> f32 {
        self.resonance
    }

    pub fn set_resonance(&mut self, r: f32) {
        let r = if r.is_finite() { r.clamp(0.0, 1.0) } else { Self::DEFAULT_RESONANCE };
        if r != self.resonance {
            self.resonance = r;
            let k = self.knob;
            self.knob = f32::NAN;
            self.set_knob(k);
        }
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.sr = sr;
        let k = self.knob;
        self.knob = f32::NAN;
        self.set_knob(k);
    }

    fn set_knob(&mut self, k: f32) {
        let k = if k.is_nan() { 0.0 } else { k.clamp(-1.0, 1.0) };
        if k == self.knob {
            return;
        }
        self.knob = k;
        let sr = self.sr;
        let lp_hz = if k < 0.0 { 20000.0 * (70.0f64 / 20000.0).powf(-k as f64) } else { 22000.0 };
        let hp_hz = if k > 0.0 { 12.0 * (9000.0f64 / 12.0).powf(k as f64) } else { 12.0 };
        let q2 = Self::q2(self.resonance);
        self.lp = [Coefs::lowpass(lp_hz, Self::Q1, sr), Coefs::lowpass(lp_hz, q2, sr)];
        self.hp = [Coefs::highpass(hp_hz, Self::Q1, sr), Coefs::highpass(hp_hz, q2, sr)];
        let was_active = self.active;
        self.active = k.abs() > 0.01;
        if self.active && !was_active {
            for ch in 0..2 {
                for s in 0..2 {
                    self.st_lp[ch][s].reset();
                    self.st_hp[ch][s].reset();
                }
            }
        }
    }

    /// Process interleaved stereo in place. Bypassed (bit-exact) at centre.
    pub fn process(&mut self, buf: &mut [f32], knob: f32) {
        self.set_knob(knob);
        if !self.active {
            return;
        }
        for frame in buf.chunks_exact_mut(2) {
            for (ch, x) in frame.iter_mut().enumerate() {
                let mut s = *x;
                s = self.st_lp[ch][0].run(&self.lp[0], s);
                s = self.st_lp[ch][1].run(&self.lp[1], s);
                s = self.st_hp[ch][0].run(&self.hp[0], s);
                s = self.st_hp[ch][1].run(&self.hp[1], s);
                *x = s;
            }
        }
    }
}

/// Peak limiter for the master bus: instant attack, smooth release, then a
/// hard ceiling so the output never clips.
pub struct Limiter {
    gain: f32,
    release: f32,
    ceiling: f32,
    /// Lowest gain applied since the last read (1.0 = not limiting).
    pub min_gain: f32,
}

impl Limiter {
    pub fn new(sr: f64) -> Self {
        let mut l = Limiter { gain: 1.0, release: 0.0, ceiling: 0.97, min_gain: 1.0 };
        l.set_sample_rate(sr);
        l
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        // ~150 ms release time constant.
        self.release = (1.0 - (-1.0 / (0.15 * sr)).exp()) as f32;
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for frame in buf.chunks_exact_mut(2) {
            let peak = frame[0].abs().max(frame[1].abs());
            let needed = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            if needed < self.gain {
                self.gain = needed;
            } else {
                self.gain += (1.0 - self.gain) * self.release;
            }
            self.min_gain = self.min_gain.min(self.gain);
            for x in frame.iter_mut() {
                *x = (*x * self.gain).clamp(-1.0, 1.0);
            }
        }
    }

    /// Nothing to hold down any more: back to full level the same way, then
    /// `buf` is left alone.
    pub fn let_go(&mut self, buf: &mut [f32]) {
        for frame in buf.chunks_exact_mut(2) {
            if self.gain == 1.0 {
                return;
            }
            self.gain += (1.0 - self.gain) * self.release;
            // (By itself it never quite gets there.)
            if self.gain > 0.999 {
                self.gain = 1.0;
            }
            frame[0] *= self.gain;
            frame[1] *= self.gain;
        }
    }
}

/// 4-point, 3rd-order Hermite interpolation.
#[inline]
pub fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c = (x1 - xm1) * 0.5;
    let v = x0 - x1;
    let w = c + v;
    let a = w + v + (x2 - x0) * 0.5;
    let b = w + a;
    ((a * t - b) * t + c) * t + x0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, sr: f64, frames: usize) -> Vec<f32> {
        let mut v = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * PI * freq * i as f64 / sr).sin() as f32;
            v.push(s);
            v.push(s);
        }
        v
    }

    /// Process in small blocks, like the engine does (gains ramp per block).
    fn run_eq(eq: &mut IsolatorEq, buf: &mut [f32], gains: [f32; 3]) {
        for block in buf.chunks_mut(512) {
            eq.process(block, gains);
        }
    }

    fn rms_tail(buf: &[f32]) -> f32 {
        let tail = &buf[buf.len() / 2..];
        (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt()
    }

    #[test]
    fn eq_is_transparent_at_unity() {
        let sr = 48000.0;
        for freq in [60.0, 400.0, 1000.0, 5000.0, 12000.0] {
            let mut eq = IsolatorEq::new(sr);
            let mut buf = sine(freq, sr, 48000);
            run_eq(&mut eq, &mut buf, [1.0; 3]);
            let r = rms_tail(&buf);
            assert!((r - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "{freq} Hz: rms {r}");
        }
    }

    #[test]
    fn eq_low_kill_removes_bass() {
        let sr = 48000.0;
        let mut eq = IsolatorEq::new(sr);
        let mut buf = sine(50.0, sr, 48000);
        run_eq(&mut eq, &mut buf, [0.0, 1.0, 1.0]);
        assert!(rms_tail(&buf) < 0.02, "rms {}", rms_tail(&buf));
    }

    #[test]
    fn eq_high_kill_removes_treble() {
        let sr = 48000.0;
        let mut eq = IsolatorEq::new(sr);
        let mut buf = sine(12000.0, sr, 48000);
        run_eq(&mut eq, &mut buf, [1.0, 1.0, 0.0]);
        assert!(rms_tail(&buf) < 0.02, "rms {}", rms_tail(&buf));
    }

    #[test]
    fn filter_low_pass_cuts_highs() {
        let sr = 48000.0;
        let mut f = DjFilter::new(sr);
        let mut buf = sine(8000.0, sr, 48000);
        f.process(&mut buf, -0.8);
        assert!(rms_tail(&buf) < 0.05);
    }

    #[test]
    fn resonance_lifts_the_cutoff() {
        let sr = 48000.0;
        // Knob -0.5 puts the low-pass near 1.2 kHz: a tone there gets louder
        // with more resonance, and the default is the old sound.
        let hz = 20000.0 * (70.0f64 / 20000.0).powf(0.5);
        let level = |r: f32| {
            let mut f = DjFilter::new(sr);
            f.set_resonance(r);
            let mut buf = sine(hz, sr, 24000);
            f.process(&mut buf, -0.5);
            rms_tail(&buf)
        };
        let (none, def, full) = (level(0.0), level(DjFilter::DEFAULT_RESONANCE), level(1.0));
        assert!(none < def && def < full, "{none} {def} {full}");
        assert!(full > 1.5, "a real peak: {full}");
    }

    #[test]
    fn limiter_never_exceeds_ceiling() {
        let mut l = Limiter::new(48000.0);
        let mut buf: Vec<f32> = sine(100.0, 48000.0, 4800).iter().map(|x| x * 3.0).collect();
        l.process(&mut buf);
        assert!(buf.iter().all(|x| x.abs() <= 0.971));
        assert!(l.min_gain < 0.4);
    }

    #[test]
    fn hermite_hits_samples() {
        assert_eq!(hermite(0.0, 1.0, 2.0, 3.0, 0.0), 1.0);
        assert!((hermite(0.0, 1.0, 2.0, 3.0, 0.5) - 1.5).abs() < 1e-6);
    }
}
