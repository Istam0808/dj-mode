//! State the audio thread publishes for the UI, through atomics only.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::Mutex;

use serde::Serialize;

use crate::timecode::TimecodeMode;
use crate::{FX_SLOTS, HOT_CUES, MAX_DECKS, SAMPLER_PADS, SAVED_LOOPS};

/// `f64` in an `AtomicU64`.
#[derive(Default)]
pub(crate) struct AtomicF64(AtomicU64);

impl AtomicF64 {
    pub fn new(v: f64) -> Self {
        Self(AtomicU64::new(v.to_bits()))
    }
    pub fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Relaxed)
    }
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }
}

/// Peak meter: the audio thread raises it, the reader takes and resets it.
/// Works because non-negative `f32` bit patterns sort like the floats.
#[derive(Default)]
pub(crate) struct PeakMeter(AtomicU32);

impl PeakMeter {
    pub fn raise(&self, v: f32) {
        self.0.fetch_max(v.abs().to_bits(), Relaxed);
    }
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

fn opt(v: f64) -> Option<f64> {
    if v.is_nan() {
        None
    } else {
        Some(v)
    }
}

pub(crate) struct DeckStatus {
    pub track_id: AtomicU64,
    pub duration: AtomicF64,
    pub position: AtomicF64,
    pub playing: AtomicBool,
    pub tempo: AtomicF64,
    pub rate: AtomicF64,
    pub sync: AtomicBool,
    pub quantize: AtomicBool,
    pub key_lock: AtomicBool,
    pub key_shift: AtomicF64,
    pub slip: AtomicBool,
    pub slip_position: AtomicF64,
    pub metronome: AtomicBool,
    /// Level of the channel in the master (fader × crossfader), f32 bits.
    pub out_gain: AtomicU32,
    /// Bit `i`: FX slot `i` is on.
    pub fx_on: AtomicU32,
    pub roll: AtomicF64,
    pub slice: AtomicF64,
    pub saved_in: [AtomicF64; SAVED_LOOPS],
    pub saved_out: [AtomicF64; SAVED_LOOPS],
    pub cue: AtomicF64,
    pub hot_cues: [AtomicF64; HOT_CUES],
    pub loop_in: AtomicF64,
    pub loop_out: AtomicF64,
    pub loop_active: AtomicBool,
    pub bpm: AtomicF64,
    pub first_beat: AtomicF64,
    pub pfl: AtomicBool,
    /// EQ knobs (low, mid, high), f32 bits.
    pub eq: [AtomicU32; 3],
    pub peak: [PeakMeter; 2],
    /// Timecode vinyl, written by its input: the record's speed (NaN: not
    /// in use) and the tone's level (f32 bits).
    pub timecode: AtomicF64,
    pub timecode_level: AtomicU32,
    /// Where the needle is, in seconds of the record (NaN: never read), how
    /// often it was put somewhere else, and whether the place is being read
    /// now. The place is stored before the count: whoever sees a new drop
    /// sees where to.
    pub timecode_pos: AtomicF64,
    pub timecode_drops: AtomicU32,
    pub timecode_locked: AtomicBool,
    /// What the place does to the deck (a [`TimecodeMode`]).
    pub timecode_mode: AtomicU8,
    /// The track's parts are there.
    pub stems: AtomicBool,
    /// Each part's level, f32 bits.
    pub stem_gains: [AtomicU32; crate::stems::STEMS],
    pub no_reverse: AtomicBool,
    pub beat_hold: AtomicBool,
    /// The scratch playing: its id (NaN: none), how far into the pattern
    /// (NaN: waiting for the beat), where it reads the track and how fast.
    pub scratch_id: AtomicF64,
    pub scratch_beat: AtomicF64,
    pub scratch_pos: AtomicF64,
    pub scratch_rate: AtomicF64,
    pub scratch_over: AtomicBool,
}

impl Default for DeckStatus {
    fn default() -> Self {
        DeckStatus {
            track_id: AtomicU64::new(0),
            duration: AtomicF64::new(0.0),
            position: AtomicF64::new(0.0),
            playing: AtomicBool::new(false),
            tempo: AtomicF64::new(0.0),
            rate: AtomicF64::new(0.0),
            sync: AtomicBool::new(false),
            quantize: AtomicBool::new(true),
            key_lock: AtomicBool::new(false),
            key_shift: AtomicF64::new(0.0),
            slip: AtomicBool::new(false),
            slip_position: AtomicF64::new(f64::NAN),
            metronome: AtomicBool::new(false),
            out_gain: AtomicU32::new(0),
            fx_on: AtomicU32::new(0),
            roll: AtomicF64::new(f64::NAN),
            slice: AtomicF64::new(f64::NAN),
            saved_in: std::array::from_fn(|_| AtomicF64::new(f64::NAN)),
            saved_out: std::array::from_fn(|_| AtomicF64::new(f64::NAN)),
            cue: AtomicF64::new(0.0),
            hot_cues: std::array::from_fn(|_| AtomicF64::new(f64::NAN)),
            loop_in: AtomicF64::new(f64::NAN),
            loop_out: AtomicF64::new(f64::NAN),
            loop_active: AtomicBool::new(false),
            bpm: AtomicF64::new(f64::NAN),
            first_beat: AtomicF64::new(0.0),
            pfl: AtomicBool::new(false),
            eq: std::array::from_fn(|_| AtomicU32::new(0)),
            peak: Default::default(),
            timecode: AtomicF64::new(f64::NAN),
            timecode_level: AtomicU32::new(0),
            timecode_pos: AtomicF64::new(f64::NAN),
            timecode_drops: AtomicU32::new(0),
            timecode_locked: AtomicBool::new(false),
            timecode_mode: AtomicU8::new(0),
            stems: AtomicBool::new(false),
            stem_gains: std::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())),
            no_reverse: AtomicBool::new(false),
            beat_hold: AtomicBool::new(false),
            scratch_id: AtomicF64::new(f64::NAN),
            scratch_beat: AtomicF64::new(f64::NAN),
            scratch_pos: AtomicF64::new(f64::NAN),
            scratch_rate: AtomicF64::new(0.0),
            scratch_over: AtomicBool::new(false),
        }
    }
}

