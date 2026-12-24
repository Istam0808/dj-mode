//! Transition picks: which tracks of the library go well after the one on a
//! deck. Worked out here, without a network: tempo, key on the Camelot
//! wheel, energy and sound (from the waveform), genre, the DJ's stars, and
//! what the DJ has mixed after this track in past sets.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use dj_engine::analysis::{Analysis, Waveform};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::library::LibraryTrack;
use crate::{cache, AppState};

/// Picks shown at most.
const MAX_PICKS: usize = 60;
/// Tempo change past which a mix is no longer a beatmatch, percent.
const MAX_SHIFT: f64 = 8.0;
/// "Already played" means within the last 12 hours.
const SESSION_SECS: u64 = 12 * 3600;

/// How a track sounds, from its waveform: what the picks compare.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sound {
    /// 1–10: loud, busy and bassy is high.
    pub energy: f64,
    /// Shares of low, mid and high in the loud parts (they add up to 1).
    pub low: f64,
    pub mid: f64,
    pub high: f64,
    /// Hits per second, 0–1 (8 a second and more is 1).
    pub density: f64,
}

/// The sound of a track: its loudness (gated RMS, dBFS) and waveform.
pub fn sound_of(loudness_db: f32, wf: &Waveform) -> Option<Sound> {
    if wf.bins() < 10 || wf.rate <= 0.0 {
        return None;
    }
    let (mut low, mut mid, mut high, mut loud) = (0.0, 0.0, 0.0, 0usize);
    let mut hits = 0usize;
    // A hit: the peak jumps well over its running mean (~0.1 s), then a
    // pause of 60 ms before the next can count.
    let mut mean = wf.data.get(3).copied().unwrap_or(0) as f64;
    let k = 1.0 / (wf.rate * 0.1).max(1.0);
    let gap = (wf.rate * 0.06).round() as usize;
    let mut next_hit = 0usize;
    for (i, b) in wf.data.as_chunks::<4>().0.iter().enumerate() {
        let peak = b[3] as f64;
        // The loud parts: within ~20 dB of the loudest moment.
        if peak > 25.0 {
            low += b[0] as f64;
            mid += b[1] as f64;
            high += b[2] as f64;
            loud += 1;
        }
        if i >= next_hit && peak > 60.0 && peak > mean * 1.3 {
            hits += 1;
            next_hit = i + gap;
        }
        mean += (peak - mean) * k;
    }
    if loud == 0 {
        return None;
    }
    let total = (low + mid + high).max(1.0);
    let (low, mid, high) = (low / total, mid / total, high / total);
    let density = (hits as f64 / (loud as f64 / wf.rate).max(1.0) / 8.0).clamp(0.0, 1.0);
    // Loud masters (-6 dBFS RMS) count fully, quiet ones (-22) not at all.
    let level = ((loudness_db as f64 + 22.0) / 16.0).clamp(0.0, 1.0);
    let bass = ((low - 0.2) / 0.4).clamp(0.0, 1.0);
    let energy = 1.0 + 9.0 * (0.5 * level + 0.3 * density + 0.2 * bass);
    let round = |x: f64, n: f64| (x * n).round() / n;
    Some(Sound {
        energy: round(energy, 10.0),
        low: round(low, 1000.0),
        mid: round(mid, 1000.0),
        high: round(high, 1000.0),
        density: round(density, 1000.0),
    })
}

/// Work out and keep the sound of a track just analysed.
pub fn remember(st: &AppState, path: &str, analysis: &Analysis, wf: &Waveform) {
    if let Some(s) = sound_of(analysis.loudness_db, wf) {
        st.db.set_sound(path, &s);
    }
}

/// The sound of a track from the analysis cache, kept for next time.
fn sound_from_cache(st: &AppState, path: &str) -> Option<Sound> {
    let (a, wf) = cache::load(&st.paths.cache, Path::new(path))?;
    let s = sound_of(a.loudness_db, &wf)?;
    st.db.set_sound(path, &s);
    Some(s)
}

