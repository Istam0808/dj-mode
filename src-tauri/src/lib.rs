//! DJ Mode desktop app: wires the audio engine to the web UI.

mod analyze;
mod announce;
mod automix;
mod avout;
mod broadcast;
mod cache;
mod censor;
mod clean;
mod commands;
mod cues;
mod control;
mod db;
mod import;
mod karaoke;
mod library;
mod link;
mod lists;
mod look;
mod lyrics;
mod mixplan;
mod mp4;
mod net;
mod neural;
mod online;
mod overlay;
mod phrases;
mod podcast;
mod previews;
mod remote;
mod presets;
mod recorder;
mod requests;
mod requests_http;
mod sampler;
mod sampler_prep;
mod sandbox;
mod schedule;
mod scratch;
mod scratch_bank;
mod settings;
mod slides;
mod stems;
mod suggest;
mod tags;
mod update;
mod timecode;
mod tracklinks;
mod tts;
mod video;
mod vocals;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::analysis::{Analysis, Waveform};
use dj_engine::meta::TrackMeta;
use dj_engine::{AudioConfig, Engine, Track};
use tauri::{Emitter, Manager};

/// Decks shown in the UI.
pub const UI_DECKS: usize = 4;

/// What the app knows about the track on a deck (the engine knows the rest).
#[derive(Clone, Default)]
pub struct DeckSlot {
    /// Bumped on every load request, so late results of an older load are dropped.
    pub generation: u64,
    /// The last load asked for: a scratch-bank sample takes the deck (and
    /// `generation`) only once its file is open.
    pub wanted: u64,
    pub track_id: u64,
    /// The decoded track (shared with the engine), for recording samples.
    pub track: Option<Arc<Track>>,
    pub meta: Option<TrackMeta>,
    /// The file's `cache::key` when the deck read it: by now another one may
    /// be there under the same name. None: it changed while it was opened.
    pub file_key: Option<String>,
    pub analysis: Option<Analysis>,
    /// The grid on the deck: set by hand or detected.
    pub grid: Option<dj_engine::Beatgrid>,
    pub waveform: Option<Arc<Waveform>>,
    /// Bars, phrases and parts, on `grid` (cleared with it).
    pub structure: Option<Arc<dj_engine::analysis::structure::Structure>>,
    /// Cue points changed: save them once the engine has applied it.
    pub cues_dirty: Option<Instant>,
    /// Names and colours of the track's hot cues, by pad.
    pub hot_labels: Vec<cues::Label>,
    /// The file whose last load on this deck failed.
    pub failed: Option<String>,
    /// Splitting the track into stems, and the stems once the engine has them.
    pub stems_job: Option<Arc<dj_engine::stems::Job>>,
    pub stems: Option<Arc<dj_engine::stems::Stems>>,
    /// Envelopes of the stems for drawing: vocal, melody, bass, kick and
    /// hi-hat, a byte each, per waveform bin.
    pub stem_wave: Option<Arc<Vec<u8>>>,
    /// The voice among the stems is the network's (see `neural`).
    pub stems_neural: bool,
    /// The track is a file of a scratch bank: (bank, pad).
    pub sample: Option<(usize, usize)>,
}

