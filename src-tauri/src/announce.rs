//! Announcements: a phrase in the system's voice, or a sound file of the
//! user's, over the music in the hall or in the headphones only. Here a
//! phrase becomes sound; the engine mixes it (`dj_engine::announce`).
//! One at a time: a new one takes the place of the old one.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};
use std::time::SystemTime;

use dj_engine::decode::{decode_file, is_audio_file};
use dj_engine::{AnnounceCmd, Engine, Over, Track};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::CmdResult;
use crate::tts::{self, Voice};
use crate::AppState;

const MAX_TEXT: usize = 300;
pub const MAX_PHRASES: usize = 20;
/// A longer one is no announcement.
const MAX_SECS: f64 = 60.0;
/// Phrases kept ready to be said again.
const KEPT: usize = 4;

const NO_RUSSIAN: &str = "В системе нет русского голоса. macOS: Системные настройки → Универсальный доступ → «Чтение вслух» (раньше «Устный контент») → «Голос системы». \
    Windows: Параметры → Время и язык → Речь → Добавить голоса";
const TOO_LONG: &str = "Получилось длиннее минуты — сократите текст";
const NO_SOUND: &str = "Звук не работает — проверьте «Настройки» → «Звук»";

/// Languages written in Cyrillic: their voices read Russian, more or less.
const CYRILLIC: &[&str] = &["ru", "uk", "bg", "be", "kk", "mk", "sr"];
/// macOS lists its joke and robot voices with the others, in order of
/// names: "Albert" would be the first to speak English.
const ODD: &[&str] = &[
    "Albert", "Bad News", "Bahh", "Bells", "Boing", "Bubbles", "Cellos", "Good News", "Jester", "Organ", "Superstar", "Trinoids", "Whisper", "Wobble", "Zarvox",
    "Fred", "Junior", "Kathy", "Ralph", "Eddy", "Flo", "Grandma", "Grandpa", "Reed", "Rocko", "Sandy", "Shelley",
];

// ------------------------------------------------------------ settings --

/// Something to say: a text, or a sound file (`text` is its label then).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Phrase {
    pub text: String,
    pub file: Option<String>,
}

impl Phrase {
    /// In one line of words, not too long.
    pub fn cleaned(self) -> Self {
        let words = self.text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
        Phrase { text: words.chars().take(MAX_TEXT).collect::<String>().trim_end().into(), file: self.file.filter(|f| !f.trim().is_empty()) }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.file.is_none()
    }

    /// What to call it in a message.
    pub fn label(&self) -> String {
        let name = match &self.file {
            Some(f) if self.text.is_empty() => stem(f),
            _ => self.text.clone(),
        };
        if name.chars().count() > 30 { name.chars().take(29).collect::<String>().trim_end().to_string() + "…" } else { name }
    }
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// An id from the system's list; None: by the language of the text.
    pub voice: Option<String>,
    pub speed: f64,
    /// Semitones.
    pub pitch: f64,
    pub echo: bool,
    /// What the music does meanwhile.
    pub over: Over,
    /// How much quieter it gets.
    pub duck_db: f64,
    pub volume: f64,
    /// Ready ones; the action language counts them from 1.
    pub phrases: Vec<Phrase>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { voice: None, speed: 1.0, pitch: 0.0, echo: false, over: Over::Duck, duck_db: 12.0, volume: 0.8, phrases: Vec::new() }
    }
}

impl Settings {
    pub fn cleaned(self) -> Self {
        let d = Settings::default();
        let within = |v: f64, d: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Settings {
            voice: self.voice.filter(|v| !v.trim().is_empty()),
            speed: within(self.speed, d.speed, 0.6, 1.6),
            pitch: within(self.pitch, d.pitch, -6.0, 6.0),
            echo: self.echo,
            over: self.over,
            duck_db: within(self.duck_db, d.duck_db, 3.0, 24.0),
            volume: within(self.volume, d.volume, 0.0, 1.0),
            phrases: self.phrases.into_iter().map(Phrase::cleaned).filter(|p| !p.is_empty()).take(MAX_PHRASES).collect(),
        }
    }

    fn duck(&self) -> f32 {
        10f64.powf(-self.duck_db / 20.0) as f32
    }
}

// -------------------------------------------------------------- voices --

/// Most of the letters are Cyrillic.
fn cyrillic(text: &str) -> bool {
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let ours = text.chars().filter(|c| c.is_alphabetic() && matches!(c, '\u{400}'..='\u{52f}')).count();
    ours * 2 > letters
}

