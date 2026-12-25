//! Messages from the control side to the audio thread.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::announce::AnnounceCmd;
use crate::color::ColorFx;
use crate::fx::FxKind;
use crate::sampler::SamplerCmd;
use crate::scratch::ScratchRun;
use crate::track::{Beatgrid, Track};
use crate::{HOT_CUES, SAVED_LOOPS};

/// Stretches of a track to keep quiet: the words a karaoke must not let
/// the audience hear.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Censor {
    /// The track they are in.
    pub track_id: u64,
    /// Seconds of the track, in order and apart.
    pub zones: Vec<(f64, f64)>,
    /// Only the voice goes quiet when the track is split into stems (else
    /// all of it).
    pub voice: bool,
}

impl Censor {
    /// `at` (seconds) is in a stretch.
    pub fn covers(&self, at: f64) -> bool {
        let i = self.zones.partition_point(|z| z.1 < at);
        self.zones.get(i).is_some_and(|z| z.0 <= at)
    }
}

pub enum Command {
    Deck(usize, DeckCmd),
    Mixer(MixerCmd),
    Sampler(SamplerCmd),
    /// A phrase said over the music.
    Announce(AnnounceCmd),
    /// Copy the master into this ring buffer (`None`: stop).
    Record(Option<rtrb::Producer<f32>>),
    /// A copy of the master for a live stream (apart from the recording).
    Broadcast(Option<rtrb::Producer<f32>>),
    /// And one for the video being recorded or sent out live.
    VideoTap(Option<rtrb::Producer<f32>>),
    /// Copy this many beats of the master, from the next beat, into the
    /// ring buffer, then let it go (`None`: stop early).
    Capture(Option<(rtrb::Producer<f32>, f64)>),
    /// Put deck `from`'s track on deck `to`: same place, same tempo, in sync.
    CloneDeck { from: usize, to: usize },
}

/// A track's stored cue points, in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CueSet {
    pub cue: Option<f64>,
    pub hot_cues: [Option<f64>; HOT_CUES],
    pub saved_loops: [Option<(f64, f64)>; SAVED_LOOPS],
}

/// One stored cue point, in seconds (see `Engine::restore_cues`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CuePoint {
    Cue(f64),
    Hot(usize, f64),
    Loop(usize, f64, f64),
}

impl CueSet {
    pub fn points(&self) -> impl Iterator<Item = CuePoint> + '_ {
        let cue = self.cue.map(CuePoint::Cue);
        let hot = self.hot_cues.iter().enumerate().filter_map(|(i, h)| h.map(|t| CuePoint::Hot(i, t)));
        let loops = self
            .saved_loops
            .iter()
            .enumerate()
            .filter_map(|(i, l)| l.map(|(a, b)| CuePoint::Loop(i, a, b)));
        cue.into_iter().chain(hot).chain(loops)
    }
}

