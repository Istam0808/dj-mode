//! MIDI controllers: every input port is opened as it appears (and the
//! output port of the same device, for lights); its messages run the
//! scripts mapped to them. The mapping itself lives in [`super::Runtime`],
//! next to the scripts' state.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use super::run::Input;
use crate::AppState;

/// Ports of our own (MIDI clock later) are not controllers.
const OWN_PREFIX: &str = "DJ Mode";
const SCAN_EVERY: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Note,
    Cc,
    Pitch,
    /// A controller in 14 bits: `number` (0…31) has the high half, the
    /// controller 32 above it the low one.
    Cc14,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Down on note on (or a value above 0), up on note off (or 0).
    Button,
    /// 0…127 (in 14 bits 0…16383) as 0…1, with 64 (8192) right in the middle.
    Fader,
    /// Encoder: 1…63 forward, 127…65 back (two's complement).
    Twos,
    /// Encoder: 65… forward, 63… back, 64 still.
    Offset,
    /// Encoder: 1…63 forward, 65…127 back (sign bit).
    Sign,
}

/// One control of a device and what it runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MidiMap {
    /// The device's port name; empty: any device.
    #[serde(default)]
    pub device: String,
    pub kind: Kind,
    /// 0…15 (shown as 1…16).
    pub channel: u8,
    /// The note or controller number (0 for pitch bend).
    #[serde(default)]
    pub number: u8,
    pub mode: Mode,
    /// The deck the script is for; None: the first deck / the whole mix.
    #[serde(default)]
    pub deck: Option<usize>,
    pub script: String,
    #[serde(default)]
    pub label: String,
    /// A fader takes over only once it reaches the value (no jumps).
    #[serde(default = "yes")]
    pub takeover: bool,
    /// Send the script's light back to the same note or controller.
    #[serde(default)]
    pub led: bool,
    /// How that light is sent, where 127 and 0 will not do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
}

/// A control's light. The colours count on devices with a colour scheme; a
/// hot cue shines in its own colour rather than `color`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Light {
    /// 0…15; None: the control's own.
    pub channel: Option<u8>,
    pub on: u8,
    pub off: u8,
    /// "#rrggbb" of the lit pad.
    pub color: Option<String>,
    /// …and of the unlit one.
    pub idle: Option<String>,
}

impl Default for Light {
    fn default() -> Self {
        Light { channel: None, on: 127, off: 0, color: None, idle: None }
    }
}

/// How a device takes the colour of a pad.
#[derive(Clone, Debug, PartialEq)]
pub enum Scheme {
    /// The velocity picks a colour of this list.
    Palette(Vec<[u8; 3]>),
    /// A message of its own, each colour part 0…`max`.
    Sysex { bytes: Vec<Slot>, max: u8 },
}

/// A byte of a colour message: as it is, or the pad's number and colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Byte(u8),
    Number,
    Color(usize),
}

/// The palette entry nearest to a colour; black is only for black, so a dim
/// pad never goes out.
pub fn nearest(palette: &[[u8; 3]], c: [u8; 3]) -> u8 {
    if c == [0; 3] {
        return 0;
    }
    let far = |p: &[u8; 3]| {
        let d = |k: usize| (p[k] as i32 - c[k] as i32).pow(2);
        2 * d(0) + 4 * d(1) + 3 * d(2)
    };
    (1..palette.len()).min_by_key(|i| far(&palette[*i])).unwrap_or(0) as u8
}

fn yes() -> bool {
    true
}

impl MidiMap {
    pub fn matches(&self, device: &str, m: &Msg) -> bool {
        (self.device.is_empty() || self.device == device)
            && self.kind == m.kind
            && self.channel == m.channel
            && (self.kind == Kind::Pitch || self.number == m.number)
    }

    /// The control is the same one, whether read in 7 or in 14 bits.
    pub fn same_control(&self, o: &MidiMap) -> bool {
        let of = |m: &MidiMap| (if m.kind == Kind::Cc14 { Kind::Cc } else { m.kind }, m.channel, if m.kind == Kind::Pitch { 0 } else { m.number });
        of(self) == of(o)
    }

