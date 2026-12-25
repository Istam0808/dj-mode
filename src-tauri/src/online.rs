//! Tracks from outside the library: similar ones from Deezer's open
//! catalogue (no account needed), a YouTube link for each, and a download
//! through yt-dlp when it is installed on the computer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use dj_engine::meta::{write_tags, TagEdit};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};
use url::Url;

use crate::library::{self, Library, LibraryTrack};
use crate::link::{self, check_link, deck_for, explain, guess_tags, job_id_ok, temp_prefix, ytdlp_args, DeckNow, Outcome, Target};
use crate::suggest::{key_fix, key_match, main_artist, plain_name, tempo_shift, KeyMatch};
use crate::{AppState, UI_DECKS};

type CmdResult<T> = Result<T, String>;

const API: &str = "https://api.deezer.com";
/// Tracks shown at most.
const MAX_TRACKS: usize = 30;
/// Tracks whose tempo is asked for (a request each; the catalogue takes
/// 50 requests in 5 seconds).
const MAX_DETAILS: usize = 30;
/// …when the previews are not listened to.
const FEW_DETAILS: usize = 12;
/// Requests sent in any 5 seconds at most (the catalogue allows 50).
const QUOTA: usize = 40;
const WINDOW: Duration = Duration::from_secs(5);
/// A lookup is kept this long…
const KEEP_FOR: Duration = Duration::from_secs(6 * 3600);
/// …for this many songs at most.
const SEEDS: usize = 64;
const BUSY: &str = "Каталог Deezer просит подождать — попробуйте через минуту";
/// Tracks by the artist playing, at most.
const SAME_ARTIST: usize = 3;
/// Artists like the one playing whose best tracks are looked at.
const RELATED: usize = 6;
/// Tempo change past which a track does not beatmatch, percent.
const MAX_SHIFT: f64 = 8.0;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Where downloads go; none: Music/DJ Mode/Скачанное.
    pub folder: Option<String>,
}

/// A track of the catalogue.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTrack {
    pub id: u64,
    pub artist: String,
    pub title: String,
    pub album: String,
    /// A small cover picture.
    pub cover: String,
    /// Seconds.
    pub duration: u32,
    pub bpm: Option<f64>,
    /// The tempo change that matches it to the deck, percent.
    pub shift: Option<f64>,
    /// Its page in the catalogue.
    pub link: String,
    /// A YouTube search for it.
    pub youtube: String,
    /// The library's copy, when there is one.
    pub have: Option<String>,
    pub key: Option<String>,
    pub camelot: Option<String>,
    /// Tempo and key were heard from the catalogue's 30-second preview.
    pub heard: bool,
    /// How its key sits against the deck's.
    pub key_match: Option<KeyMatch>,
    /// Semitones of Key Match that make clashing keys mix.
    pub key_fix: Option<i32>,
    /// How well it would go next, 0–100.
    pub fit: u32,
    /// The catalogue's 30-second preview (its CDN address).
    #[serde(skip)]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Online {
    /// The artist as the catalogue knows them.
    pub artist: String,
    pub tracks: Vec<WebTrack>,
}

/// A YouTube search for a song.
pub fn youtube_link(artist: &str, title: &str) -> String {
    let q = if artist.is_empty() { title.to_string() } else { format!("{artist} - {title}") };
    format!("https://www.youtube.com/results?search_query={}", utf8_percent_encode(&q, NON_ALPHANUMERIC))
}

fn enc(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}

/// A name to search for: no "(Original Mix)", no quotes.
fn bare(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            '"' => {}
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The system's TLS, and the app's name and version: all that a site hears
/// of who asks.
pub(crate) fn agent_config() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder().tls_config(tls).user_agent(concat!("DJMode/", env!("CARGO_PKG_VERSION")))
}

fn agent() -> ureq::Agent {
    agent_config().timeout_global(Some(Duration::from_secs(12))).build().into()
}

/// Whether a request may go now (None), else how long to wait: at most
/// `QUOTA` in any `WINDOW`.
pub fn admit(sent: &mut VecDeque<Instant>, now: Instant) -> Option<Duration> {
    while sent.front().is_some_and(|t| now.saturating_duration_since(*t) >= WINDOW) {
        sent.pop_front();
    }
    if sent.len() < QUOTA {
        sent.push_back(now);
        return None;
    }
    Some((sent[0] + WINDOW).saturating_duration_since(now))
}

/// Requests sent lately, for every lookup at once.
static SENT: LazyLock<Mutex<VecDeque<Instant>>> = LazyLock::new(Default::default);

/// Wait until a request may go.
fn gate() {
    loop {
        let wait = admit(&mut SENT.lock().unwrap_or_else(|e| e.into_inner()), Instant::now());
        match wait {
            None => return,
            Some(w) => std::thread::sleep(w.max(Duration::from_millis(10))),
        }
    }
}

fn get(agent: &ureq::Agent, path: &str) -> Result<Value, String> {
    for attempt in 0..2 {
        gate();
        let mut res = agent.get(&format!("{API}{path}")).call().map_err(|e| format!("Каталог Deezer не ответил: {e}"))?;
        let body = res.body_mut().read_to_string().map_err(|e| format!("Каталог Deezer не ответил: {e}"))?;
        let v: Value = serde_json::from_str(&body).map_err(|_| "Каталог Deezer ответил непонятно".to_string())?;
        let Some(e) = v.get("error") else { return Ok(v) };
        // 4: too many requests. Once more after a pause.
        if e.get("code").and_then(Value::as_u64) == Some(4) {
            if attempt == 0 {
                std::thread::sleep(WINDOW);
                continue;
            }
            return Err(BUSY.into());
        }
        let msg = e.get("message").and_then(Value::as_str).unwrap_or("ошибка");
        return Err(format!("Каталог Deezer: {msg}"));
    }
    Err(BUSY.into())
}

