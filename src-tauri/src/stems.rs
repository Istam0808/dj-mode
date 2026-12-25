//! Stems in the app: each deck's track split into its parts in the
//! background (see [`dj_engine::stems`]), and how loud each part plays.
//!
//! With the optional network (see [`crate::neural`]) the deck gets its parts
//! twice: the ordinary ones in seconds, then, once the network has found the
//! voice, the same split around that voice. A track whose voice is on disk
//! gets the better parts at once.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dj_engine::stems::{self, Gains, Job, Stems, ALL_ON};
use dj_engine::{vocal, DeckCmd, Engine};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::{check_deck, CmdResult, DeckAction};
use crate::vocals::{self, Shop};
use crate::{cache, neural, AppState, DeckSlot};

/// The network's share of the work on a voice; the rest is the split around
/// it.
const NETWORK_SHARE: f32 = 0.65;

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
    /// working, ready, refining (ready, and the network is at the voice),
    /// long (too long to split) or none.
    pub state: &'static str,
    pub progress: f32,
    /// The voice on the deck is the network's.
    pub neural: bool,
}

fn emit(app: &AppHandle, e: StemsEvent) {
    let _ = app.emit("deck-stems", e);
}

/// How the parts of the slot's track are.
fn event(deck: usize, slot: &DeckSlot) -> StemsEvent {
    let state = state_of(slot);
    StemsEvent { deck, track_id: slot.track_id, state, progress: if state == "ready" { 1.0 } else { 0.0 }, neural: slot.stems_neural }
}

/// The tags of a file were written, which changed its key from `was` to
/// `now` but not its sound: the decks that have it have this file's.
pub fn retagged(decks: &mut [DeckSlot], was: Option<&str>, now: Option<String>) {
    for slot in decks.iter_mut().filter(|s| was.is_some() && s.file_key.as_deref() == was) {
        slot.file_key.clone_from(&now);
    }
}

/// Give up a split under way on this deck (its track is going).
pub fn stop(slot: &mut DeckSlot) {
    if let Some(job) = slot.stems_job.take() {
        job.cancel.store(true, Ordering::Relaxed);
    }
}

/// And the parts it has.
pub fn cancel(slot: &mut DeckSlot) {
    stop(slot);
    slot.stems = None;
    slot.stem_wave = None;
    slot.stems_neural = false;
}

/// The parts of the deck's track are here: for the engine, and their
/// envelopes for drawing. Every way parts get on a deck goes through here,
/// so the picture is of the parts that sound. `neural`: with the network's
/// voice.
fn give(e: &Engine, deck: usize, slot: &mut DeckSlot, parts: &Arc<Stems>, wave: &Arc<Vec<u8>>, neural: bool) {
    slot.stems = Some(parts.clone());
    slot.stem_wave = Some(wave.clone());
    slot.stems_neural = neural;
    e.deck(deck, DeckCmd::SetStems(parts.clone()));
}

pub fn mode(app: &AppHandle) -> Mode {
    app.state::<AppState>().settings.lock().unwrap().stems
}

/// A track was loaded and analysed (load thread): split it now if that is
/// the setting. (One that came back with its parts may want a better voice.)
pub fn track_loaded(app: &AppHandle, deck: usize, generation: u64) {
    let has_parts = || app.state::<AppState>().decks.lock().unwrap()[deck].stems.is_some();
    match mode(app) {
        Mode::Load => split(app, deck, generation),
        Mode::Demand if has_parts() => split(app, deck, generation),
        _ => {}
    }
}

/// A deck got a track it did not have to load (on a thread): the window
/// hears how its parts are, and they are split if they still have to be.
pub fn track_came(app: &AppHandle, deck: usize, generation: u64) {
    let st = app.state::<AppState>();
    let being_split = {
        let decks = st.decks.lock().unwrap();
        let slot = &decks[deck];
        if slot.generation != generation {
            return;
        }
        emit(app, event(deck, slot));
        decks.iter().any(|s| s.track_id == slot.track_id && s.stems_job.is_some())
    };
    // (A copy of a deck gets the parts together with it: see `split`.)
    if !being_split {
        track_loaded(app, deck, generation);
    }
}

/// Another deck with the track `id` that waits for its parts.
fn copy_of(id: u64, decks: &[DeckSlot]) -> Option<usize> {
    decks.iter().position(|s| s.track_id == id && s.track.is_some() && s.stems.is_none() && s.stems_job.is_none())
}

/// The slot has ordinary parts of a track the network would take.
fn is_rough(s: &DeckSlot) -> bool {
    s.stems.is_some() && !s.stems_neural && s.track.as_ref().is_some_and(|t| fits(t))
}

/// Short enough for the network, and all of it there.
fn fits(t: &dj_engine::Track) -> bool {
    vocal::takes(t.frames(), t.sample_rate) && t.is_complete() && t.frames() > 0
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
        if slot.track.is_none() || slot.stems.is_some() || slot.stems_job.is_some() {
            return;
        }
        slot.generation
    };
    let app = app.clone();
    let _ = thread::Builder::new().name(format!("stems-deck-{deck}")).spawn(move || split(&app, deck, generation));
}

/// Split the deck's track on this thread, if it is still the one loaded
/// by `generation` and not split or being split; then, with the network, find
/// a better voice for it.
pub fn split(app: &AppHandle, deck: usize, generation: u64) {
    let copy = with_booth(app, false, |b| b.split(deck, generation));
    if let Some((d, generation)) = copy {
        track_loaded(app, d, generation);
    }
}

