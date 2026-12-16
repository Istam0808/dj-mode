//! Deck effects. Each deck has three slots; a slot runs one effect, and an
//! effect sits in at most one slot of a deck. Echo and reverb ring on after
//! they are switched off; the others fade in and out over a few
//! milliseconds. Brake and backspin act on the deck's transport and are run
//! by the deck itself. Lives on the audio thread: every buffer is allocated
//! up front.

use std::f32::consts::PI;

use serde::{Deserialize, Serialize};

pub const FX_SLOTS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FxKind {
    /// Params: strength, length in beats.
    Echo,
    /// Params: strength, room size 0–1.
    Reverb,
    /// Params: strength, sweep period in beats.
    Flanger,
    /// Params: strength, sweep period in beats.
    Phaser,
    /// Beat gate. Params: depth, step in beats.
    Cut,
    /// Distortion and bit crusher. Params: drive, crush 0–1.
    Crush,
    /// Slows the deck to a stop. Params: length in beats.
    Brake,
    /// Spins the deck backwards to a stop. Params: length in beats.
    Backspin,
    /// Gate on a pattern of sixteenths over a bar. Params: depth, pattern
    /// (index into [`GATE_PATTERNS`]).
    Gate,
    /// Echo bouncing left and right. Params: strength, length in beats.
    PingPong,
    /// Auto-wah sweeping in time. Params: strength, period in beats.
    Wah,
    /// Auto-pan in time. Params: strength, period in beats.
    Pan,
    /// Tape stop: slows the deck to a standstill while on, and spins it
    /// back up when switched off. Params: length in beats.
    Tape,
}

/// Gate patterns: sixteenths over one bar, `x` open.
pub const GATE_PATTERNS: [u16; 6] = [
    mask(b"x.x.x.x.x.x.x.x."),
    mask(b"xx.xx.xx.xx.xx.x"),
    mask(b"xxx.xxx.xxx.x.x."),
    mask(b"x..x..x..x..x.x."),
    mask(b"xx..xx..xxx.x.x."),
    mask(b"x...x...x.x.xxxx"),
];

const fn mask(p: &[u8; 16]) -> u16 {
    let mut m = 0;
    let mut i = 0;
    while i < 16 {
        if p[i] == b'x' {
            m |= 1 << (15 - i);
        }
        i += 1;
    }
    m
}

impl FxKind {
    /// Starting values of the two params.
    pub fn defaults(self) -> [f32; 2] {
        match self {
            FxKind::Echo => [0.5, 0.5],
            FxKind::Reverb => [0.5, 0.6],
            FxKind::Flanger | FxKind::Phaser => [0.6, 8.0],
            FxKind::Cut => [1.0, 0.25],
            FxKind::Crush => [0.5, 0.4],
            FxKind::Brake => [2.0, 0.0],
            FxKind::Backspin => [1.0, 0.0],
            FxKind::Gate => [1.0, 0.0],
            FxKind::PingPong => [0.5, 0.5],
            FxKind::Wah => [0.7, 2.0],
            FxKind::Pan => [0.8, 1.0],
            FxKind::Tape => [1.0, 0.0],
        }
    }

    /// Acts on the deck's playback rather than its sound.
    pub fn transport(self) -> bool {
        matches!(self, FxKind::Brake | FxKind::Backspin | FxKind::Tape)
    }

    fn clamp(self, index: usize, v: f32) -> f32 {
        if !v.is_finite() {
            return self.defaults()[index.min(1)];
        }
        let beats = |v: f32| v.clamp(1.0 / 32.0, 32.0);
        match (self, index) {
            (FxKind::Brake | FxKind::Backspin | FxKind::Tape, 0) => beats(v),
            (FxKind::Echo | FxKind::Flanger | FxKind::Phaser | FxKind::Cut | FxKind::PingPong | FxKind::Wah | FxKind::Pan, 1) => beats(v),
            (FxKind::Gate, 1) => v.round().clamp(0.0, (GATE_PATTERNS.len() - 1) as f32),
            _ => v.clamp(0.0, 1.0),
        }
    }

    /// Index of the effect's sound processor, if it has one.
    fn unit(self) -> Option<usize> {
        match self {
            FxKind::Echo => Some(0),
            FxKind::Reverb => Some(1),
            FxKind::Flanger => Some(2),
            FxKind::Phaser => Some(3),
            FxKind::Cut => Some(4),
            FxKind::Crush => Some(5),
            FxKind::Gate => Some(6),
            FxKind::PingPong => Some(7),
            FxKind::Wah => Some(8),
            FxKind::Pan => Some(9),
            FxKind::Brake | FxKind::Backspin | FxKind::Tape => None,
        }
    }
}