fn items(v: &Value) -> &[Value] {
    v.get("data").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn text(v: &Value, path: &[&str]) -> String {
    path.iter().try_fold(v, |v, k| v.get(k)).and_then(Value::as_str).unwrap_or("").to_string()
}

/// A track as the catalogue gives it, and its artist's id.
fn web_track(v: &Value) -> Option<(WebTrack, u64)> {
    let id = v.get("id")?.as_u64()?;
    let artist_id = v.get("artist")?.get("id")?.as_u64()?;
    let (artist, title) = (text(v, &["artist", "name"]), text(v, &["title"]));
    if title.is_empty() {
        return None;
    }
    let t = WebTrack {
        id,
        youtube: youtube_link(&artist, &title),
        album: text(v, &["album", "title"]),
        cover: text(v, &["album", "cover_small"]),
        duration: v.get("duration").and_then(Value::as_u64).unwrap_or(0) as u32,
        link: text(v, &["link"]),
        preview: Some(text(v, &["preview"])).filter(|p| !p.is_empty()),
        artist,
        title,
        ..Default::default()
    };
    Some((t, artist_id))
}

/// "artist|title", as both sides of a match are written.
fn song_key(artist: &str, title: &str) -> String {
    format!("{}|{}", main_artist(artist), plain_name(title))
}

/// Order the catalogue's tracks: its own order of likeness, and how well
/// the tempo matches the deck. Marks the ones the library has.
#[cfg(test)]
pub fn rank(found: Vec<WebTrack>, bpm: Option<f64>, library: &[LibraryTrack]) -> Vec<WebTrack> {
    rank_for(found, bpm, None, library)
}

/// …and, when the deck's key is known, how well the keys go together.
pub fn rank_for(found: Vec<WebTrack>, bpm: Option<f64>, camelot: Option<&str>, library: &[LibraryTrack]) -> Vec<WebTrack> {
    let have: HashMap<String, &str> = library.iter().map(|t| (song_key(&t.artist, &t.title), t.path.as_str())).collect();
    let n = found.len().max(1) as f64;
    let deck_key = camelot.filter(|c| key_match(Some(c), Some(c)).is_some());
    let mut scored: Vec<(f64, WebTrack)> = found
        .into_iter()
        .enumerate()
        .map(|(i, mut t)| {
            t.shift = bpm.zip(t.bpm).and_then(|(r, b)| tempo_shift(r, b)).map(|(s, _)| (s * 10.0).round() / 10.0);
            let tempo = match t.shift {
                Some(s) if s.abs() <= MAX_SHIFT => 1.0 - 0.7 * s.abs() / MAX_SHIFT,
                Some(_) => -0.3,
                None => 0.4,
            };
            t.have = have.get(&song_key(&t.artist, &t.title)).map(|p| p.to_string());
            t.key_match = key_match(deck_key, t.camelot.as_deref());
            t.key_fix = key_fix(deck_key, t.camelot.as_deref());
            let order = 1.0 - i as f64 / n;
            let score = match deck_key {
                Some(_) => {
                    let key = if t.camelot.is_some() { t.key_match.map_or(0.0, KeyMatch::score) } else { 0.35 };
                    0.30 * order + 0.40 * tempo + 0.30 * key
                }
                None => 0.45 * order + 0.55 * tempo,
            };
            t.fit = (score.clamp(0.0, 1.0) * 100.0).round() as u32;
            (score, t)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, t)| t).take(MAX_TRACKS).collect()
}

/// What the catalogue has like a song, in its own order.
#[derive(Debug)]
struct Found {
    /// The artist as the catalogue knows them.
    artist: String,
    tracks: Vec<WebTrack>,
}

/// Tracks like `title` by `artist`, ordered, with their tempo.
#[cfg(test)]
fn similar(agent: &ureq::Agent, artist: &str, title: &str, bpm: Option<f64>, library: &[LibraryTrack]) -> Result<Online, String> {
    let mut found = catalogue(agent, artist, title)?;
    details(agent, &mut found.tracks, MAX_DETAILS);
    Ok(Online { artist: found.artist, tracks: rank(found.tracks, bpm, library) })
}

/// Tracks like `title` by `artist`: the catalogue's radio for the artist,
/// and the best tracks of artists like them.
fn catalogue(agent: &ureq::Agent, artist: &str, title: &str) -> Result<Found, String> {
    // The song itself (the catalogue's search also turns up covers and
    // namesakes: the artist has to match), else the artist.
    let (a, t) = (bare(artist), bare(title));
    let wanted = main_artist(&a);
    let songs = get(agent, &format!("/search?limit=10&q={}", enc(&format!("{a} {t}"))))?;
    let seed = items(&songs).iter().filter_map(web_track).find(|(s, _)| wanted.is_empty() || main_artist(&s.artist) == wanted);
    let (seed_id, artist_id, name) = match seed {
        Some((t, a)) => (Some(t.id), a, t.artist),
        None if !a.is_empty() => {
            let found = get(agent, &format!("/search/artist?limit=5&q={}", enc(&a)))?;
            let list = items(&found);
            let same = list.iter().find(|x| main_artist(&text(x, &["name"])) == wanted);
            let x = same.or(list.first()).ok_or(format!("В каталоге Deezer нет «{artist}»"))?;
            (None, x.get("id").and_then(Value::as_u64).unwrap_or(0), text(x, &["name"]))
        }
        None => return Err(format!("В каталоге Deezer нет «{title}»")),
    };

    let radio = get(agent, &format!("/artist/{artist_id}/radio?limit=50"))?;
    let related = get(agent, &format!("/artist/{artist_id}/related?limit={RELATED}"))?;
    let related: Vec<u64> = items(&related).iter().filter_map(|a| a.get("id")?.as_u64()).collect();
    let tops: Vec<Value> = std::thread::scope(|s| {
        let jobs: Vec<_> = related.iter().map(|id| (id, s.spawn(move || get(agent, &format!("/artist/{id}/top?limit=4"))))).collect();
        jobs.into_iter()
            .filter_map(|(id, j)| match j.join() {
                Ok(Ok(v)) => Some(v),
                Ok(Err(e)) => {
                    log::info!("catalogue: no best tracks of artist {id}: {e}");
                    None
                }
                Err(_) => None,
            })
            .collect()
    });

    // The radio first, then the others' best, each song once.
    let me = main_artist(&name);
    let mut seen = HashSet::new();
    let mut own = 0;
    let mut found = Vec::new();
    for v in items(&radio).iter().chain(tops.iter().flat_map(|t| items(t).iter())) {
        let Some((t, _)) = web_track(v) else { continue };
        if Some(t.id) == seed_id || !seen.insert(song_key(&t.artist, &t.title)) {
            continue;
        }
        if main_artist(&t.artist) == me {
            if own == SAME_ARTIST {
                continue;
            }
            own += 1;
        }
        found.push(t);
        if found.len() == MAX_DETAILS {
            break;
        }
    }

    Ok(Found { artist: name, tracks: found })
}

/// The catalogue's tempo for the first `n` tracks not known yet, a request
/// each, a few at a time.
fn details(agent: &ureq::Agent, tracks: &mut [WebTrack], n: usize) {
    let mut wanted: Vec<&mut WebTrack> = tracks.iter_mut().filter(|t| t.bpm.is_none()).take(n).collect();
    let per = wanted.len().div_ceil(4).max(1);
    std::thread::scope(|s| {
        for part in wanted.chunks_mut(per) {
            s.spawn(move || {
                for t in part.iter_mut() {
                    t.bpm = get(agent, &format!("/track/{}", t.id))
                        .ok()
                        .and_then(|v| v.get("bpm")?.as_f64())
                        .filter(|b| (40.0..250.0).contains(b));
                }
            });
        }
    });
}

/// What the library knows of the songs it has: its copy, and its analysed
/// tempo and key.
fn mark_library(tracks: &mut [WebTrack], library: &[LibraryTrack]) {
    let have: HashMap<String, &LibraryTrack> = library.iter().map(|t| (song_key(&t.artist, &t.title), t)).collect();
    for t in tracks {
        let Some(l) = have.get(&song_key(&t.artist, &t.title)) else { continue };
        t.have = Some(l.path.clone());
        if l.bpm.is_some() {
            t.bpm = l.bpm;
        }
        if l.camelot.is_some() {
            t.key = l.key.clone();
            t.camelot = l.camelot.clone();
        }
    }
}

/// One lookup: made once however many ask at the same time.
struct Slot {
    at: Instant,
    cell: OnceLock<Result<Arc<Found>, String>>,
}

/// Lookups lately made, by song.
pub(crate) struct Answers {
    map: Mutex<HashMap<String, Arc<Slot>>>,
}

impl Answers {
    fn new() -> Answers {
        Answers { map: Mutex::new(HashMap::new()) }
    }

    /// The answer for `key`: kept, or fetched now (once, for everyone who
    /// asks meanwhile). A failure is not kept, so asking again tries again.
    fn get_or_fetch(&self, key: &str, now: Instant, keep: Duration, fetch: impl FnOnce() -> Result<Found, String>) -> Result<Arc<Found>, String> {
        let slot = {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, s| now.saturating_duration_since(s.at) < keep);
            if !map.contains_key(key) && map.len() >= SEEDS {
                if let Some(oldest) = map.iter().min_by_key(|(_, s)| s.at).map(|(k, _)| k.clone()) {
                    map.remove(&oldest);
                }
            }
            map.entry(key.to_string()).or_insert_with(|| Arc::new(Slot { at: now, cell: OnceLock::new() })).clone()
        };
        let res = slot.cell.get_or_init(|| fetch().map(Arc::new)).clone();
        if res.is_err() {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            if map.get(key).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
                map.remove(key);
            }
        }
        res
    }
}

