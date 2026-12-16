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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Down on note on (or a value above 0), up on note off (or 0).
    Button,
    /// 0…127 (pitch bend 0…16383) as 0…1, with 64 (8192) right in the middle.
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

    /// Bytes that light the control (None: pitch bend has no light).
    pub fn led_message(&self, on: bool) -> Option<[u8; 3]> {
        let status = match self.kind {
            Kind::Note => 0x90,
            Kind::Cc => 0xB0,
            Kind::Pitch => return None,
        };
        Some([status | (self.channel & 0x0F), self.number & 0x7F, if on { 127 } else { 0 }])
    }
}

/// One message from a device.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Msg {
    pub kind: Kind,
    pub channel: u8,
    pub number: u8,
    /// 0…127, or 0…16383 for pitch bend.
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

/// A fader's value as 0…1, the middle value exactly 0.5 (EQ and tempo
/// centres sit at 64 on 7-bit controllers).
pub fn normalize(m: &Msg) -> f64 {
    let (v, mid, top) = match m.kind {
        Kind::Pitch => (m.value as f64, 8192.0, 16383.0),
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

/// Windows names the two ends of one device "MIDIIN2 (X)" and "MIDIOUT2 (X)".
fn same_device(input: &str, output: &str) -> bool {
    input == output || input.replace("MIDIIN", "MIDI") == output.replace("MIDIOUT", "MIDI")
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

    /// Send lights: to the named device, or to every device for "".
    pub fn send(&self, messages: &[(String, [u8; 3])]) {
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
        // Let go of what an unplugged device held; light everything again.
        let effects = {
            let mut rt = st.control.lock().unwrap();
            rt.midi_leds_reset();
            gone.iter().flat_map(|n| rt.release_all(&format!("midi:{n}:"))).collect::<Vec<_>>()
        };
        super::apply(app, effects);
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
        };
        let on = decode(&[0x92, 36, 127]).unwrap();
        assert!(m.matches("X", &on));
        assert!(!m.matches("Y", &on));
        assert!(MidiMap { device: String::new(), ..m.clone() }.matches("Y", &on), "any device");
        assert!(!m.matches("X", &decode(&[0x93, 36, 127]).unwrap()), "other channel");
        assert_eq!(m.led_message(true), Some([0x92, 36, 127]));
        assert_eq!(MidiMap { kind: Kind::Cc, ..m.clone() }.led_message(false), Some([0xB2, 36, 0]));
        assert!(same_device("MIDIIN2 (DDJ)", "MIDIOUT2 (DDJ)"));
        assert!(!same_device("A", "B"));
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
