//! Cue points the DJ sets on each track (cue, hot cues, saved loops), kept in
//! the app data folder so they survive restarts. Keyed by file path only, so
//! editing a file's tags does not lose them.

use std::fs;
use std::path::{Path, PathBuf};

use dj_engine::{CueSet, DeckSnapshot, HOT_CUES, SAVED_LOOPS};
use serde::{Deserialize, Serialize};

use crate::cache::fnv1a;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// The file, for people reading the folder.
    path: String,
    cue: Option<f64>,
    hot_cues: Vec<Option<f64>>,
    saved_loops: Vec<Option<[f64; 2]>>,
}

fn file(data: &Path, path: &Path) -> PathBuf {
    let h = fnv1a(&[path.to_string_lossy().as_bytes()]);
    data.join("cues").join(format!("{h:016x}.json"))
}

pub fn load(data: &Path, path: &Path) -> Option<CueSet> {
    let s: Stored = serde_json::from_slice(&fs::read(file(data, path)).ok()?).ok()?;
    let mut c = CueSet { cue: s.cue.filter(|t| t.is_finite() && *t >= 0.0), ..CueSet::default() };
    for (slot, h) in c.hot_cues.iter_mut().zip(s.hot_cues) {
        *slot = h.filter(|t| t.is_finite() && *t >= 0.0);
    }
    for (slot, l) in c.saved_loops.iter_mut().zip(s.saved_loops) {
        *slot = l.filter(|[a, b]| a.is_finite() && b.is_finite() && *a >= 0.0 && b > a).map(|[a, b]| (a, b));
    }
    Some(c)
}

pub fn save(data: &Path, path: &Path, cues: &CueSet) {
    let f = file(data, path);
    let stored = Stored {
        path: path.to_string_lossy().into_owned(),
        cue: cues.cue,
        hot_cues: cues.hot_cues.to_vec(),
        saved_loops: cues.saved_loops.iter().map(|l| l.map(|(a, b)| [a, b])).collect(),
    };
    let ok = f.parent().is_some_and(|d| fs::create_dir_all(d).is_ok())
        && serde_json::to_vec_pretty(&stored).is_ok_and(|b| fs::write(&f, b).is_ok());
    if !ok {
        log::warn!("could not save cue points for {}", path.display());
    }
}

/// The cue points a deck holds right now.
pub fn from_snapshot(d: &DeckSnapshot) -> CueSet {
    let mut c = CueSet { cue: Some(d.cue), ..CueSet::default() };
    for (slot, h) in c.hot_cues.iter_mut().zip(&d.hot_cues).take(HOT_CUES) {
        *slot = *h;
    }
    for (slot, l) in c.saved_loops.iter_mut().zip(&d.saved_loops).take(SAVED_LOOPS) {
        *slot = l.map(|l| (l.start, l.end));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("djmode-cues-test-{}", std::process::id()));
        let track = Path::new("/music/a b/track.mp3");
        assert!(load(&dir, track).is_none());
        let mut c = CueSet { cue: Some(1.25), ..CueSet::default() };
        c.hot_cues[0] = Some(10.5);
        c.hot_cues[7] = Some(99.0);
        c.saved_loops[3] = Some((32.0, 34.0));
        save(&dir, track, &c);
        assert_eq!(load(&dir, track), Some(c));
        assert!(load(&dir, Path::new("/music/other.mp3")).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
