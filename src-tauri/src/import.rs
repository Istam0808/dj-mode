//! Import from other DJ apps: iTunes / Music (Library.xml), Rekordbox (XML
//! export), Traktor (collection.nml) and Serato (crates, and the points it
//! keeps in the files' own tags).
//!
//! Playlists come over as playlists named "Source · Folder / List" (a new
//! import replaces them), with their files added to the library. Ratings,
//! comments and colours fill in what the library does not have yet, and hot
//! cues, memory cues, loops and beat grids (Rekordbox, Traktor, Serato) go
//! to tracks that have no points of their own yet.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::cues::{self, Label, Poi};
use dj_engine::serato::Serato;
use dj_engine::track::fewest_pins;
use dj_engine::{Beatgrid, Pin};
use crate::db::Db;
use crate::{library, AppState};

type CmdResult<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Itunes,
    Rekordbox,
    Traktor,
    Serato,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Itunes => "iTunes",
            Source::Rekordbox => "Rekordbox",
            Source::Traktor => "Traktor",
            Source::Serato => "Serato",
        }
    }
}

/// Points of a track in the other app (seconds).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Points {
    pub cue: Option<f64>,
    pub hot: Vec<(usize, f64)>,
    /// Names and colours of hot cues, by pad.
    pub labels: Vec<(usize, Label)>,
    pub loops: Vec<(f64, f64)>,
    /// Tempo markers: seconds, BPM from there, beat of the bar there (1–4).
    pub tempo: Vec<(f64, f64, f64)>,
}

impl Points {
    fn is_empty(&self) -> bool {
        self.cue.is_none() && self.hot.is_empty() && self.loops.is_empty() && self.tempo.is_empty()
    }

    /// The grid the markers make (see [`grid_from_markers`]).
    pub fn grid(&self) -> Option<Beatgrid> {
        grid_from_markers(&self.tempo)
    }
}

/// Tempo markers of another app (seconds, BPM from there, beat of the bar
/// there, 1–4) as our grid. One marker makes a constant grid. More make a
/// floating grid through them (each marker sits on a beat), on at the last
/// marker's tempo after it, with as few anchors as keep every marker within
/// 2 ms (a grid analysed beat by beat, of a drummer drifting a lot, within a
/// few ms).
pub fn grid_from_markers(markers: &[(f64, f64, f64)]) -> Option<Beatgrid> {
    let mut m: Vec<_> = markers.iter().copied().filter(|&(t, bpm, _)| t.is_finite() && bpm.is_finite() && bpm > 0.0).collect();
    m.sort_by(|a, b| a.0.total_cmp(&b.0));
    m.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);
    let &(t0, bpm0, bar0) = m.first()?;
    // Our bars open on beats 0, 4, 8…
    let start = ((bar0.round() as i64) - 1).rem_euclid(4) as f64;
    if m.len() == 1 {
        return Some(Beatgrid::new(bpm0, t0 - start * 60.0 / bpm0));
    }
    let mut pins = vec![Pin { beat: start, time: t0 }];
    for w in m.windows(2) {
        let beats = ((w[1].0 - w[0].0) * w[0].1 / 60.0).round().max(1.0);
        let beat = pins[pins.len() - 1].beat + beats;
        pins.push(Pin { beat, time: w[1].0 });
    }
    let tail = m[m.len() - 1].1;
    let pins = fewest_pins(&pins, 0.002);
    let one_tempo = pins.len() == 2 && ((pins[1].beat - pins[0].beat) / (pins[1].time - pins[0].time) * 60.0 - tail).abs() < 1e-3;
    if one_tempo {
        return Some(Beatgrid::new(tail, pins[0].time - pins[0].beat * 60.0 / tail));
    }
    Beatgrid::floating(tail, &pins)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub path: String,
    /// 0–5 stars.
    pub rating: u8,
    pub comment: String,
    /// "#rrggbb".
    pub color: Option<String>,
    pub points: Points,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    /// Folder path and name: "Sets / Warm-up".
    pub name: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Imported {
    pub tracks: Vec<Track>,
    pub lists: Vec<List>,
}

// ------------------------------------------------------------ parsing --

/// A file path from a file:// URL (as iTunes and Rekordbox write them).
pub fn url_path(loc: &str) -> Option<String> {
    let rest = loc.strip_prefix("file://localhost").or_else(|| loc.strip_prefix("file://"))?;
    let decoded = percent_decode_str(rest).decode_utf8().ok()?.into_owned();
    let b = decoded.as_bytes();
    // Windows: "/C:/Users/…" is "C:\Users\…".
    if b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        return Some(decoded[1..].replace('/', "\\"));
    }
    Some(decoded)
}

/// Stars from a 0–100 (iTunes) or 0–255 (Rekordbox, Traktor) rating.
fn stars(value: f64, max: f64) -> u8 {
    ((value / max) * 5.0).round().clamp(0.0, 5.0) as u8
}

#[derive(Deserialize)]
struct ItLibrary {
    #[serde(rename = "Tracks", default)]
    tracks: HashMap<String, ItTrack>,
    #[serde(rename = "Playlists", default)]
    playlists: Vec<ItList>,
}

#[derive(Deserialize)]
struct ItTrack {
    #[serde(rename = "Location")]
    location: Option<String>,
    #[serde(rename = "Rating", default)]
    rating: i64,
    /// The rating is the album's, not the track's.
    #[serde(rename = "Rating Computed", default)]
    rating_computed: bool,
    #[serde(rename = "Comments", default)]
    comments: String,
}

#[derive(Deserialize)]
struct ItList {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Master", default)]
    master: bool,
    /// Music, Movies, Podcasts…: not the DJ's own lists.
    #[serde(rename = "Distinguished Kind")]
    distinguished: Option<i64>,
    #[serde(rename = "Folder", default)]
    folder: bool,
    #[serde(rename = "Playlist Persistent ID", default)]
    id: String,
    #[serde(rename = "Parent Persistent ID")]
    parent: Option<String>,
    #[serde(rename = "Playlist Items", default)]
    items: Vec<ItItem>,
}

#[derive(Deserialize)]
struct ItItem {
    #[serde(rename = "Track ID")]
    track: i64,
}

