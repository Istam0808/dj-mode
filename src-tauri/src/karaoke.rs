//! Karaoke: the singers' queue. "Next singer" takes a song off the queue,
//! puts it on a free deck A or B at its own tempo and in the singer's key,
//! and fades over from what is playing; when the song ends, Automix plays
//! background music until the next singer.
//!
//! As with Automix, the planning (`Karaoke::step`) is a pure state machine
//! that the status thread runs on every tick.

use dj_engine::{DeckCmd, EngineSnapshot};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::automix::side;
use crate::commands::CmdResult;
use crate::db::{KaraokeEntry, KaraokeSung};
use crate::{settings, AppState};

/// From the music to the singer's song, seconds.
pub const FADE_SECS: f64 = 3.0;
const LOAD_TIMEOUT: f64 = 90.0;
/// The panel lists who sang in the last this many hours.
const SUNG_HOURS: u64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Automix plays between singers.
    pub background: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { background: true }
    }
}

/// What the planning needs to know of deck A or B.
#[derive(Clone, Debug, Default)]
pub struct DeckView {
    /// The file loaded and ready to play.
    pub path: Option<String>,
    /// The file whose last load failed.
    pub failed: Option<String>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub key_shift: f64,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    StopAutomix,
    StartAutomix,
    Load(usize, String),
    KeyShift(usize, f64),
    /// Original tempo, not following the other deck.
    OwnTempo(usize),
    Seek(usize, f64),
    Play(usize),
    Pause(usize),
    Crossfader(f32),
    /// The singer has sung (the song ended or was cut short).
    Sung(KaraokeEntry),
    /// The song goes back to the top of the queue, and why.
    Back(KaraokeEntry, &'static str),
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    Wanted(KaraokeEntry),
    Loading { deck: usize, entry: KaraokeEntry, since: f64 },
    Fading { deck: usize, from: usize, entry: KaraokeEntry, start: f64 },
    Singing { deck: usize, entry: KaraokeEntry },
}

/// Who is singing, for the panel.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Now {
    /// The deck, once chosen.
    pub deck: Option<usize>,
    pub entry: KaraokeEntry,
    /// Still loading or fading in.
    pub starting: bool,
}

pub struct Karaoke {
    pub settings: Settings,
    phase: Phase,
    /// Cut the song short.
    skip: bool,
    /// The key shift each deck had before karaoke took it.
    keys: [Option<f64>; 2],
}

impl Default for Karaoke {
    fn default() -> Self {
        Karaoke { settings: Settings::default(), phase: Phase::Idle, skip: false, keys: [None; 2] }
    }
}

