//! Persistent user settings (settings.json in the app data folder).

use std::path::Path;

use dj_engine::AudioConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub audio: AudioConfig,
    pub record: crate::recorder::RecordSettings,
    pub broadcast: crate::broadcast::CastSettings,
    pub remote: crate::remote::RemoteSettings,
    pub stems: crate::stems::Mode,
    pub sandbox: crate::sandbox::Settings,
    pub video: crate::video::VideoSettings,
    pub video_out: crate::avout::Settings,
    pub automix: crate::automix::Settings,
    pub karaoke: crate::karaoke::Settings,
    pub online: crate::online::Settings,
    pub censor: crate::censor::Settings,
    pub update: crate::update::Settings,
    pub timecode: dj_engine::TimecodeConfig,
    pub look: crate::look::LookSettings,
    pub podcast: crate::podcast::PodcastSettings,
    pub scratch: crate::scratch::Settings,
    pub requests: crate::requests::Settings,
    pub announce: crate::announce::Settings,
    pub neural: crate::neural::Settings,
}

const FILE: &str = "settings.json";
/// What was in a settings file that could not be read at all.
const BAD: &str = "settings.json.bad";

/// Each section is read on its own: a word this version does not know (a
/// newer version wrote it) or a damaged section costs that section, never
/// the sound card or anything else.
pub fn load(dir: &Path) -> Settings {
    let bytes = match std::fs::read(dir.join(FILE)) {
        Ok(b) => b,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("{FILE} unreadable, starting with the defaults: {e}");
                // It cannot be copied, only moved: saving would replace it.
                match std::fs::rename(dir.join(FILE), dir.join(BAD)) {
                    Ok(()) => log::warn!("it is kept as {BAD}"),
                    Err(e) => log::warn!("could not set it aside: {e}"),
                }
            }
            return Settings::default();
        }
    };
    let mut sections: Map<String, Value> = match serde_json::from_slice(&bytes) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("{FILE} is not a settings file, starting with the defaults: {e}");
            // The next change of a setting writes over it: keep what was
            // there (an empty file has nothing worth an older copy).
            if !bytes.trim_ascii().is_empty() {
                match std::fs::write(dir.join(BAD), &bytes) {
                    Ok(()) => log::warn!("what was in it is kept as {BAD}"),
                    Err(e) => log::warn!("could not keep a copy of it: {e}"),
                }
            }
            return Settings::default();
        }
    };
    sections.retain(|name, value| {
        // The others are missing here, so they do not matter.
        let alone = Map::from_iter([(name.clone(), value.clone())]);
        serde_json::from_value::<Settings>(alone.into())
            .inspect_err(|e| log::warn!("{FILE}: «{name}» is back to its defaults: {e}"))
            .is_ok()
    });
    serde_json::from_value(sections.into()).unwrap_or_default()
}

