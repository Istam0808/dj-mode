//! Music library: watched folders and the tracks found in them. Stored in
//! the database (see `db`); this module scans folders and reads tags.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dj_engine::decode::is_audio_file;
use dj_engine::zipped;
use dj_engine::meta::read_meta;
use serde::{Deserialize, Serialize};

use crate::cache;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LibraryTrack {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<u16>,
    pub duration: f64,
    pub bpm: Option<f64>,
    /// Musical key name ("F#m") from analysis, or as written in the tags.
    pub key: Option<String>,
    /// Camelot code ("11A"), when the key comes from analysis.
    pub camelot: Option<String>,
    /// The library folder this track was found in.
    pub folder: String,
    /// Unix seconds when first added.
    pub added: u64,
    /// Analysis (grid, key) has run on this file.
    pub analyzed: bool,
    /// 0-5 stars.
    pub rating: u8,
    /// A colour the DJ gave the track ("#e5484d"), if any.
    pub color: Option<String>,
    pub comment: String,
    /// Times played for at least a minute.
    pub plays: u32,
    /// Unix seconds of the last such play.
    pub last_played: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Library {
    pub folders: Vec<String>,
    pub tracks: Vec<LibraryTrack>,
}

/// The library file of versions before the database.
pub const OLD_FILE: &str = "library.json";

/// The library as kept before the database, if that file is there.
pub fn load_old(dir: &Path) -> Option<Library> {
    let mut lib: Library = serde_json::from_slice(&std::fs::read(dir.join(OLD_FILE)).ok()?).ok()?;
    for t in &mut lib.tracks {
        // Only analysis gives a Camelot code.
        t.analyzed = t.camelot.is_some();
    }
    Some(lib)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// All audio files under `folder`, skipping hidden files and folders.
pub fn find_audio_files(folder: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push(path),
                // (A karaoke ZIP counts when it holds a song.)
                Ok(t) if t.is_file() && (is_audio_file(&path) || zipped::is_zip(&path) && zipped::has_song(&path)) => out.push(path),
                _ => {}
            }
        }
    }
    out.sort();
    out
}

/// Read tags for many files in parallel. BPM and key come from a grid set
/// by hand or cached analysis when available, otherwise from the tags.
pub fn read_tracks(paths: &[PathBuf], folder: &str, cache_dir: &Path, data_dir: &Path) -> Vec<LibraryTrack> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let chunk = paths.len().div_ceil(threads).max(1);
    let added = now();
    std::thread::scope(|s| {
        let handles: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                s.spawn(move || {
                    part.iter()
                        .map(|p| {
                            let m = read_meta(p);
                            let mut t = LibraryTrack {
                                path: m.path,
                                title: m.title,
                                artist: m.artist,
                                album: m.album,
                                genre: m.genre,
                                year: m.year,
                                duration: m.duration,
                                bpm: m.bpm,
                                key: m.key,
                                camelot: None,
                                comment: m.comment,
                                folder: folder.to_string(),
                                added,
                                ..LibraryTrack::default()
                            };
                            if let Some(a) = cache::load_analysis(cache_dir, p) {
                                apply_analysis(&mut t, &a);
                                // (A file that does not say how long it is:
                                // as counted then.)
                                if t.duration <= 0.0 {
                                    t.duration = cache::load(cache_dir, p).map_or(0.0, |(_, w)| w.secs());
                                }
                            }
                            if let Some(g) = crate::cues::load_grid(data_dir, p) {
                                t.bpm = Some(g.bpm);
                            }
                            if let Some(k) = crate::cues::load_key(data_dir, p) {
                                (t.key, t.camelot) = key_fields(&k);
                            }
                            t
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// Key name and Camelot code for a key as the DJ wrote it; text that is not
/// a key is kept as it is, without a Camelot code.
pub fn key_fields(text: &str) -> (Option<String>, Option<String>) {
    match dj_engine::analysis::key::Key::parse(text) {
        Some(k) => (Some(k.name()), Some(k.camelot())),
        None => (Some(text.trim().to_string()).filter(|s| !s.is_empty()), None),
    }
}

/// The key to show for a track: the one the DJ set, else the detected one.
pub fn track_key(data_dir: &Path, path: &Path, a: &dj_engine::analysis::Analysis) -> (Option<String>, Option<String>) {
    match crate::cues::load_key(data_dir, path) {
        Some(k) => key_fields(&k),
        None => (a.key.map(|k| k.name()), a.key.map(|k| k.camelot())),
    }
}

pub fn apply_analysis(t: &mut LibraryTrack, a: &dj_engine::analysis::Analysis) {
    t.analyzed = true;
    if let Some(g) = a.grid {
        t.bpm = Some(g.bpm);
    }
    if let Some(k) = a.key {
        t.key = Some(k.name());
        t.camelot = Some(k.camelot());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::analysis::{Analysis, Waveform};

    #[test]
    fn a_length_counted_once_outlives_a_new_scan() {
        let dir = std::env::temp_dir().join(format!("djmode-scan-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Like a recording made live: it does not say how long it is.
        let file = dir.join("Kora - Live.mka");
        std::fs::write(&file, "no length here").unwrap();
        let scan = || read_tracks(std::slice::from_ref(&file), "/m", &dir, &dir).remove(0);
        assert_eq!((scan().duration, scan().analyzed), (0.0, false));
        let a = Analysis { grid: None, key: None, first_sound: 0.0, loudness_db: -9.0 };
        cache::store(&dir, &file, &a, &Waveform { rate: 10.0, data: vec![0; 4 * 615] });
        assert_eq!((scan().duration, scan().analyzed), (61.5, true));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
