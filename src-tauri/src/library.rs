//! Music library: watched folders and the tracks found in them
//! (library.json in the app data folder). A proper database comes later.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dj_engine::decode::is_audio_file;
use dj_engine::meta::read_meta;
use serde::{Deserialize, Serialize};

use crate::cache;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Library {
    pub folders: Vec<String>,
    pub tracks: Vec<LibraryTrack>,
}

const FILE: &str = "library.json";

pub fn load(dir: &Path) -> Library {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(dir: &Path, lib: &Library) {
    let tmp = dir.join(format!("{FILE}.tmp"));
    let res = serde_json::to_vec(lib)
        .map_err(|e| e.to_string())
        .and_then(|b| std::fs::write(&tmp, b).map_err(|e| e.to_string()))
        .and_then(|_| std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| e.to_string()));
    if let Err(e) = res {
        log::warn!("could not save library: {e}");
    }
}

fn now() -> u64 {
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
                Ok(t) if t.is_file() && is_audio_file(&path) => out.push(path),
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
                                folder: folder.to_string(),
                                added,
                            };
                            if let Some(a) = cache::load_analysis(cache_dir, p) {
                                apply_analysis(&mut t, &a);
                            }
                            if let Some(g) = crate::cues::load_grid(data_dir, p) {
                                t.bpm = Some(g.bpm);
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

pub fn apply_analysis(t: &mut LibraryTrack, a: &dj_engine::analysis::Analysis) {
    if let Some(g) = a.grid {
        t.bpm = Some(g.bpm);
    }
    if let Some(k) = a.key {
        t.key = Some(k.name());
        t.camelot = Some(k.camelot());
    }
}

/// Replace the tracks of `folder` with a fresh scan, keeping "added" dates.
pub fn merge_folder(lib: &mut Library, folder: &str, fresh: Vec<LibraryTrack>) {
    let old: std::collections::HashMap<String, u64> = lib
        .tracks
        .iter()
        .filter(|t| t.folder == folder)
        .map(|t| (t.path.clone(), t.added))
        .collect();
    lib.tracks.retain(|t| t.folder != folder);
    for mut t in fresh {
        if let Some(a) = old.get(&t.path) {
            t.added = *a;
        }
        lib.tracks.push(t);
    }
    if !lib.folders.iter().any(|f| f == folder) {
        lib.folders.push(folder.to_string());
    }
}