impl DeckSlot {
    /// The stems' envelopes, if they are there and the deck still holds
    /// `track_id`.
    pub fn stem_bytes(&self, track_id: u64) -> Option<Arc<Vec<u8>>> {
        self.stem_wave.clone().filter(|_| self.track_id == track_id)
    }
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
    pub db: db::Db,
    /// Set to stop the batch analysis under way, if any.
    pub analyzing: Mutex<Option<Arc<AtomicBool>>>,
    /// Play history: what each deck has been heard playing.
    pub watch: Mutex<Vec<lists::DeckWatch>>,
    pub automix: Mutex<automix::Runtime>,
    pub karaoke: Mutex<karaoke::Runtime>,
    /// Keys, pads and controllers.
    pub control: Mutex<control::Runtime>,
    /// MIDI devices (their ports; the mapping is in `control`).
    pub midi: control::midi::Midi,
    /// HID controllers (their mapping is in `control`).
    pub hid: control::hid::Hid,
    pub clock: control::clock::Clock,
    pub osc: control::osc::Osc,
    /// Timecode vinyl input, while some deck follows a record.
    pub timecode: Mutex<Option<dj_engine::TimecodeInput>>,
    /// When the app started (a clock for timeouts).
    pub started: Instant,
    pub sampler: Mutex<sampler::SamplerState>,
    /// Scratch banks, and the tracks put aside for them (locked last: see
    /// the module).
    pub scratch_bank: Mutex<scratch_bank::State>,
    /// The recording under way, if any.
    pub recorder: Mutex<Option<Arc<recorder::Session>>>,
    /// The live stream under way, if any.
    pub broadcast: Mutex<Option<Arc<broadcast::Session>>>,
    /// The picture being recorded, if it is.
    pub video_out: avout::VideoOut,
    pub podcast: podcast::Podcast,
    pub remote: remote::Remote,
    pub video: video::Video,
    pub updates: update::Updates,
    pub schedule: schedule::Scheduler,
    pub announce: announce::Announce,
    /// What the guests ask for from their phones.
    pub requests: requests::Requests,
    /// The optional networks, and the voices made with them.
    pub neural: neural::Neural,
    pub paths: Paths,
}

