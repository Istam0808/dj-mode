//! Keys, pads and controllers: the action language and what runs it.
//!
//! Scripts run here, next to the engine, so a controller keeps working
//! while the window is hidden; what only the window can do (browsing, pad
//! pages) goes to it as `control-ui` events, and mixer values the window
//! shows come back to it as `control-mixer`. An action that did not work
//! out says why in a `control-note` (see [`note`]).

pub mod clock;
pub mod hid;
pub mod hid_learn;
pub mod midi;
pub mod osc;
pub mod ready;
pub mod run;
pub mod script;
pub mod tosc;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dj_engine::{DeckSnapshot, EngineSnapshot, FX_SLOTS, HOT_CUES, SAVED_LOOPS};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{AppState, UI_DECKS};
use midi::{Act, MidiMap};
use run::{DeckView, Effect, Input, Release, World};
use script::Stmt;

type CmdResult<T> = Result<T, String>;

/// A key and what it does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyBinding {
    /// The physical key (`KeyboardEvent.code`), so any layout works.
    pub code: String,
    #[serde(default)]
    pub shift: bool,
    /// The deck the script is for; None: the mix as a whole.
    #[serde(default)]
    pub deck: Option<usize>,
    pub script: String,
    #[serde(default)]
    pub label: String,
}

/// A pad of the "own" pad page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPad {
    pub label: String,
    pub script: String,
}

fn key(code: &str, shift: bool, deck: Option<usize>, script: &str, label: &str) -> KeyBinding {
    KeyBinding { code: code.into(), shift, deck, script: script.into(), label: label.into() }
}

/// The keys as they were before they became editable.
pub fn default_keymap() -> Vec<KeyBinding> {
    let decks = [
        ("KeyF", "KeyD", "KeyS", "KeyR", "KeyE", "KeyA", "KeyQ", "KeyW", "KeyZ", "KeyX", ["Digit1", "Digit2", "Digit3", "Digit4"]),
        ("KeyJ", "KeyK", "KeyL", "KeyU", "KeyI", "Semicolon", "KeyO", "KeyP", "KeyN", "KeyM", ["Digit7", "Digit8", "Digit9", "Digit0"]),
    ];
    let mut out = Vec::new();
    for (d, (play, cue, sync, loop_, keylock, slip, back, fwd, slow, fast, pads)) in decks.into_iter().enumerate() {
        let d = Some(d);
        out.extend([
            key(play, false, d, "play", "Play / пауза"),
            key(cue, false, d, "cue", "CUE (держать — прослушка)"),
            key(sync, false, d, "sync", "SYNC вкл/выкл"),
            key(loop_, false, d, "loop", "Авто-луп вкл/выкл"),
            key(keylock, false, d, "keylock", "Key Lock вкл/выкл"),
            key(slip, false, d, "slip", "Slip вкл/выкл"),
            key(back, false, d, "jump back", "Прыжок назад"),
            key(fwd, false, d, "jump forward", "Прыжок вперёд"),
            key(slow, false, d, "bend -4", "Притормозить (держать)"),
            key(fast, false, d, "bend 4", "Подогнать (держать)"),
        ]);
        for (i, code) in pads.iter().enumerate() {
            out.push(key(code, false, d, &format!("pad {}", i + 1), &format!("Пэд {} текущей страницы", i + 1)));
        }
        for (i, code) in pads.iter().enumerate() {
            out.push(key(code, true, d, &format!("pad {} shift", i + 1), &format!("Пэд {} с Shift (удалить хот-кью, ролл ¾…)", i + 1)));
        }
    }
    out.extend([
        key("ArrowUp", false, None, "browse -1", "Браузер: вверх"),
        key("ArrowDown", false, None, "browse +1", "Браузер: вниз"),
        key("PageUp", false, None, "browse -10", "Браузер: на страницу вверх"),
        key("PageDown", false, None, "browse +10", "Браузер: на страницу вниз"),
        key("Enter", false, None, "load_free", "Загрузить выбранный на свободную деку"),
        key("ArrowLeft", true, None, "A load", "Загрузить выбранный на деку A"),
        key("ArrowRight", true, None, "B load", "Загрузить выбранный на деку B"),
        key("BracketLeft", false, None, "crossfader -10", "Кроссфейдер влево"),
        key("BracketRight", false, None, "crossfader +10", "Кроссфейдер вправо"),
        key("Backslash", false, None, "crossfader to 0", "Кроссфейдер в центр"),
    ]);
    out
}

/// The "own" pad page to start with: examples of what scripts can do.
pub fn default_pads() -> Vec<UserPad> {
    [
        ("Темп 0", "tempo 0"),
        ("Kill низ", "kill_low"),
        ("Kill середина", "kill_mid"),
        ("Kill верх", "kill_high"),
        ("Луп / выход", "if looping then loop_exit else loop"),
        ("−16 долей", "jump -16"),
        ("+16 долей", "jump 16"),
        ("Сброс EQ", "filter 0; eq_low 0; eq_mid 0; eq_high 0"),
    ]
    .into_iter()
    .map(|(label, script)| UserPad { label: label.into(), script: script.into() })
    .collect()
}

const FILE: &str = "controls.json";
const MIDI_FILE: &str = "midi.json";
const SYNC_FILE: &str = "sync.json";
/// OSC addresses kept for feedback.
const OSC_SEEN: usize = 256;

/// MIDI clock and OSC settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncSettings {
    pub clock: clock::ClockSettings,
    pub osc: osc::OscSettings,
}

impl SyncSettings {
    pub fn load(dir: &Path) -> SyncSettings {
        std::fs::read(dir.join(SYNC_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct MidiStored {
    maps: Vec<MidiMap>,
    /// Ready mappings on and off, steps per turn measured, those copied into
    /// `maps`: see [`ready::Store`].
    ready: BTreeMap<String, bool>,
    turns: BTreeMap<String, u32>,
    adopted: BTreeSet<String>,
}

/// Read one of the files the controllers' settings are in. What cannot be
/// read (from a newer version, or damaged) costs itself: a row or an entry,
/// not the others. Then the file is kept beside as it was: it is written
/// anew as soon as a known controller is plugged in, without anybody asking.
fn read_stored<T: DeserializeOwned + Default>(dir: &Path, file: &str) -> T {
    let bad = dir.join(format!("{file}.bad"));
    let bytes = match std::fs::read(dir.join(file)) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("{file} unreadable: {e}");
                // It cannot be copied, only moved.
                let _ = std::fs::rename(dir.join(file), &bad);
            }
            return T::default();
        }
    };
    let alone = |name: &str, v: Value| serde_json::from_value::<T>(json!({ name: v })).inspect_err(|e| log::warn!("{file}: something in «{name}» left out: {e}")).is_ok();
    let mut whole = true;
    let read = match serde_json::from_slice::<Map<String, Value>>(&bytes) {
        Ok(mut parts) => {
            parts.retain(|name, part| {
                if alone(name, part.clone()) {
                    return true;
                }
                whole = false;
                match part {
                    Value::Array(rows) => rows.retain(|r| alone(name, json!([r]))),
                    Value::Object(entries) => entries.retain(|k, v| alone(name, json!({ k: v }))),
                    _ => return false,
                }
                alone(name, part.clone())
            });
            serde_json::from_value(parts.into()).unwrap_or_default()
        }
        Err(e) => {
            log::warn!("{file} is damaged: {e}");
            whole = bytes.trim_ascii().is_empty();
            T::default()
        }
    };
    if !whole {
        match std::fs::write(&bad, &bytes) {
            Ok(()) => log::warn!("{file} as it was is kept as {}", bad.display()),
            Err(e) => log::warn!("could not keep a copy of {file}: {e}"),
        }
    }
    read
}

/// Write a file whole or not at all.
fn replace(path: &Path, bytes: &[u8]) -> CmdResult<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Не удалось сохранить: {e}")
    })
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(default = "default_keymap")]
    keys: Vec<KeyBinding>,
    #[serde(default = "default_pads")]
    pads: Vec<UserPad>,
}

