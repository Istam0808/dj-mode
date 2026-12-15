//! Offline track analysis: beat grid, key, waveform and loudness.
//! Runs on worker threads, never on the audio thread.

pub mod bpm;
pub mod key;
pub mod waveform;

use serde::{Deserialize, Serialize};

use crate::track::{Beatgrid, Track};
pub use key::Key;
pub use waveform::Waveform;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub grid: Option<Beatgrid>,
    pub key: Option<Key>,
    /// First audible moment, seconds (good default cue point).
    pub first_sound: f64,
    /// Gated RMS loudness in dBFS, for automatic gain.
    pub loudness_db: f32,
}

/// Analyse a decoded track. Takes about a second for a 5-minute track in an
/// optimised build.
pub fn analyze(track: &Track) -> (Analysis, Waveform) {
    let mono = track.mono();
    let sr = track.sample_rate;
    let waveform = waveform::compute(&mono, sr);
    let grid = bpm::detect(&mono, sr).map(|t| Beatgrid { bpm: t.bpm, first_beat: t.first_beat });
    let key = key::detect(&mono, sr);
    let first_sound = first_sound(&mono, sr);
    let loudness_db = loudness(&mono, sr);
    (Analysis { grid, key, first_sound, loudness_db }, waveform)
}

/// Time of the first sample above -40 dBFS.
fn first_sound(mono: &[f32], sr: u32) -> f64 {
    mono.iter().position(|x| x.abs() > 0.01).map(|i| i as f64 / sr as f64).unwrap_or(0.0)
}

/// Mean power of the 400 ms blocks louder than -40 dBFS, in dBFS.
fn loudness(mono: &[f32], sr: u32) -> f32 {
    let block = (sr as usize * 2 / 5).max(1);
    let (mut sum, mut n) = (0.0f64, 0usize);
    for b in mono.chunks(block) {
        let ms = b.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>() / b.len() as f64;
        if ms > 1e-4 {
            sum += ms;
            n += 1;
        }
    }
    if n == 0 {
        return -60.0;
    }
    (10.0 * (sum / n as f64).log10()) as f32
}
