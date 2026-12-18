//! Tag reading (title, artist, BPM, key…) with Lofty.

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
/// stay behind (their times are the original's).
pub fn copy_tags(from: &Path, to: &Path, title: &str) -> Result<(), String> {
    let mut dest = Probe::open(to).and_then(|p| p.read()).map_err(|e| e.to_string())?;
    let kind = dest.primary_tag_type();
    let mut tag = tagged(from).and_then(|t| t.primary_tag().or(t.first_tag()).cloned()).unwrap_or_else(|| lofty::tag::Tag::new(kind));
    tag.re_map(kind);
    tag.remove_key(ItemKey::Lyrics);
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
}
