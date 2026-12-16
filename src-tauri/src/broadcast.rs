//! Broadcasting the mix live: to an Icecast or Shoutcast radio server, or
//! straight from this computer to listeners (Direct: a small web server with
//! a player page). The stream is what the audience hears, with the track
//! titles as they come in.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::stream::stream_rate;
use dj_engine::{CastEncoder, CastFormat, EngineSnapshot, LiveInput};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::recorder::{DeckNow, Tracklist};
use crate::AppState;

type CmdResult<T> = Result<T, String>;

const STATUS_EVERY: Duration = Duration::from_millis(250);
/// A deck counts as heard above this gain (as for the tracklist).
const HEARD_GAIN: f32 = 0.05;
/// Between tries to reach the server again.
const RETRY: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A server that takes nothing for this long is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Chunks a direct listener may fall behind before it is let go.
const LISTENER_QUEUE: usize = 512;
/// Bytes of audio between ICY titles (for MP3/AAC listeners that ask).
const ICY_METAINT: usize = 16000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Target {
    /// Listeners connect to this computer.
    #[default]
    Direct,
    Icecast,
    Shoutcast,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CastSettings {
    pub target: Target,
    pub format: CastFormat,
    pub kbps: u32,
    /// Direct: the port listeners connect to.
    pub port: u16,
    /// The radio server.
    pub host: String,
    pub server_port: u16,
    /// Icecast: the mount point (`/live`).
    pub mount: String,
    /// Icecast: the source user (`source`).
    pub user: String,
    pub password: String,
    /// Shoutcast 2: the stream number.
    pub stream_id: u32,
    pub name: String,
    pub genre: String,
    pub description: String,
    pub url: String,
    /// List the stream in the server's public directory.
    pub public: bool,
    /// Send track titles.
    pub titles: bool,
    /// Mix the default input (a microphone) into the stream.
    pub microphone: bool,
}

impl Default for CastSettings {
    fn default() -> Self {
        CastSettings {
            target: Target::Direct,
            format: CastFormat::Ogg,
            kbps: 128,
            port: 8000,
            host: String::new(),
            server_port: 8000,
            mount: "/live".into(),
            user: "source".into(),
            password: String::new(),
            stream_id: 1,
            name: "DJ Mode".into(),
            genre: String::new(),
            description: String::new(),
            url: String::new(),
            public: false,
            titles: true,
            microphone: false,
        }
    }
}

impl CastSettings {
    /// What is wrong with these settings, if anything, before trying.
    pub fn problem(&self) -> Option<String> {
        if !self.format.available() {
            return Some(format!("{} на этой системе недоступен — выберите Ogg Vorbis", format_name(self.format)));
        }
        match self.target {
            Target::Direct if self.port == 0 => Some("Укажите порт для слушателей".into()),
            Target::Direct => None,
            _ if self.host.trim().is_empty() => Some("Укажите адрес сервера в настройках трансляции".into()),
            _ if self.server_port == 0 => Some("Укажите порт сервера".into()),
            _ if self.password.is_empty() => Some("Укажите пароль источника (source password) сервера".into()),
            Target::Shoutcast if self.format == CastFormat::Ogg => Some("Shoutcast не принимает Ogg — выберите AAC или MP3".into()),
            Target::Shoutcast if self.server_port == u16::MAX => Some("Порт Shoutcast слишком большой".into()),
            _ => None,
        }
    }

    fn mount(&self) -> String {
        let m = self.mount.trim();
        if m.starts_with('/') {
            m.to_string()
        } else {
            format!("/{m}")
        }
    }

    fn ice_headers(&self, format: CastFormat, sample_rate: u32) -> String {
        let one = |s: &str| s.replace(['\r', '\n'], " ");
        let mut h = format!(
            "Content-Type: {}\r\nIce-Public: {}\r\nIce-Name: {}\r\nIce-Audio-Info: ice-bitrate={};ice-channels=2;ice-samplerate={}\r\n",
            format.content_type(),
            self.public as u8,
            one(&self.name),
            self.kbps,
            sample_rate
        );
        for (k, v) in [("Ice-Description", &self.description), ("Ice-Genre", &self.genre), ("Ice-Url", &self.url)] {
            if !v.trim().is_empty() {
                h += &format!("{k}: {}\r\n", one(v));
            }
        }
        h
    }
}

fn format_name(f: CastFormat) -> &'static str {
    match f {
        CastFormat::Ogg => "Ogg Vorbis",
        CastFormat::Aac => "AAC",
        CastFormat::Mp3 => "MP3",
    }
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

/// "Artist - Title", or the title alone.
fn song(artist: &str, title: &str) -> String {
    if artist.is_empty() {
        title.to_string()
    } else {
        format!("{artist} - {title}")
    }
}

// ------------------------------------------------------------ servers --

/// Why the server didn't take the stream; `fatal`: trying again won't help.
#[derive(Debug, PartialEq)]
pub struct Refused {
    pub message: String,
    pub fatal: bool,
}

fn retry(message: String) -> Refused {
    Refused { message, fatal: false }
}

fn fatal(message: String) -> Refused {
    Refused { message, fatal: true }
}

fn open(host: &str, port: u16) -> Result<TcpStream, Refused> {
    let addrs: Vec<SocketAddr> = (host.trim(), port)
        .to_socket_addrs()
        .map_err(|e| retry(format!("Не найден сервер {host}: {e}")))?
        .collect();
    let mut last = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
            Ok(s) => {
                s.set_nodelay(true).ok();
                s.set_read_timeout(Some(CONNECT_TIMEOUT)).ok();
                s.set_write_timeout(Some(WRITE_TIMEOUT)).ok();
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(retry(match last {
        Some(e) => format!("Сервер {host}:{port} не отвечает: {e}"),
        None => format!("Не найден сервер {host}"),
    }))
}

/// The server's answer, up to the blank line (or what came before it went
/// quiet).
fn read_reply(s: &mut TcpStream) -> String {
    let mut got = Vec::new();
    let mut b = [0u8; 512];
    while got.len() < 8192 {
        match s.read(&mut b) {
            Ok(0) => break,
            Ok(n) => {
                got.extend_from_slice(&b[..n]);
                if got.windows(4).any(|w| w == b"\r\n\r\n") || got.windows(2).any(|w| w == b"\n\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

fn status_code(reply: &str) -> Option<(u16, String)> {
    let line = reply.lines().next()?;
    let mut parts = line.splitn(3, ' ');
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    let code = parts.next()?.parse().ok()?;
    Some((code, parts.next().unwrap_or("").trim().to_string()))
}

/// Connect to the server as the stream's source, ready for the audio.
pub fn connect(s: &CastSettings, format: CastFormat, sample_rate: u32) -> Result<TcpStream, Refused> {
    match s.target {
        Target::Icecast => icecast(s, format, sample_rate),
        Target::Shoutcast => shoutcast(s, format),
        Target::Direct => Err(fatal("Direct не подключается к серверу".into())),
    }
}

fn icecast(s: &CastSettings, format: CastFormat, sample_rate: u32) -> Result<TcpStream, Refused> {
    let auth = base64(format!("{}:{}", s.user.trim(), s.password).as_bytes());
    // Icecast 2.4 takes PUT; older ones only SOURCE.
    for method in ["PUT", "SOURCE"] {
        let mut c = open(&s.host, s.server_port)?;
        let (version, expect) = if method == "PUT" { ("HTTP/1.1", "Expect: 100-continue\r\n") } else { ("HTTP/1.0", "") };
        let req = format!(
            "{method} {} {version}\r\nHost: {}:{}\r\nAuthorization: Basic {auth}\r\nUser-Agent: DJ Mode\r\n{}{expect}\r\n",
            s.mount(),
            s.host.trim(),
            s.server_port,
            s.ice_headers(format, sample_rate)
        );
        c.write_all(req.as_bytes()).map_err(|e| retry(format!("Сервер оборвал связь: {e}")))?;
        let reply = read_reply(&mut c);
        match status_code(&reply) {
            Some((100 | 200, _)) => {
                c.set_read_timeout(None).ok();
                return Ok(c);
            }
            Some((401, _)) => return Err(fatal("Сервер не принял пароль: проверьте пользователя (обычно source) и пароль источника".into())),
            Some((403, why)) => return Err(fatal(format!("Сервер не пустил поток: {why} (точка монтирования занята или формат не разрешён)"))),
            Some((404, _)) => return Err(fatal(format!("На сервере нет точки монтирования {}", s.mount()))),
            Some((400 | 405 | 501, _)) if method == "PUT" => continue,
            Some((code, why)) => return Err(retry(format!("Сервер ответил {code} {why}"))),
            None if method == "PUT" && reply.trim().is_empty() => continue,
            None => return Err(retry(format!("Непонятный ответ сервера: {}", reply.lines().next().unwrap_or("")))),
        }
    }
    Err(retry("Сервер не принял поток ни по PUT, ни по SOURCE".into()))
}

fn shoutcast(s: &CastSettings, format: CastFormat) -> Result<TcpStream, Refused> {
    // The source port is the next one after the listeners' port.
    let mut c = open(&s.host, s.server_port + 1)?;
    let pass = if s.stream_id > 1 { format!("{}:#{}", s.password, s.stream_id) } else { s.password.clone() };
    c.write_all(format!("{pass}\r\n").as_bytes()).map_err(|e| retry(format!("Сервер оборвал связь: {e}")))?;
    let reply = read_reply(&mut c);
    if !reply.trim_start().starts_with("OK") {
        let first = reply.lines().next().unwrap_or("").trim().to_string();
        return Err(if first.to_lowercase().contains("password") || first.is_empty() {
            fatal("Shoutcast не принял пароль источника".into())
        } else {
            fatal(format!("Shoutcast не пустил поток: {first}"))
        });
    }
    let one = |x: &str| x.replace(['\r', '\n'], " ");
    let kind = match format {
        CastFormat::Aac => "audio/aacp",
        f => f.content_type(),
    };
    let head = format!(
        "content-type:{kind}\r\nicy-name:{}\r\nicy-genre:{}\r\nicy-url:{}\r\nicy-pub:{}\r\nicy-br:{}\r\n\r\n",
        one(&s.name),
        one(&s.genre),
        one(&s.url),
        s.public as u8,
        s.kbps
    );
    c.write_all(head.as_bytes()).map_err(|e| retry(format!("Сервер оборвал связь: {e}")))?;
    c.set_read_timeout(None).ok();
    Ok(c)
}

/// The request that puts a title on the server, for formats whose stream
/// can't carry it (AAC, MP3): (host, port, request).
pub fn title_request(s: &CastSettings, artist: &str, title: &str) -> Option<(String, u16, String)> {
    let song = enc(&song(artist, title));
    let host = s.host.trim().to_string();
    let req = match s.target {
        Target::Icecast => format!(
            "GET /admin/metadata?mount={}&mode=updinfo&song={song}&charset=UTF-8 HTTP/1.0\r\nHost: {host}:{}\r\nAuthorization: Basic {}\r\nUser-Agent: DJ Mode\r\n\r\n",
            enc(&s.mount()),
            s.server_port,
            base64(format!("{}:{}", s.user.trim(), s.password).as_bytes())
        ),
        // Shoutcast 1 wants a browser's name.
        Target::Shoutcast => format!(
            "GET /admin.cgi?pass={}&mode=updinfo&song={song}&sid={} HTTP/1.0\r\nHost: {host}:{}\r\nUser-Agent: Mozilla/5.0 (compatible; DJ Mode)\r\n\r\n",
            enc(&s.password),
            s.stream_id.max(1),
            s.server_port
        ),
        Target::Direct => return None,
    };
    Some((host, s.server_port, req))
}

fn send_title(s: &CastSettings, artist: &str, title: &str) {
    let Some((host, port, req)) = title_request(s, artist, title) else { return };
    thread::spawn(move || {
        let r = open(&host, port).map_err(|e| e.message).and_then(|mut c| {
            c.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
            Ok(read_reply(&mut c))
        });
        match r {
            Ok(reply) if matches!(status_code(&reply), Some((200, _))) => {}
            Ok(reply) => log::warn!("title update: {}", reply.lines().next().unwrap_or("")),
            Err(e) => log::warn!("title update: {e}"),
        }
    });
}

// ------------------------------------------------------------- direct --

struct Listener {
    tx: SyncSender<Arc<[u8]>>,
}

/// Listeners straight in: the stream as it is encoded goes to each.
pub struct Hub {
    format: CastFormat,
    name: String,
    genre: String,
    kbps: u32,
    listeners: Mutex<Vec<Listener>>,
    /// What a listener joining now gets first.
    header: Mutex<Arc<[u8]>>,
    /// The title now ("Artist - Title").
    title: Mutex<String>,
    stop: AtomicBool,
    metaint: usize,
    pub port: u16,
}

impl Hub {
    /// Listen on `addr` (all addresses in the app; the loopback in tests).
    pub fn start(addr: (IpAddr, u16), s: &CastSettings, format: CastFormat) -> io::Result<Arc<Hub>> {
        Self::start_with(addr, s, format, ICY_METAINT)
    }

    fn start_with(addr: (IpAddr, u16), s: &CastSettings, format: CastFormat, metaint: usize) -> io::Result<Arc<Hub>> {
        let sock = TcpListener::bind(addr)?;
        sock.set_nonblocking(true)?;
        let hub = Arc::new(Hub {
            format,
            name: s.name.clone(),
            genre: s.genre.clone(),
            kbps: s.kbps,
            listeners: Mutex::new(Vec::new()),
            header: Mutex::new(Arc::from(Vec::new())),
            title: Mutex::new(String::new()),
            stop: AtomicBool::new(false),
            metaint,
            port: sock.local_addr()?.port(),
        });
        let h = hub.clone();
        thread::Builder::new().name("cast-listen".into()).spawn(move || h.accept(sock))?;
        Ok(hub)
    }

    fn accept(self: Arc<Self>, sock: TcpListener) {
        while !self.stop.load(Relaxed) {
            match sock.accept() {
                Ok((c, _)) => {
                    let h = self.clone();
                    thread::spawn(move || h.serve(c));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(100)),
                Err(e) => {
                    log::warn!("listeners: {e}");
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
    }

    pub fn listeners(&self) -> usize {
        self.listeners.lock().unwrap().len()
    }

    pub fn set_title(&self, t: &str) {
        *self.title.lock().unwrap() = t.to_string();
    }

    /// Out to every listener; `header`: what joiners get first from now on
    /// (a new stream begins in this chunk). One that has fallen too far
    /// behind is let go.
    pub fn publish(&self, chunk: &[u8], header: Option<&[u8]>) {
        let mut ls = self.listeners.lock().unwrap();
        if let Some(h) = header {
            *self.header.lock().unwrap() = Arc::from(h);
        }
        if chunk.is_empty() {
            return;
        }
        let data: Arc<[u8]> = Arc::from(chunk);
        ls.retain(|l| match l.tx.try_send(data.clone()) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
        });
    }

    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
        self.listeners.lock().unwrap().clear();
    }

    fn serve(self: Arc<Self>, mut c: TcpStream) {
        c.set_read_timeout(Some(Duration::from_secs(5))).ok();
        c.set_write_timeout(Some(WRITE_TIMEOUT)).ok();
        let Ok(read) = c.try_clone() else { return };
        let mut r = BufReader::new(read);
        let mut line = String::new();
        if r.read_line(&mut line).is_err() {
            return;
        }
        let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut icy = false;
        loop {
            let mut h = String::new();
            match r.read_line(&mut h) {
                Ok(0) | Err(_) => break,
                Ok(_) if h.trim().is_empty() => break,
                Ok(_) => {
                    if let Some((k, v)) = h.split_once(':') {
                        icy |= k.trim().eq_ignore_ascii_case("icy-metadata") && v.trim() == "1";
                    }
                }
            }
        }
        let path = path.split('?').next().unwrap_or("/");
        match path {
            "/" | "/index.html" => {
                let page = player_page(&self.name);
                let _ = c.write_all(
                    format!("HTTP/1.0 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-cache\r\n\r\n{page}", page.len())
                        .as_bytes(),
                );
            }
            "/now" => {
                let body = serde_json::json!({ "title": *self.title.lock().unwrap(), "listeners": self.listeners() }).to_string();
                let _ = c.write_all(
                    format!(
                        "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
            "/stream" | "/live" | "/stream.ogg" | "/stream.aac" | "/stream.mp3" => self.stream(c, icy && self.format != CastFormat::Ogg),
            _ => {
                let _ = c.write_all(b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            }
        }
    }

    fn stream(&self, mut c: TcpStream, icy: bool) {
        let one = |x: &str| x.replace(['\r', '\n'], " ");
        let mut head = format!(
            "HTTP/1.0 200 OK\r\nContent-Type: {}\r\nCache-Control: no-cache, no-store\r\nAccess-Control-Allow-Origin: *\r\nicy-name: {}\r\nicy-br: {}\r\n",
            self.format.content_type(),
            one(&self.name),
            self.kbps
        );
        if !self.genre.is_empty() {
            head += &format!("icy-genre: {}\r\n", one(&self.genre));
        }
        if icy {
            head += &format!("icy-metaint: {}\r\n", self.metaint);
        }
        head += "\r\n";
        if c.write_all(head.as_bytes()).is_err() {
            return;
        }
        let (tx, rx) = sync_channel::<Arc<[u8]>>(LISTENER_QUEUE);
        {
            let mut ls = self.listeners.lock().unwrap();
            let header = self.header.lock().unwrap().clone();
            if !header.is_empty() && tx.try_send(header).is_err() {
                return;
            }
            ls.push(Listener { tx });
        }
        let mut since = 0usize;
        let mut sent_title = String::new();
        while let Ok(chunk) = rx.recv() {
            let ok = if icy { self.write_icy(&mut c, &chunk, &mut since, &mut sent_title) } else { c.write_all(&chunk) };
            if ok.is_err() || self.stop.load(Relaxed) {
                break;
            }
        }
        let _ = c.shutdown(Shutdown::Both);
    }

    /// Audio with a title block every `metaint` bytes (empty when the title
    /// hasn't changed).
    fn write_icy(&self, c: &mut TcpStream, mut chunk: &[u8], since: &mut usize, sent: &mut String) -> io::Result<()> {
        while !chunk.is_empty() {
            let n = (self.metaint - *since).min(chunk.len());
            c.write_all(&chunk[..n])?;
            chunk = &chunk[n..];
            *since += n;
            if *since == self.metaint {
                *since = 0;
                let title = self.title.lock().unwrap().clone();
                if title != *sent {
                    c.write_all(&icy_block(&title))?;
                    *sent = title;
                } else {
                    c.write_all(&[0])?;
                }
            }
        }
        Ok(())
    }
}

/// `StreamTitle='…';` in 16-byte units, after its length byte.
pub fn icy_block(title: &str) -> Vec<u8> {
    let mut t = title.replace('\'', "’");
    // At most 255 × 16 bytes.
    while t.len() > 4000 {
        t.pop();
    }
    let text = format!("StreamTitle='{t}';");
    let units = text.len().div_ceil(16);
    let mut b = Vec::with_capacity(1 + units * 16);
    b.push(units as u8);
    b.extend_from_slice(text.as_bytes());
    b.resize(1 + units * 16, 0);
    b
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The page listeners open: a player and the title now.
fn player_page(name: &str) -> String {
    let name = html_escape(name);
    format!(
        r#"<!DOCTYPE html>
<html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{name}</title>
<style>
body{{margin:0;min-height:100vh;display:grid;place-items:center;background:#101216;color:#e8eaf0;font:16px system-ui,sans-serif}}
main{{width:min(420px,90vw);padding:28px;border:1px solid #2a2f3a;border-radius:16px;background:#171a21;text-align:center}}
h1{{margin:0 0 6px;font-size:22px}}.live{{color:#ff4d5e;font-size:12px;font-weight:800;letter-spacing:.12em}}
#now{{min-height:1.4em;margin:18px 0;color:#9aa3b5}}audio{{width:100%}}
</style></head>
<body><main><div class="live">● В ЭФИРЕ</div><h1>{name}</h1><div id="now"></div>
<audio controls preload="none" src="/stream"></audio></main>
<script>
async function now(){{try{{const r=await fetch('/now');const j=await r.json();document.getElementById('now').textContent=j.title||'';}}catch(e){{}}}}
now();setInterval(now,5000);
</script></body></html>"#
    )
}

/// This computer's address on the local network (no packet is sent:
/// connecting a UDP socket only picks the route).
pub fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

// ------------------------------------------------------------ session --

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CastStatus {
    pub live: bool,
    /// connecting | live | retrying | off
    pub state: &'static str,
    pub error: Option<String>,
    pub secs: f64,
    pub bytes: u64,
    /// Direct: listeners now.
    pub listeners: usize,
    pub title: String,
    /// Direct: where listeners connect.
    pub links: Vec<String>,
    pub target: Target,
}

pub struct Session {
    settings: CastSettings,
    stop: AtomicBool,
    started: Instant,
    state: Mutex<(&'static str, Option<String>)>,
    bytes: AtomicU64,
    tracklist: Mutex<Tracklist>,
    /// The title for the stream to take up: (artist, title).
    pending: Mutex<Option<(String, String)>>,
    title: Mutex<String>,
    hub: Option<Arc<Hub>>,
    last_status: Mutex<Instant>,
    links: Vec<String>,
}

impl Session {
    fn set_state(&self, state: &'static str, error: Option<String>) {
        *self.state.lock().unwrap() = (state, error);
    }

    fn status(&self) -> CastStatus {
        let (state, error) = self.state.lock().unwrap().clone();
        CastStatus {
            live: true,
            state,
            error,
            secs: self.started.elapsed().as_secs_f64(),
            bytes: self.bytes.load(Relaxed),
            listeners: self.hub.as_ref().map_or(0, |h| h.listeners()),
            title: self.title.lock().unwrap().clone(),
            links: self.links.clone(),
            target: self.settings.target,
        }
    }

    /// A new title: for the stream, the server, the listeners.
    fn retitle(&self, artist: &str, title: &str) {
        let s = song(artist, title);
        if s.trim().is_empty() || *self.title.lock().unwrap() == s {
            return;
        }
        *self.title.lock().unwrap() = s.clone();
        if !self.settings.titles {
            return;
        }
        if let Some(h) = &self.hub {
            h.set_title(&s);
        }
        *self.pending.lock().unwrap() = Some((artist.to_string(), title.to_string()));
    }
}

/// Where the encoded stream goes.
enum Outlet {
    Server(TcpStream),
    Direct(Arc<Hub>),
}

fn run(app: AppHandle, session: Arc<Session>, mut mic: Option<LiveInput>) {
    let st = app.state::<AppState>();
    let s = session.settings.clone();
    let mut tap = None;
    let mut rate = 0u32;
    let mut enc: Option<CastEncoder> = None;
    let mut outlet: Option<Outlet> = session.hub.clone().map(Outlet::Direct);
    let mut next_try = Instant::now();
    let mut buf = Vec::with_capacity(1 << 16);
    let mut out = Vec::with_capacity(1 << 16);
    let end = |msg: String| {
        session.set_state("off", Some(msg));
        session.stop.store(true, Relaxed);
    };
    while !session.stop.load(Relaxed) {
        // A tap on the master: at the start, and after the audio restarts.
        if tap.as_ref().is_none_or(|t: &dj_engine::RecordTap| t.closed()) {
            let sr = st.engine.snapshot().sample_rate;
            match (sr > 0).then(|| st.engine.broadcast_start()).flatten() {
                Some(t) => {
                    tap = Some(t);
                    if sr != rate {
                        rate = sr;
                        enc = None;
                    }
                }
                None => {
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }
        // The server: connect, and again after it drops.
        if matches!(s.target, Target::Icecast | Target::Shoutcast) && outlet.is_none() && Instant::now() >= next_try {
            // (The last error stays on show while trying again.)
            let last = session.state.lock().unwrap().1.clone();
            session.set_state(if session.bytes.load(Relaxed) == 0 { "connecting" } else { "retrying" }, last);
            match connect(&s, s.format, stream_rate(rate).unwrap_or(rate)) {
                Ok(c) => {
                    outlet = Some(Outlet::Server(c));
                    // Each connection starts a stream of its own (headers first),
                    // from now: what piled up while connecting is stale.
                    enc = None;
                    if let Some(t) = tap.as_mut() {
                        while t.drain(&mut buf, 1 << 16) > 0 {
                            buf.clear();
                        }
                    }
                    session.set_state("live", None);
                }
                Err(r) if r.fatal => {
                    end(r.message);
                    break;
                }
                Err(r) => {
                    session.set_state("retrying", Some(r.message));
                    next_try = Instant::now() + RETRY;
                }
            }
        }
        buf.clear();
        let t = tap.as_mut().unwrap();
        if t.drain(&mut buf, 1 << 16) == 0 {
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        if let Some(m) = &mut mic {
            m.mix_into(&mut buf, rate, 1.0);
        }
        let Some(o) = &outlet else { continue };
        out.clear();
        let mut new_header = false;
        if enc.is_none() {
            let title = session.title.lock().unwrap().clone();
            let (artist, name) = title.split_once(" - ").unwrap_or(("", &title));
            match CastEncoder::new(s.format, rate, s.kbps, (s.titles && !title.is_empty()).then_some((artist, name))) {
                Ok(e) => {
                    out.extend_from_slice(e.header());
                    new_header = true;
                    enc = Some(e);
                    // A server that takes titles apart hears the one now.
                    if s.titles && !s.format.titles_in_stream() && !title.is_empty() {
                        send_title(&s, artist, name);
                    }
                }
                Err(e) => {
                    end(format!("Кодировщик {} не запустился: {e}", format_name(s.format)));
                    break;
                }
            }
        }
        let e = enc.as_mut().unwrap();
        if let Some((artist, title)) = session.pending.lock().unwrap().take() {
            match e.retitle(&artist, &title, &mut out) {
                Ok(true) => new_header = true,
                Ok(false) => send_title(&s, &artist, &title),
                Err(err) => log::warn!("title in the stream: {err}"),
            }
        }
        if let Err(err) = e.encode(&buf, &mut out) {
            end(format!("Кодировщик остановился: {err}"));
            break;
        }
        match o {
            Outlet::Direct(h) => h.publish(&out, new_header.then(|| e.header())),
            Outlet::Server(c) => {
                let mut c = c;
                if let Err(err) = c.write_all(&out) {
                    session.set_state("retrying", Some(format!("Связь с сервером потеряна ({err}) — подключаюсь снова")));
                    outlet = None;
                    next_try = Instant::now() + Duration::from_secs(1);
                    continue;
                }
            }
        }
        session.bytes.fetch_add(out.len() as u64, Relaxed);
    }
    st.engine.broadcast_stop();
    if let Some(Outlet::Server(c)) = &outlet {
        let _ = c.shutdown(Shutdown::Both);
    }
    if let Some(h) = &session.hub {
        h.stop();
    }
    let mut cur = st.broadcast.lock().unwrap();
    if cur.as_ref().is_some_and(|c| Arc::ptr_eq(c, &session)) {
        *cur = None;
    }
    drop(cur);
    let (_, error) = session.state.lock().unwrap().clone();
    let _ = app.emit("cast-status", CastStatus { state: "off", error, ..CastStatus::default() });
}

/// The track heard loudest now, if any: the title to start with.
fn loudest(app: &AppHandle, snap: &EngineSnapshot) -> Option<(String, String)> {
    let st = app.state::<AppState>();
    let decks = st.decks.lock().unwrap();
    let heard = snap.heard();
    let (slot, _) = decks
        .iter()
        .zip(heard.iter())
        .filter(|(slot, d)| d.loaded && d.playing && d.out_gain > HEARD_GAIN && slot.track_id == d.track_id && slot.meta.is_some())
        .max_by(|a, b| a.1.out_gain.total_cmp(&b.1.out_gain))?;
    let m = slot.meta.as_ref()?;
    let title = if m.title.is_empty() {
        std::path::Path::new(&m.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        m.title.clone()
    };
    Some((m.artist.clone(), title))
}

/// From the status thread: follow what the audience hears for the titles,
/// and tell the window how the stream is going.
pub fn tick(app: &AppHandle, snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    let Some(session) = st.broadcast.lock().unwrap().clone() else { return };
    let added = {
        let decks = st.decks.lock().unwrap();
        let heard = snap.heard();
        let now: Vec<DeckNow> = decks
            .iter()
            .zip(heard.iter())
            .map(|(slot, d)| DeckNow {
                track_id: if d.loaded { d.track_id } else { 0 },
                heard: d.playing && d.out_gain > HEARD_GAIN,
                meta: slot.meta.as_ref().filter(|_| slot.track_id == d.track_id),
            })
            .collect();
        let mut tl = session.tracklist.lock().unwrap();
        tl.update(session.started.elapsed().as_secs_f64(), &now);
        tl.entries.last().cloned()
    };
    if let Some(e) = added {
        session.retitle(&e.artist, &e.title);
    }
    let mut last = session.last_status.lock().unwrap();
    if last.elapsed() >= STATUS_EVERY {
        *last = Instant::now();
        let _ = app.emit("cast-status", session.status());
    }
}

/// On quit: end the stream.
pub fn shutdown(app: &AppHandle) {
    let st = app.state::<AppState>();
    let Some(s) = st.broadcast.lock().unwrap().clone() else { return };
    s.stop.store(true, Relaxed);
    let t = Instant::now();
    while st.broadcast.lock().unwrap().is_some() && t.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(20));
    }
}

// ----------------------------------------------------------- commands --

#[tauri::command]
pub fn broadcast_start(app: AppHandle, state: State<AppState>) -> CmdResult<()> {
    if state.broadcast.lock().unwrap().is_some() {
        return Ok(());
    }
    let s = state.settings.lock().unwrap().broadcast.clone();
    if let Some(p) = s.problem() {
        return Err(p);
    }
    let snap = state.engine.snapshot();
    if !snap.running {
        return Err("Нет звука: сначала откройте аудиоустройство".into());
    }
    // Above 48 kHz the stream goes out at half or a quarter of the rate.
    let Some(rate) = stream_rate(snap.sample_rate) else {
        return Err(format!("Из {} Гц поток не получить — выберите 44,1 или 48 кГц в настройках звука", snap.sample_rate));
    };
    if s.format != CastFormat::Ogg && !matches!(rate, 44100 | 48000) && !(s.format == CastFormat::Mp3 && rate == 32000) {
        return Err(format!("{} работает на 44,1 или 48 кГц, а звук идёт на {} Гц — выберите Ogg Vorbis или другую частоту", format_name(s.format), snap.sample_rate));
    }
    let (hub, links) = if s.target == Target::Direct {
        let hub = Hub::start((IpAddr::from([0, 0, 0, 0]), s.port), &s, s.format).map_err(|e| {
            if e.kind() == io::ErrorKind::AddrInUse {
                format!("Порт {} занят другой программой — выберите другой в настройках трансляции", s.port)
            } else {
                format!("Не получилось открыть порт {}: {e}", s.port)
            }
        })?;
        let mut links = Vec::new();
        if let Some(ip) = lan_ip() {
            links.push(format!("http://{ip}:{}/", hub.port));
        }
        links.push(format!("http://localhost:{}/", hub.port));
        (Some(hub), links)
    } else {
        (None, Vec::new())
    };
    let mic = match s.microphone {
        false => None,
        true => Some(LiveInput::open().map_err(|e| {
            if let Some(h) = &hub {
                h.stop();
            }
            format!("Микрофон не открылся ({e}). Снимите «микрофон» в настройках трансляции или подключите вход")
        })?),
    };
    let session = Arc::new(Session {
        settings: s.clone(),
        stop: AtomicBool::new(false),
        started: Instant::now(),
        state: Mutex::new((if s.target == Target::Direct { "live" } else { "connecting" }, None)),
        bytes: AtomicU64::new(0),
        tracklist: Mutex::new(Tracklist::default()),
        pending: Mutex::new(None),
        title: Mutex::new(String::new()),
        hub,
        last_status: Mutex::new(Instant::now() - STATUS_EVERY),
        links,
    });
    if let Some((artist, title)) = loudest(&app, &snap) {
        let t = song(&artist, &title);
        if let Some(h) = session.hub.as_ref().filter(|_| s.titles) {
            h.set_title(&t);
        }
        *session.title.lock().unwrap() = t;
    }
    *state.broadcast.lock().unwrap() = Some(session.clone());
    let _ = app.emit("cast-status", session.status());
    let app2 = app.clone();
    thread::Builder::new()
        .name("broadcast".into())
        .spawn(move || run(app2, session, mic))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn broadcast_stop(state: State<AppState>) {
    if let Some(s) = state.broadcast.lock().unwrap().as_ref() {
        s.set_state("off", None);
        s.stop.store(true, Relaxed);
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CastSettingsView {
    pub settings: CastSettings,
    pub formats: Vec<CastFormat>,
    pub lan: Option<String>,
}

#[tauri::command]
pub fn broadcast_settings(state: State<AppState>) -> CastSettingsView {
    CastSettingsView {
        settings: state.settings.lock().unwrap().broadcast.clone(),
        formats: CastFormat::ALL.into_iter().filter(|f| f.available()).collect(),
        lan: lan_ip().map(|ip| ip.to_string()),
    }
}

#[tauri::command]
pub fn set_broadcast_settings(state: State<AppState>, settings: CastSettings) {
    let mut s = state.settings.lock().unwrap();
    s.broadcast = settings;
    crate::settings::save(&state.paths.data, &s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn local() -> IpAddr {
        IpAddr::from(Ipv4Addr::LOCALHOST)
    }

    fn server(target: Target, port: u16) -> CastSettings {
        CastSettings { target, host: "127.0.0.1".into(), server_port: port, password: "hackme".into(), ..CastSettings::default() }
    }

    /// A fake server: answers each connection in turn with the given reply,
    /// and hands back what came in (the request, then everything up to
    /// `body` bytes past the end of the headers).
    fn fake(replies: Vec<&'static str>, body: usize) -> (u16, thread::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind((local(), 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let mut got = Vec::new();
            for reply in replies {
                let (mut c, _) = l.accept().unwrap();
                c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                // Shoutcast sends its password on a line of its own, and
                // its headers after the answer.
                let shout = reply.starts_with("OK2") || reply.starts_with("invalid");
                let mut seen = Vec::new();
                let mut b = [0u8; 1];
                let until = |seen: &[u8]| if shout { seen.ends_with(b"\n") } else { seen.ends_with(b"\r\n\r\n") };
                while !until(&seen) && c.read(&mut b).unwrap_or(0) == 1 {
                    seen.push(b[0]);
                }
                c.write_all(reply.as_bytes()).unwrap();
                let taken = reply.contains(" 100 ") || reply.contains(" 200 ") || reply.starts_with("OK2");
                if taken && body > 0 {
                    let at = seen.len();
                    let mut headers_done = !shout;
                    let mut after = 0;
                    while after < body && c.read(&mut b).unwrap_or(0) == 1 {
                        seen.push(b[0]);
                        if headers_done {
                            after += 1;
                        } else if seen[at..].ends_with(b"\r\n\r\n") {
                            headers_done = true;
                        }
                    }
                }
                got.push(String::from_utf8_lossy(&seen).into_owned());
            }
            got
        });
        (port, h)
    }

    #[test]
    fn base64_as_http_wants_it() {
        assert_eq!(base64(b"source:hackme"), "c291cmNlOmhhY2ttZQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn icecast_takes_the_stream_by_put() {
        let (port, h) = fake(vec!["HTTP/1.1 100 Continue\r\n\r\n"], 4);
        let s = CastSettings { name: "Ночной эфир".into(), genre: "House".into(), ..server(Target::Icecast, port) };
        let mut c = connect(&s, CastFormat::Ogg, 48000).unwrap();
        c.write_all(b"OggS").unwrap();
        let got = h.join().unwrap();
        let req = &got[0];
        assert!(req.starts_with("PUT /live HTTP/1.1\r\n"), "{req}");
        assert!(req.contains("Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n"));
        assert!(req.contains("Content-Type: audio/ogg\r\n"));
        assert!(req.contains("Ice-Name: Ночной эфир\r\n") && req.contains("Ice-Genre: House\r\n") && req.contains("Ice-Public: 0\r\n"));
        assert!(!req.contains("Ice-Url"), "empty ones are left out");
        assert!(req.ends_with("\r\n\r\nOggS"));
    }

    #[test]
    fn an_older_icecast_gets_source() {
        let (port, h) = fake(vec!["HTTP/1.0 405 Method Not Allowed\r\n\r\n", "HTTP/1.0 200 OK\r\n\r\n"], 3);
        let s = CastSettings { mount: "radio".into(), format: CastFormat::Aac, ..server(Target::Icecast, port) };
        let mut c = connect(&s, CastFormat::Aac, 44100).unwrap();
        c.write_all(&[0xFF, 0xF1, 0x50]).unwrap();
        let got = h.join().unwrap();
        assert!(got[0].starts_with("PUT /radio "));
        assert!(got[1].starts_with("SOURCE /radio HTTP/1.0\r\n"), "{}", got[1]);
        assert!(got[1].contains("Content-Type: audio/aac\r\n") && got[1].contains("ice-samplerate=44100"));
    }

    #[test]
    fn icecast_says_why_not() {
        let (port, _h) = fake(vec!["HTTP/1.0 401 Authentication Required\r\n\r\n"], 0);
        let e = connect(&server(Target::Icecast, port), CastFormat::Ogg, 48000).unwrap_err();
        assert!(e.fatal && e.message.contains("пароль"), "{e:?}");
        let (port, _h) = fake(vec!["HTTP/1.0 403 Mountpoint in use\r\n\r\n"], 0);
        let e = connect(&server(Target::Icecast, port), CastFormat::Ogg, 48000).unwrap_err();
        assert!(e.fatal && e.message.contains("Mountpoint in use"), "{e:?}");
        let (port, _h) = fake(vec!["HTTP/1.0 500 Internal Server Error\r\n\r\n"], 0);
        assert!(!connect(&server(Target::Icecast, port), CastFormat::Ogg, 48000).unwrap_err().fatal, "a passing fault: try again");
        // Nobody there: try again later.
        let free = TcpListener::bind((local(), 0)).unwrap().local_addr().unwrap().port();
        let e = connect(&server(Target::Icecast, free), CastFormat::Ogg, 48000).unwrap_err();
        assert!(!e.fatal && e.message.contains("не отвечает"), "{e:?}");
    }

    #[test]
    fn shoutcast_on_the_next_port() {
        let (port, h) = fake(vec!["OK2\r\nicy-caps:11\r\n\r\n"], 2);
        let s = CastSettings { format: CastFormat::Mp3, stream_id: 2, kbps: 192, ..server(Target::Shoutcast, port - 1) };
        let mut c = connect(&s, CastFormat::Mp3, 44100).unwrap();
        c.write_all(&[0xFF, 0xFB]).unwrap();
        let got = h.join().unwrap();
        let req = &got[0];
        assert!(req.starts_with("hackme:#2\r\n"), "{req}");
        assert!(req.contains("content-type:audio/mpeg\r\n") && req.contains("icy-br:192\r\n") && req.contains("icy-name:DJ Mode\r\n"));
        let (port, _h) = fake(vec!["invalid password\r\n"], 0);
        let e = connect(&server(Target::Shoutcast, port - 1), CastFormat::Aac, 44100).unwrap_err();
        assert!(e.fatal && e.message.contains("пароль"), "{e:?}");
    }

    #[test]
    fn titles_on_the_server() {
        let s = server(Target::Icecast, 8000);
        let (host, port, req) = title_request(&s, "Artist 1", "Ночной поезд & co").unwrap();
        assert_eq!((host.as_str(), port), ("127.0.0.1", 8000));
        assert!(req.starts_with("GET /admin/metadata?mount=%2Flive&mode=updinfo&song=Artist%201%20%2D%20%D0%9D"), "{req}");
        assert!(req.contains("%26%20co&charset=UTF-8 HTTP/1.0\r\n") && req.contains("Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n"));
        let (_, _, req) = title_request(&CastSettings { stream_id: 1, ..server(Target::Shoutcast, 8000) }, "", "Solo").unwrap();
        assert!(req.starts_with("GET /admin.cgi?pass=hackme&mode=updinfo&song=Solo&sid=1 HTTP/1.0\r\n"), "{req}");
        assert!(req.contains("Mozilla"));
        assert!(title_request(&CastSettings::default(), "a", "b").is_none());
    }

    #[test]
    fn settings_say_what_is_missing() {
        assert_eq!(CastSettings::default().problem(), None, "Direct needs nothing");
        let s = CastSettings { target: Target::Icecast, ..CastSettings::default() };
        assert!(s.problem().unwrap().contains("адрес"));
        let s = CastSettings { host: "radio.example".into(), ..s };
        assert!(s.problem().unwrap().contains("пароль"));
        let s = CastSettings { password: "x".into(), ..s };
        assert_eq!(s.problem(), None);
        let s = CastSettings { target: Target::Shoutcast, ..s };
        assert!(s.problem().unwrap().contains("Ogg"));
    }

    fn get(port: u16, path: &str, extra: &str) -> TcpStream {
        let mut c = TcpStream::connect((local(), port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        c.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n{extra}\r\n").as_bytes()).unwrap();
        c
    }

    fn read_n(c: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut b = vec![0u8; n];
        c.read_exact(&mut b).unwrap();
        b
    }

    fn head(c: &mut TcpStream) -> String {
        let mut h = Vec::new();
        let mut b = [0u8; 1];
        while !h.ends_with(b"\r\n\r\n") {
            c.read_exact(&mut b).unwrap();
            h.push(b[0]);
        }
        String::from_utf8(h).unwrap()
    }

    fn wait_for(hub: &Hub, n: usize) {
        let t = Instant::now();
        while hub.listeners() != n {
            assert!(t.elapsed() < Duration::from_secs(3), "{} listeners, not {n}", hub.listeners());
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn direct_listeners_join_with_the_headers() {
        let s = CastSettings { name: "Тест <эфир>".into(), ..CastSettings::default() };
        let hub = Hub::start((local(), 0), &s, CastFormat::Ogg).unwrap();
        hub.publish(b"HEAD", Some(b"HEAD"));
        hub.publish(b"page1", None);
        // The player page.
        let mut c = get(hub.port, "/", "");
        let mut page = String::new();
        c.read_to_string(&mut page).unwrap();
        assert!(page.starts_with("HTTP/1.0 200 OK\r\nContent-Type: text/html"));
        assert!(page.contains("<h1>Тест &lt;эфир&gt;</h1>") && page.contains("src=\"/stream\""));
        // A listener: the headers first, then the stream from where it is.
        let mut a = get(hub.port, "/stream", "");
        let h = head(&mut a);
        assert!(h.contains("Content-Type: audio/ogg\r\n") && !h.contains("icy-metaint"), "{h}");
        wait_for(&hub, 1);
        hub.publish(b"page2", None);
        assert_eq!(read_n(&mut a, 9), b"HEADpage2");
        // A new stream (a new title): later listeners get its headers.
        hub.publish(b"END|NEWH", Some(b"NEWH"));
        hub.publish(b"page3", None);
        assert_eq!(read_n(&mut a, 13), b"END|NEWHpage3");
        let mut b = get(hub.port, "/stream", "");
        head(&mut b);
        wait_for(&hub, 2);
        hub.publish(b"page4", None);
        assert_eq!(read_n(&mut b, 9), b"NEWHpage4");
        // The title, for the page.
        hub.set_title("Artist - Track");
        let mut n = get(hub.port, "/now", "");
        let mut j = String::new();
        n.read_to_string(&mut j).unwrap();
        assert!(j.contains(r#""title":"Artist - Track""#) && j.contains(r#""listeners":2"#), "{j}");
        // One who leaves is let go.
        drop(a);
        let t = Instant::now();
        while hub.listeners() > 1 && t.elapsed() < Duration::from_secs(3) {
            hub.publish(&[0u8; 1000], None);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(hub.listeners(), 1);
        hub.stop();
        assert_eq!(hub.listeners(), 0);
    }

    #[test]
    fn mp3_listeners_get_icy_titles() {
        let hub = Hub::start_with((local(), 0), &CastSettings::default(), CastFormat::Mp3, 8).unwrap();
        hub.set_title("A - B");
        let mut c = get(hub.port, "/stream", "Icy-MetaData: 1\r\n");
        let h = head(&mut c);
        assert!(h.contains("Content-Type: audio/mpeg\r\n") && h.contains("icy-metaint: 8\r\n"), "{h}");
        wait_for(&hub, 1);
        hub.publish(b"0123456789abcdef", None);
        let block = icy_block("A - B");
        assert_eq!(block[0], 2);
        assert_eq!(&block[1..21], b"StreamTitle='A - B';");
        let mut want = b"01234567".to_vec();
        want.extend_from_slice(&block);
        want.extend_from_slice(b"89abcdef");
        want.push(0); // the same title: an empty block
        assert_eq!(read_n(&mut c, want.len()), want);
        hub.stop();
    }

    #[test]
    fn a_listener_too_far_behind_is_let_go() {
        let hub = Hub::start((local(), 0), &CastSettings::default(), CastFormat::Ogg).unwrap();
        let mut c = get(hub.port, "/stream", "");
        head(&mut c);
        wait_for(&hub, 1);
        // It reads nothing; the socket buffers fill, then its queue.
        let big = vec![0u8; 64 * 1024];
        let t = Instant::now();
        while hub.listeners() > 0 && t.elapsed() < Duration::from_secs(10) {
            hub.publish(&big, None);
        }
        assert_eq!(hub.listeners(), 0);
        hub.stop();
    }

    #[test]
    fn lan_address_is_not_the_loopback() {
        if let Some(ip) = lan_ip() {
            assert!(!ip.is_loopback() && !ip.is_unspecified());
        }
    }
}