pub fn parse_itunes(bytes: &[u8]) -> Result<Imported, String> {
    let lib: ItLibrary = plist::from_bytes(bytes).map_err(|e| format!("Не похоже на библиотеку iTunes: {e}"))?;
    let mut by_id = HashMap::new();
    let mut tracks = Vec::new();
    for (id, t) in lib.tracks {
        let Some(path) = t.location.as_deref().and_then(url_path) else { continue };
        if let Ok(id) = id.parse::<i64>() {
            by_id.insert(id, path.clone());
        }
        tracks.push(Track {
            path,
            rating: if t.rating_computed { 0 } else { stars(t.rating as f64, 100.0) },
            comment: t.comments.trim().to_string(),
            ..Track::default()
        });
    }
    tracks.sort_by(|a, b| a.path.cmp(&b.path));
    let folders: HashMap<&str, (&str, Option<&str>)> =
        lib.playlists.iter().filter(|p| p.folder).map(|p| (p.id.as_str(), (p.name.as_str(), p.parent.as_deref()))).collect();
    let lists = lib
        .playlists
        .iter()
        .filter(|p| !p.master && p.distinguished.is_none() && !p.folder)
        .map(|p| {
            let mut names = vec![p.name.clone()];
            let mut parent = p.parent.as_deref();
            // (a cycle in a broken file stops after 32 levels)
            for _ in 0..32 {
                let Some((name, up)) = parent.and_then(|id| folders.get(id)) else { break };
                names.push(name.to_string());
                parent = *up;
            }
            names.reverse();
            List { name: names.join(" / "), paths: p.items.iter().filter_map(|i| by_id.get(&i.track).cloned()).collect() }
        })
        .collect();
    Ok(Imported { tracks, lists })
}

fn attrs(e: &BytesStart) -> HashMap<String, String> {
    e.attributes()
        .flatten()
        .filter_map(|a| Some((a.key.as_ref().to_string(), a.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned())))
        .collect()
}

fn num(a: &HashMap<String, String>, k: &str) -> Option<f64> {
    a.get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite())
}

