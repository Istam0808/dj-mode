//! The built-in sampler bank: DJ effect sounds synthesised at start-up, so
//! there are no sample files to ship (or license).

use std::f32::consts::{PI, TAU};

use crate::sampler::{PadSettings, SampleMode, Trigger};
use crate::track::Track;

const SR: f32 = 48000.0;
/// Peak level the sounds are normalised to (−3 dBFS).
const PEAK: f32 = 0.7;

pub struct Sound {
    pub name: &'static str,
    pub track: Track,
    pub settings: PadSettings,
}

/// The eight built-in sounds, in pad order.
pub fn builtin() -> Vec<Sound> {
    let one_shot = PadSettings { mode: SampleMode::Drop, trigger: Trigger::Stutter, volume: 1.0, bpm: None };
    [
        ("HORN", horn()),
        ("SIREN", siren()),
        ("LASER", laser()),
        ("RISER", riser()),
        ("IMPACT", impact()),
        ("KICK", kick()),
        ("CLAP", clap()),
        ("ROLL", roll()),
    ]
    .into_iter()
    .map(|(name, mut samples)| {
        normalize(&mut samples);
        Sound { name, track: Track::new(SR as u32, samples), settings: one_shot }
    })
    .collect()
}

// ------------------------------------------------------------ helpers --

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Chamberlin state-variable filter; returns (low, band, high).
#[derive(Default)]
struct Svf {
    low: f32,
    band: f32,
}

impl Svf {
    fn run(&mut self, x: f32, hz: f32, q: f32) -> (f32, f32, f32) {
        let f = 2.0 * (PI * hz.min(7000.0) / SR).sin();
        self.low += f * self.band;
        let high = x - self.low - self.band / q;
        self.band += f * high;
        (self.low, self.band, high)
    }
}

/// One-pole low-pass.
#[derive(Default)]
struct OnePole(f32);

impl OnePole {
    fn lp(&mut self, x: f32, hz: f32) -> f32 {
        let a = 1.0 - (-TAU * hz / SR).exp();
        self.0 += a * (x - self.0);
        self.0
    }
    fn hp(&mut self, x: f32, hz: f32) -> f32 {
        x - self.lp(x, hz)
    }
}

/// Band-limited sawtooth (polyBLEP).
#[derive(Default)]
struct Saw(f32);

impl Saw {
    fn next(&mut self, hz: f32) -> f32 {
        let dt = hz / SR;
        let t = self.0;
        let blep = if t < dt {
            let t = t / dt;
            t + t - t * t - 1.0
        } else if t > 1.0 - dt {
            let t = (t - 1.0) / dt;
            t * t + t + t + 1.0
        } else {
            0.0
        };
        self.0 = (t + dt).fract();
        2.0 * t - 1.0 - blep
    }
}

/// Sine oscillator with a running phase (for sweeps).
#[derive(Default)]
struct Osc(f32);

impl Osc {
    fn next(&mut self, hz: f32) -> f32 {
        let s = (self.0 * TAU).sin();
        self.0 = (self.0 + hz / SR).fract();
        s
    }
}

fn frames(secs: f32) -> usize {
    (secs * SR) as usize
}

fn stereo(n: usize, mut f: impl FnMut(usize, f32) -> (f32, f32)) -> Vec<f32> {
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let (l, r) = f(i, i as f32 / SR);
        out.push(l);
        out.push(r);
    }
    out
}

fn normalize(s: &mut [f32]) {
    let peak = s.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak > 0.0 {
        let g = PEAK / peak;
        s.iter_mut().for_each(|x| *x *= g);
    }
    // Short fades at both ends, so a cut never clicks.
    let n = s.len() / 2;
    let fade = frames(0.002).min(n / 2);
    for i in 0..fade {
        let g = i as f32 / fade as f32;
        for k in [i * 2, i * 2 + 1, (n - 1 - i) * 2, (n - 1 - i) * 2 + 1] {
            s[k] *= g;
        }
    }
}

/// Attack / release envelope of a note from `start` lasting `len` seconds.
fn gate(t: f32, start: f32, len: f32, attack: f32, release: f32) -> f32 {
    let x = t - start;
    if x < 0.0 || x > len + release {
        0.0
    } else if x < attack {
        x / attack
    } else if x < len {
        1.0
    } else {
        1.0 - (x - len) / release
    }
}

