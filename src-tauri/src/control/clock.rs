//! MIDI clock out: 24 ticks per beat of the leading deck, locked to the
//! phase of its beats, to the chosen MIDI outputs and (on Mac) to a
//! virtual port "DJ Mode Clock" any music app can listen to.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dj_engine::DeckSnapshot;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::AppState;

pub const PPQN: f64 = 24.0;
const TICK: u8 = 0xF8;
const START: u8 = 0xFA;
const STOP: u8 = 0xFC;
/// Song position pointer: back to the very start.
const SPP_ZERO: [u8; 3] = [0xF2, 0, 0];
/// Seconds over which the clock eases into the deck's phase.
const EASE: f64 = 0.4;
/// Further off than this (in beats) it jumps instead.
const JUMP: f64 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Leader {
    /// The deck that is heard: playing, and the louder in the mix.
    #[default]
    Auto,
    A,
    B,
    C,
    D,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClockSettings {
    pub enabled: bool,
    /// MIDI outputs (port names) the clock goes to.
    pub outputs: Vec<String>,
    /// Mac: a virtual port other apps can listen to.
    pub virtual_port: bool,
    pub leader: Leader,
    /// Send Start and Stop when the leading deck starts and stops.
    pub follow: bool,
    /// Delay the clock by this much (for the sound card's latency), ms.
    pub delay_ms: f64,
}

impl Default for ClockSettings {
    fn default() -> Self {
        ClockSettings { enabled: false, outputs: Vec::new(), virtual_port: true, leader: Leader::Auto, follow: false, delay_ms: 0.0 }
    }
}

/// What the leading deck is doing, from the status thread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Source {
    /// Beats per minute as it plays (0: nothing to follow yet).
    pub bpm: f64,
    /// Its beat (from the grid's first beat) at that moment, while playing.
    pub beat: Option<(Instant, f64)>,
    pub deck: Option<usize>,
}

/// What the clock thread sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Tick,
    Start,
    Stop,
}

/// The clock's own beat, eased toward the deck's; ticks as it passes
/// each 24th of a beat. Pure, for tests.
#[derive(Clone, Debug)]
pub struct Pll {
    pub phase: f64,
    pub bpm: f64,
    next_tick: i64,
    /// Start at this tick (a bar line), once it is reached.
    start_at: Option<i64>,
    pub running: bool,
}

impl Default for Pll {
    fn default() -> Self {
        Pll { phase: 0.0, bpm: 120.0, next_tick: 0, start_at: None, running: false }
    }
}

impl Pll {
    /// Move on by `dt` seconds; `target` is where the deck's beat is now.
    pub fn advance(&mut self, dt: f64, bpm: f64, target: Option<f64>, out: &mut Vec<Event>) {
        if bpm > 0.0 {
            self.bpm = bpm.clamp(20.0, 400.0);
        }
        self.phase += dt * self.bpm / 60.0;
        if let Some(t) = target {
            let err = t - self.phase;
            if err.abs() > JUMP {
                // A seek, a start, a scratch: no burst of ticks to catch up.
                self.phase = t;
                self.next_tick = (t * PPQN).ceil() as i64;
                if let Some(s) = self.start_at {
                    if s < self.next_tick {
                        self.start_at = Some(bar_after(self.next_tick));
                    }
                }
            } else {
                self.phase += err * (dt / EASE).min(1.0);
            }
        }
        while self.phase * PPQN >= self.next_tick as f64 {
            if self.start_at == Some(self.next_tick) {
                self.start_at = None;
                self.running = true;
                out.push(Event::Start);
            }
            out.push(Event::Tick);
            self.next_tick += 1;
            if self.phase * PPQN - self.next_tick as f64 > 2.0 * PPQN {
                self.next_tick = (self.phase * PPQN).ceil() as i64;
            }
        }
    }

    /// Start on the next bar line (or the next tick, `now`).
    pub fn start(&mut self, now: bool) {
        self.start_at = Some(if now { self.next_tick } else { bar_after(self.next_tick) });
    }

    pub fn stop(&mut self, out: &mut Vec<Event>) {
        self.start_at = None;
        if self.running {
            self.running = false;
            out.push(Event::Stop);
        }
    }

    pub fn starting(&self) -> bool {
        self.start_at.is_some()
    }