pub struct Runtime {
    pub world: World,
    /// What to do when a held key, pad or button is let go.
    held: HashMap<String, (Instant, Vec<Release>)>,
    keys: Vec<KeyBinding>,
    pads: Vec<UserPad>,
    parsed: HashMap<String, Option<Stmt>>,
    /// The "own" pads' lights as the window last got them.
    lights: Vec<Vec<Option<bool>>>,
    midi_maps: Vec<MidiMap>,
    /// Ready mappings, and which of them are on.
    ready: ready::Store,
    /// What the connected MIDI devices run: the DJ's own rows, then ready
    /// ones for the controls that are left.
    active: Vec<ready::Row>,
    /// Devices a mapping file has put into its mode: the file, and what
    /// takes them out of it.
    driving: HashMap<String, (String, Vec<Vec<u8>>)>,
    /// 14-bit faders between the two halves of a value.
    halves: midi::Halves,
    hid: hid::HidRun,
    /// Soft takeover: where each mapped fader was last.
    faders: HashMap<String, midi::Fader>,
    /// Lights as the devices last got them.
    leds: HashMap<String, Vec<u8>>,
    /// The app is closing: the lights are out and stay so.
    closing: bool,
    /// OSC addresses that get state back, and what they got last.
    osc_seen: Vec<osc::Command>,
    osc_sent: osc::Sent,
    osc_to: Option<std::net::SocketAddr>,
}

impl Runtime {
    pub fn load(dir: &Path) -> Runtime {
        let stored: Option<Stored> = std::fs::read(dir.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let (keys, pads) = stored.map_or_else(|| (default_keymap(), default_pads()), |s| (s.keys, s.pads));
        let midi: MidiStored = read_stored(dir, MIDI_FILE);
        let mut ready = ready::Store::load(dir);
        (ready.on, ready.turns, ready.adopted) = (midi.ready, midi.turns, midi.adopted);
        Runtime { midi_maps: midi.maps, ready, hid: hid::HidRun::load(dir), ..Runtime::new(keys, pads) }
    }

    fn new(keys: Vec<KeyBinding>, pads: Vec<UserPad>) -> Runtime {
        Runtime {
            world: World::default(),
            held: HashMap::new(),
            keys,
            pads,
            parsed: HashMap::new(),
            lights: Vec::new(),
            midi_maps: Vec::new(),
            ready: ready::Store::default(),
            active: Vec::new(),
            driving: HashMap::new(),
            halves: midi::Halves::new(),
            hid: hid::HidRun::default(),
            faders: HashMap::new(),
            leds: HashMap::new(),
            closing: false,
            osc_seen: Vec::new(),
            osc_sent: HashMap::new(),
            osc_to: None,
        }
    }

    /// A message from OSC.
    pub fn osc_in(&mut self, cmd: &osc::Command) -> Vec<Effect> {
        if cmd.feedback.is_some() && !self.osc_seen.iter().any(|c| c.id == cmd.id) {
            if self.osc_seen.len() >= OSC_SEEN {
                self.osc_seen.remove(0);
            }
            self.osc_seen.push(cmd.clone());
        }
        // Send the real state back even if it did not change: a toggle on
        // a tablet flips itself and must be put right.
        self.osc_sent.remove(cmd.id.trim_start_matches("osc:"));
        match cmd.act {
            osc::Act::Tap => {
                let mut out = self.press(&cmd.id, &cmd.script, cmd.deck, Input::Press);
                out.extend(self.release(&cmd.id));
                out
            }
            osc::Act::Press => self.press(&cmd.id, &cmd.script, cmd.deck, Input::Press),
            osc::Act::Release => self.release(&cmd.id),
            osc::Act::Input(i) => self.press(&cmd.id, &cmd.script, cmd.deck, i),
        }
    }

    /// State for OSC that changed since it was last sent to `to`.
    pub fn osc_feedback(&mut self, to: std::net::SocketAddr, info: &[osc::DeckInfo]) -> Vec<(String, rosc::OscType)> {
        if self.osc_to != Some(to) {
            self.osc_to = Some(to);
            self.osc_sent.clear();
            // A layout of ours shows how things stand before anything on it
            // was touched.
            for c in tosc::addresses().iter().filter_map(|a| osc::command(a, &[])) {
                if c.feedback.is_some() && self.osc_seen.len() < OSC_SEEN && !self.osc_seen.iter().any(|s| s.id == c.id) {
                    self.osc_seen.push(c);
                }
            }
        }
        let mut all = osc::info_messages(info);
        for c in self.osc_seen.clone() {
            let Some(stmt) = self.parsed(&c.show) else { continue };
            let v = match c.feedback {
                Some(osc::Feedback::Level) => run::position(&self.world, &stmt, c.deck),
                Some(osc::Feedback::Light) => run::light(&self.world, &stmt, c.deck).map(|on| if on { 1.0 } else { 0.0 }),
                None => None,
            };
            if let Some(v) = v {
                let addr = c.id.trim_start_matches("osc:").to_string();
                all.push((addr, rosc::OscType::Float(((v * 1000.0).round() / 1000.0) as f32)));
            }
        }
        all.retain(|(addr, v)| {
            if self.osc_sent.get(addr) == Some(v) {
                return false;
            }
            self.osc_sent.insert(addr.clone(), v.clone());
            true
        });
        all
    }


    /// A message from a device: run what is mapped to it.
    pub fn midi_in(&mut self, device: &str, m: &midi::Msg) -> Vec<Effect> {
        let mut out = self.midi_msg(device, m);
        if let Some(both) = midi::join14(&mut self.halves, device, m) {
            out.extend(self.midi_msg(device, &both));
        }
        out
    }

    fn midi_msg(&mut self, device: &str, m: &midi::Msg) -> Vec<Effect> {
        let rows = self.active.iter().filter(|r| r.device == device && r.map.matches(device, m));
        let hits: Vec<_> =
            rows.filter_map(|r| Some((r.id.clone(), r.stmt.clone(), r.map.deck.unwrap_or(0), r.map.takeover, midi::act(r.map.mode, m)?))).collect();
        hits.into_iter().flat_map(|(id, stmt, deck, takeover, act)| self.run_act(&id, &stmt, deck, takeover, act)).collect()
    }

    /// A control of a device was moved: run its script.
    fn run_act(&mut self, id: &str, stmt: &Stmt, deck: usize, takeover: bool, act: Act) -> Vec<Effect> {
        let input = match act {
            Act::Press => Input::Press,
            Act::Release => return self.release(id),
            Act::Input(i) => i,
        };
        if let (Input::Abs(x), true) = (input, takeover) {
            let prev = self.faders.get(id).copied();
            let now = self.world.now;
            let took = run::position(&self.world, stmt, deck).is_none_or(|p| midi::takes_over(prev, p, x, now));
            self.faders.insert(id.to_string(), midi::Fader { x, at: now, took });
            if !took {
                return Vec::new();
            }
        }
        self.press_stmt(id, stmt, deck, input)
    }

    /// Lights that changed since the devices last got them.
    pub fn midi_leds(&mut self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        if self.closing {
            return out;
        }
        // (Of two rows for one control the first has its light.)
        let mut seen = HashSet::new();
        for r in self.active.iter().filter(|r| r.map.led && seen.insert(r.led.as_str())) {
            let deck = r.map.deck.unwrap_or(0);
            let own = run::light_color(&self.world, &r.stmt, deck);
            let Some(bytes) = r.map.led_message(run::light(&self.world, &r.stmt, deck), own, r.scheme.as_deref()) else { continue };
            if self.leds.get(&r.led) != Some(&bytes) {
                self.leds.insert(r.led.clone(), bytes.clone());
                out.push((r.device.clone(), bytes));
            }
        }
        out
    }

    /// Some pad shines in the colour of its hot cue.
    fn wants_colors(&self) -> bool {
        self.active.iter().any(ready::Row::colored) || self.hid.colored()
    }

    /// Send every light again (a device came, the mapping changed).
    pub fn midi_leds_reset(&mut self) {
        self.leds.clear();
    }

    /// Where a fader script stands for a deck (0…1), for the phone remote.
    pub fn level(&mut self, src: &str, deck: usize) -> Option<f64> {
        let stmt = self.parsed(src)?;
        run::position(&self.world, &stmt, deck)
    }

    /// The "own" pads, for the phone remote.
    pub fn user_pads(&self) -> &[UserPad] {
        &self.pads
    }

    /// Their lights for a deck.
    pub fn user_pad_lights(&mut self, deck: usize) -> Vec<Option<bool>> {
        self.pads.clone().iter().map(|p| self.parsed(&p.script).and_then(|s| run::light(&self.world, &s, deck))).collect()
    }

    /// Light of each "own" pad, per deck.
    fn pad_lights(&mut self) -> Vec<Vec<Option<bool>>> {
        let scripts: Vec<Option<Stmt>> = self.pads.clone().iter().map(|p| self.parsed(&p.script)).collect();
        (0..UI_DECKS).map(|d| scripts.iter().map(|s| s.as_ref().and_then(|s| run::light(&self.world, s, d))).collect()).collect()
    }

    fn save(&self, dir: &Path) -> CmdResult<()> {
        let b = serde_json::to_vec_pretty(&Stored { keys: self.keys.clone(), pads: self.pads.clone() }).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(FILE), b).map_err(|e| format!("Не удалось сохранить: {e}"))
    }

