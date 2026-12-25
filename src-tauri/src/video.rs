//! Video: what each deck's file shows besides its sound (a film, CD+G
//! karaoke graphics, lyrics, a cover), the output window for a screen or
//! projector, the singer's screen (the lyrics alone), and how the picture
//! is mixed.
//!
//! The sound of a video file plays through the engine like any track. The
//! picture is played by the system's own video player in the window (the
//! one the web view uses: AVFoundation on macOS, Media Foundation on
//! Windows), kept in time with the deck, so no video library is bundled.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use dj_engine::{zipped, EngineSnapshot};
use serde::{Deserialize, Serialize};
use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::commands::{check_deck, CmdResult};
use crate::{AppState, UI_DECKS};

/// Files whose picture the window plays (their sound goes through the engine).
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "webm", "mkv"];
pub const TRANSITIONS: &[&str] = &["fade", "wipe", "slide", "blinds", "pixelate", "dissolve", "zoom", "iris"];
pub const EFFECTS: &[&str] = &["negative", "mono", "blur", "strobe", "shake", "boom", "mirror"];
pub const VISUALS: &[&str] = &["rings", "tunnel", "bars"];
pub const SOURCES: &[&str] = &["cover", "visuals", "black", "slides", "camera"];
const WINDOW: &str = "video";
const SINGER_WINDOW: &str = "singer";
/// How long the transition button takes.
const FADE_SECS: f64 = 2.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VideoSettings {
    /// "audio": the picture follows what is heard; "manual": its own fader.
    pub mix: String,
    pub transition: String,
    pub fx: Vec<String>,
    /// For tracks without a picture: cover, visuals, black, slides or camera.
    pub source: String,
    /// The camera's name; "": the system's own choice. (The numbers the web
    /// view gives to cameras change.)
    pub camera: String,
    pub visual: String,
    /// Karaoke: lyrics and CD+G graphics on screen.
    pub lyrics: bool,
    /// Artist and title for a few seconds when a track takes over.
    pub titles: bool,
    /// The next singers of the karaoke queue, between songs.
    pub singers: bool,
    /// Texts, pictures and clips the DJ put over the tracks.
    pub overlays: bool,
    /// Pictures from a folder: how they follow each other.
    pub slides: crate::slides::Settings,
}

impl Default for VideoSettings {
    fn default() -> Self {
        VideoSettings {
            mix: "audio".into(),
            transition: "fade".into(),
            fx: Vec::new(),
            source: "visuals".into(),
            camera: String::new(),
            visual: "rings".into(),
            lyrics: true,
            titles: true,
            singers: true,
            overlays: true,
            slides: crate::slides::Settings::default(),
        }
    }
}

impl VideoSettings {
    /// Unknown names (from an older or edited file) back to what works.
    pub fn cleaned(mut self) -> Self {
        let d = VideoSettings::default();
        let known = |v: &str, list: &[&str]| list.contains(&v);
        if !known(&self.mix, &["audio", "manual"]) {
            self.mix = d.mix;
        }
        if !known(&self.transition, TRANSITIONS) {
            self.transition = d.transition;
        }
        if !known(&self.source, SOURCES) {
            self.source = d.source;
        }
        if !known(&self.visual, VISUALS) {
            self.visual = d.visual;
        }
        self.fx.retain(|f| known(f, EFFECTS));
        self.fx.dedup();
        self.slides = self.slides.cleaned();
        self
    }
}

/// What the windows may use when they ask. The camera only while it is the
/// chosen picture: then without another question, the system has its own.
/// The microphone never: the app itself listens to it.
pub fn may(kind: PermissionKind, st: Option<&AppState>) -> PermissionResponse {
    answer(kind, st.is_some_and(|st| st.settings.lock().unwrap().video.source == "camera"))
}

fn answer(kind: PermissionKind, camera: bool) -> PermissionResponse {
    match kind {
        PermissionKind::Camera if camera => PermissionResponse::Allow,
        PermissionKind::Camera | PermissionKind::Microphone => PermissionResponse::Deny,
        _ => PermissionResponse::Default,
    }
}