const UNITS: usize = 10;
/// Units that keep sounding after they are switched off.
const RINGS: [bool; UNITS] = [true, true, false, false, false, false, false, true, false, false];
/// Fade in and out of an effect.
const RAMP_SECS: f32 = 0.01;
/// A ringing effect this quiet for longer than its longest delay is put to
/// sleep. (Echo repeats have silent gaps between them.)
const SILENT: f32 = 1e-5;
const QUIET_SECS: f32 = ECHO_MAX_SECS + 0.1;

/// Tempo and beat position for one block of output.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Beat {
    /// Seconds per beat, as heard.
    pub secs: f64,
    /// Beat position at the start of the block…
    pub pos: f64,
    /// …and how far it moves per output sample.
    pub step: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Slot {
    pub kind: Option<FxKind>,
    pub on: bool,
    pub params: [f32; 2],
}

pub(crate) struct FxRack {
    pub slots: [Slot; FX_SLOTS],
    units: Units,
    /// How much each unit is in (0 off … 1 on), ramping toward its slot.
    level: [f32; UNITS],
    awake: [bool; UNITS],
    /// Frames each ringing unit has been quiet for.
    quiet: [usize; UNITS],
    /// Params a unit last had, so a tail keeps its colour after its slot
    /// is given another effect.
    last: [[f32; 2]; UNITS],
    sr: f32,
}

impl FxRack {
    /// Allocates: call off the audio thread.
    pub fn new(sr: f64) -> Self {
        FxRack {
            slots: [Slot::default(); FX_SLOTS],
            units: Units::new(sr as f32),
            level: [0.0; UNITS],
            awake: [false; UNITS],
            quiet: [0; UNITS],
            last: [[0.0; 2]; UNITS],
            sr: sr as f32,
        }
    }

    /// Allocates: call only while the audio callback is locked out.
    pub fn set_sample_rate(&mut self, sr: f64) {
        if sr as f32 != self.sr {
            self.units = Units::new(sr as f32);
            self.level = [0.0; UNITS];
            self.awake = [false; UNITS];
            self.quiet = [0; UNITS];
            self.sr = sr as f32;
        }
    }

    /// Put `kind` in `slot` with its default params; an effect already in
    /// another slot leaves it.
    pub fn set_kind(&mut self, slot: usize, kind: Option<FxKind>) {
        let Some(s) = self.slots.get(slot) else { return };
        if s.kind == kind {
            return;
        }
        if let Some(k) = kind {
            for (i, other) in self.slots.iter_mut().enumerate() {
                if i != slot && other.kind == Some(k) {
                    *other = Slot::default();
                }
            }
        }
        let s = &mut self.slots[slot];
        s.kind = kind;
        s.params = kind.map_or([0.0; 2], FxKind::defaults);
    }

    pub fn set_param(&mut self, slot: usize, index: usize, value: f32) {
        if let Some(s) = self.slots.get_mut(slot) {
            if let (Some(k), true) = (s.kind, index < 2) {
                s.params[index] = k.clamp(index, value);
            }
        }
    }

    /// Bit `i` set: slot `i` is on.
    pub fn on_bits(&self) -> u32 {
        self.slots.iter().enumerate().filter(|(_, s)| s.on).map(|(i, _)| 1 << i).sum()
    }

    /// Run the effects over a block of interleaved stereo, in slot order,
    /// then any tails still ringing from effects no longer in a slot.
    pub fn process(&mut self, out: &mut [f32], beat: Beat) {
        let n = out.len() / 2;
        if n == 0 {
            return;
        }
        let ramp = n as f32 / (RAMP_SECS * self.sr);
        let mut order = [0usize; UNITS];
        let mut count = 0;
        for s in &self.slots {
            if let Some(u) = s.kind.and_then(FxKind::unit) {
                order[count] = u;
                count += 1;
            }
        }
        for (u, &awake) in self.awake.iter().enumerate() {
            if awake && !order[..count].contains(&u) {
                order[count] = u;
                count += 1;
            }
        }
        for &u in &order[..count] {
            let slot = self.slots.iter().find(|s| s.kind.and_then(FxKind::unit) == Some(u));
            let on = slot.is_some_and(|s| s.on);
            if let Some(s) = slot {
                self.last[u] = s.params;
            }
            let l0 = self.level[u];
            let l1 = if on { (l0 + ramp).min(1.0) } else { (l0 - ramp).max(0.0) };
            self.level[u] = l1;
            if !self.awake[u] {
                if !on {
                    continue;
                }
                self.units.reset(u);
                self.awake[u] = true;
            }
            let peak = self.units.run(u, out, l0, l1, self.last[u], beat);
            self.quiet[u] = if peak < SILENT && l1 == 0.0 { self.quiet[u] + n } else { 0 };
            if !on && l1 == 0.0 && (!RINGS[u] || self.quiet[u] as f32 > QUIET_SECS * self.sr) {
                self.awake[u] = false;
                self.quiet[u] = 0;
            }
        }
    }
}