    fn save_midi(&self, dir: &Path) -> CmdResult<()> {
        let r = &self.ready;
        let stored = MidiStored { maps: self.midi_maps.clone(), ready: r.on.clone(), turns: r.turns.clone(), adopted: r.adopted.clone() };
        replace(&dir.join(MIDI_FILE), &serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?)
    }

    fn parsed(&mut self, src: &str) -> Option<Stmt> {
        if self.parsed.len() > 512 {
            self.parsed.clear();
        }
        self.parsed.entry(src.to_string()).or_insert_with(|| script::parse(src).ok()).clone()
    }

    /// Run `src` for the control `id` (a key, a pad, a button).
    pub fn press(&mut self, id: &str, src: &str, deck: usize, input: Input) -> Vec<Effect> {
        match self.parsed(src) {
            Some(stmt) => self.press_stmt(id, &stmt, deck, input),
            None => Vec::new(),
        }
    }

    fn press_stmt(&mut self, id: &str, stmt: &Stmt, deck: usize, input: Input) -> Vec<Effect> {
        // Pressed again before it was let go: let go first.
        let mut out = if input == Input::Press { self.release(id) } else { Vec::new() };
        let (now, release) = run::press(&mut self.world, stmt, deck, input);
        out.extend(now);
        if input == Input::Press {
            self.held.insert(id.to_string(), (Instant::now(), release));
        }
        out
    }

    pub fn release(&mut self, id: &str) -> Vec<Effect> {
        match self.held.remove(id) {
            Some((t, list)) => run::release(&mut self.world, list, t.elapsed().as_secs_f64()),
            None => Vec::new(),
        }
    }

    /// Let go of everything whose id starts with `prefix`.
    pub fn release_all(&mut self, prefix: &str) -> Vec<Effect> {
        let ids: Vec<String> = self.held.keys().filter(|k| k.starts_with(prefix)).cloned().collect();
        ids.iter().flat_map(|id| self.release(id)).collect()
    }
}

/// Nobody waits for the answer of a script or a controller: when an action
/// fails, the window tells the user in a toast (`text` is shown as it is).
pub(crate) fn note(app: &AppHandle, text: impl Into<String>) {
    let _ = app.emit("control-note", text.into());
}

/// Send what scripts did to the engine and the window.
pub fn apply(app: &AppHandle, effects: Vec<Effect>) {
    if effects.is_empty() {
        return;
    }
    let st = app.state::<AppState>();
    let mut shown = Vec::new();
    for e in effects {
        match e {
            Effect::Deck(d, a) => {
                if matches!(a, crate::commands::DeckAction::SetStemGains(_)) {
                    crate::stems::wanted(app, d);
                }
                if crate::commands::send_deck(&st, d, a).is_err() {
                    note(app, crate::commands::NO_ANSWER);
                }
            }
            Effect::Mixer(a) => crate::commands::send_mixer(&st, a),
            Effect::Shown(s) => shown.push(s),
            Effect::Clock(start) => st.clock.request(start),
            Effect::Video(v) => match v {
                run::VideoAction::Window(on) => crate::video::window(app, crate::video::Screen::Video, Some(on)),
                run::VideoAction::Singer(on) => crate::video::window(app, crate::video::Screen::Singer, Some(on)),
                run::VideoAction::Fx { name, on } => crate::video::set_fx(app, &name, Some(on)),
                run::VideoAction::Slides(on) => {
                    if let Some(why) = crate::slides::by_hand(app, Some(on)) {
                        note(app, why);
                    }
                }
                run::VideoAction::Transition => crate::video::transition(app),
                run::VideoAction::Crossfader(x) => crate::video::set_manual(app, x as f32),
            },
            Effect::Karaoke(k) => match k {
                run::KaraokeAction::Next => {
                    if let Err(e) = crate::karaoke::sing(app, &st, None) {
                        let _ = app.emit("karaoke-problem", e);
                    }
                }
                run::KaraokeAction::Skip => st.karaoke.lock().unwrap().karaoke.skip(),
                run::KaraokeAction::Censor(on) => crate::censor::set_on(app, on),
            },
            Effect::Schedule(on) => crate::schedule::set_running(app, on),
            Effect::Announce(n) => crate::announce::by_script(app, n),
            Effect::PhraseSync(d) => {
                // (That it jumped can be seen.)
                if let Err(e) = crate::phrases::align_deck(&st, d) {
                    note(app, e);
                }
            }
            Effect::LinkTracks { from, to, on } => {
                let said = crate::tracklinks::link_decks(app, from, to, on);
                note(app, said.unwrap_or_else(|e| e));
            }
            Effect::TimecodeMode(d, mode) => {
                if let Err(e) = crate::timecode::set_mode(app, d, mode) {
                    note(app, e);
                }
            }
            Effect::Scratch(a) => {
                if let Err(e) = scratch(app, &st, a) {
                    note(app, e);
                }
            }
            Effect::Ui(u) => {
                let _ = app.emit("control-ui", u);
            }
        }
    }
    if !shown.is_empty() {
        let _ = app.emit("control-mixer", shown);
    }
}

