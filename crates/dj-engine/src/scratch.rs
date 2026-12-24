//! Scratches a deck plays by itself: how the record moves and where the
//! fader is shut, in beats ([`Pattern`]), the ones built in, and the second
//! playhead that plays them over the running track ([`Voice`]).

use serde::{Deserialize, Serialize};

use crate::command::Censor;
use crate::keylock::read;
use crate::stems::Source;

pub const MAX_STROKES: usize = 64;
/// Stretches of shut fader in one pattern.
pub const MAX_CUTS: usize = 32;
/// Longest pattern, in beats.
pub const MAX_BEATS: f64 = 16.0;
/// Shortest stroke, in beats.
const MIN_STROKE: f64 = 1.0 / 64.0;
/// Farthest one stroke takes the record, in beats of it.
const MAX_TRAVEL: f64 = 4.0;
/// Fastest stroke: beats of record per beat, on average.
const MAX_SPEED: f64 = 8.0;
/// Sums and ratios of what people type (thirds of a beat) may miss a limit
/// by a rounding error.
const EPS: f64 = 1e-9;

/// How a stroke spreads its movement over its time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Curve {
    /// Speeds up and slows down, like a hand going back and forth.
    #[default]
    Smooth,
    Even,
    /// Fast at first.
    Early,
    /// Fast at the end.
    Late,
}

impl Curve {
    /// Share of the way done after share `x` of the time.
    #[inline]
    fn at(self, x: f64) -> f64 {
        match self {
            Curve::Smooth => x * x * (3.0 - 2.0 * x),
            Curve::Even => x,
            Curve::Early => 1.0 - (1.0 - x) * (1.0 - x),
            Curve::Late => x * x,
        }
    }
}

/// One movement of the record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stroke {
    pub beats: f64,
    /// Beats of record, negative: backwards; 0: held still.
    pub travel: f64,
    pub curve: Curve,
}

/// Why a pattern was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("no strokes")]
    Empty,
    /// Strokes, or stretches of shut fader.
    #[error("too many strokes or cuts")]
    TooMany,
    /// Too short, too far, or not a number.
    #[error("a stroke out of range")]
    BadStroke,
    #[error("longer than 16 beats")]
    TooLong,
    #[error("a stroke faster than 8 beats of record per beat")]
    TooFast,
}

/// A scratch, checked and ready to play. Held inline (about 3 KB), so the
/// audio thread copies it without allocating.
#[derive(Clone, Copy, Debug)]
pub struct Pattern {
    n: usize,
    strokes: [Stroke; MAX_STROKES],
    /// When each stroke starts, and how far the record is by then; the
    /// entry after the last stroke is the whole pattern.
    starts: [f64; MAX_STROKES + 1],
    sums: [f64; MAX_STROKES + 1],
    /// Stretches of shut fader, in order and apart.
    cuts: [[f64; 2]; MAX_CUTS],
    n_cuts: usize,
}

impl Pattern {
    /// `closed`: stretches of shut fader (from, to), in beats, in any order.
    pub fn new(strokes: &[Stroke], closed: &[[f64; 2]]) -> Result<Pattern, PatternError> {
        if strokes.is_empty() {
            return Err(PatternError::Empty);
        }
        if strokes.len() > MAX_STROKES {
            return Err(PatternError::TooMany);
        }
        let mut p = Pattern {
            n: strokes.len(),
            strokes: [Stroke::default(); MAX_STROKES],
            starts: [0.0; MAX_STROKES + 1],
            sums: [0.0; MAX_STROKES + 1],
            cuts: [[0.0; 2]; MAX_CUTS],
            n_cuts: 0,
        };
        for (i, s) in strokes.iter().enumerate() {
            if !s.beats.is_finite() || !s.travel.is_finite() || s.beats < MIN_STROKE - EPS || s.travel.abs() > MAX_TRAVEL + EPS {
                return Err(PatternError::BadStroke);
            }
            if s.travel.abs() > (MAX_SPEED + EPS) * s.beats {
                return Err(PatternError::TooFast);
            }
            p.strokes[i] = *s;
            p.starts[i + 1] = p.starts[i] + s.beats;
            p.sums[i + 1] = p.sums[i] + s.travel;
        }
        let len = p.starts[p.n];
        if len > MAX_BEATS + EPS {
            return Err(PatternError::TooLong);
        }
        if closed.iter().flatten().any(|x| !x.is_finite()) {
            return Err(PatternError::BadStroke);
        }
        let mut spans: Vec<[f64; 2]> = closed.iter().map(|c| [c[0].max(0.0), c[1].min(len)]).filter(|c| c[1] > c[0]).collect();
        spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for c in spans {
            match p.n_cuts.checked_sub(1).map(|k| &mut p.cuts[k]) {
                Some(last) if c[0] <= last[1] => last[1] = last[1].max(c[1]),
                _ if p.n_cuts == MAX_CUTS => return Err(PatternError::TooMany),
                _ => {
                    p.cuts[p.n_cuts] = c;
                    p.n_cuts += 1;
                }
            }
        }
        Ok(p)
    }

