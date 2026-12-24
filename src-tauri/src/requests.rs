//! Requests from the guests: a page anybody on the same Wi-Fi opens by a QR
//! code, asks for a song there and may add a few words to the DJ. The page's
//! server (`requests_http`) is apart from the phone remote and knows nothing
//! of the app; what a guest may do, how often, and what they are told is all
//! here. Off until the DJ turns it on; kept for six hours.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dj_engine::meta::names_from_file;
use icu_normalizer::properties::CanonicalCombiningClassMapBorrowed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State as Managed};

use crate::net;
use crate::requests_http::{Draft, Hooks, Refusal, Reply, Server};
use crate::AppState;

type CmdResult<T> = Result<T, String>;

const FILE: &str = "requests.json";
/// Requests are forgotten after this long.
const KEEP_SECS: f64 = 6.0 * 3600.0;
const MAX_ITEMS: usize = 100;
/// A guest's requests come no closer together, in seconds.
const APART: f64 = 20.0;
/// Waiting for the DJ at once, from one guest and from one address.
const MAX_WAITING: usize = 5;
const MAX_WAITING_THERE: usize = 20;
/// How long a message stays on the video screen.
const ON_SCREEN: Duration = Duration::from_secs(20);

const MAX_NAME: usize = 30;
const MAX_SONG: usize = 120;
const MAX_MESSAGE: usize = 200;
const MAX_REPLY: usize = 140;
const MAX_QUERY: usize = 60;
const MAX_TITLE: usize = 60;
/// Songs in one answer.
const MAX_FOUND: usize = 20;
/// Songs the guests were shown and may ask for by number.
const MAX_SHOWN: usize = 5000;
/// The guests' catalogue is read anew after this long.
const CATALOGUE_AGE: Duration = Duration::from_secs(60);

const CLOSED: &str = "Заявки сейчас не принимаются";
const UNKNOWN: &str = "Обновите страницу и попробуйте снова";

// ------------------------------------------------------------ settings --

/// What the guests may search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Catalog {
    #[default]
    Off,
    All,
    List { id: i64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub enabled: bool,
    pub port: u16,
    /// The evening's name, on the guests' page.
    pub title: String,
    pub catalog: Catalog,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, port: 8766, title: String::new(), catalog: Catalog::Off }
    }
}

impl Settings {
    pub fn cleaned(mut self) -> Settings {
        if self.port < 1024 {
            self.port = Settings::default().port;
        }
        self.title = clean(&self.title, MAX_TITLE);
        self
    }
}

// ---------------------------------------------------------------- text --

/// Draws nothing, or turns the text around it: no use in a request but to
/// hide something.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{AD}' | '\u{61C}' | '\u{115F}' | '\u{1160}' | '\u{180E}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}')
}

/// Holds the signs of an emoji (or of some scripts) together.
fn joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}')
}

/// Drawn on the letter before it. (The normalizer's table leaves out marks
/// that never change places: circles round a letter, and those of Thai and
/// Lao, a favourite for towers of them.)
fn mark(c: char) -> bool {
    matches!(c,
        '\u{483}'..='\u{489}' | '\u{20D0}'..='\u{20F0}' | '\u{E31}' | '\u{E34}'..='\u{E3A}' | '\u{E47}'..='\u{E4E}'
        | '\u{EB1}' | '\u{EB4}'..='\u{EBC}' | '\u{EC8}'..='\u{ECE}')
        || CanonicalCombiningClassMapBorrowed::new().get_u8(c) != 0
}

/// A stranger's words, fit to be shown as they are: one line of at most
/// `max` characters, nothing invisible in it, nothing that climbs over the
/// lines around it.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    let (mut n, mut marks) = (0, 0);
    for c in s.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if hidden(c) || (c == ' ' && (out.is_empty() || out.ends_with(' '))) {
            continue;
        }
        if mark(c) {
            marks += 1;
            if marks > 2 {
                continue;
            }
        } else if !joiner(c) {
            marks = 0;
        }
        if n == max {
            break;
        }
        out.push(c);
        n += 1;
    }
    if out.chars().all(|c| c == ' ' || joiner(c) || mark(c)) {
        return String::new();
    }
    out.truncate(out.trim_end().len());
    out
}

// -------------------------------------------------------------- limits --

/// The moments of the last few times, for "so many in so long".
#[derive(Debug, Default)]
struct Times(VecDeque<f64>);

impl Times {
    /// There were `most` in the last `per` seconds. (Those after `now` do
    /// not count: a clock put back must not shut anybody out.)
    fn full(&mut self, now: f64, most: usize, per: f64) -> bool {
        self.0.retain(|&t| t <= now && now - t < per);
        self.0.len() >= most
    }

    fn add(&mut self, now: f64) {
        self.0.push_back(now);
    }
}

#[derive(Debug, Default)]
struct Address {
    seen: f64,
    tokens: Times,
    sends: Times,
    finds: Times,
    states: Times,
}

#[derive(Debug, Default)]
struct Guest {
    seen: f64,
    sends: Times,
    finds: Times,
}

const MAX_ADDRESSES: usize = 1000;
const MAX_GUESTS: usize = 2000;
const MINUTE: f64 = 60.0;

/// How often each guest, each address and all of them together may do
/// something. The time is passed in, in seconds.
#[derive(Debug, Default)]
struct Limits {
    addresses: HashMap<IpAddr, Address>,
    guests: HashMap<String, Guest>,
    sends: Times,
    finds: Times,
}

/// Room for one more: the one idle the longest goes.
fn make_room<K: Clone + Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>, key: &K, most: usize, seen: impl Fn(&V) -> f64) {
    if map.len() >= most && !map.contains_key(key) {
        if let Some(k) = map.iter().min_by(|a, b| seen(a.1).total_cmp(&seen(b.1))).map(|(k, _)| k.clone()) {
            map.remove(&k);
        }
    }
}

impl Limits {
    fn address(&mut self, ip: IpAddr, now: f64) -> &mut Address {
        make_room(&mut self.addresses, &ip, MAX_ADDRESSES, |a| a.seen);
        let a = self.addresses.entry(ip).or_default();
        a.seen = now;
        a
    }

    fn guest(&mut self, token: &str, now: f64) -> &mut Guest {
        let token = token.to_string();
        make_room(&mut self.guests, &token, MAX_GUESTS, |g| g.seen);
        let g = self.guests.entry(token).or_default();
        g.seen = now;
        g
    }

    fn state(&mut self, ip: IpAddr, now: f64) -> Result<(), Refusal> {
        let a = self.address(ip, now);
        if a.states.full(now, 60, MINUTE) {
            return Err(Refusal::TooOften);
        }
        a.states.add(now);
        Ok(())
    }

    fn token(&mut self, ip: IpAddr, now: f64) -> Result<(), Refusal> {
        let a = self.address(ip, now);
        if a.tokens.full(now, 60, 60.0 * MINUTE) {
            return Err(Refusal::TooOften);
        }
        a.tokens.add(now);
        Ok(())
    }

    fn find(&mut self, token: &str, ip: IpAddr, now: f64) -> Result<(), Refusal> {
        if self.finds.full(now, 20, 1.0) || self.address(ip, now).finds.full(now, 60, MINUTE) || self.guest(token, now).finds.full(now, 1, 0.4) {
            return Err(Refusal::TooOften);
        }
        self.finds.add(now);
        self.address(ip, now).finds.add(now);
        self.guest(token, now).finds.add(now);
        Ok(())
    }

    /// Whether a request may be sent now; `sent` counts it.
    fn send(&mut self, token: &str, ip: IpAddr, now: f64) -> Result<(), Refusal> {
        let g = &mut self.guest(token, now).sends;
        let guest = g.full(now, 15, KEEP_SECS) || g.0.back().is_some_and(|&t| now - t < APART);
        if guest || self.address(ip, now).sends.full(now, 6, MINUTE) || self.sends.full(now, 40, MINUTE) {
            return Err(Refusal::TooOften);
        }
        Ok(())
    }