/// The network was switched on: the decks get its voice.
pub fn refine_all(app: &AppHandle) {
    let decks: Vec<(usize, u64)> = {
        let st = app.state::<AppState>();
        let decks = st.decks.lock().unwrap();
        decks.iter().enumerate().filter(|(_, s)| is_rough(s)).map(|(i, s)| (i, s.generation)).collect()
    };
    for (i, generation) in decks {
        let app = app.clone();
        let _ = thread::Builder::new().name(format!("stems-deck-{i}")).spawn(move || with_booth(&app, false, |b| b.refine(i, generation)));
    }
}

/// …or off: no more of it. The parts that are there stay till the next load.
pub fn stop_refining(app: &AppHandle) {
    let st = app.state::<AppState>();
    let mut decks = st.decks.lock().unwrap();
    for (i, slot) in decks.iter_mut().enumerate() {
        if slot.stems.is_some() && slot.stems_job.is_some() {
            stop(slot);
            emit(app, event(i, slot));
        }
    }
}

/// Make the voices of the batch on this thread.
pub fn prepare(app: &AppHandle) {
    let title = |path: &str| {
        let t = app.state::<AppState>().db.track(path).map(|t| t.title).filter(|t| !t.trim().is_empty());
        t.unwrap_or_else(|| Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    };
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| with_booth(app, true, |b| b.shop.prepare(&title))));
    let Ok(out) = out else {
        app.state::<AppState>().neural.voices.over();
        neural::tell(app);
        return;
    };
    if out.failed > 0 {
        crate::control::note(app, format!("Без чистого вокала остались файлы, которые не читаются: {}", out.failed));
    }
    if out.long > 0 {
        crate::control::note(app, format!("Без нейросети остались слишком длинные треки (больше 12 минут, при 96 кГц — больше 6): {}", out.long));
    }
    if out.unwritten {
        crate::control::note(app, "Чистый вокал не записался на диск: проверьте свободное место");
    } else if out.full {
        crate::control::note(app, "Место для чистого вокала кончилось, готовы не все треки: увеличьте «Хранить не больше» в настройках");
    }
}

/// Half the processor for the network, and no more than four threads; for
/// later half of that while music plays.
fn network_threads(app: &AppHandle, for_later: bool) -> usize {
    let n = (thread::available_parallelism().map_or(2, |n| n.get()) / 2).clamp(1, 4);
    let playing = || app.state::<AppState>().engine.snapshot().decks.iter().any(|d| d.playing);
    if for_later && playing() { n.div_ceil(2) } else { n }
}

/// The app as [`Booth`] needs it.
fn with_booth<T>(app: &AppHandle, for_later: bool, f: impl FnOnce(&Booth) -> T) -> T {
    let st = app.state::<AppState>();
    let st: &AppState = &st;
    let (dir, model) = (neural::voices_dir(st), neural::vocal_model());
    let shop = Shop {
        voices: &st.neural.voices,
        dir: &dir,
        model: &model,
        limit: &|| neural::limit(st),
        on: &|| neural::vocal_on(st),
        network: &|track, job| neural::voice(app, track, job, network_threads(app, for_later)),
        news: &|| neural::recount(app),
    };
    f(&Booth { engine: &st.engine, decks: &st.decks, shop, tell: &|e| emit(app, e) })
}

/// What splitting needs of the app (tests bring their own).
struct Booth<'a> {
    engine: &'a Engine,
    decks: &'a Mutex<Vec<DeckSlot>>,
    shop: Shop<'a>,
    tell: &'a (dyn Fn(StemsEvent) + Sync),
}

/// `work` on a thread of its own, with `tick` called now and then meanwhile.
/// `None`: it panicked.
fn watched<T: Send>(work: impl FnOnce() -> T + Send, tick: impl Fn()) -> Option<T> {
    thread::scope(|s| {
        let work = s.spawn(work);
        while !work.is_finished() {
            thread::sleep(Duration::from_millis(150));
            tick();
        }
        work.join().ok()
    })
}

/// Leave a core for the audio and the window.
fn split_threads() -> usize {
    thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).max(1)
}

/// The file of the slot's track, and its key when the deck read it.
fn file_of(slot: &DeckSlot) -> Option<(PathBuf, String)> {
    Some((PathBuf::from(&slot.meta.as_ref()?.path), slot.file_key.clone()?))
}

