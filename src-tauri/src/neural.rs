//! Optional neural networks. The app carries none: the DJ presses
//! «Скачать» and their files come from the page named in [`MODELS`], or the
//! DJ picks files of his own. Either way a file is used only if its SHA-256
//! is the one written here. From then on all of it happens on this computer:
//! nothing about the user or the tracks is ever sent.
//!
//! Now there is one: the voice for the stems (see [`crate::vocals`]).

use std::fs::{self, File as DiskFile};
use std::io::{self, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use dj_engine::stems::Job;
use dj_engine::vocal::Separator;
use dj_engine::Track;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::commands::CmdResult;
use crate::{settings, vocals, AppState};

// ----------------------------------------------------------- catalogue --

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Id {
    /// Finds the voice, for the stems.
    Vocal,
}

struct File {
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

pub struct Model {
    id: Id,
    name: &'static str,
    licence: &'static str,
    /// For people: where these very files can be downloaded by hand.
    page: &'static str,
    /// For the app: the address of a file is this and its name.
    base: &'static str,
    /// Its folder in the app data.
    folder: &'static str,
    files: &'static [File],
}

/// All that can ever be downloaded. In the order of [`Id`].
static MODELS: [Model; 1] = [Model {
    id: Id::Vocal,
    name: "Spleeter (Deezer)",
    licence: "MIT",
    page: "https://huggingface.co/csukuangfj/sherpa-onnx-spleeter-2stems/tree/7001ba316a615cacddb3f9ef3ec416661a277e26",
    base: "https://huggingface.co/csukuangfj/sherpa-onnx-spleeter-2stems/resolve/7001ba316a615cacddb3f9ef3ec416661a277e26/",
    folder: "spleeter-2stems",
    files: &[
        File { name: "vocals.onnx", size: 39_318_336, sha256: "bdc16ab6bf6117ddd4842c19e80e40e2be188fc555295064d424616b0224ac97" },
        File { name: "accompaniment.onnx", size: 39_318_343, sha256: "671ace17acd3720674a2bc14de32ac6292453dec20d9eb0ba4255d4ad8e3d8c0" },
    ],
}];

impl Model {
    fn of(id: Id) -> &'static Model {
        &MODELS[id as usize]
    }

    fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    fn dir(&self, data: &Path) -> PathBuf {
        data.join("models").join(self.folder)
    }

    /// "vocals.onnx и accompaniment.onnx".
    fn names(&self) -> String {
        self.files.iter().map(|f| f.name).collect::<Vec<_>>().join(" и ")
    }
}

/// Changes with the vocal model's files: a voice made by others is not
/// taken for this one's.
pub fn vocal_model() -> String {
    Model::of(Id::Vocal).files.iter().map(|f| &f.sha256[..16]).collect()
}

/// A page of the catalogue, that the window may open in the browser.
pub fn is_page(url: &str) -> bool {
    MODELS.iter().any(|m| m.page == url)
}

// ------------------------------------------------------------ settings --

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The network's voice on the decks.
    pub vocal: bool,
    /// Most the voices kept on disk may take, GB.
    pub cache_gb: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { vocal: false, cache_gb: 2 }
    }
}

impl Settings {
    pub fn cleaned(self) -> Settings {
        Settings { cache_gb: self.cache_gb.clamp(1, 100), ..self }
    }

    /// Bytes for the voices.
    fn limit(&self) -> u64 {
        self.cache_gb as u64 * 1_000_000_000
    }
}

// -------------------------------------------------------------- status --

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Absent,
    Downloading,
    Checking,
    Ready,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelStatus {
    id: Id,
    name: &'static str,
    licence: &'static str,
    page: &'static str,
    size: u64,
    phase: Phase,
    /// Bytes here so far.
    done: u64,
    message: Option<String>,
}

/// All of it, as the window gets it (`neural-status`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    settings: Settings,
    models: Vec<ModelStatus>,
    cache_bytes: u64,
    prepare: Option<vocals::Preparing>,
}

/// How one model stands.
#[derive(Default)]
struct Stand {
    phase: Phase,
    done: u64,
    message: Option<String>,
    /// The download under way, by what stops it. One that was stopped is
    /// not in here any more, and has no say.
    fetch: Option<Arc<AtomicBool>>,
    /// Its files were hashed in this run.
    checked: bool,
}

impl Stand {
    /// By the files that are there: their size only, the hashes are for the
    /// first use.
    fn at_rest(data: &Path, m: &Model) -> Stand {
        let dir = m.dir(data);
        let whole = |f: &File| size_of(&dir.join(f.name)) == Some(f.size);
        let begun = |f: &File| size_of(&part(&dir, f)).unwrap_or(0).min(f.size);
        Stand {
            phase: if m.files.iter().all(whole) { Phase::Ready } else { Phase::Absent },
            done: m.files.iter().map(|f| if whole(f) { f.size } else { begun(f) }).sum(),
            ..Stand::default()
        }
    }

    fn failed(data: &Path, m: &Model, message: String) -> Stand {
        Stand { phase: Phase::Error, message: Some(message), ..Stand::at_rest(data, m) }
    }

    fn is_fetch(&self, mine: &Arc<AtomicBool>) -> bool {
        self.fetch.as_ref().is_some_and(|f| Arc::ptr_eq(f, mine))
    }
}

pub struct Neural {
    models: Mutex<Vec<Stand>>,
    /// Held while files are written: a stopped download may take some
    /// seconds to notice.
    writing: Mutex<()>,
    pub voices: vocals::Voices,
    /// Taken by the voices on disk.
    cache_bytes: AtomicU64,
    /// When the window last heard of progress.
    told: Mutex<Option<Instant>>,
}

impl Neural {
    pub fn load(data: &Path, voices: &Path) -> Neural {
        vocals::tidy(voices);
        Neural {
            models: Mutex::new(MODELS.iter().map(|m| Stand::at_rest(data, m)).collect()),
            writing: Mutex::default(),
            voices: vocals::Voices::default(),
            cache_bytes: AtomicU64::new(vocals::bytes(voices)),
            told: Mutex::default(),
        }
    }

    fn models(&self) -> MutexGuard<'_, Vec<Stand>> {
        self.models.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ready(&self, id: Id) -> bool {
        self.models()[id as usize].phase == Phase::Ready
    }

