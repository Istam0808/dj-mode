//! Messages from the control side to the audio thread.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::track::{Beatgrid, Track};

pub enum Command {
    Deck(usize, DeckCmd),
    Mixer(MixerCmd),
}

/// Per-deck actions. Times are in seconds of the track; tempo values are
/// fractions (0.05 = +5 %).
#[derive(Clone)]
pub enum DeckCmd {
    Load(Arc<Track>),
    Unload,
    /// Set the beat grid, but only if the deck still holds track `track_id`.
    /// `auto_cue` (seconds) becomes the cue point if the deck is still
    /// parked at the start.
    SetBeatgrid { track_id: u64, grid: Option<Beatgrid>, auto_cue: Option<f64> },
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
    LoopRollEnd,
    BeatJump(f64),
    /// Slip mode: scratching, held hot cues and loops become temporary, and
    /// the track keeps running underneath.
    SetSlip(bool),
    /// Hand on the platter (vinyl mode): the jog takes over the playhead.
    ScratchTouch(bool),
    /// Platter movement while touched, in seconds of audio.
    ScratchMove(f64),
    SetVolume(f32),
    SetGainDb(f32),
    /// EQ band 0 = low, 1 = mid, 2 = high; knob -1 (kill) … 0 … +1.
    SetEq(usize, f32),
    SetFilter(f32),
    SetPfl(bool),
    SetXfAssign(XfAssign),
}

#[derive(Clone, Copy, Debug)]
pub enum MixerCmd {
    Crossfader(f32),
    CrossfaderCurve(CrossfaderCurve),
    MasterVolume(f32),
    HeadphoneVolume(f32),
    /// 0 = cue only, 1 = master only.
    HeadphoneMix(f32),
    Routing(Routing),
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