/// What a deck's file offers besides its sound.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckMedia {
    pub track_id: u64,
    pub path: String,
    pub title: String,
    pub artist: String,
    /// The file may hold a picture (the window finds out for sure).
    pub video: bool,
    /// CD+G graphics: the file next to the track, or the one in its ZIP
    /// ("archive.zip#Song.cdg"). The window reads it with `deck_cdg`.
    pub cdg: Option<String>,
    /// Lyrics: an .lrc next to the file (or in its ZIP), or the song's own
    /// lyrics tag.
    pub lyrics: Option<String>,
    pub cover: bool,
    /// Who sings it, when karaoke put it on the deck.
    pub singer: Option<String>,
}

/// The two windows: the picture for the audience, and the lyrics for the
/// singer (a monitor in front of them).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Screen {
    Video,
    Singer,
}

impl Screen {
    fn label(self) -> &'static str {
        match self {
            Screen::Video => WINDOW,
            Screen::Singer => SINGER_WINDOW,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Screen::Video => "DJ Mode — видео",
            Screen::Singer => "DJ Mode — экран певца",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Screen::Video => "Окно видео",
            Screen::Singer => "Экран певца",
        }
    }

    fn not_open(self) -> &'static str {
        match self {
            Screen::Video => "Окно видео не открыто",
            Screen::Singer => "Экран певца не открыт",
        }
    }

    /// The event that tells the windows it opened or closed.
    fn event(self) -> &'static str {
        match self {
            Screen::Video => "video-window",
            Screen::Singer => "singer-window",
        }
    }
}

struct Fade {
    from: f32,
    to: f32,
    at: Instant,
}

pub struct Video {
    media: Mutex<Vec<DeckMedia>>,
    /// The video crossfader (manual mode), 0 = left, 1 = right.
    manual: Mutex<f32>,
    fade: Mutex<Option<Fade>>,
    /// The slides, and which one is on.
    pub slides: Mutex<crate::slides::Show>,
    /// What lies over each deck's picture.
    pub overlays: crate::overlay::Decks,
}

impl Default for Video {
    fn default() -> Self {
        Video { media: Mutex::new(vec![DeckMedia::default(); UI_DECKS]), manual: Mutex::new(0.0), fade: Mutex::new(None), slides: Mutex::default(), overlays: Default::default() }
    }
}

impl Video {
    /// A deck holds the file at `path`.
    pub fn has_path(&self, path: &str) -> bool {
        !self.decks_with(path).is_empty()
    }

    /// The decks that hold the file at `path`.
    pub fn decks_with(&self, path: &str) -> Vec<usize> {
        self.media.lock().unwrap().iter().enumerate().filter(|(_, m)| !m.path.is_empty() && m.path == path).map(|(deck, _)| deck).collect()
    }

    /// The track on a deck: its id and file ("" on an empty one).
    pub fn track_on(&self, deck: usize) -> (u64, String) {
        self.media.lock().unwrap().get(deck).map(|m| (m.track_id, m.path.clone())).unwrap_or_default()
    }

    /// What every deck offers (the lyrics as written).
    pub fn all_media(&self) -> Vec<DeckMedia> {
        self.media.lock().unwrap().clone()
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoView {
    pub settings: VideoSettings,
    pub open: bool,
    /// The singer's screen is open.
    pub singer: bool,
    pub manual: f32,
    pub media: Vec<DeckMedia>,
    pub transitions: &'static [&'static str],
    pub effects: &'static [&'static str],
    pub visuals: &'static [&'static str],
    /// Words the event scheduler shows on the screen.
    pub message: Option<String>,
    pub slide: crate::slides::SlideView,
    /// By deck.
    pub overlays: Vec<crate::overlay::DeckOverlays>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MediaEvent {
    deck: usize,
    media: Option<DeckMedia>,
}

pub fn has_ext(path: &Path, list: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| list.contains(&e.to_ascii_lowercase().as_str()))
}

/// A file next to `path` with the same name and extension `ext` (any case).
pub fn sidecar(path: &Path, ext: &str) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let dir = path.parent()?;
    let direct = dir.join(format!("{stem}.{ext}"));
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.file_stem().and_then(|s| s.to_str()) == Some(stem) && p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(ext))
    })
}