fn speaks(v: &Voice, lang: &str) -> bool {
    v.lang.split('-').next().is_some_and(|l| l.eq_ignore_ascii_case(lang))
}

/// The voice for `text`: the one chosen, or (none, or it was removed) by
/// the text's language.
fn pick<'a>(voices: &'a [Voice], chosen: Option<&str>, text: &str) -> CmdResult<&'a Voice> {
    let russian = cyrillic(text);
    if let Some(v) = chosen.and_then(|id| voices.iter().find(|v| v.id == id)) {
        // It would spell the text out for minutes.
        if russian && !CYRILLIC.iter().any(|l| speaks(v, l)) {
            return Err(format!("Голос «{}» не читает по-русски — выберите русский или «Авто»", v.name));
        }
        return Ok(v);
    }
    if russian {
        return voices.iter().find(|v| speaks(v, "ru")).ok_or_else(|| NO_RUSSIAN.into());
    }
    let sane = |v: &&Voice| !ODD.contains(&v.name.as_str());
    let english = || voices.iter().filter(|v| speaks(v, "en"));
    english()
        .filter(sane)
        .find(|v| v.lang.eq_ignore_ascii_case("en-US"))
        .or_else(|| english().find(sane))
        .or_else(|| english().next())
        .or(voices.first())
        .ok_or_else(|| "В системе нет ни одного голоса".into())
}

// -------------------------------------------------------------- making --

/// What a ready sound was made from.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    phrase: Phrase,
    /// When the phrase's file was changed.
    changed: Option<SystemTime>,
    voice: Option<String>,
    speed: f64,
    pitch: f64,
    echo: bool,
}

impl Key {
    fn new(phrase: &Phrase, s: &Settings) -> Key {
        let changed = phrase.file.as_ref().and_then(|f| std::fs::metadata(f).ok()?.modified().ok());
        // A file is played as it is: neither its label nor the voice
        // matter.
        let (phrase, voice, speed) = match &phrase.file {
            Some(_) => (Phrase { text: String::new(), ..phrase.clone() }, None, 1.0),
            None => (phrase.clone(), s.voice.clone(), s.speed),
        };
        Key { phrase, changed, voice, speed, pitch: s.pitch, echo: s.echo }
    }
}

#[derive(Default)]
pub struct Announce {
    /// Counts the requests: one that is no longer the last is dropped. Held
    /// while the engine gets its command, so a stop always comes after.
    ticket: Mutex<u64>,
    ready: Mutex<VecDeque<(Key, Arc<Track>)>>,
    /// One voice at a time.
    making: Mutex<()>,
    /// Voices being made or waited for.
    busy: Mutex<usize>,
}

impl Announce {
    fn next(&self) -> u64 {
        let mut t = self.ticket.lock().unwrap();
        *t += 1;
        *t
    }

    /// Request `mine` is still the last one.
    fn wanted(&self, mine: u64) -> bool {
        *self.ticket.lock().unwrap() == mine
    }

    /// Hand `mine` to the engine, unless something came after it.
    fn hand<T>(&self, mine: u64, f: impl FnOnce() -> T) -> Option<T> {
        let ticket = self.ticket.lock().unwrap();
        (*ticket == mine).then(f)
    }

    /// Nothing asked for before this will be handed over any more.
    fn stop<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut ticket = self.ticket.lock().unwrap();
        *ticket += 1;
        f()
    }

    fn kept(&self, key: &Key) -> Option<Arc<Track>> {
        self.ready.lock().unwrap().iter().find(|(k, _)| k == key).map(|(_, t)| t.clone())
    }

    fn keep(&self, key: Key, t: Arc<Track>) {
        let mut ready = self.ready.lock().unwrap();
        ready.push_front((key, t));
        ready.truncate(KEPT);
    }
}

/// «Готовлю голос…» while it lives.
struct Busy<'a>(&'a AppHandle);

#[derive(Clone, Copy, Serialize)]
struct StateEvent {
    busy: bool,
}

impl Busy<'_> {
    fn new(app: &AppHandle) -> Busy<'_> {
        Busy::count(app, 1);
        Busy(app)
    }

    fn count(app: &AppHandle, by: isize) {
        let st = app.state::<AppState>();
        let mut n = st.announce.busy.lock().unwrap();
        let was = *n > 0;
        *n = n.saturating_add_signed(by);
        // (Told under the lock: the last word is how things stand.)
        if was != (*n > 0) {
            let _ = app.emit("announce-state", StateEvent { busy: *n > 0 });
        }
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        Busy::count(self.0, -1);
    }
}

