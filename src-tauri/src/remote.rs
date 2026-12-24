//! The phone remote: a page for a phone or a tablet on the same Wi-Fi,
//! served by the app itself, so any browser does and nothing has to be
//! installed. Anyone who can reach the port gets the page; doing anything
//! takes the key the QR code in the app carries, and a new key lets every
//! phone go.
//!
//! The page talks over a WebSocket: buttons and faders run the same
//! scripts as keys, MIDI and OSC; the state comes back a few times a second.

use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dj_engine::EngineSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::DeckAction;
use crate::control::run::{Input, Ui};
use crate::library::LibraryTrack;
use crate::net::{self, Frame};
use crate::{AppState, UI_DECKS};

type CmdResult<T> = Result<T, String>;

const PAGE: &str = include_str!("remote.html");
/// Phones at once.
const MAX_PHONES: usize = 16;
/// Messages waiting for one phone; a phone that far behind is let go.
const QUEUE: usize = 64;
/// The page says something at least this often (it pings every 10 s).
const SILENCE: Duration = Duration::from_secs(30);
/// Tracks in one answer.
const MAX_TRACKS: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteSettings {
    pub enabled: bool,
    pub port: u16,
    /// What the QR code carries; made when the remote is first turned on.
    pub key: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        RemoteSettings { enabled: false, port: 8765, key: String::new() }
    }
}

/// 96 random bits, as hex.
pub fn new_key() -> CmdResult<String> {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).map_err(|e| format!("Не удалось получить случайный ключ: {e}"))?;
    Ok(net::hex(&b))
}

/// Compare without telling by the time taken how much matched.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What kind of device, from its browser's User-Agent.
pub fn device_name(agent: &str) -> String {
    let name = if agent.contains("iPhone") {
        "iPhone"
    } else if agent.contains("iPad") {
        "iPad"
    } else if agent.contains("Android") {
        if agent.contains("Mobile") {
            "Android-телефон"
        } else {
            "Android-планшет"
        }
    } else if agent.contains("Macintosh") {
        // iPads ask for desktop pages as a Mac.
        "Mac или iPad"
    } else if agent.contains("Windows") {
        "Windows"
    } else if agent.contains("Linux") {
        "Linux"
    } else {
        "Браузер"
    };
    name.to_string()
}

// -------------------------------------------------------------- server --

/// A connected phone, as the window lists it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Phone {
    pub id: u64,
    pub ip: String,
    pub device: String,
}

enum Out {
    Text(Arc<str>),
    Pong(Vec<u8>),
}

struct Client {
    phone: Phone,
    tx: SyncSender<Out>,
    /// To let it go from outside: both its threads stop.
    sock: TcpStream,
}

type OnMessage = dyn Fn(&Phone, Value) -> Vec<String> + Send + Sync;
/// Who is connected now; who joined (`true`) or left.
type OnChange = dyn Fn(Vec<Phone>, &Phone, bool) + Send + Sync;

/// The web server: the page, and a WebSocket for each phone with the key.
pub struct Server {
    port: u16,
    key: String,
    stop: AtomicBool,
    next: AtomicU64,
    clients: Mutex<Vec<Client>>,
    on_message: Box<OnMessage>,
    on_change: Box<OnChange>,
    listening: Mutex<Option<JoinHandle<()>>>,
}

