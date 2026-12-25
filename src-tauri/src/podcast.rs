//! The podcast: recordings of mixes as episodes, in a folder the user puts
//! on a host of his own. The folder holds all of it, so it can be moved:
//! podcast.json (the truth), cover.jpg, the episodes' sound, and what is made
//! from these: feed.xml and the chapters. Nothing here goes to the network.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dj_engine::decode::{self, DecodeError};
use dj_engine::encode::{self, Format, MixWriter, Quality};
use dj_engine::meta;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager};
use url::Url;

use crate::commands::{decode_error, CmdResult};
use crate::recorder::{self, Entry};
use crate::{settings, AppState};

const BOOK: &str = "podcast.json";
const FEED: &str = "feed.xml";
const COVER: &str = "cover.jpg";
const VERSION: u32 = 1;
/// What directories take of an episode's description, bytes.
const MAX_DESCRIPTION: usize = 4000;
/// The sides a cover may have, by the rules of the directories.
const COVER_SIDE: std::ops::RangeInclusive<u32> = 1400..=3000;
const MAX_COVER_BYTES: usize = 20 << 20;
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodcastSettings {
    /// Where the podcast lives; `None`: Music/DJ Mode/Подкаст.
    pub folder: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Show {
    pub title: String,
    pub author: String,
    pub description: String,
    pub language: String,
    /// Where the folder will be on the web, with a slash at the end.
    pub address: String,
    pub explicit: bool,
    /// There is a cover.jpg (as the folder says, whatever is written).
    pub cover: bool,
}

impl Default for Show {
    fn default() -> Self {
        Show { title: String::new(), author: String::new(), description: String::new(), language: "ru".into(), address: String::new(), explicit: false, cover: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    /// Made once, never changed: players know an episode by it.
    pub guid: String,
    pub number: u32,
    pub title: String,
    pub description: String,
    /// The tracks go into the description and the chapters.
    pub tracklist: bool,
    /// When it was added (RFC 3339).
    pub date: String,
    pub secs: f64,
    /// Of the file as it is on disk now; 0: it is gone.
    pub bytes: u64,
    /// In the podcast's folder: `episodes/003-2026-12-24.mp3`.
    pub file: String,
    pub tracks: Vec<Entry>,
}

/// podcast.json.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Book {
    version: u32,
    #[serde(default)]
    show: Show,
    #[serde(default)]
    episodes: Vec<Episode>,
}

impl Default for Book {
    fn default() -> Self {
        Book { version: VERSION, show: Show::default(), episodes: Vec::new() }
    }
}

impl Book {
    fn next_number(&self) -> u32 {
        self.episodes.iter().map(|e| e.number).max().unwrap_or(0).saturating_add(1)
    }

    /// Newest first.
    fn sorted(&self) -> Vec<Episode> {
        let mut list = self.episodes.clone();
        list.sort_by_key(|e| std::cmp::Reverse((e.date.parse::<Timestamp>().ok(), e.number)));
        list
    }
}

/// What the user writes about an episode.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EpisodeText {
    pub number: u32,
    pub title: String,
    pub description: String,
    pub tracklist: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewEpisode {
    /// The recording.
    pub path: String,
    #[serde(flatten)]
    pub text: EpisodeText,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub path: String,
    pub number: u32,
    pub title: String,
    pub secs: f64,
    pub tracks: Vec<Entry>,
    /// It is made into MP3; otherwise copied as it is.
    pub convert: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PodcastView {
    pub show: Show,
    pub folder: String,
    /// Newest first.
    pub episodes: Vec<Episode>,
    /// The feed's address, once there is a feed.
    pub feed: Option<String>,
    /// What it still needs: "title", "cover", "address".
    pub missing: Vec<&'static str>,
    /// Why the folder cannot be used, if it cannot.
    pub problem: Option<String>,
}

/// Part of the app's state.
#[derive(Default)]
pub struct Podcast {
    /// Held while podcast.json is read, changed and written back.
    book: Mutex<()>,
    /// The episode being added: set it to stop.
    adding: Mutex<Option<Arc<AtomicBool>>>,
}

/// One episode at a time: lets the next one in when dropped.
struct Turn<'a>(&'a Podcast, Arc<AtomicBool>);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.0.adding.lock().unwrap() = None;
    }
}

impl Podcast {
    pub fn adding(&self) -> bool {
        self.adding.lock().unwrap().is_some()
    }

    fn turn(&self) -> CmdResult<Turn<'_>> {
        let mut adding = self.adding.lock().unwrap();
        if adding.is_some() {
            return Err("Другой выпуск ещё добавляется — дождитесь конца".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        *adding = Some(stop.clone());
        Ok(Turn(self, stop))
    }
}

// -------------------------------------------------------------- words --

/// One line, without control characters, not longer than `max`.
fn line(s: &str, max: usize) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    s.trim().chars().take(max).collect::<String>().trim_end().to_string()
}

fn lines(s: &str, max: usize) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let s: String = s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).take(max).collect();
    s.trim().to_string()
}

/// The folder's address as the feed needs it. A link to the feed itself
/// will do as well.
fn address(s: &str) -> CmdResult<String> {
    let s = s.trim();
    let bad = || format!("Адрес «{s}» не подходит: нужен адрес папки, например https://example.com/podcast/");
    let full = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let mut u = Url::parse(&full).map_err(|_| bad())?;
    let plain = matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()) && u.username().is_empty() && u.password().is_none();
    if !plain || u.query().is_some() || u.fragment().is_some() {
        return Err(bad());
    }
    let path = u.path().strip_suffix(FEED).filter(|p| p.ends_with('/')).unwrap_or(u.path()).to_string();
    u.set_path(&if path.ends_with('/') { path } else { format!("{path}/") });
    Ok(u.to_string())
}

/// `ru`, `en-US`.
fn language(s: &str) -> CmdResult<String> {
    let s = s.trim();
    let mut parts = s.split('-');
    let first = parts.next().is_some_and(|p| matches!(p.len(), 2 | 3) && p.bytes().all(|b| b.is_ascii_alphabetic()));
    if first && parts.all(|p| matches!(p.len(), 2..=8) && p.bytes().all(|b| b.is_ascii_alphanumeric())) {
        Ok(s.to_string())
    } else {
        Err(format!("Язык «{s}» не подходит: нужен код вроде ru или en"))
    }
}

impl Show {
    fn cleaned(&self) -> CmdResult<Show> {
        Ok(Show {
            title: line(&self.title, 200),
            author: line(&self.author, 200),
            description: lines(&self.description, 10_000),
            language: if self.language.trim().is_empty() { Show::default().language } else { language(&self.language)? },
            address: if self.address.trim().is_empty() { String::new() } else { address(&self.address)? },
            explicit: self.explicit,
            cover: self.cover,
        })
    }

    /// What the feed cannot do without.
    fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.title.trim().is_empty() {
            out.push("title");
        }
        if !self.cover {
            out.push("cover");
        }
        if self.address.trim().is_empty() || address(&self.address).is_err() {
            out.push("address");
        }
        out
    }
}

impl EpisodeText {
    /// Fit to be kept: `others` are the numbers taken.
    fn cleaned(&self, others: &[u32]) -> CmdResult<EpisodeText> {
        let title = line(&self.title, 200);
        if title.is_empty() {
            return Err("Введите название выпуска".into());
        }
        if self.number == 0 {
            return Err("Номер выпуска — от 1".into());
        }
        if others.contains(&self.number) {
            return Err(format!("Выпуск с номером {} уже есть", self.number));
        }
        Ok(EpisodeText { title, description: lines(&self.description, 10_000), ..self.clone() })
    }
}

// --------------------------------------------------------------- feed --

/// Text for XML, in an element or in quotes. What XML cannot hold at all is
/// dropped.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' | '\t' => out.push(c),
            '\u{fffe}' | '\u{ffff}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A file's address under the podcast's: `/` stays, the rest that is not
/// plain is encoded.
fn link(base: &str, file: &str) -> String {
    const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'/').remove(b'-').remove(b'_').remove(b'.');
    format!("{base}{}", utf8_percent_encode(file, KEEP))
}

/// Whole lines, as many as fit; then an ellipsis.
fn cut(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let room = limit - "\n…".len();
    let mut end = 0;
    for l in text.split_inclusive('\n') {
        if end + l.trim_end_matches('\n').len() > room {
            break;
        }
        end += l.len();
    }
    let kept = text[..end].trim_end();
    if !kept.is_empty() {
        return format!("{kept}\n…");
    }
    // The first line alone is too long.
    let end = (0..=room).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    format!("{}…", text[..end].trim_end())
}

impl Episode {
    fn listed(&self) -> &[Entry] {
        if self.tracklist { &self.tracks } else { &[] }
    }