    fn sent(&mut self, token: &str, ip: IpAddr, now: f64) {
        self.guest(token, now).sends.add(now);
        self.address(ip, now).sends.add(now);
        self.sends.add(now);
    }
}

// --------------------------------------------------------------- inbox --

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Progress {
    #[default]
    New,
    /// In the Automix queue.
    Queued,
    /// Put away by the DJ; the guest still sees it.
    Closed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: u64,
    /// Unix seconds.
    at: u64,
    token: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    song: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    state: Progress,
    #[serde(default)]
    unread: bool,
    #[serde(default)]
    reply: String,
    /// Never written down.
    #[serde(skip)]
    ip: Option<IpAddr>,
}

impl Item {
    /// The DJ has done nothing with it yet: neither an answer nor a place in
    /// the queue.
    fn waits(&self) -> bool {
        self.state == Progress::New && self.reply.is_empty()
    }
}

/// A request as the DJ sees it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestItem {
    pub id: u64,
    /// Unix seconds.
    pub at: u64,
    pub name: String,
    pub song: String,
    pub message: String,
    /// The library's file, when the guest picked the song there.
    pub path: Option<String>,
    pub state: Progress,
    pub unread: bool,
    pub reply: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Told {
    Sent,
    Queued,
    Seen,
}

/// The same request as its guest sees it. A type of its own: there is
/// nowhere here to put a file, an address or somebody else's name.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct GuestItem {
    id: u64,
    at: u64,
    song: String,
    state: Told,
    reply: String,
}

/// A song as the guests see it.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Found {
    id: String,
    title: String,
    artist: String,
}

/// The requests, and who may add to them.
#[derive(Debug, Default)]
pub struct Inbox {
    items: Vec<Item>,
    next: u64,
    limits: Limits,
    blocked_tokens: HashSet<String>,
    blocked_ips: HashSet<IpAddr>,
    /// Songs the guests were shown in this run, by what they were told
    /// instead of the file: (file, artist and title).
    shown: HashMap<String, (String, String)>,
    shown_order: VecDeque<String>,
    /// Makes those numbers this run's own.
    salt: String,
    /// For the window, and for the disk.
    changed: bool,
    unsaved: bool,
}

/// 96 random bits, as hex.
fn random() -> Option<String> {
    let mut b = [0u8; 12];
    getrandom::fill(&mut b).inspect_err(|e| log::warn!("requests: no random numbers: {e}")).ok()?;
    Some(net::hex(&b))
}

impl Inbox {
    fn new(items: Vec<Item>) -> Inbox {
        let next = items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        Inbox { items, next, salt: random().unwrap_or_default(), ..Inbox::default() }
    }

    fn touched(&mut self) {
        self.changed = true;
        self.unsaved = true;
    }

    /// Too old goes.
    fn purge(&mut self, now: f64) {
        let before = self.items.len();
        self.items.retain(|i| now - i.at as f64 <= KEEP_SECS);
        if self.items.len() != before {
            self.touched();
        }
    }

    /// A guest from before the app was started again: their requests are
    /// here, their address was not written down. (Blocked before they came
    /// back, they are blocked by it from now on.)
    fn met(&mut self, token: &str, ip: IpAddr) {
        let mut new = false;
        for i in self.items.iter_mut().filter(|i| i.token == token && i.ip.is_none()) {
            i.ip = Some(ip);
            new = true;
        }
        if new && self.blocked_tokens.contains(token) {
            self.blocked_ips.insert(ip);
        }
    }

    fn blocked(&self, token: Option<&str>, ip: IpAddr) -> bool {
        self.blocked_ips.contains(&ip) || token.is_some_and(|t| self.blocked_tokens.contains(t))
    }

    fn known(&self, token: &str) -> bool {
        self.limits.guests.contains_key(token) || self.items.iter().any(|i| i.token == token)
    }

    /// What the page shows: a guest's own requests, newest first. One that
    /// comes with no token, or one from before the app was started, gets a
    /// new one.
    fn state(&mut self, token: Option<&str>, ip: IpAddr, title: &str, search: bool, now: f64) -> Reply {
        if let Some(t) = token {
            self.met(t, ip);
        }
        if self.blocked(token, ip) {
            return Err(Refusal::Forbidden(CLOSED));
        }
        self.limits.state(ip, now)?;
        let token = match token.filter(|t| self.known(t)) {
            Some(t) => t.to_string(),
            None => {
                self.limits.token(ip, now)?;
                random().ok_or(Refusal::Full)?
            }
        };
        self.limits.guest(&token, now);
        self.purge(now);
        let mine = |i: &&Item| i.token == token;
        let items: Vec<GuestItem> = self.items.iter().rev().filter(mine).map(GuestItem::of).collect();
        Ok(json!({ "token": token, "title": title, "search": search, "items": items }).to_string())
    }

    /// Whether this guest may look for a song now.
    fn may_find(&mut self, token: &str, ip: IpAddr, now: f64) -> Result<(), Refusal> {
        if self.blocked(Some(token), ip) {
            return Err(Refusal::Forbidden(CLOSED));
        }
        if !self.known(token) {
            return Err(Refusal::Forbidden(UNKNOWN));
        }
        self.limits.find(token, ip, now)
    }

    /// The songs as the guests may see them: a number instead of the file.
    fn show(&mut self, songs: &[Song]) -> Vec<Found> {
        songs
            .iter()
            .map(|s| {
                let id = net::hex(&net::sha1(format!("{}{}", self.salt, s.path).as_bytes())[..6]);
                let label = if s.artist.is_empty() { s.title.clone() } else { format!("{} — {}", s.artist, s.title) };
                if self.shown.insert(id.clone(), (s.path.clone(), label)).is_none() {
                    self.shown_order.push_back(id.clone());
                    if self.shown_order.len() > MAX_SHOWN {
                        if let Some(old) = self.shown_order.pop_front() {
                            self.shown.remove(&old);
                        }
                    }
                }
                Found { id, title: s.title.clone(), artist: s.artist.clone() }
            })
            .collect()
    }

    /// Take a request in; its number.
    fn send(&mut self, ip: IpAddr, d: Draft, now: f64) -> Result<u64, Refusal> {
        self.met(&d.token, ip);
        if self.blocked(Some(&d.token), ip) {
            return Err(Refusal::Forbidden(CLOSED));
        }
        if !self.known(&d.token) {
            return Err(Refusal::Forbidden(UNKNOWN));
        }
        let (name, message) = (clean(&d.name, MAX_NAME), clean(&d.message, MAX_MESSAGE));
        let (path, song) = match &d.song_id {
            // The song is then the library's word, not the guest's.
            Some(id) => match self.shown.get(id) {
                Some((path, label)) => (Some(path.clone()), clean(label, MAX_SONG)),
                None => return Err(Refusal::Bad("Выберите песню ещё раз")),
            },
            None => (None, clean(&d.song, MAX_SONG)),
        };
        if song.is_empty() && message.is_empty() {
            return Err(Refusal::Bad("Напишите песню или сообщение"));
        }
        self.purge(now);
        // Sent twice (a second tap, a page opened again) is sent once. But
        // asked for again after the DJ dealt with it, it is a new wish.
        // (`at` is in whole seconds.)
        let same = |i: &&Item| i.token == d.token && i.song == song && i.message == message;
        if let Some(i) = self.items.iter().filter(same).find(|i| i.waits() || now - (i.at as f64) < APART) {
            return Ok(i.id);
        }
        self.limits.send(&d.token, ip, now)?;
        let waiting = |f: &dyn Fn(&Item) -> bool| self.items.iter().filter(|i| i.waits() && f(i)).count();
        if waiting(&|i| i.token == d.token) >= MAX_WAITING || waiting(&|i| i.ip == Some(ip)) >= MAX_WAITING_THERE {
            return Err(Refusal::TooOften);
        }
        if self.items.len() >= MAX_ITEMS {
            // Never one the DJ has not dealt with: a flood is turned away.
            let done = |i: &Item| i.state == Progress::Closed;
            let queued = |i: &Item| i.state == Progress::Queued && !i.unread;
            let old = self.items.iter().position(done).or_else(|| self.items.iter().position(queued)).ok_or(Refusal::Full)?;
            self.items.remove(old);
        }
        self.limits.sent(&d.token, ip, now);
        let id = self.next;
        self.next += 1;
        let at = now.max(0.0) as u64;
        self.items.push(Item { id, at, token: d.token, name, song, message, path, state: Progress::New, unread: true, reply: String::new(), ip: Some(ip) });
        self.touched();
        Ok(id)
    }