    /// Seconds until the next tick is due.
    pub fn until_next(&self) -> f64 {
        ((self.next_tick as f64 / PPQN - self.phase) * 60.0 / self.bpm).max(0.0)
    }
}

/// The first tick of the bar (4 beats from the grid's first beat) at or after `tick`.
fn bar_after(tick: i64) -> i64 {
    let bar = (4.0 * PPQN) as i64;
    tick.div_euclid(bar) * bar + if tick.rem_euclid(bar) == 0 { 0 } else { bar }
}

/// Beats per minute and beat of a deck, if it has a grid.
pub fn deck_beat(d: &DeckSnapshot) -> Option<(f64, f64)> {
    let bpm = d.bpm.filter(|b| *b > 0.0 && d.loaded)?;
    let beat = (d.position - d.first_beat) * bpm / 60.0;
    Some((bpm * (1.0 + d.tempo), beat))
}

/// The deck the clock follows. `gains`: how loud each deck is in the mix
/// (fader × crossfader side); `last`: the one it followed so far.
pub fn pick_leader(decks: &[DeckSnapshot], gains: &[f64], leader: Leader, last: Option<usize>) -> Option<usize> {
    let ok = |i: usize| decks.get(i).and_then(deck_beat).is_some();
    let fixed = match leader {
        Leader::Auto => None,
        Leader::A => Some(0),
        Leader::B => Some(1),
        Leader::C => Some(2),
        Leader::D => Some(3),
    };
    if let Some(d) = fixed {
        return ok(d).then_some(d);
    }
    let playing: Vec<usize> = (0..decks.len()).filter(|&i| ok(i) && decks[i].playing).collect();
    // The first of equally loud decks.
    let loudest = playing.iter().copied().reduce(|a, b| if gains[b] > gains[a] { b } else { a });
    match (loudest, last) {
        // Keep the one followed unless another is clearly louder.
        (Some(l), Some(p)) if playing.contains(&p) && gains[l] < gains[p] + 0.1 => Some(p),
        (Some(l), _) => Some(l),
        (None, Some(p)) if ok(p) => Some(p),
        (None, _) => (0..decks.len()).find(|&i| ok(i)),
    }
}

// -------------------------------------------------------------- thread --

const NONE: u8 = 0;
const WANT_START: u8 = 1;
const WANT_STOP: u8 = 2;

#[derive(Default)]
pub struct Clock {
    pub settings: Mutex<ClockSettings>,
    pub source: Mutex<Source>,
    /// Start or stop asked for (by a button or a script).
    want: AtomicU8,
    /// What the window shows: bpm, deck, running.
    pub status: Mutex<ClockStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockStatus {
    pub enabled: bool,
    pub bpm: f64,
    pub deck: Option<usize>,
    pub running: bool,
    pub starting: bool,
    /// The virtual port could not be made.
    pub error: Option<String>,
}

impl Clock {
    pub fn new(settings: ClockSettings) -> Clock {
        Clock { settings: Mutex::new(settings), ..Clock::default() }
    }