/// Fraction of the way through a cycle of `period` beats, at beat `pos`.
#[inline]
fn cycle(pos: f64, period: f32) -> f32 {
    (pos / period as f64).rem_euclid(1.0) as f32
}

/// Triangle wave, 0 → 1 → 0 over one cycle.
#[inline]
fn tri(phase: f32) -> f32 {
    1.0 - (2.0 * phase - 1.0).abs()
}

/// Read a stereo ring buffer `delay` frames behind `w`, interpolating.
#[inline]
pub(crate) fn tap(buf: &[f32], w: usize, delay: f32, c: usize) -> f32 {
    let cap = buf.len() / 2;
    let mut rp = w as f32 - delay;
    if rp < 0.0 {
        rp += cap as f32;
    }
    let i0 = (rp as usize) % cap;
    let i1 = (i0 + 1) % cap;
    let f = rp - rp.floor();
    buf[i0 * 2 + c] * (1.0 - f) + buf[i1 * 2 + c] * f
}

struct Units {
    echo: Echo,
    reverb: Reverb,
    flanger: Flanger,
    phaser: Phaser,
    cut: Cut,
    crush: Crush,
    gate: Cut,
    ping: PingPong,
    wah: Wah,
    pan: Pan,
    sr: f32,
}

impl Units {
    fn new(sr: f32) -> Self {
        Units {
            echo: Echo::new(sr),
            reverb: Reverb::new(sr),
            flanger: Flanger::new(sr),
            phaser: Phaser::default(),
            cut: Cut { g: 1.0 },
            crush: Crush::default(),
            gate: Cut { g: 1.0 },
            ping: PingPong::new(sr),
            wah: Wah::default(),
            pan: Pan::default(),
            sr,
        }
    }

    fn reset(&mut self, u: usize) {
        match u {
            0 => self.echo.reset(),
            1 => self.reverb.reset(),
            2 => self.flanger.reset(),
            3 => self.phaser = Phaser::default(),
            4 => self.cut = Cut { g: 1.0 },
            5 => self.crush = Crush::default(),
            6 => self.gate = Cut { g: 1.0 },
            7 => self.ping.reset(),
            8 => self.wah = Wah::default(),
            _ => self.pan = Pan::default(),
        }
    }

    /// Process `out`; the unit's level goes from `l0` to `l1` over the
    /// block. Returns the peak of what a ringing effect added.
    fn run(&mut self, u: usize, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat) -> f32 {
        let sr = self.sr;
        match u {
            0 => self.echo.run(out, l0, l1, p, beat, sr),
            1 => self.reverb.run(out, l0, l1, p),
            2 => self.flanger.run(out, l0, l1, p, beat, sr),
            3 => self.phaser.run(out, l0, l1, p, beat, sr),
            4 => self.cut.run(out, l0, l1, p, beat, sr),
            5 => self.crush.run(out, l0, l1, p),
            6 => self.gate.pattern(out, l0, l1, p, beat, sr),
            7 => self.ping.run(out, l0, l1, p, beat, sr),
            8 => self.wah.run(out, l0, l1, p, beat, sr),
            _ => self.pan.run(out, l0, l1, p, beat, sr),
        }
    }
}

/// Level for frame `i` of `n`, ramping from `l0` to `l1`.
#[inline]
fn level(l0: f32, l1: f32, i: usize, n: usize) -> f32 {
    l0 + (l1 - l0) * (i + 1) as f32 / n as f32
}

// ------------------------------------------------------------------ echo --

/// Longest echo, in seconds (2 beats at 60 BPM).
const ECHO_MAX_SECS: f32 = 2.5;

struct Echo {
    buf: Vec<f32>,
    w: usize,
    /// Current delay in frames, gliding to the target.
    delay: f32,
    glide: f32,
    /// Filters in the feedback path keep the repeats from getting muddy.
    lp: [f32; 2],
    hp: [f32; 2],
    lp_k: f32,
    hp_k: f32,
}

