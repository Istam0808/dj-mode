//! What the DJ sets on each track — cue, hot cues (with their names and
//! colours), saved loops, automix points, a corrected beat grid and key —
//! kept in the app data folder so it
//! survives restarts. Keyed by file path only, so editing a file's tags does not lose
//! it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dj_engine::{Beatgrid, CueSet, DeckSnapshot, Pin, HOT_CUES, SAVED_LOOPS};
use serde::{Deserialize, Serialize};

use crate::cache::fnv1a;

/// Cue points and the grid are saved from different threads into one file.
static FILES: Mutex<()> = Mutex::new(());

/// Tempo range a grid may be set to.
pub const BPM_RANGE: std::ops::RangeInclusive<f64> = 30.0..=300.0;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// The file, for people reading the folder.
    path: String,
    cue: Option<f64>,
    hot_cues: Vec<Option<f64>>,
    /// Their names and colours, by pad (the empty ones at the end left out).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hot_labels: Vec<Label>,
    saved_loops: Vec<Option<[f64; 2]>>,
    /// Beat grid set by hand: BPM and first beat (seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grid: Option<[f64; 2]>,
    /// Its anchors, for a floating grid: beat number and seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grid_anchors: Option<Vec<[f64; 2]>>,
    /// Key set by hand, as the DJ wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// Where Automix brings the track in and starts taking it out (seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mix_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mix_out: Option<f64>,
    /// The track cleaner's edits (the file itself is not changed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    edits: Vec<dj_engine::edit::Edit>,
}

impl Stored {
    fn empty(path: &Path) -> Self {
        Stored {
            path: path.to_string_lossy().into_owned(),
            cue: None,
            hot_cues: vec![None; HOT_CUES],
            hot_labels: Vec::new(),
            saved_loops: vec![None; SAVED_LOOPS],
            grid: None,
            grid_anchors: None,
            key: None,
            mix_in: None,
            mix_out: None,
            edits: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.grid.is_none()
            && self.key.is_none()
            && self.mix_in.is_none()
            && self.mix_out.is_none()
            && self.edits.is_empty()
            && self.cue.is_none()
            && self.hot_cues.iter().all(Option::is_none)
            && self.saved_loops.iter().all(Option::is_none)
    }
}

/// A hot cue's name, and its colour ("#rrggbb"; none: the pad's own).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Label {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Longest name kept, in characters.
pub const LABEL_CHARS: usize = 32;

/// The pads' own colours (`HOT_CUE_COLORS` of the window's `waveDraw.ts`).
pub const PAD_COLORS: [[u8; 3]; HOT_CUES] = [
    [0xff, 0x4d, 0x5e],
    [0xff, 0x9f, 0x2e],
    [0xff, 0xd2, 0x3d],
    [0x3e, 0xe0, 0x8f],
    [0x35, 0xc8, 0xff],
    [0x6f, 0x7b, 0xff],
    [0xb0, 0x6b, 0xff],
    [0xff, 0x5b, 0xd1],
];

/// "#rrggbb" as bytes.
pub fn rgb(color: &str) -> Option<[u8; 3]> {
    let hex = color.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// The colours a deck's hot cues are shown in, by pad.
pub fn colors(labels: &[Label]) -> [[u8; 3]; HOT_CUES] {
    std::array::from_fn(|i| labels.get(i).and_then(|l| rgb(l.color.as_deref()?)).unwrap_or(PAD_COLORS[i]))
}

impl Label {
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.color.is_none()
    }

    /// The name on one line, trimmed, at most [`LABEL_CHARS`]; the colour
    /// only as "#rrggbb" (lower case).
    pub fn cleaned(&self) -> Label {
        let name: String = self.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LABEL_CHARS).collect();
        let color = self.color.as_deref().map(str::trim).filter(|c| c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit()));
        Label { name: name.trim_end().to_string(), color: color.map(str::to_ascii_lowercase) }
    }
}

/// The labels of the hot cues that are set, one per pad.
fn labels_of(labels: &[Label], hot: &[Option<f64>]) -> Vec<Label> {
    (0..HOT_CUES).map(|i| labels.get(i).filter(|_| hot.get(i).is_some_and(Option::is_some)).map(Label::cleaned).unwrap_or_default()).collect()
}

/// As stored: without the empty ones at the end.
fn compact(mut labels: Vec<Label>) -> Vec<Label> {
    while labels.last().is_some_and(Label::is_empty) {
        labels.pop();
    }
    labels
}