    pub fn request(&self, start: bool) {
        self.want.store(if start { WANT_START } else { WANT_STOP }, Ordering::Relaxed);
    }
}

/// From the status thread: follow the leading deck.
pub fn follow(app: &AppHandle, decks: &[DeckSnapshot], gains: &[f64]) {
    let st = app.state::<AppState>();
    let s = st.clock.settings.lock().unwrap().clone();
    if !s.enabled {
        return;
    }
    let mut src = st.clock.source.lock().unwrap();
    let deck = pick_leader(decks, gains, s.leader, src.deck);
    let was_playing = src.beat.is_some();
    *src = match deck.and_then(|d| decks.get(d)).and_then(|d| deck_beat(d).map(|b| (d, b))) {
        Some((d, (bpm, beat))) => Source { bpm, beat: d.playing.then_some((Instant::now(), beat)), deck },
        None => Source { bpm: src.bpm, beat: None, deck: None },
    };
    if s.follow && src.beat.is_some() != was_playing {
        st.clock.request(src.beat.is_some());
    }
}

/// Start the clock thread. Call once.
pub fn start(app: AppHandle) {
    let _ = std::thread::Builder::new().name("midi-clock".into()).spawn(move || run(app));
}

fn run(app: AppHandle) {
    let st = app.state::<AppState>();
    let mut pll = Pll::default();
    let mut last = Instant::now();
    let mut out = Vec::new();
    let mut port = VirtualPort::default();
    let mut shown = ClockStatus::default();
    loop {
        let s = st.clock.settings.lock().unwrap().clone();
        port.want(s.enabled && s.virtual_port);
        if !s.enabled {
            if pll.running {
                pll.stop(&mut out);
                send(&st, &s, &mut port, &out);
                out.clear();
            }
            set_status(&st, &mut shown, ClockStatus { error: port.error.clone(), ..ClockStatus::default() });
            std::thread::sleep(Duration::from_millis(100));
            last = Instant::now();
            continue;
        }
        let now = Instant::now();
        let dt = (now - last).as_secs_f64().min(0.1);
        last = now;
        let src = *st.clock.source.lock().unwrap();
        let delay = s.delay_ms / 1000.0;
        let target = src.beat.map(|(at, beat)| beat + ((now - at).as_secs_f64() - delay) * src.bpm / 60.0);
        match st.clock.want.swap(NONE, Ordering::Relaxed) {
            WANT_START => {
                if pll.running {
                    pll.stop(&mut out);
                }
                pll.start(src.beat.is_none());
            }
            WANT_STOP => pll.stop(&mut out),
            _ => {}
        }
        pll.advance(dt, src.bpm, target, &mut out);
        if !out.is_empty() {
            send(&st, &s, &mut port, &out);
            out.clear();
        }
        set_status(
            &st,
            &mut shown,
            ClockStatus { enabled: true, bpm: (pll.bpm * 10.0).round() / 10.0, deck: src.deck, running: pll.running, starting: pll.starting(), error: port.error.clone() },
        );
        precise_sleep(pll.until_next().min(0.005));
    }
}

fn set_status(st: &AppState, shown: &mut ClockStatus, now: ClockStatus) {
    if *shown != now {
        *st.clock.status.lock().unwrap() = now.clone();
        *shown = now;
    }
}

fn send(st: &AppState, s: &ClockSettings, port: &mut VirtualPort, events: &[Event]) {
    let mut bytes: Vec<&[u8]> = Vec::with_capacity(events.len() + 1);
    for e in events {
        match e {
            Event::Tick => bytes.push(&[TICK]),
            Event::Start => {
                bytes.push(&SPP_ZERO);
                bytes.push(&[START]);
            }
            Event::Stop => bytes.push(&[STOP]),
        }
    }
    st.midi.send_raw(&s.outputs, &bytes);
    port.send(&bytes);
}

/// Sleep, then spin the last bit: ticks must leave on time.
fn precise_sleep(secs: f64) {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    if secs > 0.0015 {
        std::thread::sleep(Duration::from_secs_f64(secs - 0.001));
    }
    while Instant::now() < end {
        std::thread::yield_now();
    }
}

/// "DJ Mode Clock": a port other apps see as a MIDI source (Mac only).
#[derive(Default)]
struct VirtualPort {
    #[cfg(target_os = "macos")]
    conn: Option<midir::MidiOutputConnection>,
    error: Option<String>,
}

impl VirtualPort {
    #[cfg(target_os = "macos")]
    fn want(&mut self, on: bool) {
        use midir::os::unix::VirtualOutput;
        if on && self.conn.is_none() && self.error.is_none() {
            match midir::MidiOutput::new("DJ Mode").map_err(|e| e.to_string()).and_then(|m| m.create_virtual("DJ Mode Clock").map_err(|e| e.to_string())) {
                Ok(c) => self.conn = Some(c),
                Err(e) => self.error = Some(e),
            }
        } else if !on {
            self.conn = None;
            self.error = None;
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn want(&mut self, _on: bool) {}

    #[cfg(target_os = "macos")]
    fn send(&mut self, bytes: &[&[u8]]) {
        if let Some(c) = &mut self.conn {
            for b in bytes {
                let _ = c.send(b);
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn send(&mut self, _bytes: &[&[u8]]) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pll: &mut Pll, secs: f64, bpm: f64, target: impl Fn(f64) -> Option<f64>) -> Vec<(f64, Event)> {
        let mut t = 0.0;
        let mut got = Vec::new();
        let mut out = Vec::new();
        while t < secs {
            let dt = 0.001;
            t += dt;
            pll.advance(dt, bpm, target(t), &mut out);
            got.extend(out.drain(..).map(|e| (t, e)));
        }
        got
    }

    #[test]
    fn twenty_four_ticks_a_beat() {
        let mut pll = Pll::default();
        let ticks = run(&mut pll, 10.0, 120.0, |_| None).iter().filter(|(_, e)| *e == Event::Tick).count();
        assert!((480..=481).contains(&ticks), "{ticks}");
    }

    #[test]
    fn locks_to_the_deck() {
        // The deck is 0.1 beat ahead of the clock and plays at 126 BPM.
        let mut pll = Pll::default();
        let got = run(&mut pll, 4.0, 126.0, |t| Some(0.1 + t * 126.0 / 60.0));
        assert!((pll.phase - (0.1 + 4.0 * 2.1)).abs() < 0.01, "phase {}", pll.phase);
        // Ticks land on the deck's beats: the last on a whole beat is close to it.
        let beats: Vec<f64> = got.iter().map(|(t, _)| 0.1 + t * 2.1).collect();
        let last = beats.iter().rev().find(|b| (*b * 24.0).fract() < 0.05).unwrap();
        assert!(((last * 24.0) - (last * 24.0).round()).abs() < 0.05);
    }

    #[test]
    fn a_seek_does_not_burst() {
        let mut pll = Pll::default();
        let got = run(&mut pll, 1.0, 120.0, |t| Some(if t < 0.5 { t * 2.0 } else { 64.0 + t * 2.0 }));
        let max_in_a_ms = got.windows(4).filter(|w| w[3].0 - w[0].0 < 0.0015).count();
        assert_eq!(max_in_a_ms, 0, "no run of ticks after the jump");
        assert!((pll.phase - 66.0).abs() < 0.01);
    }

    #[test]
    fn start_on_the_bar() {
        let mut pll = Pll::default();
        // Half way through beat 1 of a bar.
        run(&mut pll, 0.25, 120.0, |_| None);
        pll.start(false);
        let got = run(&mut pll, 3.0, 120.0, |_| None);
        let start = got.iter().position(|(_, e)| *e == Event::Start).expect("started");
        // Started right before the tick of beat 4 (the next bar line), then that tick.
        assert_eq!(got[start + 1].1, Event::Tick);
        let ticks_before = got[..start].iter().filter(|(_, e)| *e == Event::Tick).count();
        assert_eq!(ticks_before, 96 - 13, "the bar line is tick 96");
        assert!(pll.running);
        let mut out = Vec::new();
        pll.stop(&mut out);
        assert_eq!(out, [Event::Stop]);
        pll.stop(&mut out);
        assert_eq!(out.len(), 1, "stops once");
    }

    #[test]
    fn bars() {
        assert_eq!(bar_after(0), 0);
        assert_eq!(bar_after(1), 96);
        assert_eq!(bar_after(96), 96);
        assert_eq!(bar_after(-5), 0);
    }

    fn deck(bpm: Option<f64>, playing: bool) -> DeckSnapshot {
        DeckSnapshot { loaded: true, bpm, playing, position: 10.0, first_beat: 0.5, ..DeckSnapshot::default() }
    }

    #[test]
    fn leading_deck() {
        let gains = [1.0, 1.0];
        let both = [deck(Some(120.0), true), deck(Some(128.0), true)];
        assert_eq!(pick_leader(&both, &gains, Leader::Auto, None), Some(0));
        assert_eq!(pick_leader(&both, &gains, Leader::Auto, Some(1)), Some(1), "keeps the one it follows");
        assert_eq!(pick_leader(&both, &[0.2, 1.0], Leader::Auto, Some(0)), Some(1), "B is heard, A is faded out");
        let only_b = [deck(Some(120.0), false), deck(Some(128.0), true)];
        assert_eq!(pick_leader(&only_b, &gains, Leader::Auto, Some(0)), Some(1));
        let none = [deck(Some(120.0), false), deck(None, false)];
        assert_eq!(pick_leader(&none, &gains, Leader::Auto, Some(0)), Some(0));
        assert_eq!(pick_leader(&none, &gains, Leader::B, None), None, "B has no grid");
        let (bpm, beat) = deck_beat(&DeckSnapshot { tempo: 0.05, ..deck(Some(120.0), true) }).unwrap();
        assert!((bpm - 126.0).abs() < 1e-9 && (beat - 19.0).abs() < 1e-9);
    }
}
