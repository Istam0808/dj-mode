//! Sandbox: rehearse the next transition in the headphones while the
//! audience goes on hearing the track as it was. The engine does the sound;
//! here are the conditions, said in words.

use std::time::Duration;

use dj_engine::{EngineSnapshot, MixerCmd, Routing};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::{AppState, UI_DECKS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// The hall in the left ear, the rehearsal in the right one (headphones
    /// on outputs of their own).
    pub split: bool,
}

fn name(d: usize) -> char {
    (b'A' + d as u8) as char
}

/// Where the headphones are switched on.
pub const PHONES: &str = "«Настройки» → «Звук» → «Схема подключения»: «Колонки + наушники» (карта с 4 выходами) или «Сплит-кабель (моно)»";

/// The app has an output for the headphones.
pub fn has_phones(routing: Routing, outputs: u16) -> bool {
    match routing {
        Routing::MasterHeadphones => outputs >= 4,
        Routing::SplitMono => true,
        _ => false,
    }
}

/// Why the sandbox can't start now, if it can't.
pub fn refusal(routing: Routing, outputs: u16, automix: bool, snap: &EngineSnapshot) -> Option<String> {
    if !has_phones(routing, outputs) {
        return Some(format!("Sandbox слышно только в наушниках: {PHONES}"));
    }
    if automix {
        return Some("Идёт Automix — выключите его, чтобы репетировать переход".into());
    }
    let playing: Vec<usize> = (0..UI_DECKS.min(snap.decks.len())).filter(|&d| snap.decks[d].playing).collect();
    let d = match playing[..] {
        [] => return Some("Sandbox — репетиция следующего перехода, пока играет трек: сначала запустите трек".into()),
        [d] => d,
        _ => return Some("Уже идёт сведение: играет больше одного трека".into()),
    };
    let s = &snap.decks[d];
    let n = name(d);
    let why = if s.out_gain <= 0.0 {
        format!("Деку {n} не слышно в зале (фейдер или кроссфейдер) — Sandbox, когда она звучит")
    } else if s.loop_.as_ref().is_some_and(|l| l.active) {
        format!("На деке {n} луп — выйдите из него")
    } else if s.roll.is_some() || s.slice.is_some() {
        format!("На деке {n} ролл или слайсер — отпустите")
    } else if s.scratch.is_some() {
        format!("На деке {n} идёт скретч — дождитесь конца")
    } else if s.slip_position.is_some() {
        format!("На деке {n} идёт Slip — дождитесь возврата")
    } else if s.fx_on.iter().any(|&on| on) {
        format!("На деке {n} включены эффекты — выключите их")
    } else if s.timecode.is_some() {
        format!("Дека {n} играет с пластинки (DVS) — Sandbox без таймкода")
    } else if snap.sampler.playing.iter().any(|&p| p) {
        "Играет сэмплер — дождитесь конца".into()
    } else if snap.master_fx_on.iter().any(|&on| on) {
        "Включены мастер-эффекты — выключите их".into()
    } else {
        return None;
    };
    Some(why)
}

/// The deck the audience hears in the sandbox, if it is on.
pub fn deck(st: &AppState) -> Option<usize> {
    st.engine.snapshot().sandbox.map(|s| s.deck)
}

/// Sandbox on or off. The window puts the mixer back as it was before it
/// turns it off.
#[tauri::command]
pub async fn sandbox_set(app: AppHandle, on: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        if !on {
            st.engine.mixer(MixerCmd::Sandbox(false));
            return Ok(());
        }
        let routing = st.settings.lock().unwrap().audio.routing;
        let outputs = st.engine.stream_info().map_or(0, |s| s.channels);
        let automix = st.automix.lock().unwrap().automix.on;
        if let Some(why) = refusal(routing, outputs, automix, &st.engine.snapshot()) {
            return Err(why);
        }
        st.engine.mixer(MixerCmd::Sandbox(true));
        // The engine checks again, on the audio thread.
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            if st.engine.snapshot().sandbox.is_some() {
                return Ok(());
            }
        }
        Err("Не получилось начать Sandbox: на играющей деке что-то звучит поверх трека (Color FX или Mix FX)".into())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn sandbox_settings(state: State<AppState>) -> Settings {
    state.settings.lock().unwrap().sandbox
}

#[tauri::command]
pub fn set_sandbox_settings(state: State<AppState>, settings: Settings) {
    {
        let mut s = state.settings.lock().unwrap();
        s.sandbox = settings;
        crate::settings::save(&state.paths.data, &s);
    }
    state.engine.mixer(MixerCmd::SandboxSplit(settings.split));
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::DeckSnapshot;

    fn snap(decks: Vec<DeckSnapshot>) -> EngineSnapshot {
        EngineSnapshot {
            decks,
            master_peak: [0.0; 2],
            headphone_peak: [0.0; 2],
            limiter_gain: 1.0,
            cpu_load: 0.0,
            sample_rate: 48000,
            xruns: 0,
            running: true,
            error: None,
            sampler: Default::default(),
            master_fx_on: vec![false; 3],
            recording: false,
            record_dropped: 0,
            sandbox: None,
            announce: Default::default(),
        }
    }

    #[test]
    fn says_why_not() {
        let playing = DeckSnapshot { playing: true, loaded: true, out_gain: 1.0, fx_on: vec![false; 3], ..Default::default() };
        let quiet = DeckSnapshot::default();
        let one = snap(vec![quiet.clone(), playing.clone(), quiet.clone(), quiet.clone()]);
        let ok = |r, o, s: &EngineSnapshot| refusal(r, o, false, s);
        assert_eq!(ok(Routing::MasterHeadphones, 4, &one), None);
        assert_eq!(ok(Routing::SplitMono, 2, &one), None);
        assert!(ok(Routing::MasterHeadphones, 2, &one).unwrap().contains("наушниках"));
        assert!(ok(Routing::Master, 2, &one).unwrap().contains("наушниках"));
        // It names things as the settings do.
        let settings = include_str!("../../src/components/Settings.tsx");
        for name in ok(Routing::Master, 2, &one).unwrap().split('«').skip(1).map(|s| s.split('»').next().unwrap()) {
            assert!(settings.contains(name), "no «{name}» in the settings");
        }
        assert!(refusal(Routing::SplitMono, 2, true, &one).unwrap().contains("Automix"));
        assert!(ok(Routing::SplitMono, 2, &snap(vec![quiet.clone(); 4])).unwrap().contains("запустите"));
        assert!(ok(Routing::SplitMono, 2, &snap(vec![playing.clone(), playing.clone()])).unwrap().contains("больше одного"));
        let fx = DeckSnapshot { fx_on: vec![false, true, false], ..playing.clone() };
        assert_eq!(ok(Routing::SplitMono, 2, &snap(vec![quiet.clone(), fx])).unwrap(), "На деке B включены эффекты — выключите их");
        let scratch = dj_engine::ScratchSnapshot { id: 0, beat: None, position: 1.0, rate: 0.0, over: false };
        let scratched = DeckSnapshot { scratch: Some(scratch), ..playing.clone() };
        assert_eq!(ok(Routing::SplitMono, 2, &snap(vec![scratched])).unwrap(), "На деке A идёт скретч — дождитесь конца");
        let silent = DeckSnapshot { out_gain: 0.0, ..playing };
        assert!(ok(Routing::SplitMono, 2, &snap(vec![silent])).unwrap().starts_with("Деку A не слышно"));
    }
}
