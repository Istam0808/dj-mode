//! One deck: transport, cues, loops, scratching and its mixer channel strip.
//! Lives on the audio thread; never allocates or frees.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use crate::command::{Censor, DeckCmd, XfAssign};
use crate::color::{roll_size, Color, ColorFx};
use crate::dsp::{db_to_gain, eq_knob_gain, IsolatorEq};
use crate::keylock::{self, read, KeyLock};
use crate::fx::{Beat, FxKind, FxRack, FX_SLOTS};
use crate::metronome::Metronome;
use crate::scratch::{Clocks, Place, Scene, ScratchRun, Voice};
use crate::status::DeckStatus;
use crate::stems::{self, Gains, Source, Stems};
use crate::timecode::TimecodeMode;
use crate::track::{Beatgrid, Track};
use crate::command::CuePoint;
use crate::{HOT_CUES, SAVED_LOOPS, SLICES};

/// Fade length for jumps, loop wraps, play and pause (declicking).
const XFADE_SECS: f64 = 0.004;
/// How quickly the playhead chases the platter while scratching.
const SCRATCH_CHASE_SECS: f64 = 0.025;
const SCRATCH_SMOOTH_SECS: f64 = 0.003;
/// Fallback beat length when a track has no grid yet (120 BPM).
const DEFAULT_BEAT: f64 = 0.5;
/// Crossfade when the sound source changes: key lock switched on or off,
/// or a jump while key lock is playing.
const SOURCE_XFADE_SECS: f64 = 0.012;
/// How quickly the sound goes as the record turns backwards, with
/// "no reverse" on.
const REVERSE_FADE_SECS: f64 = 0.002;
/// The deck under an absolute needle: further off than this it jumps there;
/// a smaller difference, averaged over `NEEDLE_SMOOTH_SECS` (the place comes
/// in steps of an input block), is made up for by turning a little faster
/// or slower, unless it is within `NEEDLE_SLACK_SECS`.
const NEEDLE_JUMP_SECS: f64 = 0.3;
const NEEDLE_SMOOTH_SECS: f64 = 0.3;
const NEEDLE_SLACK_SECS: f64 = 0.01;
/// The time that takes, about, and the most the speed changes for it.
const NEEDLE_PULL_SECS: f64 = 0.5;
const NEEDLE_PULL: f64 = 0.03;

fn tail_buffer(sr: f64) -> Vec<f32> {
    vec![0.0; ((SOURCE_XFADE_SECS * sr) as usize).max(1) * 2]
}

/// Where the track would be if a temporary action (slip scratch, held hot
/// cue, slip loop, loop roll) had not happened. Runs at play speed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ghost {
    pos: f64,
    /// The loop that was running when the action began: the ghost keeps
    /// cycling in it.
    lp: Option<(f64, f64)>,
    /// As [`Deck::laps`], and the beats in that loop.
    laps: f64,
    lap: f64,
}

impl Ghost {
    fn advance(&mut self, d: f64, end: f64) {
        let (pos, rounds) = go_round(self.pos, d, self.lp);
        self.pos = pos.clamp(0.0, end);
        self.laps += rounds * self.lap;
    }
}

/// Where a playhead gets from `from` by moving `d` frames, going round in
/// loop `lp` as it does when it plays there; and how many times it went round.
fn go_round(from: f64, d: f64, lp: Option<(f64, f64)>) -> (f64, f64) {
    let to = from + d;
    match lp {
        Some((a, b)) if from < b && (to >= b || (from >= a && to < a)) => {
            let rounds = ((to - a) / (b - a)).floor();
            match to - rounds * (b - a) {
                // (Rounding must not leave it on the end: it would play on
                // out of the loop.)
                p if p >= b => (a, rounds + 1.0),
                p => (p.max(a), rounds),
            }
        }
        _ => (to, 0.0),
    }
}

/// What a timecode record says, block by block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TimecodeFeed {
    /// The record's speed: 1 = normal, negative = backwards.
    pub speed: f64,
    /// Where the needle is, in seconds of the track; None: not known.
    pub pos: Option<f64>,
    /// Counts the times the needle was put down elsewhere.
    pub drops: u32,
    pub mode: TimecodeMode,
}

/// Loop in/out points and whether the loop is on.
type LoopState = (Option<f64>, Option<f64>, bool);

/// A loop that lasts while a pad is held.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Momentary {
    /// Loop roll of this many beats.
    Roll(f64),
    /// Slicer: slice `index`, each `beats` long.
    Slice(usize, f64),
    /// Cue loop held down.
    CueLoop,
}

/// Brake or backspin under way.
#[derive(Clone, Copy, Debug)]
struct Spin {
    kind: FxKind,
    /// Seconds gone and seconds in all.
    t: f64,
    len: f64,
    /// Speed it gave last.
    m: f64,
    /// A tape stop switched off spins back up: from speed, seconds gone,
    /// seconds in all.
    release: Option<(f64, f64, f64)>,
}

/// How fast a backspin starts, backwards, relative to normal speed.
const BACKSPIN_SPEED: f64 = 3.0;

/// Length of the loop an empty saved-loop slot creates, in beats.
const NEW_SAVED_LOOP_BEATS: f64 = 4.0;

pub(crate) struct Deck {
    track: Option<Arc<Track>>,
    pub grid: Option<Beatgrid>,
    /// Playhead in track frames.
    pos: f64,
    pub playing: bool,
    pub tempo: f64,
    bend: f64,
    /// Cue point in frames.
    cue: f64,
    cue_preview: bool,
    hot_cues: [Option<f64>; HOT_CUES],
    saved_loops: [Option<(f64, f64)>; SAVED_LOOPS],
    loop_in: Option<f64>,
    loop_out: Option<f64>,
    loop_active: bool,
    /// Beats gone by since the playhead came into the loop that its place
    /// does not show: more with each time round. In a loop of half a beat
    /// the grid alone would never get to the next one.
    laps: f64,
    pub sync: bool,
    quantize: bool,
    /// Keep the pitch when the tempo changes.
    key_lock: bool,
    /// Pitch shift in semitones.
    key_shift: f64,
    kl: KeyLock,
    /// The stretcher must restart at the playhead before the next block.
    kl_seek: bool,
    /// How the sound would have gone on before the last jump, loop wrap,
    /// start, stop or source change; faded out over `tail_len` frames.
    tail: Vec<f32>,
    /// Scratch space for capturing a new tail.
    tail_new: Vec<f32>,
    tail_len: usize,
    tail_at: usize,
    /// Fade length for jumps, wraps, play and pause, in frames.
    xf_len: usize,
    /// The track's parts, once split, and how loud each plays (`stem_to`:
    /// asked for, taken up at the next block with a short fade).
    stems: Option<Arc<Stems>>,
    stem_gains: Gains,
    stem_to: Gains,
    /// The voice is quiet for now: an announcement is said over it.
    hush: bool,
    /// Parts let go of, to be freed off the audio thread.
    stems_out: Option<Arc<Stems>>,
    /// Karaoke censoring of the track, the one let go of (to be freed off
    /// the audio thread), and how loud the deck is for it now.
    censor: Option<Arc<Censor>>,
    censor_out: Option<Arc<Censor>>,
    censor_gain: f32,

    /// Slip mode: scratching, held hot cues and loops are temporary.
    slip: bool,
    slip_ghost: Option<Ghost>,
    slip_scratch: bool,
    /// One bit per hot cue pad held down that jumped in slip mode.
    slip_cues: u32,
    slip_loop: bool,
    /// Loop roll or slice held, where the track would be, and the loop it
    /// stands in for.
    momentary: Option<Momentary>,
    roll_ghost: Option<Ghost>,
    roll_saved: LoopState,

    scratching: bool,
    scratch_target: f64,
    scratch_vel: f64,
    scratch_smooth: f64,

    /// The scratch patterns' own playhead.
    voice: Voice,
    /// The beat and step of the playing deck heard loudest, for a pattern on
    /// a deck that has no beat of its own to go by.
    reference: Option<(f64, f64)>,
    /// No sound while the record moves backwards: whether it does, and how
    /// loud the track is for it now.
    no_reverse: bool,
    rev_shut: bool,
    rev_gain: f32,
    /// Keep the beat, and where the track would be without the hand on it.
    pub beat_hold: bool,
    hold_ghost: Option<Ghost>,

    /// Speed of the previous output sample (frames per output sample).
    prev_v: f64,

    // Channel strip.
    pub volume: f32,
    gain_db: f32,
    gain_now: f32,
    eq_knobs: [f32; 3],
    filter: f32,
    pub pfl: bool,
    pub xf: XfAssign,
    eq: IsolatorEq,
    /// What the filter knob does.
    color: Color,
    /// Roll the Mix FX asks for, and the roll the knob or the Mix FX has
    /// running (so it can be ended).
    mix_roll: Option<f64>,
    fx_roll: Option<f64>,
    /// Semitones the Mix FX pitches the deck by, on top of its key.
    mix_pitch: f64,
    fx: FxRack,
    spin: Option<Spin>,
    /// Timecode vinyl: the record's speed (1 = normal, negative =
    /// backwards) drives the deck instead of play and the tempo fader.
    timecode: Option<f64>,
    /// The needle's drops counted so far (None: off till now).
    needle_drops: Option<u32>,
    /// The needle holds the deck in its place (absolute mode): nothing else
    /// moves it, but for the move the needle itself makes.
    needle_holds: bool,
    needle_moves: bool,
    /// How far off the needle the deck is, averaged (seconds).
    needle_off: f64,
    met: Metronome,

    out_sr: f64,
}

impl Deck {
    pub fn new(sr: f64, xf: XfAssign) -> Self {
        let mut d = Deck {
            track: None,
            grid: None,
            pos: 0.0,
            playing: false,
            tempo: 0.0,
            bend: 0.0,
            cue: 0.0,
            cue_preview: false,
            hot_cues: [None; HOT_CUES],
            saved_loops: [None; SAVED_LOOPS],
            loop_in: None,
            loop_out: None,
            loop_active: false,
            laps: 0.0,
            sync: false,
            quantize: true,
            key_lock: false,
            key_shift: 0.0,
            kl: KeyLock::new(sr),
            kl_seek: false,
            tail: tail_buffer(sr),
            tail_new: tail_buffer(sr),
            tail_len: 0,
            tail_at: 0,
            xf_len: 1,
            stems: None,
            stem_gains: stems::ALL_ON,
            stem_to: stems::ALL_ON,
            hush: false,
            stems_out: None,
            censor: None,
            censor_out: None,
            censor_gain: 1.0,
            slip: false,
            slip_ghost: None,
            slip_scratch: false,
            slip_cues: 0,
            slip_loop: false,
            momentary: None,
            roll_ghost: None,
            roll_saved: (None, None, false),
            scratching: false,
            scratch_target: 0.0,
            scratch_vel: 0.0,
            scratch_smooth: 0.0,
            voice: Voice::new(),
            reference: None,
            no_reverse: false,
            rev_shut: false,
            rev_gain: 1.0,
            beat_hold: false,
            hold_ghost: None,
            prev_v: 0.0,
            volume: 1.0,
            gain_db: 0.0,
            gain_now: 1.0,
            eq_knobs: [0.0; 3],
            filter: 0.0,
            pfl: false,
            xf,
            eq: IsolatorEq::new(sr),
            color: Color::new(sr),
            mix_roll: None,
            fx_roll: None,
            mix_pitch: 0.0,
            fx: FxRack::new(sr),
            spin: None,
            timecode: None,
            needle_drops: None,
            needle_holds: false,
            needle_moves: false,
            needle_off: 0.0,
            met: Metronome::new(sr),
            out_sr: sr,
        };
        d.set_sample_rate(sr);
        d
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        if sr != self.out_sr {
            // Allocates: only ever called while the audio callback is locked out.
            self.kl = KeyLock::new(sr);
            self.tail = tail_buffer(sr);
            self.tail_new = tail_buffer(sr);
            self.tail_len = 0;
            self.tail_at = 0;
        }
        self.out_sr = sr;
        self.voice.reset();
        self.xf_len = ((XFADE_SECS * sr) as usize).clamp(1, self.tail.len() / 2);
        self.scratch_smooth = 1.0 - (-1.0 / (SCRATCH_SMOOTH_SECS * sr)).exp();
        self.eq.set_sample_rate(sr);
        self.color.set_sample_rate(sr);
        self.fx.set_sample_rate(sr);
        self.met.set_sample_rate(sr);
    }

    fn track_sr(&self) -> f64 {
        self.track.as_ref().map(|t| t.sample_rate as f64).unwrap_or(44100.0)
    }

    fn frames_len(&self) -> f64 {
        self.track.as_ref().map(|t| t.frames() as f64).unwrap_or(0.0)
    }

    pub fn pos_secs(&self) -> f64 {
        self.pos / self.track_sr()
    }

    fn to_frames(&self, secs: f64) -> f64 {
        secs * self.track_sr()
    }

    /// Seconds per beat where the playhead is.
    fn beat_len(&self) -> f64 {
        self.grid.as_ref().map(|g| g.beat_len_at(self.pos_secs())).unwrap_or(DEFAULT_BEAT)
    }

    /// Frames from `from` to `beats` beats later, counted on the grid (on a
    /// floating grid beats differ in length).
    fn beats_span(&self, from: f64, beats: f64) -> f64 {
        match &self.grid {
            Some(g) => self.to_frames(g.span(from / self.track_sr(), beats)),
            None => self.to_frames(beats * DEFAULT_BEAT),
        }
    }

    /// The track's tempo where the playhead is, before the pitch fader.
    pub fn local_bpm(&self) -> Option<f64> {
        self.grid.as_ref().map(|g| g.bpm_at(self.pos_secs()))
    }

    /// BPM after the pitch fader, if the track has a grid.
    pub fn effective_bpm(&self) -> Option<f64> {
        self.local_bpm().map(|b| b * (1.0 + self.tempo))
    }

    /// Where the deck is in its beat grid: counted on through a loop, and
    /// under a roll or a slip action where the track itself is.
    pub fn beat(&self) -> Option<f64> {
        let (pos, laps) = self.slip_ghost.or(self.roll_ghost).map_or((self.pos, self.laps), |g| (g.pos, g.laps));
        Some(self.grid.as_ref()?.beat_at(pos / self.track_sr()) + laps)
    }

    /// While the deck plays normally: the beat it is at, and how many beats
    /// a second it moves on (for the sampler and scratches to follow).
    pub fn beat_clock(&self) -> Option<(f64, f64)> {
        let g = self.grid.as_ref()?;
        if !self.playing || self.scratching || self.spin.is_some() || self.track.is_none() {
            return None;
        }
        Some((self.beat()?, g.bpm_at(self.pos_secs()) / 60.0 * (1.0 + self.tempo) * (1.0 + self.bend)))
    }

    /// Beats in a loop. One a hair off a whole number (set by hand, or on a
    /// floating grid) counts as whole: its own beat is what is heard.
    fn beats_in(&self, (a, b): (f64, f64)) -> f64 {
        let Some(g) = &self.grid else { return 0.0 };
        let beats = g.beat_at(b / self.track_sr()) - g.beat_at(a / self.track_sr());
        if beats > 0.9 && (beats - beats.round()).abs() < 0.05 { beats.round() } else { beats }
    }

    /// The track running on from here, or from `pos` in loop `lp`.
    fn ghost(&self, pos: f64, lp: Option<(f64, f64)>) -> Ghost {
        Ghost { pos, lp, laps: lp.map_or(0.0, |_| self.laps), lap: lp.map_or(0.0, |l| self.beats_in(l)) }
    }

    /// Playback speed from the tempo fader and a pitch bend (1 = as recorded).
    pub fn speed(&self) -> f64 {
        (1.0 + self.tempo) * (1.0 + self.bend)
    }

    fn moving(&self) -> bool {
        self.prev_v != 0.0
    }

    /// Snap a position (frames) to the nearest beat when quantize is on.
    fn quantized(&self, frames: f64) -> f64 {
        match (self.quantize, self.grid) {
            (true, Some(g)) => self.to_frames(g.nearest_beat(frames / self.track_sr())),
            _ => frames,
        }
    }

    /// Move the playhead, crossfading from the old position if audible.
    pub fn jump(&mut self, frames: f64) {
        self.go(frames, 0.0);
    }

    /// `jump`, to where `laps` beats have gone by in the loop there.
    fn go(&mut self, frames: f64, laps: f64) {
        if self.needle_holds && !self.needle_moves {
            return;
        }
        self.laps = laps;
        let frames = frames.clamp(0.0, self.frames_len());
        if self.kl.active {
            self.kl_seek = true;
        } else if self.moving() {
            if let Some(t) = self.track.clone() {
                let parts = self.stems.clone();
                let src = Source::new(&t, parts.as_deref(), self.stem_gains);
                self.capture_from(&src, self.pos, self.prev_v, self.xf_len);
            }
        }
        self.pos = frames;
        if self.scratching {
            self.scratch_target = frames;
        }
    }

    pub fn jump_secs(&mut self, secs: f64) {
        let f = self.to_frames(secs);
        self.jump(f);
    }

    /// Move the playhead by `secs` (beat alignment), and with it the track
    /// running underneath a slip action or loop roll. None of them leaves
    /// the loop it is in.
    pub fn shift_secs(&mut self, secs: f64) {
        let (d, end) = (self.to_frames(secs), self.frames_len());
        for g in [&mut self.slip_ghost, &mut self.roll_ghost, &mut self.hold_ghost].into_iter().flatten() {
            g.advance(d, end);
        }
        self.shift(d);
    }

    /// Move the playhead by `d` frames, round in its loop.
    fn shift(&mut self, d: f64) {
        let lp = self.active_loop();
        let (p, rounds) = go_round(self.pos, d, lp);
        let laps = self.laps + lp.map_or(0.0, |l| rounds * self.beats_in(l));
        self.go(p, laps);
    }

    fn loop_len(&self) -> Option<f64> {
        match (self.loop_in, self.loop_out) {
            (Some(a), Some(b)) if b > a => Some(b - a),
            _ => None,
        }
    }

    /// Bring the playhead back inside the loop after it shrank.
    fn fold_into_loop(&mut self) {
        if let (true, Some(a), Some(len)) = (self.loop_active, self.loop_in, self.loop_len()) {
            if self.pos >= a + len {
                let within = (self.pos - a) % len;
                let rounds = ((self.pos - a - within) / len).round();
                let laps = self.laps + rounds * self.beats_in((a, a + len));
                self.go(a + within, laps);
            }
        }
    }

    fn auto_loop(&mut self, beats: f64) {
        if self.track.is_none() || beats <= 0.0 {
            return;
        }
        if self.loop_active {
            if let (Some(a), Some(cur)) = (self.loop_in, self.loop_len()) {
                let len = self.beats_span(a, beats);
                if (cur - len).abs() < 1.0 {
                    self.loop_active = false;
                } else {
                    self.loop_out = Some(a + len);
                    self.fold_into_loop();
                }
                return;
            }
        }
        let start = self.loop_start(self.pos, beats);
        self.loop_in = Some(start);
        self.loop_out = Some(start + self.beats_span(start, beats));
        self.loop_active = true;
    }

    /// Where a loop of `beats` engaged at `frames` starts: with quantize, on
    /// the grid at or just before it, so the loop engages without a jump.
    fn loop_start(&self, frames: f64, beats: f64) -> f64 {
        match (self.quantize, self.grid) {
            (true, Some(g)) => {
                let unit = beats.min(1.0);
                let b = g.beat_at(frames / self.track_sr()) + 1e-6;
                self.to_frames(g.time_of((b / unit).floor() * unit))
            }
            _ => frames,
        }
    }

    /// A pad that loops while held is pressed: remember the loop it stands
    /// in for and start the ghost. Returns where the track really is (the
    /// ghost, so switching pads while holding stays on the beat) and whether
    /// another such pad was already held.
    fn hold_begin(&mut self) -> (f64, bool) {
        let held = self.momentary.is_some();
        if !held {
            self.roll_saved = (self.loop_in, self.loop_out, self.loop_active);
            self.roll_ghost = Some(self.ghost(self.pos, self.active_loop()));
        }
        (self.roll_ghost.map_or(self.pos, |g| g.pos), held)
    }

    fn start_roll(&mut self, beats: f64) {
        if self.track.is_none() || beats.is_nan() || beats <= 0.0 {
            return;
        }
        let (anchor, held) = self.hold_begin();
        let start = self.loop_start(anchor, beats);
        self.loop_in = Some(start);
        self.loop_out = Some(start + self.beats_span(start, beats));
        self.loop_active = true;
        self.momentary = Some(Momentary::Roll(beats));
        if held {
            self.jump(anchor);
        }
    }

    /// Start, resize or end the roll the filter knob (Color FX Roll) and
    /// the Mix FX ask for; the shorter wins.
    fn sync_fx_roll(&mut self) {
        let knob = if self.color.kind() == ColorFx::Roll { roll_size(self.filter.abs()) } else { None };
        let want = match (knob, self.mix_roll) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match want {
            // (Also if something else ended it while still asked for.)
            Some(b) if self.fx_roll != Some(b) || self.momentary.is_none() => {
                self.start_roll(b);
                self.fx_roll = Some(b);
            }
            None if self.fx_roll.is_some() => {
                if matches!(self.momentary, Some(Momentary::Roll(_))) {
                    self.end_roll();
                }
                self.fx_roll = None;
            }
            _ => {}
        }
    }

