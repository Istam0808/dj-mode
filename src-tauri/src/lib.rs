//! DJ Mode desktop app: wires the audio engine to the web UI.

mod cache;
mod commands;
mod library;
mod settings;

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dj_engine::analysis::{Analysis, Waveform};
use dj_engine::meta::TrackMeta;
use dj_engine::{AudioConfig, Engine};
use tauri::{Emitter, Manager};

/// Decks shown in the UI.
pub const UI_DECKS: usize = 2;

/// What the app knows about the track on a deck (the engine knows the rest).
#[derive(Default)]
pub struct DeckSlot {
    /// Bumped on every load request, so late results of an older load are dropped.
    pub generation: u64,
    pub track_id: u64,
    pub meta: Option<TrackMeta>,
    pub analysis: Option<Analysis>,
    pub waveform: Option<Arc<Waveform>>,
}

pub struct Paths {
    pub data: PathBuf,
    pub cache: PathBuf,
}

pub struct AppState {
    pub engine: Engine,
    pub decks: Mutex<Vec<DeckSlot>>,
    pub generation: AtomicU64,
    pub settings: Mutex<settings::Settings>,
    pub library: Mutex<library::Library>,
    pub paths: Paths,
}

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,lofty=error,symphonia=warn")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data = app.path().app_data_dir()?;
            let cache = app.path().app_cache_dir()?.join("analysis");
            std::fs::create_dir_all(&data)?;
            std::fs::create_dir_all(&cache)?;

            let settings = settings::load(&data);
            let library = library::load(&data);
            let folders = library.folders.clone();

            let engine = Engine::new();
            if let Err(e) = engine.open(&settings.audio) {
                log::error!("could not open audio device: {e}");
                if settings.audio != AudioConfig::default() {
                    if let Err(e) = engine.open(&AudioConfig::default()) {
                        log::error!("could not open the default device either: {e}");
                    }
                }
            }

            app.manage(AppState {
                engine,
                decks: Mutex::new((0..UI_DECKS).map(|_| DeckSlot::default()).collect()),
                generation: AtomicU64::new(0),
                settings: Mutex::new(settings),
                library: Mutex::new(library),
                paths: Paths { data, cache },
            });

            // Pick up files added or removed while the app was closed.
            commands::scan_in_background(app.handle().clone(), folders);

            // Publish engine state to the UI ~60 times a second.
            let handle = app.handle().clone();
            thread::Builder::new().name("status".into()).spawn(move || loop {
                let snapshot = handle.state::<AppState>().engine.snapshot();
                let _ = handle.emit("engine-status", &snapshot);
                thread::sleep(Duration::from_millis(16));
            })?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::audio_devices,
            commands::audio_status,
            commands::audio_apply,
            commands::deck_action,
            commands::mixer_action,
            commands::load_track,
            commands::eject,
            commands::deck_waveform,
            commands::library_get,
            commands::library_add_folder,
            commands::library_remove_folder,
            commands::library_rescan,
        ])
        .run(tauri::generate_context!())
        .expect("error while running DJ Mode");
}
