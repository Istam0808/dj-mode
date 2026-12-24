//! Tag reading (title, artist, BPM, key…) with Lofty; of WebM and Matroska,
//! which it does not know, with Symphonia.

use std::path::Path;

use lofty::prelude::*;
use lofty::probe::Probe;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMeta {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<u16>,
    /// Seconds, from the container header (0 when unknown).
    pub duration: f64,
    /// BPM written in the tags, if any.
    pub bpm: Option<f64>,
    /// Key written in the tags, as found (e.g. "Am", "8A").
    pub key: Option<String>,
    pub comment: String,
    pub bitrate: Option<u32>,
}

/// The file's tags and properties; for a karaoke ZIP, its song's.
fn tagged(path: &Path) -> Option<lofty::file::TaggedFile> {
    if crate::zipped::is_zip(path) {
        let (bytes, _) = crate::zipped::read_song(path).ok()?;
        return Probe::new(std::io::Cursor::new(bytes)).guess_file_type().ok()?.read().ok();
    }
    Probe::open(path).and_then(|p| p.read()).ok()
}

/// WebM and Matroska: tags are read, never written.
fn is_matroska(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["webm", "mkv", "mka"].iter().any(|m| e.eq_ignore_ascii_case(m)))
}

/// The length of a WebM or Matroska file, and what tags it has. (Without
/// touching the sound: a film may hold a kind nothing here decodes.)
fn read_matroska(path: &Path, meta: &mut TrackMeta) {
    let Ok(mut format) = crate::decode::probe(path) else { return };
    meta.duration = crate::decode::claimed_secs(&*format).unwrap_or(0.0);
    let set = |field: &mut String, v: &str| {
        if field.is_empty() {
            *field = v.trim().to_string();
        }
    };
    let mut album_artist = String::new();
    if let Some(rev) = format.metadata().skip_to_latest() {
        let own = rev.media.tags.iter();
        let tracks = rev.per_track.iter().flat_map(|t| t.metadata.tags.iter());
        for tag in own.chain(tracks) {
            let value = tag.raw.value.to_string();
            let key = tag.raw.key.to_ascii_uppercase();
            // "ALBUM@ARTIST": what the tag is about, when it is said.
            let (about, name) = key.split_once('@').unwrap_or(("", &key));
            match (about, name) {
                ("ALBUM", "TITLE") | (_, "ALBUM") => set(&mut meta.album, &value),
                ("" | "TRACK" | "SONG" | "MOVIE", "TITLE") => set(&mut meta.title, &value),
                ("ALBUM", "ARTIST") => set(&mut album_artist, &value),
                (_, "ARTIST") => set(&mut meta.artist, &value),
                (_, "GENRE") => set(&mut meta.genre, &value),
                (_, "COMMENT") => set(&mut meta.comment, &value),
                (_, "DATE" | "DATE_RELEASED") => {
                    meta.year = meta.year.or(value.get(..4).and_then(|y| y.parse().ok()).filter(|&y| y > 0));
                }
                _ => {}
            }
        }
    }
    // (Of a file without a picture ffmpeg says so about its only artist.)
    set(&mut meta.artist, &album_artist);
    if meta.title.is_empty() {
        meta.title = matroska_title(path).unwrap_or_default().trim().to_string();
    }
}

