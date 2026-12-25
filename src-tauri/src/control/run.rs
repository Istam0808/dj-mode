//! Running scripts: what an action does to the decks, the mixer and the
//! window, what happens when the button is let go, and whether its light
//! is on.

use std::collections::HashMap;

use dj_engine::{TimecodeMode, XfAssign, FX_SLOTS, HOT_CUES, SAMPLER_PADS, SAVED_LOOPS};
use serde::Serialize;

use super::script::{Arg, Call, Cond, DeckRef, Query, Stmt, Verb};
use crate::commands::{DeckAction, MixerAction};
use crate::UI_DECKS as DECKS;

/// 33⅓ rpm: one platter turn is 1.8 s of audio.
const SECS_PER_TURN: f64 = 1.8;
/// A jog that stops turning lets go of the bend / scratch after this long.
const JOG_IDLE: f64 = 0.08;

/// What the engine reports about a deck.
#[derive(Clone, Debug, Default)]
pub struct DeckView {
    pub loaded: bool,
    pub playing: bool,
    pub sync: bool,
    pub quantize: bool,
    pub key_lock: bool,
    pub slip: bool,
    pub metronome: bool,
    pub pfl: bool,
    pub looping: bool,
    pub at_cue: bool,
    /// Fraction (0.05 = +5 %).
    pub tempo: f64,
    pub key_shift: f64,
    pub position: f64,
    pub duration: f64,
    pub hot_cues: [bool; HOT_CUES],
    pub saved_loops: [bool; SAVED_LOOPS],
    pub fx_on: [bool; FX_SLOTS],
    pub roll: Option<f64>,
    pub stems: StemLevels,
    /// The automatic scratch playing: its pad (or the editor's run).
    pub scratch: Option<u32>,
    pub no_reverse: bool,
    pub beat_hold: bool,
    /// The hot cues' colours, kept while some controller has coloured pads.
    pub hot_colors: [[u8; 3]; HOT_CUES],
    pub timecode_mode: TimecodeMode,
}

/// Stem levels, 0…1 (all on by default).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StemLevels(pub [f32; dj_engine::stems::STEMS]);

impl Default for StemLevels {
    fn default() -> Self {
        StemLevels(dj_engine::stems::ALL_ON)
    }
}

fn stem_index(args: &[Arg]) -> Option<usize> {
    let name = args.first()?.word()?;
    dj_engine::stems::NAMES.iter().position(|n| *n == name)
}

/// Only stem `k` on.
fn only(k: usize) -> [f32; dj_engine::stems::STEMS] {
    std::array::from_fn(|i| if i == k { 1.0 } else { 0.0 })
}

/// What the window sets and the engine does not report, kept so that
/// relative moves and toggles work (engine units).
#[derive(Clone, Debug)]
pub struct DeckMirror {
    pub volume: f32,
    pub gain_db: f32,
    pub eq: [f32; 3],
    pub filter: f32,
    /// EQ before a kill switch took it out.
    pub killed: [Option<f32>; 3],
    pub pitch_range: f64,
    pub vinyl: bool,
    pub loop_beats: f64,
    pub jump_beats: f64,
    pub touched: bool,
    /// The touch reached the engine as a scratch.
    pub scratching: bool,
    /// Jog: last movement, and what it started.
    pub jog_at: f64,
    pub jog_bend: bool,
    pub jog_scratch: bool,
}

impl Default for DeckMirror {
    fn default() -> Self {
        DeckMirror {
            volume: 1.0,
            gain_db: 0.0,
            eq: [0.0; 3],
            filter: 0.0,
            killed: [None; 3],
            pitch_range: 0.08,
            vinyl: true,
            loop_beats: 4.0,
            jump_beats: 4.0,
            touched: false,
            scratching: false,
            jog_at: f64::NEG_INFINITY,
            jog_bend: false,
            jog_scratch: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Mirror {
    pub decks: [DeckMirror; DECKS],
    pub crossfader: f32,
    pub master_volume: f32,
    pub phones_volume: f32,
    pub phones_mix: f32,
}

impl Default for Mirror {
    fn default() -> Self {
        Mirror { decks: Default::default(), crossfader: 0.0, master_volume: 0.8, phones_volume: 0.8, phones_mix: 0.0 }
    }
}

impl Mirror {
    /// Follow an action sent to a deck (from the window or a script).
    pub fn note_deck(&mut self, deck: usize, a: &DeckAction) {
        let Some(d) = self.decks.get_mut(deck) else { return };
        match *a {
            DeckAction::SetVolume(v) => d.volume = v,
            DeckAction::SetGainDb(g) => d.gain_db = g,
            DeckAction::SetEq { band, value } if band < 3 => {
                d.eq[band] = value;
                if value > -1.0 {
                    d.killed[band] = None;
                }
            }
            DeckAction::SetFilter(f) => d.filter = f,
            _ => {}
        }
    }

    pub fn note_mixer(&mut self, a: &MixerAction) {
        match *a {
            MixerAction::Crossfader(x) => self.crossfader = x,
            MixerAction::MasterVolume(v) => self.master_volume = v,
            MixerAction::HeadphoneVolume(v) => self.phones_volume = v,
            MixerAction::HeadphoneMix(v) => self.phones_mix = v,
            _ => {}
        }
    }
}

/// Everything a script can see and change.
#[derive(Clone, Debug, Default)]
pub struct World {
    pub decks: [DeckView; DECKS],
    pub master_fx_on: [bool; FX_SLOTS],
    /// Sampler pads that play.
    pub sampler: [bool; SAMPLER_PADS],
    /// The sandbox is on.
    pub sandbox: bool,
    /// A live stream is on.
    pub broadcast: bool,
    /// The picture is being recorded.
    pub video_record: bool,
    pub video: VideoView,
    pub karaoke: KaraokeView,
    /// The event schedule is running.
    pub schedule: bool,
    /// An announcement is heard.
    pub announcing: bool,
    /// Guests' requests not read yet.
    pub requests: usize,
    pub scratch: ScratchWorld,
    pub mirror: Mirror,
    pub vars: HashMap<String, f64>,
    /// Seconds (any steady clock), for the jog.
    pub now: f64,
}

/// The video output, as the scripts see it.
#[derive(Clone, Debug, Default)]
pub struct VideoView {
    pub open: bool,
    /// The singer's screen is open.
    pub singer: bool,
    pub fx: Vec<String>,
    /// The video crossfader, 0…1.
    pub manual: f64,
    /// The slides are on over films.
    pub slides: bool,
}

/// The karaoke queue, as the scripts see it.
#[derive(Clone, Debug, Default)]
pub struct KaraokeView {
    /// A singer is singing (or starting).
    pub singing: bool,
    /// Singers waiting in the queue.
    pub waiting: usize,
    /// Censoring is on.
    pub censor: bool,
}

/// The scratch settings and banks, as the scripts see them (`crate::scratch`
/// and `crate::scratch_bank` keep it up to date).
#[derive(Clone, Debug, Default)]
pub struct ScratchWorld {
    pub over: bool,
    pub quantize: bool,
    /// Per deck: the pad of the active bank whose file is on it.
    pub on: [Option<usize>; DECKS],
    /// Per deck: a track is put aside for it.
    pub back: [bool; DECKS],
}

/// What a script asks of the scratches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScratchAction {
    /// A pad of the page SCRATCH.
    Pad { deck: usize, pad: usize, down: bool },
    Stop(usize),
    Over(bool),
    Quantize(bool),
    /// The deck across onto this one.
    Clone { to: usize },
    /// The file of a pad of the active bank.
    Bank { deck: usize, pad: usize },
    /// The track from before the bank.
    BankBack(usize),
    BankNext,
}

/// What a script asks of the karaoke queue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KaraokeAction {
    /// The next singer.
    Next,
    /// End the song.
    Skip,
    /// Censoring on or off.
    Censor(bool),
}

/// What a script asks of the video output.
#[derive(Clone, Debug, PartialEq)]
pub enum VideoAction {
    /// Open or close the window.
    Window(bool),
    /// Open or close the singer's screen.
    Singer(bool),
    Fx { name: String, on: bool },
    /// The slides over films, on or off.
    Slides(bool),
    /// The video crossfader to the other side.
    Transition,
    /// The video crossfader, 0…1.
    Crossfader(f64),
}

/// What set a script off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// A key, a pad or a button went down.
    Press,
    /// A fader or knob, 0…1.
    Abs(f64),
    /// An encoder moved this many steps.
    Rel(f64),
}

/// A value the window shows but did not set.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    pub deck: Option<usize>,
    /// volume, gainDb, eq, filter, crossfader, masterVolume, phonesVolume,
    /// phonesMix, loopBeats, jumpBeats, vinyl.
    pub key: &'static str,
    pub band: Option<usize>,
    pub value: f64,
}

/// What only the window can do.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Ui {
    Pad { deck: usize, index: usize, down: bool, shift: bool },
    PadPage { deck: usize, page: String },
    Sampler { deck: usize, index: usize, down: bool },
    Browse { by: i32 },
    Load { deck: usize },
    LoadFree,
    /// The window's layout: simple, normal, live or next.
    Layout { name: String },
    /// This file onto the deck (from the phone remote).
    LoadPath { deck: usize, path: String },
    /// Sandbox on or off (the window keeps what to put back).
    Sandbox { on: bool },
    /// The live stream on or off, with the saved settings.
    Broadcast { on: bool },
    /// Recording the picture (the window draws it).
    VideoRecord { on: bool },
    /// The scratch view by the crossfader (none: the other way round).
    ScratchView { on: Option<bool> },
    /// Effect parameter of the deck's first slot with an effect: `value`
    /// 0…1, or `by` encoder steps.
    FxParam { deck: usize, index: usize, value: Option<f64>, by: Option<f64> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Deck(usize, DeckAction),
    Mixer(MixerAction),
    Shown(Shown),
    Ui(Ui),
    /// MIDI clock: start (on the next bar) or stop.
    Clock(bool),
    Video(VideoAction),
    Karaoke(KaraokeAction),
    /// The event schedule started or stopped.
    Schedule(bool),
    /// Say a phrase kept ready (from 0) in the hall, or (None) stop.
    Announce(Option<usize>),
    /// What the needle's place on the record does to a deck.
    TimecodeMode(usize, TimecodeMode),
    /// This deck into the phrase of the other one that plays.
    PhraseSync(usize),
    /// The track of deck `to` goes well after that of `from`: link them,
    /// forget it, or (None) the other way round.
    LinkTracks { from: usize, to: usize, on: Option<bool> },
    Scratch(ScratchAction),
}