fn scratch(app: &AppHandle, st: &AppState, a: run::ScratchAction) -> CmdResult<()> {
    use crate::{scratch, scratch_bank};
    use run::ScratchAction as A;
    match a {
        A::Pad { deck, pad, down } => scratch::press(st, deck, pad, down),
        A::Stop(deck) => scratch::stop(st, deck),
        A::Over(on) => scratch::set_over(app, on),
        A::Quantize(on) => scratch::set_quantize(app, on),
        A::Clone { to } => crate::commands::clone_deck(app.clone(), to ^ 1, to),
        A::Bank { deck, pad } => scratch_bank::put(app, deck, pad),
        A::BankBack(deck) => scratch_bank::back(app, deck),
        A::BankNext => scratch_bank::next(app),
    }
}

fn view(s: &DeckSnapshot) -> DeckView {
    let mut v = DeckView {
        loaded: s.loaded,
        playing: s.playing,
        sync: s.sync,
        quantize: s.quantize,
        key_lock: s.key_lock,
        slip: s.slip,
        metronome: s.metronome,
        pfl: s.pfl,
        looping: s.loop_.as_ref().is_some_and(|l| l.active),
        at_cue: s.loaded && !s.playing && (s.position - s.cue).abs() < 0.01,
        tempo: s.tempo,
        key_shift: s.key_shift,
        position: s.position,
        duration: s.duration,
        roll: s.roll,
        stems: run::StemLevels(s.stem_gains),
        scratch: s.scratch.map(|x| x.id),
        no_reverse: s.no_reverse,
        beat_hold: s.beat_hold,
        timecode_mode: s.timecode_mode,
        ..DeckView::default()
    };
    for (i, h) in s.hot_cues.iter().take(HOT_CUES).enumerate() {
        v.hot_cues[i] = h.is_some();
    }
    for (i, l) in s.saved_loops.iter().take(SAVED_LOOPS).enumerate() {
        v.saved_loops[i] = l.is_some();
    }
    for (i, on) in s.fx_on.iter().take(FX_SLOTS).enumerate() {
        v.fx_on[i] = *on;
    }
    v
}

/// Change what the controllers run, or follow devices coming and going: `f`
/// does the change under the lock (with the connected MIDI devices) and says
/// what to let go of and whether there is something to save. One at a time:
/// the devices must get their commands in the order of the changes.
fn rebuild(app: &AppHandle, f: impl FnOnce(&mut Runtime, &[midi::Device]) -> (Vec<Effect>, bool)) -> CmdResult<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap();
    let st = app.state::<AppState>();
    let devices = st.midi.devices();
    let (effects, change, reports, saved) = {
        let mut rt = st.control.lock().unwrap();
        if rt.closing {
            return Ok(());
        }
        let (effects, keep) = f(&mut rt, &devices);
        let mut change = rt.rebuild(&devices);
        let reports = rt.hid_rebuild(&mut change.news);
        st.hid.follow(&rt);
        let dir = &st.paths.data;
        let saved = if keep || change.news { rt.save_midi(dir).and_then(|_| rt.hid.save(dir)) } else { Ok(()) };
        (effects, change, reports, saved)
    };
    st.midi.send(&change.out);
    st.hid.send(&reports);
    // A device put into another mode has forgotten its lights.
    st.control.lock().unwrap().midi_leds_reset();
    apply(app, effects);
    let _ = app.emit("controllers-changed", ());
    saved
}

/// MIDI devices came or went (`gone`: their names).
pub fn devices_changed(app: &AppHandle, gone: &[String]) {
    let done = rebuild(app, |rt, _| (gone.iter().flat_map(|d| rt.release_all(&format!("midi:{d}:"))).collect(), false));
    if let Err(e) = done {
        log::warn!("MIDI: {e}");
    }
}

/// The app is closing: lights out, and the controllers as they were.
pub fn shutdown(app: &AppHandle) {
    let st = app.state::<AppState>();
    let (out, reports) = {
        let Ok(mut rt) = st.control.lock() else { return };
        rt.closing = true;
        (rt.farewell(), rt.hid_farewell())
    };
    // (Lights that were on their way go first.)
    std::thread::sleep(Duration::from_millis(20));
    st.midi.send(&out);
    st.hid.send(&reports);
    hid::shutdown(app);
}

/// From the status thread: follow the engine, let go of idle jogs.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    static TICKS: AtomicU64 = AtomicU64::new(0);
    let st = app.state::<AppState>();
    // OSC state about 20 times a second, to whoever listens; all of it
    // every 5 s, for a tablet that started listening later.
    let n = TICKS.fetch_add(1, Ordering::Relaxed);
    let osc_to = if n.is_multiple_of(3) { st.osc.target() } else { None };
    let info: Vec<osc::DeckInfo> = match osc_to {
        Some(_) => {
            let slots = st.decks.lock().unwrap();
            snap.decks
                .iter()
                .take(UI_DECKS)
                .enumerate()
                .map(|(i, d)| {
                    let meta = slots.get(i).and_then(|s| s.meta.as_ref());
                    osc::DeckInfo {
                        title: meta.map(|m| m.title.clone()).unwrap_or_default(),
                        artist: meta.map(|m| m.artist.clone()).unwrap_or_default(),
                        bpm: d.bpm.filter(|_| d.loaded).map_or(0.0, |b| b * (1.0 + d.tempo)),
                        position: d.position,
                        duration: d.duration,
                        playing: d.playing,
                    }
                })
                .collect()
        }
        None => Vec::new(),
    };
    let requests = crate::requests::waiting(&st);
    let wants_colors = st.control.lock().unwrap().wants_colors();
    let colors: Option<Vec<_>> = wants_colors.then(|| st.decks.lock().unwrap().iter().map(|s| crate::cues::colors(&s.hot_labels)).collect());
    let (effects, lights, leds, reports, feedback) = {
        let mut rt = st.control.lock().unwrap();
        let w = &mut rt.world;
        for (v, s) in w.decks.iter_mut().zip(&snap.decks) {
            *v = view(s);
        }
        for (v, c) in w.decks.iter_mut().zip(colors.into_iter().flatten()) {
            v.hot_colors = c;
        }
        for (i, on) in snap.master_fx_on.iter().take(FX_SLOTS).enumerate() {
            w.master_fx_on[i] = *on;
        }
        for (lit, on) in w.sampler.iter_mut().zip(&snap.sampler.playing) {
            *lit = *on;
        }
        w.sandbox = snap.sandbox.is_some();
        w.broadcast = st.broadcast.lock().unwrap().is_some();
        w.video_record = st.video_out.on();
        w.video = crate::video::script_view(app);
        w.karaoke = crate::karaoke::script_view(&st);
        w.schedule = st.schedule.running();
        w.announcing = snap.announce.playing;
        w.requests = requests;
        w.now = st.started.elapsed().as_secs_f64();
        let effects = run::idle(w);
        let lights = rt.pad_lights();
        let changed = lights != rt.lights;
        if changed {
            rt.lights = lights.clone();
        }
        let leds = rt.midi_leds();
        let reports = rt.hid_lights();
        if n.is_multiple_of(300) {
            rt.osc_sent.clear();
        }
        let feedback = osc_to.map(|to| (to, rt.osc_feedback(to, &info)));
        (effects, changed.then_some(lights), leds, reports, feedback)
    };
    st.midi.send(&leds);
    st.hid.send(&reports);
    // The clock goes with what the audience hears (in the sandbox, not the
    // rehearsal): how loud each deck is, as the engine has it (fader,
    // crossfader side and curve).
    let heard = snap.heard();
    let gains: Vec<f64> = heard.iter().take(UI_DECKS).map(|d| d.out_gain as f64).collect();
    clock::follow(app, &heard, &gains);
    if let Some((to, messages)) = feedback {
        st.osc.send(to, messages);
    }
    apply(app, effects);
    if let Some(l) = lights {
        let _ = app.emit("control-pad-lights", l);
    }
}

