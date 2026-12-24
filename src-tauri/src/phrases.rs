//! Bars, phrases and parts as the app uses them: the grid a track plays by
//! (a detected grid renumbered so that beat 0 opens a bar) and its
//! structure, for tracks on decks and for library files. And the jump that
//! puts a deck in the same 8-bar phrase as another one.
//!
//! Worked out on the fly from the cached grid and waveform (a couple of
//! milliseconds), so no track is analysed again for it.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use dj_engine::analysis::structure::{analyse, Part, Structure};
use dj_engine::analysis::{Analysis, Waveform};
use dj_engine::{Beatgrid, EngineSnapshot};
use serde::Serialize;
use tauri::State;

use crate::commands::{check_deck, letter, send_deck, CmdResult, DeckAction, NO_ANSWER};
use crate::lists::HEARD_GAIN;
use crate::{cache, cues, mixplan, AppState, DeckSlot};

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

// --------------------------------------------- the same phrase as a deck --

/// Beats in a phrase of 8 bars.
const PHRASE: f64 = 32.0;
/// Beats this close together are together.
const TOGETHER: f64 = 0.05;

/// What aligning a deck did.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Aligned {
    /// Beats the deck jumped (0: it was in the phrase already).
    pub beats: f64,
    /// The deck it goes with.
    pub to: usize,
}

/// A beat where a full phrase starts: they are all a whole number of
/// phrases from it. (The first line is where the music starts, and may open
/// a shorter phrase.) Without a structure, beat 0: it opens a bar.
fn origin(s: Option<&Structure>) -> f64 {
    s.and_then(|s| s.phrases.get(1).or(s.phrases.first())).copied().unwrap_or(0.0)
}

/// Beats into the phrase, 0 to 32.
fn phase(beat: f64, origin: f64) -> f64 {
    (beat - origin).rem_euclid(PHRASE)
}

/// Beats to jump from `own` (into the phrase) so that the phrase starts
/// together with that of a deck `lead` into its own, by the shortest way
/// that stays a beat inside the track; `room`: how far back (negative) and
/// on it goes. `m`: own beats per beat of the lead. `whole`: SYNC keeps the
/// beats together already, else the jump brings them together too.
fn align_shift(own: f64, lead: f64, m: f64, room: (f64, f64), whole: bool) -> Option<f64> {
    // At half the lead's tempo its phrase takes half of ours: both halves
    // will do.
    let step = if m == 0.5 { PHRASE / 2.0 } else { PHRASE };
    let near = (lead * m - own + step / 2.0).rem_euclid(step) - step / 2.0;
    let near = if whole { near.round() } else { near };
    if near.abs() < TOGETHER {
        return Some(0.0);
    }
    [near, near - step, near + step].into_iter().filter(|x| (room.0 + 1.0..=room.1 - 1.0).contains(x)).min_by(|x, y| x.abs().total_cmp(&y.abs()))
}

/// The track on a deck, as aligning needs it.
struct OnDeck {
    track_id: u64,
    grid: Option<Beatgrid>,
    /// See [`origin`].
    origin: f64,
    /// Its analysis is done: a grid it does not have will not come.
    analysed: bool,
}

impl OnDeck {
    fn of(s: &DeckSlot) -> OnDeck {
        OnDeck { track_id: s.track_id, grid: s.grid, origin: origin(s.structure.as_deref()), analysed: s.analysis.is_some() }
    }
}

