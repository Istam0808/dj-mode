//! Playlists, the Sidelist and the play history.
//!
//! A track counts as played once heard for 45 seconds (deck playing, its
//! channel up): it goes into the history with the time it came in, its play
//! count goes up and it leaves the Sidelist. A track that sat on a deck for
//! a while and was never played goes to the Sidelist, for later.

use std::path::{Path, PathBuf};
use std::time::Instant;

use dj_engine::{DeckSnapshot, EngineSnapshot};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::db::{HistoryDay, ListView, Play};
use crate::{library, AppState, DeckSlot};

type CmdResult<T> = Result<T, String>;

/// Heard this long, a track counts as played.
const PLAYED_SECS: f64 = 45.0;
/// A channel this far down (fader × crossfader) is not heard.
pub(crate) const HEARD_GAIN: f32 = 0.05;
/// Loaded this long and never played: into the Sidelist when it leaves.
const SIDELIST_SECS: f64 = 10.0;
/// "Already played" means within this long.
pub const SESSION_SECS: u64 = 12 * 3600;

fn changed(app: &AppHandle, st: &AppState) {
    let _ = app.emit("lists-changed", st.db.lists());
}

pub(crate) fn items_changed(app: &AppHandle, st: &AppState, id: i64) {
    let _ = app.emit("list-items-changed", id);
    changed(app, st);
}

#[tauri::command]
pub fn lists_get(state: State<AppState>) -> Vec<ListView> {
    state.db.lists()
}

#[tauri::command]
pub fn list_create(app: AppHandle, state: State<AppState>, name: String) -> CmdResult<i64> {
    let name = clean_name(&name)?;
    let id = state.db.create_list(&name).ok_or("Не удалось создать плейлист")?;
    changed(&app, &state);
    Ok(id)
}

/// A smart folder from a rule (JSON, as the browser writes it).
#[tauri::command]
pub fn filter_create(app: AppHandle, state: State<AppState>, name: String, rule: String) -> CmdResult<i64> {
    let name = clean_name(&name)?;
    check_rule(&rule)?;
    let id = state.db.create_filter(&name, &rule).ok_or("Не удалось создать фильтр")?;
    changed(&app, &state);
    Ok(id)
}

#[tauri::command]
pub fn filter_update(app: AppHandle, state: State<AppState>, id: i64, name: String, rule: String) -> CmdResult<()> {
    let name = clean_name(&name)?;
    check_rule(&rule)?;
    if !state.db.set_filter(id, &name, &rule) {
        return Err("Фильтр не найден".into());
    }
    changed(&app, &state);
    Ok(())
}

fn check_rule(rule: &str) -> CmdResult<()> {
    if rule.len() > 64 * 1024 || serde_json::from_str::<serde_json::Value>(rule).map(|v| !v.is_object()).unwrap_or(true) {
        return Err("Неверное правило фильтра".into());
    }
    Ok(())
}

#[tauri::command]
pub fn list_rename(app: AppHandle, state: State<AppState>, id: i64, name: String) -> CmdResult<()> {
    let name = clean_name(&name)?;
    if !state.db.rename_list(id, &name) {
        return Err("Этот список нельзя переименовать".into());
    }
    changed(&app, &state);
    Ok(())
}

#[tauri::command]
pub fn list_delete(app: AppHandle, state: State<AppState>, id: i64) -> CmdResult<()> {
    if !state.db.delete_list(id) {
        return Err("Этот список нельзя удалить".into());
    }
    changed(&app, &state);
    Ok(())
}

#[tauri::command]
pub fn list_paths(state: State<AppState>, id: i64) -> Vec<String> {
    state.db.list_paths(id)
}

/// Add files to a list. Files the library does not know yet join it (on
/// their own, outside any folder). Returns how many were added.
#[tauri::command]
pub fn list_add(app: AppHandle, state: State<AppState>, id: i64, paths: Vec<String>) -> usize {
    add_known(&app, &state, &paths);
    let n = state.db.list_add(id, &paths);
    items_changed(&app, &state, id);
    n
}