static FILLING: AtomicBool = AtomicBool::new(false);

/// Work out the sound of analysed tracks that have none yet (analysed
/// before picks existed, or in a batch), in the background.
pub fn fill(app: AppHandle) {
    if FILLING.swap(true, Relaxed) {
        return;
    }
    let spawned = std::thread::Builder::new().name("sound".into()).spawn(move || {
        let st = app.state::<AppState>();
        let todo = st.db.without_sound();
        let done = todo.iter().filter(|p| sound_from_cache(&st, p).is_some()).count();
        if done > 0 {
            log::info!("sound worked out for {done} tracks");
            let _ = app.emit("suggest-sound", done);
        }
        FILLING.store(false, Relaxed);
    });
    if spawned.is_err() {
        FILLING.store(false, Relaxed);
    }
}

// ------------------------------------------------------------- scoring --

/// A Camelot code ("8A") as its number and whether it is minor (A).
fn camelot(code: Option<&str>) -> Option<(i32, bool)> {
    let c = code?.trim();
    let (num, letter) = c.split_at(c.len().checked_sub(1)?);
    let n: i32 = num.parse().ok()?;
    let minor = match letter {
        "A" | "a" => true,
        "B" | "b" => false,
        _ => return None,
    };
    (1..=12).contains(&n).then_some((n, minor))
}

/// How the next track's key sits against the one playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyMatch {
    Same,
    /// One step round the wheel (a fifth up or down).
    Adjacent,
    /// Relative major / minor.
    Relative,
    /// Two steps up: a lift.
    Boost,
    /// Two steps down: a drop.
    Drop,
    /// One step round and the other mode.
    Diagonal,
    /// A semitone up (seven steps): a lift.
    Semitone,
}

impl KeyMatch {
    pub(crate) fn score(self) -> f64 {
        match self {
            KeyMatch::Same => 1.0,
            KeyMatch::Adjacent => 0.9,
            KeyMatch::Relative => 0.85,
            KeyMatch::Boost => 0.6,
            KeyMatch::Diagonal => 0.55,
            KeyMatch::Semitone => 0.5,
            KeyMatch::Drop => 0.45,
        }
    }

    fn label(self) -> &'static str {
        match self {
            KeyMatch::Same => "тот же тон",
            KeyMatch::Adjacent => "соседний тон",
            KeyMatch::Relative => "параллельный лад",
            KeyMatch::Boost => "тон +2: подъём",
            KeyMatch::Drop => "тон −2: спад",
            KeyMatch::Diagonal => "тон по диагонали",
            KeyMatch::Semitone => "на полтона выше",
        }
    }
}

/// The key relation from `from` (playing) to `to` (next), if they mix.
pub fn key_match(from: Option<&str>, to: Option<&str>) -> Option<KeyMatch> {
    let (a, am) = camelot(from)?;
    let (b, bm) = camelot(to)?;
    // Steps round the wheel, -5..=6.
    let step = (b - a).rem_euclid(12);
    let step = if step > 6 { step - 12 } else { step };
    Some(match (step, am == bm) {
        (0, true) => KeyMatch::Same,
        (1 | -1, true) => KeyMatch::Adjacent,
        (0, false) => KeyMatch::Relative,
        (2, true) => KeyMatch::Boost,
        (-2, true) => KeyMatch::Drop,
        (1 | -1, false) => KeyMatch::Diagonal,
        // +7 steps is -5 round the wheel.
        (-5, true) => KeyMatch::Semitone,
        _ => return None,
    })
}

/// A Camelot code moved by semitones (Key Match on the deck): a semitone
/// is seven steps round the wheel, the mode stays.
pub fn shift_camelot(code: &str, semitones: i32) -> Option<String> {
    let (n, minor) = camelot(Some(code))?;
    let m = (n - 1 + 7 * semitones).rem_euclid(12) + 1;
    Some(format!("{m}{}", if minor { 'A' } else { 'B' }))
}