/// Per-deck actions. Times are in seconds of the track; tempo values are
/// fractions (0.05 = +5 %).
#[derive(Clone)]
pub enum DeckCmd {
    Load(Arc<Track>),
    Unload,
    /// The track's parts (see [`crate::stems`]), if the deck still holds it.
    SetStems(Arc<crate::stems::Stems>),
    /// How loud each part plays, 0…1: vocal, melody, bass, kick, hi-hat.
    SetStemGains(crate::stems::Gains),
    /// Karaoke censoring: stretches of the track to keep quiet (none: off).
    /// The old one is freed off the audio thread.
    SetCensor(Option<Arc<Censor>>),
    /// Set the beat grid, but only if the deck still holds track `track_id`.
    /// `auto_cue` (seconds) becomes the cue point if the deck is still
    /// parked at the start.
    /// The grid travels boxed (a floating grid is big) and the box is freed
    /// off the audio thread.
    SetBeatgrid { track_id: u64, grid: Option<Box<Beatgrid>>, auto_cue: Option<f64> },
    /// Restore a stored cue point, but only if the deck still holds `track_id`.
    RestoreCue { track_id: u64, point: CuePoint },
    Play,
    Pause,
    TogglePlay,
    /// Stop and return to the cue point.
    Stop,
    /// CUE button pressed / released (CDJ behaviour).
    CueDown,
    CueUp,
    Seek(f64),
    SetTempo(f64),
    /// Temporary speed change (pitch bend / jog nudge), as a fraction.
    SetBend(f64),
    SetSync(bool),
    SetQuantize(bool),
    /// Keep the pitch when the tempo changes (master tempo).
    SetKeyLock(bool),
    /// Pitch shift in semitones (−12…12), independent of tempo.
    SetKeyShift(f64),
    /// Hot cue pad: jump to it, or set it if the slot is empty.
    HotCue(usize),
    /// Hot cue pad released: in slip mode, back to where the track would be.
    HotCueRelease(usize),
    HotCueDelete(usize),
    /// Loop of `n` beats from the current (quantised) position; toggles off
    /// if the same loop is already running.
    AutoLoop(f64),
    LoopIn,
    LoopOut,
    LoopExit,
    /// Re-enter the last loop.
    Reloop,
    LoopHalve,
    LoopDouble,
    /// Loop of `n` beats while the pad is held; on release the track carries
    /// on where it would have been without the loop.
    LoopRoll(f64),
    /// Release a loop roll, a slice pad or a held cue loop.
    LoopRollEnd,
    /// Cue loop pad: jump to hot cue `index` (or set it at the playhead if
    /// empty) and loop `beats` from it. With `hold`, the loop lasts while the
    /// pad is held and the track then carries on where it would have been;
    /// release with `LoopRollEnd`.
    CueLoop { index: usize, beats: f64, hold: bool },
    /// Slicer pad: the stretch of track around the playhead is cut into 8
    /// slices of `beats`; slice `index` loops while held, in time with the
    /// track, which carries on underneath. Release with `LoopRollEnd`.
    Slice(usize, f64),
    /// Saved loop slot: set it up as the current loop (it engages when the
    /// playhead gets there), or save the current loop if the slot is empty.
    SavedLoop(usize),
    /// Saved loop slot: jump to it and loop.
    SavedLoopJump(usize),
    SavedLoopDelete(usize),
    BeatJump(f64),
    /// Slip mode: scratching, held hot cues and loops become temporary, and
    /// the track keeps running underneath.
    SetSlip(bool),
    /// Click on every beat of the grid (for checking it by ear).
    SetMetronome(bool),
    /// Put an effect in an FX slot (or empty it), with its default params.
    SetFx { slot: usize, kind: Option<FxKind> },
    SetFxOn { slot: usize, on: bool },
    /// One of the slot effect's two params; see [`FxKind`] for what they mean.
    SetFxParam { slot: usize, index: usize, value: f32 },
    /// Hand on the platter (vinyl mode): the jog takes over the playhead.
    ScratchTouch(bool),
    /// Platter movement while touched, in seconds of audio.
    ScratchMove(f64),
    /// Play a scratch pattern: once, or over and over until its
    /// `ScratchEnd`. The track carries on underneath, so afterwards it is
    /// where it would have been. (Boxed: a pattern is big; the box is freed
    /// off the audio thread.)
    ScratchPlay(Box<ScratchRun>),
    /// Let go of the scratch with this id: it finishes the pass it is in.
    ScratchEnd(u32),
    /// Stop the scratch now.
    ScratchStop,
    /// No sound while the record moves backwards (by hand, by a pattern or
    /// under timecode; the Backspin effect stays as it is).
    SetNoReverse(bool),
    /// Keep the beat: after a hand scratch the deck is in phase again; with
    /// sync on, a new tempo takes the leader along and a nudge ends in phase.
    SetBeatHold(bool),
    SetVolume(f32),
    SetGainDb(f32),
    /// EQ band 0 = low, 1 = mid, 2 = high; knob -1 (kill) … 0 … +1.
    SetEq(usize, f32),
    /// The filter knob: -1 … 0 (off) … 1; what it does is the Color FX.
    SetFilter(f32),
    SetColorFx(ColorFx),
    /// Resonance of the filter knob's filter, 0 … 1 (0.2 by default).
    SetFilterResonance(f32),
    SetPfl(bool),
    SetXfAssign(XfAssign),
}