    /// From the mixer, each block: what the Mix FX does to this deck's
    /// transport.
    pub fn set_mix_transport(&mut self, roll: Option<f64>, semitones: f64) {
        self.mix_pitch = semitones;
        if roll != self.mix_roll || (roll.is_some() && self.momentary.is_none() && self.track.is_some()) {
            self.mix_roll = roll;
            self.sync_fx_roll();
        }
    }

    /// Key shift as heard: the deck's own, plus the filter knob (Color FX
    /// Pitch) and the Mix FX.
    pub(crate) fn heard_shift(&self) -> f64 {
        let knob = if self.color.kind() == ColorFx::Pitch && self.filter.abs() >= 0.01 { self.filter as f64 * 12.0 } else { 0.0 };
        (self.key_shift + knob + self.mix_pitch).clamp(-24.0, 24.0)
    }

    fn start_slice(&mut self, index: usize, beats: f64) {
        if self.track.is_none() || index >= SLICES || beats.is_nan() || beats <= 0.0 {
            return;
        }
        let (anchor, _) = self.hold_begin();
        let g = self.grid.unwrap_or_else(|| Beatgrid::new(60.0 / DEFAULT_BEAT, 0.0));
        // The 8 slices around the real position start on a multiple of the
        // whole span, counted on the grid.
        let b = g.beat_at(anchor / self.track_sr()) + 1e-9;
        let span = beats * SLICES as f64;
        let within = b - (b / span).floor() * span;
        let offset = within % beats;
        let start = (b / span).floor() * span + index as f64 * beats;
        self.loop_in = Some(self.to_frames(g.time_of(start)));
        self.loop_out = Some(self.to_frames(g.time_of(start + beats)));
        self.loop_active = true;
        self.momentary = Some(Momentary::Slice(index, beats));
        // Same place within the slice as the track is within its own: stays
        // on the beat.
        let target = self.to_frames(g.time_of(start + offset));
        if (target - self.pos).abs() > 0.5 {
            self.jump(target);
        }
    }

    fn cue_loop(&mut self, index: usize, beats: f64, hold: bool) {
        if self.track.is_none() || index >= HOT_CUES || beats.is_nan() || beats <= 0.0 {
            return;
        }
        // While held, the track keeps running from where it really is.
        let at = if hold { self.hold_begin().0 } else { self.pos };
        // A cue set right now is where the playhead is (or the beat nearest
        // it): the loop engages from there without a jump.
        let (cue, fresh) = match self.hot_cues[index] {
            Some(c) => (c, false),
            None => (self.quantized(at), true),
        };
        self.hot_cues[index] = Some(cue);
        self.loop_in = Some(cue);
        self.loop_out = Some(cue + self.beats_span(cue, beats));
        self.loop_active = true;
        if hold {
            self.momentary = Some(Momentary::CueLoop);
        }
        // Jump to a stored cue; to a new one only if the playhead is held
        // somewhere else (another pad that loops while held).
        if !fresh || self.pos != at {
            self.jump(cue);
        }
    }

    /// Brake or backspin switched on in `slot`: start it if the deck is
    /// playing, otherwise switch it straight off again.
    fn start_spin(&mut self, slot: usize) {
        let s = self.fx.slots[slot];
        if !self.playing || self.track.is_none() {
            self.fx.slots[slot].on = false;
            return;
        }
        // Only one at a time.
        for (i, other) in self.fx.slots.iter_mut().enumerate() {
            if i != slot && other.kind.is_some_and(FxKind::transport) {
                other.on = false;
            }
        }
        let Some(kind) = s.kind else { return };
        let len = s.params[0] as f64 * self.beat_len() / (1.0 + self.tempo).max(0.1);
        // A tape stop caught while spinning back up slows from where it is.
        let t = match &self.spin {
            Some(sp) if kind == FxKind::Tape && sp.kind == FxKind::Tape => (1.0 - sp.m).clamp(0.0, 1.0) * len,
            _ => 0.0,
        };
        self.spin = Some(Spin { kind, t, len, m: 1.0, release: None });
    }

    /// The transport effect was switched off or emptied: play on (a tape
    /// stop spins back up first).
    fn check_spin(&mut self) {
        let on = self.fx.slots.iter().any(|s| s.on && s.kind.is_some_and(FxKind::transport));
        if on {
            return;
        }
        match &mut self.spin {
            Some(s) if s.release.is_some() => {}
            Some(s) if s.kind == FxKind::Tape => s.release = Some((s.m, 0.0, (s.len * 0.5).clamp(0.15, 1.0))),
            _ => self.spin = None,
        }
    }

    /// Speed factor of a brake or backspin for this block; ends it (and
    /// pauses the deck) when it has run its course.
    fn spin_speed(&mut self, frames: usize) -> f64 {
        let Some(s) = &mut self.spin else { return 1.0 };
        if !self.playing {
            self.end_spin();
            return 1.0;
        }
        let dt = frames as f64 / self.out_sr;
        if let Some((from, t, len)) = &mut s.release {
            let x = ((*t + dt * 0.5) / *len).clamp(0.0, 1.0);
            let m = *from + (1.0 - *from) * x;
            *t += dt;
            let done = *t >= *len;
            s.m = m;
            if done {
                self.spin = None;
            }
            return m;
        }
        let x = ((s.t + dt * 0.5) / s.len).clamp(0.0, 1.0);
        let m = match s.kind {
            FxKind::Backspin => -BACKSPIN_SPEED * (1.0 - x).powi(2),
            _ => 1.0 - x,
        };
        s.t += dt;
        s.m = m;
        // A tape stop holds at a standstill until it is switched off.
        if s.t >= s.len && s.kind != FxKind::Tape {
            self.end_spin();
            self.playing = false;
            self.cue_preview = false;
        }
        m
    }

    fn end_spin(&mut self) {
        self.spin = None;
        for s in &mut self.fx.slots {
            if s.kind.is_some_and(FxKind::transport) {
                s.on = false;
            }
        }
    }

    fn end_roll(&mut self) {
        if self.momentary.take().is_none() {
            return;
        }
        (self.loop_in, self.loop_out, self.loop_active) = self.roll_saved;
        if let Some(g) = self.roll_ghost.take() {
            self.go(g.pos, g.laps);
        }
    }

    /// A slip action begins: start the ghost unless one is already running.
    fn divert(&mut self, pos: f64, lp: Option<(f64, f64)>) {
        if self.slip_ghost.is_none() {
            self.slip_ghost = Some(self.ghost(pos, lp));
        }
    }

    /// A slip action ended: once none is left, carry on from the ghost.
    fn rejoin(&mut self) {
        if !self.slip_scratch && self.slip_cues == 0 && !self.slip_loop {
            if let Some(g) = self.slip_ghost.take() {
                self.go(g.pos, g.laps);
            }
        }
    }

    fn clear_slip(&mut self) {
        self.slip_ghost = None;
        self.slip_scratch = false;
        self.slip_cues = 0;
        self.slip_loop = false;
    }

    /// A deliberate move (seek, stop, cue, load): temporary actions are
    /// forgotten and the deck stays where it is sent.
    fn drop_temporary(&mut self) {
        if self.momentary.take().is_some() {
            (self.loop_in, self.loop_out, self.loop_active) = self.roll_saved;
        }
        self.roll_ghost = None;
        self.hold_ghost = None;
        self.clear_slip();
        self.voice.stop(self.xf_len);
    }

    /// Play a scratch pattern over the track (see `DeckCmd::ScratchPlay`).
    pub fn scratch_play(&mut self, run: &ScratchRun) {
        if self.track.is_some() {
            self.voice.play(run);
        }
    }

    /// From the mixer, each block: the beat of the playing deck heard
    /// loudest, and beats per output frame.
    pub fn set_reference(&mut self, r: Option<(f64, f64)>) {
        self.reference = r;
    }

    /// A hand is on the record, and the beat is kept for when it lets go.
    pub fn holding_beat(&self) -> bool {
        self.hold_ghost.is_some()
    }

    pub fn has_track(&self) -> bool {
        self.track.is_some()
    }

    pub fn bent(&self) -> bool {
        self.bend != 0.0
    }

    pub fn on_timecode(&self) -> bool {
        self.timecode.is_some()
    }

    /// The hand is off the record: move by less than half a beat, so that
    /// the beats fall where they would have without it.
    fn back_on_the_beat(&mut self) {
        let (Some(ghost), Some(g)) = (self.hold_ghost.take(), self.grid) else { return };
        if !self.playing {
            return;
        }
        let tsr = self.track_sr();
        let at = g.beat_at(self.pos / tsr);
        let d = g.beat_at(ghost.pos / tsr) + ghost.laps - at - self.laps;
        let d = d - d.round();
        // Not out of the track or the loop, nor past a loop still ahead.
        let (lo, hi) = match self.active_loop() {
            Some((a, b)) if self.pos < b => (if self.pos >= a { a } else { 0.0 }, b),
            _ => (0.0, self.frames_len()),
        };
        let place = |d: f64| g.time_of(at + d) * tsr;
        // Else the same phase a beat away; and where a loop is too short to
        // have it, round in it, as if it had played on.
        match [d, d + 1.0, d - 1.0].map(place).into_iter().find(|p| (lo..hi).contains(p)) {
            Some(p) => self.go(p, self.laps),
            None => self.shift(place(d) - self.pos),
        }
    }

    /// Put `grid` on the deck if it still holds `track_id`; `auto_cue` moves
    /// the cue (and playhead) there if neither was touched yet.
    pub fn set_beatgrid(&mut self, track_id: u64, grid: Option<Beatgrid>, auto_cue: Option<f64>) {
        if self.track.as_ref().map(|t| t.id) != Some(track_id) {
            return;
        }
        self.grid = grid;
        if let Some(c) = auto_cue {
            if !self.playing && self.pos == 0.0 && self.cue == 0.0 {
                let f = self.to_frames(c.max(0.0));
                self.cue = f;
                self.pos = f;
            }
        }
    }

    /// Handle a command. Returns a track to be freed off the audio thread.
    pub fn handle(&mut self, cmd: DeckCmd) -> Option<Arc<Track>> {
        // Loop controls while a roll is held act on the track after the roll.
        if matches!(
            cmd,
            DeckCmd::AutoLoop(_)
                | DeckCmd::LoopIn
                | DeckCmd::LoopOut
                | DeckCmd::LoopExit
                | DeckCmd::Reloop
                | DeckCmd::LoopHalve
                | DeckCmd::LoopDouble
                | DeckCmd::BeatJump(_)
                | DeckCmd::SavedLoop(_)
                | DeckCmd::SavedLoopJump(_)
                | DeckCmd::CueLoop { hold: false, .. }
        ) {
            self.end_roll();
        }
        let before = self.active_loop();
        let pos = self.pos;
        let rolling = self.momentary.is_some();
        let garbage = self.apply(cmd);
        if !rolling && self.momentary.is_none() {
            match (before, self.active_loop()) {
                // A loop started in slip mode: the track runs on underneath.
                (None, Some(_)) if self.slip && self.track.is_some() => {
                    self.slip_loop = true;
                    self.divert(pos, None);
                }
                (Some(_), None) if self.slip_loop => {
                    self.slip_loop = false;
                    self.rejoin();
                }
                _ => {}
            }
        }
        self.loop_changed(before);
        garbage
    }

    fn stop_stretch(&mut self) {
        self.kl.active = false;
        self.kl_seek = false;
        self.tail_len = 0;
        self.tail_at = 0;
    }

    fn apply(&mut self, cmd: DeckCmd) -> Option<Arc<Track>> {
        // What moves or stops the deck by hand ends a scratch. (So does
        // `drop_temporary`.)
        let ends_scratch = match &cmd {
            DeckCmd::ScratchStop | DeckCmd::ScratchTouch(true) | DeckCmd::Pause => true,
            DeckCmd::HotCue(_) | DeckCmd::CueLoop { .. } | DeckCmd::SavedLoopJump(_) => true,
            DeckCmd::TogglePlay => self.playing && !self.cue_preview,
            DeckCmd::CueUp => self.cue_preview,
            _ => false,
        };
        if ends_scratch {
            self.voice.stop(self.xf_len);
        }
        match cmd {
            DeckCmd::Load(track) => {
                self.drop_temporary();
                self.voice.reset();
                self.let_go_of_stems();
                let old = self.track.replace(track);
                self.grid = None;
                self.pos = 0.0;
                self.playing = false;
                self.cue = 0.0;
                self.cue_preview = false;
                self.hot_cues = [None; HOT_CUES];
                self.saved_loops = [None; SAVED_LOOPS];
                self.loop_in = None;
                self.loop_out = None;
                self.loop_active = false;
                self.laps = 0.0;
                self.bend = 0.0;
                self.scratching = false;
                self.scratch_vel = 0.0;
                self.prev_v = 0.0;
                self.needle_off = 0.0;
                self.stop_stretch();
                return old;
            }
            DeckCmd::SetStems(s) => {
                // Late parts of a track no longer here go straight out.
                if self.track.as_ref().is_some_and(|t| t.id == s.track_id) {
                    self.take_stems(s);
                } else {
                    self.stems_out = Some(s);
                }
            }
            DeckCmd::SetStemGains(g) => self.stem_to = g.map(|x| x.clamp(0.0, 1.0)),
            DeckCmd::SetCensor(c) => self.censor_out = std::mem::replace(&mut self.censor, c),
            DeckCmd::Unload => {
                self.drop_temporary();
                self.voice.reset();
                self.let_go_of_stems();
                self.playing = false;
                self.prev_v = 0.0;
                self.stop_stretch();
                self.grid = None;
                return self.track.take();
            }
            // (The core takes this one itself, to free the box elsewhere.)
            DeckCmd::SetBeatgrid { track_id, grid, auto_cue } => self.set_beatgrid(track_id, grid.map(|g| *g), auto_cue),
            DeckCmd::RestoreCue { track_id, point } => {
                if self.track.as_ref().map(|t| t.id) == Some(track_id) {
                    self.restore_cue(point);
                }
            }
            DeckCmd::Play => {
                if self.track.is_some() && self.pos < self.frames_len() {
                    self.playing = true;
                    self.cue_preview = false;
                }
            }
            DeckCmd::Pause => {
                self.playing = false;
                self.cue_preview = false;
            }
            DeckCmd::TogglePlay => {
                if self.playing && !self.cue_preview {
                    self.playing = false;
                } else if self.track.is_some() && self.pos < self.frames_len() {
                    self.playing = true;
                    self.cue_preview = false;
                }
            }
            DeckCmd::Stop => {
                self.drop_temporary();
                self.playing = false;
                self.cue_preview = false;
                let c = self.cue;
                self.jump(c);
            }
            DeckCmd::CueDown => {
                self.track.as_ref()?;
                self.drop_temporary();
                if self.playing && !self.cue_preview {
                    // Playing: back to the cue point and stop.
                    self.playing = false;
                    let c = self.cue;
                    self.jump(c);
                } else if !self.playing {
                    if (self.pos - self.cue).abs() > 2.0 {
                        // Paused elsewhere: this becomes the new cue point.
                        self.cue = self.quantized(self.pos);
                        let c = self.cue;
                        self.jump(c);
                    } else {
                        // At the cue point: preview while held.
                        self.cue_preview = true;
                        self.playing = true;
                    }
                }
            }
            DeckCmd::CueUp => {
                if self.cue_preview {
                    self.cue_preview = false;
                    self.playing = false;
                    let c = self.cue;
                    self.jump(c);
                }
            }
            DeckCmd::Seek(secs) => {
                self.drop_temporary();
                self.jump_secs(secs);
            }
            DeckCmd::SetTempo(t) => {
                self.tempo = t.clamp(-0.99, 3.0);
                self.sync = false;
            }
            DeckCmd::SetBend(b) => self.bend = b.clamp(-0.9, 0.9),
            DeckCmd::SetSync(on) => self.sync = on && self.grid.is_some(),
            DeckCmd::SetQuantize(q) => self.quantize = q,
            DeckCmd::SetKeyLock(on) => self.key_lock = on,
            DeckCmd::SetKeyShift(st) => self.key_shift = st.clamp(-12.0, 12.0),
            DeckCmd::HotCue(i) if i < HOT_CUES => {
                self.track.as_ref()?;
                match self.hot_cues[i] {
                    Some(p) => {
                        if self.slip && self.playing {
                            self.divert(self.pos, self.active_loop());
                            self.slip_cues |= 1 << i;
                        }
                        self.jump(p);
                    }
                    None => self.hot_cues[i] = Some(self.quantized(self.pos)),
                }
            }
            DeckCmd::HotCueRelease(i) if i < HOT_CUES => {
                if self.slip_cues & (1 << i) != 0 {
                    self.slip_cues &= !(1 << i);
                    self.rejoin();
                }
            }
            DeckCmd::HotCueDelete(i) if i < HOT_CUES => self.hot_cues[i] = None,
            DeckCmd::HotCue(_) | DeckCmd::HotCueRelease(_) | DeckCmd::HotCueDelete(_) => {}
            DeckCmd::AutoLoop(beats) => self.auto_loop(beats),
            DeckCmd::LoopIn => {
                if self.track.is_some() {
                    self.loop_in = Some(self.quantized(self.pos));
                    self.loop_out = None;
                    self.loop_active = false;
                }
            }
            DeckCmd::LoopOut => {
                if let Some(a) = self.loop_in {
                    let mut b = self.quantized(self.pos);
                    if b <= a {
                        b = self.pos;
                    }
                    if b > a {
                        self.loop_out = Some(b);
                        self.loop_active = true;
                        self.jump(a);
                    }
                }
            }
            DeckCmd::LoopExit => self.loop_active = false,
            DeckCmd::Reloop => {
                if let (Some(a), Some(_)) = (self.loop_in, self.loop_len()) {
                    self.loop_active = true;
                    self.jump(a);
                }
            }
            DeckCmd::LoopHalve => {
                if let (Some(a), Some(len)) = (self.loop_in, self.loop_len()) {
                    let min = self.to_frames(self.beat_len() / 32.0);
                    if len / 2.0 >= min {
                        self.loop_out = Some(a + len / 2.0);
                        self.fold_into_loop();
                    }
                }
            }
            DeckCmd::LoopDouble => {
                if let (Some(a), Some(len)) = (self.loop_in, self.loop_len()) {
                    if len * 2.0 <= self.to_frames(self.beat_len() * 128.0) {
                        self.loop_out = Some(a + len * 2.0);
                    }
                }
            }
            DeckCmd::LoopRoll(beats) => self.start_roll(beats),
            DeckCmd::LoopRollEnd => self.end_roll(),
            DeckCmd::CueLoop { index, beats, hold } => self.cue_loop(index, beats, hold),
            DeckCmd::Slice(i, beats) => self.start_slice(i, beats),
            DeckCmd::SavedLoop(i) if i < SAVED_LOOPS => {
                self.track.as_ref()?;
                match self.saved_loops[i] {
                    Some((a, b)) => {
                        self.loop_in = Some(a);
                        self.loop_out = Some(b);
                        self.loop_active = true;
                    }
                    None => {
                        if self.loop_len().is_none() {
                            self.auto_loop(NEW_SAVED_LOOP_BEATS);
                        }
                        if let (Some(a), Some(b)) = (self.loop_in, self.loop_out) {
                            self.saved_loops[i] = Some((a, b));
                        }
                    }
                }
            }
            DeckCmd::SavedLoopJump(i) if i < SAVED_LOOPS => {
                if let Some((a, b)) = self.saved_loops[i] {
                    self.loop_in = Some(a);
                    self.loop_out = Some(b);
                    self.loop_active = true;
                    self.jump(a);
                }
            }
            DeckCmd::SavedLoopDelete(i) if i < SAVED_LOOPS => self.saved_loops[i] = None,
            DeckCmd::SavedLoop(_) | DeckCmd::SavedLoopJump(_) | DeckCmd::SavedLoopDelete(_) => {}
            DeckCmd::BeatJump(beats) => {
                if self.track.is_some() {
                    let delta = self.beats_span(self.pos, beats);
                    let moved = self.active_loop();
                    if let Some((a, b)) = moved {
                        self.loop_in = Some(a + delta);
                        self.loop_out = Some(b + delta);
                    }
                    // The track underneath moves by the same amount.
                    if let Some(g) = &mut self.slip_ghost {
                        g.pos = (g.pos + delta).max(0.0);
                        if g.lp.is_some() && g.lp == moved {
                            g.lp = moved.map(|(a, b)| (a + delta, b + delta));
                        }
                    }
                    self.go(self.pos + delta, self.laps);
                }
            }
            DeckCmd::SetMetronome(on) => self.met.on = on,
            DeckCmd::SetFx { slot, kind } if slot < FX_SLOTS => {
                let on = self.fx.slots[slot].on;
                self.fx.set_kind(slot, kind);
                if on && kind.is_some_and(FxKind::transport) {
                    self.start_spin(slot);
                }
                self.check_spin();
            }
            DeckCmd::SetFxOn { slot, on } if slot < FX_SLOTS => {
                self.fx.slots[slot].on = on;
                if on && self.fx.slots[slot].kind.is_some_and(FxKind::transport) {
                    self.start_spin(slot);
                }
                self.check_spin();
            }
            DeckCmd::SetFxParam { slot, index, value } => self.fx.set_param(slot, index, value),
            DeckCmd::SetFx { .. } | DeckCmd::SetFxOn { .. } => {}
            DeckCmd::SetSlip(on) => {
                self.slip = on;
                if !on {
                    self.clear_slip();
                }
            }
            DeckCmd::ScratchTouch(on) => {
                if on && self.track.is_some() && !self.needle_holds {
                    if self.slip && self.playing && !self.slip_scratch {
                        self.slip_scratch = true;
                        self.divert(self.pos, self.active_loop());
                    }
                    // (In slip mode the track itself comes back, but not
                    // while a slip loop goes on.)
                    let stays = !self.slip || self.slip_loop;
                    if self.beat_hold && self.playing && self.grid.is_some() && stays && self.hold_ghost.is_none() {
                        self.hold_ghost = Some(self.ghost(self.pos, self.active_loop()));
                    }
                    self.scratching = true;
                    self.scratch_target = self.pos;
                    self.scratch_vel = self.prev_v;
                } else {
                    self.scratching = false;
                    if self.slip_scratch {
                        self.slip_scratch = false;
                        self.rejoin();
                    }
                    self.back_on_the_beat();
                }
            }
            DeckCmd::ScratchMove(secs) => {
                if self.scratching {
                    let t = self.scratch_target + self.to_frames(secs);
                    self.scratch_target = t.clamp(0.0, self.frames_len());
                }
            }
            // (The core takes this one itself, to free the box elsewhere.)
            DeckCmd::ScratchPlay(run) => self.scratch_play(&run),
            DeckCmd::ScratchEnd(id) => self.voice.release(id),
            DeckCmd::ScratchStop => {}
            DeckCmd::SetNoReverse(on) => self.no_reverse = on,
            DeckCmd::SetBeatHold(on) => {
                self.beat_hold = on;
                if !on {
                    self.hold_ghost = None;
                }
            }
            DeckCmd::SetVolume(v) => self.volume = v.clamp(0.0, 1.0),
            DeckCmd::SetGainDb(db) => self.gain_db = db.clamp(-24.0, 12.0),
            DeckCmd::SetEq(band, k) => {
                if band < 3 {
                    self.eq_knobs[band] = k.clamp(-1.0, 1.0);
                }
            }
            DeckCmd::SetFilter(k) => {
                self.filter = k.clamp(-1.0, 1.0);
                self.sync_fx_roll();
            }
            DeckCmd::SetColorFx(c) => {
                self.color.set_kind(c);
                self.sync_fx_roll();
            }
            DeckCmd::SetFilterResonance(r) => self.color.set_resonance(r),
            DeckCmd::SetPfl(on) => self.pfl = on,
            DeckCmd::SetXfAssign(x) => self.xf = x,
        }
        None
    }