/// The phrase as sound, ready for the engine; None: no longer `wanted`
/// when its turn came. Slow: never on the status thread.
fn make(app: &AppHandle, phrase: &Phrase, wanted: &dyn Fn() -> bool) -> CmdResult<Option<Arc<Track>>> {
    if phrase.is_empty() {
        return Err("Напишите текст анонса".into());
    }
    let st = app.state::<AppState>();
    let s = st.settings.lock().unwrap().announce.clone();
    let key = Key::new(phrase, &s);
    if let Some(t) = st.announce.kept(&key) {
        return Ok(Some(t));
    }
    let _busy = Busy::new(app);
    let _one = st.announce.making.lock().unwrap();
    if !wanted() {
        return Ok(None);
    }
    // (The one before may have been the same.)
    if let Some(t) = st.announce.kept(&key) {
        return Ok(Some(t));
    }
    let (sound, silent) = match &phrase.file {
        Some(f) => (own_file(f)?, format!("В файле анонса тишина: {}", file_name(f))),
        None => (say_it(app, &phrase.text, &s)?, "Голос ничего не произнёс — проверьте текст".into()),
    };
    let t = Arc::new(dj_engine::announce::prepare(&sound, s.pitch, s.echo).ok_or(silent)?);
    st.announce.keep(key, t.clone());
    Ok(Some(t))
}

fn own_file(path: &str) -> CmdResult<Track> {
    let p = PathBuf::from(path);
    let name = file_name(path);
    if !p.is_absolute() || !p.is_file() {
        return Err(format!("Файл анонса не найден: {name}"));
    }
    if !is_audio_file(&p) {
        return Err(format!("Это не звуковой файл: {name}"));
    }
    let long = || format!("Файл анонса длиннее минуты: {name}");
    // By its header first: a mix of hours is not worth reading.
    if dj_engine::meta::read_meta(&p).duration > MAX_SECS + 1.0 {
        return Err(long());
    }
    let t = decode_file(&p).map_err(|e| format!("{name}: {}", crate::commands::decode_error(&e)))?;
    if t.duration() > MAX_SECS + 0.5 { Err(long()) } else { Ok(t) }
}

fn say_it(app: &AppHandle, text: &str, s: &Settings) -> CmdResult<Track> {
    let dir = app.state::<AppState>().paths.cache.with_file_name("announce");
    // What a run that was cut short left there.
    static SWEEP: Once = Once::new();
    SWEEP.call_once(|| drop(std::fs::remove_dir_all(&dir)));
    let voices = tts::voices()?;
    let voice = pick(&voices, s.voice.as_deref(), text)?;
    let wav = tts::speak(text, &voice.id, s.speed, &dir)?;
    let sound = decode_file(&wav);
    let _ = std::fs::remove_file(&wav);
    let t = sound.map_err(|e| {
        log::warn!("announcement: {e}");
        "Голос ничего не произнёс — проверьте текст"
    })?;
    if t.duration() > MAX_SECS {
        return Err(TOO_LONG.into());
    }
    if let Some(gone) = s.voice.as_ref().filter(|id| **id != voice.id) {
        crate::control::note(app, voice_gone(gone));
    }
    Ok(t)
}

/// The voice of this id was removed from the system.
fn voice_gone(id: &str) -> String {
    // Windows knows its voices by a place in the registry; their names went
    // with them.
    if id.contains('\\') {
        return "Выбранного голоса больше нет — взят другой".into();
    }
    format!("Голоса «{}» больше нет — взят другой", id.split(" (").next().unwrap_or(id))
}

// -------------------------------------------------------------- saying --

/// Why the headphones cannot be used, if they cannot.
fn no_phones(st: &AppState) -> Option<String> {
    let routing = st.settings.lock().unwrap().audio.routing;
    let outputs = st.engine.stream_info().map_or(0, |s| s.channels);
    (!crate::sandbox::has_phones(routing, outputs)).then(|| format!("Для наушников нужен отдельный выход: {}", crate::sandbox::PHONES))
}

