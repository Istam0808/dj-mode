//! On-disk cache of analysis results, keyed by file path, size and mtime,
//! so a track is analysed once and loads instantly afterwards.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dj_engine::analysis::{Analysis, Waveform};
use serde::{Deserialize, Serialize};

/// Part of every entry's file name. Never bumped: an older entry keeps its
/// name, and analysing the track again replaces it there.
const KEY_VERSION: u32 = 1;

/// Bump when analysis algorithms change. A deck analyses a track with an
/// older entry again; the browser still shows its BPM and key meanwhile.
/// 2: floating grids for tracks whose tempo moves.
const VERSION: u32 = 2;

/// What is cached for a file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Entries from before versions were stored are version 1.
    #[serde(default = "first_version")]
    version: u32,
    analysis: Analysis,
    waveform_rate: f64,
    #[serde(skip)]
    waveform: Vec<u8>,
}

fn first_version() -> u32 {
    1
}

impl Entry {
    fn parts(self) -> (Analysis, Waveform) {
        (self.analysis, Waveform { rate: self.waveform_rate, data: self.waveform })
    }
}

/// FNV-1a, 64 bit: tiny and stable across versions and platforms.
pub(crate) fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in *p {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The entry's name for a file as it is now: another size or date, another
/// name.
pub(crate) fn key(path: &Path) -> Option<String> {
    let md = fs::metadata(path).ok()?;
    let mtime = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let h = fnv1a(&[
        path.to_string_lossy().as_bytes(),
        &md.len().to_le_bytes(),
        &mtime.to_le_bytes(),
        &KEY_VERSION.to_le_bytes(),
    ]);
    Some(format!("{h:016x}"))
}

fn files(dir: &Path, path: &Path) -> Option<(PathBuf, PathBuf)> {
    let k = key(path)?;
    Some((dir.join(format!("{k}.json")), dir.join(format!("{k}.wf"))))
}

/// Analysis only (cheap): used to fill BPM/key columns in the browser.
pub fn load_analysis(dir: &Path, path: &Path) -> Option<Analysis> {
    let (json, _) = files(dir, path)?;
    let entry: Entry = serde_json::from_slice(&fs::read(json).ok()?).ok()?;
    Some(entry.analysis)
}

/// Analysis and waveform, from whichever version analysed the track.
pub fn load(dir: &Path, path: &Path) -> Option<(Analysis, Waveform)> {
    entry(dir, path).map(Entry::parts)
}

/// Analysis and waveform, if the current analysis made them.
pub fn load_current(dir: &Path, path: &Path) -> Option<(Analysis, Waveform)> {
    entry(dir, path).filter(|e| e.version >= VERSION).map(Entry::parts)
}

/// Changes whenever the file or its entry does (the file's size and date
/// name the entry; analysing again rewrites it), for memos of what is
/// worked out from an entry. None if the file has no entry.
pub(crate) fn stamp(dir: &Path, path: &Path) -> Option<u64> {
    let (json, wf) = files(dir, path)?;
    // The waveform too: `put` writes it after the analysis, so a memo made
    // while it was still being written goes stale once it is done.
    let md = |p: &Path| {
        let m = fs::metadata(p).ok()?;
        Some((m.len(), m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos()))
    };
    let ((_, t), (n, w)) = (md(&json)?, md(&wf)?);
    Some(fnv1a(&[json.to_string_lossy().as_bytes(), &t.to_le_bytes(), &n.to_le_bytes(), &w.to_le_bytes()]))
}

/// The whole entry, to carry over when the file's size or date changes.
pub fn entry(dir: &Path, path: &Path) -> Option<Entry> {
    let (json, wf) = files(dir, path)?;
    let mut entry: Entry = serde_json::from_slice(&fs::read(json).ok()?).ok()?;
    entry.waveform = fs::read(wf).ok()?;
    Some(entry)
}

pub fn store(dir: &Path, path: &Path, analysis: &Analysis, waveform: &Waveform) {
    let entry = Entry { version: VERSION, analysis: analysis.clone(), waveform_rate: waveform.rate, waveform: waveform.data.clone() };
    put(dir, path, &entry);
}

/// Store an entry as it is (its version too).
pub fn put(dir: &Path, path: &Path, entry: &Entry) {
    let Some((json, wf)) = files(dir, path) else { return };
    let ok = serde_json::to_vec(entry)
        .ok()
        .map(|b| fs::write(&json, b).is_ok() && fs::write(&wf, &entry.waveform).is_ok())
        .unwrap_or(false);
    if !ok {
        log::warn!("could not cache analysis for {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_entries_are_analysed_again_in_place() {
        let dir = std::env::temp_dir().join(format!("djmode-cache-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let track = dir.join("a.wav");
        fs::write(&track, b"not really audio").unwrap();
        let a = Analysis { grid: None, key: None, first_sound: 0.5, loudness_db: -9.0 };
        let wf = Waveform { rate: 10.0, data: vec![1, 2, 3, 4] };
        store(&dir, &track, &a, &wf);
        assert!(load_current(&dir, &track).is_some());
        // An entry written before versions were stored.
        let (json, _) = files(&dir, &track).unwrap();
        fs::write(&json, r#"{"analysis":{"grid":{"bpm":120.0,"firstBeat":0.1},"key":null,"firstSound":0.5,"loudnessDb":-9.0},"waveformRate":10.0}"#).unwrap();
        let (old, w) = load(&dir, &track).expect("still read for the browser");
        assert_eq!((old.grid.map(|g| g.bpm), w.data.len()), (Some(120.0), 4));
        assert!(load_current(&dir, &track).is_none(), "a deck analyses it again");
        // Carried over (a tag edit) it stays as old as it was.
        let e = entry(&dir, &track).unwrap();
        put(&dir, &track, &e);
        assert!(load_current(&dir, &track).is_none());
        // Analysed again: the same files, current.
        store(&dir, &track, &a, &wf);
        assert!(load_current(&dir, &track).is_some());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3, "the track, its entry and its waveform");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_stamp_follows_the_waveform_as_well() {
        let dir = std::env::temp_dir().join(format!("djmode-stamp-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let track = dir.join("a.wav");
        fs::write(&track, b"not really audio").unwrap();
        assert_eq!(stamp(&dir, &track), None, "no entry");
        let a = Analysis { grid: None, key: None, first_sound: 0.5, loudness_db: -9.0 };
        store(&dir, &track, &a, &Waveform { rate: 10.0, data: vec![1, 2, 3, 4] });
        let (_, wf) = files(&dir, &track).unwrap();
        // The analysis written, its waveform only half: a later stamp once
        // the waveform is done.
        fs::write(&wf, [1u8, 2]).unwrap();
        let half = stamp(&dir, &track).unwrap();
        fs::write(&wf, [1u8, 2, 3, 4]).unwrap();
        assert_ne!(stamp(&dir, &track), Some(half));
        fs::remove_file(&wf).unwrap();
        assert_eq!(stamp(&dir, &track), None, "no waveform, no entry");
        fs::remove_dir_all(&dir).unwrap();
    }
}
