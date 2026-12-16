//! Effect presets: a named setup of the three FX slots, for any deck or the
//! master (fx_presets.json in the app data folder).

use std::path::Path;

use dj_engine::{FxKind, FX_SLOTS};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::AppState;

const FILE: &str = "fx_presets.json";
/// Enough for anyone; keeps a broken file from growing without end.
const MAX_PRESETS: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetSlot {
    pub kind: Option<FxKind>,
    pub params: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxPreset {
    pub name: String,
    pub slots: Vec<PresetSlot>,
}

fn slot(kind: FxKind, params: [f32; 2]) -> PresetSlot {
    PresetSlot { kind: Some(kind), params }
}

/// What a new install starts with.
fn starters() -> Vec<FxPreset> {
    let empty = PresetSlot { kind: None, params: [0.0; 2] };
    vec![
        FxPreset { name: "Уход в эхо".into(), slots: vec![slot(FxKind::Echo, [0.8, 1.0]), slot(FxKind::Reverb, [0.6, 0.8]), empty.clone()] },
        FxPreset { name: "Транс-гейт".into(), slots: vec![slot(FxKind::Gate, [1.0, 1.0]), slot(FxKind::Phaser, [0.5, 8.0]), slot(FxKind::PingPong, [0.4, 0.75])] },
        FxPreset { name: "Пинг-понг".into(), slots: vec![slot(FxKind::PingPong, [0.6, 0.75]), slot(FxKind::Pan, [0.6, 2.0]), empty] },
    ]
}

/// Keep only what makes sense: three slots, a name, a sane count.
fn clean(mut presets: Vec<FxPreset>) -> Vec<FxPreset> {
    presets.retain(|p| !p.name.trim().is_empty());
    presets.truncate(MAX_PRESETS);
    for p in &mut presets {
        p.name = p.name.trim().chars().take(40).collect();
        p.slots.resize(FX_SLOTS, PresetSlot { kind: None, params: [0.0; 2] });
        for s in &mut p.slots {
            if s.params.iter().any(|v| !v.is_finite()) {
                *s = PresetSlot { kind: s.kind, params: s.kind.map_or([0.0; 2], FxKind::defaults) };
            }
        }
    }
    presets
}

pub fn load(dir: &Path) -> Vec<FxPreset> {
    match std::fs::read(dir.join(FILE)) {
        Ok(b) => serde_json::from_slice(&b).map(clean).unwrap_or_else(|e| {
            log::warn!("{FILE} unreadable: {e}");
            Vec::new()
        }),
        Err(_) => starters(),
    }
}

fn save(dir: &Path, presets: &[FxPreset]) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(presets).map_err(|e| e.to_string())?;
    // Write beside, then move into place: a crash never leaves half a file.
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, dir.join(FILE))).map_err(|e| format!("Пресеты не сохранились: {e}"))
}

#[tauri::command]
pub fn fx_presets(state: State<AppState>) -> Vec<FxPreset> {
    load(&state.paths.data)
}

#[tauri::command]
pub fn set_fx_presets(state: State<AppState>, presets: Vec<FxPreset>) -> Result<Vec<FxPreset>, String> {
    let presets = clean(presets);
    save(&state.paths.data, &presets)?;
    Ok(presets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starters_then_saved_list_round_trips() {
        let dir = std::env::temp_dir().join(format!("djmode-presets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), starters(), "a new install gets the starters");
        let mine = vec![
            FxPreset { name: "  Мой  ".into(), slots: vec![slot(FxKind::Wah, [0.5, 4.0])] },
            FxPreset { name: " ".into(), slots: vec![] },
        ];
        let cleaned = clean(mine);
        save(&dir, &cleaned).unwrap();
        let back = load(&dir);
        assert_eq!(back.len(), 1, "nameless presets are dropped");
        assert_eq!(back[0].name, "Мой");
        assert_eq!(back[0].slots.len(), FX_SLOTS, "padded to three slots");
        assert_eq!(back[0].slots[0], slot(FxKind::Wah, [0.5, 4.0]));
        // Deleting them all leaves an empty list, not the starters.
        save(&dir, &[]).unwrap();
        assert!(load(&dir).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