impl Echo {
    fn new(sr: f32) -> Self {
        let pole = |hz: f32| 1.0 - (-2.0 * PI * hz / sr).exp();
        Echo {
            buf: vec![0.0; ((ECHO_MAX_SECS * sr) as usize + 4) * 2],
            w: 0,
            delay: 0.0,
            glide: 1.0 - (-1.0 / (0.05 * sr)).exp(),
            lp: [0.0; 2],
            hp: [0.0; 2],
            lp_k: pole(6000.0),
            hp_k: pole(150.0),
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.lp = [0.0; 2];
        self.hp = [0.0; 2];
        self.delay = 0.0;
    }

    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let cap = self.buf.len() / 2;
        let target = ((p[1] as f64 * beat.secs) as f32 * sr).clamp(1.0, (cap - 2) as f32);
        if self.delay == 0.0 {
            self.delay = target;
        }
        let fb = 0.35 + 0.4 * p[0];
        let wet = 0.3 + 0.6 * p[0];
        let n = out.len() / 2;
        let mut peak = 0.0f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            self.delay += (target - self.delay) * self.glide;
            let lvl = level(l0, l1, i, n);
            for (c, x) in frame.iter_mut().enumerate() {
                let y = tap(&self.buf, self.w, self.delay, c);
                self.lp[c] += (y - self.lp[c]) * self.lp_k;
                self.hp[c] += (self.lp[c] - self.hp[c]) * self.hp_k;
                let filtered = self.lp[c] - self.hp[c];
                self.buf[self.w * 2 + c] = lvl * *x + fb * filtered;
                *x += wet * y;
                peak = peak.max(y.abs());
            }
            self.w = (self.w + 1) % cap;
        }
        peak
    }
}

// ---------------------------------------------------------------- reverb --

/// Comb and allpass lengths of the classic Schroeder–Moorer reverb, in
/// samples at 44.1 kHz; the right channel is spread a little longer.
const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Comb { buf: vec![0.0; len.max(1)], i: 0, store: 0.0 }
    }

    #[inline]
    fn run(&mut self, x: f32, fb: f32, damp: f32) -> f32 {
        let y = self.buf[self.i];
        self.store = y * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * fb;
        self.i = (self.i + 1) % self.buf.len();
        y
    }
}

struct Allpass {
    buf: Vec<f32>,
    i: usize,
}

impl Allpass {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

pub(crate) struct Reverb {
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<Allpass>; 2],
}

impl Reverb {
    pub(crate) fn new(sr: f32) -> Self {
        let scale = |n: usize| ((n as f32 * sr / 44100.0) as usize).max(1);
        let side = |extra: usize| {
            (
                COMBS.iter().map(|&n| Comb::new(scale(n + extra))).collect(),
                ALLPASSES.iter().map(|&n| Allpass { buf: vec![0.0; scale(n + extra)], i: 0 }).collect(),
            )
        };
        let (cl, al) = side(0);
        let (cr, ar) = side(SPREAD);
        Reverb { combs: [cl, cr], allpasses: [al, ar] }
    }

    pub(crate) fn reset(&mut self) {
        for c in self.combs.iter_mut().flatten() {
            c.buf.fill(0.0);
            c.store = 0.0;
        }
        for a in self.allpasses.iter_mut().flatten() {
            a.buf.fill(0.0);
        }
    }

    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2]) -> f32 {
        let fb = 0.7 + 0.28 * p[1];
        let damp = 0.25;
        let wet = 1.2 * p[0];
        let n = out.len() / 2;
        let mut peak = 0.0f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let input = (frame[0] + frame[1]) * 0.015 * level(l0, l1, i, n);
            let y = self.tick(input, fb, damp);
            for (x, y) in frame.iter_mut().zip(y) {
                *x += wet * y;
                peak = peak.max(y.abs());
            }
        }
        peak
    }

    /// One frame: mono in, the stereo tail out.
    #[inline]
    pub(crate) fn tick(&mut self, input: f32, fb: f32, damp: f32) -> [f32; 2] {
        let mut out = [0.0; 2];
        for (c, o) in out.iter_mut().enumerate() {
            let mut y: f32 = self.combs[c].iter_mut().map(|cb| cb.run(input, fb, damp)).sum();
            for a in &mut self.allpasses[c] {
                y = a.run(y);
            }
            *o = y;
        }
        out
    }
}