/// What the file at `path` offers besides its sound.
pub fn media_of(path: &Path, track_id: u64, title: &str, artist: &str) -> DeckMedia {
    let zip = zipped::is_zip(path);
    let (lyrics, _) = crate::lyrics::find(path);
    let cdg = if zip { zipped::extra_name(path, "cdg").map(|n| format!("{}#{n}", path.display())) } else { sidecar(path, "cdg").map(|p| p.to_string_lossy().into_owned()) };
    DeckMedia {
        track_id,
        path: path.to_string_lossy().into_owned(),
        title: title.to_string(),
        artist: artist.to_string(),
        video: has_ext(path, VIDEO_EXTENSIONS),
        cdg,
        lyrics,
        cover: dj_engine::meta::read_cover(path).is_some(),
        singer: None,
    }
}

/// The film alone, for the video editor: the track need not be on a deck,
/// and its graphics and cover are only given out by deck.
pub fn film_of(path: &str, title: String, artist: String) -> DeckMedia {
    DeckMedia { path: path.to_string(), title, artist, video: has_ext(Path::new(path), VIDEO_EXTENSIONS), ..DeckMedia::default() }
}

/// A track is on the deck (load thread): find what it offers and let the
/// windows read its picture.
pub fn track_loaded(app: &AppHandle, deck: usize, track_id: u64, path: &Path, title: &str, artist: &str) {
    let mut m = media_of(path, track_id, title, artist);
    m.singer = crate::karaoke::singer_on(&app.state::<AppState>(), deck, &m.path);
    if m.video {
        let _ = app.asset_protocol_scope().allow_file(path);
    }
    let st = app.state::<AppState>();
    if let Some(slot) = st.video.media.lock().unwrap().get_mut(deck) {
        *slot = m.clone();
    }
    crate::censor::send(&st, deck, &m);
    announce(app, deck, crate::censor::shown(&st, m));
    crate::overlay::tell(app, deck);
}

/// Tell the windows what a deck offers now (censored as it should be).
pub fn announce(app: &AppHandle, deck: usize, m: DeckMedia) {
    let _ = app.emit("deck-media", MediaEvent { deck, media: Some(m) });
}

/// New lyrics for the file at `path` (the lyrics editor saved them): the
/// decks holding it show them at once.
pub fn lyrics_changed(app: &AppHandle, path: &str) {
    let st = app.state::<AppState>();
    let changed: Vec<(usize, DeckMedia)> = {
        let mut media = st.video.media.lock().unwrap();
        let mut out = Vec::new();
        for (deck, m) in media.iter_mut().enumerate() {
            if !m.path.is_empty() && m.path == path {
                m.lyrics = crate::lyrics::find(Path::new(path)).0;
                out.push((deck, m.clone()));
            }
        }
        out
    };
    for (deck, m) in changed {
        crate::censor::send(&st, deck, &m);
        announce(app, deck, crate::censor::shown(&st, m));
    }
}

/// The deck was emptied.
pub fn deck_cleared(app: &AppHandle, deck: usize) {
    let st = app.state::<AppState>();
    if let Some(slot) = st.video.media.lock().unwrap().get_mut(deck) {
        *slot = DeckMedia::default();
    }
    let _ = app.emit("deck-media", MediaEvent { deck, media: None });
    crate::overlay::tell(app, deck);
}

pub fn settings(app: &AppHandle) -> VideoSettings {
    app.state::<AppState>().settings.lock().unwrap().video.clone()
}

pub fn is_open(app: &AppHandle, screen: Screen) -> bool {
    app.get_webview_window(screen.label()).is_some()
}

/// For the scripts: the windows, the effects on, the crossfader.
pub fn script_view(app: &AppHandle) -> crate::control::run::VideoView {
    let st = app.state::<AppState>();
    let fx = st.settings.lock().unwrap().video.fx.clone();
    let manual = *st.video.manual.lock().unwrap() as f64;
    crate::control::run::VideoView { open: is_open(app, Screen::Video), singer: is_open(app, Screen::Singer), fx, manual, slides: crate::slides::is_on(&st) }
}