    /// Length in beats.
    pub fn beats(&self) -> f64 {
        self.starts[self.n]
    }

    /// Where the record is at `beat`, in beats of it from where it began.
    pub fn travel_at(&self, beat: f64) -> f64 {
        let k = self.starts[1..self.n].partition_point(|&s| s <= beat);
        self.travel_in(k, beat)
    }

    /// The fader is open at `beat`.
    pub fn open_at(&self, beat: f64) -> bool {
        let k = self.cuts[..self.n_cuts].partition_point(|c| c[1] <= beat);
        !self.shut_in(k, beat)
    }

    /// `travel_at`, when `beat` is known to be in stroke `k`.
    #[inline]
    fn travel_in(&self, k: usize, beat: f64) -> f64 {
        let s = &self.strokes[k];
        self.sums[k] + s.travel * s.curve.at(((beat - self.starts[k]) / s.beats).clamp(0.0, 1.0))
    }

    /// The fader is shut at `beat`, when cut `k` is the first not over yet.
    #[inline]
    fn shut_in(&self, k: usize, beat: f64) -> bool {
        k < self.n_cuts && beat >= self.cuts[k][0]
    }
}

/// A scratch that comes with the program.
pub struct BuiltIn {
    pub id: &'static str,
    pub name: &'static str,
    pub strokes: &'static [Stroke],
    pub closed: &'static [[f64; 2]],
}

const fn stroke(beats: f64, travel: f64, curve: Curve) -> Stroke {
    Stroke { beats, travel, curve }
}

/// Forward and back, half a beat each.
const BABY: &[Stroke] = &[stroke(0.5, 0.5, Curve::Smooth), stroke(0.5, -0.5, Curve::Smooth)];

/// The built-in scratches, in pad order. (Our own values, to be tuned by
/// ear.)
pub fn built_in() -> &'static [BuiltIn] {
    const S: Curve = Curve::Smooth;
    const FWD: Stroke = stroke(0.125, 0.125, S);
    const BACK: Stroke = stroke(0.125, -0.125, S);
    static ALL: [BuiltIn; 8] = [
        BuiltIn { id: "baby", name: "BABY", strokes: BABY, closed: &[] },
        BuiltIn {
            id: "chirp",
            name: "CHIRP",
            strokes: &[stroke(0.5, 0.5, Curve::Early), stroke(0.5, -0.5, Curve::Late)],
            closed: &[[0.36, 0.64]],
        },
        BuiltIn {
            id: "transformer",
            name: "TRANSFORMER",
            strokes: &[stroke(1.0, 1.0, Curve::Even), stroke(1.0, -1.0, Curve::Even)],
            closed: &[
                [0.125, 0.25],
                [0.375, 0.5],
                [0.625, 0.75],
                [0.875, 1.0],
                [1.125, 1.25],
                [1.375, 1.5],
                [1.625, 1.75],
                [1.875, 2.0],
            ],
        },
        BuiltIn { id: "flare", name: "FLARE", strokes: BABY, closed: &[[0.23, 0.27], [0.73, 0.77]] },
        BuiltIn {
            id: "crab",
            name: "CRAB",
            strokes: BABY,
            closed: &[[0.11, 0.14], [0.235, 0.265], [0.36, 0.39], [0.61, 0.64], [0.735, 0.765], [0.86, 0.89]],
        },
        BuiltIn { id: "tear", name: "TEAR", strokes: &[stroke(0.5, 0.5, S), stroke(0.25, -0.25, S), stroke(0.25, -0.25, S)], closed: &[] },
        BuiltIn { id: "scribble", name: "SCRIBBLE", strokes: &[FWD, BACK, FWD, BACK, FWD, BACK, FWD, BACK], closed: &[] },
        BuiltIn { id: "cut", name: "CUT", strokes: &[stroke(0.5, 0.5, Curve::Even), stroke(0.5, -0.5, S)], closed: &[[0.5, 1.0]] },
    ];
    &ALL
}

