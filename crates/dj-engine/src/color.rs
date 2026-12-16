//! Color FX: what a deck's filter knob does. The centre is always off (bit
//! exact); turning either way brings the effect in, and the side picks its
//! colour, darker to the left and brighter to the right. Echo and space
//! keep ringing after the knob comes back. Lives on the audio thread: every
//! buffer is allocated up front.

use std::f32::consts::PI;

use serde::{Deserialize, Serialize};

use crate::dsp::DjFilter;
use crate::fx::{Beat, Reverb};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColorFx {
    /// Low-pass to the left, high-pass to the right.
    #[default]
    Filter,
    /// Dub echo, ¾ beat: the knob sends to it, the side filters the repeats.
    Echo,
    /// Reverb send; the side darkens or thins the tail.
    Space,
    /// Noise over the track, both filtered by the knob.
    Noise,
    /// Bit and rate crusher with a gentle filter.
    Crush,
    /// Flanger played by hand: the knob sets the delay. Left: hollow
    /// (negative feedback), right: metallic.
    Jet,
    /// Loop roll: the further the knob, the shorter the loop (1 … 1/16
    /// beat); back at centre the track goes on as if never rolled. Run by
    /// the deck.
    Roll,
    /// Key up to the right, down to the left, up to an octave, at the same
    /// tempo. Run by the deck.
    Pitch,
}

/// Roll size for a knob turned `a` (0 … 1) with [`ColorFx::Roll`].
pub(crate) fn roll_size(a: f32) -> Option<f64> {
    const SIZES: [f64; 5] = [1.0, 0.5, 0.25, 0.125, 0.0625];
    if a.is_nan() || a < 0.05 {
        return None;
    }
    let i = ((a - 0.05) / 0.95 * SIZES.len() as f32).floor() as usize;
    Some(SIZES[i.min(SIZES.len() - 1)])
}

/// Below this the knob is at centre.
const DEAD: f32 = 0.01;
/// Longest echo (¾ beat at 30 BPM would be longer: it is clamped).
const ECHO_MAX_SECS: f32 = 2.5;
const JET_MAX_SECS: f32 = 0.012;
/// A ringing tail this quiet for this long is put to sleep.
const SILENT: f32 = 1e-5;
const QUIET_SECS: f32 = ECHO_MAX_SECS + 0.1;
/// Work in pieces this big (scratch buffers).
const CHUNK: usize = 256;

/// One-pole low-pass coefficient for `hz`.
fn pole(hz: f32, sr: f32) -> f32 {
    1.0 - (-2.0 * PI * hz.min(sr * 0.45) / sr).exp()
}

pub(crate) struct Color {
    kind: ColorFx,
    /// The track's own filter (Filter, Noise, Crush).
    filter: DjFilter,
    noise_filter: DjFilter,
    noise: Vec<f32>,
    rng: u32,
    echo: DubEcho,
    space: Space,
    jet: Jet,
    crush: Crush,
    /// |knob| at the end of the last block.
    amount: f32,
    /// Side of the last off-centre knob, -1 or 1, and how far it went
    /// lately: tails keep their colour after the knob is back.
    side: f32,
    hold: f32,
    last_knob: f32,
    sr: f32,
}

impl Color {
    /// Allocates: call off the audio thread.
    pub fn new(sr: f64) -> Self {
        let sr = sr as f32;
        Color {
            kind: ColorFx::Filter,
            filter: DjFilter::new(sr as f64),
            noise_filter: DjFilter::new(sr as f64),
            noise: vec![0.0; CHUNK * 2],
            rng: 0x2545_f491,
            echo: DubEcho::new(sr),
            space: Space::new(sr),
            jet: Jet::new(sr),
            crush: Crush::default(),
            amount: 0.0,
            side: 1.0,
            hold: 0.0,
            last_knob: 0.0,
            sr,
        }
    }