impl Karaoke {
    /// Can a new singer start now?
    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Singing { .. })
    }

    /// Start `entry` at the next step. A singer singing now is done:
    /// returned, to go in the history.
    pub fn sing(&mut self, entry: KaraokeEntry) -> Option<KaraokeEntry> {
        debug_assert!(self.ready());
        self.skip = false;
        match std::mem::replace(&mut self.phase, Phase::Wanted(entry)) {
            Phase::Singing { entry, .. } => Some(entry),
            _ => None,
        }
    }

    /// End the song now (or stop starting it).
    pub fn skip(&mut self) {
        self.skip = true;
    }

    pub fn now(&self) -> Option<Now> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Wanted(entry) => Some(Now { deck: None, entry: entry.clone(), starting: true }),
            Phase::Loading { deck, entry, .. } | Phase::Fading { deck, entry, .. } => Some(Now { deck: Some(*deck), entry: entry.clone(), starting: true }),
            Phase::Singing { deck, entry } => Some(Now { deck: Some(*deck), entry: entry.clone(), starting: false }),
        }
    }

    /// Give a deck back: its key shift as it was.
    fn release(&mut self, deck: usize, out: &mut Vec<Action>) {
        if let Some(k) = self.keys[deck].take() {
            out.push(Action::KeyShift(deck, k));
        }
    }

    fn done(&mut self, out: &mut Vec<Action>) {
        self.phase = Phase::Idle;
        self.skip = false;
        if self.settings.background {
            out.push(Action::StartAutomix);
        }
    }

    /// One look at decks A and B; `automix` is the deck Automix plays from,
    /// if it is on; `now` in seconds, any origin.
    pub fn step(&mut self, decks: &[DeckView; 2], automix: Option<usize>, now: f64) -> Vec<Action> {
        let mut out = Vec::new();
        match self.phase.clone() {
            Phase::Idle => self.skip = false,
            Phase::Wanted(entry) => {
                if self.skip {
                    out.push(Action::Back(entry, ""));
                    self.phase = Phase::Idle;
                    self.skip = false;
                    return out;
                }
                // A deck that is not playing; with Automix, the other one.
                let deck = match automix {
                    Some(c) => 1 - c,
                    None => match (decks[0].playing, decks[1].playing) {
                        (false, _) => 0,
                        (true, false) => 1,
                        (true, true) => {
                            out.push(Action::Back(entry, "Обе деки A и B играют — остановите одну"));
                            self.phase = Phase::Idle;
                            return out;
                        }
                    },
                };
                if automix.is_some() {
                    out.push(Action::StopAutomix);
                }
                self.keys[deck].get_or_insert(decks[deck].key_shift);
                out.push(Action::Load(deck, entry.path.clone()));
                self.phase = Phase::Loading { deck, entry, since: now };
            }
            Phase::Loading { deck, entry, since } => {
                let d = &decks[deck];
                if self.skip || d.failed.as_deref() == Some(entry.path.as_str()) || now - since > LOAD_TIMEOUT {
                    let why = if self.skip { "" } else { "Песня не загрузилась" };
                    self.release(deck, &mut out);
                    out.push(Action::Back(entry, why));
                    self.done(&mut out);
                } else if d.path.as_deref() == Some(entry.path.as_str()) {
                    out.push(Action::OwnTempo(deck));
                    out.push(Action::KeyShift(deck, entry.key as f64));
                    out.push(Action::Seek(deck, 0.0));
                    out.push(Action::Play(deck));
                    let from = 1 - deck;
                    if decks[from].playing {
                        out.push(Action::Crossfader(side(from)));
                        self.phase = Phase::Fading { deck, from, entry, start: now };
                    } else {
                        out.push(Action::Crossfader(side(deck)));
                        self.phase = Phase::Singing { deck, entry };
                    }
                }
            }
            Phase::Fading { deck, from, entry, start } => {
                let t = ((now - start) / FADE_SECS).clamp(0.0, 1.0) as f32;
                out.push(Action::Crossfader(side(from) + (side(deck) - side(from)) * t));
                if t >= 1.0 {
                    out.push(Action::Pause(from));
                    self.release(from, &mut out);
                    self.phase = Phase::Singing { deck, entry };
                }
            }
            Phase::Singing { deck, entry } => {
                let d = &decks[deck];
                let ended = !d.playing && d.duration > 0.0 && d.position >= d.duration - 0.05;
                // The DJ put something else on the deck: the song is over too.
                let replaced = d.path.as_deref() != Some(entry.path.as_str());
                if self.skip || ended || replaced {
                    if self.skip && !replaced {
                        out.push(Action::Pause(deck));
                    }
                    self.release(deck, &mut out);
                    out.push(Action::Sung(entry));
                    self.done(&mut out);
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------- runtime --

#[derive(Default)]
pub struct Runtime {
    pub karaoke: Karaoke,
    /// What the window was last told.
    shown: Option<Now>,
    /// The queue as the database last gave it (for the scripts and the
    /// phone, many times a second).
    pub queue: Vec<KaraokeEntry>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KaraokeState {
    pub settings: Settings,
    pub queue: Vec<KaraokeEntry>,
    pub now: Option<Now>,
    /// Who sang lately, the latest first.
    pub sung: Vec<KaraokeSung>,
}

fn state_of(st: &AppState) -> KaraokeState {
    let queue = st.db.karaoke_queue();
    let (settings, now) = {
        let mut rt = st.karaoke.lock().unwrap();
        rt.queue.clone_from(&queue);
        (rt.karaoke.settings, rt.karaoke.now())
    };
    let since = crate::library::now().saturating_sub(SUNG_HOURS * 3600);
    KaraokeState { settings, queue, now, sung: st.db.karaoke_sung(since) }
}

/// Who is singing and who is next (from the cached queue).
pub fn glance(st: &AppState) -> (Option<Now>, Vec<KaraokeEntry>) {
    let rt = st.karaoke.lock().unwrap();
    (rt.karaoke.now(), rt.queue.clone())
}

/// Who sings the song on `deck`, if karaoke put it there.
pub fn singer_on(st: &AppState, deck: usize, path: &str) -> Option<String> {
    let n = st.karaoke.lock().unwrap().karaoke.now()?;
    (n.deck == Some(deck) && n.entry.path == path && !n.entry.singer.is_empty()).then_some(n.entry.singer)
}

fn changed(app: &AppHandle, st: &AppState) {
    let _ = app.emit("karaoke", state_of(st));
}

/// Put an entry back on top of the queue.
fn put_back(st: &AppState, e: &KaraokeEntry) {
    if let Some(&id) = st.db.karaoke_add(&e.singer, std::slice::from_ref(&e.path), true).first() {
        st.db.karaoke_edit(id, &e.singer, e.key);
    }
}

/// Decks A and B as the planning sees them.
pub fn deck_views(st: &AppState, snap: &EngineSnapshot) -> [DeckView; 2] {
    let slots = st.decks.lock().unwrap();
    std::array::from_fn(|i| {
        let (Some(d), Some(slot)) = (snap.decks.get(i), slots.get(i)) else {
            return DeckView::default();
        };
        DeckView {
            path: slot.meta.as_ref().filter(|_| d.loaded && d.track_id == slot.track_id).map(|m| m.path.clone()),
            failed: slot.failed.clone(),
            playing: d.playing,
            position: d.position,
            duration: d.duration,
            key_shift: d.key_shift,
        }
    })
}

pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    if st.karaoke.lock().unwrap().karaoke.now().is_none() {
        return;
    }
    let views = deck_views(&st, snap);
    let automix = {
        let a = st.automix.lock().unwrap();
        a.automix.current().filter(|_| a.automix.on)
    };
    let now = st.started.elapsed().as_secs_f64();
    let (actions, shown) = {
        let mut rt = st.karaoke.lock().unwrap();
        let actions = rt.karaoke.step(&views, automix, now);
        let n = rt.karaoke.now();
        let shown = (rt.shown != n).then(|| n.clone());
        rt.shown = n;
        (actions, shown)
    };
    let mut tell = shown.is_some();
    for a in actions {
        match a {
            Action::StopAutomix => st.automix.lock().unwrap().automix.stop(),
            Action::StartAutomix => {
                crate::automix::start(&st);
            }
            Action::Load(deck, path) => {
                if let Err(e) = crate::commands::start_load(app, deck, path.clone()) {
                    log::warn!("karaoke load: {e}");
                    st.decks.lock().unwrap()[deck].failed = Some(path);
                }
            }
            Action::KeyShift(deck, k) => {
                st.engine.deck(deck, DeckCmd::SetKeyShift(k));
            }
            Action::OwnTempo(deck) => {
                st.engine.deck(deck, DeckCmd::SetSync(false));
                st.engine.deck(deck, DeckCmd::SetTempo(0.0));
            }
            Action::Seek(deck, t) => {
                st.engine.deck(deck, DeckCmd::Seek(t));
            }
            Action::Play(deck) => {
                st.engine.deck(deck, DeckCmd::Play);
            }
            Action::Pause(deck) => {
                st.engine.deck(deck, DeckCmd::Pause);
            }
            Action::Crossfader(x) => crate::automix::crossfader(app, &st, x),
            Action::Sung(e) => {
                st.db.karaoke_sang(&e.singer, &e.path, crate::library::now());
                tell = true;
            }
            Action::Back(e, why) => {
                put_back(&st, &e);
                if !why.is_empty() {
                    let _ = app.emit("karaoke-problem", why);
                }
                tell = true;
            }
        }
    }
    if tell {
        changed(app, &st);
    }
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn karaoke_get(state: State<AppState>) -> KaraokeState {
    state_of(&state)
}

/// Put songs in the queue for `singer` (at the end, or `next` on top).
#[tauri::command]
pub fn karaoke_add(app: AppHandle, state: State<AppState>, paths: Vec<String>, singer: String, next: bool) -> Vec<i64> {
    add(&app, &state, &paths, &singer, next)
}

/// Put songs in the queue (see `karaoke_add`); also for the phone.
pub fn add(app: &AppHandle, state: &AppState, paths: &[String], singer: &str, next: bool) -> Vec<i64> {
    crate::lists::add_known(app, state, paths);
    let ids = state.db.karaoke_add(singer, paths, next);
    changed(app, state);
    ids
}

#[tauri::command]
pub fn karaoke_edit(app: AppHandle, state: State<AppState>, id: i64, singer: String, key: i32) {
    if state.db.karaoke_edit(id, &singer, key) {
        changed(&app, &state);
    }
}

/// Move an entry to just before `before`, or to the end.
#[tauri::command]
pub fn karaoke_move(app: AppHandle, state: State<AppState>, id: i64, before: Option<i64>) {
    state.db.karaoke_move(id, before);
    changed(&app, &state);
}

#[tauri::command]
pub fn karaoke_remove(app: AppHandle, state: State<AppState>, id: i64) {
    state.db.karaoke_take(id);
    changed(&app, &state);
}

#[tauri::command]
pub fn karaoke_clear(app: AppHandle, state: State<AppState>) {
    state.db.karaoke_clear();
    changed(&app, &state);
}

/// The next singer: entry `id`, or the top of the queue.
#[tauri::command]
pub fn karaoke_sing(app: AppHandle, state: State<AppState>, id: Option<i64>) -> CmdResult<()> {
    sing(&app, &state, id)
}

/// The next singer (see `karaoke_sing`); also for the scripts.
pub fn sing(app: &AppHandle, state: &AppState, id: Option<i64>) -> CmdResult<()> {
    let mut rt = state.karaoke.lock().unwrap();
    if !rt.karaoke.ready() {
        return Err("Подождите: песня предыдущего певца ещё начинается".into());
    }
    let id = id.or_else(|| state.db.karaoke_queue().first().map(|e| e.id)).ok_or("Очередь певцов пуста")?;
    let entry = state.db.karaoke_take(id).ok_or("Этого певца уже нет в очереди")?;
    if let Some(done) = rt.karaoke.sing(entry) {
        state.db.karaoke_sang(&done.singer, &done.path, crate::library::now());
    }
    drop(rt);
    changed(app, state);
    Ok(())
}

/// For the scripts: someone singing, someone waiting.
pub fn script_view(st: &AppState) -> crate::control::run::KaraokeView {
    let censor = crate::censor::is_on(st);
    let rt = st.karaoke.lock().unwrap();
    crate::control::run::KaraokeView { singing: rt.karaoke.now().is_some(), waiting: rt.queue.len(), censor }
}

/// End the song now (or stop it starting).
#[tauri::command]
pub fn karaoke_skip(state: State<AppState>) {
    state.karaoke.lock().unwrap().karaoke.skip();
}

#[tauri::command]
pub fn karaoke_settings(app: AppHandle, state: State<AppState>, settings: Settings) {
    state.karaoke.lock().unwrap().karaoke.settings = settings;
    {
        let mut s = state.settings.lock().unwrap();
        s.karaoke = settings;
        settings::save(&state.paths.data, &s);
    }
    changed(&app, &state);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, key: i32) -> KaraokeEntry {
        KaraokeEntry { id, singer: format!("Singer {id}"), path: format!("/k/{id}.zip"), key, ..KaraokeEntry::default() }
    }

    fn loaded(path: &str, playing: bool) -> DeckView {
        DeckView { path: Some(path.into()), playing, position: if playing { 30.0 } else { 0.0 }, duration: 180.0, ..DeckView::default() }
    }

    #[test]
    fn the_singer_comes_in_over_the_music_and_the_music_comes_back() {
        let mut k = Karaoke::default();
        // Automix plays background music on A, B had a key shift of +1.
        let mut decks = [loaded("/m/bg.mp3", true), DeckView { key_shift: 1.0, ..DeckView::default() }];
        assert!(k.step(&decks, Some(0), 0.0).is_empty(), "idle: nothing to do");
        assert_eq!(k.sing(entry(1, -2)), None);
        assert_eq!(k.now().unwrap().deck, None);
        assert_eq!(k.step(&decks, Some(0), 1.0), [Action::StopAutomix, Action::Load(1, "/k/1.zip".into())]);
        assert!(!k.ready(), "a second singer waits for this one to start");
        assert!(k.step(&decks, None, 2.0).is_empty(), "still loading");

        decks[1] = DeckView { key_shift: 1.0, ..loaded("/k/1.zip", false) };
        assert_eq!(
            k.step(&decks, None, 3.0),
            [Action::OwnTempo(1), Action::KeyShift(1, -2.0), Action::Seek(1, 0.0), Action::Play(1), Action::Crossfader(-1.0)]
        );
        decks[1].playing = true;
        assert_eq!(k.step(&decks, None, 3.0 + FADE_SECS / 2.0), [Action::Crossfader(0.0)]);
        assert_eq!(k.step(&decks, None, 3.0 + FADE_SECS), [Action::Crossfader(1.0), Action::Pause(0)]);
        assert_eq!(k.now(), Some(Now { deck: Some(1), entry: entry(1, -2), starting: false }));
        decks[0].playing = false;
        assert!(k.step(&decks, None, 60.0).is_empty(), "singing");

        // The song ends: B gets its key back, the music comes back.
        decks[1].playing = false;
        decks[1].position = 180.0;
        assert_eq!(k.step(&decks, None, 200.0), [Action::KeyShift(1, 1.0), Action::Sung(entry(1, -2)), Action::StartAutomix]);
        assert_eq!(k.now(), None);

        // Without background music, nothing comes back.
        k.settings.background = false;
        k.sing(entry(2, 0));
        let decks = [DeckView::default(), DeckView::default()];
        assert_eq!(k.step(&decks, None, 300.0), [Action::Load(0, "/k/2.zip".into())]);
        let decks = [loaded("/k/2.zip", false), DeckView::default()];
        assert_eq!(k.step(&decks, None, 301.0)[4], Action::Crossfader(-1.0), "straight in, nothing to fade from");
        k.skip();
        assert_eq!(k.step(&decks, None, 302.0), [Action::Pause(0), Action::KeyShift(0, 0.0), Action::Sung(entry(2, 0))]);
    }

    #[test]
    fn the_next_singer_takes_over_and_trouble_puts_the_song_back() {
        let mut k = Karaoke { settings: Settings { background: false }, ..Karaoke::default() };
        // Both decks playing, no Automix: no free deck.
        let busy = [loaded("/a.mp3", true), loaded("/b.mp3", true)];
        k.sing(entry(1, 0));
        assert_eq!(k.step(&busy, None, 0.0), [Action::Back(entry(1, 0), "Обе деки A и B играют — остановите одну")]);
        assert!(k.ready() && k.now().is_none());

        // A is free.
        let decks = [DeckView::default(), loaded("/b.mp3", true)];
        k.sing(entry(2, 3));
        assert_eq!(k.step(&decks, None, 0.0), [Action::Load(0, "/k/2.zip".into())]);
        // The load fails: the song goes back on top.
        let failed = [DeckView { failed: Some("/k/2.zip".into()), ..DeckView::default() }, loaded("/b.mp3", true)];
        assert_eq!(k.step(&failed, None, 1.0), [Action::KeyShift(0, 0.0), Action::Back(entry(2, 3), "Песня не загрузилась")]);

        // One singer after another: the first is done, the second loads on
        // the other deck and fades in over the first.
        k.sing(entry(3, 0));
        k.step(&decks, None, 2.0);
        let mut decks = [loaded("/k/3.zip", false), DeckView::default()];
        k.step(&decks, None, 3.0);
        decks[0].playing = true;
        assert!(k.step(&decks, None, 4.0).is_empty());
        assert_eq!(k.sing(entry(4, 1)), Some(entry(3, 0)), "the first singer goes to the history");
        assert_eq!(k.step(&decks, None, 5.0), [Action::Load(1, "/k/4.zip".into())]);
        decks[1] = loaded("/k/4.zip", false);
        assert_eq!(k.step(&decks, None, 6.0).last(), Some(&Action::Crossfader(-1.0)));
        decks[1].playing = true;
        assert_eq!(k.step(&decks, None, 6.0 + FADE_SECS), [Action::Crossfader(1.0), Action::Pause(0), Action::KeyShift(0, 0.0)]);

        // The DJ loads another track over the singer's: the song is over.
        decks[1] = loaded("/m/other.mp3", true);
        assert_eq!(k.step(&decks, None, 100.0), [Action::KeyShift(1, 0.0), Action::Sung(entry(4, 1))]);

        // Stopped while loading: back on top, quietly.
        k.sing(entry(5, 0));
        k.step(&[DeckView::default(), DeckView::default()], None, 200.0);
        k.skip();
        assert_eq!(k.step(&[DeckView::default(), DeckView::default()], None, 201.0), [Action::KeyShift(0, 0.0), Action::Back(entry(5, 0), "")]);
    }
}
