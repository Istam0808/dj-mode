//! Overlays: texts, pictures and clips the DJ puts over a track's picture in
//! the video editor, each at its time and place. Kept in the app data folder,
//! one file per track, named as the track's cue file; the track, the pictures
//! and the clips are never changed. The windows draw them.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::cache::fnv1a;
use crate::commands::CmdResult;
use crate::slides::PICTURES;
use crate::video::{film_of, has_ext, DeckMedia};
use crate::{AppState, UI_DECKS};

const FOLDER: &str = "overlays";
/// The files this version writes.
const FORMAT: u64 = 1;
/// Clips every system's web view plays: macOS shows no picture from an MKV,
/// so this is not `video::VIDEO_EXTENSIONS`.
const CLIPS: &[&str] = &["mp4", "m4v", "mov"];
/// Files people take for a clip or a picture, to say what would do instead.
const OTHER_CLIPS: &[&str] = &["webm", "mkv", "avi", "wmv", "mpg", "mpeg", "ts", "m2ts", "mts", "flv", "ogv", "3gp"];
const OTHER_PICTURES: &[&str] = &["heic", "heif", "tif", "tiff", "svg", "avif", "ico", "psd"];
const MAX_COUNT: usize = 64;
const MAX_TEXT: usize = 500;
/// The shortest an overlay is on the screen, seconds.
pub const SHORTEST: f64 = 0.1;

const PICTURE_TYPES: &str = "Подойдут PNG, JPG, GIF, WebP или BMP";
const CLIP_TYPES: &str = "Подойдут MP4, M4V или MOV";
const TYPES: &str = "Подойдут картинки PNG, JPG, GIF, WebP, BMP и клипы MP4, M4V, MOV";
const NOT_ALL: &str = "Файл вставок повреждён или из новой версии: здесь может быть не всё. При сохранении он останется рядом (.bad)";

/// How it comes in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Anim {
    #[default]
    None,
    Rise,
    Slide,
    Zoom,
    /// Letter by letter: texts only.
    Type,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Font {
    #[default]
    Sans,
    Serif,
    Display,
    Mono,
}

/// What a clip shorter than its place does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fill {
    #[default]
    Loop,
    Hold,
    Stretch,
}

/// One overlay. The later in the list, the higher on the screen.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Overlay {
    /// Seconds of the track.
    pub start: f64,
    pub end: f64,
    /// The centre, 0 to 1 of a 16:9 frame inscribed in the screen.
    pub x: f64,
    pub y: f64,
    /// A text: its letters by the frame's height; a picture or a clip: its
    /// width by the frame's.
    pub size: f64,
    /// Seconds.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    #[serde(default)]
    pub anim: Anim,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum What {
    Text {
        text: String,
        /// "#rrggbb".
        #[serde(default = "white")]
        color: String,
        #[serde(default)]
        outline: Option<String>,
        #[serde(default)]
        font: Font,
    },
    Image {
        path: String,
    },
    Video {
        path: String,
        /// Where in the clip it begins, seconds.
        #[serde(default)]
        from: f64,
        #[serde(default)]
        fill: Fill,
    },
}

fn white() -> String {
    "#ffffff".into()
}

impl Overlay {
    /// The picture or the clip it shows.
    fn file(&self) -> Option<&str> {
        match &self.what {
            What::Text { .. } => None,
            What::Image { path } | What::Video { path, .. } => Some(path),
        }
    }
}

// ------------------------------------------------------------- checking --

fn clock(t: f64) -> String {
    let t = t.max(0.0) as u64;
    format!("{}:{:02}", t / 60, t % 60)
}

/// "#rrggbb" in small letters.
fn color(s: &str) -> Option<String> {
    crate::cues::rgb(s).map(|_| s.to_ascii_lowercase())
}

