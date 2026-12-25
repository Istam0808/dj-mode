//! Updates from GitHub. At start (and when asked) the app reads the latest
//! release's `latest.json`; a newer version is downloaded in the background
//! and installed only if its signature matches the key built into the app.
//! It installs by itself while the decks are empty, else when the DJ says so,
//! and never while music plays, a mix or a video is recorded or a stream is
//! on air.
//! Then the app starts again, new.

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{settings, AppState};

/// How long after start to look, so the start itself stays quick.
const AFTER_START: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Look for an update at start.
    pub check: bool,
    /// Install it at start by itself while no deck holds a track.
    pub auto: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { check: true, auto: true }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Idle,
    /// This build cannot update (no signing key in it).
    Off,
    Checking,
    /// Nothing newer.
    Latest,
    Downloading,
    /// Downloaded, waiting to be installed.
    Ready,
    Installing,
    Error,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub phase: Phase,
    /// This app's version.
    pub current: String,
    /// The newer one.
    pub version: Option<String>,
    /// What is new in it.
    pub notes: Option<String>,
    /// Bytes downloaded, of how many.
    pub done: u64,
    pub total: Option<u64>,
    pub message: Option<String>,
    /// What keeps it from installing now (music playing…), if anything.
    pub wait: Option<String>,
    pub settings: Settings,
}

#[derive(Default)]
pub struct Updates {
    status: Mutex<Status>,
    update: Mutex<Option<Update>>,
    bytes: Mutex<Option<Vec<u8>>>,
}

fn change(app: &AppHandle, f: impl FnOnce(&mut Status)) {
    let st = app.state::<AppState>();
    let status = {
        let mut s = st.updates.status.lock().unwrap();
        f(&mut s);
        s.clone()
    };
    let _ = app.emit("update-status", status);
}

/// The build carries the key updates are checked against.
fn can_update(app: &AppHandle) -> bool {
    app.config().plugins.0.get("updater").and_then(|c| c.get("pubkey")).and_then(|k| k.as_str()).is_some_and(|k| !k.trim().is_empty())
}

/// Why it should not install now (the sound must not stop), if so.
fn busy(st: &AppState) -> Option<&'static str> {
    let snap = st.engine.snapshot();
    if snap.decks.iter().any(|d| d.playing) {
        return Some("играет музыка — обновите, когда закончите");
    }
    if snap.recording {
        return Some("идёт запись микса");
    }
    if st.video_out.on() {
        return Some("идёт запись видео");
    }
    if st.broadcast.lock().unwrap().is_some() {
        return Some("идёт трансляция");
    }
    if st.podcast.adding() {
        return Some("готовится выпуск подкаста");
    }
    None
}

/// Nothing on the decks either: safe to restart without asking.
fn idle(st: &AppState) -> bool {
    busy(st).is_none() && !st.engine.snapshot().decks.iter().any(|d| d.loaded)
}

/// At start: look (if allowed) a moment later.
pub fn start(app: &AppHandle) {
    let current = app.package_info().version.to_string();
    let can = can_update(app);
    let wanted = app.state::<AppState>().settings.lock().unwrap().update;
    change(app, |s| {
        s.current = current;
        s.phase = if can { Phase::Idle } else { Phase::Off };
        s.settings = wanted;
    });
    if !can || !wanted.check {
        return;
    }
    let app = app.clone();
    let _ = std::thread::Builder::new().name("update".into()).spawn(move || {
        std::thread::sleep(AFTER_START);
        tauri::async_runtime::block_on(look(&app, wanted.auto));
    });
}

/// Ask for a newer version; fetch it; install it at once if `auto` and the
/// decks are empty.
async fn look(app: &AppHandle, auto: bool) {
    change(app, |s| {
        s.phase = Phase::Checking;
        s.message = None;
    });
    let found = match app.updater() {
        Ok(u) => u.check().await,
        Err(e) => Err(e),
    };
    let update = match found {
        Ok(Some(u)) => u,
        Ok(None) => return change(app, |s| s.phase = Phase::Latest),
        Err(e) => {
            log::warn!("update check failed: {e}");
            return change(app, |s| {
                s.phase = Phase::Error;
                s.message = Some(format!("Не удалось проверить обновления: {e}"));
            });
        }
    };
    log::info!("update {} found (this is {})", update.version, update.current_version);
    let st = app.state::<AppState>();
    *st.updates.update.lock().unwrap() = Some(update.clone());
    *st.updates.bytes.lock().unwrap() = None;
    change(app, |s| {
        s.version = Some(update.version.clone());
        s.notes = update.body.clone().filter(|b| !b.trim().is_empty());
    });
    if let Err(e) = fetch(app, &update).await {
        log::warn!("update {} not taken: {e}", update.version);
        return change(app, |s| {
            s.phase = Phase::Error;
            s.message = Some(e);
        });
    }
    if auto && idle(&st) {
        if let Err(e) = install(app) {
            change(app, |s| {
                s.phase = Phase::Error;
                s.message = Some(e);
            });
        }
    }
}

