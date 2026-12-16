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
    analyze_mono(&track.mono(), track.sample_rate)
}

/// Analyse a mono mixdown at `sr`.
pub fn analyze_mono(mono: &[f32], sr: u32) -> (Analysis, Waveform) {
    let waveform = waveform::compute(mono, sr);
    let grid = bpm::detect(mono, sr).map(|t| Beatgrid { bpm: t.bpm, first_beat: t.first_beat });
    let key = key::detect(mono, sr);
    let first_sound = first_sound(mono, sr);
    let loudness_db = loudness(mono, sr);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analysis_runs_at_any_sample_rate() {
        for sr in [8_000, 22_050, 44_100, 96_000, 192_000] {
            let beat = bpm::tests::synth_beat(124.0, 0.2, 30.0, sr);
            let (a, wf) = analyze_mono(&beat, sr);
            let g = a.grid.unwrap_or_else(|| panic!("no tempo at {sr} Hz"));
            assert!((g.bpm - 124.0).abs() < 0.5, "{} at {sr} Hz", g.bpm);
            assert!((wf.bins() as f64 / wf.rate - 30.0).abs() < 0.1);
        }
        // Too short or silent: no tempo, no key, no crash.
        for sr in [8_000, 96_000] {
            let (a, _) = analyze_mono(&vec![0.0; sr as usize], sr);
            assert!(a.grid.is_none() && a.key.is_none());
        }
    }
}