// ------------------------------------------------------------- sounds --

/// Air horn: three short blasts and a long one, a brassy triad.
fn horn() -> Vec<f32> {
    const BLASTS: [(f32, f32); 4] = [(0.0, 0.12), (0.18, 0.12), (0.36, 0.12), (0.54, 0.8)];
    const NOTES: [f32; 3] = [370.0, 466.2, 554.4];
    let mut saws: Vec<Saw> = (0..NOTES.len() * 2).map(|_| Saw::default()).collect();
    let (mut lp, mut hp) = ([OnePole::default(), OnePole::default()], [OnePole::default(), OnePole::default()]);
    stereo(frames(1.45), |_, t| {
        let (env, since) = BLASTS
            .iter()
            .map(|&(s, l)| (gate(t, s, l, 0.006, 0.04), t - s))
            .fold((0.0, 0.0), |a, b| if b.0 > a.0 { b } else { a });
        if env == 0.0 {
            return (0.0, 0.0);
        }
        // Each blast scoops up into pitch, with a little vibrato.
        let bend = (1.0 - 0.06 * (-since / 0.02).exp()) * (1.0 + 0.003 * (TAU * 6.0 * t).sin());
        let mut ch = [0.0f32; 2];
        for (k, saw) in saws.iter_mut().enumerate() {
            let detune = if k % 2 == 0 { 0.9965 } else { 1.0035 };
            ch[k % 2] += saw.next(NOTES[k / 2] * bend * detune);
        }
        let mut out = [0.0; 2];
        for c in 0..2 {
            let x = (ch[c] / 3.0 * 2.5).tanh();
            out[c] = hp[c].hp(lp[c].lp(x, 3500.0), 150.0) * env;
        }
        (out[0], out[1])
    })
}

/// Dub siren: rising sweeps on a square-ish tone, with an echo.
fn siren() -> Vec<f32> {
    let len = 2.6;
    let mut osc = Osc::default();
    let delay = frames(0.27);
    let mut echo = vec![0.0f32; delay];
    let mut w = 0;
    stereo(frames(len), |_, t| {
        let sweep = (t / 0.22).fract();
        let hz = 520.0 * 2f32.powf(1.1 * sweep);
        let env = gate(t, 0.0, len - 0.45, 0.01, 0.3);
        let dry = (osc.next(hz) * 3.0).tanh() * env * 0.6;
        let wet = echo[w];
        echo[w] = dry + wet * 0.4;
        w = (w + 1) % delay;
        (dry + wet * 0.3, dry * 0.8 + wet * 0.6)
    })
}

/// Three laser zaps: fast falling pitch, left, right, centre.
fn laser() -> Vec<f32> {
    let starts = [0.0f32, 0.28, 0.56];
    let pans = [(1.0f32, 0.3f32), (0.3, 1.0), (0.8, 0.8)];
    let mut osc = [Osc::default(), Osc::default(), Osc::default()];
    stereo(frames(0.9), |_, t| {
        let mut out = (0.0, 0.0);
        for (k, &s) in starts.iter().enumerate() {
            let x = t - s;
            if !(0.0..0.26).contains(&x) {
                continue;
            }
            let hz = 180.0 + 2600.0 * (-x / 0.05).exp();
            let v = (osc[k].next(hz) * 5.0).tanh() * (-x / 0.09).exp();
            out.0 += v * pans[k].0;
            out.1 += v * pans[k].1;
        }
        out
    })
}

/// Noise riser: a band of noise and a tone sweeping up over two bars.
fn riser() -> Vec<f32> {
    let len = 4.0;
    let (mut nl, mut nr) = (Noise(0x1234_5678), Noise(0x8765_4321));
    let (mut fl, mut fr) = (Svf::default(), Svf::default());
    let mut tone = Osc::default();
    stereo(frames(len), |_, t| {
        let x = t / len;
        let hz = 250.0 * (6000.0f32 / 250.0).powf(x);
        let q = 2.0 + 4.0 * x;
        let s = tone.next(120.0 * 2f32.powf(4.0 * x)) * 0.25;
        let env = x * x;
        let l = fl.run(nl.next(), hz, q).1 + s;
        let r = fr.run(nr.next(), hz * 1.02, q).1 + s;
        (l * env, r * env)
    })
}