static FOUND: LazyLock<Answers> = LazyLock::new(Answers::new);

/// Tracks like this one from the open catalogue, ordered by likeness and by
/// how well tempo (`bpm`) and key (`camelot`, both as the deck is heard)
/// match. With `previews`, their tempo and key are heard from the
/// catalogue's 30-second previews. A lookup is kept for hours: asking again
/// with another tempo or key only orders it again.
#[tauri::command]
pub async fn suggest_online(
    app: AppHandle,
    artist: String,
    title: String,
    bpm: Option<f64>,
    camelot: Option<String>,
    previews: Option<bool>,
) -> CmdResult<Online> {
    let (artist, title) = (artist.trim().to_string(), title.trim().to_string());
    if artist.is_empty() && title.is_empty() {
        return Err("У трека нет ни артиста, ни названия — искать нечего".into());
    }
    let previews = previews.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<AppState>().db.library().tracks;
        let key = format!("{}|{}", song_key(&artist, &title), previews as u8);
        let found = FOUND.get_or_fetch(&key, Instant::now(), KEEP_FOR, || {
            let agent = agent();
            let mut found = catalogue(&agent, &artist, &title)?;
            mark_library(&mut found.tracks, &library);
            if previews {
                crate::previews::hear(&app, &mut found.tracks, &format!("{artist}|{title}"));
            } else {
                details(&agent, &mut found.tracks, FEW_DETAILS);
            }
            Ok(found)
        })?;
        Ok(Online { artist: found.artist.clone(), tracks: rank_for(found.tracks.clone(), bpm, camelot.as_deref(), &library) })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Open a YouTube or catalogue page, or a network's, in the browser.
#[tauri::command]
pub fn open_link(url: String) -> CmdResult<()> {
    let allowed = ["https://www.youtube.com/", "https://www.deezer.com/"].iter().any(|p| url.starts_with(p)) || crate::neural::is_page(&url);
    if !allowed || url.chars().any(|c| c.is_whitespace() || c == '"') {
        return Err("Эту ссылку открыть нельзя".into());
    }
    #[cfg(target_os = "macos")]
    let res = Command::new("open").arg(&url).spawn();
    #[cfg(target_os = "windows")]
    let res = Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let res = Command::new("xdg-open").arg(&url).spawn();
    let mut child = res.map_err(|e| e.to_string())?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

// ----------------------------------------------------------- downloads --

/// The download tools found, and where downloads go.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tools {
    pub ytdlp: Option<String>,
    pub ffmpeg: Option<String>,
    pub folder: String,
}

/// Folders where installers put programs: the app's own `tools` folder,
/// the PATH, Homebrew, WinGet, Scoop, Deno's. (An app started from the
/// Finder does not get the shell's PATH.)
fn tool_dirs(app: &AppHandle) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(d) = app.path().app_data_dir() {
        dirs.push(d.join("tools"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if cfg!(target_os = "macos") {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"].map(PathBuf::from));
    }
    if let Ok(home) = app.path().home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join("scoop").join("shims"));
        dirs.push(home.join(".deno").join("bin"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
    }
    dirs
}

/// A program, looked for where installers put it.
fn find_tool(app: &AppHandle, name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    tool_dirs(app).into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

fn download_dir(app: &AppHandle, st: &AppState) -> PathBuf {
    if let Some(f) = st.settings.lock().unwrap().online.folder.clone() {
        return PathBuf::from(f);
    }
    let music = app.path().audio_dir().or_else(|_| app.path().home_dir().map(|h| h.join("Music"))).unwrap_or_default();
    music.join("DJ Mode").join("Скачанное")
}

fn tools(app: &AppHandle, st: &AppState) -> Tools {
    let show = |p: Option<PathBuf>| p.map(|p| p.to_string_lossy().into_owned());
    Tools {
        ytdlp: show(find_tool(app, "yt-dlp")),
        ffmpeg: show(find_tool(app, "ffmpeg")),
        folder: download_dir(app, st).to_string_lossy().into_owned(),
    }
}

#[tauri::command]
pub fn download_tools(app: AppHandle, state: State<AppState>) -> Tools {
    tools(&app, &state)
}

/// Put downloads in this folder from now on.
#[tauri::command]
pub fn download_folder(app: AppHandle, state: State<AppState>, path: String) -> CmdResult<Tools> {
    if !Path::new(&path).is_dir() {
        return Err(format!("Нет такой папки: {path}"));
    }
    {
        let mut s = state.settings.lock().unwrap();
        s.online.folder = Some(path);
        crate::settings::save(&state.paths.data, &s);
    }
    Ok(tools(&app, &state))
}

/// "Artist - Title", fit to be a file name anywhere.
pub fn file_name(artist: &str, title: &str) -> String {
    let (artist, title) = (artist.trim(), title.trim());
    let raw = if artist.is_empty() { title.to_string() } else { format!("{artist} - {title}") };
    // '%' would read as part of yt-dlp's name pattern.
    let clean: String = raw.chars().map(|c| if c.is_control() || "/\\:*?\"<>|%".contains(c) { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.trim_matches(|c| c == '.' || c == ' ').chars().take(120).collect();
    if clean.is_empty() {
        return "track".into();
    }
    // Windows keeps these names for devices, whatever the extension.
    let stem = clean.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let numbered = stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && matches!(stem.as_bytes()[3], b'1'..=b'9');
    if numbered || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") { format!("_{clean}") } else { clean }
}

/// The percentage in a yt-dlp progress line ("[download]  42.3% of 3.4MiB").
pub fn progress_of(line: &str) -> Option<f64> {
    let rest = line.trim_start().strip_prefix("[download]")?;
    rest.split_whitespace().next()?.strip_suffix('%')?.parse().ok()
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEvent {
    pub id: String,
    /// "running", "done", "error" or "cancelled".
    pub state: &'static str,
    /// 0–100.
    pub progress: f64,
    pub path: Option<String>,
    pub message: Option<String>,
    /// "Artist — Title", once known.
    pub label: Option<String>,
    /// The deck it is going to (running) or went on (done).
    pub deck: Option<usize>,
    /// "meta", "download", "convert" or "place".
    pub phase: Option<&'static str>,
}

struct Job {
    child: Arc<Mutex<Child>>,
    pid: u32,
    cancelled: Arc<AtomicBool>,
}

static JOBS: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(Default::default);

fn send(app: &AppHandle, e: DownloadEvent) {
    let _ = app.emit("download-progress", e);
}

/// Where a finished download goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Want {
    Library,
    /// Any empty deck.
    Free,
    Deck(usize),
}

impl Want {
    fn of(deck: Option<usize>, anywhere: Option<bool>) -> CmdResult<Want> {
        match (deck, anywhere.unwrap_or(false)) {
            (Some(d), _) if d >= UI_DECKS => Err("Нет такой деки".into()),
            (Some(d), _) => Ok(Want::Deck(d)),
            (None, true) => Ok(Want::Free),
            (None, false) => Ok(Want::Library),
        }
    }

    fn deck(self) -> Option<usize> {
        match self {
            Want::Deck(d) => Some(d),
            _ => None,
        }
    }
}

/// The song a catalogue download is, for its tags.
struct Tags {
    artist: String,
    title: String,
    album: Option<String>,
}

fn label(artist: &str, title: &str) -> String {
    if artist.is_empty() { title.to_string() } else { format!("{artist} — {title}") }
}

/// Download a song of the catalogue from YouTube with yt-dlp (the search
/// skips takes of another length), tag it, add it to the library and, if
/// asked, put it on a deck. Progress comes as "download-progress".
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn download_track(
    app: AppHandle,
    state: State<AppState>,
    id: String,
    artist: String,
    title: String,
    album: Option<String>,
    duration: Option<u32>,
    deck: Option<usize>,
    anywhere: Option<bool>,
) -> CmdResult<()> {
    let (artist, title) = (artist.trim().to_string(), title.trim().to_string());
    if title.is_empty() {
        return Err("Нет названия — искать нечего".into());
    }
    let want = Want::of(deck, anywhere)?;
    let query = if artist.is_empty() { title.clone() } else { format!("{artist} - {title}") };
    let album = album.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
    start(&app, &state, id, Target::Search { query, duration }, want, Some(Tags { artist, title, album }), "youtube.com".into())
}

/// Download the track at a link the user pasted (YouTube, SoundCloud,
/// Bandcamp… whatever yt-dlp takes), tag it from what the site says, add
/// it to the library and put it on a deck if asked. Returns the site.
#[tauri::command]
pub fn download_url(app: AppHandle, state: State<AppState>, id: String, url: String, deck: Option<usize>, anywhere: Option<bool>) -> CmdResult<String> {
    let link = check_link(&url)?;
    let want = Want::of(deck, anywhere)?;
    let host = Url::parse(&link.url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
    start(&app, &state, id, Target::Link(link.url), want, None, host.trim_start_matches("www.").to_string())?;
    Ok(link.site)
}

/// The decks' load counters, to see later whether something else was put
/// on a deck meanwhile.
fn generations(st: &AppState) -> [u64; UI_DECKS] {
    let decks = st.decks.lock().unwrap();
    std::array::from_fn(|d| decks.get(d).map_or(0, |s| s.generation))
}

fn start(app: &AppHandle, st: &AppState, id: String, target: Target, want: Want, tags: Option<Tags>, site: String) -> CmdResult<()> {
    if !job_id_ok(&id) {
        return Err("Неверный номер загрузки".into());
    }
    let ytdlp = find_tool(app, "yt-dlp").ok_or("Для скачивания нужна программа yt-dlp — она не найдена")?;
    let ffmpeg = find_tool(app, "ffmpeg");
    let dir = download_dir(app, st);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Не получилось создать папку {}: {e}", dir.display()))?;
    let search = matches!(target, Target::Search { .. });

    // One lock from the check to the insert: the same id twice starts once.
    let mut jobs = JOBS.lock().unwrap();
    if jobs.contains_key(&id) {
        return Err(if search { "Этот трек уже скачивается" } else { "Эта ссылка уже скачивается" }.into());
    }
    cleanup(&dir, &id);
    let mut cmd = Command::new(&ytdlp);
    cmd.args(ytdlp_args(&target, &dir, &id, ffmpeg.as_deref()));
    // Python's console text in UTF-8 (Windows would use its code page),
    // and the helpers yt-dlp looks for (ffmpeg, deno) on its PATH.
    cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
    if let Ok(path) = std::env::join_paths(tool_dirs(app)) {
        cmd.env("PATH", path);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window.
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group: stopping it stops ffmpeg too.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("yt-dlp не запустился: {e}"))?;
    let pid = child.id();
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return Err("yt-dlp не запустился".into());
    };
    let child = Arc::new(Mutex::new(child));
    let cancelled = Arc::new(AtomicBool::new(false));
    jobs.insert(id.clone(), Job { child: child.clone(), pid, cancelled: cancelled.clone() });
    drop(jobs);

    let gen0 = generations(st);
    let first = tags.as_ref().map(|t| label(&t.artist, &t.title));
    let deck = want.deck();
    send(app, DownloadEvent { id: id.clone(), state: "running", label: first.clone(), deck, phase: Some("meta"), ..Default::default() });
    log::info!("downloading {target:?} with yt-dlp");

    let app = app.clone();
    let ffmpeg = ffmpeg.is_some();
    std::thread::Builder::new()
        .name("download".into())
        .spawn(move || {
            let event = |state, progress, phase| DownloadEvent { id: id.clone(), state, progress, deck, phase, ..Default::default() };
            let named = Mutex::new(first);
            let run = follow_with(
                out,
                err,
                &Hooks {
                    progress: &|p| send(&app, event("running", p, Some("download"))),
                    phase: &|ph| send(&app, event("running", if ph == "convert" { 100.0 } else { 0.0 }, Some(ph))),
                    meta: &|m| {
                        if search {
                            return;
                        }
                        let (a, t) = guess_tags(Some(m), &site);
                        let l = label(&a, &t);
                        *named.lock().unwrap() = Some(l.clone());
                        send(&app, DownloadEvent { label: Some(l), ..event("running", 0.0, Some("download")) });
                    },
                },
            );
            let code = child.lock().unwrap().wait().ok().and_then(|s| s.code());
            JOBS.lock().unwrap().remove(&id);
            let named = named.into_inner().unwrap_or(None);
            let fail = |message: String| {
                log::warn!("download failed: {message}");
                send(&app, DownloadEvent { label: named.clone(), message: Some(message), ..event("error", 0.0, None) });
            };
            if cancelled.load(Relaxed) {
                cleanup(&dir, &id);
                send(&app, event("cancelled", 0.0, None));
                return;
            }
            let prefix = temp_prefix(&id);
            let ours = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix));
            let file = run.printed.clone().filter(ours).or_else(|| run.path.clone().filter(ours)).or_else(|| find_temp(&dir, &id));
            // yt-dlp ends with 101 when the search stopped at the one
            // download it was allowed.
            let done = code == Some(0) || (search && code == Some(101));
            let Some(file) = file.filter(|_| done) else {
                cleanup(&dir, &id);
                return fail(explain(&Outcome { errors: &run.errors, filtered: run.filtered, search, ffmpeg }));
            };
            let ext = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if !link::playable(&ext) {
                return fail(format!(
                    "yt-dlp скачал формат .{ext}, который программа не играет — поставьте ffmpeg или уберите выбор формата из настроек yt-dlp"
                ));
            }
            let (artist, title, album) = match tags {
                Some(t) => (t.artist, t.title, t.album),
                None => {
                    let (a, t) = guess_tags(run.meta.as_ref(), &site);
                    let album = run.meta.as_ref().and_then(|m| m.get("album")?.as_str()).map(str::trim).filter(|a| !a.is_empty());
                    (a, t, album.map(str::to_string))
                }
            };
            let dest = rename_free(&file, &dir, &file_name(&artist, &title), &ext);
            // Tags first: they change the file, and so the analysis'
            // key; and the library must know it before a deck reports on it.
            add_to_library(&app, &dest, &artist, &title, album.as_deref());
            let l = label(&artist, &title);
            send(&app, DownloadEvent { label: Some(l.clone()), ..event("running", 100.0, Some("place")) });
            let placed = place(&app, want, &gen0, &dest);
            let playlist = run.meta.as_ref().and_then(|m| m.get("playlist_count")?.as_u64()).is_some_and(|n| n > 1);
            let message = placed.message.or_else(|| playlist.then(|| "Это был плейлист — скачан только первый трек".to_string()));
            log::info!("downloaded {}", dest.display());
            send(
                &app,
                DownloadEvent {
                    id: id.clone(),
                    state: "done",
                    progress: 100.0,
                    path: Some(dest.to_string_lossy().into_owned()),
                    message,
                    label: Some(l),
                    deck: placed.deck,
                    phase: None,
                },
            );
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// A download's own files in the folder, the finished one first: no
/// fragments, M4A before MP3 before the rest.
fn find_temp(dir: &Path, id: &str) -> Option<PathBuf> {
    let prefix = temp_prefix(id);
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            n.starts_with(&prefix) && !n.ends_with(".part") && !n.ends_with(".ytdl") && !n.contains(".temp.") && !n.contains(".part-Frag") && p.is_file()
        })
        .collect();
    let rank = |p: &PathBuf| match p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("m4a") => 0,
        Some("mp3") => 1,
        _ => 2,
    };
    found.sort_by_key(rank);
    found.into_iter().next()
}

/// Everything a download left in the folder (only its own files: their
/// names start with its id).
fn cleanup(dir: &Path, id: &str) {
    let prefix = temp_prefix(id);
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The download under its song's name ("Artist - Title (2).m4a" when the
/// name is taken); kept as it is if it cannot be renamed.
fn rename_free(file: &Path, dir: &Path, name: &str, ext: &str) -> PathBuf {
    for n in 1..=9 {
        let candidate = if n == 1 { dir.join(format!("{name}.{ext}")) } else { dir.join(format!("{name} ({n}).{ext}")) };
        if candidate.exists() {
            continue;
        }
        return match std::fs::rename(file, &candidate) {
            Ok(()) => candidate,
            Err(e) => {
                log::warn!("could not rename {}: {e}", file.display());
                file.to_path_buf()
            }
        };
    }
    file.to_path_buf()
}

/// The decks something else than the DJ's hand is using.
fn all_reserved(st: &AppState) -> [bool; UI_DECKS] {
    // Each lock alone, none held while another is taken.
    let sandbox = crate::sandbox::deck(st);
    let automix = st.automix.lock().unwrap().automix.on;
    let karaoke = st.karaoke.lock().unwrap().karaoke.now().is_some();
    let schedule = st.schedule.playing_track();
    // Automix, karaoke and the scheduler play on A and B.
    std::array::from_fn(|d| sandbox == Some(d) || (d < 2 && (automix || karaoke || schedule)))
}

/// The deck is taken by Automix, karaoke, the schedule or the sandbox.
pub(crate) fn reserved(st: &AppState, deck: usize) -> bool {
    all_reserved(st).get(deck).copied().unwrap_or(false)
}

/// The decks as they are now, for `deck_for`.
fn decks_now(st: &AppState, gen0: &[u64; UI_DECKS]) -> [DeckNow; UI_DECKS] {
    let snap = st.engine.snapshot();
    let shown = st.remote.shown();
    let reserved = all_reserved(st);
    let gens = generations(st);
    std::array::from_fn(|d| {
        let e = snap.decks.get(d);
        DeckNow {
            shown: d < shown,
            playing: e.is_some_and(|x| x.playing),
            loaded: e.is_some_and(|x| x.loaded),
            reserved: reserved[d],
            touched: gens[d] != gen0[d],
        }
    })
}

struct Placed {
    deck: Option<usize>,
    message: Option<String>,
}

const LETTERS: [&str; UI_DECKS] = ["A", "B", "C", "D"];

/// Why the deck asked for cannot take the download.
fn why_not(d: usize, now: &DeckNow) -> String {
    let x = LETTERS[d];
    if !now.shown {
        format!("Деки {x} сейчас не видно")
    } else if now.playing {
        format!("Дека {x} играет")
    } else if now.reserved {
        format!("Дека {x} занята (Automix, караоке, расписание или Sandbox)")
    } else {
        format!("На деку {x} уже поставили другой трек")
    }
}

/// Put a finished download on a deck, if one may take it: never on one
/// that plays (checked again right before the load: loading stops a deck).
/// Else it stays in the library and is analysed now.
fn place(app: &AppHandle, want: Want, gen0: &[u64; UI_DECKS], path: &Path) -> Placed {
    let st = app.state::<AppState>();
    let p = path.to_string_lossy().into_owned();
    if want == Want::Library {
        crate::analyze::single(app, p);
        return Placed { deck: None, message: None };
    }
    let now = decks_now(&st, gen0);
    let asked = want.deck();
    let why = asked.filter(|w| deck_for(Some(*w), &now) != Some(*w)).map(|w| why_not(w, &now[w]));
    if let Some(d) = deck_for(asked, &now) {
        if !st.engine.snapshot().decks.get(d).is_some_and(|x| x.playing) {
            match crate::commands::start_load(app, d, p.clone()) {
                Ok(()) => return Placed { deck: Some(d), message: why.map(|w| format!("{w} — трек на деке {}", LETTERS[d])) },
                Err(e) => log::warn!("could not load the download on deck {d}: {e}"),
            }
        }
    }
    crate::analyze::single(app, p);
    let message = match why {
        Some(w) => format!("{w} — трек в библиотеке"),
        None => "Свободной деки нет — трек в библиотеке".into(),
    };
    Placed { deck: None, message: Some(message) }
}

/// What yt-dlp said.
struct Run {
    /// The file it wrote (its last line naming a file).
    path: Option<PathBuf>,
    errors: Vec<String>,
    /// What it printed about the video.
    meta: Option<Value>,
    /// The file it said it wrote.
    printed: Option<PathBuf>,
    /// Something did not pass the length / live filter.
    filtered: bool,
}

/// What a download is told while yt-dlp runs.
struct Hooks<'a> {
    progress: &'a (dyn Fn(f64) + Sync),
    phase: &'a (dyn Fn(&'static str) + Sync),
    meta: &'a (dyn Fn(&Value) + Sync),
}

/// Read yt-dlp's output to the end, reporting progress (every percent) as
/// it comes.
#[cfg(all(test, unix))]
fn follow(out: impl Read + Send, err: impl Read + Send, progress: &(dyn Fn(f64) + Sync)) -> Run {
    follow_with(out, err, &Hooks { progress, phase: &|_| {}, meta: &|_| {} })
}

/// …and the phase ("download", "convert") and what it says about the video.
fn follow_with(out: impl Read + Send, err: impl Read + Send, hooks: &Hooks) -> Run {
    let shown = Mutex::new(-1.0f64);
    let filtered = AtomicBool::new(false);
    let converting = AtomicBool::new(false);
    let report = |line: &str| {
        if let Some(p) = progress_of(line) {
            let mut last = shown.lock().unwrap();
            if *last < 0.0 {
                (hooks.phase)("download");
            }
            if p - *last >= 1.0 || (p >= 100.0 && *last < 100.0) {
                *last = p;
                (hooks.progress)(p.min(100.0));
            }
        }
        if line.contains("does not pass filter") {
            filtered.store(true, Relaxed);
        }
        let convert = ["[ExtractAudio]", "[Merger]", "[FixupM4a]"].iter().any(|t| line.starts_with(t));
        if convert && !converting.swap(true, Relaxed) {
            (hooks.phase)("convert");
        }
    };
    std::thread::scope(|s| {
        let report = &report;
        let side = s.spawn(move || {
            let mut errors = Vec::new();
            for line in lines(err) {
                report(&line);
                if let Some(e) = line.strip_prefix("ERROR:") {
                    errors.push(e.trim().to_string());
                }
            }
            errors
        });
        let (mut path, mut meta, mut printed) = (None, None, None);
        for line in lines(out) {
            report(&line);
            if let Some(json) = line.strip_prefix("DJMODE-META ") {
                if let Ok(v) = serde_json::from_str::<Value>(json) {
                    (hooks.meta)(&v);
                    meta = Some(v);
                }
                continue;
            }
            if let Some(json) = line.strip_prefix("DJMODE-PATH ") {
                printed = serde_json::from_str::<String>(json).ok().map(PathBuf::from).filter(|p| p.is_file()).or(printed);
                continue;
            }
            let file = Path::new(line.trim());
            if !line.starts_with('[') && file.is_file() {
                path = Some(file.to_path_buf());
            }
        }
        Run { path, errors: side.join().unwrap_or_default(), meta, printed, filtered: filtered.load(Relaxed) }
    })
}

/// Lines of a pipe, as text (yt-dlp may write a non-UTF-8 byte or two).
fn lines(r: impl Read) -> impl Iterator<Item = String> {
    BufReader::new(r).split(b'\n').map_while(Result::ok).map(|b| String::from_utf8_lossy(&b).trim_end_matches('\r').to_string())
}

/// Tag a download with its song and put it in the library: in the library
/// folder holding it, else in its own folder.
fn add_to_library(app: &AppHandle, path: &Path, artist: &str, title: &str, album: Option<&str>) {
    let st = app.state::<AppState>();
    let edit = TagEdit { title: Some(title.to_string()), artist: Some(artist.to_string()), album: album.map(str::to_string), ..Default::default() };
    if let Err(e) = write_tags(path, &edit) {
        log::warn!("could not tag {}: {e}", path.display());
    }
    let own = path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = st.db.folders().into_iter().find(|f| path.starts_with(f)).unwrap_or(own);
    let tracks = library::read_tracks(&[path.to_path_buf()], &folder, &st.paths.cache, &st.paths.data);
    st.db.import(&Library { folders: vec![folder], tracks });
    let _ = app.emit("library-changed", ());
}

/// Stop a process and everything it started (yt-dlp's own child on
/// Windows, ffmpeg).
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    let res = Command::new("/bin/kill").args(["-TERM", &format!("-{pid}")]).stderr(Stdio::null()).status();
    #[cfg(windows)]
    let res = {
        use std::os::windows::process::CommandExt;
        Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).creation_flags(0x0800_0000).stdout(Stdio::null()).stderr(Stdio::null()).status()
    };
    #[cfg(not(any(unix, windows)))]
    let res: std::io::Result<std::process::ExitStatus> = Err(std::io::ErrorKind::Unsupported.into());
    if let Err(e) = res {
        log::warn!("could not stop process {pid}: {e}");
    }
}