    /// The files' lock, for the DJ's own files. A download that was stopped
    /// may still hold it: it is waited for, as there is nothing the DJ can
    /// do about it.
    fn files_turn(&self, patience: Duration) -> Result<MutexGuard<'_, ()>, &'static str> {
        let until = Instant::now() + patience;
        loop {
            let files = vocals::free(&self.writing);
            if self.models().iter().any(|s| s.fetch.is_some()) {
                return Err("Модель скачивается — сначала нажмите «Отмена»");
            }
            match files {
                Some(f) => return Ok(f),
                None if Instant::now() > until => return Err("Прошлое скачивание ещё останавливается. Попробуйте через несколько секунд."),
                None => thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

/// Where the voices are kept.
pub fn voices_dir(st: &AppState) -> PathBuf {
    st.paths.cache.with_file_name("stems")
}

pub fn limit(st: &AppState) -> u64 {
    st.settings.lock().unwrap().neural.limit()
}

/// The decks are to have the network's voice, and it is there.
pub fn vocal_on(st: &AppState) -> bool {
    let wanted = {
        let s = st.settings.lock().unwrap();
        s.neural.vocal && s.stems != crate::stems::Mode::Off
    };
    wanted && st.neural.ready(Id::Vocal) && !st.neural.voices.closed()
}

fn status(st: &AppState) -> Status {
    let settings = st.settings.lock().unwrap().neural;
    let models = st.neural.models();
    let models = MODELS.iter().zip(models.iter()).map(|(m, s)| ModelStatus {
        id: m.id,
        name: m.name,
        licence: m.licence,
        page: m.page,
        size: m.size(),
        phase: s.phase,
        done: s.done,
        message: s.message.clone(),
    });
    Status { settings, models: models.collect(), cache_bytes: st.neural.cache_bytes.load(Relaxed), prepare: st.neural.voices.preparing() }
}

/// Tell the window how things stand.
pub fn tell(app: &AppHandle) {
    // One at a time: the last to speak has looked last.
    static TELLING: Mutex<()> = Mutex::new(());
    let _turn = TELLING.lock().unwrap_or_else(|e| e.into_inner());
    let st = app.state::<AppState>();
    *st.neural.told.lock().unwrap() = Some(Instant::now());
    let _ = app.emit("neural-status", status(&st));
}

/// …of progress: five times a second at most.
fn tell_sometimes(app: &AppHandle) {
    let st = app.state::<AppState>();
    let lately = st.neural.told.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(200));
    if !lately {
        tell(app);
    }
}

/// The voices on disk changed.
pub fn recount(app: &AppHandle) {
    let st = app.state::<AppState>();
    st.neural.cache_bytes.store(vocals::bytes(&voices_dir(&st)), Relaxed);
    tell(app);
}

// ------------------------------------------------------------ download --

/// Asked for at once: a stopped download goes on from what is written, and
/// one stopped by the DJ stops soon.
const PIECE: u64 = 4 << 20;
/// For a piece, start to end.
const PIECE_TIME: Duration = Duration::from_secs(120);
/// Without a byte, or an address.
const SILENCE: Duration = Duration::from_secs(15);
/// So long a stopped download may hold the files.
const STOPS_IN: Duration = Duration::from_secs(16);
/// Failures in a row before giving up.
const TRIES: u32 = 3;
/// A try that brought this much was no failure.
const PROGRESS: u64 = 256 << 10;

/// What a server says to a request for bytes `from..=to` of a file.
struct Answer {
    status: u16,
    /// Where the bytes it sends start, and the size of the whole file, by
    /// its Content-Range.
    start: Option<u64>,
    total: Option<u64>,
    /// How much it sends, if it says so.
    length: Option<u64>,
    /// A page to be read, not a file.
    page: bool,
    body: Box<dyn Read>,
}

/// Ask for bytes `from..=to` of an address. An error: no answer.
type Get<'a> = &'a dyn Fn(&str, u64, u64) -> Result<Answer, String>;

struct Fetch<'a> {
    get: Get<'a>,
    stopped: &'a dyn Fn() -> bool,
    /// The phase, and bytes here so far.
    step: &'a dyn Fn(Phase, u64),
    /// The first pause after a failure.
    pause: Duration,
}

#[derive(Debug, PartialEq)]
enum Trouble {
    /// By the DJ.
    Stopped,
    NoNetwork,
    /// The connection was lost on the way.
    Lost,
    /// An answer with this status.
    Refused(u16),
    /// Something else is sent in place of the file.
    Odd,
    /// The file is not the one of the catalogue.
    Damaged,
    Full,
    Disk(String),
}

impl Trouble {
    fn disk(e: io::Error) -> Trouble {
        if e.kind() == io::ErrorKind::StorageFull {
            Trouble::Full
        } else {
            Trouble::Disk(e.to_string())
        }
    }

    fn words(&self, m: &Model) -> String {
        const BY_HAND: &str = "Можно скачать файлы со страницы модели в браузере и указать их: «Выбрать файлы…».";
        match self {
            Trouble::Stopped => "Скачивание остановлено.".into(),
            Trouble::NoNetwork => format!("Не удалось подключиться к huggingface.co. {BY_HAND}"),
            Trouble::Lost => "Скачивание прервалось. Нажмите «Скачать» — продолжится с того же места.".into(),
            Trouble::Refused(status) => format!("Сайт huggingface.co ответил ошибкой {status}. {BY_HAND}"),
            Trouble::Odd => format!("Вместо файла модели пришло что-то другое. {BY_HAND}"),
            Trouble::Damaged => "Файл пришёл повреждённым и удалён. Попробуйте ещё раз.".into(),
            Trouble::Full => format!("На диске не хватает места: нужно {} МБ.", (m.size() + 500_000) / 1_000_000),
            Trouble::Disk(e) => format!("Файл модели не записался: {e}"),
        }
    }
}

fn size_of(p: &Path) -> Option<u64> {
    fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len())
}

/// A file being downloaded.
fn part(dir: &Path, f: &File) -> PathBuf {
    dir.join(format!("{}.part", f.name))
}

fn remove(p: &Path) -> io::Result<()> {
    match fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The SHA-256 of a file, as in the catalogue.
fn hash(p: &Path) -> io::Result<String> {
    let mut file = DiskFile::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            Ok(n) => h.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// `p` is the file `f`, by what is in it.
fn is_right(p: &Path, f: &File) -> bool {
    size_of(p) == Some(f.size) && hash(p).is_ok_and(|h| h == f.sha256)
}

/// Before a model is first used in a run: its files are still the ones of
/// the catalogue.
fn check(dir: &Path, m: &Model) -> Result<(), String> {
    for f in m.files {
        match hash(&dir.join(f.name)) {
            Ok(h) if h == f.sha256 => {}
            Ok(_) => return Err(format!("{} is damaged", f.name)),
            Err(e) => return Err(format!("{}: {e}", f.name)),
        }
    }
    Ok(())
}

/// All the files of a model into `dir`, whole and checked. What is there
/// already is kept, if it is right.
fn fetch(dir: &Path, m: &Model, f: &Fetch) -> Result<(), Trouble> {
    fs::create_dir_all(dir).map_err(Trouble::disk)?;
    let mut before = 0;
    for file in m.files {
        let whole = dir.join(file.name);
        // (Pressed again after the model did not open: it may be the file.)
        if !is_right(&whole, file) {
            remove(&whole).map_err(Trouble::disk)?;
            fill(&part(dir, file), &format!("{}{}", m.base, file.name), file.size, before, f)?;
        }
        before += file.size;
    }
    (f.step)(Phase::Checking, before);
    let mut res = Ok(());
    for file in m.files {
        let part = part(dir, file);
        if !part.exists() {
            continue; // it was good
        }
        if (f.stopped)() {
            return Err(Trouble::Stopped);
        }
        if hash(&part).map_err(Trouble::disk)? == file.sha256 {
            fs::rename(&part, dir.join(file.name)).map_err(Trouble::disk)?;
        } else {
            log::warn!("{}: not the file of the catalogue", file.name);
            remove(&part).map_err(Trouble::disk)?;
            res = Err(Trouble::Damaged);
        }
    }
    res
}

/// Bring `part` up to `size` bytes from `url`; `before`: bytes of the files
/// before it.
fn fill(part: &Path, url: &str, size: u64, before: u64, f: &Fetch) -> Result<(), Trouble> {
    let mut have = size_of(part).unwrap_or(0);
    if have > size {
        remove(part).map_err(Trouble::disk)?;
        have = 0;
    }
    (f.step)(Phase::Downloading, before + have);
    let (mut misses, mut heard) = (0, false);
    while have < size {
        if (f.stopped)() {
            return Err(Trouble::Stopped);
        }
        let was = have;
        let why = match piece(part, url, &mut have, size, before, f) {
            Ok(()) if have > was => Miss::None,
            Ok(()) => Miss::Lost,
            Err(Miss::Final(t)) => return Err(t),
            Err(m) => m,
        };
        heard |= have != was;
        if matches!(why, Miss::None) || have >= was + PROGRESS {
            misses = 0;
            continue;
        }
        misses += 1;
        if misses == TRIES {
            return Err(match why {
                Miss::Refused(status) => Trouble::Refused(status),
                _ if heard => Trouble::Lost,
                _ => Trouble::NoNetwork,
            });
        }
        // 1 s, 3 s.
        let until = Instant::now() + f.pause * (2 * misses - 1);
        while Instant::now() < until && !(f.stopped)() {
            thread::sleep(Duration::from_millis(50).min(f.pause));
        }
    }
    Ok(())
}

/// Why a piece did not come.
enum Miss {
    None,
    Lost,
    Refused(u16),
    /// No use trying again.
    Final(Trouble),
}

/// One piece more, added to `part` as it comes.
fn piece(part: &Path, url: &str, have: &mut u64, size: u64, before: u64, f: &Fetch) -> Result<(), Miss> {
    let disk = |e| Miss::Final(Trouble::disk(e));
    let mut a = (f.get)(url, *have, (*have + PIECE).min(size) - 1).map_err(|e| {
        log::warn!("{url}: {e}");
        Miss::Lost
    })?;
    if (f.stopped)() {
        return Err(Miss::Final(Trouble::Stopped));
    }
    let mut out = fs::OpenOptions::new();
    let mut out = match a.status {
        206 if a.start == Some(*have) && a.total.is_none_or(|t| t == size) => out.append(true).create(true).open(part).map_err(disk)?,
        // The whole file, whatever was asked for: from the start, then. But
        // what is here is not given up for the page of a hotel's Wi-Fi.
        200 if !a.page && a.length.is_none_or(|l| l == size) => {
            *have = 0;
            out.write(true).create(true).truncate(true).open(part).map_err(disk)?
        }
        200 | 206 => return Err(Miss::Final(Trouble::Odd)),
        408 | 429 | 500.. => return Err(Miss::Refused(a.status)),
        status => return Err(Miss::Final(Trouble::Refused(status))),
    };
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = match a.body.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                log::warn!("{url}: {e}");
                return Err(Miss::Lost);
            }
        };
        if (f.stopped)() {
            return Err(Miss::Final(Trouble::Stopped));
        }
        if *have + n as u64 > size {
            drop(out);
            remove(part).map_err(disk)?;
            return Err(Miss::Final(Trouble::Damaged));
        }
        out.write_all(&buf[..n]).map_err(disk)?;
        *have += n as u64;
        (f.step)(Phase::Downloading, before + *have);
    }
}