/// A scratch to play on a deck.
#[derive(Clone, Copy, Debug)]
pub struct ScratchRun {
    /// Whoever let go of it says so by this (see `DeckCmd::ScratchEnd`).
    pub id: u32,
    pub pattern: Pattern,
    /// The track stays audible underneath.
    pub over: bool,
    /// Start on the beat.
    pub quantize: bool,
}

// -------------------------------------------------------------- playing --

/// The fader's way from shut to open.
const GATE_SECS: f64 = 0.002;
/// Pressed up to this much after the beat (in beats) still counts as on it.
const LATE: f64 = 0.125;
/// Old heads that can fade out at once (pads pressed in quick succession).
const FADES: usize = 3;

/// What a scratch takes its time from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Clock {
    /// The deck it is on.
    Own,
    /// The playing deck heard loudest.
    Other,
    /// Nothing plays: the track's own tempo.
    Free,
}

/// The clocks there are this block: the beat it starts at and beats per
/// output frame.
pub(crate) struct Clocks {
    pub own: Option<(f64, f64)>,
    pub other: Option<(f64, f64)>,
    pub free: f64,
}

impl Clocks {
    fn best(&self) -> (Clock, Option<f64>, f64) {
        match (self.own, self.other) {
            (Some((beat, step)), _) => (Clock::Own, Some(beat), step),
            (None, Some((beat, step))) => (Clock::Other, Some(beat), step),
            (None, None) => (Clock::Free, None, self.free),
        }
    }

    fn step(&self, c: Clock) -> Option<f64> {
        match c {
            Clock::Own => self.own.map(|x| x.1),
            Clock::Other => self.other.map(|x| x.1),
            Clock::Free => Some(self.free),
        }
    }

    fn beat(&self, c: Clock) -> Option<f64> {
        match c {
            Clock::Own => self.own.map(|x| x.0),
            Clock::Other => self.other.map(|x| x.0),
            Clock::Free => None,
        }
    }
}

/// The deck's playhead as a block starts, in track frames.
pub(crate) struct Place {
    pub pos: f64,
    /// How far it moves per output frame.
    pub moving: f64,
    /// Track frames per output frame at the deck's natural speed.
    pub natural: f64,
}

/// What a block of the voice is read from, and what keeps it quiet.
pub(crate) struct Scene<'a> {
    pub src: &'a Source<'a>,
    /// The mix of parts until this block, if it has just changed.
    pub was: Option<Source<'a>>,
    pub track_sr: f64,
    pub out_sr: f64,
    /// Length of the track, in frames.
    pub end: f64,
    pub censor: Option<&'a Censor>,
    pub no_reverse: bool,
    /// Fade length, in frames.
    pub xf_len: usize,
    /// The deck itself stands still; and its last fade is over.
    pub stopped: bool,
    pub tail_over: bool,
}

/// A pattern being played.
struct Run {
    id: u32,
    pattern: Pattern,
    over: bool,
    /// Goes round until let go of.
    held: bool,
    clock: Clock,
    /// Beats per output frame.
    step: f64,
    /// Where the record is put down, and track frames per beat of travel.
    anchor: f64,
    per_beat: f64,
    /// Beats into the pattern, and the stroke and cut it is at.
    t: f64,
    stroke: usize,
    cut: usize,
    /// Just started or jumped: no last frame to tell the speed from.
    fresh: bool,
}