/// One overlay fit to be kept and shown, or what is wrong with it.
fn checked(mut o: Overlay) -> Result<Overlay, String> {
    let at = clock(o.start);
    let from = if let What::Video { from, .. } = &o.what { *from } else { 0.0 };
    if [o.start, o.end, o.x, o.y, o.size, o.fade_in, o.fade_out, from].iter().any(|n| !n.is_finite()) {
        return Err(format!("Вставка на {at}: неверное число"));
    }
    o.start = o.start.max(0.0);
    o.end = o.end.max(o.start + SHORTEST);
    // A little way off the screen is a place, too.
    (o.x, o.y) = (o.x.clamp(-0.5, 1.5), o.y.clamp(-0.5, 1.5));
    o.size = o.size.clamp(0.02, 1.5);
    (o.fade_in, o.fade_out) = (o.fade_in.clamp(0.0, 30.0), o.fade_out.clamp(0.0, 30.0));
    if o.anim == Anim::Type && o.file().is_some() {
        o.anim = Anim::None;
    }
    match &mut o.what {
        What::Text { text, color: ink, outline, .. } => {
            let plain = text.replace("\r\n", "\n").replace('\t', " ");
            *text = plain.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_TEXT).collect();
            if text.trim().is_empty() {
                return Err(format!("Надпись на {at} пустая: впишите текст или удалите её"));
            }
            *ink = color(ink).unwrap_or_else(white);
            *outline = outline.as_deref().and_then(color);
        }
        What::Image { path } if !has_ext(Path::new(path), PICTURES) => return Err(format!("Картинка на {at}: {}", lower_first(PICTURE_TYPES))),
        What::Video { path, .. } if !has_ext(Path::new(path), CLIPS) => return Err(format!("Клип на {at}: {}", lower_first(CLIP_TYPES))),
        What::Image { .. } => {}
        What::Video { from, .. } => *from = from.max(0.0),
    }
    Ok(o)
}

/// A sentence put after a colon.
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

/// The overlays as they are kept: numbers brought into their limits, words
/// and files that cannot be shown refused (in words for the DJ).
pub fn cleaned(list: Vec<Overlay>) -> Result<Vec<Overlay>, String> {
    if list.len() > MAX_COUNT {
        return Err(format!("Больше {MAX_COUNT} вставок на трек не поместится"));
    }
    list.into_iter().map(checked).collect()
}

// ---------------------------------------------------------------- files --

/// Read and written on several threads.
static FILES: Mutex<()> = Mutex::new(());

/// The track's file (its cues are in a file of the same name).
fn file(data: &Path, track: &str) -> PathBuf {
    data.join(FOLDER).join(format!("{:016x}.json", fnv1a(&[track.as_bytes()])))
}

/// What is in a file.
struct Kept {
    /// The overlays this version can show.
    overlays: Vec<Overlay>,
    /// That is all there was.
    whole: bool,
    /// They came from the original of a cleaned track (`hand_over`), and
    /// nobody changed them since.
    moved: bool,
}

/// Do it again a little later if it fails: on Windows a backup or an
/// antivirus may hold a file for a moment.
fn patiently<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..3 {
        match f() {
            Err(e) if e.kind() != ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(40)),
            done => return done,
        }
    }
    f()
}

/// An error: there is a file, and what is in it is not known.
fn read(file: &Path) -> std::io::Result<Kept> {
    let bytes = match patiently(|| std::fs::read(file)) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Kept { overlays: Vec::new(), whole: true, moved: false }),
        Err(e) => {
            log::warn!("overlays {} unreadable: {e}", file.display());
            return Err(e);
        }
    };
    let kept: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let Some(entries) = kept["overlays"].as_array() else {
        log::warn!("overlays {}: not a file of overlays", file.display());
        return Ok(Kept { overlays: Vec::new(), whole: false, moved: false });
    };
    let mut whole = kept["v"].as_u64() == Some(FORMAT) && entries.len() <= MAX_COUNT;
    // Each on its own: one of a newer version, or damaged, costs itself only.
    let good = entries.iter().take(MAX_COUNT).filter_map(|e| {
        let o = Overlay::deserialize(e).map_err(|e| e.to_string()).and_then(checked);
        o.inspect_err(|why| {
            log::warn!("overlays {}: one skipped: {why}", file.display());
            whole = false;
        })
        .ok()
    });
    let overlays = good.collect();
    Ok(Kept { overlays, whole, moved: kept["moved"] == true })
}

/// The overlays of a track, and whether those are all that its file has. An
/// error (in words for the DJ): they are there, but cannot be read now, so
/// nothing should be put in their place.
pub fn find(data: &Path, track: &str) -> Result<(Vec<Overlay>, bool), String> {
    let _one = FILES.lock().unwrap_or_else(|e| e.into_inner());
    read(&file(data, track)).map(|k| (k.overlays, k.whole)).map_err(|e| format!("Вставки не прочитались: {e}"))
}

