//! What the DJ sets on each track — cue, hot cues, saved loops and a
//! corrected beat grid — kept in the app data folder so it survives
//! restarts. Keyed by file path only, so editing a file's tags does not lose
//! it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dj_engine::{Beatgrid, CueSet, DeckSnapshot, HOT_CUES, SAVED_LOOPS};
use serde::{Deserialize, Serialize};

use crate::cache::fnv1a;

/// Cue points and the grid are saved from different threads into one file.
static FILES: Mutex<()> = Mutex::new(());

/// Tempo range a grid may be set to.
pub const BPM_RANGE: std::ops::RangeInclusive<f64> = 30.0..=300.0;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// The file, for people reading the folder.
    path: String,
    cue: Option<f64>,
    hot_cues: Vec<Option<f64>>,
    saved_loops: Vec<Option<[f64; 2]>>,
    /// Beat grid set by hand: BPM and first beat (seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grid: Option<[f64; 2]>,
}

impl Stored {
    fn empty(path: &Path) -> Self {
        Stored {
            path: path.to_string_lossy().into_owned(),
            cue: None,
            hot_cues: vec![None; HOT_CUES],
            saved_loops: vec![None; SAVED_LOOPS],
            grid: None,
        }
    }
}

fn file(data: &Path, path: &Path) -> PathBuf {
    let h = fnv1a(&[path.to_string_lossy().as_bytes()]);
    data.join("cues").join(format!("{h:016x}.json"))
}

fn read(data: &Path, path: &Path) -> Option<Stored> {
    serde_json::from_slice(&fs::read(file(data, path)).ok()?).ok()
}

fn write(data: &Path, path: &Path, stored: &Stored) {
    let f = file(data, path);
    let ok = f.parent().is_some_and(|d| fs::create_dir_all(d).is_ok())
        && serde_json::to_vec_pretty(stored).is_ok_and(|b| fs::write(&f, b).is_ok());
    if !ok {
        log::warn!("could not save cue points for {}", path.display());
    }
}

pub fn valid_grid(g: Beatgrid) -> bool {
    BPM_RANGE.contains(&g.bpm) && g.first_beat.is_finite() && g.first_beat.abs() < 1e6
}

pub fn load(data: &Path, path: &Path) -> Option<CueSet> {
    let s = read(data, path)?;
    let mut c = CueSet { cue: s.cue.filter(|t| t.is_finite() && *t >= 0.0), ..CueSet::default() };
    for (slot, h) in c.hot_cues.iter_mut().zip(s.hot_cues) {
        *slot = h.filter(|t| t.is_finite() && *t >= 0.0);
    }
    for (slot, l) in c.saved_loops.iter_mut().zip(s.saved_loops) {
        *slot = l.filter(|[a, b]| a.is_finite() && b.is_finite() && *a >= 0.0 && b > a).map(|[a, b]| (a, b));
    }
    Some(c)
}

/// The grid set by hand for this track, if any.
pub fn load_grid(data: &Path, path: &Path) -> Option<Beatgrid> {
    let [bpm, first_beat] = read(data, path)?.grid?;
    Some(Beatgrid { bpm, first_beat }).filter(|g| valid_grid(*g))
}

pub fn save(data: &Path, path: &Path, cues: &CueSet) {
    let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let mut stored = read(data, path).unwrap_or_else(|| Stored::empty(path));
    stored.cue = cues.cue;
    stored.hot_cues = cues.hot_cues.to_vec();
    stored.saved_loops = cues.saved_loops.iter().map(|l| l.map(|(a, b)| [a, b])).collect();
    write(data, path, &stored);
}

/// Store a grid set by hand, or forget it (`None`), keeping the cue points.
pub fn save_grid(data: &Path, path: &Path, grid: Option<Beatgrid>) {
    let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let stored = read(data, path);
    if stored.is_none() && grid.is_none() {
        return;
    }
    let mut stored = stored.unwrap_or_else(|| Stored::empty(path));
    stored.grid = grid.map(|g| [g.bpm, g.first_beat]);
    let nothing_left = stored.grid.is_none()
        && stored.cue.is_none()
        && stored.hot_cues.iter().all(Option::is_none)
        && stored.saved_loops.iter().all(Option::is_none);
    if nothing_left {
        let _ = fs::remove_file(file(data, path));
    } else {
        write(data, path, &stored);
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

    #[test]
    fn grid_and_cues_share_the_file() {
        let dir = std::env::temp_dir().join(format!("djmode-grid-test-{}", std::process::id()));
        let track = Path::new("/music/grid.flac");
        let g = Beatgrid { bpm: 123.5, first_beat: -0.25 };
        save_grid(&dir, track, None);
        assert!(read(&dir, track).is_none(), "forgetting a grid creates no file");
        save_grid(&dir, track, Some(g));
        assert_eq!(load_grid(&dir, track), Some(g));
        assert_eq!(load(&dir, track), Some(CueSet::default()));
        save_grid(&dir, track, None);
        assert!(read(&dir, track).is_none(), "an empty file is removed");
        save_grid(&dir, track, Some(g));

        let mut c = CueSet { cue: Some(2.0), ..CueSet::default() };
        c.hot_cues[1] = Some(4.0);
        save(&dir, track, &c);
        assert_eq!(load_grid(&dir, track), Some(g), "saving cues keeps the grid");
        save_grid(&dir, track, None);
        assert_eq!(load_grid(&dir, track), None);
        assert_eq!(load(&dir, track), Some(c), "forgetting the grid keeps the cues");

        save_grid(&dir, track, Some(Beatgrid { bpm: 1000.0, first_beat: 0.0 }));
        assert_eq!(load_grid(&dir, track), None, "out of range grids are ignored");
        let _ = fs::remove_dir_all(&dir);
    }
}
