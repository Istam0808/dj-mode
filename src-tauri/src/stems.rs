//! Stems in the app: each deck's track split into its parts in the
//! background (see [`dj_engine::stems`]), and how loud each part plays.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use dj_engine::stems::{self, Gains, Job, ALL_ON};
use dj_engine::DeckCmd;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{check_deck, CmdResult, DeckAction};
use crate::{AppState, DeckSlot};

/// When tracks are split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// As soon as a track is loaded.
    #[default]
    Load,
    /// The first time a part is muted or turned down.
    Demand,
    Off,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemsEvent {
    pub deck: usize,
    pub track_id: u64,
    /// working, ready, long (too long to split) or none.
    pub state: &'static str,
    pub progress: f32,
}

fn emit(app: &AppHandle, deck: usize, track_id: u64, state: &'static str, progress: f32) {
    let _ = app.emit("deck-stems", StemsEvent { deck, track_id, state, progress });
}

/// Give up a split under way on this deck (its track is going).
pub fn cancel(slot: &mut DeckSlot) {
    if let Some(job) = slot.stems_job.take() {
        job.cancel.store(true, Ordering::Relaxed);
    }
    slot.stems_ready = false;
}

pub fn mode(app: &AppHandle) -> Mode {
    app.state::<AppState>().settings.lock().unwrap().stems
}

/// A track was loaded and analysed (load thread): split it now if that is
/// the setting.
pub fn track_loaded(app: &AppHandle, deck: usize, generation: u64) {
    if mode(app) == Mode::Load {
        split(app, deck, generation);
    }
}

/// A part's level is about to change: in on-demand mode, start splitting.
pub fn wanted(app: &AppHandle, deck: usize) {
    if mode(app) != Mode::Demand {
        return;
    }
    let st = app.state::<AppState>();
    let generation = {
        let decks = st.decks.lock().unwrap();
        let Some(slot) = decks.get(deck) else { return };
        if slot.track.is_none() || slot.stems_ready || slot.stems_job.is_some() {
            return;
        }
        slot.generation
    };
    let app = app.clone();
    let _ = thread::Builder::new().name(format!("stems-deck-{deck}")).spawn(move || split(&app, deck, generation));
}

/// Split the deck's track on this thread, if it is still the one loaded
/// by `generation` and not split or being split.
pub fn split(app: &AppHandle, deck: usize, generation: u64) {
    let st = app.state::<AppState>();
    let (track, job) = {
        let mut decks = st.decks.lock().unwrap();
        let slot = &mut decks[deck];
        if slot.generation != generation || slot.stems_ready || slot.stems_job.is_some() {
            return;
        }
        let Some(track) = slot.track.clone() else { return };
        if track.duration() > stems::MAX_SECS {
            emit(app, deck, track.id, "long", 0.0);
            return;
        }
        let job = Arc::new(Job::default());
        slot.stems_job = Some(job.clone());
        (track, job)
    };
    let id = track.id;
    emit(app, deck, id, "working", 0.0);
    // Leave a core for the audio and the window.
    let threads = thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).max(1);
    let parts = thread::scope(|s| {
        let work = s.spawn(|| stems::separate(&track, threads, &job));
        while !work.is_finished() {
            thread::sleep(Duration::from_millis(150));
            if !job.cancel.load(Ordering::Relaxed) {
                emit(app, deck, id, "working", job.progress());
            }
        }
        work.join().ok().flatten()
    });
    drop(track);
    let mut decks = st.decks.lock().unwrap();
    let slot = &mut decks[deck];
    if !slot.stems_job.as_ref().is_some_and(|j| Arc::ptr_eq(j, &job)) {
        // Cancelled: another track, or stems turned off.
        return;
    }
    slot.stems_job = None;
    match parts {
        Some(p) => {
            log::info!("deck {deck}: stems ready ({} MB)", p.bytes() >> 20);
            slot.stems_ready = true;
            st.engine.deck(deck, DeckCmd::SetStems(Arc::new(p)));
            emit(app, deck, id, "ready", 1.0);
        }
        None => emit(app, deck, id, "none", 0.0),
    }
}

/// Levels from a preset name; `None` for an unknown one.
pub fn preset(name: &str) -> Option<Gains> {
    Some(match name {
        "all" => ALL_ON,
        "acapella" => [1.0, 0.0, 0.0, 0.0, 0.0],
        "instrumental" => [0.0, 1.0, 1.0, 1.0, 1.0],
        "drums" => [0.0, 0.0, 0.0, 1.0, 1.0],
        "no_drums" => [1.0, 1.0, 1.0, 0.0, 0.0],
        _ => return None,
    })
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemsInfo {
    pub mode: Mode,
    /// Per deck: working, ready, long or none.
    pub decks: Vec<&'static str>,
}

#[tauri::command]
pub fn stems_get(app: AppHandle, state: State<AppState>) -> StemsInfo {
    let decks = state.decks.lock().unwrap();
    StemsInfo {
        mode: mode(&app),
        decks: decks
            .iter()
            .map(|s| match (&s.track, s.stems_ready, &s.stems_job) {
                (_, true, _) => "ready",
                (_, _, Some(_)) => "working",
                (Some(t), _, _) if t.duration() > stems::MAX_SECS => "long",
                _ => "none",
            })
            .collect(),
    }
}

#[tauri::command]
pub fn stems_set_mode(app: AppHandle, state: State<AppState>, mode: Mode) -> CmdResult<()> {
    {
        let mut s = state.settings.lock().unwrap();
        s.stems = mode;
        crate::settings::save(&state.paths.data, &s);
    }
    let decks: Vec<(usize, u64, bool)> = {
        let mut decks = state.decks.lock().unwrap();
        decks
            .iter_mut()
            .enumerate()
            .map(|(i, slot)| {
                if mode == Mode::Off {
                    if let Some(job) = slot.stems_job.take() {
                        job.cancel.store(true, Ordering::Relaxed);
                        emit(&app, i, slot.track_id, "none", 0.0);
                    }
                }
                (i, slot.generation, slot.track.is_some())
            })
            .collect()
    };
    for (i, generation, loaded) in decks {
        match mode {
            // Nothing muted that the window no longer shows.
            Mode::Off => {
                let _ = crate::commands::send_deck(&state, i, DeckAction::SetStemGains(ALL_ON));
            }
            Mode::Load if loaded => {
                let app = app.clone();
                let _ = thread::Builder::new().name(format!("stems-deck-{i}")).spawn(move || split(&app, i, generation));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Start splitting the deck's track now (on-demand mode, from the window).
#[tauri::command]
pub fn stems_split(app: AppHandle, deck: usize) -> CmdResult<()> {
    check_deck(deck)?;
    if mode(&app) == Mode::Off {
        return Err("Стемы выключены в настройках".into());
    }
    let st = app.state::<AppState>();
    let generation = st.decks.lock().unwrap()[deck].generation;
    let app2 = app.clone();
    thread::Builder::new()
        .name(format!("stems-deck-{deck}"))
        .spawn(move || split(&app2, deck, generation))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets() {
        assert_eq!(preset("all"), Some(ALL_ON));
        assert_eq!(preset("acapella").unwrap()[0], 1.0);
        assert_eq!(preset("instrumental").unwrap()[0], 0.0);
        assert!(preset("everything").is_none());
        let modes: Vec<Mode> = serde_json::from_str(r#"["load","demand","off"]"#).unwrap();
        assert_eq!(modes, [Mode::Load, Mode::Demand, Mode::Off]);
    }
}
