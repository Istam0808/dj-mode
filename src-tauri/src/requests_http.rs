//! The guests' web server: one page where anybody on the same Wi-Fi asks for
//! a song. Strangers reach it, so it is a server of its own, apart from the
//! phone remote: it knows a handful of addresses by heart, opens no files,
//! and can do nothing but call the three functions it is given. Everything a
//! guest sends has a limit: its length, the time it takes, how many at once.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::net::{self, Request};

/// Connections at once, in all and from one address.
const MAX_CONNECTIONS: usize = 48;
const MAX_FROM_ONE: usize = 6;
/// A request, head and body, is here in so long or not at all.
const DEADLINE: Duration = Duration::from_secs(5);
/// Bytes in a request's body: a name, a song and a message are far less.
const MAX_BODY: usize = 2048;

const PAGE: &str = include_str!("guest/index.html");
const SCRIPT: &str = include_str!("guest/app.js");
const STYLE: &str = include_str!("guest/style.css");
const ICON: &str = include_str!("guest/icon.svg");

const HEADERS: [(&str, &str); 3] = [
    (
        "Content-Security-Policy",
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
];

/// Why not, and what the guest reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Bad(&'static str),
    Forbidden(&'static str),
    TooLong,
    TooOften,
    Full,
}

impl Refusal {
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Bad(t) | Refusal::Forbidden(t) => t,
            Refusal::TooLong => "Слишком длинная заявка",
            Refusal::TooOften => "Подождите немного и отправьте снова",
            Refusal::Full => "Заявок сейчас слишком много — попробуйте позже",
        }
    }

    fn status(self) -> &'static str {
        match self {
            Refusal::Bad(_) => "400 Bad Request",
            Refusal::Forbidden(_) => "403 Forbidden",
            Refusal::TooLong => "413 Content Too Large",
            Refusal::TooOften => "429 Too Many Requests",
            Refusal::Full => "503 Service Unavailable",
        }
    }
}

/// JSON to answer with.
pub type Reply = Result<String, Refusal>;

/// What a guest sends, as it came: nothing in it is checked yet.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub token: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub song: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub song_id: Option<String>,
}

type OnState = dyn Fn(Option<&str>, IpAddr) -> Reply + Send + Sync;
type OnFind = dyn Fn(&str, IpAddr, &str) -> Reply + Send + Sync;
type OnSend = dyn Fn(IpAddr, Draft) -> Reply + Send + Sync;

/// All the server can do in the app.
pub struct Hooks {
    /// A guest's token, if they have one: their requests.
    pub state: Box<OnState>,
    /// Token, address, words to look for.
    pub find: Box<OnFind>,
    pub send: Box<OnSend>,
}

/// Who is connected now.
#[derive(Default)]
struct Guests(Mutex<HashMap<IpAddr, usize>>);

impl Guests {
    fn lock(&self) -> MutexGuard<'_, HashMap<IpAddr, usize>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A connection's place among them, given back when it is over however it
/// ends.
struct Place {
    guests: Arc<Guests>,
    ip: IpAddr,
}

impl Place {
    fn take(guests: &Arc<Guests>, ip: IpAddr) -> Option<Place> {
        let mut all = guests.lock();
        if all.values().sum::<usize>() >= MAX_CONNECTIONS || all.get(&ip).is_some_and(|&n| n >= MAX_FROM_ONE) {
            return None;
        }
        *all.entry(ip).or_default() += 1;
        Some(Place { guests: guests.clone(), ip })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut all = self.guests.lock();
        if let Some(n) = all.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.ip);
            }
        }
    }
}

/// Reads until a moment, however the bytes come: a byte now and then does
/// not keep a connection.
struct Deadline {
    stream: TcpStream,
    until: Instant,
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// Status, content type, body; and whether the request was read to its end.
type Answer = (&'static str, &'static str, String, bool);

pub struct Server {
    port: u16,
    stop: AtomicBool,
    hooks: Hooks,
    deadline: Duration,
    guests: Arc<Guests>,
    listening: Mutex<Option<JoinHandle<()>>>,
}

impl Server {
    pub fn start(ip: IpAddr, port: u16, hooks: Hooks) -> io::Result<Arc<Server>> {
        Server::start_with(ip, port, hooks, DEADLINE)
    }