/// What to do when the button that ran a script is let go.
#[derive(Clone, Debug, PartialEq)]
pub enum Release {
    Effect(Effect),
    /// A variable held at 1 (`shift`, `hold x`) goes back to 0.
    Var(String),
    Touch(usize),
    /// A statement that asks `held`: decided now.
    Later { stmt: Stmt, deck: usize },
}

struct Run<'w> {
    w: &'w mut World,
    input: Input,
    /// Seconds the button was held, when running at release.
    held: Option<f64>,
    out: Vec<Effect>,
    release: Vec<Release>,
}

/// Run a script for deck `deck`: the effects now, and what to do on release.
pub fn press(w: &mut World, stmt: &Stmt, deck: usize, input: Input) -> (Vec<Effect>, Vec<Release>) {
    let mut r = Run { w, input, held: None, out: Vec::new(), release: Vec::new() };
    r.stmt(stmt, deck);
    let release = if input == Input::Press { r.release } else { Vec::new() };
    (r.out, release)
}

/// The button was let go after `held` seconds.
pub fn release(w: &mut World, list: Vec<Release>, held: f64) -> Vec<Effect> {
    let mut out = Vec::new();
    // Last pressed, first released (a held cue inside a held shift…).
    for item in list.into_iter().rev() {
        match item {
            Release::Effect(e) => {
                note(w, &e);
                out.push(e);
            }
            Release::Var(name) => {
                w.vars.insert(name, 0.0);
            }
            Release::Touch(d) => {
                let m = &mut w.mirror.decks[d];
                m.touched = false;
                if m.scratching {
                    m.scratching = false;
                    out.push(Effect::Deck(d, DeckAction::ScratchTouch(false)));
                }
            }
            Release::Later { stmt, deck } => {
                let (now, later) = {
                    let mut r = Run { w: &mut *w, input: Input::Press, held: Some(held), out: Vec::new(), release: Vec::new() };
                    r.stmt(&stmt, deck);
                    (r.out, r.release)
                };
                out.extend(now);
                // Momentary actions decided at release are a tap.
                out.extend(release(w, later, 0.0));
            }
        }
    }
    out
}

/// Let go of jog bends and scratches once the wheel stops.
pub fn idle(w: &mut World) -> Vec<Effect> {
    let mut out = Vec::new();
    for (d, m) in w.mirror.decks.iter_mut().enumerate() {
        if w.now - m.jog_at < JOG_IDLE {
            continue;
        }
        if m.jog_bend {
            m.jog_bend = false;
            out.push(Effect::Deck(d, DeckAction::SetBend(0.0)));
        }
        if m.jog_scratch && !m.touched {
            m.jog_scratch = false;
            out.push(Effect::Deck(d, DeckAction::ScratchTouch(false)));
        }
    }
    out
}

/// Keep the mirror in step with an effect.
fn note(w: &mut World, e: &Effect) {
    match e {
        Effect::Deck(d, a) => w.mirror.note_deck(*d, a),
        Effect::Mixer(a) => w.mirror.note_mixer(a),
        _ => {}
    }
}

fn switch(args: &[Arg], cur: bool) -> bool {
    match args.last().and_then(Arg::word) {
        Some("on") => true,
        Some("off") => false,
        _ => !cur,
    }
}

/// The mode named, or the one after `cur` ("next").
fn timecode_mode(args: &[Arg], cur: TimecodeMode) -> TimecodeMode {
    use TimecodeMode::*;
    match args.first().and_then(Arg::word) {
        Some("relative") => Relative,
        Some("smart") => Smart,
        Some("absolute") => Absolute,
        // In the order of the window.
        _ => match cur {
            Relative => Absolute,
            Absolute => Smart,
            Smart => Relative,
        },
    }
}

fn index(args: &[Arg]) -> usize {
    args.first().and_then(Arg::num).map_or(0, |n| (n as usize).saturating_sub(1))
}

fn resolve(r: DeckRef, deck: usize) -> Option<usize> {
    let d = match r {
        DeckRef::This => deck,
        // The deck across: A and B, C and D.
        DeckRef::Other => deck ^ 1,
        DeckRef::Fixed(i) => i,
    };
    (d < DECKS).then_some(d)
}