    /// Allocates: call only while the audio callback is locked out.
    pub fn set_sample_rate(&mut self, sr: f64) {
        if sr as f32 != self.sr {
            let kind = self.kind;
            *self = Color::new(sr);
            self.kind = kind;
        }
    }

    pub fn kind(&self) -> ColorFx {
        self.kind
    }

    pub fn set_resonance(&mut self, r: f32) {
        self.filter.set_resonance(r);
    }

    pub fn resonance(&self) -> f32 {
        self.filter.resonance()
    }

    /// Something is still sounding (a turned knob, a tail).
    pub fn busy(&self) -> bool {
        self.amount > 0.0 || self.echo.awake || self.space.awake || self.jet.awake
    }

    pub fn set_kind(&mut self, kind: ColorFx) {
        if kind != self.kind {
            // The track filters start clean next time they are used.
            self.filter.process(&mut [], 0.0);
            self.noise_filter.process(&mut [], 0.0);
            self.jet.awake = false;
            self.kind = kind;
        }
    }

    pub fn process(&mut self, out: &mut [f32], knob: f32, beat: Beat) {
        let knob = if knob.abs() < DEAD || !knob.is_finite() { 0.0 } else { knob.clamp(-1.0, 1.0) };
        for part in out.chunks_mut(CHUNK * 2) {
            self.process_part(part, knob, beat);
        }
    }

    fn process_part(&mut self, out: &mut [f32], knob: f32, beat: Beat) {
        let n = out.len() / 2;
        if n == 0 {
            return;
        }
        let (a0, a1) = (self.amount, knob.abs());
        self.amount = a1;
        if knob != 0.0 {
            self.side = knob.signum();
            self.last_knob = knob;
        }
        // Peak hold that lets go over two seconds.
        self.hold = a1.max(self.hold - n as f32 / (2.0 * self.sr));
        let sr = self.sr;
        let (side, hold) = (self.side, self.hold);

        match self.kind {
            ColorFx::Filter => self.filter.process(out, knob),
            ColorFx::Noise => {
                // The track a little filtered, the noise a lot.
                self.filter.process(out, knob * 0.6);
                if a0 > 0.0 || a1 > 0.0 {
                    let noise = &mut self.noise[..n * 2];
                    for (i, x) in noise.iter_mut().enumerate() {
                        let a = a0 + (a1 - a0) * (i / 2 + 1) as f32 / n as f32;
                        self.rng ^= self.rng << 13;
                        self.rng ^= self.rng >> 17;
                        self.rng ^= self.rng << 5;
                        let white = self.rng as f32 / u32::MAX as f32 * 2.0 - 1.0;
                        *x = white * 0.2 * a.powf(1.3);
                    }
                    // (Fading out: keep the colour it had.)
                    let k = if knob == 0.0 { self.last_knob } else { knob };
                    self.noise_filter.process(noise, if k < 0.0 { k * 0.75 } else { k * 0.9 });
                    for (x, y) in out.iter_mut().zip(noise.iter()) {
                        *x += y;
                    }
                } else {
                    self.noise_filter.process(&mut [], 0.0);
                }
            }
            ColorFx::Crush => {
                self.filter.process(out, knob * 0.5);
                if a0 > 0.0 || a1 > 0.0 {
                    self.crush.run(out, a0, a1);
                }
            }
            ColorFx::Jet => {
                if a0 > 0.0 || a1 > 0.0 || self.jet.awake {
                    self.jet.run(out, a0, a1, side, sr);
                }
            }
            ColorFx::Echo | ColorFx::Space | ColorFx::Roll | ColorFx::Pitch => {}
        }
        // Echo and space run while chosen, and after, until their tails die.
        let kind = self.kind;
        let send = |k: ColorFx| if kind == k { (a0, a1) } else { (0.0, 0.0) };
        let (e0, e1) = send(ColorFx::Echo);
        if e0 > 0.0 || e1 > 0.0 || self.echo.awake {
            self.echo.run(out, e0, e1, side, hold, beat, sr);
        }
        let (s0, s1) = send(ColorFx::Space);
        if s0 > 0.0 || s1 > 0.0 || self.space.awake {
            self.space.run(out, s0, s1, side, hold, sr);
        }
    }
}