// --------------------------------------------------------------- flanger --

struct Flanger {
    buf: Vec<f32>,
    w: usize,
}

impl Flanger {
    fn new(sr: f32) -> Self {
        Flanger { buf: vec![0.0; ((0.012 * sr) as usize + 4) * 2], w: 0 }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
    }

    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let cap = self.buf.len() / 2;
        let s = p[0];
        let fb = 0.6 * s;
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let lvl = level(l0, l1, i, n);
            let ph = cycle(beat.pos + beat.step * i as f64, p[1]);
            for (c, x) in frame.iter_mut().enumerate() {
                // The right side sweeps a quarter cycle later, for width.
                let t = tri((ph + 0.25 * c as f32).fract());
                let d = (0.0003 + 0.0045 * t) * sr;
                let y = tap(&self.buf, self.w, d, c);
                self.buf[self.w * 2 + c] = *x + fb * y;
                let wet = (*x + s * y) / (1.0 + 0.5 * s);
                *x += lvl * (wet - *x);
            }
            self.w = (self.w + 1) % cap;
        }
        0.0
    }
}

// ---------------------------------------------------------------- phaser --

const STAGES: usize = 6;

#[derive(Default)]
struct Phaser {
    x1: [[f32; STAGES]; 2],
    y1: [[f32; STAGES]; 2],
    last: [f32; 2],
}

impl Phaser {
    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let s = p[0];
        let fb = 0.7 * s;
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let lvl = level(l0, l1, i, n);
            let ph = cycle(beat.pos + beat.step * i as f64, p[1]);
            for (c, x) in frame.iter_mut().enumerate() {
                let t = tri((ph + 0.25 * c as f32).fract());
                let hz = 250.0 * 16f32.powf(t);
                let k = (PI * hz / sr).min(1.5).tan();
                let a = (k - 1.0) / (k + 1.0);
                let mut v = *x + fb * self.last[c];
                for st in 0..STAGES {
                    let y = a * v + self.x1[c][st] - a * self.y1[c][st];
                    self.x1[c][st] = v;
                    self.y1[c][st] = y;
                    v = y;
                }
                self.last[c] = v;
                let wet = *x + s * (0.5 * (*x + v) - *x);
                *x += lvl * (wet - *x);
            }
        }
        0.0
    }
}

// ------------------------------------------------------------------- cut --

/// Beat gate: the sound drops out on the second half of every step.
struct Cut {
    g: f32,
}

impl Cut {
    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let k = 1.0 - (-1.0 / (0.0015 * sr)).exp();
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let open = cycle(beat.pos + beat.step * i as f64, p[1]) < 0.5;
            let target = if open { 1.0 } else { 1.0 - p[0] };
            self.g += (target - self.g) * k;
            let gain = 1.0 - level(l0, l1, i, n) * (1.0 - self.g);
            frame[0] *= gain;
            frame[1] *= gain;
        }
        0.0
    }
}

impl Cut {
    /// The pattern gate: step `i` of 16 per bar is open if its bit is set.
    fn pattern(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let k = 1.0 - (-1.0 / (0.0015 * sr)).exp();
        let mask = GATE_PATTERNS[(p[1] as usize).min(GATE_PATTERNS.len() - 1)];
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let step = ((beat.pos + beat.step * i as f64) * 4.0).floor().rem_euclid(16.0) as u32;
            let open = mask & (1 << (15 - step)) != 0;
            let target = if open { 1.0 } else { 1.0 - p[0] };
            self.g += (target - self.g) * k;
            let gain = 1.0 - level(l0, l1, i, n) * (1.0 - self.g);
            frame[0] *= gain;
            frame[1] *= gain;
        }
        0.0
    }
}

// ------------------------------------------------------------- ping pong --

/// Echo whose repeats alternate left and right: the input goes to the left
/// line, each line feeds the other.
struct PingPong {
    buf: Vec<f32>,
    w: usize,
    delay: f32,
    glide: f32,
    lp: [f32; 2],
    hp: [f32; 2],
    lp_k: f32,
    hp_k: f32,
}

