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
    pub bitrate: Option<u32>,
}

/// Read tags and audio properties. Never fails: a file without readable
/// tags gets its file name as title.
pub fn read_meta(path: &Path) -> TrackMeta {
    let mut meta = TrackMeta {
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    };

    if let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) {
        let props = tagged.properties();
        meta.duration = props.duration().as_secs_f64();
        meta.bitrate = props.audio_bitrate();

        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            meta.title = tag.title().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.artist = tag.artist().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.album = tag.album().map(|s| s.trim().to_string()).unwrap_or_default();
            meta.genre = tag.genre().map(|s| s.trim().to_string()).unwrap_or_default();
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
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        // "Artist - Title" file names are common; use them when tags are empty.
        match stem.split_once(" - ") {
            Some((a, t)) if meta.artist.is_empty() => {
                meta.artist = a.trim().to_string();
                meta.title = t.trim().to_string();
            }
            _ => meta.title = stem,
        }
    }
    meta
}