fn view(app: &AppHandle) -> VideoView {
    let st = app.state::<AppState>();
    let manual = *st.video.manual.lock().unwrap();
    let media = st.video.all_media().into_iter().map(|m| crate::censor::shown(&st, m)).collect();
    VideoView {
        settings: settings(app),
        open: is_open(app, Screen::Video),
        singer: is_open(app, Screen::Singer),
        manual,
        media,
        transitions: TRANSITIONS,
        effects: EFFECTS,
        visuals: VISUALS,
        message: st.schedule.message(),
        slide: crate::slides::view(&st),
        overlays: st.video.overlays.all(),
    }
}

fn store(app: &AppHandle, s: VideoSettings) {
    let st = app.state::<AppState>();
    let s = s.cleaned();
    {
        let mut all = st.settings.lock().unwrap();
        all.video = s.clone();
        crate::settings::save(&st.paths.data, &all);
    }
    let _ = app.emit("video-settings", s);
    crate::slides::settings_changed(app);
}

/// Open or close a window (`None`: the other way round). On a thread of its
/// own: building a window from the main thread (a command, a key) would
/// deadlock on Windows.
pub fn window(app: &AppHandle, screen: Screen, open: Option<bool>) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("video-window".into()).spawn(move || {
        if let Err(e) = window_now(&app, screen, open) {
            log::warn!("{e}");
            let _ = app.emit("video-note", e);
        }
    });
    if let Err(e) = spawned {
        log::warn!("video window: {e}");
    }
}

fn window_now(app: &AppHandle, screen: Screen, open: Option<bool>) -> CmdResult<()> {
    let now = app.get_webview_window(screen.label());
    match (now, open) {
        (Some(w), Some(false) | None) => {
            w.close().map_err(|e| e.to_string())?;
        }
        (None, Some(true) | None) => {
            let w = WebviewWindowBuilder::new(app, screen.label(), WebviewUrl::App("index.html".into()))
                .title(screen.title())
                .inner_size(960.0, 540.0)
                .min_inner_size(320.0, 180.0)
                .background_color(tauri::window::Color(0, 0, 0, 255))
                .build()
                .map_err(|e| format!("{}: не удалось открыть ({e})", screen.name()))?;
            let handle = app.clone();
            w.on_window_event(move |e| {
                if let WindowEvent::Destroyed = e {
                    log::info!("{} window closed", screen.label());
                    let _ = handle.emit(screen.event(), false);
                }
            });
            log::info!("{} window opened", screen.label());
            let _ = app.emit(screen.event(), true);
        }
        _ => {}
    }
    Ok(())
}

pub fn set_manual(app: &AppHandle, x: f32) {
    let st = app.state::<AppState>();
    *st.video.fade.lock().unwrap() = None;
    let x = x.clamp(0.0, 1.0);
    *st.video.manual.lock().unwrap() = x;
    let _ = app.emit("video-mix", x);
}

/// The transition button: the video crossfader to the other side.
pub fn transition(app: &AppHandle) {
    let st = app.state::<AppState>();
    let from = *st.video.manual.lock().unwrap();
    let to = if from < 0.5 { 1.0 } else { 0.0 };
    *st.video.fade.lock().unwrap() = Some(Fade { from, to, at: Instant::now() });
}

pub fn set_fx(app: &AppHandle, name: &str, on: Option<bool>) {
    if !EFFECTS.contains(&name) {
        return;
    }
    let mut s = settings(app);
    let has = s.fx.iter().any(|f| f == name);
    match (on.unwrap_or(!has), has) {
        (true, false) => s.fx.push(name.to_string()),
        (false, true) => s.fx.retain(|f| f != name),
        _ => return,
    }
    store(app, s);
}