    /// Render one block of interleaved stereo, after gain, EQ and filter but
    /// before the channel fader.
    #[cfg(test)]
    pub fn render(&mut self, out: &mut [f32]) {
        self.render_with(out, None);
    }

    /// Render the deck, with `extra` (the sampler, when it plays through
    /// this deck) mixed in ahead of the channel strip.
    pub fn render_with(&mut self, out: &mut [f32], extra: Option<&[f32]>) {
        let beat = match &self.track {
            Some(t) => {
                let t = Arc::clone(t);
                self.render_track(&t, out)
            }
            None if extra.is_some() => {
                out.fill(0.0);
                self.met.begin(None, 0.0);
                Beat { secs: 0.5, pos: 0.0, step: 0.0 }
            }
            None => {
                out.fill(0.0);
                return;
            }
        };
        if let Some(x) = extra {
            for (o, &s) in out.iter_mut().zip(x) {
                *o += s;
            }
        }
        self.strip(out, beat);
    }

    /// The track, censored, and the scratch pattern over it.
    fn render_track(&mut self, track: &Arc<Track>, out: &mut [f32]) -> Beat {
        let at = self.pos / track.sample_rate as f64;
        let scratched = !self.voice.idle();
        let gains = self.stem_gains;
        if scratched {
            self.settle_voice(track);
        }
        let beat = self.render_source(track, out);
        self.censor_all(track.id, at, out);
        if scratched {
            self.render_voice(track, out, gains);
        }
        beat
    }

    /// As a block starts: what a scratch pattern keeps time by, and where
    /// the deck is.
    fn settle_voice(&mut self, track: &Track) {
        let tsr = track.sample_rate as f64;
        // Output frames in a beat of the track at normal speed.
        let beat = self.beat_len() * self.out_sr;
        let steady = self.speed();
        // Under timecode the record's speed, if it is turning.
        let speed = self.timecode.filter(|&v| v > 0.1).unwrap_or(steady);
        let forward = self.playing && !self.scratching && self.spin.is_none() && self.timecode.is_none_or(|v| v > 0.1);
        // The record all but stands, or turns back: a hand is on it, and
        // that ends a scratch that goes by it (see `apply`).
        if self.timecode.is_some_and(|v| v <= 0.1) && self.voice.on_own_clock() {
            self.voice.stop(self.xf_len);
        }
        let own = self.beat().filter(|_| forward).map(|b| (b, speed / beat));
        let clocks = Clocks { own, other: self.reference, free: (1.0 + self.tempo) / beat };
        let natural = speed * tsr / self.out_sr;
        let place = Place { pos: self.pos, moving: if forward { natural } else { 0.0 }, natural };
        let (pos, lp, grid) = (self.pos, self.active_loop(), &self.grid);
        self.voice.settle(&clocks, &place, |beats| {
            let there = grid.as_ref().map_or(pos, |g| g.time_of(g.beat_at(pos / tsr) + beats) * tsr);
            // (Half a frame, so that a loop's end is its start whichever way
            // it is rounded.)
            go_round(pos, there - pos + 0.5, lp).0 - 0.5
        });
        if track.is_streamed() {
            self.voice.heads().for_each(|p| track.touch_head(p));
        }
    }

    /// The scratch pattern, over what the deck itself played. `before`: the
    /// levels of the parts till this block.
    fn render_voice(&mut self, track: &Track, out: &mut [f32], before: Gains) {
        let parts = self.stems.clone();
        let src = Source::new(track, parts.as_deref(), self.stem_gains);
        let scene = Scene {
            src: &src,
            was: (before != self.stem_gains).then(|| Source::new(track, parts.as_deref(), before)),
            track_sr: track.sample_rate as f64,
            out_sr: self.out_sr,
            end: track.frames() as f64,
            censor: self.censor.as_deref().filter(|c| c.track_id == track.id),
            no_reverse: self.no_reverse,
            xf_len: self.xf_len,
            stopped: self.prev_v == 0.0 && !self.playing,
            tail_over: self.tail_at >= self.tail_len,
        };
        self.voice.render(out, &scene);
    }

    /// Timecode vinyl on or off, once per block of `secs`. The record plays
    /// the deck; its steady speed becomes the tempo (for the BPM, sync and
    /// the clock). Where the needle is counts as the mode says. Switched
    /// off, the deck carries on as it was.
    pub fn set_timecode(&mut self, feed: Option<TimecodeFeed>, secs: f64) {
        let speed = feed.map(|f| f.speed);
        match (speed, self.timecode) {
            (Some(v), _) => {
                self.playing = self.track.is_some() && v.abs() > 0.02;
                if (0.5..=1.5).contains(&v) {
                    self.tempo += (v - 1.0 - self.tempo) * 0.1;
                }
            }
            (None, Some(last)) => {
                self.playing = self.track.is_some() && last > 0.5;
                self.tempo = self.tempo.clamp(-0.5, 0.5);
            }
            (None, None) => {}
        }
        self.timecode = speed;

        // (A first drop is none: the deck was not listening before.)
        let drops = std::mem::replace(&mut self.needle_drops, feed.map(|f| f.drops));
        let dropped = drops.is_some() && drops != self.needle_drops;
        let place = feed.filter(|_| self.track.is_some()).and_then(|f| f.pos.map(|p| (f.mode, p)));
        self.hold_by_needle(matches!(place, Some((TimecodeMode::Absolute, _))));
        match place {
            Some((TimecodeMode::Smart, p)) if dropped => self.put_needle(p),
            Some((TimecodeMode::Absolute, p)) => self.follow_needle(p, secs),
            _ => {}
        }
    }

    /// Absolute mode takes hold of the deck, or lets go. Meanwhile no loop
    /// runs, and what was under way is over. A loop switched on meanwhile was
    /// never heard: it does not come alive afterwards (its points stay).
    fn hold_by_needle(&mut self, on: bool) {
        if on == self.needle_holds {
            return;
        }
        self.drop_temporary();
        self.scratching = false;
        let before = self.active_loop();
        self.loop_active = false;
        self.needle_holds = on;
        self.needle_off = 0.0;
        self.loop_changed(before);
    }

    /// Smart mode, the needle put down at `at` seconds: the track goes there,
    /// out of a loop that is elsewhere.
    fn put_needle(&mut self, at: f64) {
        let at = at.max(0.0);
        self.drop_temporary();
        let before = self.active_loop();
        if before.is_some_and(|(a, b)| !(a..b).contains(&self.to_frames(at))) {
            self.loop_active = false;
            self.loop_changed(before);
        }
        self.handle(DeckCmd::Seek(at));
    }

    /// Absolute mode, the needle at `at` seconds: stay with it.
    fn follow_needle(&mut self, at: f64, secs: f64) {
        // A brake or backspin runs its course first.
        if self.spin.is_some() {
            self.needle_off = 0.0;
            return;
        }
        let to = at.clamp(0.0, self.frames_len() / self.track_sr());
        let outside = to != at;
        let mut off = to - self.pos_secs();
        if off.abs() > if outside { 1e-6 } else { NEEDLE_JUMP_SECS } {
            self.needle_moves = true;
            self.jump_secs(to);
            self.needle_moves = false;
            (self.needle_off, off) = (0.0, 0.0);
        }
        if outside {
            // On the run-in or past the track's end: it waits there.
            self.timecode = Some(0.0);
            self.playing = false;
            return;
        }
        self.needle_off += (off - self.needle_off) * (1.0 - (-secs / NEEDLE_SMOOTH_SECS).exp());
        if let Some(v) = self.timecode.filter(|v| v.abs() > 0.05) {
            // (From the edge of the slack on: the pitch must not jump there.)
            let over = (self.needle_off.abs() - NEEDLE_SLACK_SECS).max(0.0);
            self.timecode = Some(v + (over / NEEDLE_PULL_SECS).min(NEEDLE_PULL).copysign(self.needle_off));
        }
    }

    /// The sandbox can copy the deck: it just plays, with nothing a fresh
    /// copy could not carry on (a loop, a roll or slice, slip under way,
    /// effects, a scratch, the record, a turned Color FX other than the
    /// filter).
    pub fn sandbox_ready(&self) -> bool {
        self.track.is_some()
            && self.playing
            && self.active_loop().is_none()
            && self.momentary.is_none()
            && self.slip_ghost.is_none()
            && self.roll_ghost.is_none()
            && !self.scratching
            && self.voice.idle()
            && self.spin.is_none()
            && self.timecode.is_none()
            && self.fx.on_bits() == 0
            && (self.filter.abs() < 0.02 || self.color.kind() == ColorFx::Filter)
    }

    /// Take `o`'s place for a sandbox rehearsal: everything the window and
    /// controllers have set, where and how it plays, its effects rack. `o`
    /// itself plays on for the audience, its sound (key lock, filters) warm
    /// and untouched. Returns the track this deck held, to be freed off the
    /// audio thread.
    pub fn stand_in_for(&mut self, o: &mut Deck) -> Option<Arc<Track>> {
        let old = self.take_playing(o);
        (self.loop_in, self.loop_out, self.loop_active) = (o.loop_in, o.loop_out, false);
        self.sync = o.sync;
        self.slip = o.slip;
        self.no_reverse = o.no_reverse;
        self.beat_hold = o.beat_hold;
        self.prev_v = o.prev_v;
        self.volume = o.volume;
        self.gain_db = o.gain_db;
        self.gain_now = o.gain_now;
        self.eq_knobs = o.eq_knobs;
        self.filter = o.filter;
        self.pfl = o.pfl;
        self.xf = o.xf;
        self.color.set_kind(o.color.kind());
        self.color.set_resonance(o.color.resonance());
        (self.mix_roll, self.fx_roll, self.mix_pitch) = (None, None, 0.0);
        std::mem::swap(&mut self.fx, &mut o.fx);
        self.timecode = None;
        self.needle_drops = None;
        self.needle_holds = false;
        self.met.on = o.met.on;
        old
    }

    /// Play what `o` plays, from the same place at the same tempo, in sync.
    /// The channel strip, effects and helpers stay this deck's own. Returns
    /// the track it held, to be freed off the audio thread.
    pub fn copy_of(&mut self, o: &Deck) -> Option<Arc<Track>> {
        if self.spin.is_some() {
            self.end_spin();
        }
        let old = self.take_playing(o);
        // Under a roll, a slip loop or a held cue: the track itself, and the
        // loop it is in there.
        (self.loop_in, self.loop_out, self.loop_active) = match o.momentary {
            Some(_) => o.roll_saved,
            None => (o.loop_in, o.loop_out, o.active_loop().is_some()),
        };
        if let Some(g) = o.slip_ghost.or(o.roll_ghost) {
            (self.pos, self.laps) = (g.pos, g.laps);
            if let Some((a, b)) = g.lp {
                (self.loop_in, self.loop_out) = (Some(a), Some(b));
            }
            self.loop_active = g.lp.is_some();
        }
        // (CUE held there is no reason to play on here.)
        self.playing = o.playing && !o.cue_preview;
        self.sync = self.playing && self.grid.is_some();
        // It starts here: from silence, with the usual fade.
        self.prev_v = 0.0;
        old
    }

    /// Take over `o`'s track and all that belongs to it, where and how it
    /// plays; what was under way here is over. Returns the track this deck
    /// held.
    fn take_playing(&mut self, o: &Deck) -> Option<Arc<Track>> {
        let old = std::mem::replace(&mut self.track, o.track.clone());
        self.stems_out = std::mem::replace(&mut self.stems, o.stems.clone());
        (self.stem_gains, self.stem_to) = (o.stem_gains, o.stem_to);
        // The same censoring (the one held till now goes out to be freed,
        // unless one is already on its way: then it stays, harmless).
        if self.censor_out.is_none() {
            self.censor_out = std::mem::replace(&mut self.censor, o.censor.clone());
        }
        self.censor_gain = o.censor_gain;
        self.grid = o.grid;
        (self.pos, self.laps) = (o.pos, o.laps);
        self.playing = o.playing;
        self.tempo = o.tempo;
        self.bend = 0.0;
        self.cue = o.cue;
        self.cue_preview = false;
        self.hot_cues = o.hot_cues;
        self.saved_loops = o.saved_loops;
        self.quantize = o.quantize;
        self.key_lock = o.key_lock;
        self.key_shift = o.key_shift;
        self.stop_stretch();
        self.clear_slip();
        self.momentary = None;
        self.roll_ghost = None;
        self.hold_ghost = None;
        self.scratching = false;
        self.spin = None;
        self.voice.reset();
        (self.rev_shut, self.rev_gain) = (false, 1.0);
        old
    }

    /// The sandbox is over: play on as the audience heard it, keeping what
    /// the rehearsal deck `r` set up for later (cues, saved loops, the grid,
    /// the effects chosen) and the channel strip as the window has it now.
    pub fn take_back_from(&mut self, r: &mut Deck) {
        self.grid = r.grid;
        self.cue = r.cue;
        self.hot_cues = r.hot_cues;
        self.saved_loops = r.saved_loops;
        self.quantize = r.quantize;
        self.slip = r.slip;
        self.no_reverse = r.no_reverse;
        self.beat_hold = r.beat_hold;
        self.voice.reset();
        self.volume = r.volume;
        self.gain_db = r.gain_db;
        self.eq_knobs = r.eq_knobs;
        self.filter = r.filter;
        self.pfl = r.pfl;
        self.xf = r.xf;
        self.color.set_kind(r.color.kind());
        self.color.set_resonance(r.color.resonance());
        std::mem::swap(&mut self.fx, &mut r.fx);
        self.met.on = r.met.on;
        // Parts that came during the rehearsal (the first ones, or better
        // ones), and the levels it left.
        if let Some(p) = r.stems.clone() {
            let ours = self.track.as_ref().is_some_and(|t| t.id == p.track_id);
            if ours && !self.stems.as_ref().is_some_and(|s| Arc::ptr_eq(s, &p)) {
                self.take_stems(p);
            }
        }
        self.stem_to = r.stem_to;
        // Censoring sent during the rehearsal (nothing is freed here).
        std::mem::swap(&mut self.censor, &mut r.censor);
    }

    /// The stand-in is done with: hand back its track, to be freed off the
    /// audio thread.
    pub fn drop_copy(&mut self) -> Option<Arc<Track>> {
        self.playing = false;
        self.voice.reset();
        self.hold_ghost = None;
        self.let_go_of_stems();
        if self.censor_out.is_none() {
            self.censor_out = self.censor.take();
        }
        self.track.take()
    }

    /// Take up parts of the track on the deck; the ones held till now go
    /// out to be freed. (Clones and drops here only count: the deck, or
    /// `stems_out`, still holds what they point to.)
    fn take_stems(&mut self, s: Arc<Stems>) {
        match (self.track.clone(), self.stems.clone()) {
            // The parts come again, split better: fade from the old ones at
            // the levels they play at. From the whole track, a muted voice
            // would burst out.
            (Some(track), Some(old)) => self.leave_parts(&Source::new(&track, Some(&old), self.stem_gains)),
            // Until now the whole track was heard: the next block fades from
            // it to the levels already asked for.
            _ => self.stem_gains = stems::ALL_ON,
        }
        self.stems_out = self.stems.replace(s);
    }

    /// The parts change, or their levels: fade from `old`, what was heard
    /// till now.
    fn leave_parts(&mut self, old: &Source) {
        if self.kl.active {
            let (step, lp) = (self.track_sr() / self.out_sr, self.active_loop());
            self.kl.leave(old, step, lp);
        } else if self.prev_v != 0.0 {
            self.capture_from(old, self.pos, self.prev_v, self.xf_len);
        }
    }

    fn let_go_of_stems(&mut self) {
        if let Some(s) = self.stems.take() {
            self.stems_out = Some(s);
        }
        (self.stem_gains, self.stem_to) = (stems::ALL_ON, stems::ALL_ON);
    }

    /// Parts this deck let go of, to be freed elsewhere.
    pub fn take_stems_out(&mut self) -> Option<Arc<Stems>> {
        self.stems_out.take()
    }

    /// Censoring let go of, to be freed off the audio thread.
    pub fn take_censor_out(&mut self) -> Option<Arc<Censor>> {
        self.censor_out.take()
    }

    /// Something of the track is heard, or would be at the next move of the
    /// hand: it plays, or it is scratched.
    pub fn sounding(&self) -> bool {
        self.playing || self.scratching || self.moving() || !self.voice.idle()
    }

    /// Without the voice, while an announcement is said over the track (if
    /// it is split into stems).
    pub fn set_hush(&mut self, on: bool) {
        self.hush = on;
    }

    /// The voice of what is on the deck can go quiet on its own.
    pub fn voice_apart(&self) -> bool {
        self.track.as_ref().is_none_or(|t| self.stems_ready(t.id))
    }

    fn stems_ready(&self, id: u64) -> bool {
        self.stems.as_ref().is_some_and(|p| p.track_id == id)
    }

    /// Censoring of track `id` holds at `at` (seconds): whether it takes the
    /// voice alone, or everything.
    fn censored(&self, id: u64, at: f64) -> Option<bool> {
        let c = self.censor.as_ref().filter(|c| c.track_id == id && c.covers(at))?;
        Some(c.voice && self.stems_ready(id))
    }

    /// The parts' levels to play: as asked, without the voice in a
    /// censored stretch or under an announcement.
    fn stem_levels(&self, id: u64, at: f64) -> stems::Gains {
        let mut g = self.stem_to;
        if self.censored(id, at) == Some(true) || (self.hush && self.stems_ready(id)) {
            g[stems::VOCAL] = 0.0;
        }
        g
    }

    /// In a censored stretch (where the voice alone cannot go), everything
    /// goes quiet, over one block each way.
    fn censor_all(&mut self, id: u64, at: f64, out: &mut [f32]) {
        let to = if self.censored(id, at) == Some(false) { 0.0 } else { 1.0 };
        let from = self.censor_gain;
        if from == 1.0 && to == 1.0 {
            return;
        }
        let n = (out.len() / 2).max(1) as f32;
        for (i, f) in out.chunks_exact_mut(2).enumerate() {
            let g = from + (to - from) * (i + 1) as f32 / n;
            f[0] *= g;
            f[1] *= g;
        }
        self.censor_gain = to;
    }