    /// The user's words, then the tracks with their times.
    fn notes(&self) -> String {
        let tracks: Vec<String> = self.listed().iter().map(|t| format!("{} {}", t.clock(), t.name()).trim_end().to_string()).collect();
        let parts = [self.description.trim().to_string(), tracks.join("\n")];
        cut(&parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n"), MAX_DESCRIPTION)
    }

    fn stem(&self) -> String {
        Path::new(&self.file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn chapters_file(&self) -> String {
        format!("chapters/{}.json", self.stem())
    }

    /// Podcasting 2.0 chapters; the first one starts with the sound.
    fn chapters(&self) -> Option<String> {
        let list: Vec<serde_json::Value> = self
            .listed()
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let at = if i == 0 { 0.0 } else { (t.secs.max(0.0) * 100.0).round() / 100.0 };
                let name = t.name();
                serde_json::json!({ "startTime": at, "title": if name.is_empty() { "Без названия" } else { &name } })
            })
            .collect();
        (!list.is_empty()).then(|| serde_json::json!({ "version": "1.2.0", "chapters": list }).to_string())
    }

    fn mime(&self) -> &'static str {
        if self.file.to_ascii_lowercase().ends_with(".m4a") { "audio/x-m4a" } else { "audio/mpeg" }
    }
}

/// feed.xml, if there is all it needs. Episodes whose file is gone are left
/// out.
fn feed(book: &Book) -> Option<String> {
    let show = &book.show;
    if !show.missing().is_empty() {
        return None;
    }
    let base = address(&show.address).ok()?;
    let el = |pad: &str, name: &str, text: &str| format!("{pad}<{name}>{}</{name}>\n", esc(text));
    let explicit = if show.explicit { "true" } else { "false" };
    let mut x = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" xmlns:itunes=\"http://www.itunes.com/dtds/podcast-1.0.dtd\" \
         xmlns:podcast=\"https://podcastindex.org/namespace/1.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\">\n  <channel>\n",
    );
    x += &el("    ", "title", &show.title);
    // (A channel must have a description.)
    x += &el("    ", "description", if show.description.trim().is_empty() { &show.title } else { &show.description });
    x += &el("    ", "link", &base);
    x += &el("    ", "language", &show.language);
    if !show.author.trim().is_empty() {
        x += &el("    ", "itunes:author", &show.author);
    }
    x += "    <itunes:category text=\"Music\"/>\n";
    x += &el("    ", "itunes:explicit", explicit);
    x += &format!("    <itunes:image href=\"{}\"/>\n", esc(&link(&base, COVER)));
    x += &format!("    <atom:link href=\"{}\" rel=\"self\" type=\"application/rss+xml\"/>\n", esc(&link(&base, FEED)));
    for e in book.sorted().iter().filter(|e| e.bytes > 0) {
        let date = e.date.parse::<Timestamp>().ok().and_then(|t| jiff::fmt::rfc2822::to_string(&t.to_zoned_datetime(TimeZone::UTC)).ok());
        x += "    <item>\n";
        x += &el("      ", "title", &e.title);
        x += &el("      ", "itunes:episode", &e.number.max(1).to_string());
        x += &el("      ", "itunes:episodeType", "full");
        x += &format!("      <guid isPermaLink=\"false\">{}</guid>\n", esc(&e.guid));
        if let Some(d) = date {
            x += &el("      ", "pubDate", &d);
        }
        let notes = e.notes();
        if !notes.is_empty() {
            x += &el("      ", "description", &notes);
        }
        x += &el("      ", "itunes:duration", &format!("{}", e.secs.max(0.0).round() as u64));
        x += &el("      ", "itunes:explicit", explicit);
        x += &format!("      <enclosure url=\"{}\" length=\"{}\" type=\"{}\"/>\n", esc(&link(&base, &e.file)), e.bytes, e.mime());
        if e.chapters().is_some() {
            x += &format!("      <podcast:chapters url=\"{}\" type=\"application/json+chapters\"/>\n", esc(&link(&base, &e.chapters_file())));
        }
        x += "    </item>\n";
    }
    x += "  </channel>\n</rss>\n";
    Some(x)
}

// ------------------------------------------------------------- folder --

fn unavailable(e: impl std::fmt::Display) -> String {
    format!("Папка подкаста недоступна: {e}")
}

/// A file being written beside its place: gone, unless it gets there.
struct Part {
    path: PathBuf,
    placed: bool,
}

impl Part {
    fn new(path: PathBuf) -> Part {
        Part { path, placed: false }
    }

    fn place(mut self, to: &Path) -> io::Result<()> {
        fs::rename(&self.path, to)?;
        self.placed = true;
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Write the files that changed: all of them beside first, then each into
/// its place, so that a full disk changes nothing.
fn put(files: Vec<(PathBuf, Vec<u8>)>) -> io::Result<()> {
    place(beside(files)?)
}

fn place(parts: Vec<(Part, PathBuf)>) -> io::Result<()> {
    parts.into_iter().try_for_each(|(part, to)| part.place(&to))
}

/// The files that changed, written each beside its place.
fn beside(files: Vec<(PathBuf, Vec<u8>)>) -> io::Result<Vec<(Part, PathBuf)>> {
    let mut parts = Vec::new();
    for (to, bytes) in files {
        if fs::read(&to).is_ok_and(|old| old == bytes) {
            continue;
        }
        let (Some(dir), Some(name)) = (to.parent(), to.file_name()) else { continue };
        fs::create_dir_all(dir)?;
        let part = Part::new(dir.join(format!(".{}.part", name.to_string_lossy())));
        fs::write(&part.path, bytes)?;
        parts.push((part, to));
    }
    Ok(parts)
}

/// Sound inside the folder, by a name that leads nowhere else: podcast.json
/// may come from anywhere, and removing an episode deletes the file.
fn is_own(file: &str) -> bool {
    file.strip_prefix("episodes/").is_some_and(|n| {
        let ext = n.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        !n.starts_with('.') && n.chars().all(|c| c.is_alphanumeric() || "-_. ()".contains(c)) && matches!(ext.as_deref(), Some("mp3" | "m4a"))
    })
}

/// What the folder holds; an empty podcast where there is none yet.
fn load(dir: &Path) -> CmdResult<Book> {
    let bytes = match fs::read(dir.join(BOOK)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut book = Book::default();
            measure(dir, &mut book);
            return Ok(book);
        }
        Err(e) => return Err(unavailable(e)),
    };
    let damaged = |why: String| {
        log::warn!("podcast: {}: {why}", dir.join(BOOK).display());
        "Файл podcast.json повреждён — исправьте или уберите его".to_string()
    };
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| damaged(e.to_string()))?;
    if value["version"].as_u64().is_some_and(|v| v > VERSION as u64) {
        return Err("Этот подкаст сделан в более новой версии DJ Mode — обновите программу".into());
    }
    let mut book: Book = serde_json::from_value(value).map_err(|e| damaged(e.to_string()))?;
    let (mut guids, mut files) = (HashSet::new(), HashSet::new());
    for e in &book.episodes {
        if e.guid.is_empty() || !guids.insert(&e.guid) || !files.insert(&e.file) || !is_own(&e.file) || e.date.parse::<Timestamp>().is_err() {
            return Err(damaged(format!("episode {} «{}», {:?}", e.number, e.title, e.file)));
        }
    }
    measure(dir, &mut book);
    Ok(book)
}

/// What only the disk knows.
fn measure(dir: &Path, book: &mut Book) {
    let size = |file: &str| fs::metadata(dir.join(file)).ok().filter(|m| m.is_file()).map_or(0, |m| m.len());
    book.show.cover = size(COVER) > 0;
    for e in &mut book.episodes {
        e.bytes = size(&e.file);
    }
}

/// The feed and the chapters, from what the book says now.
fn refresh(dir: &Path, book: &Book) -> io::Result<()> {
    let (files, stale) = made_of(dir, book);
    put(files)?;
    clear(stale);
    Ok(())
}

/// Keep the book. Once podcast.json is in its place the change is made,
/// whatever comes of the rest: an error here means that nothing changed. A
/// feed that did not get into its place is made again by the next `look`.
fn save(dir: &Path, book: &mut Book) -> io::Result<()> {
    measure(dir, book);
    let json = serde_json::to_vec_pretty(&book)?;
    let (files, stale) = made_of(dir, book);
    let rest = beside(files)?;
    put(vec![(dir.join(BOOK), json)])?;
    match place(rest) {
        Ok(()) => clear(stale),
        Err(e) => log::warn!("podcast: the feed in {} is behind: {e}", dir.display()),
    }
    Ok(())
}

fn clear(stale: Vec<PathBuf>) {
    for path in stale {
        let _ = fs::remove_file(path);
    }
}

/// What is made of the book: the files with their text, and those there must
/// not be.
fn made_of(dir: &Path, book: &Book) -> (Vec<(PathBuf, Vec<u8>)>, Vec<PathBuf>) {
    let (mut files, mut stale) = (Vec::new(), Vec::new());
    for e in &book.episodes {
        let to = dir.join(e.chapters_file());
        match e.chapters() {
            Some(text) => files.push((to, text.into_bytes())),
            None => stale.push(to),
        }
    }
    // The feed last: it names the others.
    match feed(book) {
        Some(text) => files.push((dir.join(FEED), text.into_bytes())),
        None => stale.push(dir.join(FEED)),
    }
    (files, stale)
}