/// Download the update, telling the window how far along it is.
async fn fetch(app: &AppHandle, update: &Update) -> Result<(), String> {
    change(app, |s| {
        s.phase = Phase::Downloading;
        (s.done, s.total) = (0, None);
    });
    let mut done = 0u64;
    let mut shown = 0u64;
    let bytes = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                // About every 2 %, not on every chunk.
                if done - shown >= total.map_or(256 * 1024, |t| (t / 50).max(1)) {
                    shown = done;
                    change(app, |s| (s.done, s.total) = (done, total));
                }
            },
            || {},
        )
        .await
        .map_err(|e| format!("Обновление не скачалось: {e}"))?;
    let st = app.state::<AppState>();
    *st.updates.bytes.lock().unwrap() = Some(bytes);
    let wait = busy(&st).map(str::to_string);
    change(app, |s| {
        s.phase = Phase::Ready;
        s.done = s.total.unwrap_or(s.done);
        s.wait = wait;
    });
    Ok(())
}

/// Put the downloaded update in place and start again. (On Windows the
/// installer closes the app and opens the new one itself.)
fn install(app: &AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    if let Some(why) = busy(&st) {
        return Err(format!("Обновление подождёт: {why}"));
    }
    let update = st.updates.update.lock().unwrap().clone().ok_or("Обновление ещё не найдено")?;
    let bytes = st.updates.bytes.lock().unwrap().take().ok_or("Обновление ещё скачивается")?;
    change(app, |s| s.phase = Phase::Installing);
    log::info!("installing update {}", update.version);
    if let Err(e) = update.install(&bytes) {
        // Keep it: another try needs no new download.
        *st.updates.bytes.lock().unwrap() = Some(bytes);
        log::error!("update did not install: {e}");
        return Err(format!("Обновление не установилось: {e}"));
    }
    app.request_restart();
    Ok(())
}

/// The status, while the window is opening (later ones come as
/// `update-status`).
#[tauri::command]
pub fn update_get(state: State<AppState>) -> Status {
    state.updates.status.lock().unwrap().clone()
}

/// Look for an update now.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<(), String> {
    if !can_update(&app) {
        return Err("Эта сборка не обновляется сама: соберите её из GitHub-релиза".into());
    }
    let phase = app.state::<AppState>().updates.status.lock().unwrap().phase;
    if matches!(phase, Phase::Checking | Phase::Downloading | Phase::Installing) {
        return Ok(());
    }
    look(&app, false).await;
    Ok(())
}

/// Install the downloaded update and start again.
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<(), String> {
    let ready = app.state::<AppState>().updates.bytes.lock().unwrap().is_some();
    if !ready {
        let update = app.state::<AppState>().updates.update.lock().unwrap().clone().ok_or("Обновление ещё не найдено")?;
        fetch(&app, &update).await?;
    }
    install(&app).inspect_err(|e| change(&app, |s| s.wait = Some(e.clone())))
}

#[tauri::command]
pub fn update_settings(app: AppHandle, state: State<AppState>, settings: Settings) {
    {
        let mut s = state.settings.lock().unwrap();
        s.update = settings;
        settings::save(&state.paths.data, &s);
    }
    change(&app, |s| s.settings = settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_to_looking_and_installing() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert!(s.check && s.auto);
        let s: Settings = serde_json::from_str(r#"{"auto":false}"#).unwrap();
        assert!(s.check && !s.auto);
        let st = serde_json::to_value(Status { phase: Phase::Ready, current: "0.1.0".into(), version: Some("0.1.7".into()), ..Status::default() }).unwrap();
        assert_eq!(st["phase"], "ready");
        assert_eq!(st["version"], "0.1.7");
    }
}