impl Run<'_> {
    fn emit(&mut self, e: Effect) {
        note(self.w, &e);
        self.out.push(e);
    }

    fn deck(&mut self, d: usize, a: DeckAction) {
        self.emit(Effect::Deck(d, a));
    }

    fn stems(&mut self, d: usize, g: [f32; dj_engine::stems::STEMS]) {
        self.w.decks[d].stems = StemLevels(g);
        self.deck(d, DeckAction::SetStemGains(g));
    }

    fn on_release(&mut self, d: usize, a: DeckAction) {
        self.release.push(Release::Effect(Effect::Deck(d, a)));
    }

    fn stmt(&mut self, s: &Stmt, deck: usize) {
        match s {
            Stmt::Seq(list) => list.iter().for_each(|s| self.stmt(s, deck)),
            Stmt::If { .. } if self.held.is_none() && self.input == Input::Press && s.uses_held() => {
                self.release.push(Release::Later { stmt: s.clone(), deck });
            }
            Stmt::If { cond, then, other } => {
                if self.cond(cond, deck) {
                    self.stmt(then, deck);
                } else if let Some(o) = other {
                    self.stmt(o, deck);
                }
            }
            Stmt::Call(c) => {
                if c.verb.global {
                    self.call(c, deck);
                } else if let Some(d) = resolve(c.deck, deck) {
                    self.call(c, d);
                }
            }
        }
    }

    fn cond(&self, c: &Cond, deck: usize) -> bool {
        eval(self.w, c, deck, self.input, self.held)
    }

    /// A level in user units after this action, or None to leave it.
    fn level(&self, verb: &Verb, args: &[Arg], cur: f64) -> Option<f64> {
        let (lo, hi) = verb.range;
        let new = match (args.first(), self.input) {
            (Some(Arg::Num { v, rel: true }), _) => cur + v,
            (Some(Arg::Num { v, rel: false } | Arg::To(v)), _) => *v,
            (None, Input::Abs(x)) => lo + x.clamp(0.0, 1.0) * (hi - lo),
            (None, Input::Rel(steps)) => cur + steps * (hi - lo) / 128.0,
            _ => return None,
        };
        Some(new.clamp(lo, hi))
    }

    fn show(&mut self, deck: Option<usize>, key: &'static str, band: Option<usize>, value: f64) {
        self.out.push(Effect::Shown(Shown { deck, key, band, value }));
    }

    fn size(&self, args: &[Arg], cur: f64) -> Option<f64> {
        let new = match (args.first(), self.input) {
            (Some(Arg::Word(w)), _) if w == "up" => cur * 2.0,
            (Some(Arg::Word(_)), _) => cur / 2.0,
            (Some(a), _) => a.num()?,
            (None, _) => return None,
        };
        Some(new.clamp(1.0 / 32.0, 128.0))
    }

    fn call(&mut self, c: &Call, d: usize) {
        let args = c.args.as_slice();
        let view = self.w.decks[d].clone();
        let press = self.input == Input::Press;
        match c.verb.name {
            "play" => match args.first().and_then(Arg::word) {
                Some("on") => self.deck(d, DeckAction::Play),
                Some("off") => self.deck(d, DeckAction::Pause),
                _ if press => self.deck(d, DeckAction::TogglePlay),
                _ => {}
            },
            "pause" if press => self.deck(d, DeckAction::Pause),
            "stop" if press => self.deck(d, DeckAction::Stop),
            "cue" if press => {
                self.deck(d, DeckAction::CueDown);
                self.on_release(d, DeckAction::CueUp);
            }
            "sync" if press => self.deck(d, DeckAction::SetSync(switch(args, view.sync))),
            "phrase_sync" if press => self.emit(Effect::PhraseSync(d)),
            "link_tracks" if press => {
                // Only the library knows whether they are linked.
                let on = args.first().and_then(Arg::word).filter(|w| *w != "toggle").map(|w| w == "on");
                self.emit(Effect::LinkTracks { from: d, to: d ^ 1, on });
            }
            "quantize" if press => self.deck(d, DeckAction::SetQuantize(switch(args, view.quantize))),
            "keylock" if press => self.deck(d, DeckAction::SetKeyLock(switch(args, view.key_lock))),
            "slip" if press => self.deck(d, DeckAction::SetSlip(switch(args, view.slip))),
            "metronome" if press => self.deck(d, DeckAction::SetMetronome(switch(args, view.metronome))),
            "pfl" if press => self.deck(d, DeckAction::SetPfl(switch(args, view.pfl))),
            "stem" => {
                let Some(k) = stem_index(args) else { return };
                let cur = view.stems.0[k] as f64;
                let level = match (args.get(1), self.input) {
                    (Some(Arg::Word(w)), Input::Press) if w == "on" => Some(1.0),
                    (Some(Arg::Word(w)), Input::Press) if w == "off" => Some(0.0),
                    (Some(Arg::Word(_)), Input::Press) | (None, Input::Press) => Some(if cur > 0.0 { 0.0 } else { 1.0 }),
                    (Some(Arg::Word(_)), _) => None,
                    (rest, _) => self.level(c.verb, rest.map(std::slice::from_ref).unwrap_or(&[]), cur * 100.0).map(|v| v / 100.0),
                };
                if let Some(v) = level {
                    let mut g = view.stems.0;
                    g[k] = v as f32;
                    self.stems(d, g);
                }
            }
            "only_stem" if press => {
                let Some(k) = stem_index(args) else { return };
                let g = only(k);
                self.stems(d, if view.stems.0 == g { dj_engine::stems::ALL_ON } else { g });
            }
            "stems" if press => {
                let Some(g) = args.first().and_then(Arg::word).and_then(crate::stems::preset) else { return };
                self.stems(d, if view.stems.0 == g { dj_engine::stems::ALL_ON } else { g });
            }
            "vinyl" if press => {
                let on = switch(args, self.w.mirror.decks[d].vinyl);
                self.w.mirror.decks[d].vinyl = on;
                self.show(Some(d), "vinyl", None, if on { 1.0 } else { 0.0 });
            }
            "tempo" => {
                let range = self.w.mirror.decks[d].pitch_range;
                let t = match (args.first(), self.input) {
                    (None, Input::Abs(x)) => Some((x.clamp(0.0, 1.0) * 2.0 - 1.0) * range),
                    (None, Input::Rel(steps)) => Some(view.tempo + steps * range / 128.0),
                    _ => self.level(c.verb, args, view.tempo * 100.0).map(|t| t / c.verb.per),
                };
                if let Some(t) = t {
                    let t = t.clamp(-1.0, 1.0);
                    self.w.decks[d].tempo = t;
                    self.deck(d, DeckAction::SetTempo(t));
                }
            }
            "key" => {
                if let Some(k) = self.level(c.verb, args, view.key_shift) {
                    self.w.decks[d].key_shift = k;
                    self.deck(d, DeckAction::SetKeyShift(k));
                }
            }
            "bend" => {
                let amount = args.first().and_then(Arg::num).unwrap_or(4.0) * 0.01;
                match self.input {
                    Input::Press => {
                        self.deck(d, DeckAction::SetBend(amount));
                        self.on_release(d, DeckAction::SetBend(0.0));
                    }
                    Input::Abs(x) => self.deck(d, DeckAction::SetBend((x * 2.0 - 1.0) * amount.abs())),
                    Input::Rel(_) => {}
                }
            }
            "jog" => {
                let Input::Rel(steps) = self.input else { return };
                let per_turn = args.first().and_then(Arg::num).filter(|n| *n > 0.0).unwrap_or(512.0);
                let turns = steps / per_turn;
                let now = self.w.now;
                let m = &mut self.w.mirror.decks[d];
                let dt = (now - m.jog_at).clamp(0.001, 0.05);
                m.jog_at = now;
                if (m.touched && m.vinyl) || !view.playing {
                    // Scratch with the hand on the platter; on a paused deck
                    // the wheel moves through the track.
                    let start = !m.scratching && !m.jog_scratch;
                    m.jog_scratch |= start;
                    if start {
                        self.deck(d, DeckAction::ScratchTouch(true));
                    }
                    self.deck(d, DeckAction::ScratchMove(turns * SECS_PER_TURN));
                } else {
                    m.jog_bend = true;
                    self.deck(d, DeckAction::SetBend((turns / dt * 0.12).clamp(-0.2, 0.2)));
                }
            }
            "touch" if press => {
                let m = &mut self.w.mirror.decks[d];
                m.touched = true;
                if m.vinyl {
                    if m.jog_scratch {
                        // The wheel already holds the deck: keep that touch.
                        m.jog_scratch = false;
                        m.scratching = true;
                    } else {
                        m.scratching = true;
                        self.deck(d, DeckAction::ScratchTouch(true));
                    }
                }
                self.release.push(Release::Touch(d));
            }
            "hotcue" if press => {
                let i = index(args);
                self.deck(d, DeckAction::HotCue(i));
                self.on_release(d, DeckAction::HotCueRelease(i));
            }
            "hotcue_delete" if press => self.deck(d, DeckAction::HotCueDelete(index(args))),
            "loop" if press => {
                let beats = args.first().and_then(Arg::num).unwrap_or(self.w.mirror.decks[d].loop_beats);
                self.deck(d, DeckAction::AutoLoop(beats));
            }
            "loop_in" if press => self.deck(d, DeckAction::LoopIn),
            "loop_out" if press => self.deck(d, DeckAction::LoopOut),
            "loop_exit" if press => self.deck(d, DeckAction::LoopExit),
            "reloop" if press => self.deck(d, DeckAction::Reloop),
            "loop_halve" if press => self.deck(d, DeckAction::LoopHalve),
            "loop_double" if press => self.deck(d, DeckAction::LoopDouble),
            "loop_size" | "jump_size" => {
                let loop_ = c.verb.name == "loop_size";
                let m = &self.w.mirror.decks[d];
                let cur = if loop_ { m.loop_beats } else { m.jump_beats };
                let new = match self.input {
                    Input::Rel(steps) if args.is_empty() => Some(if steps > 0.0 { cur * 2.0 } else { cur / 2.0 }.clamp(1.0 / 32.0, 128.0)),
                    Input::Press => self.size(args, cur),
                    _ => None,
                };
                if let Some(n) = new {
                    let m = &mut self.w.mirror.decks[d];
                    if loop_ {
                        m.loop_beats = n;
                    } else {
                        m.jump_beats = n;
                    }
                    self.show(Some(d), if loop_ { "loopBeats" } else { "jumpBeats" }, None, n);
                }
            }
            "roll" if press => {
                let beats = args.first().and_then(Arg::num).unwrap_or(self.w.mirror.decks[d].loop_beats);
                self.deck(d, DeckAction::LoopRoll(beats));
                self.on_release(d, DeckAction::LoopRollEnd);
            }
            "saved_loop" if press => self.deck(d, DeckAction::SavedLoop(index(args))),
            "saved_loop_jump" if press => self.deck(d, DeckAction::SavedLoopJump(index(args))),
            "scratch" if press => {
                let pad = index(args);
                self.emit(Effect::Scratch(ScratchAction::Pad { deck: d, pad, down: true }));
                self.release.push(Release::Effect(Effect::Scratch(ScratchAction::Pad { deck: d, pad, down: false })));
            }
            "scratch_stop" if press => self.emit(Effect::Scratch(ScratchAction::Stop(d))),
            "scratch_over" if press => {
                let on = switch(args, self.w.scratch.over);
                self.w.scratch.over = on;
                self.emit(Effect::Scratch(ScratchAction::Over(on)));
            }
            "scratch_quantize" if press => {
                let on = switch(args, self.w.scratch.quantize);
                self.w.scratch.quantize = on;
                self.emit(Effect::Scratch(ScratchAction::Quantize(on)));
            }
            "no_reverse" if press => self.deck(d, DeckAction::SetNoReverse(switch(args, view.no_reverse))),
            "beat_hold" if press => self.deck(d, DeckAction::SetBeatHold(switch(args, view.beat_hold))),
            "clone" if press => self.emit(Effect::Scratch(ScratchAction::Clone { to: d })),
            "scratch_bank" if press => self.emit(Effect::Scratch(ScratchAction::Bank { deck: d, pad: index(args) })),
            "scratch_bank_back" if press => self.emit(Effect::Scratch(ScratchAction::BankBack(d))),
            "scratch_bank_next" if press => self.emit(Effect::Scratch(ScratchAction::BankNext)),
            "scratch_view" if press => {
                // Only the window knows whether it is open.
                let on = args.first().and_then(Arg::word).filter(|w| *w != "toggle").map(|w| w == "on");
                self.emit(Effect::Ui(Ui::ScratchView { on }));
            }
            "jump" => {
                let size = self.w.mirror.decks[d].jump_beats;
                let beats = match (args.first(), self.input) {
                    (Some(Arg::Word(w)), Input::Press) => Some(if w == "back" { -size } else { size }),
                    (Some(a), Input::Press) => a.num(),
                    (None, Input::Press) => Some(size),
                    (None, Input::Rel(steps)) if steps != 0.0 => Some(size * steps.signum()),
                    _ => None,
                };
                if let Some(b) = beats {
                    self.deck(d, DeckAction::BeatJump(b));
                }
            }
            "volume" => {
                if let Some(v) = self.level(c.verb, args, self.w.mirror.decks[d].volume as f64 * 100.0) {
                    let v = (v / c.verb.per) as f32;
                    self.deck(d, DeckAction::SetVolume(v));
                    self.show(Some(d), "volume", None, v as f64);
                }
            }
            "gain" => {
                if let Some(g) = self.level(c.verb, args, self.w.mirror.decks[d].gain_db as f64) {
                    self.deck(d, DeckAction::SetGainDb(g as f32));
                    self.show(Some(d), "gainDb", None, g);
                }
            }
            "eq_low" | "eq_mid" | "eq_high" => {
                let band = match c.verb.name {
                    "eq_low" => 0,
                    "eq_mid" => 1,
                    _ => 2,
                };
                if let Some(v) = self.level(c.verb, args, self.w.mirror.decks[d].eq[band] as f64 * 100.0) {
                    let v = (v / c.verb.per) as f32;
                    self.deck(d, DeckAction::SetEq { band, value: v });
                    self.show(Some(d), "eq", Some(band), v as f64);
                }
            }
            "kill_low" | "kill_mid" | "kill_high" if press => {
                let band = match c.verb.name {
                    "kill_low" => 0,
                    "kill_mid" => 1,
                    _ => 2,
                };
                let m = &self.w.mirror.decks[d];
                let killed = m.killed[band].is_some();
                let kill = switch(args, killed);
                if kill == killed {
                    return;
                }
                let before = m.eq[band];
                let value = if kill { -1.0 } else { m.killed[band].unwrap_or(0.0) };
                self.deck(d, DeckAction::SetEq { band, value });
                self.w.mirror.decks[d].killed[band] = kill.then_some(before);
                self.show(Some(d), "eq", Some(band), value as f64);
            }
            "filter" => {
                if let Some(v) = self.level(c.verb, args, self.w.mirror.decks[d].filter as f64 * 100.0) {
                    let v = (v / c.verb.per) as f32;
                    self.deck(d, DeckAction::SetFilter(v));
                    self.show(Some(d), "filter", None, v as f64);
                }
            }
            "xf_assign" if press => {
                let side = match args.first().and_then(Arg::word) {
                    Some("left") => XfAssign::Left,
                    Some("right") => XfAssign::Right,
                    _ => XfAssign::Thru,
                };
                self.deck(d, DeckAction::SetXfAssign(side));
            }
            "crossfader" | "master_volume" | "phones_volume" | "phones_mix" => {
                let m = &self.w.mirror;
                let (cur, key) = match c.verb.name {
                    "crossfader" => (m.crossfader, "crossfader"),
                    "master_volume" => (m.master_volume, "masterVolume"),
                    "phones_volume" => (m.phones_volume, "phonesVolume"),
                    _ => (m.phones_mix, "phonesMix"),
                };
                if let Some(v) = self.level(c.verb, args, cur as f64 * c.verb.per) {
                    let v = (v / c.verb.per) as f32;
                    let a = match key {
                        "crossfader" => MixerAction::Crossfader(v),
                        "masterVolume" => MixerAction::MasterVolume(v),
                        "phonesVolume" => MixerAction::HeadphoneVolume(v),
                        _ => MixerAction::HeadphoneMix(v),
                    };
                    self.emit(Effect::Mixer(a));
                    self.show(None, key, None, v as f64);
                }
            }
            "fx" if press => {
                let slot = index(args);
                let on = switch(&args[1..], view.fx_on.get(slot).copied().unwrap_or(false));
                self.deck(d, DeckAction::SetFxOn { slot, on });
            }
            "master_fx" if press => {
                let slot = index(args);
                let on = switch(&args[1..], self.w.master_fx_on.get(slot).copied().unwrap_or(false));
                self.emit(Effect::Mixer(MixerAction::MasterFxOn { slot, on }));
            }
            "fx_param" => {
                let index = index(args);
                let (value, by) = match self.input {
                    Input::Abs(x) => (Some(x.clamp(0.0, 1.0)), None),
                    Input::Rel(s) => (None, Some(s)),
                    Input::Press => return,
                };
                self.emit(Effect::Ui(Ui::FxParam { deck: d, index, value, by }));
            }
            "pad" if press => {
                let index = index(args);
                let shift = args.get(1).and_then(Arg::word) == Some("shift") || self.w.vars.get("shift").is_some_and(|v| *v != 0.0);
                self.emit(Effect::Ui(Ui::Pad { deck: d, index, down: true, shift }));
                self.release.push(Release::Effect(Effect::Ui(Ui::Pad { deck: d, index, down: false, shift })));
            }
            "pad_page" if press => {
                let page = args.first().and_then(Arg::word).unwrap_or("next").to_string();
                self.emit(Effect::Ui(Ui::PadPage { deck: d, page }));
            }
            "layout" if press => {
                let name = args.first().and_then(Arg::word).unwrap_or("next").to_string();
                self.emit(Effect::Ui(Ui::Layout { name }));
            }
            "sampler" if press => {
                let index = index(args);
                self.emit(Effect::Ui(Ui::Sampler { deck: d, index, down: true }));
                self.release.push(Release::Effect(Effect::Ui(Ui::Sampler { deck: d, index, down: false })));
            }
            "clock" if press => self.emit(Effect::Clock(args.first().and_then(Arg::word) != Some("stop"))),
            "sandbox" if press => self.emit(Effect::Ui(Ui::Sandbox { on: switch(args, self.w.sandbox) })),
            "broadcast" if press => self.emit(Effect::Ui(Ui::Broadcast { on: switch(args, self.w.broadcast) })),
            "video_record" if press => self.emit(Effect::Ui(Ui::VideoRecord { on: switch(args, self.w.video_record) })),
            "video" if press => {
                let on = switch(args, self.w.video.open);
                self.w.video.open = on;
                self.emit(Effect::Video(VideoAction::Window(on)));
            }
            "video_fx" if press => {
                let Some(name) = args.first().and_then(Arg::word) else { return };
                let on = switch(&args[1..], self.w.video.fx.iter().any(|f| f == name));
                self.w.video.fx.retain(|f| f != name);
                if on {
                    self.w.video.fx.push(name.to_string());
                }
                self.emit(Effect::Video(VideoAction::Fx { name: name.to_string(), on }));
            }
            "slides" if press => {
                let on = switch(args, self.w.video.slides);
                self.w.video.slides = on;
                self.emit(Effect::Video(VideoAction::Slides(on)));
            }
            "video_transition" if press => self.emit(Effect::Video(VideoAction::Transition)),
            "singer_screen" if press => {
                let on = switch(args, self.w.video.singer);
                self.w.video.singer = on;
                self.emit(Effect::Video(VideoAction::Singer(on)));
            }
            "karaoke_next" if press => self.emit(Effect::Karaoke(KaraokeAction::Next)),
            "karaoke_skip" if press => self.emit(Effect::Karaoke(KaraokeAction::Skip)),
            "censor" if press => {
                let on = switch(args, self.w.karaoke.censor);
                self.w.karaoke.censor = on;
                self.emit(Effect::Karaoke(KaraokeAction::Censor(on)));
            }
            "schedule" if press => {
                let on = switch(args, self.w.schedule);
                self.w.schedule = on;
                self.emit(Effect::Schedule(on));
            }
            "announce" if press => self.emit(Effect::Announce(Some(index(args)))),
            "announce_stop" if press => self.emit(Effect::Announce(None)),
            "timecode_mode" if press => {
                // (The deck's view follows the engine: a mode the record
                // cannot do is refused.)
                self.emit(Effect::TimecodeMode(d, timecode_mode(args, view.timecode_mode)));
            }
            "video_crossfader" => {
                if let Some(v) = self.level(c.verb, args, self.w.video.manual * 100.0) {
                    self.w.video.manual = v / 100.0;
                    self.emit(Effect::Video(VideoAction::Crossfader(v / 100.0)));
                }
            }
            "browse" => {
                let by = match (args.first().and_then(Arg::num), self.input) {
                    (Some(n), Input::Press) => n,
                    (None, Input::Press) => 1.0,
                    (None, Input::Rel(s)) => s,
                    (Some(n), Input::Rel(s)) => n * s.signum(),
                    _ => return,
                };
                if by != 0.0 {
                    self.emit(Effect::Ui(Ui::Browse { by: by.round() as i32 }));
                }
            }
            "load" if press => self.emit(Effect::Ui(Ui::Load { deck: d })),
            "load_free" if press => self.emit(Effect::Ui(Ui::LoadFree)),
            "shift" | "hold" if press => {
                let name = args.first().and_then(Arg::word).unwrap_or("shift").to_string();
                self.w.vars.insert(name.clone(), 1.0);
                self.release.push(Release::Var(name));
            }
            "set" if press => {
                if let (Some(name), Some(v)) = (args.first().and_then(Arg::word), args.get(1).and_then(Arg::num)) {
                    self.w.vars.insert(name.to_string(), v);
                }
            }
            "toggle" if press => {
                if let Some(name) = args.first().and_then(Arg::word) {
                    let v = self.w.vars.entry(name.to_string()).or_insert(0.0);
                    *v = if *v != 0.0 { 0.0 } else { 1.0 };
                }
            }
            "cycle" if press => {
                if let (Some(name), Some(n)) = (args.first().and_then(Arg::word), args.get(1).and_then(Arg::num)) {
                    let v = self.w.vars.entry(name.to_string()).or_insert(0.0);
                    *v = ((*v as i64 + 1).rem_euclid(n as i64)) as f64;
                }
            }
            _ => {}
        }
    }
}