/// The overlays of a track that can be shown.
pub fn load(data: &Path, track: &str) -> Vec<Overlay> {
    find(data, track).map(|(overlays, _)| overlays).unwrap_or_default()
}

/// Keep the overlays of a track (none: its file goes). What was in the file
/// and could not be read stays beside it as `.json.bad`.
pub fn save(data: &Path, track: &str, list: &[Overlay]) -> Result<(), String> {
    write(data, track, list, false)
}

/// The overlays of a cleaned track, from its original. Those of an earlier
/// copy under the same name go, but not what the DJ put on that copy by hand:
/// it stays if the original has none, and otherwise is kept beside the new
/// ones as `.json.old`.
pub fn hand_over(data: &Path, track: &str, list: &[Overlay]) -> Result<(), String> {
    write(data, track, list, true)
}

fn write(data: &Path, track: &str, list: &[Overlay], moved: bool) -> Result<(), String> {
    #[derive(Serialize)]
    struct File<'a> {
        v: u64,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        moved: bool,
        overlays: &'a [Overlay],
    }
    let _one = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let file = file(data, track);
    let tmp = file.with_extension("json.tmp");
    let put = || -> std::io::Result<()> {
        let was = read(&file);
        let by_hand = was.as_ref().map_or(true, |k| !k.moved && !(k.whole && k.overlays.is_empty()));
        if moved && by_hand && list.is_empty() {
            log::info!("overlays {}: made on the copy itself, left as they are", file.display());
            return Ok(());
        }
        if !list.is_empty() {
            // Write beside, then move into place: a crash never leaves half a file.
            std::fs::create_dir_all(data.join(FOLDER))?;
            std::fs::write(&tmp, serde_json::to_vec_pretty(&File { v: FORMAT, moved, overlays: list })?)?;
        }
        let aside = match &was {
            Ok(k) if k.whole => (moved && by_hand && k.overlays != list).then_some("json.old"),
            _ => Some("json.bad"),
        };
        if let Some(ext) = aside {
            let old = file.with_extension(ext);
            std::fs::rename(&file, &old)?;
            log::warn!("the overlays as they were are kept as {}", old.display());
        }
        if !list.is_empty() {
            return std::fs::rename(&tmp, &file);
        }
        std::fs::remove_file(&file).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })
    };
    put().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        log::warn!("overlays {} not saved: {e}", file.display());
        format!("Вставки не сохранились: {e}")
    })
}

// ------------------------------------------------------------- the decks --

/// What the windows show over the picture of one deck's track.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckOverlays {
    pub track_id: u64,
    pub overlays: Vec<Overlay>,
}

#[derive(Clone, Serialize)]
struct OverlaysEvent<'a> {
    deck: usize,
    #[serde(flatten)]
    now: &'a DeckOverlays,
}

/// The overlays the windows were told of, by deck, and how many times each
/// deck was asked about: getting them ready may take long (a sleeping disk),
/// and only the last to ask is right about what is there now.
#[derive(Default)]
pub struct Decks(Mutex<[(u64, DeckOverlays); UI_DECKS]>);

impl Decks {
    pub fn all(&self) -> Vec<DeckOverlays> {
        self.0.lock().unwrap().iter().map(|(_, o)| o.clone()).collect()
    }

    /// The deck's track or its overlays changed: a number for `put`.
    fn ask(&self, deck: usize) -> Option<u64> {
        let mut all = self.0.lock().unwrap();
        let (asked, _) = all.get_mut(deck)?;
        *asked += 1;
        Some(*asked)
    }

    /// What was found for `turn`, unless somebody asked after it. `tell` is
    /// called under the lock, so that the windows hear of things in order.
    fn put(&self, deck: usize, turn: u64, found: DeckOverlays, tell: impl FnOnce(&DeckOverlays)) {
        let mut all = self.0.lock().unwrap();
        if let Some((_, now)) = all.get_mut(deck).filter(|(asked, _)| *asked == turn) {
            *now = found;
            tell(now);
        }
    }
}

/// A disk that answers sooner is awake.
const AWAKE: Duration = Duration::from_millis(100);

