//! Bars, phrases and parts as the app uses them: the grid a track plays by
//! (a detected grid renumbered so that beat 0 opens a bar) and its
//! structure, for tracks on decks and for library files.
//!
//! Worked out on the fly from the cached grid and waveform (a couple of
//! milliseconds), so no track is analysed again for it.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use dj_engine::analysis::structure::{analyse, Part, Structure};
use dj_engine::analysis::{Analysis, Waveform};
use dj_engine::Beatgrid;
use serde::Serialize;

use crate::{cache, cues, AppState};

/// Library files remembered at most.
const MEMO_CAP: usize = 256;

#[derive(Clone)]
pub struct Settled {
    pub grid: Option<Beatgrid>,
    pub structure: Option<Arc<Structure>>,
}

/// The grid a track plays by (hand-set wins and keeps its bars) and its
/// structure.
pub fn settle(hand: Option<Beatgrid>, a: &Analysis, wf: &Waveform) -> Settled {
    let Some(grid) = hand.or(a.grid) else { return Settled { grid: None, structure: None } };
    match analyse(&grid, wf, a.first_sound, hand.is_some()) {
        Some((g, s)) => Settled { grid: Some(g), structure: Some(Arc::new(s)) },
        // Too short or silent: the grid stays as it is.
        None => Settled { grid: Some(grid), structure: None },
    }
}

/// What a library file plays by, without a deck.
pub struct FileView {
    pub grid: Option<Beatgrid>,
    pub structure: Option<Arc<Structure>>,
    /// Last audible moment, seconds.
    pub sound_end: Option<f64>,
    pub first_sound: f64,
    /// Waveform bins per second.
    pub rate: f64,
}

type Memo = (HashMap<String, (u64, Arc<FileView>)>, VecDeque<String>);

/// Views by path, with the stamp they were worked out under (oldest first
/// in the queue).
static MEMO: LazyLock<Mutex<Memo>> = LazyLock::new(Default::default);

/// Library files: from the analysis cache (any version) and the hand grid,
/// remembered. None if the file has not been analysed.
pub fn of_file(st: &AppState, path: &str) -> Option<Arc<FileView>> {
    file_view(&st.paths.cache, &st.paths.data, path)
}

fn file_view(cache_dir: &Path, data: &Path, path: &str) -> Option<Arc<FileView>> {
    let p = Path::new(path);
    // A file change, a new analysis or a grid edit changes the stamp, so an
    // entry goes stale by itself.
    let entry = cache::stamp(cache_dir, p)?;
    let hand = cues::load_grid(data, p);
    let stamp = cache::fnv1a(&[&entry.to_le_bytes(), &grid_bits(hand)]);
    let known = memo().0.get(path).filter(|(s, _)| *s == stamp).map(|(_, v)| v.clone());
    if known.is_some() {
        return known;
    }
    let (a, wf) = cache::load(cache_dir, p)?;
    let s = settle(hand, &a, &wf);
    let sound_end = s.structure.as_ref().map(|s| s.sound_end).or_else(|| wf.sound_end());
    let v = Arc::new(FileView { grid: s.grid, structure: s.structure, sound_end, first_sound: a.first_sound, rate: wf.rate });
    let mut m = memo();
    let (views, order) = &mut *m;
    if views.insert(path.to_string(), (stamp, v.clone())).is_none() {
        order.push_back(path.to_string());
        while order.len() > MEMO_CAP {
            if let Some(old) = order.pop_front() {
                views.remove(&old);
            }
        }
    }
    Some(v)
}

/// The memo, held only to look up or store: never while reading files or
/// taking another lock.
fn memo() -> std::sync::MutexGuard<'static, Memo> {
    MEMO.lock().unwrap_or_else(|e| e.into_inner())
}

/// A hand grid as bytes, for the stamp.
fn grid_bits(g: Option<Beatgrid>) -> Vec<u8> {
    let Some(g) = g else { return Vec::new() };
    let mut b: Vec<u8> = [g.bpm, g.first_beat].iter().flat_map(|v| v.to_le_bytes()).collect();
    for p in g.anchors.as_slice() {
        b.extend(p.beat.to_le_bytes());
        b.extend(p.time.to_le_bytes());
    }
    b
}

/// A structure as the window draws it: every position in seconds.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureView {
    shift: u8,
    bar_sure: f32,
    phrase_sure: f32,
    first_bar: f64,
    last_bar: f64,
    phrases: Vec<f64>,
    parts: Vec<PartView>,
    main_at: Option<f64>,
    outro_at: Option<f64>,
    intro_bars: Option<u32>,
    outro_bars: Option<u32>,
    sound_end: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PartView {
    from: f64,
    to: f64,
    part: &'static str,
}

fn part_name(p: Part) -> &'static str {
    match p {
        Part::Intro => "intro",
        Part::Main => "main",
        Part::Break => "break",
        Part::Drop => "drop",
        Part::Outro => "outro",
    }
}