/// A condition, as it stands now.
fn eval(w: &World, c: &Cond, deck: usize, input: Input, held: Option<f64>) -> bool {
    match c {
        Cond::Or(l) => l.iter().any(|c| eval(w, c, deck, input, held)),
        Cond::And(l) => l.iter().all(|c| eval(w, c, deck, input, held)),
        Cond::Not(c) => !eval(w, c, deck, input, held),
        Cond::Test { deck: r, query, arg, cmp } => {
            let Some(d) = resolve(*r, deck) else { return false };
            let v = value(w, d, query, *arg, input, held);
            match cmp {
                Some((op, n)) => op.test(v, *n),
                None => v != 0.0,
            }
        }
    }
}

fn value(w: &World, d: usize, q: &Query, arg: Option<f64>, input: Input, held: Option<f64>) -> f64 {
    let b = |x: bool| if x { 1.0 } else { 0.0 };
    let view = &w.decks[d];
    let m = &w.mirror.decks[d];
    let slot = arg.map_or(0, |n| (n as usize).saturating_sub(1));
    let name = match q {
        Query::Var(name) => return w.vars.get(name).copied().unwrap_or(0.0),
        Query::Builtin(q) => q.name,
    };
    match name {
        "playing" => b(view.playing),
        "loaded" => b(view.loaded),
        "synced" => b(view.sync),
        "looping" => b(view.looping),
        "slip" => b(view.slip),
        "keylock" => b(view.key_lock),
        "quantize" => b(view.quantize),
        "pfl" => b(view.pfl),
        "vinyl" => b(m.vinyl),
        "touched" => b(m.touched),
        "metronome" => b(view.metronome),
        "scratching" => b(view.scratch.is_some()),
        "no_reverse" => b(view.no_reverse),
        "beat_hold" => b(view.beat_hold),
        "scratch_over" => b(w.scratch.over),
        "sandbox" => b(w.sandbox),
        "broadcast" => b(w.broadcast),
        "video" => b(w.video.open),
        "video_record" => b(w.video_record),
        "karaoke" => b(w.karaoke.singing),
        "karaoke_waiting" => b(w.karaoke.waiting > 0),
        "censor" => b(w.karaoke.censor),
        "schedule" => b(w.schedule),
        "announcing" => b(w.announcing),
        "slides" => b(w.video.slides),
        "requests_waiting" => b(w.requests > 0),
        "singer_screen" => b(w.video.singer),
        "shift" => w.vars.get("shift").copied().unwrap_or(0.0),
        "held" => b(held.is_some_and(|h| h >= arg.unwrap_or(0.5))),
        "hotcue" => b(view.hot_cues.get(slot).copied().unwrap_or(false)),
        "saved_loop" => b(view.saved_loops.get(slot).copied().unwrap_or(false)),
        "fx" => b(view.fx_on.get(slot).copied().unwrap_or(false)),
        "master_fx" => b(w.master_fx_on.get(slot).copied().unwrap_or(false)),
        "tempo" => view.tempo * 100.0,
        "key" => view.key_shift,
        "volume" => m.volume as f64 * 100.0,
        "crossfader" => w.mirror.crossfader as f64 * 100.0,
        "position" => view.position,
        "remaining" => (view.duration - view.position).max(0.0),
        "value" => match input {
            Input::Abs(x) => x * 100.0,
            Input::Rel(s) => s,
            Input::Press => 0.0,
        },
        _ => 0.0,
    }
}

