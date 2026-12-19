//! A pad's sound made ready away from the audio thread: only the stems
//! asked for, and moved into the key of the deck heard loudest when the
//! pad follows it. Such a pad is made again when that key changes, and the
//! engine swaps it in without stopping what plays.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::analysis::Key;
use dj_engine::{stems, stretch, EngineSnapshot, Follow, PadSettings, SamplerCmd, Track};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::sampler::PadFile;
use crate::AppState;

/// Whether a sample is moved into the key of the deck heard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyMatch {
    #[default]
    Off,
    /// The nearest key that mixes well: the same, or one step either way
    /// on the Camelot wheel.
    Compatible,
    /// The deck's key (or its relative major / minor).
    Exact,
}

/// Every stem: the whole sample.
pub const ALL_STEMS: u8 = (1 << stems::STEMS) - 1;
/// Smaller moves are not worth what moving costs the sound.
const MIN_SHIFT: f64 = 0.15;
/// A pad is made again when the key it wants is this far from what it has.
const RESHIFT: f64 = 0.2;
/// How often the deck's key is looked at.
const EVERY: Duration = Duration::from_millis(300);

/// Stems heard: none chosen means all of them.
pub fn stems_of(mask: u8) -> u8 {
    match mask & ALL_STEMS {
        0 => ALL_STEMS,
        m => m,
    }
}

/// The sample with only the stems in `mask`.
pub fn only_stems(track: Track, mask: u8) -> Track {
    let mask = stems_of(mask);
    if mask == ALL_STEMS {
        return track;
    }
    let threads = thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).clamp(1, 4);
    let Some(parts) = stems::separate(&track, threads, &stems::Job::default()) else { return track };
    let mut out = vec![0.0f32; track.frames() * 2];
    for k in (0..stems::STEMS).filter(|k| mask & (1 << k) != 0) {
        for (o, v) in out.iter_mut().zip(parts.render(&track, k)) {
            *o += v;
        }
    }
    Track::new(track.sample_rate, out)
}

/// What the audience hears: the key as a pitch class that may sit between
/// semitones (a deck sped up without key lock), and the tempo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heard {
    /// C = 0; 9.3 is a slightly sharp A.
    pub pitch: f64,
    pub minor: bool,
    /// The deck's playback speed.
    pub speed: f64,
    /// Its tempo as heard.
    pub bpm: Option<f64>,
}

/// Semitones to move a sample in `key` by, so that it sounds in tune with
/// what is heard. Its own speed counts: a pitched sample or a loop locked
/// to the deck is already higher or lower by as much as it is sped up.
pub fn shift_for(key: Key, s: &PadSettings, how: KeyMatch, heard: Heard) -> f64 {
    if how == KeyMatch::Off {
        return 0.0;
    }
    let sped = match s.following() {
        Follow::Flat => 1.0,
        Follow::Pitched => heard.speed,
        Follow::SyncStart | Follow::SyncLock => match (heard.bpm, s.bpm) {
            (Some(deck), Some(own)) if deck > 0.0 && own > 0.0 => deck / own,
            _ => 1.0,
        },
    };
    let from = key.root as f64 + 12.0 * sped.log2();
    // A minor sample goes to the relative minor of a major key, and back.
    let target = match (key.minor, heard.minor) {
        (true, false) => heard.pitch - 3.0,
        (false, true) => heard.pitch + 3.0,
        _ => heard.pitch,
    };
    let wrap = |x: f64| {
        let y = x.rem_euclid(12.0);
        if y > 6.0 {
            y - 12.0
        } else {
            y
        }
    };
    // One step on the wheel is a fifth up or down.
    let steps: &[f64] = if how == KeyMatch::Exact { &[0.0] } else { &[0.0, 7.0, -7.0] };
    let shift = steps.iter().map(|d| wrap(target + d - from)).min_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap_or(0.0);
    if shift.abs() < MIN_SHIFT {
        0.0
    } else {
        shift
    }
}

/// A pad's sound as the engine has it.
pub struct Prepared {
    pub path: String,
    pub stems: u8,
    /// The sample with its stems, before any key change: kept while the
    /// key follows the deck, to make it again from.
    pub base: Option<Arc<Track>>,
    /// Semitones it is moved by.
    pub shift: f64,
}