/// `s` in seconds, along the grid it was found on.
pub fn view(g: &Beatgrid, s: &Structure) -> StructureView {
    let t = |b: f64| g.time_of(b);
    StructureView {
        shift: s.shift,
        bar_sure: s.bar_sure,
        phrase_sure: s.phrase_sure,
        first_bar: t(s.first_bar),
        last_bar: t(s.last_bar),
        phrases: s.phrases.iter().map(|&b| t(b)).collect(),
        parts: s.sections.iter().map(|x| PartView { from: t(x.from), to: t(x.to), part: part_name(x.part) }).collect(),
        main_at: s.main_at.map(t),
        outro_at: s.outro_at.map(t),
        intro_bars: s.intro_bars().map(|n| n as u32),
        outro_bars: s.outro_bars().map(|n| n as u32),
        sound_end: s.sound_end,
    }
}

/// The view, when both are known.
pub fn view_if(g: Option<Beatgrid>, s: Option<&Structure>) -> Option<StructureView> {
    Some(view(&g?, s?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Even sound from 0.5 s to 100 s, `rate` bins a second.
    fn flat(rate: f64) -> Waveform {
        let bins = (101.0 * rate) as usize;
        let mut data = vec![0u8; bins * 4];
        for i in (0.5 * rate) as usize..(100.0 * rate) as usize {
            data[i * 4..i * 4 + 4].copy_from_slice(&[120, 80, 60, 150]);
        }
        Waveform { rate, data }
    }

    fn analysis(grid: Beatgrid) -> Analysis {
        Analysis { grid: Some(grid), key: None, first_sound: 0.5, loudness_db: -9.0 }
    }

    #[test]
    fn a_hand_grid_is_never_renumbered() {
        // Detected beat 0 is at 0 s, but the music starts on beat 1: that
        // beat opens bar 1.
        let detected = Beatgrid::new(120.0, 0.0);
        let wf = flat(50.0);
        let s = settle(None, &analysis(detected), &wf);
        let (g, st) = (s.grid.unwrap(), s.structure.unwrap());
        assert_eq!(st.shift, 1);
        assert!((g.first_beat - 0.5).abs() < 1e-9, "{g:?}");
        assert_eq!(g.time_of(st.first_bar), 0.5);

        // The same grid set by hand keeps its numbers.
        let s = settle(Some(detected), &analysis(Beatgrid::new(121.0, 0.1)), &wf);
        let st = s.structure.unwrap();
        assert_eq!(s.grid, Some(detected));
        assert_eq!((st.shift, st.bar_sure), (0, 1.0));

        // No grid at all: nothing to settle.
        let none = settle(None, &Analysis { grid: None, ..analysis(detected) }, &wf);
        assert!(none.grid.is_none() && none.structure.is_none());

        // Seconds for the window, in its words.
        let v = serde_json::to_value(view(&g, &st)).unwrap();
        assert_eq!(v["firstBar"], 0.5);
        assert_eq!(v["parts"][0]["part"], "main");
        assert!(v["barSure"].is_number() && v["introBars"].is_null() && v["soundEnd"].as_f64().unwrap() > 99.0);
    }

    #[test]
    fn file_views_are_remembered_until_the_file_changes() {
        let dir = std::env::temp_dir().join(format!("djmode-phrases-test-{}", std::process::id()));
        let (cache_dir, data) = (dir.join("cache"), dir.join("data"));
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let track = dir.join("a.mp3");
        let path = track.to_string_lossy().into_owned();
        std::fs::write(&track, b"not really audio").unwrap();
        assert!(file_view(&cache_dir, &data, &path).is_none(), "not analysed yet");

        cache::store(&cache_dir, &track, &analysis(Beatgrid::new(120.0, 0.0)), &flat(50.0));
        let first = file_view(&cache_dir, &data, &path).unwrap();
        assert!((first.grid.unwrap().first_beat - 0.5).abs() < 1e-9, "settled");
        assert!(first.structure.is_some());
        assert_eq!((first.first_sound, first.rate), (0.5, 50.0));
        assert!(Arc::ptr_eq(&first, &file_view(&cache_dir, &data, &path).unwrap()), "remembered");

        // A grid set by hand: worked out again, and kept as it was set.
        let hand = Beatgrid::new(124.0, 0.25);
        cues::save_grid(&data, &track, Some(hand));
        let edited = file_view(&cache_dir, &data, &path).unwrap();
        assert!(!Arc::ptr_eq(&first, &edited));
        assert_eq!(edited.grid, Some(hand));
        assert!(Arc::ptr_eq(&edited, &file_view(&cache_dir, &data, &path).unwrap()));

        // The file changed: its old analysis is no longer its own.
        std::fs::write(&track, b"other audio, and longer").unwrap();
        assert!(file_view(&cache_dir, &data, &path).is_none());
        cache::store(&cache_dir, &track, &analysis(Beatgrid::new(120.0, 0.0)), &flat(50.0));
        let again = file_view(&cache_dir, &data, &path).unwrap();
        assert!(!Arc::ptr_eq(&edited, &again));
        assert_eq!(again.grid, Some(hand));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