impl Server {
    pub fn start(ip: IpAddr, port: u16, key: String, on_message: Box<OnMessage>, on_change: Box<OnChange>) -> std::io::Result<Arc<Server>> {
        let listener = TcpListener::bind(SocketAddr::new(ip, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = Arc::new(Server {
            port,
            key,
            stop: AtomicBool::new(false),
            next: AtomicU64::new(1),
            clients: Mutex::new(Vec::new()),
            on_message,
            on_change,
            listening: Mutex::new(None),
        });
        let s = server.clone();
        let listening = thread::Builder::new().name("remote".into()).spawn(move || {
            while !s.stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        let s = s.clone();
                        let _ = thread::Builder::new().name("remote-conn".into()).spawn(move || s.connection(stream, peer));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
        })?;
        *server.listening.lock().unwrap() = Some(listening);
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn phones(&self) -> Vec<Phone> {
        self.clients.lock().unwrap().iter().map(|c| c.phone.clone()).collect()
    }

    /// Send to every phone. One that cannot keep up is let go (it connects
    /// again and gets the whole state).
    pub fn broadcast(&self, text: &str) {
        let text: Arc<str> = text.into();
        for c in self.clients.lock().unwrap().iter() {
            if let Err(TrySendError::Full(_)) = c.tx.try_send(Out::Text(text.clone())) {
                let _ = c.sock.shutdown(Shutdown::Both);
            }
        }
    }

    /// Let every phone go and stop listening; the port is free after it (the
    /// next server, with a new key, wants the same one at once).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.listening.lock().unwrap().take() {
            let _ = t.join();
        }
        for c in self.clients.lock().unwrap().iter() {
            let _ = c.sock.shutdown(Shutdown::Both);
        }
    }

    fn connection(self: Arc<Self>, mut stream: TcpStream, peer: SocketAddr) {
        // Accepted sockets take the listener's non-blocking mode on some systems.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let Ok(req) = net::read_request(&mut stream) else { return };
        if let Some(key) = req.websocket_key() {
            if req.path == "/ws" {
                let device = device_name(req.header("user-agent").unwrap_or(""));
                let key = key.to_string();
                self.websocket(stream, peer, &key, device);
                return;
            }
        }
        let _ = match (req.method.as_str(), req.path.as_str()) {
            ("GET" | "HEAD", "/" | "/index.html") => net::respond(&mut stream, "200 OK", "text/html; charset=utf-8", PAGE.as_bytes()),
            ("GET" | "HEAD", "/icon.svg") => net::respond(&mut stream, "200 OK", "image/svg+xml", ICON.as_bytes()),
            _ => net::respond(&mut stream, "404 Not Found", "text/plain; charset=utf-8", "Нет такой страницы".as_bytes()),
        };
    }

    fn websocket(self: Arc<Self>, mut stream: TcpStream, peer: SocketAddr, ws_key: &str, device: String) {
        if net::websocket_handshake(&mut stream, ws_key).is_err() {
            return;
        }
        // The key comes first, within the head's 10 s.
        let given = match net::read_frame(&mut stream) {
            Ok(Frame::Text(t)) => serde_json::from_str::<Value>(&t).ok().and_then(|v| v.get("k").and_then(Value::as_str).map(str::to_string)),
            _ => None,
        };
        let full = self.clients.lock().unwrap().len() >= MAX_PHONES;
        if full || !given.is_some_and(|k| same(&k, &self.key)) {
            if !full {
                // Guessing goes slowly.
                thread::sleep(Duration::from_secs(1));
            }
            let why = if full { "full" } else { "denied" };
            let _ = net::write_text(&mut stream, &json!({ "t": why }).to_string());
            let _ = net::write_frame(&mut stream, 0x8, &[]);
            return;
        }
        let Ok(sock) = stream.try_clone() else { return };
        let Ok(mut writer) = stream.try_clone() else { return };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let phone = Phone { id, ip: peer.ip().to_string(), device };
        let (tx, rx) = sync_channel::<Out>(QUEUE);
        let _ = thread::Builder::new().name("remote-out".into()).spawn(move || {
            for out in rx {
                let ok = match out {
                    Out::Text(t) => net::write_text(&mut writer, &t),
                    Out::Pong(p) => net::write_frame(&mut writer, 0xA, &p),
                };
                if ok.is_err() {
                    break;
                }
            }
            let _ = net::write_frame(&mut writer, 0x8, &[]);
            let _ = writer.shutdown(Shutdown::Both);
        });
        let _ = tx.try_send(Out::Text(json!({ "t": "hello", "id": id }).to_string().into()));
        let phones = {
            let mut list = self.clients.lock().unwrap();
            list.push(Client { phone: phone.clone(), tx: tx.clone(), sock });
            list.iter().map(|c| c.phone.clone()).collect()
        };
        (self.on_change)(phones, &phone, true);

        let _ = stream.set_read_timeout(Some(SILENCE));
        while !self.stop.load(Ordering::Relaxed) {
            match net::read_frame(&mut stream) {
                Ok(Frame::Text(t)) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    for reply in (self.on_message)(&phone, v) {
                        let _ = tx.try_send(Out::Text(reply.into()));
                    }
                }
                Ok(Frame::Ping(p)) => {
                    let _ = tx.try_send(Out::Pong(p));
                }
                Ok(Frame::Binary(_) | Frame::Pong) => {}
                Ok(Frame::Close) | Err(_) => break,
            }
        }
        let phones = {
            let mut list = self.clients.lock().unwrap();
            list.retain(|c| c.phone.id != id);
            list.iter().map(|c| c.phone.clone()).collect()
        };
        drop(tx);
        let _ = stream.shutdown(Shutdown::Both);
        (self.on_change)(phones, &phone, false);
    }
}

const ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#14171d"/><circle cx="32" cy="32" r="19" fill="none" stroke="#ff5b4d" stroke-width="5"/><circle cx="32" cy="32" r="5" fill="#e8eaf0"/></svg>"##;

// ----------------------------------------------------------------- app --

/// The remote's place in the app.
#[derive(Default)]
pub struct Remote {
    server: Mutex<Option<Arc<Server>>>,
    error: Mutex<Option<String>>,
    /// Decks the window shows (2 or 4).
    decks: AtomicUsize,
    /// The state last sent.
    last: Mutex<String>,
    ticks: AtomicU64,
}

impl Remote {
    /// Decks the window shows (2 before it has said).
    pub fn shown(&self) -> usize {
        self.decks.load(Ordering::Relaxed).clamp(2, UI_DECKS)
    }
}

/// What the window shows.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteView {
    pub enabled: bool,
    pub port: u16,
    /// What the QR code holds.
    pub link: Option<String>,
    /// This computer has no network address (only the loopback).
    pub offline: bool,
    pub listening: bool,
    pub error: Option<String>,
    pub phones: Vec<Phone>,
}

fn view(st: &AppState) -> RemoteView {
    let s = st.settings.lock().unwrap().remote.clone();
    let server = st.remote.server.lock().unwrap().clone();
    let ip = net::lan_ip();
    let link = server.as_ref().map(|srv| format!("http://{}:{}/#{}", ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)), srv.port(), s.key));
    RemoteView {
        enabled: s.enabled,
        port: s.port,
        link,
        offline: ip.is_none(),
        listening: server.is_some(),
        error: st.remote.error.lock().unwrap().clone(),
        phones: server.map(|s| s.phones()).unwrap_or_default(),
    }
}

/// Start or stop the server as the settings say (a new key or port: phones
/// connected before are let go).
pub fn apply(app: &AppHandle) {
    let st = app.state::<AppState>();
    let old = st.remote.server.lock().unwrap().take();
    if let Some(old) = old {
        old.stop();
    }
    *st.remote.error.lock().unwrap() = None;
    let s = st.settings.lock().unwrap().remote.clone();
    if s.enabled && !s.key.is_empty() {
        let (a, b) = (app.clone(), app.clone());
        let started = Server::start(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            s.port,
            s.key.clone(),
            Box::new(move |phone, v| handle(&a, phone, v)),
            Box::new(move |_, phone, joined| changed(&b, phone, joined)),
        );
        match started {
            Ok(server) => {
                log::info!("remote: listening on port {}", server.port());
                *st.remote.server.lock().unwrap() = Some(server);
            }
            Err(e) => {
                *st.remote.error.lock().unwrap() = Some(format!("Порт {} занят или недоступен: {e}", s.port));
            }
        }
    }
    let _ = app.emit("remote-status", view(&st));
}

pub fn shutdown(app: &AppHandle) {
    if let Some(s) = app.state::<AppState>().remote.server.lock().unwrap().take() {
        s.stop();
    }
}

