//! OSC: a phone, a tablet or another program controls the decks over the
//! network. Addresses become scripts of the action language:
//!
//! ```text
//! /dj/a/play               a tap (with 1 — pressed, 0 — let go)
//! /dj/b/volume 0.8         a fader, 0…1
//! /dj/a/hotcue/3           words after the action are its arguments
//! /dj/a/pfl/set 1          a switch for a toggle control: 1 on, 0 off
//! /dj/mix/crossfader 0.5   the mix as a whole
//! /dj/run "A sync; B play" any script
//! ```
//!
//! State goes back to the same addresses (lights 1/0, fader positions), and
//! to `/dj/a/title`, `artist`, `bpm`, `elapsed`, `remaining`, `progress`
//! (`bpm_text` and `time_text`: the tempo and what is left as text).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use rosc::{OscMessage, OscPacket, OscType};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use super::run::Input;
use super::script::{self, Sig};
use crate::AppState;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OscSettings {
    pub enabled: bool,
    pub port: u16,
    /// Listen to this computer only.
    pub local_only: bool,
    /// Where state goes; empty: back to whoever sent the last message.
    pub feedback_host: String,
    pub feedback_port: u16,
}

impl Default for OscSettings {
    fn default() -> Self {
        OscSettings { enabled: false, port: 9000, local_only: false, feedback_host: String::new(), feedback_port: 9001 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// Down and up at once.
    Tap,
    Press,
    Release,
    Input(Input),
}

/// What one message runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub id: String,
    pub script: String,
    /// What the feedback shows (the action without `set`).
    pub show: String,
    pub deck: usize,
    pub act: Act,
    /// What goes back to the address: the script's light or level.
    pub feedback: Option<Feedback>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feedback {
    Light,
    Level,
}

fn number(a: &OscType) -> Option<f64> {
    match a {
        OscType::Int(v) => Some(*v as f64),
        OscType::Float(v) => Some(*v as f64),
        OscType::Double(v) => Some(*v),
        OscType::Long(v) => Some(*v as f64),
        OscType::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn deck_of(s: &str) -> Option<usize> {
    match s.to_ascii_lowercase().as_str() {
        "a" | "1" | "mix" | "m" => Some(0),
        "b" | "2" => Some(1),
        "c" | "3" => Some(2),
        "d" | "4" => Some(3),
        _ => None,
    }
}

/// Address part of a deck: a, b, c, d.
pub fn deck_name(d: usize) -> char {
    (b'a' + d as u8) as char
}

/// Encoder-like actions take a value as steps.
const STEPPED: &[&str] = &["jog", "browse", "loop_size", "jump_size"];

/// Turn an address and its arguments into what to run.
pub fn command(addr: &str, args: &[OscType]) -> Option<Command> {
    let parts: Vec<&str> = addr.split('/').filter(|p| !p.is_empty()).collect();
    if parts.first() != Some(&"dj") {
        return None;
    }
    let id = format!("osc:{addr}");
    if parts.get(1) == Some(&"run") {
        let script = args.iter().find_map(|a| if let OscType::String(s) = a { Some(s.clone()) } else { None })?;
        let deck = args
            .iter()
            .skip(1)
            .find_map(|a| match a {
                OscType::String(s) => deck_of(s),
                other => number(other).map(|n| (n as usize).min(1)),
            })
            .unwrap_or(0);
        return Some(Command { id, show: script.clone(), script, deck, act: Act::Tap, feedback: None });
    }
    let deck = deck_of(parts.get(1)?)?;
    let verb = script::verb(parts.get(2)?)?;
    let words = &parts[3..];
    let value = args.iter().find_map(number);
    if words == ["set"] && matches!(verb.sig, Sig::Switch) {
        let on = value.unwrap_or(1.0) > 0.0;
        let script = format!("{} {}", verb.name, if on { "on" } else { "off" });
        return Some(Command { id, script, show: verb.name.to_string(), deck, act: Act::Tap, feedback: Some(Feedback::Light) });
    }
    let script = std::iter::once(verb.name).chain(words.iter().copied()).collect::<Vec<_>>().join(" ");
    script::parse(&script).ok()?;
    let level = words.is_empty() && (matches!(verb.sig, Sig::Level) || verb.name == "fx_param");
    let stepped = words.is_empty() && STEPPED.contains(&verb.name);
    let act = match value {
        None => Act::Tap,
        Some(v) if level => Act::Input(Input::Abs(v.clamp(0.0, 1.0))),
        Some(v) if stepped => {
            if v == 0.0 {
                return None;
            }
            Act::Input(Input::Rel(v))
        }
        Some(v) if v > 0.0 => Act::Press,
        Some(_) => Act::Release,
    };
    let feedback = if stepped {
        None
    } else if level {
        Some(Feedback::Level)
    } else {
        Some(Feedback::Light)
    };
    Some(Command { id, show: script.clone(), script, deck, act, feedback })
}

/// What a deck shows besides lights.
#[derive(Clone, Debug, Default)]
pub struct DeckInfo {
    pub title: String,
    pub artist: String,
    pub bpm: f64,
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
}

/// Time left as a label shows it: "-02:31" ("" without a track).
fn time_text(i: &DeckInfo) -> String {
    if i.duration <= 0.0 {
        return String::new();
    }
    let left = (i.duration - i.position).max(0.0).ceil() as u64;
    format!("-{:02}:{:02}", left / 60, left % 60)
}

/// The fixed part of the feedback, per deck ("a", "b").
pub fn info_messages(decks: &[DeckInfo]) -> Vec<(String, OscType)> {
    let mut out = Vec::new();
    for (d, i) in decks.iter().enumerate() {
        let p = format!("/dj/{}", deck_name(d));
        let remaining = (i.duration - i.position).max(0.0);
        out.push((format!("{p}/title"), OscType::String(i.title.clone())));
        out.push((format!("{p}/artist"), OscType::String(i.artist.clone())));
        out.push((format!("{p}/bpm"), OscType::Float(((i.bpm * 10.0).round() / 10.0) as f32)));
        out.push((format!("{p}/elapsed"), OscType::Float(((i.position * 10.0).floor() / 10.0) as f32)));
        out.push((format!("{p}/remaining"), OscType::Float(((remaining * 10.0).ceil() / 10.0) as f32)));
        let progress = if i.duration > 0.0 { (i.position / i.duration).clamp(0.0, 1.0) } else { 0.0 };
        out.push((format!("{p}/progress"), OscType::Float(((progress * 1000.0).round() / 1000.0) as f32)));
        out.push((format!("{p}/playing"), OscType::Float(if i.playing { 1.0 } else { 0.0 })));
        out.push((format!("{p}/bpm_text"), OscType::String(if i.bpm > 0.0 { format!("{:.1}", i.bpm) } else { String::new() })));
        out.push((format!("{p}/time_text"), OscType::String(time_text(i))));
    }
    out
}

// -------------------------------------------------------------- server --

#[derive(Default)]
pub struct Osc {
    pub settings: Mutex<OscSettings>,
    /// Bumped when the settings change: the server binds again.
    generation: AtomicU64,
    socket: Mutex<Option<UdpSocket>>,
    /// Who sent the last message.
    sender: Mutex<Option<SocketAddr>>,
    pub status: Mutex<OscStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OscStatus {
    /// The address it listens on.
    pub listening: Option<String>,
    pub error: Option<String>,
    /// The last device that sent something.
    pub sender: Option<String>,
}

impl Osc {
    pub fn new(settings: OscSettings) -> Osc {
        Osc { settings: Mutex::new(settings), ..Osc::default() }
    }

    pub fn changed(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Where feedback goes now, if anywhere.
    pub fn target(&self) -> Option<SocketAddr> {
        let s = self.settings.lock().unwrap();
        if !s.enabled {
            return None;
        }
        let host = s.feedback_host.trim();
        let ip: IpAddr = if host.is_empty() {
            self.sender.lock().unwrap().as_ref()?.ip()
        } else if host.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            host.parse().ok()?
        };
        Some(SocketAddr::new(ip, s.feedback_port))
    }

    pub fn send(&self, to: SocketAddr, messages: Vec<(String, OscType)>) {
        if messages.is_empty() {
            return;
        }
        let sock = self.socket.lock().unwrap();
        let Some(sock) = sock.as_ref() else { return };
        // A bundle would be fewer packets, but not every app reads bundles.
        for (addr, arg) in messages {
            if let Ok(b) = rosc::encoder::encode(&OscPacket::Message(OscMessage { addr, args: vec![arg] })) {
                let _ = sock.send_to(&b, to);
            }
        }
    }
}

/// Start the server thread. Call once.
pub fn start(app: AppHandle) {
    let _ = std::thread::Builder::new().name("osc".into()).spawn(move || serve(app));
}

fn serve(app: AppHandle) {
    let st = app.state::<AppState>();
    let osc = &st.osc;
    loop {
        let gen = osc.generation.load(Ordering::Relaxed);
        let s = osc.settings.lock().unwrap().clone();
        let wait_for_change = || {
            while osc.generation.load(Ordering::Relaxed) == gen {
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        if !s.enabled {
            *osc.socket.lock().unwrap() = None;
            *osc.status.lock().unwrap() = OscStatus::default();
            wait_for_change();
            continue;
        }
        let ip = if s.local_only { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
        let sock = match UdpSocket::bind((ip, s.port)) {
            Ok(sock) => sock,
            Err(e) => {
                *osc.socket.lock().unwrap() = None;
                *osc.status.lock().unwrap() = OscStatus { error: Some(format!("Порт {} занят или недоступен: {e}", s.port)), ..OscStatus::default() };
                wait_for_change();
                continue;
            }
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
        *osc.socket.lock().unwrap() = sock.try_clone().ok();
        *osc.status.lock().unwrap() = OscStatus { listening: Some(format!("{ip}:{}", s.port)), ..OscStatus::default() };
        log::info!("OSC: listening on {ip}:{}", s.port);
        let mut buf = vec![0u8; 65536];
        while osc.generation.load(Ordering::Relaxed) == gen {
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            *osc.sender.lock().unwrap() = Some(from);
            {
                let mut status = osc.status.lock().unwrap();
                let who = from.ip().to_string();
                if status.sender.as_deref() != Some(&who) {
                    status.sender = Some(who);
                }
            }
            if let Ok((_, packet)) = rosc::decoder::decode_udp(&buf[..n]) {
                let mut messages = Vec::new();
                flatten(packet, &mut messages);
                for m in messages {
                    if let Some(cmd) = command(&m.addr, &m.args) {
                        let effects = {
                            let mut rt = st.control.lock().unwrap();
                            rt.world.now = st.started.elapsed().as_secs_f64();
                            rt.osc_in(&cmd)
                        };
                        super::apply(&app, effects);
                    }
                }
            }
        }
    }
}

fn flatten(p: OscPacket, out: &mut Vec<OscMessage>) {
    match p {
        OscPacket::Message(m) => out.push(m),
        OscPacket::Bundle(b) => b.content.into_iter().for_each(|p| flatten(p, out)),
    }
}

/// The address of this computer in the local network (to type into a tablet).
/// Connecting a UDP socket sends nothing; it only picks the interface.
pub fn local_ip() -> Option<String> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(10, 254, 254, 254), 1)).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then(|| ip.to_string())
}

/// What was last sent to each address, so only changes go out.
pub type Sent = HashMap<String, OscType>;

#[cfg(test)]
mod tests {
    use super::*;

    fn f(v: f32) -> OscType {
        OscType::Float(v)
    }

    #[test]
    fn addresses() {
        let c = command("/dj/a/play", &[]).unwrap();
        assert_eq!((c.script.as_str(), c.deck, c.act, c.feedback), ("play", 0, Act::Tap, Some(Feedback::Light)));
        assert_eq!(command("/dj/b/cue", &[f(1.0)]).unwrap().act, Act::Press);
        assert_eq!(command("/dj/b/cue", &[f(0.0)]).unwrap().act, Act::Release);
        let v = command("/dj/b/volume", &[f(0.8)]).unwrap();
        assert_eq!((v.deck, v.feedback), (1, Some(Feedback::Level)));
        assert!(matches!(v.act, Act::Input(Input::Abs(x)) if (x - 0.8).abs() < 1e-6));
        let h = command("/dj/a/hotcue/3", &[OscType::Int(1)]).unwrap();
        assert_eq!((h.script.as_str(), h.act), ("hotcue 3", Act::Press));
        assert_eq!(command("/dj/mix/crossfader", &[f(2.0)]).unwrap().act, Act::Input(Input::Abs(1.0)), "clamped");
        assert_eq!(command("/dj/a/jog", &[f(-3.0)]).unwrap().act, Act::Input(Input::Rel(-3.0)));
        assert!(command("/dj/a/jog", &[f(0.0)]).is_none());
        let r = command("/dj/run", &[OscType::String("A sync; B play".into()), OscType::String("b".into())]).unwrap();
        assert_eq!((r.script.as_str(), r.deck, r.act), ("A sync; B play", 1, Act::Tap));
        assert_eq!(command("/dj/c/play", &[]).unwrap().deck, 2);
        assert_eq!(command("/dj/4/play", &[]).unwrap().deck, 3);
        assert!(command("/dj/e/play", &[]).is_none(), "no deck E");
        assert!(command("/dj/a/fly", &[]).is_none(), "no such action");
        assert!(command("/dj/a/hotcue/99", &[]).is_none(), "bad argument");
        assert!(command("/other/a/play", &[]).is_none());
        let on = command("/dj/a/pfl/set", &[f(1.0)]).unwrap();
        assert_eq!((on.script.as_str(), on.show.as_str(), on.act), ("pfl on", "pfl", Act::Tap));
        assert_eq!(command("/dj/a/pfl/set", &[f(0.0)]).unwrap().script, "pfl off");
        assert!(command("/dj/a/volume/set", &[f(1.0)]).is_none(), "only switches");
    }

    #[test]
    fn deck_info() {
        let m = info_messages(&[DeckInfo { title: "T".into(), artist: "A".into(), bpm: 124.04, position: 30.0, duration: 120.0, playing: true }]);
        let get = |k: &str| m.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        assert_eq!(get("/dj/a/title"), Some(OscType::String("T".into())));
        assert_eq!(get("/dj/a/bpm"), Some(f(124.0)));
        assert_eq!(get("/dj/a/remaining"), Some(f(90.0)));
        assert_eq!(get("/dj/a/progress"), Some(f(0.25)));
        assert_eq!(get("/dj/a/playing"), Some(f(1.0)));
        // The same as text, for labels that cannot put a number in shape.
        assert_eq!(get("/dj/a/bpm_text"), Some(OscType::String("124.0".into())));
        assert_eq!(get("/dj/a/time_text"), Some(OscType::String("-01:30".into())));
        let none = info_messages(&[DeckInfo::default()]);
        for k in ["bpm_text", "time_text"] {
            assert!(none.contains(&(format!("/dj/a/{k}"), OscType::String(String::new()))), "{k}: nothing without a track");
        }
    }

    #[test]
    fn over_the_network() {
        // What the server does with a packet, through a real socket.
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let packet = OscPacket::Bundle(rosc::OscBundle {
            timetag: rosc::OscTime { seconds: 0, fractional: 1 },
            content: vec![
                OscPacket::Message(OscMessage { addr: "/dj/a/play".into(), args: vec![] }),
                OscPacket::Message(OscMessage { addr: "/dj/b/volume".into(), args: vec![f(0.5)] }),
            ],
        });
        client.send_to(&rosc::encoder::encode(&packet).unwrap(), server.local_addr().unwrap()).unwrap();
        let mut buf = [0u8; 1024];
        let (n, _) = server.recv_from(&mut buf).unwrap();
        let mut list = Vec::new();
        flatten(rosc::decoder::decode_udp(&buf[..n]).unwrap().1, &mut list);
        let cmds: Vec<Command> = list.iter().filter_map(|m| command(&m.addr, &m.args)).collect();
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[1].script, "volume");
    }
}