/// The smallest key shift of the next track (semitones, ±1 before ±2)
/// that makes two clashing keys mix: same, neighbour or relative. None when
/// a key is unknown or they mix already.
pub fn key_fix(from: Option<&str>, to: Option<&str>) -> Option<i32> {
    let (from, to) = (from?, to?);
    camelot(Some(from))?;
    camelot(Some(to))?;
    if key_match(Some(from), Some(to)).is_some() {
        return None;
    }
    [1, -1, 2, -2].into_iter().find(|s| {
        let moved = shift_camelot(to, *s);
        matches!(key_match(Some(from), moved.as_deref()), Some(KeyMatch::Same | KeyMatch::Adjacent | KeyMatch::Relative))
    })
}

/// The tempo change that matches `bpm` to `target`, percent, trying half
/// and double time too; and whether it took half or double.
pub fn tempo_shift(target: f64, bpm: f64) -> Option<(f64, bool)> {
    if target <= 0.0 || bpm <= 0.0 {
        return None;
    }
    [(1.0, false), (2.0, true), (0.5, true)]
        .into_iter()
        .map(|(m, other)| ((target / (bpm * m) - 1.0) * 100.0, other))
        .min_by(|x, y| x.0.abs().total_cmp(&y.0.abs()))
}

/// Which way the DJ wants the energy to go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    #[default]
    Keep,
    Up,
    Down,
}

/// What the next track is measured against: the deck as heard.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reference {
    pub path: String,
    /// Tempo as heard (with the pitch fader).
    pub bpm: Option<f64>,
    /// Key as heard (with key shift), Camelot.
    pub camelot: Option<String>,
}

/// A link the DJ made between two tracks, seen from the one playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LinkKind {
    /// It goes well after the one playing.
    Direct,
    /// The one playing goes well after it.
    Backward,
}

/// A track that would go well next, and why.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    pub track: LibraryTrack,
    /// 0–100.
    pub score: u32,
    /// The tempo change to match the deck, percent.
    pub shift: Option<f64>,
    pub key: Option<KeyMatch>,
    pub energy: Option<f64>,
    /// Why it fits, best first.
    pub why: Vec<String>,
    /// What speaks against it.
    pub warn: Vec<String>,
    /// Linked by the DJ: it comes before the others, whatever its score.
    pub link: Option<LinkKind>,
}

/// What the picks were made against.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picks {
    pub energy: Option<f64>,
    pub picks: Vec<Pick>,
}

/// Title and artist made comparable: lower case, no "(Remix)", no "feat.".
pub fn plain_name(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for ch in s.to_lowercase().chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth > 0 => {}
            c if c.is_alphanumeric() => out.push(c),
            _ => out.push(' '),
        }
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    let cut = words.iter().position(|w| matches!(*w, "feat" | "ft" | "featuring")).unwrap_or(words.len());
    words[..cut].join(" ")
}

/// The first artist named ("A feat. B", "A & B", "A, B" → "a").
pub fn main_artist(s: &str) -> String {
    let lower = s.to_lowercase();
    let cut = [",", " & ", " x ", " feat", " ft.", " and ", " vs"]
        .iter()
        .filter_map(|sep| lower.find(sep))
        .min()
        .unwrap_or(lower.len());
    plain_name(&lower[..cut])
}

fn same_song(a: &LibraryTrack, b: &LibraryTrack) -> bool {
    !a.title.is_empty() && plain_name(&a.title) == plain_name(&b.title) && main_artist(&a.artist) == main_artist(&b.artist)
}

fn genre_score(a: &str, b: &str) -> Option<f64> {
    let (a, b) = (plain_name(a), plain_name(b));
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        return Some(1.0);
    }
    let shared = a.split(' ').filter(|w| w.len() > 2).any(|w| b.split(' ').any(|v| v == w));
    Some(if shared { 0.6 } else { 0.0 })
}