/// Level for frame `i` of `n`, ramping from `a` to `b`.
#[inline]
fn ramp(a: f32, b: f32, i: usize, n: usize) -> f32 {
    a + (b - a) * (i + 1) as f32 / n as f32
}

/// Sleep bookkeeping for a ringing tail.
fn settle(awake: &mut bool, quiet: &mut usize, peak: f32, sending: bool, n: usize, sr: f32) {
    *quiet = if peak < SILENT && !sending { *quiet + n } else { 0 };
    if *quiet as f32 > QUIET_SECS * sr {
        *awake = false;
        *quiet = 0;
    }
}

// ------------------------------------------------------------------- echo --

struct DubEcho {
    buf: Vec<f32>,
    w: usize,
    delay: f32,
    glide: f32,
    lp: [f32; 2],
    hp: [f32; 2],
    awake: bool,
    quiet: usize,
}

impl DubEcho {
    fn new(sr: f32) -> Self {
        DubEcho {
            buf: vec![0.0; ((ECHO_MAX_SECS * sr) as usize + 4) * 2],
            w: 0,
            delay: 0.0,
            glide: 1.0 - (-1.0 / (0.08 * sr)).exp(),
            lp: [0.0; 2],
            hp: [0.0; 2],
            awake: false,
            quiet: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run(&mut self, out: &mut [f32], a0: f32, a1: f32, side: f32, hold: f32, beat: Beat, sr: f32) {
        if !self.awake {
            self.buf.fill(0.0);
            self.lp = [0.0; 2];
            self.hp = [0.0; 2];
            self.delay = 0.0;
            self.awake = true;
        }
        let cap = self.buf.len() / 2;
        let target = ((0.75 * beat.secs) as f32 * sr).clamp(1.0, (cap - 2) as f32);
        if self.delay == 0.0 {
            self.delay = target;
        }
        // The side darkens or thins the repeats, more the further it went.
        let (lp_hz, hp_hz) = if side < 0.0 { (7000.0 * 0.12f32.powf(hold), 90.0) } else { (9000.0, 90.0 * 25.0f32.powf(hold)) };
        let (lp_k, hp_k) = (pole(lp_hz, sr), pole(hp_hz, sr));
        let n = out.len() / 2;
        let mut peak = 0.0f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            self.delay += (target - self.delay) * self.glide;
            let a = ramp(a0, a1, i, n);
            let send = a.sqrt();
            let fb = 0.45 + 0.35 * a;
            for (c, x) in frame.iter_mut().enumerate() {
                let y = crate::fx::tap(&self.buf, self.w, self.delay, c);
                self.lp[c] += (y - self.lp[c]) * lp_k;
                self.hp[c] += (self.lp[c] - self.hp[c]) * hp_k;
                let wet = self.lp[c] - self.hp[c];
                self.buf[self.w * 2 + c] = send * *x + fb * wet;
                *x += 0.85 * wet;
                peak = peak.max(wet.abs());
            }
            self.w = (self.w + 1) % cap;
        }
        settle(&mut self.awake, &mut self.quiet, peak, a0 > 0.0 || a1 > 0.0, n, sr);
    }
}

// ------------------------------------------------------------------ space --

struct Space {
    reverb: Reverb,
    lp: [f32; 2],
    hp: [f32; 2],
    awake: bool,
    quiet: usize,
}

impl Space {
    fn new(sr: f32) -> Self {
        Space { reverb: Reverb::new(sr), lp: [0.0; 2], hp: [0.0; 2], awake: false, quiet: 0 }
    }