/// Make sure the library knows these files.
pub fn add_known(app: &AppHandle, st: &AppState, paths: &[String]) {
    let unknown: Vec<PathBuf> = st.db.unknown(paths).into_iter().map(PathBuf::from).collect();
    if unknown.is_empty() {
        return;
    }
    let tracks = library::read_tracks(&unknown, "", &st.paths.cache, &st.paths.data);
    st.db.import(&library::Library { folders: Vec::new(), tracks });
    let _ = app.emit("library-changed", ());
}

#[tauri::command]
pub fn list_remove(app: AppHandle, state: State<AppState>, id: i64, paths: Vec<String>) {
    state.db.list_remove(id, &paths);
    items_changed(&app, &state, id);
}

#[tauri::command]
pub fn list_move(app: AppHandle, state: State<AppState>, id: i64, paths: Vec<String>, before: Option<String>) {
    state.db.list_move(id, &paths, before.as_deref());
    items_changed(&app, &state, id);
}

#[tauri::command]
pub fn list_clear(app: AppHandle, state: State<AppState>, id: i64) {
    state.db.list_clear(id);
    items_changed(&app, &state, id);
}

#[tauri::command]
pub fn list_shuffle(app: AppHandle, state: State<AppState>, id: i64) {
    state.db.list_shuffle(id);
    items_changed(&app, &state, id);
}

/// Take out what was played in this session (the last 12 hours).
#[tauri::command]
pub fn list_remove_played(app: AppHandle, state: State<AppState>, id: i64) -> usize {
    let played = state.db.played_since(library::now().saturating_sub(SESSION_SECS));
    let gone: Vec<String> = state.db.list_paths(id).into_iter().filter(|p| played.contains(p)).collect();
    state.db.list_remove(id, &gone);
    items_changed(&app, &state, id);
    gone.len()
}

/// Copy a list (the Sidelist, say) into a new playlist.
#[tauri::command]
pub fn list_save_as(app: AppHandle, state: State<AppState>, id: i64, name: String) -> CmdResult<i64> {
    let name = clean_name(&name)?;
    let new = state.db.create_list(&name).ok_or("Не удалось создать плейлист")?;
    state.db.list_add(new, &state.db.list_paths(id));
    changed(&app, &state);
    Ok(new)
}

/// Write a list as an M3U playlist (UTF-8) that other players open.
#[tauri::command]
pub fn list_export(state: State<AppState>, id: i64, file: String) -> CmdResult<()> {
    let mut out = String::from("#EXTM3U\n");
    for p in state.db.list_paths(id) {
        let (secs, artist, title) = match state.db.track(&p) {
            Some(t) => (t.duration, t.artist, t.title),
            None => {
                let m = dj_engine::meta::read_meta(Path::new(&p));
                (m.duration, m.artist, m.title)
            }
        };
        let name = if artist.is_empty() { title } else { format!("{artist} - {title}") };
        out.push_str(&format!("#EXTINF:{},{}\n{}\n", secs.round() as i64, name.replace('\n', " "), p));
    }
    std::fs::write(&file, out).map_err(|e| format!("Не удалось записать {file}: {e}"))
}

fn clean_name(name: &str) -> CmdResult<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Пустое название".into());
    }
    Ok(name.chars().take(120).collect())
}

#[tauri::command]
pub fn history_days(state: State<AppState>) -> Vec<HistoryDay> {
    state.db.history_days(366)
}

#[tauri::command]
pub fn history_day(state: State<AppState>, day: String) -> Vec<Play> {
    state.db.history_day(&day)
}

// ------------------------------------------------------------- watching --

/// What the history knows about the track on one deck.
#[derive(Default)]
pub struct DeckWatch {
    track_id: u64,
    path: Option<String>,
    loaded: Option<Instant>,
    /// Seconds heard so far.
    heard: f64,
    /// When it was first heard (Unix seconds).
    came_in: Option<u64>,
    logged: bool,
    last: Option<Instant>,
}