/// Say it now, instead of what is being said: how many seconds it takes,
/// or 0 when another one or a stop came before it was ready.
fn say(app: &AppHandle, phrase: Phrase, phones: bool) -> CmdResult<f64> {
    let st = app.state::<AppState>();
    if let Some(why) = no_phones(&st).filter(|_| phones) {
        return Err(why);
    }
    let mine = st.announce.next();
    let wanted = || st.announce.wanted(mine);
    let sample = match make(app, &phrase.cleaned(), &wanted) {
        Ok(Some(t)) => t,
        Ok(None) => return Ok(0.0),
        // Nobody waits for it any more.
        Err(_) if !wanted() => return Ok(0.0),
        Err(e) => return Err(e),
    };
    let secs = sample.duration();
    let s = st.settings.lock().unwrap().announce.clone();
    let play = AnnounceCmd::Play { sample, phones, over: s.over, duck: s.duck(), volume: s.volume as f32 };
    match st.announce.hand(mine, || give(&st.engine, play)) {
        None => Ok(0.0),
        Some(given) => given.map(|_| secs),
    }
}

/// With no sound device open the phrase would lie in the queue and be said
/// whenever the sound comes back, long after its time.
fn give(engine: &Engine, play: AnnounceCmd) -> CmdResult<()> {
    if !engine.snapshot().running {
        return Err(NO_SOUND.into());
    }
    if engine.announce(play) { Ok(()) } else { Err("Звуковой движок занят — попробуйте ещё раз".into()) }
}

/// To the hall, from the scheduler or a script: they do not wait for the
/// voice, nor for what went wrong with it.
pub fn say_later(app: &AppHandle, phrase: Phrase, on_error: impl FnOnce(&AppHandle, String) + Send + 'static) {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = say(&handle, phrase, false) {
            log::warn!("announcement: {e}");
            on_error(&handle, e);
        }
    });
}

/// «Анонс «Встречаем…» не прозвучал: …».
pub fn not_said(phrase: &Phrase, why: &str) -> String {
    format!("Анонс «{}» не прозвучал: {why}", phrase.label())
}

/// `announce N` (from 0) or `announce_stop` (None).
pub fn by_script(app: &AppHandle, n: Option<usize>) {
    let st = app.state::<AppState>();
    let Some(n) = n else { return stop(&st) };
    let phrase = st.settings.lock().unwrap().announce.phrases.get(n).cloned();
    match phrase {
        Some(p) => say_later(app, p.clone(), move |app, e| crate::control::note(app, not_said(&p, &e))),
        None => crate::control::note(app, format!("Заготовки {} нет", n + 1)),
    }
}

/// What is said stops; what is still being made will not start.
fn stop(st: &AppState) {
    st.announce.stop(|| st.engine.announce(AnnounceCmd::Stop));
}

// ------------------------------------------------------------ commands --

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub settings: Settings,
    /// Why the headphones cannot be used, if they cannot.
    pub phones: Option<String>,
    pub busy: bool,
    /// macOS: its voices have terms of their own.
    pub mac: bool,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn announce_get(app: AppHandle) -> View {
    let st = app.state::<AppState>();
    let settings = st.settings.lock().unwrap().announce.clone().cleaned();
    let busy = *st.announce.busy.lock().unwrap() > 0;
    View { settings, phones: no_phones(&st), busy, mac: cfg!(target_os = "macos") }
}

/// The voices of the system, as they are now.
#[tauri::command]
pub async fn announce_voices() -> CmdResult<Vec<Voice>> {
    blocking(tts::voices).await
}

#[tauri::command]
pub fn announce_set(app: AppHandle, settings: Settings) -> Settings {
    let st = app.state::<AppState>();
    let new = settings.cleaned();
    let was = {
        let mut all = st.settings.lock().unwrap();
        let was = std::mem::replace(&mut all.announce, new.clone());
        crate::settings::save(&st.paths.data, &all);
        was
    };
    if was.volume != new.volume {
        st.engine.announce(AnnounceCmd::Volume(new.volume as f32));
    }
    let _ = app.emit("announce-settings", &new);
    new
}

#[tauri::command]
pub async fn announce_play(app: AppHandle, phrase: Phrase, phones: bool) -> CmdResult<f64> {
    blocking(move || say(&app, phrase, phones)).await
}

#[tauri::command]
pub fn announce_stop(app: AppHandle) {
    stop(&app.state::<AppState>());
}

