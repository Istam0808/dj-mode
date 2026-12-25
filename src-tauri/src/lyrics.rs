//! Lyrics for the karaoke screens: where a track's lyrics come from (an
//! .lrc file next to it, the one in its ZIP, its lyrics tag), and saving
//! them from the lyrics editor as an .lrc file next to the track. The track
//! itself is never changed.

use std::path::{Path, PathBuf};

use dj_engine::zipped;
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::commands::CmdResult;
use crate::AppState;

/// The most a lyrics file may hold (bytes).
const MAX_LEN: usize = 512 * 1024;

/// Where a track's lyrics were found.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// An .lrc file next to the track (or next to its ZIP).
    File,
    /// The .lrc inside the track's ZIP.
    Zip,
    /// The lyrics tag of the file.
    Tag,
    None,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lyrics {
    pub text: String,
    pub origin: Origin,
    /// The file saving writes (its name, for the editor to show).
    pub file: String,
}

/// The .lrc file next to `path`: the one there (whatever the case of its
/// extension), else a new one with the track's name.
fn lrc_file(path: &Path) -> PathBuf {
    crate::video::sidecar(path, "lrc").unwrap_or_else(|| path.with_extension("lrc"))
}

fn text_of(bytes: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(bytes);
    let s = s.trim_start_matches('\u{feff}');
    (!s.trim().is_empty()).then(|| s.to_string())
}

/// A track's lyrics and where they are: the .lrc next to it first (what
/// the editor saves), then the one in its ZIP, then its lyrics tag.
pub fn find(path: &Path) -> (Option<String>, Origin) {
    let file = crate::video::sidecar(path, "lrc")
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() as usize <= MAX_LEN))
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| text_of(&b));
    if let Some(s) = file {
        return (Some(s), Origin::File);
    }
    if zipped::is_zip(path) {
        if let Some(s) = zipped::read_extra(path, "lrc").and_then(|b| text_of(&b)) {
            return (Some(s), Origin::Zip);
        }
    }
    match dj_engine::meta::read_lyrics(path) {
        Some(s) => (Some(s), Origin::Tag),
        None => (None, Origin::None),
    }
}

/// Write the lyrics next to the track (replacing the .lrc there, if any).
fn save(path: &Path, text: &str) -> Result<PathBuf, String> {
    let mut text = text.replace("\r\n", "\n");
    if text.trim().is_empty() {
        return Err("Текст пустой — сохранять нечего".into());
    }
    if text.len() > MAX_LEN {
        return Err("Текст слишком длинный".into());
    }
    if !path.is_file() {
        return Err("Файла трека нет на месте".into());
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let file = lrc_file(path);
    let fail = |e: std::io::Error| format!("Не удалось записать {}: {e}", file.display());
    // Whole or not at all: a new file first, then in its place.
    let tmp = file.with_extension("lrc.part");
    std::fs::write(&tmp, text.as_bytes()).map_err(fail)?;
    std::fs::rename(&tmp, &file).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        fail(e)
    })?;
    Ok(file)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Only tracks of the library, or on a deck, are edited.
pub fn known(state: &AppState, path: &str) -> CmdResult<()> {
    let on_deck = state.video.has_path(path);
    if on_deck || state.db.track(path).is_some() {
        Ok(())
    } else {
        Err("Этого трека нет в библиотеке".into())
    }
}

#[tauri::command]
pub fn lyrics_get(state: State<AppState>, path: String) -> CmdResult<Lyrics> {
    known(&state, &path)?;
    let p = Path::new(&path);
    let (text, origin) = find(p);
    Ok(Lyrics { text: text.unwrap_or_default(), origin, file: file_name(&lrc_file(p)) })
}

/// Save the lyrics; a deck holding the track shows them at once. Gives
/// the name of the file written.
#[tauri::command]
pub fn lyrics_save(app: AppHandle, state: State<AppState>, path: String, text: String) -> CmdResult<String> {
    known(&state, &path)?;
    let file = save(Path::new(&path), &text)?;
    log::info!("lyrics saved: {}", file.display());
    crate::video::lyrics_changed(&app, &path);
    Ok(file_name(&file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_are_found_and_saved_next_to_the_track() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("djmode-lyrics-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mp3 = dir.join("Song.mp3");
        std::fs::write(&mp3, b"not really").unwrap();
        assert_eq!(find(&mp3), (None, Origin::None));
        assert_eq!(save(&mp3, " \n\r\n"), Err("Текст пустой — сохранять нечего".into()));
        assert!(save(&dir.join("Gone.mp3"), "la").is_err());

        // Saved: a new .lrc, line ends made plain, a last line end.
        assert_eq!(save(&mp3, "[00:01.00]One\r\n[00:02.00]Two").unwrap(), dir.join("Song.lrc"));
        assert_eq!(std::fs::read_to_string(dir.join("Song.lrc")).unwrap(), "[00:01.00]One\n[00:02.00]Two\n");
        assert_eq!(find(&mp3), (Some("[00:01.00]One\n[00:02.00]Two\n".into()), Origin::File));
        // Saved again: the same file, nothing left beside it.
        save(&mp3, "\u{feff}[00:03.00]Three\n").unwrap();
        assert_eq!(find(&mp3).0.as_deref(), Some("[00:03.00]Three\n"), "without the byte order mark");
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");

        // A ZIP: its own .lrc, until one is saved next to it.
        let zip = dir.join("Me - Hit.zip");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        for (name, data) in [("Hit.mp3", &b"not really"[..]), ("Hit.lrc", &b"[00:01.00]Inside\n"[..])] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
        assert_eq!(find(&zip), (Some("[00:01.00]Inside\n".into()), Origin::Zip));
        assert_eq!(save(&zip, "[00:01.00]Mine").unwrap(), dir.join("Me - Hit.lrc"));
        assert_eq!(find(&zip), (Some("[00:01.00]Mine\n".into()), Origin::File));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