/// From the status thread: move the transition along.
pub fn tick(app: &AppHandle, _snap: &EngineSnapshot) {
    let st = app.state::<AppState>();
    let x = {
        let mut fade = st.video.fade.lock().unwrap();
        let Some(f) = fade.as_ref() else { return };
        let k = (f.at.elapsed().as_secs_f64() / FADE_SECS).min(1.0) as f32;
        // Ease in and out.
        let e = k * k * (3.0 - 2.0 * k);
        let x = f.from + (f.to - f.from) * e;
        if k >= 1.0 {
            *fade = None;
        }
        x
    };
    *st.video.manual.lock().unwrap() = x;
    let _ = app.emit("video-mix", x);
}

/// The main window is going: the other windows go with it.
pub fn main_closed(app: &AppHandle) {
    for label in [WINDOW, SINGER_WINDOW] {
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.close();
        }
    }
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn video_get(app: AppHandle) -> VideoView {
    view(&app)
}

#[tauri::command]
pub fn video_set(app: AppHandle, settings: VideoSettings) {
    store(&app, settings);
}

#[tauri::command]
pub fn video_window(app: AppHandle, open: Option<bool>, screen: Option<Screen>) {
    window(&app, screen.unwrap_or(Screen::Video), open);
}

#[tauri::command]
pub fn video_fullscreen(app: AppHandle, on: Option<bool>, screen: Option<Screen>) -> CmdResult<()> {
    let screen = screen.unwrap_or(Screen::Video);
    let w = app.get_webview_window(screen.label()).ok_or(screen.not_open())?;
    let full = w.is_fullscreen().unwrap_or(false);
    let want = on.unwrap_or(!full);
    if want != full {
        w.set_fullscreen(want).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn video_mix(app: AppHandle, x: f32) {
    set_manual(&app, x);
}

#[tauri::command]
pub fn video_transition(app: AppHandle) {
    transition(&app);
}

/// The output window reports how it is doing: into the app's log, and to
/// the main window's video panel.
#[tauri::command]
pub fn video_log(app: AppHandle, message: String) {
    let message: String = message.chars().take(300).collect();
    log::info!("video window: {message}");
    let _ = app.emit("video-note", message);
}

/// The CD+G graphics of the track on `deck`: the file next to it, or the
/// one in its ZIP.
#[tauri::command]
pub fn deck_cdg(state: State<AppState>, deck: usize, track_id: u64) -> CmdResult<tauri::ipc::Response> {
    check_deck(deck)?;
    let path = {
        let media = state.video.media.lock().unwrap();
        let m = media.get(deck).ok_or("нет деки")?;
        if m.track_id != track_id || m.cdg.is_none() {
            return Err("нет графики CD+G".into());
        }
        PathBuf::from(&m.path)
    };
    let bytes = if zipped::is_zip(&path) {
        zipped::read_extra(&path, "cdg")
    } else {
        sidecar(&path, "cdg").and_then(|p| std::fs::read(p).ok())
    };
    bytes.map(tauri::ipc::Response::new).ok_or_else(|| "графика CD+G не прочиталась".into())
}

/// The cover of the track on `deck`.
#[tauri::command]
pub fn deck_cover(state: State<AppState>, deck: usize, track_id: u64) -> CmdResult<tauri::ipc::Response> {
    check_deck(deck)?;
    let path = {
        let media = state.video.media.lock().unwrap();
        let m = media.get(deck).ok_or("нет деки")?;
        if m.track_id != track_id || !m.cover {
            return Err("нет обложки".into());
        }
        m.path.clone()
    };
    let (bytes, _) = dj_engine::meta::read_cover(Path::new(&path)).ok_or("нет обложки")?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_drop_what_is_unknown() {
        let s: VideoSettings = serde_json::from_str(r#"{"mix":"smart","transition":"cube","fx":["negative","sparkles","negative"],"source":"hologram","lyrics":false}"#).unwrap();
        // (Written before there were slides.)
        assert_eq!(s.slides, crate::slides::Settings::default());
        let s = s.cleaned();
        assert_eq!((s.mix.as_str(), s.transition.as_str(), s.source.as_str()), ("audio", "fade", "visuals"));
        assert_eq!(s.fx, ["negative"]);
        assert!(!s.lyrics && s.titles);
        assert!(s.overlays, "written before there were overlays");
        let s: VideoSettings = serde_json::from_str(r#"{"source":"slides","slides":{"folder":"/s","every":0.5,"unit":"bars"}}"#).unwrap();
        let s = s.cleaned();
        assert_eq!((s.source.as_str(), s.slides.folder.as_deref(), s.slides.every), ("slides", Some("/s"), 1.0));
        assert_eq!(s.camera, "", "written before there was a camera");
        let s: VideoSettings = serde_json::from_str(r#"{"source":"camera","camera":"Камера FaceTime HD"}"#).unwrap();
        let s = s.cleaned();
        assert_eq!((s.source.as_str(), s.camera.as_str()), ("camera", "Камера FaceTime HD"));
    }

    #[test]
    fn only_a_chosen_camera_is_given_to_the_window() {
        use PermissionKind::*;
        assert_eq!(answer(Camera, true), PermissionResponse::Allow);
        assert_eq!(answer(Camera, false), PermissionResponse::Deny);
        for camera in [true, false] {
            assert_eq!(answer(Microphone, camera), PermissionResponse::Deny);
            assert_eq!(answer(ClipboardRead, camera), PermissionResponse::Default);
        }
        // Before the settings are there.
        assert_eq!(may(Camera, None), PermissionResponse::Deny);
    }

    #[test]
    fn decks_are_found_by_their_track() {
        let v = Video::default();
        for (deck, id) in [(1, 7), (3, 9)] {
            v.media.lock().unwrap()[deck] = DeckMedia { track_id: id, ..film_of("/m/Clip.MOV", "Clip".into(), "Me".into()) };
        }
        assert_eq!(v.decks_with("/m/Clip.MOV"), [1, 3]);
        assert!(v.has_path("/m/Clip.MOV") && !v.has_path("/m/Other.mp3"));
        assert!(!v.has_path(""), "an empty deck holds nothing");
        assert_eq!((v.track_on(3), v.track_on(0)), ((9, "/m/Clip.MOV".into()), (0, String::new())));
        // For the editor: the film, and nothing only a deck gives out.
        let m = film_of("/m/Clip.MOV", "Clip".into(), "Me".into());
        assert_eq!((m.video, m.cdg, m.lyrics, m.cover), (true, None, None, false));
        assert!(!film_of("/m/Song.mp3", String::new(), String::new()).video);
    }

    #[test]
    fn karaoke_files_next_to_the_track() {
        let dir = std::env::temp_dir().join(format!("djmode-video-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mp3 = dir.join("Song.mp3");
        std::fs::write(&mp3, b"not really").unwrap();
        std::fs::write(dir.join("Song.CDG"), [0u8; 24]).unwrap();
        std::fs::write(dir.join("Song.lrc"), "[00:01.00]Hello\n").unwrap();
        std::fs::write(dir.join("Song (2).lrc"), "[00:01.00]Other\n").unwrap();
        let m = media_of(&mp3, 7, "Song", "Me");
        // (Found by its own name on a disk that ignores case.)
        assert!(m.cdg.as_deref().is_some_and(|c| c.to_lowercase().ends_with("song.cdg")));
        assert_eq!(m.lyrics.as_deref(), Some("[00:01.00]Hello\n"));
        assert!(!m.video && !m.cover);
        for clip in ["Clip.MOV", "Clip.webm", "Clip.mkv"] {
            assert!(media_of(&dir.join(clip), 1, "", "").video, "{clip}");
        }
        assert!(!media_of(&dir.join("Song.mka"), 1, "", "").video, "sound alone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn karaoke_files_in_a_zip() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("djmode-video-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Me - Song.zip");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, data) in [("Song.mp3", &b"not really"[..]), ("Song.cdg", &[0u8; 24][..]), ("Song.lrc", &b"[00:01.00]Hello\n"[..])] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
        // A CD+G file next to the archive is not the archive's.
        std::fs::write(dir.join("Me - Song.cdg"), [1u8; 24]).unwrap();
        let m = media_of(&path, 7, "Song", "Me");
        assert_eq!(m.cdg, Some(format!("{}#Song.cdg", path.display())));
        assert_eq!(m.lyrics.as_deref(), Some("[00:01.00]Hello\n"));
        assert!(!m.video && !m.cover);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