/// Keep a phrase on a sampler pad: which one, in words.
#[tauri::command]
pub async fn announce_to_pad(app: AppHandle, phrase: Phrase) -> CmdResult<String> {
    blocking(move || {
        let phrase = phrase.cleaned();
        let t = make(&app, &phrase, &|| true)?.ok_or("Анонс не получился")?;
        let name = match &phrase.file {
            Some(f) if phrase.text.is_empty() => stem(f),
            _ => phrase.text,
        };
        crate::sampler::save_announcement(&app, &name, &t)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(name: &str, lang: &str) -> Voice {
        Voice { id: format!("{name} (id)"), name: name.into(), lang: lang.into() }
    }

    fn phrase(text: &str) -> Phrase {
        Phrase { text: text.into(), file: None }
    }

    #[test]
    fn a_voice_by_the_language_of_the_text() {
        let all = [
            voice("Albert", "en-US"),
            voice("Alice", "it-IT"),
            voice("Aman", "en-IN"),
            voice("Daria", "bg-BG"),
            voice("Fred", "en-US"),
            voice("Milena", "ru-RU"),
            voice("Samantha", "en-US"),
        ];
        let name = |chosen: Option<&str>, text: &str| pick(&all, chosen, text).map(|v| v.name.as_str());
        assert_eq!(name(None, "Встречаем именинницу!"), Ok("Milena"));
        assert_eq!(name(None, "DJ Ace и друзья на сцене"), Ok("Milena"), "mostly Russian");
        assert_eq!(name(None, "Happy birthday, Маша"), Ok("Samantha"));
        assert_eq!(name(None, "100!"), Ok("Samantha"), "no letters at all");
        // Chosen: it speaks, unless it cannot read the text.
        assert_eq!(name(Some("Daria (id)"), "Встречаем"), Ok("Daria"));
        assert_eq!(name(Some("Milena (id)"), "Happy birthday"), Ok("Milena"));
        assert_eq!(name(Some("Fred (id)"), "Привет").unwrap_err(), "Голос «Fred» не читает по-русски — выберите русский или «Авто»");
        // Removed since: as if none was.
        assert_eq!(name(Some("Yuri (id)"), "Привет"), Ok("Milena"));
        assert_eq!(pick(&all[..5], None, "Привет").unwrap_err(), NO_RUSSIAN);
        assert_eq!(pick(&all[..1], None, "Hi").unwrap().name, "Albert", "better than none");
        assert_eq!(pick(&all[1..2], None, "Hi").unwrap().name, "Alice");
        assert!(pick(&[], None, "Hi").is_err());
    }

    #[test]
    fn settings_are_checked() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.clone().cleaned(), s);
        assert!((s.duck() - 0.2512).abs() < 1e-4);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!((&json["duckDb"], &json["over"], &json["voice"]), (&12.0.into(), &"duck".into(), &serde_json::Value::Null));

        let long = "слово ".repeat(100);
        let s = Settings {
            voice: Some(" ".into()),
            speed: 9.0,
            pitch: -20.0,
            duck_db: f64::NAN,
            volume: 1.5,
            phrases: [phrase(" два \n слова\u{7} "), phrase(" \t"), phrase(&long)].into_iter().chain((0..30).map(|i| phrase(&format!("n{i}")))).collect(),
            ..Settings::default()
        }
        .cleaned();
        assert_eq!((s.voice, s.speed, s.pitch, s.duck_db, s.volume), (None, 1.6, -6.0, 12.0, 1.0));
        assert_eq!(s.phrases.len(), MAX_PHRASES);
        assert_eq!(s.phrases[0].text, "два слова");
        assert_eq!(s.phrases[1].text.chars().count(), 299, "three hundred, and no space at the end");
        assert_eq!(s.phrases[2].text, "n0");
    }

    #[test]
    fn a_file_needs_no_words() {
        let own = Phrase { text: "  ".into(), file: Some("/snd/Зовём к столу.wav".into()) }.cleaned();
        assert!(!own.is_empty());
        assert_eq!(own.label(), "Зовём к столу");
        assert_eq!(not_said(&own, "файла нет"), "Анонс «Зовём к столу» не прозвучал: файла нет");
        assert_eq!(phrase("Встречаем именинницу! Через пять минут — розыгрыш").label(), "Встречаем именинницу! Через п…");
        assert!(Phrase { text: String::new(), file: Some(" ".into()) }.cleaned().is_empty());
        // As the page and older files write it.
        let p: Phrase = serde_json::from_str(r#"{"text":"Привет"}"#).unwrap();
        assert_eq!(p, phrase("Привет"));
    }

    #[test]
    fn own_files_are_checked() {
        let dir = std::env::temp_dir().join(format!("djmode-announce-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = |n: &str| dir.join(n).to_string_lossy().into_owned();
        assert_eq!(own_file(&path("нет.wav")).err().unwrap(), "Файл анонса не найден: нет.wav");
        assert!(own_file("анонс.wav").err().unwrap().contains("не найден"), "never one by the app's own folder");
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(own_file(&path("a.txt")).err().unwrap(), "Это не звуковой файл: a.txt");
        std::fs::write(dir.join("bad.wav"), "x").unwrap();
        assert!(own_file(&path("bad.wav")).err().unwrap().starts_with("bad.wav: "));
        let wav = |n: &str, secs: usize| crate::sampler::write_wav(&dir.join(n), 8000, &vec![0.1; secs * 16000]).unwrap();
        wav("minute.wav", 60);
        wav("long.wav", 62);
        assert_eq!(own_file(&path("minute.wav")).unwrap().duration(), 60.0);
        assert_eq!(own_file(&path("long.wav")).err().unwrap(), "Файл анонса длиннее минуты: long.wav");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_last_request_is_the_one_heard() {
        let a = Announce::default();
        let first = a.next();
        assert!(a.wanted(first));
        // Another one while its voice is being made.
        let second = a.next();
        assert_eq!((a.wanted(first), a.hand(first, || ())), (false, None));
        assert_eq!(a.hand(second, || "said"), Some("said"));
        // A stop, too: a voice that is ready after it stays silent.
        let third = a.next();
        a.stop(|| ());
        assert_eq!((a.wanted(third), a.hand(third, || ())), (false, None));
    }

    #[test]
    fn nothing_is_said_later_when_there_is_no_sound_now() {
        let engine = Engine::new();
        let sample = Arc::new(Track::new(48000, vec![0.5; 9600]));
        let play = AnnounceCmd::Play { sample, phones: false, over: Over::Duck, duck: 0.25, volume: 1.0 };
        assert_eq!(give(&engine, play), Err(NO_SOUND.into()));
        // The sound comes back: silence.
        let mut out = vec![0.0; 9600];
        engine.render_offline(48000, &mut out);
        assert!(out.iter().all(|&x| x == 0.0) && !engine.snapshot().announce.playing);
    }

    #[test]
    fn a_voice_that_is_gone_is_called_by_its_name() {
        assert_eq!(voice_gone("Milena (Русский (Россия))"), "Голоса «Milena» больше нет — взят другой");
        assert_eq!(voice_gone("Yuri"), "Голоса «Yuri» больше нет — взят другой");
        let windows = r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech_OneCore\Voices\Tokens\MSTTS_V110_ruRU_IrinaM";
        assert_eq!(voice_gone(windows), "Выбранного голоса больше нет — взят другой");
    }

    #[test]
    fn what_was_made_is_kept_until_something_changes() {
        let a = Announce::default();
        let s = Settings::default();
        let t = || Arc::new(Track::new(48000, vec![0.0; 2]));
        let key = Key::new(&phrase("раз"), &s);
        a.keep(key.clone(), t());
        assert!(a.kept(&key).is_some());
        let other = |s: Settings| a.kept(&Key::new(&phrase("раз"), &s)).is_none();
        assert!(other(Settings { voice: Some("Milena".into()), ..s.clone() }));
        assert!(other(Settings { speed: 1.2, ..s.clone() }) && other(Settings { pitch: 1.0, ..s.clone() }) && other(Settings { echo: true, ..s.clone() }));
        assert!(!other(Settings { volume: 0.1, duck_db: 20.0, over: Over::None, ..s.clone() }), "that is the engine's");
        assert!(a.kept(&Key::new(&phrase("два"), &s)).is_none());
        // A few of them.
        for i in 0..KEPT {
            a.keep(Key::new(&phrase(&i.to_string()), &s), t());
        }
        assert!(a.kept(&key).is_none() && a.ready.lock().unwrap().len() == KEPT);
        // A file: by when it was changed, whatever it is called here.
        let path = std::env::temp_dir().join(format!("djmode-announce-key-{}.wav", std::process::id()));
        std::fs::write(&path, "1").unwrap();
        let file = |text: &str| Phrase { text: text.into(), file: Some(path.to_string_lossy().into_owned()) };
        let before = Key::new(&file("a"), &s);
        assert_eq!(before, Key::new(&file("b"), &Settings { speed: 1.5, ..s.clone() }));
        // (Windows changes the time of a file open for writing only.)
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        assert_ne!(before, Key::new(&file("a"), &s));
        std::fs::remove_file(&path).unwrap();
    }
}