    fn run(&mut self, out: &mut [f32], a0: f32, a1: f32, side: f32, hold: f32, sr: f32) {
        if !self.awake {
            self.reverb.reset();
            self.lp = [0.0; 2];
            self.hp = [0.0; 2];
            self.awake = true;
        }
        let (lp_hz, hp_hz) = if side < 0.0 { (12000.0 * 0.08f32.powf(hold), 60.0) } else { (14000.0, 60.0 * 30.0f32.powf(hold)) };
        let (lp_k, hp_k) = (pole(lp_hz, sr), pole(hp_hz, sr));
        let n = out.len() / 2;
        let mut peak = 0.0f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let a = ramp(a0, a1, i, n);
            let input = (frame[0] + frame[1]) * 0.015 * a.sqrt();
            let y = self.reverb.tick(input, 0.88, 0.3);
            for (c, x) in frame.iter_mut().enumerate() {
                self.lp[c] += (y[c] - self.lp[c]) * lp_k;
                self.hp[c] += (self.lp[c] - self.hp[c]) * hp_k;
                let wet = self.lp[c] - self.hp[c];
                *x += 1.3 * wet;
                peak = peak.max(wet.abs());
            }
        }
        settle(&mut self.awake, &mut self.quiet, peak, a0 > 0.0 || a1 > 0.0, n, sr);
    }
}

// -------------------------------------------------------------------- jet --

struct Jet {
    buf: Vec<f32>,
    w: usize,
    /// Delay in frames, gliding after the knob.
    delay: f32,
    glide: f32,
    /// Wet amount, so that it fades out after the knob is back.
    mix: f32,
    awake: bool,
}

impl Jet {
    fn new(sr: f32) -> Self {
        Jet {
            buf: vec![0.0; ((JET_MAX_SECS * sr) as usize + 4) * 2],
            w: 0,
            delay: 0.0,
            glide: 1.0 - (-1.0 / (0.03 * sr)).exp(),
            mix: 0.0,
            awake: false,
        }
    }

    fn run(&mut self, out: &mut [f32], a0: f32, a1: f32, side: f32, sr: f32) {
        if !self.awake {
            self.buf.fill(0.0);
            self.mix = 0.0;
            self.awake = true;
        }
        let cap = self.buf.len() / 2;
        let n = out.len() / 2;
        let mix_k = 1.0 - (-1.0 / (0.01 * sr)).exp();
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let a = ramp(a0, a1, i, n);
            let target = (0.0002 + 0.0095 * a.powf(1.5)) * sr;
            if self.delay == 0.0 {
                self.delay = target;
            }
            self.delay += (target - self.delay) * self.glide;
            self.mix += ((a * 5.0).min(1.0) - self.mix) * mix_k;
            let fb = 0.65 * side * (a * 2.0).min(1.0);
            for (c, x) in frame.iter_mut().enumerate() {
                // The right side a touch later, for width.
                let y = crate::fx::tap(&self.buf, self.w, (self.delay * (1.0 + 0.08 * c as f32)).min((cap - 2) as f32), c);
                self.buf[self.w * 2 + c] = *x + fb * y;
                let wet = 0.5 * (*x + y) * (1.0 - 0.3 * fb.abs());
                *x += self.mix * (wet - *x);
            }
            self.w = (self.w + 1) % cap;
        }
        if a1 == 0.0 && self.mix < 1e-4 {
            self.awake = false;
            self.delay = 0.0;
        }
    }
}

// ------------------------------------------------------------------ crush --

#[derive(Default)]
struct Crush {
    held: [f32; 2],
    count: f32,
}