    // What the DJ does.

    fn find(&mut self, id: u64) -> CmdResult<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id && i.state != Progress::Closed).ok_or_else(|| "Такой заявки уже нет".to_string())
    }

    /// Newest first.
    fn list(&self) -> Vec<RequestItem> {
        self.items.iter().rev().filter(|i| i.state != Progress::Closed).map(RequestItem::of).collect()
    }

    fn unread(&self) -> usize {
        self.items.iter().filter(|i| i.unread && i.state != Progress::Closed).count()
    }

    fn seen(&mut self) {
        if self.unread() > 0 {
            self.items.iter_mut().for_each(|i| i.unread = false);
            self.touched();
        }
    }

    fn reply(&mut self, id: u64, text: &str) -> CmdResult<()> {
        let i = self.find(id)?;
        i.reply = clean(text, MAX_REPLY);
        i.unread = false;
        self.touched();
        Ok(())
    }

    fn queued(&mut self, id: u64) -> CmdResult<()> {
        let i = self.find(id)?;
        i.state = Progress::Queued;
        i.unread = false;
        self.touched();
        Ok(())
    }

    fn close(&mut self, id: u64) -> CmdResult<()> {
        self.find(id)?.state = Progress::Closed;
        self.touched();
        Ok(())
    }

    /// Nothing more from this guest until the app is started again.
    fn block(&mut self, id: u64) -> CmdResult<()> {
        let i = self.find(id)?;
        let (token, ip) = (i.token.clone(), i.ip);
        for i in self.items.iter_mut().filter(|i| i.token == token || (ip.is_some() && i.ip == ip)) {
            i.state = Progress::Closed;
        }
        self.blocked_tokens.insert(token);
        self.blocked_ips.extend(ip);
        self.touched();
        Ok(())
    }

    fn clear(&mut self) {
        self.items.iter_mut().for_each(|i| i.state = Progress::Closed);
        self.touched();
    }

    // On the disk.

    fn to_bytes(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&json!({ "items": self.items }))
    }

    fn from_bytes(bytes: &[u8], now: f64) -> serde_json::Result<Inbox> {
        #[derive(Deserialize)]
        struct Saved {
            items: Vec<Item>,
        }
        let mut items = serde_json::from_slice::<Saved>(bytes)?.items;
        items.truncate(MAX_ITEMS);
        let mut inbox = Inbox::new(items);
        inbox.purge(now);
        Ok(inbox)
    }
}

impl RequestItem {
    fn of(i: &Item) -> RequestItem {
        let i = i.clone();
        RequestItem { id: i.id, at: i.at, name: i.name, song: i.song, message: i.message, path: i.path, state: i.state, unread: i.unread, reply: i.reply }
    }
}

impl GuestItem {
    fn of(i: &Item) -> GuestItem {
        let state = match i.state {
            Progress::New => Told::Sent,
            Progress::Queued => Told::Queued,
            Progress::Closed => Told::Seen,
        };
        GuestItem { id: i.id, at: i.at, song: i.song.clone(), state, reply: i.reply.clone() }
    }
}

// ----------------------------------------------------------- catalogue --

#[derive(Clone, Debug, PartialEq)]
struct Song {
    /// Artist and title in lower case: all that can be found by.
    needle: String,
    title: String,
    artist: String,
    path: String,
}

impl Song {
    /// None: it has no title but its file's name, and that is not for the
    /// guests. (The library calls a track with no tags by its file. One named
    /// "Artist - Title" says no more than its tags would.)
    fn new(path: String, artist: &str, title: &str) -> Option<Song> {
        let by_file = artist.trim().is_empty() && names_from_file(Path::new(&path)).1 == title.trim();
        let (artist, title) = (clean(artist, MAX_SONG), clean(title, MAX_SONG));
        (!by_file && !title.is_empty()).then(|| Song { needle: format!("{artist} {title}").to_lowercase(), title, artist, path })
    }
}

/// Every word of `q` in the artist or the title.
fn matching(songs: &[Song], q: &str) -> Vec<Song> {
    let q = clean(q, MAX_QUERY).to_lowercase();
    if q.chars().count() < 2 {
        return Vec::new();
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    songs.iter().filter(|s| words.iter().all(|w| s.needle.contains(w))).take(MAX_FOUND).cloned().collect()
}

/// The songs the guests may look among, as read not long ago.
struct Shelf {
    of: Catalog,
    at: Instant,
    /// There is such a list.
    there: bool,
    /// Read when somebody first looks for something.
    songs: Option<Arc<Vec<Song>>>,
}

type OnEvening = dyn Fn() -> (String, Catalog) + Send + Sync;
type OnThere = dyn Fn(Catalog) -> bool + Send + Sync;
type OnSongs = dyn Fn(Catalog) -> Vec<Song> + Send + Sync;

/// What stands between the guests' server and the app.
struct Desk {
    inbox: Arc<Mutex<Inbox>>,
    /// The evening's name, and what may be searched.
    evening: Box<OnEvening>,
    there: Box<OnThere>,
    songs: Box<OnSongs>,
    shelf: Mutex<Option<Shelf>>,
}

/// (A guest's thread that broke must not take the app's down with it.)
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Unix seconds.
fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl Desk {
    /// Look at the shelf, set up anew when it is another one or old.
    fn shelf<T>(&self, of: Catalog, look: impl FnOnce(&mut Shelf) -> T) -> T {
        let mut shelf = lock(&self.shelf);
        if shelf.as_ref().is_none_or(|s| s.of != of || s.at.elapsed() > CATALOGUE_AGE) {
            *shelf = None;
        }
        look(shelf.get_or_insert_with(|| Shelf { of, at: Instant::now(), there: of != Catalog::Off && (self.there)(of), songs: None }))
    }

    /// There is something to search.
    fn searchable(&self, of: Catalog) -> bool {
        self.shelf(of, |s| s.there)
    }

    fn songs(&self, of: Catalog) -> Arc<Vec<Song>> {
        self.shelf(of, |s| if s.there { s.songs.get_or_insert_with(|| Arc::new((self.songs)(of))).clone() } else { Arc::default() })
    }

    fn state(&self, token: Option<&str>, ip: IpAddr) -> Reply {
        let (title, catalog) = (self.evening)();
        let search = self.searchable(catalog);
        lock(&self.inbox).state(token, ip, &title, search, now())
    }

    fn find(&self, token: &str, ip: IpAddr, q: &str) -> Reply {
        lock(&self.inbox).may_find(token, ip, now())?;
        // (Reading a big library takes a moment: the inbox is free then.)
        let songs = matching(&self.songs((self.evening)().1), q);
        let found = lock(&self.inbox).show(&songs);
        Ok(json!({ "songs": found }).to_string())
    }

    fn send(&self, ip: IpAddr, d: Draft) -> Reply {
        let id = lock(&self.inbox).send(ip, d, now())?;
        Ok(json!({ "id": id }).to_string())
    }
}

fn hooks(desk: Arc<Desk>) -> Hooks {
    let (a, b, c) = (desk.clone(), desk.clone(), desk);
    Hooks {
        state: Box::new(move |token, ip| a.state(token, ip)),
        find: Box::new(move |token, ip, q| b.find(token, ip, q)),
        send: Box::new(move |ip, d| c.send(ip, d)),
    }
}

// ----------------------------------------------------------------- app --

/// When things were last done, from the status thread.
#[derive(Default)]
struct Rounds {
    told: Option<Instant>,
    purged: Option<Instant>,
    saved: Option<Instant>,
}

/// The requests' place in the app.
#[derive(Default)]
pub struct Requests {
    inbox: Arc<Mutex<Inbox>>,
    server: Mutex<Option<Arc<Server>>>,
    error: Mutex<Option<String>>,
    /// The request whose message is on the video screen, and since when.
    on_screen: Mutex<Option<(u64, Instant)>>,
    rounds: Mutex<Rounds>,
}

impl Requests {
    pub fn load(dir: &Path) -> Requests {
        let inbox = match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => Inbox::from_bytes(&bytes, now()).unwrap_or_else(|e| {
                log::warn!("{FILE} unreadable, starting with none: {e}");
                Inbox::new(Vec::new())
            }),
            Err(_) => Inbox::new(Vec::new()),
        };
        Requests { inbox: Arc::new(Mutex::new(inbox)), ..Requests::default() }
    }

    fn save(&self, dir: &Path) {
        let bytes = {
            let mut inbox = lock(&self.inbox);
            if !std::mem::take(&mut inbox.unsaved) {
                return;
            }
            inbox.to_bytes()
        };
        let tmp = dir.join(format!("{FILE}.tmp"));
        let saved = bytes.map_err(std::io::Error::from).and_then(|b| std::fs::write(&tmp, b)).and_then(|_| std::fs::rename(&tmp, dir.join(FILE)));
        if let Err(e) = saved {
            log::warn!("could not save the requests: {e}");
        }
    }
}