#[derive(Clone, Copy, Debug)]
pub enum MixerCmd {
    Crossfader(f32),
    CrossfaderCurve(CrossfaderCurve),
    MasterVolume(f32),
    /// Record the headphones instead of the master.
    RecordHeadphones(bool),
    HeadphoneVolume(f32),
    /// 0 = cue only, 1 = master only.
    HeadphoneMix(f32),
    Routing(Routing),
    /// Master effects: three slots like a deck's, without brake and backspin.
    MasterFx { slot: usize, kind: Option<FxKind> },
    MasterFxOn { slot: usize, on: bool },
    MasterFxParam { slot: usize, index: usize, value: f32 },
    /// An effect that comes in on the deck the crossfader moves away from.
    MixFx(Option<ColorFx>),
    /// Sandbox on: the audience goes on hearing a copy of the one deck
    /// playing, everything else goes to the headphones only. Off: the deck
    /// carries on from where the copy has got to.
    Sandbox(bool),
    /// The sandbox in different ears (headphones on outputs of their own):
    /// the hall in the left one, the rehearsal in the right one, each in
    /// mono. Outside the sandbox it changes nothing.
    SandboxSplit(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum XfAssign {
    #[default]
    Thru,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum CrossfaderCurve {
    /// Constant power.
    Smooth,
    /// Both sides at full level in the middle.
    #[default]
    Full,
    /// Sharp cut at the edges, for scratching.
    Cut,
}

/// How master and headphones map onto the output device's channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Routing {
    /// Master on outputs 1-2, no headphones.
    #[default]
    Master,
    /// Master on 1-2, headphones on 3-4 (DJ controllers, 4-out cards).
    MasterHeadphones,
    /// Y-cable: master in mono on the left, headphones in mono on the right.
    SplitMono,
    /// A hardware mixer does the mixing: deck A on 1-2, deck B on 3-4, each
    /// before its channel fader and the crossfader (EQ and deck effects
    /// stay on).
    ExternalMixer,
}

impl Routing {
    /// Output channels it needs.
    /// Outputs to ask the card for. The external mixer takes a pair per
    /// deck; a card with fewer gives the first decks theirs.
    pub fn channels(self) -> u16 {
        match self {
            Routing::MasterHeadphones => 4,
            Routing::ExternalMixer => 2 * crate::MAX_DECKS as u16,
            _ => 2,
        }
    }
}

impl CrossfaderCurve {
    /// Gains for the left and right side at position `x` (-1 … 1).
    pub fn gains(self, x: f32) -> (f32, f32) {
        let x = x.clamp(-1.0, 1.0);
        match self {
            CrossfaderCurve::Smooth => {
                let a = (x + 1.0) * std::f32::consts::FRAC_PI_4;
                (a.cos(), a.sin())
            }
            CrossfaderCurve::Full => ((1.0 - x).min(1.0), (1.0 + x).min(1.0)),
            CrossfaderCurve::Cut => {
                let edge = |v: f32| ((1.0 - v) / 0.06).clamp(0.0, 1.0);
                (edge(x), edge(-x))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfader_edges_and_centre() {
        for c in [CrossfaderCurve::Smooth, CrossfaderCurve::Full, CrossfaderCurve::Cut] {
            let (l, r) = c.gains(-1.0);
            assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6, "{c:?}");
            let (l, r) = c.gains(1.0);
            assert!(l.abs() < 1e-6 && (r - 1.0).abs() < 1e-6, "{c:?}");
        }
        assert_eq!(CrossfaderCurve::Full.gains(0.0), (1.0, 1.0));
        assert_eq!(CrossfaderCurve::Cut.gains(0.5), (1.0, 1.0));
    }
}