impl PingPong {
    fn new(sr: f32) -> Self {
        PingPong {
            buf: vec![0.0; ((ECHO_MAX_SECS * sr) as usize + 4) * 2],
            w: 0,
            delay: 0.0,
            glide: 1.0 - (-1.0 / (0.05 * sr)).exp(),
            lp: [0.0; 2],
            hp: [0.0; 2],
            lp_k: 1.0 - (-2.0 * PI * 7000.0 / sr).exp(),
            hp_k: 1.0 - (-2.0 * PI * 150.0 / sr).exp(),
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.lp = [0.0; 2];
        self.hp = [0.0; 2];
        self.delay = 0.0;
    }

    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let cap = self.buf.len() / 2;
        let target = ((p[1] as f64 * beat.secs) as f32 * sr).clamp(1.0, (cap - 2) as f32);
        if self.delay == 0.0 {
            self.delay = target;
        }
        let fb = 0.25 + 0.35 * p[0];
        let wet = 0.35 + 0.6 * p[0];
        let n = out.len() / 2;
        let mut peak = 0.0f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            self.delay += (target - self.delay) * self.glide;
            let lvl = level(l0, l1, i, n);
            let y = [tap(&self.buf, self.w, self.delay, 0), tap(&self.buf, self.w, self.delay, 1)];
            let mut f = [0.0; 2];
            for c in 0..2 {
                self.lp[c] += (y[c] - self.lp[c]) * self.lp_k;
                self.hp[c] += (self.lp[c] - self.hp[c]) * self.hp_k;
                f[c] = self.lp[c] - self.hp[c];
            }
            let mono = 0.5 * (frame[0] + frame[1]);
            self.buf[self.w * 2] = lvl * mono + fb * f[1];
            self.buf[self.w * 2 + 1] = fb * f[0];
            frame[0] += wet * y[0];
            frame[1] += wet * y[1];
            peak = peak.max(y[0].abs()).max(y[1].abs());
            self.w = (self.w + 1) % cap;
        }
        peak
    }
}

// ------------------------------------------------------------------- wah --

/// A resonant band-pass swept up and down in time.
#[derive(Default)]
struct Wah {
    low: [f32; 2],
    band: [f32; 2],
}

impl Wah {
    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, sr: f32) -> f32 {
        let n = out.len() / 2;
        let damp = 0.35;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let lvl = level(l0, l1, i, n);
            let sweep = tri(cycle(beat.pos + beat.step * i as f64, p[1]));
            let hz = 350.0 * (2400.0f32 / 350.0).powf(sweep);
            let f = 2.0 * (PI * hz / sr).sin();
            for (c, x) in frame.iter_mut().enumerate() {
                // Chamberlin state-variable filter.
                let high = *x - self.low[c] - damp * self.band[c];
                self.band[c] += f * high;
                self.low[c] += f * self.band[c];
                let wet = *x * (1.0 - p[0]) + self.band[c] * 1.6 * p[0];
                *x += lvl * (wet - *x);
            }
        }
        0.0
    }
}

// ------------------------------------------------------------------- pan --

#[derive(Default)]
struct Pan;

impl Pan {
    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2], beat: Beat, _sr: f32) -> f32 {
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let lvl = level(l0, l1, i, n);
            let pan = p[0] * (2.0 * PI * cycle(beat.pos + beat.step * i as f64, p[1])).sin();
            let (gl, gr) = ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0));
            frame[0] *= 1.0 - lvl * (1.0 - gl);
            frame[1] *= 1.0 - lvl * (1.0 - gr);
        }
        0.0
    }
}

// ----------------------------------------------------------------- crush --

#[derive(Default)]
struct Crush {
    hold: [f32; 2],
    count: usize,
}

impl Crush {
    fn run(&mut self, out: &mut [f32], l0: f32, l1: f32, p: [f32; 2]) -> f32 {
        let drive = 1.0 + 15.0 * p[0] * p[0];
        let norm = 1.0 / drive.tanh();
        let bits = 16.0 - 12.0 * p[1];
        let step = 2f32.powf(1.0 - bits);
        let every = 1 + (15.0 * p[1] * p[1]) as usize;
        let n = out.len() / 2;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let lvl = level(l0, l1, i, n);
            let sample = self.count == 0;
            self.count = (self.count + 1) % every;
            for (c, x) in frame.iter_mut().enumerate() {
                if sample {
                    let y = (drive * *x).tanh() * norm;
                    self.hold[c] = (y / step).round() * step;
                }
                let wet = self.hold[c] * 0.85;
                *x += lvl * (wet - *x);
            }
        }
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48000.0;
    /// 120 BPM, standing still or playing.
    fn beat(pos: f64, playing: bool) -> Beat {
        Beat { secs: 0.5, pos, step: if playing { 1.0 / (0.5 * SR) } else { 0.0 } }
    }

