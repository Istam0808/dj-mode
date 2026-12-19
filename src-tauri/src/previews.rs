//! Tempo and key of catalogue tracks, heard from their 30-second previews
//! with this app's own analyser (the catalogue's own BPM is missing for
//! most tracks and it has no key at all). What was heard is kept: a
//! recording does not change.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dj_engine::analysis::analyze_file;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use url::Url;

use crate::online::WebTrack;

/// Previews heard per lookup at most.
pub const PREVIEWS: usize = 15;
/// All of a lookup's previews, at most (the rest stay unknown).
const DEADLINE: Duration = Duration::from_secs(20);
/// A preview is about 0.5 MB; nothing bigger is read.
const MAX_BYTES: u64 = 2 << 20;
/// Tracks remembered at most (the oldest go).
const KEEP: usize = 5000;

/// What a preview said.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Heard {
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub camelot: Option<String>,
    /// When (unix seconds).
    pub at: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress<'a> {
    key: &'a str,
    done: usize,
    total: usize,
}

/// Previews come from the catalogue's own CDN, over HTTPS, and nowhere else.
pub(crate) fn allowed(url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return false };
    u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && u.host_str().is_some_and(|h| h.to_ascii_lowercase().ends_with(".dzcdn.net"))
}

/// Tempo and key of an audio file.
pub(crate) fn heard_of(path: &Path) -> Option<Heard> {
    let (a, _) = analyze_file(path, &|| false).ok()?;
    let bpm = a.grid.map(|g| g.bpm).filter(|b| (40.0..250.0).contains(b)).map(|b| (b * 10.0).round() / 10.0);
    Some(Heard { bpm, key: a.key.map(|k| k.name()), camelot: a.key.map(|k| k.camelot()), at: now() })
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// --------------------------------------------------------- remembered --

/// What previews said, by catalogue id; loaded on first use.
struct Memory {
    file: Option<PathBuf>,
    heard: HashMap<u64, Heard>,
}

static MEMORY: LazyLock<Mutex<Memory>> = LazyLock::new(|| Mutex::new(Memory { file: None, heard: HashMap::new() }));

fn load(file: &Path) -> HashMap<u64, Heard> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Write atomically: a crash mid-write leaves the old file.
fn store(file: &Path, heard: &HashMap<u64, Heard>) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(heard).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, file)
}

/// Keep the newest `KEEP`.
fn cap(heard: &mut HashMap<u64, Heard>) {
    if heard.len() <= KEEP {
        return;
    }
    let mut ats: Vec<u64> = heard.values().map(|h| h.at).collect();
    ats.sort_unstable();
    let cut = ats[heard.len() - KEEP];
    heard.retain(|_, h| h.at >= cut);
    // Ties at the cut: drop by id until it fits.
    if heard.len() > KEEP {
        let mut ids: Vec<u64> = heard.iter().filter(|(_, h)| h.at == cut).map(|(id, _)| *id).collect();
        ids.sort_unstable();
        for id in ids.into_iter().take(heard.len() - KEEP) {
            heard.remove(&id);
        }
    }
}

fn dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_cache_dir().ok().map(|d| d.join("online"))
}

fn memory(app: &AppHandle) -> std::sync::MutexGuard<'static, Memory> {
    let mut m = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    if m.file.is_none() {
        if let Some(d) = dir(app) {
            let file = d.join("heard.json");
            m.heard = load(&file);
            m.file = Some(file);
        }
    }
    m
}

fn apply(t: &mut WebTrack, h: &Heard) {
    if h.bpm.is_some() {
        t.bpm = h.bpm;
    }
    if h.camelot.is_some() {
        t.key = h.key.clone();
        t.camelot = h.camelot.clone();
    }
    t.heard = h.bpm.is_some() || h.camelot.is_some();
}

// -------------------------------------------------------------- fetch --

