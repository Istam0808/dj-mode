//! Analysing many tracks in the background (tempo, grid, key, waveform),
//! so the browser can show BPM and key for the whole library and decks load
//! analysed tracks at once.

use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;

use dj_engine::analysis::analyze_mono;
use dj_engine::decode::{decode_mono_cancellable, DecodeError};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{cache, cues, AppState};

/// Tracks longer than this (a recorded mix, say) are decoded one at a time,
/// to keep memory in check.
const LONG_SECS: f64 = 15.0 * 60.0;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub failed: usize,
    pub running: bool,
}

/// Analyse `paths`, or every track not analysed yet. Returns how many tracks
/// will be looked at; progress arrives as `library-analyze` events.
#[tauri::command]
pub fn library_analyze(app: AppHandle, state: State<AppState>, paths: Option<Vec<String>>) -> Result<usize, String> {
    let mut slot = state.analyzing.lock().unwrap();
    if slot.is_some() {
        return Err("Анализ уже идёт".into());
    }
    let jobs: Vec<(String, f64)> = match paths {
        Some(ps) => ps
            .into_iter()
            .map(|p| {
                let len = state.db.track(&p).map(|t| t.duration).unwrap_or(0.0);
                (p, len)
            })
            .collect(),
        None => state.db.unanalyzed(),
    };
    if jobs.is_empty() {
        return Ok(0);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *slot = Some(cancel.clone());
    let total = jobs.len();
    let _ = app.emit("library-analyze", Progress { done: 0, total, failed: 0, running: true });
    let handle = app.clone();
    thread::Builder::new()
        .name("analyze".into())
        .spawn(move || run(&handle, jobs, &cancel))
        .map_err(|e| {
            *slot = None;
            e.to_string()
        })?;
    Ok(total)
}

#[tauri::command]
pub fn library_analyze_stop(state: State<AppState>) {
    if let Some(c) = state.analyzing.lock().unwrap().as_ref() {
        c.store(true, Relaxed);
    }
}

fn run(app: &AppHandle, jobs: Vec<(String, f64)>, cancel: &AtomicBool) {
    let st = app.state::<AppState>();
    let total = jobs.len();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    let long = Mutex::new(());
    // Leave most of the machine to the decks.
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    let workers = (cores / 4).clamp(1, 2).min(total);

    thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                if cancel.load(Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Relaxed);
                let Some((path, secs)) = jobs.get(i) else { break };
                let res = {
                    let _one_long = (*secs > LONG_SECS).then(|| long.lock().unwrap_or_else(|e| e.into_inner()));
                    panic::catch_unwind(AssertUnwindSafe(|| analyze_one(app, &st, path, cancel)))
                };
                match res {
                    Ok(Err(DecodeError::Cancelled)) => break,
                    Ok(Err(e)) => {
                        log::warn!("could not analyse {path}: {e}");
                        failed.fetch_add(1, Relaxed);
                    }
                    Ok(Ok(())) => {}
                    // A bug in analysis: note it, skip the file from now on
                    // and carry on with the rest.
                    Err(_) => {
                        log::error!("analysis failed on {path}");
                        st.db.set_analysis(path, None, None, None);
                        failed.fetch_add(1, Relaxed);
                    }
                }
                let d = done.fetch_add(1, Relaxed) + 1;
                let _ = app.emit("library-analyze", Progress { done: d, total, failed: failed.load(Relaxed), running: true });
            });
        }
    });

    *st.analyzing.lock().unwrap() = None;
    let _ = app.emit(
        "library-analyze",
        Progress { done: done.load(Relaxed), total, failed: failed.load(Relaxed), running: false },
    );
}

fn analyze_one(app: &AppHandle, st: &AppState, path: &str, cancel: &AtomicBool) -> Result<(), DecodeError> {
    let p = Path::new(path);
    let analysis = match cache::load_analysis(&st.paths.cache, p) {
        Some(a) => a,
        None => match decode_mono_cancellable(p, &|| cancel.load(Relaxed)) {
            Ok((sr, mono)) => {
                let (a, wf) = analyze_mono(&mono, sr);
                drop(mono);
                cache::store(&st.paths.cache, p, &a, &wf);
                a
            }
            // A file that cannot be decoded is not tried again; a missing
            // one (an unplugged drive) is.
            Err(e @ (DecodeError::Format(_) | DecodeError::NoAudio)) => {
                st.db.set_analysis(path, None, None, None);
                return Err(e);
            }
            Err(e) => return Err(e),
        },
    };
    let bpm = cues::load_grid(&st.paths.data, p).map(|g| g.bpm).or(analysis.grid.map(|g| g.bpm));
    let (key, camelot) = crate::library::track_key(&st.paths.data, p, &analysis);
    if let Some(t) = st.db.set_analysis(path, bpm, key, camelot) {
        let _ = app.emit("library-track-updated", t);
    }
    Ok(())
}