/// `bytes 0-99/1234`: where it starts, and the whole.
fn content_range(v: &str) -> (Option<u64>, Option<u64>) {
    let Some((range, total)) = v.trim().strip_prefix("bytes ").and_then(|v| v.split_once('/')) else { return (None, None) };
    (range.split_once('-').and_then(|(a, _)| a.trim().parse().ok()), total.trim().parse().ok())
}

/// The settings of the agent that downloads: the site may send it on, but
/// never to an address without TLS.
fn agent_config() -> ureq::config::Config {
    crate::online::agent_config()
        .https_only(true)
        .http_status_as_error(false)
        // (Packed, the bytes would not be those of the range.)
        .accept_encoding("identity")
        .timeout_global(Some(PIECE_TIME))
        .timeout_resolve(Some(SILENCE))
        .timeout_connect(Some(SILENCE))
        .timeout_per_read(Some(SILENCE))
        .build()
}

fn ask(agent: &ureq::Agent, url: &str, from: u64, to: u64) -> Result<Answer, String> {
    let res = agent.get(url).header("Range", format!("bytes={from}-{to}")).call().map_err(|e| e.to_string())?;
    let header = |name: &str| res.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    let (start, total) = content_range(header("content-range"));
    let (length, page) = (header("content-length").parse().ok(), header("content-type").trim_start().starts_with("text/"));
    Ok(Answer { status: res.status().as_u16(), start, total, length, page, body: Box::new(res.into_body().into_reader()) })
}

// ----------------------------------------------------------- own files --

/// Copy those of `paths` that are files of the catalogue to their places,
/// whatever they are called. Returns the models that got one.
fn take_files(models: &[Model], data: &Path, paths: &[PathBuf]) -> Result<Vec<Id>, Trouble> {
    let mut got = Vec::new();
    for path in paths {
        let Some(size) = size_of(path) else { continue };
        // (Only a file of the right size is worth reading.)
        if !models.iter().flat_map(|m| m.files).any(|f| f.size == size) {
            continue;
        }
        let sum = hash(path).map_err(Trouble::disk)?;
        for m in models {
            for f in m.files.iter().filter(|f| f.sha256 == sum) {
                put(path, &m.dir(data), f)?;
                if !got.contains(&m.id) {
                    got.push(m.id);
                }
            }
        }
    }
    Ok(got)
}

/// A copy of `path` as the file `f`, there only once it is whole and right.
fn put(path: &Path, dir: &Path, f: &File) -> Result<(), Trouble> {
    let (whole, part) = (dir.join(f.name), part(dir, f));
    fs::create_dir_all(dir).map_err(Trouble::disk)?;
    // (Its bytes alone: not that it may only be read, or came from the web.)
    let copy = || io::copy(&mut DiskFile::open(path)?, &mut DiskFile::create(&part)?);
    let res = copy().and_then(|_| hash(&part)).map_err(Trouble::disk).and_then(|h| if h == f.sha256 { Ok(()) } else { Err(Trouble::Damaged) });
    match res {
        Ok(()) => fs::rename(&part, whole).map_err(Trouble::disk),
        Err(e) => {
            let _ = remove(&part);
            Err(e)
        }
    }
}

/// After files were picked: what is still missing, in words. One that was
/// there before and went bad is missing too: it may be why they were picked.
fn missing(data: &Path, m: &Model) -> Option<String> {
    let dir = m.dir(data);
    let (here, not): (Vec<&File>, Vec<&File>) = m.files.iter().partition(|f| is_right(&dir.join(f.name), f));
    let names = |v: &[&File]| v.iter().map(|f| f.name).collect::<Vec<_>>().join(", ");
    (!not.is_empty()).then(|| format!("Есть {}, не хватает {}.", names(&here), names(&not)))
}