// ------------------------------------------------------------ commands --

/// A key went down or up. Returns whether it is bound.
#[tauri::command]
pub fn control_key(app: AppHandle, state: State<AppState>, code: String, shift: bool, down: bool) -> bool {
    let id = format!("key:{code}");
    let (bound, effects) = {
        let mut rt = state.control.lock().unwrap();
        rt.world.now = state.started.elapsed().as_secs_f64();
        if down {
            match rt.keys.iter().find(|k| k.code == code && k.shift == shift).cloned() {
                Some(k) => (true, rt.press(&id, &k.script, k.deck.unwrap_or(0), Input::Press)),
                None => (false, Vec::new()),
            }
        } else {
            (true, rt.release(&id))
        }
    };
    apply(&app, effects);
    bound
}

/// The window lost focus: let go of every key.
#[tauri::command]
pub fn control_keys_up(app: AppHandle, state: State<AppState>) {
    let effects = state.control.lock().unwrap().release_all("key:");
    apply(&app, effects);
}

/// A pad of the "own" page.
#[tauri::command]
pub fn control_pad(app: AppHandle, state: State<AppState>, index: usize, deck: usize, down: bool) {
    if deck >= UI_DECKS {
        return;
    }
    let id = format!("pad:{deck}:{index}");
    let effects = {
        let mut rt = state.control.lock().unwrap();
        rt.world.now = state.started.elapsed().as_secs_f64();
        match (down, rt.pads.get(index).cloned()) {
            (true, Some(p)) => rt.press(&id, &p.script, deck, Input::Press),
            (false, _) => rt.release(&id),
            _ => Vec::new(),
        }
    };
    apply(&app, effects);
}

/// What the window keeps per deck that scripts need.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckUiState {
    pitch_range: f64,
    vinyl: bool,
    loop_beats: f64,
    jump_beats: f64,
}

#[tauri::command]
pub fn control_ui_state(state: State<AppState>, deck: usize, ui: DeckUiState) {
    let mut rt = state.control.lock().unwrap();
    if let Some(m) = rt.world.mirror.decks.get_mut(deck) {
        m.pitch_range = ui.pitch_range.clamp(0.01, 1.0);
        m.vinyl = ui.vinyl;
        m.loop_beats = ui.loop_beats.clamp(1.0 / 32.0, 128.0);
        m.jump_beats = ui.jump_beats.clamp(1.0 / 32.0, 128.0);
    }
}