impl Booth<'_> {
    fn is_job(slot: &DeckSlot, job: &Arc<Job>) -> bool {
        slot.stems_job.as_ref().is_some_and(|j| Arc::ptr_eq(j, job))
    }

    /// Tell how far `job` got, unless it is over.
    fn progress(&self, deck: usize, track_id: u64, state: &'static str, job: &Job, progress: f32) {
        if !job.cancel.load(Ordering::Relaxed) {
            (self.tell)(StemsEvent { deck, track_id, state, progress, neural: false });
        }
    }

    /// The parts, then the better ones. Returns a copy of the deck that
    /// still waits for its parts, if this deck got another track meanwhile.
    fn split(&self, deck: usize, generation: u64) -> Option<(usize, u64)> {
        let (track, job, key) = {
            let mut decks = self.decks.lock().unwrap();
            let slot = &mut decks[deck];
            if slot.generation != generation || slot.stems_job.is_some() {
                return None;
            }
            if slot.stems.is_some() {
                drop(decks);
                self.refine(deck, generation);
                return None;
            }
            let track = slot.track.clone()?;
            if track.duration() > stems::MAX_SECS {
                (self.tell)(StemsEvent { deck, track_id: track.id, state: "long", progress: 0.0, neural: false });
                return None;
            }
            let job = Arc::new(Job::default());
            slot.stems_job = Some(job.clone());
            (track, job, slot.file_key.clone())
        };
        let id = track.id;
        (self.tell)(StemsEvent { deck, track_id: id, state: "working", progress: 0.0, neural: false });
        // Asked for while the file is still read: what is not there yet
        // would be split as silence.
        while !track.is_complete() && !job.cancel.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
        let name = key.filter(|_| fits(&track) && (self.shop.on)()).map(|k| vocals::name_of(&k, self.shop.model));
        let work = || {
            // Made before: no need to split it twice.
            let voice = name.and_then(|n| vocals::read(self.shop.dir, &n, &track, &job.cancel));
            let better = voice.and_then(|v| stems::separate_with_vocal(&track, v, split_threads(), &job));
            match better {
                Some(p) => Some((p, true)),
                None if job.cancel.load(Ordering::Relaxed) => None,
                None => stems::separate(&track, split_threads(), &job).map(|p| (p, false)),
            }
        };
        let parts = watched(work, || self.progress(deck, id, "working", &job, job.progress())).flatten();
        // (Some 40 million steps for a song: before the decks are held.)
        let parts = parts.map(|(p, neural)| (Arc::new(p.envelopes(&track)), Arc::new(p), neural));
        drop(track);
        let mut decks = self.decks.lock().unwrap();
        let slot = &mut decks[deck];
        if !Self::is_job(slot, &job) {
            // Cancelled: another track, or stems turned off. A copy of the deck
            // made meanwhile still waits for them.
            return copy_of(id, &decks).map(|d| (d, decks[d].generation));
        }
        slot.stems_job = None;
        let Some((wave, p, neural)) = parts else {
            (self.tell)(event(deck, slot));
            return None;
        };
        log::info!("deck {deck}: stems ready ({} MB{})", p.bytes() >> 20, if neural { ", the voice from disk" } else { "" });
        let mut to = Some(deck);
        while let Some(d) = to {
            give(self.engine, d, &mut decks[d], &p, &wave, neural);
            (self.tell)(event(d, &decks[d]));
            to = copy_of(id, &decks);
        }
        drop(decks);
        drop((p, wave));
        if !neural {
            self.refine(deck, generation);
        }
        None
    }

    /// The deck plays its ordinary parts; with the network, find the voice
    /// and split the track around it.
    fn refine(&self, deck: usize, generation: u64) {
        let mut next = Some((deck, generation));
        while let Some((d, g)) = next {
            next = self.refine_one(d, g);
        }
    }

    /// Returns a copy of the deck that still has the ordinary parts, if this
    /// deck got another track meanwhile.
    fn refine_one(&self, deck: usize, generation: u64) -> Option<(usize, u64)> {
        if !(self.shop.on)() {
            return None;
        }
        let (track, job, key) = {
            let mut decks = self.decks.lock().unwrap();
            let slot = &decks[deck];
            if slot.generation != generation || slot.stems_job.is_some() || !is_rough(slot) {
                return None;
            }
            // Being done for another deck with this very track: it gets
            // them too.
            if decks.iter().any(|s| s.track_id == slot.track_id && s.stems_job.is_some()) {
                return None;
            }
            let slot = &mut decks[deck];
            let track = slot.track.clone()?;
            let job = Arc::new(Job::default());
            slot.stems_job = Some(job.clone());
            (track, job, slot.file_key.clone())
        };
        let id = track.id;
        self.progress(deck, id, "refining", &job, 0.0);
        let last = self.better(deck, &track, &job, key.as_deref());
        drop(track);
        let mut decks = self.decks.lock().unwrap();
        let slot = &mut decks[deck];
        if Self::is_job(slot, &last) {
            // The network does not work: the ordinary parts play on.
            slot.stems_job = None;
            (self.tell)(event(deck, slot));
            return None;
        }
        // Done, or cancelled: a copy of the deck may still want it.
        decks.iter().position(|s| s.track_id == id && is_rough(s) && s.stems_job.is_none()).map(|d| (d, decks[d].generation))
    }

    /// The better parts for every deck with this track (`key`: its file's,
    /// when it was read). Returns the job that is on the deck, if it was not
    /// done.
    fn better(&self, deck: usize, track: &dj_engine::Track, job: &Arc<Job>, key: Option<&str>) -> Arc<Job> {
        let id = track.id;
        let name = key.map(|k| vocals::name_of(k, self.shop.model));
        // Held to the end, till the voice is on disk: the same file on
        // another deck then finds it there.
        let Some(_turn) = self.shop.voices.deck_turn(&job.cancel) else { return job.clone() };
        let mut fresh = false;
        let mut voice = name.as_ref().and_then(|n| vocals::read(self.shop.dir, n, track, &job.cancel));
        if voice.is_none() {
            fresh = true;
            let made = watched(|| (self.shop.network)(track, job), || self.progress(deck, id, "refining", job, NETWORK_SHARE * job.progress()));
            voice = made.and_then(Result::ok).flatten();
        }
        let Some(voice) = voice else { return job.clone() };
        // The split counts from the start.
        let job2 = Arc::new(Job::default());
        {
            let mut decks = self.decks.lock().unwrap();
            if !Self::is_job(&decks[deck], job) {
                return job.clone();
            }
            decks[deck].stems_job = Some(job2.clone());
        }
        let work = || stems::separate_with_vocal(track, voice, split_threads(), &job2).map(|p| (p.envelopes(track), p));
        let parts = watched(work, || self.progress(deck, id, "refining", &job2, NETWORK_SHARE + (1.0 - NETWORK_SHARE) * job2.progress())).flatten();
        let Some((wave, parts)) = parts else { return job2 };
        let (wave, parts) = (Arc::new(wave), Arc::new(parts));
        let file = {
            let mut decks = self.decks.lock().unwrap();
            if !Self::is_job(&decks[deck], &job2) {
                return job2;
            }
            decks[deck].stems_job = None;
            for (d, slot) in decks.iter_mut().enumerate().filter(|(_, s)| s.track_id == id && is_rough(s)) {
                give(self.engine, d, slot, &parts, &wave, true);
                (self.tell)(event(d, slot));
            }
            file_of(&decks[deck])
        };
        log::info!("deck {deck}: the voice is the network's now");
        if let Some((path, key)) = file.filter(|_| fresh) {
            // Of a file replaced since the deck read it, nobody would ask for
            // the voice. (One not to be seen now, on a stick pulled out,
            // comes back as it was.)
            if cache::key(&path).is_none_or(|now| now == key) {
                self.shop.keep(&vocals::name_of(&key, self.shop.model), parts.vocal(), track.sample_rate);
            }
        }
        job2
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
    /// Per deck: working, ready, refining, long or none.
    pub decks: Vec<&'static str>,
}