/// A deck as the history sees it: the track (0 for none), whether it is
/// heard now, and its file once known.
pub struct DeckNow {
    pub track_id: u64,
    pub heard: bool,
    pub path: Option<String>,
    /// A scratch-bank sample is on it: the track before it is put aside and
    /// comes back.
    pub sample: bool,
}

/// What changed: plays to log (file, when it came in, deck) and files to put
/// in the Sidelist.
#[derive(Debug, Default, PartialEq)]
pub struct Seen {
    pub plays: Vec<(String, u64, usize)>,
    pub sidelist: Vec<String>,
}

/// Follow the decks: `now` for timing, `clock` (Unix seconds) for the log.
pub fn observe(watch: &mut Vec<DeckWatch>, decks: &[DeckNow], now: Instant, clock: u64) -> Seen {
    let mut seen = Seen::default();
    watch.resize_with(decks.len(), DeckWatch::default);
    for (i, (w, d)) in watch.iter_mut().zip(decks).enumerate() {
        if d.sample {
            // As if nothing were loaded over the track; time stands still.
            w.last = None;
            continue;
        }
        if d.track_id != w.track_id {
            // The track leaves the deck.
            if let (false, Some(p), Some(t)) = (w.logged, w.path.take(), w.loaded) {
                if now.duration_since(t).as_secs_f64() >= SIDELIST_SECS {
                    seen.sidelist.push(p);
                }
            }
            let id = d.track_id;
            *w = DeckWatch { track_id: id, loaded: (id != 0).then_some(now), last: Some(now), ..DeckWatch::default() };
        }
        if d.track_id == 0 {
            continue;
        }
        if w.path.is_none() {
            w.path.clone_from(&d.path);
        }
        let dt = w.last.map(|t| now.duration_since(t).as_secs_f64().min(0.25)).unwrap_or(0.0);
        w.last = Some(now);
        if d.heard {
            w.came_in.get_or_insert(clock);
            w.heard += dt;
        }
        if !w.logged && w.heard >= PLAYED_SECS {
            if let Some(p) = &w.path {
                w.logged = true;
                seen.plays.push((p.clone(), w.came_in.unwrap_or(clock), i));
            }
        }
    }
    seen
}

/// The decks for the history. `heard`: as the audience hears them (in the
/// sandbox, not the rehearsal); `samples`: see `scratch_bank::State::sampled`.
pub fn decks_now(slots: &[DeckSlot], heard: &[DeckSnapshot], samples: &[bool]) -> Vec<DeckNow> {
    let deck = |(i, d): (usize, &DeckSnapshot)| {
        let id = if d.loaded { d.track_id } else { 0 };
        DeckNow {
            track_id: id,
            heard: d.playing && d.out_gain > HEARD_GAIN,
            path: slots.get(i).filter(|s| s.track_id == id).and_then(|s| s.meta.as_ref()).map(|m| m.path.clone()),
            sample: samples.get(i) == Some(&true),
        }
    };
    heard.iter().enumerate().map(deck).collect()
}