    /// The track, played: speed, loops, key lock, scratching.
    fn render_source(&mut self, track: &Arc<Track>, out: &mut [f32]) -> Beat {
        let track = Arc::clone(track);
        let parts = self.stems.clone();
        let want = self.stem_levels(track.id, self.pos / track.sample_rate as f64);
        if want != self.stem_gains {
            self.leave_parts(&Source::new(&track, parts.as_deref(), self.stem_gains));
            self.stem_gains = want;
        }
        if track.is_streamed() {
            self.keep_near(&track);
        }
        let src = Source::new(&track, parts.as_deref(), self.stem_gains);
        let base = track.sample_rate as f64 / self.out_sr;
        // The record decides the speed, or the tempo fader and pitch bend.
        let steady = (1.0 + self.tempo) * (1.0 + self.bend);
        let normal = self.timecode.unwrap_or(steady);
        let frames = out.len() / 2;
        let spin = self.spin_speed(frames);
        let speed = normal * spin;
        let end = track.frames() as f64;
        let lp = self.active_loop();
        let tsr = track.sample_rate as f64;
        let beat_len = self.beat_len();
        let at = self.pos / tsr;
        let beat = Beat {
            secs: beat_len / (1.0 + self.tempo).max(0.1),
            pos: self.grid.as_ref().map_or(at / beat_len, |g| g.beat_at(at)),
            step: if self.playing && !self.scratching { base * speed / tsr / beat_len } else { 0.0 },
        };
        self.met.begin(self.grid.as_ref(), tsr);
        if self.playing {
            // The track under a slip action runs on at normal speed.
            let d = frames as f64 * base * steady;
            if let Some(g) = &mut self.slip_ghost {
                g.advance(d, end);
            }
            if let Some(g) = &mut self.roll_ghost {
                g.advance(d, end);
            }
            if let Some(g) = &mut self.hold_ghost {
                g.advance(d, end);
            }
        } else {
            // Stopped under the hand: no beat to come back to.
            self.hold_ghost = None;
        }

        let shift_semis = self.heard_shift();
        let stretch = (self.key_lock || shift_semis != 0.0)
            && self.playing
            && !self.scratching
            && self.spin.is_none()
            && (keylock::MIN_SPEED..=keylock::MAX_SPEED).contains(&speed)
            && self.pos < end;

        if stretch {
            if !self.kl.active || self.kl_seek {
                self.capture(&src, base, lp, self.tail.len() / 2);
                // (Forward from here on.)
                (self.rev_shut, self.rev_gain) = (false, 1.0);
                self.kl.seek(&src, self.pos, base, speed, lp);
                self.kl_seek = false;
            }
            let shift = 2f64.powf(shift_semis / 12.0);
            let transpose = if self.key_lock { shift } else { shift * speed };
            self.kl.set_transpose(transpose as f32);
            let v = speed * base;
            for (c, chunk) in out.chunks_mut(keylock::CHUNK * 2).enumerate() {
                let mut advanced = 0.0;
                for j in 0..chunk.len() / 2 {
                    if !self.playing {
                        break;
                    }
                    self.step(v, end, c * keylock::CHUNK + j);
                    advanced += v;
                }
                self.kl.render(&src, chunk, base, speed, advanced, lp);
            }
            self.prev_v = v;
            self.mix_tail(out);
        } else {
            if self.kl.active {
                // Leaving key lock (pause, scratch, extreme speed): fade its
                // output out while varispeed takes over.
                self.capture(&src, base, lp, self.tail.len() / 2);
                if !self.playing {
                    self.prev_v = 0.0;
                }
            }
            self.render_varispeed(&src, out, base, base * speed, end);
        }
        beat
    }

    /// A track played from disk: keep what this deck plays, what the track
    /// would be at under a slip action, and its cue points in memory.
    fn keep_near(&self, track: &Track) {
        track.touch_head(self.pos);
        for g in [&self.slip_ghost, &self.roll_ghost].into_iter().flatten() {
            track.touch_head(g.pos);
        }
        track.touch_mark(self.cue);
        for &c in self.hot_cues.iter().flatten() {
            track.touch_mark(c);
        }
        for &(a, _) in self.saved_loops.iter().flatten() {
            track.touch_mark(a);
        }
        if let Some(a) = self.loop_in {
            track.touch_mark(a);
        }
    }