fn view(dir: &Path, book: &Book) -> PodcastView {
    let missing = book.show.missing();
    let feed = address(&book.show.address).ok().filter(|_| missing.is_empty() && dir.join(FEED).is_file()).map(|a| link(&a, FEED));
    PodcastView { show: book.show.clone(), folder: dir.to_string_lossy().into_owned(), episodes: book.sorted(), feed, missing, problem: None }
}

/// What a crash left half-written.
fn sweep(dir: &Path) {
    for sub in ["", "episodes", "chapters"] {
        for f in fs::read_dir(dir.join(sub)).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && (name.ends_with(".part") || name.ends_with(".part.mp3") || name.ends_with(".part.m4a")) {
                let _ = fs::remove_file(f.path());
            }
        }
    }
}

/// A folder the podcast may live in: one that has a podcast, or an empty
/// one. (All of it goes to the web: nothing else should be in there.)
fn usable(dir: &Path) -> CmdResult<()> {
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(format!("Нет такой папки: {}", dir.display()));
    }
    if dir.join(BOOK).exists() {
        return load(dir).map(|_| ());
    }
    let nothing = [".DS_Store", ".localized", "Thumbs.db", "desktop.ini"];
    let other = fs::read_dir(dir).map_err(unavailable)?.flatten().any(|f| !nothing.contains(&f.file_name().to_string_lossy().as_ref()));
    if other {
        return Err("В этой папке уже лежат другие файлы. Выберите пустую папку или папку с подкастом".into());
    }
    Ok(())
}

// ----------------------------------------------------------- episodes --

/// A recording the page names: a sound file, and not one of the podcast's.
fn source(dir: &Path, path: &str) -> CmdResult<PathBuf> {
    let p = PathBuf::from(path);
    if !p.is_absolute() || !p.is_file() {
        return Err("Файла записи нет на месте".into());
    }
    if !decode::is_audio_file(&p) {
        return Err("Это не звуковой файл".into());
    }
    let real = p.canonicalize().map_err(|e| format!("Запись не открывается: {e}"))?;
    if dir.canonicalize().is_ok_and(|d| real.starts_with(d)) {
        return Err("Этот файл уже лежит в папке подкаста".into());
    }
    Ok(p)
}

/// The extension to keep, when the file goes in as it is.
fn as_is(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    ["mp3", "m4a"].into_iter().find(|e| *e == ext)
}

/// The tracks of the .cue sheet beside a recording that fit into it.
fn tracks_beside(path: &Path, secs: f64) -> Vec<Entry> {
    let cue = path.with_extension("cue");
    let small = fs::metadata(&cue).is_ok_and(|m| m.is_file() && m.len() < 1 << 20);
    let text = small.then(|| fs::read_to_string(&cue).ok()).flatten();
    let mut tracks = text.and_then(|t| recorder::parse_cue(&t)).unwrap_or_default();
    tracks.retain(|t| secs <= 0.0 || t.secs < secs);
    tracks.sort_by(|a, b| a.secs.total_cmp(&b.secs));
    tracks
}

fn draft(dir: &Path, path: &str) -> CmdResult<Draft> {
    let p = source(dir, path)?;
    let secs = meta::read_meta(&p).duration;
    Ok(Draft {
        path: path.to_string(),
        number: load(dir)?.next_number(),
        title: p.file_stem().map(|s| line(&s.to_string_lossy(), 200)).unwrap_or_default(),
        secs,
        tracks: tracks_beside(&p, secs),
        convert: as_is(&p).is_none(),
    })
}

/// The recording as an MP3 at `to`; its length.
fn to_mp3(from: &Path, to: &Path, cancelled: &dyn Fn() -> bool, progress: &mut dyn FnMut(f64)) -> Result<f64, DecodeError> {
    let expected = meta::read_meta(from).duration;
    let mut out: Option<Box<dyn MixWriter>> = None;
    let mut secs = 0.0;
    let stated = decode::stream_file(from, cancelled, &mut |rate, samples| {
        if out.is_none() {
            out = Some(encode::create_with(to, Format::Mp3, 16, Quality::Mid, rate)?);
        }
        if let Some(w) = &mut out {
            w.write(samples)?;
        }
        secs += samples.len() as f64 / 2.0 / rate as f64;
        if expected > 0.0 {
            progress((secs / expected).min(1.0));
        }
        Ok(())
    })?;
    if let Some(w) = out {
        w.finish()?;
    }
    // A file cut short (a copy that broke off) decodes without an error.
    if let Some(expected) = stated.filter(|s| s - secs > (s * 0.02).max(5.0)) {
        let clock = |secs: f64| Entry { secs, artist: String::new(), title: String::new() }.clock();
        return Err(io::Error::other(format!("запись обрывается на {} из {}", clock(secs), clock(expected))).into());
    }
    Ok(secs)
}

/// The recording as it is, at `to`; its length.
fn copy(from: &Path, to: &Path, cancelled: &dyn Fn() -> bool) -> Result<f64, DecodeError> {
    let mut secs = meta::read_meta(from).duration;
    if secs <= 0.0 {
        // No length in the file, or no sound in it.
        decode::stream_file(from, cancelled, &mut |rate, samples| {
            secs += samples.len() as f64 / 2.0 / rate as f64;
            Ok(())
        })?;
    }
    fs::copy(from, to)?;
    if cancelled() {
        return Err(DecodeError::Cancelled);
    }
    Ok(secs)
}

/// A name nothing in the folder has: `003-2026-12-24`, then `…-2`.
fn free_stem(dir: &Path, book: &Book, number: u32, day: &str) -> String {
    let base = format!("{number:03}-{day}");
    let taken = |stem: &str| {
        book.episodes.iter().any(|e| e.stem().eq_ignore_ascii_case(stem))
            || ["mp3", "m4a"].iter().any(|x| dir.join(format!("episodes/{stem}.{x}")).exists())
            || dir.join(format!("chapters/{stem}.json")).exists()
    };
    if !taken(&base) {
        return base;
    }
    (2..).map(|i| format!("{base}-{i}")).find(|s| !taken(s)).unwrap_or(base)
}

/// Put a recording into the podcast. It is made beside, without holding up
/// anything else, and only a whole file gets a name and a place in the feed.
fn add(pod: &Podcast, dir: &Path, new: &NewEpisode, now: Timestamp, cancelled: &dyn Fn() -> bool, progress: &mut dyn FnMut(f64)) -> CmdResult<Book> {
    let from = source(dir, &new.path)?;
    let numbers = |b: &Book| b.episodes.iter().map(|e| e.number).collect::<Vec<_>>();
    let text = {
        let _book = pod.book.lock().unwrap();
        new.text.cleaned(&numbers(&load(dir)?))?
    };
    let ext = as_is(&from).unwrap_or("mp3");
    if as_is(&from).is_none() && !Format::Mp3.available() {
        return Err("Эта система не пишет MP3 — возьмите запись в MP3 или M4A".into());
    }
    let guid = crate::remote::new_key()?;
    fs::create_dir_all(dir.join("episodes")).map_err(unavailable)?;
    // (The extension stays last: the encoder of Windows goes by it.)
    let part = Part::new(dir.join(format!("episodes/.{guid}.part.{ext}")));
    let made = if as_is(&from).is_some() { copy(&from, &part.path, cancelled) } else { to_mp3(&from, &part.path, cancelled, progress) };
    let secs = made.map_err(|e| match e {
        DecodeError::Cancelled => "Выпуск не добавлен: остановлено".to_string(),
        DecodeError::Io(e) => format!("Выпуск не записался: {e}"),
        e => format!("Запись не читается: {}", decode_error(&e)),
    })?;
    let tracks = tracks_beside(&from, secs);

    let _book = pod.book.lock().unwrap();
    // As it is now: it may have changed while the sound was made.
    let mut book = load(dir)?;
    // Somebody took the number meanwhile: the work is not thrown away.
    let number = if numbers(&book).contains(&text.number) { book.next_number() } else { text.number };
    let day = now.to_zoned_datetime(TimeZone::system()).date().to_string();
    let file = format!("episodes/{}.{ext}", free_stem(dir, &book, number, &day));
    part.place(&dir.join(&file)).map_err(|e| format!("Выпуск не записался: {e}"))?;
    let date = Timestamp::from_second(now.as_second()).unwrap_or(now).to_string();
    let EpisodeText { title, description, tracklist, .. } = text;
    book.episodes.push(Episode { guid, number, title, description, tracklist, date, secs, bytes: 0, file: file.clone(), tracks });
    if let Err(e) = save(dir, &mut book) {
        let _ = fs::remove_file(dir.join(&file));
        return Err(format!("Выпуск не записался: {e}"));
    }
    Ok(book)
}