/// What the window shows.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub settings: Settings,
    /// What the QR code holds.
    pub link: Option<String>,
    /// This computer has no network address (only the loopback).
    pub offline: bool,
    pub listening: bool,
    pub error: Option<String>,
    pub items: Vec<RequestItem>,
    pub unread: usize,
}

fn view(st: &AppState) -> View {
    let settings = st.settings.lock().unwrap().requests.clone();
    let port = lock(&st.requests.server).as_ref().map(|s| s.port());
    let ip = net::lan_ip();
    let error = lock(&st.requests.error).clone();
    let inbox = lock(&st.requests.inbox);
    View {
        settings,
        link: port.map(|p| format!("http://{}:{p}/", ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)))),
        offline: ip.is_none(),
        listening: port.is_some(),
        error,
        items: inbox.list(),
        unread: inbox.unread(),
    }
}

/// The library as the guests may search it: by artist, then title.
fn library(st: &AppState, of: Catalog) -> Vec<Song> {
    let among: Option<HashSet<String>> = match of {
        Catalog::Off => return Vec::new(),
        Catalog::All => None,
        Catalog::List { id } => Some(st.db.list_paths(id).into_iter().collect()),
    };
    let tracks = st.db.library().tracks.into_iter().filter(|t| among.as_ref().is_none_or(|a| a.contains(&t.path)));
    let mut songs: Vec<Song> = tracks.filter_map(|t| Song::new(t.path, &t.artist, &t.title)).collect();
    songs.sort_by(|a, b| a.needle.cmp(&b.needle));
    songs
}

/// The app behind the guests' page.
fn desk(app: &AppHandle) -> Desk {
    let (a, b, c) = (app.clone(), app.clone(), app.clone());
    Desk {
        inbox: app.state::<AppState>().requests.inbox.clone(),
        evening: Box::new(move || {
            let s = a.state::<AppState>().settings.lock().unwrap().requests.clone();
            (s.title, s.catalog)
        }),
        there: Box::new(move |of| match of {
            Catalog::Off => false,
            Catalog::All => true,
            // (A filter's tracks are known to the window only.)
            Catalog::List { id } => b.state::<AppState>().db.lists().iter().any(|l| l.id == id && l.kind != "filter"),
        }),
        songs: Box::new(move |of| library(&c.state::<AppState>(), of)),
        shelf: Mutex::new(None),
    }
}

/// Start or stop the guests' server as the settings say. One that listens
/// where it should goes on: a new name for the evening cuts nobody off.
pub fn apply(app: &AppHandle) {
    let st = app.state::<AppState>();
    let r = &st.requests;
    {
        let mut server = lock(&r.server);
        // (Read with the server in hand: of two changes at once, the last
        // one is what it is left as. Off must mean off.)
        let s = st.settings.lock().unwrap().requests.clone().cleaned();
        if server.as_ref().is_some_and(|x| !s.enabled || x.port() != s.port) {
            if let Some(old) = server.take() {
                old.stop();
            }
        }
        *lock(&r.error) = None;
        if s.enabled && server.is_none() {
            match Server::start(IpAddr::V4(Ipv4Addr::UNSPECIFIED), s.port, hooks(Arc::new(desk(app)))) {
                Ok(new) => {
                    log::info!("requests: listening on port {}", new.port());
                    *server = Some(new);
                }
                Err(e) => *lock(&r.error) = Some(format!("Порт {} занят или недоступен: {e}", s.port)),
            }
        }
    }
    let _ = app.emit("requests", view(&st));
}

pub fn shutdown(app: &AppHandle) {
    let st = app.state::<AppState>();
    if let Some(s) = lock(&st.requests.server).take() {
        s.stop();
    }
    st.requests.save(&st.paths.data);
}

/// From the status thread, on every look: tell the window what is new, let
/// go of what is old, write down what changed.
pub fn tick(app: &AppHandle) {
    let st = app.state::<AppState>();
    let r = &st.requests;
    let mut rounds = lock(&r.rounds);
    let t = Instant::now();
    let due = |last: Option<Instant>, ms: u64| last.is_none_or(|l| t.duration_since(l) >= Duration::from_millis(ms));
    if due(rounds.purged, 1000) {
        rounds.purged = Some(t);
        lock(&r.inbox).purge(now());
        if due(rounds.saved, 2000) && lock(&r.inbox).unsaved {
            rounds.saved = Some(t);
            r.save(&st.paths.data);
        }
        off_screen(app, &st, |_, since| since.elapsed() >= ON_SCREEN);
    }
    if due(rounds.told, 250) && std::mem::take(&mut lock(&r.inbox).changed) {
        rounds.told = Some(t);
        let _ = app.emit("requests", view(&st));
    }
}

/// Take the message off the video screen, if it is one that should go.
fn off_screen(app: &AppHandle, st: &AppState, go: impl FnOnce(u64, Instant) -> bool) {
    let mut on = lock(&st.requests.on_screen);
    if on.is_some_and(|(id, since)| go(id, since)) {
        *on = None;
        crate::schedule::show(app, st, None);
    }
}