/// working, ready, refining, long or none.
fn state_of(s: &DeckSlot) -> &'static str {
    match (&s.track, &s.stems, &s.stems_job) {
        (_, Some(_), Some(_)) => "refining",
        (_, Some(_), _) => "ready",
        (_, _, Some(_)) => "working",
        (Some(t), _, _) if t.duration() > stems::MAX_SECS => "long",
        _ => "none",
    }
}

#[tauri::command]
pub fn stems_get(app: AppHandle, state: State<AppState>) -> StemsInfo {
    let decks = state.decks.lock().unwrap();
    StemsInfo {
        mode: mode(&app),
        decks: decks.iter().map(state_of).collect(),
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
                if mode == Mode::Off && slot.stems_job.is_some() {
                    stop(slot);
                    emit(&app, event(i, slot));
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
    match mode {
        Mode::Off => neural::stop_preparing(&app),
        // (With parts already there from before.)
        Mode::Demand => refine_all(&app),
        Mode::Load => {}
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
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    #[test]
    fn a_copy_waits_for_the_parts_of_its_track() {
        let quiet = dj_engine::Track::new(48000, vec![0.0; 960]);
        let parts = Arc::new(stems::separate(&quiet, 1, &Job::default()).unwrap());
        let track = |id, ready: bool, job: bool| DeckSlot {
            track_id: id,
            track: Some(Arc::new(dj_engine::Track::new(48000, vec![0.0; 960]))),
            stems: ready.then(|| parts.clone()),
            stems_job: job.then(Default::default),
            ..DeckSlot::default()
        };
        assert_eq!(copy_of(7, &[track(7, false, true), track(8, false, false), track(7, false, false)]), Some(2));
        assert_eq!(copy_of(7, &[track(7, false, true), track(7, true, false)]), None, "it has them");
        assert_eq!(copy_of(0, &[DeckSlot::default()]), None, "an empty deck");
        assert_eq!([track(7, true, false), track(7, false, true), track(7, false, false), DeckSlot::default()].each_ref().map(state_of), ["ready", "working", "none", "none"]);
        assert_eq!(state_of(&track(7, true, true)), "refining");
    }

    #[test]
    fn the_envelopes_come_and_go_with_the_parts() {
        let track = Arc::new(dj_engine::Track::new(48000, vec![0.5; 4800]));
        let parts = Arc::new(stems::separate(&track, 1, &Job::default()).unwrap());
        let wave = Arc::new(parts.envelopes(&track));
        let e = Engine::new();
        let mut slot = DeckSlot { track_id: track.id, track: Some(track.clone()), ..DeckSlot::default() };
        e.deck(1, DeckCmd::Load(track.clone()));
        assert_eq!(slot.stem_bytes(track.id), None, "not split yet");
        give(&e, 1, &mut slot, &parts, &wave, true);
        e.render_offline(48000, &mut [0.0; 256]);
        assert!(e.snapshot().decks[1].stems && slot.stems.is_some());
        assert_eq!(slot.stem_bytes(track.id), Some(wave.clone()));
        assert_eq!(wave.len(), stems::STEMS * 2400usize.div_ceil(320));
        assert_eq!(slot.stem_bytes(track.id + 1), None, "asked for the track before");
        // A copy of the deck has them too; a new track does not.
        assert!(slot.clone().stem_bytes(track.id).is_some());
        assert!(slot.clone().stems_neural);
        cancel(&mut slot);
        assert!(slot.stems.is_none() && slot.stem_bytes(track.id).is_none() && !slot.stems_neural);
    }

    /// Four decks without a sound card, a folder for the voices, and what
    /// the window heard.
    struct Hall {
        engine: Engine,
        decks: Mutex<Vec<DeckSlot>>,
        voices: vocals::Voices,
        dir: PathBuf,
        on: AtomicBool,
        /// Tracks the network was given.
        runs: AtomicUsize,
        heard: Mutex<Vec<StemsEvent>>,
    }

    /// The voice of the stand-in for the network: half of the track.
    fn half(t: &dj_engine::Track, _: &Job) -> vocals::Made {
        Ok(Some(t.to_vec().iter().map(|x| (x * 0.5 / 2.0 * 32767.0).round() as i16).collect()))
    }

    impl Hall {
        fn new(name: &str) -> Hall {
            let dir = std::env::temp_dir().join(format!("djmode-stems-{name}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            Hall {
                engine: Engine::new(),
                decks: Mutex::new(vec![DeckSlot::default(); 4]),
                voices: Default::default(),
                dir,
                on: AtomicBool::new(true),
                runs: AtomicUsize::new(0),
                heard: Mutex::default(),
            }
        }

        /// The file `name` on a deck, as when it is loaded: each time a
        /// track of its own, that sounds as what is in the file.
        fn load(&self, deck: usize, name: &str, generation: u64) -> u64 {
            let file = self.dir.join(name);
            if !file.exists() {
                std::fs::write(&file, name).unwrap();
            }
            let at = std::fs::read(&file).unwrap().iter().map(|b| *b as u32).sum::<u32>() as f32;
            let sound = (0..44100 * 2).map(|i| (at + i as f32 * 0.02).sin() * 0.4).collect();
            let track = Arc::new(dj_engine::Track::new(44100, sound));
            let id = track.id;
            let meta = dj_engine::meta::TrackMeta { path: file.to_string_lossy().into_owned(), ..Default::default() };
            let slot = &mut self.decks.lock().unwrap()[deck];
            cancel(slot);
            *slot = DeckSlot { generation, track_id: id, track: Some(track.clone()), meta: Some(meta), file_key: cache::key(&file), ..Default::default() };
            self.engine.deck(deck, DeckCmd::Load(track));
            id
        }

        fn with<T>(&self, network: &(dyn Fn(&dj_engine::Track, &Job) -> vocals::Made + Sync), f: impl FnOnce(&Booth) -> T) -> T {
            let kept = self.dir.join("voices");
            let shop = Shop {
                voices: &self.voices,
                dir: &kept,
                model: "test",
                limit: &|| 1 << 30,
                on: &|| self.on.load(Ordering::Relaxed),
                network: &|t, j| {
                    self.runs.fetch_add(1, Ordering::Relaxed);
                    network(t, j)
                },
                news: &|| (),
            };
            f(&Booth { engine: &self.engine, decks: &self.decks, shop, tell: &|e| self.heard.lock().unwrap().push(e) })
        }

        /// What the window heard of a deck since the last time, each word
        /// once.
        fn words(&self, deck: usize) -> Vec<(&'static str, bool)> {
            let mut w: Vec<_> = self.heard.lock().unwrap().iter().filter(|e| e.deck == deck).map(|e| (e.state, e.neural)).collect();
            self.heard.lock().unwrap().retain(|e| e.deck != deck);
            w.dedup();
            w
        }

        /// The voice on the deck: "none", "ours" or "net" (the stand-in's),
        /// by the parts themselves.
        fn voice(&self, deck: usize) -> &'static str {
            let decks = self.decks.lock().unwrap();
            let s = &decks[deck];
            let Some(parts) = &s.stems else { return "none" };
            assert_eq!(parts.track_id, s.track_id);
            assert_eq!(s.stem_wave.as_deref(), Some(&parts.envelopes(s.track.as_ref().unwrap())), "the picture is of these parts");
            let v = half(s.track.as_ref().unwrap(), &Job::default()).unwrap().unwrap();
            let net = parts.vocal().iter().zip(&v).all(|(a, b)| (a - b).abs() <= 1);
            assert_eq!(net, s.stems_neural);
            if net { "net" } else { "ours" }
        }

        fn over(self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    /// Until `f` holds; a test that waits for ever is a failed one.
    fn wait(f: impl Fn() -> bool) {
        for _ in 0..1000 {
            if f() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("it did not happen");
    }

    const SPLIT: [(&str, bool); 4] = [("working", false), ("ready", false), ("refining", false), ("ready", true)];

    #[test]
    fn ordinary_parts_first_and_then_the_better_ones() {
        let h = Hall::new("twice");
        h.load(0, "a.mp3", 1);
        let slow = |t: &dj_engine::Track, j: &Job| {
            // The ordinary ones are heard meanwhile.
            assert_eq!((h.voice(0), h.engine.snapshot().decks.len()), ("ours", 4));
            thread::sleep(Duration::from_millis(400));
            half(t, j)
        };
        assert_eq!(h.with(&slow, |b| b.split(0, 1)), None);
        assert_eq!(h.voice(0), "net");
        let shown: Vec<f32> = h.heard.lock().unwrap().iter().filter(|e| e.state == "refining").map(|e| e.progress).collect();
        assert!(shown.is_sorted() && shown.iter().all(|p| (0.0..=1.0).contains(p)), "{shown:?}");
        assert_eq!(h.words(0), SPLIT);
        assert!(h.decks.lock().unwrap()[0].stems_job.is_none());
        h.engine.render_offline(44100, &mut [0.0; 256]);
        assert!(h.engine.snapshot().decks[0].stems);

        // The same file again, and on another deck: at once, from the disk.
        for deck in [0, 2] {
            h.load(deck, "a.mp3", 2);
            h.with(&half, |b| b.split(deck, 2));
            assert_eq!((h.voice(deck), h.words(deck)), ("net", vec![("working", false), ("ready", true)]));
        }
        assert_eq!(h.runs.load(Ordering::Relaxed), 1);
        // A changed file is another file.
        std::fs::write(h.dir.join("a.mp3"), "a longer one").unwrap();
        h.load(1, "a.mp3", 3);
        h.with(&half, |b| b.split(1, 3));
        assert_eq!((h.voice(1), h.runs.load(Ordering::Relaxed)), ("net", 2));
        // Late words of an older load do nothing.
        h.load(1, "b.mp3", 4);
        h.with(&half, |b| b.split(1, 3));
        assert_eq!(h.voice(1), "none");
        h.over();
    }

    /// Saved anew under the same name (the track cleaner does), as long as
    /// before: the deck has the old sound still.
    #[test]
    fn a_voice_is_of_the_file_the_deck_read() {
        let h = Hall::new("replaced");
        let save = |text: &str| std::fs::write(h.dir.join("a.flac"), text).unwrap();
        let kept = || std::fs::read_dir(h.dir.join("voices")).map_or(0, |d| d.count());
        let runs = || h.runs.load(Ordering::Relaxed);
        // Between the load and the split.
        h.load(0, "a.flac", 1);
        save("one word less");
        h.with(&half, |b| b.split(0, 1));
        assert_eq!((h.voice(0), runs(), kept()), ("net", 1, 0), "its own voice, that nobody will ask for");
        h.load(1, "a.flac", 2);
        h.with(&half, |b| b.split(1, 2));
        assert_eq!((h.voice(1), h.words(1), runs(), kept()), ("net", SPLIT.to_vec(), 2, 1));
        // The new one's voice is on the disk by now: not for the old sound.
        h.load(2, "a.flac", 3);
        save("and one more word");
        h.load(3, "a.flac", 4);
        h.with(&half, |b| b.split(3, 4));
        assert_eq!((h.voice(3), runs(), kept()), ("net", 3, 2));
        h.with(&half, |b| b.split(2, 3));
        assert_eq!((h.voice(2), runs()), ("net", 3), "this one's was kept as well");
        // While the network is at it.
        h.load(0, "a.flac", 5);
        vocals::clear(&h.dir.join("voices"));
        let replaced = |t: &dj_engine::Track, j: &Job| {
            save("the last word");
            half(t, j)
        };
        h.with(&replaced, |b| b.split(0, 5));
        assert_eq!((h.voice(0), kept()), ("net", 0));
        // Its stick is pulled out meanwhile: it will be back.
        h.load(0, "a.flac", 6);
        let gone = |t: &dj_engine::Track, j: &Job| {
            std::fs::rename(h.dir.join("a.flac"), h.dir.join("away")).unwrap();
            half(t, j)
        };
        h.with(&gone, |b| b.split(0, 6));
        assert_eq!((h.voice(0), kept()), ("net", 1));
        std::fs::rename(h.dir.join("away"), h.dir.join("a.flac")).unwrap();
        h.load(0, "a.flac", 7);
        let before = runs();
        h.with(&half, |b| b.split(0, 7));
        assert_eq!((h.voice(0), runs()), ("net", before));
        h.over();
    }

    #[test]
    fn new_tags_are_no_new_sound() {
        let h = Hall::new("tags");
        let file = h.dir.join("a.mp3");
        h.load(0, "a.mp3", 1);
        h.load(1, "b.mp3", 1);
        h.decks.lock().unwrap()[2].track_id = 9; // no file
        let others = h.decks.lock().unwrap()[1].file_key.clone();
        // While the network is at it.
        let edited = |t: &dj_engine::Track, j: &Job| {
            let was = cache::key(&file);
            std::fs::write(&file, "a.mp3 with a title").unwrap();
            retagged(&mut h.decks.lock().unwrap(), was.as_deref(), cache::key(&file));
            half(t, j)
        };
        h.with(&edited, |b| b.split(0, 1));
        let key = cache::key(&file).unwrap();
        assert!(h.dir.join("voices").join(vocals::name_of(&key, "test")).is_file(), "kept for the file as it is now");
        let mut decks = h.decks.lock().unwrap();
        assert_eq!(decks[0].file_key, Some(key));
        assert!(others.is_some() && decks[1].file_key == others);
        // A file that was not there has no key, and neither has an empty deck.
        retagged(&mut decks, None, others);
        assert_eq!(decks[2].file_key, None);
        drop(decks);
        h.over();
    }

    #[test]
    fn without_the_network_all_is_as_it_was() {
        let h = Hall::new("off");
        h.on.store(false, Ordering::Relaxed);
        h.load(0, "a.mp3", 1);
        h.with(&half, |b| b.split(0, 1));
        assert_eq!((h.voice(0), h.words(0)), ("ours", vec![("working", false), ("ready", false)]));
        assert!(!h.dir.join("voices").exists() && h.runs.load(Ordering::Relaxed) == 0);
        // Switched on: the tracks on the decks get it, once.
        h.on.store(true, Ordering::Relaxed);
        h.with(&half, |b| b.refine(0, 1));
        assert_eq!((h.voice(0), h.words(0)), ("net", vec![("refining", false), ("ready", true)]));
        h.with(&half, |b| b.split(0, 1));
        assert!(h.words(0).is_empty());
        h.over();
    }

    #[test]
    fn a_track_still_being_read_is_split_when_it_is_whole() {
        let h = Hall::new("reading");
        h.load(0, "a.mp3", 1);
        let path = h.dir.join("a.wav");
        let mut w = dj_engine::encode::create(&path, dj_engine::encode::Format::Wav, 16, 44100).unwrap();
        w.write(&(0..44100 * 60).map(|i| (i as f32 * 0.02).sin() * 0.4).collect::<Vec<_>>()).unwrap();
        w.finish().unwrap();
        let loading = dj_engine::decode::open(&path, &|| false).unwrap();
        let track = loading.track().clone();
        assert!(!track.is_complete());
        {
            let slot = &mut h.decks.lock().unwrap()[0];
            (slot.track_id, slot.track) = (track.id, Some(track.clone()));
        }
        thread::scope(|s| {
            let work = s.spawn(|| h.with(&half, |b| b.split(0, 1)));
            thread::sleep(Duration::from_millis(300));
            assert_eq!((h.voice(0), state_of(&h.decks.lock().unwrap()[0])), ("none", "working"));
            loading.finish(&|| false).unwrap();
            work.join().unwrap();
        });
        assert_eq!((h.voice(0), h.words(0)), ("net", SPLIT.to_vec()), "with all of its voice");
        h.over();
    }

    #[test]
    fn the_network_takes_tracks_up_to_twelve_minutes() {
        let slot = |secs: f64| {
            let track = dj_engine::Track::new(100, vec![0.0; (secs * 100.0) as usize * 2]);
            let parts = stems::separate(&dj_engine::Track::new(8000, vec![0.0; 16000]), 1, &Job::default()).unwrap();
            DeckSlot { track: Some(Arc::new(track)), stems: Some(Arc::new(parts)), ..Default::default() }
        };
        // (Zeros nobody reads take no memory.)
        let heavy = dj_engine::Track::new(192_000, vec![0.0; (vocal::MAX_FRAMES + 1) * 2]);
        assert!(heavy.duration() < 200.0 && !fits(&heavy), "at so high a rate it is too much");
        assert!(is_rough(&slot(vocal::MAX_SECS)) && !is_rough(&slot(vocal::MAX_SECS + 1.0)) && !is_rough(&slot(0.0)));
        assert!(!is_rough(&DeckSlot { stems_neural: true, ..slot(200.0) }) && !is_rough(&DeckSlot { stems: None, ..slot(200.0) }));
    }

    #[test]
    fn a_network_that_does_not_work() {
        let h = Hall::new("broken");
        h.load(0, "a.mp3", 1);
        for (bad, name) in [(&|_: &_, _: &_| Err("no".to_string())) as &(dyn Fn(&dj_engine::Track, &Job) -> vocals::Made + Sync), &|_: &_, _: &_| panic!("in the network")].into_iter().zip(["a.mp3", "b.mp3"]) {
            h.load(0, name, 1);
            h.with(bad, |b| b.split(0, 1));
            assert_eq!((h.voice(0), h.words(0)), ("ours", vec![("working", false), ("ready", false), ("refining", false), ("ready", false)]));
            assert!(h.decks.lock().unwrap()[0].stems_job.is_none());
        }
        assert!(vocals::bytes(&h.dir.join("voices")) == 0);
        // The turn is free again.
        h.with(&half, |b| b.refine(0, 1));
        assert_eq!(h.voice(0), "net");
        h.over();
    }

    /// The network waits till it is let go, or cancelled.
    fn held<'a>(go: &'a AtomicBool, at_it: &'a AtomicUsize) -> impl Fn(&dj_engine::Track, &Job) -> vocals::Made + Sync + 'a {
        move |t, j| {
            at_it.fetch_add(1, Ordering::Relaxed);
            while !go.load(Ordering::Relaxed) {
                if j.cancel.load(Ordering::Relaxed) {
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(5));
            }
            half(t, j)
        }
    }

    #[test]
    fn a_copy_of_a_deck_gets_the_better_parts_too() {
        let h = Hall::new("copy");
        let (go, at_it) = (AtomicBool::new(false), AtomicUsize::new(0));
        let network = held(&go, &at_it);
        let copy = |from: usize, to: usize, generation| {
            let mut decks = h.decks.lock().unwrap();
            crate::commands::copy_deck(&h.engine, &mut decks, &mut crate::scratch_bank::State::load(&h.dir), from, to, generation).unwrap();
        };
        let analysed = |deck: usize| h.decks.lock().unwrap()[deck].analysis = Some(dj_engine::analysis::Analysis { grid: None, key: None, first_sound: 0.0, loudness_db: -9.0 });
        h.load(0, "a.mp3", 1);
        analysed(0);
        thread::scope(|s| {
            let work = s.spawn(|| h.with(&network, |b| b.split(0, 1)));
            wait(|| at_it.load(Ordering::Relaxed) == 1);
            copy(0, 1, 2);
            assert_eq!(state_of(&h.decks.lock().unwrap()[1]), "ready");
            // Its own thread finds the work under way, and leaves it.
            h.with(&network, |b| b.split(1, 2));
            go.store(true, Ordering::Relaxed);
            work.join().unwrap();
        });
        assert_eq!((h.voice(0), h.voice(1), at_it.load(Ordering::Relaxed)), ("net", "net", 1));
        assert_eq!(h.words(1), [("ready", true)]);

        // The first deck gets another track: the copy's voice is seen to.
        go.store(false, Ordering::Relaxed);
        h.load(0, "b.mp3", 3);
        analysed(0);
        thread::scope(|s| {
            let work = s.spawn(|| h.with(&network, |b| b.split(0, 3)));
            wait(|| at_it.load(Ordering::Relaxed) == 2);
            copy(0, 1, 4);
            h.load(0, "c.mp3", 5);
            wait(|| at_it.load(Ordering::Relaxed) == 3);
            assert_eq!(state_of(&h.decks.lock().unwrap()[1]), "refining");
            go.store(true, Ordering::Relaxed);
            work.join().unwrap();
        });
        assert_eq!((h.voice(0), h.voice(1)), ("none", "net"));
        h.over();
    }

    #[test]
    fn a_track_that_leaves_and_comes_back() {
        let h = Hall::new("aside");
        let (go, at_it) = (AtomicBool::new(false), AtomicUsize::new(0));
        let network = held(&go, &at_it);
        h.load(0, "a.mp3", 1);
        // Put aside by the scratch bank while the network is at it.
        let aside = thread::scope(|s| {
            let work = s.spawn(|| h.with(&network, |b| b.split(0, 1)));
            wait(|| at_it.load(Ordering::Relaxed) == 1);
            let aside = {
                let slot = &mut h.decks.lock().unwrap()[0];
                stop(slot);
                std::mem::take(slot)
            };
            h.load(0, "sample.wav", 2);
            work.join().unwrap();
            aside
        });
        assert_eq!((h.voice(0), at_it.load(Ordering::Relaxed)), ("none", 1), "nothing of it on the sample");
        assert!(aside.stems.is_some() && aside.stems_job.is_none());
        // Back: with its parts at once, and the voice soon after.
        h.decks.lock().unwrap()[0] = DeckSlot { generation: 3, ..aside };
        assert_eq!((h.voice(0), state_of(&h.decks.lock().unwrap()[0])), ("ours", "ready"));
        go.store(true, Ordering::Relaxed);
        h.words(0);
        h.with(&network, |b| b.split(0, 3));
        assert_eq!((h.voice(0), h.words(0)), ("net", vec![("refining", false), ("ready", true)]));

        // Switched off, or the app closes: it stops, and does not start anew.
        go.store(false, Ordering::Relaxed);
        h.load(0, "b.mp3", 4);
        thread::scope(|s| {
            let work = s.spawn(|| h.with(&network, |b| b.split(0, 4)));
            wait(|| at_it.load(Ordering::Relaxed) == 3);
            h.on.store(false, Ordering::Relaxed);
            stop(&mut h.decks.lock().unwrap()[0]);
            work.join().unwrap();
        });
        assert_eq!((h.voice(0), at_it.load(Ordering::Relaxed)), ("ours", 3));
        assert_eq!(state_of(&h.decks.lock().unwrap()[0]), "ready");
        h.over();
    }

    #[test]
    fn two_decks_with_the_same_file_need_the_network_once() {
        let h = Hall::new("two");
        let (go, at_it) = (AtomicBool::new(false), AtomicUsize::new(0));
        let network = held(&go, &at_it);
        assert_ne!(h.load(0, "a.mp3", 1), h.load(1, "a.mp3", 2), "two tracks for the engine");
        thread::scope(|s| {
            let work = [(0, 1), (1, 2)].map(|(d, g)| {
                let (h, network) = (&h, &network);
                s.spawn(move || h.with(network, |b| b.split(d, g)))
            });
            // One is at it, the other waits with its ordinary parts.
            wait(|| at_it.load(Ordering::Relaxed) == 1 && h.decks.lock().unwrap()[..2].iter().all(|s| state_of(s) == "refining"));
            assert_eq!((h.voice(0), h.voice(1)), ("ours", "ours"));
            go.store(true, Ordering::Relaxed);
            for w in work {
                w.join().unwrap();
            }
        });
        assert_eq!((h.voice(0), h.voice(1), at_it.load(Ordering::Relaxed)), ("net", "net", 1));
        h.over();
    }

    /// What the hall hears of the swap: the engine has its own tests, this
    /// is the whole way.
    #[test]
    fn a_muted_voice_stays_muted_when_better_parts_come() {
        let h = Hall::new("muted");
        let peak = |blocks: usize| {
            let mut out = [0.0f32; 512];
            (0..blocks).fold(0.0f32, |top, _| {
                h.engine.render_offline(44100, &mut out);
                out.iter().fold(top, |t, x| t.max(x.abs()))
            })
        };
        // Under the hand and in play, the voice off.
        for (deck, touched) in [(0, false), (1, true)] {
            h.load(deck, ["a.mp3", "b.mp3"][deck], 1);
            h.on.store(false, Ordering::Relaxed);
            h.with(&half, |b| b.split(deck, 1));
            h.engine.deck(deck, DeckCmd::Play);
            if touched {
                h.engine.deck(deck, DeckCmd::ScratchTouch(true));
                h.engine.deck(deck, DeckCmd::ScratchMove(0.2));
            }
            assert!(peak(4) > 0.05, "deck {deck} is heard");
            h.engine.deck(deck, DeckCmd::SetStemGains([0.0; stems::STEMS]));
            peak(20);
            if touched {
                h.engine.deck(deck, DeckCmd::ScratchMove(0.2));
            }
            let before = peak(2);
            h.on.store(true, Ordering::Relaxed);
            h.with(&half, |b| b.refine(deck, 1));
            assert_eq!(h.voice(deck), "net");
            let after = peak(4);
            assert!(after <= before + 0.01, "deck {deck}: {before} then {after}");
            let d = &h.engine.snapshot().decks[deck];
            assert!(d.stems && d.stem_gains == [0.0; stems::STEMS]);
            h.engine.deck(deck, DeckCmd::Unload);
            peak(2);
        }
        h.over();
    }

    /// By hand, with the real files in the folder `DJ_MODELS` and a track of
    /// `DJ_SECS` (240): how long the deck waits for its parts, the better
    /// ones, and those with the voice from the disk.
    #[test]
    #[ignore]
    fn the_whole_way_with_the_real_network() {
        let models = PathBuf::from(std::env::var("DJ_MODELS").expect("DJ_MODELS"));
        let secs: usize = std::env::var("DJ_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(240);
        let h = Hall::new("real");
        let network = |t: &dj_engine::Track, j: &Job| {
            let net = vocal::Separator::open(&models.join("vocals.onnx"), &models.join("accompaniment.onnx"), 4).map_err(|e| e.to_string())?;
            net.vocal(t, j).map_err(|e| e.to_string())
        };
        // Something like a bass, chords and a beat.
        let sound = || {
            let mut noise = 1u32;
            (0..secs * 44100).flat_map(move |i| {
                let t = i as f32 / 44100.0;
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let beat = (-(t * 2.0).fract() * 12.0).exp();
                let hat = (noise as f32 / u32::MAX as f32 - 0.5) * (-((t * 4.0 + 0.5).fract()) * 30.0).exp();
                let tone = |f: f32| (t * f * std::f32::consts::TAU).sin();
                let (chord, low) = (tone(220.0) + tone(277.2) + tone(329.6), tone(55.0));
                let x = 0.05 * chord + 0.2 * low + 0.4 * beat * tone(50.0) + 0.2 * hat;
                [x + 0.05 * tone(440.3), x - 0.05 * tone(440.3)]
            })
        };
        for (what, from_disk) in [("with the network", false), ("from the disk", true)] {
            h.load(0, "a.mp3", 1);
            let track = Arc::new(dj_engine::Track::new(44100, sound().collect()));
            let id = track.id;
            {
                let slot = &mut h.decks.lock().unwrap()[0];
                (slot.track_id, slot.track) = (id, Some(track));
            }
            let t = std::time::Instant::now();
            h.with(&network, |b| b.split(0, 1));
            println!("{what}: {:.2} s for {secs} s of sound", t.elapsed().as_secs_f64());
            assert!(h.decks.lock().unwrap()[0].stems_neural);
            assert_eq!(h.words(0), if from_disk { vec![("working", false), ("ready", true)] } else { SPLIT.to_vec() });
        }
        println!("on the disk: {:.1} MB", vocals::bytes(&h.dir.join("voices")) as f64 / 1e6);
        assert_eq!(h.runs.load(Ordering::Relaxed), 1);
        h.over();
    }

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