/// The sound for a pad from its file: the stems, then the key.
pub fn make(track: Track, file: &PadFile, heard: Option<Heard>) -> (Arc<Track>, Prepared) {
    let base = Arc::new(only_stems(track, file.stems));
    let key = file.key.as_deref().and_then(Key::parse);
    let shift = match (key, heard) {
        (Some(k), Some(h)) => shift_for(k, &file.settings, file.key_match, h),
        _ => 0.0,
    };
    let sample = moved(&base, shift);
    let keep = (file.key_match != KeyMatch::Off).then_some(base);
    (sample, Prepared { path: file.path.clone(), stems: file.stems, base: keep, shift })
}

fn moved(base: &Arc<Track>, shift: f64) -> Arc<Track> {
    match base.as_slice() {
        Some(s) if shift != 0.0 => Arc::new(Track::new(base.sample_rate, stretch::transpose(s, base.sample_rate, shift))),
        _ => base.clone(),
    }
}

// ------------------------------------------------------------- watching --

struct Watch {
    last: Instant,
    /// Keys of tracks on the decks, by deck: (track id, key).
    keys: Vec<(u64, Key)>,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// The key a deck's track is in: set by hand, found by analysis, or as
/// its tags say.
pub fn deck_key(st: &AppState, deck: usize, track_id: u64) -> Option<Key> {
    let mut w = WATCH.lock().unwrap();
    let w = w.get_or_insert_with(|| Watch { last: Instant::now() - EVERY, keys: Vec::new() });
    w.keys.resize(dj_engine::MAX_DECKS, (0, Key { root: 0, minor: false }));
    if let Some((id, k)) = w.keys.get(deck) {
        if *id == track_id && track_id != 0 {
            return Some(*k);
        }
    }
    let found = {
        let decks = st.decks.lock().unwrap();
        let slot = decks.get(deck).filter(|s| s.track_id == track_id)?;
        let meta = slot.meta.as_ref()?;
        crate::cues::load_key(&st.paths.data, std::path::Path::new(&meta.path))
            .and_then(|k| Key::parse(&k))
            .or_else(|| slot.analysis.as_ref().and_then(|a| a.key))
            .or_else(|| meta.key.as_deref().and_then(Key::parse))
    }?;
    if let Some(slot) = w.keys.get_mut(deck) {
        *slot = (track_id, found);
    }
    Some(found)
}

/// What the deck heard loudest plays, if it plays and its key is known.
pub fn heard(st: &AppState, snap: &EngineSnapshot) -> Option<Heard> {
    let (i, d) = snap.decks.iter().enumerate().filter(|(_, d)| d.playing && d.loaded).max_by(|a, b| a.1.out_gain.total_cmp(&b.1.out_gain))?;
    let key = deck_key(st, i, d.track_id)?;
    let speed = 1.0 + d.tempo;
    let pitch = key.root as f64 + d.key_shift + if d.key_lock { 0.0 } else { 12.0 * speed.log2() };
    Some(Heard { pitch, minor: key.minor, speed, bpm: d.bpm.map(|b| b * speed) })
}

/// A few times a second: pads that follow the key, made again when what is
/// heard has moved away from what they have.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    {
        let mut w = WATCH.lock().unwrap();
        let w = w.get_or_insert_with(|| Watch { last: Instant::now() - EVERY, keys: Vec::new() });
        if w.last.elapsed() < EVERY || BUSY.load(Ordering::Relaxed) {
            return;
        }
        w.last = Instant::now();
    }
    let st = app.state::<AppState>();
    if !st.sampler.lock().unwrap().follows_key() {
        return;
    }
    let Some(heard) = heard(&st, snap) else { return };
    let jobs = st.sampler.lock().unwrap().rekey_jobs(heard);
    if jobs.is_empty() {
        return;
    }
    BUSY.store(true, Ordering::Relaxed);
    let app = app.clone();
    let spawned = thread::Builder::new().name("sampler-key".into()).spawn(move || {
        let st = app.state::<AppState>();
        let mut any = false;
        for job in jobs {
            let sample = moved(&job.base, job.shift);
            if st.sampler.lock().unwrap().rekeyed(&job, job.shift) {
                st.engine.sampler(SamplerCmd::Swap { pad: job.pad, sample });
                any = true;
            }
        }
        if any {
            crate::sampler::changed(&app, &st.sampler.lock().unwrap());
        }
        BUSY.store(false, Ordering::Relaxed);
    });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Relaxed);
    }
}

