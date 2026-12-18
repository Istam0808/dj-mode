//! Tracks from outside the library: similar ones from Deezer's open
//! catalogue (no account needed), a YouTube link for each, and a download
//! through yt-dlp when it is installed on the computer.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use dj_engine::meta::{write_tags, TagEdit};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::library::{self, Library, LibraryTrack};
use crate::suggest::{main_artist, plain_name, tempo_shift};
use crate::AppState;

type CmdResult<T> = Result<T, String>;

const API: &str = "https://api.deezer.com";
/// Tracks shown at most.
const MAX_TRACKS: usize = 30;
/// Tracks whose tempo is asked for (a request each; the catalogue takes
/// 50 requests in 5 seconds).
const MAX_DETAILS: usize = 30;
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

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(12)))
        .user_agent(concat!("DJMode/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn get(agent: &ureq::Agent, path: &str) -> Result<Value, String> {
    let mut res = agent.get(&format!("{API}{path}")).call().map_err(|e| format!("Каталог Deezer не ответил: {e}"))?;
    let body = res.body_mut().read_to_string().map_err(|e| format!("Каталог Deezer не ответил: {e}"))?;
    let v: Value = serde_json::from_str(&body).map_err(|_| "Каталог Deezer ответил непонятно".to_string())?;
    if let Some(e) = v.get("error") {
        let msg = e.get("message").and_then(Value::as_str).unwrap_or("ошибка");
        return Err(format!("Каталог Deezer: {msg}"));
    }
    Ok(v)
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
pub fn rank(found: Vec<WebTrack>, bpm: Option<f64>, library: &[LibraryTrack]) -> Vec<WebTrack> {
    let have: HashMap<String, &str> = library.iter().map(|t| (song_key(&t.artist, &t.title), t.path.as_str())).collect();
    let n = found.len().max(1) as f64;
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
            (0.45 * (1.0 - i as f64 / n) + 0.55 * tempo, t)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, t)| t).take(MAX_TRACKS).collect()
}

/// Tracks like `title` by `artist`: the catalogue's radio for the artist,
/// and the best tracks of artists like them.
fn similar(agent: &ureq::Agent, artist: &str, title: &str, bpm: Option<f64>, library: &[LibraryTrack]) -> Result<Online, String> {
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
        let jobs: Vec<_> = related.iter().map(|id| s.spawn(move || get(agent, &format!("/artist/{id}/top?limit=4")))).collect();
        jobs.into_iter().filter_map(|j| j.join().ok()?.ok()).collect()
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

    // Their tempo, a few at a time.
    std::thread::scope(|s| {
        for part in found.chunks_mut(MAX_DETAILS.div_ceil(4)) {
            s.spawn(move || {
                for t in part {
                    t.bpm = get(agent, &format!("/track/{}", t.id))
                        .ok()
                        .and_then(|v| v.get("bpm")?.as_f64())
                        .filter(|b| (40.0..250.0).contains(b));
                }
            });
        }
    });
    Ok(Online { artist: name, tracks: rank(found, bpm, library) })
}