/// Impact: a deep boom under a falling crash.
fn impact() -> Vec<f32> {
    let mut boom = Osc::default();
    let (mut nl, mut nr) = (Noise(0x0bad_cafe), Noise(0x00c0_ffee));
    let (mut fl, mut fr) = (OnePole::default(), OnePole::default());
    stereo(frames(2.4), |_, t| {
        let b = (boom.next(32.0 + 70.0 * (-t / 0.12).exp()) * 1.5).tanh() * (-t / 0.9).exp();
        let cut = 600.0 + 9000.0 * (-t / 0.25).exp();
        let crash = (-t / 0.6).exp() * 0.5;
        (b + fl.lp(nl.next(), cut) * crash, b + fr.lp(nr.next(), cut) * crash)
    })
}

fn kick() -> Vec<f32> {
    let mut osc = Osc::default();
    let mut noise = Noise(0x2468_ace0);
    stereo(frames(0.5), |_, t| {
        let body = osc.next(48.0 + 140.0 * (-t / 0.035).exp()) * (-t / 0.16).exp();
        let click = noise.next() * (-t / 0.002).exp() * 0.3;
        let v = ((body + click) * 1.6).tanh();
        (v, v)
    })
}

fn clap() -> Vec<f32> {
    let (mut nl, mut nr) = (Noise(0x1357_9bdf), Noise(0x0246_8ace));
    let (mut fl, mut fr) = (Svf::default(), Svf::default());
    stereo(frames(0.5), |_, t| {
        let burst = |at: f32, tau: f32| if t >= at { (-(t - at) / tau).exp() } else { 0.0 };
        let env = burst(0.0, 0.004) + burst(0.011, 0.004) + burst(0.023, 0.004) + 0.7 * burst(0.031, 0.09);
        (fl.run(nl.next(), 1300.0, 0.7).1 * env, fr.run(nr.next(), 1250.0, 0.7).1 * env)
    })
}

/// Snare roll building over two bars at 128 BPM: eighths, sixteenths, then
/// thirty-seconds, louder and higher as it goes.
fn roll() -> Vec<f32> {
    let beat = 60.0 / 128.0;
    let len = 8.0 * beat;
    let mut hits = Vec::new();
    let mut b = 0.0f32;
    while b < 8.0 - 1e-4 {
        hits.push(b * beat);
        b += if b < 4.0 { 0.5 } else if b < 6.0 { 0.25 } else { 0.125 };
    }
    let n = frames(len);
    let mut out = vec![0.0f32; n * 2];
    let mut noise = Noise(0x5eed_1234);
    for &at in &hits {
        let x = at / len;
        let vel = 0.35 + 0.65 * x;
        let hz = 190.0 + 110.0 * x;
        let start = frames(at);
        let mut osc = Osc::default();
        let mut hp = OnePole::default();
        for i in start..(start + frames(0.25)).min(n) {
            let dt = (i - start) as f32 / SR;
            let tone = osc.next(hz) * (-dt / 0.05).exp() * 0.5;
            let snare = hp.hp(noise.next(), 1500.0) * (-dt / 0.07).exp();
            let v = (tone + snare) * vel;
            out[i * 2] += v;
            out[i * 2 + 1] += v;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_sounds_are_sound() {
        let sounds = builtin();
        assert_eq!(sounds.len(), crate::SAMPLER_PADS);
        for s in &sounds {
            let t = &s.track;
            assert!(t.samples.iter().all(|x| x.is_finite()), "{}", s.name);
            let peak = t.samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!((peak - PEAK).abs() < 0.02, "{} peaks at {peak}", s.name);
            assert!((0.3..5.0).contains(&t.duration()), "{}", s.name);
            // Silent at both ends (no clicks), with energy in between.
            assert_eq!(t.samples[0], 0.0, "{}", s.name);
            assert_eq!(t.samples[t.samples.len() - 1], 0.0, "{}", s.name);
            let rms = (t.samples.iter().map(|x| x * x).sum::<f32>() / t.samples.len() as f32).sqrt();
            assert!(rms > 0.03, "{} rms {rms}", s.name);
        }
    }
}