    /// Bytes that show the control lit or not. `on`: None when its script
    /// has no light to show (a jump): only an unlit pad's colour is left.
    /// `own`: a colour of the thing itself (a hot cue).
    pub fn led_message(&self, on: Option<bool>, own: Option<[u8; 3]>, scheme: Option<&Scheme>) -> Option<Vec<u8>> {
        let status = match self.kind {
            Kind::Note => 0x90,
            Kind::Cc => 0xB0,
            // A fader and a pitch wheel have none.
            Kind::Pitch | Kind::Cc14 => return None,
        };
        let plain = Light::default();
        let l = self.light.as_ref().unwrap_or(&plain);
        let status = status | (l.channel.unwrap_or(self.channel) & 0x0F);
        let color = |c: &Option<String>| c.as_deref().and_then(crate::cues::rgb);
        if let Some(scheme) = scheme.filter(|_| l.color.is_some() || l.idle.is_some()) {
            let c = match on {
                Some(true) => own.or(color(&l.color)).or(color(&l.idle)),
                Some(false) => color(&l.idle),
                None => Some(color(&l.idle)?),
            };
            return Some(scheme.message(status, self.number, c.unwrap_or_default()));
        }
        Some(vec![status, self.number & 0x7F, if on? { l.on } else { l.off }])
    }

    /// Bytes that put the control's light out.
    pub fn dark_message(&self, scheme: Option<&Scheme>) -> Option<Vec<u8>> {
        let mut m = self.clone();
        if let Some(l) = m.light.as_mut() {
            l.idle = l.idle.as_ref().or(l.color.as_ref()).map(|_| "#000000".into());
        }
        m.led_message(Some(false), None, scheme)
    }
}

impl Scheme {
    fn message(&self, status: u8, number: u8, c: [u8; 3]) -> Vec<u8> {
        match self {
            Scheme::Palette(p) => vec![status, number & 0x7F, nearest(p, c)],
            Scheme::Sysex { bytes, max } => bytes
                .iter()
                .map(|b| match *b {
                    Slot::Byte(b) => b,
                    Slot::Number => number & 0x7F,
                    Slot::Color(k) => (c[k] as f64 / 255.0 * *max as f64).round() as u8,
                })
                .collect(),
        }
    }
}

/// One message from a device.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Msg {
    pub kind: Kind,
    pub channel: u8,
    pub number: u8,
    /// 0…127, or 0…16383 for pitch bend and in 14 bits.
    pub value: u16,
    /// A note on with velocity, or a value above 0.
    pub down: bool,
}

pub fn decode(b: &[u8]) -> Option<Msg> {
    let (&status, rest) = b.split_first()?;
    let channel = status & 0x0F;
    let (d1, d2) = (*rest.first()? & 0x7F, *rest.get(1)? & 0x7F);
    let (kind, number, value, down) = match status & 0xF0 {
        0x80 => (Kind::Note, d1, d2 as u16, false),
        0x90 => (Kind::Note, d1, d2 as u16, d2 > 0),
        0xB0 => (Kind::Cc, d1, d2 as u16, d2 > 0),
        0xE0 => (Kind::Pitch, 0, d1 as u16 | (d2 as u16) << 7, true),
        _ => return None,
    };
    Some(Msg { kind, channel, number, value, down })
}

/// The high halves of 14-bit controllers, waiting for the low ones.
pub type Halves = HashMap<(String, u8, u8), Half>;

#[derive(Clone, Copy, Debug)]
pub struct Half {
    high: u8,
    /// A low half came since: the device sends both.
    low: bool,
}

/// Put the two halves of a 14-bit controller together. The high one comes
/// first and waits for the low one; from a device that sends no low halves
/// it counts by itself, from the second message on.
pub fn join14(halves: &mut Halves, device: &str, m: &Msg) -> Option<Msg> {
    if m.kind != Kind::Cc || m.number > 63 {
        return None;
    }
    let high = m.number < 32;
    let number = m.number % 32;
    let key = (device.to_string(), m.channel, number);
    let value = if high {
        let v = m.value as u8;
        let before = halves.insert(key, Half { high: v, low: false });
        if before.is_none_or(|h| h.low) {
            return None;
        }
        // 64 and 127 stay the middle and the top.
        if v <= 64 {
            (v as u16) << 7
        } else {
            8192 + ((v as u32 - 64) * 8191 / 63) as u16
        }
    } else {
        let h = halves.get_mut(&key)?;
        h.low = true;
        (h.high as u16) << 7 | m.value
    };
    Some(Msg { kind: Kind::Cc14, channel: m.channel, number, value, down: value > 0 })
}