/// Every point the DJ can place on a track, for the point editor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Poi {
    pub cue: Option<f64>,
    pub hot_cues: Vec<Option<f64>>,
    /// Names and colours of the hot cues, by pad.
    pub hot_labels: Vec<Label>,
    pub saved_loops: Vec<Option<[f64; 2]>>,
    pub mix_in: Option<f64>,
    pub mix_out: Option<f64>,
}

impl Poi {
    pub fn cue_set(&self) -> CueSet {
        let mut c = CueSet { cue: self.cue, ..CueSet::default() };
        for (slot, h) in c.hot_cues.iter_mut().zip(&self.hot_cues) {
            *slot = *h;
        }
        for (slot, l) in c.saved_loops.iter_mut().zip(&self.saved_loops) {
            *slot = l.map(|[a, b]| (a, b));
        }
        c
    }

    /// Drop what is not a time in the track (NaN, negative, past the end,
    /// loops that end before they start); keep the slot counts.
    pub fn cleaned(&self, duration: f64) -> Poi {
        let end = if duration > 0.0 { duration } else { f64::MAX };
        let ok = |t: &f64| t.is_finite() && *t >= 0.0 && *t <= end;
        let mut hot = self.hot_cues.iter().map(|h| h.filter(ok)).collect::<Vec<_>>();
        hot.resize(HOT_CUES, None);
        let mut loops = self.saved_loops.iter().map(|l| l.filter(|[a, b]| ok(a) && ok(b) && b > a)).collect::<Vec<_>>();
        loops.resize(SAVED_LOOPS, None);
        Poi {
            cue: self.cue.filter(ok),
            hot_labels: labels_of(&self.hot_labels, &hot),
            hot_cues: hot,
            saved_loops: loops,
            mix_in: self.mix_in.filter(ok),
            mix_out: self.mix_out.filter(ok),
        }
    }
}

/// Change the track's stored file; a file left with nothing in it is removed.
fn update(data: &Path, path: &Path, f: impl FnOnce(&mut Stored)) {
    let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let old = read(data, path);
    let existed = old.is_some();
    let mut stored = old.unwrap_or_else(|| Stored::empty(path));
    f(&mut stored);
    if !stored.is_empty() {
        write(data, path, &stored);
    } else if existed {
        let _ = fs::remove_file(file(data, path));
    }
}

fn file(data: &Path, path: &Path) -> PathBuf {
    let h = fnv1a(&[path.to_string_lossy().as_bytes()]);
    data.join("cues").join(format!("{h:016x}.json"))
}

fn read(data: &Path, path: &Path) -> Option<Stored> {
    serde_json::from_slice(&fs::read(file(data, path)).ok()?).ok()
}

fn write(data: &Path, path: &Path, stored: &Stored) {
    let f = file(data, path);
    let ok = f.parent().is_some_and(|d| fs::create_dir_all(d).is_ok())
        && serde_json::to_vec_pretty(stored).is_ok_and(|b| fs::write(&f, b).is_ok());
    if !ok {
        log::warn!("could not save cue points for {}", path.display());
    }
}

/// A usable grid: its tempo (everywhere, on a floating grid) in
/// [`BPM_RANGE`].
pub fn valid_grid(g: Beatgrid) -> bool {
    let (lo, hi) = g.tempo_range();
    BPM_RANGE.contains(&lo) && BPM_RANGE.contains(&hi) && g.first_beat.is_finite() && g.first_beat.abs() < 1e6
}

pub fn load(data: &Path, path: &Path) -> Option<CueSet> {
    let s = read(data, path)?;
    let mut c = CueSet { cue: s.cue.filter(|t| t.is_finite() && *t >= 0.0), ..CueSet::default() };
    for (slot, h) in c.hot_cues.iter_mut().zip(s.hot_cues) {
        *slot = h.filter(|t| t.is_finite() && *t >= 0.0);
    }
    for (slot, l) in c.saved_loops.iter_mut().zip(s.saved_loops) {
        *slot = l.filter(|[a, b]| a.is_finite() && b.is_finite() && *a >= 0.0 && b > a).map(|[a, b]| (a, b));
    }
    Some(c)
}