/// A pad to move into another key.
pub struct Rekey {
    pub pad: usize,
    pub generation: u64,
    pub path: String,
    pub base: Arc<Track>,
    pub shift: f64,
}

/// Whether a pad wants a new key (`have` it has, `want` it should).
pub fn needs(have: f64, want: f64) -> bool {
    (want - have).abs() > RESHIFT || ((want == 0.0) != (have == 0.0) && want != have)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::SampleMode;

    fn key(s: &str) -> Key {
        Key::parse(s).unwrap()
    }

    fn heard(k: &str) -> Heard {
        let k = key(k);
        Heard { pitch: k.root as f64, minor: k.minor, speed: 1.0, bpm: Some(128.0) }
    }

    #[test]
    fn samples_move_to_the_nearest_key_that_fits() {
        let s = PadSettings { follow: Follow::Flat, ..PadSettings::default() };
        // Exact: D to E is up two.
        assert_eq!(shift_for(key("D"), &s, KeyMatch::Exact, heard("E")), 2.0);
        // Down rather than far up.
        assert_eq!(shift_for(key("C"), &s, KeyMatch::Exact, heard("A")), -3.0);
        // A minor already fits C major (its relative), and the reverse.
        assert_eq!(shift_for(key("Am"), &s, KeyMatch::Exact, heard("C")), 0.0);
        assert_eq!(shift_for(key("C"), &s, KeyMatch::Exact, heard("Em")), -5.0, "to G, Em's relative major");
        // Compatible: C against F# is half an octave away; a step from F#
        // on the wheel (C#) is one semitone up.
        assert_eq!(shift_for(key("C"), &s, KeyMatch::Exact, heard("F#")), 6.0);
        assert_eq!(shift_for(key("C"), &s, KeyMatch::Compatible, heard("F#")), 1.0);
        assert_eq!(shift_for(key("G"), &s, KeyMatch::Compatible, heard("C")), 0.0, "already a step away");
        assert_eq!(shift_for(key("D"), &s, KeyMatch::Off, heard("E")), 0.0);
    }

    #[test]
    fn its_own_speed_counts() {
        // A loop at 120 locked to a deck at 128 BPM is already 1.12 up.
        let s = PadSettings { mode: SampleMode::Loop, bpm: Some(120.0), ..PadSettings::default() };
        let sh = shift_for(key("D"), &s, KeyMatch::Exact, heard("E"));
        assert!((sh - (2.0 - 12.0 * (128f64 / 120.0).log2())).abs() < 1e-9, "{sh}");
        // A deck sped up 6 % without key lock sounds a semitone higher.
        let h = Heard { pitch: 4.0 + 12.0 * 1.06f64.log2(), ..heard("E") };
        let flat = PadSettings { follow: Follow::Flat, ..PadSettings::default() };
        assert!((shift_for(key("E"), &flat, KeyMatch::Exact, h) - 1.0088).abs() < 1e-3);
        // A tiny difference is left alone.
        let h = Heard { pitch: 4.1, ..heard("E") };
        assert_eq!(shift_for(key("E"), &flat, KeyMatch::Exact, h), 0.0);
        assert!(needs(0.0, 1.0) && !needs(1.0, 1.1) && needs(1.0, 0.0));
    }

    #[test]
    fn stems_are_picked_by_bits() {
        assert_eq!(stems_of(0), ALL_STEMS);
        assert_eq!(stems_of(0b1), 0b1);
        let t = Track::new(8000, (0..8000).flat_map(|i| [(i as f32 / 20.0).sin() * 0.3, 0.0]).collect());
        let whole = only_stems(Track::new(8000, t.as_slice().unwrap().to_vec()), 0);
        assert_eq!(whole.as_slice().unwrap(), t.as_slice().unwrap());
        // Every stem but the voice, plus the voice alone, give the sample back.
        let no_voice = only_stems(Track::new(8000, t.as_slice().unwrap().to_vec()), ALL_STEMS & !1);
        let voice = only_stems(Track::new(8000, t.as_slice().unwrap().to_vec()), 1);
        assert_eq!(no_voice.frames(), t.frames());
        let err = no_voice.as_slice().unwrap().iter().zip(voice.as_slice().unwrap()).zip(t.as_slice().unwrap()).map(|((a, b), c)| (a + b - c).abs()).fold(0f32, f32::max);
        assert!(err < 2e-3, "{err}");
    }
}