/// Everything known about the track playing.
pub struct Context<'a> {
    pub reference: &'a Reference,
    pub track: Option<&'a LibraryTrack>,
    pub sound: Option<Sound>,
    pub mood: Mood,
    /// Unix seconds now.
    pub now: u64,
    /// What the DJ linked to the track playing, by path.
    pub links: &'a HashMap<String, LinkKind>,
}

/// How well `t` follows the reference, with the reasons.
pub fn score(cx: &Context, t: &LibraryTrack, sound: Option<Sound>, mixed: u32) -> Pick {
    let mut why: Vec<(f64, String)> = Vec::new();
    let mut warn = Vec::new();

    // Tempo.
    let shift = cx.reference.bpm.zip(t.bpm).and_then(|(r, b)| tempo_shift(r, b));
    let tempo = match shift {
        Some((s, other)) => {
            let fit = if s.abs() <= 1.0 { 1.0 } else { (1.0 - (s.abs() - 1.0) / (MAX_SHIFT - 1.0)).max(0.0) };
            if s.abs() < 0.3 {
                why.push((fit, if other { "темп совпадает (вдвое)".into() } else { "темп совпадает".into() }));
            } else if fit > 0.0 {
                let sign = if s > 0.0 { "+" } else { "−" };
                let half = if other { ", вдвое" } else { "" };
                why.push((fit * 0.9, format!("темп {sign}{:.1}%{half}", s.abs())));
            } else {
                warn.push(format!("темп далеко: {}{:.0}%", if s > 0.0 { "+" } else { "−" }, s.abs()));
            }
            fit
        }
        None => 0.35,
    };

    // Key.
    let km = key_match(cx.reference.camelot.as_deref(), t.camelot.as_deref());
    let key = match (km, cx.reference.camelot.is_some() && t.camelot.is_some()) {
        (Some(k), _) => {
            let lift = matches!(k, KeyMatch::Boost | KeyMatch::Semitone);
            let fall = k == KeyMatch::Drop;
            let s = match cx.mood {
                Mood::Up if lift => k.score() + 0.25,
                Mood::Down if fall => k.score() + 0.3,
                _ => k.score(),
            };
            why.push((s, k.label().into()));
            s
        }
        (None, true) => {
            warn.push("тональности не сочетаются".into());
            0.0
        }
        (None, false) => 0.3,
    };

    // Energy: about the same, or the way the DJ wants it to go.
    let energy = match (cx.sound, sound) {
        (Some(r), Some(s)) => {
            let d = s.energy - r.energy;
            let fit = match cx.mood {
                Mood::Keep => 1.0 - d.abs() / 3.0,
                Mood::Up => 1.0 - (d - 1.0).abs() / 2.0 - if d < 0.0 { 0.3 } else { 0.0 },
                Mood::Down => 1.0 - (d + 1.0).abs() / 2.0 - if d > 0.0 { 0.3 } else { 0.0 },
            }
            .clamp(0.0, 1.0);
            if d >= 0.5 && cx.mood != Mood::Down {
                why.push((fit, format!("энергия выше: {:.0} → {:.0}", r.energy, s.energy)));
            } else if d <= -0.5 && cx.mood != Mood::Up {
                why.push((fit, format!("энергия ниже: {:.0} → {:.0}", r.energy, s.energy)));
            } else if d.abs() < 0.5 && cx.mood == Mood::Keep {
                why.push((fit * 0.8, "та же энергия".into()));
            }
            fit
        }
        _ => 0.5,
    };

    // Sound: the balance of bass, mids and highs, and how busy it is.
    let timbre = match (cx.sound, sound) {
        (Some(r), Some(s)) => {
            let dist = (r.low - s.low).abs() + (r.mid - s.mid).abs() + (r.high - s.high).abs() + (r.density - s.density).abs();
            let fit = (1.0 - dist / 0.6).clamp(0.0, 1.0);
            if fit > 0.75 {
                why.push((fit * 0.7, "похожий звук".into()));
            }
            fit
        }
        _ => 0.5,
    };

    let genre = match cx.track.and_then(|r| genre_score(&r.genre, &t.genre)) {
        Some(g) => {
            if g >= 1.0 {
                why.push((0.6, "тот же жанр".into()));
            } else if g > 0.0 {
                why.push((0.4, "близкий жанр".into()));
            }
            g
        }
        None => 0.4,
    };

    let stars = t.rating as f64 / 5.0;
    let mut total = 0.32 * tempo + 0.28 * key + 0.14 * energy + 0.12 * timbre + 0.09 * genre + 0.05 * stars;

    if mixed > 0 {
        total += 0.05 * mixed.min(3) as f64;
        let times = if mixed == 1 { "раз".to_string() } else { format!("{mixed} раза") };
        why.push((1.5, format!("уже сводили после этого трека ({times})")));
    }
    // A link is a reason of its own, not a better match: the score says how
    // the tracks go together as before.
    let link = cx.links.get(&t.path).copied();
    match link {
        Some(LinkKind::Direct) => why.push((2.0, "связан с этим треком".into())),
        Some(LinkKind::Backward) => why.push((1.8, "связан в обратную сторону".into())),
        None => {}
    }
    if t.last_played.is_some_and(|p| p + SESSION_SECS >= cx.now) {
        total *= 0.6;
        warn.push("уже звучал сегодня".into());
    }
    if let Some(r) = cx.track {
        if !r.artist.is_empty() && main_artist(&r.artist) == main_artist(&t.artist) {
            total *= 0.92;
            warn.push("тот же артист".into());
        }
    }

    why.sort_by(|a, b| b.0.total_cmp(&a.0));
    Pick {
        track: t.clone(),
        score: (total.clamp(0.0, 1.0) * 100.0).round() as u32,
        shift: shift.map(|(s, _)| (s * 10.0).round() / 10.0),
        key: km,
        energy: sound.map(|s| s.energy),
        why: why.into_iter().map(|(_, w)| w).collect(),
        warn,
        link,
    }
}