fn changed(app: &AppHandle, phone: &Phone, joined: bool) {
    let st = app.state::<AppState>();
    if joined {
        // Everyone gets the whole state on the next tick.
        st.remote.last.lock().unwrap().clear();
    } else {
        // Let go of whatever it held (a CUE, a bend).
        let effects = st.control.lock().unwrap().release_all(&format!("remote:{}:", phone.id));
        crate::control::apply(app, effects);
    }
    log::info!("remote: {} {} ({})", phone.device, if joined { "joined" } else { "left" }, phone.ip);
    let mut v = view(&st);
    // The server is not done with the list yet when this runs.
    v.phones.retain(|p| joined || p.id != phone.id);
    let _ = app.emit("remote-status", v);
    let _ = app.emit("remote-phone", json!({ "device": phone.device, "ip": phone.ip, "joined": joined }));
}

fn note(text: impl Into<String>) -> Vec<String> {
    vec![json!({ "t": "note", "text": text.into() }).to_string()]
}

fn deck_letter(d: usize) -> char {
    (b'A' + d as u8) as char
}

/// One message from a phone; what to answer it.
fn handle(app: &AppHandle, phone: &Phone, v: Value) -> Vec<String> {
    let st = app.state::<AppState>();
    let deck = v.get("d").and_then(Value::as_u64).map_or(0, |d| d as usize).min(UI_DECKS - 1);
    let script = v.get("s").and_then(Value::as_str).unwrap_or("");
    let path = v.get("p").and_then(Value::as_str).unwrap_or("");
    match v.get("t").and_then(Value::as_str).unwrap_or("") {
        kind @ ("tap" | "down" | "up" | "set") => {
            let id = format!("remote:{}:{deck}:{script}", phone.id);
            let effects = {
                let mut rt = st.control.lock().unwrap();
                rt.world.now = st.started.elapsed().as_secs_f64();
                match kind {
                    "tap" => {
                        let mut e = rt.press(&id, script, deck, Input::Press);
                        e.extend(rt.release(&id));
                        e
                    }
                    "down" => rt.press(&id, script, deck, Input::Press),
                    "up" => rt.release(&id),
                    _ => {
                        let x = v.get("v").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 1.0);
                        rt.press(&id, script, deck, Input::Abs(x))
                    }
                }
            };
            crate::control::apply(app, effects);
            Vec::new()
        }
        "seek" => {
            let snap = st.engine.snapshot();
            let Some(d) = snap.decks.get(deck) else { return Vec::new() };
            if !d.loaded {
                return Vec::new();
            }
            if d.playing {
                return note("Перематывать можно, когда дека стоит");
            }
            let at = v.get("v").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 1.0) * d.duration;
            let _ = crate::commands::send_deck(&st, deck, DeckAction::Seek(at));
            Vec::new()
        }
        "find" => {
            let q = v.get("q").and_then(Value::as_str).unwrap_or("");
            let tracks = find(&st.db.library().tracks, q);
            vec![json!({ "t": "found", "q": q, "tracks": tracks }).to_string()]
        }
        "queue" => {
            let tracks: Vec<Value> = st
                .db
                .automix_list()
                .map(|id| st.db.list_paths(id))
                .unwrap_or_default()
                .iter()
                .take(MAX_TRACKS * 2)
                .filter_map(|p| st.db.track(p))
                .map(|t| track_json(&t))
                .collect();
            vec![json!({ "t": "queue", "tracks": tracks }).to_string()]
        }
        "load" => {
            let Some(t) = st.db.track(path) else { return note("Этого трека нет в библиотеке") };
            if crate::sandbox::deck(&st) == Some(deck) {
                return note(format!("Дека {} сейчас звучит в зале (Sandbox)", deck_letter(deck)));
            }
            if st.engine.snapshot().decks.get(deck).is_some_and(|d| d.playing) {
                return note(format!("Дека {} играет — сначала поставьте её на паузу", deck_letter(deck)));
            }
            let _ = app.emit("control-ui", Ui::LoadPath { deck, path: path.to_string() });
            note(format!("На деку {}: {}", deck_letter(deck), title_of(&t)))
        }
        "automix" => {
            if st.db.track(path).is_none() {
                return note("Этого трека нет в библиотеке");
            }
            let Some(id) = st.db.automix_list() else { return note("Нет списка Automix") };
            let added = st.db.list_add(id, &[path.to_string()]);
            crate::lists::items_changed(app, &st, id);
            note(if added > 0 { "Добавлено в очередь Automix" } else { "Уже в очереди Automix" })
        }
        "karaoke" => {
            let Some(t) = st.db.track(path) else { return note("Этого трека нет в библиотеке") };
            let singer = crate::db::singer_name(v.get("singer").and_then(Value::as_str).unwrap_or(""));
            crate::karaoke::add(app, &st, &[path.to_string()], &singer, false);
            note(format!("Караоке: {} — {}", if singer.is_empty() { "без имени" } else { &singer }, title_of(&t)))
        }
        _ => Vec::new(),
    }
}