/// Whether a button running this script should be lit: the state of the
/// first action it would take now.
pub fn light(w: &World, s: &Stmt, deck: usize) -> Option<bool> {
    match s {
        Stmt::Seq(list) => list.iter().find_map(|s| light(w, s, deck)),
        Stmt::If { cond, then, other } => {
            if eval(w, cond, deck, Input::Press, None) {
                light(w, then, deck)
            } else {
                other.as_ref().and_then(|o| light(w, o, deck))
            }
        }
        Stmt::Call(c) => {
            let d = if c.verb.global { deck } else { resolve(c.deck, deck)? };
            let view = &w.decks[d];
            let m = &w.mirror.decks[d];
            let var = |name: &str| w.vars.get(name).is_some_and(|v| *v != 0.0);
            let word = c.args.first().and_then(Arg::word).unwrap_or("");
            let slot = index(&c.args);
            Some(match c.verb.name {
                "play" => view.playing,
                "pause" | "stop" => view.loaded && !view.playing,
                "cue" => view.loaded && !view.playing && view.at_cue,
                "sync" => view.sync,
                "quantize" => view.quantize,
                "keylock" => view.key_lock,
                "slip" => view.slip,
                "metronome" => view.metronome,
                "pfl" => view.pfl,
                "vinyl" => m.vinyl,
                "touch" => m.touched,
                "tempo" => view.tempo == 0.0,
                "hotcue" | "hotcue_delete" => view.hot_cues.get(slot).copied().unwrap_or(false),
                "loop" | "loop_exit" | "reloop" | "loop_halve" | "loop_double" | "loop_in" | "loop_out" => view.looping,
                "roll" => view.roll.is_some(),
                "sampler" => w.sampler.get(slot).copied().unwrap_or(false),
                "saved_loop" | "saved_loop_jump" => view.saved_loops.get(slot).copied().unwrap_or(false),
                "scratch" => view.scratch == Some(slot as u32),
                "scratch_stop" => view.scratch.is_some(),
                "scratch_over" => w.scratch.over,
                "scratch_quantize" => w.scratch.quantize,
                "no_reverse" => view.no_reverse,
                "beat_hold" => view.beat_hold,
                "scratch_bank" => w.scratch.on[d] == Some(slot),
                "scratch_bank_back" => w.scratch.back[d],
                "stem" => stem_index(&c.args).is_some_and(|k| view.stems.0[k] > 0.0),
                "only_stem" => stem_index(&c.args).is_some_and(|k| view.stems.0 == only(k)),
                "stems" => crate::stems::preset(word).is_some_and(|g| view.stems.0 == g),
                "kill_low" => m.killed[0].is_some(),
                "kill_mid" => m.killed[1].is_some(),
                "kill_high" => m.killed[2].is_some(),
                "fx" => view.fx_on.get(slot).copied().unwrap_or(false),
                "master_fx" => w.master_fx_on.get(slot).copied().unwrap_or(false),
                "sandbox" => w.sandbox,
                "broadcast" => w.broadcast,
                "video" => w.video.open,
                "video_record" => w.video_record,
                "video_fx" => w.video.fx.iter().any(|f| f == word),
                "karaoke_next" => w.karaoke.waiting > 0,
                "karaoke_skip" => w.karaoke.singing,
                "censor" => w.karaoke.censor,
                "schedule" => w.schedule,
                "announce" | "announce_stop" => w.announcing,
                "slides" => w.video.slides,
                "singer_screen" => w.video.singer,
                "timecode_mode" => match word {
                    "next" => view.timecode_mode != TimecodeMode::Relative,
                    _ => view.timecode_mode == timecode_mode(&c.args, view.timecode_mode),
                },
                "shift" => var("shift"),
                "hold" | "toggle" => var(word),
                "set" => w.vars.get(word).copied().unwrap_or(0.0) == c.args.get(1).and_then(Arg::num).unwrap_or(f64::NAN),
                _ => return None,
            })
        }
    }
}

/// The colour of the thing a button running this script is for: a hot cue's
/// own. (Found the way [`light`] finds the light.)
pub fn light_color(w: &World, s: &Stmt, deck: usize) -> Option<[u8; 3]> {
    match s {
        // The first action that has a light has the say.
        Stmt::Seq(list) => light_color(w, list.iter().find(|s| light(w, s, deck).is_some())?, deck),
        Stmt::If { cond, then, other } => {
            if eval(w, cond, deck, Input::Press, None) {
                light_color(w, then, deck)
            } else {
                other.as_ref().and_then(|o| light_color(w, o, deck))
            }
        }
        Stmt::Call(c) if matches!(c.verb.name, "hotcue" | "hotcue_delete") => w.decks[resolve(c.deck, deck)?].hot_colors.get(index(&c.args)).copied(),
        Stmt::Call(_) => None,
    }
}