/// Tracks like this one from the open catalogue.
#[tauri::command]
pub async fn suggest_online(app: AppHandle, artist: String, title: String, bpm: Option<f64>) -> CmdResult<Online> {
    let (artist, title) = (artist.trim().to_string(), title.trim().to_string());
    if artist.is_empty() && title.is_empty() {
        return Err("У трека нет ни артиста, ни названия — искать нечего".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let library = app.state::<AppState>().db.library().tracks;
        similar(&agent(), &artist, &title, bpm, &library)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Open a YouTube or catalogue page in the browser.
#[tauri::command]
pub fn open_link(url: String) -> CmdResult<()> {
    let allowed = ["https://www.youtube.com/", "https://www.deezer.com/"].iter().any(|p| url.starts_with(p));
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

/// A program, looked for where installers put it: the app's own `tools`
/// folder, the PATH, Homebrew, WinGet, Scoop. (An app started from the
/// Finder does not get the shell's PATH.)
fn find_tool(app: &AppHandle, name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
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
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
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
    if clean.is_empty() { "track".into() } else { clean }
}

/// The percentage in a yt-dlp progress line ("[download]  42.3% of 3.4MiB").
pub fn progress_of(line: &str) -> Option<f64> {
    let rest = line.trim_start().strip_prefix("[download]")?;
    rest.split_whitespace().next()?.strip_suffix('%')?.parse().ok()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEvent {
    pub id: String,
    /// "running", "done", "error" or "cancelled".
    pub state: &'static str,
    /// 0–100.
    pub progress: f64,
    pub path: Option<String>,
    pub message: Option<String>,
}

struct Job {
    child: Arc<Mutex<Child>>,
    cancelled: Arc<AtomicBool>,
}

static JOBS: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(Default::default);

fn send(app: &AppHandle, id: &str, state: &'static str, progress: f64, path: Option<String>, message: Option<String>) {
    let _ = app.emit("download-progress", DownloadEvent { id: id.to_string(), state, progress, path, message });
}

/// Download a song from YouTube with yt-dlp into the downloads folder, tag
/// it and add it to the library. Progress comes as "download-progress".
#[tauri::command]
pub fn download_track(app: AppHandle, state: State<AppState>, id: String, artist: String, title: String) -> CmdResult<()> {
    let ytdlp = find_tool(&app, "yt-dlp").ok_or("Для скачивания нужна программа yt-dlp — она не найдена")?;
    let ffmpeg = find_tool(&app, "ffmpeg");
    let (artist, title) = (artist.trim().to_string(), title.trim().to_string());
    if title.is_empty() {
        return Err("Нет названия — искать нечего".into());
    }
    if JOBS.lock().unwrap().contains_key(&id) {
        return Err("Этот трек уже скачивается".into());
    }
    let dir = download_dir(&app, &state);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Не получилось создать папку {}: {e}", dir.display()))?;
    let name = file_name(&artist, &title);
    let query = if artist.is_empty() { title.clone() } else { format!("{artist} - {title}") };

    let mut cmd = Command::new(&ytdlp);
    cmd.args(["--no-playlist", "--newline", "--no-colors", "--progress", "--no-mtime"])
        .args(["--print", "after_move:filepath", "-o"])
        .arg(dir.join(format!("{name}.%(ext)s")));
    // The library plays AAC in MP4 as it is; without ffmpeg nothing else
    // can be turned into it.
    match &ffmpeg {
        Some(f) => {
            cmd.args(["-f", "bestaudio[ext=m4a]/bestaudio", "-x", "--audio-format", "m4a", "--ffmpeg-location"]).arg(f);
        }
        None => {
            cmd.args(["-f", "bestaudio[ext=m4a]"]);
        }
    }
    cmd.arg("--").arg(format!("ytsearch1:{query} audio"));
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("yt-dlp не запустился: {e}"))?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return Err("yt-dlp не запустился".into());
    };
    let child = Arc::new(Mutex::new(child));
    let cancelled = Arc::new(AtomicBool::new(false));
    JOBS.lock().unwrap().insert(id.clone(), Job { child: child.clone(), cancelled: cancelled.clone() });
    send(&app, &id, "running", 0.0, None, None);
    log::info!("downloading «{query}» with yt-dlp");

    std::thread::Builder::new()
        .name("download".into())
        .spawn(move || {
            let run = follow(out, err, &|p| send(&app, &id, "running", p, None, None));
            let ok = child.lock().unwrap().wait().is_ok_and(|s| s.success());
            let Run { path, mut errors } = run;
            JOBS.lock().unwrap().remove(&id);
            if cancelled.load(Relaxed) {
                remove_parts(&dir, &name);
                send(&app, &id, "cancelled", 0.0, None, None);
                return;
            }
            match path.filter(|_| ok) {
                Some(p) => {
                    add_to_library(&app, &p, &artist, &title);
                    log::info!("downloaded {}", p.display());
                    send(&app, &id, "done", 100.0, Some(p.to_string_lossy().into_owned()), None);
                }
                None => {
                    let msg = errors.pop().unwrap_or_else(|| "yt-dlp не смог скачать этот трек".into());
                    log::warn!("download failed: {msg}");
                    send(&app, &id, "error", 0.0, None, Some(msg));
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// What yt-dlp said.
struct Run {
    /// The file it wrote.
    path: Option<PathBuf>,
    errors: Vec<String>,
}

/// Read yt-dlp's output to the end, reporting progress (every percent) as
/// it comes.
fn follow(out: impl Read + Send, err: impl Read + Send, progress: &(dyn Fn(f64) + Sync)) -> Run {
    let shown = Mutex::new(-1.0f64);
    let report = |line: &str| {
        if let Some(p) = progress_of(line) {
            let mut last = shown.lock().unwrap();
            if p - *last >= 1.0 || (p >= 100.0 && *last < 100.0) {
                *last = p;
                progress(p.min(100.0));
            }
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
        let mut path = None;
        for line in lines(out) {
            report(&line);
            let file = Path::new(line.trim());
            if !line.starts_with('[') && file.is_file() {
                path = Some(file.to_path_buf());
            }
        }
        Run { path, errors: side.join().unwrap_or_default() }
    })
}

/// Lines of a pipe, as text (yt-dlp may write a non-UTF-8 byte or two).
fn lines(r: impl Read) -> impl Iterator<Item = String> {
    BufReader::new(r).split(b'\n').map_while(Result::ok).map(|b| String::from_utf8_lossy(&b).trim_end_matches('\r').to_string())
}

/// What a stopped download leaves behind.
fn remove_parts(dir: &Path, name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        if file.starts_with(name) && (file.ends_with(".part") || file.ends_with(".ytdl") || file.contains(".part-Frag")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Tag a download with the song it was asked for and put it in the
/// library: in the library folder holding it, else in its own folder.
fn add_to_library(app: &AppHandle, path: &Path, artist: &str, title: &str) {
    let st = app.state::<AppState>();
    let edit = TagEdit { title: Some(title.to_string()), artist: Some(artist.to_string()), ..Default::default() };
    if let Err(e) = write_tags(path, &edit) {
        log::warn!("could not tag {}: {e}", path.display());
    }
    let own = path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = st.db.folders().into_iter().find(|f| path.starts_with(f)).unwrap_or(own);
    let tracks = library::read_tracks(&[path.to_path_buf()], &folder, &st.paths.cache, &st.paths.data);
    st.db.import(&Library { folders: vec![folder], tracks });
    let _ = app.emit("library-changed", ());
}

/// Stop a download under way.
#[tauri::command]
pub fn download_cancel(id: String) {
    if let Some(job) = JOBS.lock().unwrap().get(&id) {
        job.cancelled.store(true, Relaxed);
        let _ = job.child.lock().unwrap().kill();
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

    #[test]
    fn downloads_get_safe_names_and_progress_is_read() {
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