    fn rack(kind: FxKind) -> FxRack {
        let mut r = FxRack::new(SR);
        r.set_kind(0, Some(kind));
        r.slots[0].on = true;
        r
    }

    /// Run `input` (mono, played on both sides) through the rack in
    /// 256-frame blocks; returns the left channel.
    fn render(r: &mut FxRack, input: impl Fn(usize) -> f32, frames: usize, from: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames);
        let mut buf = vec![0.0f32; 512];
        for b in (0..frames).step_by(256) {
            for (i, f) in buf.chunks_exact_mut(2).enumerate() {
                let s = input(from + b + i);
                f[0] = s;
                f[1] = s;
            }
            let pos = (from + b) as f64 / (0.5 * SR);
            r.process(&mut buf, beat(pos, true));
            out.extend(buf.chunks_exact(2).map(|f| f[0]));
        }
        out
    }

    fn noise(i: usize) -> f32 {
        let x = (i as u32).wrapping_mul(2654435761).rotate_left(13).wrapping_mul(2246822519);
        (x as f32 / u32::MAX as f32) * 1.6 - 0.8
    }

    #[test]
    fn echo_repeats_on_the_beat_and_rings_on() {
        let mut r = rack(FxKind::Echo);
        r.set_param(0, 1, 0.5); // a quarter of a second at 120 BPM
        render(&mut r, |_| 0.0, 2560, 0); // past the fade-in
        let out = render(&mut r, |i| if i == 0 { 1.0 } else { 0.0 }, 48000, 0);
        let at = |t: f64| out[(t * SR) as usize - 2..(t * SR) as usize + 3].iter().fold(0.0f32, |a, b| a.max(b.abs()));
        let (a, b, c) = (at(0.25), at(0.5), at(0.75));
        assert!(a > 0.3 && b > 0.05 && b < a && c < b, "{a} {b} {c}");
        assert!(at(0.375) < 1e-4, "nothing between repeats");
        // Switched off: no new sound goes in, but the repeats carry on.
        r.slots[0].on = false;
        let out = render(&mut r, |_| 0.5, 24000, 48000);
        assert!(out[(0.22 * SR) as usize..].iter().any(|s| (s - 0.5).abs() > 0.01), "tail rings on");
        let quiet = render(&mut r, |_| 0.0, 480000, 72000);
        assert!(quiet[quiet.len() - 4800..].iter().all(|s| s.abs() < 1e-4));
        assert!(!r.awake[0], "asleep once quiet");
    }

    #[test]
    fn reverb_tail_decays() {
        let mut r = rack(FxKind::Reverb);
        let out = render(&mut r, |i| if i < 480 { noise(i) } else { 0.0 }, 96000, 0);
        let energy = |a: usize, b: usize| out[a..b].iter().map(|s| s * s).sum::<f32>();
        let early = energy(4800, 14400);
        let late = energy(72000, 81600);
        assert!(early > 1e-3, "{early}");
        assert!(late < early * 0.2, "{early} {late}");
        assert!(out.iter().all(|s| s.is_finite() && s.abs() < 2.0));
    }

    #[test]
    fn cut_gates_on_the_beat() {
        let mut r = rack(FxKind::Cut);
        r.set_param(0, 1, 0.5); // half-beat steps: open for 125 ms, closed for 125 ms
        let out = render(&mut r, |_| 1.0, 24000, 0);
        let ms = |t: f64| out[(t / 1000.0 * SR) as usize];
        assert!(ms(60.0) > 0.99, "{}", ms(60.0));
        assert!(ms(200.0) < 0.01, "{}", ms(200.0));
        assert!(ms(310.0) > 0.99, "{}", ms(310.0));
    }

    #[test]
    fn gate_follows_its_pattern() {
        let mut r = rack(FxKind::Gate);
        r.set_param(0, 1, 3.0); // x..x..x..x..x.x.
        // A sixteenth at 120 BPM is 125 ms; sample the middle of each.
        let out = render(&mut r, |_| 1.0, 96000, 0);
        let open: String = (0..16).map(|s| if out[(s * 6000 + 3000) as usize] > 0.5 { 'x' } else { '.' }).collect();
        assert_eq!(open, "x..x..x..x..x.x.");
        r.set_param(0, 1, 99.0);
        assert_eq!(r.slots[0].params[1], 5.0, "clamped to the last pattern");
    }

    #[test]
    fn ping_pong_bounces_left_then_right() {
        let mut r = rack(FxKind::PingPong);
        r.set_param(0, 1, 0.5); // 0.25 s
        let mut buf = vec![0.0f32; 512];
        let (mut left, mut right) = (Vec::new(), Vec::new());
        // Fade in on silence first, then one click.
        for b in 0..200 {
            for (i, f) in buf.chunks_exact_mut(2).enumerate() {
                let s = if b == 10 && i == 0 { 1.0 } else { 0.0 };
                f[0] = s;
                f[1] = s;
            }
            r.process(&mut buf, beat(b as f64 * 256.0 / 24000.0, true));
            left.extend(buf.chunks_exact(2).map(|f| f[0].abs()));
            right.extend(buf.chunks_exact(2).map(|f| f[1].abs()));
        }
        let click = 2560;
        let at = |v: &[f32], t: f64| v[click + (t * SR) as usize - 3..click + (t * SR) as usize + 4].iter().fold(0.0f32, |a, &b| a.max(b));
        assert!(at(&left, 0.25) > 0.2 && at(&right, 0.25) < 0.01, "first repeat on the left");
        assert!(at(&right, 0.5) > 0.03 && at(&left, 0.5) < 0.01, "second on the right");
    }

    #[test]
    fn pan_moves_the_sound_from_side_to_side() {
        let mut r = rack(FxKind::Pan);
        r.set_param(0, 0, 1.0);
        r.set_param(0, 1, 1.0); // one beat: 0.5 s
        let mut buf = vec![0.5f32; 512];
        let mut sides = Vec::new();
        for b in 0..100 {
            buf.fill(0.5);
            r.process(&mut buf, beat(b as f64 * 256.0 / 24000.0, true));
            sides.push((buf[0], buf[1]));
        }
        // A quarter beat in: all right; three quarters: all left.
        let q = |beats: f64| sides[(beats * 24000.0 / 256.0).round() as usize];
        let (l, r1) = q(0.25);
        assert!(l < 0.05 && r1 > 0.45, "{l} {r1}");
        let (l, r2) = q(0.75);
        assert!(l > 0.45 && r2 < 0.05, "{l} {r2}");
    }

    #[test]
    fn effects_stay_stable_and_fade_out_to_bypass() {
        for kind in [FxKind::Echo, FxKind::Reverb, FxKind::Flanger, FxKind::Phaser, FxKind::Cut, FxKind::Crush, FxKind::Gate, FxKind::PingPong, FxKind::Wah, FxKind::Pan] {
            let mut r = rack(kind);
            r.set_param(0, 0, 1.0);
            let out = render(&mut r, noise, 48000, 0);
            assert!(out.iter().all(|s| s.is_finite() && s.abs() < 3.0), "{kind:?} blew up");
            r.slots[0].on = false;
            // After the fade (and, for echo and reverb, their tails), the
            // sound is untouched.
            render(&mut r, |_| 0.0, 480000, 48000);
            let out = render(&mut r, noise, 2560, 528000);
            for (i, s) in out.iter().enumerate() {
                assert!((s - noise(528000 + i)).abs() < 1e-4, "{kind:?} not bypassed");
            }
        }
    }

    #[test]
    fn switching_an_insert_effect_does_not_click() {
        // A sine through a gentle crusher switched on and off: no sample
        // jumps much further than the sine itself moves.
        let sine = |i: usize| (i as f32 * 2.0 * PI * 220.0 / SR as f32).sin() * 0.5;
        let mut r = rack(FxKind::Crush);
        r.set_param(0, 0, 0.0);
        r.set_param(0, 1, 0.0);
        r.slots[0].on = false;
        let mut out = render(&mut r, sine, 2560, 0);
        r.slots[0].on = true;
        out.extend(render(&mut r, sine, 2560, 2560));
        r.slots[0].on = false;
        out.extend(render(&mut r, sine, 2560, 5120));
        let max_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(max_step < 0.03, "{max_step}");
    }

    #[test]
    fn one_effect_per_deck() {
        let mut r = FxRack::new(SR);
        r.set_kind(0, Some(FxKind::Echo));
        r.slots[0].on = true;
        r.set_kind(2, Some(FxKind::Echo));
        assert_eq!(r.slots[0], Slot::default());
        assert_eq!(r.slots[2].kind, Some(FxKind::Echo));
        assert_eq!(r.slots[2].params, FxKind::Echo.defaults());
        r.set_param(2, 1, 1000.0);
        assert_eq!(r.slots[2].params[1], 32.0);
        r.set_param(2, 0, f32::NAN);
        assert_eq!(r.slots[2].params[0], FxKind::Echo.defaults()[0]);
    }
}