/// Whether a file is there; `give` lets the windows read it. One that is not
/// there yet is given out too: its disk may be plugged in before the file is
/// due. But `give` asks the disk again with the list of all such files
/// locked, so not after a slow answer or none, or all pictures would wait.
fn offer(path: &str, give: impl FnOnce(&Path)) -> bool {
    let asked = Instant::now();
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => {
            give(Path::new(path));
            true
        }
        Err(e) if e.kind() == ErrorKind::NotFound && asked.elapsed() < AWAKE => {
            // The scope looks at a file by its real path, and cannot ask for
            // that one yet.
            if cfg!(windows) { give(Path::new(&verbatim(path))) } else { give(Path::new(path)) }
            false
        }
        _ => false,
    }
}

/// The real path of a file as Windows writes it.
fn verbatim(path: &str) -> String {
    let path = path.replace('/', "\\");
    match path.strip_prefix(r"\\") {
        Some(rest) if rest.starts_with(r"?\") => path,
        Some(share) => format!(r"\\?\UNC\{share}"),
        None => format!(r"\\?\{path}"),
    }
}

/// Let the windows read a file; whether it is there now.
fn allow(app: &AppHandle, path: &str) -> bool {
    offer(path, |p| {
        if let Err(e) = app.asset_protocol_scope().allow_file(p) {
            log::warn!("{path}: the windows may not read it: {e}");
        }
    })
}

/// The track of `deck` changed, or its overlays did: tell the windows, on
/// another thread (the pictures may be on a slow or sleeping disk).
pub fn tell(app: &AppHandle, deck: usize) {
    let Some(turn) = app.state::<AppState>().video.overlays.ask(deck) else { return };
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let (track_id, path) = st.video.track_on(deck);
        let overlays = if path.is_empty() { Vec::new() } else { load(&st.paths.data, &path) };
        for f in overlays.iter().filter_map(Overlay::file) {
            allow(&app, f);
        }
        st.video.overlays.put(deck, turn, DeckOverlays { track_id, overlays }, |now| {
            let _ = app.emit("deck-overlays", OverlaysEvent { deck, now });
        });
    });
}

// ------------------------------------------------------------- commands --

/// What the video editor opens with.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayInfo {
    pub overlays: Vec<Overlay>,
    /// Their files that are not there.
    pub missing: Vec<String>,
    /// The track's film, if it has one.
    pub media: DeckMedia,
    /// What to tell the DJ about their file.
    pub note: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
}

/// A file chosen for an overlay.
#[derive(Serialize)]
pub struct OverlayMedia {
    pub kind: MediaKind,
}

/// What an overlay can make of the file, going by its name.
fn kind_of(path: &Path) -> Result<MediaKind, &'static str> {
    if has_ext(path, PICTURES) {
        Ok(MediaKind::Image)
    } else if has_ext(path, CLIPS) {
        Ok(MediaKind::Video)
    } else if has_ext(path, OTHER_PICTURES) {
        Err(PICTURE_TYPES)
    } else if has_ext(path, OTHER_CLIPS) {
        Err(CLIP_TYPES)
    } else {
        Err(TYPES)
    }
}

/// On a thread that may wait for a disk.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// A track's overlays, for the editor; it may read their files and the film.
#[tauri::command]
pub async fn overlays_get(app: AppHandle, path: String) -> CmdResult<OverlayInfo> {
    blocking(move || {
        let st = app.state::<AppState>();
        crate::lyrics::known(&st, &path)?;
        let (overlays, whole) = find(&st.paths.data, &path)?;
        let mut missing: Vec<String> = Vec::new();
        for f in overlays.iter().filter_map(Overlay::file) {
            if !missing.iter().any(|m| m == f) && !allow(&app, f) {
                missing.push(f.to_string());
            }
        }
        let (title, artist) = match st.db.track(&path) {
            Some(t) => (t.title, t.artist),
            // (Dropped on a deck from outside the library.)
            None => st.video.all_media().into_iter().find(|m| m.path == path).map(|m| (m.title, m.artist)).unwrap_or_default(),
        };
        let media = film_of(&path, title, artist);
        if media.video {
            allow(&app, &path);
        }
        Ok(OverlayInfo { overlays, missing, media, note: (!whole).then_some(NOT_ALL) })
    })
    .await
}

