//! Commands the web UI invokes, and the events it receives.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;

use dj_engine::analysis::{analyze, Analysis, Waveform};
use dj_engine::decode::{self, DecodeError};
use dj_engine::meta::{read_meta, TrackMeta};
use dj_engine::{
    AudioConfig, Beatgrid, ColorFx, CrossfaderCurve, CuePoint, CueSet, DeckCmd, DeckSnapshot, DeviceInfo, Engine, FxKind, MixerCmd, StreamInfo, Track, XfAssign,
};
use serde::{Deserialize, Serialize};
use tauri::ipc::Response;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::scratch_bank::{self, LoadPoint, Stash};
use crate::{cache, cues, library, settings, AppState, DeckSlot, UI_DECKS};

pub(crate) type CmdResult<T> = Result<T, String>;

pub(crate) fn check_deck(deck: usize) -> CmdResult<()> {
    if deck < UI_DECKS {
        Ok(())
    } else {
        Err(format!("no deck {deck}"))
    }
}

/// The deck's name on the screen.
pub(crate) fn letter(deck: usize) -> char {
    (b'A' + deck as u8) as char
}

/// The command queue is full: the audio thread is not running.
pub(crate) const NO_ANSWER: &str = "Дека не отвечает — проверьте звуковую карту в настройках";

/// The deck the audience hears in the sandbox keeps its track.
fn not_heard_in_sandbox(state: &AppState, deck: usize) -> CmdResult<()> {
    if crate::sandbox::deck(state) == Some(deck) {
        let n = letter(deck);
        return Err(format!("Дека {n} сейчас звучит в зале (Sandbox) — загрузите на другую деку или выйдите из Sandbox"));
    }
    Ok(())
}

// ---------------------------------------------------------------- audio --

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStatus {
    config: AudioConfig,
    stream: Option<StreamInfo>,
}

#[tauri::command]
pub fn audio_devices() -> Vec<DeviceInfo> {
    Engine::devices()
}

#[tauri::command]
pub fn audio_status(state: State<AppState>) -> AudioStatus {
    AudioStatus {
        config: state.settings.lock().unwrap().audio.clone(),
        stream: state.engine.stream_info(),
    }
}

#[tauri::command]
pub fn audio_apply(state: State<AppState>, config: AudioConfig) -> CmdResult<StreamInfo> {
    let info = state.engine.open(&config).map_err(|e| e.to_string())?;
    let mut s = state.settings.lock().unwrap();
    s.audio = config;
    settings::save(&state.paths.data, &s);
    Ok(info)
}

// ---------------------------------------------------------------- decks --

/// Deck actions as the UI sends them: `{ type: "seek", value: 12.5 }`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum DeckAction {
    Play,
    Pause,
    TogglePlay,
    Stop,
    CueDown,
    CueUp,
    Seek(f64),
    SetTempo(f64),
    SetBend(f64),
    SetSync(bool),
    SetQuantize(bool),
    SetKeyLock(bool),
    SetKeyShift(f64),
    HotCue(usize),
    HotCueRelease(usize),
    HotCueDelete(usize),
    AutoLoop(f64),
    LoopIn,
    LoopOut,
    LoopExit,
    Reloop,
    LoopHalve,
    LoopDouble,
    LoopRoll(f64),
    LoopRollEnd,
    Slice { index: usize, beats: f64 },
    CueLoop { index: usize, beats: f64, hold: bool },
    SavedLoop(usize),
    SavedLoopJump(usize),
    SavedLoopDelete(usize),
    BeatJump(f64),
    SetSlip(bool),
    SetMetronome(bool),
    SetFx { slot: usize, kind: Option<FxKind> },
    SetFxOn { slot: usize, on: bool },
    SetFxParam { slot: usize, index: usize, value: f32 },
    ScratchTouch(bool),
    ScratchMove(f64),
    SetNoReverse(bool),
    SetBeatHold(bool),
    SetVolume(f32),
    SetGainDb(f32),
    SetEq { band: usize, value: f32 },
    SetFilter(f32),
    SetColorFx(ColorFx),
    SetFilterResonance(f32),
    SetPfl(bool),
    SetXfAssign(XfAssign),
    /// Stem levels 0…1: vocal, melody, bass, kick, hi-hat.
    SetStemGains([f32; dj_engine::stems::STEMS]),
}