/// Download a preview into `file` (an audio file, 2 MB at most).
fn fetch(url: &str, file: &Path) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .user_agent(concat!("DJMode/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut res = agent.get(url).call().map_err(|e| e.to_string())?;
    let audio = res.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.trim().to_ascii_lowercase().starts_with("audio/"));
    if !audio {
        return Err("not audio".into());
    }
    let mut body = Vec::new();
    res.body_mut().as_reader().take(MAX_BYTES + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() as u64 > MAX_BYTES || body.is_empty() {
        return Err("too big or empty".into());
    }
    std::fs::write(file, body).map_err(|e| e.to_string())
}

/// Hear the previews of the first tracks (catalogue order) whose tempo and
/// key are not known yet: from memory, else downloaded and analysed, two at
/// a time, for at most 20 seconds. Says how far it got as
/// "online-progress" ({key: song, done, total}).
pub fn hear(app: &AppHandle, tracks: &mut [WebTrack], song: &str) {
    // Known ones first, from memory.
    {
        let m = memory(app);
        for t in tracks.iter_mut().filter(|t| t.camelot.is_none()) {
            if let Some(h) = m.heard.get(&t.id) {
                apply(t, h);
            }
        }
    }
    let wanted: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.heard && t.camelot.is_none() && t.preview.as_deref().is_some_and(allowed))
        .map(|(i, _)| i)
        .take(PREVIEWS)
        .collect();
    if wanted.is_empty() {
        return;
    }
    let Some(dir) = dir(app) else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let total = wanted.len();
    let _ = app.emit("online-progress", Progress { key: song, done: 0, total });
    let started = Instant::now();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let jobs: Vec<(u64, String)> = wanted.iter().map(|&i| (tracks[i].id, tracks[i].preview.clone().unwrap_or_default())).collect();
    let results: Mutex<HashMap<u64, Heard>> = Mutex::new(HashMap::new());
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Relaxed);
                let Some((id, url)) = jobs.get(i) else { break };
                if started.elapsed() > DEADLINE {
                    break;
                }
                let file = dir.join(format!("p-{id}.mp3"));
                match fetch(url, &file) {
                    Ok(()) => {
                        if let Some(h) = heard_of(&file) {
                            results.lock().unwrap().insert(*id, h);
                        }
                    }
                    Err(e) => log::info!("preview {id}: {e}"),
                }
                let _ = std::fs::remove_file(&file);
                let n = done.fetch_add(1, Relaxed) + 1;
                let _ = app.emit("online-progress", Progress { key: song, done: n, total });
            });
        }
    });
    let results = results.into_inner().unwrap_or_default();
    if results.is_empty() {
        return;
    }
    for t in tracks.iter_mut() {
        if let Some(h) = results.get(&t.id) {
            apply(t, h);
        }
    }
    let mut m = memory(app);
    m.heard.extend(results);
    cap(&mut m.heard);
    if let Some(file) = m.file.clone() {
        if let Err(e) = store(&file, &m.heard) {
            log::warn!("could not keep what previews said: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::encode::{create, Format};

    #[test]
    fn previews_come_only_from_the_catalogue_cdn() {
        assert!(allowed("https://cdnt-preview.dzcdn.net/api/1/1/a/b/c/0/abc.mp3?hdnea=exp=1~acl=x"));
        assert!(allowed("https://CDNS-PREVIEW-1.DZCDN.NET/stream/c-1.mp3"));
        for bad in [
            "http://cdnt-preview.dzcdn.net/a.mp3",
            "https://evil.com/?x=.dzcdn.net",
            "https://evil.com/a.dzcdn.net",
            "https://cdnt-preview.dzcdn.net@evil.com/a.mp3",
            "https://user@cdnt-preview.dzcdn.net/a.mp3",
            "https://dzcdn.net.evil.com/a.mp3",
            "https://cdnt-preview.dzcdn.net:8443/a.mp3",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!allowed(bad), "{bad}");
        }
    }

    #[test]
    fn heard_values_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("djmode-heard-{}", std::process::id()));
        let file = dir.join("online").join("heard.json");
        let h = |at| Heard { bpm: Some(124.0), key: Some("Am".into()), camelot: Some("8A".into()), at };
        let mut heard: HashMap<u64, Heard> = (0..10).map(|i| (i, h(100 + i))).collect();
        store(&file, &heard).unwrap();
        assert!(!file.with_extension("json.tmp").exists(), "written through a temporary file");
        assert_eq!(load(&file), heard);
        assert!(load(&dir.join("none.json")).is_empty());
        std::fs::write(&file, "not json").unwrap();
        assert!(load(&file).is_empty(), "a broken file is started afresh");

        // Too many: the oldest go.
        heard.extend((10..KEEP as u64 + 5).map(|i| (i, h(100 + i))));
        cap(&mut heard);
        assert_eq!(heard.len(), KEEP);
        assert!(!heard.contains_key(&0) && !heard.contains_key(&4) && heard.contains_key(&5));
        let mut same: HashMap<u64, Heard> = (0..KEEP as u64 + 3).map(|i| (i, h(7))).collect();
        cap(&mut same);
        assert_eq!(same.len(), KEEP, "ties are cut too");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A made-up preview: a kick at 124 BPM over an A minor chord.
    #[test]
    fn a_preview_is_heard_for_tempo_and_key() {
        let dir = std::env::temp_dir().join(format!("djmode-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p-1.wav");
        let rate = 44100u32;
        let mut w = create(&file, Format::Wav, 16, rate).unwrap();
        let secs = 30.0;
        let beat = 60.0 / 124.0;
        let n = (secs * rate as f64) as usize;
        let chord = [220.0, 261.63, 329.63, 440.0, 523.25];
        let mut frames = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f64 / rate as f64;
            let since = t % beat;
            let kick = (-since * 30.0).exp() * (2.0 * std::f64::consts::PI * (50.0 + 80.0 * (-since * 40.0).exp()) * since).sin();
            let tone: f64 = chord.iter().map(|f| (2.0 * std::f64::consts::PI * f * t).sin()).sum::<f64>() / chord.len() as f64;
            let s = (0.6 * kick + 0.25 * tone) as f32;
            frames.push(s);
            frames.push(s);
        }
        w.write(&frames).unwrap();
        w.finish().unwrap();
        let h = heard_of(&file).unwrap();
        let bpm = h.bpm.unwrap();
        assert!((bpm - 124.0).abs() <= 0.5, "{bpm}");
        assert_eq!(h.camelot.as_deref(), Some("8A"), "{h:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