/// Keep a track's overlays; the decks holding it show them at once. (An
/// error is a whole sentence for the DJ.)
#[tauri::command]
pub async fn overlays_save(app: AppHandle, path: String, overlays: Vec<Overlay>) -> CmdResult<()> {
    blocking(move || {
        let st = app.state::<AppState>();
        crate::lyrics::known(&st, &path)?;
        let overlays = cleaned(overlays)?;
        save(&st.paths.data, &path, &overlays)?;
        log::info!("overlays: {} saved for {path}", overlays.len());
        for deck in st.video.decks_with(&path) {
            tell(&app, deck);
        }
        Ok(())
    })
    .await
}

/// What a file is to an overlay: the editor may show it then.
#[tauri::command]
pub async fn overlay_media(app: AppHandle, path: String) -> CmdResult<OverlayMedia> {
    blocking(move || {
        let kind = kind_of(Path::new(&path))?;
        if !allow(&app, &path) {
            let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(format!("Файла нет: {name}"));
        }
        Ok(OverlayMedia { kind })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A data folder of the test's own.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-overlays-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        n.sort();
        n
    }

    /// One of each kind, as the page sends them and the file keeps them.
    fn sample() -> Value {
        json!([
            { "kind": "text", "start": 12.0, "end": 20.5, "x": 0.5, "y": 0.8, "size": 0.09, "fadeIn": 0.4, "fadeOut": 0.4, "anim": "rise",
              "text": "С днём рождения!\nАня", "color": "#ffffff", "outline": "#000000", "font": "sans" },
            { "kind": "image", "start": 0.0, "end": 200.0, "x": 0.9, "y": 0.1, "size": 0.15, "fadeIn": 1.0, "fadeOut": 1.0, "anim": "none", "path": "/п/logo.PNG" },
            { "kind": "video", "start": 60.0, "end": 75.0, "x": 0.5, "y": 0.5, "size": 1.0, "fadeIn": 0.5, "fadeOut": 0.5, "anim": "none",
              "path": "/п/clip.mp4", "from": 3.5, "fill": "loop" }
        ])
    }

    fn list(v: Value) -> Vec<Overlay> {
        serde_json::from_value(v).unwrap()
    }

    /// A text at 1:05, with some of it changed.
    fn text(change: impl Fn(&mut Overlay)) -> Overlay {
        let mut o = list(json!([{ "kind": "text", "start": 65, "end": 70, "x": 0.5, "y": 0.5, "size": 0.1, "text": "Привет" }])).remove(0);
        change(&mut o);
        o
    }

    fn one(o: Overlay) -> Result<Overlay, String> {
        cleaned(vec![o]).map(|mut l| l.remove(0))
    }

    #[test]
    fn overlays_are_kept_as_the_page_sends_them() {
        let dir = folder("round");
        let all = list(sample());
        assert_eq!(serde_json::to_value(&all).unwrap(), sample());
        assert_eq!(cleaned(all.clone()).unwrap(), all, "nothing to put right");
        save(&dir, "/m/a.mp3", &all).unwrap();
        assert_eq!(load(&dir, "/m/a.mp3"), all);
        assert_eq!(find(&dir, "/m/a.mp3"), Ok((all.clone(), true)));
        assert_eq!(find(&dir, "/m/b.mp3"), Ok((vec![], true)));
        // The file: its number, and the list.
        let f = file(&dir, "/m/a.mp3");
        let kept: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(kept, json!({ "v": 1, "overlays": sample() }));
        // Named as the cues of the same track, and nothing else beside it.
        crate::cues::save_key(&dir, Path::new("/m/a.mp3"), Some("8A"));
        assert_eq!(names(&dir.join(FOLDER)), names(&dir.join("cues")));
        // All taken off: no file. Again: nothing to do.
        save(&dir, "/m/a.mp3", &[]).unwrap();
        assert!(!f.exists());
        save(&dir, "/m/a.mp3", &[]).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn what_may_be_left_out() {
        let o = text(|_| ());
        assert_eq!((o.fade_in, o.fade_out, o.anim), (0.0, 0.0, Anim::None));
        assert_eq!(o.what, What::Text { text: "Привет".into(), color: "#ffffff".into(), outline: None, font: Font::Sans });
        let clip = list(json!([{ "kind": "video", "start": 1, "end": 2, "x": 0, "y": 0, "size": 1, "path": "a.mov", "laterAdded": 5 }]));
        assert_eq!(clip[0].what, What::Video { path: "a.mov".into(), from: 0.0, fill: Fill::Loop });
    }

    #[test]
    fn one_that_cannot_be_read_costs_itself_only() {
        let dir = folder("bad");
        let f = file(&dir, "a");
        std::fs::create_dir_all(dir.join(FOLDER)).unwrap();
        let mut all = sample();
        let odd = [
            json!({ "kind": "hologram", "start": 1, "end": 2, "x": 0, "y": 0, "size": 1 }),
            json!({ "kind": "image", "start": 1, "end": 2, "x": 0, "y": 0, "size": 1, "path": "a.mkv" }),
            json!({ "kind": "text", "start": null, "end": 2, "x": 0, "y": 0, "size": 1, "text": "a" }),
            json!(5),
        ];
        for (i, o) in odd.into_iter().enumerate() {
            all.as_array_mut().unwrap().insert(i, o);
        }
        let was = serde_json::to_vec(&json!({ "v": 1, "overlays": all })).unwrap();
        std::fs::write(&f, &was).unwrap();
        assert_eq!(find(&dir, "a"), Ok((list(sample()), false)), "the editor says that it is not all");
        assert_eq!(std::fs::read(&f).unwrap(), was, "reading changes nothing");
        // Saved over: what was there is not lost.
        let bad = f.with_extension("json.bad");
        save(&dir, "a", &list(sample())[..1]).unwrap();
        assert_eq!(load(&dir, "a").len(), 1);
        assert_eq!(std::fs::read(&bad).unwrap(), was);
        std::fs::remove_file(&bad).unwrap();
        // A file that is good leaves no copy.
        save(&dir, "a", &list(sample())).unwrap();
        assert!(!bad.exists());
        // Half a file, another file, one of a newer version; saved or cleared.
        let newer = serde_json::to_vec(&json!({ "v": 2, "overlays": sample() })).unwrap();
        for (was, count) in [(&newer[..newer.len() / 2], 0), (b"", 0), (b"[1, 2]", 0), (b"{\"v\":1}", 0), (&newer, 3)] {
            for left in [0, 1] {
                std::fs::write(&f, was).unwrap();
                let (found, whole) = find(&dir, "a").unwrap();
                assert_eq!((found.len(), whole), (count, false));
                save(&dir, "a", &list(sample())[..left]).unwrap();
                assert_eq!((load(&dir, "a").len(), f.exists()), (left, left > 0));
                assert_eq!(std::fs::read(&bad).unwrap(), was);
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An empty list instead would be saved over the overlays.
    #[test]
    fn a_file_that_cannot_be_read_now_is_not_an_empty_one() {
        let dir = folder("held");
        // (A folder where the file should be.)
        let f = file(&dir, "a");
        std::fs::create_dir_all(&f).unwrap();
        let e = find(&dir, "a").unwrap_err();
        assert!(e.starts_with("Вставки не прочитались: "), "{e}");
        assert_eq!(load(&dir, "a"), [], "a deck plays without them");
        hand_over(&dir, "a", &[]).unwrap();
        assert!(f.is_dir());
        std::fs::remove_dir_all(&dir).ok();

        // Held for a moment only: asked again. One that is not there is not.
        let mut asked = 0;
        let mut ask = |fails: usize, kind: ErrorKind| {
            asked = 0;
            let got = patiently(|| {
                asked += 1;
                if asked > fails { Ok(()) } else { Err(kind.into()) }
            });
            (got.is_ok(), asked)
        };
        assert_eq!(ask(0, ErrorKind::PermissionDenied), (true, 1));
        assert_eq!(ask(2, ErrorKind::PermissionDenied), (true, 3));
        assert_eq!(ask(9, ErrorKind::PermissionDenied), (false, 4));
        assert_eq!(ask(1, ErrorKind::NotFound), (false, 1));
    }

    #[test]
    fn what_was_made_on_a_copy_is_not_lost_with_the_next_one() {
        let dir = folder("copies");
        let (all, f) = (list(sample()), file(&dir, "copy"));
        let (old, bad) = (f.with_extension("json.old"), f.with_extension("json.bad"));
        let is = |want: &[Overlay], beside: bool| {
            assert_eq!(load(&dir, "copy"), want);
            assert_eq!((old.exists(), bad.exists()), (beside, false));
        };
        // From the original, time after time: the last ones, and none if it has none.
        for (n, left) in [(3, 3), (2, 2), (0, 0), (1, 1)] {
            hand_over(&dir, "copy", &all[..n]).unwrap();
            is(&all[..left], false);
        }
        // Changed on the copy: left alone while there is nothing to put there,
        // kept beside otherwise.
        save(&dir, "copy", &all[1..]).unwrap();
        hand_over(&dir, "copy", &[]).unwrap();
        is(&all[1..], false);
        let made = std::fs::read(&f).unwrap();
        hand_over(&dir, "copy", &all[..1]).unwrap();
        is(&all[..1], true);
        assert_eq!(std::fs::read(&old).unwrap(), made);
        // The next one does not take the place of what is kept.
        hand_over(&dir, "copy", &all[..2]).unwrap();
        is(&all[..2], true);
        assert_eq!(std::fs::read(&old).unwrap(), made);
        // Half a file: nobody knows whose it was.
        std::fs::write(&f, &made[..made.len() / 2]).unwrap();
        hand_over(&dir, "copy", &[]).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), made[..made.len() / 2]);
        hand_over(&dir, "copy", &all).unwrap();
        assert_eq!((load(&dir, "copy"), std::fs::read(&bad).unwrap()), (all, made[..made.len() / 2].to_vec()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_told_of() {
        let dir = folder("closed");
        // (A file where the folder should be.)
        std::fs::write(dir.join(FOLDER), "x").unwrap();
        let e = save(&dir, "a", &list(sample())).unwrap_err();
        assert!(e.starts_with("Вставки не сохранились: "), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn numbers_and_words_are_brought_into_limits() {
        let o = one(text(|o| {
            (o.start, o.end) = (-3.0, -5.0);
            (o.x, o.y, o.size) = (-9.0, 9.0, 0.0);
            (o.fade_in, o.fade_out) = (-1.0, 99.0);
            o.anim = Anim::Type;
        }))
        .unwrap();
        assert_eq!((o.start, o.end, o.x, o.y, o.size), (0.0, 0.1, -0.5, 1.5, 0.02));
        assert_eq!((o.fade_in, o.fade_out, o.anim), (0.0, 30.0, Anim::Type));
        assert_eq!(one(text(|o| o.size = 40.0)).unwrap().size, 1.5);
        for bad in [f64::NAN, f64::INFINITY] {
            assert_eq!(one(text(|o| o.x = bad)).unwrap_err(), "Вставка на 1:05: неверное число");
        }

        let words = |t: &str, ink: &str, edge: Option<&str>| {
            one(text(|o| o.what = What::Text { text: t.into(), color: ink.into(), outline: edge.map(Into::into), font: Font::Mono })).map(|o| o.what)
        };
        let kept = |t: &str, ink: &str, edge: Option<&str>| Ok(What::Text { text: t.into(), color: ink.into(), outline: edge.map(Into::into), font: Font::Mono });
        assert_eq!(words("  Раз\r\nдва\tтри\u{7}", "#FFcc00", Some("#A0B0C0")), kept("  Раз\nдва три", "#ffcc00", Some("#a0b0c0")));
        assert_eq!(words("a", "red", Some("url(x)")), kept("a", "#ffffff", None));
        assert_eq!(words(&"я".repeat(600), "#000000", None), kept(&"я".repeat(500), "#000000", None));
        assert_eq!(words(" \n ", "#000000", None).unwrap_err(), "Надпись на 1:05 пустая: впишите текст или удалите её");

        // Letter by letter is for letters; a clip does not begin before its start.
        let mut l = list(sample());
        l[1].anim = Anim::Type;
        l[2].anim = Anim::Type;
        l[2].what = What::Video { path: "c.MOV".into(), from: -2.0, fill: Fill::Stretch };
        let l = cleaned(l).unwrap();
        assert_eq!((l[1].anim, l[2].anim), (Anim::None, Anim::None));
        assert_eq!(l[2].what, What::Video { path: "c.MOV".into(), from: 0.0, fill: Fill::Stretch });

        assert_eq!(cleaned(vec![text(|_| ()); 64]).unwrap().len(), 64);
        assert_eq!(cleaned(vec![text(|_| ()); 65]).unwrap_err(), "Больше 64 вставок на трек не поместится");
    }

    #[test]
    fn files_that_cannot_be_shown_are_refused() {
        let kind = |p: &str| kind_of(Path::new(p));
        for p in ["/a/b.png", "b.JPG", "b.jpeg", "b.gif", "b.webp", "b.bmp"] {
            assert_eq!(kind(p), Ok(MediaKind::Image), "{p}");
        }
        for p in ["/a/b.mp4", "b.M4V", "b.mov"] {
            assert_eq!(kind(p), Ok(MediaKind::Video), "{p}");
        }
        assert_eq!((kind("b.HEIC"), kind("b.webm"), kind("b.mkv")), (Err(PICTURE_TYPES), Err(CLIP_TYPES), Err(CLIP_TYPES)));
        assert_eq!((kind("b.txt"), kind("mp4"), kind("")), (Err(TYPES), Err(TYPES), Err(TYPES)));
        // Nor kept by a page that did not ask.
        let file = |what: What| one(text(|o| o.what = what.clone())).unwrap_err();
        assert_eq!(file(What::Image { path: "/etc/passwd".into() }), "Картинка на 1:05: подойдут PNG, JPG, GIF, WebP или BMP");
        assert_eq!(file(What::Video { path: "a.mkv".into(), from: 0.0, fill: Fill::Loop }), "Клип на 1:05: подойдут MP4, M4V или MOV");
    }

    /// A clip on a stick that is plugged in after the track was loaded is
    /// shown when its time comes.
    #[test]
    fn a_file_not_there_yet_is_given_out_too() {
        let dir = folder("give");
        let given = |p: &Path| {
            let mut to = None;
            let there = offer(p.to_str().unwrap(), |p| to = Some(p.to_path_buf()));
            (there, to)
        };
        let clip = dir.join("clip.mp4");
        let real = if cfg!(windows) { verbatim(clip.to_str().unwrap()).into() } else { clip.clone() };
        assert_eq!(given(&clip), (false, Some(real)));
        std::fs::write(&clip, "x").unwrap();
        assert_eq!(given(&clip), (true, Some(clip.clone())));
        // A folder is not a file; a disk that answers otherwise is left alone.
        assert_eq!(given(&dir), (false, None));
        #[cfg(unix)]
        assert_eq!(given(&clip.join("a.png")), (false, None));
        std::fs::remove_dir_all(&dir).ok();

        assert_eq!(verbatim(r"E:\Клипы\a.mp4"), r"\\?\E:\Клипы\a.mp4");
        assert_eq!(verbatim("E:/a.mp4"), r"\\?\E:\a.mp4");
        assert_eq!(verbatim(r"\\nas\dj\a.mp4"), r"\\?\UNC\nas\dj\a.mp4");
        assert_eq!(verbatim(r"\\?\E:\a.mp4"), r"\\?\E:\a.mp4");
    }

    #[test]
    fn the_windows_hear_the_last_of_a_deck() {
        let d = Decks::default();
        assert_eq!(d.all(), vec![DeckOverlays::default(); UI_DECKS]);
        let found = |track_id| DeckOverlays { track_id, overlays: list(sample()) };
        let mut told = Vec::new();
        // The second track was asked about while the first's pictures were
        // looked for on a slow disk; another deck has nothing to do with it.
        let (first, other) = (d.ask(1).unwrap(), d.ask(2).unwrap());
        let second = d.ask(1).unwrap();
        d.put(1, second, found(8), |o| told.push(o.track_id));
        d.put(1, first, found(7), |o| told.push(o.track_id));
        d.put(2, other, found(9), |o| told.push(o.track_id));
        assert_eq!(told, [8, 9]);
        assert_eq!(d.all().iter().map(|o| o.track_id).collect::<Vec<_>>(), [0, 8, 9, 0]);
        assert_eq!(d.ask(UI_DECKS), None);
        // As the page reads it.
        let now = found(8);
        assert_eq!(serde_json::to_value(OverlaysEvent { deck: 1, now: &now }).unwrap(), json!({ "deck": 1, "trackId": 8, "overlays": sample() }));
    }
}
