//! Click on every beat of the grid, for checking the grid by ear. The first
//! beat of each bar clicks higher. Lives on the audio thread.

use std::f32::consts::TAU;

use crate::track::Beatgrid;

/// Click pitch on ordinary beats and on the first beat of a bar.
const CLICK_HZ: f32 = 1000.0;
const ACCENT_HZ: f32 = 1500.0;
/// The click dies away with this time constant and stops after `CLICK_SECS`.
const DECAY_SECS: f32 = 0.006;
const CLICK_SECS: f32 = 0.04;
const LEVEL: f32 = 0.4;
pub(crate) const BEATS_PER_BAR: i64 = 4;

pub(crate) struct Metronome {
    pub on: bool,
    /// This block's grid, and the track's frames per second.
    grid: Option<(Beatgrid, f64)>,
    /// Click to start in this block: output frame, and whether it opens a bar.
    start: Option<(usize, bool)>,
    /// Output samples into the click playing now; `len` when quiet.
    at: usize,
    len: usize,
    accent: bool,
    sr: f32,
}

impl Metronome {
    pub fn new(sr: f64) -> Self {
        let len = (CLICK_SECS * sr as f32) as usize;
        Metronome { on: false, grid: None, start: None, at: len, len, accent: false, sr: sr as f32 }
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.len = (CLICK_SECS * sr as f32) as usize;
        self.at = self.len;
        self.sr = sr as f32;
    }

    /// Before a block: the grid to click on, and the track's sample rate.
    pub fn begin(&mut self, grid: Option<&Beatgrid>, track_sr: f64) {
        self.grid = match grid {
            Some(g) if self.on && g.bpm > 0.0 && track_sr > 0.0 => Some((*g, track_sr)),
            _ => None,
        };
        self.start = None;
    }

    /// The playhead went from `from` to `to` (track frames, before any loop
    /// wrap) while output frame `frame` played. A beat in `[from, to)` clicks.
    #[inline]
    pub fn moved(&mut self, from: f64, to: f64, frame: usize) {
        let Some((g, sr)) = &self.grid else { return };
        if to <= from {
            return;
        }
        let k = g.beat_at(from / sr).ceil();
        if k < g.beat_at(to / sr) {
            self.start = Some((frame, (k as i64).rem_euclid(BEATS_PER_BAR) == 0));
        }
    }

    /// Add this block's clicks to `out` (interleaved stereo).
    pub fn mix(&mut self, out: &mut [f32]) {
        let start = self.start.take();
        if start.is_none() && self.at >= self.len {
            return;
        }
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            if let Some((at, accent)) = start {
                if at == i {
                    self.at = 0;
                    self.accent = accent;
                }
            }
            if self.at < self.len {
                let t = self.at as f32 / self.sr;
                let hz = if self.accent { ACCENT_HZ } else { CLICK_HZ };
                let s = (TAU * hz * t).sin() * (-t / DECAY_SECS).exp() * LEVEL;
                frame[0] += s;
                frame[1] += s;
                self.at += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_on_beats_and_accents_bars() {
        let mut m = Metronome::new(1000.0);
        m.on = true;
        // Beats every 100 frames from frame 50; play 1 frame per output frame.
        let mut onsets = Vec::new();
        let mut pos = 0.0;
        for block in 0..10 {
            m.begin(Some(&Beatgrid::new(600.0, 0.05)), 1000.0);
            let mut out = vec![0.0f32; 128];
            for i in 0..64 {
                m.moved(pos, pos + 1.0, i);
                pos += 1.0;
            }
            if let Some((f, accent)) = m.start {
                onsets.push((block * 64 + f, accent));
            }
            m.mix(&mut out);
        }
        let expect: Vec<_> = (0..6).map(|k| (50 + k * 100, k % 4 == 0)).collect();
        assert_eq!(onsets, expect);
    }

    #[test]
    fn silent_when_off() {
        let mut m = Metronome::new(1000.0);
        m.begin(Some(&Beatgrid::new(6000.0, 0.0)), 1000.0);
        let mut out = vec![0.0f32; 64];
        for i in 0..32 {
            m.moved(i as f64, i as f64 + 1.0, i);
        }
        m.mix(&mut out);
        assert!(out.iter().all(|&s| s == 0.0));
    }
}