impl From<DeckAction> for DeckCmd {
    fn from(a: DeckAction) -> Self {
        use DeckAction as A;
        match a {
            A::Play => DeckCmd::Play,
            A::Pause => DeckCmd::Pause,
            A::TogglePlay => DeckCmd::TogglePlay,
            A::Stop => DeckCmd::Stop,
            A::CueDown => DeckCmd::CueDown,
            A::CueUp => DeckCmd::CueUp,
            A::Seek(t) => DeckCmd::Seek(t),
            A::SetTempo(t) => DeckCmd::SetTempo(t),
            A::SetBend(b) => DeckCmd::SetBend(b),
            A::SetSync(on) => DeckCmd::SetSync(on),
            A::SetKeyLock(on) => DeckCmd::SetKeyLock(on),
            A::SetKeyShift(st) => DeckCmd::SetKeyShift(st),
            A::SetQuantize(on) => DeckCmd::SetQuantize(on),
            A::HotCue(i) => DeckCmd::HotCue(i),
            A::HotCueRelease(i) => DeckCmd::HotCueRelease(i),
            A::HotCueDelete(i) => DeckCmd::HotCueDelete(i),
            A::AutoLoop(b) => DeckCmd::AutoLoop(b),
            A::LoopIn => DeckCmd::LoopIn,
            A::LoopOut => DeckCmd::LoopOut,
            A::LoopExit => DeckCmd::LoopExit,
            A::Reloop => DeckCmd::Reloop,
            A::LoopHalve => DeckCmd::LoopHalve,
            A::LoopDouble => DeckCmd::LoopDouble,
            A::LoopRoll(b) => DeckCmd::LoopRoll(b),
            A::LoopRollEnd => DeckCmd::LoopRollEnd,
            A::Slice { index, beats } => DeckCmd::Slice(index, beats),
            A::CueLoop { index, beats, hold } => DeckCmd::CueLoop { index, beats, hold },
            A::SavedLoop(i) => DeckCmd::SavedLoop(i),
            A::SavedLoopJump(i) => DeckCmd::SavedLoopJump(i),
            A::SavedLoopDelete(i) => DeckCmd::SavedLoopDelete(i),
            A::BeatJump(b) => DeckCmd::BeatJump(b),
            A::SetSlip(on) => DeckCmd::SetSlip(on),
            A::SetMetronome(on) => DeckCmd::SetMetronome(on),
            A::SetFx { slot, kind } => DeckCmd::SetFx { slot, kind },
            A::SetFxOn { slot, on } => DeckCmd::SetFxOn { slot, on },
            A::SetFxParam { slot, index, value } => DeckCmd::SetFxParam { slot, index, value },
            A::ScratchTouch(on) => DeckCmd::ScratchTouch(on),
            A::ScratchMove(s) => DeckCmd::ScratchMove(s),
            A::SetNoReverse(on) => DeckCmd::SetNoReverse(on),
            A::SetBeatHold(on) => DeckCmd::SetBeatHold(on),
            A::SetVolume(v) => DeckCmd::SetVolume(v),
            A::SetGainDb(g) => DeckCmd::SetGainDb(g),
            A::SetEq { band, value } => DeckCmd::SetEq(band, value),
            A::SetFilter(f) => DeckCmd::SetFilter(f),
            A::SetColorFx(c) => DeckCmd::SetColorFx(c),
            A::SetFilterResonance(r) => DeckCmd::SetFilterResonance(r),
            A::SetPfl(on) => DeckCmd::SetPfl(on),
            A::SetXfAssign(x) => DeckCmd::SetXfAssign(x),
            A::SetStemGains(g) => DeckCmd::SetStemGains(g),
        }
    }
}

#[tauri::command]
pub fn deck_action(app: AppHandle, state: State<AppState>, deck: usize, action: DeckAction) -> CmdResult<()> {
    if matches!(action, DeckAction::SetStemGains(_)) {
        crate::stems::wanted(&app, deck);
    }
    send_deck(&state, deck, action)
}