/// Stop a download under way.
#[tauri::command]
pub fn download_cancel(id: String) {
    let job = JOBS.lock().unwrap().get(&id).map(|j| (j.pid, j.child.clone(), j.cancelled.clone()));
    if let Some((pid, child, cancelled)) = job {
        cancelled.store(true, Relaxed);
        kill_tree(pid);
        let _ = child.lock().unwrap().kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web(id: u64, artist: &str, title: &str, bpm: Option<f64>) -> WebTrack {
        WebTrack { id, artist: artist.into(), title: title.into(), bpm, ..Default::default() }
    }

    #[test]
    fn the_catalogue_is_ordered_by_likeness_and_tempo() {
        let found = vec![
            web(1, "Far", "Fast", Some(150.0)),
            web(2, "Near", "Close", Some(125.0)),
            web(3, "Unknown", "Tempo", None),
            web(4, "Kora", "Night Drive (Original Mix)", Some(124.0)),
        ];
        let library = vec![LibraryTrack { path: "/m/nd.mp3".into(), artist: "KORA".into(), title: "Night Drive".into(), ..Default::default() }];
        let out = rank(found, Some(124.0), &library);
        let ids: Vec<u64> = out.iter().map(|t| t.id).collect();
        assert_eq!(ids, [2, 4, 3, 1]);
        assert_eq!(bare("Night Drive (Original Mix) [Remastered]"), "Night Drive");
        assert_eq!(bare("Say \"Hi\""), "Say Hi");
        assert_eq!(out[0].shift, Some(-0.8));
        assert_eq!(out[1].have.as_deref(), Some("/m/nd.mp3"));
        assert_eq!(out[2].shift, None);

        // A track as the catalogue writes it.
        let v: Value = serde_json::from_str(
            r#"{"id":7,"title":"Harbour","duration":201,"link":"https://www.deezer.com/track/7",
                "artist":{"id":9,"name":"Lumen"},"album":{"title":"Coast","cover_small":"https://e/1.jpg"}}"#,
        )
        .unwrap();
        let (t, artist) = web_track(&v).unwrap();
        assert_eq!((t.id, artist, t.duration), (7, 9, 201));
        assert_eq!((t.artist.as_str(), t.title.as_str(), t.album.as_str()), ("Lumen", "Harbour", "Coast"));
        assert_eq!(t.youtube, "https://www.youtube.com/results?search_query=Lumen%20%2D%20Harbour");
    }

    #[test]
    fn a_key_that_fits_lifts_a_track() {
        let mut clash = web(1, "Far", "Clash", Some(124.0));
        clash.camelot = Some("3B".into());
        let mut near = web(2, "Near", "Fits", Some(125.0));
        near.camelot = Some("9A".into());
        let out = rank_for(vec![clash.clone(), near.clone()], Some(124.0), Some("8A"), &[]);
        let ids: Vec<u64> = out.iter().map(|t| t.id).collect();
        assert_eq!(ids, [2, 1], "0.792 beats 0.70");
        assert_eq!((out[0].fit, out[1].fit), (79, 70));
        assert_eq!(out[0].key_match, Some(KeyMatch::Adjacent));
        assert_eq!((out[1].key_match, out[1].key_fix), (None, Some(-1)));
        // No key on the deck: the order as before.
        let plain = rank_for(vec![clash, near], Some(124.0), None, &[]);
        assert_eq!(plain.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(plain[0].key_match, None);
    }

    #[test]
    fn requests_wait_for_the_quota_window() {
        let t0 = Instant::now();
        let mut sent = VecDeque::new();
        for i in 0..QUOTA {
            assert_eq!(admit(&mut sent, t0 + Duration::from_millis(i as u64 * 10)), None);
        }
        let at = t0 + Duration::from_millis(1000);
        assert_eq!(admit(&mut sent, at), Some(Duration::from_millis(4000)), "until the first leaves the window");
        assert_eq!(admit(&mut sent, t0 + WINDOW), None, "the first has left");
        assert_eq!(sent.len(), QUOTA);
    }

    #[test]
    fn answers_are_kept_and_failures_are_not() {
        let answers = Answers::new();
        let t0 = Instant::now();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let fetch = || {
            calls.fetch_add(1, Relaxed);
            Ok(Found { artist: "Lumen".into(), tracks: vec![web(1, "Lumen", "Harbour", None)] })
        };
        let a = answers.get_or_fetch("lumen|harbour|1", t0, KEEP_FOR, fetch).unwrap();
        let b = answers.get_or_fetch("lumen|harbour|1", t0 + Duration::from_secs(60), KEEP_FOR, || panic!("kept")).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(calls.load(Relaxed), 1);
        assert!(answers.get_or_fetch("x", t0, KEEP_FOR, || Err("нет связи".into())).is_err());
        assert_eq!(answers.get_or_fetch("x", t0, KEEP_FOR, fetch).unwrap().artist, "Lumen", "a failure is asked again");
        answers.get_or_fetch("lumen|harbour|1", t0 + KEEP_FOR, KEEP_FOR, fetch).unwrap();
        assert_eq!(calls.load(Relaxed), 3, "old answers are asked again");
        // Many at once: one fetch.
        let fresh = Answers::new();
        let n = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    fresh
                        .get_or_fetch("same", t0, KEEP_FOR, || {
                            n.fetch_add(1, Relaxed);
                            std::thread::sleep(Duration::from_millis(50));
                            Ok(Found { artist: "A".into(), tracks: vec![] })
                        })
                        .unwrap();
                });
            }
        });
        assert_eq!(n.load(Relaxed), 1);
        // At most SEEDS songs: the oldest goes.
        let many = Answers::new();
        for i in 0..=SEEDS {
            many.get_or_fetch(&format!("s{i}"), t0 + Duration::from_secs(i as u64), KEEP_FOR, || Ok(Found { artist: String::new(), tracks: vec![] })).unwrap();
        }
        let map = many.map.lock().unwrap();
        assert_eq!(map.len(), SEEDS);
        assert!(!map.contains_key("s0") && map.contains_key(&format!("s{SEEDS}")));
    }

    /// Asks the real catalogue: `cargo test -- --ignored catalogue`.
    #[test]
    #[ignore]
    fn catalogue_answers() {
        let found = similar(&agent(), "Daft Punk", "One More Time (Radio Edit)", Some(123.0), &[]).unwrap();
        assert_eq!(found.artist, "Daft Punk");
        assert!(found.tracks.len() >= 10, "{found:?}");
        assert!(found.tracks.iter().filter(|t| t.artist == "Daft Punk").count() <= SAME_ARTIST);
        for t in &found.tracks {
            println!("{:>6} {:>6} {} — {}", format!("{:?}", t.bpm), format!("{:?}", t.shift), t.artist, t.title);
        }
    }

    /// A stand-in for yt-dlp: progress on both pipes, the file at the end.
    #[cfg(unix)]
    #[test]
    fn a_download_is_followed_to_its_file() {
        let dir = std::env::temp_dir().join(format!("djmode-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Lumen - Coastline.m4a");
        let script = format!(
            "echo '[youtube] abc: Downloading webpage'; \
             for p in 0.5 12.0 12.4 57.9 100; do echo \"[download]  $p% of 3.10MiB\" >&2; done; \
             echo 'ERROR: nothing wrong, just a line' >&2; \
             printf 'x' > '{0}'; echo '{0}'",
            file.display()
        );
        let mut child = Command::new("sh").args(["-c", &script]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let seen = Mutex::new(Vec::new());
        let run = follow(child.stdout.take().unwrap(), child.stderr.take().unwrap(), &|p| seen.lock().unwrap().push(p));
        assert!(child.wait().unwrap().success());
        assert_eq!(run.path.as_deref(), Some(file.as_path()));
        assert_eq!(run.errors, ["nothing wrong, just a line"]);
        assert_eq!(*seen.lock().unwrap(), [0.5, 12.0, 57.9, 100.0], "every percent, not every line");

        // A failed download: the error, no file.
        let mut child = Command::new("sh")
            .args(["-c", "echo 'ERROR: [youtube] Video unavailable' >&2; exit 1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let run = follow(child.stdout.take().unwrap(), child.stderr.take().unwrap(), &|_| {});
        assert!(!child.wait().unwrap().success());
        assert!(run.path.is_none());
        assert_eq!(run.errors, ["[youtube] Video unavailable"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The lines this app asks yt-dlp for: metadata and the file as
    /// ASCII-escaped JSON, the stages, the filter.
    #[cfg(unix)]
    #[test]
    fn yt_dlp_prints_are_read() {
        let dir = std::env::temp_dir().join(format!("djmode-dl2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("djmode-77.m4a");
        // "Ночь" as yt-dlp's JSON writes it: \u escapes, ASCII only.
        let script = format!(
            "echo 'DJMODE-META {{\"title\": \"Kora - \\u041d\\u043e\\u0447\\u044c (Official Video)\", \"duration\": 201}}'; \
             echo '[download]  50.0% of 3.10MiB' >&2; echo '[ExtractAudio] Destination: x' >&2; \
             echo '[download] Video does not pass filter (!is_live), skipping' >&2; \
             printf 'x' > '{0}'; echo 'DJMODE-PATH \"{0}\"'; echo 'DJMODE-PATH \"/nowhere/at/all.m4a\"'",
            file.display()
        );
        let mut child = Command::new("sh").args(["-c", &script]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let (phases, metas) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        let run = follow_with(
            child.stdout.take().unwrap(),
            child.stderr.take().unwrap(),
            &Hooks {
                progress: &|_| {},
                phase: &|p| phases.lock().unwrap().push(p),
                meta: &|m| metas.lock().unwrap().push(guess_tags(Some(m), "youtube.com")),
            },
        );
        assert!(child.wait().unwrap().success());
        assert_eq!(run.printed.as_deref(), Some(file.as_path()), "a printed path that is no file is passed over");
        assert!(run.path.is_none(), "the JSON lines are not taken for plain paths");
        assert!(run.filtered);
        assert_eq!(*phases.lock().unwrap(), ["download", "convert"]);
        assert_eq!(*metas.lock().unwrap(), [("Kora".to_string(), "Ночь".to_string())]);
        assert_eq!(run.meta.as_ref().and_then(|m| m.get("duration")?.as_u64()), Some(201));

        // Its own files are found and cleaned up; nothing else is touched.
        std::fs::write(dir.join("djmode-77.webm.part"), "x").unwrap();
        std::fs::write(dir.join("djmode-77.mp3"), "x").unwrap();
        std::fs::write(dir.join("djmode-770.m4a"), "x").unwrap();
        std::fs::write(dir.join("Kora - Ночь.m4a"), "x").unwrap();
        assert_eq!(find_temp(&dir, "77").as_deref(), Some(file.as_path()), "M4A first, never a fragment");
        let moved = rename_free(&file, &dir, "Kora - Ночь", "m4a");
        assert_eq!(moved, dir.join("Kora - Ночь (2).m4a"), "a taken name gets a number");
        cleanup(&dir, "77");
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["Kora - Ночь (2).m4a", "Kora - Ночь.m4a", "djmode-770.m4a"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Stopping a download stops what yt-dlp started too (ffmpeg): else
    /// the pipes stay open and nothing ends.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_download_stops_the_whole_tree() {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("sh")
            .args(["-c", "sleep 30 & sleep 30"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let (out, err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            kill_tree(pid);
        });
        let run = follow(out, err, &|_| {});
        let _ = child.wait();
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        assert!(run.path.is_none());
    }

    #[test]
    fn downloads_get_safe_names_and_progress_is_read() {
        assert_eq!(file_name("", "con"), "_con");
        assert_eq!(file_name("", "COM1.mix"), "_COM1.mix");
        assert_eq!(file_name("", "Console"), "Console");
        assert_eq!(file_name("", "COM0"), "COM0");
        assert_eq!(file_name("AC/DC", "Back: In *Black*?"), "AC DC - Back In Black");
        assert_eq!(file_name("", " ...Intro. "), "Intro");
        assert_eq!(file_name("Kora", "100% Night"), "Kora - 100 Night");
        assert_eq!(file_name("", "///"), "track");
        assert_eq!(progress_of("[download]  42.3% of    3.45MiB at  1.21MiB/s ETA 00:02"), Some(42.3));
        assert_eq!(progress_of("[download] 100% of 3.45MiB in 00:00:02"), Some(100.0));
        assert_eq!(progress_of("[download] Destination: /x/a.m4a"), None);
        assert_eq!(progress_of("[youtube] abc: Downloading webpage"), None);
    }
}