/// Write the cue points of decks whose cues were edited a moment ago (the
/// engine applies commands within a block, so 100 ms is plenty). A hot cue
/// taken away loses its name and colour: the window hears of it.
fn save_changed_cues(app: &tauri::AppHandle, st: &AppState, snaps: &[dj_engine::DeckSnapshot]) {
    let mut todo = Vec::new();
    {
        let mut decks = st.decks.lock().unwrap();
        for (deck, (slot, snap)) in decks.iter_mut().zip(snaps).enumerate() {
            if slot.cues_dirty.is_some_and(|t| t.elapsed() >= Duration::from_millis(100)) {
                slot.cues_dirty = None;
                if let Some(meta) = slot.meta.as_ref().filter(|_| snap.loaded && snap.track_id == slot.track_id) {
                    todo.push((deck, snap.track_id, PathBuf::from(&meta.path), cues::from_snapshot(snap)));
                }
            }
        }
    }
    for (deck, track_id, path, c) in todo {
        if let Some(labels) = cues::save(&st.paths.data, &path, &c) {
            if let Some(slot) = st.decks.lock().unwrap().get_mut(deck).filter(|s| s.track_id == track_id) {
                slot.hot_labels.clone_from(&labels);
            }
            let _ = app.emit("deck-labels", commands::DeckLabels { deck, track_id, labels });
        }
    }
}

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,lofty=error,symphonia=warn")).init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data = app.path().app_data_dir()?;
            let cache = app.path().app_cache_dir()?.join("analysis");
            std::fs::create_dir_all(&data)?;
            std::fs::create_dir_all(&cache)?;

            let mut settings = settings::load(&data);
            settings.scratch = settings.scratch.cleaned();
            settings.announce = settings.announce.cleaned();
            settings.video.slides = settings.video.slides.cleaned();
            settings.neural = settings.neural.cleaned();
            settings.video_out = settings.video_out.cleaned();
            // Before anything slow: the window is there at once.
            look::open_main(app.handle(), &settings.look.cleaned())?;
            let mut automix = automix::Runtime::default();
            automix.automix.settings = settings.automix.cleaned();
            let db = db::Db::open(&data);
            let mut karaoke = karaoke::Runtime::default();
            karaoke.karaoke.settings = settings.karaoke;
            karaoke.queue = db.karaoke_queue();
            let sampler = sampler::SamplerState::load(&data);
            let scratch_bank = scratch_bank::State::load(&data);
            let sync = control::SyncSettings::load(&data);
            let folders = db.folders();

            let engine = Engine::new();
            if let Err(e) = engine.open(&settings.audio) {
                log::error!("could not open audio device: {e}");
                if settings.audio != AudioConfig::default() {
                    if let Err(e) = engine.open(&AudioConfig::default()) {
                        log::error!("could not open the default device either: {e}");
                    }
                }
            }

            engine.mixer(dj_engine::MixerCmd::SandboxSplit(settings.sandbox.split));

            // Long tracks play from temporary files here.
            dj_engine::spill::set_dir(app.path().app_cache_dir()?.join("stream"));

            app.manage(AppState {
                engine,
                decks: Mutex::new((0..UI_DECKS).map(|_| DeckSlot::default()).collect()),
                generation: AtomicU64::new(0),
                settings: Mutex::new(settings),
                db,
                analyzing: Mutex::new(None),
                watch: Mutex::new(Vec::new()),
                automix: Mutex::new(automix),
                karaoke: Mutex::new(karaoke),
                control: Mutex::new(control::Runtime::load(&data)),
                midi: control::midi::Midi::default(),
                hid: control::hid::Hid::default(),
                clock: control::clock::Clock::new(sync.clock),
                osc: control::osc::Osc::new(sync.osc),
                timecode: Mutex::new(None),
                started: Instant::now(),
                sampler: Mutex::new(sampler),
                scratch_bank: Mutex::new(scratch_bank),
                recorder: Mutex::new(None),
                broadcast: Mutex::new(None),
                video_out: avout::VideoOut::default(),
                podcast: podcast::Podcast::default(),
                remote: remote::Remote::default(),
                video: video::Video::default(),
                updates: update::Updates::default(),
                schedule: schedule::Scheduler::load(&data),
                announce: announce::Announce::default(),
                requests: requests::Requests::load(&data),
                neural: neural::Neural::load(&data, &cache.with_file_name("stems")),
                paths: Paths { data, cache },
            });
            sampler::activate(app.handle());
            scratch::tell(app.handle());
            scratch_bank::tell(app.handle());
            control::midi::start(app.handle().clone());
            control::hid::start(app.handle().clone());
            control::clock::start(app.handle().clone());
            timecode::start(&app.state::<AppState>());
            control::osc::start(app.handle().clone());
            remote::apply(app.handle());
            requests::apply(app.handle());
            slides::settings_changed(app.handle());

            // Pick up files added or removed while the app was closed.
            commands::scan_in_background(app.handle().clone(), folders);
            // The sound of tracks analysed before transition picks.
            suggest::fill(app.handle().clone());
            // A newer version on GitHub.
            update::start(app.handle());

            // Publish engine state to the UI ~60 times a second.
            let handle = app.handle().clone();
            thread::Builder::new().name("status".into()).spawn(move || loop {
                let st = handle.state::<AppState>();
                let snapshot = st.engine.snapshot();
                let _ = handle.emit("engine-status", &snapshot);
                save_changed_cues(&handle, &st, &snapshot.decks);
                recorder::tick(&handle, &snapshot);
                broadcast::tick(&handle, &snapshot);
                remote::tick(&handle, &snapshot);
                lists::tick(&handle, &snapshot);
                automix::tick(&handle, &snapshot);
                karaoke::tick(&handle, &snapshot);
                schedule::tick(&handle, &snapshot);
                sampler_prep::tick(&handle, &snapshot);
                video::tick(&handle, &snapshot);
                slides::tick(&handle, &snapshot);
                requests::tick(&handle);
                control::tick(&handle, &snapshot);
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
            commands::clone_deck,
            commands::set_grid,
            commands::reset_grid,
            commands::deck_waveform,
            commands::deck_stem_wave,
            phrases::phrase_align,
            commands::library_get,
            commands::library_add_folder,
            commands::library_remove_folder,
            commands::library_rescan,
            commands::reveal_file,
            analyze::library_analyze,
            analyze::library_analyze_stop,
            lists::lists_get,
            lists::list_create,
            lists::list_rename,
            lists::filter_create,
            lists::filter_update,
            tags::tags_write,
            automix::automix_get,
            automix::automix_start,
            automix::automix_stop,
            automix::automix_skip,
            automix::automix_settings,
            automix::automix_add,
            automix::transition_get,
            automix::transition_set,
            mixplan::mix_pair,
            mixplan::mix_plans,
            karaoke::karaoke_get,
            karaoke::karaoke_add,
            karaoke::karaoke_edit,
            karaoke::karaoke_move,
            karaoke::karaoke_remove,
            karaoke::karaoke_clear,
            karaoke::karaoke_sing,
            karaoke::karaoke_skip,
            karaoke::karaoke_settings,
            control::control_key,
            control::control_keys_up,
            control::control_pad,
            control::control_ui_state,
            control::control_check,
            control::control_docs,
            control::controls_get,
            control::keymap_set,
            control::keymap_reset,
            control::user_pads_set,
            control::midi_devices,
            control::midi_maps_get,
            control::midi_maps_set,
            control::midi_learn,
            control::midi_watch,
            control::ready::controllers_ready,
            control::ready::controller_ready_set,
            control::ready::controller_turn,
            control::ready::controller_adopt,
            control::ready::controller_import,
            control::ready::controller_remove,
            control::ready::controller_export,
            control::hid::hid_get,
            control::hid::hid_set,
            control::hid::hid_learn,
            control::hid::hid_watch,
            control::tosc::osc_layout_save,
            control::sync_get,
            control::sync_set,
            control::clock_start,
            timecode::timecode_devices,
            timecode::timecode_status,
            timecode::timecode_apply,
            timecode::timecode_calibrate,
            timecode::timecode_mode,
            timecode::timecode_learn,
            timecode::timecode_signal_save,
            sandbox::sandbox_set,
            sandbox::sandbox_settings,
            sandbox::set_sandbox_settings,
            scratch::scratch_get,
            scratch::scratch_set,
            scratch::scratch_save,
            scratch::scratch_delete,
            scratch::scratch_pad,
            scratch::scratch_stop,
            scratch::scratch_try,
            scratch_bank::scratch_banks_get,
            scratch_bank::scratch_banks_set,
            scratch_bank::scratch_bank_load,
            scratch_bank::scratch_bank_back,
            import::import_sources,
            import::import_preview,
            import::import_library,
            tags::poi_get,
            tags::poi_set,
            tags::track_waveform,
            lists::list_delete,
            lists::list_paths,
            lists::list_add,
            lists::list_remove,
            lists::list_move,
            lists::list_clear,
            lists::list_shuffle,
            lists::list_remove_played,
            lists::list_save_as,
            lists::list_export,
            lists::history_days,
            lists::history_day,
            sampler::sampler_get,
            sampler::sampler_route,
            sampler::sampler_link_bank,
            sampler::sampler_peaks,
            sampler::sampler_select_bank,
            sampler::sampler_add_bank,
            sampler::sampler_rename_bank,
            sampler::sampler_remove_bank,
            sampler::sampler_assign,
            sampler::sampler_record,
            sampler::sampler_clear,
            sampler::sampler_pad_settings,
            sampler::sampler_detect_key,
            sampler::sampler_action,
            presets::fx_presets,
            presets::set_fx_presets,
            look::look_get,
            look::look_set,
            look::theme_save,
            look::theme_delete,
            look::theme_import,
            look::theme_export,
            recorder::record_start,
            broadcast::broadcast_start,
            broadcast::broadcast_stop,
            broadcast::broadcast_settings,
            broadcast::set_broadcast_settings,
            remote::remote_get,
            remote::remote_set,
            remote::remote_new_key,
            remote::remote_decks,
            requests::requests_get,
            requests::requests_set,
            requests::requests_seen,
            requests::requests_reply,
            requests::requests_remove,
            requests::requests_block,
            requests::requests_clear,
            requests::requests_automix,
            requests::requests_screen,
            stems::stems_get,
            stems::stems_set_mode,
            stems::stems_split,
            neural::neural_get,
            neural::neural_set,
            neural::neural_download,
            neural::neural_cancel,
            neural::neural_add_files,
            neural::neural_remove,
            neural::neural_prepare,
            neural::neural_prepare_stop,
            neural::neural_clear_cache,
            video::video_get,
            video::video_set,
            video::video_window,
            slides::video_slides,
            lyrics::lyrics_get,
            lyrics::lyrics_save,
            suggest::suggest_tracks,
            tracklinks::track_links,
            tracklinks::track_link,
            tracklinks::track_unlink,
            censor::censor_get,
            censor::censor_set,
            update::update_get,
            update::update_check,
            update::update_install,
            update::update_settings,
            schedule::schedule_get,
            schedule::schedule_set,
            schedule::schedule_run,
            schedule::schedule_fire,
            schedule::schedule_save,
            schedule::schedule_open,
            schedule::schedule_delete,
            schedule::schedule_clear,
            announce::announce_get,
            announce::announce_voices,
            announce::announce_set,
            announce::announce_play,
            announce::announce_stop,
            announce::announce_to_pad,
            clean::clean_get,
            clean::clean_save,
            clean::clean_export,
            overlay::overlays_get,
            overlay::overlays_save,
            overlay::overlay_media,
            online::suggest_online,
            online::open_link,
            online::download_tools,
            online::download_folder,
            online::download_track,
            online::download_url,
            online::download_cancel,
            video::video_fullscreen,
            video::video_mix,
            video::video_transition,
            video::video_log,
            video::deck_cover,
            video::deck_cdg,
            avout::video_out_get,
            avout::video_out_set,
            avout::video_out_start,
            avout::video_out_stop,
            avout::video_out_clock,
            avout::video_out_push,
            avout::video_out_fail,
            recorder::record_stop,
            recorder::record_settings,
            recorder::set_record_settings,
            podcast::podcast_get,
            podcast::podcast_set,
            podcast::podcast_cover,
            podcast::podcast_cover_image,
            podcast::podcast_draft,
            podcast::podcast_add,
            podcast::podcast_cancel,
            podcast::podcast_edit,
            podcast::podcast_remove,
        ])
        .on_permission_request(|w, kind| video::may(kind, w.try_state::<AppState>().as_deref()))
        .on_window_event(|w, e| {
            if w.label() == "main" && matches!(e, tauri::WindowEvent::Destroyed) {
                video::main_closed(w.app_handle());
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building DJ Mode")
        .run(|app, event| {
            // Close a recording properly on quit, and end a stream.
            if let tauri::RunEvent::Exit = event {
                neural::shutdown(app);
                avout::shutdown(app);
                recorder::shutdown(app);
                broadcast::shutdown(app);
                remote::shutdown(app);
                requests::shutdown(app);
                control::shutdown(app);
            }
        });
}

#[cfg(test)]
mod tests {
    /// Releases are signed with the hardened runtime: there macOS refuses a
    /// device without asking, unless the bundle has both its entitlement
    /// and the words for the question.
    #[test]
    fn the_mac_app_may_ask_for_the_microphone_and_the_camera() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(conf["bundle"]["macOS"]["entitlements"], "Entitlements.plist");
        let read = |b: &[u8]| plist::from_bytes::<plist::Dictionary>(b).unwrap();
        let (may, info) = (read(include_bytes!("../Entitlements.plist")), read(include_bytes!("../Info.plist")));
        for (device, words) in [("audio-input", "NSMicrophoneUsageDescription"), ("camera", "NSCameraUsageDescription")] {
            assert_eq!(may.get(&format!("com.apple.security.device.{device}")).and_then(|v| v.as_boolean()), Some(true), "{device}");
            assert!(info.get(words).and_then(|v| v.as_string()).is_some_and(|s| s.contains(|c| matches!(c, 'а'..='я'))), "{words}: in the language of the app");
        }
    }
}