/// The title in the header of a WebM or Matroska file: ffmpeg writes it there
/// and not into the tags, and Symphonia keeps it to itself.
fn matroska_title(path: &Path) -> Option<String> {
    use std::io::{BufReader, Read};
    const SEGMENT: u32 = 0x1853_8067;
    const INFO: u32 = 0x1549_A966;
    const CLUSTER: u32 = 0x1F43_B675;
    const TITLE: u32 = 0x7BA9;
    /// A number whose first byte says how many follow; `keep` leaves the
    /// mark of the length in, as ids are written.
    fn number(r: &mut impl Read, keep: bool) -> Option<u64> {
        let mut b = [0u8];
        r.read_exact(&mut b).ok()?;
        let len = b[0].leading_zeros() + 1;
        if len > 8 {
            return None;
        }
        let mut n = if keep { b[0] as u64 } else { b[0] as u64 & ((1 << (8 - len)) - 1) };
        for _ in 1..len {
            r.read_exact(&mut b).ok()?;
            n = n << 8 | b[0] as u64;
        }
        Some(n)
    }
    let mut r = BufReader::new(std::fs::File::open(path).ok()?);
    // The header, then the segment and the first things in it, up to the
    // sound; in the info block, what is in that.
    let mut first = true;
    for _ in 0..200 {
        let id = u32::try_from(number(&mut r, true)?).ok()?;
        let size = number(&mut r, false)?;
        match id {
            SEGMENT | INFO if !first => {}
            CLUSTER => return None,
            TITLE => {
                let mut text = Vec::new();
                r.by_ref().take(size.min(1024)).read_to_end(&mut text).ok()?;
                return Some(String::from_utf8_lossy(&text).trim_end_matches('\0').to_string());
            }
            _ => r.seek_relative(i64::try_from(size).ok()?).ok()?,
        }
        first = false;
    }
    None
}

/// Read tags and audio properties. Never fails: a file without readable
/// tags gets its file name as title.
pub fn read_meta(path: &Path) -> TrackMeta {
    let mut meta = TrackMeta {
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };

    if let Some(tagged) = tagged(path) {
        let props = tagged.properties();
        meta.duration = props.duration().as_secs_f64();
        meta.bitrate = props.audio_bitrate();

        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            meta.title = tag.title().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.artist = tag.artist().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.album = tag.album().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.genre = tag.genre().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.comment = tag.comment().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.year = tag.date().map(|d| d.year).filter(|y| *y > 0);
            meta.bpm = tag
                .get_string(ItemKey::Bpm)
                .or_else(|| tag.get_string(ItemKey::IntegerBpm))
                .and_then(|s| s.trim().replace(',', ".").parse::<f64>().ok())
                .filter(|b| *b > 20.0 && *b < 400.0);
            meta.key = tag
                .get_string(ItemKey::InitialKey)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    } else if is_matroska(path) {
        read_matroska(path, &mut meta);
    }

    if meta.title.is_empty() {
        let (artist, title) = names_from_file(path);
        meta.title = title;
        if meta.artist.is_empty() {
            meta.artist = artist;
        }
    }
    meta
}

/// Artist and title from an "Artist - Title" file name (artist empty when
/// the name has no dash). A leading track number ("03 ", "03. ") is dropped.
/// The lyrics written in the tags, if any.
pub fn read_lyrics(path: &Path) -> Option<String> {
    let tagged = tagged(path)?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    tag.get_string(ItemKey::Lyrics).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The front cover (or the first picture) in the tags: bytes and MIME type.
pub fn read_cover(path: &Path) -> Option<(Vec<u8>, String)> {
    use lofty::picture::PictureType;
    let tagged = tagged(path)?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pics = tag.pictures();
    let pic = pics.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pics.first())?;
    let mime = pic.mime_type().map_or_else(|| "image/jpeg".to_string(), |m| m.as_str().to_string());
    Some((pic.data().to_vec(), mime))
}

pub fn names_from_file(path: &Path) -> (String, String) {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = stem.replace('_', " ");
    // "03 ", "03. ", "3) ", "3 - " are track numbers; "2 Unlimited" and
    // "50 Cent" are not.
    let digits = stem.chars().take_while(char::is_ascii_digit).count();
    let after = &stem[digits..];
    let numbered = digits > 0
        && digits <= 3
        && (after.starts_with(['.', ')']) || after.starts_with(" - ") || (stem.starts_with('0') && after.starts_with(' ')));
    let rest = after.trim_start_matches(['.', ')', ' ', '-']);
    let stem = if numbered && !rest.is_empty() { rest } else { stem.as_str() };
    match stem.split_once(" - ").or_else(|| stem.split_once(" – ")) {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => (a.trim().to_string(), t.trim().to_string()),
        _ => (String::new(), stem.trim().to_string()),
    }
}

