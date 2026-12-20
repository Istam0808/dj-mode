//! Automix: plays the Automix queue on decks A and B, mixing each track
//! into the next.
//!
//! The planning is a pure state machine (`Automix::step`): it looks at the
//! decks once per status tick and answers with actions, which `tick` carries
//! out on the engine. It runs in the status thread, not the window, so it
//! keeps going when the window is hidden.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use dj_engine::analysis::structure::Structure;
use dj_engine::analysis::Waveform;
use dj_engine::{Beatgrid, DeckCmd, DeckSnapshot, EngineSnapshot, MixerCmd};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::mixplan::{Heard, MixAdvice};
use crate::phrases::{FileView, StructureView};
use crate::{cues, settings, AppState, DeckSlot};

type CmdResult<T> = Result<T, String>;

/// How one track goes into the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Tempo and beats matched, a crossfade over some bars with the bass
    /// handed over halfway.
    #[default]
    Smart,
    /// A plain crossfade over some seconds.
    Fade,
    /// One after the other, no overlap.
    Cut,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub mode: Mode,
    /// Length of a fade, seconds.
    pub fade_secs: f64,
    /// Length of a smart mix, beats.
    pub beats: u32,
    /// A smart mix starts on a phrase line of the outro and brings the
    /// next track in so that its drop lands as the mix ends.
    pub phrases: bool,
    /// A smart mix as long as the outro and the intro allow (8-64 beats)
    /// rather than `beats`.
    pub fit: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { mode: Mode::Smart, fade_secs: 8.0, beats: 16, phrases: true, fit: true }
    }
}

impl Settings {
    pub fn cleaned(self) -> Settings {
        Settings {
            mode: self.mode,
            fade_secs: if self.fade_secs.is_finite() { self.fade_secs.clamp(1.0, 30.0) } else { 8.0 },
            beats: self.beats.clamp(4, 64),
            phrases: self.phrases,
            fit: self.fit,
        }
    }
}

/// After a smart mix the tempo goes back to the track's own over this much
/// of it (seconds of track).
const TEMPO_RETURN_SECS: f64 = 30.0;
/// A load that has not finished in this long is given up.
const LOAD_TIMEOUT: f64 = 90.0;

/// What Automix needs to know about a deck.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeckView {
    /// The playable file on the deck.
    pub path: Option<String>,
    /// Grid, key and waveform are known.
    pub ready: bool,
    /// The last load of this file failed.
    pub failed: Option<String>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    /// The track's own BPM (from its grid) and first beat: on a deck, the
    /// grid as it is where the playhead is.
    pub bpm: Option<f64>,
    pub first_beat: f64,
    /// The whole grid, if known (a floating one counts bars only rightly
    /// from it).
    pub grid: Option<Beatgrid>,
    pub tempo: f64,
    pub eq_low: f32,
    /// Last audible moment.
    pub sound_end: Option<f64>,
    pub mix_in: Option<f64>,
    pub mix_out: Option<f64>,
    /// Bars, phrases and parts, in beats of `grid`.
    pub structure: Option<Arc<Structure>>,
    /// The cue point: a deck's own, a file's stored one or its first
    /// audible beat.
    pub cue: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Load(usize, String),
    Seek(usize, f64),
    Play(usize),
    Pause(usize),
    Sync(usize, bool),
    Tempo(usize, f64),
    /// Low EQ of a deck.
    Bass(usize, f32),
    Crossfader(f32),
    /// Take a file out of the queue: it is playing now.
    Dequeue(String),
    /// Take a file out of the queue: it could not be loaded.
    Skip(String),
    /// The queue ran out.
    Finished,
}

#[derive(Clone, Debug)]
struct Pending {
    deck: usize,
    path: String,
    since: f64,
}

#[derive(Clone, Copy, Debug)]
struct Mix {
    from: usize,
    to: usize,
    /// Position of the outgoing track where the mix started, and its
    /// length in seconds of that track.
    start: f64,
    len: f64,
    mode: Mode,
    /// Low EQ of each deck before the mix, put back after.
    bass_from: f32,
    bass_to: f32,
    swapped: bool,
}

#[derive(Clone, Copy, Debug)]
struct TempoReturn {
    deck: usize,
    from: f64,
    start: f64,
    sent: f64,
}

/// Where the current track's mix starts and how long it is (seconds of the
/// track), and how it goes.
pub fn plan(s: &Settings, d: &DeckView, next: &DeckView) -> (f64, f64, Mode) {
    let smart = s.mode == Mode::Smart && d.bpm.is_some() && next.bpm.is_some();
    let mode = if s.mode == Mode::Smart && !smart { Mode::Fade } else { s.mode };
    let grid = d.grid.or_else(|| d.bpm.map(|b| Beatgrid::new(b, d.first_beat)));
    let beats = s.beats as f64;
    let end = track_end(d);
    let mut start = match (d.mix_out, mode, grid) {
        (Some(t), _, _) => t,
        // A smart mix starts on the bar line before its beats run out.
        (None, Mode::Smart, Some(g)) => g.time_of(((g.beat_at(end) - beats) / 4.0).floor() * 4.0),
        (None, Mode::Smart, None) => end - beats * 0.5,
        (None, Mode::Fade, _) => end - s.fade_secs,
        (None, Mode::Cut, _) => end,
    };
    start = start.clamp(0.0, d.duration.max(0.0));
    let len = match (mode, grid) {
        (Mode::Cut, _) => 0.0,
        (Mode::Fade, _) => s.fade_secs,
        // Counted along the grid: on a floating one beats differ in length.
        (Mode::Smart, Some(g)) => g.span(start, beats),
        (Mode::Smart, None) => beats * 0.5,
    };
    (start, len.min((d.duration - start).max(0.0)), mode)
}