impl Run {
    /// Where the record is now, in track frames.
    #[inline]
    fn place(&mut self) -> f64 {
        let p = &self.pattern;
        while self.stroke + 1 < p.n && self.t >= p.starts[self.stroke + 1] {
            self.stroke += 1;
        }
        while self.cut < p.n_cuts && self.t >= p.cuts[self.cut][1] {
            self.cut += 1;
        }
        self.anchor + p.travel_in(self.stroke, self.t) * self.per_beat
    }

    /// Back to the start of the pattern; whether the record jumps there.
    fn again(&mut self) -> bool {
        self.t %= self.pattern.beats();
        (self.stroke, self.cut) = (0, 0);
        self.fresh = self.pattern.sums[self.pattern.n].abs() > 1e-6;
        self.fresh
    }
}

/// A pattern waiting for its beat.
struct Next {
    run: ScratchRun,
    held: bool,
    /// `None`: just pressed, the next block settles when and where it starts.
    clock: Option<Clock>,
    step: f64,
    /// Beats left; below zero: starts that far into the pattern.
    wait: f64,
    anchor: f64,
    /// The anchor is wherever the playhead is by then; how fast that moves.
    follow: Option<f64>,
    /// The anchor is that of the scratch it follows.
    same: bool,
    per_beat: f64,
}

/// A head let go of, fading out at its last speed.
#[derive(Clone, Copy, Default)]
struct Fading {
    pos: f64,
    v: f64,
    gate: f32,
    left: usize,
}

/// How far a scratch has got.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Progress {
    pub id: u32,
    pub over: bool,
    /// Beats into the pattern; `None`: waiting, the head is nowhere yet.
    pub beat: Option<f64>,
    /// The head, in track frames, and how far it moves per output frame.
    pub pos: f64,
    pub v: f64,
}

/// A deck's second playhead: plays a pattern while the deck itself runs on
/// untouched, only turned down. So there is nothing to put back afterwards.
pub(crate) struct Voice {
    run: Option<Run>,
    next: Option<Next>,
    /// The head in track frames, and how far it moved last.
    pos: f64,
    v: f64,
    /// Its fader, and the level of the track underneath.
    gate: f32,
    main: f32,
    out: [Fading; FADES],
}

impl Voice {
    pub fn new() -> Voice {
        Voice { run: None, next: None, pos: 0.0, v: 0.0, gate: 0.0, main: 1.0, out: [Fading::default(); FADES] }
    }

    /// Nothing to play, and the track is at full level.
    #[inline]
    pub fn idle(&self) -> bool {
        self.run.is_none() && self.next.is_none() && self.main == 1.0 && self.out.iter().all(|f| f.left == 0)
    }

    /// Another track: forget everything, with no fade (the old head must not
    /// read the new one).
    pub fn reset(&mut self) {
        self.run = None;
        self.next = None;
        (self.gate, self.main) = (0.0, 1.0);
        self.out = [Fading::default(); FADES];
    }

    pub fn play(&mut self, run: &ScratchRun) {
        self.next = Some(Next {
            run: *run,
            held: true,
            clock: None,
            step: 0.0,
            wait: 0.0,
            anchor: 0.0,
            follow: None,
            same: false,
            per_beat: 0.0,
        });
    }

