//! Persistent user settings (settings.json in the app data folder).

use std::path::Path;

use dj_engine::AudioConfig;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub audio: AudioConfig,
    pub record: crate::recorder::RecordSettings,
    pub broadcast: crate::broadcast::CastSettings,
    pub remote: crate::remote::RemoteSettings,
    pub stems: crate::stems::Mode,
    pub video: crate::video::VideoSettings,
    pub automix: crate::automix::Settings,
    pub karaoke: crate::karaoke::Settings,
    pub online: crate::online::Settings,
    pub censor: crate::censor::Settings,
    pub update: crate::update::Settings,
    pub timecode: dj_engine::TimecodeConfig,
}

const FILE: &str = "settings.json";

pub fn load(dir: &Path) -> Settings {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(dir: &Path, s: &Settings) {
    match serde_json::to_vec_pretty(s) {
        Ok(b) => {
            if let Err(e) = std::fs::write(dir.join(FILE), b) {
                log::warn!("could not save settings: {e}");
            }
        }
        Err(e) => log::warn!("could not serialise settings: {e}"),
    }
}