/// Tags to change: `None` leaves a field as it is, an empty string clears it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TagEdit {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub comment: Option<String>,
    /// "1998", or empty to clear.
    pub year: Option<String>,
    /// "128" or "127.5", or empty to clear.
    pub bpm: Option<String>,
    /// As the DJ writes it ("Am", "8A"), or empty to clear.
    pub key: Option<String>,
}

impl TagEdit {
    /// Nothing to write to the file.
    pub fn is_empty(&self) -> bool {
        *self == TagEdit::default()
    }

    /// The year to write, or why not. `Ok(None)` clears it.
    pub fn parsed_year(&self) -> Result<Option<u16>, String> {
        match self.year.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(s) => s.parse::<u16>().ok().filter(|y| (1..=9999).contains(y)).map(Some).ok_or(format!("Год «{s}» не похож на год")),
        }
    }

    pub fn parsed_bpm(&self) -> Result<Option<f64>, String> {
        match self.bpm.as_deref().map(str::trim) {
            None | Some("") => Ok(None),
            Some(s) => s
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|b| (20.0..400.0).contains(b))
                .map(|b| Some((b * 100.0).round() / 100.0))
                .ok_or(format!("BPM «{s}» вне 20–400")),
        }
    }
}

/// Write tags into the file (ID3v2, Vorbis comments, MP4 atoms… whatever
/// the format keeps). Audio data is not touched.
pub fn write_tags(path: &Path, edit: &TagEdit) -> Result<(), String> {
    if crate::zipped::is_zip(path) {
        return Err("в архиве ZIP теги не меняются".into());
    }
    if is_matroska(path) {
        return Err("В WebM и MKV теги не пишутся. Если в файле нет названия, оно берётся из имени файла".into());
    }
    let year = edit.parsed_year()?;
    let bpm = edit.parsed_bpm()?;
    let mut tagged = Probe::open(path).and_then(|p| p.read()).map_err(|e| e.to_string())?;
    if tagged.primary_tag().is_none() {
        // Start from the tag the file has (an old ID3v1, say), so fields
        // not edited stay.
        let kind = tagged.primary_tag_type();
        let mut tag = tagged.first_tag().cloned().unwrap_or_else(|| lofty::tag::Tag::new(kind));
        tag.re_map(kind);
        tagged.insert_tag(tag);
    }
    let tag = tagged.primary_tag_mut().ok_or("В этот файл нельзя записать теги")?;
    fn text(v: &Option<String>) -> Option<&str> {
        v.as_deref().map(str::trim)
    }
    match text(&edit.title) {
        Some("") => tag.remove_title(),
        Some(s) => tag.set_title(s.to_string()),
        None => {}
    }
    match text(&edit.artist) {
        Some("") => tag.remove_artist(),
        Some(s) => tag.set_artist(s.to_string()),
        None => {}
    }
    match text(&edit.album) {
        Some("") => tag.remove_album(),
        Some(s) => tag.set_album(s.to_string()),
        None => {}
    }
    match text(&edit.genre) {
        Some("") => tag.remove_genre(),
        Some(s) => tag.set_genre(s.to_string()),
        None => {}
    }
    match text(&edit.comment) {
        Some("") => tag.remove_comment(),
        Some(s) => tag.set_comment(s.to_string()),
        None => {}
    }
    if edit.year.is_some() {
        match year {
            Some(y) => tag.set_date(lofty::tag::items::Timestamp { year: y, ..Default::default() }),
            None => tag.remove_date(),
        }
    }
    if edit.bpm.is_some() {
        tag.remove_key(ItemKey::IntegerBpm);
        tag.remove_key(ItemKey::Bpm);
        if let Some(b) = bpm {
            // Whole BPM where the format only has that (ID3v2 TBPM, MP4
            // tmpo), and the exact one where it has a place for it.
            tag.insert_text(ItemKey::IntegerBpm, format!("{}", b.round() as u32));
            tag.insert_text(ItemKey::Bpm, format!("{b}"));
        }
    }
    match text(&edit.key) {
        Some("") => tag.remove_key(ItemKey::InitialKey),
        Some(s) => {
            tag.insert_text(ItemKey::InitialKey, s.to_string());
        }
        None => {}
    }
    tagged.save_to_path(path, lofty::config::WriteOptions::default()).map_err(|e| e.to_string())
}