fn edit(dir: &Path, guid: &str, text: &EpisodeText) -> CmdResult<Book> {
    let mut book = load(dir)?;
    let others: Vec<u32> = book.episodes.iter().filter(|e| e.guid != guid).map(|e| e.number).collect();
    let e = book.episodes.iter_mut().find(|e| e.guid == guid).ok_or("Такого выпуска уже нет")?;
    // An old book may have the number twice: that is no reason to refuse
    // another title.
    let text = text.cleaned(if text.number == e.number { &[] } else { &others })?;
    // (The file keeps its name: players have its address.)
    (e.number, e.title, e.description, e.tracklist) = (text.number, text.title, text.description, text.tracklist);
    save(dir, &mut book).map_err(unavailable)?;
    Ok(book)
}

fn remove(dir: &Path, guid: &str) -> CmdResult<Book> {
    let mut book = load(dir)?;
    let at = book.episodes.iter().position(|e| e.guid == guid).ok_or("Такого выпуска уже нет")?;
    let gone = book.episodes.remove(at);
    // Out of the feed first, then off the disk.
    save(dir, &mut book).map_err(unavailable)?;
    for file in [gone.file.clone(), gone.chapters_file()] {
        match fs::remove_file(dir.join(&file)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => log::warn!("podcast: {file} stays: {e}"),
            _ => {}
        }
    }
    Ok(book)
}

/// Width and height of a JPEG, from the header of its picture.
fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let word = |at: usize| Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]) as usize);
    if word(0)? != 0xFFD8 {
        return None;
    }
    let mut at = 2;
    while *b.get(at)? == 0xFF {
        match *b.get(at + 1)? {
            0xFF => at += 1,
            0xC4 | 0xC8 | 0xCC => at += 2 + word(at + 2)?,
            0xC0..=0xCF => return Some((word(at + 7)? as u32, word(at + 5)? as u32)),
            0xD8..=0xDA => return None,
            _ => at += 2 + word(at + 2)?.max(2),
        }
    }
    None
}

fn set_cover(dir: &Path, jpeg: Vec<u8>) -> CmdResult<Book> {
    let fits = jpeg.len() <= MAX_COVER_BYTES && jpeg.ends_with(&[0xFF, 0xD9]) && jpeg_size(&jpeg).is_some_and(|(w, h)| w == h && COVER_SIDE.contains(&w));
    if !fits {
        return Err("Обложка не подходит: нужен квадратный JPEG от 1400 до 3000 точек".into());
    }
    let mut book = load(dir)?;
    put(vec![(dir.join(COVER), jpeg)]).map_err(unavailable)?;
    save(dir, &mut book).map_err(unavailable)?;
    Ok(book)
}

// ----------------------------------------------------------- commands --