/// Is this script right? None, or what is wrong and where.
#[tauri::command]
pub fn control_check(script: String) -> Option<script::ScriptError> {
    script::parse(&script).err()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerbDoc {
    name: &'static str,
    group: &'static str,
    help: &'static str,
}

#[derive(Serialize)]
pub struct Docs {
    verbs: Vec<VerbDoc>,
    queries: Vec<VerbDoc>,
}

/// The list of actions and conditions, for the editors.
#[tauri::command]
pub fn control_docs() -> Docs {
    Docs {
        verbs: script::VERBS.iter().map(|v| VerbDoc { name: v.name, group: v.group, help: v.help }).collect(),
        queries: script::QUERIES.iter().map(|q| VerbDoc { name: q.name, group: "Условия", help: q.help }).collect(),
    }
}

#[derive(Serialize)]
pub struct Controls {
    keys: Vec<KeyBinding>,
    pads: Vec<UserPad>,
    lights: Vec<Vec<Option<bool>>>,
}

#[tauri::command]
pub fn controls_get(state: State<AppState>) -> Controls {
    let mut rt = state.control.lock().unwrap();
    let lights = rt.pad_lights();
    Controls { keys: rt.keys.clone(), pads: rt.pads.clone(), lights }
}

fn check_script(what: &str, src: &str) -> CmdResult<()> {
    script::parse(src).map(|_| ()).map_err(|e| format!("{what}: {e}"))
}

pub fn check_keymap(keys: &[KeyBinding]) -> CmdResult<()> {
    let mut seen = std::collections::HashSet::new();
    for k in keys {
        if k.code.is_empty() || k.code.len() > 32 {
            return Err("Не выбрана клавиша".into());
        }
        let name = format!("{}{}", if k.shift { "Shift + " } else { "" }, k.code);
        if !seen.insert((k.code.as_str(), k.shift)) {
            return Err(format!("Клавиша {name} назначена дважды"));
        }
        if k.deck.is_some_and(|d| d >= UI_DECKS) {
            return Err(format!("{name}: нет такой деки"));
        }
        check_script(&name, &k.script)?;
    }
    Ok(())
}

#[tauri::command]
pub fn keymap_set(state: State<AppState>, keys: Vec<KeyBinding>) -> CmdResult<()> {
    check_keymap(&keys)?;
    let mut rt = state.control.lock().unwrap();
    rt.keys = keys;
    rt.save(&state.paths.data)
}

#[tauri::command]
pub fn keymap_reset(state: State<AppState>) -> CmdResult<Vec<KeyBinding>> {
    let mut rt = state.control.lock().unwrap();
    rt.keys = default_keymap();
    rt.save(&state.paths.data)?;
    Ok(rt.keys.clone())
}

#[tauri::command]
pub fn user_pads_set(state: State<AppState>, pads: Vec<UserPad>) -> CmdResult<()> {
    if pads.len() != 8 {
        return Err("Нужно 8 пэдов".into());
    }
    for (i, p) in pads.iter().enumerate() {
        let what = format!("Пэд {}", i + 1);
        check_script(&what, &p.script)?;
        // It would press itself.
        if script::parse(&p.script).is_ok_and(|s| s.calls("pad")) {
            return Err(format!("{what}: на своих пэдах нельзя вызывать pad"));
        }
    }
    let mut rt = state.control.lock().unwrap();
    rt.pads = pads;
    rt.save(&state.paths.data)
}

// ---------------------------------------------------------------- MIDI --

#[tauri::command]
pub fn midi_devices(state: State<AppState>) -> Vec<midi::Device> {
    state.midi.devices()
}

#[tauri::command]
pub fn midi_maps_get(state: State<AppState>) -> Vec<MidiMap> {
    state.control.lock().unwrap().midi_maps.clone()
}

/// A row as messages about it call it.
fn row_name(i: usize, label: &str) -> String {
    if label.trim().is_empty() {
        format!("Строка {}", i + 1)
    } else {
        format!("«{}»", label.trim())
    }
}

fn check_map(name: &str, m: &MidiMap) -> CmdResult<()> {
    if m.channel > 15 || m.number > 127 {
        return Err(format!("{name}: канал 1…16, номер 0…127"));
    }
    if m.kind == midi::Kind::Cc14 && m.number > 31 {
        return Err(format!("{name}: у 14-битного фейдера номер 0…31"));
    }
    if m.deck.is_some_and(|d| d >= UI_DECKS) {
        return Err(format!("{name}: нет такой деки"));
    }
    if let Some(l) = &m.light {
        if l.channel.is_some_and(|c| c > 15) || l.on > 127 || l.off > 127 {
            return Err(format!("{name}: у подсветки канал 1…16, значения 0…127"));
        }
        if [&l.color, &l.idle].into_iter().flatten().any(|c| crate::cues::rgb(c).is_none()) {
            return Err(format!("{name}: цвет подсветки — вида #rrggbb"));
        }
    }
    check_script(name, &m.script)
}

fn check_midi(maps: &[MidiMap]) -> CmdResult<()> {
    maps.iter().enumerate().try_for_each(|(i, m)| check_map(&row_name(i, &m.label), m))
}

#[tauri::command]
pub fn midi_maps_set(app: AppHandle, maps: Vec<MidiMap>) -> CmdResult<()> {
    check_midi(&maps)?;
    rebuild(&app, |rt, _| {
        // Rows moved: let go of what the old ones held.
        let effects = rt.release_all("midi:");
        rt.midi_maps = maps;
        rt.faders.retain(|id, _| !id.starts_with("midi:"));
        (effects, true)
    })
}

// ---------------------------------------------------- MIDI clock, OSC --

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncView {
    settings: SyncSettings,
    /// MIDI outputs the clock can go to.
    outputs: Vec<String>,
    clock: clock::ClockStatus,
    osc: osc::OscStatus,
    /// This computer in the local network.
    ip: Option<String>,
    /// A virtual MIDI port can be made here (Mac).
    virtual_port: bool,
}

#[tauri::command]
pub fn sync_get(state: State<AppState>) -> SyncView {
    SyncView {
        settings: SyncSettings { clock: state.clock.settings.lock().unwrap().clone(), osc: state.osc.settings.lock().unwrap().clone() },
        outputs: state.midi.outputs(),
        clock: state.clock.status.lock().unwrap().clone(),
        osc: state.osc.status.lock().unwrap().clone(),
        ip: osc::local_ip(),
        virtual_port: cfg!(target_os = "macos"),
    }
}

#[tauri::command]
pub fn sync_set(state: State<AppState>, settings: SyncSettings) -> CmdResult<()> {
    let o = &settings.osc;
    if o.port < 1024 || o.feedback_port < 1024 {
        return Err("Порты OSC — от 1024 до 65535".into());
    }
    let host = o.feedback_host.trim();
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") && host.parse::<std::net::IpAddr>().is_err() {
        return Err(format!("«{host}» — не IP-адрес (например, 192.168.1.20)"));
    }
    if !(-500.0..=500.0).contains(&settings.clock.delay_ms) {
        return Err("Задержка клока — от −500 до 500 мс".into());
    }
    let b = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(state.paths.data.join(SYNC_FILE), b).map_err(|e| format!("Не удалось сохранить: {e}"))?;
    *state.clock.settings.lock().unwrap() = settings.clock;
    let osc_changed = {
        let mut cur = state.osc.settings.lock().unwrap();
        let changed = *cur != settings.osc;
        *cur = settings.osc;
        changed
    };
    if osc_changed {
        state.osc.changed();
    }
    Ok(())
}

/// Start the MIDI clock on the next bar (or stop it).
#[tauri::command]
pub fn clock_start(state: State<AppState>, start: bool) {
    state.clock.request(start);
}