/// From the status thread, ~60 times a second.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    let heard = snap.heard();
    let samples = st.scratch_bank.lock().unwrap().sampled(&heard);
    let Seen { plays, sidelist: later } = {
        let decks = decks_now(&st.decks.lock().unwrap(), &heard, &samples);
        observe(&mut st.watch.lock().unwrap(), &decks, Instant::now(), library::now())
    };

    let mut lists = false;
    for (path, when, deck) in plays {
        let (track, side) = st.db.log_play(&path, when, deck);
        if let Some(t) = track {
            let _ = app.emit("library-track-updated", t);
        }
        if side {
            lists = true;
            if let Some(s) = st.db.sidelist() {
                let _ = app.emit("list-items-changed", s);
            }
        }
        let _ = app.emit("history-changed", ());
    }
    if !later.is_empty() {
        if let Some(side) = st.db.sidelist() {
            add_known(app, &st, &later);
            lists |= st.db.list_add(side, &later) > 0;
            let _ = app.emit("list-items-changed", side);
        }
    }
    if lists {
        changed(app, &st);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Tracks with ids from here on are samples of a scratch bank.
    const SAMPLE: u64 = 100;

    fn deck(id: u64, heard: bool, path: &str) -> DeckNow {
        DeckNow { track_id: id, heard, path: (!path.is_empty()).then(|| path.to_string()), sample: id >= SAMPLE }
    }

    /// Run `secs` of 50 ms ticks with deck A as given and B empty.
    fn run(w: &mut Vec<DeckWatch>, t: &mut Instant, secs: f64, a: &DeckNow) -> Seen {
        let mut all = Seen::default();
        for _ in 0..(secs * 20.0) as usize {
            *t += Duration::from_millis(50);
            let s = observe(w, &[deck(a.track_id, a.heard, a.path.as_deref().unwrap_or("")), deck(0, false, "")], *t, 1000);
            all.plays.extend(s.plays);
            all.sidelist.extend(s.sidelist);
        }
        all
    }

    #[test]
    fn played_after_45_heard_seconds_and_only_once() {
        let mut w = Vec::new();
        let mut t = Instant::now();
        assert_eq!(run(&mut w, &mut t, 30.0, &deck(1, true, "/a")), Seen::default());
        // Paused or faded out: does not count.
        assert_eq!(run(&mut w, &mut t, 60.0, &deck(1, false, "/a")), Seen::default());
        let s = run(&mut w, &mut t, 16.0, &deck(1, true, "/a"));
        assert_eq!(s.plays, [("/a".to_string(), 1000, 0)]);
        assert!(run(&mut w, &mut t, 120.0, &deck(1, true, "/a")).plays.is_empty(), "logged once per load");
        // Played, then replaced: not for the Sidelist.
        assert!(run(&mut w, &mut t, 1.0, &deck(2, false, "/b")).sidelist.is_empty());
    }

    #[test]
    fn loaded_but_never_played_goes_to_the_sidelist() {
        let mut w = Vec::new();
        let mut t = Instant::now();
        run(&mut w, &mut t, 12.0, &deck(1, false, "/a"));
        assert_eq!(run(&mut w, &mut t, 1.0, &deck(2, false, "/b")).sidelist, ["/a"]);
        // A quick look (under 10 s) does not count.
        run(&mut w, &mut t, 3.0, &deck(2, false, "/b"));
        assert!(run(&mut w, &mut t, 1.0, &deck(0, false, "")).sidelist.is_empty());
    }

    #[test]
    fn samples_leave_no_trace_and_the_track_before_them_goes_on() {
        let mut w = Vec::new();
        let mut t = Instant::now();
        assert_eq!(run(&mut w, &mut t, 30.0, &deck(1, true, "/a")), Seen::default());
        // Two samples, long and heard: neither they nor the track they are
        // over get anywhere.
        assert_eq!(run(&mut w, &mut t, 60.0, &deck(SAMPLE, true, "/ahh.wav")), Seen::default());
        assert_eq!(run(&mut w, &mut t, 60.0, &deck(SAMPLE + 1, true, "/fresh.wav")), Seen::default());
        // The track is back: its 30 seconds still count, the 120 do not.
        assert_eq!(run(&mut w, &mut t, 14.0, &deck(1, true, "/a")), Seen::default());
        assert_eq!(run(&mut w, &mut t, 2.0, &deck(1, true, "/a")).plays, [("/a".to_string(), 1000, 0)]);
        // A track that never played, a sample over it, then another track:
        // it has left the deck.
        run(&mut w, &mut t, 12.0, &deck(2, false, "/b"));
        assert_eq!(run(&mut w, &mut t, 5.0, &deck(SAMPLE + 2, true, "/ahh.wav")), Seen::default());
        assert_eq!(run(&mut w, &mut t, 1.0, &deck(3, false, "/c")).sidelist, ["/b"]);
        // A sample on an empty deck, then ejected.
        run(&mut w, &mut t, 1.0, &deck(0, false, ""));
        run(&mut w, &mut t, 60.0, &deck(SAMPLE + 3, true, "/ahh.wav"));
        assert_eq!(run(&mut w, &mut t, 1.0, &deck(0, false, "")), Seen::default());
    }
}