/// (Called with the settings locked, so there is one writer at a time.)
pub fn save(dir: &Path, s: &Settings) {
    // Write beside, then move into place: a crash never leaves half a file.
    let tmp = dir.join(format!("{FILE}.tmp"));
    let saved = serde_json::to_vec_pretty(s).map_err(std::io::Error::from).and_then(|b| std::fs::write(&tmp, b)).and_then(|_| std::fs::rename(&tmp, dir.join(FILE)));
    if let Err(e) = saved {
        log::warn!("could not save settings: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::Routing;
    use std::path::PathBuf;

    /// A data folder of the test's own.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-settings-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Settings with something of the user's in many sections.
    fn mine() -> Settings {
        let audio = AudioConfig { device: Some("DDJ-400".into()), sample_rate: Some(44100), buffer_size: Some(256), routing: Routing::MasterHeadphones };
        let mut s = Settings { audio, stems: crate::stems::Mode::Demand, ..Settings::default() };
        s.record.folder = Some("/Музыка/Миксы".into());
        s.record.format = dj_engine::encode::Format::Wav;
        s.broadcast.host = "radio.example".into();
        s.remote.key = "0123456789ab".into();
        s.sandbox.split = true;
        s.video.fx = vec!["mono".into()];
        s.video.camera = "Камера FaceTime HD".into();
        s.video_out = crate::avout::Settings { size: 1080, microphone: true };
        s.automix.fade_secs = 12.5;
        s.karaoke.background = false;
        s.online.folder = Some("/Музыка/Скачанное".into());
        s.censor.words = vec!["слово".into()];
        s.update.auto = false;
        s.timecode.device = Some("Traktor Audio 6".into());
        s.podcast.folder = Some("/Музыка/Подкаст".into());
        s.scratch.over = true;
        s.scratch.pads[0] = "cut".into();
        s.announce.phrases = vec![crate::announce::Phrase { text: "Встречаем именинницу!".into(), file: None }];
        s.video.slides.folder = Some("/Картинки/Слайды".into());
        s.neural = crate::neural::Settings { vocal: true, cache_gb: 7 };
        s
    }

    fn json(s: &Settings) -> Value {
        serde_json::to_value(s).unwrap()
    }

    /// The file `mine` makes, changed by `f`, as it is read back.
    fn reread(name: &str, f: impl Fn(&mut Map<String, Value>)) -> Settings {
        let dir = folder(name);
        let mut v = json(&mine());
        f(v.as_object_mut().unwrap());
        std::fs::write(dir.join(FILE), serde_json::to_vec(&v).unwrap()).unwrap();
        let s = load(&dir);
        assert!(!dir.join(BAD).exists(), "a file that can be read needs no copy");
        std::fs::remove_dir_all(&dir).ok();
        s
    }

    /// `mine` with the section `name` as in a new install.
    fn without(name: &str) -> Value {
        let mut v = json(&mine());
        v[name] = json(&Settings::default())[name].clone();
        v
    }

    #[test]
    fn everything_comes_back_as_saved() {
        let dir = folder("round");
        assert_eq!(json(&load(&dir)), json(&Settings::default()), "a new install");
        assert!(!dir.join(BAD).exists());
        save(&dir, &mine());
        assert_eq!(json(&load(&dir)), json(&mine()));
        // Saved over, with nothing left beside.
        save(&dir, &Settings::default());
        assert_eq!(json(&load(&dir)), json(&Settings::default()));
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [FILE]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unknown_word_costs_its_section_only() {
        // A section that is one word, and a word deep inside another.
        assert_eq!(json(&reread("word", |f| f["stems"] = "neural".into())), without("stems"));
        assert_eq!(json(&reread("deep", |f| f["record"]["format"] = "opus".into())), without("record"));
        // In the sound card's own section: the rest stays all the same.
        assert_eq!(json(&reread("routing", |f| f["audio"]["routing"] = "splitEars".into())), without("audio"));
        assert_eq!(json(&reread("over", |f| f["announce"]["over"] = "bass".into())), without("announce"));
    }

    #[test]
    fn a_damaged_section_costs_itself_only() {
        assert_eq!(json(&reread("type", |f| f["remote"] = 5.into())), without("remote"));
        assert_eq!(json(&reread("null", |f| f["video"] = Value::Null)), without("video"));
        let s = reread("two", |f| {
            f["automix"]["beats"] = "много".into();
            f["censor"] = Value::Array(vec![true.into()]);
        });
        let mut want = without("automix");
        want["censor"] = json(&Settings::default())["censor"].clone();
        assert_eq!(json(&s), want);
    }

    #[test]
    fn files_of_older_and_newer_versions_open() {
        // A section this file does not have yet.
        assert_eq!(json(&reread("missing", |f| drop(f.remove("timecode")))), without("timecode"));
        // The very first version knew the sound card only.
        let dir = folder("old");
        std::fs::write(dir.join(FILE), r#"{ "audio": { "device": "DDJ-400", "sampleRate": 44100, "bufferSize": 256, "routing": "masterHeadphones" } }"#).unwrap();
        let mut want = json(&Settings::default());
        want["audio"] = json(&mine())["audio"].clone();
        assert_eq!(json(&load(&dir)), want);
        std::fs::remove_dir_all(&dir).ok();
        // A later one may know more, in a section or in all.
        let s = reread("newer", |f| {
            f.insert("hologram".into(), 1.into());
            f["audio"]["surround"] = true.into();
        });
        assert_eq!(json(&s), json(&mine()));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_kept_beside() {
        let dir = folder("bad");
        let kept = || std::fs::read(dir.join(BAD)).ok();
        // Half a file, and JSON that is no settings file.
        let half = &serde_json::to_vec_pretty(&mine()).unwrap()[..200];
        for bad in [half, b"[1, 2]"] {
            std::fs::write(dir.join(FILE), bad).unwrap();
            assert_eq!(json(&load(&dir)), json(&Settings::default()));
            assert_eq!(kept().as_deref(), Some(bad));
        }
        // The copy outlives the next save, and an empty file.
        save(&dir, &mine());
        assert_eq!(json(&load(&dir)), json(&mine()));
        std::fs::write(dir.join(FILE), "").unwrap();
        assert_eq!(json(&load(&dir)), json(&Settings::default()));
        assert_eq!(kept().as_deref(), Some(&b"[1, 2]"[..]));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Restored from a backup, or written by a run as another user: the
    /// app may replace such a file but not read it.
    #[test]
    #[cfg(unix)]
    fn a_file_the_app_may_not_open_is_set_aside() {
        use std::os::unix::fs::PermissionsExt;
        let dir = folder("locked");
        save(&dir, &mine());
        let allow = |file: &str, mode| std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(mode)).unwrap();
        allow(FILE, 0o000);
        if std::fs::read(dir.join(FILE)).is_ok() {
            return; // (Root may read anything.)
        }
        assert_eq!(json(&load(&dir)), json(&Settings::default()));
        // A setting is changed: what was there is still beside.
        save(&dir, &Settings::default());
        allow(BAD, 0o600);
        std::fs::rename(dir.join(BAD), dir.join(FILE)).unwrap();
        assert_eq!(json(&load(&dir)), json(&mine()));
        std::fs::remove_dir_all(&dir).ok();
    }
}