/// Give `to` the tags of `from` (cover included) with `title`; the lyrics
/// stay behind (their times are the original's). What Lofty finds no tag for
/// is as the library shows it: read from a Matroska file, or from the name.
pub fn copy_tags(from: &Path, to: &Path, title: &str) -> Result<(), String> {
    let mut dest = Probe::open(to).and_then(|p| p.read()).map_err(|e| e.to_string())?;
    let kind = dest.primary_tag_type();
    let mut tag = tagged(from).and_then(|t| t.primary_tag().or(t.first_tag()).cloned()).unwrap_or_else(|| lofty::tag::Tag::new(kind));
    tag.re_map(kind);
    tag.remove_key(ItemKey::Lyrics);
    let shown = read_meta(from);
    if tag.artist().is_none() && !shown.artist.is_empty() {
        tag.set_artist(shown.artist);
    }
    if tag.album().is_none() && !shown.album.is_empty() {
        tag.set_album(shown.album);
    }
    if tag.genre().is_none() && !shown.genre.is_empty() {
        tag.set_genre(shown.genre);
    }
    if tag.comment().is_none() && !shown.comment.is_empty() {
        tag.set_comment(shown.comment);
    }
    if let (None, Some(year)) = (tag.date(), shown.year) {
        tag.set_date(lofty::tag::items::Timestamp { year, ..Default::default() });
    }
    tag.set_title(title.to_string());
    dest.insert_tag(tag);
    dest.save_to_path(to, lofty::config::WriteOptions::default()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{create, Format};

    fn file(format: Format) -> std::path::PathBuf {
        file_in(format, "tags")
    }

    /// A short tone in `format`, in a folder of its own per `what` (tests
    /// run side by side).
    fn file_in(format: Format, what: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("djmode-{what}-{}-{}", format.extension(), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("Some Artist - Some Song.{}", format.extension()));
        let mut w = create(&path, format, 16, 44100).unwrap();
        let tone: Vec<f32> = (0..44100 * 2).map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3).collect();
        w.write(&tone).unwrap();
        w.finish().unwrap();
        path
    }

    fn check(format: Format) {
        let path = file(format);
        let before = crate::decode::decode_file(&path).unwrap().to_vec();
        let edit = TagEdit {
            title: Some("Ночной рейс".into()),
            artist: Some("Kora".into()),
            album: Some("Night".into()),
            genre: Some("Deep House".into()),
            comment: Some("peak time".into()),
            year: Some("2019".into()),
            bpm: Some("122,5".into()),
            key: Some("8A".into()),
        };
        write_tags(&path, &edit).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        let m = read_meta(&path);
        assert_eq!((m.title.as_str(), m.artist.as_str(), m.album.as_str()), ("Ночной рейс", "Kora", "Night"), "{format:?}");
        assert_eq!((m.genre.as_str(), m.year, m.key.as_deref()), ("Deep House", Some(2019), Some("8A")), "{format:?}");
        // ID3v2 keeps whole BPM only.
        let bpm = m.bpm.unwrap_or_else(|| panic!("{format:?}: no BPM"));
        assert!((bpm - 122.5).abs() <= 0.5, "{format:?}: {bpm}");

        // Only what is given changes; empty clears.
        write_tags(&path, &TagEdit { album: Some(String::new()), bpm: Some("124".into()), ..TagEdit::default() }).unwrap();
        let m = read_meta(&path);
        assert_eq!((m.title.as_str(), m.album.as_str(), m.bpm), ("Ночной рейс", "", Some(124.0)), "{format:?}");
        let after = crate::decode::decode_file(&path).unwrap().to_vec();
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
        assert_eq!(before, after, "{format:?}: the audio is untouched");
    }

    #[test]
    fn tags_are_written_and_read_back() {
        check(Format::Flac);
        check(Format::Wav);
        check(Format::Ogg);
        for f in [Format::Aac, Format::Mp3] {
            if f.available() {
                check(f);
            }
        }
    }

    #[test]
    fn cover_and_lyrics_from_the_tags() {
        use lofty::config::WriteOptions;
        use lofty::picture::{MimeType, Picture, PictureType};
        use lofty::tag::{ItemValue, Tag, TagItem};
        let path = file_in(Format::Flac, "cover");
        assert!(read_cover(&path).is_none() && read_lyrics(&path).is_none());
        let mut tagged = Probe::open(&path).unwrap().read().unwrap();
        let mut tag = Tag::new(tagged.primary_tag_type());
        let png = b"\x89PNG\r\n\x1a\n not really a picture".to_vec();
        tag.push_picture(Picture::unchecked(png.clone()).pic_type(PictureType::Other).mime_type(MimeType::Png).build());
        tag.push_picture(Picture::unchecked(b"front".to_vec()).pic_type(PictureType::CoverFront).mime_type(MimeType::Jpeg).build());
        tag.push(TagItem::new(ItemKey::Lyrics, ItemValue::Text("[00:01.00]Первая строка\n".into())));
        tagged.insert_tag(tag);
        tagged.save_to_path(&path, WriteOptions::default()).unwrap();
        // The front cover is preferred over the first picture.
        assert_eq!(read_cover(&path), Some((b"front".to_vec(), "image/jpeg".to_string())));
        assert_eq!(read_lyrics(&path).as_deref(), Some("[00:01.00]Первая строка"));
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn names_come_from_the_file_name() {
        let n = |s: &str| names_from_file(Path::new(s));
        assert_eq!(n("/m/Kora - Night Run.mp3"), ("Kora".into(), "Night Run".into()));
        assert_eq!(n("/m/03 Kora - Night Run.flac"), ("Kora".into(), "Night Run".into()));
        assert_eq!(n("/m/03. Kora – Night Run.flac"), ("Kora".into(), "Night Run".into()));
        assert_eq!(n("/m/03 - Kora - Night Run.flac"), ("Kora".into(), "Night Run".into()));
        assert_eq!(n("/m/Kora_-_Night_Run.wav"), ("Kora".into(), "Night Run".into()));
        assert_eq!(n("/m/Untitled.wav"), (String::new(), "Untitled".into()));
        assert_eq!(n("/m/1999.mp3"), (String::new(), "1999".into()));
        assert_eq!(n("/m/2 Unlimited - No Limit.mp3"), ("2 Unlimited".into(), "No Limit".into()));
        assert_eq!(n("/m/50 Cent - In Da Club.mp3"), ("50 Cent".into(), "In Da Club".into()));
        assert_eq!(n("/m/7) Kora - Night Run.mp3"), ("Kora".into(), "Night Run".into()));
    }

    #[test]
    fn bad_numbers_are_refused_before_touching_the_file() {
        let e = TagEdit { year: Some("98a".into()), ..TagEdit::default() };
        assert!(write_tags(Path::new("/nowhere.mp3"), &e).unwrap_err().contains("98a"));
        let e = TagEdit { bpm: Some("999".into()), ..TagEdit::default() };
        assert!(e.parsed_bpm().is_err());
        assert_eq!(TagEdit { bpm: Some(" 127,456 ".into()), ..TagEdit::default() }.parsed_bpm(), Ok(Some(127.46)));
        assert!(TagEdit::default().is_empty());
    }

    #[test]
    fn webm_names_come_from_the_file_or_its_name() {
        use crate::decode::films::{self, el};
        let dir = films::dir("names");
        let sound = films::opus(vec![films::OPUS_SILENCE.to_vec(); 100], 312, 48000);
        let read = |name: &str, info: &[Vec<u8>], tags: &[Vec<u8>]| {
            let path = dir.join(name);
            std::fs::write(&path, films::film(&sound, info, tags)).unwrap();
            let m = read_meta(&path);
            (m.title, m.artist, m.year, m.duration)
        };
        let of = |t: &str, a: &str, y, d| (t.to_string(), a.to_string(), y, d);
        // As ffmpeg writes it: the title in the header, the rest as tags.
        let title = el(0x7BA9, "Ночной рейс".as_bytes());
        let tags = films::tags(None, &[("ARTIST", "Kora"), ("DATE", "20190412"), ("ENCODER", "Lavf")]);
        assert_eq!(read("a - b.webm", &[films::duration(2.5), title.clone()], &[tags]), of("Ночной рейс", "Kora", Some(2019), 2.5));
        // A title among the tags goes first: the track's, not the album's.
        for (level, want) in [(30, "Sunset"), (50, "Ночной рейс")] {
            let tags = films::tags(Some(level), &[("TITLE", "Sunset"), ("ARTIST", "Kora")]);
            assert_eq!(read("c.mkv", std::slice::from_ref(&title), &[tags]), of(want, "Kora", None, 0.0));
        }
        // With a picture, what is about the film is about the track.
        let clip = films::Sound { picture: true, ..films::opus(vec![films::OPUS_SILENCE.to_vec(); 10], 312, 48000) };
        let path = dir.join("d.mkv");
        std::fs::write(&path, films::film(&clip, &[], &[films::tags(None, &[("TITLE", "Sunset"), ("ARTIST", "Kora")])])).unwrap();
        let m = read_meta(&path);
        assert_eq!((m.title.as_str(), m.artist.as_str()), ("Sunset", "Kora"));
        // Nothing written: the file's name.
        assert_eq!(read("Kora - Night.mka", &[films::duration(2.0)], &[]), of("Night", "Kora", None, 2.0));
        // A file cut short, or not a film at all.
        for (name, bytes) in [("Kora - Cut.webm", films::film(&sound, &[], &[])[..40].to_vec()), ("Kora - Text.mkv", b"hello".to_vec())] {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            assert_eq!((read_meta(&path).artist.as_str(), read_meta(&path).duration), ("Kora", 0.0), "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_has_the_tags_the_library_shows() {
        use crate::decode::films;
        let dir = films::dir("copy");
        let flac = file_in(Format::Flac, "copy-to");
        let shown = |from: &Path, to: &str| {
            let to = dir.join(to);
            std::fs::copy(&flac, &to).unwrap();
            copy_tags(from, &to, "Night (Edit)").unwrap();
            let m = read_meta(&to);
            (m.title, m.artist, m.album, m.genre, m.comment, m.year)
        };
        let of = |a: &str, al: &str, g: &str, c: &str, y| ("Night (Edit)".to_string(), a.to_string(), al.to_string(), g.to_string(), c.to_string(), y);
        // Matroska, whose tags Lofty does not know.
        let mka = dir.join("a.mka");
        let sound = films::opus(vec![films::OPUS_SILENCE.to_vec(); 10], 312, 48000);
        let tags = films::tags(Some(30), &[("TITLE", "Night"), ("ARTIST", "Kora"), ("ALBUM", "Sea"), ("GENRE", "House"), ("COMMENT", "peak time"), ("DATE", "2019")]);
        std::fs::write(&mka, films::film(&sound, &[], &[tags])).unwrap();
        assert_eq!(shown(&mka, "1.flac"), of("Kora", "Sea", "House", "peak time", Some(2019)));
        // No tags at all: the file's name says whose it is.
        let wav = file_in(Format::Wav, "copy-from");
        assert_eq!(shown(&wav, "2.flac"), of("Some Artist", "", "", "", None));
        // Tags of its own are not touched by its name.
        write_tags(&wav, &TagEdit { title: Some("Sun".into()), artist: Some("Mira".into()), year: Some("1998".into()), ..TagEdit::default() }).unwrap();
        assert_eq!(shown(&wav, "3.flac"), of("Mira", "", "", "", Some(1998)));
        for dir in [dir.as_path(), flac.parent().unwrap(), wav.parent().unwrap()] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn webm_and_mkv_are_not_written_to() {
        for name in ["a.webm", "b.MKV", "c.mka"] {
            let e = write_tags(Path::new(name), &TagEdit { title: Some("x".into()), ..TagEdit::default() }).unwrap_err();
            assert!(e.starts_with("В WebM и MKV теги не пишутся"), "{name}: {e}");
        }
    }
}
