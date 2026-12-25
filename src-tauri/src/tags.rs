//! The tag editor (writes into the audio files) and the point editor (cue,
//! hot cues, saved loops and automix points of a track).

use std::path::Path;

use dj_engine::meta::{names_from_file, read_meta, write_tags, TagEdit};
use dj_engine::{Beatgrid, CuePoint, DeckCmd, HOT_CUES, SAVED_LOOPS};
use serde::Serialize;
use tauri::ipc::Response;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::cues::{self, Poi};
use crate::library::key_fields;
use crate::{cache, AppState};

type CmdResult<T> = Result<T, String>;

/// Most files one tag edit may touch.
const MAX_FILES: usize = 5000;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagResult {
    pub written: usize,
    /// "file name: reason" for each file left as it was.
    pub failed: Vec<String>,
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// Write tags into the files and the library. Fields left `None` stay as
/// they are in each file; `from_name` takes artist and title from each file
/// name. `rating` (0–5) and `color` ("" clears it) live in the library only.
#[tauri::command]
pub async fn tags_write(
    app: AppHandle,
    paths: Vec<String>,
    edit: TagEdit,
    from_name: bool,
    rating: Option<u8>,
    color: Option<String>,
) -> CmdResult<TagResult> {
    if paths.is_empty() || paths.len() > MAX_FILES {
        return Err(format!("Можно изменить от 1 до {MAX_FILES} треков за раз"));
    }
    // Refuse bad numbers before any file is touched.
    edit.parsed_year()?;
    edit.parsed_bpm()?;
    if rating.is_some_and(|r| r > 5) {
        return Err("Рейтинг — от 0 до 5".into());
    }
    if let Some(c) = color.as_deref().filter(|c| !c.is_empty()) {
        let hex = c.strip_prefix('#').filter(|h| h.len() == 6 && h.chars().all(|ch| ch.is_ascii_hexdigit()));
        if hex.is_none() {
            return Err(format!("Цвет «{c}» не похож на #rrggbb"));
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let mut result = TagResult { written: 0, failed: Vec::new() };
        for path in &paths {
            match write_one(&app, &st, path, &edit, from_name, rating, color.as_deref()) {
                Ok(()) => result.written += 1,
                Err(e) => result.failed.push(format!("{}: {e}", file_name(path))),
            }
        }
        result
    })
    .await
    .map_err(|e| e.to_string())
}

fn write_one(
    app: &AppHandle,
    st: &AppState,
    path: &str,
    edit: &TagEdit,
    from_name: bool,
    rating: Option<u8>,
    color: Option<&str>,
) -> Result<(), String> {
    let p = Path::new(path);
    let mut edit = edit.clone();
    if from_name {
        let (artist, title) = names_from_file(p);
        edit.title = Some(title);
        if !artist.is_empty() {
            edit.artist = Some(artist);
        }
    }

    if !edit.is_empty() {
        // The analysis cache is keyed by size and date, which the write
        // changes: carry the entry over so the track is not analysed again.
        let cached = cache::entry(&st.paths.cache, p);
        let was = cache::key(p);
        write_tags(p, &edit)?;
        crate::stems::retagged(&mut st.decks.lock().unwrap(), was.as_deref(), cache::key(p));
        if let Some(e) = &cached {
            cache::put(&st.paths.cache, p, e);
        }
    }

    // BPM typed in means "this is the tempo": it becomes the grid, as Tap
    // and the grid editor do, keeping the first beat.
    let new_bpm = edit.parsed_bpm()?;
    let mut grid_bpm = None;
    if let Some(bpm) = new_bpm {
        let first_beat = cues::load_grid(&st.paths.data, p)
            .map(|g| g.first_beat)
            // The settled grid: a typed BPM keeps the downbeat.
            .or_else(|| crate::phrases::of_file(st, path).and_then(|v| v.grid).map(|g| g.first_beat))
            .unwrap_or(0.0);
        let grid = Beatgrid::new(bpm, first_beat);
        if cues::valid_grid(grid) {
            grid_bpm = Some(bpm);
            let on_deck = {
                let decks = st.decks.lock().unwrap();
                decks
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| d.meta.as_ref().is_some_and(|m| m.path == path))
                    .map(|(i, d)| (i, d.track_id))
                    .collect::<Vec<_>>()
            };
            cues::save_grid(&st.paths.data, p, Some(grid));
            for (deck, track_id) in on_deck {
                let _ = crate::commands::apply_grid(app, st, deck, track_id, Some(grid), true);
            }
        }
    }
    match edit.key.as_deref().map(str::trim) {
        Some("") => cues::save_key(&st.paths.data, p, None),
        Some(k) => cues::save_key(&st.paths.data, p, Some(k)),
        None => {}
    }

    // The library row follows the file.
    let Some(mut t) = st.db.track(path) else {
        return Ok(());
    };
    if !edit.is_empty() {
        let m = read_meta(p);
        t.title = m.title;
        t.artist = m.artist;
        t.album = m.album;
        t.genre = m.genre;
        t.year = m.year;
        if edit.comment.is_some() {
            t.comment = m.comment;
        }
    }
    if let Some(bpm) = grid_bpm {
        t.bpm = Some(bpm);
    }
    if edit.key.is_some() {
        (t.key, t.camelot) = match (cues::load_key(&st.paths.data, p), cache::load_analysis(&st.paths.cache, p)) {
            (Some(k), _) => key_fields(&k),
            (None, Some(a)) if a.key.is_some() => crate::library::track_key(&st.paths.data, p, &a),
            // Not analysed and no key set: whatever the file says.
            _ => read_meta(p).key.map(|k| key_fields(&k)).unwrap_or((None, None)),
        };
    }
    if let Some(r) = rating {
        t.rating = r;
    }
    if let Some(c) = color {
        t.color = Some(c.to_string()).filter(|c| !c.is_empty());
    }
    if let Some(t) = st.db.update_track(&t) {
        let _ = app.emit("library-track-updated", t);
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PoiInfo {
    pub poi: Poi,
    pub duration: f64,
    /// BPM and first beat, to snap points to beats.
    pub grid: Option<[f64; 2]>,
    /// Waveform bins per second, when the track has been analysed.
    pub waveform_rate: Option<f64>,
}

/// Everything the point editor shows for a track.
#[tauri::command]
pub fn poi_get(state: State<AppState>, path: String) -> CmdResult<PoiInfo> {
    let p = Path::new(&path);
    let file = crate::phrases::of_file(&state, &path);
    let grid = cues::load_grid(&state.paths.data, p).or_else(|| file.as_ref().and_then(|f| f.grid));
    let duration = state.db.track(&path).map(|t| t.duration).filter(|d| *d > 0.0).unwrap_or_else(|| read_meta(p).duration);
    Ok(PoiInfo {
        poi: cues::load_poi(&state.paths.data, p),
        duration,
        grid: grid.map(|g| [g.bpm, g.first_beat]),
        waveform_rate: file.map(|f| f.rate),
    })
}

/// The cached waveform of a track (`[low, mid, high, peak]` per bin).
#[tauri::command]
pub fn track_waveform(state: State<AppState>, path: String) -> CmdResult<Response> {
    cache::load(&state.paths.cache, Path::new(&path))
        .map(|(_, w)| Response::new(w.data))
        .ok_or_else(|| "Трек ещё не проанализирован".into())
}

/// Store the points of a track, and put them on any deck holding it.
#[tauri::command]
pub fn poi_set(app: AppHandle, state: State<AppState>, path: String, poi: Poi) -> CmdResult<()> {
    let p = Path::new(&path);
    let duration = state.db.track(&path).map(|t| t.duration).unwrap_or(0.0);
    let poi = poi.cleaned(duration);
    cues::save_poi(&state.paths.data, p, &poi);
    state.automix.lock().unwrap().forget(&path);
    let decks: Vec<(usize, u64)> = {
        let decks = state.decks.lock().unwrap();
        decks
            .iter()
            .enumerate()
            .filter(|(_, d)| d.meta.as_ref().is_some_and(|m| m.path == path))
            .map(|(i, d)| (i, d.track_id))
            .collect()
    };
    for (deck, track_id) in decks {
        if let Some(slot) = state.decks.lock().unwrap().get_mut(deck).filter(|s| s.track_id == track_id) {
            slot.hot_labels.clone_from(&poi.hot_labels);
        }
        let _ = app.emit("deck-labels", crate::commands::DeckLabels { deck, track_id, labels: poi.hot_labels.clone() });
        state.engine.restore_cues(deck, track_id, &poi.cue_set());
        for (i, _) in poi.hot_cues.iter().enumerate().take(HOT_CUES).filter(|(_, h)| h.is_none()) {
            state.engine.deck(deck, DeckCmd::HotCueDelete(i));
        }
        for (i, _) in poi.saved_loops.iter().enumerate().take(SAVED_LOOPS).filter(|(_, l)| l.is_none()) {
            state.engine.deck(deck, DeckCmd::SavedLoopDelete(i));
        }
        if poi.cue.is_none() {
            state.engine.deck(deck, DeckCmd::RestoreCue { track_id, point: CuePoint::Cue(0.0) });
        }
    }
    Ok(())
}