/// The jump that puts `deck` in the phrase of the loudest other deck that
/// plays, or why there is none.
fn plan_align(snap: &EngineSnapshot, tracks: &[OnDeck], deck: usize) -> Result<Aligned, String> {
    let n = letter(deck);
    // (While a track is loading the two may have different ones.)
    let on = |d: usize| snap.decks.get(d).zip(tracks.get(d)).filter(|(s, t)| s.loaded && s.track_id == t.track_id);
    let no_grid = |d: usize, t: &OnDeck| {
        let n = letter(d);
        if t.analysed {
            format!("У трека на деке {n} нет сетки: поставьте её в редакторе сетки")
        } else {
            format!("У трека на деке {n} ещё нет сетки: дождитесь анализа")
        }
    };
    let (own, track) = on(deck).ok_or_else(|| format!("На деке {n} нет трека"))?;
    let grid = track.grid.ok_or_else(|| no_grid(deck, track))?;
    if !own.playing {
        return Err(format!("Дека {n} стоит: запустите её, потом выравнивайте фразу"));
    }
    // (In the other timecode modes a jump works.)
    if own.held_by_needle() {
        return Err(format!("Деку {n} ведёт игла: фразу не сдвинуть"));
    }
    let others = || (0..snap.decks.len()).filter(|&d| d != deck).filter_map(|d| on(d).map(|(s, t)| (d, s, t))).filter(|(_, s, _)| s.playing);
    let lead = others()
        .filter_map(|(d, s, t)| Some((d, s, t.grid?, t.origin)))
        .max_by(|a, b| a.1.out_gain.total_cmp(&b.1.out_gain).then((a.0 == deck ^ 1).cmp(&(b.0 == deck ^ 1))));
    let Some((to, lead, lead_grid, lead_origin)) = lead else {
        return Err(others().next().map_or_else(|| "Выравнивать не по чему: другие деки стоят".into(), |(d, _, t)| no_grid(d, t)));
    };
    // The room must not hear a jump because of a click. (In the sandbox it
    // hears a copy of its own.)
    if own.out_gain > HEARD_GAIN && lead.out_gain <= HEARD_GAIN && snap.sandbox.is_none() {
        return Err(format!("Деку {n} слышит зал. Щёлкните фразу на другой деке"));
    }

    // Tempos as heard; under timecode the speed is the record's.
    let heard = |g: &Beatgrid, s: &dj_engine::DeckSnapshot| g.bpm_at(s.position) * s.timecode.filter(|&v| v > 0.1).unwrap_or(1.0 + s.tempo);
    let m = mixplan::ratio(heard(&lead_grid, lead), heard(&grid, own));
    let beat = grid.beat_at(own.position);
    let room = (grid.beat_at(0.0) - beat, grid.beat_at(own.duration) - beat);
    // Either deck may be the one that follows: the other one does if this
    // is the deck SYNC takes for the leader.
    let followed = lead.sync && !snap.decks.iter().enumerate().any(|(d, s)| d != deck && s.playing && !s.sync);
    let beats = align_shift(phase(beat, track.origin), phase(lead_grid.beat_at(lead.position), lead_origin), m, room, own.sync || followed)
        .ok_or("До начала или конца трека не хватает долей")?;
    Ok(Aligned { beats, to })
}

/// Jump `deck` into the same 8-bar phrase as the loudest other deck that
/// plays (from the window or a script).
pub(crate) fn align_deck(st: &AppState, deck: usize) -> Result<Aligned, String> {
    check_deck(deck)?;
    let snap = st.engine.snapshot();
    // (`send_deck` takes other locks: the decks are let go of before it.)
    let tracks: Vec<OnDeck> = st.decks.lock().unwrap().iter().map(OnDeck::of).collect();
    let a = plan_align(&snap, &tracks, deck)?;
    if a.beats != 0.0 {
        // A jump by beats, not to a place: the time since the snapshot does
        // not matter.
        send_deck(st, deck, DeckAction::BeatJump(a.beats)).map_err(|_| NO_ANSWER)?;
    }
    Ok(a)
}