/// The grid set by hand for this track, if any.
pub fn load_grid(data: &Path, path: &Path) -> Option<Beatgrid> {
    let s = read(data, path)?;
    let [bpm, first_beat] = s.grid?;
    let grid = match s.grid_anchors {
        Some(a) => Beatgrid::floating(bpm, &pins(&a))?,
        None => Beatgrid::new(bpm, first_beat),
    };
    Some(grid).filter(|g| valid_grid(*g))
}

/// Anchors as stored and sent: `[beat, seconds]` pairs.
pub fn pins(raw: &[[f64; 2]]) -> Vec<Pin> {
    raw.iter().map(|&[beat, time]| Pin { beat, time }).collect()
}

/// A grid's anchors as `[beat, seconds]` pairs (none for a constant grid).
pub fn anchor_pairs(g: Option<Beatgrid>) -> Vec<[f64; 2]> {
    g.map(|g| g.anchors.as_slice().iter().map(|p| [p.beat, p.time]).collect()).unwrap_or_default()
}

/// Store a deck's cue points. A hot cue taken away takes its name and
/// colour with it: then the labels left come back.
pub fn save(data: &Path, path: &Path, cues: &CueSet) -> Option<Vec<Label>> {
    let mut changed = None;
    update(data, path, |s| {
        s.cue = cues.cue;
        s.hot_cues = cues.hot_cues.to_vec();
        s.saved_loops = cues.saved_loops.iter().map(|l| l.map(|(a, b)| [a, b])).collect();
        let labels = labels_of(&s.hot_labels, &s.hot_cues);
        if compact(labels.clone()) != s.hot_labels {
            s.hot_labels = compact(labels.clone());
            changed = Some(labels);
        }
    });
    changed
}

/// The names and colours of a track's hot cues, one per pad.
pub fn load_labels(data: &Path, path: &Path) -> Vec<Label> {
    read(data, path).map(|s| labels_of(&s.hot_labels, &s.hot_cues)).unwrap_or_else(|| vec![Label::default(); HOT_CUES])
}

/// Store a grid set by hand, or forget it (`None`), keeping the cue points.
pub fn save_grid(data: &Path, path: &Path, grid: Option<Beatgrid>) {
    update(data, path, |s| {
        s.grid = grid.map(|g| [g.bpm, g.first_beat]);
        s.grid_anchors = grid.filter(|g| g.is_floating()).map(|g| anchor_pairs(Some(g)));
    });
}

/// The track cleaner's edits for this track.
pub fn load_edits(data: &Path, path: &Path) -> Vec<dj_engine::edit::Edit> {
    read(data, path).map(|s| s.edits).unwrap_or_default()
}

pub fn save_edits(data: &Path, path: &Path, edits: &[dj_engine::edit::Edit]) {
    update(data, path, |s| s.edits = edits.to_vec());
}

/// The key the DJ set for this track, if any.
pub fn load_key(data: &Path, path: &Path) -> Option<String> {
    read(data, path)?.key.filter(|k| !k.trim().is_empty())
}

/// Store a key set by hand, or go back to the detected one (`None`).
pub fn save_key(data: &Path, path: &Path, key: Option<&str>) {
    let key = key.map(str::trim).filter(|k| !k.is_empty()).map(str::to_string);
    update(data, path, |s| s.key = key);
}

/// All the points of a track (empty slots when none are stored).
pub fn load_poi(data: &Path, path: &Path) -> Poi {
    let c = load(data, path).unwrap_or_default();
    let s = read(data, path);
    Poi {
        cue: c.cue,
        hot_labels: labels_of(s.as_ref().map_or(&[][..], |s| &s.hot_labels), &c.hot_cues),
        hot_cues: c.hot_cues.to_vec(),
        saved_loops: c.saved_loops.iter().map(|l| l.map(|(a, b)| [a, b])).collect(),
        mix_in: s.as_ref().and_then(|s| s.mix_in).filter(|t| t.is_finite() && *t >= 0.0),
        mix_out: s.as_ref().and_then(|s| s.mix_out).filter(|t| t.is_finite() && *t >= 0.0),
    }
}

/// Store every point at once (the point editor), keeping grid and key.
pub fn save_poi(data: &Path, path: &Path, poi: &Poi) {
    let c = poi.cue_set();
    update(data, path, |s| {
        s.cue = c.cue;
        s.hot_cues = c.hot_cues.to_vec();
        s.hot_labels = compact(labels_of(&poi.hot_labels, &s.hot_cues));
        s.saved_loops = c.saved_loops.iter().map(|l| l.map(|(a, b)| [a, b])).collect();
        s.mix_in = poi.mix_in;
        s.mix_out = poi.mix_out;
    });
}