    fn start_with(ip: IpAddr, port: u16, hooks: Hooks, deadline: Duration) -> io::Result<Arc<Server>> {
        let listener = TcpListener::bind(SocketAddr::new(ip, port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = Arc::new(Server { port, stop: AtomicBool::new(false), hooks, deadline, guests: Arc::default(), listening: Mutex::new(None) });
        let s = server.clone();
        let listening = thread::Builder::new().name("guests".into()).spawn(move || {
            while !s.stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        // (One too many costs no thread: it is closed here.)
                        let Some(place) = Place::take(&s.guests, peer.ip()) else { continue };
                        let s = s.clone();
                        let _ = thread::Builder::new().name("guest".into()).spawn(move || s.connection(stream, peer.ip(), place));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
        })?;
        *server.listening.lock().unwrap_or_else(PoisonError::into_inner) = Some(listening);
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stop listening; the port is free after it.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.listening.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = t.join();
        }
    }

    fn connection(&self, stream: TcpStream, peer: IpAddr, place: Place) {
        // Accepted sockets take the listener's non-blocking mode on some systems.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let Ok(ours) = stream.local_addr() else { return };
        let Ok(mut out) = stream.try_clone() else { return };
        let mut r = BufReader::with_capacity(1024, Deadline { stream, until: Instant::now() + self.deadline });
        let Ok(req) = net::read_request(&mut r) else { return };
        let (status, kind, body, whole) = self.answer(&req, &mut r, ours.ip(), peer);
        if self.stop.load(Ordering::Relaxed) {
            return;
        }
        let mut answer = Vec::with_capacity(body.len() + 1024);
        if net::respond_with(&mut answer, status, kind, &HEADERS, body.as_bytes()).is_err() {
            return;
        }
        if req.method == "HEAD" {
            answer.truncate(answer.len() - body.len());
        }
        let sent = out.write_all(&answer);
        if sent.is_ok() && !whole {
            // Closed on what it still says, the connection would take the
            // answer with it: hear a little of it out first.
            let _ = out.shutdown(Shutdown::Write);
            r.get_mut().until = r.get_ref().until.min(Instant::now() + Duration::from_secs(1));
            let mut left = 16 * 1024usize;
            while let Ok(n) = r.fill_buf().map(<[u8]>::len) {
                if n == 0 || n >= left {
                    break;
                }
                left -= n;
                r.consume(n);
            }
        }
        // Its place first: whoever sees the end may come again at once.
        drop(place);
    }

    fn answer(&self, req: &Request, r: &mut impl Read, ours: IpAddr, peer: IpAddr) -> Answer {
        const TEXT: &str = "text/plain; charset=utf-8";
        const JSON: &str = "application/json; charset=utf-8";
        let refused = |why: Refusal, whole| (why.status(), JSON, serde_json::json!({ "error": why.text() }).to_string(), whole);
        let bodyless = req.header("transfer-encoding").is_none() && (req.header("content-length").is_none() || req.content_length() == Some(0));
        let page = |kind, body: &str| ("200 OK", kind, body.to_string(), bodyless);
        if !may_come(ours, net::lan_ip(), peer) {
            return refused(Refusal::Forbidden("Страница открыта только в этой сети"), bodyless);
        }
        if !by_address(req.header("host").unwrap_or("")) {
            return refused(Refusal::Forbidden("Откройте страницу по адресу из QR-кода"), bodyless);
        }
        match (req.method.as_str(), req.path.as_str()) {
            ("GET" | "HEAD", "/") => page("text/html; charset=utf-8", PAGE),
            ("GET" | "HEAD", "/app.js") => page("text/javascript; charset=utf-8", SCRIPT),
            ("GET" | "HEAD", "/style.css") => page("text/css; charset=utf-8", STYLE),
            ("GET" | "HEAD", "/icon.svg") => page("image/svg+xml", ICON),
            ("POST", call @ ("/api/state" | "/api/find" | "/api/send")) => {
                // Another site's page cannot send JSON here without asking
                // first (and is told there is no such page).
                let json = req.header("content-type").and_then(|t| t.split(';').next()).is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"));
                if !json {
                    return refused(Refusal::Bad(NOT_OURS), false);
                }
                match net::read_body(req, r, MAX_BODY) {
                    Ok(body) => match self.call(call, &body, peer) {
                        Ok(json) => ("200 OK", JSON, json, true),
                        Err(why) => refused(why, true),
                    },
                    Err(_) if req.content_length().is_some_and(|n| n > MAX_BODY) => refused(Refusal::TooLong, false),
                    Err(_) => refused(Refusal::Bad(NOT_OURS), false),
                }
            }
            _ => ("404 Not Found", TEXT, "Нет такой страницы".into(), bodyless),
        }
    }

    fn call(&self, call: &str, body: &[u8], ip: IpAddr) -> Reply {
        #[derive(Deserialize)]
        struct State {
            #[serde(default)]
            token: Option<String>,
        }
        #[derive(Deserialize)]
        struct Find {
            token: String,
            q: String,
        }
        fn read<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, Refusal> {
            // (Serde would take a list for the fields in their order.)
            Some(body).filter(|b| b.trim_ascii_start().starts_with(b"{")).and_then(|b| serde_json::from_slice(b).ok()).ok_or(Refusal::Bad(NOT_OURS))
        }
        match call {
            "/api/state" => (self.hooks.state)(read::<State>(body)?.token.as_deref(), ip),
            "/api/find" => {
                let f = read::<Find>(body)?;
                (self.hooks.find)(&f.token, ip, &f.q)
            }
            _ => (self.hooks.send)(ip, read(body)?),
        }
    }
}

const NOT_OURS: &str = "Обновите страницу и попробуйте снова";

/// An address of a local network (or of this computer).
fn local(ip: IpAddr) -> bool {
    match ip {
        // (100.64/10: behind a provider's own router, never on the open net.)
        IpAddr::V4(a) => a.is_loopback() || a.is_private() || a.is_link_local() || (a.octets()[0] == 100 && a.octets()[1] & 0xC0 == 64),
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(a) => local(a.into()),
            None => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
        },
    }
}

/// On a local network only its own come in: a router may let the whole net
/// through to this computer. `ours`: the address they came to; `lan`: this
/// computer's own.
fn may_come(ours: IpAddr, lan: Option<IpAddr>, peer: IpAddr) -> bool {
    local(peer) || !(local(ours) || lan.is_none_or(local))
}

/// The page was opened by a number, as the QR code has it, or on this
/// computer. A name could be anybody's: a site may point its own here and
/// have a guest's browser talk to the page as its own.
fn by_address(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty() && (!name.contains(':') || name.ends_with(']')) => name,
        _ => host,
    };
    let v6 = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
    name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::Ipv4Addr>().is_ok() || v6.is_some_and(|n| n.parse::<std::net::Ipv6Addr>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Says back what it was asked, on 127.0.0.1 only.
    fn echo(deadline: Duration) -> Arc<Server> {
        let hooks = Hooks {
            state: Box::new(|token, ip| Ok(serde_json::json!({ "state": token, "ip": ip.to_string() }).to_string())),
            find: Box::new(|token, _, q| if q == "часто" { Err(Refusal::TooOften) } else { Ok(serde_json::json!({ "token": token, "q": q }).to_string()) }),
            send: Box::new(|_, d| Ok(serde_json::json!({ "song": d.song, "songId": d.song_id }).to_string())),
        };
        Server::start_with(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0, hooks, deadline).unwrap()
    }

    fn connect(s: &Server) -> TcpStream {
        let c = TcpStream::connect(("127.0.0.1", s.port())).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c
    }

    /// All the server says to `raw` until it closes.
    fn ask(s: &Server, raw: &str) -> String {
        let mut c = connect(s);
        c.write_all(raw.as_bytes()).unwrap();
        let mut out = Vec::new();
        c.read_to_end(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn post(s: &Server, path: &str, body: &str) -> String {
        ask(s, &format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", s.port(), body.len()))
    }

    fn status(answer: &str) -> u16 {
        answer.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0)
    }

    fn body(answer: &str) -> &str {
        answer.split_once("\r\n\r\n").map_or("", |(_, b)| b)
    }

    #[test]
    fn serves_the_page_and_the_three_calls() {
        let s = echo(DEADLINE);
        let get = |path: &str| ask(&s, &format!("GET {path} HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", s.port()));
        for (path, kind, file) in [("/", "text/html", PAGE), ("/app.js", "text/javascript", SCRIPT), ("/style.css", "text/css", STYLE), ("/icon.svg", "image/svg+xml", ICON), ("/?x=1", "text/html", PAGE)] {
            let a = get(path);
            assert_eq!(status(&a), 200, "{path}");
            assert!(a.contains(&format!("\r\nContent-Type: {kind}")), "{path}: {a}");
            assert_eq!(body(&a), file);
        }
        // The head alone, saying how long the page would be.
        let a = ask(&s, "HEAD / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        assert!(status(&a) == 200 && body(&a).is_empty() && a.contains(&format!("Content-Length: {}\r\n", PAGE.len())), "{a}");

        assert_eq!(body(&post(&s, "/api/state", r#"{"token":"abc"}"#)), r#"{"ip":"127.0.0.1","state":"abc"}"#);
        assert_eq!(body(&post(&s, "/api/state", "{}")), r#"{"ip":"127.0.0.1","state":null}"#);
        assert_eq!(body(&post(&s, "/api/find", r#"{"token":"abc","q":"<b>мир"}"#)), r#"{"q":"<b>мир","token":"abc"}"#);
        assert_eq!(body(&post(&s, "/api/send", r#"{"token":"abc","song":"Мир","songId":"77"}"#)), r#"{"song":"Мир","songId":"77"}"#);
        let a = post(&s, "/api/find", r#"{"token":"abc","q":"часто"}"#);
        assert_eq!((status(&a), body(&a)), (429, r#"{"error":"Подождите немного и отправьте снова"}"#));
        s.stop();
    }

    #[test]
    fn nothing_else_is_there() {
        let s = echo(DEADLINE);
        let json = "Content-Type: application/json\r\n";
        for (first, more, want) in [
            ("GET /ws", "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n", 404),
            ("GET /stream", "", 404),
            ("GET /../settings.json", "", 404),
            ("GET /..%2fsettings.json", "", 404),
            ("GET //etc/passwd", "", 404),
            ("GET http://127.0.0.1/", "", 404),
            ("GET /index.html", "", 404),
            ("GET /requests.json", "", 404),
            ("GET /api/state", "", 404),
            ("GET /api/unknown", "", 404),
            ("POST /api/unknown", json, 404),
            ("POST /", json, 404),
            ("PUT /api/send", json, 404),
            ("DELETE /", "", 404),
            // Another site's page asks first whether it may send JSON here.
            ("OPTIONS /api/send", "Origin: http://evil.example\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: content-type\r\n", 404),
        ] {
            let a = ask(&s, &format!("{first} HTTP/1.1\r\nHost: 127.0.0.1\r\n{more}\r\n"));
            assert_eq!(status(&a), want, "{first}: {a}");
            assert!(body(&a) == "Нет такой страницы" && !a.to_lowercase().contains("access-control"), "{first}: {a}");
        }
        s.stop();
    }

    #[test]
    fn a_body_must_be_small_plain_json() {
        let s = echo(DEADLINE);
        let good = r#"{"token":"abc"}"#;
        let send = |kind: &str, length: &str, body: &str| status(&ask(&s, &format!("POST /api/state HTTP/1.1\r\nHost: 127.0.0.1\r\n{kind}{length}\r\n{body}")));
        let (json, len) = ("Content-Type: application/json; charset=utf-8\r\n", format!("Content-Length: {}\r\n", good.len()));
        assert_eq!(send(json, &len, good), 200);
        // What a form on another site can send without asking.
        for kind in ["Content-Type: text/plain\r\n", "Content-Type: application/x-www-form-urlencoded\r\n", "Content-Type: application/jsonp\r\n", ""] {
            assert_eq!(send(kind, &len, good), 400, "{kind}");
        }
        assert_eq!(send(json, "Transfer-Encoding: chunked\r\n", "f\r\n{\"token\":\"abc\"}\r\n0\r\n\r\n"), 400);
        assert_eq!(send(json, "", good), 400, "no length");
        assert_eq!(send(json, "Content-Length: 3072\r\n", &" ".repeat(3072)), 413);
        assert_eq!(send(json, "Content-Length: 4000000000\r\n", ""), 413, "at once, before any of it comes");
        for bad in ["", "null", "[]", r#"["abc"]"#, "{", "\"abc\"", r#"{"token":5}"#, "\0\0\0\0"] {
            assert_eq!(send(json, &format!("Content-Length: {}\r\n", bad.len()), bad), 400, "{bad:?}");
        }
        assert_eq!(status(&post(&s, "/api/send", r#"{"song":"x"}"#)), 400, "whose?");
        assert_eq!(status(&post(&s, "/api/find", &format!(r#"{{"token":"a","q":{}"x"{}}}"#, "[".repeat(900), "]".repeat(900)))), 400);
        // A head of more than 8 KB gets no answer at all.
        let mut c = connect(&s);
        let _ = c.write_all(format!("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX: {}\r\n\r\n", "x".repeat(9000)).as_bytes());
        let mut out = Vec::new();
        let _ = c.read_to_end(&mut out);
        assert!(out.is_empty());
        s.stop();
    }

    #[test]
    fn only_by_a_number_and_from_this_network() {
        let s = echo(DEADLINE);
        for (host, want) in [
            ("Host: 127.0.0.1\r\n", 200),
            ("Host: 192.168.1.5:8766\r\n", 200),
            ("Host: LocalHost:8766\r\n", 200),
            ("Host: [::1]:8766\r\n", 200),
            ("Host: evil.example\r\n", 403),
            ("Host: 127.0.0.1.evil.example:8766\r\n", 403),
            ("Host: evil.example:127.0.0.1\r\n", 403),
            ("Host: localhost.evil.example\r\n", 403),
            ("Host: 0x7f.1\r\n", 403),
            ("Host: :8766\r\n", 403),
            ("Host:\r\n", 403),
            ("", 403),
        ] {
            assert_eq!(status(&ask(&s, &format!("GET / HTTP/1.1\r\n{host}\r\n"))), want, "{host:?}");
            // (What a call is refused for does not wait for its body.)
            let a = ask(&s, &format!("POST /api/state HTTP/1.1\r\n{host}Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"));
            assert_eq!(status(&a), want, "{host:?}");
        }
        s.stop();

        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        for ok in ["127.0.0.1", "192.168.1.7", "10.0.0.7", "172.20.10.2", "169.254.3.4", "100.64.0.9", "fe80::1", "fd00::7", "::1", "::ffff:192.168.1.7"] {
            assert!(may_come(ip("192.168.1.5"), Some(ip("192.168.1.5")), ip(ok)), "{ok}");
        }
        for far in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "2001:4860::1", "::ffff:8.8.8.8"] {
            assert!(!may_come(ip("192.168.1.5"), Some(ip("192.168.1.5")), ip(far)), "{far}: through a router");
            assert!(!may_come(ip("192.168.1.5"), None, ip(far)) && !may_come(ip("93.184.1.1"), Some(ip("10.0.0.1")), ip(far)), "{far}");
            // A network that gives everybody an address of the open net.
            assert!(may_come(ip("93.184.1.1"), Some(ip("93.184.1.1")), ip(far)));
        }
    }

    #[test]
    fn every_answer_guards_the_guests_browser() {
        let s = echo(DEADLINE);
        for a in [
            ask(&s, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            ask(&s, "GET /no HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            ask(&s, "GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n"),
            post(&s, "/api/state", "{}"),
            post(&s, "/api/state", "no"),
        ] {
            let head = a.split("\r\n\r\n").next().unwrap();
            for want in ["Content-Security-Policy: default-src 'none'; script-src 'self';", "frame-ancestors 'none'", "X-Content-Type-Options: nosniff", "Referrer-Policy: no-referrer"] {
                assert!(head.contains(want), "{want} in {head}");
            }
        }
        // Nothing a guest sends comes back in a header.
        let a = ask(&s, "GET /%0d%0aSet-Cookie:%20a=b HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Evil: a\r\n\r\n");
        assert!(status(&a) == 404 && !a.contains("Set-Cookie") && !a.contains("Evil"));
        s.stop();
    }

    #[test]
    fn the_page_keeps_its_own_rules() {
        // Other people's words are put on it as text; nothing inline, which
        // the browser is told not to run.
        for way in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "eval(", "http:", "https:"] {
            assert!(!SCRIPT.contains(way), "{way}");
        }
        assert!(SCRIPT.lines().count() <= 200);
        assert!(!PAGE.contains("<style") && !PAGE.contains("style=") && !PAGE.contains(" on") && !PAGE.contains("http"));
        assert_eq!(PAGE.matches("<script").count(), PAGE.matches("<script src=\"/app.js\"").count());
        // All it looks up by its id is there.
        for id in SCRIPT.split("$(\"").skip(1).map(|s| s.split('"').next().unwrap()) {
            assert!(PAGE.contains(&format!("id=\"{id}\"")), "{id}");
        }
    }

    #[test]
    fn a_slow_guest_is_let_go() {
        let s = echo(Duration::from_millis(200));
        // A byte now and then: the time is for all of it, not for each. (It
        // hangs up long before the last of these.)
        let mut c = connect(&s);
        let mut left = false;
        for b in b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Slow: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" {
            thread::sleep(Duration::from_millis(20));
            if c.write_all(&[*b]).is_err() {
                left = true;
                break;
            }
        }
        assert!(left);
        // Nor does one that says how long its body is and sends half.
        let began = Instant::now();
        let a = ask(&s, "POST /api/state HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: 20\r\n\r\n{\"tok");
        assert_eq!(status(&a), 400);
        assert!(began.elapsed() < Duration::from_secs(2));
        // Its place is free again.
        for _ in 0..40 {
            if s.guests.lock().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(s.guests.lock().is_empty());
        s.stop();
    }

    #[test]
    fn so_many_at_once_and_no_more() {
        let s = echo(Duration::from_secs(4));
        let waiting: Vec<TcpStream> = (0..MAX_FROM_ONE).map(|_| connect(&s)).collect();
        for _ in 0..40 {
            if s.guests.lock().values().sum::<usize>() == MAX_FROM_ONE {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        // The seventh from one address is closed at once, unheard.
        let mut c = connect(&s);
        let _ = c.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let mut out = Vec::new();
        let _ = c.read_to_end(&mut out);
        assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
        // One goes: there is a place again.
        drop(waiting);
        for _ in 0..40 {
            if s.guests.lock().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(status(&ask(&s, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")), 200);

        // From many addresses: no more than there is room for in all.
        let guests = Arc::new(Guests::default());
        let from = |a: u8| Place::take(&guests, IpAddr::from([10, 0, 0, a]));
        let mut places: Vec<Place> = (0..=255).filter_map(from).collect();
        assert_eq!(places.len(), MAX_CONNECTIONS);
        places.pop();
        assert!(from(200).is_some());
        drop(places);
        assert!(guests.lock().is_empty());
        s.stop();
    }

    #[test]
    fn stopped_it_leaves_the_port() {
        let s = echo(DEADLINE);
        let port = s.port();
        assert_eq!(status(&post(&s, "/api/state", "{}")), 200);
        s.stop();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
        // At once: a changed setting starts it anew on the same one.
        let hooks = Hooks { state: Box::new(|_, _| Err(Refusal::Full)), find: Box::new(|_, _, _| Err(Refusal::Full)), send: Box::new(|_, _| Err(Refusal::Full)) };
        let s = Server::start(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port, hooks).unwrap();
        assert_eq!(status(&post(&s, "/api/state", "{}")), 503);
        // Two of them cannot have it.
        let hooks = Hooks { state: Box::new(|_, _| Err(Refusal::Full)), find: Box::new(|_, _, _| Err(Refusal::Full)), send: Box::new(|_, _| Err(Refusal::Full)) };
        assert!(Server::start(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port, hooks).is_err());
        s.stop();
    }
}
