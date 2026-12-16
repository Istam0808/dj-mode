//! Sampler banks. Bank 0 is the built-in one (sounds synthesised by the
//! engine); the user's own banks live in `sampler.json`, and sounds recorded
//! from a deck in the `samples` folder. Only the active bank is loaded into
//! the engine.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use dj_engine::decode::decode_file;
use dj_engine::sampler::loop_bpm;
use dj_engine::{DeckSnapshot, PadSettings, SampleMode, SamplerCmd, Track, Trigger, SAMPLER_PADS};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::AppState;

type CmdResult<T> = Result<T, String>;

const FILE: &str = "sampler.json";
const SAMPLES_DIR: &str = "samples";
const BUILT_IN_NAME: &str = "ВСТРОЕННЫЙ";
/// Longer files belong on a deck (and would eat memory on a pad).
const MAX_SECS: f64 = 60.0;
const NAME_MAX: usize = 24;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadFile {
    pub path: String,
    pub name: String,
    #[serde(flatten)]
    pub settings: PadSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bank {
    pub name: String,
    pub pads: Vec<Option<PadFile>>,
}

impl Bank {
    fn new(name: String) -> Self {
        Bank { name, pads: vec![None; SAMPLER_PADS] }
    }
}

/// What `sampler.json` holds. `active` counts the built-in bank as 0, so the
/// user's banks start at 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Banks {
    pub banks: Vec<Bank>,
    pub active: usize,
}

impl Default for Banks {
    fn default() -> Self {
        Banks { banks: vec![Bank::new("МОЙ БАНК".into())], active: 0 }
    }
}

