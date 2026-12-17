//! Karaoke songs packed in a ZIP, as karaoke shops sell them: the song
//! (usually an MP3) with its CD+G graphics or lyrics under the same name.
//! The deck plays the song straight from the archive, read into memory;
//! nothing is unpacked to disk.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use zip::ZipArchive;

use crate::decode::AUDIO_EXTENSIONS;

/// The largest song read from an archive (a damaged or hostile archive can
/// claim any size).
const MAX_SONG: u64 = 1 << 30;
/// The largest graphics or lyrics file.
const MAX_EXTRA: u64 = 64 << 20;

/// The file is a ZIP archive (by its extension).
pub fn is_zip(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// A file in the archive.
#[derive(Debug)]
struct Entry {
    index: usize,
    /// Its name without folders and extension.
    stem: String,
    /// Lower case.
    ext: String,
    size: u64,
}

/// The files of the archive, without folders and macOS's "._" copies.
fn entries(archive: &mut ZipArchive<File>) -> Vec<Entry> {
    (0..archive.len())
        .filter_map(|index| {
            let f = archive.by_index_raw(index).ok()?;
            if f.is_dir() {
                return None;
            }
            let name = f.name().ok()?.replace('\\', "/");
            if name.starts_with("__MACOSX/") || name.contains("/__MACOSX/") {
                return None;
            }
            let file = name.rsplit('/').next().unwrap_or(&name);
            if file.starts_with("._") {
                return None;
            }
            let (stem, ext) = file.rsplit_once('.')?;
            Some(Entry { index, stem: stem.to_string(), ext: ext.to_ascii_lowercase(), size: f.size() })
        })
        .collect()
}

/// The song: the audio file named like the graphics or lyrics, else the
/// largest one.
fn song(entries: &[Entry]) -> Option<&Entry> {
    let audio = || entries.iter().filter(|e| AUDIO_EXTENSIONS.contains(&e.ext.as_str()));
    let named = |e: &&Entry| entries.iter().any(|x| (x.ext == "cdg" || x.ext == "lrc") && x.stem.eq_ignore_ascii_case(&e.stem));
    audio().find(named).or_else(|| audio().max_by_key(|e| e.size))
}

fn open(path: &Path) -> io::Result<ZipArchive<File>> {
    ZipArchive::new(File::open(path)?).map_err(io::Error::other)
}

fn read(archive: &mut ZipArchive<File>, index: usize, max: u64) -> io::Result<Vec<u8>> {
    let f = archive.by_index(index).map_err(io::Error::other)?;
    if f.size() > max {
        return Err(io::Error::other("file in the archive too large"));
    }
    let mut out = Vec::with_capacity(f.size() as usize);
    f.take(max).read_to_end(&mut out)?;
    Ok(out)
}

/// The archive holds a song (reads only its list of files).
pub fn has_song(path: &Path) -> bool {
    open(path).is_ok_and(|mut a| song(&entries(&mut a)).is_some())
}

/// The song in the archive: its bytes and its extension (lower case).
pub fn read_song(path: &Path) -> io::Result<(Vec<u8>, String)> {
    let mut a = open(path)?;
    let list = entries(&mut a);
    let s = song(&list).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no song in the archive"))?;
    Ok((read(&mut a, s.index, MAX_SONG)?, s.ext.clone()))
}

/// The archive's file with extension `ext` ("cdg", "lrc"), the one named
/// like the song first: its name and bytes.
fn extra(path: &Path, ext: &str, bytes: bool) -> Option<(String, Vec<u8>)> {
    let mut a = open(path).ok()?;
    let list = entries(&mut a);
    let stem = song(&list)?.stem.clone();
    let mut with: Vec<&Entry> = list.iter().filter(|e| e.ext == ext).collect();
    with.sort_by_key(|e| !e.stem.eq_ignore_ascii_case(&stem));
    let e = with.first()?;
    let name = format!("{}.{}", e.stem, e.ext);
    let data = if bytes { read(&mut a, e.index, MAX_EXTRA).ok()? } else { Vec::new() };
    Some((name, data))
}

/// The name of the archive's file with extension `ext`, if it has one.
pub fn extra_name(path: &Path, ext: &str) -> Option<String> {
    extra(path, ext, false).map(|(name, _)| name)
}

/// The bytes of the archive's file with extension `ext` (see [`extra_name`]).
pub fn read_extra(path: &Path, ext: &str) -> Option<Vec<u8>> {
    extra(path, ext, true).map(|(_, data)| data)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    /// An archive with these files (name, contents).
    pub fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut z = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, data) in files {
            z.start_file(*name, SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn the_song_and_its_graphics_are_found() {
        let dir = std::env::temp_dir().join(format!("djmode-zipped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let z = dir.join("Artist - Song.ZIP");
        assert!(is_zip(&z) && !is_zip(&dir.join("a.mp3")));
        write_zip(
            &z,
            &[
                ("__MACOSX/._Song.mp3", b"junk"),
                ("intro.mp3", &[7u8; 900]),
                ("Karaoke/Song.mp3", &[1u8; 500]),
                ("Karaoke/Song.cdg", &[2u8; 48]),
                ("Karaoke/Other.cdg", &[3u8; 24]),
                ("Karaoke/", b""),
            ],
        );
        assert!(has_song(&z));
        // The song named like the graphics, though another is larger.
        let (bytes, ext) = read_song(&z).unwrap();
        assert_eq!((bytes, ext.as_str()), (vec![1u8; 500], "mp3"));
        assert_eq!(extra_name(&z, "cdg").as_deref(), Some("Song.cdg"));
        assert_eq!(read_extra(&z, "cdg"), Some(vec![2u8; 48]));
        assert_eq!(read_extra(&z, "lrc"), None);

        // No names to go by: the largest audio file.
        let plain = dir.join("plain.zip");
        write_zip(&plain, &[("a.MP3", &[1u8; 10]), ("b.wav", &[2u8; 20]), ("notes.txt", b"hi"), ("words.lrc", b"[00:01.00]La")]);
        assert_eq!(read_song(&plain).unwrap(), (vec![2u8; 20], "wav".to_string()));
        assert_eq!(read_extra(&plain, "lrc").as_deref(), Some(&b"[00:01.00]La"[..]));

        // No song, or no archive at all.
        let none = dir.join("docs.zip");
        write_zip(&none, &[("readme.txt", b"hi"), ("x.cdg", b"")]);
        assert!(!has_song(&none) && read_song(&none).is_err() && read_extra(&none, "cdg").is_none());
        std::fs::write(dir.join("fake.zip"), b"PK not really").unwrap();
        assert!(!has_song(&dir.join("fake.zip")) && read_song(&dir.join("fake.zip")).is_err());
        assert!(!has_song(&dir.join("missing.zip")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_zipped_song_plays_and_has_tags() {
        let dir = std::env::temp_dir().join(format!("djmode-zipped-song-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("inner.wav");
        let mut w = crate::encode::create(&wav, crate::encode::Format::Wav, 16, 44100).unwrap();
        let tone: Vec<f32> = (0..88200 * 2).map(|i| ((i / 2) as f32 * 0.06).sin() * 0.3).collect();
        w.write(&tone).unwrap();
        w.finish().unwrap();
        let z = dir.join("Some Artist - Some Song.zip");
        write_zip(&z, &[("Some Song.wav", &std::fs::read(&wav).unwrap()), ("Some Song.cdg", &[0u8; 24])]);

        let t = crate::decode::decode_file(&z).unwrap();
        assert_eq!((t.sample_rate, t.frames()), (44100, 88200));
        let mut mono = 0;
        crate::decode::decode_mono_with(&z, &|| false, &mut |_, s| mono += s.len()).unwrap();
        assert_eq!(mono, 88200, "analysis reads it too");
        let loading = crate::decode::open(&z, &|| false).unwrap();
        let track = loading.track().clone();
        loading.finish(&|| false).unwrap();
        assert_eq!(track.frames(), 88200, "and a deck");

        // Tags: the song's properties, names from the archive's name.
        let m = crate::meta::read_meta(&z);
        assert!((m.duration - 2.0).abs() < 0.01, "{}", m.duration);
        assert_eq!((m.artist.as_str(), m.title.as_str()), ("Some Artist", "Some Song"));
        assert!(crate::meta::write_tags(&z, &crate::meta::TagEdit::default()).is_err(), "the archive is not rewritten");
        std::fs::remove_dir_all(&dir).ok();
    }
}