#[tauri::command]
pub fn phrase_align(state: State<AppState>, deck: usize) -> CmdResult<Aligned> {
    align_deck(&state, deck)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_engine::{DeckCmd, DeckSnapshot, Engine, SandboxSnapshot, TimecodeMode, Track};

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
    fn where_full_phrases_start() {
        let with = |phrases: &[f64]| {
            let s = settle(None, &analysis(Beatgrid::new(120.0, 0.0)), &flat(50.0)).structure.unwrap();
            origin(Some(&Structure { phrases: phrases.to_vec(), ..(*s).clone() }))
        };
        // The music starts five bars before a phrase does.
        assert_eq!(with(&[4.0, 24.0, 56.0, 88.0]), 24.0);
        assert_eq!(with(&[4.0]), 4.0);
        assert_eq!((with(&[]), origin(None)), (0.0, 0.0));
        assert_eq!([phase(24.0, 24.0), phase(60.5, 24.0), phase(3.0, 24.0), phase(-9.0, 0.0)], [0.0, 4.5, 11.0, 23.0]);
    }

    #[test]
    fn the_shortest_way_into_the_same_phrase() {
        let wide = (-1000.0, 1000.0);
        let to = |own, lead, m| align_shift(own, lead, m, wide, false).unwrap();
        assert_eq!([to(4.0, 9.0, 1.0), to(9.0, 4.0, 1.0)], [5.0, -5.0]);
        assert_eq!([to(31.0, 1.0, 1.0), to(1.0, 31.0, 1.0)], [2.0, -2.0], "over the edge of the phrase");
        // Twice the lead's beats: 20 of its are 40 of ours, 8 into the next.
        assert_eq!(to(5.0, 20.0, 2.0), 3.0);
        // Half of them: its phrase starts with either half of ours.
        assert_eq!([to(15.0, 2.0, 0.5), to(1.0, 2.0, 0.5), to(30.0, 2.0, 0.5)], [2.0, 0.0, 3.0]);

        // Near an end of the track: the other way round, or not at all.
        assert_eq!(align_shift(9.0, 4.0, 1.0, (-5.5, 100.0), false), Some(27.0));
        assert_eq!(align_shift(4.0, 9.0, 1.0, (-100.0, 5.5), false), Some(-27.0));
        assert_eq!(align_shift(4.0, 9.0, 1.0, (-20.0, 5.5), false), None);
        assert_eq!(align_shift(4.0, 9.0, 1.0, (-20.0, 6.0), false), Some(5.0), "a beat to spare");

        // The beats come together too, unless SYNC sees to that.
        let part = |whole| align_shift(4.0, 9.3, 1.0, wide, whole).unwrap();
        assert!((part(false) - 5.3).abs() < 1e-9 && part(true) == 5.0);
        // Together already, also in the track's first beat.
        assert_eq!([align_shift(4.0, 4.04, 1.0, (-0.5, 100.0), false), align_shift(31.99, 0.01, 1.0, wide, false), align_shift(4.0, 4.4, 1.0, wide, true)], [Some(0.0); 3]);
        assert_eq!(align_shift(4.0, 4.4, 1.0, wide, false).map(|x| (x * 10.0).round()), Some(4.0));
    }

    fn playing(id: u64, position: f64, out_gain: f32) -> DeckSnapshot {
        DeckSnapshot { track_id: id, loaded: true, playing: true, duration: 300.0, position, out_gain, ..DeckSnapshot::default() }
    }

    /// At 120 BPM from 0 s, with full phrases from beat 0.
    fn on_deck(id: u64) -> OnDeck {
        OnDeck { track_id: id, grid: Some(Beatgrid::new(120.0, 0.0)), origin: 0.0, analysed: true }
    }

    fn snap(decks: Vec<DeckSnapshot>) -> EngineSnapshot {
        EngineSnapshot { decks, ..Engine::new().snapshot() }
    }

    #[test]
    fn says_why_a_deck_is_not_aligned() {
        let tracks = || vec![on_deck(1), on_deck(2), on_deck(3), on_deck(0)];
        let decks = || vec![playing(1, 100.0, 1.0), playing(2, 50.0, 0.0), DeckSnapshot::default(), DeckSnapshot::default()];
        let why = |d: Vec<DeckSnapshot>, t: Vec<OnDeck>, deck| plan_align(&snap(d), &t, deck).unwrap_err();
        // Beat 200 is 8 into the phrase, beat 100 is 4.
        assert_eq!(plan_align(&snap(decks()), &tracks(), 1), Ok(Aligned { beats: 4.0, to: 0 }));

        assert_eq!(why(decks(), tracks(), 3), "На деке D нет трека");
        assert_eq!(why(decks(), tracks(), 7), "На деке H нет трека");
        let mut t = tracks();
        t[1].track_id = 9;
        assert_eq!(why(decks(), t, 1), "На деке B нет трека", "another one is loading");
        let mut t = tracks();
        (t[1].grid, t[1].analysed) = (None, false);
        assert_eq!(why(decks(), t, 1), "У трека на деке B ещё нет сетки: дождитесь анализа");
        let mut t = tracks();
        t[1].grid = None;
        assert!(why(decks(), t, 1).starts_with("У трека на деке B нет сетки"), "none will come");
        let mut d = decks();
        d[1].playing = false;
        assert_eq!(why(d.clone(), tracks(), 1), "Дека B стоит: запустите её, потом выравнивайте фразу");
        assert_eq!(why(d, tracks(), 0), "Выравнивать не по чему: другие деки стоят");
        let mut t = tracks();
        (t[0].grid, t[0].analysed) = (None, false);
        assert_eq!(why(decks(), t, 1), "У трека на деке A ещё нет сетки: дождитесь анализа", "it plays, but has no beats yet");
        let mut d = decks();
        (d[1].timecode, d[1].timecode_pos) = (Some(1.0), Some(50.0));
        for (mode, locked) in [(TimecodeMode::Relative, true), (TimecodeMode::Smart, true), (TimecodeMode::Absolute, true), (TimecodeMode::Absolute, false)] {
            (d[1].timecode_mode, d[1].timecode_locked) = (mode, locked);
            let went = plan_align(&snap(d.clone()), &tracks(), 1);
            // By the needle's place, also while that cannot be read.
            let refused = Err("Деку B ведёт игла: фразу не сдвинуть".to_string());
            assert_eq!(went, if mode == TimecodeMode::Absolute { refused } else { Ok(Aligned { beats: 4.0, to: 0 }) }, "{mode:?}");
        }
        let mut d = decks();
        (d[1].position, d[1].duration) = (1.0, 2.4);
        assert_eq!(why(d, tracks(), 1), "До начала или конца трека не хватает долей");

        // Only deck A is in the room: it stays where it is, but for the
        // sandbox, where the room has a copy of its own.
        assert_eq!(why(decks(), tracks(), 0), "Деку A слышит зал. Щёлкните фразу на другой деке");
        let sandbox = Some(SandboxSnapshot { deck: 0, position: 100.0, tempo: 0.0, gain: 1.0 });
        let rehearsed = EngineSnapshot { sandbox, ..snap(decks()) };
        assert_eq!(plan_align(&rehearsed, &tracks(), 0), Ok(Aligned { beats: -4.0, to: 1 }));
        // Both are in the room: a mix is on, and the DJ knows.
        let mut d = decks();
        d[1].out_gain = 0.3;
        assert_eq!(plan_align(&snap(d), &tracks(), 0), Ok(Aligned { beats: -4.0, to: 1 }));
    }

    #[test]
    fn a_deck_goes_with_the_loudest_other_one() {
        let tracks: Vec<OnDeck> = (1..5).map(on_deck).collect();
        // Beats 8, 4, 6 and 2 into the phrase.
        let decks = |gains: [f32; 4]| -> Vec<DeckSnapshot> { (0..4).map(|i| playing(i as u64 + 1, [4.0, 2.0, 3.0, 1.0][i] + 16.0, gains[i])).collect() };
        let go = |d: Vec<DeckSnapshot>, deck| plan_align(&snap(d), &tracks, deck).unwrap();
        assert_eq!(go(decks([0.4, 0.0, 0.9, 0.0]), 3), Aligned { beats: 4.0, to: 2 });
        // As loud: the deck across.
        assert_eq!(go(decks([1.0, 0.0, 1.0, 1.0]), 1), Aligned { beats: 4.0, to: 0 });
        assert_eq!(go(decks([1.0, 1.0, 1.0, 0.0]), 3), Aligned { beats: 4.0, to: 2 });
        assert_eq!(go(decks([0.0; 4]), 2), Aligned { beats: -4.0, to: 3 });

        // Half a beat apart: brought together, unless SYNC has them so.
        let mut d = decks([1.0, 0.0, 0.0, 0.0]);
        d[1].position += 0.2;
        assert!((go(d.clone(), 1).beats - 3.6).abs() < 1e-9);
        d[1].sync = true;
        assert_eq!(go(d.clone(), 1).beats, 4.0);
        // Deck A follows deck B if nobody else plays, else deck C.
        (d[0].sync, d[1].sync) = (true, false);
        assert!((go(d.clone(), 1).beats - 3.6).abs() < 1e-9);
        (d[2].playing, d[3].playing) = (false, false);
        assert_eq!(go(d, 1).beats, 4.0);
    }

    /// Two decks in the engine itself, no sound card: `a` leads.
    fn mix(bpm: [f64; 2], tempo: f64, from: [f64; 2], set: &[DeckCmd]) -> (Aligned, f64) {
        let e = Engine::new();
        let run = |secs: f64| {
            let mut out = vec![0.0; 480 * 2];
            for _ in 0..(secs * 100.0).round() as usize {
                e.render_offline(48000, &mut out);
            }
        };
        let mut tracks = Vec::new();
        for (d, bpm) in bpm.into_iter().enumerate() {
            let track = Arc::new(Track::new(48000, vec![0.1; 48000 * 2 * 60]));
            let grid = Beatgrid::new(bpm, 0.1);
            // Phrases start on beat 12 of A and beat 20 of B.
            tracks.push(OnDeck { track_id: track.id, grid: Some(grid), origin: [12.0, 20.0][d], analysed: true });
            let track_id = track.id;
            e.deck(d, DeckCmd::Load(track));
            e.deck(d, DeckCmd::SetBeatgrid { track_id, grid: Some(Box::new(grid)), auto_cue: None });
            e.deck(d, DeckCmd::SetQuantize(false));
            e.deck(d, DeckCmd::Seek(from[d]));
        }
        e.deck(1, DeckCmd::SetVolume(0.0));
        e.deck(1, DeckCmd::SetTempo(tempo));
        e.deck(0, DeckCmd::Play);
        e.deck(1, DeckCmd::Play);
        for c in set {
            e.deck(1, c.clone());
        }
        run(0.5);
        let a = plan_align(&e.snapshot(), &tracks, 1).unwrap();
        // The engine gets to the command a moment later.
        run(0.2);
        e.deck(1, DeckCmd::BeatJump(a.beats));
        run(0.5);
        let s = e.snapshot();
        let at = |d: usize| phase(tracks[d].grid.unwrap().beat_at(s.decks[d].position), tracks[d].origin);
        let m = mixplan::ratio(bpm[0], bpm[1] * (1.0 + s.decks[1].tempo));
        (a, align_shift(at(1), at(0), m, (-1e9, 1e9), false).unwrap())
    }

    #[test]
    fn the_jump_puts_the_phrases_together_in_the_engine() {
        // 126 BPM slowed down to 120.
        let (a, left) = mix([120.0, 126.0], 120.0 / 126.0 - 1.0, [20.0, 30.0], &[]);
        assert!(a.to == 0 && a.beats.abs() > 1.0 && a.beats.fract() != 0.0, "{a:?}");
        assert_eq!(left, 0.0);
        // Synced: by whole beats.
        let (a, left) = mix([120.0, 126.0], 0.0, [20.0, 30.0], &[DeckCmd::SetSync(true)]);
        assert!(a.beats != 0.0 && a.beats.fract() == 0.0, "{a:?}");
        assert_eq!(left, 0.0);
        // Half and double tempo, and a loop that moves along.
        for bpm in [[174.0, 87.0], [87.0, 174.0]] {
            assert_eq!(mix(bpm, 0.0, [20.0, 30.0], &[]).1, 0.0, "{bpm:?}");
        }
        assert_eq!(mix([120.0, 120.0], 0.0, [20.0, 31.0], &[DeckCmd::AutoLoop(16.0)]).1, 0.0);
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
