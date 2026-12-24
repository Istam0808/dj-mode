//! Timecode vinyl (DVS): which input, which decks, calibration; where the
//! needle is: modes, learning a record, our own signal as a file.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use dj_engine::poscode::{self, LearnError, Learned, Onset};
use dj_engine::{DeviceInfo, Record, TimecodeConfig, TimecodeDeck, TimecodeInfo, TimecodeMode};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::control::tosc::named;
use crate::{settings, AppState};

type CmdResult<T> = Result<T, String>;

use crate::UI_DECKS as DECKS;
const CALIBRATE_SECS: f64 = 2.0;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimecodeStatus {
    config: TimecodeConfig,
    /// The input, while open.
    info: Option<TimecodeInfo>,
    error: Option<String>,
}

fn cleaned(mut c: TimecodeConfig) -> TimecodeConfig {
    c.decks.resize_with(DECKS, TimecodeDeck::default);
    for d in &mut c.decks {
        d.tone = if d.tone.is_finite() { d.tone.clamp(100.0, 10000.0) } else { 1000.0 };
        d.learned = d.learned.filter(|c| c.valid());
        if d.record == Record::Learned && d.learned.is_none() {
            d.record = Record::Tone;
        }
        // Our record plays 1 kHz: a tone left over from another one would
        // put the needle in the wrong place. (A calibrated one stays.)
        if d.record == Record::Own && (d.tone / dj_engine::timecode::TONE_1K - 1.0).abs() > 0.1 {
            d.tone = dj_engine::timecode::TONE_1K;
        }
        if d.code().is_none() {
            d.mode = TimecodeMode::Relative;
        }
    }
    c
}

/// What the needle's place does to `deck`, from the window or a controller;
/// the input stays as it is.
pub fn set_mode(app: &AppHandle, deck: usize, mode: TimecodeMode) -> CmdResult<()> {
    let st = app.state::<AppState>();
    let mut s = st.settings.lock().unwrap();
    let mut config = cleaned(s.timecode.clone());
    let d = config.decks.get_mut(deck).ok_or("Нет такой деки")?;
    if mode != TimecodeMode::Relative && d.code().is_none() {
        return Err("Нужна пластинка DJ Mode или выученная: у простого тона нет кода места".into());
    }
    d.mode = mode;
    st.engine.timecode_mode(deck, mode);
    if s.timecode != config {
        s.timecode = config;
        settings::save(&st.paths.data, &s);
    }
    Ok(())
}

/// Open the input for `config` (or close it), keeping the old one if the new
/// cannot be opened.
fn open(state: &AppState, config: &TimecodeConfig) -> CmdResult<Option<TimecodeInfo>> {
    let mut cur = state.timecode.lock().unwrap();
    if !config.active() {
        *cur = None;
        return Ok(None);
    }
    // One input at a time: close it first (a device may not open twice).
    *cur = None;
    let input = state.engine.timecode_open(config).map_err(|e| e.to_string())?;
    let info = input.info.clone();
    *cur = Some(input);
    Ok(Some(info))
}

/// At start: the saved settings.
pub fn start(state: &AppState) {
    let config = cleaned(state.settings.lock().unwrap().timecode.clone());
    if config.active() {
        match open(state, &config) {
            Ok(Some(i)) => log::info!("timecode: {} ({} ch, {} Hz)", i.device, i.channels, i.sample_rate),
            Ok(None) => {}
            Err(e) => log::warn!("timecode input did not open: {e}"),
        }
    }
}

#[tauri::command]
pub fn timecode_devices() -> Vec<DeviceInfo> {
    dj_engine::input_devices()
}

#[tauri::command]
pub fn timecode_status(state: State<AppState>) -> TimecodeStatus {
    let config = cleaned(state.settings.lock().unwrap().timecode.clone());
    let cur = state.timecode.lock().unwrap();
    TimecodeStatus { config, info: cur.as_ref().map(|i| i.info.clone()), error: cur.as_ref().and_then(|i| i.error()) }
}

#[tauri::command]
pub fn timecode_apply(state: State<AppState>, config: TimecodeConfig) -> CmdResult<Option<TimecodeInfo>> {
    let config = cleaned(config);
    let info = open(&state, &config)?;
    let mut s = state.settings.lock().unwrap();
    s.timecode = config;
    settings::save(&state.paths.data, &s);
    Ok(info)
}