impl Crush {
    fn run(&mut self, out: &mut [f32], a0: f32, a1: f32) {
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let a = ramp(a0, a1, i, n);
            let hold = 1.0 + 15.0 * a * a;
            let levels = 2.0f32.powf(15.0 - 11.5 * a);
            self.count += 1.0;
            if self.count >= hold {
                self.count -= hold;
                for (h, &x) in self.held.iter_mut().zip(frame.iter()) {
                    let g = 1.0 + 2.0 * a;
                    let driven = (x * g).tanh() / g;
                    *h = (driven * levels).round() / levels;
                }
            }
            let mix = (a * 4.0).min(1.0);
            for (x, h) in frame.iter_mut().zip(self.held) {
                *x += mix * (h - *x);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48000.0;

    fn beat() -> Beat {
        Beat { secs: 0.5, pos: 0.0, step: 1.0 / (0.5 * SR) }
    }

    fn tone(n: usize, hz: f32) -> Vec<f32> {
        (0..n).flat_map(|i| {
            let x = 0.5 * (i as f32 * hz * 2.0 * PI / SR as f32).sin();
            [x, x]
        }).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    /// Run `knob` over blocks of `input`, return the output.
    fn run(c: &mut Color, input: &[f32], knob: impl Fn(usize) -> f32) -> Vec<f32> {
        let mut out = input.to_vec();
        for (b, block) in out.chunks_mut(512).enumerate() {
            c.process(block, knob(b), beat());
        }
        out
    }

    #[test]
    fn centre_is_bit_exact_for_every_kind() {
        let input = tone(48000, 440.0);
        for kind in [ColorFx::Filter, ColorFx::Echo, ColorFx::Space, ColorFx::Noise, ColorFx::Crush, ColorFx::Jet] {
            let mut c = Color::new(SR);
            c.set_kind(kind);
            assert_eq!(run(&mut c, &input, |_| 0.0), input, "{kind:?}");
        }
    }

    #[test]
    fn echo_and_space_ring_on_after_the_knob_is_back() {
        for kind in [ColorFx::Echo, ColorFx::Space] {
            let mut c = Color::new(SR);
            c.set_kind(kind);
            // A burst with the knob turned, then silence with it at centre.
            let mut input = tone(24000, 440.0);
            input.extend(vec![0.0; 48000 * 2]);
            let out = run(&mut c, &input, |b| if b < 47 { 0.8 } else { 0.0 });
            let tail = &out[48000..48000 + 24000];
            assert!(rms(tail) > 0.01, "{kind:?} tail {}", rms(tail));
            // …and goes to sleep once quiet.
            let silence = vec![0.0; 48000 * 2 * 8];
            let out = run(&mut c, &silence, |_| 0.0);
            assert!(out[out.len() - 1000..].iter().all(|&x| x == 0.0), "{kind:?} dies out");
            assert!(!c.echo.awake && !c.space.awake, "{kind:?} sleeps");
        }
    }

    #[test]
    fn noise_comes_in_with_the_knob_even_over_silence() {
        let mut c = Color::new(SR);
        c.set_kind(ColorFx::Noise);
        let silence = vec![0.0; 48000];
        let low = rms(&run(&mut c, &silence, |_| 0.2));
        let high = rms(&run(&mut c, &silence, |_| 0.9));
        assert!(low > 0.001 && high > low, "{low} {high}");
        let back = run(&mut c, &silence, |_| 0.0);
        assert!(back[2000..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn crush_and_jet_change_the_sound_and_let_go() {
        let input = tone(24000, 1000.0);
        for kind in [ColorFx::Crush, ColorFx::Jet] {
            let mut c = Color::new(SR);
            c.set_kind(kind);
            let out = run(&mut c, &input, |_| 0.9);
            let diff: Vec<f32> = out.iter().zip(&input).map(|(a, b)| a - b).collect();
            assert!(rms(&diff[4000..]) > 0.05, "{kind:?} audible: {}", rms(&diff[4000..]));
            assert!(out.iter().all(|x| x.abs() < 1.5), "{kind:?} stays sane");
            // Back to centre: clean again after a short fade.
            let out = run(&mut c, &input, |_| 0.0);
            assert_eq!(&out[12000..], &input[12000..], "{kind:?} bypassed");
        }
    }

    #[test]
    fn filter_is_the_old_filter() {
        let input = tone(24000, 200.0);
        let mut c = Color::new(SR);
        let mut f = DjFilter::new(SR);
        let mut want = input.clone();
        for block in want.chunks_mut(512) {
            f.process(block, 0.7);
        }
        assert_eq!(run(&mut c, &input, |_| 0.7), want);
    }
}