/// A fader's value as 0…1, the middle value exactly 0.5 (EQ and tempo
/// centres sit at 64 on 7-bit controllers).
pub fn normalize(m: &Msg) -> f64 {
    let (v, mid, top) = match m.kind {
        Kind::Pitch | Kind::Cc14 => (m.value as f64, 8192.0, 16383.0),
        _ => (m.value as f64, 64.0, 127.0),
    };
    if v <= mid {
        v / mid * 0.5
    } else {
        0.5 + (v - mid) / (top - mid) * 0.5
    }
}

/// What a message does to a control mapped with `mode`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Press,
    Release,
    Input(Input),
}

pub fn act(mode: Mode, m: &Msg) -> Option<Act> {
    let v = m.value as i32;
    let steps = match mode {
        Mode::Button => return Some(if m.down { Act::Press } else { Act::Release }),
        Mode::Fader => return Some(Act::Input(Input::Abs(normalize(m)))),
        Mode::Twos => {
            if v < 64 {
                v
            } else {
                v - 128
            }
        }
        Mode::Offset => v - 64,
        Mode::Sign => {
            if v & 64 != 0 {
                -(v & 63)
            } else {
                v & 63
            }
        }
    };
    (steps != 0).then_some(Act::Input(Input::Rel(steps as f64)))
}

/// Fader state for soft takeover.
#[derive(Clone, Copy, Debug)]
pub struct Fader {
    pub x: f64,
    pub at: f64,
    pub took: bool,
}

/// How near a fader must come to the value to take it over.
const NEAR: f64 = 0.04;

/// Soft takeover: may a fader now at `x` set a value that stands at `p`?
/// Yes when it is near, when it swept past it, or when it is moving and
/// already had it (the engine's answer may lag a moment behind).
pub fn takes_over(prev: Option<Fader>, p: f64, x: f64, now: f64) -> bool {
    (x - p).abs() <= NEAR
        || prev.is_some_and(|f| f.took && now - f.at < 0.25)
        || prev.is_some_and(|f| (f.x - p).signum() != (x - p).signum())
}

// --------------------------------------------------------------- ports --

#[derive(Default)]
pub struct Ports {
    inputs: HashMap<String, MidiInputConnection<()>>,
    outputs: HashMap<String, MidiOutputConnection>,
}

/// The connected devices, shared with the MIDI threads.
#[derive(Default)]
pub struct Midi {
    ports: Mutex<Ports>,
    /// The next message goes to the window instead of running a script.
    pub learn: AtomicBool,
    /// Messages go to the window too (its monitor line).
    pub watch: AtomicBool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub name: String,
    /// Lights can be sent back.
    pub output: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Incoming {
    device: String,
    #[serde(flatten)]
    msg: Msg,
}

/// Windows names the two ends of one device "MIDIIN2 (X)" and "MIDIOUT2 (X)";
/// some devices call theirs "X In" and "X Out", as seen from the device or
/// from here: a Launchpad is heard on its "Out".
pub(super) fn same_device(input: &str, output: &str) -> bool {
    fn base(name: &str, win: &str) -> String {
        let name = name.replace(win, "MIDI");
        match name.rsplit_once(' ') {
            Some((base, last)) if last.eq_ignore_ascii_case("In") || last.eq_ignore_ascii_case("Out") => base.trim_end().to_string(),
            _ => name,
        }
    }
    input == output || base(input, "MIDIIN") == base(output, "MIDIOUT")
}

impl Midi {
    pub fn devices(&self) -> Vec<Device> {
        let p = self.ports.lock().unwrap();
        let mut list: Vec<Device> =
            p.inputs.keys().map(|n| Device { name: n.clone(), output: p.outputs.keys().any(|o| same_device(n, o)) }).collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    }

