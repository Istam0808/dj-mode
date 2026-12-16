//! Timecode vinyl (DVS): which input, which decks, calibration.

use dj_engine::{DeviceInfo, TimecodeConfig, TimecodeDeck, TimecodeInfo};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::{settings, AppState};

type CmdResult<T> = Result<T, String>;

/// Decks the window shows.
const DECKS: usize = 2;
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
    }
    c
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
            let input = cur.as_ref().ok_or("Таймкод выключен: выберите вход для деки и нажмите «Применить»")?;
            input.calibrate(deck, CALIBRATE_SECS)
        };
        let (hz, reverse) = found.ok_or("Сигнала с пластинки не слышно: поставьте иглу и запустите вертушку")?;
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