/// The cue points a deck holds right now.
pub fn from_snapshot(d: &DeckSnapshot) -> CueSet {
    let mut c = CueSet { cue: Some(d.cue), ..CueSet::default() };
    for (slot, h) in c.hot_cues.iter_mut().zip(&d.hot_cues).take(HOT_CUES) {
        *slot = *h;
    }
    for (slot, l) in c.saved_loops.iter_mut().zip(&d.saved_loops).take(SAVED_LOOPS) {
        *slot = l.map(|l| (l.start, l.end));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_of_the_pads() {
        assert_eq!(rgb("#ff9f2E"), Some([255, 159, 46]));
        for bad in ["", "ff9f2e", "#ff9f2", "#ff9f2e0", "#ff9f2g", "#+f9f2e", "#фыв"] {
            assert_eq!(rgb(bad), None, "{bad}");
        }
        // The same as on the screen.
        let window = include_str!("../../src/components/waveDraw.ts");
        let list = window.split_once("HOT_CUE_COLORS = [").and_then(|(_, rest)| rest.split_once(']')).unwrap().0;
        let shown: Vec<_> = list.split('"').filter_map(rgb).collect();
        assert_eq!(shown, PAD_COLORS);
        let mut labels = vec![Label::default(); 3];
        labels[1].color = Some("#010203".into());
        labels[2].color = Some("red".into());
        let c = colors(&labels);
        assert_eq!((c[0], c[1], c[2], c[7]), (PAD_COLORS[0], [1, 2, 3], PAD_COLORS[2], PAD_COLORS[7]));
    }

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("djmode-cues-test-{}", std::process::id()));
        let track = Path::new("/music/a b/track.mp3");
        assert!(load(&dir, track).is_none());
        let mut c = CueSet { cue: Some(1.25), ..CueSet::default() };
        c.hot_cues[0] = Some(10.5);
        c.hot_cues[7] = Some(99.0);
        c.saved_loops[3] = Some((32.0, 34.0));
        save(&dir, track, &c);
        assert_eq!(load(&dir, track), Some(c));
        assert!(load(&dir, Path::new("/music/other.mp3")).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grid_and_cues_share_the_file() {
        let dir = std::env::temp_dir().join(format!("djmode-grid-test-{}", std::process::id()));
        let track = Path::new("/music/grid.flac");
        let g = Beatgrid::new(123.5, -0.25);
        save_grid(&dir, track, None);
        assert!(read(&dir, track).is_none(), "forgetting a grid creates no file");
        save_grid(&dir, track, Some(g));
        assert_eq!(load_grid(&dir, track), Some(g));
        assert_eq!(load(&dir, track), Some(CueSet::default()));
        save_grid(&dir, track, None);
        assert!(read(&dir, track).is_none(), "an empty file is removed");
        save_grid(&dir, track, Some(g));

        let mut c = CueSet { cue: Some(2.0), ..CueSet::default() };
        c.hot_cues[1] = Some(4.0);
        save(&dir, track, &c);
        assert_eq!(load_grid(&dir, track), Some(g), "saving cues keeps the grid");
        save_grid(&dir, track, None);
        assert_eq!(load_grid(&dir, track), None);
        let floating = Beatgrid::floating(124.0, &pins(&[[0.0, 0.2], [32.0, 16.0], [64.0, 31.4]])).unwrap();
        save_grid(&dir, track, Some(floating));
        assert_eq!(load_grid(&dir, track), Some(floating), "anchors are kept");
        save_grid(&dir, track, Some(g));
        assert_eq!(load_grid(&dir, track), Some(g), "and dropped with a constant grid");
        let wild = Beatgrid::floating(124.0, &pins(&[[0.0, 0.0], [32.0, 1.0]])).unwrap();
        assert!(!valid_grid(wild), "1920 BPM between the anchors");
        save_grid(&dir, track, None);
        assert_eq!(load(&dir, track), Some(c), "forgetting the grid keeps the cues");

        save_grid(&dir, track, Some(Beatgrid::new(1000.0, 0.0)));
        assert_eq!(load_grid(&dir, track), None, "out of range grids are ignored");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn points_key_and_grid_live_together() {
        let dir = std::env::temp_dir().join(format!("djmode-poi-test-{}", std::process::id()));
        let track = Path::new("/music/poi.mp3");
        assert_eq!(load_poi(&dir, track).hot_cues.len(), HOT_CUES);
        save_key(&dir, track, Some(" 8A "));
        assert_eq!(load_key(&dir, track).as_deref(), Some("8A"));

        let mut poi = load_poi(&dir, track);
        poi.cue = Some(1.0);
        poi.hot_cues[2] = Some(30.0);
        poi.saved_loops[0] = Some([60.0, 64.0]);
        poi.mix_in = Some(16.0);
        poi.mix_out = Some(200.0);
        save_poi(&dir, track, &poi);
        assert_eq!(load_poi(&dir, track), poi);
        assert_eq!(load_key(&dir, track).as_deref(), Some("8A"), "points keep the key");

        // The deck saving its cues keeps the automix points.
        let mut c = poi.cue_set();
        c.hot_cues[2] = None;
        save(&dir, track, &c);
        let back = load_poi(&dir, track);
        assert_eq!((back.hot_cues[2], back.mix_in, back.mix_out), (None, Some(16.0), Some(200.0)));

        save_key(&dir, track, None);
        save_poi(&dir, track, &Poi::default());
        assert!(read(&dir, track).is_none(), "nothing left, no file");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_editor_cannot_store_nonsense() {
        let label = |name: &str, color: Option<&str>| Label { name: name.into(), color: color.map(Into::into) };
        let poi = Poi {
            cue: Some(-1.0),
            hot_cues: vec![Some(5.0), Some(f64::NAN), Some(500.0)],
            hot_labels: vec![label("  Drop\n  big ", Some("#FF00aa")), label("gone", Some("#00ff00")), label("", Some("red"))],
            saved_loops: vec![Some([10.0, 8.0]), Some([10.0, 12.0])],
            mix_in: Some(4.0),
            mix_out: Some(f64::INFINITY),
        }
        .cleaned(300.0);
        assert_eq!(poi.cue, None);
        assert_eq!(&poi.hot_cues[..3], &[Some(5.0), None, None]);
        assert_eq!(poi.hot_cues.len(), HOT_CUES);
        assert_eq!(poi.hot_labels.len(), HOT_CUES);
        assert_eq!(poi.hot_labels[0], label("Drop big", Some("#ff00aa")));
        assert!(poi.hot_labels[1..].iter().all(Label::is_empty), "no label without its cue, no colour but #rrggbb");
        assert_eq!(&poi.saved_loops[..2], &[None, Some([10.0, 12.0])]);
        assert_eq!((poi.mix_in, poi.mix_out), (Some(4.0), None));
        let long = label(&"я".repeat(40), None).cleaned();
        assert_eq!(long.name.chars().count(), LABEL_CHARS);
    }

    #[test]
    fn a_label_goes_with_its_cue() {
        let dir = std::env::temp_dir().join(format!("djmode-label-test-{}", std::process::id()));
        let track = Path::new("/music/labels.mp3");
        assert_eq!(load_labels(&dir, track), vec![Label::default(); HOT_CUES]);
        let mut poi = load_poi(&dir, track);
        poi.hot_cues[0] = Some(1.0);
        poi.hot_cues[3] = Some(30.0);
        poi.hot_labels[0] = Label { name: "Intro".into(), color: None };
        poi.hot_labels[3] = Label { name: "Drop".into(), color: Some("#35c8ff".into()) };
        save_poi(&dir, track, &poi);
        assert_eq!(load_poi(&dir, track), poi);
        assert_eq!(load_labels(&dir, track), poi.hot_labels);
        let stored = String::from_utf8(fs::read(file(&dir, track)).unwrap()).unwrap();
        assert_eq!(stored.matches("\"name\"").count(), 2, "only the labels there are: {stored}");

        // The deck: moving nothing changes nothing, deleting pad 4 drops
        // its label (and says so).
        let mut c = poi.cue_set();
        assert_eq!(save(&dir, track, &c), None);
        c.hot_cues[3] = None;
        let left = save(&dir, track, &c).unwrap();
        assert_eq!(left[0].name, "Intro");
        assert!(left[3].is_empty());
        // A new cue on that pad starts without a name.
        c.hot_cues[3] = Some(40.0);
        assert_eq!(save(&dir, track, &c), None);
        assert!(load_labels(&dir, track)[3].is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