    /// Output port names (for the clock).
    pub fn outputs(&self) -> Vec<String> {
        let mut list: Vec<String> = self.ports.lock().unwrap().outputs.keys().cloned().collect();
        list.sort();
        list
    }

    /// Send messages to these outputs, by exact name.
    pub fn send_raw(&self, outputs: &[String], messages: &[&[u8]]) {
        if outputs.is_empty() || messages.is_empty() {
            return;
        }
        let mut p = self.ports.lock().unwrap();
        for name in outputs {
            if let Some(out) = p.outputs.get_mut(name) {
                for m in messages {
                    let _ = out.send(m);
                }
            }
        }
    }

    /// Send lights and commands: to the named device, or to every device for "".
    pub fn send(&self, messages: &[(String, Vec<u8>)]) {
        if messages.is_empty() {
            return;
        }
        let mut p = self.ports.lock().unwrap();
        let inputs: Vec<String> = p.inputs.keys().cloned().collect();
        for (device, bytes) in messages {
            for (name, out) in p.outputs.iter_mut() {
                let hit = if device.is_empty() { inputs.iter().any(|i| same_device(i, name)) } else { same_device(device, name) };
                if hit {
                    let _ = out.send(bytes);
                }
            }
        }
    }
}

/// Watch for devices coming and going. Call once.
pub fn start(app: AppHandle) {
    let _ = std::thread::Builder::new().name("midi-scan".into()).spawn(move || {
        // CoreMIDI tells a process about devices coming and going on the run
        // loop of the thread that made its first client: make it here, keep
        // it, and keep this thread's loop running between scans.
        let scanner = Scanner { input: MidiInput::new("DJ Mode scan").ok(), output: MidiOutput::new("DJ Mode scan").ok() };
        loop {
            scan(&app, &scanner);
            wait(SCAN_EVERY);
        }
    });
}

/// Lists the ports; one client for the life of the app.
struct Scanner {
    input: Option<MidiInput>,
    output: Option<MidiOutput>,
}

impl Scanner {
    fn inputs(&self) -> Vec<String> {
        let Some(m) = &self.input else { return Vec::new() };
        m.ports().iter().filter_map(|p| m.port_name(p).ok()).filter(|n| !n.starts_with(OWN_PREFIX)).collect()
    }

    fn outputs(&self) -> Vec<String> {
        let Some(m) = &self.output else { return Vec::new() };
        m.ports().iter().filter_map(|p| m.port_name(p).ok()).filter(|n| !n.starts_with(OWN_PREFIX)).collect()
    }
}

#[cfg(target_os = "macos")]
fn wait(d: Duration) {
    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
    let start = std::time::Instant::now();
    // Returns early when a notification is handled, or at once with nothing to run.
    while start.elapsed() < d {
        let left = d - start.elapsed();
        if matches!(CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, left, false), core_foundation::runloop::CFRunLoopRunResult::Finished) {
            std::thread::sleep(left);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn wait(d: Duration) {
    std::thread::sleep(d);
}

fn open_input(app: &AppHandle, name: &str) -> Option<MidiInputConnection<()>> {
    let mut m = MidiInput::new("DJ Mode").ok()?;
    m.ignore(Ignore::All);
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name))?;
    let app = app.clone();
    let device = name.to_string();
    m.connect(&port, "DJ Mode in", move |_, bytes, _| on_message(&app, &device, bytes), ()).ok()
}

fn open_output(name: &str) -> Option<MidiOutputConnection> {
    let m = MidiOutput::new("DJ Mode").ok()?;
    let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name))?;
    m.connect(&port, "DJ Mode out").ok()
}