/// The best tracks of `tracks` to follow the reference: the linked ones
/// first.
pub fn pick(
    cx: &Context,
    tracks: &[LibraryTrack],
    sounds: &HashMap<String, Sound>,
    mixed: &HashMap<String, u32>,
    exclude: &[String],
    limit: usize,
) -> Vec<Pick> {
    let mut out: Vec<Pick> = tracks
        .iter()
        .filter(|t| t.path != cx.reference.path && !exclude.contains(&t.path))
        // (A remix the DJ linked is there on purpose.)
        .filter(|t| cx.links.contains_key(&t.path) || cx.track.is_none_or(|r| !same_song(r, t)))
        .map(|t| score(cx, t, sounds.get(&t.path).copied(), mixed.get(&t.path).copied().unwrap_or(0)))
        .collect();
    let rank = |p: &Pick| match p.link {
        Some(LinkKind::Direct) => 0,
        Some(LinkKind::Backward) => 1,
        None => 2,
    };
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| b.score.cmp(&a.score)).then_with(|| a.track.title.cmp(&b.track.title)));
    out.truncate(limit);
    out
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Tracks of the library that go well after the reference: `exclude` are
/// the tracks on the decks.
#[tauri::command]
pub fn suggest_tracks(
    state: State<AppState>,
    reference: Reference,
    exclude: Vec<String>,
    mood: Option<Mood>,
    limit: Option<usize>,
) -> Picks {
    let st = state.inner();
    let tracks = st.db.library().tracks;
    let sounds = st.db.sounds();
    let track = tracks.iter().find(|t| t.path == reference.path);
    let sound = sounds.get(&reference.path).copied().or_else(|| sound_from_cache(st, &reference.path));
    let mixed = st.db.mixed_after(&reference.path);
    let (direct, backward) = st.db.links_of(&reference.path);
    let links = backward.into_iter().map(|p| (p, LinkKind::Backward)).chain(direct.into_iter().map(|p| (p, LinkKind::Direct))).collect();
    let cx = Context { reference: &reference, track, sound, mood: mood.unwrap_or_default(), now: now(), links: &links };
    let picks = pick(&cx, &tracks, &sounds, &mixed, &exclude, limit.unwrap_or(30).min(MAX_PICKS));
    Picks { energy: sound.map(|s| s.energy), picks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_can_be_matched_by_a_semitone_or_two() {
        assert_eq!(shift_camelot("8A", 1).as_deref(), Some("3A"));
        assert_eq!(shift_camelot("8A", -1).as_deref(), Some("1A"));
        assert_eq!(shift_camelot("12B", 2).as_deref(), Some("2B"));
        assert_eq!(shift_camelot("8A", 12).as_deref(), Some("8A"));
        assert_eq!(shift_camelot("13A", 1), None);
        assert_eq!(key_fix(Some("8A"), Some("1A")), Some(1), "1A up a semitone is 8A");
        assert_eq!(key_fix(Some("8A"), Some("9A")), None, "they mix already");
        assert_eq!(key_fix(Some("8A"), None), None);
        assert_eq!(key_fix(Some("8A"), Some("3B")), Some(-1), "3B down a semitone is 8B, the relative");
        let fix = key_fix(Some("8A"), Some("2A")).unwrap();
        assert!(matches!(key_match(Some("8A"), shift_camelot("2A", fix).as_deref()), Some(KeyMatch::Same | KeyMatch::Adjacent | KeyMatch::Relative)));
    }

    fn wave(seconds: usize, f: impl Fn(usize) -> [u8; 4]) -> Waveform {
        let rate = 150.0;
        Waveform { rate, data: (0..seconds * 150).flat_map(f).collect() }
    }

    #[test]
    fn sound_tells_a_busy_bassy_track_from_a_quiet_one() {
        // A kick twice a second, heavy bass.
        let club = wave(60, |i| if i % 75 < 5 { [250, 120, 60, 255] } else { [90, 60, 30, 100] });
        // A soft pad: steady, all mids, nothing that hits.
        let pad = wave(60, |_| [20, 140, 60, 150]);
        let c = sound_of(-7.0, &club).unwrap();
        let p = sound_of(-19.0, &pad).unwrap();
        assert!(c.energy > p.energy + 3.0, "{c:?} {p:?}");
        assert!(c.low > p.low && p.mid > c.mid);
        assert!((c.density - 2.0 / 8.0).abs() < 0.05, "{c:?}");
        assert_eq!(p.density, 0.0);
        assert!((c.low + c.mid + c.high - 1.0).abs() < 0.01);
        // Silence has no sound to speak of.
        assert!(sound_of(-60.0, &wave(30, |_| [0, 0, 0, 0])).is_none());
    }

    #[test]
    fn keys_and_tempos_that_mix() {
        let k = |a, b| key_match(Some(a), Some(b));
        assert_eq!(k("8A", "8A"), Some(KeyMatch::Same));
        assert_eq!(k("8A", "9A"), Some(KeyMatch::Adjacent));
        assert_eq!(k("12B", "1B"), Some(KeyMatch::Adjacent));
        assert_eq!(k("8A", "8B"), Some(KeyMatch::Relative));
        assert_eq!(k("8A", "10A"), Some(KeyMatch::Boost));
        assert_eq!(k("1A", "11A"), Some(KeyMatch::Drop));
        assert_eq!(k("8A", "9B"), Some(KeyMatch::Diagonal));
        // A semitone up: Am (8A) to A#m (3A).
        assert_eq!(k("8A", "3A"), Some(KeyMatch::Semitone));
        assert_eq!(k("8A", "5B"), None);
        assert_eq!(key_match(Some("8A"), Some("Am")), None);
        assert_eq!(key_match(None, Some("8A")), None);

        let (s, other) = tempo_shift(126.0, 124.0).unwrap();
        assert!((s - 1.613).abs() < 0.01 && !other);
        let (s, other) = tempo_shift(128.0, 64.5).unwrap();
        assert!(s.abs() < 1.0 && other, "{s}");
        assert!(tempo_shift(128.0, 0.0).is_none());
    }

    fn track(path: &str, artist: &str, title: &str, bpm: f64, camelot: &str, genre: &str) -> LibraryTrack {
        LibraryTrack {
            path: path.into(),
            artist: artist.into(),
            title: title.into(),
            bpm: Some(bpm),
            camelot: Some(camelot.into()),
            genre: genre.into(),
            analyzed: true,
            ..Default::default()
        }
    }

    #[test]
    fn picks_put_what_mixes_first_and_say_why() {
        let playing = track("/a", "Kora", "Night Drive", 124.0, "8A", "Deep House");
        let tracks = vec![
            playing.clone(),
            track("/near", "Lumen", "Harbour", 125.0, "9A", "Deep House"),
            track("/far", "Volt", "Rush", 140.0, "3B", "Techno"),
            track("/mixed", "Sola", "Tides", 123.0, "8A", "House"),
            track("/dup", "KORA", "Night Drive (Radio Edit)", 124.0, "8A", "Deep House"),
            track("/deck", "Mira", "Glass", 124.0, "8A", "Deep House"),
            LibraryTrack { last_played: Some(1_000_000), ..track("/today", "Ines", "Again", 124.0, "8A", "Deep House") },
        ];
        let sound = Sound { energy: 6.0, low: 0.4, mid: 0.4, high: 0.2, density: 0.3 };
        let sounds: HashMap<String, Sound> = tracks.iter().map(|t| (t.path.clone(), sound)).collect();
        let mixed = HashMap::from([("/mixed".to_string(), 2)]);
        let reference = Reference { path: "/a".into(), bpm: Some(124.0), camelot: Some("8A".into()) };
        let cx = Context { reference: &reference, track: Some(&playing), sound: Some(sound), mood: Mood::Keep, now: 1_000_100, links: &HashMap::new() };
        let picks = pick(&cx, &tracks, &sounds, &mixed, &["/deck".to_string()], 10);
        let order: Vec<&str> = picks.iter().map(|p| p.track.path.as_str()).collect();
        // Not itself, not the same song again, not what is on a deck.
        assert_eq!(order, ["/mixed", "/near", "/today", "/far"]);
        let mixed = &picks[0];
        assert_eq!(mixed.why[0], "уже сводили после этого трека (2 раза)");
        assert!(mixed.why.contains(&"тот же тон".to_string()), "{:?}", mixed.why);
        assert_eq!(picks[1].key, Some(KeyMatch::Adjacent));
        assert_eq!(picks[1].shift, Some(-0.8));
        assert!(picks[2].warn.contains(&"уже звучал сегодня".to_string()));
        let far = &picks[3];
        assert!(far.score < 40, "{far:?}");
        assert!(far.warn.contains(&"темп далеко: −11%".to_string()) && far.warn.contains(&"тональности не сочетаются".to_string()), "{far:?}");

        // Lifting the energy: a +2 key and a hotter track move up.
        let hot = Sound { energy: 7.2, ..sound };
        let lift = track("/lift", "Aro", "Up", 124.0, "10A", "Deep House");
        let calm = track("/calm", "Bea", "Down", 124.0, "8A", "Deep House");
        let tracks = vec![lift, calm];
        let sounds = HashMap::from([("/lift".to_string(), hot), ("/calm".to_string(), Sound { energy: 4.5, ..sound })]);
        let up = Context { mood: Mood::Up, ..cx };
        assert_eq!(pick(&up, &tracks, &sounds, &HashMap::new(), &[], 5)[0].track.path, "/lift");
        let keep = Context { mood: Mood::Keep, ..up };
        assert_eq!(pick(&keep, &tracks, &sounds, &HashMap::new(), &[], 5)[0].track.path, "/calm");
    }

    #[test]
    fn linked_tracks_come_first_with_an_honest_score() {
        let playing = track("/a", "Kora", "Night Drive", 124.0, "8A", "Deep House");
        let tracks = vec![
            playing.clone(),
            track("/near", "Lumen", "Harbour", 125.0, "9A", "Deep House"),
            track("/far", "Volt", "Rush", 140.0, "3B", "Techno"),
            track("/back", "Sola", "Tides", 139.0, "3B", "Techno"),
            track("/mixed", "Mira", "Glass", 123.0, "8A", "House"),
            track("/remix", "KORA", "Night Drive (Remix)", 124.0, "8A", "Deep House"),
            track("/dup", "KORA", "Night Drive (Radio Edit)", 124.0, "8A", "Deep House"),
            track("/deck", "Ines", "Again", 124.0, "8A", "Deep House"),
        ];
        let reference = Reference { path: "/a".into(), bpm: Some(124.0), camelot: Some("8A".into()) };
        let mixed = HashMap::from([("/mixed".to_string(), 3), ("/far".to_string(), 1)]);
        let (none, sounds) = (HashMap::new(), HashMap::new());
        let cx = Context { reference: &reference, track: Some(&playing), sound: None, mood: Mood::Keep, now: 0, links: &none };
        let exclude = ["/deck".to_string()];
        let of = |cx: &Context, limit| pick(cx, &tracks, &sounds, &mixed, &exclude, limit);
        let plain = of(&cx, 10);
        assert!(plain.iter().all(|p| p.link.is_none() && !["/remix", "/dup"].contains(&p.track.path.as_str())));

        use LinkKind::{Backward, Direct};
        let links = HashMap::from([("/far", Direct), ("/remix", Direct), ("/deck", Direct), ("/a", Direct), ("/back", Backward)].map(|(p, k)| (p.to_string(), k)));
        let linked = Context { links: &links, ..cx };
        let picks = of(&linked, 10);
        let order: Vec<&str> = picks.iter().map(|p| p.track.path.as_str()).collect();
        // A linked remix of the same song stays; what is on a deck does not.
        assert_eq!(order, ["/remix", "/far", "/back", "/mixed", "/near"]);
        assert_eq!(picks.iter().map(|p| p.link).collect::<Vec<_>>(), [Some(Direct), Some(Direct), Some(Backward), None, None]);
        let score = |picks: &[Pick], path: &str| picks.iter().find(|p| p.track.path == path).unwrap().score;
        for path in ["/far", "/back", "/mixed", "/near"] {
            assert_eq!(score(&picks, path), score(&plain, path), "{path}");
        }
        assert!(score(&picks, "/far") < score(&picks, "/near"));
        assert_eq!(picks[1].why[..2], ["связан с этим треком", "уже сводили после этого трека (раз)"], "the link is said first");
        assert_eq!(picks[2].why[0], "связан в обратную сторону");
        assert_eq!(of(&linked, 1)[0].track.path, "/remix", "first even when few are asked for");
        let json = serde_json::to_value(&picks).unwrap();
        assert_eq!((&json[0]["link"], &json[2]["link"], &json[4]["link"]), (&"direct".into(), &"backward".into(), &serde_json::Value::Null));
    }

    #[test]
    fn names_compare_without_the_extras() {
        assert_eq!(plain_name("Night Drive (Original Mix)"), "night drive");
        assert_eq!(plain_name("Get Lucky feat. Pharrell"), "get lucky");
        assert_eq!(main_artist("Daft Punk, Pharrell Williams"), "daft punk");
        assert_eq!(main_artist("Kora & Lumen"), "kora");
        assert_eq!(main_artist("Ёлка"), "ёлка");
    }
}
