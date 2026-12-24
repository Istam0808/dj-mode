//! The system's own voices: a phrase into a sound file. Nothing is heard
//! here and nothing leaves the computer. macOS speaks with its own `say`,
//! Windows with its own speech synthesiser; elsewhere there are no voices.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

/// A voice that does not answer is given up.
const TIMEOUT: Duration = Duration::from_secs(20);
const SILENT: &str = "Голос не ответил за 20 секунд";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Voice {
    /// What the system knows it by.
    pub id: String,
    /// For the list.
    pub name: String,
    /// "ru-RU".
    pub lang: String,
}

/// The voices installed now.
pub fn voices() -> Result<Vec<Voice>, String> {
    system::voices()
}

/// Say `text` into a new WAV in `dir` (the caller takes it away); makes no
/// sound. `voice` is an id from [`voices`]: macOS says nothing about one it
/// does not know and speaks with another. `speed`: 1 is the voice's own.
pub fn speak(text: &str, voice: &str, speed: f64, dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Не удалось подготовить голос: {e}"))?;
    let wav = dir.join(format!("{}.wav", fresh_name()));
    let made = system::speak(text, voice, speed, &wav);
    match made {
        Ok(()) => Ok(wav),
        Err(e) => {
            let _ = std::fs::remove_file(&wav);
            Err(e)
        }
    }
}

/// A name no other phrase has, nor one of a run before.
fn fresh_name() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    format!("say-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

/// What `say` lists: `Name (…) ru_RU    # sample`, a voice a line.
#[cfg(any(target_os = "macos", test))]
fn parse_list(list: &str) -> Vec<Voice> {
    let mut out: Vec<Voice> = Vec::new();
    for line in list.lines() {
        let head = line.split(" # ").next().unwrap_or("").trim();
        let Some((id, lang)) = head.rsplit_once(char::is_whitespace) else { continue };
        let id = id.trim();
        // (The same voice may be listed twice.)
        if id.is_empty() || out.iter().any(|v| v.id == id) {
            continue;
        }
        // "Milena (Русский (Россия))": the list is by language anyway.
        let name = match id.split_once(" (") {
            Some((name, _)) if id.ends_with(')') => name,
            _ => id,
        };
        out.push(Voice { id: id.into(), name: name.into(), lang: lang.replace('_', "-") });
    }
    // Two of one name in a language ("Milena", "Milena (Enhanced)") are
    // told apart by the rest of it.
    let same: Vec<bool> = out.iter().map(|v| out.iter().filter(|o| o.name == v.name && o.lang == v.lang).count() > 1).collect();
    for (v, same) in out.iter_mut().zip(same) {
        if same {
            v.name.clone_from(&v.id);
        }
    }
    out
}

/// `say` obeys commands in double brackets ("[[slnc 3000]]"): they are only
/// text here.
#[cfg(any(target_os = "macos", test))]
fn plain(text: &str) -> String {
    text.replace("[[", " ").replace("]]", " ")
}

#[cfg(target_os = "macos")]
mod system {
    use std::io::Read;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{Voice, SILENT, TIMEOUT};

    const SAY: &str = "/usr/bin/say";
    /// Words a minute at speed 1.
    const RATE: f64 = 180.0;

    /// Run `cmd` to its end, or kill it when it takes too long; what it
    /// printed.
    pub fn run(cmd: &mut Command, limit: Duration) -> Result<Vec<u8>, String> {
        let failed = |e: std::io::Error| format!("Голос не запустился: {e}");
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(failed)?;
        // Read beside: a full pipe would hold it up.
        let mut out = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut printed = Vec::new();
            if let Some(o) = out.as_mut() {
                let _ = o.read_to_end(&mut printed);
            }
            printed
        });
        let since = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if since.elapsed() < limit => std::thread::sleep(Duration::from_millis(20)),
                other => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(other.err().map_or(SILENT.into(), failed));
                }
            }
        };
        let printed = reader.join().unwrap_or_default();
        if status.success() {
            Ok(printed)
        } else {
            Err("Голос не смог это прочитать".into())
        }
    }

    pub fn voices() -> Result<Vec<Voice>, String> {
        let list = run(Command::new(SAY).args(["-v", "?"]), TIMEOUT)?;
        Ok(super::parse_list(&String::from_utf8_lossy(&list)))
    }

    pub fn speak(text: &str, voice: &str, speed: f64, wav: &Path) -> Result<(), String> {
        // Through a file: as an argument it could pass for an option.
        let words = wav.with_extension("txt");
        std::fs::write(&words, super::plain(text)).map_err(|e| format!("Не удалось подготовить голос: {e}"))?;
        let mut say = Command::new(SAY);
        say.arg("-v").arg(voice).arg("-r").arg(format!("{:.0}", RATE * speed)).arg("-f").arg(&words).arg("-o").arg(wav);
        say.args(["--file-format=WAVE", "--data-format=LEI16@48000"]);
        let said = run(&mut say, TIMEOUT);
        let _ = std::fs::remove_file(&words);
        said.map(|_| ())
    }
}