/// Where the level the first fader-like action of `s` sets stands now,
/// 0…1 as a fader would send it (for soft takeover). None: no such action.
pub fn position(w: &World, s: &Stmt, deck: usize) -> Option<f64> {
    match s {
        Stmt::Seq(list) => list.iter().find_map(|s| position(w, s, deck)),
        Stmt::If { cond, then, other } => {
            if eval(w, cond, deck, Input::Press, None) {
                position(w, then, deck)
            } else {
                other.as_ref().and_then(|o| position(w, o, deck))
            }
        }
        Stmt::Call(c) => {
            // "stem vocal" from a fader: the part's level.
            if c.verb.name == "stem" && c.args.len() == 1 {
                let d = resolve(c.deck, deck)?;
                return Some(w.decks[d].stems.0[stem_index(&c.args)?] as f64);
            }
            // Only a bare level follows the fader; "volume 50" is a button.
            if !c.args.is_empty() {
                return None;
            }
            let d = if c.verb.global { deck } else { resolve(c.deck, deck)? };
            let m = &w.mirror;
            let md = &m.decks[d];
            let (lo, hi) = c.verb.range;
            let user = match c.verb.name {
                "tempo" => {
                    let r = md.pitch_range.max(1e-6);
                    return Some(((w.decks[d].tempo / r + 1.0) / 2.0).clamp(0.0, 1.0));
                }
                "key" => w.decks[d].key_shift,
                "volume" => md.volume as f64 * 100.0,
                "gain" => md.gain_db as f64,
                "eq_low" => md.eq[0] as f64 * 100.0,
                "eq_mid" => md.eq[1] as f64 * 100.0,
                "eq_high" => md.eq[2] as f64 * 100.0,
                "filter" => md.filter as f64 * 100.0,
                "crossfader" => m.crossfader as f64 * c.verb.per,
                "master_volume" => m.master_volume as f64 * c.verb.per,
                "phones_volume" => m.phones_volume as f64 * c.verb.per,
                "phones_mix" => m.phones_mix as f64 * c.verb.per,
                "video_crossfader" => w.video.manual * 100.0,
                _ => return None,
            };
            Some(((user - lo) / (hi - lo)).clamp(0.0, 1.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::script::parse;
    use super::*;

    #[test]
    fn four_decks_and_the_deck_across() {
        assert_eq!([0, 1, 2, 3].map(|d| resolve(DeckRef::Other, d)), [Some(1), Some(0), Some(3), Some(2)]);
        assert_eq!(resolve(DeckRef::Fixed(3), 0), Some(3));
        let s = crate::control::script::parse("C play; D sync; other pfl").unwrap();
        let Stmt::Seq(list) = s else { panic!() };
        let decks: Vec<DeckRef> = list.iter().map(|s| if let Stmt::Call(c) = s { c.deck } else { panic!() }).collect();
        assert_eq!(decks, [DeckRef::Fixed(2), DeckRef::Fixed(3), DeckRef::Other]);
    }

    #[test]
    fn video_window_effects_and_crossfader() {
        let mut w = world();
        let lit = |w: &World, src: &str| light(w, &parse(src).unwrap(), 0);
        let (e, _) = run(&mut w, "video", 0, Input::Press);
        assert_eq!(e, [Effect::Video(VideoAction::Window(true))]);
        assert_eq!(lit(&w, "video"), Some(true));
        let (e, _) = run(&mut w, "video_fx strobe; video_fx negative on; video_fx negative on", 2, Input::Press);
        let on = |n: &str, on| Effect::Video(VideoAction::Fx { name: n.into(), on });
        assert_eq!(e, [on("strobe", true), on("negative", true), on("negative", true)]);
        assert_eq!(lit(&w, "video_fx strobe"), Some(true));
        let (e, _) = run(&mut w, "video_fx strobe", 0, Input::Press);
        assert_eq!(e, [on("strobe", false)]);
        let (e, _) = run(&mut w, "video_crossfader", 0, Input::Abs(0.25));
        assert_eq!(e, [Effect::Video(VideoAction::Crossfader(0.25))]);
        assert_eq!(position(&w, &parse("video_crossfader").unwrap(), 0), Some(0.25));
        let (e, _) = run(&mut w, "if video then video_transition", 0, Input::Press);
        assert_eq!(e, [Effect::Video(VideoAction::Transition)]);
        assert!(parse("video_fx sparkles").is_err());
        assert!(parse("video_fx").is_err());
        assert!(parse("video_fx blur loud").is_err());
    }

    #[test]
    fn announcements_slides_and_requests() {
        let mut w = world();
        let lit = |w: &World, src: &str| light(w, &parse(src).unwrap(), 0);
        // Counted from 1 in a script, from 0 in the list.
        assert_eq!(run(&mut w, "announce 3", 0, Input::Press), (vec![Effect::Announce(Some(2))], vec![]), "said to its end, not while held");
        assert_eq!(run(&mut w, "announce_stop", 0, Input::Press).0, [Effect::Announce(None)]);
        assert!(run(&mut w, "announce 3", 0, Input::Abs(0.5)).0.is_empty(), "nothing for a fader");
        assert_eq!((lit(&w, "announce 3"), lit(&w, "announce_stop")), (Some(false), Some(false)));
        let toggle = "if announcing then announce_stop else announce 1";
        assert_eq!(run(&mut w, toggle, 0, Input::Press).0, [Effect::Announce(Some(0))]);
        w.announcing = true;
        assert_eq!((lit(&w, "announce 3"), lit(&w, "announce_stop")), (Some(true), Some(true)));
        assert_eq!(run(&mut w, toggle, 0, Input::Press).0, [Effect::Announce(None)]);
        assert_eq!(run(&mut w, "announce 1; slides on", 0, Input::Press).0.len(), 2);
        w.video.slides = false;
        for bad in ["announce", "announce 0", "announce 21", "announce_stop 1", "slides 2"] {
            assert!(parse(bad).is_err(), "{bad}");
        }

        assert_eq!(lit(&w, "slides"), Some(false));
        assert_eq!(run(&mut w, "slides", 0, Input::Press).0, [Effect::Video(VideoAction::Slides(true))]);
        assert_eq!(lit(&w, "slides"), Some(true));
        assert_eq!(run(&mut w, "if slides then slides off", 0, Input::Press).0, [Effect::Video(VideoAction::Slides(false))]);

        let some = "if requests_waiting then announce 2";
        assert!(run(&mut w, some, 0, Input::Press).0.is_empty());
        w.requests = 1;
        assert_eq!(run(&mut w, some, 0, Input::Press).0, [Effect::Announce(Some(1))]);
    }

    #[test]
    fn karaoke_next_and_skip() {
        let mut w = world();
        let lit = |w: &World, src: &str| light(w, &parse(src).unwrap(), 0);
        assert_eq!(lit(&w, "karaoke_next"), Some(false), "nobody waiting");
        let (e, _) = run(&mut w, "if karaoke_waiting then karaoke_next", 0, Input::Press);
        assert!(e.is_empty());
        w.karaoke.waiting = 2;
        assert_eq!(lit(&w, "karaoke_next"), Some(true));
        let (e, _) = run(&mut w, "if karaoke_waiting then karaoke_next", 0, Input::Press);
        assert_eq!(e, [Effect::Karaoke(KaraokeAction::Next)]);
        let (e, _) = run(&mut w, "if karaoke then karaoke_skip else karaoke_next", 0, Input::Press);
        assert_eq!(e, [Effect::Karaoke(KaraokeAction::Next)]);
        w.karaoke.singing = true;
        assert_eq!(lit(&w, "karaoke_skip"), Some(true));
        let (e, _) = run(&mut w, "if karaoke then karaoke_skip else karaoke_next", 0, Input::Press);
        assert_eq!(e, [Effect::Karaoke(KaraokeAction::Skip)]);
        assert!(parse("karaoke_next 2").is_err());
        let (e, _) = run(&mut w, "singer_screen", 0, Input::Press);
        assert_eq!(e, [Effect::Video(VideoAction::Singer(true))]);
        assert_eq!(lit(&w, "singer_screen"), Some(true));
        let (e, _) = run(&mut w, "if singer_screen then singer_screen off", 0, Input::Press);
        assert_eq!(e, [Effect::Video(VideoAction::Singer(false))]);
        // Censoring: a switch that lights while on.
        assert_eq!(lit(&w, "censor"), Some(false));
        let (e, _) = run(&mut w, "censor", 0, Input::Press);
        assert_eq!(e, [Effect::Karaoke(KaraokeAction::Censor(true))]);
        assert_eq!(lit(&w, "censor"), Some(true));
        let (e, _) = run(&mut w, "if censor then censor off else censor on", 0, Input::Press);
        assert_eq!(e, [Effect::Karaoke(KaraokeAction::Censor(false))]);
        // The event schedule: the same kind of switch.
        assert_eq!(lit(&w, "schedule"), Some(false));
        let (e, _) = run(&mut w, "schedule", 0, Input::Press);
        assert_eq!(e, [Effect::Schedule(true)]);
        assert_eq!(lit(&w, "schedule"), Some(true));
        let (e, _) = run(&mut w, "if schedule then schedule off else schedule on", 0, Input::Press);
        assert_eq!(e, [Effect::Schedule(false)]);
    }

    #[test]
    fn scratches_and_banks() {
        use ScratchAction as S;
        let mut w = world();
        let lit = |w: &World, src: &str, d| light(w, &parse(src).unwrap(), d);
        let one = |e: S| [Effect::Scratch(e)];
        // Held: it repeats until the button is let go.
        let (e, rel) = run(&mut w, "scratch 3", 1, Input::Press);
        assert_eq!(e, one(S::Pad { deck: 1, pad: 2, down: true }));
        assert_eq!(release(&mut w, rel, 0.3), one(S::Pad { deck: 1, pad: 2, down: false }));
        assert!(run(&mut w, "scratch 3", 1, Input::Abs(1.0)).0.is_empty(), "a fader plays no scratches");
        w.decks[1].scratch = Some(2);
        assert_eq!((lit(&w, "scratch 3", 1), lit(&w, "scratch 2", 1), lit(&w, "scratch 3", 0)), (Some(true), Some(false), Some(false)));
        assert_eq!((lit(&w, "scratch_stop", 1), lit(&w, "scratch_stop", 0)), (Some(true), Some(false)));
        let (e, _) = run(&mut w, "if scratching then scratch_stop else scratch 1", 1, Input::Press);
        assert_eq!(e, one(S::Stop(1)));
        // The switches of the page.
        assert_eq!(lit(&w, "scratch_over", 0), Some(false));
        assert_eq!(run(&mut w, "scratch_over", 0, Input::Press).0, one(S::Over(true)));
        assert_eq!(lit(&w, "scratch_over", 0), Some(true));
        assert_eq!(run(&mut w, "if scratch_over then scratch_over off", 0, Input::Press).0, one(S::Over(false)));
        w.scratch.quantize = true;
        assert_eq!(run(&mut w, "scratch_quantize", 0, Input::Press).0, one(S::Quantize(false)));
        assert_eq!(run(&mut w, "scratch_quantize on", 0, Input::Press).0, one(S::Quantize(true)));
        assert_eq!(lit(&w, "scratch_quantize", 0), Some(true));
        // The helpers are the deck's.
        assert_eq!(decks(&run(&mut w, "no_reverse on; other beat_hold", 0, Input::Press).0), [(0, DeckAction::SetNoReverse(true)), (1, DeckAction::SetBeatHold(true))]);
        (w.decks[0].no_reverse, w.decks[1].beat_hold) = (true, true);
        assert_eq!((lit(&w, "no_reverse", 0), lit(&w, "no_reverse", 1), lit(&w, "beat_hold", 1)), (Some(true), Some(false), Some(true)));
        let (e, _) = run(&mut w, "if no_reverse and B beat_hold then no_reverse", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::SetNoReverse(false))]);
        assert_eq!(run(&mut w, "clone", 1, Input::Press).0, one(S::Clone { to: 1 }));
        assert_eq!(lit(&w, "clone", 1), None);
        // The bank.
        assert_eq!(run(&mut w, "other scratch_bank 2", 0, Input::Press).0, one(S::Bank { deck: 1, pad: 1 }));
        w.scratch.on[1] = Some(1);
        w.scratch.back[1] = true;
        assert_eq!((lit(&w, "scratch_bank 2", 1), lit(&w, "scratch_bank 1", 1), lit(&w, "scratch_bank 2", 0)), (Some(true), Some(false), Some(false)));
        assert_eq!((lit(&w, "scratch_bank_back", 1), lit(&w, "scratch_bank_back", 0)), (Some(true), Some(false)));
        assert_eq!(run(&mut w, "B scratch_bank_back; scratch_bank_next", 0, Input::Press).0, [Effect::Scratch(S::BankBack(1)), Effect::Scratch(S::BankNext)]);
        // The view is the window's.
        let view = |on| [Effect::Ui(Ui::ScratchView { on })];
        assert_eq!(run(&mut w, "scratch_view", 0, Input::Press).0, view(None));
        assert_eq!(run(&mut w, "scratch_view on", 0, Input::Press).0, view(Some(true)));
        assert_eq!(run(&mut w, "scratch_view off", 0, Input::Press).0, view(Some(false)));
        assert_eq!(lit(&w, "scratch_view", 0), None);
        assert_eq!(serde_json::to_string(&Ui::ScratchView { on: None }).unwrap(), r#"{"kind":"scratchView","on":null}"#);
    }

    #[test]
    fn phrases_and_links_are_for_the_deck_of_the_button() {
        let mut w = world();
        let one = |w: &mut World, src: &str, d| {
            let (e, rel) = run(w, src, d, Input::Press);
            assert!(release(w, rel, 0.3).is_empty(), "{src}: nothing when it is let go");
            e
        };
        assert_eq!(one(&mut w, "phrase_sync", 0), [Effect::PhraseSync(0)]);
        assert_eq!(one(&mut w, "other phrase_sync", 0), [Effect::PhraseSync(1)]);
        assert_eq!(one(&mut w, "if playing then sync else D phrase_sync", 0), [Effect::PhraseSync(3)]);
        let link = |from, to, on| [Effect::LinkTracks { from, to, on }];
        assert_eq!(one(&mut w, "link_tracks", 0), link(0, 1, None));
        assert_eq!(one(&mut w, "link_tracks", 1), link(1, 0, None));
        assert_eq!(one(&mut w, "link_tracks on", 1), link(1, 0, Some(true)));
        assert_eq!(one(&mut w, "C link_tracks off", 1), link(2, 3, Some(false)));
        for src in ["phrase_sync", "link_tracks", "link_tracks on"] {
            assert!(run(&mut w, src, 0, Input::Abs(1.0)).0.is_empty() && run(&mut w, src, 0, Input::Rel(1.0)).0.is_empty(), "{src} is not for a knob");
            assert_eq!(light(&w, &parse(src).unwrap(), 0), None);
        }
        assert!(parse("phrase_sync on").is_err() && parse("link_tracks 2").is_err());
    }

    #[test]
    fn the_mode_of_the_needle() {
        use TimecodeMode::*;
        let mut w = world();
        let lit = |w: &World, src: &str| light(w, &parse(src).unwrap(), 1);
        for (src, mode) in [("timecode_mode relative", Relative), ("timecode_mode smart", Smart), ("timecode_mode absolute", Absolute)] {
            assert_eq!(run(&mut w, src, 1, Input::Press).0, [Effect::TimecodeMode(1, mode)]);
            assert!(run(&mut w, src, 1, Input::Abs(1.0)).0.is_empty(), "not for a fader");
            assert_eq!(lit(&w, src), Some(mode == Relative), "{src}");
        }
        // Round and round, as the window's button does.
        for (cur, next) in [(Relative, Absolute), (Absolute, Smart), (Smart, Relative)] {
            w.decks[1].timecode_mode = cur;
            assert_eq!(run(&mut w, "timecode_mode next", 1, Input::Press).0, [Effect::TimecodeMode(1, next)]);
            assert_eq!(lit(&w, "timecode_mode next"), Some(cur != Relative), "lit while the place counts");
        }
        assert_eq!((lit(&w, "timecode_mode smart"), lit(&w, "timecode_mode relative")), (Some(true), Some(false)));
        assert!(parse("timecode_mode").is_err() && parse("timecode_mode vinyl").is_err());
    }

    #[test]
    fn a_sampler_pad_is_lit_while_it_plays() {
        let mut w = world();
        w.sampler[2] = true;
        assert_eq!((light(&w, &parse("sampler 3").unwrap(), 0), light(&w, &parse("sampler 4").unwrap(), 0)), (Some(true), Some(false)));
    }

    #[test]
    fn colours_of_hot_cues() {
        let mut w = world();
        w.decks[1].hot_colors[2] = [1, 2, 3];
        let color = |w: &World, src: &str, d| light_color(w, &parse(src).unwrap(), d);
        assert_eq!(color(&w, "hotcue 3", 1), Some([1, 2, 3]));
        assert_eq!(color(&w, "B hotcue_delete 3", 0), Some([1, 2, 3]));
        assert_eq!((color(&w, "play", 1), color(&w, "jump 4", 1)), (None, None));
        // Of the action whose light it is.
        assert_eq!(color(&w, "jump 4; hotcue 3", 1), Some([1, 2, 3]));
        assert_eq!(color(&w, "sync; hotcue 3", 1), None);
        assert_eq!(color(&w, "if shift then play else hotcue 3", 1), Some([1, 2, 3]));
        assert_eq!(color(&w, "if not shift then play else hotcue 3", 1), None);
        assert_eq!(color(&w, "if shift then hotcue 3", 1), None);
    }

    #[test]
    fn stems_mute_solo_and_follow_a_fader() {
        let mut w = world();
        let gains = |e: &[Effect]| match decks(e).last() {
            Some((_, DeckAction::SetStemGains(g))) => *g,
            other => panic!("{other:?}"),
        };
        let lit = |w: &World, src: &str| light(w, &parse(src).unwrap(), 0);
        assert_eq!(lit(&w, "stem vocal"), Some(true));
        let (e, _) = run(&mut w, "stem vocal", 0, Input::Press);
        assert_eq!(gains(&e), [0.0, 1.0, 1.0, 1.0, 1.0]);
        assert_eq!(lit(&w, "stem vocal"), Some(false));
        assert_eq!(lit(&w, "stems instrumental"), Some(true));
        let (e, _) = run(&mut w, "stem vocal", 0, Input::Press);
        assert_eq!(gains(&e), dj_engine::stems::ALL_ON);
        // Solo, and again: all back.
        let (e, _) = run(&mut w, "only_stem bass", 0, Input::Press);
        assert_eq!(gains(&e), [0.0, 0.0, 1.0, 0.0, 0.0]);
        assert_eq!(lit(&w, "only_stem bass"), Some(true));
        let (e, _) = run(&mut w, "only_stem bass", 0, Input::Press);
        assert_eq!(gains(&e), dj_engine::stems::ALL_ON);
        // Presets, levels, a knob, the other deck untouched.
        let (e, _) = run(&mut w, "stems acapella", 0, Input::Press);
        assert_eq!(gains(&e), [1.0, 0.0, 0.0, 0.0, 0.0]);
        let (e, _) = run(&mut w, "stems all; stem kick 50; stem hihat off", 0, Input::Press);
        assert_eq!(gains(&e), [1.0, 1.0, 1.0, 0.5, 0.0]);
        let (e, _) = run(&mut w, "stem melody", 0, Input::Abs(0.25));
        assert_eq!(gains(&e)[1], 0.25);
        assert_eq!(position(&w, &parse("stem melody").unwrap(), 0), Some(0.25));
        assert_eq!(w.decks[1].stems, StemLevels::default());
        // Not a part's name, or a level where a switch should be.
        assert!(parse("stem drums").is_err());
        assert!(parse("stem vocal loud").is_err());
        assert!(parse("only_stem").is_err());
        assert!(parse("stems kick").is_err());
    }

    #[test]
    fn positions() {
        let mut w = world();
        let at = |w: &World, src: &str, d| position(w, &parse(src).unwrap(), d);
        assert_eq!(at(&w, "volume", 0), Some(1.0));
        run(&mut w, "volume", 0, Input::Abs(0.25));
        assert!((at(&w, "volume", 0).unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(at(&w, "eq_low", 1), Some(0.5), "centre");
        assert_eq!(at(&w, "crossfader", 1), Some(0.5));
        run(&mut w, "tempo", 0, Input::Abs(0.75));
        assert!((at(&w, "tempo", 0).unwrap() - 0.75).abs() < 1e-6);
        assert_eq!(at(&w, "volume 50", 0), None, "a button, not a fader");
        assert_eq!(at(&w, "play", 0), None);
        assert!((at(&w, "if shift then B volume else volume", 0).unwrap() - 0.25).abs() < 1e-6);
    }

    fn world() -> World {
        let mut w = World::default();
        w.decks[0].loaded = true;
        w.decks[1].loaded = true;
        w
    }

    fn run(w: &mut World, src: &str, deck: usize, input: Input) -> (Vec<Effect>, Vec<Release>) {
        press(w, &parse(src).unwrap(), deck, input)
    }

    fn decks(effects: &[Effect]) -> Vec<(usize, DeckAction)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Deck(d, a) => Some((*d, a.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn transport_toggles_follow_the_engine() {
        let mut w = world();
        let (e, _) = run(&mut w, "play", 1, Input::Press);
        assert_eq!(decks(&e), [(1, DeckAction::TogglePlay)]);
        assert_eq!(decks(&run(&mut w, "A play off", 1, Input::Press).0), [(0, DeckAction::Pause)]);
        w.decks[0].sync = true;
        assert_eq!(decks(&run(&mut w, "sync", 0, Input::Press).0), [(0, DeckAction::SetSync(false))]);
        assert_eq!(decks(&run(&mut w, "other sync", 1, Input::Press).0), [(0, DeckAction::SetSync(false))]);
        assert_eq!(decks(&run(&mut w, "sync on", 0, Input::Press).0), [(0, DeckAction::SetSync(true))]);
        // A fader does not press buttons.
        assert!(run(&mut w, "sync", 0, Input::Abs(1.0)).0.is_empty());
    }

    #[test]
    fn momentary_actions_undo_on_release() {
        let mut w = world();
        let (e, rel) = run(&mut w, "cue", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::CueDown)]);
        assert_eq!(decks(&release(&mut w, rel, 0.2)), [(0, DeckAction::CueUp)]);

        let (e, rel) = run(&mut w, "hotcue 3; roll 1/4", 1, Input::Press);
        assert_eq!(decks(&e), [(1, DeckAction::HotCue(2)), (1, DeckAction::LoopRoll(0.25))]);
        assert_eq!(decks(&release(&mut w, rel, 0.2)), [(1, DeckAction::LoopRollEnd), (1, DeckAction::HotCueRelease(2))]);

        let (e, rel) = run(&mut w, "bend -4", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::SetBend(-0.04))]);
        assert_eq!(decks(&release(&mut w, rel, 1.0)), [(0, DeckAction::SetBend(0.0))]);
    }

    #[test]
    fn shift_and_variables() {
        let mut w = world();
        let s = parse("if shift then hotcue_delete 1 else hotcue 1").unwrap();
        assert_eq!(decks(&press(&mut w, &s, 0, Input::Press).0), [(0, DeckAction::HotCue(0))]);
        let (_, shift_rel) = run(&mut w, "shift", 0, Input::Press);
        assert_eq!(decks(&press(&mut w, &s, 0, Input::Press).0), [(0, DeckAction::HotCueDelete(0))]);
        release(&mut w, shift_rel, 0.5);
        assert_eq!(decks(&press(&mut w, &s, 0, Input::Press).0), [(0, DeckAction::HotCue(0))]);

        let page = parse("cycle page 3").unwrap();
        for want in [1.0, 2.0, 0.0, 1.0] {
            press(&mut w, &page, 0, Input::Press);
            assert_eq!(w.vars["page"], want);
        }
        let (e, _) = run(&mut w, "if page == 1 then loop 8 else loop 2", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::AutoLoop(8.0))]);
        run(&mut w, "toggle x", 0, Input::Press);
        assert_eq!(w.vars["x"], 1.0);
        run(&mut w, "toggle x; set y 5", 0, Input::Press);
        assert_eq!((w.vars["x"], w.vars["y"]), (0.0, 5.0));
    }

    #[test]
    fn held_is_decided_when_the_button_is_let_go() {
        let mut w = world();
        let s = parse("if held 500ms then loop_exit else loop 4").unwrap();
        let (now, rel) = press(&mut w, &s, 0, Input::Press);
        assert!(now.is_empty());
        assert_eq!(decks(&release(&mut w, rel.clone(), 0.2)), [(0, DeckAction::AutoLoop(4.0))]);
        assert_eq!(decks(&release(&mut w, rel, 0.8)), [(0, DeckAction::LoopExit)]);
        // A momentary action chosen at release is a tap.
        let (_, rel) = run(&mut w, "if held then cue", 0, Input::Press);
        assert_eq!(decks(&release(&mut w, rel, 1.0)), [(0, DeckAction::CueDown), (0, DeckAction::CueUp)]);
    }

    #[test]
    fn levels_absolute_relative_and_from_controls() {
        let mut w = world();
        let vol = |w: &World| w.mirror.decks[0].volume;
        run(&mut w, "volume 50", 0, Input::Press);
        assert_eq!(vol(&w), 0.5);
        let (e, _) = run(&mut w, "volume +10; volume +10", 0, Input::Press);
        assert!((vol(&w) - 0.7).abs() < 1e-6);
        assert!(e.contains(&Effect::Shown(Shown { deck: Some(0), key: "volume", band: None, value: vol(&w) as f64 })));
        run(&mut w, "volume +80", 0, Input::Press);
        assert_eq!(vol(&w), 1.0, "clamped");
        run(&mut w, "volume", 0, Input::Abs(0.25));
        assert_eq!(vol(&w), 0.25);
        run(&mut w, "volume", 0, Input::Rel(-64.0));
        assert!(vol(&w).abs() < 1e-6, "an encoder sweeps the range in 128 steps");

        let (e, _) = run(&mut w, "crossfader to -50", 1, Input::Press);
        assert_eq!(e[0], Effect::Mixer(MixerAction::Crossfader(-0.5)));
        run(&mut w, "crossfader", 1, Input::Abs(0.5));
        assert_eq!(w.mirror.crossfader, 0.0, "the centre of a knob is the centre");
        run(&mut w, "eq_low", 1, Input::Abs(0.0));
        assert_eq!(w.mirror.decks[1].eq[0], -1.0);

        // Tempo: a fader covers the deck's pitch range; numbers are percent.
        w.mirror.decks[0].pitch_range = 0.16;
        assert_eq!(decks(&run(&mut w, "tempo", 0, Input::Abs(1.0)).0), [(0, DeckAction::SetTempo(0.16))]);
        assert_eq!(decks(&run(&mut w, "tempo -0.5", 0, Input::Press).0), [(0, DeckAction::SetTempo(0.155))]);
        assert_eq!(decks(&run(&mut w, "tempo 0", 0, Input::Press).0), [(0, DeckAction::SetTempo(0.0))]);
        assert_eq!(decks(&run(&mut w, "key +2; key +2", 0, Input::Press).0), [(0, DeckAction::SetKeyShift(2.0)), (0, DeckAction::SetKeyShift(4.0))]);
        // A button with a level and no number does nothing.
        assert!(run(&mut w, "volume", 0, Input::Press).0.is_empty());
    }

    #[test]
    fn kill_switches_bring_back_what_was_there() {
        let mut w = world();
        run(&mut w, "eq_low 30", 0, Input::Press);
        let (e, _) = run(&mut w, "kill_low", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::SetEq { band: 0, value: -1.0 })]);
        let (e, _) = run(&mut w, "kill_low", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::SetEq { band: 0, value: 0.3 })]);
        run(&mut w, "kill_low on", 0, Input::Press);
        assert!(run(&mut w, "kill_low on", 0, Input::Press).0.is_empty());
        // Turning the knob ends the kill.
        run(&mut w, "eq_low 10", 0, Input::Press);
        assert!(w.mirror.decks[0].killed[0].is_none());
    }

    #[test]
    fn loops_jumps_and_sizes() {
        let mut w = world();
        assert_eq!(decks(&run(&mut w, "loop", 0, Input::Press).0), [(0, DeckAction::AutoLoop(4.0))]);
        let (e, _) = run(&mut w, "loop_size down", 0, Input::Press);
        assert_eq!(e, [Effect::Shown(Shown { deck: Some(0), key: "loopBeats", band: None, value: 2.0 })]);
        run(&mut w, "loop_size", 0, Input::Rel(-1.0));
        assert_eq!(decks(&run(&mut w, "loop", 0, Input::Press).0), [(0, DeckAction::AutoLoop(1.0))]);
        assert_eq!(decks(&run(&mut w, "jump back", 1, Input::Press).0), [(1, DeckAction::BeatJump(-4.0))]);
        assert_eq!(decks(&run(&mut w, "jump 16", 1, Input::Press).0), [(1, DeckAction::BeatJump(16.0))]);
        run(&mut w, "jump_size 32", 1, Input::Press);
        assert_eq!(decks(&run(&mut w, "jump", 1, Input::Rel(-2.0)).0), [(1, DeckAction::BeatJump(-32.0))]);
    }

    #[test]
    fn the_window_gets_pads_browsing_and_loading() {
        let mut w = world();
        let (e, rel) = run(&mut w, "pad 2", 1, Input::Press);
        assert_eq!(e, [Effect::Ui(Ui::Pad { deck: 1, index: 1, down: true, shift: false })]);
        assert_eq!(release(&mut w, rel, 0.1), [Effect::Ui(Ui::Pad { deck: 1, index: 1, down: false, shift: false })]);
        let (e, _) = run(&mut w, "pad 1 shift", 0, Input::Press);
        assert!(matches!(e[0], Effect::Ui(Ui::Pad { shift: true, .. })));
        assert_eq!(run(&mut w, "browse", 0, Input::Rel(-3.0)).0, [Effect::Ui(Ui::Browse { by: -3 })]);
        assert_eq!(run(&mut w, "browse -10", 0, Input::Press).0, [Effect::Ui(Ui::Browse { by: -10 })]);
        assert_eq!(run(&mut w, "B load", 0, Input::Press).0, [Effect::Ui(Ui::Load { deck: 1 })]);
        let (e, rel) = run(&mut w, "layout live", 0, Input::Press);
        assert_eq!(e, [Effect::Ui(Ui::Layout { name: "live".into() })]);
        assert!(rel.is_empty(), "stays when the key is let go");
        assert!(run(&mut w, "layout next", 0, Input::Abs(0.5)).0.is_empty(), "a turning knob does not flip through them");
        assert_eq!(serde_json::to_string(&Ui::Layout { name: "next".into() }).unwrap(), r#"{"kind":"layout","name":"next"}"#);
    }

    #[test]
    fn the_jog_scratches_when_touched_and_nudges_otherwise() {
        let mut w = world();
        w.decks[0].playing = true;
        let (e, touch) = run(&mut w, "touch", 0, Input::Press);
        assert_eq!(decks(&e), [(0, DeckAction::ScratchTouch(true))]);
        w.now = 1.0;
        let (e, _) = run(&mut w, "jog 512", 0, Input::Rel(256.0));
        assert_eq!(decks(&e), [(0, DeckAction::ScratchMove(0.9))]);
        assert_eq!(decks(&release(&mut w, touch, 1.0)), [(0, DeckAction::ScratchTouch(false))]);

        w.now = 2.0;
        let (e, _) = run(&mut w, "jog", 0, Input::Rel(5.0));
        assert!(matches!(decks(&e)[..], [(0, DeckAction::SetBend(b))] if b > 0.0));
        w.now = 2.01;
        assert!(idle(&mut w).is_empty());
        w.now = 2.2;
        assert_eq!(decks(&idle(&mut w)), [(0, DeckAction::SetBend(0.0))]);

        // On a paused deck the wheel moves through the track.
        w.decks[0].playing = false;
        w.now = 3.0;
        let (e, _) = run(&mut w, "jog", 0, Input::Rel(-512.0));
        assert_eq!(decks(&e), [(0, DeckAction::ScratchTouch(true)), (0, DeckAction::ScratchMove(-1.8))]);
        w.now = 3.5;
        assert_eq!(decks(&idle(&mut w)), [(0, DeckAction::ScratchTouch(false))]);
    }

    #[test]
    fn lights_show_the_state_of_the_first_action() {
        let mut w = world();
        let light_of = |w: &World, s: &str, d: usize| light(w, &parse(s).unwrap(), d);
        assert_eq!(light_of(&w, "play", 0), Some(false));
        w.decks[0].playing = true;
        assert_eq!(light_of(&w, "play", 0), Some(true));
        assert_eq!(light_of(&w, "B play", 0), Some(false));
        w.decks[1].hot_cues[2] = true;
        assert_eq!(light_of(&w, "hotcue 3", 1), Some(true));
        let s = "if shift then sync else hotcue 1";
        assert_eq!(light_of(&w, s, 1), Some(false));
        w.vars.insert("shift".into(), 1.0);
        w.decks[1].sync = true;
        assert_eq!(light_of(&w, s, 1), Some(true));
        assert_eq!(light_of(&w, "browse +1", 0), None);
        assert_eq!(light_of(&w, "layout live", 0), None);
        assert_eq!(light_of(&w, "nothing; slip", 0), Some(false));
    }
}