fn title_of(t: &LibraryTrack) -> String {
    if t.title.is_empty() {
        std::path::Path::new(&t.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        t.title.clone()
    }
}

fn track_json(t: &LibraryTrack) -> Value {
    json!({
        "p": t.path,
        "t": title_of(t),
        "a": t.artist,
        "b": t.bpm.map(|b| (b * 10.0).round() / 10.0),
        "k": t.camelot.clone().or_else(|| t.key.clone()),
        "l": t.duration.round(),
    })
}

/// Tracks with every word of `q` in their title, artist, album or genre;
/// with no words, the newest. At most [`MAX_TRACKS`].
pub fn find(tracks: &[LibraryTrack], q: &str) -> Vec<Value> {
    let words: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_string).collect();
    let mut hits: Vec<&LibraryTrack> = if words.is_empty() {
        let mut all: Vec<&LibraryTrack> = tracks.iter().collect();
        all.sort_by_key(|t| std::cmp::Reverse(t.added));
        all
    } else {
        let mut hits: Vec<&LibraryTrack> = tracks
            .iter()
            .filter(|t| {
                let hay = format!("{} {} {} {} {}", title_of(t), t.artist, t.album, t.genre, t.camelot.as_deref().unwrap_or("")).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .collect();
        hits.sort_by_cached_key(|t| (t.artist.to_lowercase(), title_of(t).to_lowercase()));
        hits
    };
    hits.truncate(MAX_TRACKS);
    hits.into_iter().map(track_json).collect()
}

fn round(x: f64, places: i32) -> f64 {
    let m = 10f64.powi(places);
    (x * m).round() / m
}

/// How many waiting singers the phone lists.
const KARAOKE_NEXT: usize = 5;

/// The karaoke queue for the phone: who sings, who is next; null when
/// nobody sings and nobody waits.
fn karaoke_json(st: &AppState) -> Value {
    let (now, queue) = crate::karaoke::glance(st);
    if now.is_none() && queue.is_empty() {
        return Value::Null;
    }
    let entry = |e: &crate::db::KaraokeEntry| json!({ "singer": e.singer, "title": e.title, "artist": e.artist, "key": e.key });
    json!({
        "now": now.map(|n| { let mut v = entry(&n.entry); v["starting"] = json!(n.starting); v }),
        "next": queue.iter().take(KARAOKE_NEXT).map(entry).collect::<Vec<_>>(),
        "waiting": queue.len(),
    })
}

/// Faders the page shows, per deck.
const DECK_LEVELS: [&str; 7] = ["volume", "gain", "eq_high", "eq_mid", "eq_low", "filter", "tempo"];

fn state(st: &AppState, snap: &EngineSnapshot) -> String {
    let n = st.remote.decks.load(Ordering::Relaxed).clamp(2, UI_DECKS);
    let karaoke = karaoke_json(st);
    let slots = st.decks.lock().unwrap();
    let (sampler_bank, sampler_names) = crate::sampler::pad_names(&st.sampler.lock().unwrap());
    let recording = st.recorder.lock().unwrap().is_some();
    let broadcasting = st.broadcast.lock().unwrap().is_some();
    let stems_off = st.settings.lock().unwrap().stems == crate::stems::Mode::Off;
    let mut rt = st.control.lock().unwrap();
    let decks: Vec<Value> = snap
        .decks
        .iter()
        .take(n)
        .enumerate()
        .map(|(i, d)| {
            let meta = slots.get(i).and_then(|s| s.meta.as_ref());
            // Names and own colours of the hot cues that are set.
            let labels = slots.get(i).map(|s| s.hot_labels.as_slice()).unwrap_or_default();
            let label = |k: usize| labels.get(k).filter(|_| d.hot_cues.get(k).is_some_and(Option::is_some));
            let levels: serde_json::Map<String, Value> =
                DECK_LEVELS.iter().filter_map(|l| rt.level(l, i).map(|x| (l.to_string(), json!(round(x, 3))))).collect();
            let pads = rt.user_pad_lights(i);
            json!({
                "title": meta.map(|m| m.title.as_str()).unwrap_or(""),
                "artist": meta.map(|m| m.artist.as_str()).unwrap_or(""),
                "bpm": d.bpm.filter(|_| d.loaded).map(|b| round(b * (1.0 + d.tempo), 1)),
                "pos": round(d.position, 1),
                "dur": round(d.duration, 1),
                "loaded": d.loaded,
                "playing": d.playing,
                "cue": d.loaded && !d.playing && (d.position - d.cue).abs() < 0.01,
                "sync": d.sync,
                "loop": d.loop_.as_ref().is_some_and(|l| l.active),
                "keylock": d.key_lock,
                "slip": d.slip,
                "pfl": d.pfl,
                "tempo": round(d.tempo * 100.0, 1),
                "key": round(d.key_shift, 1),
                "hot": d.hot_cues.iter().take(dj_engine::HOT_CUES).map(Option::is_some).collect::<Vec<_>>(),
                "hotName": (0..dj_engine::HOT_CUES).map(|k| label(k).map_or("", |l| l.name.as_str())).collect::<Vec<_>>(),
                "hotColor": (0..dj_engine::HOT_CUES).map(|k| label(k).and_then(|l| l.color.as_deref())).collect::<Vec<_>>(),
                "fx": d.fx_on.iter().take(dj_engine::FX_SLOTS).collect::<Vec<_>>(),
                "lv": levels,
                "pads": pads,
                "stems": d.stems,
                "sm": d.stem_gains.iter().map(|g| *g > 0.0).collect::<Vec<_>>(),
            })
        })
        .collect();
    let user_pads: Vec<Value> = rt.user_pads().iter().map(|p| json!({ "l": p.label, "s": p.script })).collect();
    let sampler: Vec<Value> = sampler_names
        .iter()
        .enumerate()
        .map(|(i, name)| json!({ "n": name, "on": snap.sampler.playing.get(i).copied().unwrap_or(false) }))
        .collect();
    json!({
        "t": "state",
        "decks": decks,
        "xf": rt.level("crossfader", 0).map(|x| round(x, 3)),
        "master": rt.level("master_volume", 0).map(|x| round(x, 3)),
        "sandbox": snap.sandbox.as_ref().map(|s| s.deck),
        "rec": recording,
        "cast": broadcasting,
        "userPads": user_pads,
        "bank": sampler_bank,
        "sampler": sampler,
        "stemsOff": stems_off,
        "karaoke": karaoke,
    })
    .to_string()
}

/// From the status thread: the state to the phones, five times a second
/// when it changed.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    if !st.remote.ticks.fetch_add(1, Ordering::Relaxed).is_multiple_of(12) {
        return;
    }
    let Some(server) = st.remote.server.lock().unwrap().clone() else { return };
    if server.clients.lock().unwrap().is_empty() {
        return;
    }
    let text = state(&st, snap);
    {
        let mut last = st.remote.last.lock().unwrap();
        if *last == text {
            return;
        }
        last.clone_from(&text);
    }
    server.broadcast(&text);
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn remote_get(state: State<AppState>) -> RemoteView {
    view(&state)
}

/// Turn the remote on or off, on this port.
#[tauri::command]
pub fn remote_set(app: AppHandle, state: State<AppState>, enabled: bool, port: u16) -> CmdResult<RemoteView> {
    if port < 1024 {
        return Err("Порт — от 1024 до 65535".into());
    }
    {
        let mut s = state.settings.lock().unwrap();
        if enabled && s.remote.key.is_empty() {
            s.remote.key = new_key()?;
        }
        s.remote.enabled = enabled;
        s.remote.port = port;
        crate::settings::save(&state.paths.data, &s);
    }
    apply(&app);
    Ok(view(&state))
}

/// A new key: the phones connected so far are let go and need the new QR code.
#[tauri::command]
pub fn remote_new_key(app: AppHandle, state: State<AppState>) -> CmdResult<RemoteView> {
    {
        let mut s = state.settings.lock().unwrap();
        s.remote.key = new_key()?;
        crate::settings::save(&state.paths.data, &s);
    }
    apply(&app);
    Ok(view(&state))
}

/// How many decks the window shows (the phone shows as many).
#[tauri::command]
pub fn remote_decks(state: State<AppState>, decks: usize) {
    state.remote.decks.store(decks.clamp(2, UI_DECKS), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn keys_are_new_each_time() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        assert_eq!(a.len(), 24);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(same(&a, &a.clone()));
        assert!(!same(&a, &b));
        assert!(!same(&a, &a[..23]));
    }

    #[test]
    fn devices_by_name() {
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148";
        let pixel = "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 Chrome/131.0 Mobile Safari/537.36";
        let tab = "Mozilla/5.0 (Linux; Android 14; SM-X710) AppleWebKit/537.36 Chrome/131.0 Safari/537.36";
        assert_eq!(device_name(iphone), "iPhone");
        assert_eq!(device_name(pixel), "Android-телефон");
        assert_eq!(device_name(tab), "Android-планшет");
        assert_eq!(device_name(""), "Браузер");
    }

    fn track(path: &str, title: &str, artist: &str, added: u64) -> LibraryTrack {
        LibraryTrack { path: path.into(), title: title.into(), artist: artist.into(), added, duration: 200.4, bpm: Some(124.04), ..LibraryTrack::default() }
    }

    #[test]
    fn finds_by_every_word() {
        let lib = vec![
            track("/m/1.mp3", "Night Drive", "Zed", 1),
            track("/m/2.mp3", "Morning", "Anna Night", 3),
            track("/m/Безымянный.mp3", "", "", 2),
        ];
        let hits = find(&lib, "night");
        let titles: Vec<&str> = hits.iter().map(|t| t["t"].as_str().unwrap()).collect();
        assert_eq!(titles, ["Morning", "Night Drive"], "sorted by artist");
        assert_eq!(find(&lib, "NIGHT zed").len(), 1);
        assert_eq!(find(&lib, "безым")[0]["t"], "Безымянный", "a file with no title goes by its name");
        assert_eq!(hits[0]["b"], 124.0);
        assert_eq!(hits[0]["l"], 200.0);
        let newest: Vec<String> = find(&lib, "  ").iter().map(|t| t["p"].as_str().unwrap().to_string()).collect();
        assert_eq!(newest, ["/m/2.mp3", "/m/Безымянный.mp3", "/m/1.mp3"]);
    }

    /// A browser's side: the handshake, then masked frames.
    struct Browser(TcpStream);

    impl Browser {
        fn open(port: u16) -> Browser {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let key = "dGhlIHNhbXBsZSBub25jZQ==";
            write!(s, "GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: Mozilla/5.0 (iPhone)\r\n\r\n").unwrap();
            let head = net::read_request(&mut s).unwrap();
            assert_eq!(head.header("sec-websocket-accept"), Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
            Browser(s)
        }

        fn send(&mut self, text: &str) {
            let mask = [1u8, 2, 3, 4];
            let p = text.as_bytes();
            assert!(p.len() < 126);
            let mut f = vec![0x81, 0x80 | p.len() as u8];
            f.extend_from_slice(&mask);
            f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
            self.0.write_all(&f).unwrap();
        }

        /// The next text from the server (unmasked).
        fn read(&mut self) -> Option<Value> {
            let mut h = [0u8; 2];
            self.0.read_exact(&mut h).ok()?;
            let mut len = (h[1] & 0x7F) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.0.read_exact(&mut b).ok()?;
                len = u16::from_be_bytes(b) as usize;
            }
            let mut p = vec![0u8; len];
            self.0.read_exact(&mut p).ok()?;
            if h[0] & 0x0F == 0x8 {
                return None;
            }
            serde_json::from_slice(&p).ok()
        }
    }

    use std::io::Write;

    /// Who joined (`true`) and left, in order.
    type Seen = Arc<Mutex<Vec<(u64, bool)>>>;

    fn echo_server() -> (Arc<Server>, Seen) {
        echo_server_at(0)
    }

    fn echo_server_at(port: u16) -> (Arc<Server>, Seen) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let server = Server::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
            "k3y".into(),
            Box::new(|phone, v| vec![json!({ "t": "echo", "from": phone.device, "got": v }).to_string()]),
            Box::new(move |phones, phone, joined| {
                assert_eq!(phones.iter().any(|p| p.id == phone.id), joined);
                s.lock().unwrap().push((phone.id, joined));
            }),
        )
        .unwrap();
        (server, seen)
    }

    #[test]
    fn the_page_is_open_to_all() {
        let (server, _) = echo_server();
        let get = |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let page = get("/");
        assert!(page.starts_with("HTTP/1.1 200 OK"));
        assert!(page.contains("text/html") && page.contains("<html"));
        assert!(get("/icon.svg").contains("image/svg+xml"));
        assert!(get("/secret").starts_with("HTTP/1.1 404"));
        server.stop();
    }

    #[test]
    fn a_phone_with_the_key_talks_and_one_without_is_turned_away() {
        let (server, seen) = echo_server();
        let mut bad = Browser::open(server.port());
        bad.send(r#"{"k":"nope"}"#);
        assert_eq!(bad.read().unwrap()["t"], "denied");
        assert!(bad.read().is_none(), "then closed");

        let mut phone = Browser::open(server.port());
        phone.send(r#"{"k":"k3y"}"#);
        let hello = phone.read().unwrap();
        assert_eq!(hello["t"], "hello");
        phone.send(r#"{"t":"tap","s":"play","d":1}"#);
        let echo = phone.read().unwrap();
        assert_eq!(echo["from"], "iPhone");
        assert_eq!(echo["got"]["s"], "play");
        assert_eq!(server.phones().len(), 1);
        server.broadcast(r#"{"t":"state","n":1}"#);
        assert_eq!(phone.read().unwrap()["n"], 1);

        // Gone: the server notices and says so (the news comes just after
        // the phone leaves the list, outside its lock).
        drop(phone);
        for _ in 0..100 {
            if seen.lock().unwrap().len() >= 2 {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(server.phones().is_empty());
        let id = hello["id"].as_u64().unwrap();
        let got = seen.lock().unwrap().clone();
        assert_eq!(got, [(id, true), (id, false)]);
        server.stop();
    }

    #[test]
    fn stopping_lets_every_phone_go_and_frees_the_port() {
        let (server, _) = echo_server();
        let port = server.port();
        let mut phone = Browser::open(port);
        phone.send(r#"{"k":"k3y"}"#);
        assert_eq!(phone.read().unwrap()["t"], "hello");
        server.stop();
        assert!(phone.read().is_none(), "closed");
        // Free at once: a new key starts the next server on the same port.
        for _ in 0..5 {
            let (next, _) = echo_server_at(port);
            let mut phone = Browser::open(port);
            phone.send(r#"{"k":"k3y"}"#);
            assert_eq!(phone.read().unwrap()["t"], "hello");
            next.stop();
        }
    }
}