    /// Channel strip: gain, EQ, filter knob, effects.
    fn strip(&mut self, out: &mut [f32], beat: Beat) {
        let target_gain = db_to_gain(self.gain_db);
        let g0 = self.gain_now;
        let inv = 1.0 / (out.len() / 2).max(1) as f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let g = g0 + (target_gain - g0) * (i + 1) as f32 * inv;
            frame[0] *= g;
            frame[1] *= g;
        }
        self.gain_now = target_gain;
        let eq = [
            eq_knob_gain(self.eq_knobs[0]),
            eq_knob_gain(self.eq_knobs[1]),
            eq_knob_gain(self.eq_knobs[2]),
        ];
        self.eq.process(out, eq);
        self.color.process(out, self.filter, beat);
        self.fx.process(out, beat);
        self.met.mix(out);
    }

    fn render_varispeed(&mut self, track: &Source, out: &mut [f32], base: f64, play_step: f64, end: f64) {
        let chase = 1.0 / (SCRATCH_CHASE_SECS * self.out_sr);
        let mute = self.no_reverse && self.spin.is_none();
        let rev_step = (1.0 / (REVERSE_FADE_SECS * self.out_sr)) as f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let v = if self.scratching {
                let desired = (self.scratch_target - self.pos) * chase;
                self.scratch_vel += (desired - self.scratch_vel) * self.scratch_smooth;
                self.scratch_vel
            } else if self.playing {
                play_step
            } else {
                0.0
            };

            // Starting or stopping: fade from the previous state.
            if (v == 0.0) != (self.prev_v == 0.0) {
                self.capture_from(track, self.pos, self.prev_v, self.xf_len);
            }

            // Backwards without a sound. (A hand trembling around a
            // standstill does not open and shut it.)
            self.rev_shut = mute && (v < -0.02 * base || (self.rev_shut && v <= -0.005 * base));
            self.rev_gain = if self.rev_shut { (self.rev_gain - rev_step).max(0.0) } else { (self.rev_gain + rev_step).min(1.0) };

            let (l, r) = if v != 0.0 { read(track, self.pos) } else { (0.0, 0.0) };
            let (l, r) = (l * self.rev_gain, r * self.rev_gain);
            let (l, r) = self.tail_frame(l, r);
            frame[0] = l;
            frame[1] = r;

            if v != 0.0 {
                if let Some(unwrapped) = self.step(v, end, i) {
                    // Loop wrap: fade out what would have followed.
                    self.capture_from(track, unwrapped, v, self.xf_len);
                }
            }
            self.prev_v = v;
        }
    }

    /// `advance` for output frame `frame` of the block, letting the
    /// metronome click on any beat passed.
    #[inline]
    fn step(&mut self, v: f64, end: f64, frame: usize) -> Option<f64> {
        let from = self.pos;
        let unwrapped = self.advance(v, end);
        self.met.moved(from, unwrapped.unwrap_or(self.pos), frame);
        unwrapped
    }

    /// Move the playhead by `v` frames, wrapping at the loop end and
    /// stopping at the end of the track. On a wrap, returns where the
    /// playhead would have been without it.
    fn advance(&mut self, v: f64, end: f64) -> Option<f64> {
        let prev = self.pos;
        let mut unwrapped = None;
        self.pos += v;
        if let Some((a, b)) = self.active_loop() {
            let wrapped = if v > 0.0 && prev < b && self.pos >= b {
                Some(self.pos - (b - a))
            } else if v < 0.0 && prev >= a && self.pos < a {
                Some(self.pos + (b - a))
            } else {
                None
            };
            if let Some(p) = wrapped {
                self.laps += v.signum() * self.beats_in((a, b));
                unwrapped = Some(self.pos);
                self.pos = p;
                if self.scratching {
                    self.scratch_target += p - (prev + v);
                }
            }
        }
        if self.pos >= end {
            self.pos = end;
            if !self.scratching {
                self.playing = false;
                self.cue_preview = false;
            }
        } else if self.pos < 0.0 {
            self.pos = 0.0;
        }
        unwrapped
    }

    pub(crate) fn active_loop(&self) -> Option<(f64, f64)> {
        match (self.loop_active && !self.needle_holds, self.loop_in, self.loop_out) {
            (true, Some(a), Some(b)) if b > a => Some((a, b)),
            _ => None,
        }
    }

    /// Record how the sound would go on for `len` frames if nothing changed
    /// (key lock or varispeed), to fade it out against what plays next.
    fn capture(&mut self, track: &Source, base: f64, lp: Option<(f64, f64)>, len: usize) {
        let len = len.min(self.tail.len() / 2);
        if self.kl.active {
            let speed = (self.prev_v / base).clamp(keylock::MIN_SPEED, keylock::MAX_SPEED);
            self.kl.tail(track, &mut self.tail_new[..len * 2], base, speed, lp);
            self.fold_tail(len);
        } else {
            self.capture_from(track, self.pos, self.prev_v, len);
        }
    }

    /// Record `len` frames of the track from `from` at speed `step`, as
    /// loud as it was heard (see `no_reverse`).
    fn capture_from(&mut self, track: &Source, from: f64, step: f64, len: usize) {
        let len = len.min(self.tail.len() / 2);
        let buf = &mut self.tail_new[..len * 2];
        if step == 0.0 {
            buf.fill(0.0);
        } else {
            let mut p = from;
            for f in buf.chunks_exact_mut(2) {
                let (l, r) = read(track, p);
                f[0] = l * self.rev_gain;
                f[1] = r * self.rev_gain;
                p += step;
            }
        }
        self.fold_tail(len);
    }

    /// Make the freshly captured sound the new tail. A fade still in
    /// progress is folded in, so overlapping jumps and wraps never click.
    fn fold_tail(&mut self, len: usize) {
        let (old_at, old_len) = (self.tail_at, self.tail_len);
        for k in 0..len {
            let (mut l, mut r) = (self.tail_new[k * 2], self.tail_new[k * 2 + 1]);
            let j = old_at + k;
            if j < old_len {
                // Reads ahead of where it writes: safe in place.
                let g = 1.0 - (j as f32 + 0.5) / old_len as f32;
                l = l * (1.0 - g) + self.tail[j * 2] * g;
                r = r * (1.0 - g) + self.tail[j * 2 + 1] * g;
            }
            self.tail[k * 2] = l;
            self.tail[k * 2 + 1] = r;
        }
        self.tail_len = len;
        self.tail_at = 0;
    }

    /// Mix the fading tail into one output frame.
    #[inline]
    fn tail_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.tail_at >= self.tail_len {
            return (l, r);
        }
        let g = 1.0 - (self.tail_at as f32 + 0.5) / self.tail_len as f32;
        let k = self.tail_at * 2;
        self.tail_at += 1;
        (l * (1.0 - g) + self.tail[k] * g, r * (1.0 - g) + self.tail[k + 1] * g)
    }

    fn mix_tail(&mut self, out: &mut [f32]) {
        for frame in out.chunks_exact_mut(2) {
            if self.tail_at >= self.tail_len {
                break;
            }
            let (l, r) = self.tail_frame(frame[0], frame[1]);
            frame[0] = l;
            frame[1] = r;
        }
    }

    /// After a loop change: restart the stretcher if the audio it already
    /// holds followed the old loop (or should follow the new one).
    fn loop_changed(&mut self, before: Option<(f64, f64)>) {
        let after = self.active_loop();
        if before == after {
            return;
        }
        // Out of the loop, or in one of whole beats: the track's own beat is
        // heard again.
        let within = after.filter(|l| (l.0..l.1).contains(&self.pos));
        if within.is_none_or(|l| self.beats_in(l).fract() == 0.0) {
            self.laps = 0.0;
        }
        if !self.kl.active {
            return;
        }
        let reach = self.pos + self.kl.ahead();
        let wraps = |lp: Option<(f64, f64)>| lp.is_some_and(|(_, b)| self.pos < b && reach >= b);
        if wraps(before) || wraps(after) {
            self.kl_seek = true;
        }
    }

    fn restore_cue(&mut self, point: CuePoint) {
        let sr = self.track_sr();
        let end = self.frames_len();
        let frames = |t: f64| (t * sr).clamp(0.0, end);
        match point {
            CuePoint::Cue(t) => {
                let f = frames(t);
                // Parked on the old cue point (just loaded): move with it.
                if !self.playing && self.pos == self.cue {
                    self.pos = f;
                }
                self.cue = f;
            }
            CuePoint::Hot(i, t) if i < HOT_CUES => self.hot_cues[i] = Some(frames(t)),
            CuePoint::Loop(i, a, b) if i < SAVED_LOOPS && b > a => {
                self.saved_loops[i] = Some((frames(a), frames(b)));
            }
            CuePoint::Hot(..) | CuePoint::Loop(..) => {}
        }
    }

    pub fn publish(&self, s: &DeckStatus, peak: (f32, f32)) {
        let id = self.track.as_ref().map(|t| t.id).unwrap_or(0);
        s.track_id.store(id, Relaxed);
        let tsr = self.track_sr();
        s.duration.set(self.frames_len() / tsr);
        s.position.set(self.pos / tsr);
        s.playing.store(self.playing, Relaxed);
        s.tempo.set(self.tempo);
        let base = tsr / self.out_sr;
        s.rate.set(self.prev_v / base);
        s.sync.store(self.sync, Relaxed);
        s.quantize.store(self.quantize, Relaxed);
        s.key_lock.store(self.key_lock, Relaxed);
        s.key_shift.set(self.key_shift);
        s.slip.store(self.slip, Relaxed);
        s.metronome.store(self.met.on, Relaxed);
        s.fx_on.store(self.fx.on_bits(), Relaxed);
        let ghost = self.slip_ghost.or(self.roll_ghost);
        s.slip_position.set(ghost.map_or(f64::NAN, |g| g.pos / tsr));
        let (roll, slice) = match self.momentary {
            Some(Momentary::Roll(b)) => (b, f64::NAN),
            Some(Momentary::Slice(i, _)) => (f64::NAN, i as f64),
            Some(Momentary::CueLoop) | None => (f64::NAN, f64::NAN),
        };
        s.roll.set(roll);
        s.slice.set(slice);
        for (i, l) in self.saved_loops.iter().enumerate() {
            s.saved_in[i].set(l.map_or(f64::NAN, |(a, _)| a / tsr));
            s.saved_out[i].set(l.map_or(f64::NAN, |(_, b)| b / tsr));
        }
        s.cue.set(self.cue / tsr);
        for (slot, c) in s.hot_cues.iter().zip(self.hot_cues.iter()) {
            slot.set(c.map(|f| f / tsr).unwrap_or(f64::NAN));
        }
        s.loop_in.set(self.loop_in.map(|f| f / tsr).unwrap_or(f64::NAN));
        s.loop_out.set(self.loop_out.map(|f| f / tsr).unwrap_or(f64::NAN));
        s.loop_active.store(self.loop_active && !self.needle_holds, Relaxed);
        // On a floating grid: the constant grid that matches at the playhead,
        // so what reads tempo and phase from here (the BPM shown, beat
        // counters, the MIDI clock) sees the tempo of the moment.
        let local = self.grid.as_ref().map(|g| g.local(self.pos_secs()));
        s.bpm.set(local.map_or(f64::NAN, |g| g.bpm));
        s.first_beat.set(local.map_or(0.0, |g| g.first_beat));
        s.pfl.store(self.pfl, Relaxed);
        for (a, k) in s.eq.iter().zip(self.eq_knobs) {
            a.store(k.to_bits(), Relaxed);
        }
        s.peak[0].raise(peak.0);
        s.peak[1].raise(peak.1);
        let ready = self.stems.as_ref().is_some_and(|p| self.track.as_ref().is_some_and(|t| t.id == p.track_id));
        s.stems.store(ready, Relaxed);
        for (a, g) in s.stem_gains.iter().zip(self.stem_to) {
            a.store(g.to_bits(), Relaxed);
        }
        s.no_reverse.store(self.no_reverse, Relaxed);
        s.beat_hold.store(self.beat_hold, Relaxed);
        // (`position` and `rate` above stay the track's own: the MIDI clock,
        // Automix and the lyrics go by them.)
        let scratch = self.voice.state();
        s.scratch_id.set(scratch.map_or(f64::NAN, |x| x.id as f64));
        if let Some(x) = scratch {
            let (pos, v) = if x.beat.is_some() { (x.pos, x.v) } else { (self.pos, self.prev_v) };
            s.scratch_beat.set(x.beat.unwrap_or(f64::NAN));
            s.scratch_pos.set(pos / tsr);
            s.scratch_rate.set(v / base);
            s.scratch_over.store(x.over, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::{built_in, Curve, Pattern, Stroke};

    const SR: f64 = 48000.0;
    /// A block of [`run`] and [`capture`], seconds.
    const BLOCK: f64 = 256.0 / SR;

    /// A timecode record that tells its speed only.
    fn turning(speed: f64) -> Option<TimecodeFeed> {
        Some(TimecodeFeed { speed, pos: None, drops: 0, mode: TimecodeMode::Relative })
    }

    fn deck_with_track(secs: f64) -> Deck {
        let frames = (secs * SR) as usize;
        let samples: Vec<f32> = (0..frames * 2).map(|i| ((i / 2) as f32 * 0.001).sin()).collect();
        let mut d = Deck::new(SR, XfAssign::Thru);
        d.handle(DeckCmd::Load(Arc::new(Track::new(SR as u32, samples))));
        let id = d.track.as_ref().unwrap().id;
        d.set_beatgrid(id, Some(Beatgrid::new(120.0, 0.0)), None);
        d
    }

    #[test]
    fn loops_and_jumps_count_beats_on_a_floating_grid() {
        use crate::track::Pin;
        let mut d = deck_with_track(20.0);
        let id = d.track.as_ref().unwrap().id;
        // Beats 0–8 spread over 4.5 s (slower than the 120 BPM after them).
        let grid = Beatgrid::floating(120.0, &[Pin { beat: 0.0, time: 0.0 }, Pin { beat: 8.0, time: 4.5 }]);
        d.set_beatgrid(id, grid, None);
        d.handle(DeckCmd::Seek(1.0));
        let slow = 8.0 / 4.5 * 60.0;
        assert!((d.effective_bpm().unwrap() - slow).abs() < 1e-9);
        // 8 beats on: past the anchor, where beats are shorter.
        d.handle(DeckCmd::BeatJump(8.0));
        let at = 4.5 + (1.0 / 0.5625 + 8.0 - 8.0) * 0.5;
        assert!((d.pos_secs() - at).abs() < 1e-6, "{} vs {at}", d.pos_secs());
        assert!((d.effective_bpm().unwrap() - 120.0).abs() < 1e-9);
        d.handle(DeckCmd::BeatJump(-8.0));
        assert!((d.pos_secs() - 1.0).abs() < 1e-6);
        // A 4-beat loop in the slow part lasts 4 slow beats.
        d.handle(DeckCmd::AutoLoop(4.0));
        let (a, b) = d.active_loop().unwrap();
        assert!(((b - a) / SR - 4.0 * 0.5625).abs() < 1e-6, "{}", (b - a) / SR);
    }

    /// Render about `secs` of audio; returns the exact time rendered.
    fn run(d: &mut Deck, secs: f64) -> f64 {
        let mut buf = vec![0.0f32; 512];
        let blocks = (secs * SR / 256.0).round() as usize;
        for _ in 0..blocks {
            d.render(&mut buf);
        }
        blocks as f64 * 256.0 / SR
    }

    #[test]
    fn plays_at_tempo() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetTempo(0.5));
        d.handle(DeckCmd::Play);
        run(&mut d, 1.0);
        assert!((d.pos_secs() - 1.5).abs() < 0.01, "{}", d.pos_secs());
    }

    #[test]
    fn auto_loop_wraps() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(1.1));
        d.handle(DeckCmd::AutoLoop(1.0)); // 0.5 s loop from 1.0
        d.handle(DeckCmd::Play);
        run(&mut d, 2.0);
        let p = d.pos_secs();
        assert!((1.0..1.5).contains(&p), "{p}");
    }

    #[test]
    fn cue_standard_behaviour() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::CueDown); // sets cue at 2.0 (on a beat)
        d.handle(DeckCmd::CueUp);
        assert!((d.cue / SR - 2.0).abs() < 1e-6);
        d.handle(DeckCmd::CueDown); // preview
        assert!(d.playing);
        run(&mut d, 0.5);
        d.handle(DeckCmd::CueUp); // back to cue, paused
        assert!(!d.playing);
        assert!((d.pos_secs() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn hot_cue_is_quantised() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(3.1));
        d.handle(DeckCmd::HotCue(0));
        assert!((d.hot_cues[0].unwrap() / SR - 3.0).abs() < 1e-9);
        d.handle(DeckCmd::Seek(6.0));
        d.handle(DeckCmd::HotCue(0));
        assert!((d.pos_secs() - 3.0).abs() < 1e-9);
    }

    #[test]
    fn stops_at_end() {
        let mut d = deck_with_track(1.0);
        d.handle(DeckCmd::Seek(0.9));
        d.handle(DeckCmd::Play);
        run(&mut d, 0.5);
        assert!(!d.playing);
    }

    // ---------------------------------------------------------- key lock --

    /// Level of `freq` in the left channel.
    fn level_at(x: &[f32], freq: f64) -> f64 {
        let w = std::f64::consts::TAU * freq / SR;
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for f in x.chunks_exact(2) {
            let s0 = f[0] as f64 + 2.0 * w.cos() * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2).sqrt() / (x.len() / 2) as f64
    }

    #[test]
    fn a_muted_part_goes_quiet_without_a_click() {
        use std::f64::consts::TAU;
        // A tone in the voice's range, in the middle, over a bass.
        let tune = |t: f64| (0.2 * (TAU * 440.0 * t).sin() + 0.3 * (TAU * 55.0 * t).sin()) as f32;
        let mut d = deck_with(6.0, tune);
        let mut plain = deck_with(6.0, tune);
        let track = d.track.clone().unwrap();
        let parts = Arc::new(stems::separate(&track, 2, &stems::Job::default()).unwrap());
        d.handle(DeckCmd::SetStems(parts.clone()));
        for x in [&mut d, &mut plain] {
            x.handle(DeckCmd::Seek(2.0));
            x.handle(DeckCmd::Play);
        }
        // All parts on: the track itself.
        let (mut a, mut b) = (vec![0.0f32; 8192], vec![0.0f32; 8192]);
        d.render(&mut a);
        plain.render(&mut b);
        assert_eq!(a, b);
        let (voice, bass) = (level_at(&a, 440.0), level_at(&a, 55.0));

        let mut g = stems::ALL_ON;
        g[0] = 0.0;
        d.handle(DeckCmd::SetStemGains(g));
        let mut fade = vec![0.0f32; 1024];
        d.render(&mut fade);
        let jump = fade.chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.03, "a click: {jump}");
        let mut after = vec![0.0f32; 16384];
        d.render(&mut after);
        assert!(level_at(&after, 440.0) < voice * 0.1, "{} vs {voice}", level_at(&after, 440.0));
        assert!((level_at(&after, 55.0) / bass - 1.0).abs() < 0.12, "{} vs {bass}", level_at(&after, 55.0));

        // Another track: the parts go out to be freed elsewhere.
        assert!(d.take_stems_out().is_none());
        d.handle(DeckCmd::Load(Arc::new(Track::new(SR as u32, vec![0.0; 9600]))));
        assert!(d.take_stems_out().is_some_and(|p| Arc::ptr_eq(&p, &parts)));
        // Parts of a track no longer here are not taken up.
        d.handle(DeckCmd::SetStems(parts.clone()));
        assert!(d.stems.is_none() && d.take_stems_out().is_some());
    }

    #[test]
    fn parts_that_come_again_let_no_muted_voice_out() {
        use std::f64::consts::TAU;
        let voice = |t: f64| 0.2 * (TAU * 440.0 * t).sin();
        let bass = |t: f64| 0.3 * (TAU * 55.0 * t).sin();
        let track = deck_with(4.0, move |t| (voice(t) + bass(t)) as f32).track.clone().unwrap();
        let split = |t: &Track| stems::separate(t, 2, &stems::Job::default()).unwrap();
        let first = Arc::new(split(&track));
        let mut quiet = stems::ALL_ON;
        quiet[stems::VOCAL] = 0.0;
        let playing = |key_lock: bool, parts: Option<&Arc<Stems>>| {
            let mut d = Deck::new(SR, XfAssign::Thru);
            d.handle(DeckCmd::Load(track.clone()));
            d.handle(DeckCmd::SetKeyLock(key_lock));
            d.handle(DeckCmd::SetStemGains(quiet));
            if let Some(p) = parts {
                d.handle(DeckCmd::SetStems(p.clone()));
            }
            // New parts will come right at a peak of the voice.
            d.handle(DeckCmd::Seek(917.25 / 440.0 - 4096.0 / SR));
            d.handle(DeckCmd::Play);
            let mut x = vec![0.0f32; 4096 * 2];
            d.render(&mut x);
            (d, x)
        };
        let after = |d: &mut Deck| {
            let mut x = vec![0.0f32; 2048];
            d.render(&mut x);
            x
        };

        // The same parts once more, straight to the deck or in a rehearsal:
        // it plays on as one that was sent nothing.
        for (key_lock, rehearsal) in [(false, false), (true, false), (false, true), (true, true)] {
            let (mut d, _) = playing(key_lock, Some(&first));
            let (mut calm, _) = playing(key_lock, Some(&first));
            let again = Arc::new(split(&track));
            if rehearsal {
                let mut stand_in = Deck::new(SR, XfAssign::Thru);
                stand_in.stand_in_for(&mut d);
                stand_in.handle(DeckCmd::SetStems(again.clone()));
                assert!(stand_in.take_stems_out().is_some_and(|p| Arc::ptr_eq(&p, &first)));
                d.take_back_from(&mut stand_in);
            } else {
                d.handle(DeckCmd::SetStems(again.clone()));
            }
            assert!(d.stems.as_ref().is_some_and(|p| Arc::ptr_eq(p, &again)), "the new ones are taken up");
            assert!(d.take_stems_out().is_some_and(|p| Arc::ptr_eq(&p, &first)), "the old ones go out to be freed");
            let burst = after(&mut d).iter().zip(after(&mut calm)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(burst < 0.001, "key lock {key_lock}, rehearsal {rehearsal}: a burst of {burst}");
        }

        // A rehearsal that brought no other parts leaves the deck its own.
        let (mut d, _) = playing(false, Some(&first));
        let mut stand_in = Deck::new(SR, XfAssign::Thru);
        stand_in.stand_in_for(&mut d);
        d.take_back_from(&mut stand_in);
        assert!(d.take_stems_out().is_none() && d.stems.as_ref().is_some_and(|p| Arc::ptr_eq(p, &first)));

        // Parts that sound different, and the first ones, after the whole
        // track: a fade, not a click. (These ones find no voice.)
        let mut other = split(&deck_with(4.0, move |t| bass(t) as f32).track.clone().unwrap());
        other.track_id = track.id;
        let other = Arc::new(other);
        for (had, new) in [(Some(&first), &other), (None, &first)] {
            let (mut d, mut x) = playing(false, had);
            d.handle(DeckCmd::SetStems(new.clone()));
            x.extend(after(&mut d));
            let left: Vec<f32> = x.chunks_exact(2).map(|f| f[0]).skip(2048).collect();
            let jump = left.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(jump < 0.03, "a click: {jump}");
        }
    }

    #[test]
    fn parts_change_without_a_click_under_key_lock() {
        use std::f64::consts::TAU;
        let bass = |t: f64| 0.3 * (TAU * 55.0 * t).sin();
        let tune = move |t: f64| (0.2 * (TAU * 440.0 * t).sin() + bass(t)) as f32;
        for shift in [0.0, 2.0] {
            let mut d = deck_with(6.0, tune);
            let track = d.track.clone().unwrap();
            let split = |t: &Track| stems::separate(t, 2, &stems::Job::default()).unwrap();
            d.handle(DeckCmd::SetStems(Arc::new(split(&track))));
            d.handle(DeckCmd::SetKeyLock(true));
            d.handle(DeckCmd::SetKeyShift(shift));
            d.handle(DeckCmd::Seek(2.0));
            d.handle(DeckCmd::Play);
            let mut x = raw(&mut d, 0.3);
            // The voice off, on, off again before that fade is over; then
            // other parts (these ones find no voice), heard without a rest.
            for (voice, secs) in [(0.0, 0.3), (1.0, 0.002), (0.0, 0.002), (1.0, 0.3), (0.5, 0.3)] {
                let mut g = stems::ALL_ON;
                g[stems::VOCAL] = voice;
                d.handle(DeckCmd::SetStemGains(g));
                let (mut buf, mut left) = (vec![0.0f32; 96 * 2], (secs * SR) as usize);
                while left > 0 {
                    d.render_track(&track, &mut buf);
                    x.extend(buf.chunks_exact(2).map(|f| f[0]));
                    left = left.saturating_sub(96);
                }
            }
            let mut other = split(&deck_with(6.0, move |t| bass(t) as f32).track.clone().unwrap());
            other.track_id = track.id;
            d.handle(DeckCmd::SetStems(Arc::new(other)));
            x.extend(raw(&mut d, 0.3));
            assert!(d.kl.active);
            assert!(largest_step(&x) < 0.03, "a click, key moved by {shift}: {}", largest_step(&x));
        }
    }

    #[test]
    fn censored_words_go_quiet() {
        use std::f64::consts::TAU;
        let rms = |x: &[f32], from: f64, to: f64, start: f64| {
            let part = &x[((from - start) * SR) as usize..((to - start) * SR) as usize];
            (part.iter().map(|v| (v * v) as f64).sum::<f64>() / part.len() as f64).sqrt()
        };
        // Not split into stems: all of it goes quiet, without a click.
        let mut d = deck_with(4.0, sine(440.0));
        let id = d.track.as_ref().unwrap().id;
        let censor = Arc::new(Censor { track_id: id, zones: vec![(1.0, 1.5), (2.0, 2.2)], voice: true });
        d.handle(DeckCmd::SetCensor(Some(censor.clone())));
        d.handle(DeckCmd::Seek(0.5));
        d.handle(DeckCmd::Play);
        let x = capture(&mut d, 2.0);
        assert!(rms(&x, 0.6, 0.95, 0.5) > 0.3);
        assert!(rms(&x, 1.02, 1.48, 0.5) < 1e-4, "{}", rms(&x, 1.02, 1.48, 0.5));
        assert!(rms(&x, 1.6, 1.95, 0.5) > 0.3);
        assert!(rms(&x, 2.02, 2.18, 0.5) < 1e-4);
        let jump = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.05, "a click: {jump}");
        // Taken off: heard again; the old one goes out to be freed.
        d.handle(DeckCmd::SetCensor(None));
        assert!(d.take_censor_out().is_some_and(|c| Arc::ptr_eq(&c, &censor)));
        d.handle(DeckCmd::Seek(1.1));
        let x = capture(&mut d, 0.3);
        assert!(rms(&x, 1.15, 1.35, 1.1) > 0.3);
        // Another track's censoring does nothing here.
        d.handle(DeckCmd::SetCensor(Some(Arc::new(Censor { track_id: id + 1000, zones: vec![(0.0, 9.0)], voice: false }))));
        d.handle(DeckCmd::Seek(1.1));
        assert!(rms(&capture(&mut d, 0.3), 1.15, 1.35, 1.1) > 0.3);

        // Split into stems: only the voice goes, the bass plays on.
        let tune = |t: f64| (0.2 * (TAU * 440.0 * t).sin() + 0.3 * (TAU * 55.0 * t).sin()) as f32;
        let mut d = deck_with(6.0, tune);
        let track = d.track.clone().unwrap();
        d.handle(DeckCmd::SetStems(Arc::new(stems::separate(&track, 2, &stems::Job::default()).unwrap())));
        d.handle(DeckCmd::SetCensor(Some(Arc::new(Censor { track_id: track.id, zones: vec![(3.0, 4.5)], voice: true }))));
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::Play);
        let mut before = vec![0.0f32; 32768];
        d.render(&mut before);
        d.handle(DeckCmd::Seek(3.2));
        let mut warm = vec![0.0f32; 2048];
        d.render(&mut warm);
        let mut inside = vec![0.0f32; 32768];
        d.render(&mut inside);
        assert!(level_at(&inside, 440.0) < level_at(&before, 440.0) * 0.1);
        assert!((level_at(&inside, 55.0) / level_at(&before, 55.0) - 1.0).abs() < 0.12);
        // The levels the window asked for are left as they were.
        assert_eq!(d.stem_to, stems::ALL_ON);

        // A sandbox rehearsal: the stand-in censors the same, and what was
        // sent meanwhile stays with the deck after it.
        let first = d.censor.clone().unwrap();
        let mut stand_in = Deck::new(SR, XfAssign::Thru);
        stand_in.stand_in_for(&mut d);
        assert!(stand_in.censor.as_ref().is_some_and(|c| Arc::ptr_eq(c, &first)));
        let newer = Arc::new(Censor { track_id: track.id, zones: vec![(1.0, 2.0)], voice: false });
        stand_in.handle(DeckCmd::SetCensor(Some(newer.clone())));
        // (The core collects what is let go of after each batch of commands.)
        assert!(stand_in.take_censor_out().is_some_and(|c| Arc::ptr_eq(&c, &first)));
        d.take_back_from(&mut stand_in);
        assert!(d.censor.as_ref().is_some_and(|c| Arc::ptr_eq(c, &newer)));
        stand_in.drop_copy();
        assert!(stand_in.censor.is_none() && stand_in.take_censor_out().is_some());
    }

    fn deck_with(secs: f64, f: impl Fn(f64) -> f32) -> Deck {
        let frames = (secs * SR) as usize;
        let samples: Vec<f32> = (0..frames)
            .flat_map(|i| {
                let s = f(i as f64 / SR);
                [s, s]
            })
            .collect();
        let mut d = Deck::new(SR, XfAssign::Thru);
        d.handle(DeckCmd::Load(Arc::new(Track::new(SR as u32, samples))));
        let id = d.track.as_ref().unwrap().id;
        d.set_beatgrid(id, Some(Beatgrid::new(120.0, 0.0)), None);
        d
    }

    fn sine(freq: f64) -> impl Fn(f64) -> f32 {
        move |t| (std::f64::consts::TAU * freq * t).sin() as f32 * 0.5
    }

    /// Render `secs` and return the left channel.
    fn capture(d: &mut Deck, secs: f64) -> Vec<f32> {
        let mut buf = vec![0.0f32; 512];
        let blocks = (secs * SR / 256.0).round() as usize;
        let mut out = Vec::with_capacity(blocks * 256);
        for _ in 0..blocks {
            d.render(&mut buf);
            out.extend(buf.chunks_exact(2).map(|f| f[0]));
        }
        out
    }

    fn frequency(x: &[f32]) -> f64 {
        let crossings = x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        crossings as f64 / (x.len() as f64 / SR)
    }

    #[test]
    fn varispeed_changes_pitch() {
        let mut d = deck_with(10.0, sine(440.0));
        d.handle(DeckCmd::SetTempo(0.2));
        d.handle(DeckCmd::Play);
        let out = capture(&mut d, 1.0);
        let f = frequency(&out[out.len() / 2..]);
        assert!((f - 528.0).abs() < 5.0, "{f} Hz");
    }

    #[test]
    fn key_lock_keeps_pitch_at_any_tempo() {
        for tempo in [-0.3, 0.2, 0.5] {
            let mut d = deck_with(10.0, sine(440.0));
            d.handle(DeckCmd::SetKeyLock(true));
            d.handle(DeckCmd::SetTempo(tempo));
            d.handle(DeckCmd::Play);
            let out = capture(&mut d, 2.0);
            let f = frequency(&out[out.len() / 2..]);
            assert!((f - 440.0).abs() < 5.0, "tempo {tempo}: {f} Hz");
            let expected = 2.0 * (1.0 + tempo);
            assert!((d.pos_secs() - expected).abs() < 0.01, "tempo {tempo}: at {}", d.pos_secs());
        }
    }

    #[test]
    fn key_shift_changes_pitch_not_tempo() {
        let mut d = deck_with(10.0, sine(440.0));
        d.handle(DeckCmd::SetKeyShift(12.0));
        d.handle(DeckCmd::Play);
        let out = capture(&mut d, 2.0);
        let f = frequency(&out[out.len() / 2..]);
        assert!((f - 880.0).abs() < 8.0, "{f} Hz");
        assert!((d.pos_secs() - 2.0).abs() < 0.01, "{}", d.pos_secs());
    }

    /// Short 1 kHz bursts every half second: a click track.
    fn clicks(t: f64) -> f32 {
        let phase = t % 0.5;
        if t >= 0.25 && phase < 0.02 {
            let env = (std::f64::consts::PI * phase / 0.02).sin();
            ((std::f64::consts::TAU * 1000.0 * t).sin() * env) as f32 * 0.8
        } else {
            0.0
        }
    }

    /// Time (s) of the loudest 2 ms window within `±window` of `around`.
    fn burst_time(x: &[f32], around: f64, window: f64) -> f64 {
        let hop = (0.002 * SR) as usize;
        let from = (((around - window) * SR) as usize).min(x.len());
        let to = (((around + window) * SR) as usize).min(x.len());
        let mut best = (0.0f32, around);
        let mut i = from;
        while i + hop <= to {
            let e: f32 = x[i..i + hop].iter().map(|s| s * s).sum();
            if e > best.0 {
                best = (e, (i + hop / 2) as f64 / SR);
            }
            i += hop;
        }
        best.1
    }

    #[test]
    fn key_lock_plays_on_the_beat() {
        // Bursts sit at 0.5 s, 1.0 s, 1.5 s… of the track (their peak 10 ms
        // later). Start at 0.3 s, 25 % faster: what you hear must line up
        // with the playhead exactly as without key lock.
        let mut d = deck_with(10.0, clicks);
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::SetTempo(0.25));
        d.handle(DeckCmd::Seek(0.3));
        d.handle(DeckCmd::Play);
        let out = capture(&mut d, 1.5);
        for k in 1..=3 {
            let track_t = 0.5 * k as f64 + 0.01;
            let expected = (track_t - 0.3) / 1.25;
            let got = burst_time(&out, expected, 0.05);
            assert!((got - expected).abs() < 0.006, "burst {k}: heard at {got:.4}, expected {expected:.4}");
        }
    }

    #[test]
    fn key_lock_hot_cue_lands_on_time() {
        let mut d = deck_with(10.0, clicks);
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::Seek(1.4));
        d.handle(DeckCmd::HotCue(0)); // quantised to 1.5
        d.handle(DeckCmd::Seek(4.2));
        d.handle(DeckCmd::Play);
        capture(&mut d, 0.3);
        d.handle(DeckCmd::HotCue(0)); // back to 1.5 while playing
        let out = capture(&mut d, 0.6);
        let got = burst_time(&out, 0.01, 0.03);
        assert!((got - 0.01).abs() < 0.006, "heard at {got:.4}");
        let got = burst_time(&out, 0.51, 0.05);
        assert!((got - 0.51).abs() < 0.006, "second burst at {got:.4}");
    }

    #[test]
    fn key_lock_loops_stay_in_the_loop() {
        let mut d = deck_with(10.0, sine(220.0));
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::SetTempo(0.1));
        d.handle(DeckCmd::Seek(2.1));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::AutoLoop(0.25)); // 125 ms loop at 2.0 s: shorter than the latency
        let out = capture(&mut d, 2.0);
        let p = d.pos_secs();
        assert!((2.0..2.125).contains(&p), "{p}");
        let rms = (out[out.len() / 2..].iter().map(|s| s * s).sum::<f32>() / (out.len() / 2) as f32).sqrt();
        assert!(rms > 0.2, "rms {rms}");
        d.handle(DeckCmd::LoopExit);
        capture(&mut d, 0.5);
        assert!(d.pos_secs() > 2.5, "{}", d.pos_secs());
    }

    #[test]
    fn switching_key_lock_does_not_click() {
        let mut d = deck_with(10.0, sine(100.0));
        d.handle(DeckCmd::SetTempo(0.06));
        d.handle(DeckCmd::Play);
        let mut out = capture(&mut d, 0.5);
        d.handle(DeckCmd::SetKeyLock(true));
        out.extend(capture(&mut d, 0.5));
        d.handle(DeckCmd::Seek(5.0));
        out.extend(capture(&mut d, 0.5));
        d.handle(DeckCmd::SetKeyLock(false));
        out.extend(capture(&mut d, 0.5));
        d.handle(DeckCmd::Pause);
        out.extend(capture(&mut d, 0.1));
        let worst = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        // A 100 Hz sine at 0.5 moves at most ~0.007 per sample; a click jumps.
        assert!(worst < 0.03, "largest step {worst}");
        assert!(out.iter().all(|s| s.is_finite()));
    }

    // ------------------------------------------------- slip and loop roll --

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.002
    }

    #[test]
    fn slip_loop_returns_to_where_the_track_would_be() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(1.1));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::AutoLoop(1.0)); // 0.5 s loop from 1.0
        run(&mut d, 1.3);
        assert!((1.0..1.5).contains(&d.pos_secs()), "{}", d.pos_secs());
        d.handle(DeckCmd::LoopExit);
        assert!(close(d.pos_secs(), 2.4), "{}", d.pos_secs());
        assert!(d.slip_ghost.is_none());
    }

    #[test]
    fn loops_without_slip_stay_put() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(1.1));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::AutoLoop(1.0));
        run(&mut d, 1.3);
        let p = d.pos_secs();
        d.handle(DeckCmd::LoopExit);
        assert_eq!(d.pos_secs(), p);
    }

    #[test]
    fn slip_scratch_returns() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(1.0));
        d.handle(DeckCmd::Play);
        run(&mut d, 0.2);
        d.handle(DeckCmd::ScratchTouch(true));
        d.handle(DeckCmd::ScratchMove(-0.4));
        run(&mut d, 0.3);
        assert!(d.pos_secs() < 1.0, "{}", d.pos_secs());
        d.handle(DeckCmd::ScratchTouch(false));
        assert!(close(d.pos_secs(), 1.5), "{}", d.pos_secs());
    }

    #[test]
    fn slip_hot_cue_plays_while_held() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(3.0));
        d.handle(DeckCmd::HotCue(0)); // set, while paused: no slip
        d.handle(DeckCmd::HotCueRelease(0));
        assert!(close(d.pos_secs(), 3.0));
        d.handle(DeckCmd::Seek(5.0));
        d.handle(DeckCmd::Play);
        run(&mut d, 0.2);
        d.handle(DeckCmd::HotCue(0));
        assert!(close(d.pos_secs(), 3.0));
        run(&mut d, 0.3);
        d.handle(DeckCmd::HotCueRelease(0));
        assert!(close(d.pos_secs(), 5.5), "{}", d.pos_secs());
    }

    #[test]
    fn seeking_or_turning_slip_off_forgets_the_ghost() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(1.1));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::AutoLoop(1.0));
        run(&mut d, 0.7);
        d.handle(DeckCmd::SetSlip(false));
        let p = d.pos_secs();
        d.handle(DeckCmd::LoopExit);
        assert_eq!(d.pos_secs(), p);

        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::AutoLoop(1.0));
        run(&mut d, 0.3);
        d.handle(DeckCmd::Seek(7.0));
        d.handle(DeckCmd::LoopExit);
        assert!(close(d.pos_secs(), 7.0), "{}", d.pos_secs());
    }

    #[test]
    fn loop_roll_resumes_on_time() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::Play);
        let mut t = 2.0 + run(&mut d, 0.2);
        d.handle(DeckCmd::LoopRoll(0.25)); // 125 ms from 2.125
        t += run(&mut d, 0.5);
        let p = d.pos_secs();
        assert!((2.125..2.25).contains(&p), "{p}");
        d.handle(DeckCmd::LoopRollEnd);
        assert!(close(d.pos_secs(), t), "{} vs {t}", d.pos_secs());
        assert!(d.active_loop().is_none());
        assert!(d.loop_in.is_none(), "the roll must not leave a loop behind");
    }

    #[test]
    fn filter_knob_rolls_and_lets_go_on_time() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetColorFx(ColorFx::Roll));
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::Play);
        let mut t = 2.0 + run(&mut d, 0.2);
        d.handle(DeckCmd::SetFilter(0.3)); // second step: half a beat, 250 ms
        t += run(&mut d, 0.3);
        assert_eq!(d.fx_roll, Some(0.5));
        let (a, b) = d.active_loop().unwrap();
        assert!(close((b - a) / SR, 0.25), "{}", (b - a) / SR);
        d.handle(DeckCmd::SetFilter(-1.0)); // either side; all the way: 1/16
        t += run(&mut d, 0.2);
        assert_eq!(d.fx_roll, Some(0.0625));
        d.handle(DeckCmd::SetFilter(0.0));
        assert!(close(d.pos_secs(), t), "back on time: {} vs {t}", d.pos_secs());
        assert!(d.active_loop().is_none() && d.fx_roll.is_none());
    }

    #[test]
    fn filter_knob_pitches_without_changing_tempo() {
        let mut d = deck_with(10.0, sine(440.0));
        d.handle(DeckCmd::SetColorFx(ColorFx::Pitch));
        d.handle(DeckCmd::SetFilter(-1.0));
        d.handle(DeckCmd::Play);
        let out = capture(&mut d, 2.0);
        let f = frequency(&out[out.len() / 2..]);
        assert!((f - 220.0).abs() < 5.0, "an octave down: {f} Hz");
        assert!((d.pos_secs() - 2.0).abs() < 0.01, "{}", d.pos_secs());
    }

    #[test]
    fn loop_roll_inside_a_loop_restores_it() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(1.0));
        d.handle(DeckCmd::AutoLoop(2.0)); // 1.0 … 2.0
        d.handle(DeckCmd::Play);
        let mut t = 1.0 + run(&mut d, 0.6);
        d.handle(DeckCmd::LoopRoll(0.5));
        t += run(&mut d, 0.6); // the track underneath wraps at 2.0
        d.handle(DeckCmd::LoopRollEnd);
        assert_eq!(d.active_loop(), Some((SR, 2.0 * SR)));
        assert!(close(d.pos_secs(), t - 1.0), "{} vs {}", d.pos_secs(), t - 1.0);
    }

    #[test]
    fn changing_roll_size_stays_on_the_timeline() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(4.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::LoopRoll(0.5)); // 4.0 … 4.25
        run(&mut d, 0.4);
        d.handle(DeckCmd::LoopRoll(0.25)); // the track is at 4.4: 4.375 … 4.5
        assert!(close(d.pos_secs(), 4.4), "{}", d.pos_secs());
        assert_eq!(d.active_loop(), Some((4.375 * SR, 4.5 * SR)));
        run(&mut d, 0.3);
        d.handle(DeckCmd::LoopRollEnd);
        assert!(close(d.pos_secs(), 4.7), "{}", d.pos_secs());
    }

    #[test]
    fn slip_and_roll_together() {
        // Slip loop, then a roll inside it, then out of both.
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(1.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::AutoLoop(1.0)); // 1.0 … 1.5
        let mut t = 1.0 + run(&mut d, 0.2);
        d.handle(DeckCmd::LoopRoll(0.125));
        t += run(&mut d, 0.5);
        d.handle(DeckCmd::LoopRollEnd);
        // Back in the slip loop where it would be, wrapped once.
        assert!(close(d.pos_secs(), t - 0.5), "{} vs {}", d.pos_secs(), t - 0.5);
        assert!(d.loop_active);
        t += run(&mut d, 0.3);
        d.handle(DeckCmd::LoopExit);
        assert!(close(d.pos_secs(), t), "{} vs {t}", d.pos_secs());
    }

    #[test]
    fn beat_jump_moves_the_track_underneath() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(1.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::AutoLoop(1.0));
        let mut t = 1.0 + run(&mut d, 0.2);
        d.handle(DeckCmd::BeatJump(4.0)); // 2 s
        t += 2.0 + run(&mut d, 0.2);
        d.handle(DeckCmd::LoopExit);
        assert!(close(d.pos_secs(), t), "{} vs {t}", d.pos_secs());
    }

    #[test]
    fn key_lock_roll_comes_back_on_the_beat() {
        let mut d = deck_with(10.0, clicks);
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::SetTempo(0.1));
        d.handle(DeckCmd::Seek(0.3));
        d.handle(DeckCmd::Play);
        let mut out = capture(&mut d, 0.4);
        d.handle(DeckCmd::LoopRoll(1.0 / 16.0));
        out.extend(capture(&mut d, 0.3));
        d.handle(DeckCmd::LoopRollEnd);
        out.extend(capture(&mut d, 0.6));
        // After the roll, bursts at 1.5 s and 2.0 s of the track must be
        // heard exactly when they would have been without it.
        for track_t in [1.51, 2.01] {
            let expected = (track_t - 0.3) / 1.1;
            let got = burst_time(&out, expected, 0.05);
            assert!((got - expected).abs() < 0.006, "burst at {track_t}: heard {got:.4}, expected {expected:.4}");
        }
        assert!(out.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn rolls_and_slip_do_not_click() {
        // Different start offsets put the roll changes at different points
        // of the loop, including inside a wrap's fade.
        for (key_lock, offset) in [false, true].into_iter().flat_map(|k| (0..8).map(move |i| (k, i))) {
            let mut d = deck_with(10.0, sine(100.0));
            d.handle(DeckCmd::SetKeyLock(key_lock));
            d.handle(DeckCmd::SetSlip(true));
            d.handle(DeckCmd::Seek(1.0));
            d.handle(DeckCmd::Play);
            let mut out = capture(&mut d, 0.3 + offset as f64 * 256.0 / SR);
            for beats in [1.0 / 16.0, 0.25, 1.0 / 8.0] {
                d.handle(DeckCmd::LoopRoll(beats));
                out.extend(capture(&mut d, 0.2));
            }
            d.handle(DeckCmd::LoopRollEnd);
            out.extend(capture(&mut d, 0.2));
            d.handle(DeckCmd::AutoLoop(1.0));
            out.extend(capture(&mut d, 0.7));
            d.handle(DeckCmd::LoopExit);
            out.extend(capture(&mut d, 0.2));
            let worst = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
            let at = out.windows(2).position(|w| (w[1] - w[0]).abs() == worst).unwrap();
            assert!(worst < 0.03, "key lock {key_lock}, offset {offset}: largest step {worst} at {:.4}s", at as f64 / SR);
        }
    }

    // --------------------------------------------- the needle's position --

    /// A record with a needle on it: feeds the deck block by block.
    struct Needle {
        mode: TimecodeMode,
        pos: f64,
        drops: u32,
    }

    impl Needle {
        fn at(mode: TimecodeMode, pos: f64) -> Needle {
            Needle { mode, pos, drops: 1 }
        }

        fn drop_at(&mut self, pos: f64) {
            self.pos = pos;
            self.drops += 1;
        }

        fn feed(&self, speed: f64) -> Option<TimecodeFeed> {
            Some(TimecodeFeed { speed, pos: Some(self.pos), drops: self.drops, mode: self.mode })
        }

        /// Plays `secs` at the speed the decoder tells; the place goes on
        /// `drift` times as fast.
        fn play(&mut self, d: &mut Deck, secs: f64, speed: f64, drift: f64) -> Vec<f32> {
            (0..(secs / BLOCK).round() as usize)
                .flat_map(|_| {
                    d.set_timecode(self.feed(speed), BLOCK);
                    self.pos += speed * drift * BLOCK;
                    capture(d, BLOCK)
                })
                .collect()
        }
    }

    #[test]
    fn a_relative_needle_has_no_place() {
        let mut d = deck_with_track(60.0);
        let mut n = Needle::at(TimecodeMode::Relative, 30.0);
        n.play(&mut d, 1.0, 1.0, 1.0);
        n.drop_at(50.0);
        n.play(&mut d, 1.0, 1.0, 1.0);
        assert!((d.pos_secs() - 2.0).abs() < 0.01, "{}", d.pos_secs());
        assert!(!d.needle_holds);
        // Going over to smart is no drop, nor is coming back from off.
        n.mode = TimecodeMode::Smart;
        n.play(&mut d, 1.0, 1.0, 1.0);
        assert!((d.pos_secs() - 3.0).abs() < 0.01, "{}", d.pos_secs());
        d.set_timecode(None, BLOCK);
        n.drop_at(10.0);
        n.play(&mut d, 0.5, 1.0, 1.0);
        assert!((d.pos_secs() - 3.5).abs() < 0.02, "{}", d.pos_secs());
    }

    #[test]
    fn a_smart_needle_takes_the_track_along_once() {
        for key_lock in [false, true] {
            let mut d = deck_with(60.0, sine(100.0));
            d.handle(DeckCmd::SetKeyLock(key_lock));
            d.handle(DeckCmd::SetQuantize(false));
            let mut n = Needle::at(TimecodeMode::Smart, 1.0);
            let mut out = n.play(&mut d, 0.5, 1.0, 1.0);
            // A loop runs, and the needle inside it keeps it.
            d.handle(DeckCmd::Seek(20.0));
            d.handle(DeckCmd::HotCue(0));
            d.handle(DeckCmd::AutoLoop(4.0));
            out.extend(n.play(&mut d, 3.0, 1.0, 1.0));
            assert!((20.0..22.0).contains(&d.pos_secs()), "loops: {}", d.pos_secs());
            n.drop_at(21.0);
            out.extend(n.play(&mut d, 0.5, 1.0, 1.0));
            assert!((d.pos_secs() - 21.5).abs() < 0.02 && d.active_loop().is_some(), "{}", d.pos_secs());
            // Elsewhere: the track goes there, and out of the loop.
            n.drop_at(40.0);
            out.extend(n.play(&mut d, 1.0, 1.0, 1.0));
            assert!((d.pos_secs() - 41.0).abs() < 0.02 && d.active_loop().is_none(), "{}", d.pos_secs());
            // Once: a hot cue stays where it is.
            d.handle(DeckCmd::HotCue(0));
            out.extend(n.play(&mut d, 1.0, 1.0, 1.0));
            assert!((d.pos_secs() - 21.0).abs() < 0.02, "{}", d.pos_secs());
            // On the run-in: from the start.
            n.drop_at(-1.5);
            out.extend(n.play(&mut d, 0.5, 1.0, 1.0));
            assert!((d.pos_secs() - 0.5).abs() < 0.02, "{}", d.pos_secs());
            assert!(largest_step(&out) < 0.03, "key lock {key_lock}: a click of {}", largest_step(&out));
            // A new track plays on from its start.
            d.handle(DeckCmd::Load(Arc::new(Track::new(SR as u32, vec![0.1; 20 * SR as usize * 2]))));
            n.play(&mut d, 0.5, 1.0, 1.0);
            assert!((d.pos_secs() - 0.5).abs() < 0.02, "{}", d.pos_secs());
        }
    }

    #[test]
    fn an_absolute_needle_holds_the_track() {
        for key_lock in [false, true] {
            let mut d = deck_with(60.0, sine(100.0));
            d.handle(DeckCmd::SetKeyLock(key_lock));
            let mut n = Needle::at(TimecodeMode::Absolute, 10.0);
            let mut out = n.play(&mut d, 1.0, 1.0, 1.0);
            assert!((d.pos_secs() - n.pos).abs() < 0.02 && d.needle_holds, "{}", d.pos_secs());
            n.drop_at(30.0);
            out.extend(n.play(&mut d, 1.0, 1.0, 1.0));
            assert!((d.pos_secs() - n.pos).abs() < 0.02, "{}", d.pos_secs());
            // Nothing else moves it.
            d.handle(DeckCmd::HotCue(0));
            let cmds = [
                DeckCmd::Seek(5.0),
                DeckCmd::AutoLoop(1.0),
                DeckCmd::BeatJump(16.0),
                DeckCmd::HotCue(0),
                DeckCmd::LoopRoll(0.25),
                DeckCmd::LoopRollEnd,
                DeckCmd::Slice(3, 0.5),
                DeckCmd::LoopRollEnd,
                DeckCmd::ScratchTouch(true),
                DeckCmd::ScratchMove(0.2),
                DeckCmd::ScratchTouch(false),
                DeckCmd::Stop,
            ];
            for (i, c) in cmds.into_iter().enumerate() {
                out.extend(n.play(&mut d, 0.6, 1.0, 1.0));
                d.handle(c);
                out.extend(n.play(&mut d, 0.6, 1.0, 1.0));
                assert!((d.pos_secs() - n.pos).abs() < 0.02, "command {i}: {} for {}", d.pos_secs(), n.pos);
            }
            d.shift_secs(0.2);
            out.extend(n.play(&mut d, BLOCK, 1.0, 1.0));
            assert!((d.pos_secs() - n.pos).abs() < 0.02, "sync: {}", d.pos_secs());
            // The place runs a little faster than the speed tells (two sound
            // cards never agree): the deck keeps up, smoothly.
            out.extend(n.play(&mut d, 8.0, 1.0, 1.01));
            assert!((d.pos_secs() - n.pos).abs() < 0.03, "drifting: {} for {}", d.pos_secs(), n.pos);
            assert!(largest_step(&out) < 0.03, "key lock {key_lock}: a click of {}", largest_step(&out));
            let v = d.timecode.unwrap();
            assert!((v - 1.01).abs() < 0.002, "at an even speed: {v}");
            // Back and forth by hand.
            for v in [-2.0, 2.5, -1.0, 1.0] {
                n.play(&mut d, 0.4, v, 1.0);
                assert!((d.pos_secs() - n.pos).abs() < 0.03, "{v}: {} for {}", d.pos_secs(), n.pos);
            }
            // The mode let go: cues work again, from there on.
            n.mode = TimecodeMode::Relative;
            n.play(&mut d, BLOCK, 1.0, 1.0);
            assert!(!d.needle_holds);
            d.handle(DeckCmd::Seek(5.0));
            n.play(&mut d, 0.5, 1.0, 1.0);
            assert!((d.pos_secs() - 5.5).abs() < 0.02, "{}", d.pos_secs());
        }
    }

    #[test]
    fn a_loop_under_the_needle_does_not_come_alive_later() {
        for mode in [TimecodeMode::Relative, TimecodeMode::Smart] {
            for (name, before, meanwhile) in [
                ("pressed while it holds the track", vec![], vec![DeckCmd::AutoLoop(4.0)]),
                ("with a roll on top, still held", vec![], vec![DeckCmd::AutoLoop(4.0), DeckCmd::LoopRoll(0.5)]),
                ("one that ran before", vec![DeckCmd::Seek(23.0), DeckCmd::AutoLoop(4.0)], vec![]),
            ] {
                let what = format!("{mode:?}, {name}");
                let mut d = deck_with_track(60.0);
                let mut n = Needle::at(TimecodeMode::Relative, 20.0);
                n.play(&mut d, 0.1, 1.0, 1.0);
                before.into_iter().for_each(|c| {
                    d.handle(c);
                });
                n.mode = TimecodeMode::Absolute;
                n.play(&mut d, 0.5, 1.0, 1.0);
                meanwhile.into_iter().for_each(|c| {
                    d.handle(c);
                });
                n.play(&mut d, 0.5, 1.0, 1.0);
                assert!((d.pos_secs() - n.pos).abs() < 0.02 && d.active_loop().is_none(), "{what}");
                n.mode = mode;
                n.play(&mut d, 6.0, 1.0, 1.0);
                assert!((d.pos_secs() - n.pos).abs() < 0.05 && d.active_loop().is_none(), "{what}: {} for {}", d.pos_secs(), n.pos);
                d.handle(DeckCmd::LoopRollEnd);
                assert!((d.pos_secs() - n.pos).abs() < 0.05 && d.active_loop().is_none(), "{what}: the pad let go");
                // It is there to be switched on.
                d.handle(DeckCmd::Reloop);
                assert!(d.active_loop().is_some() && (20.0..=23.0).contains(&d.pos_secs()), "{what}: {}", d.pos_secs());
            }
        }
    }

    #[test]
    fn an_absolute_needle_off_the_track_waits() {
        let mut d = deck_with(20.0, sine(100.0));
        let mut n = Needle::at(TimecodeMode::Absolute, 5.0);
        n.play(&mut d, 0.2, 1.0, 1.0);
        n.drop_at(-1.0);
        n.play(&mut d, 0.1, 1.0, 1.0);
        let quiet = n.play(&mut d, 0.8, 1.0, 1.0);
        assert!(d.pos == 0.0 && !d.playing && quiet.iter().all(|x| x.abs() < 1e-3), "the run-in: {}", d.pos_secs());
        n.play(&mut d, 0.5, 1.0, 1.0);
        assert!((d.pos_secs() - n.pos).abs() < 0.02 && d.playing, "{} for {}", d.pos_secs(), n.pos);
        // Past the end, and back from there by hand.
        n.drop_at(25.0);
        n.play(&mut d, 0.1, 1.0, 1.0);
        let quiet = n.play(&mut d, 0.5, -2.0, 1.0);
        assert!((d.pos_secs() - 20.0).abs() < 1e-9 && !d.playing && quiet.iter().all(|x| x.abs() < 1e-3), "{}", d.pos_secs());
        n.play(&mut d, 2.5, -2.0, 1.0);
        assert!((d.pos_secs() - n.pos).abs() < 0.03 && d.playing, "{} for {}", d.pos_secs(), n.pos);
        // A track loaded under the needle starts there.
        d.handle(DeckCmd::Load(Arc::new(Track::new(SR as u32, vec![0.1; 40 * SR as usize * 2]))));
        n.play(&mut d, 0.1, 1.0, 1.0);
        assert!((d.pos_secs() - n.pos).abs() < 0.02, "{}", d.pos_secs());
        // No track: nothing to hold.
        d.handle(DeckCmd::Unload);
        n.play(&mut d, 0.1, 1.0, 1.0);
        assert!(!d.needle_holds && !d.playing);
    }

    // ------------------------------------------- saved loops and slicer --

    #[test]
    fn cue_loop_sets_or_jumps_and_loops() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetQuantize(true));
        // Empty pad: the cue goes on the nearest beat and loops from there.
        d.handle(DeckCmd::Seek(1.1));
        d.handle(DeckCmd::CueLoop { index: 0, beats: 1.0, hold: false });
        assert!(close(d.pos_secs(), 1.1), "no jump for a new cue");
        assert!(close(d.hot_cues[0].unwrap() / SR, 1.0));
        d.handle(DeckCmd::Play);
        run(&mut d, 1.0);
        assert!((1.0..1.5).contains(&d.pos_secs()), "{}", d.pos_secs());
        // Stored cue: jump back to it and loop a new size.
        d.handle(DeckCmd::LoopExit);
        d.handle(DeckCmd::Seek(4.0));
        d.handle(DeckCmd::CueLoop { index: 0, beats: 2.0, hold: false });
        assert!(close(d.pos_secs(), 1.0));
        run(&mut d, 1.3);
        assert!((1.0..2.0).contains(&d.pos_secs()), "{}", d.pos_secs());
        assert_eq!(d.active_loop().map(|(a, b)| ((a / SR * 1000.0).round(), (b / SR * 1000.0).round())), Some((1000.0, 2000.0)));
    }

    #[test]
    fn held_cue_loop_lets_the_track_run_on() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::HotCue(0));
        d.handle(DeckCmd::Seek(5.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::CueLoop { index: 0, beats: 0.5, hold: true });
        assert!(close(d.pos_secs(), 2.0));
        let t = run(&mut d, 0.6);
        assert!((2.0..2.25).contains(&d.pos_secs()), "{}", d.pos_secs());
        d.handle(DeckCmd::LoopRollEnd);
        assert!(close(d.pos_secs(), 5.0 + t), "{} vs {}", d.pos_secs(), 5.0 + t);
        assert!(d.active_loop().is_none());
    }

    #[test]
    fn cue_loop_in_slip_mode_comes_back() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::HotCue(0));
        d.handle(DeckCmd::SetSlip(true));
        d.handle(DeckCmd::Seek(5.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::CueLoop { index: 0, beats: 1.0, hold: false });
        assert!(close(d.pos_secs(), 2.0));
        let t = run(&mut d, 0.7);
        d.handle(DeckCmd::LoopExit);
        assert!(close(d.pos_secs(), 5.0 + t), "{} vs {}", d.pos_secs(), 5.0 + t);
    }

    #[test]
    fn saved_loops_save_arm_and_jump() {
        let mut d = deck_with_track(20.0);
        d.handle(DeckCmd::Seek(2.1));
        d.handle(DeckCmd::SavedLoop(0)); // no loop yet: makes a 4-beat one at 2.0
        assert_eq!(d.saved_loops[0], Some((2.0 * SR, 4.0 * SR)));
        assert!(d.loop_active);
        d.handle(DeckCmd::LoopExit);

        // Armed from before: engages when the playhead gets there.
        d.handle(DeckCmd::Seek(1.0));
        d.handle(DeckCmd::SavedLoop(0));
        d.handle(DeckCmd::Play);
        run(&mut d, 4.0);
        assert!((2.0..4.0).contains(&d.pos_secs()), "{}", d.pos_secs());

        // Jump to it from far away.
        d.handle(DeckCmd::LoopExit);
        d.handle(DeckCmd::Seek(12.0));
        d.handle(DeckCmd::SavedLoopJump(0));
        assert!(close(d.pos_secs(), 2.0));
        run(&mut d, 3.0);
        assert!((2.0..4.0).contains(&d.pos_secs()), "{}", d.pos_secs());

        d.handle(DeckCmd::SavedLoopDelete(0));
        assert_eq!(d.saved_loops[0], None);
    }

    #[test]
    fn saved_loop_keeps_the_current_loop() {
        let mut d = deck_with_track(20.0);
        d.handle(DeckCmd::Seek(5.0));
        d.handle(DeckCmd::LoopIn);
        d.handle(DeckCmd::Seek(6.4));
        d.handle(DeckCmd::LoopOut); // quantised to 6.5
        d.handle(DeckCmd::SavedLoop(3));
        assert_eq!(d.saved_loops[3], Some((5.0 * SR, 6.5 * SR)));
    }

    #[test]
    fn slicer_plays_its_slice_in_time() {
        // 1-beat slices (0.5 s): the 8 slices around 5.3 s run 4.0 … 8.0.
        let mut d = deck_with_track(20.0);
        d.handle(DeckCmd::Seek(5.0));
        d.handle(DeckCmd::Play);
        let mut t = 5.0 + run(&mut d, 0.3);
        d.handle(DeckCmd::Slice(6, 1.0)); // slice 7: 7.0 … 7.5, same phase
        assert!(close(d.pos_secs(), 7.0 + (t - 5.0)), "{}", d.pos_secs());
        assert_eq!(d.active_loop(), Some((7.0 * SR, 7.5 * SR)));
        t += run(&mut d, 0.6);
        assert!((7.0..7.5).contains(&d.pos_secs()), "{}", d.pos_secs());
        d.handle(DeckCmd::Slice(0, 1.0)); // switch: slice of the real position
        let real = t;
        let phase = (real - 4.0) % 0.5;
        assert!(close(d.pos_secs(), 4.0 + phase), "{} vs {}", d.pos_secs(), 4.0 + phase);
        t += run(&mut d, 0.2);
        d.handle(DeckCmd::LoopRollEnd);
        assert!(close(d.pos_secs(), t), "{} vs {t}", d.pos_secs());
        assert!(d.loop_in.is_none());
    }

    #[test]
    fn stored_cues_come_back() {
        use crate::command::CueSet;
        let mut d = deck_with_track(20.0);
        let id = d.track.as_ref().unwrap().id;
        let mut cues = CueSet { cue: Some(1.5), ..CueSet::default() };
        cues.hot_cues[2] = Some(8.0);
        cues.saved_loops[1] = Some((4.0, 6.0));
        cues.saved_loops[2] = Some((6.0, 5.0)); // nonsense: dropped
        let restore = |d: &mut Deck, track_id| {
            for point in cues.points() {
                d.handle(DeckCmd::RestoreCue { track_id, point });
            }
        };
        restore(&mut d, id + 1); // another track: ignored
        assert_eq!(d.hot_cues[2], None);
        restore(&mut d, id);
        assert_eq!(d.hot_cues[2], Some(8.0 * SR));
        assert_eq!(d.saved_loops[1], Some((4.0 * SR, 6.0 * SR)));
        assert_eq!(d.saved_loops[2], None);
        assert_eq!(d.cue, 1.5 * SR);
        assert_eq!(d.pos, 1.5 * SR, "parked on the cue point");
        // The analysis' automatic cue must not override a stored one.
        d.set_beatgrid(id, Some(Beatgrid::new(120.0, 0.0)), Some(0.5));
        assert_eq!(d.cue, 1.5 * SR);
    }

    #[test]
    fn scratching_bypasses_key_lock() {
        let mut d = deck_with(10.0, sine(440.0));
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::Play);
        capture(&mut d, 0.3);
        d.handle(DeckCmd::ScratchTouch(true));
        capture(&mut d, 0.05);
        assert!(!d.kl.active);
        d.handle(DeckCmd::ScratchTouch(false));
        capture(&mut d, 0.05);
        assert!(d.kl.active);
    }

    // ---------------------------------------------------------- scratches --

    /// Render `secs` ahead of the channel strip (its EQ shifts phases) and
    /// return the left channel.
    fn raw(d: &mut Deck, secs: f64) -> Vec<f32> {
        let track = d.track.clone().unwrap();
        let mut buf = vec![0.0f32; 512];
        let mut out = Vec::new();
        for _ in 0..(secs * SR / 256.0).round() as usize {
            d.render_track(&track, &mut buf);
            out.extend(buf.chunks_exact(2).map(|f| f[0]));
        }
        out
    }

    fn largest_step(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    /// A rising ramp: the level tells where in the track it is.
    fn ramp(t: f64) -> f32 {
        (t * 0.05) as f32
    }

    fn pattern(strokes: &[(f64, f64, Curve)], closed: &[[f64; 2]]) -> Pattern {
        let strokes: Vec<Stroke> = strokes.iter().map(|&(beats, travel, curve)| Stroke { beats, travel, curve }).collect();
        Pattern::new(&strokes, closed).unwrap()
    }

    fn built(id: &str) -> Pattern {
        let b = built_in().iter().find(|b| b.id == id).unwrap();
        Pattern::new(b.strokes, b.closed).unwrap()
    }

    fn press(d: &mut Deck, id: u32, pattern: Pattern, over: bool, quantize: bool) {
        d.handle(DeckCmd::ScratchPlay(Box::new(ScratchRun { id, pattern, over, quantize })));
    }

    fn tap(d: &mut Deck, pattern: Pattern, over: bool, quantize: bool) {
        press(d, 1, pattern, over, quantize);
        d.handle(DeckCmd::ScratchEnd(1));
    }

    /// How far into the pattern the deck is (`None`: no scratch, or waiting).
    fn scratch_beat(d: &Deck) -> Option<f64> {
        d.voice.state().and_then(|s| s.beat)
    }

    /// Beats between two places, whole ones aside.
    fn off_beat(a: f64, b: f64) -> f64 {
        (a - b - (a - b).round()).abs()
    }

    #[test]
    fn a_scratch_leaves_the_track_where_it_would_have_been() {
        for (key_lock, looped, tempo) in [(false, false, 0.0), (true, false, 0.0), (false, true, 0.0), (true, true, 0.07), (false, false, -0.12)] {
            let start = || {
                let mut d = deck_with(20.0, sine(220.0));
                d.handle(DeckCmd::SetTempo(tempo));
                d.handle(DeckCmd::SetKeyLock(key_lock));
                d.handle(DeckCmd::Seek(2.2));
                if looped {
                    d.handle(DeckCmd::AutoLoop(1.0));
                }
                d.handle(DeckCmd::Play);
                raw(&mut d, 0.1);
                d
            };
            let (mut d, mut twin) = (start(), start());
            tap(&mut d, built("chirp"), false, true);
            let (a, b) = (raw(&mut d, 1.8), raw(&mut twin, 1.8));
            let case = format!("key lock {key_lock}, loop {looped}, tempo {tempo}");
            assert!(a.iter().zip(&b).any(|(x, y)| (x - y).abs() > 0.1), "{case}: it was heard");
            assert!(d.voice.idle(), "{case}: and is over");
            assert!((d.pos - twin.pos).abs() < 1e-6, "{case}: {} vs {}", d.pos, twin.pos);
            assert_eq!(raw(&mut d, 0.3), raw(&mut twin, 0.3), "{case}: as if nothing had been");
        }
    }

    #[test]
    fn the_track_is_silent_under_a_scratch_unless_it_plays_over_it() {
        let still = pattern(&[(1.0, 0.0, Curve::Smooth)], &[]);
        for over in [false, true] {
            let mut d = deck_with(10.0, sine(220.0));
            let mut twin = deck_with(10.0, sine(220.0));
            for x in [&mut d, &mut twin] {
                x.handle(DeckCmd::Seek(1.0));
                x.handle(DeckCmd::Play);
                raw(x, 0.1);
            }
            tap(&mut d, still, over, false);
            let (a, b) = (raw(&mut d, 0.45), raw(&mut twin, 0.45));
            if over {
                assert_eq!(a, b, "a record held still adds nothing");
            } else {
                assert_eq!(peak(&a[(0.005 * SR) as usize..]), 0.0, "nor does the track sound");
            }
        }
    }

    #[test]
    fn a_scratch_starts_on_the_beat_to_the_frame() {
        // Backwards at normal speed from beat 3 (1.5 s): the level tells
        // where the head is, and so when it was put down.
        let back = pattern(&[(1.0, -1.0, Curve::Even)], &[]);
        for (from, tempo) in [(1.3, 0.0), (1.13, 0.25), (1.05 + 1e-3 + 0.05, 0.0)] {
            let mut d = deck_with(10.0, ramp);
            d.handle(DeckCmd::SetTempo(tempo));
            d.handle(DeckCmd::Seek(from));
            d.handle(DeckCmd::Play);
            press(&mut d, 1, back, false, true);
            let out = raw(&mut d, 0.45);
            let speed = 1.0 + tempo;
            let start = (1.5 - from) / speed * SR;
            let k = start as usize + 1000;
            let gone = (1.5 - out[k] as f64 / 0.05) / speed * SR;
            assert!((k as f64 - gone - start).abs() < 1.0, "from {from}: at {} for {start}", k as f64 - gone);
            assert!(out[..start as usize - 1].windows(2).all(|w| w[1] >= w[0]), "the track plays till then");
        }
        // A little late (a tenth of a beat): at once, that far into it.
        let mut d = deck_with(10.0, ramp);
        d.handle(DeckCmd::Seek(1.05));
        d.handle(DeckCmd::Play);
        press(&mut d, 1, back, false, true);
        let out = raw(&mut d, 256.0 / SR);
        assert!((scratch_beat(&d).unwrap() - 0.1 - 256.0 / SR * 2.0).abs() < 1e-9, "{:?}", scratch_beat(&d));
        assert!((out[255] as f64 / 0.05 - (0.95 - 255.0 / SR)).abs() < 1e-4, "{}", out[255] / 0.05);
        // Without quantize: here and now.
        let mut d = deck_with(10.0, ramp);
        d.handle(DeckCmd::Seek(1.3));
        d.handle(DeckCmd::Play);
        press(&mut d, 1, back, false, false);
        let out = raw(&mut d, 256.0 / SR);
        assert!((out[255] as f64 / 0.05 - (1.3 - 255.0 / SR)).abs() < 1e-4, "{}", out[255] / 0.05);
    }

    #[test]
    fn a_scratch_is_of_the_sound_at_the_playhead() {
        let anchor = |d: &Deck| d.voice.heads().last().unwrap() / SR;
        let start = |at: f64, cmds: &[DeckCmd]| {
            let mut d = deck_with(60.0, ramp);
            d.handle(DeckCmd::Seek(at));
            d.handle(DeckCmd::Play);
            cmds.iter().for_each(|c| drop(d.handle(c.clone())));
            raw(&mut d, 0.12);
            press(&mut d, 1, built("baby"), false, true);
            d
        };
        // A loop left behind, by a seek or as a stored one is recalled.
        for cmds in [&[DeckCmd::AutoLoop(4.0), DeckCmd::Seek(30.2)][..], &[DeckCmd::SavedLoop(0), DeckCmd::LoopExit, DeckCmd::Seek(30.2), DeckCmd::SavedLoop(0)]] {
            let mut d = start(4.0, cmds);
            assert!(d.active_loop().is_some_and(|l| l.1 < 7.0 * SR));
            raw(&mut d, 0.01);
            assert!((anchor(&d) - 30.5).abs() < 1e-6, "{}", anchor(&d));
        }
        // In the loop: the beat at its end is the one it begins with.
        let mut d = start(5.55, &[DeckCmd::AutoLoop(1.0)]);
        raw(&mut d, 0.01);
        assert!((anchor(&d) - 5.5).abs() < 1e-6, "{}", anchor(&d));

        // The deck jumps while the pattern waits: it is of what plays then.
        for (jump, at) in [(16.0, 12.5), (-4.0, 2.5), (0.25, 4.5)] {
            let mut d = start(4.13, &[]);
            raw(&mut d, 0.01);
            d.handle(DeckCmd::BeatJump(jump));
            raw(&mut d, 0.01);
            assert_eq!(scratch_beat(&d), None, "waits on");
            assert!((anchor(&d) - at).abs() < 1e-6, "{jump} beats: {}", anchor(&d));
            raw(&mut d, 0.3);
            let beat = d.pos_secs() * 2.0;
            assert!((scratch_beat(&d).unwrap() - beat.fract()).abs() < 1e-6, "{jump} beats: {:?} at {beat}", scratch_beat(&d));
        }
        // A pad pressed during a scratch goes on with its sound.
        let mut d = start(4.0, &[]);
        raw(&mut d, 0.5);
        let was = anchor(&d);
        press(&mut d, 2, built("tear"), false, true);
        raw(&mut d, 0.01);
        d.handle(DeckCmd::BeatJump(16.0));
        raw(&mut d, 0.6);
        assert_eq!((d.voice.state().unwrap().id, anchor(&d)), (2, was));
    }

    #[test]
    fn a_scratch_keeps_the_beat_in_a_loop_shorter_than_one() {
        let ways: [fn(f64) -> DeckCmd; 3] = [DeckCmd::AutoLoop, DeckCmd::LoopRoll, |b| DeckCmd::Slice(2, b)];
        for (way, start) in ways.into_iter().enumerate() {
            for lap in [0.25, 0.5, 0.75, 1.0, 1.5, 2.0] {
                for k in 0..24 {
                    // The other deck's beat: this one without the loop.
                    let (mut d, mut twin) = (deck_with(30.0, sine(220.0)), deck_with(30.0, sine(220.0)));
                    for x in [&mut d, &mut twin] {
                        x.handle(DeckCmd::Seek(4.0));
                        x.handle(DeckCmd::Play);
                        raw(x, 0.6);
                    }
                    d.handle(start(lap));
                    for x in [&mut d, &mut twin] {
                        raw(x, 0.2 + k as f64 * 0.057);
                    }
                    let case = format!("way {way}, {lap} beats, try {k}");
                    assert!(off_beat(d.beat_clock().unwrap().0, twin.pos_secs() * 2.0) < 1e-6, "{case}: the beat others go by");
                    press(&mut d, 1, built("baby"), false, true);
                    for x in [&mut d, &mut twin] {
                        raw(x, 0.7);
                    }
                    let off = off_beat(scratch_beat(&d).unwrap(), twin.pos_secs() * 2.0);
                    assert!(off < 1e-6, "{case}: {off} off the beat");
                    let (a, b) = d.active_loop().unwrap();
                    let at = d.voice.heads().nth(1).unwrap();
                    assert!((a - 1.0..b).contains(&at), "{case}: scratches at {at}, out of {a}..{b}");
                }
            }
        }
    }

    #[test]
    fn a_scratch_on_timecode_goes_with_the_record_and_ends_with_it() {
        let start = |quantize: bool| {
            let mut d = deck_with(20.0, sine(220.0));
            d.handle(DeckCmd::Seek(4.0));
            d.set_timecode(turning(1.05), BLOCK);
            raw(&mut d, 0.1);
            press(&mut d, 1, pattern(&[(4.0, 0.0, Curve::Even)], &[]), false, quantize);
            raw(&mut d, 0.01);
            d
        };
        // In time with the record as it turns.
        let mut d = start(true);
        raw(&mut d, 1.2);
        let beat = d.pos_secs() * 2.0;
        assert!(off_beat(scratch_beat(&d).unwrap(), beat) < 1e-3, "{:?} at {beat}", scratch_beat(&d));
        // Braked by hand, or turned back: a hand on the record ends it, one
        // still waiting for its beat too, and the track is heard again.
        for quantize in [false, true] {
            for to in [0.0, -1.0] {
                let mut d = start(quantize);
                assert_eq!(scratch_beat(&d).is_some(), !quantize);
                for k in 0..30 {
                    d.set_timecode(turning(1.05 + (to - 1.05) * (k + 1) as f64 / 30.0), BLOCK);
                    raw(&mut d, 256.0 / SR);
                }
                raw(&mut d, 0.02);
                assert!(d.voice.idle(), "quantize {quantize}, to {to}: {:?}", d.voice.state().map(|s| s.beat));
                assert_eq!(d.playing, to != 0.0);
            }
        }
        // On a record that stands a pad scratches in time with the others.
        let mut d = deck_with(20.0, sine(220.0));
        d.handle(DeckCmd::Seek(4.0));
        d.set_timecode(turning(0.0), BLOCK);
        press(&mut d, 1, built("baby"), false, false);
        raw(&mut d, 0.1);
        assert!(scratch_beat(&d).is_some());
    }

    #[test]
    fn a_tap_plays_once_and_a_held_pad_goes_round() {
        let mut d = deck_with(20.0, sine(220.0));
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::Play);
        // Pressed and let go of before the beat: still a whole pass.
        raw(&mut d, 0.3);
        tap(&mut d, built("baby"), false, true);
        assert_eq!(d.voice.state().map(|s| (s.id, s.beat)), Some((1, None)), "waiting");
        raw(&mut d, 0.4);
        assert!(scratch_beat(&d).is_some());
        raw(&mut d, 0.35);
        assert!(d.voice.idle());

        // Held: round and round, on the beat, till let go of; another pad's
        // release means nothing to it.
        press(&mut d, 2, built("baby"), false, true);
        let t = raw(&mut d, 3.2).len();
        d.handle(DeckCmd::ScratchEnd(1));
        assert!(t > 0 && scratch_beat(&d).is_some());
        let beat = d.pos_secs() * 2.0;
        assert!((scratch_beat(&d).unwrap() - beat.fract()).abs() < 1e-6, "{:?} at {beat}", scratch_beat(&d));
        raw(&mut d, 1.0);
        assert!(scratch_beat(&d).is_some());
        d.handle(DeckCmd::ScratchEnd(2));
        let left = (1.0 - scratch_beat(&d).unwrap()) * 0.5;
        raw(&mut d, left - 0.02);
        assert!(scratch_beat(&d).is_some(), "finishes the pass");
        raw(&mut d, 0.05);
        assert!(d.voice.idle());

        // Another pad during a scratch: the old one plays till the beat, and
        // the new one scratches on the same sound.
        press(&mut d, 1, built("baby"), false, false);
        raw(&mut d, 0.1);
        let anchor = |d: &Deck| d.voice.heads().nth(1).unwrap();
        let (first, id) = (anchor(&d), |d: &Deck| d.voice.state().unwrap().id);
        press(&mut d, 2, built("tear"), false, true);
        d.handle(DeckCmd::ScratchEnd(1));
        assert_eq!(id(&d), 1);
        raw(&mut d, 0.5);
        assert_eq!((id(&d), anchor(&d)), (2, first));
        d.handle(DeckCmd::ScratchStop);
        raw(&mut d, 0.01);
        assert!(d.voice.idle());
    }

    #[test]
    fn a_paused_deck_is_scratched_and_stays_put() {
        let mut d = deck_with(10.0, sine(220.0));
        d.handle(DeckCmd::Seek(3.0));
        tap(&mut d, built("baby"), false, true);
        let out = raw(&mut d, 0.25);
        assert!(peak(&out) > 0.4, "heard: {}", peak(&out));
        assert!(!d.playing && d.pos_secs() == 3.0);
        raw(&mut d, 0.3);
        assert!(d.voice.idle() && !d.playing && d.pos_secs() == 3.0);
        assert_eq!(peak(&raw(&mut d, 0.1)), 0.0);
        // Nothing to scratch.
        let mut empty = Deck::new(SR, XfAssign::Thru);
        tap(&mut empty, built("baby"), false, true);
        assert!(empty.voice.idle());
    }

    #[test]
    fn scratches_do_not_click() {
        // Ends away from where it began: jumps back on every pass.
        let away = pattern(&[(0.25, 0.4, Curve::Even), (0.125, 0.0, Curve::Even), (0.25, -0.1, Curve::Late)], &[[0.1, 0.15]]);
        let all: Vec<Pattern> = built_in().iter().map(|b| built(b.id)).chain([away]).collect();
        for (n, p) in all.iter().enumerate() {
            for (key_lock, playing, over, offset) in [(false, true, false, 0), (true, true, false, 3), (false, false, false, 5), (false, true, true, 7)] {
                let mut d = deck_with(20.0, sine(100.0));
                d.handle(DeckCmd::SetKeyLock(key_lock));
                d.handle(DeckCmd::Seek(2.0));
                if playing {
                    d.handle(DeckCmd::Play);
                }
                let mut out = raw(&mut d, 0.1 + offset as f64 * 256.0 / SR);
                press(&mut d, 1, *p, over, true);
                out.extend(raw(&mut d, 1.7));
                // Another one in its place, and that one again at once.
                press(&mut d, 2, built("scribble"), over, false);
                out.extend(raw(&mut d, 0.16));
                for _ in 0..4 {
                    press(&mut d, 2, *p, over, false);
                    out.extend(raw(&mut d, 256.0 / SR));
                }
                out.extend(raw(&mut d, 0.13));
                d.handle(DeckCmd::ScratchStop);
                out.extend(raw(&mut d, 0.1));
                press(&mut d, 1, *p, over, false);
                out.extend(raw(&mut d, 0.11));
                d.handle(DeckCmd::Seek(5.0));
                out.extend(raw(&mut d, 0.1));
                let worst = largest_step(&out);
                assert!(worst < 0.05, "pattern {n}, key lock {key_lock}, playing {playing}, over {over}: largest step {worst}");
                assert!(out.iter().all(|s| s.is_finite()) && d.voice.idle());
            }
        }
    }

    #[test]
    fn the_shut_fader_and_censored_words_are_silent() {
        // Shut for the second half of the beat.
        let mut d = deck_with(10.0, sine(220.0));
        d.handle(DeckCmd::Seek(2.0));
        tap(&mut d, pattern(&[(1.0, 1.0, Curve::Even)], &[[0.5, 1.0]]), false, false);
        let out = raw(&mut d, 0.55);
        assert!(peak(&out[(0.1 * SR) as usize..(0.24 * SR) as usize]) > 0.4);
        assert_eq!(peak(&out[(0.253 * SR) as usize..]), 0.0);

        // The words from 2.1 to 2.2 s are not to be heard, forwards or back.
        let mut d = deck_with(10.0, sine(220.0));
        let id = d.track.as_ref().unwrap().id;
        d.handle(DeckCmd::SetCensor(Some(Arc::new(Censor { track_id: id, zones: vec![(2.1, 2.2)], voice: true }))));
        d.handle(DeckCmd::Seek(2.0));
        tap(&mut d, pattern(&[(1.0, 1.0, Curve::Even), (1.0, -1.0, Curve::Even)], &[]), false, false);
        let out = raw(&mut d, 1.05);
        let part = |a: f64, b: f64| peak(&out[(a * SR) as usize..(b * SR) as usize]);
        assert!(part(0.02, 0.09) > 0.4 && part(0.22, 0.7) > 0.4 && part(0.92, 0.98) > 0.4);
        assert_eq!((part(0.103, 0.199), part(0.803, 0.899)), (0.0, 0.0));
    }

    #[test]
    fn a_hand_a_move_or_another_track_end_a_scratch() {
        let start = |playing: bool| {
            let mut d = deck_with(10.0, sine(220.0));
            d.handle(DeckCmd::Seek(3.0));
            d.handle(DeckCmd::HotCue(0));
            d.handle(DeckCmd::SavedLoop(0));
            d.handle(DeckCmd::LoopExit);
            if playing {
                d.handle(DeckCmd::Play);
            }
            press(&mut d, 1, built("baby"), false, false);
            raw(&mut d, 0.1);
            assert!(scratch_beat(&d).is_some());
            d
        };
        let ends = [
            DeckCmd::ScratchTouch(true),
            DeckCmd::Pause,
            DeckCmd::TogglePlay,
            DeckCmd::Seek(1.0),
            DeckCmd::Stop,
            DeckCmd::CueDown,
            DeckCmd::HotCue(0),
            DeckCmd::CueLoop { index: 0, beats: 1.0, hold: false },
            DeckCmd::SavedLoopJump(0),
            DeckCmd::ScratchStop,
        ];
        for (i, c) in ends.into_iter().enumerate() {
            let mut d = start(true);
            d.handle(c);
            assert!(d.voice.state().is_none(), "command {i}");
            raw(&mut d, 0.03);
            assert!(d.voice.idle(), "command {i}: the track is back");
        }
        // PLAY on a scratched deck that stands: it scratches on.
        let mut d = start(false);
        d.handle(DeckCmd::TogglePlay);
        assert!(d.playing && scratch_beat(&d).is_some());
        // Another track, or none: nothing of the old one is left at all.
        for c in [DeckCmd::Load(Arc::new(Track::new(SR as u32, vec![0.5; 48000]))), DeckCmd::Unload] {
            let mut d = start(true);
            d.handle(c);
            assert!(d.voice.idle());
        }
        // The track ends underneath: the pass is finished.
        let mut d = start(true);
        d.handle(DeckCmd::Seek(9.9));
        press(&mut d, 1, pattern(&[(1.0, -1.0, Curve::Even)], &[]), false, false);
        d.handle(DeckCmd::ScratchEnd(1));
        raw(&mut d, 0.3);
        assert!(!d.playing);
        assert!((scratch_beat(&d).unwrap() - 0.6).abs() < 0.02, "at the same tempo: {:?}", scratch_beat(&d));
        raw(&mut d, 0.3);
        assert!(d.voice.idle());
    }

    #[test]
    fn pausing_a_scratched_deck_does_not_let_the_track_out() {
        for key_lock in [false, true] {
            let mut d = deck_with(10.0, sine(220.0));
            d.handle(DeckCmd::SetKeyLock(key_lock));
            d.handle(DeckCmd::Seek(2.0));
            d.handle(DeckCmd::Play);
            press(&mut d, 1, pattern(&[(4.0, 0.0, Curve::Even)], &[]), false, false);
            raw(&mut d, 0.2);
            d.handle(DeckCmd::Pause);
            // In blocks shorter than the fade, too.
            let (track, mut buf, mut out) = (d.track.clone().unwrap(), vec![0.0f32; 128], Vec::new());
            for _ in 0..40 {
                d.render_track(&track, &mut buf);
                out.extend_from_slice(&buf);
            }
            assert_eq!(peak(&out), 0.0, "key lock {key_lock}");
            assert!(d.voice.idle());
        }
    }

    #[test]
    fn parts_switched_during_a_scratch_do_not_click() {
        use std::f64::consts::TAU;
        let tune = |t: f64| (0.2 * (TAU * 440.0 * t).sin() + 0.3 * (TAU * 55.0 * t).sin()) as f32;
        let mut d = deck_with(6.0, tune);
        let track = d.track.clone().unwrap();
        d.handle(DeckCmd::SetStems(Arc::new(stems::separate(&track, 2, &stems::Job::default()).unwrap())));
        d.handle(DeckCmd::Seek(2.0));
        press(&mut d, 1, pattern(&[(2.0, 2.0, Curve::Even)], &[]), false, false);
        let mut out = raw(&mut d, 0.2);
        for gain in [0.0, 1.0, 0.0] {
            let mut g = stems::ALL_ON;
            g[2] = gain; // the bass
            d.handle(DeckCmd::SetStemGains(g));
            out.extend(raw(&mut d, 0.05));
        }
        assert!(largest_step(&out) < 0.03, "{}", largest_step(&out));
        assert!(peak(&out[out.len() - 1000..]) < 0.3, "the bass is gone: {}", peak(&out[out.len() - 1000..]));
    }

    #[test]
    fn no_reverse_is_silent_on_the_way_back() {
        let scratch = |on: bool| {
            let mut d = deck_with(10.0, sine(220.0));
            d.handle(DeckCmd::SetNoReverse(on));
            d.handle(DeckCmd::Seek(5.0));
            d.handle(DeckCmd::ScratchTouch(true));
            let mut push = |by: f64| -> Vec<f32> {
                let mut out = Vec::new();
                for _ in 0..40 {
                    d.handle(DeckCmd::ScratchMove(by));
                    out.extend(raw(&mut d, 256.0 / SR));
                }
                out
            };
            let step = 256.0 / SR;
            let out = [push(step), push(-step), push(step)];
            let all: Vec<f32> = out.concat();
            assert!(largest_step(&all) < 0.05, "a click: {}", largest_step(&all));
            out.map(|x| peak(&x[x.len() / 2..]))
        };
        assert!(scratch(false).iter().all(|&p| p > 0.4));
        let [there, back, again] = scratch(true);
        assert!(there > 0.4 && back == 0.0 && again > 0.4, "{there} {back} {again}");

        // A pattern too: only its way there is heard.
        let mut d = deck_with(10.0, sine(220.0));
        d.handle(DeckCmd::SetNoReverse(true));
        d.handle(DeckCmd::Seek(5.0));
        tap(&mut d, built("baby"), false, false);
        let out = raw(&mut d, 0.5);
        assert!(peak(&out[..out.len() / 2]) > 0.4 && peak(&out[out.len() / 2 + 200..]) == 0.0);

        // The Backspin effect sounds as ever.
        let spin = |on: bool| {
            let mut d = deck_with(10.0, sine(220.0));
            d.handle(DeckCmd::SetNoReverse(on));
            d.handle(DeckCmd::Seek(5.0));
            d.handle(DeckCmd::Play);
            d.handle(DeckCmd::SetFx { slot: 0, kind: Some(FxKind::Backspin) });
            d.handle(DeckCmd::SetFxOn { slot: 0, on: true });
            raw(&mut d, 0.3)
        };
        assert_eq!(spin(true), spin(false));

        // Timecode turning back, under key lock, then forward again: what
        // was silent does not come back in the fade.
        let mut d = deck_with(10.0, sine(220.0));
        d.handle(DeckCmd::SetNoReverse(true));
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::Seek(5.0));
        d.set_timecode(turning(-1.0), BLOCK);
        raw(&mut d, 0.1);
        assert_eq!(peak(&raw(&mut d, 0.1)), 0.0);
        d.set_timecode(turning(1.0), BLOCK);
        let out = raw(&mut d, 0.1);
        assert!(peak(&out[..48]) < 0.1, "from silence: {}", peak(&out[..48]));
        assert!(largest_step(&out) < 0.05 && peak(&out[1000..]) > 0.4);
    }

    #[test]
    fn holding_the_beat_brings_the_deck_back_in_phase() {
        let phase = |d: &Deck| d.grid.unwrap().beat_at(d.pos_secs()).rem_euclid(1.0);
        let apart = |a: f64, b: f64| {
            let d = (a - b).abs();
            d.min(1.0 - d) * 0.5
        };
        let mut without = 0;
        for (n, (by, secs)) in [(-0.33, 0.21), (0.4, 0.37), (-0.07, 0.5), (0.12, 1.03), (-0.9, 0.66)].into_iter().enumerate() {
            for (hold, key_lock, looped) in [(true, false, false), (true, true, false), (true, false, true), (false, false, false)] {
                let start = || {
                    let mut d = deck_with_track(20.0);
                    d.handle(DeckCmd::SetTempo(0.03));
                    d.handle(DeckCmd::SetKeyLock(key_lock));
                    d.handle(DeckCmd::SetBeatHold(hold));
                    d.handle(DeckCmd::Seek(4.1));
                    d.handle(DeckCmd::Play);
                    if looped {
                        d.handle(DeckCmd::AutoLoop(2.0));
                    }
                    run(&mut d, 0.3);
                    d
                };
                let (mut d, mut twin) = (start(), start());
                d.handle(DeckCmd::ScratchTouch(true));
                d.handle(DeckCmd::ScratchMove(by));
                run(&mut d, secs);
                run(&mut twin, secs);
                let hand = d.pos_secs();
                d.handle(DeckCmd::ScratchTouch(false));
                assert!((d.pos_secs() - hand).abs() <= if looped { 0.5 } else { 0.2501 }, "stays where the hand put it");
                assert!(d.active_loop().is_none_or(|(a, b)| (a..b).contains(&d.pos)), "and in its loop");
                run(&mut d, 0.2);
                run(&mut twin, 0.2);
                let off = apart(phase(&d), phase(&twin));
                if hold {
                    assert!(off < 0.001, "{n}, key lock {key_lock}, loop {looped}: {off} s apart");
                } else if off > 0.001 {
                    without += 1;
                }
            }
        }
        assert_eq!(without, 5, "on its own the hand leaves it anywhere");

        // Where that would lead out of the loop or the track: the same place
        // in another beat. (From, to: where the hand leaves the record and
        // where it goes on; the track without the hand: `ghost`.)
        for (beats, ghost, from, to) in [(2.0, 4.1, 4.95, 4.6), (2.0, 4.4, 4.02, 4.4), (0.25, 4.03, 4.11, 4.03), (0.0, 4.4, 0.02, 0.4), (0.0, 4.1, 19.98, 19.6)] {
            let mut d = deck_with_track(20.0);
            d.handle(DeckCmd::SetBeatHold(true));
            d.handle(DeckCmd::Seek(4.0));
            if beats > 0.0 {
                d.handle(DeckCmd::AutoLoop(beats));
            }
            d.pos = ghost * SR;
            d.handle(DeckCmd::Play);
            d.handle(DeckCmd::ScratchTouch(true));
            d.pos = from * SR;
            d.handle(DeckCmd::ScratchTouch(false));
            assert!((d.pos_secs() - to).abs() < 1e-6, "loop {beats}, from {from}: {} for {to}", d.pos_secs());
        }

        // Stopped under the hand, or sent elsewhere: it stays there.
        let mut d = deck_with_track(20.0);
        d.handle(DeckCmd::SetBeatHold(true));
        d.handle(DeckCmd::Seek(4.1));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::ScratchTouch(true));
        d.handle(DeckCmd::ScratchMove(0.2));
        run(&mut d, 0.33);
        d.handle(DeckCmd::Seek(7.123));
        d.handle(DeckCmd::ScratchTouch(false));
        assert!((d.pos_secs() - 7.123).abs() < 1e-9);
    }

    #[test]
    fn a_loop_made_under_the_hand_is_not_left_when_it_lets_go() {
        for (k, beats) in (0..60).map(|k| (k, [0.25, 0.5, 0.75, 1.0, 1.5][k % 5])) {
            let mut d = deck_with_track(20.0);
            d.handle(DeckCmd::SetBeatHold(true));
            d.handle(DeckCmd::Seek(4.0));
            d.handle(DeckCmd::Play);
            run(&mut d, 0.1 + k as f64 * 0.013);
            let mut twin = d.pos_secs();
            d.handle(DeckCmd::ScratchTouch(true));
            d.handle(DeckCmd::ScratchMove(if k % 2 == 0 { -0.1 } else { 0.17 }));
            twin += run(&mut d, 0.1);
            d.handle(DeckCmd::AutoLoop(beats));
            twin += run(&mut d, 0.15);
            d.handle(DeckCmd::ScratchTouch(false));
            for _ in 0..40 {
                let (a, b) = d.active_loop().unwrap();
                assert!((a - 1.0..b).contains(&d.pos), "try {k}, loop of {beats}: at {}, out of {a}..{b}", d.pos);
                twin += run(&mut d, 0.02);
            }
            // (A place in a loop is worth the part of a beat that goes into
            // both.)
            let unit = if beats == 1.0 { 1.0 } else if beats % 0.5 == 0.0 { 0.5 } else { 0.25 };
            let off = (twin * 2.0 - d.pos_secs() * 2.0).rem_euclid(unit);
            assert!(off.min(unit - off) < 0.001, "try {k}, loop of {beats}: {off} beats off");
        }
    }

    // --------------------------------------------------------- metronome --

    /// Times (seconds of output) where clicks start in a quiet track.
    fn click_onsets(d: &mut Deck, secs: f64) -> Vec<f64> {
        let out = capture(d, secs);
        let mut onsets = Vec::new();
        let mut quiet = usize::MAX;
        for (i, s) in out.iter().enumerate() {
            if s.abs() > 1e-4 {
                if quiet > (0.05 * SR) as usize {
                    onsets.push(i as f64 / SR);
                }
                quiet = 0;
            } else {
                quiet = quiet.saturating_add(1);
            }
        }
        onsets
    }

    #[test]
    fn metronome_follows_grid_and_tempo() {
        for (tempo, key_lock) in [(0.0, false), (0.25, false), (0.25, true)] {
            let mut d = deck_with(6.0, |_| 0.0);
            let id = d.track.as_ref().unwrap().id;
            d.set_beatgrid(id, Some(Beatgrid::new(120.0, 0.1)), None);
            d.handle(DeckCmd::SetTempo(tempo));
            d.handle(DeckCmd::SetKeyLock(key_lock));
            d.handle(DeckCmd::SetMetronome(true));
            d.handle(DeckCmd::Play);
            let onsets = click_onsets(&mut d, 2.0);
            let expect: Vec<f64> = (0..).map(|k| (0.1 + k as f64 * 0.5) / (1.0 + tempo)).take_while(|&t| t < 1.95).collect();
            assert_eq!(onsets.len(), expect.len(), "tempo {tempo} kl {key_lock}: {onsets:?}");
            for (a, b) in onsets.iter().zip(&expect) {
                assert!((a - b).abs() < 0.001, "tempo {tempo} kl {key_lock}: {onsets:?} vs {expect:?}");
            }
        }
    }

    #[test]
    fn metronome_is_quiet_when_off_or_paused() {
        let mut d = deck_with(3.0, |_| 0.0);
        d.handle(DeckCmd::Play);
        assert!(click_onsets(&mut d, 1.0).is_empty());
        d.handle(DeckCmd::Pause);
        d.handle(DeckCmd::SetMetronome(true));
        assert!(click_onsets(&mut d, 1.0).is_empty());
    }

    // ----------------------------------------------------------- effects --

    #[test]
    fn brake_slows_to_a_stop_and_switches_off() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetKeyLock(true));
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::Play);
        run(&mut d, 0.1);
        let from = d.pos_secs();
        d.handle(DeckCmd::SetFx { slot: 1, kind: Some(FxKind::Brake) }); // 2 beats = 1 s
        d.handle(DeckCmd::SetFxOn { slot: 1, on: true });
        assert!(d.spin.is_some());
        run(&mut d, 0.5);
        assert!(d.playing);
        run(&mut d, 0.6);
        assert!(!d.playing, "stopped after the brake");
        assert!(!d.fx.slots[1].on, "brake switched itself off");
        // Slowing evenly from full speed covers half the distance.
        assert!((d.pos_secs() - from - 0.5).abs() < 0.02, "{}", d.pos_secs() - from);
    }

    #[test]
    fn backspin_runs_backwards_then_stops() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(5.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::SetFx { slot: 0, kind: Some(FxKind::Backspin) }); // 1 beat
        d.handle(DeckCmd::SetFxOn { slot: 0, on: true });
        run(&mut d, 0.1);
        assert!(d.pos_secs() < 5.0, "{}", d.pos_secs());
        run(&mut d, 0.5);
        assert!(!d.playing && !d.fx.slots[0].on);
        // 3× backwards, easing out over half a second: half a second back.
        assert!((d.pos_secs() - 4.5).abs() < 0.03, "{}", d.pos_secs());
    }

    #[test]
    fn tape_stop_holds_then_spins_back_up() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::SetFx { slot: 2, kind: Some(FxKind::Tape) });
        d.handle(DeckCmd::SetFxParam { slot: 2, index: 0, value: 1.0 }); // half a second
        d.handle(DeckCmd::SetFxOn { slot: 2, on: true });
        run(&mut d, 0.6);
        let stopped = d.pos_secs();
        assert!((stopped - 2.25).abs() < 0.02, "slowed over half a second: {stopped}");
        run(&mut d, 1.0);
        assert!(d.playing && d.fx.slots[2].on, "holds, still on");
        assert!((d.pos_secs() - stopped).abs() < 1e-6, "standing still");
        // Off: back up to speed over a quarter of a second, playing on.
        d.handle(DeckCmd::SetFxOn { slot: 2, on: false });
        run(&mut d, 0.25);
        assert!(d.spin.is_none() && d.playing);
        assert!((d.pos_secs() - stopped - 0.125).abs() < 0.02, "{}", d.pos_secs() - stopped);
        let p = d.pos_secs();
        let t = run(&mut d, 0.5);
        assert!((d.pos_secs() - p - t).abs() < 0.01, "full speed again");
    }

    #[test]
    fn brake_does_nothing_on_a_paused_deck() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetFx { slot: 0, kind: Some(FxKind::Brake) });
        d.handle(DeckCmd::SetFxOn { slot: 0, on: true });
        assert!(d.spin.is_none() && !d.fx.slots[0].on);
        // Switched off half way, the deck plays on at full speed.
        d.handle(DeckCmd::Play);
        d.handle(DeckCmd::SetFxOn { slot: 0, on: true });
        run(&mut d, 0.3);
        d.handle(DeckCmd::SetFxOn { slot: 0, on: false });
        let p = d.pos_secs();
        let t = run(&mut d, 0.5);
        assert!(d.playing && (d.pos_secs() - p - t).abs() < 0.01);
    }

    #[test]
    fn deck_effects_follow_the_tempo() {
        // An echo of one beat on a 120 BPM track pitched to 150 BPM repeats
        // after 0.4 s.
        let mut d = deck_with(3.0, |t| if t < 0.001 { 0.8 } else { 0.0 });
        d.handle(DeckCmd::SetTempo(0.25));
        d.handle(DeckCmd::SetFx { slot: 0, kind: Some(FxKind::Echo) });
        d.handle(DeckCmd::SetFxParam { slot: 0, index: 1, value: 1.0 });
        d.handle(DeckCmd::SetFxOn { slot: 0, on: true });
        d.handle(DeckCmd::Play);
        let out = capture(&mut d, 1.0);
        let loudest = |a: f64, b: f64| {
            let (a, b) = ((a * SR) as usize, (b * SR) as usize);
            (a..b).max_by(|&i, &j| out[i].abs().total_cmp(&out[j].abs())).map(|i| i as f64 / SR)
        };
        let t = loudest(0.2, 0.6).unwrap();
        assert!((t - 0.4).abs() < 0.003, "{t}");
    }
}