// ------------------------------------------------------------- the app --

fn save_settings(st: &AppState, f: impl FnOnce(&mut Settings)) {
    let mut s = st.settings.lock().unwrap();
    f(&mut s.neural);
    s.neural = s.neural.cleaned();
    settings::save(&st.paths.data, &s);
}

/// The model came, all of it checked: asking for it was asking for what it
/// does.
fn arrived(app: &AppHandle, id: Id) {
    let st = app.state::<AppState>();
    save_settings(&st, |s| match id {
        Id::Vocal => s.vocal = true,
    });
    st.neural.models()[id as usize] = Stand { checked: true, ..Stand::at_rest(&st.paths.data, Model::of(id)) };
    log::info!("{} is here", Model::of(id).name);
    tell(app);
    crate::stems::refine_all(app);
}

/// It does not open or run. The decks keep their ordinary stems.
fn broken(app: &AppHandle, id: Id, why: &str) {
    log::error!("{}: {why}", Model::of(id).name);
    let st = app.state::<AppState>();
    let text = "Модель не открылась. Скачайте её заново.";
    st.neural.models()[id as usize] = Stand::failed(&st.paths.data, Model::of(id), text.into());
    tell(app);
}

/// The voice of `track` by the network (with a turn taken, see
/// [`vocals::Voices`]). It is opened for this one track and closed again: it
/// takes some 250 MB. Of an error the window has heard already.
pub fn voice(app: &AppHandle, track: &Track, job: &Job, threads: usize) -> vocals::Made {
    let st = app.state::<AppState>();
    let m = Model::of(Id::Vocal);
    let dir = m.dir(&st.paths.data);
    let made = panic::catch_unwind(AssertUnwindSafe(|| -> vocals::Made {
        if !st.neural.models()[Id::Vocal as usize].checked {
            check(&dir, m)?;
            st.neural.models()[Id::Vocal as usize].checked = true;
        }
        let t = Instant::now();
        let net = Separator::open(&dir.join(m.files[0].name), &dir.join(m.files[1].name), threads).map_err(|e| e.to_string())?;
        let voice = net.vocal(track, job).map_err(|e| e.to_string())?;
        if voice.is_some() {
            log::info!("the voice of {:.0} s of sound took {:.1} s", track.duration(), t.elapsed().as_secs_f64());
        }
        Ok(voice)
    }));
    let made = made.unwrap_or_else(|_| Err("it panicked".into()));
    if let Err(why) = &made {
        broken(app, Id::Vocal, why);
    }
    made
}

/// Stop a download: at once for the window, soon in fact.
fn stop_fetch(st: &AppState, id: Id) {
    let mut models = st.neural.models();
    let s = &mut models[id as usize];
    if let Some(f) = s.fetch.take() {
        f.store(true, Relaxed);
        *s = Stand::at_rest(&st.paths.data, Model::of(id));
    }
}

/// Stop what the vocal model does, on the decks and for later.
fn stop_vocal(app: &AppHandle) {
    app.state::<AppState>().neural.voices.stop();
    crate::stems::stop_refining(app);
}

/// Stems were switched off, or the network is not to be used.
pub fn stop_preparing(app: &AppHandle) {
    app.state::<AppState>().neural.voices.stop();
    tell(app);
}

/// The app closes: nothing is left half done (a file half written has
/// another name, and is thrown away or goes on next time).
pub fn shutdown(app: &AppHandle) {
    let st = app.state::<AppState>();
    for m in &MODELS {
        stop_fetch(&st, m.id);
    }
    st.neural.voices.close();
    for slot in st.decks.lock().unwrap().iter_mut() {
        crate::stems::stop(slot);
    }
}

// ------------------------------------------------------------ commands --

#[tauri::command]
pub fn neural_get(state: State<AppState>) -> Status {
    status(&state)
}

#[tauri::command]
pub fn neural_set(app: AppHandle, state: State<AppState>, settings: Settings) {
    let was = state.settings.lock().unwrap().neural;
    save_settings(&state, |s| *s = settings);
    if settings.vocal && !was.vocal {
        crate::stems::refine_all(&app);
    } else if was.vocal && !settings.vocal {
        stop_vocal(&app);
    }
    if settings.cache_gb < was.cache_gb {
        thread::spawn(move || {
            let st = app.state::<AppState>();
            vocals::trim(&voices_dir(&st), limit(&st), None);
            recount(&app);
        });
    } else {
        tell(&app);
    }
}

/// Download a model (go on with it, if it was stopped).
#[tauri::command]
pub fn neural_download(app: AppHandle, state: State<AppState>, model: Id) -> CmdResult<()> {
    let mine = Arc::new(AtomicBool::new(false));
    {
        let mut models = state.neural.models();
        let s = &mut models[model as usize];
        if matches!(s.phase, Phase::Downloading | Phase::Checking | Phase::Ready) {
            return Ok(());
        }
        (s.phase, s.message, s.fetch) = (Phase::Downloading, None, Some(mine.clone()));
    }
    tell(&app);
    let (app2, mine2) = (app.clone(), mine.clone());
    let spawned = thread::Builder::new().name("neural-download".into()).spawn(move || {
        let res = panic::catch_unwind(AssertUnwindSafe(|| download(&app2, model, &mine2)));
        ended(&app2, model, &mine2, res.unwrap_or_else(|_| Err(Trouble::Disk("сбой программы".into()))));
    });
    spawned.map(|_| ()).map_err(|e| {
        ended(&app, model, &mine, Err(Trouble::Disk(e.to_string())));
        e.to_string()
    })
}

fn download(app: &AppHandle, id: Id, mine: &Arc<AtomicBool>) -> Result<(), Trouble> {
    let st = app.state::<AppState>();
    let m = Model::of(id);
    // One that was stopped a moment ago may still wait for the network.
    let _files = loop {
        match vocals::free(&st.neural.writing) {
            Some(g) => break g,
            None if mine.load(Relaxed) => return Err(Trouble::Stopped),
            None => thread::sleep(Duration::from_millis(50)),
        }
    };
    let agent = ureq::Agent::new_with_config(agent_config());
    let step = |phase, done| {
        let news = {
            let mut models = st.neural.models();
            let s = &mut models[id as usize];
            if !s.is_fetch(mine) {
                return;
            }
            s.done = done;
            std::mem::replace(&mut s.phase, phase) != phase
        };
        if news { tell(app) } else { tell_sometimes(app) }
    };
    fetch(&m.dir(&st.paths.data), m, &Fetch { get: &|url, from, to| ask(&agent, url, from, to), stopped: &|| mine.load(Relaxed), step: &step, pause: Duration::from_secs(1) })
}