/// Where a track's sound ends (or the file, if that is not known).
pub(crate) fn track_end(d: &DeckView) -> f64 {
    d.sound_end.filter(|e| *e > 0.0).unwrap_or(d.duration).min(d.duration)
}

/// Crossfader side of a deck: A left, B right.
pub(crate) fn side(deck: usize) -> f32 {
    if deck.is_multiple_of(2) {
        -1.0
    } else {
        1.0
    }
}

#[derive(Default)]
pub struct Automix {
    pub on: bool,
    pub settings: Settings,
    /// The deck Automix is playing from.
    cur: Option<usize>,
    pending: Option<Pending>,
    mix: Option<Mix>,
    tempo_return: Option<TempoReturn>,
    /// Start the next mix now.
    skip: bool,
    /// Where the current track's mix will start, how long it is (seconds
    /// of the track, and bars when it counts beats) and where the next one
    /// comes in (for the panel).
    pub mix_at: Option<f64>,
    pub mix_len: Option<f64>,
    pub mix_bars: Option<f64>,
    pub mix_in: Option<f64>,
}

impl Automix {
    pub fn start(&mut self) {
        *self = Automix { on: true, settings: self.settings, ..Automix::default() };
    }

    pub fn stop(&mut self) {
        *self = Automix { settings: self.settings, ..Automix::default() };
    }

    pub fn skip(&mut self) {
        self.skip = true;
    }

    pub fn current(&self) -> Option<usize> {
        self.cur
    }

    pub fn mixing(&self) -> bool {
        self.mix.is_some()
    }

    /// One look at the decks (`now` in seconds, any origin); `head` is the
    /// first file in the queue.
    pub fn step(&mut self, decks: &[DeckView; 2], head: Option<&str>, now: f64) -> Vec<Action> {
        let mut out = Vec::new();
        if !self.on {
            return out;
        }
        if let Some(m) = self.mix {
            self.advance_mix(m, decks, &mut out);
            return out;
        }
        self.return_tempo(decks, &mut out);

        // Keep to our deck, unless the DJ has switched to the other one.
        let playing = decks.iter().position(|d| d.playing);
        let cur = match self.cur {
            Some(c) if decks[c].playing || playing.is_none() => Some(c),
            _ => playing,
        };
        let Some(c) = cur else {
            // Nothing playing: load the first track and start it.
            (self.mix_at, self.mix_len, self.mix_bars, self.mix_in) = (None, None, None, None);
            if self.load_next(0, decks, head, now, &mut out) {
                let path = self.pending.take().map(|p| p.path).unwrap_or_default();
                out.push(Action::Crossfader(side(0)));
                out.push(Action::Play(0));
                out.push(Action::Dequeue(path));
                self.cur = Some(0);
            } else if self.pending.is_none() && head.is_none() {
                out.push(Action::Finished);
                self.on = false;
            }
            return out;
        };
        self.cur = Some(c);
        let n = 1 - c;
        let d = &decks[c];
        let ready = self.load_next(n, decks, head, now, &mut out);
        let p = crate::mixplan::plan_mix(&self.settings, d, &decks[n], None);
        let (start, len, mode) = (p.start, p.len, p.mode);
        self.mix_at = Some(start);
        self.mix_len = Some(len);
        self.mix_bars = p.beats.map(|b| b / 4.0);
        self.mix_in = decks[n].mix_in.or(p.entry);

        let ended = !d.playing && d.position >= d.duration - 0.05;
        if !ready {
            if ended && self.pending.is_none() && head.is_none() {
                out.push(Action::Finished);
                self.on = false;
            }
            return out;
        }
        let due = (d.playing && (d.position >= start || self.skip)) || ended;
        if !due {
            return out;
        }
        self.skip = false;
        let next = &decks[n];
        let path = self.pending.take().map(|p| p.path).unwrap_or_default();
        // The hand Mix in always; the planned entry only for a real blend,
        // so B's drop lands as it ends.
        if let Some(t) = next.mix_in.or(if mode == Mode::Smart && !ended { p.entry } else { None }) {
            out.push(Action::Seek(n, t));
        }
        // A track that has ended, or Cut: straight over.
        if mode == Mode::Cut || ended {
            out.push(Action::Crossfader(side(n)));
            out.push(Action::Play(n));
            out.push(Action::Pause(c));
            out.push(Action::Dequeue(path));
            self.cur = Some(n);
            return out;
        }
        let smart = mode == Mode::Smart;
        if smart {
            // The outgoing deck leads, the incoming one follows its tempo
            // and beats.
            out.push(Action::Sync(c, false));
            out.push(Action::Sync(n, true));
            out.push(Action::Bass(n, -1.0));
        }
        out.push(Action::Crossfader(side(c)));
        out.push(Action::Play(n));
        out.push(Action::Dequeue(path));
        // A skip, or a start past the planned point (Automix switched on
        // late), mixes from where the track is now.
        let (start, len) = if d.position < start || d.position > start + 0.25 {
            (d.position, len.min((track_end(d) - d.position).max(0.5)))
        } else {
            (start, len)
        };
        self.mix = Some(Mix {
            from: c,
            to: n,
            start,
            len: len.max(0.1),
            mode,
            bass_from: d.eq_low,
            bass_to: next.eq_low,
            swapped: false,
        });
        out
    }