/// Requests not read yet (the action language's `requests_waiting`).
pub fn waiting(st: &AppState) -> usize {
    lock(&st.requests.inbox).unread()
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub async fn requests_get(app: AppHandle) -> CmdResult<View> {
    Ok(view(&app.state::<AppState>()))
}

#[tauri::command]
pub async fn requests_set(app: AppHandle, settings: Settings) -> CmdResult<View> {
    if settings.port < 1024 {
        return Err("Порт — от 1024 до 65535".into());
    }
    let st = app.state::<AppState>();
    {
        let mut s = st.settings.lock().unwrap();
        s.requests = settings.cleaned();
        crate::settings::save(&st.paths.data, &s);
    }
    apply(&app);
    Ok(view(&st))
}

#[tauri::command]
pub fn requests_seen(state: Managed<AppState>) {
    lock(&state.requests.inbox).seen();
}

#[tauri::command]
pub fn requests_reply(state: Managed<AppState>, id: u64, text: String) -> CmdResult<()> {
    lock(&state.requests.inbox).reply(id, &text)
}

#[tauri::command]
pub fn requests_remove(app: AppHandle, state: Managed<AppState>, id: u64) -> CmdResult<()> {
    lock(&state.requests.inbox).close(id)?;
    off_screen(&app, &state, |shown, _| shown == id);
    Ok(())
}

#[tauri::command]
pub fn requests_block(app: AppHandle, state: Managed<AppState>, id: u64) -> CmdResult<()> {
    lock(&state.requests.inbox).block(id)?;
    // (Another message of theirs may be the one on the screen.)
    let left: HashSet<u64> = lock(&state.requests.inbox).list().iter().map(|i| i.id).collect();
    off_screen(&app, &state, |shown, _| !left.contains(&shown));
    Ok(())
}

#[tauri::command]
pub fn requests_clear(app: AppHandle, state: Managed<AppState>) {
    lock(&state.requests.inbox).clear();
    off_screen(&app, &state, |_, _| true);
}

/// Put the library's track at `path` in the Automix queue for a request.
#[tauri::command]
pub fn requests_automix(app: AppHandle, state: Managed<AppState>, id: u64, path: String) -> CmdResult<usize> {
    lock(&state.requests.inbox).find(id)?;
    if state.db.track(&path).is_none() {
        return Err("Этого трека нет в библиотеке".into());
    }
    let added = crate::automix::automix_add(app.clone(), app.state::<AppState>(), vec![path], false)?;
    lock(&state.requests.inbox).queued(id)?;
    Ok(added)
}

/// A guest's message on the video screen for a while; only ever by the DJ's
/// own click.
#[tauri::command]
pub fn requests_screen(app: AppHandle, state: Managed<AppState>, id: u64) -> CmdResult<()> {
    let words = on_the_screen(lock(&state.requests.inbox).find(id)?).ok_or("В этой заявке нет сообщения")?;
    if !crate::video::is_open(&app, crate::video::Screen::Video) {
        return Err("Откройте окно видео".into());
    }
    let mut on = lock(&state.requests.on_screen);
    *on = Some((id, Instant::now()));
    crate::schedule::show(&app, &state, Some(words));
    Ok(())
}

fn on_the_screen(i: &Item) -> Option<String> {
    let name = if i.name.is_empty() { String::new() } else { format!(" — {}", i.name) };
    (!i.message.is_empty()).then(|| format!("«{}»{name}", i.message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn ip(n: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, n))
    }

    /// A new guest at `ip(n)`: their token.
    fn guest(b: &mut Inbox, n: u8, now: f64) -> String {
        token_of(&b.state(None, ip(n), "", false, now).unwrap())
    }

    fn token_of(state: &str) -> String {
        serde_json::from_str::<serde_json::Value>(state).unwrap()["token"].as_str().unwrap().to_string()
    }

    fn items_of(state: &str) -> Vec<serde_json::Value> {
        serde_json::from_str::<serde_json::Value>(state).unwrap()["items"].as_array().unwrap().clone()
    }

    fn draft(token: &str, song: &str) -> Draft {
        Draft { token: token.into(), song: song.into(), ..Draft::default() }
    }

    fn song(path: &str, artist: &str, title: &str) -> Song {
        Song::new(path.into(), artist, title).unwrap()
    }

    #[test]
    fn settings_open_from_any_version() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Settings { enabled: false, port: 8766, title: String::new(), catalog: Catalog::Off });
        let s: Settings = serde_json::from_str(r#"{"enabled":true,"catalog":{"kind":"list","id":7},"later":1}"#).unwrap();
        assert_eq!((s.enabled, s.catalog), (true, Catalog::List { id: 7 }));
        assert_eq!(serde_json::to_value(Catalog::All).unwrap(), json!({ "kind": "all" }));
        let s = Settings { port: 80, title: format!("  Юбилей\n\u{202E}{}", "я".repeat(80)), ..s }.cleaned();
        assert_eq!((s.port, s.title.chars().count(), s.title.starts_with("Юбилей яяя")), (8766, 60, true));
    }

    #[test]
    fn strangers_words_are_made_plain() {
        assert_eq!(clean("  Мир\r\n\t и\u{2028}май\u{A0} ", 99), "Мир и май");
        assert_eq!(clean("\0\u{1B}[31mкрасный\u{7F}\u{85}", 99), "[31mкрасный");
        // Turned round, or with something unseen inside.
        assert_eq!(clean("\u{202E}abc\u{202C}\u{2066}d\u{2069}\u{200F}e\u{200B}f\u{FEFF}\u{61C}", 99), "abcdef");
        // Towers of marks, in several scripts, and with joiners in between.
        assert_eq!(clean(&format!("e{}x", "\u{301}".repeat(50)), 200), "e\u{301}\u{301}x");
        assert_eq!(clean(&format!("e{}", "\u{301}\u{200D}".repeat(20)), 200).matches('\u{301}').count(), 2);
        assert_eq!(clean(&format!("ก{}", "\u{E47}".repeat(50)), 200), "ก\u{E47}\u{E47}");
        assert_eq!(clean(&format!("a{}", "\u{20DD}".repeat(9)), 200), "a\u{20DD}\u{20DD}");
        // What people write stays: й of two characters, emoji of several.
        for s in ["и\u{306}од", "👩‍👩‍👧 ❤️ 1️⃣ 🇷🇺", "ё Ё — «да»", "العَرَبِيَّة", "<b>&amp;</b> \"'"] {
            assert_eq!(clean(s, 99), s);
        }
        // Nothing to see is nothing.
        for s in ["", "  \n", "\u{200D}\u{200D}", "\u{3164}", "\u{301}\u{301}", "\u{FE0F} \u{200B}"] {
            assert_eq!(clean(s, 99), "", "{s:?}");
        }
        assert_eq!(clean("привет", 3), "при");
        assert_eq!(clean("аб вг", 3), "аб", "no space left at the end");
        assert_eq!(clean(&"😀".repeat(500), MAX_MESSAGE).chars().count(), 200);
    }

    #[test]
    fn a_request_and_what_becomes_of_it() {
        let mut b = Inbox::new(Vec::new());
        let t = 1e9;
        let (a, z) = (guest(&mut b, 1, t), guest(&mut b, 2, t));
        assert!(a.len() == 24 && a != z);
        let d = Draft { name: " Гость\n".into(), message: "с днём рождения!".into(), ..draft(&a, " Song  one ") };
        let id = b.send(ip(1), d.clone(), t).unwrap();
        // A second tap changes nothing, even at once.
        assert_eq!(b.send(ip(1), d, t + 0.1), Ok(id));
        let id2 = b.send(ip(2), draft(&z, "Another"), t + 1.0).unwrap();
        let list = b.list();
        assert_eq!(list.iter().map(|i| i.id).collect::<Vec<_>>(), [id2, id], "newest first");
        let want = RequestItem {
            id,
            at: 1_000_000_000,
            name: "Гость".into(),
            song: "Song one".into(),
            message: "с днём рождения!".into(),
            path: None,
            state: Progress::New,
            unread: true,
            reply: String::new(),
        };
        assert_eq!(list[1], want);
        assert_eq!(b.unread(), 2);
        assert_eq!(on_the_screen(b.find(id).unwrap()).unwrap(), "«с днём рождения!» — Гость");
        assert_eq!(on_the_screen(b.find(id2).unwrap()), None);

        // Each guest sees their own, and how it goes.
        let told = |b: &mut Inbox, token: &str, n| {
            let s = b.state(Some(token), ip(n), "Вечер", true, t + 2.0).unwrap();
            assert_eq!(token_of(&s), token);
            items_of(&s)
        };
        assert_eq!(told(&mut b, &a, 1), [json!({ "id": id, "at": 1_000_000_000, "song": "Song one", "state": "sent", "reply": "" })]);
        b.seen();
        assert_eq!(b.unread(), 0);
        b.queued(id).unwrap();
        b.reply(id, " Скоро\nпоставлю ").unwrap();
        let mine = told(&mut b, &a, 1);
        assert_eq!((&mine[0]["state"], &mine[0]["reply"]), (&json!("queued"), &json!("Скоро поставлю")));
        b.close(id).unwrap();
        assert_eq!(told(&mut b, &a, 1)[0]["state"], "seen");
        assert_eq!(b.list().len(), 1);
        assert!(b.reply(id, "x").is_err() && b.close(id).is_err() && b.queued(77).is_err());
        assert_eq!(told(&mut b, &z, 2)[0]["state"], "sent");
        b.clear();
        assert!(b.list().is_empty() && told(&mut b, &z, 2)[0]["state"] == "seen");
        // The empty form.
        assert_eq!(b.send(ip(1), draft(&a, " \u{200B} "), t + 60.0), Err(Refusal::Bad("Напишите песню или сообщение")));
    }

    #[test]
    fn limits_of_a_guest() {
        let mut b = Inbox::new(Vec::new());
        let a = guest(&mut b, 1, 0.0);
        assert!(b.send(ip(1), draft(&a, "0"), 0.0).is_ok());
        assert_eq!(b.send(ip(1), draft(&a, "1"), 19.9), Err(Refusal::TooOften), "one in 20 s");
        assert!(b.send(ip(1), draft(&a, "1"), 20.0).is_ok(), "a refusal does not count");
        for i in 2..5 {
            assert!(b.send(ip(1), draft(&a, &i.to_string()), 20.0 * i as f64).is_ok());
        }
        assert_eq!(b.send(ip(1), draft(&a, "5"), 200.0), Err(Refusal::TooOften), "five wait for the DJ");
        // Dealt with, there is room for more: 15 in six hours.
        for i in 5..15 {
            b.clear();
            assert!(b.send(ip(1), draft(&a, &i.to_string()), 100.0 * i as f64).is_ok(), "{i}");
        }
        b.clear();
        assert_eq!(b.send(ip(1), draft(&a, "15"), 5000.0), Err(Refusal::TooOften));
        assert!(b.send(ip(1), draft(&a, "15"), KEEP_SECS + 1.0).is_ok());

        // In the queue or answered, a request does not wait any more.
        let mut b = Inbox::new(Vec::new());
        let a = guest(&mut b, 1, 0.0);
        for i in 0..5 {
            let id = b.send(ip(1), draft(&a, &i.to_string()), 30.0 * i as f64).unwrap();
            if i % 2 == 0 { b.queued(id).unwrap() } else { b.reply(id, "Скоро поставлю").unwrap() }
        }
        for i in 5..10 {
            assert!(b.send(ip(1), draft(&a, &i.to_string()), 30.0 * i as f64).is_ok(), "{i}");
        }
        assert_eq!(b.send(ip(1), draft(&a, "10"), 300.0), Err(Refusal::TooOften), "five wait again");

        // Looking for songs.
        let mut b = Inbox::new(Vec::new());
        let a = guest(&mut b, 1, 0.0);
        assert!(b.may_find(&a, ip(1), 1.0).is_ok());
        assert_eq!(b.may_find(&a, ip(1), 1.3), Err(Refusal::TooOften));
        assert!(b.may_find(&a, ip(1), 1.45).is_ok());
        assert!(matches!(b.may_find("0123456789abcdef01234567", ip(1), 9.0), Err(Refusal::Forbidden(_))), "a token of nobody's");
        // The clock was put back: nobody is shut out for that.
        assert!(b.may_find(&a, ip(1), 0.5).is_ok());
    }

    #[test]
    fn a_wish_dealt_with_can_be_asked_for_again() {
        type Deal = fn(&mut Inbox, u64);
        let deals: [Deal; 4] = [|b, id| b.queued(id).unwrap(), |b, id| b.reply(id, "Сегодня не получится").unwrap(), |b, id| b.close(id).unwrap(), |b, _| b.clear()];
        for (n, deal) in deals.into_iter().enumerate() {
            let mut b = Inbox::new(Vec::new());
            let a = guest(&mut b, 1, 0.0);
            let id = b.send(ip(1), draft(&a, "Мурка"), 0.0).unwrap();
            // Seen, but not dealt with: the DJ still has it.
            b.seen();
            assert_eq!((b.send(ip(1), draft(&a, "Мурка"), 3000.0), b.unread()), (Ok(id), 0), "{n}");
            let id = b.send(ip(1), draft(&a, "Таганка"), 3000.0).unwrap();
            deal(&mut b, id);
            // The same tap, only late; then a new wish.
            assert_eq!((b.send(ip(1), draft(&a, "Таганка"), 3010.0), b.unread()), (Ok(id), 0), "{n}");
            let again = b.send(ip(1), draft(&a, "Таганка"), 3030.0).unwrap();
            assert!(again != id && b.unread() == 1 && b.list()[0].id == again, "{n}");
        }
    }

    #[test]
    fn limits_of_an_address_and_of_all() {
        // One phone that calls itself many.
        let mut b = Inbox::new(Vec::new());
        let many: Vec<String> = (0..60).map(|i| guest(&mut b, 1, i as f64 * 2.0)).collect();
        assert_eq!(b.state(None, ip(1), "", false, 200.0), Err(Refusal::TooOften), "60 tokens an hour");
        assert!(b.state(Some(&many[0]), ip(1), "", false, 200.0).is_ok(), "the ones it has are good");
        assert!(b.state(None, ip(1), "", false, 3700.0).is_ok());
        let t = 10_000.0;
        for (i, g) in many.iter().take(6).enumerate() {
            assert!(b.send(ip(1), draft(g, "x"), t + i as f64).is_ok());
        }
        assert_eq!(b.send(ip(1), draft(&many[6], "x"), t + 6.0), Err(Refusal::TooOften), "six a minute");
        assert!(b.send(ip(2), draft(&many[6], "x"), t + 6.0).is_ok(), "another address may");
        for i in 0..14 {
            assert!(b.send(ip(1), draft(&many[10 + i], "x"), t + 60.0 * (i + 1) as f64 + 10.0).is_ok());
        }
        assert_eq!(b.send(ip(1), draft(&many[30], "x"), t + 2000.0), Err(Refusal::TooOften), "20 waiting from one address");

        let mut b = Inbox::new(Vec::new());
        for i in 0..60 {
            assert!(b.state(None, ip(1), "", false, i as f64 * 0.01).is_ok());
        }
        let known = guest(&mut b, 2, 1.0);
        assert_eq!(b.state(Some(&known), ip(1), "", false, 1.0), Err(Refusal::TooOften), "60 looks a minute");

        // All together: 40 requests a minute, 20 searches a second.
        let mut b = Inbox::new(Vec::new());
        let all: Vec<String> = (0..60).map(|n| guest(&mut b, n, 0.0)).collect();
        let sent = (0..60).filter(|&n| b.send(ip(n), draft(&all[n as usize], "x"), 1.0).is_ok()).count();
        let found = (0..60).filter(|&n| b.may_find(&all[n as usize], ip(n), 1.0).is_ok()).count();
        assert_eq!((sent, found), (40, 20));
        assert!(b.send(ip(50), draft(&all[50], "x"), 62.0).is_ok());
        // Searches from one address: 60 a minute.
        let found = (0..200).filter(|&i| b.may_find(&all[i % 60], ip(1), 100.0 + i as f64 * 0.1).is_ok()).count();
        assert_eq!(found, 60);
    }

    #[test]
    fn what_is_kept_of_addresses_and_guests_has_a_size() {
        let mut l = Limits::default();
        for n in 0..3000u32 {
            let ip = IpAddr::V4(Ipv4Addr::from(0x0A00_0000 + n));
            l.state(ip, n as f64).unwrap();
            l.guest(&n.to_string(), n as f64);
        }
        assert_eq!((l.addresses.len(), l.guests.len()), (MAX_ADDRESSES, MAX_GUESTS));
        assert!(l.guests.contains_key("2999") && l.guests.contains_key("1000") && !l.guests.contains_key("999"), "the idle ones went");
        // A guest whose request is here is known however long they are idle.
        let mut b = Inbox::new(Vec::new());
        let a = guest(&mut b, 1, 0.0);
        b.send(ip(1), draft(&a, "x"), 0.0).unwrap();
        b.limits.guests.clear();
        assert_eq!(token_of(&b.state(Some(&a), ip(1), "", false, 1.0).unwrap()), a);
        // Somebody else's idea of a token is not taken up.
        assert_ne!(token_of(&b.state(Some("aaaaaaaaaaaaaaaaaaaaaaaa"), ip(1), "", false, 1.0).unwrap()), "aaaaaaaaaaaaaaaaaaaaaaaa");
    }

    /// `n` requests, each from a guest and address of its own, a minute apart.
    fn filled(n: usize) -> Inbox {
        let mut b = Inbox::new(Vec::new());
        for i in 0..n {
            let t = i as f64 * 60.0;
            let g = guest(&mut b, i as u8, t);
            b.send(ip(i as u8), draft(&g, &format!("s{i}")), t).unwrap();
        }
        b
    }

    #[test]
    fn a_flood_never_pushes_out_what_nobody_has_read() {
        let t = 6100.0;
        let send = |b: &mut Inbox| {
            let g = guest(b, 200, t);
            b.send(ip(200), draft(&g, "new"), t)
        };
        let mut b = filled(100);
        let first = b.items[0].id;
        assert_eq!(send(&mut b), Err(Refusal::Full));
        // Read is not dealt with.
        b.seen();
        assert_eq!(send(&mut b), Err(Refusal::Full));
        assert_eq!(b.items[0].id, first);
        // In the queue and read: it may go; put away: that one goes first.
        b.queued(b.items[3].id).unwrap();
        b.close(b.items[7].id).unwrap();
        b.close(b.items[5].id).unwrap();
        let gone = |b: &Inbox, s: &str| !b.items.iter().any(|i| i.song == s);
        assert!(send(&mut b).is_ok());
        assert!(b.items.len() == 100 && gone(&b, "s5") && !gone(&b, "s7") && !gone(&b, "s3"));
        for (n, s) in [(201, "s7"), (202, "s3")] {
            let g = guest(&mut b, n, t);
            assert!(b.send(ip(n), draft(&g, "new"), t).is_ok() && gone(&b, s), "{s}");
        }
        let g = guest(&mut b, 203, t);
        assert_eq!(b.send(ip(203), draft(&g, "new"), t), Err(Refusal::Full));
    }

    #[test]
    fn six_hours_and_a_restart() {
        let mut b = filled(3);
        let token = b.items[2].token.clone();
        b.reply(b.items[2].id, "да").unwrap();
        let bytes = b.to_bytes().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.contains("s2") && !text.contains("10.0.0") && !text.contains("\"ip\""), "addresses are not written down");
        // The first one is too old by now.
        let mut c = Inbox::from_bytes(&bytes, KEEP_SECS + 30.0).unwrap();
        assert_eq!(c.items.iter().map(|i| i.song.as_str()).collect::<Vec<_>>(), ["s1", "s2"]);
        assert_eq!(c.unread(), 1);
        let mine = items_of(&c.state(Some(&token), ip(9), "", false, KEEP_SECS + 30.0).unwrap());
        assert_eq!((&mine[0]["song"], &mine[0]["reply"]), (&json!("s2"), &json!("да")), "the guest's page goes on");
        let g = guest(&mut c, 9, KEEP_SECS + 30.0);
        let id = c.send(ip(9), draft(&g, "next"), KEEP_SECS + 30.0).unwrap();
        assert!(c.items[..2].iter().all(|i| i.id < id), "numbers go on, too");
        c.purge(KEEP_SECS * 3.0);
        assert!(c.items.is_empty());

        // On the disk: a broken file is no requests, and no reason to stop.
        let dir = std::env::temp_dir().join(format!("djmode-requests-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let r = Requests::load(&dir);
        assert!(lock(&r.inbox).list().is_empty());
        let t = now();
        let g = guest(&mut lock(&r.inbox), 1, t);
        lock(&r.inbox).send(ip(1), draft(&g, "kept"), t).unwrap();
        r.save(&dir);
        assert!(!lock(&r.inbox).unsaved);
        assert_eq!(lock(&Requests::load(&dir).inbox).list()[0].song, "kept");
        std::fs::write(dir.join(FILE), "{\"items\": [{\"id\"").unwrap();
        assert!(lock(&Requests::load(&dir).inbox).list().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_blocked_guest_hears_only_that_it_is_closed() {
        let mut b = Inbox::new(Vec::new());
        let (a, same, other) = (guest(&mut b, 1, 0.0), guest(&mut b, 1, 0.0), guest(&mut b, 2, 0.0));
        let id = b.send(ip(1), draft(&a, "x"), 1.0).unwrap();
        b.send(ip(1), draft(&same, "y"), 1.0).unwrap();
        b.send(ip(2), draft(&other, "z"), 1.0).unwrap();
        b.block(id).unwrap();
        assert_eq!(b.list().iter().map(|i| i.song.as_str()).collect::<Vec<_>>(), ["z"], "all from that phone");
        let closed = Refusal::Forbidden(CLOSED);
        // With this token anywhere, and from this address with any or none.
        assert_eq!(b.state(Some(&a), ip(7), "", true, 2.0), Err(closed));
        assert_eq!(b.state(None, ip(1), "", true, 2.0), Err(closed));
        assert_eq!(b.send(ip(1), draft(&same, "w"), 90.0), Err(closed));
        assert_eq!(b.may_find(&a, ip(7), 90.0), Err(closed));
        assert!(b.state(Some(&other), ip(2), "", true, 2.0).is_ok());
        // A request from before the app was started: the address is known
        // as soon as its guest's page asks for anything, before the block or
        // after it.
        for first in [true, false] {
            let mut late = Inbox::from_bytes(&b.to_bytes().unwrap(), 3.0).unwrap();
            let id = late.items.iter().find(|i| i.token == other).unwrap().id;
            if first {
                assert!(late.state(Some(&other), ip(2), "", true, 3.0).is_ok());
                late.block(id).unwrap();
            } else {
                late.block(id).unwrap();
                assert!(late.state(None, ip(2), "", true, 3.0).is_ok(), "nobody knows whose it is yet");
                assert_eq!(late.send(ip(2), draft(&other, "w"), 4.0), Err(closed));
            }
            assert_eq!(late.state(None, ip(2), "", true, 5.0), Err(closed), "a new token does not help");
            assert!(late.state(None, ip(3), "", true, 5.0).is_ok());
        }
        // Not for ever: until the app is started again.
        let mut again = Inbox::from_bytes(&b.to_bytes().unwrap(), 3.0).unwrap();
        assert!(again.state(None, ip(1), "", true, 3.0).is_ok());
    }

    #[test]
    fn songs_are_found_by_artist_and_title_alone() {
        let songs = [song("/Users/dj/Музыка/hidden folder/01.mp3", "Кино", "Группа крови"), song("/m/02.mp3", "ABBA", "Dancing Queen"), song("/m/03.mp3", "", "Queen of rain")];
        let find = |q: &str| matching(&songs, q).iter().map(|s| s.title.clone()).collect::<Vec<_>>();
        assert_eq!(find("  КРОВИ кино "), ["Группа крови"]);
        assert_eq!(find("queen"), ["Dancing Queen", "Queen of rain"]);
        assert!(find("queen кино").is_empty(), "every word");
        for q in ["q", " ", "", "hidden", "01.mp3", "/m", "Users"] {
            assert!(find(q).is_empty(), "{q:?}");
        }
        // The file's name is not for the guests: with no title at all, and as
        // the library calls a track with no tags.
        assert!(Song::new("/m/secret.mp3".into(), "x", " \u{200B}").is_none());
        for (file, shown) in [("Маша развод_черновик.mp3", false), ("07. Track.mp3", false), ("Кино - Пачка сигарет.mp3", true)] {
            let (artist, title) = names_from_file(Path::new(file));
            assert_eq!(Song::new(format!("/m/{file}"), &artist, &title).is_some(), shown, "{file}");
        }
        assert!(Song::new("/m/Waterloo.mp3".into(), "ABBA", "Waterloo").is_some(), "tagged, and named so");
        let many: Vec<Song> = (0..50).map(|i| song(&format!("/{i}"), "a", &format!("song {i}"))).collect();
        assert_eq!(matching(&many, "song").len(), MAX_FOUND);
    }

    #[test]
    fn a_song_is_asked_for_by_the_number_it_was_shown_with() {
        let mut b = Inbox::new(Vec::new());
        let g = guest(&mut b, 1, 0.0);
        let hit = song("/m/abba.mp3", "ABBA", "Waterloo");
        let mine = b.show(std::slice::from_ref(&hit));
        assert_eq!(mine[0].id.len(), 12);
        let pick = |id: &str| Draft { song_id: Some(id.into()), ..draft(&g, "anything else") };
        // Not one that was never shown: neither a guess nor a file.
        for id in ["", "0123456789ab", "/m/abba.mp3"] {
            assert!(matches!(b.send(ip(1), pick(id), 1.0), Err(Refusal::Bad(_))), "{id}");
        }
        b.send(ip(1), pick(&mine[0].id), 1.0).unwrap();
        let i = &b.list()[0];
        assert_eq!((i.song.as_str(), i.path.as_deref()), ("ABBA — Waterloo", Some("/m/abba.mp3")), "the library's words");
        // Another run has other numbers.
        let mut c = Inbox::new(Vec::new());
        assert_ne!(c.show(&[hit])[0].id, mine[0].id);
        for n in 0..MAX_SHOWN + 10 {
            c.show(&[song(&n.to_string(), "", "x")]);
        }
        assert!(c.shown.len() == MAX_SHOWN && c.shown_order.len() == MAX_SHOWN);
    }

    /// The whole way from a guest's phone, on this computer alone.
    struct Evening {
        server: Arc<Server>,
        inbox: Arc<Mutex<Inbox>>,
        settings: Arc<Mutex<(String, Catalog)>>,
        lists: Arc<Mutex<Vec<i64>>>,
    }

    impl Evening {
        fn new() -> Evening {
            let inbox = Arc::new(Mutex::new(Inbox::new(Vec::new())));
            let settings = Arc::new(Mutex::new(("Юбилей".to_string(), Catalog::All)));
            let lists = Arc::new(Mutex::new(vec![3]));
            let (s, l) = (settings.clone(), lists.clone());
            let desk = Desk {
                inbox: inbox.clone(),
                evening: Box::new(move || s.lock().unwrap().clone()),
                there: Box::new(move |c| match c {
                    Catalog::List { id } => l.lock().unwrap().contains(&id),
                    c => c == Catalog::All,
                }),
                songs: Box::new(|c| {
                    let all = [song("/Users/dj/Music/abba.mp3", "ABBA", "Waterloo"), song("/Users/dj/Music/kino.mp3", "Кино", "Пачка сигарет")];
                    all[..if c == Catalog::All { 2 } else { 1 }].to_vec()
                }),
                shelf: Mutex::new(None),
            };
            let server = Server::start(IpAddr::V4(Ipv4Addr::LOCALHOST), 0, hooks(Arc::new(desk))).unwrap();
            Evening { server, inbox, settings, lists }
        }

        fn post(&self, what: &str, body: serde_json::Value) -> (u16, String) {
            let body = body.to_string();
            let mut c = TcpStream::connect(("127.0.0.1", self.server.port())).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            write!(c, "POST /api/{what} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut out = String::new();
            c.read_to_string(&mut out).unwrap();
            let status = out.split(' ').nth(1).unwrap().parse().unwrap();
            (status, out.split_once("\r\n\r\n").unwrap().1.to_string())
        }
    }

    #[test]
    fn a_guest_learns_nothing_of_the_others_or_of_the_files() {
        let e = Evening::new();
        let (_, a) = e.post("state", json!({}));
        let (_, z) = e.post("state", json!({}));
        assert!(a.contains("Юбилей") && a.contains(r#""search":true"#));
        let (ta, tz) = (token_of(&a), token_of(&z));
        let mut heard = vec![a, z.clone()];
        let (status, found) = e.post("find", json!({ "token": ta, "q": "вату" }));
        assert_eq!((status, found.as_str()), (200, r#"{"songs":[]}"#));
        std::thread::sleep(Duration::from_millis(450));
        let (status, found) = e.post("find", json!({ "token": ta, "q": "abba" }));
        assert_eq!(status, 200);
        let v: serde_json::Value = serde_json::from_str(&found).unwrap();
        assert_eq!((v["songs"].as_array().unwrap().len(), &v["songs"][0]["title"], &v["songs"][0]["artist"]), (1, &json!("Waterloo"), &json!("ABBA")));
        assert_eq!(v["songs"][0].as_object().unwrap().len(), 3);
        heard.push(found);
        let sent = e.post("send", json!({ "token": ta, "name": "Первый", "song": "", "message": "привет", "songId": v["songs"][0]["id"] }));
        assert_eq!(sent.0, 200);
        heard.push(sent.1);
        let sent = e.post("send", json!({ "token": tz, "name": "Второй", "song": "<img src=x onerror=alert(1)>", "message": "/etc/passwd" }));
        assert_eq!(sent.0, 200);
        let (status, text) = e.post("send", json!({ "token": tz, "song": "ещё" }));
        assert_eq!((status, text.as_str()), (429, r#"{"error":"Подождите немного и отправьте снова"}"#));
        // The DJ knows whose is what, and which file.
        let list = lock(&e.inbox).list();
        assert_eq!(list[1].path.as_deref(), Some("/Users/dj/Music/abba.mp3"));
        assert_eq!(list[0].song, "<img src=x onerror=alert(1)>", "as written: it is only ever shown as text");
        heard.push(e.post("state", json!({ "token": ta })).1);
        assert!(heard.last().unwrap().contains("ABBA — Waterloo"));
        for h in &heard {
            assert!(!h.contains('/') && !h.contains("mp3") && !h.contains("127.0.0.1"), "{h}");
            assert!(!h.contains("Второй") && !h.contains("Первый") && !h.contains("onerror"), "{h}");
            assert!(*h == z || !h.contains(&tz), "somebody else's token: {h}");
        }
        e.server.stop();
    }

    /// By hand, to look at the guests' page: `cargo test -p dj-mode --lib
    /// look_at_the_page -- --ignored --nocapture`, then the address it says.
    /// Every request is answered after a few seconds.
    #[test]
    #[ignore = "serves the page for five minutes"]
    fn look_at_the_page() {
        let e = Evening::new();
        println!("http://127.0.0.1:{}/", e.server.port());
        for _ in 0..100 {
            std::thread::sleep(Duration::from_secs(3));
            let mut b = lock(&e.inbox);
            for i in b.list().iter().filter(|i| i.reply.is_empty()) {
                let _ = b.reply(i.id, "Скоро поставлю");
                let _ = b.queued(i.id);
            }
        }
        e.server.stop();
    }

    #[test]
    fn a_list_that_is_gone_is_not_searched() {
        let e = Evening::new();
        let search = |e: &Evening| e.post("state", json!({})).1.contains(r#""search":true"#);
        let (_, s) = e.post("state", json!({}));
        let t = token_of(&s);
        let find = |q: &str| {
            std::thread::sleep(Duration::from_millis(450));
            e.post("find", json!({ "token": t, "q": q })).1
        };
        // Only what is in the list.
        e.settings.lock().unwrap().1 = Catalog::List { id: 3 };
        assert!(search(&e) && find("abba").contains("Waterloo") && !find("кино").contains("Пачка"));
        e.lists.lock().unwrap().clear();
        e.settings.lock().unwrap().1 = Catalog::Off;
        assert!(!search(&e));
        assert_eq!(find("abba"), r#"{"songs":[]}"#);
        e.settings.lock().unwrap().1 = Catalog::List { id: 3 };
        assert!(!search(&e));
        assert_eq!(find("abba"), r#"{"songs":[]}"#);
        e.server.stop();
    }

    /// The server is given three functions and knows nothing else: neither
    /// the remote's keys and commands, nor the library, nor the disk.
    #[test]
    fn the_guests_server_is_cut_off_from_the_app() {
        let code = include_str!("requests_http.rs").split("#[cfg(test)]").next().unwrap();
        for word in ["remote::", "control", "db::", "AppState", "AppHandle", "tauri", "std::fs", "std::path", "File", "Command", "websocket"] {
            assert!(!code.contains(word), "{word}");
        }
        assert_eq!(code.matches("crate::").count(), 1, "net alone");
    }
}
