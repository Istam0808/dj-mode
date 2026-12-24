//! Sampler banks. Bank 0 is the built-in one (sounds synthesised by the
//! engine); the user's own banks live in `sampler.json`, and sounds recorded
//! from a deck in the `samples` folder. Only the active bank is loaded into
//! the engine.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dj_engine::decode::decode_file;
use dj_engine::sampler::loop_bpm;
use dj_engine::{record_input, DeckSnapshot, EngineSnapshot, Follow, PadSettings, SampleMode, SamplerCmd, Track, Trigger, MAX_DECKS, SAMPLER_PADS};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::sampler_prep::{self, KeyMatch, Prepared};
use crate::AppState;

type CmdResult<T> = Result<T, String>;

const FILE: &str = "sampler.json";
const SAMPLES_DIR: &str = "samples";
const BUILT_IN_NAME: &str = "ВСТРОЕННЫЙ";
/// Longer files belong on a deck (and would eat memory on a pad).
const MAX_SECS: f64 = 60.0;
const NAME_MAX: usize = 24;
/// Announcements kept on pads have banks of their own.
const ANNOUNCEMENTS: &str = "АНОНСЫ";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadFile {
    pub path: String,
    pub name: String,
    #[serde(flatten)]
    pub settings: PadSettings,
    /// The pad's colour ("#rrggbb"); none: the sampler's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Stems heard, a bit each (vocal, melody, bass, kick, hihat); 0: all.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub stems: u8,
    /// The sample's key ("Am"), found or set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default)]
    pub key_match: KeyMatch,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

impl PadFile {
    pub fn new(path: String, name: String, settings: PadSettings) -> Self {
        PadFile { path, name, settings, color: None, stems: 0, key: None, key_match: KeyMatch::Off }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bank {
    pub name: String,
    pub pads: Vec<Option<PadFile>>,
    /// The track (file path) this bank belongs to: loading it onto a deck
    /// makes the bank active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
}

impl Bank {
    fn new(name: String) -> Self {
        Bank { name, pads: vec![None; SAMPLER_PADS], track: None }
    }
}

/// What `sampler.json` holds. `active` counts the built-in bank as 0, so the
/// user's banks start at 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Banks {
    pub banks: Vec<Bank>,
    pub active: usize,
    /// The deck the sampler plays through (`None`: straight to the master).
    pub route: Option<usize>,
}

impl Default for Banks {
    fn default() -> Self {
        Banks { banks: vec![Bank::new("МОЙ БАНК".into())], active: 0, route: None }
    }
}

impl Banks {
    fn user(&mut self, bank: usize) -> CmdResult<&mut Bank> {
        match bank {
            0 => Err("Встроенный банк не меняется — выберите свой банк".into()),
            b => self.banks.get_mut(b - 1).ok_or_else(|| "Нет такого банка".into()),
        }
    }

    /// The first empty pad of the banks for announcements: the bank (as
    /// `user` counts) and the pad. None left: a new bank.
    fn announcement_pad(&mut self) -> (usize, usize) {
        for n in 1.. {
            let name = if n == 1 { ANNOUNCEMENTS.to_string() } else { format!("{ANNOUNCEMENTS} {n}") };
            let Some(b) = self.banks.iter().position(|b| b.name == name) else {
                self.banks.push(Bank::new(name));
                return (self.banks.len(), 0);
            };
            if let Some(pad) = self.banks[b].pads.iter().position(Option::is_none) {
                return (b + 1, pad);
            }
        }
        unreachable!("there are only so many banks")
    }

    fn referenced(&self, path: &str) -> bool {
        self.banks.iter().flat_map(|b| &b.pads).flatten().any(|p| p.path == path)
    }
}

pub struct SamplerState {
    pub banks: Banks,
    /// Bumped whenever the active bank changes, so a slow load of the
    /// previous one stops sending pads.
    generation: u64,
    /// A recording from the master or the microphone is under way.
    recording: Option<Recording>,
    /// The active bank's pads as the engine has them (stems, key).
    prepared: Vec<Option<Prepared>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    pub bank: usize,
    pub pad: usize,
}

impl SamplerState {
    pub fn load(dir: &Path) -> Self {
        let mut banks: Banks = std::fs::read(dir.join(FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        for b in &mut banks.banks {
            b.pads.resize(SAMPLER_PADS, None);
        }
        if banks.active > banks.banks.len() {
            banks.active = 0;
        }
        banks.route = banks.route.filter(|&d| d < MAX_DECKS);
        SamplerState { banks, generation: 0, recording: None, prepared: (0..SAMPLER_PADS).map(|_| None).collect() }
    }

    /// The active bank's file on `pad`, if it is a user bank.
    fn active_file(&self, pad: usize) -> Option<&PadFile> {
        self.banks.banks.get(self.banks.active.checked_sub(1)?)?.pads.get(pad)?.as_ref()
    }

    /// Some pad of the active bank follows the deck's key.
    pub fn follows_key(&self) -> bool {
        self.prepared.iter().flatten().any(|p| p.base.is_some())
    }

    /// Pads whose key is off from what is heard now.
    pub fn rekey_jobs(&self, heard: sampler_prep::Heard) -> Vec<sampler_prep::Rekey> {
        (0..SAMPLER_PADS)
            .filter_map(|pad| {
                let p = self.prepared[pad].as_ref()?;
                let base = p.base.clone()?;
                let file = self.active_file(pad).filter(|f| f.path == p.path && f.stems == p.stems)?;
                let key = file.key.as_deref().and_then(dj_engine::analysis::Key::parse)?;
                let want = sampler_prep::shift_for(key, &file.settings, file.key_match, heard);
                sampler_prep::needs(p.shift, want).then(|| sampler_prep::Rekey { pad, generation: self.generation, path: p.path.clone(), base, shift: want })
            })
            .collect()
    }

    /// A pad moved into another key is still the one it was made for
    /// (same file, same stems): remember its new key (true: hand it to the
    /// engine).
    pub fn rekeyed(&mut self, job: &sampler_prep::Rekey, shift: f64) -> bool {
        if self.generation != job.generation {
            return false;
        }
        match self.prepared.get_mut(job.pad).and_then(Option::as_mut) {
            Some(p) if p.path == job.path && p.base.as_ref().is_some_and(|b| Arc::ptr_eq(b, &job.base)) => {
                p.shift = shift;
                true
            }
            _ => false,
        }
    }
}

fn save(dir: &Path, banks: &Banks) {
    match serde_json::to_vec_pretty(banks) {
        Ok(b) => {
            if let Err(e) = std::fs::write(dir.join(FILE), b) {
                log::warn!("could not save sampler banks: {e}");
            }
        }
        Err(e) => log::warn!("could not serialise sampler banks: {e}"),
    }
}

struct BuiltIn {
    name: &'static str,
    track: Arc<Track>,
    settings: PadSettings,
}

fn built_in() -> &'static [BuiltIn] {
    static SOUNDS: OnceLock<Vec<BuiltIn>> = OnceLock::new();
    SOUNDS.get_or_init(|| {
        dj_engine::sounds::builtin()
            .into_iter()
            .map(|s| BuiltIn { name: s.name, track: Arc::new(s.track), settings: s.settings })
            .collect()
    })
}

// --------------------------------------------------------------- view --

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PadView {
    pub name: String,
    #[serde(flatten)]
    pub settings: PadSettings,
    /// The file is gone (moved or deleted).
    pub missing: bool,
    pub color: Option<String>,
    pub stems: u8,
    pub key: Option<String>,
    pub key_match: KeyMatch,
    /// Semitones the sound playing now is moved by (active bank).
    pub shift: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BankView {
    pub name: String,
    pub built_in: bool,
    pub pads: Vec<Option<PadView>>,
    /// Name of the track the bank belongs to.
    pub track: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplerView {
    pub banks: Vec<BankView>,
    pub active: usize,
    pub route: Option<usize>,
    pub recording: Option<Recording>,
}

/// The active bank's name and its pads' names, for the phone remote.
pub fn pad_names(s: &SamplerState) -> (String, Vec<Option<String>>) {
    let v = view(s);
    match v.banks.into_iter().nth(v.active) {
        Some(b) => (b.name, b.pads.into_iter().map(|p| p.map(|p| p.name)).collect()),
        None => (String::new(), Vec::new()),
    }
}

fn view(s: &SamplerState) -> SamplerView {
    let banks = &s.banks;
    let built = BankView {
        name: BUILT_IN_NAME.into(),
        built_in: true,
        track: None,
        pads: built_in()
            .iter()
            .map(|s| {
                Some(PadView {
                    name: s.name.into(),
                    settings: s.settings,
                    missing: false,
                    color: None,
                    stems: 0,
                    key: None,
                    key_match: KeyMatch::Off,
                    shift: 0.0,
                })
            })
            .collect(),
    };
    let user = banks.banks.iter().enumerate().map(|(i, b)| BankView {
        name: b.name.clone(),
        built_in: false,
        track: b.track.as_deref().map(|p| file_name(Path::new(p))),
        pads: b
            .pads
            .iter()
            .enumerate()
            .map(|(pad, p)| {
                p.as_ref().map(|p| PadView {
                    name: p.name.clone(),
                    settings: p.settings,
                    missing: !Path::new(&p.path).exists(),
                    color: p.color.clone(),
                    stems: p.stems,
                    key: p.key.clone(),
                    key_match: p.key_match,
                    shift: match &s.prepared[pad] {
                        Some(pr) if banks.active == i + 1 && pr.path == p.path => pr.shift,
                        _ => 0.0,
                    },
                })
            })
            .collect(),
    });
    SamplerView { banks: std::iter::once(built).chain(user).collect(), active: banks.active, route: banks.route, recording: s.recording }
}

pub(crate) fn changed(app: &AppHandle, s: &SamplerState) -> SamplerView {
    let v = view(s);
    let _ = app.emit("sampler-changed", &v);
    v
}

fn error(app: &AppHandle, message: impl Into<String>) {
    let _ = app.emit("sampler-error", message.into());
}

// ------------------------------------------------------------ loading --

fn decode_sample(path: &Path) -> CmdResult<Track> {
    let t = decode_file(path).map_err(|e| crate::commands::decode_error(&e))?;
    if t.duration() > MAX_SECS {
        return Err(format!("Сэмпл длиннее {} секунд — такие файлы лучше играть с деки", MAX_SECS as u32));
    }
    Ok(t)
}

/// Load the active bank into the engine: built-in sounds at once, files on
/// a worker thread.
pub fn activate(app: &AppHandle) {
    let st = app.state::<AppState>();
    let (generation, bank, pads) = {
        let mut s = st.sampler.lock().unwrap();
        s.generation += 1;
        st.engine.sampler(SamplerCmd::Route(s.banks.route));
        let pads = match s.banks.active {
            0 => None,
            b => Some(s.banks.banks[b - 1].pads.clone()),
        };
        s.prepared.iter_mut().for_each(|p| *p = None);
        (s.generation, s.banks.active, pads)
    };
    let app = app.clone();
    let spawned = thread::Builder::new().name("sampler-load".into()).spawn(move || {
        let st = app.state::<AppState>();
        let current = || st.sampler.lock().unwrap().generation == generation;
        // Still the bank being loaded, and the pad still holds this file
        // (it may have been given a new one meanwhile).
        let still = |pad: usize, path: &str| {
            let s = st.sampler.lock().unwrap();
            s.generation == generation
                && s.banks.banks.get(bank.wrapping_sub(1)).and_then(|b| b.pads[pad].as_ref()).is_some_and(|p| p.path == path)
        };
        match pads {
            None => {
                for (pad, s) in built_in().iter().enumerate() {
                    if !current() {
                        return;
                    }
                    st.engine.sampler(SamplerCmd::Load { pad, sample: Some(s.track.clone()), settings: s.settings });
                }
            }
            Some(pads) => {
                // Empty the pads first, so a slow file never leaves the old
                // bank's sound on its pad.
                for pad in 0..SAMPLER_PADS {
                    st.engine.sampler(SamplerCmd::Load { pad, sample: None, settings: PadSettings::default() });
                }
                let heard = sampler_prep::heard(&st, &st.engine.snapshot());
                for (pad, p) in pads.into_iter().enumerate() {
                    let Some(p) = p else { continue };
                    if !current() {
                        return;
                    }
                    match decode_sample(Path::new(&p.path)) {
                        Ok(t) if still(pad, &p.path) => {
                            let (sample, prepared) = sampler_prep::make(t, &p, heard);
                            let mut s = st.sampler.lock().unwrap();
                            if s.generation == generation {
                                s.prepared[pad] = Some(prepared);
                                st.engine.sampler(SamplerCmd::Load { pad, sample: Some(sample), settings: p.settings });
                            }
                        }
                        Ok(_) => {}
                        Err(e) => log::warn!("sampler pad {pad}: {}: {e}", p.path),
                    }
                }
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("could not start the sampler loader: {e}");
    }
}

/// Put a decoded sample on `pad` of `bank`, remember it, and load it if the
/// bank is active.
fn assign(app: &AppHandle, bank: usize, pad: usize, file: PadFile, track: Track) {
    let st = app.state::<AppState>();
    let heard = sampler_prep::heard(&st, &st.engine.snapshot());
    let (sample, prepared) = sampler_prep::make(track, &file, heard);
    let mut s = st.sampler.lock().unwrap();
    let old = match s.banks.user(bank) {
        Ok(b) => b.pads[pad].replace(file.clone()),
        Err(e) => return error(app, e),
    };
    if s.banks.active == bank {
        s.prepared[pad] = Some(prepared);
        st.engine.sampler(SamplerCmd::Load { pad, sample: Some(sample), settings: file.settings });
    }
    if let Some(old) = old {
        forget_file(&st.paths.data, &s.banks, &old.path);
    }
    save(&st.paths.data, &s.banks);
    changed(app, &s);
}

/// Keep an announcement on a pad of its own bank (the active bank stays):
/// where it is, in words.
pub(crate) fn save_announcement(app: &AppHandle, name: &str, t: &Track) -> CmdResult<String> {
    // One at a time: two would take the same pad.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap();
    let st = app.state::<AppState>();
    let dir = st.paths.data.join(SAMPLES_DIR);
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("say-{stamp}.wav"));
    let (from, to) = pad_part(t);
    let samples = t.copy(from, to);
    std::fs::create_dir_all(&dir).and_then(|_| write_wav(&path, t.sample_rate, &samples)).map_err(|e| format!("Не удалось сохранить анонс: {e}"))?;
    let (bank, pad, bank_name) = {
        let mut s = st.sampler.lock().unwrap();
        let (bank, pad) = s.banks.announcement_pad();
        (bank, pad, s.banks.banks[bank - 1].name.clone())
    };
    let file = PadFile::new(path.to_string_lossy().into_owned(), short(name), PadSettings::default());
    assign(app, bank, pad, file, Track::new(t.sample_rate, samples));
    Ok(format!("{bank_name} · пэд {}", pad + 1))
}

/// The frames of an announcement a pad gets: without the silence that gives
/// the music time to go down (a pad answers at once), and not longer than a
/// pad takes (the echo of a minute's phrase is).
fn pad_part(t: &Track) -> (usize, usize) {
    let from = (0..t.frames()).find(|&i| t.frame(i as isize) != (0.0, 0.0)).unwrap_or(0);
    (from, t.frames().min(from + (MAX_SECS * t.sample_rate as f64) as usize))
}

/// Delete a recording no pad uses any more (only ones in our own folder).
fn forget_file(data: &Path, banks: &Banks, path: &str) {
    let p = Path::new(path);
    if p.parent() == Some(&data.join(SAMPLES_DIR)) && !banks.referenced(path) {
        let _ = std::fs::remove_file(p);
    }
}

fn check_pad(pad: usize) -> CmdResult<()> {
    if pad < SAMPLER_PADS {
        Ok(())
    } else {
        Err(format!("no pad {pad}"))
    }
}

fn file_name(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn short(name: &str) -> String {
    let name = name.trim();
    if name.chars().count() <= NAME_MAX {
        name.to_string()
    } else {
        name.chars().take(NAME_MAX - 1).collect::<String>() + "…"
    }
}

// ---------------------------------------------------------- recording --

/// The stretch of the deck's track to record: its active loop, or `beats`
/// beats from the beat nearest the playhead. Returns start, end (seconds)
/// and the tempo of the recording.
pub fn record_region(d: &DeckSnapshot, beats: f64) -> CmdResult<(f64, f64, Option<f64>)> {
    if !d.loaded {
        return Err("На деке нет трека".into());
    }
    let (start, end) = match (&d.loop_, d.bpm) {
        (Some(l), _) if l.active => (l.start, l.end),
        (_, Some(bpm)) => {
            let beat = 60.0 / bpm;
            let start = d.first_beat + ((d.position - d.first_beat) / beat).round() * beat;
            (start, start + beats * beat)
        }
        _ => return Err("У трека ещё нет сетки — включите луп, его можно записать".into()),
    };
    let (start, end) = (start.max(0.0), end.min(d.duration));
    if end - start < 0.05 {
        return Err("Слишком короткий кусок для записи".into());
    }
    Ok((start, end, d.bpm.or_else(|| loop_bpm(end - start))))
}

/// 16-bit stereo WAV.
pub(crate) fn write_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> std::io::Result<()> {
    let data = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&sample_rate.to_le_bytes());
    b.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    std::fs::write(path, b)
}

// ----------------------------------------------------------- commands --

#[tauri::command]
pub fn sampler_get(state: State<AppState>) -> SamplerView {
    view(&state.sampler.lock().unwrap())
}

#[tauri::command]
pub fn sampler_select_bank(app: AppHandle, state: State<AppState>, bank: usize) -> CmdResult<SamplerView> {
    let v = {
        let mut s = state.sampler.lock().unwrap();
        if bank > s.banks.banks.len() {
            return Err("Нет такого банка".into());
        }
        s.banks.active = bank;
        save(&state.paths.data, &s.banks);
        changed(&app, &s)
    };
    activate(&app);
    Ok(v)
}

#[tauri::command]
pub fn sampler_add_bank(app: AppHandle, state: State<AppState>) -> SamplerView {
    let v = {
        let mut s = state.sampler.lock().unwrap();
        let n = s.banks.banks.len() + 1;
        let name = (n..).map(|i| format!("БАНК {i}")).find(|name| s.banks.banks.iter().all(|b| &b.name != name));
        s.banks.banks.push(Bank::new(name.unwrap_or_default()));
        s.banks.active = s.banks.banks.len();
        save(&state.paths.data, &s.banks);
        changed(&app, &s)
    };
    activate(&app);
    v
}

#[tauri::command]
pub fn sampler_rename_bank(app: AppHandle, state: State<AppState>, bank: usize, name: String) -> CmdResult<SamplerView> {
    let mut s = state.sampler.lock().unwrap();
    let name = short(&name);
    if name.is_empty() {
        return Err("Пустое имя".into());
    }
    s.banks.user(bank)?.name = name;
    save(&state.paths.data, &s.banks);
    Ok(changed(&app, &s))
}

#[tauri::command]
pub fn sampler_remove_bank(app: AppHandle, state: State<AppState>, bank: usize) -> CmdResult<SamplerView> {
    let (v, reload) = {
        let mut s = state.sampler.lock().unwrap();
        s.banks.user(bank)?;
        let removed = s.banks.banks.remove(bank - 1);
        for p in removed.pads.into_iter().flatten() {
            forget_file(&state.paths.data, &s.banks, &p.path);
        }
        let reload = s.banks.active == bank;
        if reload {
            s.banks.active = 0;
        } else if s.banks.active > bank {
            s.banks.active -= 1;
        }
        save(&state.paths.data, &s.banks);
        (changed(&app, &s), reload)
    };
    if reload {
        activate(&app);
    }
    Ok(v)
}

/// Put an audio file on a pad. Decoded in the background; the result comes
/// as `sampler-changed` or `sampler-error`.
#[tauri::command]
pub fn sampler_assign(app: AppHandle, state: State<AppState>, bank: usize, pad: usize, path: String) -> CmdResult<()> {
    check_pad(pad)?;
    state.sampler.lock().unwrap().banks.user(bank)?;
    thread::Builder::new()
        .name("sampler-assign".into())
        .spawn(move || {
            let p = PathBuf::from(&path);
            match decode_sample(&p) {
                Ok(track) => {
                    let settings = PadSettings { bpm: loop_bpm(track.duration()), ..PadSettings::default() };
                    let file = PadFile::new(path, short(&file_name(&p)), settings);
                    assign(&app, bank, pad, file, track);
                }
                Err(e) => error(&app, format!("{}: {e}", file_name(&p))),
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Where a recorded sample comes from.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum RecordSource {
    Deck(usize),
    /// What the audience hears (after the master effects).
    Master,
    /// The default input: a microphone or line in.
    Mic,
}

/// Record a sample onto a pad. From a deck: its active loop, or `beats`
/// beats from the playhead, taken from the decoded track (instant and
/// clean). From the master: `beats` beats from the next beat. From the
/// microphone: `beats` beats at the tempo playing, from now.
#[tauri::command]
pub fn sampler_record(app: AppHandle, state: State<AppState>, bank: usize, pad: usize, source: RecordSource, beats: f64) -> CmdResult<()> {
    check_pad(pad)?;
    if !(beats.is_finite() && beats > 0.0 && beats <= 64.0) {
        return Err("bad length".into());
    }
    state.sampler.lock().unwrap().banks.user(bank)?;
    let deck = match source {
        RecordSource::Deck(d) => d,
        RecordSource::Master | RecordSource::Mic => return record_live(app, &state, bank, pad, source, beats),
    };
    let snap = state.engine.snapshot().decks.into_iter().nth(deck).ok_or("Нет такой деки")?;
    let (start, end, bpm) = record_region(&snap, beats)?;
    let (track, title) = {
        let decks = state.decks.lock().unwrap();
        let slot = decks.get(deck).ok_or("Нет такой деки")?;
        let track = slot.track.clone().filter(|t| t.id == snap.track_id).ok_or("Трек ещё загружается")?;
        let title = slot.meta.as_ref().map(|m| if m.title.is_empty() { file_name(Path::new(&m.path)) } else { m.title.clone() });
        (track, title.unwrap_or_default())
    };
    // A piece of a track is in the track's key.
    let key = sampler_prep::deck_key(&state, deck, snap.track_id).map(|k| k.name());
    let length = match bpm {
        Some(b) => format!("{}", ((end - start) * b / 60.0 * 100.0).round() / 100.0),
        None => format!("{:.1} с", end - start),
    };
    let dir = state.paths.data.join(SAMPLES_DIR);
    thread::Builder::new()
        .name("sampler-record".into())
        .spawn(move || {
            let sr = track.sample_rate as f64;
            let b = ((end * sr).round() as usize).min(track.frames());
            let a = ((start * sr).round() as usize).min(b);
            let samples = track.copy(a, b);
            drop(track);
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let path = dir.join(format!("rec-{stamp}.wav"));
            let written = std::fs::create_dir_all(&dir).and_then(|_| write_wav(&path, sr as u32, &samples));
            if let Err(e) = written {
                return error(&app, format!("Не удалось сохранить запись: {e}"));
            }
            let settings = PadSettings { mode: SampleMode::Loop, trigger: Trigger::OnOff, bpm, ..PadSettings::default() };
            let name = short(&format!("{} · {length}", short(&title)));
            let file = PadFile { key, ..PadFile::new(path.to_string_lossy().into_owned(), name, settings) };
            assign(&app, bank, pad, file, Track::new(sr as u32, samples));
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Tempo heard: that of the playing deck loudest in the master.
pub fn heard_bpm(snap: &EngineSnapshot) -> Option<f64> {
    snap.decks
        .iter()
        .filter(|d| d.playing && d.loaded)
        .filter_map(|d| d.bpm.map(|b| (d.out_gain, b * (1.0 + d.tempo))))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, b)| b)
}

/// Record from the master or the microphone, on a thread of its own.
fn record_live(app: AppHandle, state: &AppState, bank: usize, pad: usize, source: RecordSource, beats: f64) -> CmdResult<()> {
    {
        let mut s = state.sampler.lock().unwrap();
        if s.recording.is_some() {
            return Err("Уже идёт запись — дождитесь её конца".into());
        }
        s.recording = Some(Recording { bank, pad });
        changed(&app, &s);
    }
    let snap = state.engine.snapshot();
    let bpm = heard_bpm(&snap);
    let tap = match source {
        RecordSource::Master => match state.engine.capture_start(beats) {
            Some(t) => Some(t),
            None => {
                finish_recording(&app);
                return Err("Звуковой движок занят — попробуйте ещё раз".into());
            }
        },
        _ => None,
    };
    let master_sr = snap.sample_rate;
    let dir = state.paths.data.join(SAMPLES_DIR);
    let fail = app.clone();
    let spawned = thread::Builder::new().name("sampler-live".into()).spawn(move || {
        let taken = match tap {
            Some(mut tap) => {
                // At most two seconds a beat, plus the wait for the first.
                let deadline = Instant::now() + Duration::from_secs_f64(beats * 2.0 + 4.0);
                let mut buf = Vec::new();
                while !tap.closed() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(20));
                    tap.drain(&mut buf, usize::MAX);
                }
                tap.drain(&mut buf, usize::MAX);
                if !tap.closed() {
                    app.state::<AppState>().engine.capture_stop();
                    Err("С мастера не пришло звука — звуковой выход работает?".to_string())
                } else if master_sr == 0 {
                    Err("Звуковой выход не открыт".into())
                } else {
                    Ok((master_sr, buf))
                }
            }
            None => {
                let secs = beats * 60.0 / bpm.unwrap_or(120.0);
                let stop = AtomicBool::new(false);
                record_input(|sr| (secs * sr as f64).round() as usize, &stop).map_err(|e| format!("Микрофон: {e}"))
            }
        };
        let result = taken.and_then(|(sr, samples)| {
            let loud = samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            if samples.len() < 64 {
                return Err("Запись пустая".into());
            }
            if loud < 1e-4 {
                return Err(match source {
                    RecordSource::Mic => "Микрофон молчит. На Mac проверьте доступ: Системные настройки → Конфиденциальность и безопасность → Микрофон".into(),
                    _ => "На мастере тишина — записывать нечего".into(),
                });
            }
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let path = dir.join(format!("rec-{stamp}.wav"));
            std::fs::create_dir_all(&dir).and_then(|_| write_wav(&path, sr, &samples)).map_err(|e| format!("Не удалось сохранить запись: {e}"))?;
            let secs = samples.len() as f64 / 2.0 / sr as f64;
            let (settings, length) = match (source, bpm) {
                // The master capture is whole beats long, whatever played.
                (RecordSource::Master, _) => {
                    let b = beats * 60.0 / secs;
                    (PadSettings { mode: SampleMode::Loop, trigger: Trigger::OnOff, bpm: Some(b), ..PadSettings::default() }, format!("{beats}"))
                }
                (_, Some(b)) => (PadSettings { mode: SampleMode::Loop, trigger: Trigger::OnOff, bpm: Some(b), ..PadSettings::default() }, format!("{beats}")),
                (_, None) => (PadSettings::default(), format!("{secs:.1} с")),
            };
            let label = if matches!(source, RecordSource::Master) { "МАСТЕР" } else { "МИКРОФОН" };
            let file = PadFile::new(path.to_string_lossy().into_owned(), short(&format!("{label} · {length}")), settings);
            Ok((file, Track::new(sr, samples)))
        });
        finish_recording(&app);
        match result {
            Ok((file, track)) => assign(&app, bank, pad, file, track),
            Err(e) => error(&app, e),
        }
    });
    if let Err(e) = spawned {
        finish_recording(&fail);
        return Err(e.to_string());
    }
    Ok(())
}

fn finish_recording(app: &AppHandle) {
    let st = app.state::<AppState>();
    let mut s = st.sampler.lock().unwrap();
    s.recording = None;
    changed(app, &s);
}

/// Play the sampler through a deck's channel (EQ, filter, effects, fader
/// and crossfader), or straight into the master.
#[tauri::command]
pub fn sampler_route(app: AppHandle, state: State<AppState>, deck: Option<usize>) -> CmdResult<SamplerView> {
    if deck.is_some_and(|d| d >= MAX_DECKS) {
        return Err("Нет такой деки".into());
    }
    let mut s = state.sampler.lock().unwrap();
    s.banks.route = deck;
    state.engine.sampler(SamplerCmd::Route(deck));
    save(&state.paths.data, &s.banks);
    Ok(changed(&app, &s))
}

/// Tie a bank to the track on `deck` (one bank per track), or untie it.
#[tauri::command]
pub fn sampler_link_bank(app: AppHandle, state: State<AppState>, bank: usize, deck: Option<usize>) -> CmdResult<SamplerView> {
    let path = match deck {
        Some(d) => {
            let decks = state.decks.lock().unwrap();
            let meta = decks.get(d).and_then(|slot| slot.meta.as_ref()).ok_or("На деке нет трека")?;
            Some(meta.path.clone())
        }
        None => None,
    };
    let mut s = state.sampler.lock().unwrap();
    s.banks.user(bank)?;
    if let Some(p) = &path {
        for b in &mut s.banks.banks {
            if b.track.as_ref() == Some(p) {
                b.track = None;
            }
        }
    }
    s.banks.user(bank)?.track = path;
    save(&state.paths.data, &s.banks);
    Ok(changed(&app, &s))
}

/// A track went onto a deck: the bank that belongs to it takes over.
pub fn track_loaded(app: &AppHandle, path: &str) {
    let st = app.state::<AppState>();
    {
        let mut s = st.sampler.lock().unwrap();
        let Some(i) = s.banks.banks.iter().position(|b| b.track.as_deref() == Some(path)) else { return };
        if s.banks.active == i + 1 {
            return;
        }
        s.banks.active = i + 1;
        save(&st.paths.data, &s.banks);
        changed(app, &s);
    }
    activate(app);
}

/// The sample on a pad as `points` peaks (0 … 1), for the trim editor.
#[tauri::command]
pub async fn sampler_peaks(state: State<'_, AppState>, bank: usize, pad: usize, points: usize) -> CmdResult<Vec<f32>> {
    check_pad(pad)?;
    let track = match bank {
        0 => built_in()[pad].track.clone(),
        b => {
            let path = {
                let s = state.sampler.lock().unwrap();
                let bank = s.banks.banks.get(b.wrapping_sub(1)).ok_or("Нет такого банка")?;
                bank.pads[pad].as_ref().ok_or("Пэд пустой")?.path.clone()
            };
            Arc::new(decode_sample(Path::new(&path))?)
        }
    };
    Ok(peaks(&track, points.clamp(16, 2000)))
}

fn peaks(t: &Track, points: usize) -> Vec<f32> {
    let frames = t.frames();
    let per = (frames as f64 / points as f64).max(1.0);
    (0..points)
        .map(|i| {
            let a = ((i as f64 * per) as usize).min(frames);
            let b = (((i + 1) as f64 * per) as usize).clamp(a, frames);
            t.copy(a, b).iter().fold(0.0f32, |m, v| m.max(v.abs())).min(1.0)
        })
        .collect()
}

#[tauri::command]
pub fn sampler_clear(app: AppHandle, state: State<AppState>, bank: usize, pad: usize) -> CmdResult<SamplerView> {
    check_pad(pad)?;
    let mut s = state.sampler.lock().unwrap();
    let old = s.banks.user(bank)?.pads[pad].take();
    if s.banks.active == bank {
        s.prepared[pad] = None;
        state.engine.sampler(SamplerCmd::Load { pad, sample: None, settings: PadSettings::default() });
    }
    if let Some(old) = old {
        forget_file(&state.paths.data, &s.banks, &old.path);
    }
    save(&state.paths.data, &s.banks);
    Ok(changed(&app, &s))
}

/// What the sample editor changes; what is left out stays.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PadChange {
    pub mode: Option<SampleMode>,
    pub trigger: Option<Trigger>,
    pub volume: Option<f32>,
    /// The trimmed part, as fractions of the sample.
    pub start: Option<f32>,
    pub end: Option<f32>,
    pub follow: Option<Follow>,
    pub gain_db: Option<f32>,
    /// Its tempo; 0: none.
    pub bpm: Option<f64>,
    pub name: Option<String>,
    /// "#rrggbb"; "": the sampler's own.
    pub color: Option<String>,
    pub stems: Option<u8>,
    /// "Am", "8A"…; "": not known.
    pub key: Option<String>,
    pub key_match: Option<KeyMatch>,
}

fn is_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit())
}

/// `p` with `change` applied, or why not.
fn changed_pad(p: &PadFile, change: PadChange) -> CmdResult<PadFile> {
    let mut n = p.clone();
    let fin = |v: Option<f32>, d: f32| v.filter(|v| v.is_finite()).map_or(d, |v| v.clamp(0.0, 1.0));
    let (start, end) = (fin(change.start, p.settings.start), fin(change.end, p.settings.end));
    if end - start < 0.005 {
        return Err("Слишком короткий кусок".into());
    }
    let bpm = match change.bpm {
        None => p.settings.bpm,
        Some(b) if !b.is_finite() || b <= 0.0 => None,
        Some(b) if (20.0..=400.0).contains(&b) => Some(b),
        Some(_) => return Err("Темп сэмпла — от 20 до 400 BPM".into()),
    };
    n.settings = PadSettings {
        mode: change.mode.unwrap_or(p.settings.mode),
        trigger: change.trigger.unwrap_or(p.settings.trigger),
        volume: change.volume.filter(|v| v.is_finite()).map_or(p.settings.volume, |v| v.clamp(0.0, 1.0)),
        start,
        end,
        bpm,
        follow: change.follow.unwrap_or(p.settings.follow),
        gain_db: change.gain_db.filter(|g| g.is_finite()).map_or(p.settings.gain_db, |g| g.clamp(-24.0, 12.0)),
    };
    if let Some(name) = change.name {
        let name: String = name.trim().chars().take(NAME_MAX).collect();
        if name.is_empty() {
            return Err("У сэмпла должно быть имя".into());
        }
        n.name = name;
    }
    if let Some(c) = change.color {
        n.color = match c.trim() {
            "" => None,
            c if is_color(c) => Some(c.to_ascii_lowercase()),
            c => return Err(format!("Не цвет: {c}")),
        };
    }
    if let Some(m) = change.stems {
        n.stems = match m & sampler_prep::ALL_STEMS {
            sampler_prep::ALL_STEMS => 0,
            m => m,
        };
    }
    if let Some(k) = change.key {
        n.key = match k.trim() {
            "" => None,
            k => Some(dj_engine::analysis::Key::parse(k).ok_or_else(|| format!("Не понимаю тональность «{k}»: например Am, F#, 8A"))?.name()),
        };
    }
    n.key_match = change.key_match.unwrap_or(p.key_match);
    Ok(n)
}

#[tauri::command]
pub fn sampler_pad_settings(app: AppHandle, state: State<AppState>, bank: usize, pad: usize, change: PadChange) -> CmdResult<SamplerView> {
    check_pad(pad)?;
    let mut s = state.sampler.lock().unwrap();
    let active = s.banks.active == bank;
    let slot = &mut s.banks.user(bank)?.pads[pad];
    let old = slot.as_ref().ok_or("Пэд пустой")?;
    let next = changed_pad(old, change)?;
    // Other stems, or the key followed now or no longer: made again.
    let remake = active && (next.stems != old.stems || (next.key_match == KeyMatch::Off) != (old.key_match == KeyMatch::Off));
    *slot = Some(next.clone());
    if active {
        state.engine.sampler(SamplerCmd::Settings { pad, settings: next.settings });
    }
    save(&state.paths.data, &s.banks);
    if remake {
        remake_pad(&app, s.generation, pad, next);
    }
    Ok(changed(&app, &s))
}

/// Make a pad's sound again (its stems or key changed), on a thread; what
/// plays carries on in the new one.
fn remake_pad(app: &AppHandle, generation: u64, pad: usize, file: PadFile) {
    let app = app.clone();
    let spawned = thread::Builder::new().name("sampler-remake".into()).spawn(move || {
        let st = app.state::<AppState>();
        let track = match decode_sample(Path::new(&file.path)) {
            Ok(t) => t,
            Err(e) => return error(&app, format!("{}: {e}", file.name)),
        };
        let heard = sampler_prep::heard(&st, &st.engine.snapshot());
        let (sample, prepared) = sampler_prep::make(track, &file, heard);
        let mut s = st.sampler.lock().unwrap();
        let same = s.active_file(pad).is_some_and(|f| f.path == file.path && f.stems == file.stems && f.key_match == file.key_match);
        if s.generation == generation && same {
            s.prepared[pad] = Some(prepared);
            st.engine.sampler(SamplerCmd::Swap { pad, sample });
            changed(&app, &s);
        }
    });
    if let Err(e) = spawned {
        log::warn!("could not start the sampler: {e}");
    }
}

/// Find the key of the part of a pad's sample that plays, and keep it.
#[tauri::command]
pub async fn sampler_detect_key(app: AppHandle, bank: usize, pad: usize) -> CmdResult<String> {
    check_pad(pad)?;
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let (path, settings) = {
            let mut s = st.sampler.lock().unwrap();
            let p = s.banks.user(bank)?.pads[pad].as_ref().ok_or("Пэд пустой")?;
            (p.path.clone(), p.settings)
        };
        let t = decode_sample(Path::new(&path))?;
        let (lo, hi) = settings.span(t.frames());
        let mono: Vec<f32> = t.copy(lo as usize, hi as usize).as_chunks::<2>().0.iter().map(|[l, r]| 0.5 * (l + r)).collect();
        let key = dj_engine::analysis::key::detect(&mono, t.sample_rate).ok_or("Тональность не слышна: в сэмпле мало нот")?.name();
        let mut s = st.sampler.lock().unwrap();
        if let Some(p) = s.banks.user(bank)?.pads[pad].as_mut().filter(|p| p.path == path) {
            p.key = Some(key.clone());
        }
        save(&st.paths.data, &s.banks);
        changed(&app, &s);
        Ok(key)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Playing the pads: goes straight to the audio thread.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum SamplerAction {
    PadDown(usize),
    PadUp(usize),
    Stop(usize),
    StopAll,
    Volume(f32),
    Pfl(bool),
}

impl From<SamplerAction> for SamplerCmd {
    fn from(a: SamplerAction) -> Self {
        match a {
            SamplerAction::PadDown(p) => SamplerCmd::PadDown(p),
            SamplerAction::PadUp(p) => SamplerCmd::PadUp(p),
            SamplerAction::Stop(p) => SamplerCmd::Stop(p),
            SamplerAction::StopAll => SamplerCmd::StopAll,
            SamplerAction::Volume(v) => SamplerCmd::Volume(v),
            SamplerAction::Pfl(on) => SamplerCmd::Pfl(on),
        }
    }
}

#[tauri::command]
pub fn sampler_action(state: State<AppState>, action: SamplerAction) {
    state.engine.sampler(action.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::LoopSnapshot;

    fn deck(position: f64, bpm: Option<f64>) -> DeckSnapshot {
        let mut d: DeckSnapshot = dj_engine::Engine::new().snapshot().decks.remove(0);
        d.loaded = true;
        d.duration = 60.0;
        d.position = position;
        d.bpm = bpm;
        d.first_beat = 0.1;
        d
    }

    #[test]
    fn records_the_loop_or_beats_from_the_nearest_beat() {
        // 120 BPM, beats at 0.1, 0.6, 1.1 …; the playhead just past 10.1.
        let d = deck(10.13, Some(120.0));
        let (a, b, bpm) = record_region(&d, 4.0).unwrap();
        assert!((a - 10.1).abs() < 1e-9 && (b - 12.1).abs() < 1e-9);
        assert_eq!(bpm, Some(120.0));

        let mut d = deck(10.13, None);
        assert!(record_region(&d, 4.0).is_err(), "no grid, no loop");
        d.loop_ = Some(LoopSnapshot { start: 3.0, end: 5.0, active: true });
        let (a, b, bpm) = record_region(&d, 4.0).unwrap();
        assert_eq!((a, b), (3.0, 5.0));
        assert!((bpm.unwrap() - 120.0).abs() < 1e-9, "from the loop's length");

        let mut d = deck(59.5, Some(120.0));
        d.loop_ = None;
        let (_, b, _) = record_region(&d, 8.0).unwrap();
        assert_eq!(b, 60.0, "stops at the end of the track");
    }

    #[test]
    fn recordings_decode_back() {
        let dir = std::env::temp_dir().join(format!("djmode-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        let samples: Vec<f32> = (0..4800).flat_map(|i| [(i as f32 / 100.0).sin() * 0.5, -0.25]).collect();
        write_wav(&path, 48000, &samples).unwrap();
        let t = decode_file(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!((t.sample_rate, t.frames()), (48000, 4800));
        assert!((t.as_slice().unwrap()[201] + 0.25).abs() < 1e-3);
        assert!((t.as_slice().unwrap()[200] - samples[200]).abs() < 1e-3);
    }

    #[test]
    fn banks_round_trip_and_protect_the_built_in_one() {
        let mut b = Banks::default();
        assert!(b.user(0).is_err());
        b.user(1).unwrap().pads[2] = Some(PadFile {
            color: Some("#ff8800".into()),
            stems: 0b11110,
            key: Some("Am".into()),
            key_match: KeyMatch::Compatible,
            ..PadFile::new(
                "/x/a.wav".into(),
                "a".into(),
                PadSettings { mode: SampleMode::Loop, trigger: Trigger::Hold, volume: 0.5, bpm: Some(124.0), ..PadSettings::default() },
            )
        });
        let json = serde_json::to_string(&b).unwrap();
        assert!(json.contains(r#""trigger":"hold""#), "{json}");
        let back: Banks = serde_json::from_str(&json).unwrap();
        assert_eq!(back, b);
        assert!(back.referenced("/x/a.wav"));
    }

    #[test]
    fn announcements_get_banks_of_their_own() {
        let mut b = Banks::default();
        assert_eq!((b.announcement_pad(), b.active), ((2, 0), 0), "after the user's own, which stays");
        assert_eq!(b.banks[1].name, "АНОНСЫ");
        let file = |i: usize| PadFile::new(format!("/say-{i}.wav"), "a".into(), PadSettings::default());
        for i in 0..SAMPLER_PADS {
            assert_eq!(b.announcement_pad(), (2, i));
            b.user(2).unwrap().pads[i] = Some(file(i));
        }
        // Full: another one, and the first again once a pad is free.
        assert_eq!(b.announcement_pad(), (3, 0));
        assert_eq!(b.banks[2].name, "АНОНСЫ 2");
        b.user(2).unwrap().pads[3] = None;
        assert_eq!(b.announcement_pad(), (2, 3));
        // The silence before a phrase stays out, and so does what is over a
        // minute.
        let said = |secs: usize| Track::new(100, [vec![0.0; 30], vec![0.1; secs * 200], vec![0.0; 10]].concat());
        assert_eq!(pad_part(&said(2)), (15, 220));
        assert_eq!(pad_part(&said(61)), (15, 6015));
    }

    #[test]
    fn the_editor_changes_only_what_it_sends() {
        let p = PadFile::new("/x/a.wav".into(), "a".into(), PadSettings { bpm: Some(120.0), ..PadSettings::default() });
        let ch = |json: &str| changed_pad(&p, serde_json::from_str(json).unwrap());
        let n = ch(r##"{"name":"  Труба  ","color":"#FF8800","key":"8a","stems":31,"keyMatch":"exact","follow":"pitched","gainDb":40}"##).unwrap();
        assert_eq!((n.name.as_str(), n.color.as_deref(), n.key.as_deref()), ("Труба", Some("#ff8800"), Some("Am")));
        assert_eq!((n.stems, n.key_match, n.settings.follow, n.settings.gain_db), (0, KeyMatch::Exact, Follow::Pitched, 12.0), "every stem is all of it");
        assert_eq!((n.settings.bpm, n.settings.mode, n.settings.volume), (Some(120.0), SampleMode::Drop, 1.0), "the rest stays");
        assert_eq!(ch(r#"{"bpm":0}"#).unwrap().settings.bpm, None);
        assert_eq!(ch(r#"{"stems":1}"#).unwrap().stems, 1);
        assert_eq!(ch(r#"{"color":""}"#).unwrap().color, None);
        assert!(ch(r#"{"name":"   "}"#).is_err());
        assert!(ch(r#"{"color":"red"}"#).is_err());
        assert!(ch(r#"{"key":"H#"}"#).unwrap_err().contains("тональность"));
        assert!(ch(r#"{"bpm":900}"#).is_err());
        assert!(ch(r#"{"start":0.5,"end":0.5}"#).is_err());
    }

    #[test]
    fn old_banks_file_still_loads_and_peaks_fit() {
        let old = r#"{"banks":[{"name":"A","pads":[null,{"path":"/a.wav","name":"a","mode":"drop","trigger":"stutter","volume":1.0,"bpm":null}]}],"active":1}"#;
        let b: Banks = serde_json::from_str(old).unwrap();
        assert_eq!((b.route, b.banks[0].track.as_deref()), (None, None));
        let s = b.banks[0].pads[1].as_ref().unwrap().settings;
        assert_eq!((s.start, s.end), (0.0, 1.0), "untrimmed");

        let t = Track::new(100, (0..200).flat_map(|i| [if i == 150 { -0.8 } else { 0.1 }, 0.0]).collect());
        let p = peaks(&t, 4);
        assert_eq!(p.len(), 4);
        assert!((p[3] - 0.8).abs() < 1e-6 && (p[0] - 0.1).abs() < 1e-6, "{p:?}");
    }

}