    /// Make sure `deck` holds the queue's first file; true once it is
    /// loaded and analysed.
    fn load_next(&mut self, deck: usize, decks: &[DeckView; 2], head: Option<&str>, now: f64, out: &mut Vec<Action>) -> bool {
        let d = &decks[deck];
        if let Some(p) = &self.pending {
            if p.deck != deck {
                self.pending = None;
            } else if d.failed.as_deref() == Some(p.path.as_str()) || now - p.since > LOAD_TIMEOUT {
                out.push(Action::Skip(p.path.clone()));
                self.pending = None;
                return false;
            } else if head != Some(p.path.as_str()) {
                // The queue changed under us: load what is first now.
                self.pending = None;
            } else {
                return d.path.as_deref() == Some(p.path.as_str()) && d.ready;
            }
        }
        let Some(h) = head else { return false };
        if d.playing {
            // Never cut off a deck that is playing: wait for it to stop.
            return false;
        }
        self.pending = Some(Pending { deck, path: h.to_string(), since: now });
        if d.path.as_deref() == Some(h) {
            return d.ready;
        }
        out.push(Action::Load(deck, h.to_string()));
        false
    }

    fn advance_mix(&mut self, mut m: Mix, decks: &[DeckView; 2], out: &mut Vec<Action>) {
        let from = &decks[m.from];
        let p = if from.playing { ((from.position - m.start) / m.len).clamp(0.0, 1.0) } else { 1.0 };
        if m.mode == Mode::Smart && p >= 0.5 && !m.swapped {
            out.push(Action::Bass(m.to, m.bass_to));
            out.push(Action::Bass(m.from, -1.0));
            m.swapped = true;
        }
        let (a, b) = (side(m.from), side(m.to));
        out.push(Action::Crossfader(a + (b - a) * p as f32));
        if p >= 1.0 {
            out.push(Action::Pause(m.from));
            if m.mode == Mode::Smart {
                out.push(Action::Bass(m.from, m.bass_from));
                out.push(Action::Sync(m.to, false));
                let to = &decks[m.to];
                if to.tempo.abs() > 0.001 {
                    self.tempo_return = Some(TempoReturn { deck: m.to, from: to.tempo, start: to.position, sent: to.tempo });
                }
            }
            self.cur = Some(m.to);
            self.mix = None;
        } else {
            self.mix = Some(m);
        }
    }

    /// Ease the tempo back to the track's own after a smart mix.
    fn return_tempo(&mut self, decks: &[DeckView; 2], out: &mut Vec<Action>) {
        let Some(mut r) = self.tempo_return else { return };
        let d = &decks[r.deck];
        if !d.playing || self.cur != Some(r.deck) {
            self.tempo_return = None;
            return;
        }
        let p = ((d.position - r.start) / TEMPO_RETURN_SECS).clamp(0.0, 1.0);
        let t = r.from * (1.0 - p);
        if (t - r.sent).abs() >= 0.0002 || p >= 1.0 {
            out.push(Action::Tempo(r.deck, if p >= 1.0 { 0.0 } else { t }));
            r.sent = t;
        }
        self.tempo_return = if p >= 1.0 { None } else { Some(r) };
    }
}

// ------------------------------------------------------------- runtime --

/// Automix and what the status thread keeps for it.
#[derive(Default)]
pub struct Runtime {
    pub automix: Automix,
    /// Mix in / mix out points by file (read once per file).
    points: HashMap<String, (Option<f64>, Option<f64>)>,
    head: Option<String>,
    ticks: u32,
    last: Option<AutomixState>,
    /// Crossfader position last sent to the window.
    shown_xf: f32,
}

impl Runtime {
    /// Forget the cached mix points of a file (they were edited).
    pub fn forget(&mut self, path: &str) {
        self.points.remove(path);
    }
}


#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomixState {
    pub on: bool,
    pub settings: Settings,
    /// Deck being played from.
    pub deck: Option<usize>,
    pub mixing: bool,
    /// Position in the current track where the next mix starts, its length
    /// (seconds of the track) and bars, and where the next track comes in.
    pub mix_at: Option<f64>,
    pub mix_len: Option<f64>,
    pub mix_in: Option<f64>,
    pub mix_bars: Option<f64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MixerMoved {
    crossfader: Option<f32>,
    /// (deck, low EQ)
    bass: Option<(usize, f32)>,
}

fn state_of(a: &Automix) -> AutomixState {
    let r = |t: Option<f64>| t.map(|t| (t * 10.0).round() / 10.0);
    AutomixState {
        on: a.on,
        settings: a.settings,
        deck: a.current(),
        mixing: a.mixing(),
        mix_at: r(a.mix_at),
        mix_len: r(a.mix_len),
        mix_in: r(a.mix_in),
        mix_bars: r(a.mix_bars),
    }
}

/// What Automix sees of a deck, its mix points left to the caller. Only
/// Arcs are cloned: nothing is worked out per tick.
fn seen(slot: &DeckSlot, d: &DeckSnapshot) -> DeckView {
    let path = slot.meta.as_ref().filter(|_| d.loaded && d.track_id == slot.track_id).map(|m| m.path.clone());
    let on = path.is_some();
    let structure = slot.structure.clone().filter(|_| on);
    DeckView {
        ready: on && slot.analysis.is_some(),
        path,
        failed: slot.failed.clone(),
        playing: d.playing,
        position: d.position,
        duration: d.duration,
        bpm: d.bpm,
        first_beat: d.first_beat,
        grid: slot.grid.filter(|_| on),
        tempo: d.tempo,
        eq_low: d.eq[0],
        sound_end: structure.as_ref().map(|s| s.sound_end).or_else(|| slot.waveform.as_deref().and_then(Waveform::sound_end)),
        cue: on.then_some(d.cue),
        structure,
        mix_in: None,
        mix_out: None,
    }
}