/// The next message goes to the window (`midi-in`) instead of a script.
#[tauri::command]
pub fn midi_learn(state: State<AppState>, on: bool) {
    state.midi.learn.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Messages also go to the window, for its monitor.
#[tauri::command]
pub fn midi_watch(state: State<AppState>, on: bool) {
    state.midi.watch.store(on, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(kind: midi::Kind, number: u8, mode: midi::Mode, script: &str) -> MidiMap {
        MidiMap {
            device: "Pult".into(),
            kind,
            channel: 0,
            number,
            mode,
            deck: Some(0),
            script: script.into(),
            label: String::new(),
            takeover: true,
            led: true,
            light: None,
        }
    }

    /// With `maps` for a device named "Pult" that is plugged in.
    fn pult(maps: Vec<MidiMap>) -> Runtime {
        let mut rt = Runtime::new(default_keymap(), default_pads());
        rt.midi_maps = maps;
        rt.rebuild(&[midi::Device { name: "Pult".into(), output: true }]);
        rt
    }

    #[test]
    fn a_controller() {
        use midi::{decode, Kind, Mode};
        let mut rt = pult(vec![
            map(Kind::Note, 11, Mode::Button, "play"),
            map(Kind::Note, 12, Mode::Button, "cue"),
            map(Kind::Cc, 7, Mode::Fader, "volume"),
            map(Kind::Cc, 8, Mode::Twos, "browse"),
        ]);
        rt.world.decks[0].loaded = true;
        let msg = |b: &[u8]| decode(b).unwrap();
        use crate::commands::DeckAction as D;
        assert_eq!(rt.midi_in("Pult", &msg(&[0x90, 11, 127])), [Effect::Deck(0, D::TogglePlay)]);
        assert!(rt.midi_in("Other", &msg(&[0x90, 11, 127])).is_empty(), "another device");
        assert_eq!(rt.midi_in("Pult", &msg(&[0x90, 12, 127])), [Effect::Deck(0, D::CueDown)]);
        assert_eq!(rt.midi_in("Pult", &msg(&[0x80, 12, 0])), [Effect::Deck(0, D::CueUp)], "note off lets go");
        // The volume stands at 100 %: a fader at the bottom must come up first.
        assert!(rt.midi_in("Pult", &msg(&[0xB0, 7, 0])).is_empty());
        assert!(rt.midi_in("Pult", &msg(&[0xB0, 7, 90])).is_empty());
        let e = rt.midi_in("Pult", &msg(&[0xB0, 7, 126]));
        assert!(matches!(e.first(), Some(Effect::Deck(0, D::SetVolume(v))) if *v > 0.98), "near the value: it takes over: {e:?}");
        assert_eq!(rt.midi_in("Pult", &msg(&[0xB0, 8, 127])), [Effect::Ui(run::Ui::Browse { by: -1 })]);
        // Lights: play is off, then on; only changes are sent.
        let leds = rt.midi_leds();
        assert!(leds.contains(&("Pult".to_string(), vec![0x90, 11, 0])));
        assert!(rt.midi_leds().is_empty());
        rt.world.decks[0].playing = true;
        assert_eq!(rt.midi_leds(), [("Pult".to_string(), vec![0x90, 11, 127])]);
        rt.midi_leds_reset();
        assert!(!rt.midi_leds().is_empty());
        check_midi(&rt.midi_maps).unwrap();
        assert!(check_midi(&[map(Kind::Cc, 200, Mode::Fader, "volume")]).is_err());
    }

    #[test]
    fn osc_round_trip() {
        use rosc::OscType;
        let mut rt = Runtime::new(default_keymap(), default_pads());
        rt.world.decks[0].loaded = true;
        let to: std::net::SocketAddr = "127.0.0.1:9001".parse().unwrap();
        let play = osc::command("/dj/a/play", &[]).unwrap();
        assert_eq!(rt.osc_in(&play), [Effect::Deck(0, crate::commands::DeckAction::TogglePlay)]);
        let vol = osc::command("/dj/b/volume", &[OscType::Float(0.5)]).unwrap();
        assert_eq!(rt.osc_in(&vol).len(), 2, "the engine and the window");
        let first = rt.osc_feedback(to, &[osc::DeckInfo::default(), osc::DeckInfo::default()]);
        let get = |l: &[(String, OscType)], k: &str| l.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        assert_eq!(get(&first, "/dj/a/play"), Some(OscType::Float(0.0)));
        assert_eq!(get(&first, "/dj/a/title"), Some(OscType::String(String::new())));
        assert!(rt.osc_feedback(to, &[osc::DeckInfo::default(), osc::DeckInfo::default()]).is_empty(), "only changes");
        // A toggle on the tablet sent 0 while PFL is off: it gets 0 back.
        let set = osc::command("/dj/a/pfl/set", &[OscType::Float(0.0)]).unwrap();
        rt.osc_in(&set);
        assert_eq!(rt.osc_feedback(to, &[osc::DeckInfo::default(), osc::DeckInfo::default()]), [("/dj/a/pfl/set".to_string(), OscType::Float(0.0))]);
        rt.world.decks[0].playing = true;
        assert_eq!(rt.osc_feedback(to, &[osc::DeckInfo::default(), osc::DeckInfo::default()]), [("/dj/a/play".to_string(), OscType::Float(1.0))]);
        let other: std::net::SocketAddr = "127.0.0.1:9100".parse().unwrap();
        assert!(rt.osc_feedback(other, &[osc::DeckInfo::default(), osc::DeckInfo::default()]).len() > 10, "a new listener gets everything");
        // The clock from a script.
        assert_eq!(rt.press("k", "clock stop", 0, Input::Press), [Effect::Clock(false)]);
        assert_eq!(rt.press("k2", "clock start", 0, Input::Press), [Effect::Clock(true)]);
        // The sandbox: the window does it, and keeps what to put back.
        assert_eq!(rt.press("k3", "sandbox", 0, Input::Press), [Effect::Ui(run::Ui::Sandbox { on: true })]);
        rt.world.sandbox = true;
        assert_eq!(rt.press("k4", "sandbox", 0, Input::Press), [Effect::Ui(run::Ui::Sandbox { on: false })]);
        assert_eq!(rt.press("k5", "if sandbox then sandbox off", 0, Input::Press), [Effect::Ui(run::Ui::Sandbox { on: false })]);
        // The stream, with the saved settings: the window starts it.
        assert_eq!(rt.press("k6", "broadcast", 0, Input::Press), [Effect::Ui(run::Ui::Broadcast { on: true })]);
        rt.world.broadcast = true;
        assert_eq!(rt.press("k7", "broadcast", 0, Input::Press), [Effect::Ui(run::Ui::Broadcast { on: false })]);
        assert_eq!(rt.press("k8", "broadcast on", 0, Input::Press), [Effect::Ui(run::Ui::Broadcast { on: true })]);
        // The recording of the picture: the same way.
        let record = |on| [Effect::Ui(run::Ui::VideoRecord { on })];
        assert_eq!(rt.press("k9", "video_record", 0, Input::Press), record(true));
        assert_eq!(rt.press("k10", "if video_record then nothing else video_record on", 0, Input::Press), record(true));
        let lit = |rt: &Runtime| run::light(&rt.world, &script::parse("video_record").unwrap(), 0);
        assert_eq!(lit(&rt), Some(false));
        rt.world.video_record = true;
        assert_eq!(lit(&rt), Some(true));
        assert_eq!(rt.press("k11", "video_record", 0, Input::Press), record(false));
        assert_eq!(rt.press("k12", "if video_record then video_record off", 0, Input::Press), record(false));
        assert_eq!(serde_json::to_value(run::Ui::VideoRecord { on: true }).unwrap(), serde_json::json!({ "kind": "videoRecord", "on": true }));
    }

    #[test]
    fn a_pad_plays_a_scratch_while_it_is_held() {
        use midi::{decode, Kind, Mode};
        let mut rt = pult(vec![map(Kind::Note, 20, Mode::Button, "scratch 1"), map(Kind::Note, 21, Mode::Button, "scratch 2")]);
        let msg = |b: &[u8]| decode(b).unwrap();
        let pad = |pad, down| Effect::Scratch(run::ScratchAction::Pad { deck: 0, pad, down });
        assert_eq!(rt.midi_in("Pult", &msg(&[0x90, 20, 127])), [pad(0, true)]);
        assert_eq!(rt.midi_in("Pult", &msg(&[0x90, 21, 127])), [pad(1, true)]);
        // Each lets go of its own.
        assert_eq!(rt.midi_in("Pult", &msg(&[0x80, 20, 0])), [pad(0, false)]);
        assert_eq!(rt.midi_in("Pult", &msg(&[0x80, 21, 0])), [pad(1, false)]);
        // Its light, from what the engine says.
        rt.midi_leds();
        let scratch = dj_engine::ScratchSnapshot { id: 1, beat: Some(0.5), position: 3.0, rate: -1.0, over: false };
        rt.world.decks[0] = view(&DeckSnapshot { loaded: true, scratch: Some(scratch), beat_hold: true, ..Default::default() });
        assert!(rt.world.decks[0].beat_hold && !rt.world.decks[0].no_reverse);
        assert_eq!(rt.midi_leds(), [("Pult".to_string(), vec![0x90, 21, 127])]);
        // A key held when the window loses the focus.
        rt.press("key:KeyP", "scratch 8", 1, Input::Press);
        assert_eq!(rt.release_all("key:"), [Effect::Scratch(run::ScratchAction::Pad { deck: 1, pad: 7, down: false })]);
    }

    #[test]
    fn a_layout_shows_how_things_stand_at_once() {
        let mut rt = Runtime::new(default_keymap(), default_pads());
        let to: std::net::SocketAddr = "127.0.0.1:9001".parse().unwrap();
        let info = [osc::DeckInfo::default(), osc::DeckInfo::default()];
        let first = rt.osc_feedback(to, &info);
        // Nothing on it was touched, and yet all that can be shown is sent.
        for c in tosc::addresses().iter().filter_map(|a| osc::command(a, &[])).filter(|c| c.feedback.is_some()) {
            assert!(rt.osc_seen.iter().any(|s| s.id == c.id), "{}", c.id);
        }
        assert!(rt.osc_seen.len() <= OSC_SEEN);
        assert!(tosc::addresses().is_empty() || first.iter().any(|(a, v)| a == "/dj/a/volume" && *v == rosc::OscType::Float(1.0)), "{first:?}");
        let n = rt.osc_seen.len();
        assert!(rt.osc_feedback(to, &info).is_empty(), "only changes");
        rt.osc_feedback("127.0.0.1:9100".parse().unwrap(), &info);
        assert_eq!(rt.osc_seen.len(), n, "each address once");
    }

    #[test]
    fn stored_mappings() {
        let dir = std::env::temp_dir().join(format!("djmode-midi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // As older versions wrote it, with a row of a newer one.
        let old = r#"{"maps":[{"device":"Pult","kind":"laser","channel":0,"mode":"button","script":"play"},
            {"device":"Pult","kind":"note","channel":0,"number":5,"mode":"button","script":"play","deck":0}]}"#;
        std::fs::write(dir.join(MIDI_FILE), old).unwrap();
        let mut rt = Runtime::load(&dir);
        assert_eq!((rt.midi_maps.len(), rt.midi_maps[0].number, rt.midi_maps[0].light.clone()), (1, 5, None));
        assert!(rt.ready.on.is_empty(), "decided when a device comes");
        rt.ready.on.insert("ddj-400".into(), false);
        rt.ready.turns.insert("ddj-400".into(), 720);
        rt.ready.adopted.insert("ddj-400".into());
        rt.save_midi(&dir).unwrap();
        let again = Runtime::load(&dir);
        assert_eq!(again.midi_maps, rt.midi_maps);
        assert_eq!((&again.ready.on, &again.ready.turns, &again.ready.adopted), (&rt.ready.on, &rt.ready.turns, &rt.ready.adopted));
        assert!(!dir.join("midi.json.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The file is saved when a known controller is plugged in, whatever was
    /// left out of it: nothing may be gone for good.
    #[test]
    fn a_damaged_mapping_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("djmode-midi-bad-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let bad = || std::fs::read_to_string(dir.join("midi.json.bad")).ok();
        let row = r#"{"device":"Pult","kind":"note","channel":0,"number":5,"mode":"button","script":"play","deck":0}"#;
        let load = |text: &str| {
            std::fs::write(dir.join(MIDI_FILE), text).unwrap();
            let mut rt = Runtime::load(&dir);
            assert!(rt.rebuild(&[midi::Device { name: "DDJ-400".into(), output: true }]).news || rt.ready.on.contains_key("ddj-400"));
            rt.save_midi(&dir).unwrap();
            rt
        };
        // All that can be read is there, and needs no copy.
        assert!(load(&format!(r#"{{"maps":[{row}],"ready":{{"ddj-400":false}},"turns":{{"ddj-400":720}},"adopted":["ddj-400"],"later":1}}"#)).midi_maps.len() == 1);
        assert_eq!(bad(), None);
        // A word of another type costs itself, not the rows.
        let odd = format!(r#"{{"maps":[{row},{{"kind":"laser"}}],"ready":{{"ddj-400":false,"x":"yes"}},"turns":7,"adopted":["a",1]}}"#);
        let rt = load(&odd);
        assert_eq!((rt.midi_maps.len(), rt.ready.on.get("ddj-400"), rt.ready.on.get("x")), (1, Some(&false), None));
        assert!(rt.ready.turns.is_empty() && rt.ready.adopted.iter().eq(["a"]));
        assert_eq!(bad().as_deref(), Some(odd.as_str()));
        // Cut short.
        let cut = format!(r#"{{"maps":[{row},"#);
        assert!(load(&cut).midi_maps.is_empty());
        assert_eq!(bad(), Some(cut.clone()));
        // An empty file has nothing worth more than that copy; nor has a good one.
        load("");
        load(&format!(r#"{{"maps":[{row}]}}"#));
        assert_eq!(bad(), Some(cut));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_rows_for_one_button() {
        use midi::{Kind, Light, Mode};
        let mut rt = pult(vec![map(Kind::Note, 1, Mode::Button, "play"), map(Kind::Note, 1, Mode::Button, "sync")]);
        rt.world.decks[0].playing = true;
        assert_eq!(rt.midi_leds(), [("Pult".to_string(), vec![0x90, 1, 127])], "the first has the light");
        assert!(rt.midi_leds().is_empty(), "and it does not blink");
        // What a row may say about its light.
        let lit = |l: Light| check_midi(&[MidiMap { light: Some(l), ..map(Kind::Note, 1, Mode::Button, "play") }]);
        assert!(lit(Light { channel: Some(6), on: 1, color: Some("#ff0000".into()), ..Light::default() }).is_ok());
        assert!(lit(Light { channel: Some(16), ..Light::default() }).is_err());
        assert!(lit(Light { off: 128, ..Light::default() }).is_err());
        assert!(lit(Light { idle: Some("red".into()), ..Light::default() }).is_err());
        assert!(check_midi(&[map(Kind::Cc14, 31, Mode::Fader, "volume")]).is_ok());
        assert!(check_midi(&[map(Kind::Cc14, 32, Mode::Fader, "volume")]).is_err());
    }

    #[test]
    fn the_default_keys_and_pads_are_valid() {
        let keys = default_keymap();
        check_keymap(&keys).unwrap();
        assert_eq!(keys.iter().filter(|k| k.deck == Some(1)).count(), 18);
        for p in default_pads() {
            check_script(&p.label, &p.script).unwrap();
        }
        let mut twice = keys.clone();
        twice.push(keys[0].clone());
        assert!(check_keymap(&twice).unwrap_err().contains("дважды"));
    }

    #[test]
    fn a_key_held_and_let_go() {
        let mut rt = Runtime::new(default_keymap(), default_pads());
        rt.world.decks[0].looping = true;
        assert_eq!(rt.pad_lights()[0][4], Some(true), "«Луп / выход» is lit in a loop");
        assert_eq!(rt.pad_lights()[1][4], Some(false));
        assert_eq!(rt.pad_lights()[0][5], None, "a jump has no light");
        let e = rt.press("key:KeyD", "cue", 0, Input::Press);
        assert_eq!(e, [Effect::Deck(0, crate::commands::DeckAction::CueDown)]);
        // Pressed again without a release: the first press is let go.
        let e = rt.press("key:KeyD", "cue", 0, Input::Press);
        assert_eq!(e, [Effect::Deck(0, crate::commands::DeckAction::CueUp), Effect::Deck(0, crate::commands::DeckAction::CueDown)]);
        assert_eq!(rt.release_all("key:"), [Effect::Deck(0, crate::commands::DeckAction::CueUp)]);
        assert!(rt.release("key:KeyD").is_empty());
        assert!(rt.press("key:X", "not a script", 0, Input::Press).is_empty());
    }

    #[test]
    fn stored_controls_survive_a_round_trip() {
        let dir = std::env::temp_dir().join(format!("djmode-controls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut rt = Runtime::load(&dir);
        assert_eq!(rt.keys, default_keymap());
        rt.keys.truncate(2);
        rt.pads[0].script = "sync".into();
        rt.save(&dir).unwrap();
        let again = Runtime::load(&dir);
        assert_eq!((again.keys.len(), again.pads[0].script.as_str()), (2, "sync"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