fn scan(app: &AppHandle, scanner: &Scanner) {
    let ins = scanner.inputs();
    let outs = scanner.outputs();
    let st = app.state::<AppState>();
    let mut changed = false;
    let mut gone = Vec::new();
    {
        let mut p = st.midi.ports.lock().unwrap();
        let before = p.inputs.len() + p.outputs.len();
        p.inputs.retain(|n, _| {
            let keep = ins.contains(n);
            if !keep {
                gone.push(n.clone());
            }
            keep
        });
        p.outputs.retain(|n, _| outs.contains(n));
        changed |= p.inputs.len() + p.outputs.len() != before;
        for n in &ins {
            if !p.inputs.contains_key(n) {
                if let Some(c) = open_input(app, n) {
                    log::info!("MIDI: {n} connected");
                    p.inputs.insert(n.clone(), c);
                    changed = true;
                }
            }
        }
        for n in &outs {
            if !p.outputs.contains_key(n) {
                if let Some(c) = open_output(n) {
                    p.outputs.insert(n.clone(), c);
                    changed = true;
                }
            }
        }
    }
    if changed {
        super::devices_changed(app, &gone);
        let _ = app.emit("midi-devices", st.midi.devices());
    }
}

fn on_message(app: &AppHandle, device: &str, bytes: &[u8]) {
    let Some(msg) = decode(bytes) else { return };
    let st = app.state::<AppState>();
    let learn = st.midi.learn.load(Ordering::Relaxed);
    if learn || st.midi.watch.load(Ordering::Relaxed) {
        let _ = app.emit("midi-in", Incoming { device: device.to_string(), msg });
    }
    if learn {
        return;
    }
    let effects = {
        let mut rt = st.control.lock().unwrap();
        rt.world.now = st.started.elapsed().as_secs_f64();
        rt.midi_in(device, &msg)
    };
    super::apply(app, effects);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(number: u8, value: u8) -> Msg {
        decode(&[0xB0, number, value]).unwrap()
    }

    #[test]
    fn decoding() {
        assert_eq!(decode(&[0x91, 36, 100]), Some(Msg { kind: Kind::Note, channel: 1, number: 36, value: 100, down: true }));
        assert!(!decode(&[0x90, 36, 0]).unwrap().down, "note on with velocity 0 is a note off");
        assert!(!decode(&[0x80, 36, 64]).unwrap().down);
        assert_eq!(decode(&[0xEF, 0x00, 0x40]).unwrap(), Msg { kind: Kind::Pitch, channel: 15, number: 0, value: 8192, down: true });
        assert_eq!(decode(&[0xF8]), None, "clock");
        assert_eq!(decode(&[0xC0, 5]), None, "program change");
        assert_eq!(decode(&[0xB0, 7]), None, "cut short");
    }

    #[test]
    fn fader_values() {
        assert_eq!(normalize(&cc(1, 0)), 0.0);
        assert_eq!(normalize(&cc(1, 64)), 0.5, "the middle is the middle");
        assert_eq!(normalize(&cc(1, 127)), 1.0);
        assert_eq!(normalize(&decode(&[0xE0, 0x7F, 0x7F]).unwrap()), 1.0);
        assert_eq!(normalize(&decode(&[0xE0, 0, 0x40]).unwrap()), 0.5);
    }

    #[test]
    fn encoders() {
        let rel = |mode, v| match act(mode, &cc(1, v)) {
            Some(Act::Input(Input::Rel(s))) => s,
            None => 0.0,
            other => panic!("{other:?}"),
        };
        assert_eq!((rel(Mode::Twos, 1), rel(Mode::Twos, 127), rel(Mode::Twos, 120)), (1.0, -1.0, -8.0));
        assert_eq!((rel(Mode::Offset, 65), rel(Mode::Offset, 63), rel(Mode::Offset, 64)), (1.0, -1.0, 0.0));
        assert_eq!((rel(Mode::Sign, 3), rel(Mode::Sign, 65), rel(Mode::Sign, 67)), (3.0, -1.0, -3.0));
        assert_eq!(act(Mode::Button, &cc(1, 127)), Some(Act::Press));
        assert_eq!(act(Mode::Button, &cc(1, 0)), Some(Act::Release));
    }

    #[test]
    fn takeover() {
        let f = |x, at, took| Some(Fader { x, at, took });
        assert!(!takes_over(None, 0.8, 0.1, 0.0), "far away: wait");
        assert!(takes_over(None, 0.8, 0.78, 0.0), "near");
        assert!(takes_over(f(0.7, 0.0, false), 0.8, 0.85, 0.1), "swept past");
        assert!(!takes_over(f(0.5, 0.0, false), 0.8, 0.6, 0.1), "still below");
        assert!(takes_over(f(0.3, 0.0, true), 0.2, 0.5, 0.05), "moving fast, the engine lags");
        assert!(!takes_over(f(0.3, 0.0, true), 0.9, 0.31, 2.0), "moved on screen meanwhile");
    }

    #[test]
    fn matching_and_lights() {
        let m = MidiMap {
            device: "X".into(),
            kind: Kind::Note,
            channel: 2,
            number: 36,
            mode: Mode::Button,
            deck: Some(1),
            script: "play".into(),
            label: String::new(),
            takeover: true,
            led: true,
            light: None,
        };
        let on = decode(&[0x92, 36, 127]).unwrap();
        assert!(m.matches("X", &on));
        assert!(!m.matches("Y", &on));
        assert!(MidiMap { device: String::new(), ..m.clone() }.matches("Y", &on), "any device");
        assert!(!m.matches("X", &decode(&[0x93, 36, 127]).unwrap()), "other channel");
        assert_eq!(m.led_message(Some(true), None, None), Some(vec![0x92, 36, 127]));
        assert_eq!(m.led_message(None, None, None), None, "nothing to show");
        assert_eq!(MidiMap { kind: Kind::Cc, ..m.clone() }.led_message(Some(false), None, None), Some(vec![0xB2, 36, 0]));
        assert_eq!(MidiMap { kind: Kind::Cc14, ..m.clone() }.led_message(Some(true), None, None), None);
        // Its own channel and values, colours without a scheme.
        let own = MidiMap { light: Some(Light { channel: Some(6), on: 1, color: Some("#ff0000".into()), ..Light::default() }), ..m.clone() };
        assert_eq!(own.led_message(Some(true), None, None), Some(vec![0x96, 36, 1]));
        assert_eq!(own.led_message(Some(false), None, None), Some(vec![0x96, 36, 0]));
    }

    #[test]
    fn two_ends_of_one_device() {
        assert!(same_device("MIDIIN2 (DDJ)", "MIDIOUT2 (DDJ)"));
        assert!(same_device("Launchpad Mini MK3 LPMiniMK3 MIDI Out", "Launchpad Mini MK3 LPMiniMK3 MIDI In"), "named from the device's side");
        assert!(same_device("Launchpad X LPX MIDI Out", "Launchpad X LPX MIDI In"));
        assert!(same_device("Pult In", "Pult Out"), "and from this one");
        assert!(same_device("MIDIIN2 (LPX MIDI)", "MIDIOUT2 (LPX MIDI)"));
        assert!(!same_device("Launchpad X LPX DAW Out", "Launchpad X LPX MIDI In"));
        assert!(!same_device("Launchpad X LPX MIDI Out", "Launchpad X LPX DAW In"));
        assert!(!same_device("LPX MIDI", "MIDIOUT2 (LPX MIDI)"));
        assert!(!same_device("A", "B"));
    }

    #[test]
    fn halves_of_a_fader() {
        let mut h = Halves::new();
        let mut join = |device: &str, number, value| join14(&mut h, device, &cc(number, value)).map(|m| (m.kind, m.number, m.value));
        // High, then low: one value, when the low one is there.
        assert_eq!(join("A", 7, 64), None);
        assert_eq!(join("A", 39, 0), Some((Kind::Cc14, 7, 8192)));
        assert_eq!(join("A", 7, 127), None);
        assert_eq!(join("A", 39, 127), Some((Kind::Cc14, 7, 16383)));
        // Only the low half moved.
        assert_eq!(join("A", 39, 126), Some((Kind::Cc14, 7, 16382)));
        // Another device, and a low half nobody waits for.
        assert_eq!(join("B", 39, 1), None);
        // A device without low halves: from its second message on.
        assert_eq!(join("B", 7, 10), None);
        assert_eq!(join("B", 7, 0), Some((Kind::Cc14, 7, 0)));
        assert_eq!(join("B", 7, 64), Some((Kind::Cc14, 7, 8192)));
        assert_eq!(join("B", 7, 127), Some((Kind::Cc14, 7, 16383)));
        assert_eq!(join("A", 64, 5), None, "no pair above 63");
        let m = |value| Msg { kind: Kind::Cc14, channel: 0, number: 0, value, down: true };
        assert_eq!((normalize(&m(0)), normalize(&m(8192)), normalize(&m(16383))), (0.0, 0.5, 1.0));
        assert_eq!(join14(&mut h, "A", &decode(&[0x90, 7, 1]).unwrap()), None, "a note");
    }

    #[test]
    fn colours_of_pads() {
        let pad = MidiMap {
            device: String::new(),
            kind: Kind::Note,
            channel: 0,
            number: 11,
            mode: Mode::Button,
            deck: None,
            script: "hotcue 1".into(),
            label: String::new(),
            takeover: true,
            led: true,
            light: Some(Light { channel: Some(6), color: Some("#00ff00".into()), idle: Some("#101010".into()), ..Light::default() }),
        };
        let palette = Scheme::Palette(vec![[0, 0, 0], [16, 16, 16], [255, 0, 0], [0, 255, 0]]);
        assert_eq!(pad.led_message(Some(true), None, Some(&palette)), Some(vec![0x96, 11, 3]));
        assert_eq!(pad.led_message(Some(true), Some([250, 10, 10]), Some(&palette)), Some(vec![0x96, 11, 2]), "the cue's own colour wins");
        assert_eq!(pad.led_message(Some(false), Some([250, 10, 10]), Some(&palette)), Some(vec![0x96, 11, 1]), "unlit");
        assert_eq!(pad.led_message(None, None, Some(&palette)), Some(vec![0x96, 11, 1]), "no light of its own: still seen");
        assert_eq!(pad.dark_message(Some(&palette)), Some(vec![0x96, 11, 0]));
        assert_eq!(nearest(&[[0, 0, 0], [255, 255, 255]], [2, 2, 2]), 1, "dim is not black");
        let sysex = Scheme::Sysex { bytes: vec![Slot::Byte(0xF0), Slot::Number, Slot::Color(0), Slot::Color(1), Slot::Color(2), Slot::Byte(0xF7)], max: 127 };
        assert_eq!(pad.led_message(Some(true), Some([255, 128, 0]), Some(&sysex)), Some(vec![0xF0, 11, 127, 64, 0, 0xF7]));
        assert_eq!(pad.dark_message(Some(&sysex)), Some(vec![0xF0, 11, 0, 0, 0, 0xF7]));
        // No colours in the row: a plain light, scheme or not.
        let plain = MidiMap { light: None, ..pad };
        assert_eq!(plain.led_message(Some(true), Some([1, 2, 3]), Some(&sysex)), Some(vec![0x90, 11, 127]));
        assert_eq!(plain.dark_message(Some(&sysex)), Some(vec![0x90, 11, 0]));
    }

    /// The whole way through CoreMIDI: a virtual device, our input, bytes.
    #[cfg(target_os = "macos")]
    #[test]
    fn virtual_device() {
        use midir::os::unix::VirtualOutput;
        let name = format!("dj-mode test {}", std::process::id());
        let source = MidiOutput::new("dj-mode test").unwrap().create_virtual(&name).unwrap();
        let scanner = Scanner { input: MidiInput::new("dj-mode test scan").ok(), output: None };
        let mut found = false;
        for _ in 0..20 {
            if scanner.inputs().contains(&name) {
                found = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(found, "the virtual device shows up as an input");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut m = MidiInput::new("dj-mode test in").unwrap();
        m.ignore(Ignore::All);
        let port = m.ports().into_iter().find(|p| m.port_name(p).ok().as_deref() == Some(name.as_str())).unwrap();
        let _conn = m.connect(&port, "in", move |_, b, _| tx.send(decode(b)).unwrap(), ()).unwrap();
        let mut source = source;
        source.send(&[0x90, 36, 100]).unwrap();
        let got = rx.recv_timeout(Duration::from_secs(2)).expect("the message arrives");
        assert_eq!(got, Some(Msg { kind: Kind::Note, channel: 0, number: 36, value: 100, down: true }));
    }
}