impl Banks {
    fn user(&mut self, bank: usize) -> CmdResult<&mut Bank> {
        match bank {
            0 => Err("Встроенный банк не меняется — выберите свой банк".into()),
            b => self.banks.get_mut(b - 1).ok_or_else(|| "Нет такого банка".into()),
        }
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
        SamplerState { banks, generation: 0 }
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
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BankView {
    pub name: String,
    pub built_in: bool,
    pub pads: Vec<Option<PadView>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplerView {
    pub banks: Vec<BankView>,
    pub active: usize,
}

fn view(banks: &Banks) -> SamplerView {
    let built = BankView {
        name: BUILT_IN_NAME.into(),
        built_in: true,
        pads: built_in()
            .iter()
            .map(|s| Some(PadView { name: s.name.into(), settings: s.settings, missing: false }))
            .collect(),
    };
    let user = banks.banks.iter().map(|b| BankView {
        name: b.name.clone(),
        built_in: false,
        pads: b
            .pads
            .iter()
            .map(|p| {
                p.as_ref().map(|p| PadView {
                    name: p.name.clone(),
                    settings: p.settings,
                    missing: !Path::new(&p.path).exists(),
                })
            })
            .collect(),
    });
    SamplerView { banks: std::iter::once(built).chain(user).collect(), active: banks.active }
}

fn changed(app: &AppHandle, banks: &Banks) -> SamplerView {
    let v = view(banks);
    let _ = app.emit("sampler-changed", &v);
    v
}

fn error(app: &AppHandle, message: impl Into<String>) {
    let _ = app.emit("sampler-error", message.into());
}

// ------------------------------------------------------------ loading --

fn decode_sample(path: &Path) -> CmdResult<Track> {
    let t = decode_file(path).map_err(|e| e.to_string())?;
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
        let pads = match s.banks.active {
            0 => None,
            b => Some(s.banks.banks[b - 1].pads.clone()),
        };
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
                for (pad, p) in pads.into_iter().enumerate() {
                    let Some(p) = p else { continue };
                    if !current() {
                        return;
                    }
                    match decode_sample(Path::new(&p.path)) {
                        Ok(t) if still(pad, &p.path) => {
                            st.engine.sampler(SamplerCmd::Load { pad, sample: Some(Arc::new(t)), settings: p.settings });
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
    let mut s = st.sampler.lock().unwrap();
    let old = match s.banks.user(bank) {
        Ok(b) => b.pads[pad].replace(file.clone()),
        Err(e) => return error(app, e),
    };
    if s.banks.active == bank {
        st.engine.sampler(SamplerCmd::Load { pad, sample: Some(Arc::new(track)), settings: file.settings });
    }
    if let Some(old) = old {
        forget_file(&st.paths.data, &s.banks, &old.path);
    }
    save(&st.paths.data, &s.banks);
    changed(app, &s.banks);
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
fn write_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> std::io::Result<()> {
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
    view(&state.sampler.lock().unwrap().banks)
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
        changed(&app, &s.banks)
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
        changed(&app, &s.banks)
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
    Ok(changed(&app, &s.banks))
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
        (changed(&app, &s.banks), reload)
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
                    let file = PadFile { name: short(&file_name(&p)), path, settings };
                    assign(&app, bank, pad, file, track);
                }
                Err(e) => error(&app, format!("{}: {e}", file_name(&p))),
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Record a loop sample from a deck: its active loop, or `beats` beats from
/// the playhead. Taken from the decoded track, so it is instant and clean.
#[tauri::command]
pub fn sampler_record(app: AppHandle, state: State<AppState>, bank: usize, pad: usize, deck: usize, beats: f64) -> CmdResult<()> {
    check_pad(pad)?;
    if !(beats.is_finite() && beats > 0.0 && beats <= 64.0) {
        return Err("bad length".into());
    }
    state.sampler.lock().unwrap().banks.user(bank)?;
    let snap = state.engine.snapshot().decks.into_iter().nth(deck).ok_or("Нет такой деки")?;
    let (start, end, bpm) = record_region(&snap, beats)?;
    let (track, title) = {
        let decks = state.decks.lock().unwrap();
        let slot = decks.get(deck).ok_or("Нет такой деки")?;
        let track = slot.track.clone().filter(|t| t.id == snap.track_id).ok_or("Трек ещё загружается")?;
        let title = slot.meta.as_ref().map(|m| if m.title.is_empty() { file_name(Path::new(&m.path)) } else { m.title.clone() });
        (track, title.unwrap_or_default())
    };
    let length = match bpm {
        Some(b) => format!("{}", ((end - start) * b / 60.0 * 100.0).round() / 100.0),
        None => format!("{:.1} с", end - start),
    };
    let dir = state.paths.data.join(SAMPLES_DIR);
    thread::Builder::new()
        .name("sampler-record".into())
        .spawn(move || {
            let sr = track.sample_rate as f64;
            let b = ((end * sr).round() as usize).min(track.frames);
            let a = ((start * sr).round() as usize).min(b);
            let samples = track.samples[a * 2..b * 2].to_vec();
            drop(track);
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            let path = dir.join(format!("rec-{stamp}.wav"));
            let written = std::fs::create_dir_all(&dir).and_then(|_| write_wav(&path, sr as u32, &samples));
            if let Err(e) = written {
                return error(&app, format!("Не удалось сохранить запись: {e}"));
            }
            let settings = PadSettings { mode: SampleMode::Loop, trigger: Trigger::OnOff, volume: 1.0, bpm };
            let name = short(&format!("{} · {length}", short(&title)));
            let file = PadFile { path: path.to_string_lossy().into_owned(), name, settings };
            assign(&app, bank, pad, file, Track::new(sr as u32, samples));
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn sampler_clear(app: AppHandle, state: State<AppState>, bank: usize, pad: usize) -> CmdResult<SamplerView> {
    check_pad(pad)?;
    let mut s = state.sampler.lock().unwrap();
    let old = s.banks.user(bank)?.pads[pad].take();
    if s.banks.active == bank {
        state.engine.sampler(SamplerCmd::Load { pad, sample: None, settings: PadSettings::default() });
    }
    if let Some(old) = old {
        forget_file(&state.paths.data, &s.banks, &old.path);
    }
    save(&state.paths.data, &s.banks);
    Ok(changed(&app, &s.banks))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadChange {
    pub mode: SampleMode,
    pub trigger: Trigger,
    pub volume: f32,
}

#[tauri::command]
pub fn sampler_pad_settings(app: AppHandle, state: State<AppState>, bank: usize, pad: usize, change: PadChange) -> CmdResult<SamplerView> {
    check_pad(pad)?;
    let mut s = state.sampler.lock().unwrap();
    let active = s.banks.active == bank;
    let p = s.banks.user(bank)?.pads[pad].as_mut().ok_or("Пэд пустой")?;
    p.settings = PadSettings { mode: change.mode, trigger: change.trigger, volume: change.volume.clamp(0.0, 1.0), ..p.settings };
    let settings = p.settings;
    if active {
        state.engine.sampler(SamplerCmd::Settings { pad, settings });
    }
    save(&state.paths.data, &s.banks);
    Ok(changed(&app, &s.banks))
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
        assert_eq!((t.sample_rate, t.frames), (48000, 4800));
        assert!((t.samples[201] + 0.25).abs() < 1e-3);
        assert!((t.samples[200] - samples[200]).abs() < 1e-3);
    }

    #[test]
    fn banks_round_trip_and_protect_the_built_in_one() {
        let mut b = Banks::default();
        assert!(b.user(0).is_err());
        b.user(1).unwrap().pads[2] = Some(PadFile {
            path: "/x/a.wav".into(),
            name: "a".into(),
            settings: PadSettings { mode: SampleMode::Loop, trigger: Trigger::Hold, volume: 0.5, bpm: Some(124.0) },
        });
        let json = serde_json::to_string(&b).unwrap();
        assert!(json.contains(r#""trigger":"hold""#), "{json}");
        let back: Banks = serde_json::from_str(&json).unwrap();
        assert_eq!(back, b);
        assert!(back.referenced("/x/a.wav"));
    }
}