/// The podcast's folder. One the user chose must be there; the usual one is
/// made when something is first put into it.
fn folder(app: &AppHandle) -> CmdResult<PathBuf> {
    let own = app.state::<AppState>().settings.lock().unwrap().podcast.folder.clone();
    match own.filter(|f| !f.is_empty()).map(PathBuf::from) {
        Some(dir) if !dir.is_dir() => Err(unavailable(format!("{} нет на месте", dir.display()))),
        Some(dir) => Ok(dir),
        None => Ok(recorder::default_folder(app)?.join("Подкаст")),
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// Change the podcast in its folder; how it looks then.
async fn change(app: AppHandle, f: impl FnOnce(&Path) -> CmdResult<Book> + Send + 'static) -> CmdResult<PodcastView> {
    blocking(move || {
        let dir = folder(&app)?;
        let st = app.state::<AppState>();
        let _book = st.podcast.book.lock().unwrap();
        f(&dir).map(|book| view(&dir, &book))
    })
    .await
}

/// The podcast as it is on disk; a folder that cannot be used says why.
fn look(app: &AppHandle) -> PodcastView {
    let st = app.state::<AppState>();
    let _book = st.podcast.book.lock().unwrap();
    let open = || -> CmdResult<PodcastView> {
        let dir = folder(app)?;
        let book = load(&dir)?;
        if dir.join(BOOK).exists() {
            // Files changed by hand, or a feed that could not be written.
            refresh(&dir, &book).map_err(unavailable)?;
        }
        Ok(view(&dir, &book))
    };
    open().unwrap_or_else(|problem| {
        let own = st.settings.lock().unwrap().podcast.folder.clone();
        let folder = own.unwrap_or_else(|| folder(app).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default());
        PodcastView { show: Show::default(), folder, episodes: Vec::new(), feed: None, missing: Vec::new(), problem: Some(problem) }
    })
}

#[tauri::command]
pub async fn podcast_get(app: AppHandle) -> CmdResult<PodcastView> {
    blocking(move || Ok(look(&app))).await
}

/// `folder`: the podcast is there from now on (empty: the usual place);
/// what is in the folder stays as it is. `show`: about the podcast.
#[tauri::command]
pub async fn podcast_set(app: AppHandle, show: Option<Show>, folder: Option<String>) -> CmdResult<PodcastView> {
    let show = show.map(|s| s.cleaned()).transpose()?;
    if let Some(f) = folder {
        let app = app.clone();
        blocking(move || {
            let st = app.state::<AppState>();
            if st.podcast.adding() {
                return Err("Дождитесь, пока добавится выпуск".into());
            }
            if !f.is_empty() {
                usable(Path::new(&f))?;
            }
            let mut s = st.settings.lock().unwrap();
            s.podcast.folder = Some(f).filter(|f| !f.is_empty());
            settings::save(&st.paths.data, &s);
            Ok(())
        })
        .await?;
    }
    match show {
        Some(show) => {
            change(app, move |dir| {
                let mut book = load(dir)?;
                book.show = show;
                fs::create_dir_all(dir).and_then(|_| save(dir, &mut book)).map_err(unavailable)?;
                Ok(book)
            })
            .await
        }
        None => podcast_get(app).await,
    }
}

/// The cover, as a JPEG the page made.
#[tauri::command]
pub async fn podcast_cover(app: AppHandle, request: Request<'_>) -> CmdResult<PodcastView> {
    let jpeg = match request.body() {
        InvokeBody::Raw(b) => b.clone(),
        // (How bytes come where the web view cannot send them as they are.)
        InvokeBody::Json(v) => serde_json::from_value(v.clone()).map_err(|_| "Обложка не дошла")?,
    };
    change(app, move |dir| set_cover(dir, jpeg)).await
}

#[tauri::command]
pub async fn podcast_cover_image(app: AppHandle) -> CmdResult<Response> {
    blocking(move || fs::read(folder(&app)?.join(COVER)).map(Response::new).map_err(|_| "Обложки нет".into())).await
}

fn not_recording(app: &AppHandle, path: &str) -> CmdResult<()> {
    let (st, path) = (app.state::<AppState>(), Path::new(path));
    let writes = st.recorder.lock().unwrap().as_ref().is_some_and(|s| s.writes(path));
    if writes || st.video_out.writes(path) { Err("Сначала остановите запись".into()) } else { Ok(()) }
}

#[tauri::command]
pub async fn podcast_draft(app: AppHandle, path: String) -> CmdResult<Draft> {
    blocking(move || {
        not_recording(&app, &path)?;
        draft(&folder(&app)?, &path)
    })
    .await
}

/// Add an episode. On the way `podcast-progress` (0…1); at the end, however
/// it went, `podcast-changed`.
#[tauri::command]
pub async fn podcast_add(app: AppHandle, episode: NewEpisode) -> CmdResult<PodcastView> {
    blocking(move || {
        let st = app.state::<AppState>();
        let added = {
            let turn = st.podcast.turn()?;
            let dir = folder(&app)?;
            not_recording(&app, &episode.path)?;
            {
                let _book = st.podcast.book.lock().unwrap();
                sweep(&dir);
            }
            let _ = app.emit("podcast-progress", 0.0);
            let mut last = Instant::now();
            let mut progress = |p: f64| {
                if last.elapsed() >= PROGRESS_EVERY {
                    last = Instant::now();
                    let _ = app.emit("podcast-progress", p);
                }
            };
            add(&st.podcast, &dir, &episode, Timestamp::now(), &|| turn.1.load(Relaxed), &mut progress).map(|book| view(&dir, &book))
        };
        match &added {
            Ok(v) => log::info!("podcast: {} episodes in {}", v.episodes.len(), v.folder),
            Err(e) => log::warn!("podcast: {e}"),
        }
        let _ = app.emit("podcast-changed", added.clone().unwrap_or_else(|_| look(&app)));
        added
    })
    .await
}

/// Stop the episode being added, if any.
#[tauri::command]
pub fn podcast_cancel(state: tauri::State<AppState>) {
    if let Some(stop) = &*state.podcast.adding.lock().unwrap() {
        stop.store(true, Relaxed);
    }
}

#[tauri::command]
pub async fn podcast_edit(app: AppHandle, guid: String, episode: EpisodeText) -> CmdResult<PodcastView> {
    change(app, move |dir| edit(dir, &guid, &episode)).await
}

/// Take an episode out and delete its file from the podcast's folder (the
/// recording it was made from stays).
#[tauri::command]
pub async fn podcast_remove(app: AppHandle, guid: String) -> CmdResult<PodcastView> {
    change(app, move |dir| remove(dir, &guid)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::events::Event;
    use quick_xml::name::ResolveResult;
    use quick_xml::{NsReader, XmlVersion};

    const ITUNES: &str = "http://www.itunes.com/dtds/podcast-1.0.dtd";
    const PODCAST: &str = "https://podcastindex.org/namespace/1.0";
    const ATOM: &str = "http://www.w3.org/2005/Atom";
    /// All that could break a feed, or what is made from it.
    const HOSTILE: &str = "a & b &amp; <b>\"x\"</b> 'y' ]]> <!-- --> </title><item> ../..\\ %2F 🎧 Ё\u{202e}";

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-podcast-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(dir.join("Подкаст")).unwrap();
        dir
    }

    /// A tone of `secs` in `dir`, with a .cue sheet when it has tracks.
    fn recording(dir: &Path, name: &str, format: Format, secs: f64, tracks: &[(f64, &str, &str)]) -> String {
        let path = dir.join(name);
        let mut w = encode::create_with(&path, format, 16, Quality::Mid, 44100).unwrap();
        let sound: Vec<f32> = (0..(secs * 44100.0) as usize).flat_map(|i| [(i as f32 * 0.05).sin() * 0.3; 2]).collect();
        w.write(&sound).unwrap();
        w.finish().unwrap();
        if !tracks.is_empty() {
            fs::write(path.with_extension("cue"), recorder::cue_sheet("x", &[(name.into(), 0.0)], &entries(tracks))).unwrap();
        }
        path.to_string_lossy().into_owned()
    }

    fn entries(tracks: &[(f64, &str, &str)]) -> Vec<Entry> {
        tracks.iter().map(|(secs, a, t)| Entry { secs: *secs, artist: a.to_string(), title: t.to_string() }).collect()
    }

    fn new(path: &str, number: u32, title: &str) -> NewEpisode {
        NewEpisode { path: path.into(), text: EpisodeText { number, title: title.into(), description: String::new(), tracklist: true } }
    }

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn put_in(pod: &Podcast, dir: &Path, e: &NewEpisode, now: &str) -> CmdResult<Book> {
        add(pod, dir, e, at(now), &|| false, &mut |_| {})
    }

    /// The headers of a JPEG this size, and its end.
    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xC4, 0, 3, 9, 0xFF, 0xC0, 0, 17, 8];
        b.extend(h.to_be_bytes());
        b.extend(w.to_be_bytes());
        b.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xDA, 0, 2, 0xFF, 0xD9]);
        b
    }

    /// A show the feed can be made of.
    fn show(dir: &Path) {
        set_cover(dir, jpeg(1400, 1400)).unwrap();
        let mut book = load(dir).unwrap();
        book.show = Show { title: "Ночь".into(), address: "https://example.com/podcast/".into(), ..Show::default() };
        save(dir, &mut book).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        out.sort();
        out
    }

    /// An element as a reader of the feed sees it.
    #[derive(Debug, Default)]
    struct Node {
        ns: String,
        name: String,
        attrs: Vec<(String, String)>,
        text: String,
        kids: Vec<Node>,
    }

    impl Node {
        fn all<'a>(&'a self, ns: &'a str, name: &'a str) -> impl Iterator<Item = &'a Node> {
            self.kids.iter().filter(move |k| k.ns == ns && k.name == name)
        }

        /// The only one.
        fn one(&self, ns: &str, name: &str) -> &Node {
            let found: Vec<_> = self.kids.iter().filter(|k| k.ns == ns && k.name == name).collect();
            assert_eq!(found.len(), 1, "{ns} {name} in {}", self.name);
            found[0]
        }

        fn attr(&self, name: &str) -> &str {
            &self.attrs.iter().find(|a| a.0 == name).unwrap_or_else(|| panic!("{name} of {}", self.name)).1
        }
    }

    fn parse(xml: &str) -> Node {
        let mut r = NsReader::from_str(xml);
        let mut open = vec![Node::default()];
        loop {
            let (ns, ev) = r.read_resolved_event().unwrap();
            let ns = match ns {
                ResolveResult::Bound(n) => n.0.to_string(),
                ResolveResult::Unbound => String::new(),
                ResolveResult::Unknown(p) => panic!("the prefix {p} is not declared"),
            };
            match ev {
                Event::Start(ref e) | Event::Empty(ref e) => {
                    let attrs = e.attributes().map(|a| a.unwrap()).map(|a| (a.key.as_ref().to_string(), a.normalized_value(XmlVersion::Implicit1_0).unwrap().into_owned())).collect();
                    let node = Node { ns, name: e.local_name().as_ref().to_string(), attrs, ..Node::default() };
                    match ev {
                        Event::Empty(_) => open.last_mut().unwrap().kids.push(node),
                        _ => open.push(node),
                    }
                }
                Event::End(_) => {
                    let node = open.pop().unwrap();
                    open.last_mut().unwrap().kids.push(node);
                }
                Event::Text(t) => open.last_mut().unwrap().text += &t.xml10_content(),
                Event::GeneralRef(e) => {
                    let c = match e.xml10_content().as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => panic!("&{other};"),
                    };
                    open.last_mut().unwrap().text.push(c);
                }
                Event::Eof => break,
                Event::Decl(_) => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!((open.len(), open[0].kids.len()), (1, 1), "one element, closed");
        open.remove(0).kids.remove(0)
    }

    #[test]
    fn the_feed_is_read_back_whatever_is_in_it() {
        let nasty = format!("{HOSTILE}\u{0}\u{8}\u{b}\u{1f}\u{7f}\u{85}\u{fffe}\u{ffff}");
        let episode = |guid: &str, number, date: &str, file: &str, tracklist| Episode {
            guid: guid.into(),
            number,
            title: nasty.clone(),
            description: format!("{nasty}\nвторая строка"),
            tracklist,
            date: date.into(),
            secs: 3725.6,
            bytes: 12345,
            file: file.into(),
            tracks: entries(&[(12.0, &nasty, "Two"), (185.04, "", &nasty)]),
        };
        let book = Book {
            version: 1,
            show: Show { title: nasty.clone(), author: nasty.clone(), description: nasty.clone(), language: "ru".into(), address: "https://пример.рф/мой подкаст/feed.xml".into(), explicit: true, cover: true },
            episodes: vec![
                episode("g&1", 1, "2026-12-24T18:30:00Z", "episodes/001-2026-12-24.mp3", true),
                episode("g2", 2, "2026-12-25T18:30:00Z", "episodes/Моя (2).m4a", false),
                Episode { bytes: 0, ..episode("g3", 3, "2026-12-26T18:30:00Z", "episodes/gone.mp3", true) },
            ],
        };
        let rss = parse(&feed(&book).unwrap());
        assert_eq!((rss.ns.as_str(), rss.name.as_str(), rss.attr("version")), ("", "rss", "2.0"));
        assert_eq!(rss.kids.len(), 1);
        let ch = rss.one("", "channel");
        let base = "https://xn--e1afmkfd.xn--p1ai/%D0%BC%D0%BE%D0%B9%20%D0%BF%D0%BE%D0%B4%D0%BA%D0%B0%D1%81%D1%82/";
        for (ns, name) in [("", "title"), ("", "description"), (ITUNES, "author")] {
            assert_eq!(ch.one(ns, name).text, HOSTILE, "{name}");
        }
        assert_eq!(ch.one("", "link").text, base);
        assert_eq!(ch.one("", "language").text, "ru");
        assert_eq!(ch.one(ITUNES, "category").attr("text"), "Music");
        assert_eq!(ch.one(ITUNES, "explicit").text, "true");
        assert_eq!(ch.one(ITUNES, "image").attr("href"), format!("{base}cover.jpg"));
        let own = ch.one(ATOM, "link");
        assert_eq!((own.attr("rel"), own.attr("href"), own.attr("type")), ("self", format!("{base}feed.xml").as_str(), "application/rss+xml"));

        // Newest first; the one whose file is gone is not offered.
        let items: Vec<&Node> = ch.all("", "item").collect();
        assert_eq!(items.iter().map(|i| i.one("", "guid").text.as_str()).collect::<Vec<_>>(), ["g2", "g&1"]);
        for (item, e) in items.iter().zip([&book.episodes[1], &book.episodes[0]]) {
            assert_eq!(item.one("", "title").text, HOSTILE);
            assert_eq!(item.one(ITUNES, "episode").text, e.number.to_string());
            assert_eq!(item.one(ITUNES, "episodeType").text, "full");
            assert_eq!(item.one("", "guid").attr("isPermaLink"), "false");
            assert_eq!(item.one(ITUNES, "duration").text, "3726");
            assert_eq!(item.one(ITUNES, "explicit").text, "true");
            let date = jiff::fmt::rfc2822::parse(&item.one("", "pubDate").text).unwrap();
            assert_eq!(date.timestamp(), at(&e.date));
            assert_eq!(item.one("", "enclosure").attr("length"), "12345");
        }
        let (m4a, mp3) = (items[0], items[1]);
        assert_eq!(mp3.one("", "pubDate").text, "Thu, 24 Dec 2026 18:30:00 +0000");
        assert_eq!((mp3.one("", "enclosure").attr("url"), mp3.one("", "enclosure").attr("type")), (format!("{base}episodes/001-2026-12-24.mp3").as_str(), "audio/mpeg"));
        assert_eq!(m4a.one("", "enclosure").attr("url"), format!("{base}episodes/%D0%9C%D0%BE%D1%8F%20%282%29.m4a"));
        assert_eq!(m4a.one("", "enclosure").attr("type"), "audio/x-m4a");
        assert_eq!(mp3.one("", "description").text, format!("{HOSTILE}\nвторая строка\n\n0:00:12 {HOSTILE} — Two\n0:03:05 {HOSTILE}"));
        let chapters = mp3.one(PODCAST, "chapters");
        assert_eq!((chapters.attr("url"), chapters.attr("type")), (format!("{base}chapters/001-2026-12-24.json").as_str(), "application/json+chapters"));
        // Without the tracklist the tracks are nowhere.
        assert_eq!(m4a.one("", "description").text, format!("{HOSTILE}\nвторая строка"));
        assert_eq!(m4a.all(PODCAST, "chapters").count(), 0);
        assert!(book.episodes[1].chapters().is_none());
    }

    #[test]
    fn a_feed_needs_a_title_a_cover_and_an_address() {
        let whole = Book { show: Show { title: "Ночь".into(), address: "https://example.com/p/".into(), cover: true, ..Show::default() }, ..Book::default() };
        // Nothing said about it: the title stands in, a channel must have one.
        let ch = parse(&feed(&whole).unwrap());
        assert_eq!(ch.one("", "channel").one("", "description").text, "Ночь");
        assert_eq!(ch.one("", "channel").all(ITUNES, "author").count(), 0);
        for (what, f) in [
            ("title", (|s| s.title = " ".into()) as fn(&mut Show)),
            ("cover", |s| s.cover = false),
            ("address", |s| s.address = String::new()),
            ("address", |s| s.address = "javascript:alert(1)".into()),
        ] {
            let mut b = whole.clone();
            f(&mut b.show);
            assert_eq!((b.show.missing(), feed(&b)), (vec![what], None));
        }
    }

    #[test]
    fn addresses() {
        for (typed, want) in [
            ("https://example.com/podcast/", "https://example.com/podcast/"),
            (" https://example.com/podcast ", "https://example.com/podcast/"),
            ("http://example.com", "http://example.com/"),
            ("example.com/a/feed.xml", "https://example.com/a/"),
            ("https://example.com/myfeed.xml", "https://example.com/myfeed.xml/"),
            ("https://example.com:8443/a b/", "https://example.com:8443/a%20b/"),
        ] {
            assert_eq!(address(typed).as_deref(), Ok(want), "{typed}");
            assert_eq!(address(want).as_deref(), Ok(want), "{want}: as it was");
        }
        for bad in ["", "ftp://example.com/", "file:///etc/", "javascript:alert(1)", "https://me:secret@example.com/", "https://example.com/?a=1", "https://example.com/#x", "https://", "два слова"] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert!(["ru", "en-US", "zh-Hans"].iter().all(|l| language(l).is_ok()));
        assert!(["", "русский", "e", "ru-", "ru\"><x"].iter().all(|l| language(l).is_err()));
    }

    #[test]
    fn a_long_description_is_cut_by_lines() {
        assert_eq!(cut("one\ntwo", 7), "one\ntwo");
        assert_eq!(cut("one\ntwo\nthree", 12), "one\ntwo\n…");
        let e = Episode { description: "Привет".into(), tracklist: true, tracks: (0..200).map(|i| Entry { secs: i as f64 * 60.0, artist: "Артист".into(), title: format!("Трек {i}") }).collect(), ..Episode::default() };
        let notes = e.notes();
        assert!(notes.len() <= MAX_DESCRIPTION && notes.len() > MAX_DESCRIPTION - 60, "{}", notes.len());
        assert!(notes.starts_with("Привет\n\n0:00:00 Артист — Трек 0\n0:01:00 Артист — Трек 1\n"));
        assert!(notes.ends_with("\n…"));
        let last = notes.lines().rev().nth(1).unwrap();
        assert!(e.tracks.iter().any(|t| last == format!("{} {}", t.clock(), t.name())), "a whole line: {last}");
        // One line longer than all there is room for, of letters of two bytes.
        for lead in ["", "a"] {
            let long = Episode { description: format!("{lead}{}", "ж".repeat(5000)), ..Episode::default() }.notes();
            assert!(long.len() <= MAX_DESCRIPTION && long.len() > MAX_DESCRIPTION - 8 && long.ends_with("ж…"), "{}", long.len());
        }
    }

    #[test]
    fn recordings_become_episodes() {
        let root = folder("add");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        let wav = recording(&root, "DJ Mode 2026-12-24.wav", Format::Wav, 3.0, &[(0.5, "Ann", "One"), (1.5, "", "Two"), (900.0, "", "Past the end")]);
        let mp3 = recording(&root, "mix.mp3", Format::Mp3, 2.0, &[]);

        let d = draft(&dir, &wav).unwrap();
        assert_eq!((d.number, d.title.as_str(), d.convert), (1, "DJ Mode 2026-12-24", true));
        assert!((d.secs - 3.0).abs() < 0.01);
        assert_eq!(d.tracks.iter().map(|t| (t.clock(), t.name())).collect::<Vec<_>>(), [("0:00:00".to_string(), "Ann — One".to_string()), ("0:00:01".into(), "Two".into())]);
        assert!((d.tracks[1].secs - 1.5).abs() < 0.01, "{}", d.tracks[1].secs);
        assert!(!draft(&dir, &mp3).unwrap().convert);

        let mut seen = Vec::new();
        add(&pod, &dir, &new(&wav, 1, " Первый\n"), at("2026-12-24T12:00:00Z"), &|| false, &mut |p| seen.push(p)).unwrap();
        assert!(seen.len() > 5 && seen.windows(2).all(|w| w[0] <= w[1]) && seen.iter().all(|p| (0.0..=1.0).contains(p)));
        let book = put_in(&pod, &dir, &new(&mp3, 2, "Второй"), "2026-12-24T13:00:00Z").unwrap();
        assert_eq!(book, load(&dir).unwrap(), "what is returned is what is kept");
        let (one, two) = (&book.episodes[0], &book.episodes[1]);
        assert_eq!((one.title.as_str(), one.date.as_str()), ("Первый", "2026-12-24T12:00:00Z"));
        assert!(one.file.starts_with("episodes/001-2026-12-2") && one.file.ends_with(".mp3"), "{}", one.file);
        assert_ne!(one.guid, two.guid);
        assert_eq!(fs::read(dir.join(&two.file)).unwrap(), fs::read(&mp3).unwrap(), "copied as it is");
        let sound = decode::decode_file(&dir.join(&one.file)).unwrap();
        assert!((sound.duration() - 3.0).abs() < 0.1 && (one.secs - 3.0).abs() < 0.01, "{} s", sound.duration());
        // 192 kbit/s, about.
        assert!((60_000..90_000).contains(&one.bytes), "{} bytes", one.bytes);
        assert_eq!(draft(&dir, &wav).unwrap().number, 3);

        // The feed on disk, against the files.
        let read = || parse(&fs::read_to_string(dir.join(FEED)).unwrap());
        let rss = read();
        let items: Vec<&Node> = rss.kids[0].all("", "item").collect();
        assert_eq!(items.iter().map(|i| i.one("", "title").text.as_str()).collect::<Vec<_>>(), ["Второй", "Первый"]);
        for i in &items {
            let e = i.one("", "enclosure");
            let file = e.attr("url").strip_prefix("https://example.com/podcast/").unwrap();
            assert_eq!(e.attr("length"), fs::metadata(dir.join(file)).unwrap().len().to_string());
        }
        let file = items[1].one(PODCAST, "chapters").attr("url").strip_prefix("https://example.com/podcast/").unwrap().to_string();
        let chapters: serde_json::Value = serde_json::from_slice(&fs::read(dir.join(&file)).unwrap()).unwrap();
        assert_eq!(chapters, serde_json::json!({ "version": "1.2.0", "chapters": [{ "startTime": 0.0, "title": "Ann — One" }, { "startTime": chapters["chapters"][1]["startTime"], "title": "Two" }] }));
        let v = view(&dir, &book);
        assert_eq!((v.feed.as_deref(), v.missing.len()), (Some("https://example.com/podcast/feed.xml"), 0));

        // Changed: the file and its address stay, the chapters go.
        let text = EpisodeText { number: 7, title: "Седьмой".into(), description: "Слова".into(), tracklist: false };
        let after = edit(&dir, &one.guid, &text).unwrap();
        let e = after.episodes.iter().find(|e| e.guid == one.guid).unwrap();
        assert_eq!((e.number, e.title.as_str(), &e.file, &e.date), (7, "Седьмой", &one.file, &one.date));
        assert!(!dir.join(&file).exists());
        assert!(read().kids[0].all("", "item").all(|i| i.all(PODCAST, "chapters").count() == 0));
        assert!(edit(&dir, &one.guid, &EpisodeText { number: 2, ..text.clone() }).unwrap_err().contains("уже есть"));
        assert!(edit(&dir, &one.guid, &EpisodeText { title: " \n".into(), ..text.clone() }).is_err());
        assert!(edit(&dir, &one.guid, &EpisodeText { number: 0, ..text.clone() }).is_err());
        assert!(edit(&dir, "nobody", &text).is_err());
        assert_eq!(load(&dir).unwrap(), after, "refused: nothing changed");

        // Removed: the podcast's file goes, the recording stays.
        let left = remove(&dir, &two.guid).unwrap();
        assert_eq!(left.episodes.len(), 1);
        assert!(!dir.join(&two.file).exists() && Path::new(&mp3).exists());
        assert_eq!(read().kids[0].all("", "item").count(), 1);
        assert!(remove(&dir, &two.guid).is_err());
        assert_eq!(names(&dir.join("episodes")).len(), 1);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_episode_cut_off_is_not_in_the_feed() {
        let root = folder("cut");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        let wav = recording(&root, "mix.wav", Format::Wav, 4.0, &[]);
        let mp3 = recording(&root, "mix.mp3", Format::Mp3, 2.0, &[]);
        let before = (fs::read(dir.join(BOOK)).unwrap(), fs::read(dir.join(FEED)).unwrap());
        let same = |what: &str| {
            assert_eq!((fs::read(dir.join(BOOK)).unwrap(), fs::read(dir.join(FEED)).unwrap()), before, "{what}");
            assert_eq!(names(&dir.join("episodes")), [""; 0], "{what}");
        };
        // Stopped in the middle, when some of the MP3 is there.
        let half = std::cell::Cell::new(false);
        let e = add(&pod, &dir, &new(&wav, 1, "x"), at("2026-12-24T12:00:00Z"), &|| half.get(), &mut |p| {
            assert_eq!(names(&dir.join("episodes")).len(), 1, "being made");
            half.set(p > 0.4);
        });
        assert!(half.get() && e.unwrap_err().contains("остановлено"));
        same("stopped");
        assert!(add(&pod, &dir, &new(&mp3, 1, "x"), at("2026-12-24T12:00:00Z"), &|| true, &mut |_| {}).is_err());
        same("a copy stopped");
        // No sound in it.
        for (name, bytes) in [("text.mp3", &b"hello"[..]), ("text.wav", b"hello")] {
            fs::write(root.join(name), bytes).unwrap();
            assert!(put_in(&pod, &dir, &new(&root.join(name).to_string_lossy(), 1, "x"), "2026-12-24T12:00:00Z").unwrap_err().contains("не читается"), "{name}");
            same(name);
        }
        // podcast.json cannot be written (its place beside is taken).
        fs::create_dir(dir.join(".podcast.json.part")).unwrap();
        assert!(put_in(&pod, &dir, &new(&wav, 1, "x"), "2026-12-24T12:00:00Z").is_err());
        fs::remove_dir(dir.join(".podcast.json.part")).unwrap();
        same("no room");
        // The program died on the way: the next time cleans up.
        fs::write(dir.join("episodes/.0123.part.mp3"), "half").unwrap();
        fs::write(dir.join(".feed.xml.part"), "half").unwrap();
        assert!(!feed(&load(&dir).unwrap()).unwrap().contains("part"));
        sweep(&dir);
        same("swept");
        assert_eq!(names(&dir), ["cover.jpg", "episodes", "feed.xml", "podcast.json"]);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_recording_cut_short_is_not_an_episode() {
        let root = folder("short");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        for (name, format) in [("mix.wav", Format::Wav), ("mix.flac", Format::Flac)] {
            // A copy that broke off: the file still says how long it was.
            let whole = recording(&root, name, format, 30.0, &[]);
            let bytes = fs::read(&whole).unwrap();
            fs::write(&whole, &bytes[..bytes.len() * 2 / 5]).unwrap();
            let e = put_in(&pod, &dir, &new(&whole, 1, "x"), "2026-12-24T12:00:00Z").unwrap_err();
            assert!(e.contains("обрывается на 0:00:1") && e.contains("из 0:00:30"), "{name}: {e}");
            assert!(load(&dir).unwrap().episodes.is_empty() && names(&dir.join("episodes")).is_empty(), "{name}");
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn podcast_json_decides_and_the_feed_catches_up() {
        let root = folder("behind");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        let mp3 = recording(&root, "mix.mp3", Format::Mp3, 2.0, &[(0.0, "", "One")]);
        // Nothing can take the feed's place.
        let block = || {
            fs::remove_file(dir.join(FEED)).unwrap();
            fs::create_dir_all(dir.join(FEED).join("x")).unwrap();
        };
        let unblock = |episodes: usize| {
            fs::remove_dir_all(dir.join(FEED)).unwrap();
            refresh(&dir, &load(&dir).unwrap()).unwrap();
            let rss = parse(&fs::read_to_string(dir.join(FEED)).unwrap());
            assert_eq!(rss.kids[0].all("", "item").count(), episodes);
            assert!(names(&dir).iter().all(|n| !n.ends_with(".part")));
        };
        block();
        let book = put_in(&pod, &dir, &new(&mp3, 1, "x"), "2026-12-24T12:00:00Z").unwrap();
        assert_eq!(load(&dir).unwrap(), book);
        assert!(dir.join(&book.episodes[0].file).is_file(), "an episode that is in has its sound");
        unblock(1);

        block();
        assert!(remove(&dir, &book.episodes[0].guid).unwrap().episodes.is_empty());
        assert!(names(&dir.join("episodes")).is_empty() && names(&dir.join("chapters")).is_empty(), "nothing is left of it");
        unblock(0);

        // podcast.json itself has no way in: nothing happened.
        let before = fs::read(dir.join(FEED)).unwrap();
        fs::rename(dir.join(BOOK), root.join("kept")).unwrap();
        fs::create_dir_all(dir.join(BOOK).join("x")).unwrap();
        let mut book = Book { show: Show { title: "Другое".into(), address: "https://example.com/".into(), ..Show::default() }, ..Book::default() };
        assert!(save(&dir, &mut book).is_err());
        assert_eq!(fs::read(dir.join(FEED)).unwrap(), before);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_length_nobody_knows_is_no_reason_to_refuse() {
        // Recorded into a pipe, a WAV cannot say how long it came out.
        let root = folder("piped");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        let wav = recording(&root, "mix.wav", Format::Wav, 10.0, &[]);
        let mut bytes = fs::read(&wav).unwrap();
        let data = bytes.windows(4).position(|w| w == b"data").unwrap();
        for i in [4, data + 4] {
            bytes[i..i + 4].copy_from_slice(&[0xFF; 4]);
        }
        fs::write(&wav, &bytes).unwrap();
        let book = put_in(&pod, &dir, &new(&wav, 1, "x"), "2026-12-24T12:00:00Z").unwrap();
        assert!((book.episodes[0].secs - 10.0).abs() < 0.01, "{}", book.episodes[0].secs);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn two_at_once_both_get_in() {
        let root = folder("two");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        let wav = recording(&root, "mix.wav", Format::Wav, 2.0, &[(0.0, "", "One")]);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for i in 0..4 {
                let (pod, dir, wav, start) = (&pod, &dir, &wav, &start);
                s.spawn(move || {
                    // All of them drafted while there was none: number 1.
                    let e = new(wav, 1, &format!("Выпуск {i}"));
                    let first = std::cell::Cell::new(true);
                    // They meet once each has begun.
                    add(pod, dir, &e, at("2026-12-24T12:00:00Z"), &|| false, &mut |_| {
                        if first.replace(false) {
                            start.wait();
                        }
                    })
                    .unwrap();
                });
            }
        });
        let book = load(&dir).unwrap();
        let mut numbers: Vec<u32> = book.episodes.iter().map(|e| e.number).collect();
        numbers.sort();
        assert_eq!(numbers, [1, 2, 3, 4]);
        assert_eq!(book.episodes.iter().map(|e| &e.title).collect::<HashSet<_>>().len(), 4);
        assert_eq!(names(&dir.join("episodes")).len(), 4);
        assert!(book.episodes.iter().all(|e| e.bytes > 10_000));
        let rss = parse(&fs::read_to_string(dir.join(FEED)).unwrap());
        assert_eq!(rss.kids[0].all("", "item").count(), 4);

        // From the window they go one after another.
        let turn = pod.turn().unwrap();
        assert!(pod.adding() && pod.turn().is_err());
        drop(turn);
        assert!(!pod.adding() && pod.turn().is_ok());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn names_never_meet() {
        let root = folder("names");
        let dir = root.join("Подкаст");
        let mut book = Book::default();
        assert_eq!(free_stem(&dir, &book, 3, "2026-12-24"), "003-2026-12-24");
        // A file left from a podcast.json that is no more.
        fs::create_dir_all(dir.join("episodes")).unwrap();
        fs::write(dir.join("episodes/003-2026-12-24.m4a"), "x").unwrap();
        assert_eq!(free_stem(&dir, &book, 3, "2026-12-24"), "003-2026-12-24-2");
        // One whose file is gone still has its name.
        book.episodes.push(Episode { file: "episodes/003-2026-12-24-2.mp3".into(), ..Episode::default() });
        assert_eq!(free_stem(&dir, &book, 3, "2026-12-24"), "003-2026-12-24-3");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_folder_moves_with_all_that_is_in_it() {
        let root = folder("move");
        let (dir, moved) = (root.join("Подкаст"), root.join("Другое место"));
        let pod = Podcast::default();
        show(&dir);
        let mp3 = recording(&root, "mix.mp3", Format::Mp3, 2.0, &[(0.0, "", "One")]);
        let book = put_in(&pod, &dir, &new(&mp3, 1, "Первый"), "2026-12-24T12:00:00Z").unwrap();
        let feed_was = fs::read(dir.join(FEED)).unwrap();
        fs::rename(&dir, &moved).unwrap();
        usable(&moved).unwrap();
        assert_eq!(load(&moved).unwrap(), book);
        let json = fs::read_to_string(moved.join(BOOK)).unwrap();
        assert!(!json.contains(root.to_str().unwrap()), "no path of this computer in it: {json}");
        put_in(&pod, &moved, &new(&mp3, 2, "Второй"), "2026-12-25T12:00:00Z").unwrap();
        assert_eq!(names(&moved.join("episodes")).len(), 2);
        assert!(!dir.exists());

        // The first file is taken out by hand: it leaves the feed.
        fs::remove_file(moved.join(&book.episodes[0].file)).unwrap();
        let now = load(&moved).unwrap();
        assert_eq!(now.episodes[0].bytes, 0);
        refresh(&moved, &now).unwrap();
        let rss = parse(&fs::read_to_string(moved.join(FEED)).unwrap());
        assert_eq!(rss.kids[0].all("", "item").count(), 1);
        assert_ne!(fs::read(moved.join(FEED)).unwrap(), feed_was);
        // And without the cover there is none.
        fs::remove_file(moved.join(COVER)).unwrap();
        let now = load(&moved).unwrap();
        refresh(&moved, &now).unwrap();
        assert!(!moved.join(FEED).exists());
        assert_eq!((view(&moved, &now).feed, view(&moved, &now).missing), (None, vec!["cover"]));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_damaged_book_is_left_alone() {
        let root = folder("damaged");
        let dir = root.join("Подкаст");
        let pod = Podcast::default();
        show(&dir);
        let mp3 = recording(&root, "mix.mp3", Format::Mp3, 2.0, &[]);
        put_in(&pod, &dir, &new(&mp3, 1, "x"), "2026-12-24T12:00:00Z").unwrap();
        let good = fs::read_to_string(dir.join(BOOK)).unwrap();
        let file = load(&dir).unwrap().episodes[0].file.clone();
        let victim = root.join("victim.mp3");
        fs::write(&victim, "keep me").unwrap();
        let with = |f: &str| good.replace(&file, f);
        let mut bad = vec![good[..good.len() / 2].to_string(), "[]".into(), String::new(), good.replace("\"version\": 1", "\"version\": 2"), good.replace("2026-12-24T12:00:00Z", "вчера")];
        // Names that lead out of the folder.
        for f in ["episodes/../../victim.mp3", "../victim.mp3", "episodes/..\\\\..\\\\victim.mp3", "episodes/", "episodes/.mp3", "episodes/C:x.mp3", "podcast.json", "episodes/x.sh"] {
            bad.push(with(f));
        }
        bad.push(with(victim.to_str().unwrap()));
        for text in bad {
            assert_ne!(text, good);
            fs::write(dir.join(BOOK), &text).unwrap();
            let why = load(&dir).unwrap_err();
            assert!(why.contains("podcast.json") || why.contains("обновите"), "{why}");
            assert!(put_in(&pod, &dir, &new(&mp3, 2, "y"), "2026-12-24T12:00:00Z").is_err());
            assert!(set_cover(&dir, jpeg(1500, 1500)).is_err() && usable(&dir).is_err());
            assert_eq!(fs::read_to_string(dir.join(BOOK)).unwrap(), text, "not written over");
            assert_eq!(fs::read(dir.join(COVER)).unwrap(), jpeg(1400, 1400));
            assert_eq!(names(&dir.join("episodes")).len(), 1);
        }
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
        // A newer version's additions do not hurt.
        fs::write(dir.join(BOOK), good.replace("\"version\": 1", "\"version\": 1, \"hologram\": true")).unwrap();
        assert_eq!(load(&dir).unwrap().episodes.len(), 1);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn paths_from_the_window_are_checked() {
        let root = folder("paths");
        let dir = root.join("Подкаст");
        let mp3 = recording(&root, "mix.mp3", Format::Mp3, 1.0, &[]);
        fs::write(root.join("notes.txt"), "x").unwrap();
        fs::create_dir(root.join("folder.mp3")).unwrap();
        fs::create_dir_all(dir.join("episodes")).unwrap();
        fs::copy(&mp3, dir.join("episodes/own.mp3")).unwrap();
        let path = |p: &str| root.join(p).to_string_lossy().into_owned();
        assert!(source(&dir, &mp3).is_ok());
        for bad in ["mix.mp3".to_string(), String::new(), path("gone.mp3"), path("notes.txt"), path("folder.mp3"), path("Подкаст/episodes/own.mp3"), path("Подкаст/../Подкаст/episodes/own.mp3")] {
            assert!(source(&dir, &bad).is_err() && draft(&dir, &bad).is_err(), "{bad}");
        }
        // Where the podcast may live.
        let empty = root.join("Пустая");
        fs::create_dir(&empty).unwrap();
        fs::write(empty.join(".DS_Store"), "x").unwrap();
        assert!(usable(&empty).is_ok());
        assert!(usable(&root).unwrap_err().contains("другие файлы"));
        assert!(usable(&root.join("gone")).is_err() && usable(Path::new("Подкаст")).is_err() && usable(Path::new(&mp3)).is_err());
        assert_eq!(names(&empty), [".DS_Store"], "only looked at");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_cover_is_a_square_jpeg() {
        assert_eq!(jpeg_size(&jpeg(1400, 1500)), Some((1400, 1500)));
        let root = folder("cover");
        let dir = root.join("Подкаст");
        for side in [1400, 3000] {
            assert!(set_cover(&dir, jpeg(side, side)).unwrap().show.cover);
            assert_eq!(fs::read(dir.join(COVER)).unwrap(), jpeg(side, side));
        }
        let mut cut_off = jpeg(1400, 1400);
        cut_off.pop();
        for bad in [jpeg(1399, 1399), jpeg(3001, 3001), jpeg(1400, 1401), cut_off, vec![], b"\x89PNG\r\n\x1a\n".to_vec(), vec![0xFF, 0xD8, 0xFF, 0xD9], vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0xFF, 0xD9]] {
            assert!(set_cover(&dir, bad).is_err());
        }
        assert_eq!(fs::read(dir.join(COVER)).unwrap(), jpeg(3000, 3000));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn what_the_window_sends_is_understood() {
        let e: NewEpisode = serde_json::from_str(r#"{"path":"/a.mp3","number":3,"title":"Т","description":"","tracklist":true}"#).unwrap();
        assert_eq!((e.path.as_str(), e.text.number, e.text.tracklist), ("/a.mp3", 3, true));
        let s: Show = serde_json::from_str(r#"{"title":" Ночь\u0007\n","description":"a\r\nb\u0000","language":"","address":"example.com/p","cover":true}"#).unwrap();
        let s = s.cleaned().unwrap();
        assert_eq!((s.title.as_str(), s.description.as_str(), s.language.as_str(), s.address.as_str()), ("Ночь", "a\nb", "ru", "https://example.com/p/"));
        assert!(Show { address: "ftp://x/".into(), ..s.clone() }.cleaned().is_err() && Show { language: "?".into(), ..s }.cleaned().is_err());
        assert_eq!(serde_json::to_value(PodcastSettings::default()).unwrap(), serde_json::json!({ "folder": null }));
    }
}
