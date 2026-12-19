//! Offline track analysis: beat grid, key, waveform and loudness.
//! Runs on worker threads, never on the audio thread. The audio goes through
//! in pieces, so however long a track is, analysing it takes a few MB.

pub mod bpm;
pub mod key;
pub mod structure;
pub mod waveform;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::decode::{self, DecodeError};
use crate::track::{Beatgrid, Track, CHUNK_FRAMES};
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

/// Analyse a decoded track (in memory or played from disk), a piece at a
/// time. Takes about a second for a 5-minute track in an optimised build.
pub fn analyze(track: &Track) -> (Analysis, Waveform) {
    let mut a = Analyzer::new(track.sample_rate);
    let frames = track.frames();
    let mut mono = Vec::with_capacity(CHUNK_FRAMES);
    let mut at = 0;
    while at < frames {
        let next = (at + CHUNK_FRAMES).min(frames);
        mono.clear();
        mono.extend(track.copy(at, next).chunks_exact(2).map(|c| 0.5 * (c[0] + c[1])));
        a.push(&mono);
        at = next;
    }
    a.finish()
}

/// Analyse a file as it decodes, without holding the decoded track.
pub fn analyze_file(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<(Analysis, Waveform), DecodeError> {
    let mut a: Option<Analyzer> = None;
    decode::decode_mono_with(path, cancelled, &mut |sr, mono| a.get_or_insert_with(|| Analyzer::new(sr)).push(mono))?;
    a.map(Analyzer::finish).ok_or(DecodeError::NoAudio)
}

/// Analyse a mono mixdown at `sr`.
pub fn analyze_mono(mono: &[f32], sr: u32) -> (Analysis, Waveform) {
    let mut a = Analyzer::new(sr);
    a.push(mono);
    a.finish()
}

/// Analysis of a mono mixdown given in pieces, in order.
pub struct Analyzer {
    sr: u32,
    waveform: waveform::Builder,
    onsets: bpm::Onsets,
    chroma: key::Chroma,
    samples: usize,
    /// The first sample above -40 dBFS.
    first_sound: Option<usize>,
    /// Loudness: 400 ms blocks. The one being filled, and the mean powers
    /// of those louder than -40 dBFS.
    block: usize,
    block_sum: f64,
    block_len: usize,
    loud_sum: f64,
    loud_blocks: usize,
}

impl Analyzer {
    pub fn new(sr: u32) -> Analyzer {
        Analyzer {
            sr,
            waveform: waveform::Builder::new(sr),
            onsets: bpm::Onsets::new(sr),
            chroma: key::Chroma::new(sr),
            samples: 0,
            first_sound: None,
            block: (sr as usize * 2 / 5).max(1),
            block_sum: 0.0,
            block_len: 0,
            loud_sum: 0.0,
            loud_blocks: 0,
        }
    }

    pub fn push(&mut self, mono: &[f32]) {
        self.waveform.push(mono);
        self.onsets.push(mono);
        self.chroma.push(mono);
        if self.first_sound.is_none() {
            self.first_sound = mono.iter().position(|x| x.abs() > 0.01).map(|i| self.samples + i);
        }
        self.samples += mono.len();
        for &x in mono {
            self.block_sum += (x as f64) * (x as f64);
            self.block_len += 1;
            if self.block_len == self.block {
                self.end_block();
            }
        }
    }

    fn end_block(&mut self) {
        let ms = self.block_sum / self.block_len as f64;
        if ms > 1e-4 {
            self.loud_sum += ms;
            self.loud_blocks += 1;
        }
        (self.block_sum, self.block_len) = (0.0, 0);
    }

    pub fn finish(mut self) -> (Analysis, Waveform) {
        if self.block_len > 0 {
            self.end_block();
        }
        let grid = self.onsets.finish().and_then(|env| bpm::grid_of(&env));
        let analysis = Analysis {
            grid,
            key: self.chroma.finish(),
            first_sound: self.first_sound.map(|i| i as f64 / self.sr as f64).unwrap_or(0.0),
            // Mean power of the loud blocks, in dBFS.
            loudness_db: if self.loud_blocks == 0 {
                -60.0
            } else {
                (10.0 * (self.loud_sum / self.loud_blocks as f64).log10()) as f32
            },
        };
        (analysis, self.waveform.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A band speeding up over an A minor chord: a floating grid, a key and
    /// some silence first.
    fn song(secs: f64, sr: u32) -> Vec<f32> {
        let times = bpm::tests::played(3.0, secs, |t| 116.0 + 8.0 * t / secs);
        let mut audio = bpm::tests::synth_beats(&times, secs, sr);
        for (i, x) in audio.iter_mut().enumerate().skip(sr as usize * 2) {
            let t = i as f64 / sr as f64;
            let chord: f64 = [220.0, 261.63, 329.63].iter().map(|f| (std::f64::consts::TAU * f * t).sin()).sum();
            *x += (0.05 * chord) as f32;
        }
        audio
    }

    fn same(a: &(Analysis, Waveform), b: &(Analysis, Waveform)) {
        assert_eq!(a.0.grid, b.0.grid);
        assert_eq!(a.0.key, b.0.key);
        assert_eq!(a.0.first_sound, b.0.first_sound);
        assert_eq!(a.0.loudness_db, b.0.loudness_db);
        assert_eq!((a.1.rate, &a.1.data), (b.1.rate, &b.1.data));
    }

    #[test]
    fn pieces_of_any_size_give_the_same_analysis() {
        let sr = 44100;
        let audio = song(90.0, sr);
        let whole = analyze_mono(&audio, sr);
        assert!(whole.0.grid.is_some_and(|g| g.is_floating()), "{:?}", whole.0.grid);
        assert_eq!(whole.0.key.map(|k| k.name()).as_deref(), Some("Am"));
        assert!((whole.0.first_sound - 2.0).abs() < 0.01, "{}", whole.0.first_sound);
        for sizes in [&[1usize, 7, 1000][..], &[4096], &[1152, 333, 65536, 200_001]] {
            let mut a = Analyzer::new(sr);
            let (mut at, mut k) = (0, 0);
            while at < audio.len() {
                let next = (at + sizes[k % sizes.len()]).min(audio.len());
                a.push(&audio[at..next]);
                (at, k) = (next, k + 1);
            }
            same(&a.finish(), &whole);
        }
    }

    #[test]
    fn tracks_and_files_are_analysed_in_pieces() {
        let sr = 48000;
        let audio = song(40.0, sr);
        let stereo: Vec<f32> = audio.iter().flat_map(|&x| [x, x]).collect();
        // A track on a deck: the same as its mixdown.
        let track = Track::new(sr, stereo.clone());
        same(&analyze(&track), &analyze_mono(&track.mono(), sr));
        // A file: as it decodes.
        let dir = std::env::temp_dir().join(format!("djmode-analyze-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.wav");
        let mut w = crate::encode::create(&path, crate::encode::Format::Wav, 24, sr).unwrap();
        w.write(&stereo).unwrap();
        w.finish().unwrap();
        let (dsr, mono) = decode::decode_mono_cancellable(&path, &|| false).unwrap();
        let from_file = analyze_file(&path, &|| false).unwrap();
        std::fs::write(&path, b"not audio").unwrap();
        assert!(analyze_file(&path, &|| false).is_err());
        std::fs::remove_dir_all(&dir).ok();
        same(&from_file, &analyze_mono(&mono, dsr));
        assert!(from_file.0.grid.is_some());
    }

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