/// What Automix would see of deck `i` now, mix points included. None when
/// it holds no analysed track.
pub(crate) fn deck_view(st: &AppState, snap: &EngineSnapshot, i: usize) -> Option<DeckView> {
    let v = {
        let slots = st.decks.lock().unwrap();
        seen(slots.get(i)?, snap.decks.get(i)?)
    };
    let path = v.path.clone().filter(|_| v.ready)?;
    let poi = cues::load_poi(&st.paths.data, Path::new(&path));
    Some(DeckView { mix_in: poi.mix_in, mix_out: poi.mix_out, ..v })
}

pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    {
        let mut rt = st.automix.lock().unwrap();
        if !rt.automix.on {
            if rt.last.as_ref().is_some_and(|l| l.on) {
                let s = state_of(&rt.automix);
                let _ = app.emit("automix", s.clone());
                rt.last = Some(s);
            }
            return;
        }
        // The queue's head, four times a second.
        rt.ticks = rt.ticks.wrapping_add(1);
        if rt.ticks % 15 == 1 {
            rt.head = st.db.automix_list().and_then(|id| st.db.list_paths(id).into_iter().next());
        }
    }
    // The decks are read without Automix held: never Automix, then decks.
    let mut views: [DeckView; 2] = {
        let slots = st.decks.lock().unwrap();
        std::array::from_fn(|i| match (snap.decks.get(i), slots.get(i)) {
            (Some(d), Some(slot)) => seen(slot, d),
            _ => DeckView::default(),
        })
    };
    let mut rt = st.automix.lock().unwrap();
    for v in &mut views {
        if let Some(p) = &v.path {
            (v.mix_in, v.mix_out) = *rt.points.entry(p.clone()).or_insert_with(|| {
                let poi = cues::load_poi(&st.paths.data, Path::new(p));
                (poi.mix_in, poi.mix_out)
            });
        }
    }
    let now = st.started.elapsed().as_secs_f64();
    let head = rt.head.clone();
    let actions = rt.automix.step(&views, head.as_deref(), now);
    let state = state_of(&rt.automix);
    let changed = rt.last.as_ref() != Some(&state);
    rt.last = Some(state.clone());
    drop(rt);

    let queue = st.db.automix_list();
    for a in actions {
        match a {
            Action::Load(deck, path) => {
                if let Err(e) = crate::commands::start_load(app, deck, path) {
                    log::warn!("automix load: {e}");
                }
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
            Action::Sync(deck, on) => {
                st.engine.deck(deck, DeckCmd::SetSync(on));
            }
            // The deck shows the tempo from the engine status.
            Action::Tempo(deck, t) => {
                st.engine.deck(deck, DeckCmd::SetTempo(t));
            }
            Action::Bass(deck, v) => {
                st.engine.deck(deck, DeckCmd::SetEq(0, v));
                st.control.lock().unwrap().world.mirror.note_deck(deck, &crate::commands::DeckAction::SetEq { band: 0, value: v });
                let _ = app.emit("automix-mixer", MixerMoved { crossfader: None, bass: Some((deck, v)) });
            }
            Action::Crossfader(x) => crossfader(app, &st, x),
            Action::Dequeue(path) => dequeue(app, &st, queue, &path),
            Action::Skip(path) => {
                dequeue(app, &st, queue, &path);
                let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(path);
                let _ = app.emit("automix-skipped", name);
            }
            Action::Finished => {}
        }
    }
    if changed {
        let _ = app.emit("automix", state);
    }
}

/// Move the crossfader for Automix (or karaoke): the engine, the
/// controllers' mirror and the window's fader.
pub(crate) fn crossfader(app: &AppHandle, st: &AppState, x: f32) {
    st.engine.mixer(MixerCmd::Crossfader(x));
    st.control.lock().unwrap().world.mirror.note_mixer(&crate::commands::MixerAction::Crossfader(x));
    // The window's fader follows, a little coarser.
    let mut rt = st.automix.lock().unwrap();
    if (x - rt.shown_xf).abs() >= 0.01 || x.abs() == 1.0 && x != rt.shown_xf {
        rt.shown_xf = x;
        drop(rt);
        let _ = app.emit("automix-mixer", MixerMoved { crossfader: Some(x), bass: None });
    }
}

/// Start Automix, if it is not on and its queue has something to play.
pub(crate) fn start(st: &AppState) -> bool {
    let Some(id) = st.db.automix_list() else { return false };
    let mut rt = st.automix.lock().unwrap();
    if rt.automix.on {
        return true;
    }
    rt.head = st.db.list_paths(id).into_iter().next();
    if rt.head.is_none() {
        return false;
    }
    rt.automix.start();
    true
}