/// A download is over, one way or the other.
fn ended(app: &AppHandle, id: Id, mine: &Arc<AtomicBool>, res: Result<(), Trouble>) {
    let st = app.state::<AppState>();
    {
        let mut models = st.neural.models();
        let s = &mut models[id as usize];
        if !s.is_fetch(mine) {
            return; // stopped: the window knows
        }
        if let Err(e) = &res {
            log::warn!("{}: {e:?}", Model::of(id).name);
            *s = Stand::failed(&st.paths.data, Model::of(id), e.words(Model::of(id)));
        }
    }
    match res {
        Ok(()) => arrived(app, id),
        Err(_) => tell(app),
    }
}

/// Stop the download. What came is kept: the next one goes on from there.
#[tauri::command]
pub fn neural_cancel(app: AppHandle, state: State<AppState>, model: Id) {
    stop_fetch(&state, model);
    tell(&app);
}

/// Files the DJ downloaded by hand: known by what is in them.
#[tauri::command]
pub async fn neural_add_files(app: AppHandle, paths: Vec<String>) -> CmdResult<Status> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let files = st.neural.files_turn(STOPS_IN)?;
        let paths: Vec<PathBuf> = paths.iter().take(32).map(PathBuf::from).collect();
        let got = take_files(&MODELS, &st.paths.data, &paths).map_err(|e| match e {
            Trouble::Damaged => "Файл изменился, пока копировался. Попробуйте ещё раз.".into(),
            e => e.words(&MODELS[0]),
        })?;
        if got.is_empty() {
            let names = MODELS.iter().map(Model::names).collect::<Vec<_>>().join(", ");
            return Err(format!("Это не те файлы: нужны {names} со страницы модели."));
        }
        let got: Vec<(Id, Option<String>)> = got.into_iter().map(|id| (id, missing(&st.paths.data, Model::of(id)))).collect();
        drop(files);
        for (id, missing) in got {
            match missing {
                None => arrived(&app, id),
                Some(text) => {
                    st.neural.models()[id as usize] = Stand::failed(&st.paths.data, Model::of(id), text);
                    tell(&app);
                }
            }
        }
        Ok(status(&st))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Delete a model, and the voices it made: without it they are not used.
#[tauri::command]
pub async fn neural_remove(app: AppHandle, model: Id) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        const BUSY: &str = "Модель сейчас занята, попробуйте через минуту.";
        stop_fetch(&st, model);
        // First nobody wants it, then nobody is at it.
        match model {
            Id::Vocal => {
                save_settings(&st, |s| s.vocal = false);
                stop_vocal(&app);
            }
        }
        tell(&app);
        let until = Instant::now() + STOPS_IN;
        let (turn, files) = loop {
            if let (Some(t), Some(f)) = (st.neural.voices.idle(), vocals::free(&st.neural.writing)) {
                break (t, f);
            }
            if Instant::now() > until {
                return Err(BUSY.into());
            }
            thread::sleep(Duration::from_millis(50));
        };
        let m = Model::of(model);
        let gone = match fs::remove_dir_all(m.dir(&st.paths.data)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                log::warn!("{} is not deleted: {e}", m.name);
                Err(BUSY.to_string())
            }
            _ => Ok(()),
        };
        if gone.is_ok() {
            match model {
                Id::Vocal => vocals::clear(&voices_dir(&st)),
            }
        }
        st.neural.models()[model as usize] = Stand::at_rest(&st.paths.data, m);
        drop((turn, files));
        recount(&app);
        gone
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Make the clean voices of these tracks ahead, one after another.
#[tauri::command]
pub fn neural_prepare(app: AppHandle, state: State<AppState>, paths: Vec<String>) -> CmdResult<()> {
    if state.settings.lock().unwrap().stems == crate::stems::Mode::Off {
        return Err("Стемы выключены в настройках".into());
    }
    if !vocal_on(&state) {
        return Err("Чистый вокал выключен: включите его в настройках".into());
    }
    if state.neural.voices.add(paths) {
        let app2 = app.clone();
        let spawned = thread::Builder::new().name("neural-prepare".into()).spawn(move || crate::stems::prepare(&app2));
        if let Err(e) = spawned {
            state.neural.voices.stop();
            state.neural.voices.over();
            return Err(e.to_string());
        }
    }
    tell(&app);
    Ok(())
}

#[tauri::command]
pub fn neural_prepare_stop(app: AppHandle) {
    stop_preparing(&app);
}