/// Measure the record on `deck` (playing forward at 0 % pitch) and keep
/// what was found as its tone.
#[tauri::command]
pub async fn timecode_calibrate(app: AppHandle, deck: usize) -> CmdResult<TimecodeDeck> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let found = {
            let cur = st.timecode.lock().unwrap();
            let input = cur.as_ref().ok_or(OFF)?;
            input.calibrate(deck, CALIBRATE_SECS)
        };
        let (hz, reverse) = found.ok_or(QUIET)?;
        let mut config = cleaned(st.settings.lock().unwrap().timecode.clone());
        let d = config.decks.get_mut(deck).ok_or("Нет такой деки")?;
        let per_33 = if d.rpm45 { dj_engine::timecode::RPM_45 } else { 1.0 };
        d.tone = ((hz / per_33) * 10.0).round() / 10.0;
        d.reverse = reverse;
        let result = d.clone();
        open(&st, &config)?;
        let mut s = st.settings.lock().unwrap();
        s.timecode = config;
        settings::save(&st.paths.data, &s);
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What the needle's place does to the deck.
#[tauri::command]
pub fn timecode_mode(app: AppHandle, deck: usize, mode: TimecodeMode) -> CmdResult<()> {
    set_mode(&app, deck, mode)
}

/// How learning a record goes (event `timecode-learn`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Learning {
    deck: usize,
    phase: Phase,
    /// How much of the record was heard.
    secs: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    /// For the needle and the turntable.
    Wait,
    Listen,
    Solve,
}

/// How long to wait for a sound, and how much of the record to hear.
const LEARN_WAIT_SECS: f64 = 20.0;
const LEARN_SECS: f64 = 20.0;
const OFF: &str = "Таймкод не слушает вход: выберите вход для деки и проверьте, что звуковая карта подключена";
const QUIET: &str = "Сигнала с пластинки не слышно: поставьте иглу и запустите вертушку";
const BROKEN_OFF: &str = "Настройки таймкода изменились: выучите пластинку ещё раз";

/// One record is learned at a time.
static LEARNING: AtomicBool = AtomicBool::new(false);

/// Collect a record from where it starts playing. `take` adds what came since
/// the last call (an error ends it), `pause` waits a little and says how
/// many seconds went by since the start, `tell` hears how it goes.
fn hear(
    rate: f64,
    mut take: impl FnMut(&mut Vec<[f32; 2]>) -> CmdResult<()>,
    mut pause: impl FnMut() -> f64,
    mut tell: impl FnMut(Phase, f64),
) -> CmdResult<Vec<[f32; 2]>> {
    let mut heard = Vec::new();
    let mut onset = Onset::new(rate);
    tell(Phase::Wait, 0.0);
    let start = loop {
        let now = pause();
        let had = heard.len();
        take(&mut heard)?;
        if let Some(from) = onset.feed(&heard[had..]) {
            heard.drain(..from);
            break now;
        }
        // (What is heard at the last moment may be it.)
        if now > LEARN_WAIT_SECS + if onset.hears() { 1.0 } else { 0.0 } {
            return Err(QUIET.into());
        }
    };
    let want = (LEARN_SECS * rate) as usize;
    let mut told = 0;
    // (An input that has stopped sending ends it, too.)
    while heard.len() < want && pause() - start < LEARN_SECS + 3.0 {
        take(&mut heard)?;
        let secs = (heard.len() as f64 / rate) as u32;
        if secs != told {
            told = secs;
            tell(Phase::Listen, secs as f64);
        }
    }
    heard.truncate(want);
    Ok(heard)
}

fn why(e: LearnError) -> &'static str {
    match e {
        LearnError::Quiet => QUIET,
        LearnError::Unsteady => "Скорость плавает: запустите вертушку на 0 % и не трогайте пластинку",
        LearnError::NoCode => {
            "Код места на этой пластинке прочитать не удалось: он записан не так, как умеет программа, или пластинка изношена. Относительный режим с ней работает"
        }
    }
}

/// `d` with the record it plays learned: its tone as at 33⅓.
fn with_learned(mut d: TimecodeDeck, found: &Learned) -> TimecodeDeck {
    let per_33 = if d.rpm45 { dj_engine::timecode::RPM_45 } else { 1.0 };
    d.tone = ((found.tone / per_33) * 10.0).round() / 10.0;
    d.reverse = found.reverse;
    d.record = Record::Learned;
    d.learned = Some(found.code);
    d
}