/// Take a file out of the Automix queue.
fn dequeue(app: &AppHandle, st: &AppState, queue: Option<i64>, path: &str) {
    let Some(id) = queue else { return };
    st.db.list_remove(id, &[path.to_string()]);
    st.automix.lock().unwrap().head = st.db.list_paths(id).into_iter().next();
    crate::lists::items_changed(app, st, id);
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn automix_get(state: State<AppState>) -> AutomixState {
    state_of(&state.automix.lock().unwrap().automix)
}

#[tauri::command]
pub fn automix_start(state: State<AppState>) -> CmdResult<()> {
    let id = state.db.automix_list().ok_or("Нет очереди Automix")?;
    let mut rt = state.automix.lock().unwrap();
    let busy = rt.automix.on;
    if !busy {
        rt.head = state.db.list_paths(id).into_iter().next();
        rt.automix.start();
    }
    Ok(())
}

#[tauri::command]
pub fn automix_stop(state: State<AppState>) {
    state.automix.lock().unwrap().automix.stop();
}

/// Mix into the next track now.
#[tauri::command]
pub fn automix_skip(state: State<AppState>) {
    state.automix.lock().unwrap().automix.skip();
}

#[tauri::command]
pub fn automix_settings(state: State<AppState>, settings: Settings) {
    let settings = settings.cleaned();
    state.automix.lock().unwrap().automix.settings = settings;
    let mut s = state.settings.lock().unwrap();
    s.automix = settings;
    settings::save(&state.paths.data, &s);
}

/// Put files in the Automix queue: at the end, or `next` to play.
#[tauri::command]
pub fn automix_add(app: AppHandle, state: State<AppState>, paths: Vec<String>, next: bool) -> CmdResult<usize> {
    let id = state.db.automix_list().ok_or("Нет очереди Automix")?;
    crate::lists::add_known(&app, &state, &paths);
    let n = if next { state.db.list_put_first(id, &paths) } else { state.db.list_add(id, &paths) };
    state.automix.lock().unwrap().head = state.db.list_paths(id).into_iter().next();
    crate::lists::items_changed(&app, &state, id);
    Ok(n)
}

/// One side of a transition, for the transition editor.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionSide {
    pub path: String,
    pub duration: f64,
    /// BPM and first beat.
    pub grid: Option<[f64; 2]>,
    /// A floating grid's anchors: `[beat, seconds]`.
    pub anchors: Vec<[f64; 2]>,
    /// Waveform bins per second (None: not analysed yet).
    pub waveform_rate: Option<f64>,
    /// The point set by hand (mix out of the outgoing track, mix in of the
    /// incoming one), if any.
    pub point: Option<f64>,
    /// Where Automix would put it on its own.
    pub auto: f64,
    /// Bars, phrases and parts, in seconds.
    pub structure: Option<StructureView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionInfo {
    pub from: TransitionSide,
    pub to: TransitionSide,
    pub mode: Mode,
    /// Length of the mix, seconds of the outgoing track.
    pub len: f64,
    /// The plan and the tempo and key advice, as each track sounds on its
    /// own (None until the outgoing track is analysed).
    pub advice: Option<MixAdvice>,
}

/// What Automix knows of a track that may not be on a deck, and what it
/// plays by (None: not analysed yet).
pub(crate) fn view_of(st: &AppState, path: &str) -> (DeckView, Option<Arc<FileView>>) {
    let p = Path::new(path);
    let file = crate::phrases::of_file(st, path);
    let grid = match &file {
        Some(f) => f.grid,
        None => cues::load_grid(&st.paths.data, p),
    };
    let structure = file.as_ref().and_then(|f| f.structure.clone());
    let poi = cues::load_poi(&st.paths.data, p);
    let duration = st.db.track(path).map(|t| t.duration).filter(|d| *d > 0.0).unwrap_or_else(|| dj_engine::meta::read_meta(p).duration);
    let view = DeckView {
        path: Some(path.to_string()),
        ready: file.is_some(),
        duration,
        bpm: grid.map(|g| g.bpm),
        first_beat: grid.map(|g| g.first_beat).unwrap_or(0.0),
        grid,
        sound_end: file.as_ref().and_then(|f| f.sound_end),
        mix_in: poi.mix_in,
        mix_out: poi.mix_out,
        cue: poi.cue.or(structure.as_ref().map(|s| s.auto_cue)),
        structure,
        ..DeckView::default()
    };
    (view, file)
}

/// The mix from track `from` into track `to`, as Automix would do it.
#[tauri::command]
pub fn transition_get(state: State<AppState>, from: String, to: String) -> TransitionInfo {
    let settings = state.automix.lock().unwrap().automix.settings;
    let (a, fa) = view_of(&state, &from);
    let (b, fb) = view_of(&state, &to);
    let plan = crate::mixplan::plan_mix(&settings, &a, &b, None);
    // Where Automix would put both points without the hand-set ones.
    let auto = crate::mixplan::plan_mix(&settings, &DeckView { mix_out: None, ..a.clone() }, &DeckView { mix_in: None, ..b.clone() }, None);
    // Without a planned entry, the incoming track starts where its deck
    // would park: the first audible beat.
    let auto_in = auto.entry.unwrap_or_else(|| {
        fb.as_ref()
            .map(|f| match f.grid {
                Some(g) => {
                    let t = g.nearest_beat(f.first_sound);
                    if t < 0.0 { t + g.beat_len() } else { t }
                }
                None => f.first_sound,
            })
            .unwrap_or(0.0)
    });
    let camelot = |p: &str| state.db.track(p).and_then(|t| t.camelot);
    let advice = fa.as_ref().map(|_| {
        let heard = Heard { bpm: a.bpm, camelot: camelot(&from) };
        crate::mixplan::advice_for(&a, &b, &plan, &heard, camelot(&to).as_deref())
    });
    let side = |v: &DeckView, f: &Option<Arc<FileView>>, point: Option<f64>, auto: f64| TransitionSide {
        path: v.path.clone().unwrap_or_default(),
        duration: v.duration,
        grid: v.bpm.map(|bpm| [bpm, v.first_beat]),
        anchors: crate::cues::anchor_pairs(v.grid),
        waveform_rate: f.as_ref().map(|f| f.rate),
        point,
        auto,
        structure: crate::phrases::view_if(v.grid, v.structure.as_deref()),
    };
    TransitionInfo {
        from: side(&a, &fa, a.mix_out, auto.start),
        to: side(&b, &fb, b.mix_in, auto_in),
        mode: plan.mode,
        len: plan.len,
        advice,
    }
}

/// Store the transition's points: mix out of `from`, mix in of `to`
/// (`None` gives the choice back to Automix).
#[tauri::command]
pub fn transition_set(state: State<AppState>, from: String, mix_out: Option<f64>, to: String, mix_in: Option<f64>) {
    for (path, out) in [(&from, true), (&to, false)] {
        let p = Path::new(path);
        let mut poi = cues::load_poi(&state.paths.data, p);
        if out {
            poi.mix_out = mix_out;
        } else {
            poi.mix_in = mix_in;
        }
        let duration = state.db.track(path).map(|t| t.duration).unwrap_or(0.0);
        cues::save_poi(&state.paths.data, p, &poi.cleaned(duration));
        state.automix.lock().unwrap().forget(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two decks, the engine reduced to what Automix touches.
    struct Sim {
        decks: [DeckView; 2],
        queue: Vec<String>,
        xf: f32,
        loading: Vec<(usize, String, f64)>,
        now: f64,
        log: Vec<Action>,
    }

    fn track(path: &str, bpm: Option<f64>, duration: f64) -> DeckView {
        DeckView { path: Some(path.into()), ready: true, duration, bpm, sound_end: Some(duration - 2.0), ..DeckView::default() }
    }

    impl Sim {
        fn new(queue: &[&str]) -> Sim {
            Sim { decks: Default::default(), queue: queue.iter().map(|s| s.to_string()).collect(), xf: 0.0, loading: Vec::new(), now: 0.0, log: Vec::new() }
        }

        /// The library: name "a120" is 120 BPM, "fx" has no grid; all 60 s.
        fn info(path: &str) -> DeckView {
            let bpm = path.get(1..).and_then(|b| b.parse().ok());
            track(path, bpm, 60.0)
        }

        fn run(&mut self, a: &mut Automix, secs: f64) {
            let dt = 1.0 / 60.0;
            let mut t = 0.0;
            while t < secs && a.on {
                // Loads take half a second.
                let now = self.now;
                for (deck, path, at) in std::mem::take(&mut self.loading) {
                    if now - at >= 0.5 {
                        self.decks[deck] = Sim::info(&path);
                    } else {
                        self.loading.push((deck, path, at));
                    }
                }
                let head = self.queue.first().cloned();
                for act in a.step(&self.decks, head.as_deref(), now) {
                    match &act {
                        Action::Load(d, p) => {
                            self.decks[*d] = DeckView::default();
                            self.loading.push((*d, p.clone(), now));
                        }
                        Action::Seek(d, t) => self.decks[*d].position = *t,
                        Action::Play(d) => self.decks[*d].playing = true,
                        Action::Pause(d) => self.decks[*d].playing = false,
                        Action::Tempo(d, t) => self.decks[*d].tempo = *t,
                        Action::Sync(d, true) => {
                            let (o, me) = (&self.decks[1 - d], &self.decks[*d]);
                            if let (Some(a), Some(b)) = (o.bpm, me.bpm) {
                                self.decks[*d].tempo = a * (1.0 + o.tempo) / b - 1.0;
                            }
                        }
                        Action::Bass(d, v) => self.decks[*d].eq_low = *v,
                        Action::Crossfader(x) => self.xf = *x,
                        Action::Dequeue(p) | Action::Skip(p) => self.queue.retain(|q| q != p),
                        _ => {}
                    }
                    if !matches!(act, Action::Crossfader(_) | Action::Tempo(..)) {
                        self.log.push(act);
                    }
                }
                for d in &mut self.decks {
                    if d.playing {
                        d.position += dt * (1.0 + d.tempo);
                        if d.position >= d.duration {
                            d.position = d.duration;
                            d.playing = false;
                        }
                    }
                }
                self.now += dt;
                t += dt;
            }
        }

        /// Run until `deck` has played up to `pos`.
        fn run_to(&mut self, a: &mut Automix, deck: usize, pos: f64) {
            for _ in 0..100_000 {
                if self.decks[deck].position >= pos || !a.on {
                    return;
                }
                self.run(a, 1.0 / 60.0);
            }
            panic!("deck {deck} never got to {pos}");
        }

        fn playing(&self) -> Vec<String> {
            self.decks.iter().filter(|d| d.playing).filter_map(|d| d.path.clone()).collect()
        }
    }

    fn on(mode: Mode) -> Automix {
        let mut a = Automix { settings: Settings { mode, fade_secs: 8.0, beats: 16, ..Settings::default() }, ..Automix::default() };
        a.start();
        a
    }

    #[test]
    fn the_queue_plays_through_with_smart_mixes() {
        let mut sim = Sim::new(&["a120", "b124", "c120"]);
        let mut a = on(Mode::Smart);
        sim.run(&mut a, 2.0);
        assert_eq!(sim.playing(), ["a120"], "starts the first track");
        assert_eq!(sim.xf, -1.0);
        assert_eq!(sim.queue, ["b124", "c120"]);
        assert_eq!(sim.decks[1].path.as_deref(), Some("b124"), "the next one waits on deck B");

        // 16 beats at 120 BPM = 8 s, ending at the last sound (58 s), on a
        // bar line: from 50 s.
        let (start, len, mode) = plan(&a.settings, &sim.decks[0], &sim.decks[1]);
        assert_eq!((start, len, mode), (50.0, 8.0, Mode::Smart));
        sim.run_to(&mut a, 0, 49.9);
        assert_eq!(sim.playing(), ["a120"]);
        sim.run_to(&mut a, 0, 50.5);
        assert_eq!(sim.playing(), ["a120", "b124"], "both play during the mix");
        assert!((sim.decks[1].tempo - (120.0 / 124.0 - 1.0)).abs() < 1e-9, "B is matched to A's tempo");
        assert_eq!(sim.decks[1].eq_low, -1.0, "with its bass out");
        assert!(sim.xf > -1.0 && sim.xf < 0.0);
        sim.run(&mut a, 4.0);
        assert_eq!((sim.decks[0].eq_low, sim.decks[1].eq_low), (-1.0, 0.0), "the bass handed over halfway");
        sim.run(&mut a, 4.0);
        assert_eq!(sim.playing(), ["b124"]);
        assert_eq!(sim.xf, 1.0);
        assert_eq!(sim.decks[0].eq_low, 0.0, "the bass is back on the deck that stopped");
        assert_eq!(a.current(), Some(1));
        // The tempo eases back to B's own.
        sim.run(&mut a, 31.0);
        assert_eq!(sim.decks[1].tempo, 0.0);
        assert_eq!(sim.decks[0].path.as_deref(), Some("c120"), "and the next track waits on A");

        sim.run(&mut a, 200.0);
        assert!(!a.on, "Automix stops when the queue has run out and the last track ended");
        assert!(sim.queue.is_empty());
        let plays: Vec<_> = sim.log.iter().filter_map(|x| if let Action::Dequeue(p) = x { Some(p.as_str()) } else { None }).collect();
        assert_eq!(plays, ["a120", "b124", "c120"]);
    }

    #[test]
    fn a_smart_mix_counts_bars_on_a_floating_grid() {
        use dj_engine::Pin;
        // 64 slow beats over the first 36 s, then 120 BPM: bars at 36 s,
        // 38 s… The snapshot's local grid (as at 10 s) would put them
        // elsewhere.
        let grid = Beatgrid::floating(120.0, &[Pin { beat: 0.0, time: 0.0 }, Pin { beat: 64.0, time: 36.0 }]);
        let local = grid.unwrap().local(10.0);
        let d = DeckView { bpm: Some(local.bpm), first_beat: local.first_beat, grid, ..track("live", None, 60.0) };
        let next = track("b124", Some(124.0), 60.0);
        // 16 beats before the last sound (58 s, beat 108) is beat 92, a bar
        // line: 50 s, and 16 beats from there take 8 s.
        assert_eq!(plan(&Settings::default(), &d, &next), (50.0, 8.0, Mode::Smart));
        // Mix out set by hand in the slow part: 16 of its beats.
        let by_hand = DeckView { mix_out: Some(9.0), ..d };
        let (start, len, _) = plan(&Settings::default(), &by_hand, &next);
        assert_eq!(start, 9.0);
        assert!((len - 16.0 * 36.0 / 64.0).abs() < 1e-9, "{len}");
    }

    #[test]
    fn fades_and_cuts() {
        let mut sim = Sim::new(&["a120", "fx"]);
        let mut a = on(Mode::Smart);
        sim.run(&mut a, 1.0);
        // No grid on the next track: a smart mix becomes a fade.
        assert_eq!(plan(&a.settings, &sim.decks[0], &sim.decks[1]).2, Mode::Fade);
        sim.run_to(&mut a, 0, 50.5);
        assert_eq!(sim.playing().len(), 2);
        assert_eq!(sim.decks[1].tempo, 0.0, "a fade leaves the tempo alone");
        assert!(!sim.log.iter().any(|x| matches!(x, Action::Sync(..) | Action::Bass(..))));

        let mut sim = Sim::new(&["a120", "b120"]);
        let mut a = on(Mode::Cut);
        sim.run_to(&mut a, 0, 57.9);
        assert_eq!(sim.playing(), ["a120"]);
        sim.run(&mut a, 0.2);
        assert_eq!(sim.playing(), ["b120"], "Cut: at the last sound, straight over");
        assert_eq!(sim.xf, 1.0);
    }

    #[test]
    fn mix_points_skip_and_bad_files() {
        let mut sim = Sim::new(&["a120", "bad", "b120"]);
        let mut a = on(Mode::Fade);
        sim.run(&mut a, 1.0);
        // "bad" fails to load: skipped, the next one is loaded instead.
        sim.decks[1].failed = Some("bad".into());
        sim.loading.clear();
        sim.run(&mut a, 1.0);
        sim.decks[1].failed = None;
        assert!(sim.log.contains(&Action::Skip("bad".into())));
        assert_eq!(sim.queue, ["b120"]);
        sim.run(&mut a, 1.0);
        assert_eq!(sim.decks[1].path.as_deref(), Some("b120"));

        // Mix out on A at 30 s, mix in on B at 10 s.
        sim.decks[0].mix_out = Some(30.0);
        sim.decks[1].mix_in = Some(10.0);
        sim.run_to(&mut a, 0, 29.9);
        assert_eq!(sim.playing().len(), 1);
        sim.run_to(&mut a, 0, 30.05);
        assert_eq!(sim.playing().len(), 2, "the mix starts at A's mix out point");
        assert!(sim.decks[1].position >= 10.0 && sim.decks[1].position < 10.2, "B came in at its mix in point");

        // Skip: the next mix starts at once.
        let mut sim = Sim::new(&["a120", "b120"]);
        let mut a = on(Mode::Fade);
        sim.run(&mut a, 3.0);
        a.skip();
        sim.run(&mut a, 0.1);
        assert_eq!(sim.playing().len(), 2);
        sim.run(&mut a, 8.1);
        assert_eq!(sim.playing(), ["b120"], "a fade of 8 s from where A was");
    }

    #[test]
    fn it_takes_over_a_deck_already_playing() {
        let mut sim = Sim::new(&["b120"]);
        sim.decks[1] = Sim::info("a120");
        sim.decks[1].playing = true;
        sim.decks[1].position = 20.0;
        let mut a = on(Mode::Fade);
        sim.run(&mut a, 1.0);
        assert_eq!(a.current(), Some(1));
        assert_eq!(sim.decks[0].path.as_deref(), Some("b120"), "the next track goes on the other deck");
        assert_eq!(sim.playing(), ["a120"]);
    }

    #[test]
    fn switched_on_late_it_mixes_from_where_the_track_is() {
        let mut sim = Sim::new(&["b120"]);
        sim.decks[1] = Sim::info("a120");
        sim.decks[1].playing = true;
        sim.decks[1].position = 54.0;
        sim.xf = 1.0;
        let mut a = on(Mode::Fade);
        sim.run(&mut a, 0.7);
        assert_eq!(sim.playing().len(), 2, "past the planned start (50 s): mixing at once");
        assert!(sim.xf > 0.8, "from where the fader is, no jump: {}", sim.xf);
        sim.run(&mut a, 4.0);
        assert_eq!(sim.playing(), ["b120"], "over the time left before the last sound");
    }

    #[test]
    fn a_playing_deck_is_never_cut_off() {
        let mut sim = Sim::new(&["c120"]);
        sim.decks[0] = Sim::info("a120");
        sim.decks[1] = Sim::info("b120");
        sim.decks[0].playing = true;
        sim.decks[1].playing = true;
        let mut a = on(Mode::Fade);
        sim.run(&mut a, 2.0);
        assert!(!sim.log.iter().any(|x| matches!(x, Action::Load(..))), "both decks play: nothing is loaded");
        sim.decks[1].playing = false;
        sim.run(&mut a, 1.0);
        assert_eq!(sim.decks[1].path.as_deref(), Some("c120"), "once B stops, the next track goes there");
    }

    #[test]
    fn the_end_of_a_track_is_where_the_sound_ends() {
        let mut data = vec![0u8; 100 * 4];
        for i in 0..80 {
            data[i * 4 + 3] = 100;
        }
        assert_eq!(Waveform { rate: 10.0, data }.sound_end(), Some(8.0));
        assert_eq!(Waveform { rate: 10.0, data: vec![0; 40] }.sound_end(), None);
    }

    #[test]
    fn settings_stay_in_range() {
        let s = Settings { mode: Mode::Fade, fade_secs: 500.0, beats: 1, ..Settings::default() }.cleaned();
        assert_eq!((s.fade_secs, s.beats), (30.0, 4));
        assert_eq!(Settings { fade_secs: f64::NAN, ..Settings::default() }.cleaned().fade_secs, 8.0);
    }

    #[test]
    fn old_settings_files_mix_by_phrases() {
        let s: Settings = serde_json::from_str(r#"{"mode":"fade","fadeSecs":12.0,"beats":32}"#).unwrap();
        assert_eq!(s, Settings { mode: Mode::Fade, fade_secs: 12.0, beats: 32, phrases: true, fit: true });
        let s: Settings = serde_json::from_str(r#"{"phrases":false,"fit":false}"#).unwrap();
        assert_eq!((s.phrases, s.fit, s.cleaned().phrases), (false, false, false));
    }

    /// A due on deck A at 160 s (outro at bar 80), B waiting with a 24-bar
    /// intro: a 64-beat mix, B in 64 beats before its drop.
    fn phrase_decks() -> [DeckView; 2] {
        use crate::mixplan::tests::song;
        [DeckView { playing: true, position: 160.0, ..song("a", 96.0, 16.0, Some(80.0)) }, song("b", 96.0, 24.0, Some(80.0))]
    }

    #[test]
    fn a_phrase_mix_seeks_b_to_its_entry() {
        let decks = phrase_decks();
        let mut a = on(Mode::Smart);
        let acts = a.step(&decks, Some("b"), 0.0);
        assert_eq!((a.mix_at, a.mix_len, a.mix_bars, a.mix_in), (Some(160.0), Some(32.0), Some(16.0), Some(16.0)));
        assert_eq!(
            acts,
            [
                Action::Seek(1, 16.0),
                Action::Sync(0, false),
                Action::Sync(1, true),
                Action::Bass(1, -1.0),
                Action::Crossfader(-1.0),
                Action::Play(1),
                Action::Dequeue("b".into()),
            ]
        );
        let s = state_of(&a);
        assert_eq!((s.mix_len, s.mix_in, s.mix_bars), (Some(32.0), Some(16.0), Some(16.0)));

        // A fade has no entry: B plays from where it is.
        let mut a = on(Mode::Fade);
        let acts = a.step(&decks, Some("b"), 0.0);
        assert!(!acts.iter().any(|x| matches!(x, Action::Seek(..))), "{acts:?}");
    }

    #[test]
    fn a_hand_mix_in_still_wins_over_the_entry() {
        let mut decks = phrase_decks();
        decks[1].mix_in = Some(10.0);
        let mut a = on(Mode::Smart);
        let acts = a.step(&decks, Some("b"), 0.0);
        assert_eq!(a.mix_in, Some(10.0));
        let seeks: Vec<_> = acts.iter().filter(|x| matches!(x, Action::Seek(..))).collect();
        assert_eq!(seeks, [&Action::Seek(1, 10.0)]);
        assert!(acts.contains(&Action::Play(1)));
    }
}
