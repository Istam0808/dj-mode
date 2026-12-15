use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TRACK_ID: AtomicU64 = AtomicU64::new(1);

/// A fully decoded track: interleaved stereo `f32` at the file's own sample
/// rate. Decks read it with interpolation, so no resampling is needed when
/// the output device runs at a different rate.
pub struct Track {
    /// Unique per decode, used to match late analysis results to a deck.
    pub id: u64,
    pub sample_rate: u32,
    pub frames: usize,
    /// Interleaved L/R samples, `frames * 2` long.
    pub samples: Vec<f32>,
}

impl Track {
    pub fn new(sample_rate: u32, samples: Vec<f32>) -> Self {
        let frames = samples.len() / 2;
        Self {
            id: NEXT_TRACK_ID.fetch_add(1, Ordering::Relaxed),
            sample_rate,
            frames,
            samples,
        }
    }

    /// Length in seconds.
    pub fn duration(&self) -> f64 {
        self.frames as f64 / self.sample_rate as f64
    }

    /// Stereo frame `i`, or silence outside the track.
    #[inline]
    pub fn frame(&self, i: isize) -> (f32, f32) {
        if i < 0 || i as usize >= self.frames {
            return (0.0, 0.0);
        }
        let k = i as usize * 2;
        (self.samples[k], self.samples[k + 1])
    }

    /// Mono mixdown, for analysis.
    pub fn mono(&self) -> Vec<f32> {
        self.samples
            .chunks_exact(2)
            .map(|c| 0.5 * (c[0] + c[1]))
            .collect()
    }
}

/// A constant-tempo beat grid: beat `n` sits at `first_beat + n * 60 / bpm`
/// seconds. `n` may be negative, so `first_beat` is simply any beat's time.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Beatgrid {
    pub bpm: f64,
    pub first_beat: f64,
}

impl Beatgrid {
    /// Seconds per beat.
    pub fn beat_len(&self) -> f64 {
        60.0 / self.bpm
    }

    /// Fractional beat index at time `t` (seconds).
    pub fn beat_at(&self, t: f64) -> f64 {
        (t - self.first_beat) / self.beat_len()
    }

    /// Time (seconds) of fractional beat index `beat`.
    pub fn time_of(&self, beat: f64) -> f64 {
        self.first_beat + beat * self.beat_len()
    }

    /// Time of the beat closest to `t`.
    pub fn nearest_beat(&self, t: f64) -> f64 {
        self.time_of(self.beat_at(t).round())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beatgrid_math() {
        let g = Beatgrid { bpm: 120.0, first_beat: 0.25 };
        assert_eq!(g.beat_len(), 0.5);
        assert_eq!(g.beat_at(1.25), 2.0);
        assert_eq!(g.time_of(-1.0), -0.25);
        assert_eq!(g.nearest_beat(1.3), 1.25);
    }
}