fn learn(app: &AppHandle, deck: usize) -> CmdResult<TimecodeDeck> {
    let st = app.state::<AppState>();
    let tell = |phase, secs| {
        let _ = app.emit("timecode-learn", Learning { deck, phase, secs });
    };
    let mine = |c: &TimecodeConfig| c.decks.get(deck).filter(|d| d.input.is_some()).cloned();
    mine(&st.settings.lock().unwrap().timecode).ok_or(OFF)?;
    let rate = {
        let cur = st.timecode.lock().unwrap();
        let input = cur.as_ref().ok_or(OFF)?;
        input.listen(deck);
        input.info.sample_rate as f64
    };
    // The input is locked for moments only: the window and the settings
    // must not wait for a whole record.
    let from = Instant::now();
    let heard = hear(
        rate,
        |out| {
            let cur = st.timecode.lock().unwrap();
            let input = cur.as_ref().ok_or(BROKEN_OFF)?;
            match input.error() {
                Some(e) => Err(e),
                None if !input.listen_take(out) => Err(BROKEN_OFF.into()),
                None => Ok(()),
            }
        },
        || {
            std::thread::sleep(Duration::from_millis(50));
            from.elapsed().as_secs_f64()
        },
        tell,
    );
    if let Some(input) = st.timecode.lock().unwrap().as_ref() {
        input.listen_end();
    }
    let heard = heard?;
    tell(Phase::Solve, heard.len() as f64 / rate);
    let found = poscode::learn(&heard, rate).map_err(why)?;
    let mut config = cleaned(st.settings.lock().unwrap().timecode.clone());
    let result = with_learned(mine(&config).ok_or(BROKEN_OFF)?, &found);
    config.decks[deck] = result.clone();
    open(&st, &config)?;
    let mut s = st.settings.lock().unwrap();
    s.timecode = config;
    settings::save(&st.paths.data, &s);
    Ok(result)
}

/// Find out from the record on `deck` how it codes its places: its needle
/// at the very start, playing forward at 0 % pitch.
#[tauri::command]
pub async fn timecode_learn(app: AppHandle, deck: usize) -> CmdResult<TimecodeDeck> {
    if LEARNING.swap(true, Relaxed) {
        return Err("Одна пластинка уже учится: дождитесь конца".into());
    }
    let done = tauri::async_runtime::spawn_blocking(move || learn(&app, deck)).await;
    LEARNING.store(false, Relaxed);
    done.map_err(|e| e.to_string())?
}

/// Our control signal as a WAV of `path`, whole or not at all.
fn save_signal(path: &Path, write: impl Fn(&Path) -> io::Result<()>) -> CmdResult<()> {
    let path = named(path, "wav");
    let part = named(&path, "part");
    write(&part).and_then(|()| std::fs::rename(&part, &path)).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        match e.kind() {
            io::ErrorKind::StorageFull => "Не хватает места на диске: нужно 159 МБ".into(),
            _ => format!("Не удалось сохранить: {e}"),
        }
    })
}