/// Send a deck action to the engine (from the window or a script).
pub(crate) fn send_deck(state: &AppState, deck: usize, action: DeckAction) -> CmdResult<()> {
    check_deck(deck)?;
    state.control.lock().unwrap().world.mirror.note_deck(deck, &action);
    let edits_cues = matches!(
        action,
        DeckAction::CueDown
            | DeckAction::HotCue(_)
            | DeckAction::HotCueDelete(_)
            | DeckAction::CueLoop { .. }
            | DeckAction::SavedLoop(_)
            | DeckAction::SavedLoopDelete(_)
    );
    if edits_cues {
        state.decks.lock().unwrap()[deck].cues_dirty = Some(std::time::Instant::now());
    }
    if state.engine.deck(deck, action.into()) {
        Ok(())
    } else {
        Err("audio engine is busy".into())
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum MixerAction {
    Crossfader(f32),
    CrossfaderCurve(CrossfaderCurve),
    MasterVolume(f32),
    HeadphoneVolume(f32),
    HeadphoneMix(f32),
    MasterFx { slot: usize, kind: Option<FxKind> },
    MasterFxOn { slot: usize, on: bool },
    MasterFxParam { slot: usize, index: usize, value: f32 },
    MixFx(Option<ColorFx>),
}

#[tauri::command]
pub fn mixer_action(state: State<AppState>, action: MixerAction) {
    send_mixer(&state, action);
}

pub(crate) fn send_mixer(state: &AppState, action: MixerAction) {
    state.control.lock().unwrap().world.mirror.note_mixer(&action);
    let cmd = match action {
        MixerAction::Crossfader(x) => MixerCmd::Crossfader(x),
        MixerAction::CrossfaderCurve(c) => MixerCmd::CrossfaderCurve(c),
        MixerAction::MasterVolume(v) => MixerCmd::MasterVolume(v),
        MixerAction::HeadphoneVolume(v) => MixerCmd::HeadphoneVolume(v),
        MixerAction::HeadphoneMix(v) => MixerCmd::HeadphoneMix(v),
        MixerAction::MasterFx { slot, kind } => MixerCmd::MasterFx { slot, kind },
        MixerAction::MasterFxOn { slot, on } => MixerCmd::MasterFxOn { slot, on },
        MixerAction::MasterFxParam { slot, index, value } => MixerCmd::MasterFxParam { slot, index, value },
        MixerAction::MixFx(kind) => MixerCmd::MixFx(kind),
    };
    state.engine.mixer(cmd);
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckLoaded {
    deck: usize,
    track_id: u64,
    meta: TrackMeta,
    duration: f64,
    /// Names and colours of its hot cues, by pad.
    hot_labels: Vec<cues::Label>,
}

/// The names and colours of the hot cues on a deck changed.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckLabels {
    pub deck: usize,
    pub track_id: u64,
    pub labels: Vec<cues::Label>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckAnalyzed {
    deck: usize,
    track_id: u64,
    bpm: Option<f64>,
    first_beat: Option<f64>,
    /// A floating grid's anchors: `[beat, seconds]`.
    anchors: Vec<[f64; 2]>,
    /// The grid was set by hand rather than detected.
    grid_edited: bool,
    key: Option<String>,
    camelot: Option<String>,
    waveform_rate: f64,
    loudness_db: f32,
    /// Bars, phrases and parts, in seconds.
    structure: Option<crate::phrases::StructureView>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckError {
    deck: usize,
    path: String,
    message: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckLoading {
    deck: usize,
    meta: TrackMeta,
}

/// Why a file does not open, for the screen: a film whose sound is of a kind
/// not decoded here is not a broken file, and says so in Russian.
pub(crate) fn decode_error(e: &DecodeError) -> String {
    match e {
        DecodeError::Codec(name) => format!("Звук в этом файле — {name}, его программа не читает"),
        e => e.to_string(),
    }
}

/// Decode and analyse in the background. Events, in order:
/// `deck-loading`, `deck-loaded` (playable), `deck-analyzed` (grid, key,
/// waveform ready), or `deck-error`.
#[tauri::command]
pub fn load_track(app: AppHandle, deck: usize, path: String) -> CmdResult<()> {
    start_load(&app, deck, path)
}

/// Start loading `path` on `deck` (see `load_track`).
pub(crate) fn start_load(app: &AppHandle, deck: usize, path: String) -> CmdResult<()> {
    load_on(app, deck, path, How::default())
}

/// How a file goes on a deck.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct How {
    /// Where the deck stands then (else: as the track is left).
    pub at: Option<LoadPoint>,
    /// Cue points in place of the stored ones.
    pub cues: Option<CueSet>,
    /// Play at once.
    pub play: bool,
    /// A sample from this pad (bank, pad) of the scratch banks: the DJ's own
    /// track is put aside for it, and CUE goes to its load point.
    pub sample: Option<(usize, usize)>,
}

/// A file open for a deck.
pub(crate) struct Opened {
    pub generation: u64,
    pub track: Arc<Track>,
    pub meta: TrackMeta,
    pub file_key: Option<String>,
    pub cues: Option<CueSet>,
    pub hot_labels: Vec<cues::Label>,
}

/// What was there before a load.
#[derive(Default)]
pub(crate) struct Left {
    /// Cue points of the track put aside, still to be saved.
    pub unsaved: Option<(PathBuf, CueSet)>,
    /// A track put aside that will not come back (freed without the locks).
    pub gone: Option<Stash>,
    /// The scratch banks look different now.
    pub banks_changed: bool,
}

/// The file takes the deck: in the engine and in what the app knows, under
/// one lock, so a copy or a way back in between finds one track in both.
/// `before`: the deck as the engine last had it, for a sample. An error: it
/// may not, and nothing changed.
pub(crate) fn take_deck(e: &Engine, deck: usize, slot: &mut DeckSlot, bank: &mut scratch_bank::State, new: Opened, how: &How, before: Option<&DeckSnapshot>) -> CmdResult<Left> {
    if how.sample.is_some() {
        scratch_bank::still_free(deck, slot, before)?;
    }
    let track_id = new.track.id;
    // (A track put aside keeps the parts it has.)
    crate::stems::stop(slot);
    let mut left = Left { banks_changed: how.sample.is_some() || slot.sample.is_some(), ..Left::default() };
    let wanted = slot.wanted;
    if how.sample.is_some() {
        left.unsaved = bank.put_aside(deck, slot, before, track_id);
    } else {
        left.gone = bank.stash[deck].take();
        left.banks_changed |= left.gone.is_some();
    }
    e.deck(deck, DeckCmd::Load(new.track.clone()));
    if let Some(c) = &new.cues {
        e.restore_cues(deck, track_id, c);
    }
    if let Some(t) = how.at.map(|at| at.secs(new.cues.as_ref())) {
        // (A parked deck moves with its cue point.)
        e.deck(deck, if how.sample.is_some() { DeckCmd::RestoreCue { track_id, point: CuePoint::Cue(t) } } else { DeckCmd::Seek(t) });
    }
    if how.play {
        e.deck(deck, DeckCmd::Play);
    }
    *slot = DeckSlot {
        generation: new.generation,
        wanted,
        track_id,
        track: Some(new.track),
        meta: Some(new.meta),
        file_key: new.file_key,
        hot_labels: new.hot_labels,
        sample: how.sample,
        ..DeckSlot::default()
    };
    Ok(left)
}

/// The loading itself, for every way a file gets on a deck.
pub(crate) fn load_on(app: &AppHandle, deck: usize, path: String, how: How) -> CmdResult<()> {
    check_deck(deck)?;
    let state = app.state::<AppState>();
    not_heard_in_sandbox(&state, deck)?;
    let generation = state.generation.fetch_add(1, Ordering::Relaxed) + 1;
    let sample = how.sample.is_some();
    {
        let mut decks = state.decks.lock().unwrap();
        decks[deck].wanted = generation;
        // A sample that does not open leaves the deck as it was, so until
        // then its track goes on being read, analysed and split.
        if !sample {
            decks[deck].generation = generation;
            decks[deck].failed = None;
            crate::stems::cancel(&mut decks[deck]);
        }
    }
    let app = app.clone();

    thread::Builder::new()
        .name(format!("load-deck-{deck}"))
        .spawn(move || {
            let st = app.state::<AppState>();
            // Whether the deck is this load's: a sample's once it is on it.
            let taken = Cell::new(!sample);
            let ours = |s: &DeckSlot| if taken.get() { s.generation == generation } else { s.wanted == generation };
            let current = || ours(&st.decks.lock().unwrap()[deck]);
            let p = PathBuf::from(&path);
            let meta = read_meta(&p);
            if !sample {
                let _ = app.emit("deck-loading", DeckLoading { deck, meta: meta.clone() });
            }

            // Playable as soon as its first moments are decoded.
            let key = cache::key(&p);
            let loading = match decode::open(&p, &|| !current()) {
                Ok(l) => l,
                // Another track was loaded meanwhile; nothing to report.
                Err(DecodeError::Cancelled) => return,
                Err(e) if sample => {
                    crate::control::note(&app, format!("Не удалось открыть файл: {}", decode_error(&e)));
                    return;
                }
                Err(e) => {
                    st.decks.lock().unwrap()[deck].failed = Some(path.clone());
                    let _ = app.emit("deck-error", DeckError { deck, path, message: decode_error(&e) });
                    return;
                }
            };
            // (The same before and after: this is the file that was opened.)
            let file_key = key.filter(|k| cache::key(&p).as_ref() == Some(k));
            let track = loading.track().clone();
            let track_id = track.id;
            let duration = track.duration();
            let hot_labels = cues::load_labels(&st.paths.data, &p);
            let new = Opened {
                generation,
                track: track.clone(),
                meta: meta.clone(),
                file_key,
                cues: how.cues.or_else(|| cues::load(&st.paths.data, &p)),
                hot_labels: hot_labels.clone(),
            };
            let taking = {
                let mut decks = st.decks.lock().unwrap();
                if !ours(&decks[deck]) {
                    return;
                }
                // As late as can be: the file may have been long in opening.
                let before = if sample { st.engine.snapshot().decks.into_iter().nth(deck) } else { None };
                let mut bank = st.scratch_bank.lock().unwrap();
                take_deck(&st.engine, deck, &mut decks[deck], &mut bank, new, &how, before.as_ref())
            };
            let left = match taking {
                Ok(l) => l,
                Err(why) => {
                    crate::control::note(&app, why);
                    return;
                }
            };
            taken.set(true);
            drop(left.gone);
            if let Some((file, c)) = left.unsaved {
                if let Some(labels) = cues::save(&st.paths.data, &file, &c) {
                    st.scratch_bank.lock().unwrap().relabel(deck, &file, labels);
                }
            }
            if sample {
                st.scratch_bank.lock().unwrap().saved(deck, &st.paths.data);
            }
            let loaded_path = meta.path.clone();
            crate::video::track_loaded(&app, deck, track_id, &p, &meta.title, &meta.artist);
            if sample {
                let _ = app.emit("deck-loading", DeckLoading { deck, meta: meta.clone() });
            }
            let _ = app.emit("deck-loaded", DeckLoaded { deck, track_id, meta, duration, hot_labels });
            if left.banks_changed {
                scratch_bank::tell(&app);
            }
            if !sample {
                crate::sampler::track_loaded(&app, &loaded_path);
            }

            // A track analysed before gets its grid and waveform right away,
            // while the rest of it decodes.
            let cached = cache::load_current(&st.paths.cache, &p);
            if let Some((analysis, waveform)) = &cached {
                if !analyzed(&app, deck, generation, track_id, &p, &path, analysis.clone(), waveform.clone()) {
                    return;
                }
            }
            match loading.finish(&|| !current()) {
                Ok(()) => {}
                Err(DecodeError::Cancelled) => return,
                Err(e) => log::warn!("deck {deck}: decoding stopped: {e}"),
            }
            if track.is_streamed() {
                log::info!("deck {deck}: {:.0} min track plays from disk", track.duration() / 60.0);
            }
            if cached.is_none() {
                let (analysis, waveform) = analyze(&track);
                cache::store(&st.paths.cache, &p, &analysis, &waveform);
                drop(track);
                if !analyzed(&app, deck, generation, track_id, &p, &path, analysis, waveform) {
                    return;
                }
            }

            if !sample {
                crate::stems::track_loaded(&app, deck, generation);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The cue point of a track that has none of its own: the first audible beat.
pub(crate) fn first_cue(grid: Option<Beatgrid>, first_sound: f64) -> f64 {
    match grid {
        Some(g) => {
            let t = g.nearest_beat(first_sound);
            if t < 0.0 { t + g.beat_len() } else { t }
        }
        None => first_sound,
    }
}

/// Give the deck its grid, key and waveform (and the browser its BPM and
/// key). False if another track was loaded meanwhile.
#[allow(clippy::too_many_arguments)]
fn analyzed(app: &AppHandle, deck: usize, generation: u64, track_id: u64, p: &Path, path: &str, analysis: Analysis, waveform: Waveform) -> bool {
    let st = app.state::<AppState>();
    let sample = {
        let decks = st.decks.lock().unwrap();
        if decks[deck].generation != generation {
            return false;
        }
        decks[deck].sample.is_some()
    };

    // A grid set by hand wins over the detected one and keeps its bars; a
    // detected one is renumbered so that beat 0 opens a bar. Going back to
    // the detected grid goes back to it renumbered.
    let edited = cues::load_grid(&st.paths.data, p);
    let detected = crate::phrases::settle(None, &analysis, &waveform);
    let settled = if edited.is_some() { crate::phrases::settle(edited, &analysis, &waveform) } else { detected.clone() };
    let grid = settled.grid;

    // (A sample has its load point.)
    let auto_cue = (!sample).then(|| first_cue(grid, analysis.first_sound));
    crate::suggest::remember(&st, path, &analysis, &waveform);
    let secs = waveform.secs();
    let slot = {
        let mut decks = st.decks.lock().unwrap();
        let slot = &mut decks[deck];
        if slot.generation != generation {
            return false;
        }
        st.engine.deck(deck, DeckCmd::SetBeatgrid { track_id, grid: grid.map(Box::new), auto_cue });
        slot.analysis = Some(Analysis { grid: detected.grid, ..analysis });
        slot.grid = grid;
        slot.waveform = Some(Arc::new(waveform));
        slot.structure = settled.structure;
        slot.clone()
    };
    let Some(event) = analyzed_event(&st, deck, &slot, p, edited.is_some()) else { return true };
    let (key, camelot) = (event.key.clone(), event.camelot.clone());
    let _ = app.emit("deck-analyzed", event);

    // Keep the browser's BPM / key columns in step (and the length, if the
    // file does not say it).
    let bpm = grid.map(|g| g.bpm);
    if let Some(t) = st.db.set_analysis(path, secs, bpm, key, camelot) {
        let _ = app.emit("library-track-updated", t);
    }
    true
}

/// What the window hears of the analysed track in `slot`, the file at `p`.
fn analyzed_event(st: &AppState, deck: usize, slot: &DeckSlot, p: &Path, grid_edited: bool) -> Option<DeckAnalyzed> {
    let (analysis, waveform) = (slot.analysis.as_ref()?, slot.waveform.as_ref()?);
    let (key, camelot) = crate::library::track_key(&st.paths.data, p, analysis);
    Some(DeckAnalyzed {
        deck,
        track_id: slot.track_id,
        bpm: slot.grid.map(|g| g.bpm),
        first_beat: slot.grid.map(|g| g.first_beat),
        anchors: cues::anchor_pairs(slot.grid),
        grid_edited,
        key,
        camelot,
        waveform_rate: waveform.rate,
        loudness_db: analysis.loudness_db,
        structure: crate::phrases::view_if(slot.grid, slot.structure.as_deref()),
    })
}

/// Tell the window all of a track that came on the deck without a load.
fn tell_deck(app: &AppHandle, st: &AppState, deck: usize, slot: &DeckSlot) {
    let (Some(meta), Some(track)) = (&slot.meta, &slot.track) else { return };
    let p = Path::new(&meta.path);
    let _ = app.emit("deck-loading", DeckLoading { deck, meta: meta.clone() });
    let _ = app.emit("deck-loaded", DeckLoaded { deck, track_id: slot.track_id, meta: meta.clone(), duration: track.duration(), hot_labels: slot.hot_labels.clone() });
    if let Some(e) = analyzed_event(st, deck, slot, p, cues::load_grid(&st.paths.data, p).is_some()) {
        let _ = app.emit("deck-analyzed", e);
    }
}

/// The engine and the slot have a track they did not have to load (a copy,
/// or one that was put aside): the rest that goes with it.
pub(crate) fn follow_up(app: &AppHandle, deck: usize, generation: u64) -> CmdResult<()> {
    let app = app.clone();
    thread::Builder::new()
        .name(format!("load-deck-{deck}"))
        .spawn(move || {
            let st = app.state::<AppState>();
            let slot = st.decks.lock().unwrap()[deck].clone();
            if slot.generation != generation {
                return;
            }
            tell_deck(&app, &st, deck, &slot);
            scratch_bank::tell(&app);
            if let Some(m) = &slot.meta {
                crate::video::track_loaded(&app, deck, slot.track_id, Path::new(&m.path), &m.title, &m.artist);
            }
            // (It may take a minute to split.)
            drop(slot);
            crate::stems::track_came(&app, deck, generation);
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Put the track of deck `from` on deck `to` too: the same place, the same
/// tempo, in sync.
#[tauri::command]
pub fn clone_deck(app: AppHandle, from: usize, to: usize) -> CmdResult<()> {
    check_deck(from)?;
    check_deck(to)?;
    if from == to {
        return Err("Копия — с другой деки".into());
    }
    let st = app.state::<AppState>();
    scratch_bank::may_take(&st, to, true)?;
    let generation = st.generation.fetch_add(1, Ordering::Relaxed) + 1;
    let gone = {
        let mut decks = st.decks.lock().unwrap();
        let mut bank = st.scratch_bank.lock().unwrap();
        copy_deck(&st.engine, &mut decks, &mut bank, from, to, generation)?
    };
    drop(gone);
    follow_up(&app, to, generation)
}

/// The copy itself. Returns the track put aside on `to`: it is given up.
pub(crate) fn copy_deck(e: &Engine, decks: &mut [DeckSlot], bank: &mut scratch_bank::State, from: usize, to: usize, generation: u64) -> CmdResult<Option<Stash>> {
    let track = decks[from].track.as_ref().ok_or_else(|| format!("На деке {} нет трека", letter(from)))?;
    // It is read and analysed for its own deck: with another load there the
    // copy would be left with half a track.
    if !track.is_complete() || decks[from].analysis.is_none() {
        return Err(format!("Дека {} ещё загружается", letter(from)));
    }
    if !e.clone_deck(from, to) {
        return Err(NO_ANSWER.into());
    }
    crate::stems::cancel(&mut decks[to]);
    // All of the slot that belongs to the track, and nothing that was about
    // to happen to the deck.
    decks[to] = DeckSlot { generation, wanted: generation, sample: None, cues_dirty: None, failed: None, stems_job: None, ..decks[from].clone() };
    Ok(bank.stash[to].take())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckGrid {
    deck: usize,
    track_id: u64,
    bpm: Option<f64>,
    first_beat: Option<f64>,
    anchors: Vec<[f64; 2]>,
    grid_edited: bool,
    structure: Option<crate::phrases::StructureView>,
}

/// Put `grid` on the deck (if it still holds `track_id`), remember it for the
/// track (`edited`) or forget the hand-set one, and tell the UI.
pub(crate) fn apply_grid(app: &AppHandle, st: &AppState, deck: usize, track_id: u64, grid: Option<Beatgrid>, edited: bool) -> CmdResult<()> {
    let other = || "На деке уже другой трек".to_string();
    let (path, first_sound, waveform) = {
        let decks = st.decks.lock().unwrap();
        let slot = &decks[deck];
        if slot.track_id != track_id {
            return Err(other());
        }
        let path = slot.meta.as_ref().map(|m| m.path.clone()).ok_or("Трек ещё загружается")?;
        (path, slot.analysis.as_ref().map(|a| a.first_sound), slot.waveform.clone())
    };
    // Worked out without the decks held. A grid set by hand and our settled
    // one both have their bars right already.
    let structure = match (grid, first_sound, waveform) {
        (Some(g), Some(t), Some(w)) => dj_engine::analysis::structure::analyse(&g, &w, t, true).map(|(_, s)| Arc::new(s)),
        _ => None,
    };
    {
        // Grid and structure change together, so Automix never plans on a
        // mix of the two.
        let mut decks = st.decks.lock().unwrap();
        let slot = &mut decks[deck];
        if slot.track_id != track_id {
            return Err(other());
        }
        slot.grid = grid;
        slot.structure = structure.clone();
    }
    st.engine.deck(deck, DeckCmd::SetBeatgrid { track_id, grid: grid.map(Box::new), auto_cue: None });
    cues::save_grid(&st.paths.data, Path::new(&path), if edited { grid } else { None });
    let _ = app.emit("deck-grid", DeckGrid {
        deck,
        track_id,
        bpm: grid.map(|g| g.bpm),
        first_beat: grid.map(|g| g.first_beat),
        anchors: cues::anchor_pairs(grid),
        grid_edited: edited,
        structure: crate::phrases::view_if(grid, structure.as_deref()),
    });

    // Keep the browser's BPM column in step.
    if let Some(t) = grid.and_then(|g| st.db.set_bpm(&path, g.bpm)) {
        let _ = app.emit("library-track-updated", t);
    }
    Ok(())
}

/// Correct the beat grid of the track on `deck` by hand. Remembered for the
/// track and used instead of the detected grid from then on.
/// `anchors` (`[beat, seconds]`, two or more) make it a floating grid.
#[tauri::command]
pub fn set_grid(app: AppHandle, state: State<AppState>, deck: usize, track_id: u64, bpm: f64, first_beat: f64, anchors: Option<Vec<[f64; 2]>>) -> CmdResult<()> {
    check_deck(deck)?;
    let grid = match anchors.filter(|a| a.len() >= 2) {
        Some(a) => Beatgrid::floating(bpm, &cues::pins(&a))
            .ok_or(format!("Якоря сетки: не больше {}, по порядку долей и времени", dj_engine::track::MAX_ANCHORS))?,
        None => Beatgrid::new(bpm, first_beat),
    };
    if !cues::valid_grid(grid) {
        return Err(format!("BPM должен быть от {} до {}", cues::BPM_RANGE.start(), cues::BPM_RANGE.end()));
    }
    apply_grid(&app, &state, deck, track_id, Some(grid), true)
}

/// Go back to the detected beat grid.
#[tauri::command]
pub fn reset_grid(app: AppHandle, state: State<AppState>, deck: usize, track_id: u64) -> CmdResult<()> {
    check_deck(deck)?;
    let detected = state.decks.lock().unwrap()[deck].analysis.as_ref().and_then(|a| a.grid);
    apply_grid(&app, &state, deck, track_id, detected, false)
}

#[tauri::command]
pub fn eject(app: AppHandle, state: State<AppState>, deck: usize) -> CmdResult<()> {
    check_deck(deck)?;
    not_heard_in_sandbox(&state, deck)?;
    let mut decks = state.decks.lock().unwrap();
    crate::stems::cancel(&mut decks[deck]);
    let was_sample = decks[deck].sample.is_some();
    decks[deck] = DeckSlot { generation: decks[deck].generation + 1, ..Default::default() };
    state.engine.deck(deck, DeckCmd::Unload);
    let gone = state.scratch_bank.lock().unwrap().stash[deck].take();
    drop(decks);
    crate::video::deck_cleared(&app, deck);
    if was_sample || gone.is_some() {
        scratch_bank::tell(&app);
    }
    Ok(())
}

/// Waveform bytes (`[low, mid, high, peak]` per bin) for the deck's track.
#[tauri::command]
pub fn deck_waveform(state: State<AppState>, deck: usize, track_id: u64) -> CmdResult<Response> {
    check_deck(deck)?;
    let decks = state.decks.lock().unwrap();
    let slot = &decks[deck];
    match (&slot.waveform, slot.track_id == track_id) {
        (Some(w), true) => Ok(Response::new(w.data.clone())),
        _ => Err("waveform not ready".into()),
    }
}

/// Envelopes of the deck's stems: a byte for each part (vocal, melody,
/// bass, kick, hi-hat) per waveform bin.
#[tauri::command]
pub fn deck_stem_wave(state: State<AppState>, deck: usize, track_id: u64) -> CmdResult<Response> {
    check_deck(deck)?;
    let wave = state.decks.lock().unwrap()[deck].stem_bytes(track_id);
    wave.map(|w| Response::new(w.to_vec())).ok_or_else(|| "stems not ready".into())
}

// -------------------------------------------------------------- library --

#[tauri::command]
pub fn library_get(state: State<AppState>) -> library::Library {
    state.db.library()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanProgress {
    folder: String,
    found: usize,
    done: bool,
}

/// Rescan `folders` on a background thread. A folder that is missing (an
/// unplugged drive) is skipped, so its tracks stay in the library.
pub(crate) fn scan_in_background(app: AppHandle, folders: Vec<String>) {
    thread::spawn(move || {
        let st = app.state::<AppState>();
        for folder in folders {
            if !std::path::Path::new(&folder).is_dir() {
                log::warn!("library folder not found, keeping its tracks: {folder}");
                continue;
            }
            let files = library::find_audio_files(std::path::Path::new(&folder));
            let _ = app.emit(
                "library-scan",
                ScanProgress { folder: folder.clone(), found: files.len(), done: false },
            );
            let tracks = library::read_tracks(&files, &folder, &st.paths.cache, &st.paths.data);
            st.db.merge_folder(&folder, &tracks);
            let _ = app.emit("library-scan", ScanProgress { folder, found: files.len(), done: true });
            let _ = app.emit("library-changed", ());
        }
    });
}

#[tauri::command]
pub fn library_add_folder(app: AppHandle, state: State<AppState>, path: String) -> CmdResult<()> {
    if !std::path::Path::new(&path).is_dir() {
        return Err(format!("not a folder: {path}"));
    }
    state.db.add_folder(&path);
    scan_in_background(app, vec![path]);
    Ok(())
}

#[tauri::command]
pub fn library_remove_folder(state: State<AppState>, path: String) -> library::Library {
    state.db.remove_folder(&path);
    state.db.library()
}

#[tauri::command]
pub fn library_rescan(app: AppHandle, state: State<AppState>) {
    scan_in_background(app, state.db.folders());
}

/// Show a file in Finder / Explorer.
#[tauri::command]
pub fn reveal_file(path: String) -> CmdResult<()> {
    if !Path::new(&path).exists() {
        return Err("Файл не найден".into());
    }
    #[cfg(target_os = "macos")]
    let res = std::process::Command::new("open").arg("-R").arg(&path).spawn();
    #[cfg(target_os = "windows")]
    let res = std::process::Command::new("explorer").arg(format!("/select,{path}")).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let res = std::process::Command::new("xdg-open")
        .arg(Path::new(&path).parent().unwrap_or(Path::new("/")))
        .spawn();
    res.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_names_match_the_window() {
        let c: AudioConfig = serde_json::from_str(r#"{"device":"DJ-Card 4","routing":"externalMixer"}"#).unwrap();
        assert_eq!(c.routing, dj_engine::Routing::ExternalMixer);
        assert_eq!(c.routing.channels(), 8);
        assert_eq!(serde_json::to_value(dj_engine::Routing::MasterHeadphones).unwrap(), "masterHeadphones");
    }

    #[test]
    fn a_film_with_other_sound_says_which() {
        assert_eq!(decode_error(&DecodeError::Codec("AC-3".into())), "Звук в этом файле — AC-3, его программа не читает");
        assert_eq!(decode_error(&DecodeError::NoAudio), DecodeError::NoAudio.to_string());
    }

    /// The window has lists of its own, for files dropped on it and for the
    /// file dialogs.
    #[test]
    fn the_window_takes_the_files_the_decks_play() {
        let list = |file: &'static str, name: &str| -> Vec<&'static str> {
            let line = file.lines().find(|l| l.contains(name)).unwrap();
            line.split(|c: char| !c.is_ascii_alphanumeric()).collect()
        };
        let dropped = list(include_str!("../../src/App.tsx"), "const AUDIO_RE =");
        let picked = list(include_str!("../../src/lib/sampler.ts"), "const AUDIO_EXTENSIONS =");
        for ext in decode::AUDIO_EXTENSIONS {
            assert!(dropped.contains(ext), "drag and drop: {ext}");
            // (Films of Apple's kind are added where films make sense.)
            assert!(picked.contains(ext) || ["alac", "m4v", "mov"].contains(ext), "file dialogs: {ext}");
        }
    }

    fn cmd(json: &str) -> DeckCmd {
        serde_json::from_str::<DeckAction>(json).expect(json).into()
    }

    #[test]
    fn parses_slip_and_roll_actions() {
        assert!(matches!(cmd(r#"{"type":"setSlip","value":true}"#), DeckCmd::SetSlip(true)));
        assert!(matches!(cmd(r#"{"type":"setMetronome","value":true}"#), DeckCmd::SetMetronome(true)));
        assert!(matches!(
            cmd(r#"{"type":"setFx","value":{"slot":2,"kind":"backspin"}}"#),
            DeckCmd::SetFx { slot: 2, kind: Some(FxKind::Backspin) }
        ));
        assert!(matches!(cmd(r#"{"type":"setFx","value":{"slot":0,"kind":null}}"#), DeckCmd::SetFx { slot: 0, kind: None }));
        assert!(matches!(
            cmd(r#"{"type":"setFxParam","value":{"slot":1,"index":1,"value":0.25}}"#),
            DeckCmd::SetFxParam { slot: 1, index: 1, value } if value == 0.25
        ));
        assert!(matches!(cmd(r#"{"type":"setNoReverse","value":true}"#), DeckCmd::SetNoReverse(true)));
        assert!(matches!(cmd(r#"{"type":"setBeatHold","value":false}"#), DeckCmd::SetBeatHold(false)));
        assert!(matches!(cmd(r#"{"type":"loopRoll","value":0.25}"#), DeckCmd::LoopRoll(b) if b == 0.25));
        assert!(matches!(cmd(r#"{"type":"loopRollEnd"}"#), DeckCmd::LoopRollEnd));
        assert!(matches!(cmd(r#"{"type":"hotCueRelease","value":3}"#), DeckCmd::HotCueRelease(3)));
        assert!(matches!(
            cmd(r#"{"type":"slice","value":{"index":5,"beats":0.5}}"#),
            DeckCmd::Slice(5, b) if b == 0.5
        ));
        assert!(matches!(cmd(r#"{"type":"savedLoopJump","value":2}"#), DeckCmd::SavedLoopJump(2)));
        assert!(matches!(
            cmd(r#"{"type":"cueLoop","value":{"index":1,"beats":4,"hold":true}}"#),
            DeckCmd::CueLoop { index: 1, beats, hold: true } if beats == 4.0
        ));
    }
}
