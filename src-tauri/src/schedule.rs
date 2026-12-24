//! The event scheduler: things to do at set times. An event puts a track on
//! (mixed in on deck A or B), shows words or slides on the video screen,
//! says an announcement, or runs an action-language script; it starts some
//! time after the schedule does, or at a time of day; it may stop after a
//! while or at a time, and repeat.
//! Schedules are kept by name; the current one is the one that runs.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use dj_engine::{DeckCmd, EngineSnapshot};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::announce::Phrase;
use crate::control::run::Input;
use crate::karaoke::DeckView;
use crate::AppState;

const FILE: &str = "schedules.json";
/// A start missed by more than this (the computer slept) is let go.
const LATE: f64 = 300.0;
/// How long a track takes to come in over the one playing.
const FADE_SECS: f64 = 3.0;
const LOAD_TIMEOUT: f64 = 90.0;
/// How far ahead the window's timeline looks.
const AHEAD: f64 = 12.0 * 3600.0;
const MAX_EVENTS: usize = 200;
const MAX_TEXT: usize = 500;
/// Seven days, the longest wait or length.
const LONGEST: f64 = 7.0 * 86400.0;

// --------------------------------------------------------------- model --

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Act {
    /// A track, mixed in on deck A or B.
    Track { path: String },
    /// Words on the video screen.
    Text { text: String },
    /// An action-language script; `end` runs when the event stops.
    Script {
        script: String,
        #[serde(default)]
        end: String,
    },
    /// A phrase over the music: a text, or a sound file (`text` is its
    /// label then). It ends by itself.
    Announce {
        text: String,
        #[serde(default)]
        file: Option<String>,
    },
    /// The slides on the video screen, over films too.
    Slides,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum When {
    /// Seconds after the schedule starts (or after the event was added to
    /// a running one).
    After { secs: f64 },
    /// At a time of day: minutes after midnight.
    At { minute: u32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Stop {
    #[default]
    Never,
    /// After so many seconds.
    For { secs: f64 },
    /// At a time of day.
    Until { minute: u32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Repeat {
    /// Seconds from one start to the next; 0: once.
    pub every: f64,
    /// How many times in all; 0: as long as the schedule runs.
    pub times: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub name: String,
    pub act: Act,
    pub when: When,
    #[serde(default)]
    pub stop: Stop,
    #[serde(default)]
    pub repeat: Repeat,
    #[serde(default = "yes")]
    pub on: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Schedule {
    pub name: String,
    pub events: Vec<Event>,
}

/// The current schedule and the ones kept by name.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Book {
    current: Schedule,
    saved: Vec<Schedule>,
}

/// Unix seconds now.
fn now() -> f64 {
    jiff::Timestamp::now().as_millisecond() as f64 / 1000.0
}

/// The first moment at or after `after` when the clock in `tz` shows
/// `minute` (minutes after midnight).
fn next_at(after: f64, minute: u32, tz: &TimeZone) -> f64 {
    let (h, m) = ((minute / 60 % 24) as i8, (minute % 60) as i8);
    let Ok(ts) = jiff::Timestamp::from_millisecond((after * 1000.0).floor() as i64) else { return after };
    let mut day = ts.to_zoned_datetime(tz.clone()).date();
    for _ in 0..3 {
        if let Ok(z) = day.at(h, m, 0, 0).to_zoned_datetime(tz.clone()) {
            let t = z.timestamp().as_millisecond() as f64 / 1000.0;
            if t >= after {
                return t;
            }
        }
        match day.tomorrow() {
            Ok(d) => day = d,
            Err(_) => break,
        }
    }
    after + 86400.0
}

impl Event {
    /// When start number `k` (from 0) comes, counting from `origin`.
    fn start(&self, k: u32, origin: f64, tz: &TimeZone) -> Option<f64> {
        let every = self.repeat.every;
        if k > 0 && (every <= 0.0 || (self.repeat.times > 0 && k >= self.repeat.times)) {
            return None;
        }
        let first = match self.when {
            When::After { secs } => origin + secs,
            When::At { minute } => next_at(origin, minute, tz),
        };
        Some(first + k as f64 * every.max(0.0))
    }

    /// When a start at `start` stops, if it does.
    fn end(&self, start: f64, tz: &TimeZone) -> Option<f64> {
        match self.stop {
            Stop::Never => None,
            Stop::For { secs } => Some(start + secs),
            Stop::Until { minute } => Some(next_at(start + 1.0, minute, tz)),
        }
    }

    /// As kept: sensible numbers, a name.
    fn cleaned(mut self) -> Result<Event, String> {
        let secs = |s: f64| if s.is_finite() { s.clamp(0.0, LONGEST) } else { 0.0 };
        self.name = self.name.trim().chars().take(80).collect();
        self.when = match self.when {
            When::After { secs: s } => When::After { secs: secs(s) },
            When::At { minute } => When::At { minute: minute % 1440 },
        };
        self.stop = match self.stop {
            Stop::For { secs: s } if secs(s) > 0.0 => Stop::For { secs: secs(s) },
            Stop::For { .. } => Stop::Never,
            Stop::Until { minute } => Stop::Until { minute: minute % 1440 },
            Stop::Never => Stop::Never,
        };
        let every = secs(self.repeat.every);
        self.repeat = if every > 0.0 { Repeat { every: every.max(1.0), times: self.repeat.times } } else { Repeat::default() };
        let label = if self.name.is_empty() { "без имени".to_string() } else { format!("«{}»", self.name) };
        match &mut self.act {
            Act::Track { path } if path.trim().is_empty() => return Err(format!("Событие {label}: не выбран трек")),
            Act::Text { text } => {
                *text = text.trim().chars().take(MAX_TEXT).collect();
                if text.is_empty() {
                    return Err(format!("Событие {label}: пустой текст"));
                }
            }
            Act::Script { script, end } => {
                for s in [&*script, &*end].into_iter().filter(|s| !s.trim().is_empty()) {
                    crate::control::script::parse(s).map_err(|e| format!("Событие {label}: {e}"))?;
                }
                if script.trim().is_empty() {
                    return Err(format!("Событие {label}: пустой скрипт"));
                }
            }
            Act::Announce { text, file } => {
                let p = Phrase { text: std::mem::take(text), file: file.take() }.cleaned();
                if p.is_empty() {
                    return Err(format!("Событие {label}: пустой анонс"));
                }
                (*text, *file) = (p.text, p.file);
                // Nothing to stop.
                self.stop = Stop::Never;
            }
            Act::Track { .. } | Act::Slides => {}
        }
        Ok(self)
    }
}

impl Schedule {
    /// Checked, every event with its own id.
    fn cleaned(self) -> Result<Schedule, String> {
        if self.events.len() > MAX_EVENTS {
            return Err(format!("Не больше {MAX_EVENTS} событий"));
        }
        let mut seen = std::collections::HashSet::new();
        let mut next = self.events.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        let mut events = Vec::with_capacity(self.events.len());
        for mut e in self.events {
            if e.id == 0 || !seen.insert(e.id) {
                e.id = next;
                seen.insert(next);
                next += 1;
            }
            events.push(e.cleaned()?);
        }
        Ok(Schedule { name: self.name.trim().chars().take(80).collect(), events })
    }
}

// ------------------------------------------------------------- running --

/// What the schedule asks for now.
#[derive(Clone, Debug, PartialEq)]
pub enum Fire {
    Start { id: u64, until: Option<f64> },
    Stop { id: u64 },
}

/// A running schedule: where each event is in its starts, and what is on.
#[derive(Clone, Debug, Default)]
pub struct Run {
    /// Unix seconds it started.
    pub since: f64,
    /// Each event: what its starts count from, and the next one.
    next: HashMap<u64, (f64, u32)>,
    /// Events going on, and when they stop.
    active: HashMap<u64, Option<f64>>,
}

impl Run {
    pub fn new(since: f64) -> Run {
        Run { since, ..Run::default() }
    }

    /// The event was added or changed: its starts count from now.
    fn renew(&mut self, id: u64, now: f64) {
        self.next.insert(id, (now, 0));
    }

    fn place(&self, id: u64) -> (f64, u32) {
        self.next.get(&id).copied().unwrap_or((self.since, 0))
    }

    /// What is due at `now`: stops first, then starts. A start missed by
    /// long (the computer slept) is let go; of several missed, the last.
    pub fn due(&mut self, events: &[Event], now: f64, tz: &TimeZone) -> Vec<Fire> {
        let mut out = Vec::new();
        let mut ended: Vec<u64> = self.active.iter().filter(|(_, u)| u.is_some_and(|u| u <= now)).map(|(id, _)| *id).collect();
        ended.sort_unstable();
        for id in ended {
            self.active.remove(&id);
            out.push(Fire::Stop { id });
        }
        for e in events.iter().filter(|e| e.on) {
            let (origin, mut k) = self.place(e.id);
            let mut due = None;
            while let Some(t) = e.start(k, origin, tz).filter(|t| *t <= now) {
                due = Some(t);
                k += 1;
            }
            self.next.insert(e.id, (origin, k));
            let Some(t) = due.filter(|t| now - t <= LATE) else { continue };
            let until = e.end(t, tz);
            if until.is_some_and(|u| u <= now) {
                continue;
            }
            if self.active.remove(&e.id).is_some() {
                out.push(Fire::Stop { id: e.id });
            }
            self.active.insert(e.id, until);
            out.push(Fire::Start { id: e.id, until });
        }
        out
    }

    /// Started by hand.
    pub fn started(&mut self, id: u64, until: Option<f64>) {
        self.active.insert(id, until);
    }

    /// Stopped by hand, or gone from the schedule.
    pub fn stopped(&mut self, id: u64) -> bool {
        self.active.remove(&id).is_some()
    }

    /// The starts of `e` between `from` and `to` (at most 50).
    pub fn upcoming(&self, e: &Event, from: f64, to: f64, tz: &TimeZone) -> Vec<(f64, Option<f64>)> {
        let (origin, mut k) = self.place(e.id);
        let mut out = Vec::new();
        while let Some(t) = e.start(k, origin, tz) {
            if t > to || out.len() >= 50 {
                break;
            }
            if t >= from {
                out.push((t, e.end(t, tz)));
            }
            k += 1;
        }
        out
    }
}

// -------------------------------------------------------------- tracks --

/// What the track player asks for.
#[derive(Debug, PartialEq)]
pub enum Do {
    StopAutomix,
    StartAutomix,
    Load(usize, String),
    OwnTempo(usize),
    Seek(usize, f64),
    Play(usize),
    Pause(usize),
    Crossfader(f32),
    /// Could not: why (for the window).
    Problem(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Wanted,
    Loading { deck: usize, since: f64 },
    Fading { deck: usize, from: usize, start: f64 },
    Playing { deck: usize },
}

/// Puts a scheduled track on: a free deck of A and B, brought in over the
/// one playing. Automix makes way, and starts again when the track is over.
#[derive(Clone, Debug, Default)]
pub struct Player {
    phase: Phase,
    /// The event it plays for, and the track.
    event: u64,
    path: String,
    /// Automix was on: start it again after.
    automix: bool,
    stop: bool,
}

impl Player {
    pub fn want(&mut self, event: u64, path: String) {
        self.phase = Phase::Wanted;
        (self.event, self.path, self.stop) = (event, path, false);
    }

    /// The event stopped: so does its track.
    pub fn stop(&mut self, event: u64) {
        if self.event == event && self.phase != Phase::Idle {
            self.stop = true;
        }
    }

    pub fn busy(&self) -> bool {
        self.phase != Phase::Idle
    }

    fn done(&mut self, out: &mut Vec<Do>) {
        self.phase = Phase::Idle;
        self.stop = false;
        if std::mem::take(&mut self.automix) {
            out.push(Do::StartAutomix);
        }
    }

    /// One look at decks A and B; `automix`: the deck Automix plays from, if
    /// it is on; `karaoke`: a singer has the decks; `now` in seconds.
    pub fn step(&mut self, decks: &[DeckView; 2], automix: Option<usize>, karaoke: bool, now: f64) -> Vec<Do> {
        let mut out = Vec::new();
        match self.phase.clone() {
            Phase::Idle => {}
            Phase::Wanted => {
                if self.stop {
                    self.done(&mut out);
                    return out;
                }
                if karaoke {
                    out.push(Do::Problem("идёт караоке".into()));
                    self.done(&mut out);
                    return out;
                }
                let deck = match automix {
                    Some(c) => 1 - c,
                    None => match (decks[0].playing, decks[1].playing) {
                        (false, _) => 0,
                        (true, false) => 1,
                        (true, true) => {
                            out.push(Do::Problem("обе деки A и B играют".into()));
                            self.done(&mut out);
                            return out;
                        }
                    },
                };
                if automix.is_some() {
                    self.automix = true;
                    out.push(Do::StopAutomix);
                }
                out.push(Do::Load(deck, self.path.clone()));
                self.phase = Phase::Loading { deck, since: now };
            }
            Phase::Loading { deck, since } => {
                let d = &decks[deck];
                if self.stop || d.failed.as_deref() == Some(self.path.as_str()) || now - since > LOAD_TIMEOUT {
                    if !self.stop {
                        out.push(Do::Problem("трек не загрузился".into()));
                    }
                    self.done(&mut out);
                } else if d.path.as_deref() == Some(self.path.as_str()) {
                    out.extend([Do::OwnTempo(deck), Do::Seek(deck, 0.0), Do::Play(deck)]);
                    let from = 1 - deck;
                    if decks[from].playing {
                        out.push(Do::Crossfader(crate::automix::side(from)));
                        self.phase = Phase::Fading { deck, from, start: now };
                    } else {
                        out.push(Do::Crossfader(crate::automix::side(deck)));
                        self.phase = Phase::Playing { deck };
                    }
                }
            }
            Phase::Fading { deck, from, start } => {
                let t = ((now - start) / FADE_SECS).clamp(0.0, 1.0) as f32;
                let (a, b) = (crate::automix::side(from), crate::automix::side(deck));
                out.push(Do::Crossfader(a + (b - a) * t));
                if t >= 1.0 {
                    out.push(Do::Pause(from));
                    self.phase = Phase::Playing { deck };
                }
            }
            Phase::Playing { deck } => {
                let d = &decks[deck];
                let ended = !d.playing && d.duration > 0.0 && d.position >= d.duration - 0.05;
                // The DJ put something else on: not ours any more.
                let replaced = d.path.as_deref() != Some(self.path.as_str());
                if self.stop || ended || replaced {
                    if self.stop && !replaced && d.playing {
                        out.push(Do::Pause(deck));
                    }
                    self.done(&mut out);
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------- runtime --

/// The words on the video screen.
#[derive(Debug, Default)]
struct Words {
    /// Whose they are (0: a guest's message; events' ids start at 1).
    on: Option<(u64, String)>,
    /// An event's words a guest's message covers for its few seconds.
    under: Option<(u64, String)>,
}

impl Words {
    /// Event `id` puts its words on. The event whose place that was, if
    /// there was one: it is over.
    fn start(&mut self, id: u64, text: String) -> Option<u64> {
        let before = std::mem::take(self);
        self.on = Some((id, text));
        [before.on, before.under].into_iter().flatten().map(|w| w.0).find(|&b| b != 0 && b != id)
    }

    /// Event `id` takes its words off, covered or not; whether the screen
    /// changes.
    fn stop(&mut self, id: u64) -> bool {
        self.under.take_if(|w| w.0 == id);
        self.on.take_if(|w| w.0 == id).is_some()
    }

    /// A guest's message, over the event's words, or (None) off them again;
    /// whether the screen changes.
    fn guest(&mut self, text: Option<String>) -> bool {
        let theirs = self.on.as_ref().is_some_and(|w| w.0 == 0);
        match text {
            Some(t) => {
                let was = self.on.replace((0, t));
                if !theirs {
                    self.under = was;
                }
                true
            }
            // (An event has put its own there since.)
            None if !theirs => false,
            None => {
                self.on = self.under.take();
                true
            }
        }
    }
}

#[derive(Default)]
pub struct Scheduler {
    book: Mutex<Book>,
    run: Mutex<Option<Run>>,
    player: Mutex<Player>,
    message: Mutex<Words>,
    /// Last look (unix seconds): a few a second is plenty.
    last: Mutex<f64>,
}

impl Scheduler {
    /// A scheduled track is being started or played on deck A or B.
    pub fn playing_track(&self) -> bool {
        self.player.lock().unwrap().busy()
    }

    pub fn load(dir: &Path) -> Scheduler {
        let book = std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice::<Book>(&b).ok()).unwrap_or_default();
        Scheduler { book: Mutex::new(book), ..Scheduler::default() }
    }

    pub fn running(&self) -> bool {
        self.run.lock().unwrap().is_some()
    }

    /// The words on the video screen now.
    pub fn message(&self) -> Option<String> {
        self.message.lock().unwrap().on.as_ref().map(|m| m.1.clone())
    }
}

fn save(st: &AppState) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(&*st.schedule.book.lock().unwrap()).map_err(|e| e.to_string())?;
    let dir = &st.paths.data;
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, dir.join(FILE))).map_err(|e| format!("Расписание не сохранилось: {e}"))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Upcoming {
    pub id: u64,
    /// Unix seconds.
    pub at: f64,
    pub until: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub schedule: Schedule,
    /// Names of the kept schedules.
    pub saved: Vec<String>,
    /// Unix seconds the schedule started, while it runs.
    pub since: Option<f64>,
    /// Events going on.
    pub active: Vec<u64>,
    /// Starts in the next hours, soonest first.
    pub upcoming: Vec<Upcoming>,
}

fn view(st: &AppState) -> View {
    let book = st.schedule.book.lock().unwrap().clone();
    let run = st.schedule.run.lock().unwrap().clone();
    let t = now();
    let tz = TimeZone::system();
    let plan = run.clone().unwrap_or_else(|| Run::new(t));
    let mut upcoming: Vec<Upcoming> = book
        .current
        .events
        .iter()
        .filter(|e| e.on)
        .flat_map(|e| plan.upcoming(e, t, t + AHEAD, &tz).into_iter().map(|(at, until)| Upcoming { id: e.id, at, until }))
        .collect();
    upcoming.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut active: Vec<u64> = run.as_ref().map(|r| r.active.keys().copied().collect()).unwrap_or_default();
    active.sort_unstable();
    View { schedule: book.current, saved: book.saved.iter().map(|s| s.name.clone()).collect(), since: run.map(|r| r.since), active, upcoming }
}

fn changed(app: &AppHandle, st: &AppState) {
    let _ = app.emit("schedule", view(st));
}

fn event(st: &AppState, id: u64) -> Option<Event> {
    st.schedule.book.lock().unwrap().current.events.iter().find(|e| e.id == id).cloned()
}

fn label(e: &Event) -> String {
    if e.name.is_empty() {
        match &e.act {
            Act::Track { path } => Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            Act::Text { text } => text.chars().take(30).collect(),
            Act::Script { script, .. } => script.chars().take(30).collect(),
            Act::Announce { text, file } => Phrase { text: text.clone(), file: file.clone() }.label(),
            Act::Slides => "Слайды".into(),
        }
    } else {
        e.name.clone()
    }
}

/// The words on the screen changed: tell the windows.
fn tell_message(app: &AppHandle, st: &AppState) {
    let _ = app.emit("video-message", st.schedule.message());
}

/// Words of nobody's event (a guest's message) on the video screen, or
/// (None) off it again: an event's words they covered come back, unless
/// that event has stopped meanwhile.
pub fn show(app: &AppHandle, st: &AppState, text: Option<String>) {
    let new = st.schedule.message.lock().unwrap().guest(text);
    if new {
        tell_message(app, st);
    }
}

fn run_script(app: &AppHandle, st: &AppState, id: u64, src: &str) {
    if src.trim().is_empty() {
        return;
    }
    let effects = {
        let mut rt = st.control.lock().unwrap();
        rt.world.now = st.started.elapsed().as_secs_f64();
        let key = format!("schedule:{id}");
        let mut e = rt.press(&key, src, 0, Input::Press);
        e.extend(rt.release(&key));
        e
    };
    crate::control::apply(app, effects);
}

/// The event is no longer going on (its track ended, other words took
/// its place on the screen).
fn over(st: &AppState, id: u64) {
    if let Some(r) = st.schedule.run.lock().unwrap().as_mut() {
        r.stopped(id);
    }
}

/// Event `id` lost its place to something else (the DJ switched its slides
/// off): the window shows it.
pub fn gone(app: &AppHandle, id: u64) {
    let st = app.state::<AppState>();
    over(&st, id);
    changed(app, &st);
}

/// Do what the schedule asks.
fn perform(app: &AppHandle, st: &AppState, fire: Fire) {
    let id = match fire {
        Fire::Start { id, .. } | Fire::Stop { id } => id,
    };
    let Some(e) = event(st, id) else { return };
    match fire {
        Fire::Start { .. } => {
            log::info!("schedule: {} starts", label(&e));
            let _ = app.emit("schedule-fired", label(&e));
            match &e.act {
                Act::Track { path } => {
                    // Another event's track makes way: that one is over.
                    let before = {
                        let mut p = st.schedule.player.lock().unwrap();
                        let before = p.busy().then_some(p.event).filter(|&b| b != id);
                        p.want(id, path.clone());
                        before
                    };
                    if let Some(b) = before {
                        over(st, b);
                    }
                }
                Act::Text { text } => {
                    let before = st.schedule.message.lock().unwrap().start(id, text.clone());
                    if let Some(b) = before {
                        over(st, b);
                    }
                    tell_message(app, st);
                    if !crate::video::is_open(app, crate::video::Screen::Video) {
                        let _ = app.emit("schedule-problem", format!("Расписание: текст «{}» — откройте окно видео, чтобы его было видно", label(&e)));
                    }
                }
                Act::Script { script, end } => {
                    run_script(app, st, id, script);
                    // Nothing to stop: done as soon as it ran.
                    if e.stop == Stop::Never && end.trim().is_empty() {
                        over(st, id);
                    }
                }
                Act::Announce { text, file } => {
                    // (The voice is made on a thread of its own.)
                    let p = Phrase { text: text.clone(), file: file.clone() };
                    crate::announce::say_later(app, p.clone(), move |app, e| {
                        let _ = app.emit("schedule-problem", crate::announce::not_said(&p, &e));
                    });
                    over(st, id);
                }
                Act::Slides => {
                    let (before, wrong) = crate::slides::by_event(app, id);
                    if let Some(b) = before {
                        over(st, b);
                    }
                    let closed = !crate::video::is_open(app, crate::video::Screen::Video);
                    let wrong = wrong.or_else(|| closed.then(|| "Расписание: слайды — откройте окно видео, чтобы их было видно".into()));
                    if let Some(w) = wrong {
                        let _ = app.emit("schedule-problem", w);
                    }
                }
            }
        }
        Fire::Stop { .. } => {
            log::info!("schedule: {} stops", label(&e));
            stop_old(app, st, &e);
        }
    }
}

/// A few times a second (from the status thread): start and stop what is
/// due, and bring a scheduled track in.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    let sch = &st.schedule;
    let busy = sch.player.lock().unwrap().busy();
    if !busy && !sch.running() {
        return;
    }
    let t = now();
    {
        let mut last = sch.last.lock().unwrap();
        if (t - *last).abs() < 0.25 {
            return;
        }
        *last = t;
    }
    let fires = {
        let events = sch.book.lock().unwrap().current.events.clone();
        match sch.run.lock().unwrap().as_mut() {
            Some(r) => r.due(&events, t, &TimeZone::system()),
            None => Vec::new(),
        }
    };
    let mut fired = !fires.is_empty();
    for f in fires {
        perform(app, &st, f);
    }
    if sch.player.lock().unwrap().busy() {
        // The track over: the window shows it.
        fired |= play(app, &st, snap);
    }
    if fired {
        changed(app, &st);
    }
}

/// One step of a scheduled track; true when it is over.
fn play(app: &AppHandle, st: &AppState, snap: &EngineSnapshot) -> bool {
    let views = crate::karaoke::deck_views(st, snap);
    let automix = {
        let a = st.automix.lock().unwrap();
        a.automix.current().filter(|_| a.automix.on)
    };
    let karaoke = st.karaoke.lock().unwrap().karaoke.now().is_some();
    let (todo, event, done) = {
        let mut p = st.schedule.player.lock().unwrap();
        let todo = p.step(&views, automix, karaoke, st.started.elapsed().as_secs_f64());
        (todo, p.event, !p.busy())
    };
    if done {
        over(st, event);
    }
    for d in todo {
        match d {
            Do::StopAutomix => st.automix.lock().unwrap().automix.stop(),
            Do::StartAutomix => {
                crate::automix::start(st);
            }
            Do::Load(deck, path) => {
                if let Err(e) = crate::commands::start_load(app, deck, path.clone()) {
                    log::warn!("schedule load: {e}");
                    st.decks.lock().unwrap()[deck].failed = Some(path);
                }
            }
            Do::OwnTempo(deck) => {
                st.engine.deck(deck, DeckCmd::SetSync(false));
                st.engine.deck(deck, DeckCmd::SetTempo(0.0));
            }
            Do::Seek(deck, t) => {
                st.engine.deck(deck, DeckCmd::Seek(t));
            }
            Do::Play(deck) => {
                st.engine.deck(deck, DeckCmd::Play);
            }
            Do::Pause(deck) => {
                st.engine.deck(deck, DeckCmd::Pause);
            }
            Do::Crossfader(x) => crate::automix::crossfader(app, st, x),
            Do::Problem(why) => {
                let name = event_label(st, event);
                let _ = app.emit("schedule-problem", format!("Расписание: {name} — {why}"));
            }
        }
    }
    done
}

fn event_label(st: &AppState, id: u64) -> String {
    event(st, id).map(|e| format!("«{}»", label(&e))).unwrap_or_else(|| "событие".into())
}

/// Start or stop the schedule (the action language's `schedule`, too).
pub fn set_running(app: &AppHandle, on: bool) {
    let st = app.state::<AppState>();
    let was = st.schedule.run.lock().unwrap().take();
    if let Some(r) = &was {
        log::info!("schedule stopped");
        // What is on stops, but music keeps playing.
        let mut ids: Vec<u64> = r.active.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            if !matches!(event(&st, id).map(|e| e.act), Some(Act::Track { .. })) {
                perform(app, &st, Fire::Stop { id });
            }
        }
    }
    if on {
        *st.schedule.run.lock().unwrap() = Some(Run::new(now()));
        log::info!("schedule started");
    }
    changed(app, &st);
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn schedule_get(state: State<AppState>) -> View {
    view(&state)
}

/// The current schedule, edited in the window.
#[tauri::command]
pub fn schedule_set(app: AppHandle, state: State<AppState>, schedule: Schedule) -> Result<View, String> {
    let new = schedule.cleaned()?;
    let old = std::mem::replace(&mut state.schedule.book.lock().unwrap().current, new.clone());
    // While it runs: a new or changed event counts from now; one taken
    // away or turned off stops.
    let gone: Vec<u64> = {
        let mut run = state.schedule.run.lock().unwrap();
        let mut gone = Vec::new();
        if let Some(r) = run.as_mut() {
            let t = now();
            for e in &new.events {
                if old.events.iter().find(|o| o.id == e.id) != Some(e) {
                    r.renew(e.id, t);
                }
            }
            for o in &old.events {
                let still = new.events.iter().find(|e| e.id == o.id);
                if still.is_none_or(|e| !e.on || e.act != o.act) && r.active.contains_key(&o.id) {
                    gone.push(o.id);
                }
            }
        }
        gone
    };
    for id in gone {
        // Stopped as it was (the old event says how).
        let o = old.events.iter().find(|o| o.id == id).cloned();
        state.schedule.run.lock().unwrap().as_mut().map(|r| r.stopped(id));
        if let Some(o) = o {
            stop_old(&app, &state, &o);
        }
    }
    save(&state)?;
    changed(&app, &state);
    Ok(view(&state))
}

/// Stop what an event started (it may no longer be in the schedule as it
/// was).
fn stop_old(app: &AppHandle, st: &AppState, o: &Event) {
    match &o.act {
        Act::Track { .. } => st.schedule.player.lock().unwrap().stop(o.id),
        Act::Text { .. } => {
            let ours = st.schedule.message.lock().unwrap().stop(o.id);
            if ours {
                tell_message(app, st);
            }
        }
        Act::Script { end, .. } => run_script(app, st, o.id, end),
        // Said to its end.
        Act::Announce { .. } => {}
        Act::Slides => crate::slides::event_over(app, o.id),
    }
}

#[tauri::command]
pub fn schedule_run(app: AppHandle, on: bool) {
    set_running(&app, on);
}

/// Start (or stop) one event now, by hand.
#[tauri::command]
pub fn schedule_fire(app: AppHandle, state: State<AppState>, id: u64, on: bool) -> Result<(), String> {
    let e = event(&state, id).ok_or("Такого события нет")?;
    if on {
        let until = e.end(now(), &TimeZone::system());
        if let Some(r) = state.schedule.run.lock().unwrap().as_mut() {
            r.started(id, until);
        }
        perform(&app, &state, Fire::Start { id, until });
    } else {
        if let Some(r) = state.schedule.run.lock().unwrap().as_mut() {
            r.stopped(id);
        }
        perform(&app, &state, Fire::Stop { id });
    }
    changed(&app, &state);
    Ok(())
}

/// Keep the current schedule under `name` (replacing one of that name).
#[tauri::command]
pub fn schedule_save(app: AppHandle, state: State<AppState>, name: String) -> Result<View, String> {
    let name: String = name.trim().chars().take(80).collect();
    if name.is_empty() {
        return Err("Дайте расписанию имя".into());
    }
    {
        let mut book = state.schedule.book.lock().unwrap();
        book.current.name.clone_from(&name);
        let copy = book.current.clone();
        match book.saved.iter_mut().find(|s| s.name == name) {
            Some(s) => *s = copy,
            None => book.saved.push(copy),
        }
        book.saved.sort_by_key(|s| s.name.to_lowercase());
    }
    save(&state)?;
    changed(&app, &state);
    Ok(view(&state))
}

/// Make a kept schedule the current one (stopping the one running).
#[tauri::command]
pub fn schedule_open(app: AppHandle, state: State<AppState>, name: String) -> Result<View, String> {
    let s = state.schedule.book.lock().unwrap().saved.iter().find(|s| s.name == name).cloned().ok_or("Нет такого расписания")?;
    if state.schedule.running() {
        set_running(&app, false);
    }
    state.schedule.book.lock().unwrap().current = s;
    save(&state)?;
    changed(&app, &state);
    Ok(view(&state))
}

#[tauri::command]
pub fn schedule_delete(app: AppHandle, state: State<AppState>, name: String) -> Result<View, String> {
    state.schedule.book.lock().unwrap().saved.retain(|s| s.name != name);
    save(&state)?;
    changed(&app, &state);
    Ok(view(&state))
}

/// An empty current schedule (the kept ones stay).
#[tauri::command]
pub fn schedule_clear(app: AppHandle, state: State<AppState>) -> Result<View, String> {
    if state.schedule.running() {
        set_running(&app, false);
    }
    state.schedule.book.lock().unwrap().current = Schedule::default();
    save(&state)?;
    changed(&app, &state);
    Ok(view(&state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz() -> TimeZone {
        TimeZone::fixed(jiff::tz::offset(3))
    }

    /// Unix seconds of a time on 2026-12-18 at +03:00.
    fn at(h: i8, m: i8) -> f64 {
        jiff::civil::date(2026, 12, 18).at(h, m, 0, 0).to_zoned_datetime(tz()).unwrap().timestamp().as_second() as f64
    }

    fn ev(id: u64, when: When) -> Event {
        Event { id, name: format!("e{id}"), act: Act::Text { text: "hi".into() }, when, stop: Stop::Never, repeat: Repeat::default(), on: true }
    }

    #[test]
    fn a_guests_message_covers_an_events_words_only_for_a_while() {
        let mut w = Words::default();
        let on = |w: &Words| w.on.as_ref().map(|m| m.1.clone());
        let is = |t: &str| Some(t.to_string());
        assert_eq!(w.start(5, "Маша!".into()), None);
        // Two of them, one after the other; then the event's come back.
        assert!(w.guest(is("привет")) && w.guest(is("ещё")));
        assert_eq!(on(&w), is("ещё"));
        assert!(w.guest(None));
        assert_eq!(on(&w), is("Маша!"));
        assert!(!w.guest(None), "nothing of a guest's to take off");
        assert_eq!(on(&w), is("Маша!"));
        // The event stopped under it: nothing comes back.
        w.guest(is("привет"));
        assert!(!w.stop(5), "the guest's message stays");
        assert_eq!(on(&w), is("привет"));
        assert!(w.guest(None) && on(&w).is_none());
        // Another event takes the place of both: the one under is over.
        w.start(5, "Маша!".into());
        w.guest(is("привет"));
        assert_eq!(w.start(6, "Салют".into()), Some(5));
        assert!(!w.guest(None), "its time ran out after");
        assert_eq!(on(&w), is("Салют"));
        assert_eq!(w.start(6, "Салют!".into()), None, "itself again");
        assert_eq!(w.start(7, "Торт".into()), Some(6));
        assert!(!w.stop(6) && w.stop(7) && on(&w).is_none());
    }

    #[test]
    fn times_of_day_come_round() {
        assert_eq!(next_at(at(21, 0), 22 * 60 + 30, &tz()), at(22, 30));
        // Past today: tomorrow.
        assert_eq!(next_at(at(23, 0), 22 * 60 + 30, &tz()), at(22, 30) + 86400.0);
        assert_eq!(next_at(at(23, 59), 0, &tz()), at(0, 0) + 86400.0);
        // Now exactly: now.
        assert_eq!(next_at(at(22, 30), 22 * 60 + 30, &tz()), at(22, 30));
    }

    #[test]
    fn events_start_stop_and_repeat() {
        let t0 = at(21, 0);
        let mut text = ev(1, When::After { secs: 60.0 });
        text.stop = Stop::For { secs: 30.0 };
        let mut jingle = ev(2, When::At { minute: 21 * 60 + 5 });
        jingle.repeat = Repeat { every: 600.0, times: 3 };
        let mut off = ev(3, When::After { secs: 10.0 });
        off.on = false;
        let events = [text, jingle, off];
        let mut r = Run::new(t0);
        assert!(r.due(&events, t0 + 59.0, &tz()).is_empty());
        assert_eq!(r.due(&events, t0 + 60.0, &tz()), [Fire::Start { id: 1, until: Some(t0 + 90.0) }]);
        assert!(r.due(&events, t0 + 61.0, &tz()).is_empty(), "once");
        assert_eq!(r.due(&events, t0 + 90.0, &tz()), [Fire::Stop { id: 1 }]);
        // 21:05, 21:15, 21:25 and no more.
        let starts: Vec<f64> = (0..40).map(|m| t0 + 60.0 * m as f64).filter(|t| r.due(&events, *t, &tz()).contains(&Fire::Start { id: 2, until: None })).collect();
        assert_eq!(starts, [at(21, 5), at(21, 15), at(21, 25)]);
        // The window's timeline: what is still to come.
        let r2 = Run::new(t0);
        let up = r2.upcoming(&events[1], t0, t0 + 3600.0, &tz());
        assert_eq!(up.iter().map(|u| u.0).collect::<Vec<_>>(), [at(21, 5), at(21, 15), at(21, 25)]);
    }

    #[test]
    fn a_start_missed_while_asleep_is_let_go() {
        let t0 = at(20, 0);
        let mut every = ev(1, When::After { secs: 0.0 });
        every.repeat = Repeat { every: 60.0, times: 0 };
        let once = ev(2, When::After { secs: 100.0 });
        let events = [every, once];
        let mut r = Run::new(t0);
        assert_eq!(r.due(&events, t0, &tz()), [Fire::Start { id: 1, until: None }]);
        // Two hours asleep: the repeating one starts once (the latest), the
        // one long missed does not.
        let f = r.due(&events, t0 + 7200.0 + 5.0, &tz());
        assert_eq!(f, [Fire::Stop { id: 1 }, Fire::Start { id: 1, until: None }]);
        assert!(r.due(&events, t0 + 7210.0, &tz()).is_empty());
    }

    #[test]
    fn until_a_time_and_events_added_while_running() {
        let t0 = at(23, 50);
        let mut late = ev(1, When::At { minute: 23 * 60 + 55 });
        late.stop = Stop::Until { minute: 0 };
        let mut r = Run::new(t0);
        assert_eq!(r.due(std::slice::from_ref(&late), at(23, 55), &tz()), [Fire::Start { id: 1, until: Some(at(0, 0) + 86400.0) }]);
        // Added while running, "in 5 minutes": from when it was added.
        let soon = ev(2, When::After { secs: 300.0 });
        r.renew(2, t0 + 600.0);
        // Past midnight: the first one stops.
        assert_eq!(r.due(std::slice::from_ref(&soon), t0 + 700.0, &tz()), [Fire::Stop { id: 1 }]);
        assert_eq!(r.due(std::slice::from_ref(&soon), t0 + 900.0, &tz()), [Fire::Start { id: 2, until: None }]);
    }

    #[test]
    fn schedules_are_checked() {
        let mut e = ev(0, When::After { secs: -5.0 });
        e.repeat = Repeat { every: 0.2, times: 2 };
        e.stop = Stop::For { secs: 0.0 };
        let s = Schedule { name: " Party ".into(), events: vec![e.clone(), e.clone()] }.cleaned().unwrap();
        assert_eq!(s.name, "Party");
        assert_eq!(s.events.iter().map(|e| e.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(s.events[0].when, When::After { secs: 0.0 });
        assert_eq!(s.events[0].repeat, Repeat { every: 1.0, times: 2 });
        assert_eq!(s.events[0].stop, Stop::Never);
        let bad = Event { act: Act::Script { script: "plya".into(), end: String::new() }, ..ev(1, When::After { secs: 1.0 }) };
        assert!(Schedule { name: String::new(), events: vec![bad] }.cleaned().unwrap_err().contains("e1"));
        let act = |act| Event { act, stop: Stop::For { secs: 60.0 }, ..ev(1, When::After { secs: 1.0 }) }.cleaned();
        let said = act(Act::Announce { text: " Зовём \n к столу ".into(), file: Some(" ".into()) }).unwrap();
        assert_eq!(said.act, Act::Announce { text: "Зовём к столу".into(), file: None });
        assert_eq!(said.stop, Stop::Never, "it ends by itself");
        assert!(act(Act::Announce { text: " ".into(), file: None }).unwrap_err().contains("анонс"));
        assert!(act(Act::Announce { text: String::new(), file: Some("/a.wav".into()) }).is_ok(), "a file says it all");
        assert_eq!(act(Act::Slides).unwrap().stop, Stop::For { secs: 60.0 });
        let empty = Event { act: Act::Track { path: " ".into() }, ..ev(1, When::After { secs: 1.0 }) };
        assert!(Schedule::default().events.is_empty() && Schedule { name: String::new(), events: vec![empty] }.cleaned().is_err());
        // Kept as JSON the window understands.
        let json = serde_json::to_value(&s.events[0]).unwrap();
        assert_eq!(json["act"]["kind"], "text");
        assert_eq!(json["when"]["kind"], "after");
    }

    #[test]
    fn announcements_and_slides_as_the_window_writes_them() {
        let act = |json: &str| {
            let a: Act = serde_json::from_str(json).unwrap();
            assert_eq!(serde_json::from_value::<Act>(serde_json::to_value(&a).unwrap()).unwrap(), a);
            a
        };
        assert_eq!(act(r#"{"kind":"announce","text":"Привет"}"#), Act::Announce { text: "Привет".into(), file: None });
        assert_eq!(act(r#"{"kind":"announce","text":"","file":"/snd/a.wav"}"#), Act::Announce { text: String::new(), file: Some("/snd/a.wav".into()) });
        assert_eq!(act(r#"{"kind":"slides"}"#), Act::Slides);
        assert_eq!(serde_json::to_value(Act::Slides).unwrap(), serde_json::json!({ "kind": "slides" }));
        let name = |act| label(&Event { name: String::new(), act, ..ev(1, When::After { secs: 1.0 }) });
        assert_eq!(name(Act::Slides), "Слайды");
        assert_eq!(name(act(r#"{"kind":"announce","text":"","file":"/snd/К столу.wav"}"#)), "К столу");
    }

    fn deck(path: Option<&str>, playing: bool) -> DeckView {
        DeckView { path: path.map(Into::into), playing, duration: 200.0, position: if playing { 50.0 } else { 0.0 }, ..DeckView::default() }
    }

    #[test]
    fn a_track_comes_in_over_the_one_playing_and_automix_comes_back() {
        let mut p = Player::default();
        p.want(7, "/m/midnight.mp3".into());
        // Automix plays from A: the track goes on B.
        let decks = [deck(Some("/m/a.mp3"), true), deck(None, false)];
        assert_eq!(p.step(&decks, Some(0), false, 0.0), [Do::StopAutomix, Do::Load(1, "/m/midnight.mp3".into())]);
        assert!(p.step(&decks, None, false, 1.0).is_empty(), "still loading");
        let decks = [deck(Some("/m/a.mp3"), true), deck(Some("/m/midnight.mp3"), false)];
        assert_eq!(p.step(&decks, None, false, 2.0), [Do::OwnTempo(1), Do::Seek(1, 0.0), Do::Play(1), Do::Crossfader(-1.0)]);
        let decks = [deck(Some("/m/a.mp3"), true), deck(Some("/m/midnight.mp3"), true)];
        assert_eq!(p.step(&decks, None, false, 3.5), [Do::Crossfader(0.0)]);
        assert_eq!(p.step(&decks, None, false, 5.0), [Do::Crossfader(1.0), Do::Pause(0)]);
        // Over: Automix again.
        let over = [deck(Some("/m/a.mp3"), false), DeckView { position: 200.0, ..deck(Some("/m/midnight.mp3"), false) }];
        assert_eq!(p.step(&over, None, false, 300.0), [Do::StartAutomix]);
        assert!(!p.busy());

        // Stopped by its event: paused.
        p.want(8, "/m/x.mp3".into());
        let free = [deck(None, false), deck(None, false)];
        assert_eq!(p.step(&free, None, false, 0.0), [Do::Load(0, "/m/x.mp3".into())]);
        let on = [deck(Some("/m/x.mp3"), false), deck(None, false)];
        assert_eq!(p.step(&on, None, false, 1.0), [Do::OwnTempo(0), Do::Seek(0, 0.0), Do::Play(0), Do::Crossfader(-1.0)]);
        p.stop(7);
        assert!(p.busy(), "another event's stop");
        p.stop(8);
        let on = [deck(Some("/m/x.mp3"), true), deck(None, false)];
        assert_eq!(p.step(&on, None, false, 30.0), [Do::Pause(0)]);
        assert!(!p.busy());

        // Not while karaoke has the decks, nor with both playing.
        p.want(9, "/m/y.mp3".into());
        assert!(matches!(p.step(&free, None, true, 0.0).as_slice(), [Do::Problem(_)]));
        p.want(9, "/m/y.mp3".into());
        let both = [deck(Some("/m/a.mp3"), true), deck(Some("/m/b.mp3"), true)];
        assert!(matches!(p.step(&both, None, false, 0.0).as_slice(), [Do::Problem(_)]));
    }
}