/// Save our control signal, for a CD or a pressed record.
#[tauri::command]
pub async fn timecode_signal_save(path: String) -> CmdResult<()> {
    let write = |p: &Path| poscode::write_signal(p, &AtomicBool::new(false));
    tauri::async_runtime::spawn_blocking(move || save_signal(Path::new(&path), write)).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::poscode::Code;

    #[test]
    fn only_a_record_with_a_code_has_modes() {
        let deck = |record, learned, tone| TimecodeDeck { input: Some(0), mode: TimecodeMode::Smart, record, learned, tone, ..Default::default() };
        let broken = Code { bits: 9, ..Code::own() };
        let c = cleaned(TimecodeConfig {
            device: None,
            decks: vec![
                deck(Record::Tone, Some(Code::own()), 2000.0),
                deck(Record::Own, None, 2000.0),
                deck(Record::Learned, Some(Code::own()), 1302.5),
                deck(Record::Learned, Some(broken), 1302.5),
            ],
        });
        let got: Vec<_> = c.decks.iter().map(|d| (d.record, d.mode, d.learned.is_some(), d.tone)).collect();
        use TimecodeMode::*;
        assert_eq!(
            got,
            [
                (Record::Tone, Relative, true, 2000.0),
                (Record::Own, Smart, false, 1000.0),
                (Record::Learned, Smart, true, 1302.5),
                (Record::Tone, Relative, false, 1302.5),
            ]
        );
        // A calibrated tone of ours stays.
        let c = cleaned(TimecodeConfig { device: None, decks: vec![deck(Record::Own, None, 1012.0)] });
        assert_eq!((c.decks.len(), c.decks[0].tone), (DECKS, 1012.0));
    }

    type Told = Vec<(Phase, f64)>;

    /// A record heard in pieces of 0.05 s: `silence` seconds of nothing but a
    /// thump now and then, then a tone; it stops sending after `ends`.
    fn hearing(silence: f64, ends: f64) -> (CmdResult<Vec<[f32; 2]>>, Told) {
        const RATE: f64 = 4000.0;
        let starts = (silence * RATE) as usize;
        let sound = |i: usize| match i.checked_sub(starts) {
            Some(i) => [0.5, 0.35, 0.0, -0.35, -0.5, -0.35, 0.0, 0.35].map(|x| x * if i == 0 { 0.8 } else { 1.0 })[i % 8],
            None if (2000..2040).contains(&(i % 6000)) => 0.4,
            None => 0.001,
        };
        let (time, mut sent) = (std::cell::Cell::new(0.0), 0);
        let mut told = Vec::new();
        let heard = hear(
            RATE,
            |out| {
                let until = (f64::min(time.get(), ends) * RATE) as usize;
                out.extend((sent..until).map(|i| [sound(i), if i < starts { sound(i) } else { sound(i + 6) }]));
                sent = until;
                Ok(())
            },
            || {
                time.set(time.get() + 0.05);
                time.get()
            },
            |p, s| told.push((p, s)),
        );
        (heard, told)
    }

    #[test]
    fn a_record_is_heard_from_its_first_sound() {
        let (heard, told) = hearing(3.02, f64::INFINITY);
        let heard = heard.unwrap();
        assert_eq!((heard.len(), heard[0]), (80_000, [0.4, 0.0]), "from the tone's first frame, not from a thump");
        assert_eq!(told[0], (Phase::Wait, 0.0));
        assert_eq!(told[1..], (1..=20).map(|s| (Phase::Listen, s as f64)).collect::<Vec<_>>());
        // Nothing comes; it breaks off.
        assert_eq!(hearing(100.0, f64::INFINITY).0, Err(QUIET.into()));
        assert_eq!(hearing(1.0, 6.0).0.unwrap().len(), 20_000, "what there is");
        // It starts as the wait ends, or stops sending just then.
        assert_eq!(hearing(19.9, f64::INFINITY).0.unwrap().len(), 80_000);
        assert_eq!(hearing(19.9, 20.0).0, Err(QUIET.into()));
        let gone = hear(1000.0, |_| Err(BROKEN_OFF.into()), || 0.0, |_, _| {});
        assert_eq!(gone, Err(BROKEN_OFF.into()));
        let says = serde_json::to_value(Learning { deck: 1, phase: Phase::Listen, secs: 12.0 }).unwrap();
        assert_eq!(says, serde_json::json!({ "deck": 1, "phase": "listen", "secs": 12.0 }));
    }

    #[test]
    fn a_learned_record_goes_on_the_deck() {
        let found = Learned { tone: 1350.26, reverse: true, code: Code { bits: 22, ..Code::own() } };
        let d = TimecodeDeck { input: Some(2), rpm45: true, mode: TimecodeMode::Relative, ..Default::default() };
        let d = with_learned(d, &found);
        assert_eq!((d.tone, d.reverse, d.record, d.learned), (1000.2, true, Record::Learned, Some(found.code)));
        assert_eq!(cleaned(TimecodeConfig { device: None, decks: vec![d.clone()] }).decks[0], d);
    }

    #[test]
    fn the_signal_is_saved_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("djmode-timecode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let names = || {
            let mut n: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            n.sort();
            n
        };
        save_signal(&dir.join("Сигнал"), |p| std::fs::write(p, b"new")).unwrap();
        assert_eq!(names(), ["Сигнал.wav"]);
        let full = |p: &Path| std::fs::write(p, b"ha").and(Err(io::ErrorKind::StorageFull.into()));
        assert_eq!(save_signal(&dir.join("Сигнал.wav"), full), Err("Не хватает места на диске: нужно 159 МБ".into()));
        assert_eq!((names(), std::fs::read(dir.join("Сигнал.wav")).unwrap()), (vec!["Сигнал.wav".to_string()], b"new".to_vec()), "the old one stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