pub(crate) struct Shared {
    pub decks: [DeckStatus; MAX_DECKS],
    pub master_peak: [PeakMeter; 2],
    pub headphone_peak: [PeakMeter; 2],
    /// Lowest limiter gain since last read, as f32 bits.
    pub limiter_gain: AtomicU32,
    /// Callback time / buffer time, as f32 bits.
    pub cpu_load: AtomicU32,
    pub sample_rate: AtomicU32,
    /// Buffer underruns reported by the device (audible dropouts).
    pub xruns: AtomicU64,
    pub running: AtomicBool,
    pub error: Mutex<Option<String>>,
    /// Bit per sampler pad.
    pub sampler_loaded: AtomicU32,
    pub sampler_playing: AtomicU32,
    pub sampler_audible: AtomicU32,
    /// Play position of each pad, 0 … 1, as f32 bits.
    pub sampler_progress: [AtomicU32; SAMPLER_PADS],
    pub sampler_peak: [PeakMeter; 2],
    /// Bit `i`: master FX slot `i` is on.
    pub master_fx_on: AtomicU32,
    /// The master is being copied to a recorder.
    pub recording: AtomicBool,
    /// Frames the recorder could not keep up with (lost from the recording).
    pub record_dropped: AtomicU64,
    /// The deck the audience hears in the sandbox (-1: none): where it is
    /// (secs), its tempo and gain.
    pub sandbox_deck: AtomicI32,
    pub sandbox_pos: AtomicF64,
    pub sandbox_tempo: AtomicF64,
    pub sandbox_gain: AtomicU32,
    /// An announcement: 0 none, 1 in the hall, 2 in the headphones; and how
    /// far into it, 0 … 1 (f32 bits).
    pub announce: AtomicU32,
    pub announce_progress: AtomicU32,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            decks: Default::default(),
            master_peak: Default::default(),
            headphone_peak: Default::default(),
            limiter_gain: AtomicU32::new(1f32.to_bits()),
            cpu_load: AtomicU32::new(0),
            sample_rate: AtomicU32::new(0),
            xruns: AtomicU64::new(0),
            running: AtomicBool::new(false),
            error: Mutex::new(None),
            sampler_loaded: AtomicU32::new(0),
            sampler_playing: AtomicU32::new(0),
            sampler_audible: AtomicU32::new(0),
            sampler_progress: Default::default(),
            sampler_peak: Default::default(),
            master_fx_on: AtomicU32::new(0),
            sandbox_deck: AtomicI32::new(-1),
            sandbox_pos: AtomicF64::new(f64::NAN),
            sandbox_tempo: AtomicF64::new(0.0),
            sandbox_gain: AtomicU32::new(0),
            announce: AtomicU32::new(0),
            announce_progress: AtomicU32::new(0),
            recording: AtomicBool::new(false),
            record_dropped: AtomicU64::new(0),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplerSnapshot {
    pub loaded: Vec<bool>,
    pub playing: Vec<bool>,
    /// Playing and not muted (an unmute pad between presses is playing but
    /// not heard).
    pub audible: Vec<bool>,
    /// Play position of each pad, 0 … 1.
    pub progress: Vec<f32>,
    pub peak: [f32; 2],
}

/// An announcement being heard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnounceSnapshot {
    pub playing: bool,
    /// In the headphones only (not in the hall).
    pub phones: bool,
    /// How far into it, 0 … 1.
    pub progress: f32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopSnapshot {
    pub start: f64,
    pub end: f64,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLoop {
    pub start: f64,
    pub end: f64,
}

/// A scratch playing on a deck ([`crate::scratch`]). The deck's own
/// `position` and `rate` stay those of the track underneath.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScratchSnapshot {
    pub id: u32,
    /// How far into the pattern, in beats; `None`: waiting for the beat.
    pub beat: Option<f64>,
    /// Where it reads the track (seconds), and how fast (1 = normal).
    pub position: f64,
    pub rate: f64,
    /// The track is heard underneath.
    pub over: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckSnapshot {
    pub track_id: u64,
    pub loaded: bool,
    pub duration: f64,
    pub position: f64,
    pub playing: bool,
    /// Pitch fader value as a fraction.
    pub tempo: f64,
    /// Actual playback speed (1.0 = normal), including bend and scratching.
    pub rate: f64,
    pub sync: bool,
    pub quantize: bool,
    pub key_lock: bool,
    /// Pitch shift in semitones.
    pub key_shift: f64,
    pub slip: bool,
    /// Where the track will carry on when the temporary action (slip, loop
    /// roll) ends, in seconds.
    pub slip_position: Option<f64>,
    pub metronome: bool,
    /// Level of the channel in the master: fader × crossfader, 0 … 1.
    pub out_gain: f32,
    /// Which FX slots are on (brake and backspin switch themselves off).
    pub fx_on: Vec<bool>,
    /// Size of the loop roll being held, in beats.
    pub roll: Option<f64>,
    /// Slicer pad being held.
    pub slice: Option<usize>,
    pub cue: f64,
    pub hot_cues: Vec<Option<f64>>,
    pub saved_loops: Vec<Option<SavedLoop>>,
    #[serde(rename = "loop")]
    pub loop_: Option<LoopSnapshot>,
    pub bpm: Option<f64>,
    pub first_beat: f64,
    pub pfl: bool,
    /// EQ knobs: low, mid, high (-1 kill … 0 … +1).
    pub eq: [f32; 3],
    pub peak: [f32; 2],
    /// Timecode vinyl in use: the record's speed (1 = normal).
    pub timecode: Option<f64>,
    /// The timecode tone's level, 0 … 1.
    pub timecode_level: f32,
    /// Where the needle is, in seconds of the record: 0 is the track's start,
    /// less is the run-in. None: the record has no code, or none was read yet.
    pub timecode_pos: Option<f64>,
    /// The place is being read now (not: counted on, or out of date).
    pub timecode_locked: bool,
    pub timecode_mode: TimecodeMode,
    /// The track's parts are ready to play with.
    pub stems: bool,
    /// Each part's level (vocal, melody, bass, kick, hi-hat).
    pub stem_gains: [f32; crate::stems::STEMS],
    /// No sound while the record moves backwards.
    pub no_reverse: bool,
    /// Back in phase after a hand scratch; with sync, both tempos move.
    pub beat_hold: bool,
    /// The scratch playing over the track, or waiting for the beat.
    pub scratch: Option<ScratchSnapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    pub decks: Vec<DeckSnapshot>,
    pub master_peak: [f32; 2],
    pub headphone_peak: [f32; 2],
    pub limiter_gain: f32,
    pub cpu_load: f32,
    pub sample_rate: u32,
    pub xruns: u64,
    pub running: bool,
    pub error: Option<String>,
    pub sampler: SamplerSnapshot,
    pub master_fx_on: Vec<bool>,
    pub recording: bool,
    pub record_dropped: u64,
    /// The sandbox, while on: the deck the audience hears and where.
    pub sandbox: Option<SandboxSnapshot>,
    pub announce: AnnounceSnapshot,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxSnapshot {
    pub deck: usize,
    /// Seconds into the track.
    pub position: f64,
    pub tempo: f64,
    /// Its fader and crossfader gain.
    pub gain: f32,
}

impl DeckSnapshot {
    /// The needle holds the deck in its place: jumps, seeking and loops do
    /// nothing there.
    pub fn held_by_needle(&self) -> bool {
        self.timecode.is_some() && self.timecode_mode == TimecodeMode::Absolute && self.timecode_pos.is_some()
    }
}

impl EngineSnapshot {
    /// The decks as the audience hears them: in the sandbox, the deck it
    /// hears plays on where it is, and nothing else is heard.
    pub fn heard(&self) -> std::borrow::Cow<'_, [DeckSnapshot]> {
        let Some(s) = self.sandbox else { return std::borrow::Cow::Borrowed(&self.decks) };
        let decks = self.decks.iter().enumerate().map(|(i, d)| {
            let mut d = d.clone();
            if i == s.deck {
                d.position = s.position;
                d.tempo = s.tempo;
                d.playing = true;
                d.out_gain = s.gain;
                d.sync = false;
                d.loop_ = None;
                d.slip_position = None;
                d.roll = None;
                d.slice = None;
            } else {
                d.playing = false;
                d.out_gain = 0.0;
            }
            // (A scratch is part of the rehearsal.)
            d.scratch = None;
            d
        });
        std::borrow::Cow::Owned(decks.collect())
    }
}

impl Shared {
    pub fn snapshot(&self) -> EngineSnapshot {
        let decks = self
            .decks
            .iter()
            .map(|d| {
                let loop_in = d.loop_in.get();
                let loop_out = d.loop_out.get();
                let track_id = d.track_id.load(Relaxed);
                DeckSnapshot {
                    track_id,
                    loaded: track_id != 0,
                    duration: d.duration.get(),
                    position: d.position.get(),
                    playing: d.playing.load(Relaxed),
                    tempo: d.tempo.get(),
                    rate: d.rate.get(),
                    sync: d.sync.load(Relaxed),
                    quantize: d.quantize.load(Relaxed),
                    key_lock: d.key_lock.load(Relaxed),
                    key_shift: d.key_shift.get(),
                    slip: d.slip.load(Relaxed),
                    slip_position: opt(d.slip_position.get()),
                    metronome: d.metronome.load(Relaxed),
                    out_gain: f32::from_bits(d.out_gain.load(Relaxed)),
                    fx_on: {
                        let bits = d.fx_on.load(Relaxed);
                        (0..FX_SLOTS).map(|i| bits & (1 << i) != 0).collect()
                    },
                    roll: opt(d.roll.get()),
                    slice: opt(d.slice.get()).map(|i| i as usize),
                    cue: d.cue.get(),
                    hot_cues: d.hot_cues.iter().map(|c| opt(c.get())).collect(),
                    saved_loops: d
                        .saved_in
                        .iter()
                        .zip(&d.saved_out)
                        .map(|(a, b)| Some(SavedLoop { start: opt(a.get())?, end: opt(b.get())? }))
                        .collect(),
                    loop_: if loop_in.is_nan() || loop_out.is_nan() {
                        None
                    } else {
                        Some(LoopSnapshot {
                            start: loop_in,
                            end: loop_out,
                            active: d.loop_active.load(Relaxed),
                        })
                    },
                    bpm: opt(d.bpm.get()),
                    first_beat: d.first_beat.get(),
                    pfl: d.pfl.load(Relaxed),
                    eq: std::array::from_fn(|b| f32::from_bits(d.eq[b].load(Relaxed))),
                    peak: [d.peak[0].take(), d.peak[1].take()],
                    timecode: opt(d.timecode.get()),
                    timecode_level: f32::from_bits(d.timecode_level.load(Relaxed)),
                    timecode_pos: opt(d.timecode_pos.get()),
                    timecode_locked: d.timecode_locked.load(Relaxed),
                    timecode_mode: TimecodeMode::from_u8(d.timecode_mode.load(Relaxed)),
                    stems: d.stems.load(Relaxed),
                    stem_gains: std::array::from_fn(|k| f32::from_bits(d.stem_gains[k].load(Relaxed))),
                    no_reverse: d.no_reverse.load(Relaxed),
                    beat_hold: d.beat_hold.load(Relaxed),
                    scratch: opt(d.scratch_id.get()).map(|id| ScratchSnapshot {
                        id: id as u32,
                        beat: opt(d.scratch_beat.get()),
                        position: d.scratch_pos.get(),
                        rate: d.scratch_rate.get(),
                        over: d.scratch_over.load(Relaxed),
                    }),
                }
            })
            .collect();
        EngineSnapshot {
            decks,
            master_peak: [self.master_peak[0].take(), self.master_peak[1].take()],
            headphone_peak: [self.headphone_peak[0].take(), self.headphone_peak[1].take()],
            limiter_gain: f32::from_bits(self.limiter_gain.swap(1f32.to_bits(), Relaxed)),
            cpu_load: f32::from_bits(self.cpu_load.load(Relaxed)),
            sample_rate: self.sample_rate.load(Relaxed),
            xruns: self.xruns.load(Relaxed),
            running: self.running.load(Relaxed),
            error: self.error.lock().ok().and_then(|e| e.clone()),
            master_fx_on: {
                let bits = self.master_fx_on.load(Relaxed);
                (0..FX_SLOTS).map(|i| bits & (1 << i) != 0).collect()
            },
            recording: self.recording.load(Relaxed),
            record_dropped: self.record_dropped.load(Relaxed),
            announce: {
                let on = self.announce.load(Relaxed);
                AnnounceSnapshot { playing: on != 0, phones: on == 2, progress: f32::from_bits(self.announce_progress.load(Relaxed)) }
            },
            sandbox: {
                let deck = self.sandbox_deck.load(Relaxed);
                let position = self.sandbox_pos.get();
                (deck >= 0 && !position.is_nan()).then(|| SandboxSnapshot {
                    deck: deck as usize,
                    position,
                    tempo: self.sandbox_tempo.get(),
                    gain: f32::from_bits(self.sandbox_gain.load(Relaxed)),
                })
            },
            sampler: {
                let bits = |a: &AtomicU32| {
                    let b = a.load(Relaxed);
                    (0..SAMPLER_PADS).map(|i| b & (1 << i) != 0).collect()
                };
                SamplerSnapshot {
                    loaded: bits(&self.sampler_loaded),
                    playing: bits(&self.sampler_playing),
                    audible: bits(&self.sampler_audible),
                    progress: self.sampler_progress.iter().map(|p| f32::from_bits(p.load(Relaxed))).collect(),
                    peak: [self.sampler_peak[0].take(), self.sampler_peak[1].take()],
                }
            },
        }
    }
}