/// Delete the voices kept on disk (what is on the decks stays there).
#[tauri::command]
pub async fn neural_clear_cache(app: AppHandle) -> CmdResult<()> {
    tauri::async_runtime::spawn_blocking(move || {
        vocals::clear(&voices_dir(&app.state::<AppState>()));
        recount(&app);
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
    use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport};

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-neural-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sum(b: &[u8]) -> String {
        Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `n` bytes, no two files alike.
    fn data(seed: u32, n: usize) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect()
    }

    /// A model of these files.
    fn model(files: &[(&'static str, &[u8])]) -> Model {
        let files = files.iter().map(|(name, b)| File { name, size: b.len() as u64, sha256: sum(b).leak() }).collect::<Vec<_>>();
        Model { id: Id::Vocal, name: "Test", licence: "MIT", page: "https://site.test/page", base: "https://site.test/files/", folder: "test", files: files.leak() }
    }

    /// The bytes asked for, as a server that knows ranges sends them.
    fn right(whole: &[u8], from: u64, to: u64) -> Answer {
        let body = whole[from as usize..=to as usize].to_vec();
        Answer { status: 206, start: Some(from), total: Some(whole.len() as u64), length: Some(body.len() as u64), page: false, body: Box::new(io::Cursor::new(body)) }
    }

    /// Some bytes, then the connection is lost.
    struct Lost(io::Cursor<Vec<u8>>);
    impl Read for Lost {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(io::ErrorKind::ConnectionReset.into()),
                n => Ok(n),
            }
        }
    }

    type Asked = Vec<(String, u64, u64)>;

    /// Fetch `m` into `dir` from `server`: what came of it, what was asked
    /// for, and what the window heard.
    fn run(dir: &Path, m: &Model, stopped: &dyn Fn() -> bool, server: &dyn Fn(&str, u64, u64) -> Result<Answer, String>) -> (Result<(), Trouble>, Asked, Vec<(Phase, u64)>) {
        let (asked, heard) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let get = |url: &str, from, to| {
            let name = url.strip_prefix(m.base).expect("only addresses of the catalogue").to_string();
            asked.borrow_mut().push((name.clone(), from, to));
            server(&name, from, to)
        };
        let res = fetch(dir, m, &Fetch { get: &get, stopped, step: &|p, n| heard.borrow_mut().push((p, n)), pause: Duration::from_millis(1) });
        (res, asked.into_inner(), heard.into_inner())
    }

    const NEVER: &dyn Fn() -> bool = &|| false;

    #[test]
    fn a_model_comes_whole_in_pieces() {
        let dir = folder("whole").join("new");
        let (a, b) = (data(1, PIECE as usize + 1000), data(2, 5000));
        let m = model(&[("a.onnx", &a), ("b.onnx", &b)]);
        let (res, asked, heard) = run(&dir, &m, NEVER, &|n, from, to| Ok(right(if n == "a.onnx" { &a } else { &b }, from, to)));
        assert_eq!(res, Ok(()));
        let (n, ab) = (a.len() as u64, (a.len() + b.len()) as u64);
        assert_eq!(asked, [("a.onnx".to_string(), 0, PIECE - 1), ("a.onnx".into(), PIECE, n - 1), ("b.onnx".into(), 0, 4999)]);
        assert!(fs::read(dir.join("a.onnx")).unwrap() == a && fs::read(dir.join("b.onnx")).unwrap() == b);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "nothing left beside");
        // One bar for both, and the check at its end.
        assert_eq!((heard[0], *heard.last().unwrap()), ((Phase::Downloading, 0), (Phase::Checking, ab)));
        assert!(heard.is_sorted_by_key(|h| h.1) && heard.iter().filter(|h| h.0 == Phase::Checking).count() == 1);
        // Pressed again, there is nothing to ask for.
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, _, _| unreachable!());
        assert!(res.is_ok() && asked.is_empty());
        // A file that went bad on the disk is replaced, the other is kept.
        assert_eq!(check(&dir, &m), Ok(()));
        fs::write(dir.join("b.onnx"), data(3, 5000)).unwrap();
        assert_eq!(check(&dir, &m), Err("b.onnx is damaged".into()));
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, from, to| Ok(right(&b, from, to)));
        assert_eq!((res, asked), (Ok(()), vec![("b.onnx".into(), 0, 4999)]));
        assert!(fs::read(dir.join("b.onnx")).unwrap() == b);
        fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    #[test]
    fn a_stopped_download_goes_on() {
        let dir = folder("resumed");
        let a = data(1, 600_000);
        let m = model(&[("a.onnx", &a)]);
        // Stopped by the DJ half way.
        let n = Cell::new(0);
        let stop = || {
            n.set(n.get() + 1);
            n.get() > 5
        };
        let (res, _, heard) = run(&dir, &m, &stop, &|_, from, to| Ok(right(&a, from, to)));
        assert_eq!(res, Err(Trouble::Stopped));
        let have = size_of(&dir.join("a.onnx.part")).unwrap();
        assert!(have > 0 && have < 600_000 && heard.last() == Some(&(Phase::Downloading, have)));
        assert!(!dir.join("a.onnx").exists());
        // From there.
        let (res, asked, heard) = run(&dir, &m, NEVER, &|_, from, to| Ok(right(&a, from, to)));
        assert_eq!((res, asked), (Ok(()), vec![("a.onnx".into(), have, 599_999)]));
        assert_eq!(heard[0], (Phase::Downloading, have));
        assert!(fs::read(dir.join("a.onnx")).unwrap() == a);

        // A server that sends all of it whatever was asked: from the start.
        fs::remove_file(dir.join("a.onnx")).unwrap();
        fs::write(dir.join("a.onnx.part"), &a[..1000]).unwrap();
        let all = |_: &str, _, _| Ok(Answer { status: 200, start: None, total: None, length: Some(600_000), page: false, body: Box::new(io::Cursor::new(a.clone())) });
        let (res, asked, _) = run(&dir, &m, NEVER, &all);
        assert_eq!((res, asked.len()), (Ok(()), 1));
        assert!(fs::read(dir.join("a.onnx")).unwrap() == a);

        // A part longer than the file is of something else.
        fs::remove_file(dir.join("a.onnx")).unwrap();
        fs::write(dir.join("a.onnx.part"), data(9, 700_000)).unwrap();
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, from, to| Ok(right(&a, from, to)));
        assert_eq!((res, asked), (Ok(()), vec![("a.onnx".into(), 0, 599_999)]));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_connection_that_drops() {
        let dir = folder("dropped");
        let a = data(1, 1 << 20);
        let m = model(&[("a.onnx", &a)]);
        // Lost again and again, but each time more has come.
        let bits = |_: &str, from: u64, to: u64| {
            let upto = to.min(from + PROGRESS + 9);
            let ok = right(&a, from, upto);
            Ok(if upto < to { Answer { body: Box::new(Lost(io::Cursor::new(a[from as usize..=upto as usize].to_vec()))), ..ok } } else { ok })
        };
        let (res, asked, _) = run(&dir, &m, NEVER, &bits);
        assert_eq!((res, asked.len()), (Ok(()), 4));
        assert!(fs::read(dir.join("a.onnx")).unwrap() == a);
        fs::remove_file(dir.join("a.onnx")).unwrap();

        // No network at all.
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, _, _| Err("no route".into()));
        assert_eq!((res, asked.len()), (Err(Trouble::NoNetwork), TRIES as usize));
        // Some came, then nothing: what came stays.
        let some = |_: &str, from, _| if from == 0 { Ok(right(&a, 0, 999)) } else { Err("gone".into()) };
        let (res, asked, _) = run(&dir, &m, NEVER, &some);
        assert_eq!((res, asked.len()), (Err(Trouble::Lost), 1 + TRIES as usize));
        assert!(fs::read(dir.join("a.onnx.part")).unwrap() == a[..1000]);
        // An answer with nothing in it is no answer.
        let (res, ..) = run(&dir, &m, NEVER, &|_, from, _| Ok(Answer { body: Box::new(io::empty()), ..right(&a, from, from) }));
        assert_eq!(res, Err(Trouble::NoNetwork));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn something_else_is_sent() {
        let dir = folder("odd");
        let (a, b) = (data(1, 40_000), data(2, 30_000));
        let m = model(&[("a.onnx", &a), ("b.onnx", &b)]);
        let part = dir.join("a.onnx.part");
        fs::write(&part, &a[..1000]).unwrap();
        let send = |status, body: &[u8], f: &dyn Fn(Answer) -> Answer| f(Answer { status, start: None, total: None, length: Some(body.len() as u64), page: false, body: Box::new(io::Cursor::new(body.to_vec())) });
        // The Wi-Fi's own page, one that does not say how long it is, and a
        // file of another size: what is here stays.
        let html = b"<html>".as_slice();
        for f in [&|a| a as Answer, &|a| Answer { page: true, length: None, ..a }] as [&dyn Fn(Answer) -> Answer; 2] {
            let (res, asked, _) = run(&dir, &m, NEVER, &|_, _, _| Ok(send(200, html, f)));
            assert_eq!((res, asked.len()), (Err(Trouble::Odd), 1));
        }
        // Another place of the file, and a file that has grown.
        for (start, total) in [(0, 40_000), (1000, 50_000)] {
            let (res, ..) = run(&dir, &m, NEVER, &|_, _, _| Ok(send(206, &a[1000..], &|x| Answer { start: Some(start), total: Some(total), ..x })));
            assert_eq!(res, Err(Trouble::Odd));
        }
        // No such page, and a server that is tired.
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, _, _| Ok(send(404, html, &|a| a)));
        assert_eq!((res, asked.len()), (Err(Trouble::Refused(404)), 1));
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, _, _| Ok(send(503, html, &|a| a)));
        assert_eq!((res, asked.len()), (Err(Trouble::Refused(503)), TRIES as usize));
        assert!(fs::read(&part).unwrap() == a[..1000]);

        // More than there should be.
        let long = [&a[..], &[0; 9]].concat();
        let (res, ..) = run(&dir, &m, NEVER, &|_, from, _| Ok(Answer { total: None, ..right(&long, from, long.len() as u64 - 1) }));
        assert_eq!(res, Err(Trouble::Damaged));
        assert!(!part.exists());

        // The right size and other bytes: that file goes, the good one stays.
        let bad = data(7, 40_000);
        let (res, ..) = run(&dir, &m, NEVER, &|n, from, to| Ok(right(if n == "a.onnx" { &bad } else { &b }, from, to)));
        assert_eq!(res, Err(Trouble::Damaged));
        assert!(!part.exists() && !dir.join("a.onnx").exists() && dir.join("b.onnx").exists());
        let (res, asked, _) = run(&dir, &m, NEVER, &|_, from, to| Ok(right(&a, from, to)));
        assert_eq!((res, asked.len()), (Ok(()), 1));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_model_stands_as_its_files_say() {
        let data_dir = folder("rest");
        let (a, b) = (data(1, 4000), data(2, 3000));
        let m = model(&[("a.onnx", &a), ("b.onnx", &b)]);
        let dir = m.dir(&data_dir);
        let rest = || {
            let s = Stand::at_rest(&data_dir, &m);
            (s.phase, s.done)
        };
        assert_eq!(rest(), (Phase::Absent, 0));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.onnx.part"), &a[..700]).unwrap();
        assert_eq!(rest(), (Phase::Absent, 700));
        fs::write(dir.join("a.onnx"), &a).unwrap();
        fs::write(dir.join("b.onnx"), &b[..5]).unwrap();
        assert_eq!(rest(), (Phase::Absent, 4000), "a file of another size is none");
        fs::write(dir.join("b.onnx"), &b).unwrap();
        assert_eq!(rest(), (Phase::Ready, 7000));
        fs::remove_dir_all(&data_dir).ok();
    }

    #[test]
    fn files_are_known_by_what_is_in_them() {
        let home = folder("own");
        let (a, b) = (data(1, 4000), data(2, 4000));
        let models = [model(&[("a.onnx", &a), ("b.onnx", &b)])];
        let dir = models[0].dir(&home);
        let file = |name: &str, bytes: &[u8]| {
            let p = home.join(name);
            fs::write(&p, bytes).unwrap();
            p
        };
        // Not of the catalogue: another size, the same size, no file at all.
        let not = [file("a.onnx", &a[..100]), file("b.onnx", &data(3, 4000)), home.join("nowhere.onnx"), home.clone()];
        assert_eq!(take_files(&models, &home, &not), Ok(vec![]));
        assert!(!dir.exists());
        // One of two, as the browser named it.
        assert_eq!(take_files(&models, &home, &[not[0].clone(), file("a (1).onnx.download", &a)]), Ok(vec![Id::Vocal]));
        assert_eq!(missing(&home, &models[0]).unwrap(), "Есть a.onnx, не хватает b.onnx.");
        assert_eq!(take_files(&models, &home, &[file("c", &b)]), Ok(vec![Id::Vocal]));
        assert_eq!(missing(&home, &models[0]), None);
        assert!(fs::read(dir.join("a.onnx")).unwrap() == a && fs::read(dir.join("b.onnx")).unwrap() == b);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        assert!(home.join("c").exists(), "it is the DJ's, and stays");
        // One went bad on the disk, as long as it was: picking the other
        // does not make the model whole.
        fs::write(dir.join("a.onnx"), data(5, 4000)).unwrap();
        assert_eq!(take_files(&models, &home, &[home.join("c")]), Ok(vec![Id::Vocal]));
        assert_eq!(missing(&home, &models[0]).unwrap(), "Есть b.onnx, не хватает a.onnx.");
        assert_eq!(take_files(&models, &home, &[home.join("a (1).onnx.download")]), Ok(vec![Id::Vocal]));
        assert_eq!((missing(&home, &models[0]), check(&dir, &models[0])), (None, Ok(())));
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn own_files_wait_for_a_stopped_download() {
        let dir = folder("turn");
        let n = Neural::load(&dir, &dir.join("stems"));
        let at_once = || n.files_turn(Duration::ZERO).map(drop);
        assert_eq!(at_once(), Ok(()));
        // Under way: that is for the DJ to stop, whoever has the files.
        n.models()[0].fetch = Some(Arc::default());
        assert!(at_once().unwrap_err().contains("«Отмена»"));
        let held = n.writing.lock().unwrap();
        assert!(at_once().unwrap_err().contains("«Отмена»"));
        // Stopped, but it waits for the network yet: no such advice, the
        // button is gone.
        n.models()[0].fetch = None;
        assert!(at_once().is_err_and(|e| !e.contains("«Отмена»") && e.contains("через несколько секунд")));
        thread::scope(|s| {
            let waits = s.spawn(|| n.files_turn(Duration::from_secs(60)).map(drop));
            thread::sleep(Duration::from_millis(120));
            assert!(!waits.is_finished());
            drop(held);
            assert_eq!(waits.join().unwrap(), Ok(()));
        });
        // No step of a download is longer than that, not even the search for
        // an address.
        let (c, t) = (agent_config(), agent_config().timeouts());
        assert!([t.resolve, t.connect, c.timeout_per_read()].iter().all(|t| t.is_some_and(|t| t < STOPS_IN)));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_catalogue_is_in_order() {
        for (i, m) in MODELS.iter().enumerate() {
            assert_eq!(m.id as usize, i);
            assert!(m.page.starts_with("https://huggingface.co/") && m.base.starts_with("https://huggingface.co/") && m.base.ends_with('/'));
            // Always this very version, whatever is put there later.
            let version = m.base.trim_end_matches('/').rsplit('/').next().unwrap();
            assert!(version.len() == 40 && version.bytes().all(|b| b.is_ascii_hexdigit()) && m.page.ends_with(version));
            assert!(!m.folder.contains(['/', '\\', '.']) && !m.files.is_empty());
            for f in m.files {
                assert!(f.sha256.len() == 64 && f.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && f.size > 0);
                assert!(f.name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_')));
            }
        }
        assert_eq!(vocal_model().len(), 32);
        assert!(is_page(MODELS[0].page) && !is_page("https://huggingface.co/") && !is_page("https://huggingface.co.evil.test/"));
        assert_eq!(MODELS[0].size(), 78_636_679);
    }

    #[test]
    fn settings_of_other_versions_open() {
        let read = |s: &str| serde_json::from_str::<settings::Settings>(s).unwrap().neural;
        assert_eq!(read("{}"), Settings { vocal: false, cache_gb: 2 }, "off until the DJ asks for it");
        assert_eq!(read(r#"{"neural":{"vocal":true}}"#), Settings { vocal: true, cache_gb: 2 });
        // A later one with more in it.
        assert_eq!(read(r#"{"neural":{"vocal":true,"sound":true,"cacheGb":5}}"#), Settings { vocal: true, cache_gb: 5 });
        assert_eq!([0, 7, 4_000_000_000].map(|cache_gb| Settings { vocal: true, cache_gb }.cleaned().cache_gb), [1, 7, 100]);
        assert_eq!(Settings::default().limit(), 2_000_000_000);
    }

    #[test]
    fn as_the_window_gets_it() {
        let s = ModelStatus { id: Id::Vocal, name: "N", licence: "MIT", page: "p", size: 9, phase: Phase::Downloading, done: 4, message: None };
        let s = Status { settings: Settings::default(), models: vec![s], cache_bytes: 7, prepare: None };
        let want = serde_json::json!({
            "settings": { "vocal": false, "cacheGb": 2 },
            "models": [{ "id": "vocal", "name": "N", "licence": "MIT", "page": "p", "size": 9, "phase": "downloading", "done": 4, "message": null }],
            "cacheBytes": 7,
            "prepare": null,
        });
        assert_eq!(serde_json::to_value(&s).unwrap(), want);
        assert_eq!(serde_json::from_str::<Id>("\"vocal\"").unwrap(), Id::Vocal);
    }

    #[test]
    fn every_trouble_has_its_words() {
        let m = &MODELS[0];
        assert_eq!(Trouble::disk(io::ErrorKind::StorageFull.into()), Trouble::Full);
        assert_eq!(Trouble::Full.words(m), "На диске не хватает места: нужно 79 МБ.");
        assert!(Trouble::Refused(404).words(m).contains("404"));
        // They name the button as the window does.
        let window = include_str!("../../src/components/NeuralSection.tsx");
        assert!(window.contains("Выбрать файлы…") && Trouble::NoNetwork.words(m).contains("«Выбрать файлы…»"));
    }

    #[test]
    fn content_ranges() {
        assert_eq!(content_range("bytes 0-99/1234"), (Some(0), Some(1234)));
        assert_eq!(content_range(" bytes 100-199/*"), (Some(100), None));
        assert_eq!(content_range("bytes */1234"), (None, Some(1234)));
        assert_eq!([content_range(""), content_range("pages 1-2/3")], [(None, None); 2]);
    }

    /// A server in memory: no socket is ever opened. It answers every
    /// request with the same words.
    #[derive(Debug, Clone)]
    struct Wire {
        says: Arc<Vec<u8>>,
        heard: Arc<Mutex<String>>,
    }

    struct Line {
        buffers: LazyBuffers,
        left: io::Cursor<Vec<u8>>,
        heard: Arc<Mutex<String>>,
    }

    impl std::fmt::Debug for Line {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("Line")
        }
    }

    impl Transport for Line {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(&mut self, amount: usize, _: NextTimeout) -> Result<(), ureq::Error> {
            let said = String::from_utf8_lossy(&self.buffers.output()[..amount]).into_owned();
            self.heard.lock().unwrap().push_str(&said);
            Ok(())
        }

        fn await_input(&mut self, _: NextTimeout) -> Result<bool, ureq::Error> {
            let n = self.left.read(self.buffers.input_append_buf())?;
            self.buffers.input_appended(n);
            Ok(n > 0)
        }

        fn is_open(&mut self) -> bool {
            false
        }

        fn is_tls(&self) -> bool {
            true
        }
    }

    impl Connector for Wire {
        type Out = Line;

        fn connect(&self, d: &ConnectionDetails, _: Option<()>) -> Result<Option<Line>, ureq::Error> {
            let buffers = LazyBuffers::new(d.config.input_buffer_size(), d.config.output_buffer_size());
            Ok(Some(Line { buffers, left: io::Cursor::new(self.says.to_vec()), heard: self.heard.clone() }))
        }
    }

    impl Resolver for Wire {
        fn resolve(&self, _: &ureq::http::Uri, _: &ureq::config::Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
            let mut a = self.empty();
            a.push(([0, 0, 0, 0], 0).into());
            Ok(a)
        }
    }

    #[test]
    fn what_goes_over_the_wire() {
        let talk = |says: &str| {
            let w = Wire { says: Arc::new(says.as_bytes().to_vec()), heard: Arc::default() };
            (ureq::Agent::with_parts(agent_config(), w.clone(), w.clone()), w.heard)
        };
        let (agent, heard) = talk("HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Range: bytes 100-104/1234\r\nContent-Length: 5\r\n\r\nvoice");
        let mut a = ask(&agent, "https://site.test/files/a.onnx", 100, 104).unwrap();
        assert_eq!((a.status, a.start, a.total, a.length, a.page), (206, Some(100), Some(1234), Some(5), false));
        let mut body = String::new();
        a.body.read_to_string(&mut body).unwrap();
        assert_eq!(body, "voice");
        // The file and its range, the app's name and version; nothing else.
        let said = heard.lock().unwrap().to_lowercase();
        let mut lines: Vec<&str> = said.trim_end().lines().collect();
        assert_eq!(lines.remove(0), "get /files/a.onnx http/1.1");
        lines.sort();
        let app = concat!("user-agent: djmode/", env!("CARGO_PKG_VERSION"));
        assert_eq!(lines, ["accept-encoding: identity", "accept: */*", "host: site.test", "range: bytes=100-104", app]);

        // A page instead, and a refusal: answers too, not errors.
        let (agent, _) = talk("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 6\r\n\r\n<html>");
        let a = ask(&agent, "https://site.test/a", 0, 9).unwrap();
        assert_eq!((a.status, a.start, a.length, a.page), (200, None, Some(6), true));
        let (agent, _) = talk("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(ask(&agent, "https://site.test/a", 0, 9).unwrap().status, 404);
        // Cut short: the body says so.
        let (agent, _) = talk("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-9/10\r\nContent-Length: 10\r\n\r\nvoi");
        assert!(ask(&agent, "https://site.test/a", 0, 9).unwrap().body.read_to_end(&mut Vec::new()).is_err());
        // Never without TLS, not even when the site sends it there.
        let (agent, heard) = talk("HTTP/1.1 302 Found\r\nLocation: http://other.test/a\r\nContent-Length: 0\r\n\r\n");
        assert!(ask(&agent, "https://site.test/a", 0, 9).is_err() && ask(&agent, "http://site.test/a", 0, 9).is_err());
        assert_eq!(heard.lock().unwrap().matches("GET").count(), 1);
    }

    /// By hand, with the real files in the folder `DJ_MODELS`: they are the
    /// catalogue's, and the networks open.
    #[test]
    #[ignore]
    fn the_real_files() {
        let from = PathBuf::from(std::env::var("DJ_MODELS").expect("DJ_MODELS"));
        let home = folder("real");
        let files: Vec<PathBuf> = fs::read_dir(from).unwrap().map(|f| f.unwrap().path()).collect();
        assert_eq!(take_files(&MODELS, &home, &files), Ok(vec![Id::Vocal]));
        assert_eq!(missing(&home, &MODELS[0]), None);
        let at = |i: usize| MODELS[0].dir(&home).join(MODELS[0].files[i].name);
        let net = Separator::open(&at(0), &at(1), 2).unwrap();
        let track = Track::new(44100, (0..44100 * 2).map(|i| (i as f32 * 0.03).sin() * 0.3).collect());
        assert_eq!(net.vocal(&track, &Job::default()).unwrap().unwrap().len(), track.frames() * 2);
        fs::remove_dir_all(&home).ok();
    }
}