    /// Goes, or will go, by the beat of the deck it is on.
    pub fn on_own_clock(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.clock == Clock::Own) || self.next.as_ref().is_some_and(|n| n.clock == Some(Clock::Own))
    }

    /// Run `id` is let go of: the pass it is in (or waits for) is the last.
    pub fn release(&mut self, id: u32) {
        if let Some(r) = self.run.as_mut().filter(|r| r.id == id) {
            r.held = false;
        }
        if let Some(n) = self.next.as_mut().filter(|n| n.run.id == id) {
            n.held = false;
        }
    }

    /// Stop now, with a short fade.
    pub fn stop(&mut self, xf_len: usize) {
        self.next = None;
        if self.run.take().is_some() {
            self.let_go(xf_len);
        }
    }

    /// The head fades out where it was going; the next one starts shut.
    fn let_go(&mut self, xf_len: usize) {
        if self.gate > 0.0 {
            // The place of the one nearest its end, if none is free.
            if let Some(f) = self.out.iter_mut().min_by_key(|f| f.left) {
                *f = Fading { pos: self.pos + self.v, v: self.v, gate: self.gate, left: xf_len };
            }
        }
        self.gate = 0.0;
    }

    /// Where the head and its anchors are, for a track played from disk.
    pub fn heads(&self) -> impl Iterator<Item = f64> + '_ {
        let run = self.run.iter().flat_map(|r| [self.pos, r.anchor]);
        run.chain(self.next.iter().map(|n| n.anchor))
    }

    /// As a block starts, before the deck moves on: keep to the clocks, and
    /// settle when and where a pattern just pressed starts. `ahead`: where the
    /// deck's playhead will be so many beats later, in track frames.
    pub fn settle(&mut self, clocks: &Clocks, place: &Place, ahead: impl Fn(f64) -> f64) {
        // (A clock that is gone: the last tempo goes on.)
        if let Some(r) = &mut self.run {
            r.step = clocks.step(r.clock).unwrap_or(r.step);
        }
        let Some(n) = &mut self.next else { return };
        if let Some(c) = n.clock {
            // It waits for a beat. The deck may have jumped meanwhile: then
            // for the one ahead of it now, on the sound that is there.
            n.step = clocks.step(c).unwrap_or(n.step);
            if let Some(beat) = clocks.beat(c) {
                n.wait = (beat + n.wait).round() - beat;
                if n.wait < -LATE {
                    n.wait += 1.0;
                }
                if c == Clock::Own && !n.same {
                    n.anchor = ahead(n.wait);
                }
            }
            if n.follow.is_some() {
                (n.anchor, n.follow) = (place.pos, Some(place.moving));
            }
            return;
        }
        let (clock, beat, step) = clocks.best();
        (n.clock, n.step, n.wait) = (Some(clock), step, 0.0);
        (n.anchor, n.follow) = (place.pos, Some(place.moving));
        // A beat of travel in a beat of time: the deck's natural speed.
        n.per_beat = place.natural / step;
        if let (true, Some(beat)) = (n.run.quantize, beat) {
            let frac = beat - beat.floor();
            n.wait = if frac <= LATE { -frac } else { 1.0 - frac };
            if clock == Clock::Own {
                (n.anchor, n.follow) = (ahead(n.wait), None);
            }
        }
        // Pressed during another scratch: the same sound is scratched on.
        if let Some(r) = &self.run {
            (n.anchor, n.follow, n.same) = (r.anchor, None, true);
            if r.clock == clock {
                n.per_beat = r.per_beat;
            }
        }
    }

    /// The pattern waiting starts, at frame `i` of the block.
    fn start(&mut self, i: usize, xf_len: usize) {
        self.let_go(xf_len);
        let Some(n) = self.next.take() else { return };
        self.run = Some(Run {
            id: n.run.id,
            over: n.run.over,
            held: n.held,
            clock: n.clock.unwrap_or(Clock::Free),
            step: n.step,
            anchor: n.anchor + n.follow.unwrap_or(0.0) * i as f64,
            per_beat: n.per_beat,
            t: (-n.wait).max(0.0) % n.run.pattern.beats(),
            pattern: n.run.pattern,
            stroke: 0,
            cut: 0,
            fresh: true,
        });
    }

    /// Mix a block over what the deck itself played.
    pub fn render(&mut self, out: &mut [f32], s: &Scene) {
        let base = s.track_sr / s.out_sr;
        let gate_step = (1.0 / (GATE_SECS * s.out_sr)) as f32;
        let main_step = 1.0 / s.xf_len as f32;
        let inv = 1.0 / (out.len() / 2).max(1) as f32;
        let sound = |p: f64, i: usize| {
            let (l, r) = read(s.src, p);
            let Some(was) = &s.was else { return (l, r) };
            let (k, (ol, or)) = ((i + 1) as f32 * inv, read(was, p));
            (ol + (l - ol) * k, or + (r - or) * k)
        };
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            if self.next.as_ref().is_some_and(|n| n.clock.is_some() && n.wait <= 0.0) {
                self.start(i, s.xf_len);
            } else if let Some(n) = &mut self.next {
                n.wait -= n.step;
            }

            let (mut l, mut r) = (0.0, 0.0);
            // The pass is over; and it goes round from another place.
            let (mut ended, mut jumped) = (false, false);
            let mut under = 1.0;
            if let Some(run) = &mut self.run {
                let p = run.place();
                let v = if std::mem::take(&mut run.fresh) {
                    run.anchor + run.pattern.travel_at(run.t + run.step) * run.per_beat - p
                } else {
                    p - self.pos
                };
                (self.pos, self.v) = (p, v);
                // A record held still makes no sound.
                let heard = !run.pattern.shut_in(run.cut, run.t)
                    && v.abs() > 0.01 * base
                    && (0.0..s.end).contains(&p)
                    && !(s.no_reverse && v < 0.0)
                    && !s.censor.is_some_and(|c| c.covers(p / s.track_sr));
                self.gate = if heard { (self.gate + gate_step).min(1.0) } else { (self.gate - gate_step).max(0.0) };
                if self.gate > 0.0 {
                    let (a, b) = sound(p, i);
                    (l, r) = (a * self.gate, b * self.gate);
                }
                if !run.over {
                    under = 0.0;
                }
                run.t += run.step;
                if run.t >= run.pattern.beats() {
                    ended = !run.held;
                    jumped = run.held && run.again();
                }
            }
            for f in self.out.iter_mut().filter(|f| f.left > 0) {
                let g = f.gate * f.left as f32 * main_step;
                let (a, b) = sound(f.pos, i);
                l += a * g;
                r += b * g;
                f.pos += f.v;
                f.left -= 1;
            }
            if under < self.main {
                self.main = (self.main - main_step).max(0.0);
            } else if under > self.main && !s.stopped {
                self.main = (self.main + main_step).min(1.0);
            }
            frame[0] = frame[0] * self.main + l;
            frame[1] = frame[1] * self.main + r;
            if ended || jumped {
                self.let_go(s.xf_len);
            }
            if ended {
                self.run = None;
            }
        }
        // A deck that was stopped stays down till its own fade is over (or
        // the track would peep out), then there is nothing left to fade.
        if s.stopped && s.tail_over && self.run.as_ref().is_none_or(|r| r.over) {
            self.main = 1.0;
        }
    }

    /// For the window: the scratch playing, or else the one waiting.
    pub fn state(&self) -> Option<Progress> {
        let run = self.run.as_ref().map(|r| Progress { id: r.id, over: r.over, beat: Some(r.t), pos: self.pos, v: self.v });
        run.or_else(|| self.next.as_ref().map(|n| Progress { id: n.run.id, over: n.run.over, beat: None, pos: self.pos, v: 0.0 }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn even(beats: f64, travel: f64) -> Stroke {
        Stroke { beats, travel, curve: Curve::Even }
    }

    #[test]
    fn strokes_out_of_reach_are_refused() {
        let refused = |s: &[Stroke]| Pattern::new(s, &[]).err();
        assert_eq!(refused(&[]), Some(PatternError::Empty));
        assert_eq!(refused(&[even(0.1, 0.0); 65]), Some(PatternError::TooMany));
        assert_eq!(refused(&[even(0.1, 0.0); 64]), None);
        assert_eq!(refused(&[even(16.0, 4.0)]), None);
        assert_eq!(refused(&[even(8.0, 1.0), even(8.0, -1.0), even(1.0 / 64.0, 0.0)]), Some(PatternError::TooLong));
        assert_eq!(refused(&[even(17.0, 1.0)]), Some(PatternError::TooLong));
        assert_eq!(refused(&[even(1.0 / 64.0, 0.125)]), None);
        assert_eq!(refused(&[even(1.0 / 65.0, 0.0)]), Some(PatternError::BadStroke));
        assert_eq!(refused(&[even(0.0, 0.0)]), Some(PatternError::BadStroke));
        assert_eq!(refused(&[even(-1.0, 0.5)]), Some(PatternError::BadStroke));
        assert_eq!(refused(&[even(4.0, -4.1)]), Some(PatternError::BadStroke));
        for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(refused(&[even(x, 0.5)]), Some(PatternError::BadStroke));
            assert_eq!(refused(&[even(0.5, x)]), Some(PatternError::BadStroke));
            assert!(Pattern::new(&[even(1.0, 1.0)], &[[0.1, x]]).is_err());
        }
        assert_eq!(refused(&[even(0.25, 2.0)]), None);
        assert_eq!(refused(&[even(0.25, -2.01)]), Some(PatternError::TooFast));
        // 48 thirds of a beat are 16 beats, whatever the sum rounds to.
        assert_eq!(refused(&[even(1.0 / 3.0, 0.1); 48]), None);
    }

    #[test]
    fn cuts_are_put_in_order_and_joined() {
        let cuts = |closed: &[[f64; 2]]| Pattern::new(&[even(2.0, 1.0)], closed).map(|p| p.cuts[..p.n_cuts].to_vec());
        assert_eq!(cuts(&[[1.5, 9.0], [0.5, 0.75], [-1.0, 0.25], [0.7, 1.0], [1.0, 1.1], [1.2, 1.2], [1.4, 1.3], [3.0, 4.0]]),
            Ok(vec![[0.0, 0.25], [0.5, 1.1], [1.5, 2.0]]));
        let many: Vec<[f64; 2]> = (0..33).map(|i| [i as f64 * 0.05, i as f64 * 0.05 + 0.01]).collect();
        assert_eq!(cuts(&many[..32]).map(|c| c.len()), Ok(32));
        assert_eq!(cuts(&many), Err(PatternError::TooMany));

        let p = Pattern::new(&[even(2.0, 1.0)], &[[0.5, 1.0], [1.5, 2.0]]).unwrap();
        for (beat, open) in [(0.0, true), (0.499, true), (0.5, false), (0.999, false), (1.0, true), (1.6, false)] {
            assert_eq!(p.open_at(beat), open, "at {beat}");
        }
    }

    #[test]
    fn the_record_moves_along_its_curves() {
        let quarter = |curve| Pattern::new(&[Stroke { beats: 1.0, travel: 1.0, curve }], &[]).unwrap().travel_at(0.25);
        assert_eq!(quarter(Curve::Smooth), 0.15625);
        assert_eq!(quarter(Curve::Even), 0.25);
        assert_eq!(quarter(Curve::Early), 0.4375);
        assert_eq!(quarter(Curve::Late), 0.0625);

        let p = Pattern::new(&[even(0.5, 1.0), even(0.25, 0.0), even(0.5, -1.5)], &[]).unwrap();
        assert_eq!(p.beats(), 1.25);
        for (beat, travel) in [(-1.0, 0.0), (0.0, 0.0), (0.25, 0.5), (0.5, 1.0), (0.6, 1.0), (0.75, 1.0), (1.0, 0.25), (1.25, -0.5), (9.0, -0.5)] {
            assert!((p.travel_at(beat) - travel).abs() < 1e-12, "at {beat}: {}", p.travel_at(beat));
        }
        assert!(std::mem::size_of::<Pattern>() < 3500, "{}", std::mem::size_of::<Pattern>());
    }

    #[test]
    fn the_built_in_scratches_end_where_they_began() {
        let all = built_in();
        let ids: Vec<&str> = all.iter().map(|b| b.id).collect();
        assert_eq!(ids, ["baby", "chirp", "transformer", "flare", "crab", "tear", "scribble", "cut"]);
        for b in all {
            let p = Pattern::new(b.strokes, b.closed).unwrap();
            assert_eq!(p.travel_at(p.beats()), 0.0, "{}", b.id);
            assert_eq!(p.n_cuts, b.closed.len(), "{}: no cut runs into another", b.id);
            assert_eq!(p.beats().fract(), 0.0, "{}: whole beats", b.id);
        }
    }

    #[test]
    fn strokes_are_stored_in_plain_words() {
        let s = Stroke { beats: 0.5, travel: -0.25, curve: Curve::Early };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, r#"{"beats":0.5,"travel":-0.25,"curve":"early"}"#);
        assert_eq!(serde_json::from_str::<Stroke>(&json).unwrap(), s);
        assert_eq!(serde_json::from_str::<Stroke>(r#"{"beats":1}"#).unwrap(), Stroke { beats: 1.0, ..Stroke::default() });
    }
}