/// "0xFF8800" (Rekordbox) as "#ff8800".
fn hex_color(v: &str) -> Option<String> {
    let h = v.trim().trim_start_matches("0x").trim_start_matches('#');
    (h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", h.to_ascii_lowercase()))
}

fn xml_error(what: &str, e: quick_xml::Error) -> String {
    format!("Не удалось прочитать {what}: {e}")
}

pub fn parse_rekordbox(bytes: &[u8]) -> Result<Imported, String> {
    let mut r = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut out = Imported::default();
    let mut by_id: HashMap<String, String> = HashMap::new();
    let mut seen_root = false;
    let mut in_collection = false;
    let mut track: Option<Track> = None;
    // Playlist tree: (is a list, name) per open NODE.
    let mut nodes: Vec<(bool, String)> = Vec::new();
    let mut list: Option<(List, bool)> = None;
    loop {
        buf.clear();
        let ev = r.read_event_into(&mut buf).map_err(|e| xml_error("XML Rekordbox", e))?;
        let (start, empty) = match &ev {
            Event::Start(e) => (Some(e), false),
            Event::Empty(e) => (Some(e), true),
            _ => (None, false),
        };
        if let Some(e) = start {
            let a = attrs(e);
            match e.name().as_ref() {
                "DJ_PLAYLISTS" => seen_root = true,
                "COLLECTION" => in_collection = !empty,
                "TRACK" if in_collection => {
                    let Some(path) = a.get("Location").and_then(|l| url_path(l)) else { continue };
                    if let Some(id) = a.get("TrackID") {
                        by_id.insert(id.clone(), path.clone());
                    }
                    let t = Track {
                        path,
                        rating: num(&a, "Rating").map(|v| stars(v, 255.0)).unwrap_or(0),
                        comment: a.get("Comments").map(|c| c.trim().to_string()).unwrap_or_default(),
                        color: a.get("Colour").and_then(|c| hex_color(c)),
                        points: Points::default(),
                    };
                    if empty {
                        out.tracks.push(t);
                    } else {
                        track = Some(t);
                    }
                }
                "TEMPO" => {
                    if let (Some(t), Some(bpm), Some(at)) = (track.as_mut(), num(&a, "Bpm"), num(&a, "Inizio")) {
                        t.points.tempo.push((at, bpm, num(&a, "Battito").unwrap_or(1.0)));
                    }
                }
                "POSITION_MARK" => {
                    let Some(t) = track.as_mut() else { continue };
                    let Some(start) = num(&a, "Start") else { continue };
                    let n = num(&a, "Num").unwrap_or(-1.0);
                    match (num(&a, "Type").unwrap_or(0.0) as i64, num(&a, "End")) {
                        (4, Some(end)) if end > start => t.points.loops.push((start, end)),
                        (0, _) if n >= 0.0 => {
                            t.points.hot.push((n as usize, start));
                            let rgb = ["Red", "Green", "Blue"].map(|c| num(&a, c).filter(|v| (0.0..=255.0).contains(v)).map(|v| v as u8));
                            let color = match rgb {
                                [Some(r), Some(g), Some(b)] => Some(format!("#{r:02x}{g:02x}{b:02x}")),
                                _ => None,
                            };
                            let label = Label { name: a.get("Name").cloned().unwrap_or_default(), color };
                            if !label.is_empty() {
                                t.points.labels.push((n as usize, label));
                            }
                        }
                        // Memory cue or load point: the first one is the cue.
                        (0 | 3, _) => {
                            t.points.cue.get_or_insert(start);
                        }
                        _ => {}
                    }
                }
                "NODE" => {
                    let is_list = a.get("Type").map(String::as_str) == Some("1");
                    let name = a.get("Name").cloned().unwrap_or_default();
                    if is_list {
                        let folders: Vec<&str> = nodes.iter().filter(|(l, n)| !l && n != "ROOT").map(|(_, n)| n.as_str()).collect();
                        let full = folders.into_iter().chain([name.as_str()]).collect::<Vec<_>>().join(" / ");
                        let by_location = a.get("KeyType").map(String::as_str) == Some("1");
                        if empty {
                            out.lists.push(List { name: full, paths: Vec::new() });
                        } else {
                            list = Some((List { name: full, paths: Vec::new() }, by_location));
                        }
                    }
                    if !empty {
                        nodes.push((is_list, name));
                    }
                }
                "TRACK" => {
                    if let (Some((l, by_location)), Some(key)) = (list.as_mut(), a.get("Key")) {
                        let path = if *by_location { url_path(key) } else { by_id.get(key).cloned() };
                        l.paths.extend(path);
                    }
                }
                _ => {}
            }
        }
        match &ev {
            Event::End(e) => match e.name().as_ref() {
                "COLLECTION" => in_collection = false,
                "TRACK" => out.tracks.extend(track.take()),
                "NODE" => {
                    if let Some((true, _)) = nodes.pop() {
                        out.lists.extend(list.take().map(|(l, _)| l));
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if !seen_root {
        return Err("Не похоже на XML-экспорт Rekordbox".into());
    }
    Ok(out)
}

/// A Traktor location ("Macintosh HD" + "/:Users/:me/:" + "a.mp3") as a
/// path on this computer: the boot volume's paths are absolute, other
/// volumes live under /Volumes on a Mac, and on Windows the volume is the
/// drive ("C:").
pub fn traktor_path(volume: &str, dir: &str, file: &str, exists: &dyn Fn(&str) -> bool) -> String {
    let rest = format!("{}{}", dir.replace("/:", "/"), file);
    let v = volume.as_bytes();
    if v.len() == 2 && v[0].is_ascii_alphabetic() && v[1] == b':' {
        return format!("{volume}{}", rest.replace('/', "\\"));
    }
    let mounted = format!("/Volumes/{volume}{rest}");
    if !exists(&rest) && exists(&mounted) {
        mounted
    } else {
        rest
    }
}

pub fn parse_traktor(bytes: &[u8], exists: &dyn Fn(&str) -> bool) -> Result<Imported, String> {
    let mut r = Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut out = Imported::default();
    let mut seen_root = false;
    let mut in_collection = false;
    let mut entry: Option<Track> = None;
    let mut bpm: Option<f64> = None;
    let mut grid_at: Vec<f64> = Vec::new();
    // Primary keys ("Macintosh HD/:Users/:me/:a.mp3") to paths.
    let mut by_key: HashMap<String, String> = HashMap::new();
    let mut nodes: Vec<(bool, String)> = Vec::new();
    let mut list: Option<List> = None;
    loop {
        buf.clear();
        let ev = r.read_event_into(&mut buf).map_err(|e| xml_error("NML Traktor", e))?;
        let start = match &ev {
            Event::Start(e) | Event::Empty(e) => Some((e, matches!(ev, Event::Empty(_)))),
            _ => None,
        };
        if let Some((e, empty)) = start {
            let a = attrs(e);
            match e.name().as_ref() {
                "NML" => seen_root = true,
                "COLLECTION" => in_collection = !empty,
                "ENTRY" if in_collection => {
                    entry = Some(Track::default());
                    bpm = None;
                    grid_at.clear();
                }
                "LOCATION" => {
                    if let Some(t) = entry.as_mut() {
                        let (vol, dir, file) = (a.get("VOLUME").map_or("", |s| s), a.get("DIR").map_or("", |s| s), a.get("FILE").map_or("", |s| s));
                        t.path = traktor_path(vol, dir, file, exists);
                        by_key.insert(format!("{vol}{dir}{file}"), t.path.clone());
                    }
                }
                "INFO" => {
                    if let Some(t) = entry.as_mut() {
                        t.rating = num(&a, "RANKING").map(|v| stars(v, 255.0)).unwrap_or(0);
                        t.comment = a.get("COMMENT").map(|c| c.trim().to_string()).unwrap_or_default();
                    }
                }
                "TEMPO" if entry.is_some() => bpm = num(&a, "BPM"),
                "CUE_V2" => {
                    let Some(t) = entry.as_mut() else { continue };
                    let Some(start) = num(&a, "START").map(|ms| ms / 1000.0) else { continue };
                    let len = num(&a, "LEN").unwrap_or(0.0) / 1000.0;
                    let hot = num(&a, "HOTCUE").unwrap_or(-1.0);
                    match num(&a, "TYPE").unwrap_or(0.0) as i64 {
                        4 => grid_at.push(start),
                        5 if len > 0.0 => t.points.loops.push((start, start + len)),
                        0 | 3 if hot >= 0.0 => {
                            t.points.hot.push((hot as usize, start));
                            // ("n.n." is Traktor's name for a cue not named.)
                            let name = a.get("NAME").map(|n| n.trim()).filter(|n| !n.is_empty() && *n != "n.n.");
                            if let Some(name) = name {
                                t.points.labels.push((hot as usize, Label { name: name.to_string(), color: None }));
                            }
                        }
                        0 | 3 => {
                            t.points.cue.get_or_insert(start);
                        }
                        _ => {}
                    }
                }
                "NODE" => {
                    let is_list = a.get("TYPE").map(String::as_str) == Some("PLAYLIST");
                    let name = a.get("NAME").cloned().unwrap_or_default();
                    if is_list {
                        let folders: Vec<&str> = nodes.iter().filter(|(l, n)| !l && n != "$ROOT").map(|(_, n)| n.as_str()).collect();
                        let full = folders.into_iter().chain([name.as_str()]).collect::<Vec<_>>().join(" / ");
                        list = Some(List { name: full, paths: Vec::new() });
                        if empty {
                            out.lists.extend(list.take());
                        }
                    }
                    if !empty {
                        nodes.push((is_list, name));
                    }
                }
                "PRIMARYKEY" => {
                    if let (Some(l), Some(key)) = (list.as_mut(), a.get("KEY")) {
                        let path = by_key.get(key).cloned().unwrap_or_else(|| match key.split_once("/:") {
                            Some((vol, rest)) => traktor_path(vol, &format!("/:{rest}"), "", exists),
                            None => key.clone(),
                        });
                        l.paths.push(path);
                    }
                }
                _ => {}
            }
        }
        match &ev {
            Event::End(e) => match e.name().as_ref() {
                "COLLECTION" => in_collection = false,
                "ENTRY" if in_collection => {
                    if let Some(mut t) = entry.take() {
                        // Grid markers all at the track's tempo, each on a downbeat.
                        if let Some(b) = bpm {
                            t.points.tempo = grid_at.iter().map(|&at| (at, b, 1.0)).collect();
                        }
                        if !t.path.is_empty() {
                            out.tracks.push(t);
                        }
                    }
                }
                "NODE" => {
                    if let Some((true, _)) = nodes.pop() {
                        out.lists.extend(list.take());
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if !seen_root {
        return Err("Не похоже на коллекцию Traktor (.nml)".into());
    }
    Ok(out)
}

/// The track paths in a Serato crate, as stored (relative to the drive).
pub fn parse_crate(b: &[u8]) -> Vec<String> {
    fn fields(b: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
        let mut i = 0;
        std::iter::from_fn(move || {
            if i + 8 > b.len() {
                return None;
            }
            let tag = &b[i..i + 4];
            let len = u32::from_be_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
            let end = (i + 8).saturating_add(len).min(b.len());
            let data = &b[i + 8..end];
            i = end;
            Some((tag, data))
        })
    }
    fields(b)
        .filter(|(tag, _)| *tag == b"otrk")
        .flat_map(|(_, data)| fields(data).filter(|(t, _)| *t == b"ptrk").map(|(_, d)| d.to_vec()).collect::<Vec<_>>())
        .map(|d| String::from_utf16_lossy(&d.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect::<Vec<_>>()))
        .collect()
}

/// Where a crate's relative paths start: the drive the crate is on.
pub fn serato_root(crate_path: &Path) -> PathBuf {
    let s = crate_path.to_string_lossy();
    if let Some(rest) = s.strip_prefix("/Volumes/") {
        if let Some((vol, _)) = rest.split_once('/') {
            return PathBuf::from(format!("/Volumes/{vol}"));
        }
    }
    match crate_path.components().next() {
        Some(std::path::Component::Prefix(p)) => PathBuf::from(format!("{}\\", p.as_os_str().to_string_lossy())),
        _ => PathBuf::from("/"),
    }
}

/// Serato crates: a .crate file, or a folder of them (Subcrates).
fn parse_serato(path: &Path, exists: &dyn Fn(&str) -> bool) -> Result<Imported, String> {
    let files: Vec<PathBuf> = if path.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("crate")))
            .collect();
        v.sort();
        v
    } else {
        vec![path.to_path_buf()]
    };
    if files.is_empty() {
        return Err("В папке нет файлов .crate".into());
    }
    let mut out = Imported::default();
    for f in files {
        let bytes = std::fs::read(&f).map_err(|e| e.to_string())?;
        let root = serato_root(&f);
        let name = f.file_stem().map(|s| s.to_string_lossy().replace("%%", " / ")).unwrap_or_default();
        let paths = parse_crate(&bytes)
            .into_iter()
            .map(|rel| {
                let rel = if cfg!(windows) { rel.replace('/', "\\") } else { rel };
                let on_drive = root.join(&rel).to_string_lossy().into_owned();
                let absolute = format!("/{}", rel.trim_start_matches('/'));
                if !exists(&on_drive) && exists(&absolute) { absolute } else { on_drive }
            })
            .collect();
        out.lists.push(List { name, paths });
    }
    Ok(out)
}

/// A Serato track's points as an import's. Its first grid marker opens a
/// bar.
pub fn serato_track(path: String, s: &Serato) -> Track {
    let mut loops: Vec<_> = s.loops.iter().collect();
    loops.sort_by_key(|l| l.index);
    let points = Points {
        cue: None,
        hot: s.cues.iter().map(|c| (c.index, c.secs)).collect(),
        labels: s.cues.iter().map(|c| (c.index, Label { name: c.name.clone(), color: Some(format!("#{:02x}{:02x}{:02x}", c.color[0], c.color[1], c.color[2])) })).collect(),
        loops: loops.iter().map(|l| (l.start, l.end)).collect(),
        tempo: s.tempo_markers().into_iter().map(|(t, bpm)| (t, bpm, 1.0)).collect(),
    };
    Track { path, color: s.color.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}")), points, ..Track::default() }
}

/// What Serato keeps in the tags of the crates' files (those on this
/// computer), a few files at a time.
fn serato_tracks(lists: &[List]) -> Vec<Track> {
    let mut seen = HashSet::new();
    let paths: Vec<&String> = lists.iter().flat_map(|l| &l.paths).filter(|p| seen.insert(p.as_str())).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let chunk = paths.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter().filter_map(|p| dj_engine::serato::read(Path::new(p)).map(|s| serato_track((*p).clone(), &s))).collect::<Vec<_>>()
                })
            })
            .collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
    })
}

/// A file name as a key that does not depend on its Unicode form (Music
/// and Finder may write "й" as one character or as "и" plus a mark) or, on
/// Windows, on letter case.
pub fn path_key(p: &str) -> String {
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(p).into_owned();
    if cfg!(windows) {
        nfc.to_lowercase()
    } else {
        nfc
    }
}

/// Use the library's own spelling of files it already has.
pub fn match_known(im: &mut Imported, known: &[String]) {
    let by_key: HashMap<String, &String> = known.iter().map(|p| (path_key(p), p)).collect();
    let fix = |p: &mut String| {
        if let Some(k) = by_key.get(&path_key(p)) {
            if *k != p {
                p.clone_from(k);
            }
        }
    };
    im.tracks.iter_mut().for_each(|t| fix(&mut t.path));
    im.lists.iter_mut().flat_map(|l| l.paths.iter_mut()).for_each(fix);
}

fn parse(source: Source, path: &Path) -> Result<Imported, String> {
    let exists = |p: &str| Path::new(p).is_file();
    if source == Source::Serato {
        return parse_serato(path, &exists);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Не удалось открыть {}: {e}", path.display()))?;
    match source {
        Source::Itunes => parse_itunes(&bytes),
        Source::Rekordbox => parse_rekordbox(&bytes),
        Source::Traktor => parse_traktor(&bytes, &exists),
        Source::Serato => unreachable!(),
    }
}

// ------------------------------------------------------------ commands --

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub source: Source,
    pub path: String,
}

/// Libraries of other apps found in their usual places.
#[tauri::command]
pub fn import_sources(app: AppHandle) -> Vec<Found> {
    let p = app.path();
    let music = p.audio_dir().ok();
    let docs = p.document_dir().ok();
    let mut out = Vec::new();
    if let Some(m) = &music {
        let itunes = ["iTunes/iTunes Music Library.xml", "iTunes/iTunes Library.xml", "Music/Library.xml", "Library.xml"];
        if let Some(f) = itunes.iter().map(|f| m.join(f)).find(|f| f.is_file()) {
            out.push(Found { source: Source::Itunes, path: f.to_string_lossy().into_owned() });
        }
        let serato = m.join("_Serato_").join("Subcrates");
        if serato.is_dir() {
            out.push(Found { source: Source::Serato, path: serato.to_string_lossy().into_owned() });
        }
    }
    if let Some(d) = &docs {
        // The newest Traktor version's collection.
        let ni = d.join("Native Instruments");
        let newest = std::fs::read_dir(&ni)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path().join("collection.nml"))
            .filter(|f| f.is_file())
            .max_by_key(|f| f.metadata().and_then(|m| m.modified()).ok());
        if let Some(f) = newest {
            out.push(Found { source: Source::Traktor, path: f.to_string_lossy().into_owned() });
        }
    }
    out
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub tracks: usize,
    pub lists: usize,
    /// Files (of the collection and the playlists) on this computer.
    pub found: usize,
    pub missing: usize,
}

/// What an import would bring, before doing it.
#[tauri::command]
pub async fn import_preview(source: Source, path: String) -> CmdResult<Preview> {
    tauri::async_runtime::spawn_blocking(move || {
        let im = parse(source, Path::new(&path))?;
        let files: HashSet<&str> =
            im.tracks.iter().map(|t| t.path.as_str()).chain(im.lists.iter().flat_map(|l| l.paths.iter().map(String::as_str))).collect();
        let found = files.iter().filter(|p| Path::new(p).is_file()).count();
        Ok(Preview { tracks: im.tracks.len(), lists: im.lists.len(), found, missing: files.len() - found })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub lists: usize,
    /// Files added to the library.
    pub added: usize,
    /// Files of the source that are not on this computer.
    pub missing: usize,
    /// Tracks that got ratings, comments or colours.
    pub tagged: usize,
    /// Tracks that got cue points or a grid.
    pub points: usize,
}

/// Import from another app. `whole`: add its whole collection to the
/// library, not only the files of its playlists.
#[tauri::command]
pub async fn import_library(app: AppHandle, source: Source, path: String, whole: bool) -> CmdResult<Report> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut im = parse(source, Path::new(&path))?;
        if source == Source::Serato {
            im.tracks = serato_tracks(&im.lists);
        }
        let st = app.state::<AppState>();
        Ok(apply(&app, &st, source, im, whole))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn apply(app: &AppHandle, st: &AppState, source: Source, im: Imported, whole: bool) -> Report {
    let (report, lists) = merge(&st.db, &st.paths.data, &st.paths.cache, source, im, whole);
    for id in lists {
        let _ = app.emit("list-items-changed", id);
    }
    let _ = app.emit("lists-changed", st.db.lists());
    // (the window reloads the whole library, with the new ratings and BPMs)
    let _ = app.emit("library-changed", ());
    report
}

/// Bring an import into the library; returns the report and the lists it
/// filled.
fn merge(db: &Db, data: &Path, cache: &Path, source: Source, mut im: Imported, whole: bool) -> (Report, Vec<i64>) {
    let mut report = Report::default();
    let mut touched = Vec::new();
    match_known(&mut im, &db.paths());
    let on_disk = |p: &str| Path::new(p).is_file();
    let mut wanted: Vec<String> = im.lists.iter().flat_map(|l| l.paths.iter().cloned()).collect();
    if whole {
        wanted.extend(im.tracks.iter().map(|t| t.path.clone()));
    }
    let mut seen = HashSet::new();
    wanted.retain(|p| seen.insert(p.clone()));
    let (present, missing): (Vec<String>, Vec<String>) = wanted.into_iter().partition(|p| on_disk(p));
    report.missing = missing.len();
    let new: Vec<PathBuf> = db.unknown(&present).into_iter().map(PathBuf::from).collect();
    report.added = new.len();
    if !new.is_empty() {
        db.import(&library::Library { folders: Vec::new(), tracks: library::read_tracks(&new, "", cache, data) });
    }

    for l in &im.lists {
        let name = format!("{} · {}", source.label(), l.name);
        let paths: Vec<String> = l.paths.iter().filter(|p| on_disk(p)).cloned().collect();
        let id = match db.playlist_named(&name) {
            Some(id) => {
                db.list_clear(id);
                Some(id)
            }
            None => db.create_list(&name),
        };
        if let Some(id) = id {
            db.list_add(id, &paths);
            touched.push(id);
            report.lists += 1;
        }
    }

    for t in &im.tracks {
        let Some(mut ours) = db.track(&t.path) else { continue };
        let mut changed = false;
        if ours.rating == 0 && t.rating > 0 {
            ours.rating = t.rating;
            changed = true;
        }
        if ours.comment.is_empty() && !t.comment.is_empty() {
            ours.comment = t.comment.clone();
            changed = true;
        }
        if ours.color.is_none() && t.color.is_some() {
            ours.color = t.color.clone();
            changed = true;
        }
        let p = Path::new(&t.path);
        // Points only for tracks without any of their own.
        if !t.points.is_empty() && cues::load(data, p).is_none() && cues::load_grid(data, p).is_none() {
            let mut poi = Poi { cue: t.points.cue, hot_cues: vec![None; dj_engine::HOT_CUES], saved_loops: vec![None; dj_engine::SAVED_LOOPS], ..Poi::default() };
            for &(i, at) in &t.points.hot {
                if let Some(slot) = poi.hot_cues.get_mut(i) {
                    *slot = Some(at);
                }
            }
            poi.hot_labels = vec![Label::default(); dj_engine::HOT_CUES];
            for (i, l) in &t.points.labels {
                if let Some(slot) = poi.hot_labels.get_mut(*i) {
                    *slot = l.clone();
                }
            }
            for (slot, &(a, b)) in poi.saved_loops.iter_mut().zip(&t.points.loops) {
                *slot = Some([a, b]);
            }
            cues::save_poi(data, p, &poi.cleaned(ours.duration));
            if let Some(g) = t.points.grid().filter(|g| cues::valid_grid(*g)) {
                cues::save_grid(data, p, Some(g));
                ours.bpm = Some(g.bpm);
                changed = true;
            }
            report.points += 1;
        }
        if changed && db.update_track(&ours).is_some() {
            report.tagged += 1;
        }
    }
    (report, touched)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of silence as a 16-bit mono WAV.
    fn wav(path: &Path) {
        let rate: u32 = 8000;
        let data = rate * 2;
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend((36 + data).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend((rate * 2).to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(data.to_le_bytes());
        b.resize(b.len() + data as usize, 0);
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn an_import_fills_gaps_and_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("djmode-import-{}", std::process::id()));
        let (data, cache) = (dir.join("data"), dir.join("cache"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let s = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let (a, b, gone) = (s("a.wav"), s("b.wav"), s("gone.wav"));
        wav(Path::new(&a));
        wav(Path::new(&b));

        let db = crate::db::tests::memory();
        db.import(&library::Library { folders: Vec::new(), tracks: vec![crate::db::tests::track(&a, "")] });
        let mut mine = db.track(&a).unwrap();
        mine.rating = 3;
        mine.comment = "mine".into();
        db.update_track(&mine);

        let named = Label { name: "Drop".into(), color: Some("#28e214".into()) };
        let points = Points {
            hot: vec![(0, 0.5), (12, 0.2)],
            labels: vec![(0, named.clone()), (5, Label { name: "no cue".into(), color: None })],
            tempo: vec![(0.1, 124.0, 1.0)],
            ..Points::default()
        };
        let im = || Imported {
            tracks: vec![
                Track { path: a.clone(), rating: 5, comment: "theirs".into(), color: Some("#ff0000".into()), points: points.clone() },
                Track { path: b.clone(), rating: 4, points: Points { cue: Some(0.25), ..Points::default() }, ..Track::default() },
                Track { path: gone.clone(), rating: 2, ..Track::default() },
            ],
            lists: vec![List { name: "Sets / Friday".into(), paths: vec![b.clone(), a.clone(), gone.clone()] }],
        };
        let (r, lists) = merge(&db, &data, &cache, Source::Rekordbox, im(), false);
        assert_eq!((r.lists, r.added, r.missing, r.tagged, r.points), (1, 1, 1, 2, 2));
        let id = db.playlist_named("Rekordbox · Sets / Friday").unwrap();
        assert_eq!(lists, [id]);
        assert_eq!(db.list_paths(id), [b.clone(), a.clone()], "in order, without the missing file");

        let ta = db.track(&a).unwrap();
        assert_eq!((ta.rating, ta.comment.as_str(), ta.color.as_deref(), ta.bpm), (3, "mine", Some("#ff0000"), Some(124.0)));
        let tb = db.track(&b).unwrap();
        assert_eq!(tb.rating, 4);
        let pa = cues::load_poi(&data, Path::new(&a));
        assert_eq!(pa.hot_cues[0], Some(0.5));
        assert!(pa.hot_cues.iter().skip(1).all(Option::is_none), "a slot past the last pad is dropped");
        assert_eq!(pa.hot_labels[0], named);
        assert!(pa.hot_labels[5].is_empty(), "a label without its cue is dropped");
        assert_eq!(cues::load_grid(&data, Path::new(&a)).map(|g| g.bpm), Some(124.0));
        assert_eq!(cues::load_poi(&data, Path::new(&b)).cue, Some(0.25));

        // Again, after the DJ moved a point: the list is refilled, nothing
        // of the DJ's is replaced.
        let mut moved = cues::load_poi(&data, Path::new(&a));
        moved.hot_cues[0] = Some(0.75);
        cues::save_poi(&data, Path::new(&a), &moved);
        let (r, _) = merge(&db, &data, &cache, Source::Rekordbox, im(), true);
        assert_eq!((r.lists, r.added, r.tagged, r.points), (1, 0, 0, 0));
        assert_eq!(db.lists().iter().filter(|l| l.name.starts_with("Rekordbox")).count(), 1);
        assert_eq!(db.list_paths(id).len(), 2);
        assert_eq!(cues::load_poi(&data, Path::new(&a)).hot_cues[0], Some(0.75));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn file_urls_become_paths() {
        assert_eq!(url_path("file://localhost/Users/me/Music/A%20B%20%D0%B4.mp3").as_deref(), Some("/Users/me/Music/A B д.mp3"));
        assert_eq!(url_path("file:///Users/me/x.flac").as_deref(), Some("/Users/me/x.flac"));
        assert_eq!(url_path("file://localhost/C:/Music/x%23y.mp3").as_deref(), Some("C:\\Music\\x#y.mp3"));
        assert_eq!(url_path("http://example.com/x.mp3"), None);
    }

    #[test]
    fn files_match_whatever_their_unicode_form() {
        let nfd = "/Music/Bjo\u{308}rk – Joga.mp3".to_string();
        let nfc = "/Music/Bj\u{f6}rk – Joga.mp3".to_string();
        let mut im = Imported {
            tracks: vec![Track { path: nfd.clone(), ..Track::default() }],
            lists: vec![List { name: "L".into(), paths: vec![nfd.clone(), "/Music/new.mp3".into()] }],
        };
        match_known(&mut im, std::slice::from_ref(&nfc));
        assert_eq!(im.tracks[0].path, nfc);
        assert_eq!(im.lists[0].paths, [nfc.clone(), "/Music/new.mp3".to_string()]);
    }

    #[test]
    fn itunes_library() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>Tracks</key><dict>
    <key>10</key><dict><key>Track ID</key><integer>10</integer><key>Name</key><string>One</string>
      <key>Location</key><string>file:///Users/me/Music/One.mp3</string><key>Rating</key><integer>80</integer>
      <key>Comments</key><string> peak </string></dict>
    <key>11</key><dict><key>Track ID</key><integer>11</integer>
      <key>Location</key><string>file:///Users/me/Music/Two.m4a</string><key>Rating</key><integer>60</integer>
      <key>Rating Computed</key><true/></dict>
    <key>12</key><dict><key>Track ID</key><integer>12</integer><key>Name</key><string>Stream, no file</string></dict>
  </dict>
  <key>Playlists</key><array>
    <dict><key>Name</key><string>Library</string><key>Master</key><true/>
      <key>Playlist Items</key><array><dict><key>Track ID</key><integer>10</integer></dict></array></dict>
    <dict><key>Name</key><string>Music</string><key>Distinguished Kind</key><integer>4</integer></dict>
    <dict><key>Name</key><string>Sets</string><key>Folder</key><true/><key>Playlist Persistent ID</key><string>F1</string></dict>
    <dict><key>Name</key><string>Warm-up</string><key>Playlist Persistent ID</key><string>P1</string>
      <key>Parent Persistent ID</key><string>F1</string>
      <key>Playlist Items</key><array><dict><key>Track ID</key><integer>11</integer></dict>
        <dict><key>Track ID</key><integer>10</integer></dict><dict><key>Track ID</key><integer>99</integer></dict></array></dict>
  </array>
</dict></plist>"#;
        let im = parse_itunes(xml.as_bytes()).unwrap();
        assert_eq!(im.tracks.len(), 2, "a track without a file is left out");
        assert_eq!((im.tracks[0].rating, im.tracks[0].comment.as_str()), (4, "peak"));
        assert_eq!(im.tracks[1].rating, 0, "an album's rating is not the track's");
        assert_eq!(im.lists, [List { name: "Sets / Warm-up".into(), paths: vec!["/Users/me/Music/Two.m4a".into(), "/Users/me/Music/One.mp3".into()] }]);
        assert!(parse_itunes(b"<html></html>").is_err());
    }

    #[test]
    fn tempo_markers_make_a_grid() {
        // One marker on the 3rd beat of a bar: beat 0 is two beats earlier.
        let g = grid_from_markers(&[(1.0, 120.0, 3.0)]).unwrap();
        assert_eq!(g, Beatgrid::new(120.0, 0.0));
        // Markers on every beat of a drummer slowing from 120 to 110 BPM.
        let mut markers = Vec::new();
        let mut t = 0.5;
        for i in 0..400 {
            let bpm = 120.0 - 10.0 * i as f64 / 400.0;
            markers.push((t, bpm, (i % 4 + 1) as f64));
            t += 60.0 / bpm;
        }
        let g = grid_from_markers(&markers).unwrap();
        let n = g.anchors.as_slice().len();
        assert!(g.is_floating() && n <= dj_engine::track::MAX_ANCHORS, "{n} anchors");
        let worst = markers.iter().enumerate().map(|(i, m)| (g.time_of(i as f64) - m.0).abs()).fold(0.0, f64::max);
        assert!(worst < 0.005, "every beat within a few ms: {worst} ({n} anchors)");
        // Markers that all keep one tempo: a constant grid.
        let steady: Vec<_> = (0..8).map(|i| (0.25 + i as f64 * 2.0, 120.0, 1.0)).collect();
        assert_eq!(grid_from_markers(&steady), Some(Beatgrid::new(120.0, 0.25)));
    }

    #[test]
    fn rekordbox_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<DJ_PLAYLISTS Version="1.0.0">
  <COLLECTION Entries="2">
    <TRACK TrackID="1" Name="One" Location="file://localhost/Users/me/One.mp3" Rating="204" Comments="warm" Colour="0xFF007F">
      <TEMPO Inizio="0.120" Bpm="124.00" Metro="4/4" Battito="1"/>
      <TEMPO Inizio="60.120" Bpm="125.00" Metro="4/4" Battito="1"/>
      <POSITION_MARK Name="" Type="0" Start="0.120" Num="-1"/>
      <POSITION_MARK Name="Drop" Type="0" Start="64.5" Num="0" Red="40" Green="226" Blue="20"/>
      <POSITION_MARK Name="" Type="0" Start="96.5" Num="3"/>
      <POSITION_MARK Name="" Type="4" Start="32.0" End="34.0" Num="-1"/>
    </TRACK>
    <TRACK TrackID="2" Name="Two" Location="file://localhost/Users/me/Two%20Two.wav"/>
  </COLLECTION>
  <PLAYLISTS>
    <NODE Type="0" Name="ROOT" Count="2">
      <NODE Type="0" Name="Sets" Count="1">
        <NODE Name="Friday" Type="1" KeyType="0" Entries="2">
          <TRACK Key="2"/><TRACK Key="1"/>
        </NODE>
      </NODE>
      <NODE Name="By file" Type="1" KeyType="1" Entries="1">
        <TRACK Key="file://localhost/Users/me/Two%20Two.wav"/>
      </NODE>
      <NODE Name="Empty" Type="1" KeyType="0" Entries="0"/>
    </NODE>
  </PLAYLISTS>
</DJ_PLAYLISTS>"#;
        let im = parse_rekordbox(xml.as_bytes()).unwrap();
        assert_eq!(im.tracks.len(), 2);
        let t = &im.tracks[0];
        assert_eq!((t.rating, t.comment.as_str(), t.color.as_deref()), (4, "warm", Some("#ff007f")));
        // Two tempo markers: a floating grid, 124 BPM for the first minute.
        let g = t.points.grid().unwrap();
        assert!(g.is_floating() && (g.first_beat - 0.12).abs() < 1e-9);
        assert!((g.bpm_at(30.0) - 124.0).abs() < 1e-9 && (g.bpm_at(90.0) - 125.0).abs() < 1e-9);
        assert!((g.time_of(124.0) - 60.12).abs() < 1e-9, "the second marker is beat 124");
        assert_eq!(t.points.cue, Some(0.12));
        assert_eq!(t.points.hot, [(0, 64.5), (3, 96.5)]);
        assert_eq!(t.points.labels, [(0, Label { name: "Drop".into(), color: Some("#28e214".into()) })], "unnamed and uncoloured: no label");
        assert_eq!(t.points.loops, [(32.0, 34.0)]);
        assert_eq!(im.tracks[1].path, "/Users/me/Two Two.wav");
        let names: Vec<_> = im.lists.iter().map(|l| (l.name.as_str(), l.paths.len())).collect();
        assert_eq!(names, [("Sets / Friday", 2), ("By file", 1), ("Empty", 0)]);
        assert_eq!(im.lists[0].paths[0], "/Users/me/Two Two.wav");
        assert!(parse_rekordbox(b"<NML/>").is_err());
    }

    #[test]
    fn traktor_nml() {
        let nml = r#"<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
<NML VERSION="19"><HEAD COMPANY="www.native-instruments.com" PROGRAM="Traktor"></HEAD>
<COLLECTION ENTRIES="2">
<ENTRY TITLE="One" ARTIST="A">
  <LOCATION DIR="/:Users/:me/:Music/:" FILE="One.mp3" VOLUME="Macintosh HD" VOLUMEID="x"></LOCATION>
  <INFO RANKING="153" COMMENT="dub"></INFO>
  <TEMPO BPM="128.000000" BPM_QUALITY="100"></TEMPO>
  <CUE_V2 NAME="AutoGrid" DISPL_ORDER="0" TYPE="4" START="250.5" LEN="0" REPEATS="-1" HOTCUE="0"></CUE_V2>
  <CUE_V2 NAME="n.n." TYPE="0" START="30000" LEN="0" HOTCUE="1"></CUE_V2>
  <CUE_V2 NAME="Break" TYPE="0" START="45000" LEN="0" HOTCUE="4"></CUE_V2>
  <CUE_V2 NAME="Load" TYPE="3" START="1000" LEN="0" HOTCUE="-1"></CUE_V2>
  <CUE_V2 NAME="Loop" TYPE="5" START="60000" LEN="1875" HOTCUE="2"></CUE_V2>
</ENTRY>
<ENTRY TITLE="Ext"><LOCATION DIR="/:Sets/:" FILE="Ext.flac" VOLUME="USB"></LOCATION></ENTRY>
</COLLECTION>
<PLAYLISTS><NODE TYPE="FOLDER" NAME="$ROOT"><SUBNODES COUNT="1">
  <NODE TYPE="FOLDER" NAME="Gigs"><SUBNODES COUNT="1">
    <NODE TYPE="PLAYLIST" NAME="Club"><PLAYLIST ENTRIES="2" TYPE="LIST">
      <ENTRY><PRIMARYKEY TYPE="TRACK" KEY="USB/:Sets/:Ext.flac"></PRIMARYKEY></ENTRY>
      <ENTRY><PRIMARYKEY TYPE="TRACK" KEY="Macintosh HD/:Users/:me/:Music/:One.mp3"></PRIMARYKEY></ENTRY>
    </PLAYLIST></NODE>
  </SUBNODES></NODE>
</SUBNODES></NODE></PLAYLISTS>
</NML>"#;
        // Only the USB stick's file exists under /Volumes.
        let exists = |p: &str| p == "/Volumes/USB/Sets/Ext.flac";
        let im = parse_traktor(nml.as_bytes(), &exists).unwrap();
        assert_eq!(im.tracks.len(), 2);
        let t = &im.tracks[0];
        assert_eq!(t.path, "/Users/me/Music/One.mp3");
        assert_eq!((t.rating, t.comment.as_str()), (3, "dub"));
        assert_eq!(t.points.grid(), Some(dj_engine::Beatgrid::new(128.0, 0.2505)));
        assert_eq!(t.points.hot, [(1, 30.0), (4, 45.0)]);
        assert_eq!(t.points.labels, [(4, Label { name: "Break".into(), color: None })], "n.n. is no name");
        assert_eq!(t.points.cue, Some(1.0));
        assert_eq!(t.points.loops, [(60.0, 61.875)]);
        assert_eq!(im.tracks[1].path, "/Volumes/USB/Sets/Ext.flac");
        assert_eq!(im.lists, [List { name: "Gigs / Club".into(), paths: vec!["/Volumes/USB/Sets/Ext.flac".into(), "/Users/me/Music/One.mp3".into()] }]);
        assert_eq!(traktor_path("C:", "/:Music/:", "x.mp3", &|_| false), "C:\\Music\\x.mp3");
    }

    #[test]
    fn serato_crates() {
        fn field(tag: &[u8], data: &[u8]) -> Vec<u8> {
            let mut v = tag.to_vec();
            v.extend((data.len() as u32).to_be_bytes());
            v.extend(data);
            v
        }
        let utf16 = |s: &str| s.encode_utf16().flat_map(|c| c.to_be_bytes()).collect::<Vec<u8>>();
        let mut b = field(b"vrsn", &utf16("1.0/Serato ScratchLive Crate"));
        b.extend(field(b"osrt", &field(b"tvcn", &utf16("song"))));
        for p in ["Users/me/Music/One.mp3", "Users/me/Music/Тест.flac"] {
            b.extend(field(b"otrk", &field(b"ptrk", &utf16(p))));
        }
        assert_eq!(parse_crate(&b), ["Users/me/Music/One.mp3", "Users/me/Music/Тест.flac"]);
        // A cut-off file gives what can be read.
        assert_eq!(parse_crate(&b[..b.len() - 3]).len(), 2);
        assert!(parse_crate(b"junk").is_empty());

        assert_eq!(serato_root(Path::new("/Volumes/USB/_Serato_/Subcrates/a.crate")), PathBuf::from("/Volumes/USB"));
        assert_eq!(serato_root(Path::new("/Users/me/Music/_Serato_/Subcrates/a.crate")), PathBuf::from("/"));
        #[cfg(windows)]
        assert_eq!(serato_root(Path::new(r"D:\_Serato_\Subcrates\a.crate")), PathBuf::from(r"D:\"));

        let dir = std::env::temp_dir().join(format!("djmode-serato-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Sets%%Friday.crate"), &b).unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let im = parse_serato(&dir, &|_| false).unwrap();
        // The paths start at the drive the crate is on: / here, C:\ on Windows.
        let on_drive = serato_root(&dir.join("x.crate")).join(["Users", "me", "Music", "One.mp3"].iter().collect::<PathBuf>());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(im.lists.len(), 1);
        assert_eq!(im.lists[0].name, "Sets / Friday");
        assert_eq!(Path::new(&im.lists[0].paths[0]), on_drive);
        #[cfg(not(windows))]
        assert_eq!(im.lists[0].paths[0], "/Users/me/Music/One.mp3");
    }

    #[test]
    fn serato_points_come_over() {
        use dj_engine::serato::{Cue, Loop};
        let s = Serato {
            cues: vec![
                Cue { index: 2, secs: 61.25, color: [0, 0xcc, 0], name: String::new() },
                Cue { index: 0, secs: 1.5, color: [0xcc, 0, 0], name: "Drop".into() },
            ],
            loops: vec![
                Loop { index: 3, start: 90.0, end: 92.0, name: String::new(), locked: false },
                Loop { index: 1, start: 8.0, end: 12.0, name: String::new(), locked: true },
            ],
            color: Some([0xcc, 0x00, 0x88]),
            grid: vec![(0.5, 64), (32.5, 0)],
            grid_bpm: Some(126.0),
        };
        let t = serato_track("/m/a.mp3".into(), &s);
        assert_eq!(t.color.as_deref(), Some("#cc0088"));
        assert_eq!(t.points.hot, [(2, 61.25), (0, 1.5)]);
        let label = |name: &str, color: &str| Label { name: name.into(), color: Some(color.into()) };
        assert_eq!(t.points.labels, [(2, label("", "#00cc00")), (0, label("Drop", "#cc0000"))]);
        assert_eq!(t.points.loops, [(8.0, 12.0), (90.0, 92.0)], "in the order of their pads");
        let g = t.points.grid().unwrap();
        // 120 BPM from the first marker, a bar there, 126 from the second.
        assert!((g.time_of(0.0) - 0.5).abs() < 1e-9 && (g.time_of(64.0) - 32.5).abs() < 1e-6);
        assert!((g.time_of(72.0) - (32.5 + 8.0 * 60.0 / 126.0)).abs() < 1e-6);
        assert_eq!(g.bpm, 126.0);

        // Only a grid: one marker, a constant grid.
        let s = Serato { grid: vec![(0.2, 0)], grid_bpm: Some(128.0), ..Serato::default() };
        let t = serato_track("/m/b.mp3".into(), &s);
        assert_eq!(t.points.grid(), Some(Beatgrid::new(128.0, 0.2)));
        assert_eq!(t.color, None);
    }

    /// Serato's grid in a WAV's tags: the file, then an "id3 " chunk with
    /// a GEOB frame (ID3v2.3).
    fn wav_with_serato_grid(path: &Path, bpm: f32, first: f32) {
        wav(path);
        let mut grid = vec![1, 0];
        grid.extend(1u32.to_be_bytes());
        grid.extend(first.to_be_bytes());
        grid.extend(bpm.to_be_bytes());
        grid.push(0);
        let mut geob = vec![0];
        geob.extend(b"application/octet-stream\0\0Serato BeatGrid\0");
        geob.extend(grid);
        let mut frame = b"GEOB".to_vec();
        frame.extend((geob.len() as u32).to_be_bytes());
        frame.extend([0, 0]);
        frame.extend(geob);
        let n = frame.len() as u32;
        let mut tag = b"ID3\x03\0\0".to_vec();
        tag.extend([(n >> 21) & 127, (n >> 14) & 127, (n >> 7) & 127, n & 127].map(|b| b as u8));
        tag.extend(frame);
        let mut b = std::fs::read(path).unwrap();
        b.extend(b"id3 ");
        b.extend((tag.len() as u32).to_le_bytes());
        b.extend(&tag);
        if tag.len() % 2 == 1 {
            b.push(0);
        }
        let riff = (b.len() - 8) as u32;
        b[4..8].copy_from_slice(&riff.to_le_bytes());
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn serato_points_are_read_from_the_files() {
        let dir = std::env::temp_dir().join(format!("djmode-serato-files-{}", std::process::id()));
        let (data, cache) = (dir.join("data"), dir.join("cache"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let s = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let (tagged, plain, gone) = (s("tagged.wav"), s("plain.wav"), s("gone.wav"));
        wav_with_serato_grid(Path::new(&tagged), 124.0, 0.25);
        wav(Path::new(&plain));
        let lists = vec![
            List { name: "A".into(), paths: vec![tagged.clone(), plain.clone(), gone.clone()] },
            List { name: "B".into(), paths: vec![tagged.clone()] },
        ];
        let tracks = serato_tracks(&lists);
        assert_eq!(tracks.len(), 1, "once, and only the file with Serato's tags");
        assert_eq!(tracks[0].path, tagged);

        let db = crate::db::tests::memory();
        let (r, _) = merge(&db, &data, &cache, Source::Serato, Imported { tracks, lists }, false);
        assert_eq!((r.lists, r.added, r.missing, r.points), (2, 2, 1, 1));
        assert_eq!(cues::load_grid(&data, Path::new(&tagged)), Some(Beatgrid::new(124.0, 0.25)));
        assert_eq!(db.track(&tagged).unwrap().bpm, Some(124.0));
        assert_eq!(cues::load_grid(&data, Path::new(&plain)), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