#[cfg(windows)]
mod system {
    use std::path::Path;
    use std::sync::mpsc;

    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceInformation};
    use windows::Storage::Streams::{Buffer, DataReader, InputStreamOptions};

    use super::{Voice, SILENT, TIMEOUT};

    /// On a thread of its own: it may never answer.
    fn aside<T: Send + 'static>(f: impl FnOnce() -> windows::core::Result<T> + Send + 'static) -> Result<T, String> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("voice".into())
            .spawn(move || {
                let _ = tx.send(f());
            })
            .map_err(|e| format!("Голос не запустился: {e}"))?;
        match rx.recv_timeout(TIMEOUT) {
            Ok(done) => done.map_err(|e| format!("Голос не смог это прочитать: {}", e.message())),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(SILENT.into()),
            Err(_) => Err("Голос не запустился".into()),
        }
    }

    fn installed() -> windows::core::Result<Vec<VoiceInformation>> {
        let all = SpeechSynthesizer::AllVoices()?;
        (0..all.Size()?).map(|i| all.GetAt(i)).collect()
    }

    pub fn voices() -> Result<Vec<Voice>, String> {
        aside(|| {
            installed()?
                .iter()
                .map(|v| Ok(Voice { id: v.Id()?.to_string_lossy(), name: v.DisplayName()?.to_string_lossy(), lang: v.Language()?.to_string_lossy() }))
                .collect()
        })
    }

    pub fn speak(text: &str, voice: &str, speed: f64, wav: &Path) -> Result<(), String> {
        let (text, voice) = (HSTRING::from(text), voice.to_string());
        let sound = aside(move || {
            let say = SpeechSynthesizer::new()?;
            if let Some(v) = installed()?.into_iter().find(|v| v.Id().is_ok_and(|id| id.to_string_lossy() == voice)) {
                say.SetVoice(&v)?;
            }
            // (Windows 10 before 1709 has one speed only.)
            let _ = say.Options().and_then(|o| o.SetSpeakingRate(speed));
            // Plain text: markup in it is read out, not obeyed.
            let stream = say.SynthesizeTextToStreamAsync(&text)?.join()?;
            let size = stream.Size()? as u32;
            let mut wav = Vec::with_capacity(size as usize);
            while (wav.len() as u32) < size {
                let left = size - wav.len() as u32;
                let got = stream.ReadAsync(&Buffer::Create(left)?, left, InputStreamOptions::None)?.join()?;
                let n = got.Length()?;
                if n == 0 {
                    break;
                }
                let mut part = vec![0; n as usize];
                DataReader::FromBuffer(&got)?.ReadBytes(&mut part)?;
                wav.extend_from_slice(&part);
            }
            Ok(wav)
        })?;
        std::fs::write(wav, sound).map_err(|e| format!("Не удалось сохранить голос: {e}"))
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use std::path::Path;

    use super::Voice;

    const NONE: &str = "Системные голоса есть только на macOS и Windows";

    pub fn voices() -> Result<Vec<Voice>, String> {
        Err(NONE.into())
    }

    pub fn speak(_text: &str, _voice: &str, _speed: f64, _wav: &Path) -> Result<(), String> {
        let _ = (super::TIMEOUT, super::SILENT);
        Err(NONE.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_voices_is_read() {
        let list = "Albert              en_US    # Hello! My name is Albert.\n\
                    Bad News            en_US    # Hello! My name is Bad News.\n\
                    Eddy (Китайский (Китай континентальный)) zh_CN    # 你好！我叫Eddy。\n\
                    Eddy (Английский (США)) en_US    # Hello! My name is Eddy.\n\
                    Milena (Русский (Россия)) ru_RU    # Здравствуйте! Меня зовут Milena. # 1\n\
                    Milena (Русский (Россия)) ru_RU    # Здравствуйте! Меня зовут Milena.\n\
                    Yuri                ru_RU    # Здравствуйте!\n\
                    Yuri (Enhanced)     ru_RU    # Здравствуйте!\n\
                    \n\
                    broken\n";
        let v = parse_list(list);
        let short: Vec<_> = v.iter().map(|v| (v.id.as_str(), v.name.as_str(), v.lang.as_str())).collect();
        assert_eq!(
            short,
            [
                ("Albert", "Albert", "en-US"),
                ("Bad News", "Bad News", "en-US"),
                ("Eddy (Китайский (Китай континентальный))", "Eddy", "zh-CN"),
                ("Eddy (Английский (США))", "Eddy", "en-US"),
                ("Milena (Русский (Россия))", "Milena", "ru-RU"),
                ("Yuri", "Yuri", "ru-RU"),
                ("Yuri (Enhanced)", "Yuri (Enhanced)", "ru-RU"),
            ]
        );
        assert!(parse_list("").is_empty());
    }

    #[test]
    fn commands_in_the_text_are_only_text() {
        for t in ["Внимание [[slnc 3000]] розыгрыш", "[[[[rate 1]]]]", "[[[volm 0]]]"] {
            let p = plain(t);
            assert!(!p.contains("[[") && !p.contains("]]"), "{p}");
        }
        assert_eq!(plain("Стол [5]"), "Стол [5]");
    }

    /// A process that hangs is not waited for, and one that prints a lot
    /// does not get stuck.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_voice_that_does_not_answer_is_given_up() {
        use std::process::Command;
        let since = std::time::Instant::now();
        assert_eq!(system::run(Command::new("/bin/sleep").arg("30"), Duration::from_millis(150)).unwrap_err(), SILENT);
        assert!(since.elapsed() < Duration::from_secs(5));
        let much = system::run(Command::new("/usr/bin/head").args(["-c", "300000", "/dev/zero"]), Duration::from_secs(10)).unwrap();
        assert_eq!(much.len(), 300_000);
        assert!(system::run(&mut Command::new("/usr/bin/false"), Duration::from_secs(10)).is_err());
    }

    /// The real voices of this Mac, into files only. By hand:
    /// `cargo test -p dj-mode --lib real_voices -- --ignored`.
    #[test]
    #[ignore = "asks the system's voices"]
    #[cfg(target_os = "macos")]
    fn real_voices_speak_into_a_file() {
        let dir = std::env::temp_dir().join(format!("djmode-tts-{}", std::process::id()));
        let all = voices().unwrap();
        let ru = all.iter().find(|v| v.lang == "ru-RU").expect("a Russian voice");
        // Markup, quotes, a dash in front: all of it is text.
        let secs = |text: &str, speed: f64| {
            let wav = speak(text, &ru.id, speed, &dir).unwrap();
            let t = dj_engine::decode::decode_file(&wav).unwrap();
            assert_eq!(t.sample_rate, 48000);
            assert!(t.to_vec().iter().any(|v| v.abs() > 0.05), "it is heard");
            assert!(dj_engine::announce::prepare(&t, 2.0, true).is_some());
            std::fs::remove_file(wav).unwrap();
            t.duration()
        };
        let one = secs("-v Встречаем именинницу! «Через пять минут» — \"розыгрыш\" призов.", 1.0);
        assert!((2.0..20.0).contains(&one), "{one}");
        assert!(secs("-v Встречаем именинницу! «Через пять минут» — \"розыгрыш\" призов.", 1.6) < one * 0.8);
        let short = secs("Раз. Два.", 1.0);
        assert!(secs("Раз. [[slnc 8000]] Два.", 1.0) < short + 6.0, "the pause is not obeyed");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing is left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
