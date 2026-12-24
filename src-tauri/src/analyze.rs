//! Analysing many tracks in the background (tempo, grid, key, waveform),
//! so the browser can show BPM and key for the whole library and decks load
//! analysed tracks at once.

use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;

use dj_engine::analysis::analyze_file;
use dj_engine::decode::DecodeError;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{cache, cues, AppState};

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
                // (Shortest first: the browser fills in quickly. Analysis
                // reads a file as it decodes, so a long one takes no more
                // memory.)
                let Some((path, _)) = jobs.get(i) else { break };
                let res = panic::catch_unwind(AssertUnwindSafe(|| analyze_one(app, &st, path, cancel)));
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
                        st.db.set_analysis(path, 0.0, None, None, None);
                        failed.fetch_add(1, Relaxed);
                    }
                }
                let d = done.fetch_add(1, Relaxed) + 1;
                let _ = app.emit("library-analyze", Progress { done: d, total, failed: failed.load(Relaxed), running: true });
            });
        }
    });

    *st.analyzing.lock().unwrap() = None;
    // Tracks analysed before (from the cache) get their sound too.
    crate::suggest::fill(app.clone());
    let _ = app.emit(
        "library-analyze",
        Progress { done: done.load(Relaxed), total, failed: failed.load(Relaxed), running: false },
    );
}

/// Analyse one file now (a download that went to the library, not to a
/// deck), one at a time, beside any batch (whose list was fixed before the
/// file came).
pub(crate) fn single(app: &AppHandle, path: String) {
    static ONE: Mutex<()> = Mutex::new(());
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("analyze-one".into()).spawn(move || {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let st = app.state::<AppState>();
        let never = AtomicBool::new(false);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| analyze_one(&app, &st, &path, &never)));
        match res {
            Ok(Ok(())) => crate::suggest::fill(app.clone()),
            Ok(Err(e)) => log::warn!("could not analyse {path}: {e}"),
            Err(_) => log::warn!("analysis of {path} failed"),
        }
    });
    if let Err(e) = spawned {
        log::warn!("could not start the analysis: {e}");
    }
}

fn analyze_one(app: &AppHandle, st: &AppState, path: &str, cancel: &AtomicBool) -> Result<(), DecodeError> {
    let p = Path::new(path);
    let (analysis, waveform) = match cache::load(&st.paths.cache, p) {
        Some(had) => had,
        None => match analyze_file(p, &|| cancel.load(Relaxed)) {
            Ok((a, wf)) => {
                cache::store(&st.paths.cache, p, &a, &wf);
                crate::suggest::remember(st, path, &a, &wf);
                (a, wf)
            }
            // A file that cannot be decoded is not tried again; a missing
            // one (an unplugged drive) is.
            Err(e @ (DecodeError::Format(_) | DecodeError::Codec(_) | DecodeError::NoAudio)) => {
                st.db.set_analysis(path, 0.0, None, None, None);
                return Err(e);
            }
            Err(e) => return Err(e),
        },
    };
    let bpm = cues::load_grid(&st.paths.data, p).map(|g| g.bpm).or(analysis.grid.map(|g| g.bpm));
    let (key, camelot) = crate::library::track_key(&st.paths.data, p, &analysis);
    if let Some(t) = st.db.set_analysis(path, waveform.secs(), bpm, key, camelot) {
        let _ = app.emit("library-track-updated", t);
    }
    Ok(())
}
